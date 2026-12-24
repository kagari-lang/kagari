# Unified native execution architecture for Cranelift JIT and LLVM AOT

**Active architecture and acceptance plan, NA00–NA09.** [NA00](#na00-baseline-and-attribution)
started on 2026-12-15 at `e6f933387`. The design reference was `d68388753`.
The [implementation order](implementation-roadmap.md#implementation-order)
schedules work across the project. This plan owns shared execution
and performance acceptance.
The [execution contract](spec/execution.md), [backend contract](spec/codegen-backend.md)
and [JIT ABI](spec/jit.md) describe the running system until the corresponding
migrations land. The [product decisions](#product-decisions) govern the target.

Use the [NI01–NI06 comparison](#same-machine-replay) for later NA
acceptance. Follow the [roadmap measurement policy](implementation-roadmap.md#quick-measurements)
for affected builds. Reuse the existing 04 diagnosis.

The [runtime workload plan](native-runtime-workloads-plan.md) tracks the
workload experiments and platform evidence. Follow the [single-machine
order](#na05-execution-order) below. NA owns shared contracts, interpreter
and Cranelift JIT delivery, and the [JIT scorecard](#scorecard).
[NA06](#na06-llvm-integration) protects existing LLVM consumers.
[LA00–LA09](llvm-aot-design.md#implementation-and-evidence) own LLVM
backend development and AOT acceptance independently.

## Compact JIT coverage before 04

A loop may skip `if cold { ... }` on every call while the branch remains
reachable in Compact. Projection visits both successors before any call.
At `a23b50dfb`, `"err:{i}:{operand}"` lowered to two `FormatBuiltin` operations
and a concatenation. The first conversion had no projection. The enclosing
loop ran in the VM even when the branch never ran. String-only interpolation,
a literal and an unreachable branch all projected. An extracted helper also
kept the caller native because call eligibility is independent of its callee.

The [opcode definition](../crates/kagari-bytecode/src/word.rs) contains 106
primary tags. The [projector](../crates/kagari-bytecode/src/native/jit.rs)
matches the enum exhaustively. Adding a tag requires a routing decision.
The counts classify tags by their first applicable route. A native body
can still call Runtime at the original PC.

| Tags | Route | Boundary |
| ---: | --- | --- |
| 20 | Branches, loops, switch, returns and trap | Block terminators consume control edges. |
| 2 | Outgoing moves | SSA definitions stage values until their consumer. |
| 16 | Numeric families and immediate arithmetic | Use the verified scalar operation and its width. |
| 15 | Constants, moves, static root, hashing, array repeats, concatenation and five calls | Explicit operands, staging, polls or call binding. Non-scalar hashing keeps the Runtime adapter. |
| 40 | Local operations including formatting | Use a managed lowering when available, otherwise synchronize verified reads and writes through the frame effect. |
| 7 | Struct, enum, closure, Future, two arrays and tuple | Consume the verified window. Only approved layouts can use direct allocation. |
| 3 | `Wide` and two capture descriptors | Decoder prefix or entry metadata. |
| 2 | `AddI64Imm`, `SubI64Imm` | Rejected by verification even in dead code. |
| 1 | `Await` | Resume bodies stay with the scheduler under [C5](spec/bytecode.md). |

All 100 synchronous operation tags have routes. This is a static inventory
with execution tests sampling operand layouts. Per-body PC representation,
scalar carriers and native workspace bounds still apply. Reachability
selects operations to lower. The workspace estimate also counts decoded
operations in dead blocks. Cancellation, invalid coordinates and allocation
failures propagate as errors.

* **Local formatting.** The [frame adapter](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
  publishes roots and synchronizes verified scalar inputs. The
  [shared operation](../crates/kagari-runtime/src/vm/dispatch/effects.rs)
  owns formatting, allocation, cancellation and faults. Partially staged
  arguments survive. No branch profiling or syntax recognition is needed.
* **Cold Future creation.** The second gap was `MakeFuture`. It consumes a
  variable capture and parameter window. The same adapter stages the window
  as a constructor. [Runtime](../crates/kagari-runtime/src/vm/futures.rs)
  selects the exact lease, polls with rooted inputs, checks parkability and
  publishes the cold Future without entering its body. The resume and its
  ordinary inner calls retain their respective selection rules.

OpenJDK 25+36 [C2 runtime calls](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/graphKit.cpp#L2287-L2345)
attach safepoint state for non-leaf calls. Kagari already has explicit
rooted banks, verified windows and word PCs. Reusing them preserves one
implementation of each managed operation and requires no JVM-style
deoptimization, new Compact records or ABI changes.

[Projection rejection](spec/jit.md) and backend omission are separate
events. Required-entry link and patch errors preserve the reason from the
same projection. Optional misses can be reported while the seal is live.
Mixed execution tests omit a compiled slot explicitly. Over-budget controls
exercise optional interpretation, source-free AOT admission and required
entry rejection including rollback. The retained-call shim now expects no
initial eager leaf export for a self-tail restart without direct consumers.
The replacement keeps its export for callers outside the batch.

### Pre-04 execution evidence

Windows x86-64, i9-12900K (24 logical processors), rustc 1.100.1, default
Cargo parallelism and warm dependency cache. Build the verification driver
with `cargo build --locked -p kagari-syntax-fuzz --release --no-default-features --features verification --example verify`.
The [cliff driver](../fuzz/src/jit_cliff.rs) checks deterministic work.

For the separate timing control, bind an exported
`kernel(limit: i32, operand: i32, cold: bool) -> i32` on eager JIT and VM
programs. Start `i` and `acc` at zero. While `i < limit`, add the length
of `"err:{i}:{operand}"` only when cold, then add `i + operand` and
increment `i`. Use operand 3 and cold false. Replace the string with
`"err:1:3"` for the literal control. Reuse the typed handle and actor,
disable observers, alternate order and discard the first batch. The table
reports median microseconds per call over 15 batches of 300 or 16 calls
respectively. The original sample used one process and final numbers use
the median of three process medians. Compile and link time are excluded.

| Iterations | Original JIT request (VM) | Updated JIT | Updated literal | Updated VM |
| ---: | ---: | ---: | ---: | ---: |
| 1,024 | 8.076 | 1.472 | 1.400 | 14.267 |
| 32,768 | 249.919 | 32.256 | 32.350 | 371.038 |

The initial fix measured 29.438 µs at 32,768 iterations. Final process
medians ranged from 32.006 to 35.231 µs. The VM control also varied
(331–385 µs in the last three runs), so use the 7.75× before/after
ratio only for this loop on this machine. At 64 iterations both engines
returned 2,208 when skipped and 2,710 when taken. Native execution used
zero helpers and allocations when skipped, 192 helpers and 256 allocations
when taken. Formatting itself still costs work.

* `verify cliff 16` expanded from 480 pairs and a non-failing probe to
  672 pairs across six kernels, seven perturbations and sizes 16, 64, 256.
  The 8,320 JIT runs include 192 taken-branch checks and 32 inline witnesses.
  The two new skipped paths must match baseline helpers, allocations and GC.
* `verify smith 300 0` reduced seeds with a rejected entry from 81 to zero
  and rejected routes from 162 to zero across optimized and unoptimized JIT.
  All 600 routes ran. Both revisions returned 259 values and trapped 41 times.
  Counts measure entry admission and do not guarantee every nested call.
  The 24-worker campaign took 32.34 s against 24.08 s originally, including
  compilation and GC stress for the additional routes.
* `verify reload 48 30` and `verify reload-soak 100` passed 296 and 100
  post-publication JIT checks. The former covered 603 publications and
  561 rejected patches. `verify controls` exercised a real rejection and
  emitted the operation budget reason for both required and optional entry.
* Local checks covered projection, mixed calls, roots, scheduler, retained
  calls, 283 language contracts, 520 stripped route records and the standalone
  JIT consumer with both cancellation policies. Full workspace tests,
  platform and backend matrices remain with CI. No LLVM or native async
  resume performance claim follows.

## Final architecture

Kagari compiles the same verified program to an optimizing Cranelift JIT
and an offline LLVM AOT image. Both execute synchronous functions and async
state machines natively, including across compatible updates. The interpreter
remains an independent execution engine, diagnostic oracle and explicit
mixed-mode option. This table describes the long-term product across
both plans. The [migration table](#migration-and-acceptance) defines
which outcomes gate NA. LLVM delivery follows the LA plan.

| Required outcome | Evidence in the delivered system |
| --- | --- |
| One semantic input | Both backends consume typed scalar and reference SSA built from verified operations. Source and stripped KBC retain use facts, effects, exact origins and fallback inputs. Trace representative operations through emitted machine code. |
| Interpreter benefits from shared optimization | With JIT off, show fewer executed field reads in a loop and across a proven call. Apply [NA05-E](#na05-e-workload-and-regression-acceptance) to enum and call optimizations. Check aliases and publication. Measure VM preparation and unobserved execution separately. |
| Native calls independent of interpreter frames | Within an owned compilation, ordinary calls that survive inlining pass native values directly in registers or ABI stack arguments. Pure edges require no Scratch frame, bank switching, pending chain, logical depth charge, diagnostic counter update or Runtime dispatch. Inspect surviving recursion and wide arguments. |
| Optimized managed code | Proven field and array access, specialized generics, closures, interface calls and allocation use the same native pipeline. Show bounds checks and object allocations disappearing on positive controls and surviving when aliases, escape or observable behavior require them. |
| Precise recovery | Keep references in native values between boundaries. At collection, reentry, failure and suspension identify live roots, exact operations, completed effects and owners. Restore the right continuation or unwind once. Demonstrate real collection across compiled frames. |
| Reloadable native execution | Current calls can specialize for one adopted image. Old closures, queued invocations and suspended Futures execute selected bodies with current inner calls, including after repeated adoption. Demonstrate native retained execution and eventual image release. |
| Native async execution | Both producers compile first entry, ready paths, pending exits and resume blocks. The scheduler owns parked state. Observe compiled continuation execution after a real wakeup on each backend. |
| Competitive JIT and deployable AOT | Meet the [final scorecard](#scorecard) on the delivered JIT. Load and execute Static and Reloadable LLVM products in a compiler-free host. Verify their deployment, correctness and performance separately. |

**Hot reload is a production requirement.** Meet the hand-CLIF and
HotSpot targets with a live installation that accepts compatible updates.
A fixed image is a control. Verify [reload costs](#hot-reload-acceptance)
independently so a good suite average cannot hide a slow retained body.

### What the hot path should do

Consider `total += player.cfg.damage * levels[i]` in a counted loop that
calls a script helper. Preserve the identity of the player, the two stable
field definitions and the actual array base through Compact slot reuse.
Prove the range and guard any remaining assumption before the affected
work. Hoist stable reads when safe. Keep mutable elements observable.
Emit the selected arithmetic policy and the original fault order.

If the helper remains a call, the successful path still uses a native
argument and result convention. A wider call in an untaken branch can
increase local code size without forcing this edge through Runtime. If
the helper may collect, expose only required live roots at the boundary.
If it can modify the array, invalidate affected loads. If its binding
changes on adoption, discard stale assumptions before executing that edge.
Check this example in both source and stripped builds with inlining allowed
and deliberately declined. Compare the actual loop, call, root stores and
fault paths against the same legal hand-written CLIF computation.

### Implementation freedom and limits

The required outcomes and [semantic guarantees](#product-decisions) are
fixed. Select the simplest measured implementation that satisfies them.
A platform calling convention can serve private calls, precise shadow
slots can serve GC and a bitmap allocator can serve small allocations.
Keep them only if they meet the same performance, lifetime and recovery
requirements as the alternatives. The design does not mandate a particular
register, region size, connection graph or physical stack-map format.

Record each temporary bridge with the consuming paths, missing capability
and removal checkpoint. A bridge that survives its checkpoint keeps the
affected milestone open. A legitimate dynamic helper, Host callback,
allocator refill or scheduler transfer must have a defined purpose and
measured frequency. Executing script opcodes through a generic helper on
every iteration cannot qualify as native coverage.

## Evidence and open questions

The [full checked controls](jit-v2-architecture-design.md#full-checked-controls)
report Kagari elapsed time divided by warmed HotSpot time, geometric mean
across official AWFY cases. These runs used Rust 1.100.0, Cranelift 0.137.1,
release builds, normal GC and Zulu 17.0.7. See the linked protocol for
warmup, engine order, worker and sampling differences.

| Historical checkout and machine | Micro | Macro | All 14 |
| --- | ---: | ---: | ---: |
| `1ab4973a8`, Windows 11 x64, i9-12900K | 1.98× | 3.01× | 2.30× |
| `911b55711`, macOS arm64, M1 Max | 2.032× | 2.901× | 2.307× |

The [9.012× result](jit-v2-architecture-design.md#longer-java-warmup)
belongs to JV07. Measure the actual implementation base in NA00. Treat
backend quality, staging, call overhead, allocation and lost optimization
opportunities as separate hypotheses.

| Observation | Design consequence |
| --- | --- |
| [Transfer counters](jit-v2-architecture-design.md#actual-transfers-and-allocation) on instrumented `f7ddc26a2` show 9,830,401 direct children and only 136 publications in Towers. Havlak published 140,353 frames. | Time the surviving private call separately from publication. A [call-state trial](jit-v2-architecture-design.md#what-the-isolated-trials-rule-out) gave 0.920× elapsed in Towers and 1.010× in Permute. Inspect frame growth and spills. |
| [Reference staging](jit-v2-architecture-design.md#outgoing-capacity-and-site-admission) improved the untaken 17/16 control from 8.395× to 1.016×. The [scalar control](jit-v2-architecture-design.md#scalar-staging-remains-open) still measured 4.634× at 27/26 arguments across a 32-word boundary. | Keep the solved reference case as a regression. Preserve the interpreter storage control. A cold site's width must not select a different call route for an unrelated hot site. |
| [Selective Speed](jit-v2-architecture-design.md#selective-cranelift-optimization) helps some loops. Global Speed regressed arithmetic and calls on the measured arm64 setup. [Short scalar arguments](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs) already use registers on eligible edges. | Compare generated code, compilation cost and execution per workload before changing the default or replacing the existing path. |
| [Host retention](jit-v2-architecture-design.md#host-history-and-typed-storage-checks) was narrowed in `e80e98efb`. [Retained closures](jit-v2-architecture-design.md#publication-admission-and-retained-code) still cost 535.337 vs 2.592 µs for the 5,000-call old/fresh control. | Measure attached, used and revoked handles separately. Preserve fast current calls and address long-lived retained code explicitly. |

### Standard library Native calls

At `268d36d1a`, count each authored `native fn` in [Core and Alloc](../library/core/)
and [Std](../library/std/) once per declaration, including private functions
and separate scalar widths. Compare package, module path, enclosing impl header
and method or free function name with the `fn` and `method` rows in
[core.map](../crates/kagari-core-image/core.map) and all seven
[Std maps](../crates/kagari-stdlib/image/), including log. 487 matched once
each. The six remaining functions have the private
[RangeBound](../crates/kagari-exec/src/native_import/foundation.rs) owner.
These are 493 declarations in 19 modules. The count excludes user Host
adapters and counts no generic instantiation separately. The matching
exercise checks coverage. Image verification still owns signatures.

Each row assigns a first investigation to disjoint declarations. A candidate
needs equivalent semantics and backend measurements before replacement.

| Count | Candidate or current route | Scope and constraints |
| ---: | --- | --- |
| 47 | Try an ordinary source definition | Integer min/max (16), scalar and unit defaults (12), the eight ASCII predicates, char default, UTF lengths and char to u32 (12), String emptiness (1), angle conversions and lerp (6). Check signedness, rounding order, exact endpoints and nested calls. |
| 96 | Lower a scalar operation | [Integer policies](../crates/kagari-runtime/src/native/bundled/core/numeric/integer.rs) for wrapping arithmetic, rotation and saturation (68), [float operations](../crates/kagari-runtime/src/native/bundled/core/numeric/float.rs) except sqrt and clamp (26), math signum (2). Preserve bit patterns, NaN selection, signed zeros and ties away from zero. |
| 17 | Check and lower the successful path | Ten clamps, random range width, String byte and character lookup, character byte encoding, boundary test, capacity and repeat length. Keep the typed fault, PC, bounds and overflow policy. |
| 157 | Follow the result and its consumer | Numeric conversions (86), checked arithmetic excluding power (44), overflowing pairs (24), char digit conversion in both directions and scalar validation (3). Arithmetic alone cannot remove Option, Result or pair materialization. Check escape and layout first. |
| 76 | Keep the algorithm and measure the call | Integer powers (24), gcd/lcm (2), and remaining paired FloatMath methods (50). Only proven scalar leaves can use a reduced calling convention. Preserve domain policies and faults. |
| 72 | Retain Runtime ownership | Parsing (11), remaining character services (8), text (21), arrays (5), Buffer insertion and conversion (2), formatting (5), tasks (4), panic, iter, option and result failures (5), collections, debug, I/O, JSON and log (11). Preserve effects, provider selection, GC, limits and cancellation. |
| 22 | Existing conditional JIT paths | Two square roots, two array operations, four String operations and fourteen Buffer, Guard or failure operations. [Installed selection](../crates/kagari-runtime/src/code/compiled.rs) distinguishes local operations, memory accesses, Runtime leaves and terminal faults. A leaf can still call Runtime. |
| 6 | Private range endpoints | Retain caller and exact range checks. |

#### Matched VM, JIT and reloadable AOT probes

Windows 11 x86-64 MSVC, i9-12900K, Rust 1.100.1, Cargo release with default
parallelism and a warm dependency cache. A temporary SDK driver enabled
`source,stdlib,jit,aot-build`, used one thread and one actor per backend,
exported one stripped package with `Engine::export_bytes` and loaded it for
VM and eager JIT. Use the same bytes with `AotBuild::prepare` (Cranelift),
publish to a fresh directory and link that bundle. No LLVM or Arm result is
implied. At 65,536 iterations one setup took 233.0 ms for the 30,302-byte
export, 2.94 ms for VM load, 86.1 ms for JIT load, 88.0 ms for AOT verification,
production and publication, and 4.69 ms for AOT load and link. Exclude setup
from steady execution.

Use a separate public loop per spelling. Vary `z = (i * 73 + seed) & 511`
for `0 <= i < n`. Sum outputs as f64, counting true as one. Use `z - 200`
for min, `z - 127` for integer clamp, that difference divided by 256 for
float clamp and by 8 for abs, and `z / 8.0` for sqrt and sin. Shift unsigned
z left by 21 for rotation or 23 for multiplication. Add z to the integer
maximum minus 511 for saturating and checked addition. Choose '7' or 'x'
and empty or 'abc' at z = 256. Compare checksum bits across spellings and
backends. These inputs cover both addition outcomes but do not prove general
equivalence on invalid bounds, floating edge cases or arbitrary inputs.

Each cell gives median ns per **whole loop iteration**. The first value
uses the library call, the second uses a one-argument Kagari helper with
fixed constants and the third puts its expression directly in the loop. Use comparisons for min, clamps, abs and
digits, shifts and OR for rotation, threshold tests for addition, widened
masked multiplication and a length test for emptiness. Checked addition
compares the consumed result with a fused test. The last two helpers simply
wrap the library call. Run two warm calls then eleven timed calls, rotating
the starting kernel by eleven positions, seeds 21 through 33. Observe the
first warm call separately. All 39 variants matched across the three
backends at 1,031, 32,768, 65,536 and 131,072 iterations. No observed JIT
or AOT entry fell back to the interpreter. The table uses 65,536.

| Operation | VM | Cranelift JIT | Reloadable Cranelift AOT |
| --- | ---: | ---: | ---: |
| `i32.min(127)` | 67.84 / 62.25 / 32.30 | 70.76 / 0.76 / 0.74 | 70.41 / 189.23 / 1.08 |
| `i32.clamp(0,255)` | 68.88 / 64.64 / 35.78 | 71.17 / 0.85 / 0.84 | 71.32 / 188.36 / 1.17 |
| `f64.clamp(0,1)` | 74.96 / 77.91 / 48.95 | 72.93 / 1.07 / 1.05 | 71.91 / 185.52 / 1.41 |
| `f64.abs()` | 66.78 / 70.78 / 44.05 | 70.53 / 1.09 / 1.06 | 69.80 / 180.56 / 1.47 |
| `u32.rotate_left(5)` | 86.76 / 76.59 / 53.07 | 83.03 / 0.82 / 0.79 | 85.40 / 180.63 / 1.38 |
| `u32.saturating_add(128)` | 71.45 / 75.02 / 48.16 | 72.66 / 0.99 / 1.88 | 73.07 / 188.62 / 1.09 |
| `u32.wrapping_mul(17)` | 77.77 / 76.13 / 51.49 | 74.45 / 0.77 / 0.76 | 76.93 / 183.84 / 1.26 |
| `char.is_ascii_digit()` | 76.56 / 78.70 / 51.08 | 74.68 / 1.82 / 1.54 | 72.54 / 192.66 / 1.56 |
| `String.is_empty()` | 85.17 / 116.58 / 77.97 | 70.08 / 1.12 / 0.97 | 72.34 / 248.83 / 58.36 |
| `i32.checked_add(128).unwrap_or(0)` | 131.58 / 64.84 / 37.26 | 79.69 / 0.87 / 0.83 | 267.16 / 188.28 / 1.24 |
| `f64.sqrt()` | 65.26 / 92.05 | 1.23 / 1.24 | 67.52 / 254.17 |
| `f64.sin()` | 79.86 / 112.89 | 83.87 / 188.01 | 85.09 / 275.09 |

The parameterized min, rotate and saturating helpers took 0.83, 0.79 and
0.97 ns per JIT iteration. For a three-argument integer clamp called with
0 and 255, adding only an untaken `if lo > hi { panic("invalid clamp bounds"); };`
changed 0.82 to 219.88 ns and one JIT entry to 65,537. Across all four
sizes the guarded helper and the sin wrapper recorded n + 1 JIT entries.
The other variants recorded one. The panic is a control for nested calls.
It does not implement `InvalidClampBounds`. Keep the actual fault and
evaluation order. [Expansion](../crates/kagari-codegen/src/compact/graph/inline.rs)
requires expandable nested sites. Test retaining a call only where original
PC, stack, roots, polling and cleanup remain representable.

AOT recorded n + 1 entries for every ordinary helper and for the checked
addition with unwrap. [Offline projection](../crates/kagari/src/program/aot.rs)
precedes installed primitive selection. The [object emitter](../crates/kagari-codegen-cranelift/src/object.rs)
uses `Binding::Rebindable`, whose ordinary inline depth is zero. This also
explains why a JIT sqrt result cannot be extrapolated to offline code.
Preserve current-call selection after reload. First test installed scalar
semantics against existing numeric contracts on both compiled paths. An
offline specialization needs the exact provider assumption checked at link
or a general route. Never infer authority from the spelling. Defer bulk
source replacement until all three routes have been compared.

OpenJDK 21+35 [C2 library calls](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/library_call.cpp#L621-L625)
select min/max by intrinsic identity. Kagari additionally permits distinct
Host providers and rebindable calls. Keep binding evidence at installation
and portable calls in Compact. Include source-free inputs, changed providers,
retained callers and true trap cases in any implementation trial.

### Windows reload baseline

On `d68388753`, Windows x64, i9-12900K, Rust/Cargo 1.100.0 and Cranelift
0.137.1, run the [embedding example](../benchmarks/examples/embedding_jit/reload.rs)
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
added 10 after the loop and the new one added 20. [Native admission](../crates/kagari-runtime/src/vm/jit.rs)
denied private calls to the retained frame, sending each ordinary call
through Runtime. The [arm64 control](jit-v2-architecture-design.md#publication-admission-and-retained-code)
shows the same failure. Native entry alone misses it.

First update preparation from KBC, publication and the first call including
adoption took 11.38 ms, 131.6 µs and 8.45 µs respectively in this small
program. These figures cannot predict server pauses. Fixed and subscribed
actors use different Scratch storage, and some arithmetic tests change
constants across publication. Neither comparison isolates the cost of
checking an epoch. NA00 must match those controls before scoring.
Async bodies here still ran in the interpreter. No LLVM result is implied.

## Architecture and ownership

```mermaid
flowchart TD
    Source["Checked source and typed MIR"] --> MIR["Shared MIR optimization and reverification"]
    MIR --> Emit["Compact emission"]
    Emit --> Verify["Independent verification"]
    Artifact["Source-free KBC"] --> Verify
    Verify --> Facts["1. Verified operations, use facts and call summaries"]
    Facts --> Bind["Selected targets and effects within binding lifetime"]
    Facts --> Interpreter["Interpreter preparation"]
    Bind --> Interpreter
    Facts --> SSA["2. NativeSsa"]
    SSA --> Sync["Synchronous bodies"]
    SSA --> Async["Async entry and resume states"]
    Sync --> Opt["3. Native optimization"]
    Async --> Opt
    Bind --> Opt
    Opt --> Plan["4. Managed execution contract and call plan"]
    Plan --> CL["Cranelift JIT"]
    Plan --> LLVM["LLVM AOT"]
    Interpreter --> Runtime["5. Runtime and collector"]
    CL --> Runtime
    LLVM --> Runtime
```

1. **Verified facts.** The compiler owns specialization, typed MIR and
   correspondence to emitted operations. Bytecode independently validates the
   [whole artifact](spec/artifacts.md). Exec defines shared executable facts.
   Keep source analysis out of deployed consumers.
2. **NativeSsa.** The native compiler builds a transient graph per compilation
   unit. Give scalar and reference definitions distinct identities, typed
   block parameters, explicit memory operations, allocations, call arguments,
   success, failure and suspension edges, and precise operation origins.
   Represent resume inputs as typed definitions with a verified state
   identity. Adapters and recovery may use physical bank indices. Keep
   value identity independent of those indices. Keep this graph out of KBC and the interpreter.
3. **Native optimization.** Reuse verified and bound facts. Share analysis of
   the projected graph between native producers, including ranges, aliases,
   escape and scalar replacement exposed by expansion.
   The JIT can bound work per batch. Offline builds may analyze the closed
   set available to the chosen deployment.
4. **Managed execution.** Exec defines the entry and handoff obligations.
   The linker supplies installed bindings. Each backend chooses expansion,
   private calls, physical locations, final stack bounds and code maps.
   Preserve one logical handoff contract for arguments, return values,
   fault exits and parked state across both native producers.
5. **Runtime.** Each actor owns its adopted image, actual resources, roots,
   dynamic loans and scheduler state. The Runtime links providers, admits
   entries, owns code lifetimes and services slow paths. Rust Host state
   stays outside the managed heap.

### Native planning and recovery

Keep the following information distinct throughout optimization. A backend
can encode it compactly and discard build-only data after emission.

| Decision | Required information | Miss or invalidation |
| --- | --- | --- |
| Can this operation be optimized? | Typed definitions, use facts, control dependencies, observable effects and precise origins. | Retain the checked operation. An unprofitable expansion leaves a callable target. |
| Which code may run? | Declaration and application, receiver, binding mode, adopted image, retained owners and installed effects. | Use the correct current or retained binding through a compatible adapter. Never reuse a stale proof. |
| Where do values live? | Per-edge evaluated operands and live references, outgoing native arguments, result handoff, final stack and code maps. | Reserve real space or fail at the correct boundary. A cold site's maximum storage demand never determines another site's legality. |
| How can execution leave? | Continuation or fault origin, committed writes, protected result, pending cleanup and active leases. | Reuse evaluated inputs on a pre-commit miss. A post-commit exit continues or fails without replay. |

Build this path for direct, indirect, recursive and mixed calls. Keep
physical details local to the adapter or backend. A new SSA wrapper around
the interpreter's banks would preserve the original coupling. Demonstrate
its removal in generated code and retire each superseded lowering once
all consumers have migrated.

### Semantic facts and proof ownership

Check a fact once for the lifetime in which its proof holds. Preserve the
producer, subject, assumptions and invalidation rule through every transformation.
A missing optimization proof leaves the checked operation available. Reject an
invalid executable at verification even if its bad path appears unreachable.

| Fact | Producer and scope | Consumer obligation |
| --- | --- | --- |
| Exact types, generic applications, field access, enum encoding, signatures and word PCs | Compiler emits, verifier establishes for the exact product | Preserve widths, access, carrier, application and origin through fusion and inlining. Resolve final offsets against the installed layout. |
| Definitions, constants, constructor extents and use sites | Verified control flow and SSA, per definition and edge | Kill overwritten values, merge compatible facts, revisit back edges until stable. Keep the actual base and full-width index. |
| Implementation, layout, provider, literal and type environment | Linker, scoped to the exact dependency and lease | Bind code and metadata together. Rebind or decline an optimization when its target changes. |
| Ranges, alias sets, escape and call effects | Optimizer, on the current graph and target set | Update or recompute after transformations. An unknown write or reentrant callback invalidates affected memory facts. |
| Receiver, owner, generation, borrow and retention rights | Actor, per value or active scope | Validate dynamic inputs at the use that requires them. End loans before conflicting access or collection. |
| Live reference locations, stack size and return PCs | Backend after final lowering | Publish maps with their exact image and validate before entry. Recompute after code layout changes. |

For every material loss, trace one operation from MIR through
[slot reuse](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs),
KBC, verifier, projection, SSA and machine code. Record the first lost fact,
why it disappeared, where it was rediscovered, and the resulting code and
timing. Distinguish independent validation of external bytes from repeated
semantic inference. Preserve usable facts at their owner.

For example, two incoming arrays of length eight give the same extent at a
join even if their addresses differ. With `i & 7`, the access can omit its
bounds check. Change one length to nine and the exact extent is unknown.
A separate lower bound of eight would still suffice for that mask.
Replace the array with a shorter one on a later iteration and the original
access must still trap when out of range. The [arm64 experiment](jit-v2-architecture-design.md#entry-experiment-results-on-arm64)
reduced the equal-length loop from 29 to 19 instructions. Its full-suite
preparation sweep found only one additional SSA use in Storage. Measure
coverage and end-to-end benefit before generalizing this result.

### Compact and SSA reconstruction

Keep Compact as the sole executable representation in KBC. NA05 adds no
wire sections or identifiers. Source retention remains independent of JIT
selection. VM-only linking skips native projection. JIT and offline AOT
build transient SSA from verified operations even with all source stripped.
Keep direct MIR input experimental.

**Classify a miss before changing KBC.** Use the same stripped product
with expansion enabled and disabled. Compare the first differing decision
with the [proof owner](#semantic-facts-and-proof-ownership) and the work
that actually survives. Record the following distinction in the owning step.

| Finding | First action | Evidence for closing the issue |
| --- | --- | --- |
| The fact still follows from the verified operations | Repair the producer or consumer. Follow definitions through joins, copies and equivalent encodings. | The transformed pair recovers the same fact and removes the intended work. A conflicting definition keeps the check. |
| The target or effect depends on the installed code | Bind it at installation or guard the selected target. Keep the ordinary edge on a miss. | Replacing only a dependency invalidates the affected assumption. An unrelated update preserves it. |
| A known fact survives but code selection discards its benefit | Inspect admission, expansion, layout and final code separately. | Vary the budget or unrelated code. Preserve the legal surviving route and measure its cost. |
| The executable cannot express the required value or transfer | Change the owning contract with its verifier and consumers, as in [VL2](value-layout-design.md#vl2-small-groups-through-real-calls). | Demonstrate correct transport across a real call with substitution and expansion disabled. |

A proposed hint must identify the precise pre-emission fact and show
why it cannot be recovered reliably or cheaply. Reject a claim based
only on lost temporary names, a missed optimization or an absent profile.
Separate a change to executable semantics or layout from an experiment
that merely saves analysis time.

OpenJDK 21u C2 updates its [value mapping during parsing](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/opto/parse2.cpp#L1695-L1702)
and [merges incoming definitions](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/opto/parse1.cpp#L1802-L1826).
Kagari already has typed local and outgoing banks. Its [join resolver](../crates/kagari-bytecode/src/native/ssa/joins.rs)
follows verified predecessors and installs parameters before traversing
cycles. Rebuilding a reaching definition needs no original MIR temp ID.
Proving that a call preserves a field still requires its actual effects.

Revisit extra input only for a measured loss of precision or preparation
cost. Hold optimizations fixed and compare reconstruction with the smallest
independently checkable fact bound to a body, operation, operands, access,
origin and dependencies. Consider a full graph only if that leaves a
material gap. Include compressed bytes, decoding, verification including
correspondence, peak memory, projection, linking and code generation.
Charge any reconstruction needed to check agreement. Two valid graphs and
matching hashes alone cannot establish equivalent effects or failures.
Keep Compact authoritative. A missing hint must leave the checked path
usable. Never trust contradictory metadata or let a hint authorize an
otherwise invalid product. Record the measured decision here before
proposing a format change.

## Product decisions

These decisions apply at migration. Until the relevant change lands, use
the current language and SDK contracts for all comparisons.

- **D01–D02 and D09–D12.** Keep ordinary structs and arrays shared. Pursue
  [explicit value structs](value-layout-design.md#vl5-explicit-value-structs)
  separately. Keep checked indexing, conversion rules, width-specific
  floating point and NaN behavior. Use explicit fused operations where
  requested. [General value layout](value-layout-design.md) owns enum and
  tuple representations, multi-component returns and precise root placement.
  Preserve shared identity and [physical storage admission](spec/runtime.md#collection-pressure-and-failure).
- **D07.** [Primitive shifts](spec/value-semantics.md#fixed-width-bitwise-operations)
  now mask nonnegative counts in both overflow modes. Reject negative
  signed counts at full precision. Apply [D14](#d14-compound-assignment)
  to compound forms. See the [migration evidence](#d07-shift-counts).
- **D13 and D15–D19.** Keep once-only evaluation, precise traps, committed
  effects, collection cursor invalidation and user Hash/Eq reentry rules.
  Optimize proven pure cases without relaxing these guarantees.
- **D20–D31 and D34.** Keep current and retained call selection, shared
  captures, applied types, scoped Host loans, synchronous reentry, declared
  reflection, opt-in cancellation and explicit backtraces. Specialize known
  targets and noncapturing closures. Use the installed effect contract to
  recognize non-reentrant Host leaves. Keep suspension in the actor scheduler
  throughout the [async migration](#async-native-lowering).
- **D32–D33.** Move precise private call counts to diagnostics and
  [remove the logical frame quota](#call-depth-and-storage). Preserve real
  resource protection and the ability to verify which backend ran.

### D03 Field stability

Keep [`val` and `var`](spec/value-semantics.md#values-and-identity) as the
script controls for rebinding. Add no `readonly` or `immutable` modifier
and no `freeze()` operation. A local `val` fixes its binding. A stored
`val` field fixes the value in that field after construction. A `var`
field can change even when reached through a local `val`.

```text
struct SkillCfg { val damage: i32, val levels: [i32] }
struct Player { val cfg: SkillCfg, var hp: i32 }
```

For the same initialized player, `player.cfg.damage` stays stable across
a call. The compiler can reuse an earlier load or hoist it out of a loop
when the access is safe to execute there. Another alias can still change
`player.hp` or `player.cfg.levels[0]`. Only the array reference is fixed.
Even an all-`val` struct keeps shared object identity. Two separately
constructed instances with identical fields must compare unequal under
`===`. Elide an allocation only when observable identity is preserved.

Carry [verified field mutability](../crates/kagari-bytecode/src/verify/structure/aggregates.rs)
through NativeSsa to both backends. Prove stability per receiver and field
along a path, including mixed structs. Preserve GC liveness and trap order.
Derive deeper invariants only when needed. A stable field alone grants
neither `noalias` nor permission to speculate a load. Keep [collection
views](spec/collection-access.md) and [Host access](spec/host-interop.md#external-host-access-and-scope)
as separate permissions. A getter without a setter can observe changing
Rust state.

### Integer arithmetic

**D04–D06 are settled.** Keep the [existing integer policy](spec/value-semantics.md#explicit-integer-arithmetic)
across the interpreter, Cranelift JIT and LLVM AOT.

- **D04.** Development and default SDK builds check addition, subtraction,
  multiplication and signed negation. Release scripts wrap by default.
  An explicit script override wins. Resolve the policy before optimization
  and apply it to the corresponding compound assignments.
- **D05.** Signed `MIN / -1` traps in both modes.
- **D06.** Signed `MIN % -1` also traps in both modes.

Division and remainder by zero always trap. Keep required constants checked
and preserve the profile-independent behavior of explicit arithmetic methods.
Elide a check only when the failing input is provably unreachable. For
example, `x % 97` needs neither divisor check. Preserve the original trap
location and completed effects for dynamic inputs.

### D07 Shift counts

Before migration, required evaluation of `1u8 << 8` failed with E0212
and shifting by `4294967305i64` trapped at PC 1 in a JIT probe. The
results for a left operand of 1 are now 1 and 2. The [scalar rule](../crates/kagari-types/src/integer.rs)
accepts the full signed or unsigned count and masks to the left operand
width. Constants, MIR folding and the interpreter share it. Admission
still checks operand domains, including immediate representability.
An unsigned high bit and a negative signed count can have identical bits.

From scratch we would keep the count domain through sign testing and
lower according to the target IR contract. Both Cranelift producers use
[exact-width shifts](../crates/kagari-codegen/src/compact/physical/numeric.rs).
Cranelift 0.137.1 [ishl, ushr and sshr](https://docs.rs/cranelift-codegen/0.137.1/cranelift_codegen/ir/trait.InstBuilder.html#method.ishl)
already reduce the count modulo that width. Only signed counts need a
negative exit before narrowing. LLVM needs an explicit mask before its
shift. Rebuild affected KBC, application images and native products,
including folded constants. The updated Core documentation changed the
image identity. Regenerated Core and dependent Std images passed freshness
checking with unchanged format and ABI identifiers.

**NA01 semantic checkpoint.** Five scalar, const, verifier, payload and VM
tests, one MIR fold test and two stripped interpreter/JIT tests passed.
The latter cover 0, W−1, W, W+1, wide counts, signed right shifts and
negative fault locations in checked and wrapping execution. A separate
source and stripped CLI probe combined both decisions. With `S: u8`,
`S <<= rhs(4294967305i64)` left 20 after the RHS wrote 10 under both
engines and policies. Fixture formatting, structure, workspace fmt,
all-target Clippy and diff checks passed. Actual Windows AOT and the
full matrix remain CI gates. LLVM lowering is pending.

### D14 Compound assignment

The [assignment contract](spec/value-semantics.md#evaluation-and-assignment)
and [Compact ordering](spec/bytecode.md) now specify the D14 decision.
[Place lowering](../crates/kagari-compiler/src/source/lower/place.rs)
previously reused an initialization read as the arithmetic operand.
With S initially 1, `S += rhs()` stored 3 even when the RHS wrote 10 and
returned 2. The first load still ensures initialization. A direct compound
update now reads the same slot after the RHS and stores 12. A projected
update continues to traverse the captured object using the original
indexes. The [SDK case](../crates/kagari/tests/fixtures/sdk/static-update.kgr)
also checks once-only initialization and a trapping RHS that leaves 10.

From scratch we would keep the ordering in source lowering. Only this
layer knows whether a root names a cell or an already captured object.
The interpreter and native producers consume the same ordered operations.
A second read is required when the RHS can mutate the cell. Eliminate it
only with proof of unchanged value, effects and failure order.

Rebuild pre-D14 scripts with direct static compound updates and regenerate
their KBC, application images and native products. An old instruction stream
cannot identify this source construct. CLI build keys already hash the
[compiler executable](../crates/kagari-cli/src/toolchain.rs) and incremental
MIR generations require the [exact toolchain](../crates/kagari/src/engine/source/driver/incremental.rs).
No shipped Core or Std source declares a static. Format and ABI identifiers
are unchanged.

**NA01 semantic checkpoint.** With NA00 timing isolated on saved workers,
the D14 regression reproduced 3 instead of 12 before the change. Five
compiler tests passed across MIR, Compact emission, decoded optimized and
unoptimized code, descriptors and negative admission. Three SDK tests
passed across source interpretation, stripped JIT, division failure,
overflow and initialization poisoning. Separate CLI source and KBC runs
checked 12 and the [nested location](../crates/kagari/tests/fixtures/language/language_contract/evaluation/nested-location-evaluated-once.kgr)
result 22 with `index` then `rhs` under both engines. Adding interpolated
printing to the CLI probe made the required JIT entry ineligible. The JIT
control used a checked result branch instead. Keep that independent
coverage gap for native lowering. Structure, fixture formatting, workspace
fmt, all-target Clippy and diff checks passed. Windows AOT and the full
matrix remain CI gates. Executable SSA remains open.

## Optimization rules

### Standard library intrinsics

**NI01–NI06 passed local acceptance.** The [roadmap](implementation-roadmap.md#implementation-order)
owns scheduling. The [audit of 493 declarations](#standard-library-native-calls)
and the matched probes are starting evidence. No migration quota follows
from the counts. Optimize the operation that survives in the caller.

The subsequent [red-team review](architecture-audit/ni01-ni06.md)
records cold-reference and branch-order counterexamples, benchmark
limitations and which installation and recovery checks must remain.
See the [follow-up measurements](#guarded-call-review-replay) before
comparing current work counters to these historical tables.

Before NI05 a 1 MiB append performed 1,048,576 byte lookups. The
[builder](../library/core/alloc/string.kgr) now issues one checked range
write. A parser that inspects individual bytes still needs a checked read.
The two operations have different effects and tests.

#### Ownership and selection

1. **Library authors** use ordinary KGR for composition, Rust providers
   for primitives and Runtime services. Keep a correct general implementation
   for each call. Use the existing Rust registration and prepared invoker
   to express any additional operation identity. Defer a source attribute
   until ordinary Script definitions demonstrate a need. An annotation would
   only nominate a candidate.
2. **Compact** retains ordinary Script and Native calls, including their
   dependencies and failure locations. Keep existing equality and
   `StrConcatN` contracts. NI01–NI06 need no new portable opcode, source
   dependency, public ABI or manifest permission.
3. **Runtime** resolves the actual authorized provider, receiver, signature,
   result encoding and applicable policies at installation. Reuse
   [installed selection](../crates/kagari-runtime/src/code/compiled.rs)
   and the [fixed implementation proof](#fixed-infrastructure-across-updates).
   A name, slot or matching signature cannot prove semantics. Keep ordinary
   Script inlining under the same lifetime rules. A fixed library can still
   call a replaceable user function.
4. **Exec** owns the shared operation and its effects. An
   [intrinsic](../crates/kagari-exec/src/jit.rs#L747) cannot collect but
   may fault at its call word. `NativeEffect::Local` alone never proves
   totality for speculation. Represent fallible operations with checked operands,
   explicit fault edges or existing checked accesses. Keep stores, GC
   barriers, allocating helpers and reentry visible. A Native leaf may
   still enter Runtime. Avoid a second operation table per backend.
5. **VM preparation and JIT** consume installed facts once. Lower to a
   prepared operation, machine instructions or a helper according to
   target support. Leave the original call where a proof is missing.
   Keep name lookup and registration outside the hot loop.
6. **Offline AOT** projects before installation. Start with a dependency
   on an exact operation that the linker can validate against its own
   evidence. Reuse [publication rules](#assumptions-across-publication).
   An unproven optimization uses the general route before entry. Reject
   an invalid binding or an unavailable required entry explicitly.
   Preserve the prior image on failed adoption. Never retry a call after
   effects have started.

#### Priority work before 04

NI01 and NI02 supplied the controls and binding evidence for NI03–NI05.
NI06 used those measurements to select the library migrations.
The following contracts describe the scope of the local comparison.

| Phase | Change and exit evidence |
| --- | --- |
| **NI01 · Baseline** | Make the [matched probes](#matched-vm-jit-and-reloadable-aot-probes) reproducible in the existing performance tooling. Start with min, sqrt, guarded clamp, is_empty and push_str. Separate call counts, copying and allocation. Capture the remaining numeric and text controls before touching their owners. |
| **NI02 · Installed operations** | Trace sqrt and byte length from verified calls through VM preparation, JIT and reloadable Cranelift AOT. Demonstrate that eligible AOT sqrt avoids the general call. Test stripped inputs, a different provider in another installation, a rejected fixed-provider change and a retained caller. Preserve the checked route for unsupported targets. |
| **NI03 · Calls inside expanded functions** | In [graph expansion](../crates/kagari-codegen/src/compact/graph/inline.rs), propagate known arguments and exclude proven unreachable edges before deciding whether nested calls prevent expansion. Keep a reachable inner call when its frame state can be represented. For constant valid bounds, eliminate the repeated helper entry. For dynamic bounds, test success and the exact failure PC, call depth, roots, polls and cleanup. Keep the original call if recovery is unavailable. |
| **NI04 · Numeric operations** | Start with integer min/max, clamp, rotation, saturating addition, wrapping multiplication and float abs. Reuse typed operations across widths. Preserve once-only evaluation, overflow policy, shift counts, NaN, signed zero and rounding. Check real invalid bounds against the typed fault. Show removed general transfers on eligible paths and record any remaining helpers. |
| **NI05 · String, Array and Buffer** | Prioritize checked byte reads and bulk append. Measure UTF-8 decoding and boundaries, length and emptiness, comparison and search separately. Reuse range operations where their contracts agree. Demonstrate that append no longer makes a general call per byte. Verify empty, overlapping where permitted, multibyte, invalid boundary, growth and cancellation cases. |
| **NI06 · Library migration** | Trial ordinary KGR for simple definitions such as is_empty, integer min/max and ASCII predicates. Compare installed, helper and inline forms on all three engines. Migrate only supported wins without unexplained regressions. Remove superseded declarations, adapters and map entries with their last consumer. Rebuild affected images and verify source and stripped deployment. Record retained Native cases and their measured reason. |

For NI05, keep storage and progress in the library where they already live.
Check source and destination ranges before a bulk operation, preserve
mutation commits and cancellation on long operations, and keep reference
array writes behind the GC barrier. A borrowed byte address cannot outlive
its valid access scope. Reuse the [string workloads](#na05-e-string-costs)
to separate copies, temporary objects and retained backing storage. Defer
substring sharing or storage changes to 25–26 unless measurements establish
a concrete blocker.

#### Intrinsic measurements

Use the [existing methodology](#matched-vm-jit-and-reloadable-aot-probes)
on matched verified inputs. Record the revision, CPU, OS, toolchain,
profile, features, parallelism, cache state, warmups and distribution.
Separate build, install, code generation, link, code size and steady time.
Use independent result and fault oracles. Compare the final call site or
machine code with untimed counts for general Native calls, Runtime helpers,
actual compiled entries, VM fallback, copied bytes, allocation and GC.
An entry count alone cannot distinguish a compiled loop calling Runtime
on every iteration from a fully lowered loop.

* Vary input sizes and include the original cold panic control separately
  from library clamp. Retain a failing dynamic case with observable effects
  before the failure. Reuse the cliff and post-reload checks.
* Compare ASCII, mixed Unicode and emoji in bytes, chars, prefix/suffix,
  find, split and lines. Include short and large appends with spare capacity
  and growth, interpolation, array and Buffer copies. Preserve the original
  JSON workload and add a separate token scan for attribution.
* At each checkpoint sample affected contracts locally, including actual
  native execution and source-free input. Check [LLVM consumers](#na06-llvm-integration)
  when shared facts change. Leave exhaustive platform and backend matrices
  to CI. Record unmeasured paths separately. Diagnose a miss at its owner
  before attempting a narrower optimization.

#### NI01 local control

At `ffdd2fec4`, use [intrinsics](../benchmarks/examples/intrinsics/measure.rs)
in the [audit environment](#matched-vm-jit-and-reloadable-aot-probes)
with lld-link, normal GC, checked arithmetic and cancellation off.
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

One scalar export took 228.49 ms (30,312 B), VM load 2.87 ms, eager JIT
load 83.49 ms, AOT prepare 26.56 ms, publish 60.52 ms (47,616 B DLL),
open 4.15 ms and link 1.20 ms. Process peak working set sampled at
50 ms was 48,373,760 B including setup and all engines.

| Median ns per iteration | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| 65536 `imin_lib` | 69.30 | 70.72 | 71.18 |
| 65536 `clip_lib` | 69.67 | 71.97 | 72.31 |
| 65536 `absval_lib` | 68.14 | 70.98 | 69.41 |
| 65536 `rotate_lib` | 86.65 | 85.87 | 82.81 |
| 65536 `saturate_lib` | 72.03 | 74.70 | 75.22 |
| 65536 `ascii_lib` | 76.09 | 72.68 | 72.74 |
| 65536 `empty_lib` | 83.76 | 71.89 | 72.39 |
| 65536 `sqrtval_lib` | 64.98 | 1.24 | 66.71 |
| 65536 `sinval_lib` | 80.06 | 84.64 | 84.19 |
| 65536 `imin_gen` | 63.16 | 0.83 | 182.27 |
| 65536 `rotate_gen` | 93.23 | 0.80 | 179.60 |
| 65536 `saturate_gen` | 76.65 | 0.97 | 183.22 |
| 65536 `clip_gen` | 73.15 | 216.16 | 187.99 |
| 65536 `wrap_lib` | 78.00 | 76.29 | 74.77 |
| 65536 `checked_lib` | 130.63 | 81.22 | 255.00 |
| 65536 `fclip_lib` | 75.18 | 72.07 | 71.01 |
| 65536 `clip_valid` | 69.58 | 0.82 | 184.96 |
| dynamic `dynamic_guard` | 72.47 | 196.35 | 178.23 |
| dynamic `dynamic_lib` | 70.62 | 67.63 | 68.85 |
| ascii `bytescan` | 1,682.86 | 1,366.63 | 3,198.51 |
| ascii `charscan` | 2,400.17 | 2,435.43 | 4,381.64 |
| ascii `tokens` | 1,759.33 | 1,365.62 | 3,238.87 |
| ascii `boundary` | 100.81 | 69.58 | 124.61 |
| ascii `length` | 44.16 | 0.49 | 56.20 |
| ascii `count` | 52.37 | 71.31 | 70.90 |
| ascii `prefix` | 65.80 | 66.89 | 67.55 |
| ascii `suffix` | 66.06 | 68.99 | 68.85 |
| ascii `compare` | 71.95 | 205.71 | 184.96 |
| ascii `search` | 190.36 | 320.02 | 252.88 |
| ascii `split` | 2,105.79 | 1,293.60 | 2,980.91 |
| ascii `lines` | 1,439.65 | 1,372.19 | 2,073.44 |
| ascii `slice` | 178.66 | 126.22 | 222.49 |
| ascii `concat` | 2,181.54 | 2,066.02 | 4,191.97 |
| ascii `interpolate` | 162.43 | 183.57 | 243.02 |
| ascii `append` | 805.86 | 732.06 | 1,387.67 |
| ascii `growth` | 994.34 | 743.36 | 1,412.72 |
| ascii `arraycopy` | 60.23 | 65.87 | 63.87 |
| ascii `buffered` | 68.48 | 13.45 | 119.75 |
| large `append` | 68,686,300.00 | 72,910,950.00 | 71,299,700.00 |
| large `growth` | 80,625,700.00 | 73,503,100.00 | 71,560,250.00 |

JIT went from one to 65,537 entries with the cold guard. AOT sqrt
had one entry and 65,536 helper and Native calls. JIT sqrt had none
of those calls. Two reserved large appends took 2,097,158 / 2,097,153 /
2,097,158 Native invocations. All modes allocated two managed objects
(2,097,192 B) with two collections. Growth used four objects
(3,145,792 B), one collection and an additional 1 MiB prefix copy.
The ASCII copies moved 262,144 B in each case. JIT used 4,096 general
array calls versus 4,097 Buffer leaves including allocation.

All five external demos passed three release `--smoke` runs each
including reload. Compare the same local working tree snapshot of
`996b42bfdd3b2908441387ce3471c00894b36e82` (Git binary diff blob
`3ddeffa84a67c4807610e6b82739474a4cedb4a7`), built separately by
package with the local SDK patch. The external lock needed offline
resolution in a private copy. CI owns exhaustive tests and platforms.

#### NI02 deployment evidence

The original Cranelift object path replayed even selected scalar operations
because standalone emission did not assume an installation. VM now
executes sqrt through the same prepared scalar path as length, restoring
outgoing banks and checking cancellation before result publication.
[Scalar lowering](../crates/kagari-runtime/src/native/binding.rs) maps the
prepared identity to Exec once. The JIT uses the actual linked adapter.
[Offline compilation](../crates/kagari/src/program/aot.rs) selects exact
direct scalar adapters from the trusted Core registration. NI05 also
projects scalar reads and lengths with the verified product’s
Array and Buffer layouts. Callback plans still require installation. LLVM retains general calls.

As in the [.NET 9 version boundary](#implementation-precedents), a whole
cohort establishes the lifetime. Here the Core image seal, exact selector
map and native build fingerprint bind the Rust implementation independently
of the supplied KBC. Only affected bodies set the
[Core requirement in the entry table](spec/aot.md#bundle-and-trust-contract).
This dependency is part of the hashed DLL. The linker omits the entry for
a different installation before checking required coverage. It still
authorizes every import. Ordinary inner calls remain rebindable and no
new Compact instruction or runtime check per call is needed.

Under NI01 conditions sqrt took 53.55 / 1.22 / 1.21 ns and ASCII length
39.87 / 0.49 / 0.64 ns. AOT went from 65,536 and 4,096 Native calls to
zero for these loops. The length control retains one corpus selection.
Local checks covered stripped differential installation and required entry,
fixed-library patch rejection, retained callers, independent Native
admission, signed zero and failed deployment. Structure, formatting,
workspace Clippy and diff checks passed. Cross-target and full tests stay
in CI.

#### NI03 guarded calls

A cold call previously defeated full expansion and then missed the
partial path, which required recursion or a fresh aggregate. As in the
[Go 1.24 comparison](#implementation-precedents), account for residual
calls independently. A nested Runtime transfer needs the real Kagari
frame. Reuse [partial expansion](architecture/runtime/calls.md) to exclude
the transfer from the returning region before expanding its nested calls.
The original callee owns the residual path, even for an unrepresentable
inner call. No side effect can be replayed. Do not generalize this to
arbitrary safepoints inside virtual frames.

Use the existing interval solver on substituted SSA arguments after
splicing. This avoids a second folding pass before candidate selection.
In the first trial, keeping an unconditional capacity probe cost 1.65 ns
and a cold actor could repeatedly miss. Use the final solver state and existing
predecessors to discharge admission when all other paths to the residual
call are excluded. For a [read-only decision](spec/jit.md#runtime-abi-and-safepoints)
whose only exits poll or enter the original call, the caller can also
decide first. Only the actual miss needs a frame, even with unknown bounds.
Keep the original failure PC. Expansion budgets and reloadable AOT policy
are unchanged.

NI01 conditions gave 0.824 ns (0.813–0.862) per JIT guarded iteration,
one entry versus 65,537 and 0.830 ns without the guard. Bounds derived
from the seed took 1.219 ns. The independent dynamic-bound fixture
checked admission, panic PC, effects, cleanup and execution after failure.
Local samples passed with cancellation on and off, including reference,
recursive, reload and Host reentry controls. Release `verify cliff 16`
passed 672 pairs and 192 taken checks. The embedding reload check and
local structure, format, Clippy and diff gates passed. LLVM execution
and exhaustive coverage remain outside this sample.

#### Guarded call review replay

[Candidate discovery](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
now follows control flow even with reference arguments. Removing the old
filter alone still gave 17 entries at 16 iterations. The expanded region
passed recovery checks but the probe needed a spare frame and six reference
slots. The fresh actor had zero spare frames and one slot. Inspect the
final exits after sinking. When a total decision ends in only the call poll
or the original call, only the miss needs physical admission. Keep the
original checks for staged arguments, live roots, current bindings and
[guarded allocations](spec/jit.md#non-collecting-reservation).

The [solver](../crates/kagari-codegen/src/compact/guards.rs) now distinguishes
a dead predecessor from a reachable branch of unknown direction. Reuse
drained worklist storage to retain final reachability while releasing each
block's facts. The [nested case](../crates/kagari/tests/fixtures/embedding/jit/guarded-scalar.kgr)
has a checked increment to exercise this proof independently of the poll-only
case. With only caller storage it returns 43 for 42. A dynamic miss still
reports the caller word when denied or the child panic when admitted.
A skipped invalid clamp remains silent. A taken one keeps its original word
and the preceding mutation.

Same [review protocol](architecture-audit/ni01-ni06.md#reproduction-and-handoff),
Windows x64 MSVC, i9-12900K, Rust 1.100.1 release, warmed dependencies,
default Cargo parallelism and one execution thread. Exclude compilation,
linking and loading. Three fresh processes at 65,536 iterations, median
ns per whole loop iteration in each process without `jit-dump`.

| Dynamic bounds | Review baseline | After repair |
| --- | --- | --- |
| No diagnostic parameter | 0.914 / 0.912 / 0.911 | 0.891 / 0.870 / 0.890 |
| Scalar parameter | 1.028 / 1.010 / 1.018 | 0.992 / 0.964 / 1.030 |
| String parameter | 205.118 / 202.647 / 212.329 | 0.888 / 0.873 / 0.888 |

The [driver](../benchmarks/examples/intrinsics/measure.rs) keeps the
String case and checks both warm-up routes. On diagnostic runs at 16,
256 and 4,096 iterations each variant and both nested orders took one JIT
entry, zero private entries and zero helper transfers on first and repeated
calls. Both orders gave 1,350, 24,183 and 396,976 for seed 23. The
[integration control](../crates/kagari/tests/compact_jit/scalar_calls.rs)
also checks a caller root and a capture, the real panic and post-trap GC.
The closure can have a separate entry independent of the loop length.

The copy probes check both ends of nonuniform overlapping ranges. Builders
share their actual loop with an untimed byte-for-byte snapshot check.
Independently deleting the array move and substituting equal-length wrong
text now both fail on `4096 mixed`. At that size JIT array and Buffer moves
each report 262,144 copied bytes and respectively zero and one Native leaf
calls. This corrects accounting. Both still copy the same number of bytes.
The prepared Buffer adapter owns move membership without adding storage.
VM and compiled selection still apply their own layout and transfer rules.

Local checks covered 82 Compact JIT integration tests, 11 guard tests,
five targeted cancellation-enabled cases, release `verify cliff 16`
(672 pairs, 8,320 JIT runs), the three Windows engines for dynamic bounds,
memory and migration controls, and the structure, formatting, workspace
Clippy and diff gates. Full workspace tests and platform matrices remain
in CI. No LLVM or external demo timing is implied.

#### NI04 numeric paths

[Numeric methods](../crates/kagari-exec/src/numeric_exec/method.rs)
carry the domain and policy from registration through installation.
The interpreter borrows its current registers for non-collecting operations
and clears outgoing roots even on failure. The general entry shares the
same evaluator. The first VM clamp trial still published and restored the
frame each iteration (64.3 ns). Register transfer took 43.4 ns versus
69.7 ns in NI01. This still includes argument moves and opcode dispatch.

Use the existing physical emitter and Cranelift 0.137.5
[x64 lowering](https://docs.rs/crate/cranelift-codegen/0.137.5/source/src/isa/x64/lower.isle)
for scalar overflow flags and width-masked rotations. Normalize back to
the ABI carrier after narrowing. Saturating multiply must use both signs.
Floating extrema prefer a numeric operand. Clamp rejects unordered bounds
at the original word and compares strictly to preserve in-range signed zero.
Under NI01 conditions the sampled min, clamp, abs, rotate, wrapping multiply,
saturating add and float clamp loops took 0.76–1.08 ns JIT and 0.98–1.39 ns
AOT. All seven eliminated 65,536 general transfers on compiled paths.

Ordinary shifts, casts and signed abs keep their existing policy-sensitive
lowering. Fallible conversions, checked arithmetic and overflowing pairs
still construct Result, Option or a tuple (NI08). Powers and transcendental
functions retain library algorithms, as do rounding modes without an exact
portable instruction. Classification and bit reinterpretation were outside
the measured hot controls. No portable encoding changed. Rebuild disposable
native bundles. The local sample covers independent provider fallback,
stripped AOT, narrow signed saturation, large rotation counts, u64 overflow,
NaNs, opposite signed zeros, JIT fault PC and retry, policy replay and
mixed effects. Local structure, formatting, Clippy and diff checks passed.
The LLVM path retains general calls. Cross-target execution remains for CI.

#### NI05 text and storage

A checksum failure exposed misencoded Unicode literals in the committed
Rust oracle after the original timing executable had been built. Use the
corrected code point escapes in the [driver](../benchmarks/examples/intrinsics/measure.rs)
on **both** revisions. A clean archive of af74b34df with only this oracle
correction reproduced all nine timing runs and six diagnostic runs.
The original KGR fixtures are unchanged. Use this replay for final ratios.

As in Rust 1.85 [String::push_str](https://github.com/rust-lang/rust/blob/1.85.0/library/alloc/src/string.rs),
reserve and copy a byte range. Here the [Script owner](../library/core/alloc/string.kgr)
keeps its initialized prefix and commit sequence. The [adapter](../crates/kagari-runtime/src/native/bundled/string/builder.rs)
borrows a rooted byte array and immutable source for one non-collecting write.
Validate UTF-8 endpoints and both extents before mutation. Character encoding
uses stack storage once. Growth copies the prefix with the existing checked
slot move. Repetition doubles initialized bytes through copy_within. Using
a local comparison keeps the independent string fixture closed without Num.
A snapshot reborrows its fixed array after allocation and validates the
contiguous prefix. This removes the staging buffer, repeated element access
and chunk retry logic. Independent inputs still need validation. String
addition reuses interpolation's ordered flat join. No backing store is shared.

VM registers and compiled entries consume installed queries. Only load a
byte below the full-width length. End is a boundary even for empty text.
The [machine path](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs)
uses the existing comparison leaf after proving prefix or suffix extent.
Counting and decoding borrow a complete immutable UTF-8 tail synchronously.
A failed cursor read traps at its original call. No interior address crosses
a safepoint. These finite operations retain call cancellation under
[execution](spec/execution.md). No change to Buffer prefix polling, Host
retention checks, managed writes or GC. AOT uses the same adapter selection
for direct scalar reads as JIT, with the verified product’s storage facts.
The actual installation still authorizes the import. JIT and VM reuse
checked overlap-safe moves. Initially AOT replayed them through Runtime.
The [range comparison](#ni06-range-moves-and-final-comparison) below
removes that dependency for root-free copies.

Two reserved 1 MiB appends now perform three general calls on each
engine including setup, down from over two million. The destination
takes 2 MiB of writes, or 3 MiB including growth. In the mixed JIT scan
the byte cursor no longer allocates once per row and the character scan
no longer calls the general char conversion (2388 to 24 ns per row).
AOT cursor calls still use ordinary dispatch. Flat slices own their
bytes, so retaining a small slice does not pin a larger backing store.
Split and lines keep the input while their iterators are live. Search
still produces one Option per hit and unwrap_or crosses a call boundary.
A trial using Rust character search for one-byte patterns gave mixed
VM/JIT/AOT times of 196/328/277 vs 192/334/261 ns. Discarded this
special case. Compare includes the corpus selector and needs no Native
call or managed allocation. Keep escaping results for NI08.

Focused heap, cursor, interpolation cancellation and cleanup, compiled
text faults, source-free AOT reads (including a 2^32 index), generated
image consistency and local implementation checks passed. The first
repeat rewrite imported Num into a smaller fixture graph. A local bound
comparison removed that dependency. Interpolation tests now use the
shared foundation instead of a stale incomplete import list.

#### NI06 library decisions

Reconciled all declarations using the [original inventory](#standard-library-native-calls)
keys, including private functions and the optional log group. The same
classes describe candidates, not a count of machine instructions.

| Review class | Before | After | Decision |
| --- | ---: | ---: | --- |
| Source candidates | 47 | 34 | Move 12 unit, boolean and number defaults and NUL into Core. Remove their generic scalar closure adapter. |
| Scalar | 96 | 96 | Preserve registration for operation identity, width and policy. |
| Guarded | 17 | 19 | Retire char_byte, add write_text, write_char and copy_prefix. |
| Result shape | 157 | 157 | Keep observable result construction and faults. |
| Algorithms | 76 | 76 | Keep algorithm and precision policy. |
| Runtime | 72 | 72 | Includes allocating String default, Unicode tables and effectful services. |
| Previously conditional | 22 | 22 | Keep declaration even when the prepared body needs no transfer. |
| Private endpoints | 6 | 6 | Preserve exact caller and range authority. |
| **Total** | **493** | **482** | **487 to 476 unique map rows**, plus six private endpoints in both. |

Ran `65536 migration` with the [same protocol](#ni01-local-control)
on 013d336b2 plus this benchmark, then trialled 45 actual Script bodies
under the same signatures. Use [Rust 1.100.1 char](https://doc.rust-lang.org/src/core/char/methods.rs.html)
for ASCII membership, [f32](https://doc.rust-lang.org/src/core/num/f32.rs.html)
and [f64](https://doc.rust-lang.org/src/core/num/f64.rs.html) for the angle
factors. The trial used the directly rounded f32 degrees factor, matching
width division elsewhere and both original lerp endpoint checks. An
ordinary call still observes depth, cancellation and current selection.

| Median ns, installed to Script trial | VM | JIT | AOT |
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

Defaults are constant trait definitions with no need for an adapter.
Both VM and JIT benefit. JIT can even eliminate dead arithmetic in this
loop. The deliberate tradeoff is the cost of 65,537 AOT entries instead
of one when repeatedly constructing a default. Retain the actual call
until NI09 can prove the lifetime of ordinary callees. Keep String
construction in Runtime for allocation and quota handling. Retain integer
min/max and emptiness under their installed scalar contracts. Retain
Std math under the selectable provider. The measurements do not justify
duplicating provider policies or assuming its identity offline.

Use the [registered sets](../crates/kagari-runtime/src/native/bundled/core/character.rs)
for all eight ASCII predicates. A constant Rust evaluation supplies two
words per predicate, shared by the prepared VM operation and embedded as
immediates by Cranelift. Test membership only below 128. For example,
U+00C1 must fail even though the shift selects the same bit as A.
Validate vertical tab and form feed independently. Width queries share
one lowering with different scalar thresholds. Keep explicit char to
u32 conversion since a numeric cast cannot replace it.

The first trial generator saw stale embedded sources. Rebuilding both
source crates and regenerating Core before Std restored exact selectors.
Two tests compiled during publication saw mismatched platform pairs.
Both passed after recompilation against the completed images. Export,
independent bytecode, swapped or stale provider rejection, actual JIT,
stripped AOT and reload tests sampled the affected boundaries.

#### NI06 range moves and final comparison

The first final comparison exposed an extra cost on the JIT Buffer
copy path (13.04 to 15.04 ns for a 64-byte overlap). Both routes use one
leaf, but staging and resolving two kinds of move in that leaf remains
unnecessary. Offline array copy still made 4096 general calls. The
[linked invoker](../crates/kagari-runtime/src/native/binding/link.rs)
now supplies a store for CopyWithin and Buffer copy with a nonzero
root-free physical width. Moving projection to this owner also kept the
binding module below the structure limit. As in Rust 1.100.1's
[overlapping copy](https://doc.rust-lang.org/std/ptr/fn.copy.html),
the [lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs)
moves the physical bytes, including vacant slots. The verified storage
layout proves width. Check both dynamic lengths before computing addresses.
Use the context's memmove entry so that an offline DLL carries no host
address. No writes precede either check. There is no replay after commit.
Managed slots stay with Runtime. Tests cover a distinct destination,
zero count at both ends, overflow, aliasing, original fault propagation
and unchanged state after rejection. See the [JIT contract](spec/jit.md).

##### Same-machine replay

Use the [corrected baseline](#ni05-text-and-storage) and [NI01 protocol](#ni01-local-control).
The single change after final timing was moving the same projection
methods to the link module. All nine timing sets and six diagnostic sets
ran on both revisions. Each timing set checks results and observed routes
on the same exported bytes. No interpreted entries appeared in either
compiled route. These are warm medians in ns per iteration (before → after).
Other sizes and corpora are sampled below. Small differences need repeated
processes to interpret. Names follow the [scalar](../benchmarks/examples/intrinsics/scalar.kgr)
and [memory](../benchmarks/examples/intrinsics/memory.kgr) inputs. The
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
| imin_gen | 61.70 → 62.18 | 0.80 → 0.82 | 176.59 → 173.90 |
| rotate_gen | 94.98 → 92.94 | 0.79 → 0.77 | 171.38 → 169.15 |
| saturate_gen | 74.22 → 79.18 | 0.97 → 0.98 | 175.15 → 180.61 |
| clip_gen | 70.48 → 74.48 | 207.04 → 0.84 | 179.65 → 178.85 |
| wrap_lib | 75.66 → 49.95 | 72.91 → 0.75 | 72.89 → 1.01 |
| wrap_fn | 74.37 → 77.83 | 0.77 → 0.75 | 170.58 → 170.03 |
| wrap_expr | 49.63 → 53.80 | 0.76 → 0.76 | 1.24 → 1.26 |
| checked_lib | 132.83 → 134.67 | 79.99 → 77.82 | 246.75 → 250.09 |
| checked_fn | 63.27 → 64.34 | 0.84 → 0.83 | 173.65 → 173.60 |
| checked_expr | 37.76 → 42.46 | 0.82 → 0.81 | 1.21 → 1.22 |
| fclip_lib | 73.20 → 48.45 | 68.72 → 1.07 | 69.50 → 1.39 |
| fclip_fn | 75.23 → 77.15 | 1.01 → 1.02 | 174.53 → 179.49 |
| fclip_expr | 48.81 → 54.62 | 1.05 → 1.00 | 1.36 → 1.38 |
| clip_valid | 66.68 → 67.75 | 0.82 → 0.80 | 174.53 → 185.07 |

| dynamic · ns per iteration | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| dynamic_guard | 68.72 → 72.35 | 190.82 → 0.95 | 173.63 → 171.04 |
| dynamic_lib | 69.32 → 45.28 | 64.68 → 1.03 | 65.63 → 1.44 |

| mixed · ns per iteration | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| bytescan | 2,155 → 1,494 | 1,827 → 9.64 | 4,017 → 2,460 |
| charscan | 2,352 → 1,363 | 2,388 → 23.17 | 4,244 → 2,019 |
| tokens | 2,273 → 1,588 | 1,826 → 9.91 | 4,001 → 2,506 |
| boundary | 103.52 → 43.77 | 70.68 → 2.29 | 123.07 → 2.56 |
| length | 44.04 → 16.50 | 0.49 → 0.46 | 54.83 → 0.64 |
| count | 51.90 → 21.53 | 70.12 → 6.03 | 69.39 → 6.05 |
| prefix | 64.09 → 31.66 | 66.06 → 2.59 | 65.50 → 2.34 |
| suffix | 65.60 → 32.03 | 66.38 → 3.30 | 66.26 → 3.08 |
| compare | 69.34 → 72.90 | 198.41 → 199.66 | 180.13 → 178.56 |
| search | 186.40 → 189.70 | 303.30 → 303.54 | 249.34 → 252.29 |
| split | 2,047 → 1,623 | 1,257 → 976.02 | 2,924 → 2,088 |
| lines | 1,370 → 1,170 | 1,345 → 1,228 | 1,994 → 1,720 |
| slice | 176.15 → 121.83 | 123.71 → 127.86 | 229.18 → 121.07 |
| concat | 2,512 → 154.59 | 2,474 → 271.90 | 4,553 → 394.53 |
| interpolate | 158.86 → 122.95 | 181.49 → 173.36 | 234.86 → 175.05 |
| append | 975.49 → 243.99 | 911.01 → 250.17 | 1,564 → 611.48 |
| growth | 1,210 → 246.66 | 911.77 → 251.27 | 1,572 → 599.68 |
| arraycopy | 58.94 → 35.55 | 62.09 → 4.91 | 61.69 → 4.76 |
| buffered | 67.85 → 52.71 | 13.04 → 4.88 | 117.94 → 4.93 |

| large · ns per iteration | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| append | 67,618,450 → 227,200 | 70,639,600 → 238,600 | 69,364,700 → 250,850 |
| growth | 78,855,600 → 339,800 | 70,939,200 → 335,350 | 69,882,000 → 356,650 |

| Other JIT sizes, ns | 1,031 | 32,768 | 131,072 |
| --- | ---: | ---: | ---: |
| imin_lib | 70.03 → 1.46 | 68.76 → 0.84 | 67.54 → 0.84 |
| clip_gen | 209.80 → 1.55 | 206.25 → 0.85 | 202.87 → 0.84 |
| clip_lib | 70.22 → 1.55 | 68.37 → 0.94 | 67.77 → 0.94 |
| sqrtval_lib | 1.46 → 1.55 | 1.25 → 1.22 | 1.21 → 1.23 |
| ascii_lib | 71.97 → 2.04 | 69.90 → 1.50 | 70.20 → 1.54 |
| empty_lib | 69.93 → 1.84 | 68.68 → 0.95 | 69.88 → 0.95 |

| Other corpora, ns | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| ascii bytescan | 1657.32 → 1086.04 | 1301.86 → 6.25 | 3115.41 → 1959.86 |
| ascii charscan | 2381.30 → 1324.73 | 2324.95 → 21.14 | 4214.75 → 1992.33 |
| ascii search | 187.04 → 185.55 | 307.13 → 298.61 | 249.78 → 242.33 |
| ascii split | 2066.58 → 1636.08 | 1256.52 → 970.70 | 2932.64 → 2067.70 |
| ascii append | 778.44 → 247.19 | 723.27 → 244.38 | 1360.86 → 666.31 |
| ascii concat | 2117.51 → 160.69 | 2052.73 → 267.73 | 4039.87 → 402.81 |
| emoji bytescan | 2696.75 → 1774.27 | 2260.40 → 11.77 | 4993.02 → 3002.76 |
| emoji charscan | 2346.95 → 1337.60 | 2421.19 → 22.53 | 4343.63 → 2077.03 |
| emoji search | 186.94 → 186.69 | 317.77 → 290.50 | 252.10 → 247.93 |
| emoji split | 2046.48 → 1638.09 | 1272.58 → 999.54 | 2863.01 → 2062.48 |
| emoji append | 1187.23 → 250.05 | 1113.74 → 241.77 | 1794.65 → 684.94 |
| emoji concat | 2914.23 → 152.32 | 2882.72 → 265.55 | 4875.51 → 390.85 |

The [supplemental trial](../benchmarks/examples/intrinsics/migration.kgr)
compares 013d336b2 with the final implementation, both at 65,536.

| Migration control, ns | VM | JIT | AOT |
| --- | ---: | ---: | ---: |
| zero | 41.20 → 34.07 | 65.21 → 0.22 | 64.57 → 161.59 |
| nul | 53.19 → 43.42 | 63.28 → 0.31 | 64.10 → 160.04 |
| blank | 116.97 → 109.15 | 107.80 → 111.82 | 107.72 → 110.72 |
| space | 63.01 → 31.80 | 68.57 → 0.88 | 69.29 → 1.24 |
| width | 62.49 → 31.74 | 67.17 → 0.61 | 68.73 → 0.82 |
| angle | 53.74 → 54.59 | 67.39 → 68.64 | 67.77 → 68.28 |
| blend | 60.31 → 60.74 | 69.55 → 69.13 | 71.28 → 72.38 |

For guarded clamp the original JIT ran 65,537 compiled entries. The
final hot path runs one, including with runtime bounds in the dynamic
control. Ordinary reloadable AOT helpers still take 65,537. Scalar
min, clamp, rotate and ASCII digit drop from 65,536 general Native calls
to zero across all engines. The sin control still invokes its provider.
The checked control still constructs results and unwraps them. Mixed
search and comparison show no consistent speedup across engines.
The selector, ordinary calls and escaping result costs described above
remain. The final copy lowering removes the intermediate JIT regression
and leaves two AOT general calls for Buffer construction and initialization
in the entire run, with none in the copy loop.

##### Throughput and storage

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
| mixed arraycopy | 1.086 → 1.800 | 1.031 → 13.043 | 1.037 → 13.443 |
| mixed buffered | 0.943 → 1.214 | 4.909 → 13.107 | 0.543 → 12.976 |

| JIT diagnostic | Native | Helpers | Objects | Allocated B | Copied B | GCs | Last live B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| mixed bytescan | 45056 → 0 | 45090 → 1 | 4096 → 0 | 131072 → 0 | 0 | 0 | – |
| mixed charscan | 98304 → 0 | 98339 → 1 | 4096 → 0 | 131072 → 0 | 0 | 1 → 0 | 0 → – |
| mixed search | 4096 | 8193 | 4096 | 65536 | 0 | 1 → 0 | 0 → – |
| mixed split | 36864 → 20480 | 36965 → 20581 | 32768 | 638976 | 32768 | 2 → 3 | 48 |
| mixed lines | 20480 → 16384 | 32835 → 28740 | 24576 | 458752 | 40960 | 2 → 1 | 32 |
| mixed slice | 4096 | 4097 | 4096 | 81920 | 36864 | 0 → 1 | – → 0 |
| mixed concat | 98304 → 0 | 110642 → 12289 | 12288 → 8192 | 393216 → 262144 | 180224* → 90112 | 2 → 1 | 32 |
| mixed interpolate | 0 | 12289 | 8192 | 262144 | 94208 | 1 | 32 |
| mixed append | 45057 → 4097 | 45059 → 4099 | 2 | 45096 | 45056* → 45056 | 0 | – |
| mixed growth | 45070 → 4123 | 49186 → 8238 | 15 | 90536 | 90101* → 90101 | 0 | – |
| mixed arraycopy | 4096 → 0 | 4097 → 1 | 1 | 128 | 262144 | 0 | – |
| mixed buffered | 0 | 0 | 1 | 128 | 262144 | 0 | – |
| large append | 2097153 → 3 | 2097161 → 10 | 2 | 2097192 | 2097152* → 2097152 | 2 | 2097160 |
| large growth | 2097155 → 7 | 2097159 → 11 | 4 | 3145792 | 3145728* → 3145728 | 1 | 1048616 |

Single values were unchanged. A dash means no collection. Counts include
setup inside each measured invocation. Asterisks include scalar byte
writes inferred from the same input and initialized prefixes. They are
invisible to the bulk counter. Concatenation used to stage both inputs
and then snapshot the result. The final flat join writes each output
byte once. Prefix doubling, capacity and payload are unchanged in append.
The three engines still allocate two objects (2,097,192 B) for reserved
large append or four (3,145,792 B) on growth. The last collection samples
the live heap at collection time. VM and AOT each retain 4096 cursor
allocations in bytescan and charscan. Both also save 4096 objects in
concat. Split and lines retain 20,480 and 16,384 allocations in VM and
32,768 and 24,576 in AOT. Each engine moves the same 262,144 bytes with
one managed allocation per 4096-iteration array or Buffer run.
GC phase can change when preceding cases allocate less. These samples do not estimate lifetime peaks.

##### Setup and size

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
The scalar KBC was 32,759 B after NI05. Adding Script defaults grew it
another 1,331 B. The wider trial with 45 Script replacements produced
37,291 B. The eight standard KBC images together grew from 225,959 B
to 233,677 B (Core 29,321 to 30,381 B). The mixed package and DLL shrank. No uniform code size or
startup improvement is claimed.

##### External demos and acceptance

Same [local snapshot and offline resolution](#ni01-local-control) in both
runs. Matched all 15 Rust and 59 KGR files byte for byte with the external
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

Final local checks passed on Windows x64. The focused tests sampled
source-free admission, provider mismatch, reload, GC, overlapping moves,
failed stores, cancellation, fault sites and machine execution. Repeated
the copy tests with cancellation enabled. The cliff probe checked 672
pairs and 192 taken cases across 8,320 JIT runs. The embedding reload
check passed. Structure checked 1,981 Rust files with zero violations.
Formatting, workspace Clippy with warnings denied and diff checks passed.
CI owns workspace tests and exhaustive feature and platform combinations.
There are no execution measurements here for static LLVM, other operating
systems or other architectures. Rebuild disposable bundles and caches
before using the new context or provider images.

#### NI07 scalar math

At `be6d400a6` one `x.sin()` in a loop crossed the typed callback
boundary on each iteration. Register the closed sin, cos and tan operations
at both widths through the same [installed numeric adapter](../crates/kagari-runtime/src/native/binding.rs)
as sqrt. The [Exec implementation](../crates/kagari-exec/src/numeric_exec/method.rs)
has no captured state, Host authority, allocation, GC, faults or reentry.
VM uses the selected scalar window, including its normal argument cleanup
and cancellation checks. [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs)
calls the corresponding process-lifetime C function with one floating
argument and result after the existing call poll. The selected installation
owns eligibility. A name or a scalar signature alone grants nothing.
Standalone code never embeds a process address. Offline Core selection
cannot authorize optional Std, so reloadable AOT keeps its Runtime call.

[OpenJDK 17u C2](https://github.com/openjdk/jdk17u/blob/master/src/hotspot/share/opto/library_call.cpp#L1551-L1562)
uses a leaf runtime call without memory effects for selected math.
Kagari needs the actual installed provider and width, retains ordinary
Compact dependencies and does not replace special domain policies such
as powi. No new VM context fields, imports, or public callback ABI.

One before/after run of the [NI01 driver](../benchmarks/examples/intrinsics/measure.rs)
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

#### Later intrinsic work

| Phase | Integration and decision |
| --- | --- |
| **NI07 · After 04** | [Measured scalar math](#ni07-scalar-math) uses closed installed leaves in VM and JIT. Keep effectful services and offline Std calls on their Runtime paths. |
| **NI08 · Steps 24–26** | Follow checked_add through unwrap_or, overflowing pairs and iterator results. Eliminate proven nonescaping temporaries through [value layout](implementation-roadmap.md#value-layout-and-allocation). Measure escaping controls separately. Recheck VL5 controls without introducing a Native-only representation. |
| **NI09 · Alongside 28** | Evaluate ordinary cross-function AOT expansion separately from NI02. Compare static and reloadable builds. Preserve [current inner calls](spec/module-activation.md#live-installations-and-call-selection) from retained closures, Futures and admitted frames. Include a changed callee and an unrelated update. Keep rebindable edges wherever assumptions can expire. |
| **NI10 · At 30** | Recheck integrated execution, build costs, memory and reload. When the demo repository is available, pin its revision and inputs for ray-craft (pixel math), planck-2d and neon-pinball (physics), arena-sim (concurrent ticks) and mini-sql (text and allocation). Report external coverage separately from repository controls. |

#### Implementation precedents

The [OpenJDK 21 comparison](#standard-library-native-calls) motivates
selection by operation identity. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/inline/inl.go#L503)
accounts for calls left inside an inlined body. Kagari additionally needs
recoverable managed state at those calls. [Rust 1.85](https://github.com/rust-lang/rust/blob/1.85.0/library/alloc/src/string.rs#L1099)
appends a byte slice to owned storage. Kagari must preserve managed access
and polling. [.NET 9 ReadyToRun](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/coreclr/botr/readytorun-overview.md#version-bubbles)
permits optimization within jointly updated assemblies. Kagari's existing
[reload scope](spec/module-activation.md#reload-scope) defines which
implementations stay fixed. No new package opt-out follows from that analogy.

### Scope of the shared optimizer

Place each proof at the earliest stage where its assumptions hold. Use
the existing crates and the two existing SSA representations. Keep the
interpreter independent of source analysis and native code generation.
Like [rustc MIR passes](https://rustc-dev-guide.rust-lang.org/mir/optimizations.html),
optimize typed operations before code generation. Kagari's retained
callers can outlive the callees used during compilation, so only facts
that survive compatible updates can justify permanent rewrites.

| Lifetime | Owner and decision | Consumption |
| --- | --- | --- |
| All compatible installations | MIR rewrites stable field chains, local memory accesses, private constructors and loop control when the language and declaration contracts suffice. Reverify the transformed program. | Every engine gets the resulting Compact operations. |
| Fixed infrastructure | The installation [validates the assumed library implementations](#fixed-infrastructure-across-updates). | Reuse proven behavior across compatible updates. Treat user callbacks and generic dependencies separately. |
| Exact verified product | Bytecode verifies operands, control flow and access. Derive reusable call summaries and use facts here. Exec owns the shared executable contracts. | VM preparation and native projection consume the same proven inputs. |
| Selected implementations | The linker binds actual targets, layouts and providers. Resolve effects against all dependencies used by the proof. | VM selects prepared operations. Native optimization specializes the projected graph. Recheck on adoption or use the checked route. |
| Native compilation | Codegen analyzes definitions and uses exposed by expansion. Each producer selects profitable expansions, physical roots, ABI, recovery maps and machine code. | Cranelift JIT and LLVM AOT may choose different code for the same proven operation. |

After lowering, leave generic folding, GVN, LICM, SROA of lowered storage,
unrolling, vectorization, instruction selection and register allocation to
the backend where supported. Start LLVM at O2 and compare O3 on matched
inputs. Avoid expanding a call twice.

Decouple [array facts and direct candidates](../crates/kagari-bytecode/src/native/jit.rs)
from `CallPolicy::Inline`, build-host configuration and the 128-unit budget.
Deliver the same use facts to canonical AOT and JIT. Apply target layout
constraints later. Charge expansion only for work it duplicates. Audit the
[32-fact MIR edge cutoff](../crates/kagari-mir/src/passes/memory.rs)
and [shared range analysis](../crates/kagari-codegen/src/compact/guards.rs)
with paired controls before changing budgets. A local analysis miss must
leave a correct checked operation.

### Calls and effects

Preserve every ordinary call through planning, including its target identity,
arguments, result, effects and failure PC. Compute summaries over recursive
groups to a conservative fixed point. Track allocation, collection, traps,
reads and writes by region or argument, reference retention, Host access,
reentry and suspension independently. Join all possible targets of an
unguarded indirect call. An unknown target needs conservative effects.
A checked add can trap without collecting. A nonallocating helper can reenter.

For `a = node.value; calculate(x); b = node.value`, reuse the first load only
when the call and intervening operations cannot write the location through
any alias. An installed arithmetic-only callee can justify that proof until
its binding changes. An ordinary successor may call a Host or allocate.

Choose inlining by expected benefit, growth, register pressure, recovery
cost and compilation time. Keep a callable edge when the budget runs out.
Test both cold-site placements at 128/129 calls. A local expansion limit
must never disable unrelated private calls. Preserve once-only argument
evaluation and the original slow operation on a guard miss. Never replay
a committed write or Host callback.

In [HashMap probes](../library/std/std/collections/hash.kgr), consider
eliding a temporary guard only after proving that the entire probe,
including equality on collisions, cannot reenter or expose the guard.
Retain pre-existing write exclusions and the same-table trap for user
callbacks. Recheck proofs on adoption if a selected implementation changes.

### Loads, loops and allocation removal

- Prove representation, nullability, tag, alignment, mutability and lifetime
  separately. A reference slot can carry a niche or inline value. Use direct
  offsets only for a proven layout. Preserve immutable storage and Host
  retention rules. Apply [Cranelift memory flags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/memflags.rs)
  and LLVM attributes only when their individual preconditions hold.
  A readonly view can alias a writable one. The [collector](../crates/kagari-runtime/src/heap/storage.rs)
  changes mark bits in large object headers. Neither an entire header nor
  every field reachable through a readonly view qualifies as immutable.
- For `sum += node.scale * arr[i]`, use dominance, induction variables,
  ranges and alias analysis. Hoist a load only if its value is invariant
  and entry evaluation cannot create a fault on a zero-trip path. Prove
  the base, length, signedness, start, stride and overflow for every access.
  Prefer dominance and simple lower bounds. Duplicate a hot loop only
  when a measured benefit justifies a guard and an ordered checked copy.
  Keep checked multiply/add failures, completed writes and cancellation
  points. Confirm vectorization in the final code.
- After inlining, classify escape, decide whether identity or observation
  requires a material object, then replace eligible fields with SSA values.
  Consider shared captures, dynamic receivers, Host exposure, exceptional
  exits and Native destruction. Keep an object when any required
  materialization cannot be provided. Admit every remaining allocation.

Reuse [existing MIR constructor elimination](../crates/kagari-mir/src/passes/memory/constructors.rs)
first. Then handle new local objects exposed by inlining, especially
iterators and wrappers. Defer a general connection graph until escapes in
real workloads justify it. P0-4 retired the VM micro-evaluator. Preserve
the canonical [frame handoff](../crates/kagari-runtime/src/vm/call.rs).

For Cranelift 0.137.1, measure target optimization independently
of the shared proofs. [Pure e-graph loads](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inst_predicates.rs#L45-L57)
require `readonly`, `notrap` and `can_move`. Prove speculative movement
separately. A load safe only after an index or representation guard must
stay dominated by that guard.

## Execution contract

### Call depth and storage

**Decision. Remove the logical call-depth limit across the interpreter,
JIT and AOT.** Delete [`RuntimeLimits.frames`](../crates/kagari-runtime/src/vm.rs)
and its default of 4096. No replacement setting, feature or compatibility
mode. An inlined call spends no fictitious frame credit. With enough real
storage, a recursion crossing the old threshold can continue. The number
of calls that fit can vary with backend, optimization and platform.

Keep the existing execution storage byte limit and managed heap quota.
The [SDK migration](#runtime-limits-api-migration) names these
`max_stack_bytes` and `max_heap_bytes` respectively.
Check actual [Scratch](../crates/kagari-runtime/src/vm/scratch.rs) capacity,
including materialized frames, bank growth and retained images. A frame
index used to find roots or report a fault remains valid bookkeeping.
Do not charge synthetic frames for eliminated calls. Preserve independent
conversion bounds, diagnostic truncation and cancellation.

Protect the embedding thread before consuming unsafe stack space. Derive
headroom from final code, including large leaf frames, spills, outgoing
arguments, adapters, helpers, synchronous reentry and target probes. A
first IR block may run after the machine prologue. Use a proven pre-entry
bound or a target-supported early guard, covering every recursive cycle.
Unknown bounds must block unsafe entry. Report real exhaustion and unwind
owned state. Do not require the same recursion count on different backends.

The [packed guard](../crates/kagari-exec/src/jit.rs) separates inactive
bindings from active ones with zero spare capacity. Retained or observed
code cannot substitute. [Pending PCs](../crates/kagari-runtime/src/vm/jit.rs)
use the high end of spare Scratch frame storage. Each pending edge
reserves a whole slot. Reading the next PC before writing the next
caller from the low end preserves the unread suffix because a frame
holds at least one PC. The [private return protocol](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
distinguishes unpublished success from published completion and
failure. Only unpublished success can reuse the caller's previous
root base and depth without a Runtime transition.

### Entry and private calls

Keep the checked platform C adapter for Rust, interpreter transitions,
cross-backend and ABI-incompatible cross-image calls. Two JIT images
using the same platform leaf ABI may bind a typed unframed entry
directly under the [retained contract](#na03-managed-leaf-inputs).
Bind each entry to an exact signature,
target, artifact, helper contract, code owner and compatible context layout.
Keep the existing result channel and status at the external boundary until
its consumers migrate together. Validate AOT manifests before trusted load.

Inside an owned compilation, pass scalar and managed values directly when
profitable. A private entry may return a value and status in registers.
[Cranelift Fast](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/call_conv.rs)
and [LLVM fastcc](https://llvm.org/docs/LangRef.html#calling-conventions)
are backend choices. Never assume binary compatibility between them.
Route indirect calls through a compatible entry or adapter. Measure argument
moves, stack arguments, clobbers, spills and actual surviving calls.

Keep the platform convention as the control. The
[helper imports](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
use the target platform convention independently of the caller. In
particular, a [Windows x64](https://learn.microsoft.com/en-us/cpp/build/x64-calling-convention)
Rust callback expects RCX/RDX and caller-provided home space. A private
Fast call can use RDI/RSI. Recheck the [physical bound](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
before admitting machine tail calls. Require measured
gains on each target before selecting Fast.

A scoped native context provides the adopted dispatch bindings, leased
literals, helper entrypoints, allocation access, stack bound and optional
cancellation state. Keep failure state local to the invocation. A dedicated
context register is a per-target experiment. Restore the outer context on
reentry. No actor address or borrow may escape into an offline product.

### Faults, diagnostics and cancellation

Propagate failure through a cold status path. Preserve exact body, word PC,
sub-operation, code lease and completed effects. Keep an immutable map from
final native PCs to verified origins, inline ancestry and optional root
maps. Define fault PC and return-address lookup separately for each target.
Record transitions between native segments, Rust and interpreted callers.
Keep [explicit backtraces](spec/error-reporting.md#explicit-script-backtraces),
physical frame limits on snapshots and self-tail elision distinct from
execution admission. No implicit backtrace on `Result::Err`.

Start with sparse call, safepoint and inline-origin records. Keep explicit
cold trap PCs. Capture each core and adapter's maps before discarding the
codegen context. Record each final `FuncId` address range separately in
the [JIT image](../crates/kagari-codegen-cranelift/src/jit/compact.rs).
The sum of code sizes is a footprint metric. It cannot establish contiguity.
For AOT resolve each range against final linked symbols.

Default execution counts Runtime entries only. Remove unconditional
[`direct_entries` updates](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
from private edges. Move exact counts to an explicit diagnostic build.
Update [SDK counter semantics](../crates/kagari-runtime/src/api/runtime.rs),
benchmarks and route assertions together. Compare Towers and Permute
with identical dispatch choices. Since P0-1, observation preserves private
calls. Inspect generated code independently of diagnostic counts.

Classify helpers by what can occur inside them. A proven nonpanicking leaf
can avoid a wrapper. Return expected failures as status. Contain Rust panic
inside every potentially unwinding helper or user callback before it crosses
a non-unwinding ABI. An outer catch cannot recover a panic escaping
[`extern "C"`](https://doc.rust-lang.org/nomicon/ffi.html#ffi-and-unwinding).
Preserve sticky failure and clean up loans, roots, guards and leases once.

Keep [automatic cancellation](spec/execution.md#opt-in-execution-cancellation)
off by default. When enabled, preserve checks at script calls, taken back
edges and potentially indefinite Native work. Cover inlining, recursion,
self-tail replacement, transformed loops and callbacks. A pure recursive
function may have no source loop. Keep Host lifecycle checks in both modes.
Narrow cancellation-related fast-path exclusions only where the same polls
and cleanup survive. Leave global debugger exclusions alone until a measured
debug workload warrants finer dependency tracking.

### Bindings and hot reload

Separate the checked declaration and application from the entry address.
Publish one coherent revision atomically. The [patch path](spec/bytecode/patches.md)
shares unchanged code and invalidates only affected backend assumptions.
Each actor adopts one view on outer entry or drive. Synchronous reentry
shares it. Another actor can still be finishing an older activation.
Follow [publication and adoption](architecture/runtime/reload.md)
and [call selection](spec/module-activation.md#live-installations-and-call-selection).

| Binding | Rule |
| --- | --- |
| Static | Fix proven targets for an installation that rejects updates. Coverage and fallback policy remain independent. |
| Current | Ordinary calls, named function values and ordinary methods use the actor's adopted implementation. Direct calls and inlining depend on all selected targets and their effects. |
| Retained | Created closures, cold Futures, admitted frames and queued invocations keep their selected bodies, providers, captures and type environments. Their inner ordinary calls select current code. |
| Dynamic | Resolve the receiver and applied interface or callable first, then use its selection rule. A cached address needs exact receiver and binding validity. |

In A, a closure adds 1 to `damage()`, which returns 10. In B, a new closure
adds 2 and `damage()` returns 100. Expect 11 before adoption, then **101**
for the A closure and **102** for the B closure. A stored interface must
also see the current ordinary method. A raw pointer to an old inlined body
or method cannot establish this.

#### Fixed infrastructure across updates

**Existing application enforcement and first-use integer evidence.** Apply the [reload scope](spec/module-activation.md#reload-scope)
before relying on a permanent implementation in [W2](native-runtime-workloads-plan.md#w2-remove-integer-iteration-overhead-at-the-source)
or any shared optimization.
Keep this check in installation and update admission, outside ordinary calls.
[Source replay](../crates/kagari/src/engine/source/inputs.rs) rejects edits
to packaged foundation documents. A [whole-graph replacement](../crates/kagari/src/program/reload.rs)
supplies its own verified program. Declaration compatibility alone cannot
establish that the Script bodies of Core, Alloc and Std are unchanged.

1. The linker establishes the trusted library origins and installed Rust
   providers. Use verified definitions and implementation evidence bound to
   those origins. A package name, signature, slot or candidate-supplied
   digest alone cannot grant fixed status. Keep ordinary third-party code
   reloadable even when the current build has no editable sources for it.
2. At [successor preparation](../crates/kagari-runtime/src/code.rs), admit
   new checked applications of the same definitions and cover retained
   demands. Changing a fixed implementation or its provider requires a new
   installation. Reject a mismatch before publication, preserving the prior
   image, handles, statics and replay state. Compare the fixed definitions
   independently of application-specific code, slot numbering and debug data.
3. Share the proof with typed lowering, verified Compact consumers and
   native planning. If lowering erases a call before linking, the artifact
   must still carry a verifiable dependency on the assumed implementation,
   or the transformation must wait for binding. Reuse only facts whose
   complete dependencies remain valid. Use the existing checked route
   when an optimization lacks proof.

**Exit.** Test a source edit and a stripped package or application successor
that changes a foundation body with the same signature. Reject both. Accept
a compatible third-party method change and a new generic application while
an old closure retains its captures and calls the updated method. Exercise
ordinary VM and actual JIT routes. LA06 covers Reloadable native successors,
including entry policy. Keep Static rejection independent. Verify the fixed
edge has no per-call version test and that changing a callback to collect
invalidates any dependent no-GC assumption.

**NA05-C admission checkpoint, 2026-12-17.** Changing the final
`Vec<i32>.size` load from length to revision kept the same signature,
field type and source anchors. Refreshing executable evidence, stripping
and reloading the package passed independent verification and used to
pass update preparation. Each product was internally consistent.

The [provider installer](../crates/kagari-runtime/src/native/bundled/installation/compact.rs)
now retains its exact verified Core, Alloc and selected Std module cohorts.
These restrict replacement. They grant no optimization rights.
[Binary admission](../crates/kagari-runtime/src/code/patch.rs) excludes
these owners even if the host requests them. A producer cannot replace
a sealed implementation by matching its signature. Source compilation
can request a new authorized application of an installed definition.
[Publication](architecture/runtime/reload.md) keeps stable cells and
existing callers without comparing complete instruction streams.
The [stripped control](../crates/kagari/tests/compact_composition/fixed_library.rs)
exercises this boundary.

**Integer protocol admission, 2026-12-17.** The
[Core generator](../crates/kagari/src/engine/bundled_image/compact.rs)
now includes actual direct iter and dynamic next calls for both bounded
ranges of every primitive integer. The compiler selects the implementations
before this synthetic root is stripped. Demand all 16 pairs in the
[image check](../crates/kagari/src/engine/bundled_image/candidate.rs).
Rebuild products referencing the old Core supplier, including Std images.
KBC and native ABI identifiers are unchanged.

Only installation of the [embedded, independently verified Core](../crates/kagari-core-image/src/lib.rs)
supplies reference bodies. The [comparator](../crates/kagari-runtime/src/code/fixed/ranges.rs)
starts at the actual iter target and the selected Iterator slot. It checks
the interface declaration, normalized applications and authors, signatures,
captures, canonical instruction streams, resolved layouts and transitive
direct, helper and vtable targets, including comparison and successor.
Range construction and bound reads still depend on independent verifier
and provider checks. Unknown operations or absent correspondence preserve
the protocol. Publication reestablishes the proof on each prior application
before accepting an update, covering retained callers and non-authored
dependencies. No lookup is added to an iteration or to ordinary entry.

[Stripped replacement](../crates/kagari/tests/compact_composition/fixed_library.rs)
changes the real i32 successor to add two, refreshes its evidence and
loads it independently. A new installation computes 11 + 13. An existing
unit-step installation rejects the change and retains 50. A compatible
user update yields 90 through the old closure and 190 through a fresh
one. See [W2](native-runtime-workloads-plan.md#w2-remove-integer-iteration-overhead-at-the-source)
for the shared execution plan, cost and limits.

**Remaining boundary.** Equality with the installed application proves
continuity only. Outside the witnessed protocol a previously unseen
instantiation lacks an independent pre-monomorphization recipe. Distinct
optimized instruction sequences for one application can conservatively
fail equality. A fixed caller still has replaceable inner targets.

#### Assumptions across publication

Use the [outer entry check](../crates/kagari-runtime/src/vm/publication.rs)
to select the image. Verify and link individual changes while admitted
executions finish on their own view. Apply the same rules to shared code
units and [backend dependencies](spec/jit.md#optimization-dependencies-across-patches).
Bound the lifetime of each optimization as follows.

| Assumption | Owner and validity | Action on adoption |
| --- | --- | --- |
| Fixed library implementations and Rust providers | Installation with [verified infrastructure](#fixed-infrastructure-across-updates) | Reuse independent facts. Recheck selected user callbacks, trait methods and type environments. Machine addresses still require leases. |
| Existing signatures, field order, types and writeability, existing trait relationships | Installation under [compatible declaration changes](spec/module-activation.md#compatible-declaration-changes) | Check at publication. Resolve physical offsets for each target layout at link time. A stable field layout needs no per-access version check. New receiver types can still appear. |
| Addresses, native ABI, maps, literals and type environments | Exact linked image and its leases | Keep the defining owners alive. Bind ordinary callees through the adopted image. |
| Purity, writes, allocation, collection, escape and inline results | Optimizer for the selected bodies and all transitive dependencies used in the proof | Revalidate affected facts for the successor. Use an old specialization only while all its assumptions hold. |
| Concrete receiver, availability of Host loans and object identity | Actor and active scope | Guard dynamic inputs at use. A matching image alone proves none of them. |

Within one adopted image allow inlining, constant propagation, escape
analysis, scalar replacement, devirtualization and loop optimization on
the same evidence as for fixed code. Proven ordinary edges need no epoch
load. Publication must leave unrelated fast paths eligible.

For example, if v2 changes a pure `damage` to call a Host function that
can collect, an old caller must discard both the old inline result and
any proof that live references need no roots there. Changing only the
address would leave an unsafe caller. Compile a general retained route
with conservative call effects where the future target is unknown.

#### Native routes after adoption

| Executing body | Required path when the ordinary target is native |
| --- | --- |
| Current | Bind once for the adopted image. Inline or use the private native ABI when proven. |
| Retained, cold or newly resumed | Keep the original captures, provider, literals, types and PCs. Bind an ABI-compatible current entry at admission or call through an adopted slot. A pure edge must avoid a Runtime round trip per iteration. |
| Retained, hot JIT | Specialize on demand against current dependencies when needed to meet the [retained budget](#hot-reload-acceptance). Reuse the shared optimizer. Report preparation and first use separately. |
| Retained, offline AOT | Ship a valid retained entry in the defining library. It can call current entries through slots without a compiler on the server. Measure surviving indirect calls and lost inlining separately. |

A JIT specialization belongs to the exact retained body and environment
layout, adopted bindings and ABI. Keep captures as runtime inputs. On
the next adoption, stop selecting stale variants, use the general route
until a valid one is ready and release superseded code after its last
user. Do not accumulate variants for every historical image pair.
Preserve scheduler-owned continuations. Select any permitted interpreter
fallback before entry. Never restart a partly executed function.
Native acceptance requires compiled retained bodies and current callees.

Keep the [staged publication and separate dispatch](jit-v2-architecture-design.md#installation-selection-invalidation-and-ordinary-calls)
lesson from Erlang/OTP 27.3.4. Kagari also selects current ordinary calls
within the same module. Exclude live instruction patching, OSR, general
deoptimization, additional compilation tiers, object migration, a second
SSA pipeline and fine-grained whole-program invalidation from this plan.
[NA05 P0](#na05-p0-tiered-jit-publication) repairs publication and
scheduling in the existing optional background JIT. Its measured coverage
gap justifies this change in scope. Keep the current tier selection API.
Reconsider other mechanisms only against a measured miss and a simpler
matched alternative.

### Async native lowering

**Intermediate delivery through NA07.** Async bodies and resumes may
still run in the interpreter.
Eligible synchronous helpers can already execute natively. Record this as
mixed execution. An interpreted state machine calling a compiled helper
does not satisfy native async acceptance.

**NA08 delivery and NA09 acceptance.** Define the shared continuation
contract and compile async functions, blocks and closure bodies with
Cranelift JIT. Lower verified entry, await and resume operations once in
the shared compiler. LA owns [LLVM entry and resume emission](llvm-aot-design.md#compiled-async-state-machines).
Runtime retains the [driver](../crates/kagari-runtime/src/vm/driver.rs),
ready queue, wakeups, task ownership and [parked state](../crates/kagari-runtime/src/vm/parking.rs).
Keep ordinary synchronous calls free of a suspension protocol.

- Constructing a cold Future selects its body without starting it.
  Enter compiled code on first drive. Continue through an already-ready
  await without yielding, saving a continuation or repeating the operand.
- On a pending await, save a verified resume state, live values and roots,
  the awaited operand independently of local liveness, provider and code
  leases, type environment, cancellation and error provenance. Return to
  the scheduler. No machine frame, stack pointer or Rust loan survives
  suspension. Trace parked roots independently of active stack maps.
- On wake, validate the actor and restore the selected state exactly once.
  Resume the retained body with its literals and types. Ordinary inner
  calls use the newly adopted image. Preserve failure locations and release
  owned resources exactly once on completion, cancellation or failure.

**Acceptance.** Use [the interpreter contract](spec/execution.md#owned-interpreter-driving)
as the oracle. Prove actual Cranelift JIT entry and resume PCs
on stripped input, with a ready await, multiple real suspensions, forced
GC while parked, external wakeup, failure and cancellation. Check a v1
Future resumed after v2 adoption calls the v2 helper without replaying a
pre-await write. Compare completion, ordering, roots, cleanup and actor
reuse. Report fallback separately.

## Managed storage and collection

### Value representation

Use the [verified representation](../crates/kagari-exec/src/abi/representation.rs)
and installed layout as the authority. Keep logical values independent of
the number of words at a particular entry. Test each transformation across
interpreter, native, heap storage and Host boundaries.

| Value | Candidate private form | Required evidence |
| --- | --- | --- |
| Ordinary struct | Managed pointer plus fixed field offset | Exact applied layout, initialization, access and write permission. A scalar replacement preserves shared identity when observed. |
| Tuple | Verified components or a protected aggregate location | Keep field order, aliases, transparent Host checks and root locations through calls and materialization. |
| Array | Managed base, count and element stride | Prove packed, reference or zero-sized storage separately. Keep bounds and index width even for zero-sized elements. |
| Optional reference or enum | Direct managed word, encoded tag, split components or checked box | Verify the niche and trace only active payload edges. Preserve nested states. A vacant managed slot cannot encode `None`. |
| Closure | Entry or adapter plus managed environment | Keep captures, body, type environment, literals and code lease alive. Trace the environment independently of the entry address. |
| Interface | Receiver carrier plus applied method table | Trace according to the receiver representation. Validate the slot and resolve current ordinary methods after adoption. |

For `towers(n - 1, ...)`, retain the checked subtraction and call origin.
Compare an unexpanded private recursive edge with the existing banked
route. Inspect actual argument moves, status branches and stores. A
noncollecting edge can keep values private. When a descendant can collect,
keep its callers recoverable under the following protocol.

### Root handoff before frame retirement

Use the [existing handoff fixture](../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
and [its assertions](../crates/kagari/tests/compact_jit/pending.rs).
In `retain(make(17), make(3), spare, divisor)`, the first result must live
through the second allocation. It remains live in the caller while
`consume` collects, even though it is absent from that call's arguments.
With divisor zero, `spare[0]` has already increased by 3. Report the
original division fault and preserve exactly one increment.

1. Keep the existing banks and pending chain wherever the replacement is
   incomplete. Only proven scalar paths without managed exposure may
   migrate independently. A collecting descendant still needs all callers.
2. At each collecting or reentrant edge, expose live caller references,
   partially evaluated arguments, exceptional successors and any base of
   a live interior pointer. Protect the last-use argument until the callee
   owns it, including admission failure. Protect the result before releasing
   callee roots. Reacquire growable bank addresses after callbacks.
3. Start with precise shadow slots for live roots at those boundaries.
   Nonmoving objects retain addresses. Calling conventions can still
   require saves and reloads. Preserve interpreter and parked roots,
   Native payload edges, active loans and cleanup independently.
4. Precise shadow slots may remain the long-term implementation. Attempt
   physical maps only for a measured residual cost. Require the same tests
   and an end-to-end benefit before replacing shadow slots.
   [Cranelift 0.137.1](jit-v2-architecture-design.md#cranelift-and-wasmtime)
   reports SP-relative locations at return PCs. Use typed final entries
   for 64-bit roots. The convenience `from_sp_offsets` constructor uses
   I32. Filter tagged values using the verified carrier. A last-use
   argument may be absent from its caller map. Evaluate [LLVM stack maps](https://llvm.org/docs/StackMaps.html)
   and [statepoints](https://llvm.org/docs/Statepoints.html) against the
   pinned toolchain. Translate each backend's offsets, saved registers,
   frame sizes and return PCs to roots using its own decoder. Track segment
   boundaries and code leases across Rust reentry. An FP chain alone cannot
   supply this information. Measure spills and map size.

Retire `Shadow`, `JitLink`, pending publication and return validation only
where their root, recovery, origin and cleanup obligations have moved.
Force collection and failures during handoff, nested reentry and return.
Verify exact results, fault locations, released state and actor reuse.

### Allocation on the existing heap

The [page allocator](../crates/kagari-runtime/src/heap/page.rs) uses
4 KiB pages, a 128-byte header and one stride per page. Marking computes
a slot index from that stride. A mixed-size 16 KiB bump range over four
ordinary pages would traverse page headers and break bitmap indexing.

First simplify the shared noncollecting [reservation leaf](../crates/kagari-runtime/src/heap.rs).
The active page already caches a free bitmap word and finds holes with
trailing zeros. Compare combining quota and pressure arithmetic with the
current leaf, preserving quarantine and a side-effect-free miss. Measure
[duplicate reference reads](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
before and after reservation. Remove the first validation only with proof
of initialization and the exact carrier. Compare spills if keeping values
live across the call. Likewise remove repeated [narrow store checks](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
only for proven canonical inputs, keeping Host and dynamic checks.

Then compare selective bitmap inlining on hot classes. The [prior trial](jit-v2-architecture-design.md#what-the-isolated-trials-rule-out)
gave 0.907× Storage and 0.920× CD elapsed but 1.068× Bounce. Keep refill,
last-slot transitions, closure bookkeeping and failure handling in Runtime.
Only prototype a per-class bump cursor if simpler options leave a measurable
cost. Reserve an exclusive contiguous run of free slots in one
page. For a 32-byte class, take one 32-byte slot if it fits, initialize the
final layout completely and publish before any safepoint. No other allocator
may reuse the run. Route holes, large objects, refill and uncertain layouts
through the existing checked allocator. Commit occupied slots and release
unused reservations before collection, sweep, actor teardown or transfer of
allocator ownership. Invalidate stale cursors and refresh after reentry.
[String rollback](../crates/kagari-runtime/src/heap/strings.rs) can replace
the active page without a collection. Settle reservations before any such
change. Use one actor-wide budget across classes and release idle credit
before rejecting an exact request from another class.

Reserve capacity within `max_heap_bytes` before handing it out. Track
unused reservations separately from live storage, avoid double charging
and return unused credit. When a full run does not fit, try a shorter run
or exact allocation, collecting when due. Enforce backing growth and the
hard limit even with tiny quotas. Keep GC pacing separate and preserve
allocation-driven collection, finalization and failure ordering.

Measure refill frequency, allocation traffic, pauses, wasted space and
retained bytes. A variable-size TLAB would need its own object-start
metadata, marking, sweeping and accounting design. Consider that change
only if the size-class experiment leaves a measured bottleneck. Keep
ordinary structs as shared references. No moving collector is required.

## Cranelift feasibility controls

At `d68388753` a standalone probe used Rust 1.100.0 on Windows x64,
Cranelift 0.137.1 with x86 and arm64 enabled, dev opt-level 1 for the
driver, Speed, verifier, unwind info and frame pointers for generated
functions. These are code generation and correctness observations only.

- Call a six-integer private core from a platform wrapper. Have it call a
  Rust helper with the platform ABI and return `(i64, i32)` through the
  wrapper's value out-parameter and status. WindowsFastcall and Fast each
  matched the Rust oracle for 10,000 inputs on Windows.
- In a separate two-i64-result function, mark an I64 reference live
  across an indirect platform call and dereference it afterwards. With
  Fast on the caller, the root was at SP+32 on Windows x64 and SP+0 for
  generated Apple ARM64. Making the argument a last use removed its map
  entry. Both emitted saves and reloads in the live case. Call-site
  `frame_offset` was absent even with frame pointers.
- Load the same immutable metadata word before and after the helper.
  With aligned, nontrapping, region-tagged loads, adding `readonly` left
  two loads. Adding `can_move` reduced this to one. Code size changed
  from 43 to 44 bytes on Windows and 60 to 52 bytes on Apple ARM64.

Apple ARM64 was cross-generated only. Recheck actual platform callbacks,
mixed-stack walking, GC, reentry and unwind behavior in integration.
These probes establish no throughput result.

## Migration and acceptance

These checkpoints take over the [JIT v2 review](jit-v2-architecture-design.md#acceptance-and-working-order).
Keep its reference studies, interpreter regression, scalar staging cliff,
retained dispatch gap and pending platform checks in scope.
Keep one production verifier and one shared native input. Check affected
LLVM consumers as contracts change under [NA06](#na06-llvm-integration).
[LA00–LA09](llvm-aot-design.md#implementation-and-evidence) can progress
independently. No new LLVM capability, packaging milestone or AOT
performance result is a prerequisite for NA acceptance.
Land D07 and D14 as independent semantic changes before optimizing the
affected operations. Refresh controls on both sides of each comparison.
Keep changes in language behavior separate from backend performance.

| Phase | Scope | Evidence required to advance |
| --- | --- | --- |
| NA00 | Freeze controls, coverage, workloads, machines and measurement protocol. Reproduce the [Windows reload baseline](#windows-reload-baseline) and isolate Scratch and changed work. Map current costs to owners. | Reproduce checked AWFY, hand-CLIF kernels and Go controls, both cold placements, rare arms, current and retained calls, and a stateful Host tick. Separate route counters from unobserved timing. Record the first lost fact for each selected case. |
| NA01 | Migrate D07 and D14 independently with spec, implementation and regression coverage. Build executable scalar and reference `NativeSsa` from verified operations. Track [proof lifetimes](#assumptions-across-publication) and suspension origins. Separate use facts and ordinary targets from expansion policy. | Compare source and stripped execution, including masked shifts and the D14 static update yielding 12. Exercise joins, late loop writes, overwritten slots, wrong hints and exact fault PCs. Measure preparation, memory, coverage and final code. Lower a real loop and surviving call through the production JIT. Begin effect and range analysis here. |
| NA02 | Remove frame quotas and move precise private counts to diagnostics in separate changes. Deliver private scalar calls with native argument passing and separate platform helpers. | Migrate specs, SDK and consumers together. Exercise real storage exhaustion, machine stack, reentry, recursion, cancellation and retained selection. Check 26/27 and 128/129 against an unchanged interpreter storage layout. Measure counters separately from ABI changes. Inspect surviving recursive and wide calls for interpreter staging and per-call version checks. Keep managed handoff intact. |
| NA03 | Introduce managed calls, precise shadow roots, code leases, fault metadata and mixed-stack transitions. | Pass the handoff case, Host panic and reentry, forced GC, diagnostic capture, v1/v2 closures, stored interfaces, queued and parked work. Demonstrate private managed calls and [cold retained calls](#native-routes-after-adoption) without per-call interpreter publication or Runtime dispatch for pure native edges. Remove superseded frame machinery on these paths. |
| NA04 | Lower proven field, array, callable and interface accesses. Simplify the shared reservation leaf before selective bitmap or cursor experiments. | Check [D03](#d03-field-stability) with all-`val` and mixed structs, alias writes, distinct identities, Host retention, mixed sizes, page boundaries, holes, tiny quotas and collection. Recheck allocation after publication. Compare Storage, Havlak, CD and allocation kernels including pause and memory costs. |
| NA05 | Follow the [execution order](#na05-execution-order). Establish efficient surviving calls and shared proofs before tuning expansion. Keep [tiered publication](#na05-p0-tiered-jit-publication) and retained binding controls. | Demonstrate reduced VM work with JIT off. Change a pure helper to one that collects and verify roots and effects. Compare surviving and expanded calls, checked and wrapping kernels, `map_std`, `vec_std`, `vec_each` and `vec_iter`. Check identity, side effects, trap order and code growth. Inspect emitted code for eliminated dispatch, allocations and checks. Retire duplicate proof paths after migrating all consumers, including the interpreter. |
| NA06 | [Integrate existing LLVM consumers](#na06-llvm-integration) with shared contracts. | Check source and stripped input, proof reuse, layouts, precise roots, call and fault handoff on supported paths. Preserve checked fallback and rejection. |
| NA07 | Close synchronous Cranelift JIT gaps for current and retained code. Remove temporary synchronous bridges. | Run the synchronous scorecard and sustained ticks. Meet the JIT [reload budgets](#hot-reload-acceptance) and first AWFY milestone. Report mixed async execution explicitly. Carry every remaining performance miss into NA09 with a measured cause or open hypothesis. |
| NA08 | Define shared continuations and deliver [Cranelift JIT async lowering](#async-native-lowering). | Prove native entry and resume on stripped input through real suspension, collection, cancellation, failure and v1/v2 adoption with current native callees. Keep synchronous edges free of suspension bookkeeping. |
| NA09 | Accept the integrated interpreter and Cranelift JIT. Retire migration bridges and obsolete paths. | Recheck the scorecard, [multi-update server run](#sustained-server-run), semantics, target ABI, mixed stacks, code retirement and affected NA06 contracts. Obtain independent and CI evidence under [closing the plan](#closing-the-plan). |

### NA06 LLVM integration

Keep the existing LLVM producer working as shared contracts evolve.
Use the [implemented LA paths](llvm-aot-design.md#implementation-and-evidence)
as the baseline. A change that breaks an already supported path blocks
the responsible NA checkpoint. Record missing LLVM features under LA.
Do not add placeholder interfaces for future lowering.

- **Input and analysis.** Trace source and stripped KBC through the same
  verifier and `NativeSsa` projection. Share call targets, effects, alias
  and range facts with their validity conditions. The [shared scheduler](../crates/kagari-codegen/src/compact/physical/call.rs)
  consumes checked facts for both producers. Use one internal contract
  and allow target-specific register and stack assignments.
- **Runtime and layout.** Recheck affected scalar calls, managed handoff,
  fields and arrays against the same linked VL decisions. Preserve live
  roots, exact fault PCs, committed writes and cleanup. For a shape
  outside existing coverage, verify the permitted fallback or required
  rejection. Never count an interpreted path as native execution.
- **Exit.** Compare supported coverage before and after the shared change.
  For example, the [stripped checked-add control](../crates/kagari/tests/compact_jit/scalar_cfg.rs)
  must keep the overflow check on the changed input and eliminate it
  on the three proven inputs in both projections. For a changed root
  contract, use the [existing managed handoff](llvm-aot-design.md#la04-effect-handoff-in-published-frames)
  and its failure controls. Distinguish IR, object and actual execution
  evidence. Keep required platform regressions open until verified.

LA owns additional instruction and ABI coverage, target linking, LLVM
optimization, Static and Reloadable deployment, library retirement and
compiled async execution. Keep their evidence and outstanding work in
the [LLVM plan](llvm-aot-design.md#implementation-and-evidence).

### NA00 baseline and attribution

Run on Apple M1 Max, 10 logical CPUs, 32 GiB, macOS 26.6.2 arm64.
Rust and Cargo 1.100.0, LLVM 23.1.5, Cranelift 0.137.1, locked workspace
Release with default build parallelism, SDK source, stdlib and eager JIT,
checked script arithmetic, cancellation off and normal GC. Serial fresh
processes, one driver thread, no affinity or thermal control. Save
[release workers](../benchmarks/README.md#jit-isolation-controls) before
changing the compiler. Keep diagnostics out of timed workers.

**Checked AWFY at `e6f933387`.** Repeat the [full protocol](jit-v2-architecture-design.md#full-checked-controls)
with Zulu HotSpot 17.0.7+7, default compilation, `-Xss16m`, rotating
engine order, two rounds, 30 warmups and 11 samples. Setup took 11.61 s
including 8.59 s Cargo and 1.79 s for 14 uncached KBCs with four producers.
Workers took 156.87 s. All 28 independent probes saw only JIT frames.
These probes disable private dispatch. Timings use unobserved execution.
Median process medians in ms, ratio of medians, then paired ratios.
Micro **2.020×**, macro **2.881×**, overall **2.293×**. All three exceed
the NA07 gates. The largest individual gaps are Storage and Havlak.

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

**Hand CLIF.** The frozen [reference suite](../benchmarks/tools/jit_reference.py)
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
open for SSA, effect and escape analysis. The [193-site pair](#na01-ordinary-calls)
separately demonstrates a surviving call.

**Go controls.** [Go 1.27.3](jit-v2-architecture-design.md#go-controls-at-the-nine-official-micro-sizes)
on darwin/arm64 with default GC and compiler flags. Four alternating pairs
per case with the saved checked worker, two warmups and three samples.
Separate full oracle runs and observed JIT routes passed. The local mean
is 1.316×. Keep [arithmetic, escape and layout differences](../benchmarks/suites/awfy/go/README.md#differences-that-affect-attribution)
visible. Go has no checked integer traps. Ordinary Storage carries three-word
slice descriptors. One pointer per slot changes allocation and traversal costs.

| Case | Go ms | JIT ms | Paired ratio | Range |
| --- | ---: | ---: | ---: | ---: |
| sieve | 27.330 | 33.803 | 1.241 | 1.223–1.243 |
| mandelbrot | 36.656 | 38.748 | 1.056 | 1.055–1.068 |
| nbody | 41.614 | 27.218 | 0.655 | 0.651–0.655 |
| queens | 10.419 | 22.468 | 2.158 | 2.123–2.190 |
| permute | 18.949 | 27.459 | 1.447 | 1.424–1.456 |
| list | 17.515 | 31.816 | 1.815 | 1.813–1.834 |
| towers | 13.694 | 46.439 | 3.394 | 3.316–3.582 |
| bounce | 24.615 | 24.857 | 1.007 | 1.004–1.016 |
| storage | 219.822 | 156.565 | 0.713 | 0.696–0.728 |
| storage, pointer control | 172.680 | 156.047 | 0.905 | 0.881–0.910 |

The pointer control is separate from the nine-case mean. For the 200-tree
Go cold-arm probe with five samples, 16 and 17 slots took 34.244 and
34.172 ms. Paired 17/16 was 1.002 (0.996–1.005).

**Stateful Host tick.** Use the [service driver](../benchmarks/tools/game_tick.py)
with seed 271, 128 players per actor, four alternating fresh processes,
16,384 warmups and 8,192 samples after the first tick. Single-threaded
actor batches, no reload during the run. Reuse the saved pre-D14 Kagari
worker with the fixed-actor harness and freshly built Java and Go peers.
Verify 64 ticks and final player states independently, including the
interpreter, then check every timed output against Rust. Times below
are medians across processes for an entire batch, in µs. The issued case
uses a revoked scoped handle before reset. Host enters with a live loan.

| Entry | Actors | First | p50 | p95 | p99 | Median max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| fixed | 1 | 20.604 | 1.750 | 1.959 | 3.812 | 22.542 |
| jit | 1 | 21.250 | 1.812 | 2.042 | 3.875 | 20.834 |
| issued | 1 | 18.312 | 1.792 | 2.042 | 3.896 | 39.854 |
| host | 1 | 24.542 | 2.167 | 2.417 | 4.167 | 23.438 |
| go | 1 | 0.375 | 0.208 | 0.209 | 0.250 | 0.438 |
| java | 1 | 288.729 | 0.875 | 1.042 | 1.105 | 10.146 |
| rust | 1 | 0.979 | 0.167 | 0.209 | 0.209 | 2.687 |
| fixed | 8 | 121.291 | 14.500 | 15.938 | 31.812 | 78.375 |
| jit | 8 | 35.083 | 14.938 | 16.416 | 32.312 | 53.125 |
| issued | 8 | 34.791 | 15.146 | 16.583 | 32.605 | 43.688 |
| host | 8 | 44.938 | 18.250 | 20.042 | 35.688 | 66.750 |
| go | 8 | 3.229 | 1.583 | 1.667 | 1.770 | 14.750 |
| java | 8 | 455.312 | 6.375 | 6.979 | 7.312 | 24.291 |
| rust | 8 | 2.438 | 1.375 | 1.458 | 1.542 | 16.230 |

Paired p50 ratios at one and eight actors were 1.024 (1.023–1.047) and
1.030 (1.023–1.035) for shared / fixed, 0.989 (0.977–1.000) and
1.015 (0.997–1.025) for issued / shared, 1.196 (1.182–1.209) and
1.222 (1.215–1.223) for active Host / shared. Active loans include additional
work. The [script](../benchmarks/examples/game_tick/world.kgr) traverses
shared players and crosses the scoped Feed interface. Keep call selection,
Host boundary and field access costs separate in follow-up. The full driver
also passed with the NA01 call changes. This short workload leaves the
[sustained server run](#sustained-server-run) open.

**Cold placements.** Use the [width and placement probes](../benchmarks/README.md#cold-sites-and-reload).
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

The rare scalar probe now reads every argument and checks the first leaf.
Nine locals move the boundary to 23/24. At 25, 26 and 64 all three
already take the slow route (145.94, 145.37 and 146.11 ms). The
[projection](../crates/kagari-bytecode/src/native/jit/calls.rs)
compares locals plus maximum outgoing scalars to the 32-word stage when
choosing a recursive target. Increasing an untaken arm from 26 to 27
removed all 1,092,163 private entries in the cold invocation. The recursive
PC alone then made 1,092,000 Runtime transfers. The solved reference case
kept 1,092,171 private entries at both widths. Preserve interpreter storage
in NA02.

For `op(value, delta)`, Compact preserves the checked target and both inputs.
[Projection](../crates/kagari-bytecode/src/native/jit.rs) reduces the
ordinary edge to a PC and argument window, then reads the instruction again
for substitution. With 128 earlier sites its expansion budget prevents
even a private call. The last-hot body has 128 Inline operations in both
products. PC 1023 of 128 sites emits guarded checked addition at +0x1830.
At 129 sites PC 1031 emits two stack stores, a Runtime `blr` at +0x1864,
status test and result reload. Text grows only from 12,988 to 13,000 bytes.
The first unobserved invocation transfers 15,000 times in both cases.
After two warmups the smaller transfers zero times at the hot PC and the
larger still transfers 15,000 times. Reversing placement retains 15,001
private entries in both warm runs, including calls to the enclosing step.
One pair was noisy. A loop-priority heuristic would put those cold sites
first. NA01 must preserve ordinary targets independently of expansion.

**Reload.** Repeating the [Windows protocol](#windows-reload-baseline)
on arm64 with the original worker gave 209.793× (208.051–211.937) for
old/fresh closures with different final additions. The following measurements
use the [matched handler](../benchmarks/examples/embedding_jit/reload.rs)
on the same engine. Both return 12,507,510. A separate update checks biases
10 and 20 with a changed helper. The unrelated update changes only main,
whose result must become 915. Keep the public call, checked arithmetic,
one actor per side and identical state inventory. Use the
[Scratch control](jit-v2-architecture-design.md#publication-admission-and-retained-code)
only for attribution. Four pairs, production/control order ABBA and reversed
actor order on even pairs. Time per invocation in ns. Setup medians for
production were 62.72 ms for v1 export, 9.08 ms load with JIT, 9.50 ms
update preparation, 90.71 µs publication, 14.92 µs adoption with first
call and 271 ns immediate repeat.

| Comparison | Numerator / denominator, ns | Ratio | Range |
| --- | ---: | ---: | ---: |
| Subscribed / fixed, one helper | 150.68 / 95.69 | 1.579 | 1.574–1.592 |
| Same, both borrowing Scratch | 151.16 / 153.85 | 0.994 | 0.976–1.001 |
| Subscribed / fixed, 5,000 calls | 3304 / 3239 | 1.019 | 0.999–1.065 |
| Same, both borrowing Scratch | 3301 / 3333 | 0.998 | 0.972–1.011 |
| Unrelated update / before | 3317 / 3307 | 1.002 | 0.999–1.025 |
| Repeated / one update | 3307 / 3295 | 1.004 | 1.003–1.006 |
| Current with old / fresh state | 3315 / 3303 | 1.001 | 0.997–1.020 |
| Old / fresh closure, one helper | 383.66 / 155.32 | 2.472 | 2.451–2.527 |
| Old / fresh closure, 5,000 calls | 552726 / 2603 | 212.383 | 206.651–215.642 |
| Same, both borrowing Scratch | 548954 / 2614 | 208.796 | 206.495–211.770 |

With [hand-written CLIF](../benchmarks/examples/raw_cranelift/kernels.rs)
at Speed and a header test, the inline, direct and preselected indirect
loops took 3.896, 6.321 and 6.272 µs (ranges 3.857–3.961, 6.259–6.440,
6.246–6.327). Their 96/112/120 bytes contain no call, a `bl` at +0x4c
and a `blr x23` at +0x50 respectively. The latter two call a 28-byte
checked helper. This isolates post-selection arithmetic and transfer.
The raw worker lacks actor entry, roots and recoverable faults.

The old 356-byte body still contains its v1 expansion. [Admission](../crates/kagari-runtime/src/vm/jit.rs)
correctly excludes it but also zeroes all private credit. Its miss stores
the argument, passes PC 6, calls Runtime at +0x100, checks status and
reloads the result. The independent trace counted 5,000 CallDirect
transfers from wire 17, 5,002 outer entries versus one fresh. This is
110.55 ns per iteration including entry and accumulation. Bind current
targets and their effects at admission in NA03. Granting the old image
ordinary credit would run stale code.

Unused Host registration ratios for direct arithmetic, calls, structs and
reference arrays were 1.005, 1.001, 1.001 and 1.007. Unchanged allocations
after/before publication measured 0.997 and 1.000. The mismatched direct
loop changed its addend and measured 1.494 (1.484–1.497). Keep it out
of the unchanged-code comparison. With the [tick protocol](../benchmarks/examples/game_tick/README.md#sampling-and-validation)
and four alternating fixed/subscribed pairs, production subscribed/fixed
p50 was 1792/1750 ns (1.024×) for one actor and 15084/14667 ns
(1.030×, 1.020–1.037) for eight. Both borrowing Scratch gave 1.000×
and 0.997×. All tick results and final states matched. Use the full
Host and language comparison separately.

**Design review.** From scratch we would keep independent verification,
installed binding authority and exact fault PCs. We would reject using
expansion quota, unrelated storage demand or a single credit word to
decide ordinary target availability. The measurements isolate three
different failures. No change to thresholds, interpreter banks or old
image permissions is justified.

**Checkpoint scope.** The benchmark-only change passed both observed
and ordinary release checks, including identical closure work, queued,
cold and parked owners, helper selection, 64-argument staging and all
eight placement/width probes. The 15 AWFY and matched driver tests,
structure, fmt, workspace all-target Clippy and diff checks passed.
The arm64 controls above establish the starting point for NA01.
Windows replication, Linux, full workspace tests and exhaustive platform
and backend coverage remain CI gates. The measured actor pair retains
one set of computations each. Many owners, real native resumes, sustained
updates and final deployment remain unverified.

### NA01 ordinary calls

[CallSite](../crates/kagari-exec/src/jit.rs) retains the binding, word PC,
evaluated window and exact destination in both canonical and eager input.
A current function, retained helper, module import, live closure and
interface contract name different owners. [Selection](../crates/kagari-bytecode/src/native/jit/calls.rs)
now consumes that information directly. The linker still resolves the
installed slot. Only actual expression copies spend expression budget.
Dynamic alternatives have their own bound. A shared machine edge spends
neither. The verifier's single-writer array count now reaches both consumers
regardless of build host. Existing physical eligibility, observation,
cancellation, GC and failure paths remain in force.

Go 1.27.3 [declines an expansion](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/inline/inl.go#L901-L919)
without losing the original operation. Its [late call forms](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/_gen/genericOps.go#L452-L460)
carry the target, evaluated values and memory before ABI expansion.
Kagari additionally needs lease-relative selection, fault origins and
rooted inputs. A projected index identifies a binding inside the verified
caller, never an address reusable after publication.

**Placement rerun.** Compare the saved NA00 worker with this checkpoint on
top of `14f436002` using the same KBC per pair and the [NA00 protocol](#na00-baseline-and-attribution).
This fixture has no shifts or static updates. All observed invocations
matched the expected JIT frame counts. Times are µs per 15,000 additions
with zero or one extra cold call. Routes come from separate diagnostics.

| Hot placement | Baseline 129/128 | New 128 | New 129 | New ratio | Range |
| --- | ---: | ---: | ---: | ---: | ---: |
| Last | 165.082 | 9.742 | 9.714 | 0.995 | 0.988–1.001 |
| Last, rare | 166.666 | 9.753 | 9.760 | 1.002 | 0.989–1.006 |
| First | 1.051 | 62.450 | 65.684 | 1.053 | 1.046–1.057 |
| First, rare | 1.050 | 62.276 | 65.720 | 1.051 | 1.045–1.061 |

At PC 1031 the second planner received a callable candidate and expanded
it. CLIF now branches to checked addition or a cold PC-preserving call.
Arm64 has the guard at +0x184c and `adds` at +0x1850. Text grew from
13,000 to 13,048 bytes. The observed invocation still took 15,000
transfers there. Both warm invocations took zero. The first-hot case kept
15,001 private entries and its existing placement sensitivity.

**Surviving edge.** The second planner can copy another 64 one-operation
blocks. The [extended control](../benchmarks/README.md#cold-sites-and-reload)
took 9.546, 22.327 and 23.462 µs at 192, 193 and 256 last-hot sites.
193/192 measured 2.337 (2.321–2.345). Both larger cases retained 15,001
private entries and one outer entry after warming. No Runtime publication
was needed. At 193 the extra work is now a real call.

Use the same 192 untaken branches, runtime marker and delta, checked
addition and 15,000 trips in [hand CLIF](../benchmarks/examples/raw_cranelift/kernels.rs).
Four fresh rounds per setting, alternating order, checked
batches of at least 20 ms, six warmups and eleven samples. Across three
optimization levels and two loop shapes, None with a latch measured
6.705 µs expanded and SpeedAndSize with a latch measured 14.122 µs
direct. Fix the latter before four further AB/BA pairs against the
normal JIT at 193. Median times 21.946 and 14.146 µs, paired ratio
**1.550 (1.532–1.569)**, above 1.25. Keep this open. The raw helper
aborts on overflow. Kagari must report the checked failure.

Both CLIF loops call one two-operand addition. Raw arm64 has a `bl` at
+0x152c, a 24-byte helper and a 6,220-byte caller. Kagari's private caller
is 19,604 bytes. It writes PC 1543 and advances pending depth before
`bl` at +0x2490, then counts the call, reads depth, tests status and
restores depth. The 48-byte helper returns extended data and control.
The [private ABI](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
emits publication work before it can distinguish a checked arithmetic
leaf from a collecting or reentrant child. Even the successful loop
executes it. Accurate failure remains necessary. Eager publication
bookkeeping and exact success counts are separate costs. The backend
also emits extra loop moves. These timings do not isolate individual
instructions.

**From scratch** we would keep verified binding identity and independent
expansion choices. We would not choose two serial expansion passes or
a pending frame for every noncollecting leaf. Do not move the cutoff
again. NA01 must carry actual SSA values and effect proofs through
the surviving call. NA02 owns physical staging, frame admission and
diagnostic counts. NA03 must bind proofs to selected code. The
32-word scalar restriction still applies to physical entry and remains
an open failure. The current projected windows and single-writer array
bindings are inputs to replace as each SSA consumer lands.

Fifteen projection tests cover the two budgets, large stage fallback,
owner-relative targets, exact root returns, joins and late overwrites.
Four Cranelift and two Runtime tests plus nine SDK JIT tests passed,
including parallel snapshots, current vs retained selection, reference
aliases, fault recovery and Host reentry. Three SDK call tests also passed
with execution cancellation enabled. Original, reload and new raw
oracles passed, as did structure, workspace fmt and all-target Clippy.
The Windows object test is target-gated. Windows and Linux execution
and full feature matrices remain CI responsibilities.

### NA01 array use facts

For `k = i & 7`, choosing between two different eight-element arrays
used to lose both lengths at the join. All three indexed operations
loaded the header and branched on every iteration. The verifier already
knows the complete write set, including hidden writes, and the reachable
success edges. [Use those facts](../crates/kagari-codegen/src/compact/guards.rs)
while the flow graph exists. Propagate literal extents through copies and
block parameters. A backedge replacing four elements with three invalidates
the first iteration's proof. A later unrelated overwrite cannot invalidate
an earlier use. The first version kept candidate ordinals in the seal.
[Shared projection](#na01-shared-projected-definitions) now keeps
only exact results at the uses. Dynamic repeat counts still use the
existing binding where valid. Neither fact identifies an object,
freezes elements or shortens a full-width index.

[Cranelift frontend 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/ssa.rs)
resolves uses through predecessor definitions without recursive Rust
calls. Here predecessors are already closed. Only unresolved uses in
bodies with literal arrays need the temporary graph. A parameter joins
pending, equal and unknown inputs to a fixed point. Limit optional
predecessor visits to the work already spent checking this body's flow.
An unfinished lookup becomes unknown without changing artifact admission.
The 16-bit literal count fits the verified word form. A wider optional
field grew every projected instruction from 40 to 48 bytes on arm64, so
keep the literal width and leave dynamic counts intact.

Replayed the [array experiment](jit-v2-architecture-design.md#entry-experiment-results-on-arm64)
against 9b9903c80 on the NA00 Mac with the same Release settings. Use
checked stripped inputs, fresh arrays A = [3,5,7,11,13,17,19,23],
B = [2,4,6,8,10,12,14,16] and C = B with 1 appended. Run two loops
of 250,003 iterations from zero with `a[k] = (a[k] + i) & 255` then
`sum += a[k]`. Check 61,996,624 for A twice and 61,809,017 otherwise.
Use the full AWFY Storage worker with that result mapped to 1, two warmups,
five 10 ms samples, four fresh alternating process pairs, separate route
observation and diagnostic builds. Times are medians in microseconds,
ratios are paired candidate/control. Bytes cover generated image text.

| Input | Before | After | Ratio (range) | Bytes before → after |
| --- | ---: | ---: | ---: | ---: |
| Single writer A twice | 391.924 | 390.488 | 0.996 (0.992–1.018) | 1168 → 1168 |
| Join A/B | 637.757 | 412.944 | 0.648 (0.641–0.650) | 1732 → 1444 |
| Join A/C | 636.862 | 637.887 | 1.003 (0.996–1.005) | 1764 → 1764 |
| Reuse one slot, A then C | 636.246 | 387.500 | 0.609 (0.608–0.610) | 1780 → 1236 |

For A/B the optimized CLIF loses all three bounds branches. The arm64
kernel shrinks from 936 to 648 bytes and the successful iteration from
29 to 19 instructions. Two checked additions and the element store remain.
A hand-CLIF header loop taking a data pointer and count for A then B
checked the same sum with both explicit reload and store forwarding.
Four fresh runs per optimization level and variant, two warmups and five
samples of 32 invocations gave a fastest median of 385.915 µs
(SpeedAndSize with reload, 92 bytes). The backend forwards that store.
Kagari still emits three base adjustments and a reload. The raw control
has no managed allocation and traps directly on overflow. The 1.070×
comparison is diagnostic only.

Separate warm single-thread Release probes timed decode/verification
and inline projection including drop, four alternating process pairs,
two warmups and eleven samples of 150 operations. A/B changed from
100.94 to 101.79 µs and 2.73 to 2.88 µs respectively. Storage changed
from 383.59 to 387.76 µs and 7.84 to 7.94 µs. Counting live requested
allocator bytes after each step, A/B retained 48 more seal bytes and
reuse retained 72 more. Across 14 rebuilt AWFY inputs only Storage gained
one use. Total retained seal bytes rose from 15,500,653 to 15,500,701,
with projection unchanged at 954,853. This gives no suite speedup claim.

Both projection policies passed the two focused verifier/projection
tests. Stripped interpreter and full JIT agreed, including a late short
array trapping at word 16. Eight SDK field tests passed including two
observed JIT entries, the exact failed read and one committed increment
on actor reuse. Three further managed SDK cases, fixture formatting,
structure, workspace fmt and all-target Clippy passed. CI owns the
remaining feature and platform matrix.

**From scratch** keep the verified use facts and consume the closed flow
once. Fold the temporary parameter builder into shared definition
construction as the remaining consumers migrate. A separate persistent
array graph or backend pattern matcher would duplicate value identity.
Executable scalar and reference SSA and effects on surviving calls are
still open in NA01.

### NA01 frame exposure

A checked add can fail without ever accessing the managed stack. A caller
of such an add can still transfer on its own capacity miss. The earlier
[193-site comparison](#na01-ordinary-calls) charged each successful
addition for recording a pending call and restoring its parent.

The [HotSpot 17.0.7+7 study](jit-v2-architecture-design.md#hotspot)
explains why C2 [omits maps for leaf calls](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/buildOopMap.cpp#L109-L117).
A leaf cannot safepoint. Other transfers have physical maps and logical
scopes. Kagari still recovers a script fault through an explicit
status and the Runtime chain. The [shared effect](../crates/kagari-codegen/src/compact.rs)
distinguishes exposure during the call from exposure only on failure.
Join all reachable operations including cold paths and enabled polls
in the existing scan. Bind the result to one compiled target, including
each selected closure arm. No proof survives a change of installed code.
An opaque call, a possible stateful miss, root storage or shared staging
still requires the original handoff. A private scalar failure appends
its parent PC to the already admitted chain before Runtime inspection.
Success consumes only the staged prefix. No argument or effect is replayed.

Repeat the same checked 193-site control on the NA00 Mac, workspace
Release, default parallel build, single worker, warm code, fresh processes
in four alternating orders (fd9f7099d, candidate, fixed hand CLIF and
reverse). Separate observation still sees 15,002 JIT entries. Warm
diagnostics show one outer and 15,001 direct entries, zero published
chains and zero finishes. The normal worker medians are 22.198, 20.411
and 14.265 µs respectively. Paired candidate/control 0.920 (0.687–0.930,
including a slow 29.475 µs first control). Candidate/hand CLIF remains
**1.431 (1.425–1.445)**, above the 1.25 gate.

The JIT caller shrank from 19,604 to 19,592 bytes. In CLIF the pending
operations now occur only on the cold status edge. Arm64 calls at +0x247c
and writes PC 1543 at +0x4c34 only on failure. The successful latch
executes 20 instructions from +0x2464 through +0x24b0 versus six in
the raw loop. Kagari still passes context, credit and extended words,
increments a shared count and tests a packed status. The 48-byte
addition child uses neither context nor credit. Exact failure is
required. The uniform physical signature, successful counter store
and register shuffles have different owners. This comparison does
not assign their individual costs.

**From scratch** keep frame exposure on each binding and construct
fault state only when needed. The current classifier is transitional.
Derive it from explicit SSA transfer edges as they replace the projected
operations. Do not add more leaf recognizers. NA01 must preserve the
actual typed arguments and continuations. NA02 owns removing the common
physical signature and separating diagnostics. The remaining gap needs
controls for failure delivery, argument placement and counting.

The [two-level machine test](../crates/kagari-codegen-cranelift/src/jit/compact/tests/bindings.rs)
overwrites each argument after staging, checks untouched spare PC storage
on success and both pending PCs plus the exact overflow on failure.
It passed with and without cancellation. Three further Cranelift cases
and eight SDK cases passed, including collection, retained selection,
mixed closure targets, recursion and actor reuse. Three SDK cases ran
with cancellation too. Structure, workspace fmt and all-target Clippy
passed. The full backend and target matrix remains in CI.

### NA01 verified control flow

For a closure with two captures and a loop back to word 2, the first
two declarations initialize its incoming values once. The backedge
enters executable block zero with new definitions. The verifier already
resolved this edge at a logical word start. The projector used to scan
the body for leaders, repeat the target arithmetic and binary searches,
and walk signatures again to classify argument banks.

[Seal](../crates/kagari-bytecode/src/verify/flow.rs) the reachable
instruction ranges, ordered successor indices, root staging and ingress
counts while the verifier still owns the complete flow. Reuse its
ordinal index to compact reachable blocks. A switch records the default
before its case targets. Multiple edges to one block remain distinct.
[Projection](../crates/kagari-bytecode/src/native/jit.rs) owns only
the output order and any residual blocks after selection. It reads
exact word PCs from the original instructions. Release the flow with
the seal. No graph reaches KBC, Runtime dispatch or an interpreter frame.

Use the [array preparation protocol](#na01-array-use-facts) on the same
Mac with the bytecode library from fd9f7099d (unchanged at f4f5a4f86).
Time 150 operations per sample on small inputs and 20 above 20,000
bytes. Median µs per operation including drop, four alternating pairs.

| Stripped input | Decode and verify before → after | Inline projection before → after |
| --- | ---: | ---: |
| Equal lengths | 98.63 → 99.38 | 2.80 → 2.28 |
| Storage | 371.94 → 376.18 | 7.70 → 6.43 |
| CD | 24,514.21 → 24,507.13 | 152.14 → 130.34 |
| Havlak | 13,060.80 → 13,062.22 | 107.92 → 93.94 |
| 193 sites | 842.72 → 848.32 | 55.42 → 41.69 |

All 14 AWFY inputs together retained 74,504 additional seal bytes
(15,500,701 → 15,575,205). Retained projection stayed at 954,853 bytes.
At 193 sites the seal grew by 8,788 bytes and incremental projection
peak fell by 12,400 bytes. Verification dominates total preparation.
No execution speedup is inferred. Both policies produced identical
full structural dumps across all 14 AWFY inputs, the five array probes
and the 192/193/256-site controls. Interpreter and JIT agreed on all
five array probes including the late fault. Fifteen projection tests
including the strengthened closure backedge, three async verification
cases and six SDK cases passed. Structure, workspace fmt and all-target
Clippy passed. Full platform, backend and feature coverage remains in CI.

**From scratch** keep one admitted control graph and let native
transformations own their new edges. The next missing facts are ordered
window operands and complete local definitions, including hidden writes.
Preserve them before any stage removal or branch folding. A projected
instruction index cannot identify an original operation after fusion.
The existing recovery paths and SSA acceptance remain open.

### NA01 scalar argument definitions

A move into an outgoing position fixes a value. For example, stage
`x = 7`, add two into the same local, then stage the new value. The
callee must see (7, 9) on a private entry and on recovery. The previous
projection dropped the move origin. A nonadjacent move wrote memory
unconditionally, even when the private callee accepted two registers.

The first executable [NativeSsa](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
slice gave surviving scalar-only moves an original word PC and a
typed definition. [Executable scalar definitions](#na01-executable-scalar-definitions)
now eliminate the move itself. The call reads an ordered range of definitions.
A merge of different reaching values receives a parameter and inputs
from its predecessors. Like the [Cranelift frontend](#na01-array-use-facts),
resolve demanded inputs iteratively. Compact verification has already
closed the graph, checked every incoming type, retired whole windows on
consumption and prohibited live windows on backedges. A single
predecessor can supply several successors without a parallel-copy cycle
in this domain. Local variables need cyclic parameters and edge-specific
writes. CLIF variables handle the physical control introduced during
emission. Drop the graph after compiling the body.

On the NA00 Mac, use the same checked Release workers and Cranelift
0.137.1. Compare a stripped, resealed pair to 93d51c423. Compute
`fold(x,y)` with three checked iterations of `x = x * 10 + y`, once
with a loop and once unrolled. Stage the two operands as above at word
PCs 0 and 2, call at 3 and add 9 to get 8008. In a second caller stage
5 or 8 at PCs 1 and 3, overwrite the first local at the join, stage 3
and call at 7 for 5333 or 8333. Move the first main argument ahead of
the second literal to keep the outer call. Omitting the false input
fails verification. Original and rearranged forms returned 1 in the
VM and JIT, seven observed frames each. A separate warm run of each
rearranged form took six private edges with one outer entry.

The loop consumes a contiguous pointer. The unrolled private entry
takes x2 and x3. In both register callers two executed argument stores
and two reloads disappeared from the successful edge. The calls moved
from offsets 0x6c and 0x70 to 0x5c and 0x58. The join is an i32 CLIF
parameter. Total caller sizes changed from 320 and 288 bytes to 320
and 280. Hand CLIF with the same checked i32 operations, a block
parameter and a separate direct edge returned all three expected
results at Speed and SpeedAndSize. Its 72 and 40 byte callers also
pass arguments entirely in registers. It traps on overflow and omits
Kagari fault delivery. Kagari still extends words, passes context,
checks capacity and propagates status and counts. Recovery still
reserves the outgoing stack area. These are code comparisons only.

Measure graph construction and drop separately with rustc 1.100
`-C opt-level=3`, default Release dependencies, a single warm thread,
two warmup batches and the median of eleven. Count peak live requested
bytes in a separate allocator run, excluding the input projection.
For a synthetic 1,024-position block, 512 jumps and a one-argument
consumer, the discarded forward map copy took 19.40 ms and 13,973,808
bytes. Demand lookup took 126 µs and 186,568 bytes (one build per
batch). The register example used 1.05 µs and 1,792 bytes. The 193-site
control allocated zero and still spent 3.56 µs scanning. Every argument
there was already folded into a source list. The fourteen AWFY inputs
likewise contributed zero definitions in this slice (100 builds per
batch). No benchmark win follows from the synthetic comparison.

**From scratch.** Keep typed evaluated values through the call and
materialize only on an edge requiring storage. Reject the current split
between adjacent source lists and surviving moves as a final design.
Preserve verified locals, ordered window uses and precise semantic types
before substitution and branch folding. Include references, hidden
writes and resume origins. Replace this temporary carrier-only input
and the independent adjacency rules as those consumers move over.
Account for the remaining recovery slot reservation and scan there.

Four projection tests, three callback and private-call tests with and
without cancellation, five SDK cases covering reload, interpreter
crossings, tail restart, fault order and dense joins, structure, format,
workspace Clippy and diff checks passed. Strengthened the existing
callback test with both arms of a nonzero-base join and the private
failure case with a capacity miss at the second level. That miss exposes
41 at PC 8 after both callers overwrote the local. The Windows object
case, full suite and backend matrices remain CI work. The projected
Rust move now requires its origin. Wire and runtime ABI IDs are unchanged.

### NA01 verified operands

Consider creating a Future with a scalar followed by a String.
The producer can stage the String first. Root position zero and
scalar position zero are distinct and the resume parameter order
is independent of both the move order and the bank order. Similarly
`HostSetFieldScalar` reads a root receiver and a scalar, while its getter
reads the root and defines the scalar. The verifier knew all four
roles. Previously the flow seal discarded them, native projection
rematched operand layouts and import signatures, and expansion inferred
the user prefix by subtracting captures or an interface receiver.

[Seal the operand roles](../crates/kagari-bytecode/src/verify/operands.rs)
at the decoded ordinal before rewriting. Keep the exact local type
through its Value or Cell declaration, positional reads, temporary and
final writes, and the window action. Preserve each local reference
range compactly. A move takes its type from its source. Only the
verifier compares its temporary type ID against every incoming use.
Store consumers' slots once in declaration order with the checked
counts for each bank. A zero-input consume still retires the window.
The call's receiver remains separate. Reuse these facts for projected
destinations, original scalar windows, expansion placement and
Runtime effect operands. Adapter support remains an explicit decision.
Mixed execution tests now [omit a backend slot explicitly](#compact-jit-coverage-before-04). An Await result describes a successful write, independent of
the park mask for the prior state.

Compared with 5c59a41f9 under the [control-flow protocol](#na01-verified-control-flow),
including drop and four alternating process pairs on the same Mac.
Added both stripped [argument controls](#na01-scalar-argument-definitions)
to the structural comparison. All 24 full projection dumps matched for
both policies. Median µs per operation follow.

| Input | Decode and verify before → after | Inline projection before → after |
| --- | ---: | ---: |
| Equal lengths | 99.36 → 99.96 | 2.28 → 2.23 |
| Storage | 372.15 → 373.65 | 6.41 → 6.28 |
| CD | 24,625.29 → 24,590.41 | 132.47 → 129.67 |
| Havlak | 13,030.08 → 13,086.77 | 93.72 → 94.09 |
| 193 sites | 853.61 → 851.08 | 41.83 → 41.11 |

The 14 AWFY seals together grew by 369,456 requested bytes to
15,944,661. Their retained projection stayed at 954,853 bytes. The
193-site seal grew by 39,344 to 479,567 bytes. No stable timing
advantage is claimed. This storage is temporary preparation input.
Avoid keeping a second copy per tier, interpretation or active frame.

**From scratch.** Keep a single verified description of reads, writes
and consumption, scoped to the body. A right-hand argument can change
an earlier source and only the verified use identifies the required
value. Do not give a transformed instruction offset authority over the
original graph. NA01 still needs to consume these definitions before
branch folding and substitution, including cyclic inputs, precise
effects, reference liveness and suspension edges. Retire the temporary
window-only lookup when the shared builder takes over.

Fifteen projection, five verifier and nine SDK tests passed. Existing
scenarios now distinguish reversed capture moves, scalar-first Future
arguments, the separate receiver, both writes of a fused concatenation,
a missing range endpoint and the old Await destination. SDK sampling
included Host reentry, live cells, retained closures, interface reload,
cold statics, packed arrays and result propagation. Structure, workspace
fmt, all-target Clippy and diff checks passed. Full matrices including
platform-specific AOT remain in CI. Wire and runtime ABI IDs are unchanged.

### NA01 local definitions and repeat counts

With `if pick { [3; 8] } else { [2; 8] }`, each constructor consumes a
scalar. The old reference-only analysis discarded both lengths there.
[Resolve a local use](../crates/kagari-bytecode/src/native/ssa.rs)
on the sealed graph before folding. Search actual writes in the block,
then follow typed parameters to predecessor exits, including the
separate ingress to block zero. A fused string concatenation defines
its temporary parts array before the final string. Treat them as
distinct values. As in the [Cranelift study](#na01-array-use-facts),
intern cyclic dependencies before following inputs. Here the complete
graph is available, and the fixed point tracks exact U64 counts and
array lengths independently. An unrepresentable count or exhausted
optional proof budget leaves a runtime check. Release definitions after
projection. No change to admission, wire identifiers or Runtime ABI.

**From scratch.** Keep demand-driven typed definitions shared across
scalar and reference uses. Reject creating every live-in parameter
eagerly. Adding 96 I32 arguments used only after the literal loop
(`sum += arg` for each, pass zeros) exhausted the edge budget and lost
all three proofs in the first implementation. Peak additional projection
allocation grew from 24,847 to 83,422 bytes. Following only dependencies
of the queries restores all three and 24,847 bytes. A second resolver
for surviving argument moves remains temporary. Unify its inputs here,
then carry values, effects and suspension origins into native lowering.

**Evidence.** Same machine, toolchain, release profile and stripped
worker as [array use facts](#na01-array-use-facts). Replace the two
literal arrays with repeats as above. Run 250,003 iterations per arm,
`k = i & 7`, `a[k] = (a[k] + i) & 255`, `sum += a[k]`. Check combined
61,245,769 and three JIT frames. Four alternating fresh pairs against
90da52b33, two warmups and five 10 ms samples each, give median
630.44 to 415.28 µs (paired ratios 0.650–0.665). Changing the second
length to nine keeps the checks and gives 636.77 to 639.31 µs
(0.976–1.019). A later replacement of four elements with three traps
at word 11 on both engines. Both 16 and 96 extra arguments pass on
VM and JIT. The 14 AWFY, five literal and two wider projections match
under both overflow policies.

The arm64 kernel shrinks from 648 to 360 bytes. Three header loads
and out-of-bounds branches disappear. The loop still forms three
payload bases and reloads the just-written element. Hand CLIF with
the same checked loop and explicit reread at Speed forwards the store
and uses one base (92 bytes, 386.96 µs median of four runs, two warmups,
five samples of 32 iterations). This isolates the loop and excludes
Runtime entry and allocation. Trace address and memory effects before
assigning that residual to backend quality.

Using the [verified operands](#na01-verified-operands) preparation
method, four alternating medians for repeat decode plus verification
go from 86.33 to 85.69 µs and projection from 1.65 to 4.89 µs.
Storage projection rises from 6.45 to 9.83 µs. Repeat retained seal
grows by 72 bytes and projected size stays 3,036 bytes. Charge this
work to native preparation. Fifteen projection and five SDK tests,
structure, fmt, workspace Clippy and diff checks passed. Strengthened
coverage distinguishes a copied one from 65,537 with identical low
bits, a hidden temporary and a changed backedge. Full suites and
platform AOT remain in CI.

### NA01 scalar inputs on the verified graph

A switch stages its selector at PC 0, assigns a constant on each
dense row, and replaces the argument at PC 7 only for key 100.
The local is 99 at the call regardless of path. Folding rows redirects
edges, so a value arriving via a removed row must now come from the
selecting block. The residual switch carries the same inputs. It can
still enter the shared default or the outlier. Keep the original
move on the folded and shared paths, the replacement on the outlier,
and discard an unused move without dropping its source expression.

[Projection](../crates/kagari-bytecode/src/native/jit.rs) records the
verified ordinal and whether expansion consumed a complete adjacent
group. [Local and window definitions](../crates/kagari-bytecode/src/native/ssa.rs)
share the same search over actual writes and predecessor exits.
[Resolve](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
the original ordered operands over those edges with explicit switch
redirections. The compiler no longer reconstructs the CFG and the
effects of consumption from transformed instructions. A position
cannot remain live past a consume or a backedge. This is a verifier
guarantee. It would be incorrect for local definitions, which can be
cyclic. Tiered inputs own the projected values and transfers until
emission or disposal. Count these alongside slots and switch payloads.
No KBC or Runtime ABI change. Custom Rust producers of `JitBody` now
supply the scalar argument table for surviving snapshots.

**Scale.** For a stripped checked body stage the same I32 value 1
in 128 distinct positions. Insert 32,768 `Jump +1` operations before
the call to `fold(p0, ..., p127) = p0 + p127 - 1`, shift origins,
rebuild evidence, verify, encode and decode. The call at word 32,897
needs 128 values and no transfers. Memoizing every (block, position)
created over four million entries. A 2,671-byte product needed a
323,239,827-byte incremental projection peak. Each window move reads
a local, so the dependencies of a position cannot include another
position. Group nonlocal queries by position, write results into
declaration order and reuse one temporary input per block. This alone
reduced the peak to 8,407,955 bytes. It still visited the chain for
every position. Share the reaching exit of a single earlier predecessor
when a block defines nothing in the requested namespace. Preserve the
real edge for transfers and retain separate ingress to block zero.

**Evidence.** Same NA00 Mac and toolchain, release workers and
separate diagnostic builds as [scalar inputs](#na01-scalar-argument-definitions).
The grouped form took 62.76 ms versus 3.18 ms for one argument.
Sharing exits gave 2.23 and 2.88 ms respectively (projection including
drop, two warmups then seven samples in one process, insufficient for
a width ranking). Peak incremental allocator requests fell to 7,759,239
and 7,735,069 bytes respectively. Both returned 1 on VM and JIT with
two observed frames, as did the 128-argument controls with one and
16,384 jumps. The unrolled and looped staging controls retained seven
observed frames, six warm private calls and byte-identical arm64 text
for all fourteen emitted entries against dd1b40758.

For each of the 14 AWFY, five literal, four staging and wide96
stripped inputs, compare both call policies to that commit. Expanding
value IDs into typed move PCs and predecessor inputs matched for all
56 call sites with surviving scalar operands. For the same verified
input compare Inline projection and drop, including the old argument
builder for every eligible body on the baseline. Four alternating
process pairs, two warmups and eleven batches of 25 projections above
20,000 input bytes or 300 otherwise, gave medians of 10.16 to 8.61 µs
for Storage, 109.57 to 103.31 µs for Json, 3.51 to 3.51 µs for the
looped staging control, 3.60 to 4.08 µs unrolled and 24.13 to 26.86 µs
for wide96. The first implementation allocated a list per written
place including unrelated locals and took 54.92 µs on wide96. A flat
index of definitions in the queried namespace avoids that work.
Retained Inline projection across AWFY grew from 954,853 to 961,541
bytes. Wide96 grew from 20,207 to 25,787. No execution speedup claimed.

**From scratch.** Keep the common demand-driven definition owner and
the separation between edge identity and value origin. Reject using
a word PC as an additional lookup key for values in the final form.
Give moves and calls direct operand IDs, retire the independent
adjacent scalar lists and feed cyclic local definitions to executable
loops. Managed storage, effects, resume inputs and private ABI work
remain open.

Sixteen projection and three backend tests passed with cancellation
disabled and enabled. Four Runtime and six SDK cases covered tier
budgets, publication, fault sites, reload, private calls, restart and
switch exits. Structure, format, workspace Clippy and diff checks
passed. The Windows object test and full matrices remain in CI.

### NA01 direct operand IDs

In the [staged call](#na01-scalar-argument-definitions), move 0 and
move 2 define different values of the same local. The caller previously
retained separate tables from PC to value and from PC to operand range.
Both private admission and recovery searched by origin to find already
known inputs. During [projection](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
number surviving definitions densely and attach the first operand
directly to each [scalar snapshot](../crates/kagari-exec/src/jit.rs).
The same ordered range supplies register arguments and the contiguous
spill when required. Keep the original PC for diagnostics and the
physical base for recovery. A U16 count is exact by the verified
bank bound. The verifier also bounds the sum of input counts.

[Expansion and direct calls](../crates/kagari-bytecode/src/native/jit/calls.rs)
now share the same complete-copy decision. Writing position 1 before
position 0 does not change declaration order. Overwrites, intervening
instructions and partial groups still require the evaluated values.
The existing budget test now follows reversed moves through both
plans and an ordinary call. This changes Rust projection fields, with
no change to product or Runtime ABI identifiers.

**From scratch.** Keep direct IDs and separate recovery placement.
A second source of truth for adjacent arguments remains unnecessary.
Retire the source lists when expansion consumes the same local
definitions. Do not renumber original fault origins as value IDs.

Against b2fe20f31 repeat the [previous comparison](#na01-scalar-inputs-on-the-verified-graph).
All 56 call records matched after reconstructing typed origins from IDs.
Both staging pairs and four jump controls passed VM and JIT checks.
All 14 diagnostic code bodies matched byte for byte. Wide96 retained
projection dropped from 25,787 to 22,075 bytes, unrolled staging from
5,334 to 4,958, AWFY unchanged. Median Inline projection for wide96
rose from 26.85 to 27.93 µs. Dense numbering scans the projected
instructions when surviving moves exist. The looped control was 3.47
versus 3.44 µs. No timing win claimed. Sixteen projection and three
backend tests passed with and without cancellation, plus six SDK and
one tier budget test. Structure, fmt, workspace Clippy and diff checks
passed. Windows object generation and full matrices remain in CI.

### NA01 full-width array bounds

For the [repeat loop](#na01-local-definitions-and-repeat-counts), the
length can be eight or nine. The exact length is unknown, yet every
`i & 7` fits. [Join](../crates/kagari-codegen/src/compact/guards.rs)
inclusive carrier intervals over all verified success edges before
consuming a fact. Compare the largest possible index to the smallest
possible extent. Include single writers, whose separate dynamic
snapshot still serves private expansions. Widening can propagate more
than once along an edge. Bound extra work by the native graph budget
and discard incomplete results. A proof belongs to one use and says
nothing about contents, ownership or the next receiver. The Exec
projection changes. Wire and Runtime identifiers stay unchanged.

Go 1.27.3 [joins phi limits](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L1989-L2011)
and [bounds AND by each unsigned operand](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L2460-L2469)
in a typed SSA proof pass that also uses dominating comparisons.
Kagari's [operation](../crates/kagari-exec/src/numeric_exec/payload/operation.rs)
checks both canonical words before computing their bitwise result.
Use unsigned U64 order even for signed inputs. Do not generalize the
fixed-array proof to resizable storage. The live base, packed element
checks, root publication and original fault order remain required.

**From scratch.** Keep per-use bounds and typed payloads. Reject making
redundant conversions disappear only when enough other checks survive.
With the original lowering, proving all three accesses stopped the
[selective e-graph pass](jit-v2-architecture-design.md#selective-cranelift-optimization).
The equal-length loop regressed from 406.01 to 477.51 µs. CLIF extended
two I32 loads and the store operand to I64 and immediately reduced them.
Three extra arm64 sign extensions survived. Enabling the pass for all
loops without integer division or remainder recovered 405.90 µs and
forwarded the store, but increased link including eager JIT by 4.4%
and warm Towers by 4.0%. Four AWFY warm pairs and six setup pairs
gave 1.005 warm and 1.002 code bytes overall. Discard that policy.
[Lower packed payloads](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
in the register width, preserving raw float bits and narrowing checks
even when no bounds failure is possible. Retain the existing pass
selection for now. Replace its dependence on residual guard shape with
actual memory and reuse information as native SSA takes over.

**Evidence.** Same NA00 M1 Max, locked Release, warm build cache and
[repeat protocol](#na01-local-definitions-and-repeat-counts), compared
with a14853285. Four alternating fresh pairs gave 413.33 to 412.74 µs
for equal counts (0.997–1.011), 632.48 to 414.98 µs for eight or nine
(0.653–0.660). Both kernels are 380 bytes, previously 360 and 648.
All three accesses at words 15, 19 and 20 are proven. Both still have
19 loop instructions, three payload base calculations and a reload
after the store. The 92-byte hand CLIF control above forwards that
load. Address reuse and memory effects remain open.

Four alternating [preparation runs](#na01-verified-operands) gave
4.17 to 4.97 µs projection for equal repeats, 4.31 to 5.03 for unequal,
1.80 to 3.98 for the single literal and 8.82 to 9.83 for Storage.
The repeat peak above the seal grew from 3,196 to 3,432 bytes,
retained projection stayed 3,068 and each instruction stayed 40 bytes.
The 96-extra-argument control still gets all three proofs. Across
14 checked stripped AWFY inputs, seals grew 48 bytes total and
projections stayed 961,541 bytes. Isolate eager setup in fresh processes
with the same Release libraries, excluding SDK installation and file IO.
Time artifact decode and verification separately from Engine link.
Compare process medians per case and take geometric means, alternating
order by round and case. Four pairs give 0.988 verification, 1.004 link
and 1.000 native bytes. Warm runs use two warmups and three samples
after a separate full-native route check.
Two pairs gave 1.001 micro, 0.996 macro and 0.999 overall. These are
screening observations, with no general speedup claim.

VM and JIT both trap at word 13 on the second iteration of
`sum += a[(i * 8) & 8]` when the body replaces nine elements with eight.
The existing late writes still trap at 11 and 16. A stripped probe
with `i = -1` and index `i & 1` checked 16 proven reads and writes
across Bool, Char, I8, U32, F32, F64, Unit and nested arrays. The inner
read kept its dynamic check. Seventeen projection and five Cranelift
tests passed both with and without cancellation, plus eleven SDK tests.
Structure, fmt, workspace Clippy and diff checks passed. Full matrices
and other platforms remain in CI.

### NA01 shared scalar call operands

In `x = f(y, x)` repeated 257 times, the first input can use the
same definition throughout. Each result replaces the second input.
The earlier projector kept separate local lists for expansion and
private calls. The last ordinary call used evaluated IDs. This made
physical placement determine which values the optimizer could see.

[Assign](../crates/kagari-bytecode/src/native/ssa/definitions.rs) one
ordered range before choosing a plan. A complete group of scalar
moves in the same block can still use its typed locals. Number a local
definition on demand, invalidate it on its verified write **after**
reads and begin a fresh namespace at the next block. Use the final
operand slice to restore declaration order without a fixed arity
buffer. The 257 calls now use 514 operands and 258 definitions.
Keep independent captures and actual predecessor transfers when
staging crosses a write or branch, and for parallel self-tail restarts.
This is the block-local part of the [Cranelift 0.137.1 SSA model](#na01-array-use-facts).
Kagari has verified local writes before emission and can name these
inputs while walking the block. The [shared Rust projection](../crates/kagari-exec/src/jit.rs)
changes for custom producers. No product or Runtime ABI change.

The register entry, recursive calculation, expanded region and
[recovery](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
read the same IDs. Each nested expansion switches to the callee's
table along with its typed locals. Only a pointer entry or recovery
needs physical words. They share one checked spill with the original
base. Managed bank copies, roots and captures retain their independent
publication rules. An available local does not guarantee that a target
can be expanded or even entered privately.

**From scratch.** Keep one input range independent of the call plan.
Reject a sorted write index plus a per-definition hash table just to
recover current values during a forward walk. That experiment raised
projection for 193 sites from 44.69 to 85.10 µs with 138,161 peak
bytes. Use the current typed definitions as above. Adjacent groups
are still a sufficient condition. NA01 needs actual loop parameters,
nonlocal scalar and reference values, effects and resume inputs.
The separate limits on managed copies and physical calls remain.

**Evidence.** NA00 Mac, warm locked Release with the same features
and [stripped inputs](#na01-direct-operand-ids) plus the 193-site
control against 70f37d157. Across 25 artifacts and both policies,
490 scalar calls matched by body, PC, route and ordered source slots
including predecessor alternatives. The overwrite test independently
checks the actual IDs. VM and JIT agreed for both staging pairs, the
four jump controls, the 128-argument source, both placements at
128/129, cold Storage 26/27 and 193 sites. Diagnostic runs retained
six warm machine calls in each staging control. All fourteen body
sizes matched. Cold replay now forms the snapshot address before the
output address. At 193 sites the caller text matched byte for byte
with 15,001 private calls including the harness edge. The
[hand CLIF gap](#na01-frame-exposure) remains. Storage 26/27 still
had 1,092,401 versus 201 warm private calls.

For preparation, project and drop from the same verified body, two
warmup batches then eleven timed, 150 iterations per batch or 20 for
KBC above 20,000 bytes. After noisy short runs, prime each fresh
process with one such 193-site measurement. Four alternating pairs,
medians in µs. Storage 9.40 to 9.57, JSON 112.59 to 114.46, staged
loop 3.52 to 3.63, unrolled 3.98 to 4.08, 193 sites 44.56 to 47.23
(peak 123,249 to 125,369 bytes). Wide96 fell from 28.48 to 13.81
and retained bytes from 22,075 to 15,991. Both 98-argument calls
remain ordinary. Across the 14 AWFY projections retained bytes fell
from 961,541 to 955,477. No general warm execution gain claimed.

Seventeen projection and eight Cranelift tests passed in each
cancellation mode, plus ten SDK, three cancellation SDK and one tier
budget test. Structure, fmt, workspace Clippy and diff checks passed.
Full feature and platform matrices including Windows objects stay in CI.

### NA01 suspension origins

A wide move can make the third instruction start at word three.
A second await in the same block can overwrite the same local yet
require different roots. [Keep](../crates/kagari-bytecode/src/verify.rs)
the original word PC for observations and the decoded ordinal for the
operation in the selected function. Its verified read names the
awaitable. Its optional write defines the successful result through
that function's exact slot declaration. The old destination can still
be a pre-instruction watch. Never and Unit can both lack a destination.
Retain the verified continuation and the original awaited type.

Rust 1.89.0 [records a suspension point](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_mir_transform/src/coroutine.rs#L165-L179)
with a state, successor and resume place. Its [resume dispatcher](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_mir_transform/src/coroutine.rs#L1236-L1265)
restores storage and assigns the incoming value. Kagari already
retains the selected body and instruction. Its scheduler owns the
wait, and GC needs the independently rooted operand plus the correct
program and debugger sets. [Derive both](../crates/kagari-bytecode/src/verify/liveness.rs)
using the original ordinals. Share one allocation for the disjoint
sets and keep the admission charge of five machine words per site
plus all mask bytes. [Link](../crates/kagari-runtime/src/code/control.rs)
the site index into the spare payload of the 12-byte instruction.
Keep the ready path's operand and result lanes. On wake the pending
operation still commits the selected result before advancing.

**From scratch.** Keep one body-relative origin and a direct index.
The old path rejoined operations by word PC, converted each PC back to
an ordinal at link, built another table and searched it for every
parked frame. Reuse the seal's table. No frame pointers or new wire
metadata are needed. This checkpoint preserves the interpreter oracle.
Scalar parking still saves the local prefix. NA08 owns native entry
and resume code, including proofs of actual compiled resumption.

Six verifier tests, eight Runtime tests and two source-free SDK
tests passed. They include wide PCs, two awaits in one block, typed
destination kills, nested collection, cancellation after wake,
failed resume admission, debugger watches, retained code and a
resumed interpreter calling new synchronous JIT entries. Structure,
fmt, workspace Clippy and diff checks passed. Platform and feature
matrices remain in CI.

### NA01 target identity and physical entry

The [Storage control](jit-v2-architecture-design.md#scalar-staging-remains-open)
has six locals and one originally unreachable call. At ccf90db34,
checked stripped `run(200)` with 26 cold scalar arguments retains a
direct recursive target at word 168. CLIF calls a private function.
Arm64 branches to itself at +0x170. With 27 the projector drops that
target at word 169. CLIF loads the callback from context and arm64 uses
`blr x4` at +0x134. Both observed runs enter 1,912,002 JIT frames.
Unobserved warm diagnostic runs take 1,092,401 vs 201 private entries.
The difference includes 1,092,000 Runtime transfers at that recursive
PC and 200 at its caller. Allocations and collections agree. The
[hand CLIF call control](#na01-ordinary-calls) isolates a surviving
scalar call but lacks this tree and its GC. Use the matched tree
pair for route attribution.

**From scratch.** Keep original targets through placement. Both
[projections](../crates/kagari-bytecode/src/native/jit/calls.rs)
carry surviving exact synchronous candidates, including across a
32,770-word demand that the current credit lanes cannot encode.
Keep the checked user input order distinct from any capture prefix.
The [target planner](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
consults the actual ISA. Cancellation builds grant no machine credit
and exclude unpolled region expansion. A missing body and the
standalone object path replay the original operation. The physical
stage still restricts machine calls and region variables. Remove
that coupling separately. No timing improvement claimed here.

The 17 projection and nine Cranelift checks passed in both default
and cancellation builds. The sparse-image comparison exercises
deferred root and scalar replay at PC 12, renewed banks, status and
return PC alongside an ordinary Native call. Twelve default and six
cancellation SDK checks passed, sampling live and retained dispatch,
Host reentry, partial staging, collection and traps. Structure, fmt,
workspace Clippy, links and diff checks passed. Windows object
execution, the full suite and feature matrices remain in CI.

### NA01 mixed scalar transfers

**From scratch.** Keep evaluated scalar values through the consumer,
including when a reference is also an argument. The 32-word array
coupled one cold site's width to every private entry of its enclosing
function. Enlarging it preserves that defect. The verifier now gives
[consumers](../crates/kagari-bytecode/src/verify/operands.rs) the
absolute scalar base and both counts. Primitive linking keeps the
counts. A getter miss replays the complete constructor. Mixed moves
use [sparse frontend variables](../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs)
until the selected edge needs words. The preexisting region budget
charges the replicated local prefix and actual projected work. It no
longer charges an unused scalar suffix.

In the [collecting repeat](../crates/kagari/tests/compact_jit/pending.rs),
one root and a high scalar argument have already been evaluated before
the array exists. Collection sees the root. The scalar survives in SSA
while the helper takes only its own reads. At a private transfer borrow
the published caller's outgoing scalar start through the admitted end.
Only the youngest needs it. [Publication](../crates/kagari-runtime/src/vm/jit/direct.rs)
moves initialized inputs high to low with [overlap allowed](https://doc.rust-lang.org/std/ptr/fn.copy.html).
Initialize every new gap before [setting the length](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.set_len).
Rust 1.100 [Vec guarantees](https://doc.rust-lang.org/std/vec/struct.Vec.html#guarantees)
allow spare storage for initialization. No borrowed address or spare
value is carried over a stateful callback. Logical credits, interpreter
storage, KBC and ABI identifiers are unchanged. Rebuild native products.

**Rejected variants.** Initializing spare storage on renewal and
publishing a complete scalar stage recovered the recursive call but
cost 1.2335× on Havlak (four paired rounds, range 1.2204–1.2354).
A loop register-entry trial removed the hot pointer store but still
cost 1.026× at width 26 over two rounds. Discarded both. With the
operand-only handoff, a two-pair full AWFY screen of Bounce, Havlak,
Permute, Queens, Storage and Towers gave 1.0045× geometric mean,
1.0004× Havlak and 1.0008× Storage (two warmups, three samples).
This screen preceded the complete getter replay and propagation of
primitive root counts. It cannot establish a small speed difference.

**Coverage and cost.** Same [NA00 conditions](#na00-baseline-and-attribution),
warm build cache and fresh processes. Compare 3de778919 and the
verified count implementation, alternating worker and width order
over four pairs. Two warmups and five timed checked stripped Storage
batches of 200 per worker. Exclude compilation and route observation.

| Widths | Earlier ms | With scalar operands ms | Median paired width ratio before → after |
| --- | --- | --- | --- |
| Cold scalar 26 / 27 | 29.750 / 143.491 | 30.852 / 31.236 | 4.829 → 1.014 |
| Rare scalar 23 / 24 | 30.687 / 145.454 | 31.075 / 31.275 | 4.722 → 1.006 |
| Rare scalar 64 | 144.466 | 31.735 | Single width |
| Cold root 16 / 17 | 30.645 / 31.337 | 31.208 / 31.171 | 1.023 → 0.999 |

Separate interpreter and observed all-JIT checks agree on 1,912,002
frames for the cold controls and 1,912,202 for the rare ones. Warm
unobserved diagnostic runs use one outer entry and 1,092,401 or
1,092,601 private entries respectively. Both cold scalar CLIF bodies
retain recursive private calls and both Arm64 images have a self
branch at +0x16c. Width 26 still costs 1.036× (1.022–1.039).
At that edge the earlier inline address became a pointer load and the
context now reloads from the stack around the call. These are additional
work compared with the [scalar control](#na01-ordinary-calls).
Neither it nor the register trial isolates the full managed difference.
Keep argument passing, publication, root initialization and counts
open for NA02–03. The sparse mixed variables are still CLIF-local.
Move their definitions to the shared executable graph in NA01.

Using two u32 bases with both counts grew CallArgs from 12 to 16
bytes and every projected instruction from 40 to 48 bytes. The final
bases use the verified u16 bank bounds. All 104 diagnostic code blobs
across those seven widths matched the timed revision byte for byte.
Across 14 AWFY inputs, retained seal and optimizing projection totals
match 3de778919 at 15,959,613 and 955,477 bytes respectively. The
[projection-only method](#na01-scalar-argument-definitions) with
four alternating pairs of medians (two warmup batches, eleven measured,
20 projections at width 64 and 150 at 193 sites) gave 23.09 → 23.49 µs at rare width 64 and
48.46 → 50.63 µs at 193 sites. Retain the latter cost for the shared
graph comparison. It occurs before any machine entry.

Passed 17 projection, nine Cranelift, seven Runtime, 18 default SDK
and seven cancellation SDK checks, including overlapping spare moves,
constructor misses, bank renewal, precise faults, collection and reentry.
Structure, formatting, workspace Clippy, links and diff checks passed.
Full suites, platform execution and feature matrices remain in CI.

### NA01 heap layout selection

Previously the verifier's pointer width decided whether an enum with
one array payload could reuse a root. Bytecode also discarded a checked
array access on a build host without little-endian 64-bit words. For
example, both incoming lengths in the [mask loop](#na01-full-width-array-bounds)
can cover the index regardless of the compiler's own pointer size.
The destination decides whether it can use the packed layout.

**From scratch.** Keep that proof with the operation. As in
[Cranelift 0.137.1 TargetIsa](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/mod.rs#L453-L481),
use the module's target triple for physical assumptions.
[LLVM 20.1 data layout](https://releases.llvm.org/20.1.0/docs/LangRef.html#data-layout)
also requires optimizers and final code generation to agree. Neither
compiler chooses Kagari's root encoding. [Verified payload shapes](../crates/kagari-bytecode/src/verify/layout.rs)
survive projection. Runtime resolves actual storage at aggregate and
DTO binding, including boxed nonempty variants and boxed empty tags
on narrow roots. Cranelift selects the managed access route for both
object and JIT emission. Other layouts keep the original operations
through Runtime. Literal loads now retain their own word PC. Installed
primitives still require an actual compatible Runtime. Keep same-process
ABI and object platform constraints. This does not enable cross deployment.

**Checks.** The frontend-free native enum provider suite, DTO round
trip and enum heap quota passed. The provider suite runs under
`scripts/check_features.py --native-enums-only`. Its tests are absent
from the ordinary SDK binary. Passed 17 projection, five Cranelift,
seven Runtime and eleven SDK scenarios, including wrong variants, layout renumbering,
signed array reads, retained literals, guarded writes and dynamic
closures. A temporary experiment forced both the linker and module
planner to use Runtime heap operations on the NA00 arm64 host. Four
of nine default SDK cases passed. Five reached the correct values
and then failed the expected count for an enabled substitution.
For example a closure call took seven physical entries instead of
five. With the existing cancellation build's exact non-inlined
expectations, all eleven passed on the forced route. Restoring the
normal route passed all eleven default cases without changing tests.
This is a control on the adapter, not execution on a different CPU.

Against 16da2f0a6 the same Release diagnostic probe for cold scalar
26/27 and rare 24/64 matched all 64 arm64 blobs and warm private
counts. No timing claim. Structure, fmt, workspace Clippy, links
and diff checks passed. Actual narrow and big-endian execution was
not run. Full suites and supported platform matrices remain in CI.

### NA01 unified scalar consumers

**Would we choose this from scratch?** Yes for a single ordered input
range owned by the projected body. No for the separate Cranelift table of
outgoing offsets, now removed. A mixed call that stages 7, overwrites
the source with 9 and allocates before calling needs 7 on every exit.
An adjacent input can use the same local definition until that write.
Otherwise the [verified graph](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
supplies a distinct capture or a parameter from the actual predecessors.
A root interleaved with these moves must remain visible at collection.
The projection join test now distinguishes both predecessor values and
checks root staging with and without selection folding.

Calls, constructor payloads, substituted bodies and installed operations
share that representation. An expanded body owns its own IDs, including
when both caller and callee use ID zero. Closure captures precede the
ordered user inputs. A private pointer entry consumes the admitted loan.
On an uncommitted miss, reconstruct exactly the verified range, including
all fields of an eliminated constructor. Keep the [publication rules](#na01-mixed-scalar-transfers)
and the [SSA construction model](#na01-scalar-inputs-on-the-verified-graph).
No format or interpreter change.

**Cost.** NA00 machine and toolchain, default parallelism, warm Release,
same stripped inputs and allocator probes as above. Four alternating
process pairs measured projection and drop on a resident verified image,
two warmups then eleven samples per process. The 64-scalar rare call
went from 300 instructions to 234 and 55,336 to 53,424 retained bytes,
23.02 to 24.04 us. Wide 96 went from 151 to 135 and 16,167 to 15,087
bytes, 13.96 to 15.01 us. The 193-site input stayed at 589 and 120,012
bytes, 49.46 to 46.51 us. Do not infer a uniform preparation win.

Across 14 AWFY artifacts, seal storage stayed at 15,959,613 bytes.
Projections went from 6,740 to 6,302 instructions but grew from
955,477 to 970,769 bytes. Instruction vector capacity saved 16,960 bytes.
308 more bodies acquired three vector headers (+22,176 bytes) and
operand and value capacity grew by 11,660 bytes. No join tuples were
needed there. Account for these tables when moving the remaining local
and reference definitions into the same body. Do not add a parallel
table per class of consumer.

Against the saved 16da2f0a6 worker (the intervening layout change had
matching diagnostic code), the [mixed transfer probe](#na01-mixed-scalar-transfers)
retained full JIT coverage and private counts at all seven widths.
Four alternating warm pairs gave new/old medians 0.981/0.969 at 26/27,
0.991/0.986 at 23/24, 1.000/0.999 at 16/17 and 0.983 at 64. The 26
recursive body shrank from 4,584 to 4,352 bytes with the same private
branch. The 193-site hot loop still matched byte for byte, with 15,001
private entries. Its outer pointer adapter now loads the loan instead
of forming a stack address. Both adapters were 364 bytes. The two-pair
AWFY screen (Queens, Permute, Towers, Bounce, Storage and Havlak) gave
a 0.989 geometric mean, with Storage ranging from 0.911 to 0.980.
These are local controls only. The surviving-call gap against the hand
loop and the full suite targets remain open.

**Checks.** Passed 17 projection, 11 Cranelift JIT,
27 default SDK, ten cancellation SDK and five Runtime tests. The stripped
nonadjacent argument controls retained seven observed frames and six
warm private edges. Structure, fmt, workspace Clippy, links and diff
checks passed. Full suites and platform matrices remain in CI. Next
carry the constructor identity and root operands through linking, where
Runtime still decodes the original instruction. Local and reference SSA,
effects and precise exits remain open.

### NA01 constructor identity and installed static slots

**Would we choose this from scratch?** Yes. Verification knows both
absolute window bases and both counts. Only actual consumers need a
[descriptor](../crates/kagari-bytecode/src/verify/operands.rs).
A reference array can also read a verified range of initialized locals.
Keep that distinction. The [projector](../crates/kagari-bytecode/src/native/jit/managed.rs)
chooses the constructor kind, destination, payload, original PC and
storage obligation before relocation. A fresh getter now matches the
projected producer and its unique-use proof. Looking two original
instructions back was an extra dependency on the spelling of the copy.

A generated closure has an exact wire body even with no captures.
A named function value with no captures still needs ordinary binding.
The [linker](../crates/kagari-runtime/src/code/compiled.rs) uses the
verified closure entry to distinguish them and supplies the live tag.
For a struct it supplies the epoch. For an actor static the verifier
already knows the operation and root destination, but only the supplier
knows the installed slot. Unlinked code and a linked null word both
execute the original effect. This removes the linker search for static
reads among all effects with no scalar operands. It preserves the
[existing binding lifetimes](#na01-target-identity-and-physical-entry).

**Evidence.** On the same NA00 host with warm Release builds, 14 AWFY
artifacts retained 15,949,689 bytes after verification, down 9,924 from
89b2c0d8b. A compact consumer index replaces inline counts and a base
on every instruction. Projection stayed at 970,769 bytes. Across seven
[mixed transfer controls](#na01-mixed-scalar-transfers), all 102 arm64
blobs matched byte for byte and all observed frames ran natively in the
JIT run. No timing claim. A stripped static array probe reset element
zero to 34 and added element one (55) on every invocation. Both the
interpreter and linked JIT produced 89. Its unlinked canonical projection
identified five static reads at PCs 0, 4, 6, 7 and 15. Both canonical
images compiled to two host entries totaling 792 bytes. The native
effect test now exercises the unlinked callback with no static bank.

**Checks.** Passed 27 projection and async verifier tests, 11 Cranelift
JIT, 28 default SDK, 11 cancellation SDK and five Runtime tests.
Structure, fmt, workspace Clippy, links and diff checks passed.
Corrected the preceding checkpoint's object claim. The object test is
compiled only on x86_64 Windows MSVC. A direct local attempt to use
`CraneliftBackend::for_aot()` also reported this target requirement.
Windows object generation and full matrices remain in CI.
Next represent typed parameters on the actual incoming edges, including
switch redirection and loop-carried local definitions.

### NA01 explicit scalar edge arguments

**Would we choose this from scratch?** Yes for the [edge contract](../crates/kagari-exec/src/jit.rs).
A branch can now pass one input on its first edge and two in a different
order on its second edge. Previously each predecessor assigned every
successor's synthetic variables before executing its terminator. That
worked for acyclic staged scalars. Applying it to mutable locals would
send the old index through a checked loop increment, and could clobber
a source during parallel assignment. Supply inputs after the step
succeeds. Poll only the taken backedge. A folded hit can also share a
destination with an outlying case. The latter predecessor is the
residual switch itself, even when both supply the same value.

[Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/phi.go#L459-L552)
uses reaching definitions at predecessor exits to fill phi inputs.
Kagari already has verified edges, including the ones redirected by
folding. Keep the actual projected edge and typed IDs through lowering.
[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L770-L780)
requires explicit parameters before block instructions. Each [body instance](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs)
creates its own blocks, parameters and evaluated scalar values.
The [switch builder](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/switch.rs#L48-L64)
takes bare destinations. Share one forwarding jump per distinct target
that takes parameters. Ordinary branches carry arguments directly.
Keep sealing after the last generated predecessor, including cold
recovery. A frame with mutable local or root homes still relies on
frontend variables. Those definitions and their cyclic joins remain
to be migrated.

**Evidence.** Strengthened the folded projection and native callback
tests. Replayed the former as a source-free, independently resealed
artifact with an identity callee. Keys 0, 1, 100, 101, 102 and 11
returned 0, 1, 23, 101, 102 and 11 after overwriting the selector with
99 before the call. The interpreter and JIT each executed 13 observed
frames. Warm JIT took twelve private entries. The residual CLIF table
now shares two forwarding blocks for its parameterized destinations.
Against 6fa75b050 the 316-byte arm64 function had identical branches,
table words and hot code. Only registers at the cold error return
changed. Four stripped overwrite and join controls retained seven
observed frames each, with six warm private entries on the staged cases.

Same warm Release setup and four-pair projection probe as [above](#na01-unified-scalar-consumers).
The switch cost 3.51 to 3.57 us, the staged join 3.79 to 3.75 us and
193 sites 46.58 to 46.00 us. Retained bytes changed from 5,424 to 5,456
on the switch and 5,412 to 5,380 on the staged join. Four u32 fields
replace three machine words but the switch now names both real edges.
The 14 AWFY artifacts retained the same 970,769 bytes. A short isolated
unequal-array control with no such transfers moved from 5.09 to 5.60 us.
With 1,200 projections per sample, equal-length executable names and two
measurements per process interleaved with equal and late array inputs,
four alternating pairs gave 5.09 to 4.95 us. The direction did not
replicate. No preparation or throughput win claimed.

**Checks.** Passed 17 projection tests, nine Cranelift JIT tests, four
cancellation JIT tests, tier accounting and 13 SDK cases. Structure,
fmt, workspace Clippy, links and diff checks passed. Windows objects,
full suites and platform matrices remain in CI. Next unify the local
and window definition graph. Resolving joins across rewritten edges
must not grow a list of special cases for each future transformation.

### NA01 shared projected definitions

**From scratch.** Yes to one [definition graph](../crates/kagari-bytecode/src/native/ssa.rs)
over actual projected edges. The two consumers previously disagreed on
when to build the graph. Array proofs used the original CFG and call
arguments replayed each rewrite. Following the [edge model](#na01-explicit-scalar-edge-arguments),
retain verified operation ranges on surviving blocks, give synthesized
blocks no decoded writes and enumerate each terminator's successors in
one place. A successful selection defines its columns. A miss retains
their inputs, even when both arms go to the same join. Give that miss
a distinct predecessor. Resolve reads directly at surviving accesses
and drop the sealed list of candidate ordinals. The remaining local
slot interface to native emission is temporary.

For example, keys 7 and 8 select (0,0) and (1,1) over (0,2).
On arrays of lengths two, two and one, reading the first column,
second column and first column respectively proves just the first read
safe. Stripped VM and JIT controls returned 7 for key 7 and reported
ArrayIndexOutOfBounds in choose at PC 14 for 8 and PC 13 for 9.
Stage the second column before selection and call identity after the
reads. The result is the old 2 with three observed native frames.
The two errors move by exactly the inserted word to PCs 15 and 14.
The five arm64 blobs for the earlier residual switch were byte-identical
to ed4ddc4af. Equal and unequal loop controls retained all three JIT
frames and the late shorter array still failed at PC 11.

**Cost.** Same NA00 machine, warm Release, default parallelism and
[resident projection probe](#na01-unified-scalar-consumers). Four
alternating pairs against ed4ddc4af, medians of eleven batches after
two warmups, 150 projections including drop per batch (20 above 20 KB
and on the long chain). With 128 values crossing 32,768 jumps, adding
ranges to individually allocated predecessor lists raised peak requested
bytes from 7,757,231 to 8,020,919. A single flat predecessor table
brought this to 7,614,355 and preparation from 2.254 to 1.507 ms.
The small equal and unequal arrays still retain 3,140 bytes each but
peak at 4,976 instead of 3,432 while the graph and projection coexist.
Across the 14 AWFY files summed seal bytes fell 15,949,689 to 15,944,641.
Retained projections and summed peaks stayed at 970,769 and 981,178.

The first flat version took 4.4% and 5.5% longer to prepare Storage
and the rare 64-argument case. One indexed use requested local facts,
but that also indexed 64 and 128 outgoing writes respectively despite
already bound arguments. Index only namespaces with unresolved uses.
Final pairs measured 10.38 to 9.60 us and 23.43 to 22.45 us. Combined
selection and call took 8.10 to 6.26 us. These measure preparation only.

**Checks.** Passed 18 projection and six focused SDK tests after packing.
Earlier shared-graph checks covered seven Cranelift, ten SDK and six
cancellation cases. Four stripped long chains and four staged controls
passed. Structure, fmt, workspace Clippy, links and diff checks passed.
Full suites, Windows objects and platform matrices stay in CI. Next use
the same definitions for executable local values including cyclic joins.

### NA01 executable scalar definitions

**From scratch.** Yes to a definition for every scalar result, an alias
for an evaluated argument, and an explicit home for recovery. No to a
second scalar evaluation model for adjacent moves. For example, the
two operands of a call can be different definitions of slot zero.
Even after a third write, both expansion and recovery can use the two
original IDs. Removed Stage, the captured/local distinction and the
adjacency scan. Root publication and verified window retirement still
apply. [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs)
binds typed block inputs per instance, including slow loop clones.
It still uses frontend variables across backend-created branches.
A helper uses the original physical homes in bank order, including when
they are the reverse of definition order. It reacquires the result bank
after a relocating callback. Block zero takes parallel inputs from the
ABI or self-tail restart. A normal backedge cannot reload a capture.

[Go's forward references](#na01-explicit-scalar-edge-arguments) let a
block issue its first read before the predecessor state exists. Here
the sources can also be a folded selection or a successful loop step.
Use the [projected graph](../crates/kagari-bytecode/src/native/ssa.rs)
and [resolve](../crates/kagari-bytecode/src/native/ssa/joins.rs)
one demanded position at a time. All incoming edges are already known.
Moving read discovery into the projection changed visit order and the
existing two-backedge test detected a redundant parameter for the
unchanged limit. A single self-input check is order dependent. Apply
the single-external-value rule from [Braun et al., CC 2013, section 3.2](https://pp.ipd.kit.edu/uploads/publikationen/braun13cc.pdf)
while closing each strongly connected component without Rust recursion.
The limit retains its one ID. The checked step and original index still
merge separately at the poll block and header. This does not recursively
minimize nested components with multiple external values.

**Execution and cost.** Compared to 2bb6a2128 on the same NA00 machine
and [projection protocol](#na01-shared-projected-definitions). The
[hand-CLIF control](../benchmarks/examples/raw_cranelift/kernels.rs)
with 192 cold diamonds and one surviving call builds the joins directly.
Its checked SpeedAndSize latch uses 387 CLIF blocks and 6,220 arm64
bytes. The JIT still has 1,487 blocks, one call and 19,592 bytes in the
kernel. All kernel bytes matched the previous projection. The same
[context, admission, count and status costs](#na01-ordinary-calls)
remain. Separate diagnostics counted 15,001 private entries. In the
overwrite and join controls the six warm private calls now expand.
The folded switch went from twelve to one. The two-level failure
test keeps both machine edges observable with a leaf larger than the
expansion budget. It still checks both fault PCs, pending storage,
success and the admission miss after an operand overwrite.

The initial 193-site projection rose from 47 to 282 us. Timing
individual phases in an isolated bytecode build attributed about
186 us to the predecessor walk. Every lookup searched all writes
despite knowing its block. Index each block's own range and group
unresolved reads by position during projection. With cyclic resolution
and immutable output slices, four fresh alternating pairs gave the
following preparation medians. Requested bytes include projection only.

| Stripped input | Projection and drop, us | Retained bytes | Peak bytes |
| --- | ---: | ---: | ---: |
| 193 sites | 45.29 → 104.85 | 120,012 → 125,302 | 125,369 → 191,471 |
| Rare 64 | 22.14 → 35.57 | 53,424 → 51,628 | 64,768 → 66,452 |
| Storage | 9.76 → 12.32 | 13,977 → 13,941 | 14,073 → 14,339 |
| Havlak | 111.05 → 193.04 | 165,365 → 163,231 | 166,133 → 164,637 |
| 128 inputs, 32,768 jumps | 1,538 → 1,471 | 4,731,139 → 4,720,899 | 7,614,355 → 7,740,259 |

Across 14 AWFY artifacts retained bytes rose from 970,769 to 981,395.
The fused step keeps its verified word PC in u32 so its new result ID
does not widen every block. Preparation is still a regression. The
193-site kernel now retains 390 edge records. Each repeats source,
destination and parameter. The backend finds the same parameter order
again, then declares frontend variables for every SSA definition. Wide
joins can multiply edge storage by every live position before tier
accounting. Next remove repeated edge structure and global sorting,
measure the true shape of large joins and keep projection cancellable.
Reference SSA, operation origins and explicit effect exits remain open.

**Checks.** Passed 18 bytecode projection, 18 Cranelift, four targeted
cancellation, 18 Runtime and 13 SDK cases. The effect test now uses
both a private call and standalone execution. The self-tail test
also crosses a normal backedge. Split array tests at their semantic
boundary after the structure checker reported 1,207 effective lines.
The two moved tests, structure, fmt, workspace Clippy, links and diff
checks passed. Stripped VM and JIT controls kept both original bounds
faults (PC 11 and PC 16), the combined selection results and faults,
and the four long-chain and four staging oracles. Bounce, Storage and
Havlak artifacts returned 1 with full observed JIT coverage. This is
a correctness sample, not an updated scorecard. The Windows object
fixture was migrated. Its execution and full matrices remain in CI.

### NA01 block-owned arguments

**Decision from scratch.** Yes to one predecessor list per destination
and one column per parameter. The previous projection sorted a global
list of four-word records. Lowering then reconstructed block signatures
from it. For two keys reaching the same destination, the verified graph
already knows the unique source block. Keep that source once, append the
evaluated inputs in predecessor order and consume the same signature
for ordinary entries, restarts and cloned loops. Charge every incoming
value. The four-byte handle follows Cranelift 0.137.1
[EntityList](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/entity/src/list.rs#L11-L67).
Here the body seals its pool once and drops all columns together. It
needs no recycling. Write the handle directly to the destination.
Installing even empty handles from a side table took 1.63 vs 1.46 ms
on a chain with no arguments.

**Evidence.** Same [projection protocol](#na01-shared-projected-definitions)
and machine as above, four alternating pairs against ceb00a45a. Seed
128 locals with 1. At each diamond test the first against 2, reversing
the branch on even steps. One arm replaces all locals with 3 on odd
steps or 1 on even steps. Pass all 128 to a surviving fold of first
plus last minus 1. Each join needs 256 inputs even though only two
affect the answer. All three stripped programs returned 1 in the VM
and JIT with two observed native frames each.

| Diamonds | Projection and drop, us | Retained bytes | Peak bytes |
| ---: | ---: | ---: | ---: |
| 1 | 27.92 → 25.67 | 17,663 → 16,159 | 32,449 → 30,229 |
| 32 | 649.55 → 467.63 | 328,159 → 280,031 | 528,021 → 444,617 |
| 128 | 2,823.91 → 1,982.90 | 1,289,695 → 1,097,183 | 2,070,933 → 1,737,545 |

The 32,768-jump chain took 1.45 → 1.46 ms with identical memory.
The 193-site kernel matched every arm64 byte against the preceding
[hand-CLIF comparison](#na01-executable-scalar-definitions). Narrow
joins can cost more space. Retained projection bytes rose from 125,302
to 129,190 there and from 981,395 to 984,571 across 14 AWFY artifacts.
A vector in every body had raised the latter to 1,001,115 before
sealing. The product of live positions and incoming edges still matters
before tier admission. Keep that preparation cost open alongside the
earlier projection regressions. No new admission limit.

**Checks.** Passed 18 projection, 18 Cranelift, four cancellation, 18
Runtime and 13 SDK cases. Repeated projection, SDK and stripped controls
after writing handles directly. Selection, precise faults, long chains
and staging kept their oracles. Structure, fmt, workspace Clippy, links
and diff checks passed. Windows execution and full matrices remain in CI.

### NA01 local reference definitions

**Decision from scratch.** Yes to a single definition space and a
separate choice of physical locations. When a closure is read before
a call overwrites the same local, every dispatch arm must use the old
receiver and define the same new result. A loop can merge either result
with the original input. A later collection may change the carrier
without changing the logical definition. As in LLVM 18.1.8
[statepoints](https://releases.llvm.org/18.1.8/docs/Statepoints.html),
no earlier machine pointer can be used after a relocation. Kagari
currently publishes and refreshes the actor's own banks, including
pending callers. A reference parameter therefore has one collector
home on all incoming paths. Keep addresses out of edge arguments.
[LLVM deployment](llvm-aot-design.md#roots-and-managed-objects)
has the same obligation.

[Exec](../crates/kagari-exec/src/abi/representation.rs) owns the exact
value and cell declarations for both artifacts and projected bodies.
Keep one type per original local and a bank and index per definition.
Use the same [solver](../crates/kagari-bytecode/src/native/ssa/joins.rs)
for references and scalars. A local copy defines a new value. An
outgoing copy still protects its evaluated source in the actual window.
Keep root reads, missing inputs and the intermediate array of a fused
string join in the effect. Boxing the 64-byte description keeps the
instruction at 40 bytes. Count both banks in tier preparation and
compute the existing scalar expansion cost once per target.

**Evidence.** Same [projection protocol](#na01-shared-projected-definitions)
and NA00 machine, four alternating pairs against caaeddb82. Storage
took 12.52 → 14.37 us and Havlak 200.10 → 251.92 us. The 193-site and
128-diamond projections stayed within 2%. The 14 AWFY projections
retained 984,571 → 1,058,193 bytes. Havlak's increase of 11,618 bytes
includes 6,048 for 378 exact declarations, 1,788 for 447 reference
definitions and 1,182 for wider scalar homes. Nine new reference
parameters have 18 inputs. The wide scalar case grows by 66,118 bytes,
including two additional bytes per definition. Keep these costs open.
An array use still walks the original definitions even though the
final operands now identify both inputs. Replace that second analysis
before tuning storage. Root windows still need explicit use IDs and
shared replay ownership.

Both [repeat loops](#na01-full-width-array-bounds) matched every arm64
byte, including the 380-byte kernels. The 92-byte hand-CLIF control
forwards the stored value. Kagari still computes the payload address
three times and reloads. The 193-site kernel was also byte-identical
with 15,001 private entries. No execution speedup claimed.

**Checks.** Passed 18 projection cases, 18 Cranelift plus six cancellation
cases, 18 Runtime plus two collection and interpolation cases, 34 SDK
cases and three SDK cancellation cases. Exercised temporary and final definitions across a backedge,
a mixed entry with a high physical root, deferred arguments, reentry
and retained selection. Stripped controls kept all four bounds fault
PCs, switch, staging and long-chain oracles. Bounce, Storage and Havlak
returned 1 with full observed JIT coverage. Structure, fmt, workspace
Clippy, links and diff checks passed. Full and Windows execution remain
in CI.

### NA01 range analysis on executable definitions

**Decision from scratch.** Yes. A repeat consumes its count once. If
the count local later changes from 1 to 65,537, the array still has
one element. Take that exact input ID from the repeat. Use a fused
concatenation's root count for the intermediate array only. Propagate
over the [executable graph](../crates/kagari-codegen/src/compact/guards.rs),
borrowing the same parameter columns as the backends. Wait for the
whole solution, including late writes. As in the
[SSA study](#na01-executable-scalar-definitions), a block needs the
last definition of each written position at exit. Link those writes
while projecting. Selection outputs exist only on the hit edge.
Drop the ordinal search, write sorting, implicit temporary numbering
and second predecessor walk. Release construction scratch before
solving intervals. The verifier still owns validation and the existing
work allowance for optional proofs.

**Evidence.** Same NA00 machine and
[projection protocol](#na01-shared-projected-definitions), four fresh
alternating pairs against 456b5525f. Projection and drop in us
fell from 7.78 to 4.88 for equal repeats, 7.66 to 4.66 for unequal,
5.68 to 2.63 for the late overwrite, 106.49 to 98.79 for 193 sites,
1,989.87 to 1,197.78 for 128 wide diamonds and 1,457.65 to 1,349.93
for the long chain. Storage fell from 14.47 to 12.62 and Havlak from
250.40 to 222.74. Havlak is still above 200.10 before reference SSA.
Storage peak rose by 108 bytes. The wide peak fell by 121,300 bytes.
The inline local effect fits the 40-byte instruction and removes
4,928 retained bytes across 14 AWFY artifacts. The temporary source
index scales with definition count in functions creating and accessing
arrays. Include it in future wide memory measurements.

Both [repeat controls](#na01-full-width-array-bounds) and the 193-site
kernel retained identical arm64 code. Separate diagnostics counted
15,001 private entries. The redundant reload remains. Investigate
where the successful store first loses its value before changing CLIF.

**Checks.** 18 projection cases, six Cranelift, two Runtime, 12 SDK
and two cancellation cases passed. Stripped VM and JIT preserved all
four bounds fault PCs, wide and sparse joins, staging and long chains.
Bounce, Storage and Havlak returned 1 with full observed JIT coverage.
Fixed a missing import and the structure check's qualified iterator
path. Structure, fmt, workspace Clippy, links and diff checks passed.
Exhaustive and Windows execution remain in CI.

### NA01 committed store values

**From scratch.** Yes to retaining the checked value where its identity
is first known. In `a[k] = (a[k] + i) & 255` followed by `sum += a[k]`,
[MIR](../crates/kagari-mir/src/passes/memory.rs) discarded the value at
the store. KBC emitted another get at PC 20. CLIF rebuilt the address
and arm64 loaded again. [LLVM 18.1.8 EarlyCSE](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/lib/Transforms/Scalar/EarlyCSE.cpp#L1601-L1631)
advances the memory generation and makes a matching store available to
later loads. Kagari can share the existing field rule with cells and
elements. Keep the checked store, invalidate its entire alias class,
then on normal continuation remember the exact SSA receiver, index if
present, and value. Require the same semantic type. Keep call, module,
Host and suspension barriers. No backend alias inference is required.

**Evidence.** On the NA00 machine, rebuild the two
[repeat controls](#na01-full-width-array-bounds) with release checked
overflow. Hold the release JIT worker at 711e065f8. Four alternating
fresh pairs, two warmups and five resident 10 ms batches each, gave
median times of 403.95 to 310.77 us for equal lengths and 405.17 to
310.68 us for unequal. All three frames ran in JIT. The kernel fell
from 380 to 348 bytes and the loop from 19 to 14 instructions, one
load and one store. Hand CLIF Speed with a direct data pointer emitted
92 bytes with either an explicit reload or its SSA value. It already
forwarded the store. Four fresh processes, two warmups and five batches
of 32 pairs of 250,003 iterations gave 381.32 and 381.57 us respectively.
It retains a general second overflow test where Kagari proves the
addends nonnegative. This isolates the reload on the successful path.
It does not compare managed allocation, recovery or overall performance.

**Checks.** Two strengthened MIR assertions failed before the change.
Six MIR cases passed after correcting shifted test positions for the
different-receiver witness and separating the alias cases when the
owner reached 1,218 effective lines. Eight SDK cases cover aliases, traps,
pending roots, collections and once-only effects. Stripped VM and JIT
preserved both results and the late bounds failure in main at PC 11.
Structure, formatting, workspace Clippy, links and diff checks passed.
Exhaustive and Windows checks remain in CI.

### NA01 evaluated root inputs

**From scratch.** Yes to one typed operand range for both banks.
Suppose two arms stage a or b at root 3, then overwrite local a with
b before calling `read`. The true path still passes a. The old
projection recorded a physical slot, and only nearby copies could
supply an ID. The [solver](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
now joins evaluated IDs at the consumer. A root merge takes its type
from a representative declaration, never its physical address. Keep
the [relocation rule](#na01-local-reference-definitions) and use the
actual published slot across intervening writes or collection.

Direct, dispatched and expanded calls no longer allocate separate
source lists. The [installed operation](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
also borrows the caller's range. [NA03](#na03-one-staging-decision)
moves the complete suffix proof to the operand producer. The linker selects
installed primitives after projection. Canonical effects still require
physical roots. NA03 owns replacing this adapter with precise handoff.

**Evidence.** Reseal a checked stripped function selecting between
`[7]` and `[9]`. Move staging from PC 4 to both predecessors at PCs 1
and 3 and overwrite a at PC 4. Omitting either required input is
invalid (tested the second arm). Both policies retained a window
parameter. VM and JIT each entered five frames on both programs.
Unobserved diagnostics recorded four direct entries on the staged
variant. Arm64 writes either input at +24 before overwriting +0 and
calling the child at the original PC 5. Both programs matched every
pre-change machine byte. The 193-site caller also matched with 15,001
private entries. The hand-CLIF gap on surviving calls remains open.

Same NA00 machine and [projection protocol](#na01-shared-projected-definitions),
four alternating pairs against 711e065f8 on identical KBC. The first
version added 5.1% on 128 wide scalar diamonds. Host arm64 entered a
144-byte snapshot helper frame even for each of the 16,512 constants.
Dispatch once on the sealed operand role and pass the verified range
only to consumers. This reduced the regression to 1.7% (1,196 to
1,217 us). The staged join grew from 3.36 to 3.75 us with the new
column. Storage took 12.66 to 12.93 us and Havlak 222.61 to 220.34 us.
Across 14 AWFY artifacts, retained bytes fell from 1,053,265 to
1,040,693 and summed individual peaks from 1,078,959 to 1,067,291.
Storage retained 132 more bytes. Instruction size stayed at 40 bytes.
Keep join preparation and the remaining Havlak cost open.

**Checks.** Passed 19 Bytecode cases including future order, seven
Cranelift and three cancellation cases, three Runtime cases, 12 SDK
cases plus focused reruns covering closure dispatch and two cancellation
cases. Stripped narrow and wide joins passed. Bounce, Storage and
Havlak returned 1 with all observed entries in JIT. Structure, fmt,
workspace Clippy, links and diff checks passed. Windows and exhaustive
matrices remain in CI.

### NA02 diagnostic entries

**From scratch, yes for the counter boundary.** One public transfer
into a loop can start 15,001 private calls. Runtime counts the transfer.
Only the explicit `jit-entry-counts` build emits child updates, including
the extra argument, result and join values in the recursive worker.
Keep the context layout identical for separately built consumers. As in
[Clang 18.1.8 instrumentation](https://releases.llvm.org/18.1.8/tools/clang/docs/SourceBasedCodeCoverage.html#compiling-with-coverage-enabled),
select counters at build time. Here the events are machine entries after
expansion, so inspect ordinary emission independently. The matched
[reference runner](../benchmarks/tools/jit_reference.py) now requires
a separate untimed worker on the same artifacts and policy. Only its
physical counts feed the call screen. Save both builds' provenance.

**Evidence.** M1 Max, 32 GiB, macOS 26.6.2, Rust 1.100, Cranelift
0.137.1, cached release builds with default jobs, default benchmark
features with and without `kagari/jit-entry-counts`, no polling.
Four alternating fresh process pairs, single worker, fixed KBC,
two warmups then five checked execution samples excluding compilation.
Full Towers went from 46.312 to 44.811 ms (paired ratio 0.971,
0.960–0.984), Permute from 27.873 to 26.994 ms (0.970, 0.951–0.974).
Separate dump runs with and without counters matched projected plans
for all bodies. Observed JIT entries were 19,668,602 and 18,740,002,
unobserved diagnostic private counts 9,830,401 and 3,621,001.
Text fell from 6,956 to 6,816 and 3,824 to 3,756 bytes. The checked
Fibonacci(8) worker now takes and returns just i32.

**Regression still open.** For 192 cold sites followed by 15,000
checked adds (step 3, 10 ms batches), counting off increased 20.449 to
23.850 µs, 1.167×. The unchanged hand CLIF `speed_and_size --sites
--latch` took 14.041 µs (11 samples), leaving 1.698×, over 1.25×.
The same arm64 call offset and 48-byte child survive. The latch loses
a load, add and store but still has 17 instructions including a branch
on invariant resource credit, widened operands and packed status.
An isolated CLIF loop without cold prefix or resource check, same
successful arithmetic and a separate overflow exit, took 13.97–13.99 µs
with packed words, separate status or typed arguments, about 30 µs
with counters (four reversed-order runs, 2 + 5 batches of 1,024).
This does not isolate the slowdown in the larger caller. Diagnose
admission and layout before attributing the gap to the scalar ABI.
Keep the diagnostic split independent of those changes.

**Checks.** Ordinary and diagnostic Cranelift call cases, SDK private
paths and cancellation, source-free JIT consumer, six matched runner
tests and a real three-case paired micro run passed. Runtime counts
1/1/1 and physical 2/2/1 agree on folded delta pair, window and
palette. The first recovery attempt after deep recursion can grow
Scratch again. Check observed recovery first and warmed private
dispatch separately. CI retains exact physical oracles. Structure,
fmt, workspace Clippy, links and diff passed. Platform and exhaustive
coverage remain in CI.

### NA02 physical storage admission

**From scratch, yes for resource ownership.** When a caller can hold
`next(x) = inc(x)` entirely in SSA, a full Scratch need not reject
`inc(1)`. The explicit public-entry diagnostic materializes the calls. Arithmetic overflow
replays the untouched call and can first exhaust actual storage at its
caller. The interpreter and JIT no longer transport synthetic bank
ends through verification, projection, installation or expansion.
Expression depth still bounds compilation and identifies hidden polls.
As in [Go 1.24 stack guards](https://github.com/golang/go/blob/go1.24.0/src/runtime/stack.go#L16-L60),
bound physical use and leave space for helpers. Kagari cannot move the
embedding thread's stack. The proved scalar worker needs at most
`1 + floor(height / expanded_levels)` concurrent worker frames and
no Scratch. The existing Rust reentry guard is independent. Native
reentry with unknown headroom and final prologue accounting remain
under review before changing private argument layout.

**Checks.** The interpreter executed 4,097 non-tail recursive entries
under default limits. The checked worker succeeded with only its
outer frame's storage. Observed calls, fault replay, Host reentry,
GC, parked chains, nested leases, cancellation and retry retained
their exact outcomes. Early test budgets undercounted outgoing words
or spare capacity, and some cold assertions assumed a first call
would always grow Scratch. Use actual windows for tight failures and
check observed and unobserved routes separately. Passed eight projection
tests, 11 Cranelift cases, one polling and three diagnostic reruns,
23 Runtime unit cases plus seven with cancellation, reload integration,
SDK conversion and 53 ordinary, 43 diagnostic and 19 cancellation JIT
cases including focused repairs. Stripped carrier and standalone JIT
consumers, both orders of the embedded admission check, its cancellation
build and the 1 KiB tail check passed. Structure, formatting, workspace
Clippy, links and diff passed. Full matrices and Windows AOT remain in CI.

**From scratch, no for surviving scalar calls.** Same machine, toolchain
and execution protocol as the preceding checkpoint. Fixed checked KBC,
default release workers against `79aa1360f`. Four alternating pairs
on the 26/27 scalar controls returned 1 with 1,912,002 observed VM or
JIT frames each, 1,092,401 warm private calls and 32,496 publications.
Medians were 30.41 and 30.60 ms during concurrent test builds. Use
these as route evidence only. Six separate alternating quiet pairs
(10 ms batches) measured hot-last 128/129 at 9.48/9.49 µs, one
private call each. Site 193 fell from 23.85 to 15.34 µs with the
same checked child and two fewer latch moves. Hand CLIF with the
192 cold branches and optional invariant credit check took 14.03–14.17
µs on packed, separate-status and typed variants.

Hot-first 128/129 regressed from 60.18/74.77 to 64.68/99.48 µs
(1.076×/1.334× paired, 15,001 private calls each). The outer hot
loops differ only in the relocated call. The child now saves an
extra register pair at 129, with different branch layout. Neither
explains the full gap yet. Hand CLIF `step(value, delta, marker)`
used the same checked add, negative marker loop and 127/128 cold
conditions, then reset the marker after each step. Check 0, −1,
−128, −129 and overflow. Six reversing processes, two warm and
five measured batches of 256. Three typed i32 arguments with status
took 13.99/14.03 µs. The packed credit, staged words and status form
took 39.00/38.97 µs, adding pending PC and publication checks gave
40.50/40.47 µs. These isolate successful work with a failure exit,
without Runtime recovery. The actual callee also saves registers for
cold callbacks. The earliest unnecessary staging decision is
[private signature selection](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs),
which forces any looping callee through an argument pointer. Replace
that model and separate helper conventions. Keep the regression open.

### NA02 platform callbacks

A private core calling a Rust poll function used to copy its own calling
convention into the import. Changing only that core to Fast could silently
change the callback's parameter registers and home space on Win64. From
scratch the owner of an external function determines its ABI. Use the
[Cranelift 0.137.1 module's target signature](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/module/src/module.rs#L878-L884)
for all Rust imports. The caller still declares the actual parameter
and result types. Keep production private calls on the platform convention.

The [mixed-convention test](../crates/kagari-codegen-cranelift/src/jit/compact/tests/calls.rs)
checks an import inside a Fast caller against the target triple. Local
arm64 runs covered seven callback and bank cases, three cancellation
cases and five SDK cases including reentry, retained calls and recursion.
All six hot-first 129 bodies matched the preceding machine bytes.
Structure, formatting, workspace Clippy and diff checks passed.
Windows execution and the complete test matrix remain with CI.

### NA02 stack arguments and probes

A temporary arm64 CLIF function with inline probes and a 20,488-byte
slot reproduced an underreported bound of 20,624 bytes. The probe loop
touches the sixth page after saving linkage, requiring 24,592 bytes.
The separate Runtime helper reserve covered the difference. From scratch
the emitter should bound every touch before the first instruction of
the body without borrowing helper headroom.

Cranelift 0.137.1 [final frames](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs#L2398-L2409)
already charge outgoing arguments to the caller. Add up to 16 bytes
for linkage. No machine tail call enlarges the incoming area.
[Probing after setup](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs#L2299-L2338)
can include the next linkage. Bound both [x64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/inst/emit.rs#L330-L366)
and [AArch64](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/inst/emit.rs#L3652-L3714)
by rounding the probed extent up to the ISA guard interval when probes
are enabled and a whole interval fits. This conservatively includes
unrolled probes. Rebuild affected Windows artifacts.

The reproduction, Runtime unknown-bound test and SDK recursion, recovery
and Host reentry passed locally. The [Windows object and JIT test](../crates/kagari-codegen-cranelift/src/object/tests.rs)
now crosses the loop threshold and checks the sixth page. Its execution
and the full matrix remain with CI.

### NA02 typed scalar operands

From scratch the callee's verified slot prefix determines the machine
signature. Loop shape has no role in argument representation. Use the
[target ABI](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
for registers and outgoing stack slots. The [executable limit](../crates/kagari-exec/src/decode_limits.rs)
of 4,096 inputs including captures fits Cranelift's block parameter
indices with context and credit. The 65,535-slot bank ceiling is a
separate storage bound. Private and expanded calls share ordered SSA
operands. Unpack closure fields and C ingress once. Keep rooted handoff,
the two result words and actual Runtime materialization on a miss.

The [542-argument test](../crates/kagari-codegen-cranelift/src/jit/compact/tests/calls.rs)
exposed both a stage write and missing outgoing stack arguments on the
former route. It checks both entries, a permuted NaN payload, negative
zero, signed input and Boolean selection beyond the register banks.
Locally 13 backend cases, three cancellation cases, the wide call with
diagnostic counts and with explicit backend credit under cancellation,
12 SDK cases and a source-free provider/root return passed. Structure,
formatting, workspace Clippy, links and diff passed. Windows stack
assignment, full matrices and platform timing remain open.

Same M1 Max, Rust 1.100 and release protocol as physical storage
admission. Six alternating process pairs against `dfac72b8f`, two warm
and five measured samples, 10 ms batches except unbatched 26/27.
Checked VM and JIT totals and diagnostic private routes were unchanged
on all seven controls. 26/27 measured 30.51/30.24 ms. Hot-last 128/129
were 9.47/9.46 µs. Hot-first 128/129 fell from 64.49/100.68 to
55.40/63.07 µs. The three i32 arguments now arrive in W2–W4 without
the three word stores and loads. Hand CLIF on the same checked step
and cold arms, six reversing processes as above, took 39.6 µs staged,
37.2 µs typed with pending publication, 18.6 µs with credit and packed
status alone and 14.0 µs with only the typed computation and status.

Site 193 regressed from 15.31 to 23.41 µs (1.529× paired). Child
instructions match. The parent now keeps both the typed increment
and its sign extension for cold replay across the call, alongside
two stack addresses. The loop spills the result at SP+24 and reloads
it each iteration. Hand CLIF with 192 cold checked branches, typed
arguments, context, credit guard and packed results takes 14.04 µs
without this spill, but has no Runtime recovery. Register allocation
chooses the spill. Materialization for an unexposed arithmetic child
first enters at private admission. Remove that obligation at its
owner and remeasure both layouts. Keep these gaps open.

### NA02 unframed scalar leaves

From scratch a terminal arithmetic fault needs a location. Keeping
the leaf's scalar bank and a frame slot available throughout execution
served no other purpose. As in the [HotSpot study](jit-v2-architecture-design.md#hotspot),
use the absence of safepoints only for the exact installed body.
Kagari also excludes roots, pending transfers and enabled polls.
The [exposure proof](../crates/kagari-codegen/src/compact.rs)
now selects machine-only admission for such a child. No credit argument,
bank setup, pending PC or caller publication is required on success.
The invocation context still supplies stateless helper addresses.

On failure, the [unused result](../crates/kagari-exec/src/jit.rs)
identifies the parent call word and exact selected body. The status
already carries the trap and child word. Publish pending ancestors,
keep the physical caller at its call and resolve the child against
the same lease. No repeat call or closure lookup. The earlier NA01
failure-only frame requirement is superseded. Calls with a possible
stateful miss still require full admission.

The two-call reproduction previously replayed argument 41 at PC 8
when the middle caller occupied the last frame. Now it returns 42 or
reports overflow at leaf word 13 with only the middle caller pending.
A real machine shortfall still recovers 41. The wide call also passes
with zero spare bank words. A [Runtime test](../crates/kagari-runtime/src/vm/jit/direct.rs)
checks body 0 at stable slot 1 after renumbering. A temporary SDK
probe with 192 checked increments and a final division, only the
caller's storage and two counted native entries reported the exact
child division by zero and returned 194 on retry with (4, 2).
Focused callback, root handoff, cancellation, reentry, reload, fault
and pending cleanup tests passed with separate diagnostic sampling.
Structure, formatting, workspace Clippy, links and diff passed.
Platform and exhaustive coverage remain with CI.

Same six-pair procedure against `ea6f9257b`. Checked counts on all
seven cases and private routes held. Site 193 keeps 15,001 private
entries without publication. Removing the child credit and displacement
freed enough registers to eliminate the SP+24 spill. 23.55 → 14.18 µs,
0.602× paired (0.574–0.603), against 14.03 µs for hand CLIF with the
same machine guard, context, typed operands and packed result, without
Runtime recovery. 26/27 measured 29.82/30.23 ms, hot-last 128/129
9.49/9.50 µs and hot-first 55.75/63.87 µs. Hot-first machine bytes
were unchanged. Its inline checked operations can replay a Runtime
call. The verified expression discarded the inner fault location
before native planning. Address that loss and current binding next.

### NA02 scalar expansion ownership

From scratch keep the checked add in its callee until the image
planner selects that call. A preceding expression substitution lost
the fault PC and obscured the call from growth accounting. Ordinary
scalar edges now carry the target even in a caller with roots. Keep
the distinct receiver and poll-aware proofs. This makes exact cold
faults possible. The emitter still replays those calls today.

Removing just the first pass counted both an add and its return
against 128 operations, even when replacing a call. The hot-last
128/129 cases went from one private entry to 15,001 and ~9.47 to
~14.13 µs. LLVM 20.1.8 credits [call site work](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/InlineCost.cpp#L1099-L1103)
and folds the [first return](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/InlineCost.cpp#L2388-L2394).
Kagari bounds projected growth, without a target instruction price.
Credit one replaced outer call and bind one return, cap unused
credit at its previous value and charge other transfers. A partial
path still needs the call. No change to the limit.

Same six pairs against `81104aa78`. Hot-last restored one entry
at 9.47/9.48 µs. Site 193 now also expands, 14.15 → 9.50 µs.
This does not measure surviving call speed. 26/27 retained their
counts at 29.90/30.38 ms. Hot-first retained 15,001 entries,
55.50/63.29 → 63.06/64.23 µs. The 128 regression is reproducible
(1.118–1.138×) despite smaller text. Investigate current selection,
replay and the resulting frame exposure against typed hand CLIF.
All seven VM and Full JIT oracles passed, with separate private
counts. Projection including the cancellation variant, Cranelift
calls and substitution, SDK scalar, retained, dispatch, pending,
reference and field tests passed. Structure, format, workspace
Clippy, diff and links passed. Full matrix remains CI-only.

### NA02 current binding at admission

From scratch bind once. A call to a checked add cannot change the
adopted image. The current implementation can assume the selected
callee until return, even when spare capacity is zero. The general
implementation keeps ordinary edges for a retained caller, exclusion,
observation or sticky reentry failure. This applies the [OTP 27.3.4
comparison](jit-v2-architecture-design.md#installation-selection-invalidation-and-ordinary-calls)
to Kagari's stronger rule for local calls. No live patching. General
calls still go through Runtime pending the NA03 retained route.

[Select](../crates/kagari-runtime/src/vm/jit.rs) code and its own bound
together before committing a reserved frame and on actual admission.
Keep the lease across helpers. The private stack divisor covers current
entries. Charge both texts only when an image expansion needs distinct
bindings. Other bodies share one entry. The independent poll-aware
and managed expression summaries still test active capacity. The
[retained shim](../crates/kagari-runtime/src/vm/tests/jit/calls.rs)
assigns an impossible bound to v1 current and v2 general, so testing
the wrong bound fails even if the right code eventually runs.

Same six pairs against `765259876`. Verified VM, Full JIT and private
counts on all seven. Hot-last 128/129 and site 193 went from ~9.48 to
~6.76 µs. Hot-first stayed near 64 µs. AArch64 dropped the capacity
mask and per-site branch, but retained seven saved registers and an
outgoing stack area for recovery. Total hot-first text increased
11,944/12,032 → 19,248/19,388 bytes including the general entry.
Eliminate replay for proven scalar faults before assessing that cost.

26/27 measured 29.99/34.93 ms. A second six pairs gave 30.09/34.50 ms.
27 regressed in both sets (1.149/1.155× paired, individual ratios
0.964–1.187). Wire 2 uses 112 rather than 128 bytes below the saves.
A smaller frame alone does not explain the spread. Recheck the final
scalar fault paths and the surviving call against the hand control.
Compile latency and the text increase remain open.
Runtime admission and publication, Cranelift calls and substitution
and the same SDK set passed. Structure, format, workspace Clippy,
links and diff passed. The object filter matched no tests on macOS.
Windows object coverage and full matrices remain with CI.

### NA02 exact scalar region failures

From scratch preserve a checked operation's terminal outcome all
the way to Runtime. Replaying a failed add could instead exhaust
Scratch at its caller. Apply the [unframed rule](#na02-unframed-scalar-leaves)
to the complete selected region. As in the [HotSpot comparison](jit-v2-architecture-design.md#hotspot),
a precise origin can survive elimination of a physical call. Kagari
retains an explicit status and needs no deoptimization. Full inline
ancestry and native PC maps remain NA03 work.

[Plan local operations and complete expansions](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
before declaring machine targets. Join the actual nested effects.
A surviving call, partial path, managed miss or enabled poll
still requires recoverable state. For a complete scalar expansion
execute even the instructions before an explicit trap. The former cold exit
restores the physical caller's roots. Carry the innermost body
and word with the nearest physical call PC, including through
an unframed parent and through the public adapter. Rebuild native
products for the appended invocation field.

A wrapper with only its own space now reports overflow at the
expanded add, with one native entry. Observation still fails
admission at the call. The poll-aware miss still owns its poll and
needs storage. Three SDK assertions expecting replay were changed
after reproducing these distinctions. The [two-machine-edge test](../crates/kagari-codegen-cranelift/src/jit/compact/tests/bindings.rs)
now distinguishes faults in body 2 word 13 and expanded body 3 word
21 at parent word 8. Public admission of body 2 instead preserves
call word 14. The wide pending Unit test now also reports body 6
word 21 at call 15 while preserving the staged high root and every
hole. The physical trap at 17 still covers the other path.
A temporary incorrect three-word demand recovered at
word 3. Restoring the actual two-word window preserved the intended
inner machine shortage and untouched argument. Selected SDK, backend,
Runtime publication and cancellation probes passed. All seven VM and
Full JIT controls and private counts passed. Eight machine recordings
matched after splitting planning and naming the origin lanes.
Structure, format, workspace Clippy, diff and links passed. CI
still owns platform and exhaustive checks.

Two six-pair sets against `09d0759e1`. Hot-first 128/129 retained
15,001 private entries. 63.23/63.71 → 18.76/18.74 µs and
63.40/63.20 → 18.73/18.75 µs. The step has no frame, replay or
pending chain. Total text including general code fell to
13,916/14,016 bytes, still above the original single version.
Hand CLIF on the same checked add and cold markers, same host,
opt level and ABI, six fresh processes alternating order, two
warmups then five batches of 256, took 13.98 µs with just typed
inputs, 18.63 with context, packed result and physical guard,
37.23 with pending PC management and 39.59 with staging too.
These controls omit Runtime recovery. They check the cold marker
boundaries and overflow. Separate the cost of the guard next.

Hot-last 128/129 regressed 6.75 → 7.82/7.80 µs, repeated at
7.85/7.87. Site 193 rose from 6.77 to 7.74/7.69 µs.
[Hand CLIF](../benchmarks/examples/raw_cranelift/kernels.rs)
`speed_and_size --sites --latch`, 11 batches of 4,096 with
hardware trap on overflow, measured 7.82 µs for the inline case.
Both generate the same eight AArch64 operations in the hot loop,
including CSET and TST between ADDS and the overflow branch.
The earlier version added a register move yet ran faster.
The cause of the timing difference is open. No padding or
size-specific policy. 26/27 measured 30.13/30.00 and 30.33/29.91 ms.
The intermittent 27 slowdown in the prior binary did not recur
in its paired median. Do not attribute it to a fixed correction.

### NA02 terminal machine calls

From scratch prove a fixed stack peak once. [Go 1.24.0's linker](https://github.com/golang/go/blob/go1.24.0/src/cmd/link/internal/ld/stackcheck.go#L175-L250)
adds callee height at call sites and takes a maximum up to the
next stack check. Kagari cannot grow the embedding stack or ignore
Rust helpers. Keep helper headroom. [Reserve](../crates/kagari-codegen-cranelift/src/jit/compact.rs)
the largest final unframed core above its caller, excluding the
child's adapter. That core has no surviving calls. Framed and
recursive edges still check dynamically. No cancellation boundary
moves. If a public peak cannot fit, admit a smaller eligible
implementation before execution. No branch or call is executed
just to establish stack demand.

Hand CLIF on the same host and toolchain, six alternating fresh
processes, 2 warm and 5 measured batches of 128. Hold context,
packed return and all cold failure PCs fixed. With the original
rotated loop shape, 128/129 sites cost 18.62/18.65 µs. Moving
the capacity test before 15,000 calls gave 18.63/18.61. With
a single header and fall-through return, 18.89/18.89 became
14.03/14.21. Same caller instructions apart from relocation.
Both controls check each cold overflow word. In isolation context
and packed result each cost under 0.002 µs by paired median.
The guard interacts with layout. Do not infer a production gain
from just one variant.

Six pairs against `e7915467b`. The hot-first caller lost the
subtract, mask, conditional and call replay. Still 15,001 private
entries. 18.77/18.85 µs, 1.000/1.001× paired, total text +140 bytes
per image including general code. Hot-last 7.85/7.85 µs, 193 sites
7.39 µs. 26/27 at 30.06/29.83 ms. No demonstrated speedup yet.
Investigate the two loop shapes from [MIR rotation](../crates/kagari-mir/src/passes/rotation.rs)
through interpreter fusion and final native layout. Avoid inferring
hotness from site count or a marker value.

The two-edge test initially expected recovery at word 8 with one
machine slot. That slot now includes the terminal child. With zero,
the actual shortfall recovers argument 41 at word 3. The polled
configuration retains the independent word 8 boundary. Checked
sibling maxima, overflow rejection, a 542-argument call, a retained
caller with room for only one successor implementation, real
exhaustion, cancellation and SDK regressions. VM, Full JIT and
diagnostic counts passed all seven controls. Structure, format,
workspace Clippy, links and diff passed. CI still owns Windows
and the full matrix.

### NA02 loop placement control

Keep MIR rotation. On the same M1 Max with Rust 1.100.0 release,
default Cargo parallelism, checked KBC, no cancellation or counters,
six alternating fresh process pairs compared ordinary lowering with
rotation temporarily omitted. Two warmups and five timed samples
per process, 10 ms storage calibration, build and JIT setup excluded.
At 128/129 sites, single header / rotated took 1.248/1.250× for JIT
hot-first and 3.737/3.757× for VM. Hot-last JIT 1.199/1.210×.
Both rare inputs and all execution counts checked. One-iteration
Towers and Permute controls stayed within 3% by paired median.

The pre-P0-3 CLIF exit ordering put the continuing arm second in the optimized single-header child.
The rotated child instead has two predecessors of the shared return.
[Cranelift 0.137.1](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/blockorder.rs#L199-L230)
places the return after the loop in both. Hand CLIF with matching
child sizes and failure PCs, default unoptimized emission and the
preceding six-pair protocol, isolated the *outer* loop. Falling
through into each iteration saved 4.68 µs. Removing just the extra
overflow test saved under 0.001 µs. With identical callers the two
children differed by 0.001 µs. Duplicating the rotated return added
12 bytes and saved 4.75 µs on zero iterations, with no clear gain on
one iteration. The probe simplifies caller failure handling. From
scratch preserve the caller's zero marker on the back edge for NA05.
The standalone callee lacks that evidence. Keep List's profitable
exit ordering and avoid a blanket layout change.

### NA03 retained scalar imports

From scratch keep the defining lease and adopted dispatch separate.
As in [OTP 27.3.4's external calls](https://github.com/erlang/otp/blob/c388a2d1b3f9918652276d4798692dd4d8ef97fc/erts/emulator/beam/jit/arm/instr_call.cpp#L144-L157),
a pinned caller can reach another implementation without entering
the interpreter. Kagari also needs this within one module. Use the
already checked stable slot and frozen visibility at admission.
[General code](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
calls the adopted scalar core, including where the new image has
expanded every local call. Keep calls with unknown effects intact.
[Runtime](../crates/kagari-runtime/src/vm/jit.rs) never grants old
code permission to use old expansions. A selected v1 closure retains
its operand order while v2 subtraction can trap in the v2 expanded
callee. A v3 static write followed by a trap must commit once.
The same closure calls v4 division on the next adoption.

[Reload protocol](../benchmarks/README.md#cold-sites-and-reload),
same host and release configuration as above. Four fresh pairs
against `8dbc46cd8`, alternating process and actor order. Warm
medians of 11 samples after calibration and three warmups. Separate
instrumentation changed 5,002 Runtime transfers into two plus 5,000
private calls, zero pending publications or finishes. Observation
still counts all 5,002. The timed old handler went from 561.96 to
6.68 µs (1.34 ns per call including wrapper). Fresh 2.62 µs.
**2.553× (2.527–2.588), still above 1.20×**. Single-iteration
old/fresh cost 307/157 ns. Repeated/once 1.000×, unrelated/repeated
1.001×, current with old/fresh state 1.007×. Subscribed/fixed
1.034× (1.026–1.065), still above 1.03× by median. Keep the
Scratch comparison open. Median repeated preparation 9.98 ms,
publication 85.9 µs, first call with adoption 27.1 µs. Diagnostic
text grew from 3,272 to 3,668 bytes initially and 3,288 to 4,648
on replacement, including inherited cores and C adapters.

Hand Cranelift `speed_and_size --reload` gave 6.26 µs indirect,
6.25 direct and 3.84 expanded. Its unrotated loop and hardware traps
differ. The actual general loop at 0x54 loads and checks the table
and target, calls via `blr`, tests packed status and adds with
overflow. Only the miss calls Runtime. The fresh loop expands and
uses the checked range. Merely changing call addressing cannot
explain the gap. Keep the general route for cold use. NA05 must
recover the current callee and its effects for hot retained code.
Measure the per-invocation table allocation and text growth separately.

Checked default and diagnostic SDK selection, cancellation, observed
and actual fault PC, stateful replacement, a 542-argument mixed
indirect call, publication failures, exclusion, tier lifetime,
pending roots, queued and parked work. The SlotPlan test initializer
initially lacked its inherited prefix. Fixed and reran the affected
Runtime tests. Structure, format, workspace Clippy and diff passed.
The context adds a trailing pointer. Rebuild generated artifacts
together. Managed handoff and broader private edges remain in NA03.
Full workspace and platform coverage remain in CI.

### NA03 final call positions

From scratch ask the emitter which call actually survived and where
it returns. A single script call can have private, finish and Runtime
continuations. A planned edge cannot supply those addresses.
[Cranelift 0.137.1 tags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/debug_tags.rs#L1-L34)
follow a call through lowering, including its argument moves. Only
[post tags on calls](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/vcode.rs#L986-L1041)
identify return PCs. [Collect](../crates/kagari-codegen-cranelift/src/jit/compact/origins.rs)
typed transitions before dropping each compilation context. Resolve
entries, cores, adapters and total recursive workers independently
after relocation. [Lookup](../crates/kagari-exec/src/jit/origins.rs)
borrows the image. Use the preceding byte for range selection only,
then the exact return offset. An instruction PC selects its own range.
Neither lookup dereferences an arbitrary address.

Checked calls and substitution (14 tests), polling back edge and
relocating effects with cancellation, six SDK cases including retained
faults and pending roots. Compared offsets against the ISA emitter's
call sites and verified three continuations at word 4. The preceding
reload check without private counters gave identical results and
entry counts on all 24 rows. Across six emitted images all 193
relocated functions (26,684 bytes) matched byte for byte. No compile
cost or speed claim. Structure, format, workspace Clippy and diff
passed. Windows and the full matrix remain CI work.

Only script and stateful transitions and adapter calls carry origins.
Total recurrence workers and stateless leaves need no safepoints.
Keep explicit trap statuses. Instruction origins inside expanded
regions, physical roots and native segment transitions remain open.
LA owns AOT address resolution after final linking.

### NA03 pending caller roots

From scratch keep live shadow slots at publication. A machine return
address alone cannot tell which Compact locals the continuation can
still read. For example, `replace_repeat(7, 2048)` passes a scalar
taken from an 8 KiB array and later uses two smaller arrays. Keeping
every local caused the child's second 8 KiB allocation to fail on a
12 KiB heap even after GC. Retain both smaller arrays and the child's
arguments. Release the old array when publishing the parent.

As in [Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/liveness/plive.go#L667-L749),
summarize reads and kills, solve block inputs, then walk backwards to
record live masks. Go tracks stack variables at machine safe points.
[Projection](../crates/kagari-bytecode/src/verify/roots.rs) uses
the sealed graph, word PCs and single-slot roots at handoff. Keep the
separate verification budget and Watch rules for parked Futures.
Propagate changed words without replaying block instructions. Each
block mask table fits the verifier's existing forward-state bound.
A dense map for 500,000 calls with 65,535 locals would take 4.096 GB.
Store changes per 64 slots instead. The selected batch owns the map,
including on a sparse tier. No lookup on unpublished returns.

Reproduced on 784bff124 in ordinary and counted SDK builds. The
[handoff test](../crates/kagari/tests/compact_jit/pending.rs) now
returns 37. Holding that SDK root forces the next failure at the
parent's allocation. Dropping it permits reuse and returns 41.
The final Arm64 caller has a direct branch with link at the call
from word 16. With both `jit-dump` features, `KAGARI_JIT_DUMP` and
`KAGARI_JIT_METRICS=1`, the first large call entered JIT from Runtime once,
made one private call, published one parent and collected once at
the child allocation. Corrected the diagnostic expectation after
confirming that the child expanded its leaf. Observed execution
enters all three. The ordinary build independently transferred once.

Checked three projection cases (including a two-word mask across
a loop and a replaced result), two Runtime cases for banks and
reentry, 29 counted SDK pending, reference and effect cases, the
ordinary pending group and the polled route with space for both
arrays. Fixture format, structure, format, workspace Clippy and
diff passed. No performance claim. Active helper operands, mixed
stack transitions and AOT recovery remain open. CI owns the full matrix.

### NA03 active transitions

The preceding witness now allocates one more array in the parent,
passing only the first element to the next allocation. On 9b28faab7
the second allocation failed at word 11, before any private call.
From scratch keep a single timeline with two distinct positions at a
call. At entry the current operation can still read its receiver. At
handoff the receiver has supplied the child. Both positions share the
[backward pass](../crates/kagari-bytecode/src/verify/roots.rs) and
the unchanged runs. Use original operations even for a constructor
reached only by a failed substitution. Recording only the machine
calls seen by a single plan loses these recovery points.

Use the selected image even for general, polled and retained JIT
entries. Apply the active mask once, before running a helper. Applying
it again inside the collector could drop the parts array that a
[concatenation](../crates/kagari-runtime/src/vm/strings.rs) just
installed. Preserve staged arguments and every read of a local array
run. Watch and parked frame policies remain independent.

The first large call now fits three successive 8 KiB allocations in
12 KiB on private and polled routes. The diagnostic run above reports
two collections, one direct child and one publication. The external
root still blocks the next call at the first large allocation. Checked
three projection cases including capture and receiver lifetimes, 39
ordinary SDK cases covering effects, fields, reference calls, pending
frames and tiering, six polled cases including Host cancellation and
retained selection, and five Runtime bank and reentry tests. Structure,
format, fixture format, workspace Clippy and diff passed. Full matrix
and platforms remain CI work.

Clearing local slots takes work proportional to the local prefix per
stateful transfer. Measure wide frames before changing root storage.
Dynamic Runtime calls can still retain a last-use box until return.
Check that handoff separately. No timing or AOT claim.

### NA03 dynamic receiver ownership

On 1ed883910, `replace_capture(17, 1440)` reached word 5 of its
closure and failed to allocate on an 8 KiB heap. The first array's
5,760-byte payload was dead in the closure. The caller still held
the closure box and therefore every captured reference. The entry
mask alone could not release that edge during a Runtime call.

From scratch give every call one handoff, irrespective of the route.
Use the same continuation position as a published machine child,
after transferring Script arguments and captures or preparing the
Native window. A [suspended caller](../crates/kagari-runtime/src/vm/jit.rs)
keeps a map and base index across possible Scratch growth. Admission
and target selection cannot collect. A failure before the transfer
leaves the original roots intact. Effects continue to use the input
position. Reuse their validated instruction index for dispatch.

The [existing dynamic test](../crates/kagari/tests/compact_jit/reference_calls.rs)
now returns 22 through Runtime and 34 unobserved. The older SDK
array still reads 32 after both collections. On Arm64 the caller
at word 8 calls the wrapper, whose word 1 selects the closure.
The same dump and metrics procedure as above records two direct
entries, two published parents and two finishes for one JIT entry
from Runtime. Confirmed the polled route with three Runtime entries.
Checked ten ordinary JIT cases, four with cancellation and seven
artifact cases including Host interface reentry, reload, loans and
trap cleanup. Structure, format, fixture format, workspace Clippy
and diff passed. No performance claim. Mixed-stack diagnostics and
platform CI remain open.

### NA03 mixed segments at explicit capture

From scratch walk the published script frames once. Preserve their
actual entry paths for diagnostics. Looking up an installed function
or a final return address cannot distinguish a private child from
Runtime fallback at the same word. [Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/runtime/traceback.go#L595-L615)
uses a callback marker to join Go and C unwinding. Kagari needs no
Rust unwinder. Mark the first admitted frame of each reentry and
mark JIT or AOT admission and published private children independently.
Only `jit-dump` writes or reads these markers. The [existing frame](../crates/kagari-runtime/src/vm.rs)
stays 24 bytes. Both result registers and [linked static slots](../crates/kagari-runtime/src/code/statics.rs)
fit the low 16 bits. No stack quota or public trace format changed.

Extended the [Host test](../crates/kagari/tests/compact_jit/effect_calls.rs).
At word 25 the Arm64 producer emits both a direct call and a Runtime
transfer. After two collections the [diagnostic capture](architecture/runtime/calls.md#capturing-mixed-calls)
showed a private frame at word 8, a reentered JIT caller at 25, an
interpreted caller at 12 and the outer JIT frame at 6. With observation
only the innermost route changed to a JIT entry from Runtime. Checked
each source expression, elision on the innermost frame alone, zero
omissions, the caller PC and continued access to an outer array.
Retained Native capture reported the old closure at epoch 0 and
its new caller at epoch 1 after publication.

Four ordinary SDK cases, two polled cases and six diagnostic Runtime
cases passed, including static failure, retained reentry and self-tail
replacement. Structure, fixture and Rust format, diagnostic and workspace
Clippy and diff passed. These markers describe synchronous script frames.
They do not identify machine instruction ranges inside expansions.
That mapping, AOT transitions and platform CI remain open.

### NA03 expanded fault positions

From scratch keep a sparse parent chain in the defining image.
[Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/runtime/symtabinl.go#L12-L46)
walks from a PC to the inline tree via parent PCs. Kagari already
has verified body indices and parent call words. Carry these through
[expansion](../crates/kagari-codegen/src/compact/graph/inline/splice.rs)
and label only terminal guards and their cold exits. A replay miss
still belongs to the original uncommitted call. Use local
[Cranelift 0.137.1 source labels](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/sourceloc.rs#L8-L18)
and take the [emitted ranges](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/buffer.rs#L966-L982)
after branch removal. Exact call return addresses remain independent.

With three checked adds on the same input, the last overflow maps
to body 4 word 31 via body 3 word 22 and body 2 word 14. The physical
caller still recovers word 8. Checked both ends of each attributed
range and gaps, each overflow, success and machine exhaustion. The
[map](architecture/runtime/calls.md#capturing-mixed-calls) cannot
reconstruct arbitrary machine stacks or prove a guard failed.
External producers of JIT function records must supply both tables.
No status ABI or captured frame changed.

Passed 14 call and expansion tests, four with polling enabled and
eight SDK tests including retained failure and Host reentry.
The release reload check without counters matched all 24 rows and
193 relocated functions (26,684 bytes) across six images against
`e14158c79`. No timing or metadata size claim. Moved the two recovery
cases to [their owner](../crates/kagari-codegen-cranelift/src/jit/compact/tests/origins.rs)
after the structure check flagged file size. Fixed the misplaced
source label import and reran the affected tests. Structure, format,
workspace Clippy and diff passed. Platform checks and the full suite
remain in CI.

### NA03 selection across publication

From scratch test pinned bodies and current targets with independent
results. In the [queued case](../crates/kagari/tests/compact_jit/scalar_calls.rs)
a v2 main admitted before v3 runs only after v4. It returns 3 from
current division. Old subtraction would return 5 and a fresh entry
returns 7280. The ordinary route entered Runtime once, the diagnostic
build counted two native entries and the polled build entered Runtime
twice. In the [stored interface case](../crates/kagari/tests/compact_jit/effect_calls.rs)
only a fresh closure adds 1000. The old closure sees the new field
at 73 and a fresh one returns 1073. Explicit observation counted
three JIT entries and no interpretation. This verifies selection,
leaving the private route through an erased receiver open.

Both cases passed in all three configurations. The queued factory
with parked work also passed in the ordinary JIT configuration.
Its resumed async body still runs in the interpreter pending NA08.
Structure, format, workspace Clippy and diff passed. Full coverage
remains in CI.

### NA03 managed leaf inputs

From scratch retain the evaluated call and decide publication from
the selected implementation. As in the [HotSpot 17.0.7+7 study](jit-v2-architecture-design.md#hotspot),
a leaf cannot safepoint. Kagari has no concurrent relocation or
implicit deoptimization. Read-only field loads, identity comparisons,
copies and proved in-range reads can consume references directly.
Include cold edges. A variant check, general bound, write or poll
can still need the full protocol. Replace scalar-only exports with
[leaf signatures](architecture/runtime/calls.md#same-image-machine-calls).
Rebuild generated code together. The C ABI and artifact IDs stay fixed.

Reproduction on M1 Max, 10 CPUs, 32 GiB, macOS 26.6.2, Rust 1.100,
release defaults, one actor at a time, no cancellation. Use the
[reload driver](../benchmarks/examples/runtime_storage/reload_driver.kgr)
pattern with a saved closure over a two-field object (3, 7). Add
`read(card)` 5,000 times with checked i32 arithmetic. Replace the
getter's first field by the second and compare old and fresh closures.
Both returned 35,000. Against `0165b70ef`, four warm process pairs
alternating build order, old then fresh per process, doubling to
15 ms, three warmups, eleven samples, no instrumentation. Median
execution per old invocation 561.73 → 6.63 µs. Fresh 2.57 → 2.57 µs.
Old/fresh **2.57× (2.52–2.60)**. This extra probe does not replace
the official reload cases. Build and adoption excluded.

Hand Cranelift 0.137.1 `speed_and_size` with a prebound address,
the same two-word return, status check and checked sum took 4.72 µs
in one warm run (4,096 calls per sample, same warmups and samples).
It returns a sentinel on error and omits SDK setup. Its Arm64 loop
passed the object in x1. The old [projection](../crates/kagari-bytecode/src/native/jit/calls.rs)
substituted a getter before linking. The cold CLIF edge stored the
object in Scratch and called Runtime at word 6 on every retained
iteration (blr at 0xd8). Keep producer forwarding when it contributes
additional facts. Otherwise carry the ordinary getter through linking.
The adopted core now loads x1+16, sign extends, sets the return PC
and returns. The general caller at 0x54 still loads and tests two
pointers, reloads the receiver and calls at 0x6c. Separate diagnostics
confirmed two Runtime entries plus 5,000 private calls and no pending
publications or finishes, previously 5,002 Runtime entries. This repeats
the [scalar gap](#na03-retained-scalar-imports). NA05 must recover
the bound implementation for the whole hot region. Do not add another
getter bypass. Reference returns and broader retained dispatch remain open.

Extended the mixed stack test with two tagged arguments, replacing
the first local between moves. Both direct and imported calls must
see the staged values. The [captured key](../crates/kagari/tests/compact_jit/effect_calls.rs)
survives GC and a new getter selects zero instead of 17 before the
current division traps. Checked ordinary, counted and polled routes.
Passed three projection tests, 14 backend tests, three polled backend
cases and 22 SDK cases including replay, GC and Host interaction.
Fixture format, structure, Rust format, workspace Clippy and diff
passed. Full platform and integration coverage stays in CI.

### NA03 managed leaf results

From scratch let the selected exit supply its result and home.
The only failure in a leaf is a [negative status](../crates/kagari-exec/src/jit.rs).
In its two-word result keep the low control half for the PC. The
high half can hold a u16 source home on reference success. No extra
argument, PC search or alternate signature. The [public adapter](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
writes only that slot. Runtime still validates the exact PC, opcode
and external escape. A private caller takes the word directly. No
transfer can intervene. Framed code preserves all positive and
negative statuses. Rebuild private code together.

Repeated the [input experiment](#na03-managed-leaf-inputs) against
`f34b3222c` with a captured pair containing two cards. Switch
`pick(pair)` from returning the first card to the second and add
the selected value outside the call. Same host, toolchain, protocol
and 35,000 checksum. Old 519.73 → 6.72 µs, fresh 2.68 → 2.69 µs.
Old/fresh **2.50× (2.49–2.53)**. Hand CLIF with an extra load in
the caller 4.80 µs. Before, the general caller staged the pair,
called Runtime at 0x64 and renewed the bank 5,000 times. After,
two Runtime entries and 5,000 private calls with zero publications
or finishes. The leaf matches the control's load and return plus
one movk for the adapter's home. The hot caller still has the
binding checks and a store/load at 0x78/0x7c. The CLIF join with
the Runtime miss identifies its result by a bank address, losing
the returned definition. Revisit reference ownership there before
adding any local optimization.

Checked [distinct source homes](../crates/kagari-codegen-cranelift/src/jit/compact/tests/origins.rs)
and unchanged C output. In the retained-key case a stale choice
adds 1 and a stale getter 17. Only the adopted pair preserves zero.
Passed 15 backend cases, three polled backend cases and 21 SDK cases,
including the retained case also under counting and cancellation.
Fixture format, structure, Rust format, workspace Clippy and diff
passed. Platform and full integration coverage remains in CI.

### NA03 local references at transitions

In the [pair control](#na03-managed-leaf-results) the general caller
discarded the private result because its plan had no SSA mirrors.
From scratch use one [placement per home](architecture/runtime/calls.md#same-image-machine-calls)
for both entries. Merge the returned word with the callback's renewed
definition. Publish only live writable SSA locals on actual transfers.
Delete the slot budget and loop-copy exceptions. Keep the independent
limit on duplicated expansions. [Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/regalloc.go#L41-L69)
places a spill to dominate its restores, sharing storage across uses.
Kagari must also expose initialized slots to Rust, which can replace
their contents. Restore live results from the successful continuation
map. A suspended caller excludes those results.

Retested against `1de55a545` with the same M1 Max release protocol.
Four alternating pairs, old 6.669 → 6.542 µs, fresh 2.629 → 2.633 µs.
Still **2.49×**. Separate counters confirmed two Runtime entries,
5,000 private calls and no publications or finishes. At 0x7c the
caller now loads the field from x0 directly. The two binding loads and
null branches inside the loop remain absent in hand CLIF. NA05 owns
binding lifetime across the loop. This change does not close that gap.

**Width counterexample.** Keeping every live root in SSA replicated
earlier objects across each later constructor miss. For 42 distinct
objects the general entry went from 219 to 1,980 CLIF stores. Reject
that version. The [projector](../crates/kagari-bytecode/src/native/jit.rs)
uses the same frame requirement as private admission before call
substitution. Count exposure over compressed live intervals. Discard
usage counts after compilation. This static estimate includes cold
edges and excludes terminal scalar faults and polls. Only liveness
determines which words must be valid at each transition.

Recreated the JV101 rotation with SDK `run(n: i32)`. Allocate objects
with mutable x from 1 to 42, add the first of two rotating references'
fields via a getter, exchange through a temporary, then sum all getters.
Check 750,903 at n = 500,000. Same machine, compiler, checked release
and features. Six fresh process groups reversing order. Median of
seven calls after two warmups. Time load of exported bytes separately
from execution. Sum dumped machine bytes in a separate build.

| Version | Load ms | Machine bytes | Call µs |
| --- | ---: | ---: | ---: |
| Previous | 17.91 | 26,176 | 763.85 |
| All live in SSA, rejected | 42.06 | 80,732 | 372.31 |
| By home | 12.88 | 17,312 | 238.98 |
| Hand CLIF with prebuilt objects and no SDK | — | — | 233.48 |

The previous latch repeatedly spilled the rotation to the machine
stack. The new loop and control both have one field load, a checked
add, an induction step and three register moves. The general entry
now has 216 CLIF stores. For 42 and 84 local array repeats with a
runtime length of two followed by summing element zero, code was
5,976/11,856 B before and 5,968/11,860 B after. These effects require
no outgoing window, so counting only consumers would miss them.

Passed three projection cases including a live result above slot 63,
15 backend cases and three polled cases including replacement of the
loop copy in a new bank before restaging. Passed 21 SDK cases and a
six-case sample under ordinary, counting and cancellation builds
covering reentry, retention, pending collection and reference workloads.
Structure, format, workspace Clippy and diff passed. Full integration
and platform coverage remain in CI. Recheck whole workloads at NA07.

### NA03 adopted interface leaves

Saving a closure over a `Read` box keeps the loop, while publishing a
getter from `left` to `right` changes every ordinary `read()`. Previously
the exact view proof ended at substitution. Its miss rebuilt the call
in Runtime on every iteration. Keep the checked ordinal through SSA.
Link a row for each stable application against the adopted implementations.
Use the same leaf transfer, return and fault protocol as a retained slot.
One machine credit covers any bound target. An old caller cannot enter
its obsolete expansion. A new or pending caller can take the same edge.

From scratch keep this separation. Go 1.27.3 pairs
[data with a table](https://github.com/golang/go/blob/go1.27.3/src/internal/abi/iface.go#L12-L45),
[matches method implementations](https://github.com/golang/go/blob/go1.27.3/src/runtime/iface.go#L209-L262)
before exposing a successful table and
[selects by offset](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L5236-L5244).
Kagari must keep old boxes useful across adoption. Only the application
and receiver survive in the box. Code addresses and trap body indices
belong to the adopted image. This step covers exact-view reference
receivers with eager JIT leaves. Scalar receivers, tier publication
and adjusted views remain open in NA03. Native and exposing callees
keep their original transitions.

M1 Max, macOS 26.6.2, Rust 1.100, Cranelift 0.137.1, release benchmark
features with eager JIT, default GC, checked, cancellation off, default
build parallelism. One warm thread, no compile or adoption time.
Capture `First { left: 3, right: 7 }`, with a second supplier retaining
`left`. Sum 5,000 reads after publication, require 35,000. Four
alternating baseline/change process pairs, retained then fresh per
process, double to 15 ms, discard three batches and take the median
of eleven. Against 49c7505b7 retained 545.77 to 9.61 us (9.605–9.931),
fresh 2.641 to 2.669 us. Separate counts replace 5,000 interface
callbacks by 5,000 private entries, zero publications and finishes.
Only the outer closure call still enters Runtime. Fresh expands both.

Two handwritten Cranelift controls use the same checked addition,
receiver, record stride and indirect leaf, preadmitted with no SDK
or replay. Four processes each, 4,096 calls per batch, same discard
and sample count. Lookup in loop 5.43 us, preloaded 4.67 us. AArch64
still tests activation, table, machine credit and method, then loads
the receiver and calls through a register. The controls isolate part
of that cost. They do not establish equivalence to the expanded loop.
The general body still lacks an adoption-specific invariant target.
NA05 owns recovering that fact before loop placement.

Five SDK cases passed in ordinary, counting and cancellation builds,
including both receivers and the third image's exact division trap.
Seven Runtime cases cover view, provider, ownership and cancellation
boundaries. Fifteen backend cases and three polled cases passed.
Structure, format, workspace Clippy and diff passed. Full suites and
platforms stay in CI.

### NA03 one method signature

The [mixed receiver case](../crates/kagari/tests/fixtures/embedding/jit/uniform-interface.kgr)
alternates `Weight` and `f64` at one ordinal. At 50351e2f9 the old
closure's two calls and the new closure's scalar call took 2, 3 and
2 public entries. Only the scalar arms reconstructed the call in
Runtime. Both now use the same method address convention. The
[verifier](../crates/kagari-bytecode/src/catalog/interfaces.rs)
requires the exact impl method or bridge. Fix the first scalar's
carrier at projection from that identity and signature. This also
covers a direct caller compiled before the method became a supplier.
No application scan or register-class decision at the indirect site.

From scratch keep one core. Go 1.27.3
[generates wrappers](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/noder/reader.go#L4094-L4149)
for distinct receiver representations and can tail-transfer after
adjusting pointers. An experimental JIT adapter converting to the
ordinary typed signature emitted eight extra AArch64 instructions,
including linkage, register moves, `bl` and a second return. It needed
a second address, stack bound and origin range. Removed it. A single
bitcast in the selected core accepts the box word directly. Retain
typed user FP parameters and ordinary framed calls.

Same host, features and paired protocol as [above](#na03-adopted-interface-leaves).
Accumulate 5,000 calls with 1.25, a rooted 4.0 and scale 0.5,
changing addition to subtraction. Require -3,750. Baseline retained
581.67 us, fresh 565.52 us. Quiet adapter vs single-core pairs
17.755/17.757 us retained, 17.610/17.609 fresh. No timing win
attributed to removing the wrapper. Handwritten Cranelift with the
same in-loop table, argument order, status branch and FP arithmetic
took 17.081 us. Both spill FP state around the indirect call.
Retained concrete method vs equivalent ordinary function 17.415/17.418 us,
fresh expanded 4.823/4.816 us. Discarded a run overlapping builds
(raw retained 18.54–26.19 us). Diagnostic interface runs show 5,000
private methods, zero publications or finishes. Machine code still
stages and clears the root in the residual interface loop. Carry the
already computed staging proof through residual calls next.

The ordinary SDK counts are now 2, 2 and 1. Observation preserves
three entries and the new closure alone adds 1,000. The wide ABI case
also checks a negative receiver before two roots, distinct staged
inputs, stack arguments, NaN payload and negative zero through public,
same-image and retained routes. Passed two projection, fifteen backend,
three polled backend, seven Runtime and five SDK cases (ordinary,
counting and cancellation). Fixture format, structure, workspace format,
Clippy and diff passed. CI owns full suites and other platforms.

### NA03 one staging decision

In the [mixed call](#na03-one-method-signature) the caller stored
`input` to Scratch, passed its existing register to the method and
cleared the duplicate word. Substitutions and direct calls could
delay the copy. Residual calls lost the proof and the backend
performed a separate bounded search for installed consumers.

From scratch give the [SSA operand producer](../crates/kagari-bytecode/src/native/ssa/definitions.rs)
this decision. It already knows the consumed window, current block
and every reaching definition. Use the newly reserved, zeroed root
operand range to mark distinct destinations before filling it.
Remove the complete adjacent suffix without a separate temporary
allocation or an arity threshold. Preserve physical staging on
intervening writes, partial paths and joins. A borrowed Native bank
still requires actual staging. Removed the backend lookahead and
per-route copies of the proof, including inside expanded regions.

Same mixed control, machine and protocol, four alternating process
pairs against fd0047e8b. Both AArch64 stores left the private loop.
Retained 17.692 to 17.682 us (17.665–17.895), fresh 17.550 to
17.550 us, hand 17.062 us. No measurable speedup. Private counts
and fault exits are unchanged. Passing 27 roots including distinct
first and last values also gave the expected 1,250 and 5,000 private
methods after adoption. The FP spill/reload and indirect call also
occur in the control. Revisit stable targets at NA05.

Passed the tier work-budget case, 18 projection, 15 backend and three polled backend cases,
plus 21 ordinary SDK cases and seven in both diagnostic and polled
builds. The wider sample found a stale count from the adopted
method change. Independent stripped runs of `routed` returned 72
and 77 with one outer entry and four private methods. Assert one
public, five counted and seven polled entries separately. Workspace
structure, format, Clippy and diff passed. The object test is gated
to Windows x64 MSVC and selected zero locally. CI owns that route
and full suites.

### NA03 shared private bindings

With a caller compiled first, a separately published getter still
entered Runtime and exhausted a caller-only Scratch budget. Eager
methods had a separate address table and retained ordinary calls
allocated and resolved their import lists on every invocation.

From scratch bind both once per publication. Stable slots and exact
generated methods index one [immutable export table](../crates/kagari-runtime/src/compact/jit.rs).
Method rows store indices. The existing optional worker extends
the preceding snapshot before committing the batch and slots under
one clock. Account for the full table in its existing byte budget.
Removing the per-entry import slice saves two words per wire entry,
the size of one binding on arm64. There is one extra null binding.
No new compilation policy or background service is needed.

Go 1.27.3 [copies and publishes a grown itab table](https://github.com/golang/go/blob/go1.27.3/src/runtime/iface.go#L129-L164)
under one writer. Its entries can outlive the old table and readers
can retry misses under a lock. Kagari's adopted lease pins all visible
code. A drive freezes its publication and observes a miss for the
whole drive. Neither call path needs a lock, version load or owner
increment. One admitted machine lane covers both.

Same eager [read](#na03-adopted-interface-leaves) and
[mixed](#na03-one-method-signature) protocols, four alternating
process pairs against f783cfe6c. Retained read 9.741 to 9.626 us,
mixed 17.395 to 17.661 us (17.403–17.969), mixed direct method
17.422 to 17.395 us. Each retained probe took 5,000 private calls
with no per-iteration publication. The AArch64 mixed interface loop
adds two loads and a register move. One load follows the row lookup.
Hand CLIF with this extra index measured 6.020 us for read and
17.04 us for mixed. Neither a general speedup nor an explanation
for the complete read gap. Keep one binding per target. NA05 owns
the loop-invariant selection and the remaining indirect call.

The gated SDK case now checks the original word PC for both missing
methods, then 19 and 73 with only caller space after three separate
publications. A first draft hit a lazy static initializer instead.
Both receivers are now local. Eight SDK cases passed in ordinary,
diagnostic and cancellation builds, seven Runtime cases including
frozen snapshots, retirement and trap ownership, plus 15 ordinary
and three polled backend cases including slot 42 and no credit.
Structure, format, workspace Clippy and diff passed. Full and
platform suites stay in CI. Adjusted views and pure non-leaf
exports remain open.

### NA03 inherited interface calls

A `Step` box and its ancestor `Base` both have method zero. Using
the first row for both would call `step(delta)` with the signature
of `bias()`. The verifier already found the declaring view in the
applied trait closure and the corresponding physical table for each
receiver. Previously it discarded both results. The JIT disabled all
adjusted calls, including substitutions.

From scratch keep both indices. The [call position](../crates/kagari-bytecode/src/verify/structure/interfaces.rs)
belongs to the site since two views can share a contract. The
[supplier](../crates/kagari-bytecode/src/catalog/interfaces.rs)
owns the distinct parent tables in the same traversal order.
Projection uses the actual target for both known and uniform
substitutions. For residual calls, link one word per application,
ancestor and method. This replaces the separate u32 method array
and pointer. Each method index costs four more bytes on arm64.
A retained site needs one load per adjustment regardless of depth.
The declaration and ancestry contracts survive publication.

Rust 1.86 [shares the first supertrait prefix and emits additional
vtable pointers](https://github.com/rust-lang/rust/blob/1.86.0/compiler/rustc_trait_selection/src/traits/vtable.rs#L38-L72)
to bound duplication in diamonds. Kagari's box keeps a stable
application through reload. Keep one row per physical supplier and
use relative positions to select adopted rows, without materializing
a new trait object or changing value-producing upcasts.

Same [read protocol](#na03-adopted-interface-leaves), changing the
captured type to a child with method zero returning 1, and keeping
the parent's read at zero. Against 9d7867cfe, retained 574.862 to
9.810 us (9.807–9.821), fresh 560.046 to 2.662 us. The 5,000
interface callbacks became 5,000 private calls without publication
in the retained loop and expanded loads in the fresh loop.
Hand CLIF with matching rows and a preadmitted call measured
6.302 us, exact view 5.641 us. Both adjusted AArch64 loops load
the application, child base, parent base, method slot and target.
Kagari still branches on capacity and missing bindings. Exact-view
retained read 9.894 to 9.835 us, mixed 17.495 to 17.426 us.
Keep the [invariant target work](#na03-shared-private-bindings) in NA05.

Passed ten projection and operand cases, twelve backend cases and
seven Runtime cases including transitive generic views, wrong and
missing parents, collection, native targets and renumbering. The
SDK fixture now includes an empty intermediate view. Replacing
both callers leaves the old closure's parent call intact, selecting
137 while the fresh closure selects 32. All eight field cases and
three related SDK cases passed, four SDK cases also in diagnostic
and cancellation builds. Fixture format, structure, workspace
format and Clippy, links and diff passed. Full suites stay in CI.

### NA03 unframed call paths

A closure sums 5,000 calls to `read(First { left: 3, right: 7 })`.
Replace `left` by five ordinary calls ending at `right`, subtracting
and adding one twice on return. Both actors must obtain 35,000.
Two edges survive full expansion. Treating either as a possible
Runtime transfer prevented binding even the outer getter. A single
expansion limit thus caused 5,000 callbacks in the retained loop.

From scratch separate frame visibility from code duplication.
[Resolve exposure](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
over surviving direct edges after choosing expansions. A child
that cannot publish and fits in the caller's machine reservation
has no admission miss. Propagate that fact in leaf-first order.
Keep dynamic admission on cycles and paths to stateful operations.
Use the same order on final machine bounds, including exported
cores. [Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/cmd/link/internal/ld/stackcheck.go#L144-L271)
computes maximum call heights for non-splitting paths and rejects
unbounded growth. Kagari has no goroutine stack growth. Use an
iterative walk, include final probes and leave recursive admission
to the existing caller. A trap crosses unframed cores with its
own body and fault word. Only the physical caller supplies the
observable call word.

Same [read protocol](#na03-adopted-interface-leaves) against
`6181c19f0`. Retained 516.095 to 12.979 us (12.972–13.001), fresh
44.463 to 11.045 us (11.038–11.062). Separate retained counts
changed from 5,003 public entries to two, 15,000 private entries,
no publication or finishes. Only the outer closure callback remains.
Hand CLIF with preadmitted indirect call, both direct calls, checked
sum and matching scalar failures took 10.870 us (10.865–10.870).
Both AArch64 callees call directly and test the signed result.
The innermost Kagari load reads a full word and still adds then
subtracts one after the checked decrement. The hand control drops
the cancelling pair. The retained loop still checks the table,
credit and slot on each iteration. NA05 owns loop placement and
arithmetic simplification. This is warm kernel evidence only.

The old origin test expected a pending middle caller at word 8.
Now check zero spare space, no published PC and outer word 3 even
for a nested failure through a bound core. Keep the pending case
with polling. Passed 15 backend cases, three polled and two with
counts, including transitive peak arithmetic and overflow. Passed
14 focused SDK cases and 13 in each of ordinary, counting and
cancellation builds including real stack exhaustion, collection,
retention and traps. Structure, format, workspace Clippy, links
and diff passed. Full suites and platforms remain in CI.

### NA03 total installed operations

A captured `49.0` reaches a function returning `value.sqrt() + 2.0`.
On adoption remove the addition. The old and new closures must both
sum 5,000 sevens. The [linker](../crates/kagari-runtime/src/code/compiled.rs)
used the presence of a root bank to decide whether to inspect the
installed adapter. With only f64 parameters it missed the sealed
operation. Even with roots, a per-operation installation check forced
an observable cold exit. Hand CLIF passed d0 to `fsqrt`. Kagari
stored d0 on the stack and called Runtime.

From scratch keep the exact provider at link and the resulting
operation in the common native input. Go 1.27.3 [selects an SSA
operation](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/intrinsics.go#L737-L743)
by target and package symbol, then [selects the machine width](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/_gen/ARM64.rules#L54-L62).
Kagari's declaration alone cannot prove the provider. Expand a
sealed square root or header length only for a current binding.
Use normal call recovery in the general entry. Remove the duplicate
context permission. Discard old generated products because the
Host-handle byte moved. Guarded reads and writes still check bounds,
vacancy and retention where applicable.

Same [read protocol](#na03-adopted-interface-leaves) against
`5f8d98808`. Retained 705.527 to 17.346 us (17.336–17.384),
fresh 431.222 to 4.806 us (4.804–4.808). Total dumped text for
both images grew from 7,204 to 7,552 bytes. No Native callbacks
or publications in either loop. The old closure made 5,000 private
calls and the new loop moved the square root above the first test.
Hand CLIF with a preadmitted indirect call took 17.061 us. Both
targets use four instructions including `fsqrt`, return packing and
return. The retained loop still costs 3.61 times the fresh loop.
NA05 owns invariant bindings and lost inlining. A seven-element array
in the same successor scenario returned 35,000 with an unframed
header load. No before timing for that case.

Preserve both float widths, signed zero, NaN and preceding writes
while exercising a root-free helper with observation on and off.
Passed 13 SDK cases and six each with counting and cancellation,
15 backend cases and three polled, four projection and five Runtime
cases. Fixture format, structure, workspace format and Clippy, links
and diff passed. Full suites and platform coverage stay in CI.

### NA04 stable fields and private inputs

In the [D03](#d03-field-stability) example the verified declaration
knew that `cfg` was fixed. Projection discarded this fact, so even a
write to `other.hp` kept both loads of `p.cfg.damage` inside the loop.
Preserve mutability per declared field in the shared input. An expanded
getter uses its defining module. No pending store can reach this field.
A second loss occurred when expanding a loop after static initialization.
The root from either a ready cell or a successful callback entered
another loop phi for a parameter with zero definitions after ingress.
Cranelift 0.137.1 [constant phi removal](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/remove_constant_phis.rs#L21-L35)
does not propagate such a join. Retain the incoming SSA value for
unwritten private inputs. Keep refreshable homes at collecting edges.

From scratch retain both facts. Cranelift's [memory flags](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/ir/memflags.rs#L263-L350)
and [pure load rule](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inst_predicates.rs#L45-L58)
have a longer lifetime than an object at a reusable address. Keep
[placement](../crates/kagari-codegen/src/compact/graph/memory/loops.rs)
within a call-free loop's guaranteed header entry. Require receiver
dominance and an unconditional edge. Do not speculate on zero trips.

Same [read protocol](#na03-adopted-interface-leaves) against `69ee6acb6`,
one ready static Player with damage 7 and one level, zero trips then
5,000 iterations. Four alternating process pairs, each doubling to
15 ms and dropping three batches before the median of eleven.
Checked warm SDK medians in us, with separate hand CLIF receiving
preloaded pointers, same arithmetic, four processes of 4,096 calls per
batch and no SDK, publication or error reconstruction.

| Sum per step, with aliased inputs | Before | Now (range) | Hand |
| --- | ---: | ---: | ---: |
| damage | 2.575 | 2.578 (2.575–2.581) | 2.210 |
| damage + hp after writing i | 4.563 | 4.256 (4.254–4.261) | 3.885 |
| damage + levels[0] after writing i | 6.726 | 6.683 (6.669–6.706) | 4.662 |

Require 35,000 or 12,532,500. Dumped text stayed at 3,244 bytes.
Counters show one expanded read loop and one private edge per
writing invocation, no warm collections or publications. Both pure
loops now have the same seven arm64 instructions including the
checked add. The pure timing gap is unresolved. Mixed code keeps
the hp load after the store, with two fewer loads per iteration.
The array case still reloads roots and lengths because both bounds
misses can rejoin through Runtime in generated code. NA04 must
separate terminal faults from recoverable transfers, respecting Host
retention order. Allocation, distinct identity, preparation impact and
the broader workload and platform gates remain open.

Local checks cover the four field roles, invariant and changing
receivers in the same loop, alias writes, zero trips, pending roots,
forced collections, reference workloads, adopted interfaces, projection,
ranges, calls, origins and substitution. Sampled counted and cancellation
routes, checked fixture formatting and ran the local implementation gates.
Full suites and cross-platform coverage remain with CI.

### NA04 terminal fixed-array faults

A full-width failed comparison used to reenter the original array
operation. The generated continuation reloaded roots and could loop
back even though [Runtime](../crates/kagari-runtime/src/vm/arrays.rs)
must report an invalid index. This also turned a read-only expansion
into a speculative one. With room only for the outer frame,
`items[0] += 1` followed by two calls ending at `items[index]` could
report Scratch exhaustion while reconstructing the inner call.

From scratch represent this as a terminal edge. Go 1.27.3's
[boundsCheck](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L5473-L5553)
separates the comparison and panic exit from the successor using the
element. Kagari reports the selected body's word through the same
negative status as arithmetic. Retain the unsigned in-range predicate
through SSA range folding. In a speculative region still replay the
untouched call. Only [opaque carriers](../crates/kagari-exec/src/abi/representation.rs)
can reach direct reference stores. Other stores preserve the Host
check between conversion and length validation. Installed Buffer
operations keep provider recovery. Rebuild in-process native code
and consumers of the renamed `JitTrap`.

Same [field protocol](#na04-stable-fields-and-private-inputs) against
the preceding implementation. Array alias median 6.852 to 5.373 us
(5.348–5.461), pure 2.572 to 2.578 and mixed 4.312 to 4.339.
Total text 3,244 to 3,028 bytes. Both indirect callbacks disappeared
from the array core. One private edge and no warm publications.
Hand CLIF still took 4.662 us. Kagari repeats the write length
check and three stable reads after that branch. NA04 owns the
remaining proof and placement work.

A separate stripped SDK trace started a one-element array at nine.
Read ten after increment, then fail at indices 1, 2^32 and u64::MAX,
each at word zero of the inner selector, one entry and no helper.
The next increment read fourteen. Force physical calls separately
to preserve both shallow Scratch failures at their original caller PCs.
Local tests cover both routes, cancellation and counted entries,
late faults and ordered commits, packed and Unit access, Buffer
vacancy, aliases, pending roots, calls, origins and substitution.
Local implementation gates passed. Platform matrices remain in CI.

### NA04 receiver lifetime after a guard

After a successful write to `other.cfg.levels[0]`, the three stable
reads from `p` occupied a successor block. Header placement alone
could not move them. Conversely an enum's empty variant can use an
immediate where a different variant carries a pointer. The incoming
bits dominate either path. Dereferencing before the test could fault.

From scratch keep typed admission independent of pointer dominance.
LLVM 21.1 [LICM](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/LICM.cpp#L1711-L1737)
permits a guaranteed instruction or one safe to speculate in its new
context. Kagari's [bindings](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs)
retain where a parameter became valid, following exact copies and
stable projections only. Use that proof for later blocks dominating
the sole backedge of a call-free loop. Require the actual receiver to
dominate the move. Include immutable physical extents. Keep indices,
checked arithmetic and element accesses in place.

Same [field protocol](#na04-stable-fields-and-private-inputs) against
`98f1ffd8c`. Array alias 5.256 to 5.046 us (5.043–5.196), 1.08 times
the earlier hand median. Seven loads after the positive trip test,
two ordered length tests and one store and reload per iteration.
Hand CLIF tests the write once and reloads the read length. NA05
owns remaining invariant guards and code placement. Text unchanged
at 3,028 bytes, one private edge, no warm publication. Pure 2.578
to 2.579 and mixed 4.258 to 4.132 us. No change attributed to those
controls. The comparison excludes preparation.

The historical CLIF test checked equal load flags and different receiver proofs on a tagged
branch. Local ranges, substitution, mixed fields, late stores, packed
indices, enums, pending collection, reference and abstraction workloads,
sampled cancellation and implementation gates passed. Full CI pending.

### NA04 canonical packed stores

Store the input i8 -7 into a one-element array and sum a potentially
aliased read 5,000 times. After verification the scalar register is
i32. Lowering truncated, sign-extended and compared it with the
original for each store. The impossible recovery edge also kept
both length loads in the loop. Hand CLIF uses a single byte store.

From scratch use the exact element type at the operation. Go 1.27.3
[attaches the type](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L5663-L5688)
and [lowers by width](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/_gen/ARM64.rules#L326-L332).
Kagari's wider registers require a separate domain invariant.
[Verification](../crates/kagari-bytecode/src/verify/structure/arrays.rs)
checks exact operand equality. Constants and ingress are checked,
arithmetic produces its declared domain and the installed
[Buffer binding](../crates/kagari-runtime/src/native/array.rs) fixes T.
Use the same low bits for both stores, with a bitcast for floats.
Unit still checks the index. Dynamic heap and Native edits retain
[carrier validation](../crates/kagari-runtime/src/heap/arrays.rs).

Same [field protocol](#na04-stable-fields-and-private-inputs) against
`cb10fad30`, with one static array passed twice, i8 and i32 inputs,
zero trips then -35,000 required. Warm median 4.815 to 3.494 us
(3.485–3.514), one private edge and no warm helper. Total text
1,240 to 1,036 bytes. Both lengths now precede the loop. Hand CLIF
3.112 us tests write bounds once and read bounds after each store.
Moving the write guard inside hand CLIF costs 3.311 us. The full
gap is 1.12 times, partly the repeated invariant branch. Investigate
header exits before changing store lowering further.

Strengthened the installed Buffer case with a typed i16 input,
failure at the exact write word and recovery with i16::MIN. Local
packed and zero-width, staged alias, installed and nested Buffer,
reference vacancy, bounds, raw invalid storage, substitution and
sampled cancellation tests passed. Fixture and local implementation
checks passed. Broader matrices remain in CI.

### NA04 invariant entry guards

Close the measured packed array gap here, ahead of general NA05
loop work. After scalar placement, a header containing only an
invariant branch still ran once per iteration. The write must be
valid for even one iteration. The read can fail only **after** the
write. LLVM 21.1 [trivial unswitching](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/SimpleLoopUnswitch.cpp#L498-L560)
separates an invariant exit and [stops at effects](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/SimpleLoopUnswitch.cpp#L1053-L1126).

This historical Cranelift rewrite was retired at P0-3.
After e-graph optimization and range folding, exchange a sole header
test with its unconditional entry jump. Keep edge arguments and
origins. Require a single-entry body dominating the only backedge,
and every use of header parameters dominated by that body. CLIF
can use parameters directly on exit paths. Inspect those uses as
well as branch operands. No array recognition or loop copies.

Same [packed protocol](#na04-canonical-packed-stores) against
`7eb2da53b`. Four alternating pairs, 3.498 to 3.233 us (3.232–3.276),
1.04 times hand. Same text size and transfers. Both warm loops now
have the same eleven arm64 instructions. At 50,000 iterations,
four alternating pairs with -350,000 required and 512 calls per
hand batch, SDK 31.159 us and hand 31.063 us. The smaller relative
gap is consistent with fixed entry costs.

In separate stripped SDK runs with and without counting, empty
write and read inputs both skipped on zero trips. Write fault at
kernel word 5 preserved 5, read fault at word 6 left -9 committed.
One private call and one recovery publication per counted fault.

Full checked JIT AWFY controls on the [baseline machine](#na00-baseline-and-attribution),
workspace release defaults, cold artifact caches, matching bytes,
build and preparation excluded. Four alternating process pairs,
two warmups and five samples. Median paired ratios for Bounce 0.988,
Storage 0.993, CD 0.997 and Havlak 1.001. Every range includes 1.
All full native. No macro gain claimed.

Local CLIF tests cover carried conditions, exit uses, origins and
range folding. SDK tests sample aliases, ordered faults, pending
roots, Buffer, enum, abstraction and cancellation paths. Local
implementation checks passed. Full and platform suites remain in CI.

### NA04 shared reservation and post-sweep storage

With 16 bytes live, one more 16-byte slot fits a 32-byte quota.
At a 32-byte collection threshold it still has to miss. At 64 it
can commit. The old [reservation](../crates/kagari-runtime/src/heap.rs)
first classified pressure for a potential collection, then admitted
the same bytes again. The arm64 Runtime callback had a saturating
sum, subtraction of live from quota and a second checked sum.

From scratch retain the existing page owner. Go 1.27.3
[nextFreeFast and refill](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go#L967-L1017)
consume a cached bitmap under exclusive ownership and return a
GC trigger decision on refill. Kagari already has a cached free
word per active page, but must check actor pressure on each object.
Use the one checked charge for the hard limit, threshold and commit.
Only commit after taking a slot. Quarantine, injected failure, no
page, overflow, pressure and quota all leave a clean miss. The
ordinary poll still distinguishes impossible requests from ones
reclamation might satisfy. No JIT layout or allocation ABI change.
The callback now has one sum, five fewer instructions before the
call to take a slot. Raw CLIF's private storage has no equivalent
collection, charge or quota. Compare this shared Runtime change
under the same generated workloads.

[Diagnostic builds](../benchmarks/suites/awfy/README.md) also sample
retained backing after sweep. Last invocation after two warmups on
the same checked artifacts, one sample per build. Counts and sizes
agreed exactly, including traced objects, roots, scanned edges and
publications. Retained and slack are independent post-sweep peaks
in bytes. No private string reservation at last sweep. Pause totals
include instrumentation and do not establish a speedup.

| Case | Charged bytes | Attempts / misses | Pages attached | Cycles | Peak retained / slack | Pause ms before / after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Storage | 346,432,016 | 5,462,001 / 44,999 | 42,999 | 1,000 | 380,928 / 202,976 | 33.05 / 32.90 |
| Havlak | 264,920,648 | 4,501,813 / 9,679 | 15,378 | 61 | 11,820,568 / 5,339,424 | 44.65 / 44.71 |
| CD | 117,780,104 | 3,130,049 / 12,222 | 10,439 | 665 | 386,064 / 284,192 | 11.85 / 11.94 |
| Bounce | 8,436,000 | 151,500 / 1,890 | 1,826 | 32 | 8,192 / 4,720 | 0.075 / 0.073 |

Same [AWFY controls](#na04-invariant-entry-guards) against `016938803`,
warm baseline and cold candidate artifact caches, identical bytes.
Ratios in table order 0.990, 0.993, 0.995 and 0.964, all straddled
1 across pairs. First Bounce pair overlapped diagnostic work, so
do not infer a win. Four [micro pairs](../benchmarks/tools/jit_pair.py)
with matching fresh products, three warmups and eleven samples at
50,003 iterations. Short-lived struct 0.986, enum 1.001, struct
reuse 0.983. Separate counters showed zero, zero and one warm
reservation respectively. These measure elimination or reuse.

For actual escapes, replace element zero of a shared one-element
array 50,003 times. Each new struct holds two existing objects
with values 4 and 9 and the loop index. Require 100 times the first
value plus the second plus the last index to equal 50,411. One
stripped input through the same worker's sampling loop outside
AWFY, four alternating pairs, three warmups, 15 ms batch sizing,
eleven samples. Median 281.25 to 273.39 us (ratios 0.964–0.975).
Both last counted invocations had 50,003 reservations, 415 misses,
six collections and 8,192 bytes retained at last sweep. The generated
loop still loads and tests both inputs before reservation, then
reloads them to initialize the new slot. Address that boundary next.

Local Runtime tests cover threshold equality, exact quota, failure
injection, mixed layouts, full and reused pages, strings, closures
and quarantine. The initial isolation test assumed a 32-byte aligned
Native survivor was page-backed. Corrected it to keep a separate
small leaf alive. Passed the corrected case and diagnostic sample,
SDK publication, pending roots, ordered effects, Buffer, closures,
cancellation sample, feature Clippy and local implementation checks.
Full matrices remain in CI.

### NA04 initialized references at stores

The [escaping pair](#na04-shared-reservation-and-post-sweep-storage)
read both inputs to test for zero, called the reservation leaf, then
read both inputs again. CLIF correctly preserved the second loads
across an opaque call. The store into the array also tested the
merged constructor result. None of those tests could fail.

From scratch separate typed inputs from the storage they occupy.
Go 1.27.3 [lowers pointer fields](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssagen/ssa.go#L5733-L5761)
and [determines barrier needs](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/writebarrier.go#L81-L110)
separately. Go allows nil. Kagari has no concurrent marking and
uses zero for absent storage. Its [verifier](../crates/kagari-bytecode/src/verify/flow.rs)
requires initialized, exactly typed window inputs or local ranges.
A valid [enum](../crates/kagari-exec/src/jit.rs) is an object or
nonzero immediate, even for an empty variant. Keep the carrier
opaque. Read it once after successful noncollecting reservation.
A miss still materializes the original sources. Apply the same
contract to field, fixed array and installed Buffer writes. Keep
Host exclusions, variant checks, bounds, Buffer read vacancy,
provider errors and dynamic heap validation. A projected struct
reference store can now finish a previously committed branch.

Hand CLIF at speed_and_size reproduced the loop through the array
store with an opaque two-argument reservation, four successful
slots then a miss. Checked zero trips, all four complete headers
and tails and the last published pointer. Repeated validation and
reload took 216 bytes. Keeping both checked inputs live across the
call took 220, with two extra saved registers. Reading only after
success took 200. No extra spills. This isolates code generation,
without GC, recovery or a hand timing claim.

Same escape protocol against `f47b09f97`. Warm median 274.26 to
264.49 us (0.957–0.967). Same allocation, transfer and GC counts.
The 628 to 528 byte private function now matches the hand success
loop through the latch, modulo registers and branch destinations.

Same four AWFY pairs and cache policy as the reservation change.
Bounce 0.980, CD 0.994, Havlak 0.998. Storage regressed to 1.010
(1.005–1.031). Reversing worker labels, warm caches, three warmups
and nine samples gave 156.95 vs 152.70 ms, paired new/old 1.029.
Two alternating pairs of `/usr/bin/time -l` runs, two warmups,
eight minus one samples divided by seven, estimated 1,777 to 1,742
million retired instructions. Cycle deltas were noisy. Recursive
diagnostic frame still 96 bytes, body 4,076 to 3,688 bytes. The
multiple zero tests of the same empty enum disappeared. No change
to allocation, transfers, collections, traced edges or retained
peaks in the four diagnostic controls. Keep the simpler lowering
and carry the Storage regression into the shared leaf comparison.
Code placement and branch behavior remain hypotheses.

Strengthened the [alias case](../crates/kagari/tests/compact_jit/fields.rs)
to publish its result array through a field after the checked write.
Local window and projection, substitution and origin, Host retention,
SDK identity, ordered faults, pending collection, Buffer, closure,
publication and sampled cancellation tests passed. Fixture format
and implementation gates passed. CI matrices pending.

### NA04 active page word

The [Storage regression](#na04-initialized-references-at-stores)
motivated following the call common to both the hand and generated
success loops. In the [page allocator](../crates/kagari-runtime/src/heap/page.rs)
a bit left in the current word proved there were free slots, yet
the class separately compared the word number with four after each
take. All hits entered a second machine function and loaded stride
from the page header despite admission knowing the charged size.

From scratch keep a single bitmap. Go 1.27.3 separates [cached
consumption](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go#L967-L988)
from [word search](https://github.com/golang/go/blob/go1.27.3/src/runtime/mbitmap.go#L1097-L1158).
Kagari publishes occupancy before advancing an exhausted word and
can immediately reuse holes after rollback. Keep both the search
and change of active page with the owning class. Only the final bit
can trigger either. Use the class stride for address and charge,
still checking it against the page header in debug builds. Marking
continues to use the actual header. No new pointer or capacity lease.

Same [escaping pair protocol](#na04-shared-reservation-and-post-sweep-storage)
against `702d1a47b`. Outlining only the word search moved the extra
call to reservation or class lookup. Reject both (1.124 and 1.129,
more saved registers). Moving the class transition with the search
gave 259.52 to 253.35 us. Rust emitted two anonymous stride tables.
With one shared static table, arm64 loads stride once and branches
around the transition call whenever another bit remains. 259.84
to 250.06 us (0.932–0.965). The callback saves 80 bytes instead of
64 plus 16 in a nested call. Page bounds checks remain.

Same full AWFY pairs against `702d1a47b`, baseline artifact cache
warm, candidate cold. Storage 0.978 (0.970–1.005), Bounce 0.954,
CD 0.997 and Havlak 0.998. All ranges include 1. A direct comparison
with `f47b09f97` before both changes, warm caches, four alternating
pairs, three warmups and nine samples, gave Storage 154.07 to
151.91 ms (0.964–1.011). The slowdown did not persist. Its precise
machine cause remains open. No reliable macro speedup claimed.
[Diagnostic counts](#na04-shared-reservation-and-post-sweep-storage)
and space agreed including retained peaks. Investigate the remaining
allocation callback and active page lookup together before attempting
to introduce another allocator.

Local Runtime tests exercised every page stride, holes, shared
credit, rollover, closure metadata, exact limits, quarantine,
tracing and rollback. Repeated geometry, sweep credit and rollback
under release. SDK pending roots, effects, publication, closures
and references, plus local implementation checks passed. Platform
and full matrix evidence remains in CI.

### NA04 one active word per class

[The shared leaf](#na04-active-page-word) still found the active page
via a vector and rebuilt the word base on every hit. Even though the
[hand and generated loops](#na04-initialized-references-at-stores)
agree up to the opaque callback, Storage enters it 5,462,001 times.

From scratch let the [class](../crates/kagari-runtime/src/heap/page.rs)
own its one uncommitted mask and first slot. Go 1.27.3 keeps a
[span per class](https://github.com/golang/go/blob/go1.27.3/src/runtime/mcache.go#L42-L48)
and a [cursor per span](https://github.com/golang/go/blob/go1.27.3/src/runtime/mheap.go#L433-L467)
to distinguish objects ready for concurrent scanning. Kagari already
has exclusive heap access between transfers. Point into the attached
block, which stays put when the vector moves. Publish before marking,
word exhaustion or rollback. Rebuild on each changed selection and
after sweep. For example a string can take slot 63 and a nested
allocation slot 64. After rollback, give back 63 and then 65. A
second saved mask for the next word could overwrite 64.

The arm64 hit no longer loads the page owner, checks the vector
index or multiplies the word number. Callback frame 80 to 64 bytes.
Same [escape protocol](#na04-shared-reservation-and-post-sweep-storage)
against `8748a3cc0`, 250.48 to 215.78 us (0.855–0.882). Same checked
full AWFY pairs, baseline artifact cache warm and candidate cold.
Storage 0.987 (0.976–1.000), Havlak 0.971 (0.962–0.973), CD 0.968
(0.944–0.996) and Bounce 1.039 (1.019–1.089). Same Storage process
differencing estimated 1,700 to 1,636 million retired instructions
with overlapping cycle ranges.

A temporary size probe measured 224 to 336 bytes per heap for
seven classes and 40 to 32 bytes per page descriptor. No change
to the 4 KiB blocks. [Diagnostic counts and retained peaks](#na04-shared-reservation-and-post-sweep-storage)
matched. Bounce paused 0.074 vs 0.073 ms. Do not compare the other
pause times because the candidate overlapped a separate compilation.

Reversing Bounce worker labels with warm caches, six pairs, four
warmups and eleven samples gave 25.83 to 27.04 ms, candidate/baseline
about 1.040 (0.984–1.070). All 25 diagnostic body dumps matched
byte for byte, 65,816 bytes. Two alternating pairs, two warmups,
31 minus one samples divided by 30 estimated 552.19 to 550.40
million instructions. The longer batches had overlapping medians
(25.76–26.51 vs 26.07–26.13 ms) and cycles. Keep the smaller hit
path across all classes. The Bounce slowdown remains unexplained.
Recheck alongside selective allocation and separate its 151,500
reservation attempts from its 2,148,001 private calls.

Local Runtime coverage includes the rollback across words, mixed
native and ordinary allocations, holes, limits, shared credit,
closure metadata, quarantine and tracing. Repeated geometry, credit
and rollback in release. SDK pending roots, effects, publication,
closures and references and local implementation gates passed.
CI suites and platform measurements remain pending.

### NA04 consuming the linked bitmap

After [moving the active word](#na04-one-active-word-per-class), the
remaining callback on each hit saves registers, follows the invocation
and decodes a class the linker already knows. In the [escaping pair
loop](#na04-shared-reservation-and-post-sweep-storage), hand CLIF at
speed_and_size with a four-slot mask used 200 bytes with the call,
272 with a checked inline charge. Checked zero trips, header and tail
values, publication, a hole, exhaustion, exact fit and unsigned wrap.
This models storage and a last-bit helper without collection.

From scratch expose the existing mask, never a second allocation
cursor. Go 1.27.3 [keeps word transitions in Runtime](https://github.com/golang/go/blob/go1.27.3/src/runtime/malloc.go#L967-L1017).
Kagari has an exact linked charge and a per-actor heap. The [layout
owner](../crates/kagari-runtime/src/heap/storage.rs) supplies offsets
within the current process for plain slots only. No address enters
the plan. Even a tagged closure still needs Runtime's lease rules.
[JitBanks](../crates/kagari-exec/src/jit.rs) lends the exclusive heap
and an inclusive ceiling. Zero rejects positive charges. Only a
stateful call can change the quota, pressure or quarantine. Renew
both after such calls, including reentry. Renew the base after any
leaf reborrow. A successful cancellation poll touches neither.

For example with a 32-byte slot and two free bits, check one addition
against overflow and the lower of quota and pressure minus one.
Commit mask and bytes together, initialize the shared layout, publish.
No call or exit can intervene. On a failed charge use the collecting
effect at the original PC. Only Runtime takes the last bit and handles
empty words and pages. Collection and rollback always see the same
class word. No unused credit or extra backing. Keep the reservation
and Host guards for shared bodies. A distinct general entry never
receives the callback. Compile it directly to the window effect.
Discard generated images with the old invocation layout. Physical
offsets are unsuitable for portable AOT. The LA plan owns target linking.

**Where to emit it.** Same checked full AWFY and escape protocols
against `baba14eab`. Copying the sequence into expanded calls gave
0.933 Storage, 0.952 CD, 0.974 Havlak, but 1.051 Bounce (1.037–1.157).
The [prior regression](jit-v2-architecture-design.md#what-the-isolated-trials-rule-out)
recurred. A single expanded Random constructor hit 1,500 times.
Its extra code shifted the 7.5 million iteration loop by 48 bytes
and changed registers. Same 95 opcodes through the outer comparison,
seven stack accesses, 160-byte frame. Omitting the copy while keeping
144,426 hits in Ball construction restored the loop offset. Bounce
0.944, Storage 0.896, CD 0.980, Havlak 0.974. CD loses 1,787,341
inline hits. With the redundant general sequence removed, Bounce
0.978–1.045. Layout sensitivity remains a hypothesis. Keep the
sequence at its defining site. No workload or size cutoffs.

**Separate loop cost.** Each bounce edge exits a speculative expansion
and repeats the coordinate updates from the original inputs. Of
2,148,001 private calls, 1,996,500 are the full collision method
(1,331 per round), the rest are 100 ball constructors and the
benchmark call per round plus the outer call. A separate hand CLIF
loop on 100 prebuilt references used 344 bytes, no frame or replay.
It stored x before the checked y addition, then handled each axis
with an unsigned comparison against 500. Checked 1,331 in 50 steps,
zero trips, y overflow after x and minimum velocity after resetting
x. About 16 ms for 1,500 resets and runs after warming. Excludes
construction, GC, SDK and precise fault reconstruction. NA05 owns
complete effect-aware expansion. These extra operations cannot explain
the timing change between two versions of the same loop.

**Final comparison.** The linked layout supplies a diagnostic counter
offset only for an instrumented worker. [Physical counts](../benchmarks/suites/awfy/README.md)
include inline slots. Callback counts exclude them. A failed charge
now goes straight to recovery, avoiding a repeated check in Rust.
Same artifact bytes, two warmups, one diagnostic sample each.
Same objects, charges, roots, edge slots, pages, collections, retained
peaks, publications, helper opcodes and counts as the shared leaf.
Pause totals include instrumentation. No pause improvement inferred.

| Input | Inline slots | Callback attempts / misses | Direct charge misses | Pause ms |
| --- | ---: | ---: | ---: | ---: |
| Storage | 5,288,502 | 171,499 / 42,999 | 2,000 | 32.16 |
| Havlak | 2,792,569 | 1,709,221 / 9,656 | 23 | 45.12 |
| CD | 1,262,746 | 1,866,131 / 11,050 | 1,172 | 12.04 |
| Bounce | 144,426 | 7,010 / 1,826 | 64 | 0.073 |

The escape case had 48,782 inline hits and 1,209 callbacks, 403
of which missed. Twelve more charges missed directly. Six GCs,
8,192 bytes retained, 220.74 to 175.68 us (0.792–0.800).
Recording without counters gave a 528 to 604 byte loop body
with the original 64-byte frame. The success path adds one load
of the exclusive heap projection to the hand version. Total
image 1,900 to 2,308 bytes including four constructors in the cold initializer.
Storage's recursive frame stayed at 96 bytes. Its body grew from
3,644 to 4,456 bytes, its general version shrank from 2,168 to
1,444 bytes.

Four unobserved alternating AWFY process pairs as above, same
artifact bytes, warm baseline and cold candidate caches. Storage
151.93 to 137.35 ms, median paired ratio 0.899 (0.876–0.927).
[Process differencing](#na04-initialized-references-at-stores)
estimated 1,636 to 1,484 million instructions and 481–484 to
446–449 million cycles. Havlak 0.966 (0.865–0.969, including a
slow baseline), CD 0.968 (0.959–0.984). Bounce 1.021 (0.975–1.033).
Keep the Bounce regression open. Prioritize replay and surviving
calls before considering another form of heap reservation.

**Preparation.** Separate ordinary Release harness with the same
benchmark SDK and checked bytes. Four alternating process pairs.
Each worker loads Bounce, Storage, CD and Havlak in order using one
eager engine. For each, two warmups and median of five fresh artifact
verifications and links. No execution or source compilation. Link
includes JIT preparation. Median milliseconds before and after,
paired link range, and complete native text reported by the SDK.

| Input | Verify | Link | Link ratio range | Native bytes |
| --- | ---: | ---: | ---: | ---: |
| Bounce | 5.80 / 5.81 | 41.15 / 41.13 | 0.976–1.000 | 62,868 / 62,916 |
| Storage | 0.45 / 0.45 | 4.67 / 4.77 | 0.995–1.042 | 9,704 / 9,872 |
| CD | 24.66 / 24.50 | 112.00 / 111.93 | 0.993–1.007 | 173,592 / 175,832 |
| Havlak | 13.19 / 13.04 | 89.34 / 89.07 | 0.982–1.005 | 148,528 / 149,712 |

**Local boundary checks.** Reused the mixed-field test. At zero
trips two separately initialized samples now have identical fixed
fields. Require distinct identity and require equal identity on
the alias route. Reused the publication test after two publications.
On a fresh 96-byte actor diagnostics show one ordinary 48-byte
counter then one inline hit. With both roots held, collection
preserves both and rejects the third at its constructor PC.
Dropping one root allows recovery on the same actor. Confirmed
the kept mutable field and the new value. Verified both forms
of closure registration cannot bypass the owner. Runtime page,
pacing, quarantine, weak lease, JIT root, compiled origin and
substitution tests passed. SDK alias, Buffer, pending effects,
closure, Host retention and cancellation samples passed. Fixture
format, diagnostic Clippy and local implementation checks passed.

The [callable](#na03-dynamic-receiver-ownership) and [interface
proofs](#na03-inherited-interface-calls) already select exact live
receivers and published methods. Keep those owners. NA05 must
still address repeated binding loads, closure and iterator escape,
effects across publication and surviving private calls. The local
sample does not cover the full feature, platform or CI matrices.

### NA05 ordered writes in complete expansions

[Ball.bounce](../benchmarks/suites/awfy/micro/bounce.kgr) moves x,
then y, then tests the walls. MIR and Compact preserve this order.
The verified projection knew the field shapes and the four calls to
abs. The first loss was equating the physical frame requirement of
a store with a possible recoverable transfer. The planner selected a
speculative path. A collision recomputed both additions in a real
call. The [hand CLIF control](#na04-consuming-the-linked-bitmap)
committed both in place with the same checked additions.

**From scratch** ask whether any exit can replay the call before
deciding where to commit. Keep physical frame admission separate.
[LLVM 18.1.8 FunctionAttrs](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/lib/Transforms/IPO/FunctionAttrs.cpp#L243-L275)
combines memory effects across a recursive group only with exact
definitions. An overridable implementation cannot grant that proof.
Kagari can bind an exact current image but may later adopt a different
one. The [scheduler](../crates/kagari-codegen/src/compact/physical/call.rs)
uses the final SSA guards for that binding. A caller can omit the
Runtime frame only if it has no local barrier and every remaining
ordinary call has a frame-free target. Process leaves first, counting
each site once. A cycle, a missing body or a guarded capture prevents
that proof for the caller and its ancestors. Recompute on rebinding.
Local reads and visible writes remain distinct for transformations.
Neither grants an alias or retention proof.

A complete expansion of exact fields and fixed arrays stores in
program order. A fault preserves the prefix and reports the failing
body and word through the outer call. A visible write alone does
not force a Runtime frame. Only speculative expansions stage
writes and forward possible aliases. Even a nested writer inherits
the outer recovery point. Existing growth and depth budgets apply.

**Evidence against 947be89de.** Same M1 Max, locked Release,
default parallelism, checked eager workers and four alternating
AWFY pairs as [above](#na04-consuming-the-linked-bitmap). Two warmups,
five samples, baseline cache hit, candidate miss, identical artifacts.
For preparation repeat the separate seven-link protocol above.

| Case | Execution ms | Paired ratio and range | Link ms | Text bytes |
| --- | ---: | ---: | ---: | ---: |
| Bounce | 27.62 / 23.73 | 0.854 (0.805–0.934) | 40.24 / 39.90 | 62,916 / 62,648 |
| Storage | 136.69 / 142.76 | 1.036 (1.022–1.057) | 4.65 / 4.55 | 9,872 / 9,672 |
| CD | 80.83 / 79.87 | 0.997 (0.973–1.007) | 110.99 / 110.25 | 175,832 / 175,672 |
| Havlak | 145.39 / 146.67 | 1.011 (0.994–1.026) | 88.67 / 88.08 | 149,712 / 149,712 |

A separate counted Bounce run dropped from 2,148,001 to 151,501
direct entries, exactly 1,331 fewer per iteration over 1,500
iterations. Same 153,000 objects, 32 collections and 3,391 published
frames. In ordinary final code word 317 has no call. The private
benchmark grew 36,288 to 36,648 bytes but lost a separate method
core and shrank its frame from 160 to 112 bytes. Both axes still
reload fields across joins. The length intrinsic loads the count
again while indexing compares against the proven 100. Address the
lost extent before changing any CLIF analysis budget.

Storage still enters 5,462,001 private calls and allocates 5,462,001
objects with 44,999 publications of pending chains. Random.next now
branches to distinct terminal overflow exits. Its caller shrank
4,456 to 4,256 bytes but saves an extra register pair on every visit
(96 to 112 bytes). Two process differences gave 1,480–1,484 vs
1,482–1,488 million instructions and 448–452 vs 444–450 million
cycles. These do not establish a cause for the wall-time regression.
Keep it open. Compare recursive argument and publication traffic
against a matched hand control before tuning register pressure.

**Local checks.** Extended the alias scenario with overflow in a
nested writer after a successful outer increment and array store.
Verified the exact fault word and surviving MAX. Forced physical
leaf faults separately. A conditional read of a linked static keeps
the partial-path test sensitive to real initializer recovery and
shallow storage. Changed a pure identity helper into a collecting
one on an existing actor. Three successive 8 KiB arrays under 12 KiB
require releasing dead roots while preserving two live caller arrays.
The held result still denies the next allocation, then dropping it
restores progress. SDK ordinary, counted and cancellation samples,
Cranelift calls, origins and substitution, projection arrays, fixture
format and local implementation gates passed. CI matrices remain
pending. Finer effects, loop proofs, scalar replacement and retained
rebinding remain open in NA05.

### NA05 array guards across joins

The [ordered Bounce loop](#na05-ordered-writes-in-complete-expansions)
computes a length once, tests the entry and tests the incremented
index on the backedge. In the 344-byte hand CLIF loop the entry
and backedge share one unsigned test. Kagari's projection already
binds the count 100 to definition 102 and records Exact(100) at word
315. Only installation identifies word 306 as a total length operation.
Its lowering read the header anyway. Restoring that fact alone still
left two comparisons with 100 on each trip, both in CLIF and arm64.
The pre-P0-3 CLIF analysis saw over 11,000 value IDs after lowering
100 constructor calls, exceeding its 8,192 limit.

**From scratch** keep the full-width comparison linked to both SSA
operands. [Go 1.27.3 prove](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L1573-L1632)
relates lengths to their receivers and scopes restrictions to
[dominating outcomes](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L2261-L2301).
Here neither branch alone dominates the use. The [shared analysis](../crates/kagari-codegen/src/compact/guards.rs)
carries the pair over jumps and renames it simultaneously on entry.
The two edges supply 105 and 111 to parameter 116. Both compare
against the length of 102. No assumption about the increment,
trip count, physical pointer or absence of GC is needed. A missing
proof on any input retains the checked operation. Only the current
compilation and the exact defining body can use the resulting PCs.
A general entry still invokes the original Native adapter.

Same host and checked Release workers as above, baseline df9fae84a,
warm and cold artifact caches with identical bytes. Four alternating
Bounce pairs each, three warmups and nine samples, unobserved.
Reusing only the count regressed 23.34 to 25.01 ms, ratio 1.059
(1.023–1.133). Same hot operations apart from constant operands and
the outer entry test, different layout and register assignment.
Two process differences of 40 vs one sample after two warmups
gave 372.4 to 371.9 million instructions but 73–75 to 78–82 million
cycles. The timing cause remains uncertain. With the guard proof
only the latch compares against 100. The private body shrank
36,648 to 35,416 bytes. Paired runs 23.28 to 22.90 ms, 0.984
(0.941–1.036), 372.3 to 356.9 million instructions and overlapping
cycle ranges. No stable speedup claimed. Same direct entries, objects,
collections and publications in a separate counted run. Seven-link
protocol as above, 39.91 to 39.77 ms and 62,648 to 61,416 bytes.
Storage, CD and Havlak kept their text sizes and median paired
link ratios within 0.5 percent of parity.

**Checks.** At the proof owner a loop selects both receiver and index.
Changing only the backedge to test the old receiver or admitting both
outcomes invalidates the proof. In the SDK a repeated allocation's
length remains 512 after the count slot reaches 513. Retained the
out-of-bounds expression check. Ordinary, counted and cancellation
samples for arrays, Buffer, aliases, publication, pending roots and
retained calls passed, as did Cranelift columns, substitution, calls
and origins, fixture format and implementation gates. CI pending.
Storage compares its index with a constant four and repeats that
check after a recursive call. Investigate the whole recursive edge
and the remaining same-home root traffic before adding more proofs.

### NA05 shared interface reads

The counted SDK [stored interface case](../crates/kagari/tests/compact_jit/effect_calls.rs)
on `382f8b6da` exposed three entries instead of one for `saved()`.
[First and Second](../crates/kagari/tests/fixtures/embedding/jit/uniform-interface.kgr)
both read the first scalar word. D03 added a correct but different
stability fact to the two layouts. Full plan equality then discarded
the common getter and prevented expansion through the closure.
Ordinary entry counts alone hide both surviving machine calls.

**From scratch** keep the exact operation and intersect its guarantees
across suppliers. [Projection](../crates/kagari-bytecode/src/native/jit/calls.rs)
now merges mutability for scalar struct reads before comparing the
entire plans. `reread(false)` must see the alias write from 7 to 31
and return 24. A change of ordinal on reload still breaks agreement.
The retained closure then calls the adopted method and reports its
actual division fault. No new backend matching or write access.

The existing mixed getter, alias, retained trap, single-use admission
and ordered store cases passed locally with ordinary, counted and
cancellation JITs, along with the implementation gates. CI pending.

### NA05 private frame arguments

On `382f8b6da`, [Storage](../benchmarks/suites/awfy/micro/storage.kgr)
passed a typed depth but wrote its new root pointer and pending count
into shared memory before each recursive call at word 138. The return
reloaded the count, tested status and depth separately and wrote both
words back. An unpublished child cannot have moved either bank.
The caller already owns the correct addresses. Only 162,496 of
5,462,001 private entries materialize a frame.

**Control.** M1 Max, 32 GiB, macOS 26.6.2, Rust 1.100.0, default
parallelism. Hand CLIF 0.137.1 SpeedAndSize, native C convention,
locked Release dependencies linked with `rustc -O`. Compile once,
two warmups and six alternating samples of 1,000 depth-seven trees.
Check count increments, depth decrement, RNG multiply and add, ten
leaf lengths and ordered four-child construction. Use preallocated
16/32/48/64/128 byte classes, active bitmap words with 64-slot
refill and checked stride charge. Reset the pools and seed 74755
per tree. Check all 5,461 distinct objects, headers, links, 4,096
leaf lengths by histogram, last seed and 346,416 charged bytes.
Reject a 47-byte ceiling, one level too little credit and initial
MAX count at the expected prefix. No collection, reentry, publication
or error attribution in this diagnostic.

Direct recursion took 64.93 ms. Recording each PC, transferring two
references, protecting the parent array and switching shared bases
took 85.34 ms. Adding six nulls took 86.17 ms. In the separate
two-result control with all six clears, switching through memory
took 88.52 ms and passing base and depth directly took 74.45 ms
(2,508 / 2,652 bytes). Keep initialization intact.

**From scratch** keep the continuation in its owner. Go 1.27.3
[starts from saved state](https://github.com/golang/go/blob/go1.27.3/src/runtime/traceback.go#L133-L175)
and [recovers callers](https://github.com/golang/go/blob/go1.27.3/src/runtime/traceback.go#L445-L505)
from return PCs and frame metadata on a stopped stack. Kagari can
move Scratch on reentry and does not walk native frames. Keep the
ordered PC words and live shadow slots. Pass the actual root base and
unpublished depth alongside credit on [framed edges](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs).
An unpublished success returns zero control. Increment the Runtime
control on other framed exits so word zero remains representable.
Leave unframed exports, C entries, verified PCs and faults intact.

A [handoff](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
exposes the youngest private frame. A child fault owns that state
through completion. Successful callbacks renew addresses and reset
depth, including scalar tail restarts. Successful polls restore the
published prefix. [Native leaves](../crates/kagari-runtime/src/vm/jit.rs)
borrow the actual argument addresses and depth without changing the
prefix. Rebuild same-process JIT users for the callback signature.
Standalone AOT still uses its ordinary platform entry.

**Design checks.** Rechecked the [earlier pressure result](jit-v2-architecture-design.md#what-the-isolated-trials-rule-out).
Using all ones for private success made Permute spill the sentinel
across its loop. Zero produces a single `cbnz` after the recursive
call. This alone did not shrink the frame. Conditional projection at
every exit also grew Storage from 152 to 190 input CLIF blocks and
Bounce from 1,683 to 2,093. Four alternating seven-link pairs gave
5.7–9.8% higher median preparation across Bounce, Storage, CD and
Havlak. A banked frame already proves the prefix exists. Only scalar
entries with opaque public callback state need a depth guard.
The input block counts are back to 152 and 1,683. The extra depth
is still live across loops. Permute spills a constant one across
the loop after register allocation even with the direct return branch.

**Execution.** Against `382f8b6da`, same locked toolchain and host,
ordinary workspace Release benchmark SDK with checked arithmetic,
eager JIT, normal GC and single-thread execution. The intervening
interface fix has no suppliers in these four programs. Run
`benchmarks/tools/awfy_pair.py` with full JIT, four alternating pairs,
three warmups and nine samples, cached baseline and cold candidate
with identical checked artifacts. All route probes fully native.
Inspect plain backend dumps separately. Recursive text and stack
are for the private function alone, Bounce for the benchmark body.

| Input | Median ms | Paired ratio and range | Bytes | Frame |
| --- | ---: | ---: | ---: | ---: |
| Permute | 28.69 / 25.77 | 0.899 (0.896–0.907) | 1,520 / 1,644 | 128 / 144 |
| Towers | 45.94 / 44.09 | 0.966 (0.958–0.980) | 2,260 / 2,232 | 112 / 128 |
| Bounce | 23.90 / 23.39 | 0.996 (0.948–1.016) | 35,416 / 32,552 | 112 / 112 |
| Storage | 140.81 / 128.05 | 0.915 (0.896–0.923) | 4,256 / 4,440 | 112 / 112 |

All deterministic JIT metrics matched in separate counted runs with
two warmups and one sample, including allocations, publication, GC roots,
edge counts and retained space. Storage still executes the word 138
call, now followed by `cbnz` with no shared depth reload. Compare
word 140 and the checked increment against the incoming SSA guards
next. Keep the residual gap to the hand control open. Its preallocated
pools cannot measure Runtime's necessary work.

Repeat the [separate preparation protocol](#na04-consuming-the-linked-bitmap).
Median verify and link times in ms, paired link ratio ranges and SDK text.

| Input | Verify | Link | Link ratio range | Native bytes |
| --- | ---: | ---: | ---: | ---: |
| Bounce | 5.70 / 5.75 | 39.82 / 40.39 | 0.999–1.067 | 61,416 / 58,776 |
| Storage | 0.44 / 0.47 | 4.57 / 4.99 | 1.042–1.106 | 9,672 / 9,996 |
| CD | 24.27 / 24.55 | 110.52 / 116.74 | 1.035–1.070 | 175,672 / 180,920 |
| Havlak | 12.99 / 13.04 | 88.23 / 93.44 | 1.041–1.067 | 149,712 / 155,436 |

Keep the link regressions and extra stack pressure open. Repeated
cold handoff stores are still visible in final code. Reassess
their placement with shared exits before increasing expansion.

**Local checks.** Strengthened the [wide child](../crates/kagari-codegen-cranelift/src/jit/compact/tests/origins.rs)
after relocation. A polled child must expose the new base plus one
and depth one, then restore the new parent base and leave the word
past the admitted window untouched. Both backend configurations
passed calls, origins and substitution. Runtime stack, overlap and
trap checks and 39 SDK cases each under ordinary, counted and
cancellation builds passed, including renewal, Guard ownership,
Host reentry, Buffer and String leaves, retained interfaces and
tiered publication. Local implementation gates passed. Platform,
full CI and final performance acceptance remain open.

### NA05 guarded unsigned operations

In [Storage](../benchmarks/suites/awfy/micro/storage.kgr) both the
entry at word 131 and the backedge at 143 check the selected index
against four. After the recursive call the hand loop above stores and
advances directly. On `7a3305cde` the JIT compared the index against
four again at 140 and checked carry on the unit step at 141. The
[shared analysis](../crates/kagari-codegen/src/compact/guards.rs)
only transferred a bound supplied by an installed length.

**From scratch** carry the strict upper bound through the same incoming
SSA bindings. Go 1.27.3 [refines dominating branch facts](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L1542-L1575)
and [checks arithmetic on bounds](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/prove.go#L202-L213).
Here require agreement across every predecessor. For a constant limit
use the exact array extent. For an installed length require the matching
receiver. Independently prove the U64 addition fits using the maximum
admitted index and the constant step. Physical lengths fit in 32 bits.
Keep every unproven checked trap. A later iteration must pass its own
guard. No loop cloning, assumption about progress or extra dynamic test.

**Evidence.** Same M1 Max, toolchain, workspace Release SDK, full checked
AWFY and preparation protocol as [private frame arguments](#na05-private-frame-arguments).
All measured executions fully native. Word 138 now returns to a status
test followed by address calculation, store, plain add and loop test.
Recursive text shrank from 4,440 to 4,288 bytes at the same 112-byte
frame. Counted routes, allocations, GC work and publication matched for
Storage, Bounce and Permute. The latter two main bodies were byte-identical.
Two alternating process pairs under macOS time -l, subtracting one from
eight full samples after two warmups and dividing by seven, gave
1,441–1,442 / 1,408–1,410 million retired instructions per Storage run.
Cycles overlapped at 403–408 / 400–411 million. Four alternating timed
pairs gave 127.67 / 124.29 ms for Storage (paired ratio 0.977, range
0.952–1.001) and 23.53 / 22.93 ms for Bounce (0.988, 0.950–1.006).
No stable timing win established. The gap to the hand tree remains open.

| Input | Verify ms | Link ms | Paired link range | Native bytes |
| --- | ---: | ---: | ---: | ---: |
| Bounce | 5.68 / 5.69 | 40.01 / 40.17 | 1.003–1.004 | 58,776 / 58,776 |
| Storage | 0.44 / 0.44 | 4.78 / 4.75 | 0.994–1.047 | 9,996 / 9,844 |
| CD | 24.33 / 24.26 | 115.72 / 115.57 | 0.996–1.001 | 180,920 / 180,920 |
| Havlak | 12.94 / 12.94 | 92.57 / 92.77 | 1.000–1.003 | 155,436 / 155,436 |

**Checks.** With an index below four, a three-element array and step
MAX minus three require only the access check. Four elements and step
MAX minus two require only the arithmetic check. Both proof cases and
the missing-edge and changed-receiver controls passed. Local backend
calls, origins, substitution, checked and loop tests passed. Fourteen
SDK cases per ordinary, counted and cancellation build covered stripped
wrapping, checked results and traps, completed writes, retained aliases,
array faults and live roots. Implementation gates passed. CI pending.

### NA05 enum carriers and cursor control

In [vec_iter](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
word 11 returns a scalar Option. Word 13 tests the ordinal. Both
arms of the inlined next operation and its recovery path wrote the
result to shadow slot two. The join immediately reloaded it.
The [operation effect](../crates/kagari-exec/src/jit.rs) charged
the tag test as a transfer on both sides of the instruction.

**From scratch** use the verified representation. Constructing an
immediate or forwarding a direct payload needs no allocation. Reading
a valid carrier's ordinal is total. Classify both as local. Keep
physical staging, boxed construction and checked payload extraction
separate. The result has two potential exposures instead of four.
The existing placement now carries it through x0 at the join. The
1,252-byte body no longer touches slot two on the hot path.

**Hand control.** Same M1 Max and toolchain as
[private frame arguments](#na05-private-frame-arguments). Compile
checked CLIF once with the same settings. Pass a bank with one Vec
of eight packed i32s, length, revision, Guard and Buffer plus storage
for 6,250 consecutive four-word cursors. Check Guard on creation and
advance, revision even at end, logical length, capacity, index step
and signed sum. Check 225,000 for 50,000 items, empty input, rejected
access, insufficient capacity and sum overflow. Two warmups then
eight samples of 128 calls reversing order each round. No allocator
admission, collection, callback or diagnostic recovery. Median µs
and machine bytes were 122.65 / 288 through the shadow slot,
120.16 / 264 with an SSA Option, 122.01 / 248 with direct control
flow and 50.42 / 140 with the cursor fields also in SSA. In the last
case the index stays in a register and the revision comparison folds
because the loop has no alias write. This isolates the cursor cost.

**SDK.** Compared to `8b638b3c6` using workspace Release, checked eager
JIT, default build parallelism, one executing thread. Run
[jit_pair.py](../benchmarks/tools/jit_pair.py) micro with separately
precompiled identical KBC, four alternating process pairs, three
warmups and eleven samples. Full native entry checks. Median µs.

| Case | Before / after | Paired ratio and range |
| --- | ---: | ---: |
| vec_iter | 170.85 / 154.98 | 0.902 (0.860–0.933) |
| vec_each | 199.52 / 185.08 | 0.925 (0.867–0.935) |
| vec_get | 66.19 / 60.13 | 0.907 (0.904–0.916) |
| vec_index | 50.25 / 50.35 | 1.002 (0.990–1.014) |
| option_chain | 71.60 / 71.50 | 0.999 (0.977–1.022) |
| result_chain | 71.54 / 71.63 | 0.999 (0.989–1.003) |

Summed per-image medians were 245.38 / 243.27 ms native preparation
and 413,376 / 413,152 bytes. Separate counted checks including
array_index and buffer_read matched entries, heap work and GC counts
on the four vector cases and two access controls. vec_iter still
allocates 6,254 objects and charges 200,160 bytes. A miss in next can
still require the actual cursor at the original call. Resolve the
installed effects and escape proof before removing its storage.

Same pair method with the [collection example](../benchmarks/examples/script_collections/main.rs),
fresh source setup outside timing. For 1,000 items vec_std reserved
took 5.71 / 5.65 µs and map_std full 239.25 / 238.85 µs. Candidate
expanded controls took 4.31 and 7.29 µs. A separate checked
[raw](../benchmarks/examples/raw_cranelift/main.rs) SpeedAndSize
collections run gave 2.26 and 4.96 µs. These simplified algorithms
do not include the library's full contracts. Both gaps remain open.

**Local checks.** Backend substitution, origin, call and loop tests
and thirteen SDK cases per ordinary, counted and cancellation build
passed, including signed payloads, direct aliases, failed propagation,
nested commits and pending collection. Implementation gates passed.
Full suites and platforms remain in CI.

### NA05 installed element failures

The [hand loop](#na05-enum-carriers-and-cursor-control) checks capacity
and can report failure directly. In buffer_read on `11af95b9b` every
iteration checked current admission and could send both the full
index and Buffer back through Runtime. The linker had already proved
the exact [adapter](../crates/kagari-runtime/src/code/compiled.rs).
[Buffer](../crates/kagari-runtime/src/vm/native/buffer.rs) and
[scalar array](../crates/kagari-runtime/src/vm/native/array_access.rs)
reads both check the entire index. Reading a vacant managed slot
traps at that same word after the capacity check.

**From scratch** keep terminal effects with the installed operation.
Reads and scalar writes share the fixed-array fault mechanism.
The enclosing general entry keeps its original Native call. Preserve
replay before speculative commits. Reference writes can require Host
storage and parking checks before the final bounds comparison, so a
miss still sends the original arguments to the adapter. Cancellation
retains the polled Native call. No change to KBC or provider selection.

**Evidence.** Same checked Release, M1 Max and four-pair
[protocol](#na05-enum-carriers-and-cursor-control). Native preparation
summed over the seven micro images took 392.81 / 391.30 ms. Total
code grew from 681,428 to 682,068 bytes including general entries.
The active buffer_read implementation shrank from 704 to 484 bytes.
The per-iteration admission branch disappeared. Both capacity checks
remain, with two fewer indirect call sites. Separate counted runs
matched routes, heap and collection counts for the six access and
iterator controls. Full native execution. Median µs and paired ratios.

| Input | Before / after | Ratio and range |
| --- | ---: | ---: |
| buffer_read | 37.75 / 31.92 | 0.845 (0.843–0.845) |
| array_index | 25.56 / 24.08 | 0.981 (0.901–1.002) |
| vec_iter | 152.60 / 153.35 | 1.002 (0.999–1.023) |
| vec_each | 184.60 / 184.38 | 0.998 (0.980–1.006) |
| vec_index | 50.00 / 49.94 | 0.999 (0.997–1.001) |
| vec_get | 59.96 / 59.77 | 0.998 (0.987–0.999) |
| vec_push_pop | 810.23 / 792.75 | 0.978 (0.977–0.981) |
| map_std full | 241.08 / 228.21 | 0.946 (0.932–0.947) |
| vec_std reserved | 5.48 / 5.60 | 1.011 (1.007–1.030) |

Keep the reserved regression open. Only call displacements changed in
the 2,584-byte caller and 864-byte push core. Check the deeper call
chain and layout with subsequent effect changes. The collection image
shrank from 142,356 to 141,252 bytes. vec_iter still has replay edges
through check_read and check_revision and a material cursor.

**Local checks.** Strengthened the [staged Buffer case](../crates/kagari-codegen-cranelift/src/jit/compact/tests/bindings.rs)
with current and retained entries. Index 2^32 + 1 traps at word three
without preparing a call on current code. Retained code transfers all
bits. Only success retires the high root. Backend origin, substitution,
loop and call tests passed. Nineteen SDK tests per ordinary, counted
and cancellation build passed, covering error kinds and locations,
publication, staged commits, Guard cleanup, aliases and reload.
Implementation gates passed. Full suites and platforms remain in CI.

### NA05 installed failures

[VecIter.next](../library/std/std/collections/sequence/vec.kgr)
checks the owning Guard and revision before reading the index. In
`43854c178` either failure could replay next with the original cursor.
Both terminal providers had been erased to a generic Rust callback.
This still required recovery after the element proof above.

**From scratch** keep a sealed zero-input failure as data. The
[bundled operations](../crates/kagari-runtime/src/native/bundled/core/arrays.rs)
supply the message once. The interpreter uses it directly. In
[linked code](../crates/kagari-runtime/src/code/compiled.rs) only a
matching adapter with Never result and trailing trap can supply the
terminal projection. General execution keeps the call and original
trap. A current expansion preserves preceding effects and reports
the Native word. [Runtime](../crates/kagari-runtime/src/vm/jit.rs)
resolves the admitted instruction and reads its provider's message on
failure. The physical caller can have a different lease. An arbitrary
Never callback, even one with no arguments, has no such guarantee.
Keep cancellation at the original call. Rebuild in-process JIT
consumers for the added terminator and trap. No persisted change.

**Measured.** Same M1 Max, toolchain, seven checked Release micro
images and four alternating pairs as [installed element failures](#na05-installed-element-failures).
The active vec_iter body shrank from 1,252 to 1,192 bytes. At 0x18c
and 0x198 the separate Guard and revision exits now have distinct
faults without a call to next. Full native entry checks. Summed
native preparation 392.12 / 383.59 ms, 682,068 / 666,444 bytes.
Counted routes, heap work and collections matched on all six access
and iterator controls. Warm medians in µs.

| Case | Before / after | Paired ratio and range |
| --- | ---: | ---: |
| vec_iter | 153.44 / 152.71 | 0.994 (0.985–1.014) |
| vec_each | 184.87 / 182.10 | 0.984 (0.978–0.992) |
| vec_index | 50.08 / 48.17 | 0.962 (0.953–0.968) |
| vec_std reserved | 5.54 / 5.35 | 0.959 (0.948–1.008) |
| map_std full | 229.44 / 229.54 | 0.999 (0.987–1.019) |
| map_std reuse | 208.83 / 213.25 | 1.018 (1.006–1.055) |

The collection image dropped from 141,252 to 138,664 bytes. Keep
the reuse and clustered hit (+0.8%) regressions open with probe
analysis. The reserved timing overlaps. Cursor construction still
allocates at every outer iteration. Before scalar replacement, prove
that the checked payload at word 16 can only see the variant tested
at 13. The emitted code already folds the repeated test, too late
for the optimizer to reason about remaining recovery paths.

**Local checks.** Added the exact Native message to the existing
ordered bounds failure. Fifteen SDK cases per ordinary, counted and
cancellation build passed. Six Runtime cases covered private origin
renumbering, overlapping arguments, return and loop PCs. Three library
cases covered invalidation and exclusive aliases. Backend calls,
substitution, origins and loop tests and implementation gates passed.
CI pending.

### NA05 variant selection before expansion

In vec_iter at word 13 the true outcome selects Some. The payload at
16 consumes the same SSA value. On `3db7f0780` Cranelift removed the
second comparison after expansion planning had already classified the
payload as a potential transfer back to Runtime.

**From scratch** use the same [incoming edge proof](../crates/kagari-codegen/src/compact/guards.rs)
for the selected carrier as for array limits. A matching scalar ordinal
or the only nonempty direct variant permits local extraction. Keep the
wrong-variant path for every other case. Both the scheduler and
emission consume the proof from the defining body. No layout inference
from a tag number alone.

**Evidence.** Same checked Release [method](#na05-enum-carriers-and-cursor-control).
vec_iter lost one of nine indirect call sites before optimization.
The hot instructions still load the cursor and store its index.
The active body grew from 1,192 to 1,208 bytes. Routes, allocation
and collection matched on all six counted controls. Four paired
processes per side gave overlapping ranges throughout. No speedup
claim. Preparation across the six timed micro images took 236.90 /
234.64 ms, 404,564 / 402,184 bytes. Collection code took 138,664 /
137,792 bytes. Median µs and paired ratios follow.

| Case | Before / after | Ratio and range |
| --- | ---: | ---: |
| vec_iter | 150.65 / 150.38 | 0.997 (0.992–1.017) |
| vec_each | 179.85 / 180.58 | 1.006 (0.991–1.019) |
| vec_get | 59.19 / 58.98 | 0.994 (0.971–1.001) |
| vec_index | 47.94 / 48.15 | 1.015 (0.977–1.033) |
| option_chain | 70.27 / 70.40 | 0.999 (0.979–1.004) |
| result_chain | 70.35 / 70.31 | 0.998 (0.973–1.033) |
| vec_std reserved | 5.29 / 5.54 | 1.047 (0.976–1.071) |
| map_std full | 225.73 / 224.85 | 0.992 (0.984–1.001) |

**Local checks.** Three shared guard cases include a stale loop
receiver, differing ordinals and selection of an empty variant.
Runtime checked the wrong-variant fault. Eighteen backend cases
and seventeen SDK cases per ordinary, counted and cancellation
build passed, including payloads, checked traps and retained calls.
Implementation gates passed. CI and escape analysis remain open.

### NA05 scalar replacement after expansion

On `b3fe9726f` word 8 of vec_iter returns a fresh struct through
two direct calls. Only word 11 uses it, as the receiver of next.
The five receiver reads in next access three fields. The nested
revision check receives the shared Vec, whose mutable state still
matters. Each outer iteration paid for the cursor even though all
these calls had expanded. The linker had discarded the verified
constructor kind and the backend represented every return by a word.

**From scratch** keep the [constructor](../crates/kagari-exec/src/jit.rs)
through linking. After expansion selection, prove both private use and
the absence of live stateful transfers. Follow the [MIR rule](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
of accounting for every read. OpenJDK 17.0.7+7 C2 separates
[escape and replacement](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/escape.cpp#L227-L302)
and [records fields at safepoints](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/macro.cpp#L680-L810).
Kagari has no reconstruction of an object at a collecting transfer.
The [shared analysis](../crates/kagari-codegen/src/compact/graph/escape.rs)
intersects original live runs with remaining transfer points. A
single-writer result may feed exact field operations and unchanged
inputs of complete terminal expansions. Reject any unaccounted use,
including a merge that loses the exact SSA definition. Keep real
storage for Host checks, identity and reference stores. Limit this
step to direct return chains with complete prefixes. Keep existing
expansion budgets and decline any omitted trap code.

The [caller](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
owns the three variables across returns and loop backedges. Initialize
them at the original allocation. Commit the resulting region in order.
There is no synthetic pointer, replay or independent root for this
object. Ordinary field loads on the shared Vec keep their original
semantics. See the [contract](spec/jit.md).

**Evidence.** Same checked Release [protocol](#na05-enum-carriers-and-cursor-control)
on M1 Max. Four alternating pairs. Identical KBC. All seven micro
entries ran natively. Preparation summed to 381.91 / 389.50 ms,
665,116 / 663,232 bytes. The collection image stayed at 137,792 bytes.
Warm medians in µs, paired ratios and range follow.

| Case | Before / after | Ratio and range |
| --- | ---: | ---: |
| vec_iter | 153.29 / 70.90 | 0.463 (0.456–0.472) |
| vec_each | 184.08 / 187.29 | 1.012 (0.952–1.060) |
| vec_get | 60.25 / 61.31 | 1.015 (0.990–1.107) |
| vec_index | 48.10 / 48.29 | 1.006 (1.000–1.088) |
| vec_push_pop | 781.96 / 783.19 | 1.002 (0.997–1.030) |
| array_index | 24.60 / 25.06 | 1.023 (0.942–1.059) |
| buffer_read | 31.94 / 32.13 | 1.006 (1.000–1.039) |
| vec_std reserved | 5.35 / 5.71 | 1.074 (0.948–1.140) |
| map_std full | 228.25 / 228.06 | 1.000 (0.994–1.008) |

The active vec_iter body shrank from 1,208 to 884 bytes. The inner
index is carried in x7. No cursor loads or stores remain. Separate
counted checks gave 225,000, 6,254 / 4 objects, 200,160 / 160 bytes,
151 / 0 reservation misses and 1 / 0 collections. Five controls
matched routes and heap counts. vec_each still allocates 6,256
objects. Its surviving for_each call consumes the cursor and a
closure. The closure definition is visible at the outer site, lost
at the callee's dispatch. Retain the reserved and access timing
uncertainties. No control speedup claim.

**Remaining gap.** Repeat the hand control with scalarized fields
throughout, Cranelift 0.137.1 SpeedAndSize. Pass the next index as a
second argument of the Option join. Direct control flow took 50.52 µs
and 140 bytes. Packing the Option took 58.22 µs and 172 bytes. Add a
branch before both loops, storing zero or the Vec pointer at bank
offset eight, a word neither loop reads. Direct and packed now take
57.57 / 68.65 µs and 212 / 244 bytes. Both reload the Guard and revision
inside the loop as in Kagari. The [last-store join](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/alias_analysis.rs#L635-L688)
loses identity across another merge. Preserve the knowledge that the
loop cannot mutate these locations. Also carry the selected return
edge through the caller's branch before choosing a packed word.

**Local checks.** The [Meter case](../crates/kagari/tests/compact_jit/fields.rs)
distinguishes elimination under a 48-byte quota from observation,
a live transfer, identity and polled execution. It checks division
before construction, the allocation fault PC, aliased loop updates and actor
reuse. Twenty-five SDK cases each in ordinary, counted and cancellation
builds passed. Four bytecode projection, eighteen backend and three
library cases passed, covering staging, liveness, exact origins,
Guard conflicts, replacement and invalidation. Fixture formatting
and implementation gates passed. Full suites and platforms await CI.

### NA05 field reads in expanded loops

The [last-store experiment](#na05-scalar-replacement-after-expansion)
isolates a backend limitation. After scalar replacement on `539db6a0e`
the inner loop has no writes. The branch joining two earlier memory
states still prevented reuse of Guard and revision. In addition, each
expansion reset receiver validity at the callee's entry.

**From scratch** preserve typed admission through explicit arguments
and the unchanged reference fields of a private result. A guarded
projection still needs its own proof. This experiment extended loop placement
on the final CLIF graph before its retirement at P0-3, following the [LLVM 21.1 rule](#na04-receiver-lifetime-after-a-guard).
A call or opaque effect precludes motion. Any store in the loop or a
nested loop precludes moving mutable field loads. Keep the actual
address dominance and zero-trip protections. Never promote a field to
function-wide readonly. The backend can now merge both Guard reads
and fold the equal revisions. Length precedes the inner loop. Capacity
and element access still follow the successful logical bounds test.

**Evidence.** Same M1 Max checked Release [four-pair protocol](#na05-enum-carriers-and-cursor-control).
vec_iter shrank from 884 to 828 bytes with 225,000 preserved.
The six counted controls matched routes, heap and collections.
The eight timed micro images used identical KBC, full native entries,
254.85 / 251.04 ms preparation and 423,308 / 423,048 bytes.
Median µs and paired ratios follow.

| Case | Before / after | Ratio and range |
| --- | ---: | ---: |
| vec_iter | 68.46 / 53.13 | 0.776 (0.775–0.7765) |
| vec_each | 179.08 / 177.94 | 0.997 (0.973–1.002) |
| vec_get | 58.71 / 58.67 | 0.999 (0.996–1.002) |
| vec_index | 47.31 / 47.10 | 0.996 (0.958–1.004) |
| struct_field_rw | 15.75 / 15.73 | 1.000 (0.997–1.000) |
| struct_field_flat_rw | 15.69 / 15.73 | 1.003 (1.000–1.005) |
| array_ref_rw | 19.63 / 19.65 | 1.000 (1.000–1.002) |
| array_ref_rw_host | 19.60 / 19.67 | 1.003 (1.002–1.004) |
| vec_std reserved | 5.46 / 5.29 | 0.985 (0.939–1.016) |
| map_std full | 224.87 / 224.60 | 1.000 (0.995–1.008) |

Collection text grew by 88 bytes. Keep map replacement (+0.8%)
and the small Host array change under review. Separate forms pairs
gave 33.78 / 33.79 ms preparation and 65,320 bytes each. Capture
cell, generic and interface ratios were 1.001, 1.000 and 0.998.
The packed return remains in vec_iter. Prioritize the surviving
callback and cursor in vec_each. No change to reload selection.

**Local checks.** Strengthened the tagged-carrier test with a possible
write through an independent input. Twenty-nine backend cases and
twenty-six SDK cases in each ordinary, counted and cancellation build
passed, including live captures, aliases, invalid indices and pending
collection. Implementation gates passed. CI pending.

### NA05 iterative native expansion

The ordinary edge in vec_each reaches for_each, next, check_revision
and Guard.check_read. A three-level cutoff would leave a machine
boundary even with an exact callback and enough space for the entire
chain. The former recursive qualification and emission also tied
compiler stack usage to the number of forwarding layers.

**From scratch** budget the copied graph once. LLVM 21.1
[queues call sites](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/IPO/Inliner.cpp#L205-L239)
and orders visits within recursive groups to limit growth as bodies
change. Our installed bodies stay immutable. A candidate succeeds as
a unit, with each nested call charging at least its own instruction
against the existing growth budget. Even a self edge exhausts that
budget. Qualification keeps pending calls and their commit constraints.
Emission suspends the enclosing bindings, pending stores and instruction
position until each child has returned. Keep the separate partial path
search and recursive kernel policies under review.

**Evidence.** Same M1 Max checked Release [protocol](#na05-enum-carriers-and-cursor-control).
Seven images (vec_iter, vec_each, both propagation chains, capture
cell, multi-argument reference and tail recursion) retained 226,260
bytes. Four pairs gave 143.61 / 152.48 ms preparation and vec_iter
and vec_each execution ratios of 1.086 and 1.008. Four more pairs
with worker roles reversed gave 141.62 / 143.46 ms and ratios of
1.017 and 0.997 in the original direction. No execution gain claimed.
Both iterator dumps have byte-identical machine code across all 217
functions. All six counted controls preserved transfers, allocations
and GC. The generic callback still has its tag branch and slow call.
Remaining work includes carrying the actual constructor through the
call and checking cursor uses in nested expansions.

**Local checks.** Eighteen backend cases passed, including a deepened
overflow origin with no intervening machine entries. The ordinary
SDK quota case initially succeeded at 47 bytes on both this build and
the previous checkpoint. Scalar replacement had removed its allocation.
Storing Saved in an array now forces a material object. The same quota,
failure location, prior write and subsequent reuse assertions pass.
Rechecked the affected fixture and selected SDK cases across ordinary,
entry-count and cancellation builds. Fixture format and implementation
gates passed. Full suites and platform matrices remain with CI.

### NA05 closure arguments in complete expansions

At word 7 of vec_each the installed allocator knows the generated
body and the layout of its captured cell. The constructor result is
the second argument at word 17. In for_each the same input reaches
the dispatch at word 9. Summarizing all dispatches as unconditional
Runtime transfers lost that evidence. The shared entry needs the tag
branch and slow call for an arbitrary receiver. Its caller paid for
another machine entry per cursor even with a known receiver.

**From scratch** keep unresolved callbacks separate from unconditional
effects. Go 1.27.3 [resolves during inlining](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/inline/interleaved/interleaved.go#L198-L224)
and [follows static values](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/inline/inl.go#L920-L949)
to generated functions subject to closure frame constraints. Kagari
has live installation selection and explicit rooted capture prefixes.
The [expander](../crates/kagari-codegen/src/compact/graph/inline.rs)
binds only exact argument definitions from generated allocations.
Every dispatched body must itself qualify under the same growth
budget. Record choices per occurrence in expansion order. Two visits
to the same instruction can select different bodies. The lease owns
the identity, the current receiver supplies every capture. Preserve
the actual allocation, Host checks and general entry. Joins without
an exact definition and unresolved targets keep dynamic selection.

**Control.** Same checked M1 Max [Release protocol](#na05-enum-carriers-and-cursor-control).
A separate hand-built SpeedAndSize CLIF loop uses eight i32 inputs,
the packed Option join, Guard, revision, length and capacity checks
and a checked addition stored through the captured cell on each
callback. Median of eight alternating batches of 128 after two warmups,
in µs. With cursor writes to a preallocated arena, checking the tag
or knowing the receiver gave 143.50 / 139.66. Carrying the cursor
in SSA gave 118.49 / 117.19. Both modes check 225,000, empty input,
Guard denial, capacity failure and the last committed sum on overflow.
This isolates a tag branch with a failing cold exit. No GC, dynamic
lookup, stack admission or full error construction in this control.

**SDK.** Four process pairs, identical KBC. vec_each took
179.33 / 138.69 µs (0.775, range 0.758–0.786). The 1,460-byte
caller became 1,368 bytes including the callback. The call at word
17 and the inner tag branch disappeared. Direct entries fell from
6,253 to three. Outer entries stayed at 103, allocations at 6,256
and 200,192 bytes, collections at one. Five counted controls retained
their counts. Summed preparation for eight images was 240.48 /
241.11 ms, code size 410,076 / 410,120 bytes. Paired ratios were
1.028 multi-argument reference, 1.006 capture cell, 1.000 Option,
0.999 Result, 1.002 vec_get and 0.999 vec_index. Collection controls
gave 0.996 reserved Vec and 0.993 full Map.

**Regression.** vec_iter rose from 54.06 to 67.10 µs (1.246,
1.198–1.300). Identical optimized IR and all 828 code bytes, but
the start moved from page offset 0x1f70 to 0x1ee0. In a separate
diagnostic build insert an unused anonymous function of 1–16 AArch64
words immediately before the shared items core. Check actual addresses
and byte equality after relocation. Four shuffled passes per size,
fresh processes with the same KBC. At offsets 0x1ee4–0x1f08 medians
were 66.58–68.65 µs, at 0x1f0c 60.79 and at 0x1f10–0x1f20
55.19–55.48. An image prefix that left the core unmoved gave
68.25–68.58. Placement alone can reproduce this spread. The specific
hardware cause remains unknown. Keep the regression open, remove
the surviving cursor and packed join work and repeat across layouts.
No alignment policy or diagnostic padding in production.

**Local checks.** A composed pair now sends different capture layouts
to the same dispatch. Observed execution enters six bodies. Ordinary
private execution enters one and retains the first store, the second
division's source and successful reuse. Corrected the new test's
starting value to follow the preceding array write and kept the prior
collection assertion before those new mutations. Twenty-nine backend
cases and 35 SDK cases in each ordinary, counted and cancellation
build passed, including retained selection, Host reentry and GC.
Fixture formatting and local implementation gates passed. CI pending.

### NA05 field uses through forwarded arguments

After [binding the callback](#na05-closure-arguments-in-complete-expansions),
for_each passes its cursor to next. The previous replacement proof
stopped at the first argument even when the entire chain had already
been selected. Moving one write from advance to add_sample reproduced
a quota failure at make_meter with 48 bytes.

**From scratch** follow the exact arguments of complete expansions.
[Shared replacement](../crates/kagari-codegen/src/compact/graph/escape.rs)
accounts for each original read through an unchanged parameter until
it reaches a field. The selected graph bounds this walk. One unaccounted
use, including a nested identity comparison, retains the object. The
existing emission of private fields already passes both aliases the
same storage. The transfer and liveness rules remain unchanged.

**Evidence.** Same M1 Max checked Release [four-pair protocol](#na05-enum-carriers-and-cursor-control),
identical KBC. The vec_each caller shrank from 1,368 to 1,104 bytes.
The reservation and recovery at word 13 disappeared. Objects fell
from 6,256 to six, charged bytes from 200,192 to 192, collections
from one to zero and outer entries from 103 to one. Three private
entries remained. Median execution was 148.00 / 125.65 µs (0.841,
0.804–0.889). The [handwritten scalar cursor](#na05-closure-arguments-in-complete-expansions)
took 117.19 µs with simplified exits. The packed Option and captured
cell writes remain. Five counted controls retained their routes and
heap work. Eight images took 251.22 / 254.33 ms preparation and
410,120 / 409,064 bytes. vec_iter stayed at the slower placement
(68.46 / 69.63 µs). The other six ratios ranged from 1.000 to 1.060,
including 1.060 for the multi-argument reference (0.954–1.083).
Reserved Vec and full Map ratios were 1.016 and 0.985. Keep the
placement, collection and retained call gaps open.

**Local checks.** The nested write now gives 9 + 12 + 15 through
the alias at the same quota. Nested identity, observation and a
collecting call still require material storage. Eighteen backend
cases and 26 SDK cases per ordinary, counted and cancellation build
passed. Fixture format and local implementation gates passed. Full
suites and platform coverage remain with CI.

### NA05 guarded stable loop reads

**Decision.** From scratch, place stable reads before Compact emission.
The verifier guarantees a dominating input or a header parameter at
header entry. Exclude those parameters and frame homes written anywhere
in the natural loop. Share exact declaration and application layouts
with memory optimization. Move only the guaranteed prefix through the
last admitted immutable field, on the taken edge of the rotated loop,
retaining the original incoming tuple, spans and scopes. Reverify before
deriving liveness. This follows LLVM 21.1's distinction between
[speculation](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/LICM.cpp#L1582-L1596)
and [guaranteed execution](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Analysis/MustExecute.cpp#L243-L286).
Kagari uses D03 stability and stops at other operations, including
potential implicit exits. A stable array field proves neither stable
elements nor bounds. Preserve mutable reads, original faults and polls.

**Evidence.** Compare `9b4e5a6b2` with this change. Use the
[loop fixture](../crates/kagari-compiler/tests/fixtures/compact-loop-reads.kgr)
shape without progress writes for timing. A synchronous wrapper builds
a Player with damage 7 and hp 1 and passes it, `[2; 64]` and a separate
u64 count to the kernel. An async wrapper drives observation. MIR gains
a block only on entry. Both Compact bodies have 14 operations in 19
words, six scalar and three root slots. JumpBack at word 17 now targets
9 instead of 5. Observed JIT-off kernel instructions for 0/1/64 trips
go from 5/13/580 to 5/13/454. At 64, field reads fall from 128 to 2
with 64 array reads, 63 backedges and result 896. The standalone JIT
body grows from 180 to 184 bytes. Its AArch64 backedge now skips both
fields and length. Bounds and checked arithmetic remain.

M1 Max, ten cores, 32 GiB, macOS 26.6.2, Rust 1.100.0, default build
parallelism, warm files, eight alternating pairs of fresh processes,
one driver, cancellation off. Test profile CLI and VM dependencies,
optimized driver, stripped checked Release KBC. Median CLI build
including startup and write 497.26 → 497.85 ms, peak RSS 72.72 → 72.48
MB, 1912 bytes both, decode and verify 717 → 712 µs, VM link 98 → 101 µs,
driver peak RSS 13.78 → 13.75 MB. Unobserved JIT-off SDK calls including
allocation, three warmups then eleven batches of 2048, took 298 → 298.5,
309.5 → 311 and 1156 → 953.5 ns. Paired ratios span 0.987–1.017,
0.984–1.026 and 0.805–0.839. Separate Release JIT link including
compilation 1.483 → 1.491 ms, calls 163 → 165, 166 → 164 and 237.5 →
237 ns. No short-loop or JIT speedup claimed.

**Open regression.** Under the [four-pair collection protocol](#na05-enum-carriers-and-cursor-control),
full map_chain JIT 9.44 → 11.50 µs (paired 1.149–1.316), VM 1.028.
Full map_std JIT/VM ratios 1.016/1.016, reserved vec_std 1.068/1.001.
Eight micro inputs including vec_iter and vec_each kept identical KBC
and 422036 native bytes. Matching by wire identity, only Chain.insert,
Chain.get and map_chain changed optimized IR. The update at word 48
now calls insert. Investigate projected fallthrough cost before changing
expansion policy.

**Checks.** Focused MIR and compiler branch tests cover zero entry,
changing receiver, alias mutation, first failing word and prior writes
for bounds, multiply and add. The CFG permutation test also failed on
the parent. Check all arguments after threading and the remaining
permutation after dead join elimination. Affected rerun, cancellation,
counted SDK managed cases, fixture formatting and local gates passed.
Full suites and other platforms stay with CI.

### NA05 projected edges and expansion work

**Diagnosis.** The new guarded read of Chain.keys splits a straight
sequence at the join for the chain index. Projection represented it as
a forward jump. Each insert and get expansion now paid for an extra
transfer. The final update at map_chain word 48 exceeded the existing
growth budget. Hand Cranelift 0.137.1 SpeedAndSize Chain.get using
the same array layout, checked subtraction, four bounds checks and
packed result compiled to 208 bytes with the keys read inside or on
guarded entry. Both versions passed head and linked hits, empty and
exhausted chains, overflow and bounds. They share one failure sentinel,
so only compare branch placement. Neither the hand code nor Kagari's
get acquired a branch at this join.

**Decision.** From scratch, preserve the origin known at projection.
[LLVM 21.1](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Analysis/InlineCost.cpp#L2355-L2363)
discounts unconditional branches. Kagari still bounds explicit transfers,
switch residuals, empty projected blocks and loop polls. A fallthrough
after copied work adds no operation. No change to the budget, edge
arguments, successor order or Compact. Runtime tiering, native effects
and Cranelift share the same backedge fact.

**Evidence.** Same [four-pair protocol](#na05-enum-carriers-and-cursor-control)
against `96475cb55`. The original call remains in the input. The second
BL disappears, map_chain grows 4204 → 4424 bytes, insert shrinks
780 → 604 and the image drops from 239 to 238 functions, 138072 →
138012 bytes. Full JIT 11.35 → 9.65 µs, paired ratio 0.850
(0.846–0.877), VM 1.003. Eight unchanged micro inputs, 422036 bytes
each side, preparation totals 250.50 / 250.27 ms. The final minimum
charge for empty fallthroughs kept all 157 collection projections
and normalized optimized bodies identical to the timed version.

Against `9b4e5a6b2` directly, full map_chain JIT/VM ratios were
1.018/1.031, clustered 1.018/1.016, replace 1.056/1.044, full map_std
1.002/1.001, reserved vec_std 0.985/1.005. On a first hit the new
preheader also enables [native placement](#na05-field-reads-in-expanded-loops)
of links and its length before the key comparison, two unnecessary
loads at offsets 0x6a8 and 0x6ac plus an extension move at 0x6b4.
Dominating the latch need not imply execution on a successful exit.
Keep this placement gap and VM replace cost open. The machine-code
difference alone does not explain the VM.

Focused verifier projection, shared guards, tiering, native calls,
origins, cancellation (both latches), counted SDK CFG and no-replay
cases passed. Local gates passed. CI retains broader suites and targets.

### NA05 selected helper and the second field read

**Decision.** From scratch, give the verifier the product-local memory
fact. MIR cannot promise which ordinary implementation will run.
[LLVM 21.1 memory dependence](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Analysis/MemoryDependenceAnalysis.cpp#L564-L593)
uses ModRef to distinguish a clobber from a read for
[load elimination](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/GVN.cpp#L2062-L2110).
Kagari needs a selected implementation as well. A complete verified
scalar expression can trap but cannot modify the heap or call out.
Keep the first read, direct call and original second read in one
verified block. Only outgoing moves may intervene before the call.
Match the same receiver, layout and field, excluding a source home
overwritten by the result. Record this conditional use once. No KBC,
MIR or limit change. The native transfer class is independent.

VM link marks the call and uses the field record's unused lane C for
the earlier scalar. Only successful current substitution can copy it
to B and continue past that record. A miss, observation, alternate
entry or retained frame keeps the normal read. A successor proves
its own transitive summaries. Both native projection policies rename
the optional operand to SSA. A nested direct expansion, a terminal
expansion or a reserved direct edge binds the original target.
General entries and returning misses reload, without replay.
Group the VM scalar and unit actions at their operand owner.

**Checks.** The [source-free scheduler case](../crates/kagari/tests/fixtures/embedding/async/selected-effects.kgr)
returns 17 and preserves the overflow at calculate word zero. After
publishing a write of 19 followed by 4096 array allocations under
32 KiB, fresh alias/distinct return 29/17. A retained closure and
a real Waiting → Idle continuation keep their old expression and
also return 29. Checked VM, counted JIT and cancellation builds passed.
Both projections preserve the first definition only when eligible.
A recycled destination, a different receiver and a bypass edge
execute the original reads. The Host test includes a reentrant write.
Focused no-replay, pending roots, scalar publication, fixture format
and local gates passed. CI retains other platforms and full suites.

**Measurement.** Same M1 Max and Rust as [guarded reads](#na05-guarded-stable-loop-reads).
Use score from the fixture as a synchronous kernel with a single
i32 wrapper creating one Player and passing it twice. One stripped
checked Release artifact (1310 bytes) compiled once before timing,
same source lowering on both sides. Against `9a453aed1`, ten alternating
pairs of fresh Release processes, warm files, one driver, cancellation
off. KBC reads at 0 and 6 surround call 4. In a separate instrumented
build, increment a process-local counter after the AArch64 scalar
field handler's checks. Across 1024 calls each, backend observation
off/on/off counted 1024/2048/1024 loads, zero JIT entries and 3072
observed interpreted entries. Remove the probe before timing.
Medians with three warmups and eleven batches of 8192 calls including
allocation, VM 139 → 139 ns, decode/verify 179 → 176 µs, VM link
79 → 75 µs, driver peak RSS 14.83 MB both. JIT link including
compilation 1.039 → 1.019 ms, peak RSS 16.82 → 16.70 MB.

Hand Cranelift with one player address, checked x+1 and two checked
adds, separate status per fault, produced 104/100 bytes for reload/copy
at None. SpeedAndSize folded both to identical 100 bytes. The current
Kagari body loses the second load at 0x24 and uses adds with the same
register twice, 140 → 136 bytes. The general body retains both reads
and 380 bytes. The expanded wrapper is 408 → 404 bytes.

**Open costs.** Fixed invocation JIT 95 → 106 ns, paired 1.094–1.116.
The same interference appears with a different receiver slot holding
the same object (95 → 106) and even x+15 alone (98 → 117). Appending
an unused argument of 0..1920 bytes in steps of 128 changes the kernel
medians to 95 → 94.5 ns, with candidate samples up to 128 ns. No
speedup claim. The Rust dispatcher reserves 560 → 592 stack bytes
even on the native path. Separate backend selection from interpreter
execution and probe layout sensitivity without tuning alignment.
Four paired collection runs show JIT/VM ratios of 1.002/1.023 for
full map_chain, 1.011/1.046 for replace, 1.002/1.015 for full map_std
and 0.947/1.024 for reserved vec_std. Carry the cumulative VM cost.
The same eight micro KBCs retained 422036 native bytes, with total
preparation medians of 251.32 and 251.80 ms.

### NA05 entry and synchronous return

**Decision.** From scratch select the implementation on admission, before
borrowing interpreter registers. OpenJDK 25
[JavaCalls](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/runtime/javaCalls.cpp#L349-L382)
can enter compiled code with interpreter-shaped arguments because
[Method](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/oops/method.cpp#L1270-L1287)
publishes the adapter. Kagari selects against the admitted lease and
publication. It cannot replace retained bodies by reading a global
current pointer. Keep the tier sample once per drive, the debugger in
control and actual stack headroom checked immediately before entry.

For `kernel(p, p, x)`, the old driver saved interpreter state before
trying native code, even when the entire invocation completed natively.
Moving selection to a separate loop introduced a second large result
transfer on every interpreter return (139 → 145 ns). Instead share one
entry operation between the initial frame and new callees. A returning
child hands back to the existing interpreter. A waking task continues
at its saved PC. Only the task driver can forward Waiting. A synchronous
caller consumes raw results and rejects suspension. Only conversion to
an external value checks reference escape and registers a root.
Pass the current script target and staged windows unchanged through
self-tail selection, substitution and full admission. A retained caller
selects a fresh ordinary target. Exact helpers still use their own lease.
Native eligibility is still consulted at reservation and invocation.

**Evidence.** Same Release protocol, machine and stripped input as
[the selected helper](#na05-selected-helper-and-the-second-field-read).
AArch64 synchronous driver frames above native invocation, excluding
Execution::run and try_run_native, 192 + 592 → 192 bytes against
`ce08d1252`. Interpreted entry still needs 640 more, 48 above the
previous combined interpreter. Against `9a453aed1`, ten alternating
pairs, VM 139 → 136 ns (0.965–0.993), JIT 95 → 89 ns (0.917–0.937).
Decode/verify 180 → 179 µs, VM link 79 → 75 µs, JIT link with compilation
1.040 → 1.024 ms. Driver peak RSS VM 14.87 → 14.76 MB and JIT
16.81 → 16.56 MB. Eight-pair x+15 control VM 68 → 66 ns, JIT
98 → 92 ns. Varying argument padding still gives JIT samples up to
118 ns for the kernel. No claim of layout independence.

Against `ce08d1252`, four-pair JIT/VM ratios for full map_chain
0.998/1.007, replace 1.000/1.006, full map_std 1.001/0.989 and
reserved vec_std 0.977/0.987. Eight matched micro artifacts,
422036 native bytes both, preparation totals 250.03 / 250.65 ms.
Directly against `9b4e5a6b2`, full map_std and reserved vec_std VM
ratios 0.999/0.999, but full map_chain 1.022/1.057 and replace
1.044/1.074 JIT/VM. In a stripped standalone Chain, guarded placement
adds a MoveScalar at word 11 to both insert and get on the first hit.
MIR forwards the initial index to the header via the new preheader.
Investigate Compact interval allocation separately from speculative
native loads on that exit.

Focused runtime tests passed for failed reservations, self-tail calls,
guards, GC, reentry, reference escapes, debug and retained resume.
SDK async VM and counted JIT cases plus counted and cancellation
native cases passed, including stack exhaustion, cold initializers
and internal scoped returns followed by rejected external escape.
Local structure, formatting, workspace Clippy and diff checks passed.
Broader suites and platform matrices remain with CI.

### NA05 block arguments before first results

**Decision.** From scratch keep the order of edge assignment and
instruction results in Compact intervals. In Chain.insert the preheader
for keys forwards row t8 in scalar 3 to t55. Both t55 and the first
array result t15 started at point 28. Sorting by ID gave t15 slot 3,
forcing a copy to 4 before the lookup even on a first hit. The verifier
already knows live-ins and the emitter already knows edge affinities.
Give the parallel assignment a distinct point before instruction zero,
including for an empty block. Intersect all parameters with live-through
values, including unused destinations. Keep the existing exact-type pools
and late writes. Compare [LLVM 21.1 SlotIndex](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/include/llvm/CodeGen/SlotIndexes.h#L63-L79)
which gives PHI definitions a block boundary distinct from register
writes. Compact needs no physical-register constraints or tie breaker
specific to loops.

**Checks.** The [guarded reads fixture](../crates/kagari-compiler/tests/fixtures/compact-loop-reads.kgr)
now exercises an incoming row still needed after the first read. Check
the emitted entry without a scalar move, plus head hit, linked hit and
exhaustion. Cycle, parallel overwrite, induction, shared switch, exact
windows, watch and async tests passed. Counted SDK joins, pending roots
and reference workloads passed. Fixture format and local gates passed.
CI retains the broader platform, backend and workspace suites.

**Evidence.** Same [entry protocol](#na05-entry-and-synchronous-return)
against `70a751a6d`. Strip maps.kgr to the constants, Chain, CHAIN and
map_chain. Checked Release MIR unchanged. Payload 9105 → 9060 bytes.
Both copies at word 11 disappear. Insert 32 → 31 instructions with
the same 3 reference and 5 scalar locals. The collection image keeps
238 functions and 138012 bytes. The map_chain machine code differs in
cold fault PCs, with no change to the hot load order. Four alternating
pairs, VM replace 52.08 → 49.50 µs (0.950, range 0.930–0.957), full
0.967 and clustered 0.971. JIT ratios 1.000, 1.002 and 1.005.
Four Vec micro inputs changed KBC, execution ratios 0.998–1.006 across
VM and JIT. All eight native images total 422036 bytes on both sides,
preparation 250.31 / 252.33 ms. Against `9b4e5a6b2` directly, replace
JIT/VM 1.056/1.016, full 1.022/1.028, clustered 1.018/0.994.
Keep the residuals open, especially the native first-hit loads.

### NA05 ordinary exits and native load placement

**Decision.** From scratch distinguish permission to move a load from
work done on a successful path. In the [hand Chain control](#na05-projected-edges-and-expansion-work)
the branch at 0x60 skips both links loads at 0x64 and 0x68. Kagari
moved them before the comparison because every backedge needs links.
That is insufficient on a head hit. Compare
[LLVM 21.1 MustExecute](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Analysis/MustExecute.cpp#L219-L241)
which checks whether control can leave before reaching an instruction
on the first iteration. Here the receiver is independently safe.
For profitability, include all backedge sources and non-cold exits
in a common dominator during loop effect analysis. An edge may leave
several loops. A later load must dominate this point as well as meet
the existing representation, address, alias and collection rules.
Cold successors never prove safety. Keep entry evaluation guarded.

**Measurement.** Same [four-pair protocol](#na05-block-arguments-before-first-results)
against `b3b0963c8`. All 157 collection projections matched. At
0x6a4 the new hit branches to 0x6e0 past the two loads at 0x6a8 and
0x6b0. A collision can now reread links. map_chain 4424 → 4344 bytes,
image 138012 → 137928 bytes. The keys length still has a zero extension
at 0x68c for the full-width check.

| JIT | Median µs | Paired ratio and range |
| --- | ---: | ---: |
| replace | 1.958 / 1.875 | 0.958 (0.957–1.000) |
| full | 9.625 / 9.458 | 0.985 (0.978–0.987) |
| clustered | 16.125 / 15.271 | 0.987 (0.908–0.990) |
| full map_std | 223.35 / 224.48 | 1.006 (0.997–1.031) |
| reserved vec_std | 5.333 / 5.438 | 1.024 (0.947–1.048) |

Against `9b4e5a6b2`, map_chain replace, full and clustered JIT/VM
ratios were 1.011/1.041, 1.000/1.026 and 0.997/1.001. The VM cost
remains open. Eight identical micro inputs, JIT ratios 0.999–1.001,
native preparation 251.19 / 251.23 ms, 422036 → 422152 bytes.
vec_iter remains near 66 µs. No general win for deep probes claimed.

**Checks.** The same tagged receiver graph now tests an ordinary
bypass as well as a cold exit with and without alias writes. Focused
placement, range and origin tests passed. Counted and cancellation
SDK cases passed for actual native paths, field stability, writes,
variant checks, captured cells, bounds, roots and loop exits. Local
gates passed. CI retains broader suites and other targets.

### NA05 projection policy and proof lifetime

**Decision.** From scratch, use one image projection for offline and live
code. A call policy controls substitution. It has no bearing on the cost
or effects of a scalar hash. Both producers now select the scalar leaf
when polling is off and the checked adapter when polling is on.
[Offline preparation](../crates/kagari/src/program/aot.rs) consumes the
same verified image traversal as live preparation. Only live substitution
may rely on the selected callee. KBC is unchanged.

**Evidence.** [The budget case](../crates/kagari/tests/compact_jit/fields.rs)
generates 129 pairs of a checked increment and a field store. Project the
same product twice, compare all 258 ordinary targets and word PCs against
decoded calls and check that some eligible calls survive substitution.
Both projections retain the range and selected payload proofs after
the calls and reject the same unguarded access. Observed execution entered
259 native bodies with no interpreter entries. Unobserved execution entered
one after graph expansion, or 131 with polling. Both returned 140 and 2
on the two arms and trapped at the original unchecked-by-range PC for 4.

**Validation.** The existing source-free admission negative failed before
this change because scalar hashing already projected successfully.
Use a verified Display operation requiring an unsupported formatter.
Including that closure fails with Unsupported at function 1 and omitting
it succeeds. Focused bundle and scalar projection tests passed with and
without polling, as did guard, Cranelift ABI, runtime AOT admission,
fallback and successor cases, required JIT rejection and the budget case
with plain JIT, entry counts and cancellation. Local aot-build check,
structure, format, workspace Clippy and diff checks passed. No offline
Windows emission or LLVM execution is claimed. Full matrices remain CI.
This isolates call policy. It does not settle collection timings or remove
the repeated terminal store classification at VM link and projection.

### NA05 shared terminal store classification

**Superseded by P0-4.** The VM admits the setter call. The shared
inliner can expose its original store. A later trap preserves that
store, and storage denial on the physical path precedes it.

**Checks.** Compiler wire round trip with private getter, VM storage
denial, observed execution, conditional exit, committed mutation and fault
origin passed. Six SDK cases each with entry counts and cancellation
covered nested arithmetic, admission, aliasing, partial expansion misses,
rereads and the budget boundary. Structure, format, workspace Clippy and
diff checks passed. Full suites remain CI. This removes duplicate analysis
without predicting a runtime speedup. The packed return in vec_iter and
the collection regressions remain open.

### NA05 expanded variant returns

**Diagnosis.** The [scalar cursor control](#na05-scalar-replacement-after-expansion)
can send end-of-input straight to the outer loop. In vec_iter, next
already knows its tag on both returns. The expansion joined their
packed words. At 0x124 the M1 code ORed the shifted payload into 3,
then masked, branched and shifted it back before adding. Splitting
the word into tag and payload variables alone still created a join
followed by the same branch. A four-pair diagnostic measured ratios
of 1.004 for vec_iter and 1.000 for vec_each. Threading the exits alone
gave 0.918 and 0.999 but left pack and unpack adjacent in machine code.

**Decision.** From scratch keep the two continuations and the evaluated
payload. Compare [LLVM 21.1 predecessor constants](https://github.com/llvm/llvm-project/blob/llvmorg-21.1.0/llvm/lib/Transforms/Scalar/JumpThreading.cpp#L510-L528)
and [Go 1.25 component phis](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/ssa/decompose.go#L136-L149).
Kagari has the constructor and guard in the projected graph. Use the
[caller proof](../crates/kagari-codegen/src/compact/guards.rs) only when
the call result is immediately tested and branched on with empty outgoing
windows. Require exact [normal exits](../crates/kagari-codegen/src/compact/graph/inline/splice.rs)
in the selected callee. Only a complete expansion uses these facts.
The original operations up to each return still execute, including stores
and checks after construction. Each arm commits the canonical root,
retires staged arguments and supplies its own edge inputs. The test can
live beyond that branch. Only proven payload accesses may use the original
scalar. A forwarded unknown result invalidates the whole exit proof.
No layout policy, KBC change or extra native expansion budget.

**Measurement.** Same [checked Release protocol](#na05-enum-carriers-and-cursor-control)
on M1 Max, Rust 1.100.0, Cranelift 0.137.1, default build parallelism,
one execution thread, polling off. Four alternating pairs against
`120e7f2f3`, identical precompiled inputs. At 0x110 the loaded w8 now
feeds checked addition at 0x11c with the checked index step in between.
vec_iter 848 → 812 bytes, vec_each 1104 → 1072. Micro sums for preparation
339.88 / 340.27 ms, code 588888 / 588260 bytes.

| JIT | Median µs | Paired ratio and range |
| --- | ---: | ---: |
| vec_iter | 66.85 / 52.75 | 0.789 (0.750–0.834) |
| vec_each | 118.50 / 118.65 | 1.004 (0.965–1.021) |
| vec_get | 59.25 / 58.96 | 0.997 (0.992–1.028) |
| vec_index | 47.38 / 47.58 | 1.008 (1.000–1.025) |
| option_chain | 70.33 / 70.15 | 0.999 (0.995–1.002) |
| result_chain | 70.29 / 70.35 | 1.000 (0.997–1.009) |
| buffer_read | 31.56 / 31.48 | 0.996 (0.990–1.007) |
| array_index | 24.29 / 23.65 | 0.974 (0.900–1.070) |

Repeat the [diagnostic placement sweep](#na05-closure-arguments-in-complete-expansions)
with identical 812 bytes and checksums. Four shuffled passes at each
of 16 offsets gave medians of 53.38–54.73 µs except at offsets 20
and 24 modulo 64 (66.71 and 67.21). Placement sensitivity persists.
In vec_each the closure and cell loads at 0x1b8 and 0x1bc remain.

**Collection controls.** Four pairs against `c25131af7`. All 157
projections matched. Image 137928 → 137840 bytes, map_chain 4344 →
4356 bytes with two packed joins gone. JIT ratios for replace, full
and clustered were 1.033 (0.978–1.045), 0.969 (0.965–1.026) and
0.973 (0.926–0.987). VM ratios 1.017, 1.006 and 0.998. Against
`9b4e5a6b2`, VM replace and full remain slower at 1.045 and 1.027.
Full map_std JIT/VM 0.999/1.010 and reserved vec_std 0.996/0.999
against `c25131af7`. No collection finish claim.

**Checks.** [Variant tests](../crates/kagari/tests/compact_jit/variants.rs)
share the existing SDK binary. Both projections preserve the checked
branch, two exact exits and the opaque negative. Observation enters two
bodies. Expansion preserves signed and unsigned limits, a committed write
before division by zero and the callee PC. Focused guard, ABI return and
carrier cases and ten SDK cases each in plain, counted and cancellation
builds passed. Split the oversized reference tests by contract and reran
the moved cases in all three configurations. Fixture formatting and local
gates passed. Full backend and platform matrices remain CI.

### NA05 environment binding in complete expansions

**Diagnosis.** In vec_each an exact generated add closure is passed to
for_each. Selection kept its target but lost the outer receiver. After
[threading next](#na05-expanded-variant-returns), every callback still
loaded the cell address from the closure, then the current sum from the
cell, before writing the checked result back.

**Control.** Repeat the [hand closure protocol](#na05-closure-arguments-in-complete-expansions)
with scalar cursor and direct exits. Cross loading the cell address once
or on every callback with reloading the sum or carrying it on the backedge.
Keep the store after each successful checked add in all four cases.
Verify 225,000, an untouched cursor arena, empty input, Guard and capacity
failure, and the last committed i32::MAX on overflow. M1 Max, Rust 1.100.0,
Cranelift 0.137.1 SpeedAndSize. Single thread, prebuilt code, two warmups
then eight alternating batches of 128. The control excludes managed
allocation, publication and full diagnostics.

| Cell address / sum | Median µs (range) | Bytes |
| --- | ---: | ---: |
| Reload / reload | 117.32 (117.03–117.82) | 208 |
| Bound / reload | 60.28 (60.21–60.50) | 204 |
| Reload / carried | 60.22 (60.05–60.44) | 204 |
| Bound / carried | 58.42 (58.19–58.48) | 200 |

**Decision.** From scratch pass immutable closure inputs as arguments.
[Go 1.25](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/walk/closure.go#L14-L72)
passes a captured mutable variable by address on direct literal calls.
Here an installed closure has its own identity and retained environment.
Keep allocation and Host checks. Carry the outer SSA receiver through
[argument binding](../crates/kagari-codegen/src/compact/graph/inline/splice.rs).
Read the selected prefixes once on entry to the complete expansion.
It cannot collect or reenter. This can read a prefix on an empty
iteration, but never advances a cell read or a write. No heap address
lives in the plan. Reevaluate each receiver on every outer invocation.
In vec_each the address load is now at 0x16c before the 0x174 loop.
Leave the mutable sum shared through its cell.

**Evidence.** Same [Release paired protocol](#na05-expanded-variant-returns)
against `c12bbf6a5`, identical eight inputs. vec_each 117.08 / 60.17 µs,
ratio 0.513 (0.495–0.538), still 1072 bytes. vec_iter 51.54 / 51.42 µs,
0.998 (0.939–1.011). Stateless, read and mutable closures, multi-reference
call, vec_index and vec_get ratios 0.985–1.000. Preparation 225.17 /
224.41 ms, both images summed to 393608 bytes. All collection projections
and optimized IR matched. map_chain replace, full and clustered JIT ratios
1.000, 0.998 and 1.024 (clustered range 0.997–1.076), VM 1.004, 1.004
and 1.000. Reserved vec_std and full map_std JIT ratios 1.000 and 1.006.
Keep the longer-term VM and placement regressions open.

**Checks.** [Two forwarding layers](../crates/kagari/tests/compact_jit/reference_calls.rs)
now exercise one freshly captured snapshot per trip and two invocations
sharing the same mutable cell. Observed execution entered eleven bodies,
ordinary expansion one, polling eleven. The retained and collecting
cases, alternate layouts, failures and alias writes passed in ordinary,
counted and cancellation JIT. Focused backend tests, fixture formatting
and local gates passed. Broader platform coverage remains CI.

### NA05 selected frame layout and retained baseline

**Decision.** From scratch keep the argument positions in the caller
and the frame layout in the selected body. Changing a helper's locals
or outgoing area need not change its signature. Copying both into every
direct call would make rebinding that edge insufficient. As with the
[entry adapter](#na05-entry-and-synchronous-return), selection precedes
physical admission. Kagari must additionally reserve the child's full
Scratch span but deduct only the displacement through its locals from
descendant credit. Bytecode verification already bounds each complete
bank. The Cranelift plan computes both amounts only for surviving framed
calls. An unrepresentable demand still takes the original call. Expansions
and root initialization use the selected body's actual root window.

**Baseline at 595e55b25.** M1 Max, Rust 1.100.0, locked workspace
Release, default parallelism and benchmark features, cancellation off.
Run the kagari-bench examples `embedding_jit --reload` and
`raw_cranelift speed_and_size --reload` in four fresh processes each,
alternating `--reverse`. Take medians within each process after warmup,
excluding preparation, then across processes. For 5,000 checked calls
with the same final addition, retained and fresh closures took 8051 and
2588 ns, paired ratio 3.11 (3.02–3.11), above 1.20. Entry alone cost
268 and 149 ns. The hand inline, direct and indirect loops took 3828,
6219 and 6228 ns. These diagnose call costs, not an identical entry ABI.
Separate `jit-dump` builds with `--check` show the retained loop testing
bindings and credit and loading the slot before each indirect call.
The hand indirect loop uses an already selected address. Fresh code
expands the helper. The retained path does not interpret each iteration.
Keep the general route and address lost expansion at binding time.
This layout change alone makes no speed claim.

Nine bytecode projection and fifteen private call, origin and substitution
tests passed, plus five cancellation-enabled backend cases and five SDK
entry-count cases including a retained closure trapping in a current
helper. Wide roots and the 32770-word scalar span remain covered.
Structure, formatting, workspace all-target Clippy and diff checks passed.
Full suites and platform matrices remain in CI.

### NA05 hot retained loop binding

**Reuse before rebinding.** An exact retained body can use its
[installed expansion](native-runtime-workloads-plan.md#na05--integration-across-publication)
when the frozen dependency index still authorizes it and the backend
certifies an ordinary expansion without receiver inputs or private
child transfers. Suppress redundant worker requests at the sampling
threshold while this remains true. The frame keeps its original lease
with zero credit and no active binding tables. This
does not authorize selecting a replacement caller or stale callee.

**Decision.** Otherwise specialize the exact retained caller on actual
execution demand. Reuse the ordinary compilation planner and bounded
worker. Compiling all old bodies on every update or recognizing an
unchanged fresh closure would couple the wrong lifetimes. OpenJDK 25
[CompileTask](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/compiler/compileTask.cpp#L91-L158)
queues a weak holder and strengthens it when selecting a live method.
Kagari needs both the old caller and a particular adopted dependency
set. Keep the original loop input on its code lease, record ordinary
slots once, bind only live predecessors and keep weak references while
waiting. Copy a bounded compilation unit on the worker. Store batches
on the adopting ProgramImage, so retaining a closure from that image
cannot pin the previous generations' specialized code. Reuse the loop
sample count and freeze worker visibility at activation.

For a closure returning `sum + 10`, replacing `helper(i)` with `i + 2`
changes the ordinary edge only. The compiler receives an appended private
caller and the selected dependencies at their adopted indices. Captures
remain runtime inputs. The original frame still supplies roots, literals,
the call PC and the final addition. Clear any old cross-call field reuse.
[Rebind hot ordinary and retained loops](native-runtime-workloads-plan.md#na05--recover-expansions-after-dependency-replacement)
through the same bounded worker. Slot demand may keep an independent
inline input even without an unframed export. Require either independent
unframed leaves or the final caller's proof that no private transfer
survives. A helper that writes a static uses ordinary dispatch. A trap
inside the new helper names the adopted body. Never publish a pending
child from the mixed unit. A declined expansion can retry on a later
installation or after publication of new native code in the same one.

For [nested active calls](native-runtime-workloads-plan.md#na05--restore-active-call-graphs-after-a-dependency-edit),
the ordinary worker can rebuild missing entries together with private
copies of installed definitions from the same group. Publish only the
missing entries. Validate the borrowed definitions against the active
snapshot and record dependencies through the copies using their actual
machine-code assumptions. A private copy lives with its batch and grants
no new permission to an exact frame or a saved closure.

**Evidence.** Repeat the [baseline](#na05-selected-frame-layout-and-retained-baseline)
protocol with the same toolchain, default GC, one driver and the optional
worker. With fresh processes and installations, calibrate to 10 ms, warm
three batches and measure eleven. Update preparation took 10.95 ms
(10.71–11.62), first retained use 11.75 µs (11.67–14.21). Warm retained
and fresh loops took 2699 and 2632 ns, paired ratio **1.027**
(1.010–1.042). Public entries cost 283 and 150 ns, still 1.90× paired.
Current loops after one, repeated and unrelated updates took 2580,
2581 and 2580 ns. These are handler measurements only.

The separate `jit-dump` reload check waited 2.66 ms from cold sampling
to a first expanded result, including concurrent calls, dump I/O and
scheduling. It is not compiler CPU time. Physical entries fell from
5002 to two. The 104-byte ARM64 entry has no call. Its six-instruction
loop adds two, accumulates, checks overflow, advances, compares and
branches. The general route remains available before selection.

Four worker and stack tests, seven SDK entry-count cases and three SDK
cancellation cases passed. A controlled Cranelift publication checks the
old capture, changed addition, new fault owner and a later stateful
replacement. Both reload checks, fixture formatting, structure,
formatting, workspace all-target Clippy and diff checks passed. Full
platform checks remain in CI.

**Limits.** This historical run used eager JIT, synchronous generated
closure loops and cancellation off. [P0-5](#p0-exit-controls) checks both
cancellation modes. Bodies with installed substitutions still need a canonical input.
Tiered initial installations and offline AOT retain their general routes.
Measure the cost of retaining eligible loop inputs, worker memory and
code release under many actors and generations before NA07 acceptance.
A compiled batch lives through its adopting image even when the old
closure dies earlier. The short public entry remains an open cost.

### NA05 scalar bank lifetime

**Decision.** From scratch distinguish initialized storage from the
current frame's visible scalar prefix. The [verifier](../crates/kagari-bytecode/src/verify/flow.rs)
checks reads and debugger watches on all predecessors. Scalar words
cannot keep an object alive. Initialize the allocation on cold growth
and change the visible end on handoff, including return, reentry and
resume. Keep actor access to the active slice and give generated code
only its admitted stage. Pending native publication still moves overlapping
inputs before clearing every gap. Test it with nonzero discarded storage.
OpenJDK 25 walks interpreter roots with a
[method and BCI specific mask](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/runtime/frame.cpp#L868-L916).
Kagari's separate reference bank still requires initialization and
retirement for collection. Do not extend scalar reuse to reference words.

**Evidence.** The [hand Chain control](#na05-ordinary-exits-and-native-load-placement)
and generated loop have no corresponding scalar handoff. In the VM,
direct admission already checked capacity. ARM64 interpret still
tested growth, stored a zero and updated length for each extra scalar.
A combined spare-capacity fill removed the tests but introduced external
zeroing calls. Four pairs gave 1.072× full map_chain and 1.040× replace.
Discarded. The scalar bank now exposes the admitted end once, removes
two scalar grow sites from interpret and removes unsafe length mutation
from native publication. The descriptor costs one word per Scratch.

M1 Max, Rust 1.100.0, default parallelism, locked workspace Release
script_collections, checked arithmetic, normal GC, cancellation off,
one driver, four fresh alternating collections pairs against 875961e73.
Warm VM map_chain replace 49.79 → 48.42 µs, ratio 0.972
(0.968–0.994), full 0.999, clustered 0.997, hit **1.021**
(1.020–1.029). JIT ratios 1.000, 0.993, 0.990 and 1.009.
VM full map_std 0.991, replace 0.982, reserved vec_std 0.990.
Against 9b4e5a6b2 the VM replace, full and hit ratios are still
1.019, 1.028 and 1.041. No general speedup claim.

**Isolation.** With one Release interpreter compare the standalone
[Chain reproducer](#na05-block-arguments-before-first-results) before
guarded placement and after block-argument allocation. Add a third
control by appending one unused array root to insert and get in the
original, reproject update evidence and reverify all three. Six fresh
processes, rotate three loaded actors each batch, alternate direction,
three warmups and thirteen batches of 64, step 17. Against the original,
padding alone costs 1.008× replace and 1.004× full. The newer product
takes 0.998× and 1.002×. The extra root does not explain the cumulative
VM regression. Compare the dispatch and argument handoff on the same
input before changing placement again.

**Checks.** Twenty-one focused Runtime cases covered reservation failure,
GC, direct publication, cancellation, reentry, watches and parked
continuations. Two verifier cases checked definite assignment and fused
branches. Four entry-count and three cancellation SDK scenarios passed,
as did structure, formatting, workspace all-target Clippy and diff checks.
Exhaustive backend, workspace and platform runs remain CI scope.

### NA05 active call admission

**Decision.** From scratch use the same admission lifetime for active VM
calls and pending JIT frames. A frame using existing storage needs two
representable bank ends, room in both banks and enough spare frames.
No lease is added. [Entry](../crates/kagari-runtime/src/vm.rs) and
[resume](../crates/kagari-runtime/src/vm/parking.rs) charge every capacity
against the execution's fixed limit. [Scratch](../crates/kagari-runtime/src/vm/scratch.rs)
charges actual replacement capacities before installing them, including
guard growth. A partially failed reservation cannot spend more. Recheck
the full commitment on a new loan or reservation, including reentry and
changes to limits. There is no second cached byte count. Go 1.25.0
[checks a stack guard](https://github.com/golang/go/blob/go1.25.0/src/runtime/stack.go#L17-L47)
on calls and [bounds the new allocation on growth](https://github.com/golang/go/blob/go1.25.0/src/runtime/stack.go#L1069-L1102).
Kagari has five separate allocations and fallible growth. The native
thread stack has its own checks.

**Evidence.** Use the [Chain control](#na05-scalar-bank-lifetime) and
the same checked KBC per pair, fresh actor per mode. Comparing 12e9ffa5e
with an archived Release build of 9b4e5a6b2 on the earlier KBC gave
1.022× hit and 1.006× full. The later KBC on the older executable had
two timing populations for hit, so do not attribute the original
regression to admission alone. The hand and generated native loops
do not require this VM accounting. On ARM64 every surviving VM direct
call still scaled and added five allocations with overflow exits,
including retained lease and cleanup guard storage. That sequence is
gone, with both bank bounds and frame capacity checks visible. No
change to KBC, generated native code or frame layout.

Same machine, features and profile as the scalar bank measurement.
Against 12e9ffa5e, six alternating pairs with one VM driver and the
same stripped KBC, replace/hit/miss/full ratios 0.995/0.965/0.981/0.967
on the earlier input and 0.987/0.966/0.979/0.975 on the later one.
Four script_collections pairs, VM map_chain hit 75.48 → 73.15 µs,
full 256.29 → 248.00 µs, replace 48.40 → 47.52 µs. JIT ratios 1.000,
0.991 and 1.000, clustered 1.031 (0.978–1.101). Six pairs against
9b4e5a6b2, VM chain hit 1.005, full 0.994, replace 0.992 and clustered
0.979. VM full map_std 0.978. Still open against that baseline are VM
map_expanded hit 1.060, full 1.044 and reserved vec_array 1.062. The
3676 bytes of the ARM64 batch interpreter match exactly. Isolate
vec_array from the benchmark as the sole function with n=1000 and
checked Release. Its two stripped KBCs are byte-identical. Ten alternating
pairs running the same file with thirteen warm batches of 256 calls
after three warmups give 19.66 → 21.23 µs, 1.075× (1.058–1.088).
Compare executed operands and placement before changing selection.

Four fresh alternating embedding_jit --reload processes under the same
conditions as [retained loop binding](#na05-hot-retained-loop-binding)
gave 2736/2590 ns retained/fresh loop (1.056×, 1.039–1.073).
Short entry still misses at 281/146 ns (1.923×, 1.870–1.963).
A separate counted check recorded two entries on both old routes.

**Checks.** Twenty-five focused Runtime cases include tight budgets,
partial growth failure, exact frame capacity, independent bank overflow,
additional guards, closures, interfaces, reentry and parked calls.
Eight counted JIT and three cancellation SDK scenarios passed, including
pending root publication, guard cleanup, recursion and retained calls.
Structure, formatting, workspace all-target Clippy and diff checks passed.
Full workspace and other platform tests remain CI scope.

### NA05 arithmetic in the interpreter segment

**Diagnosis.** The [same bytes](#na05-active-call-admission) cover
only part of vec_array. In checked Release each of 1000 iterations
of the first loop leaves ARM64 at RemI32Imm. Each iteration of the
second leaves at MulI32Imm. Those 2000 trips through the changing Rust
dispatcher are separate from allocation, observation and actual faults.
Use two independent controls, replacing i % 97 with i + 97 and the
product by 3 with addition of 3, checking each sum. Six pairs of
the standalone driver against 9b4e5a6b2 gave 0.996× with both additions,
1.068× with just remainder, 1.037× with just multiplication and
1.083× with both original operations. This localizes sensitivity to
the transfers without assigning a microarchitectural cause.

The [hand vector](../benchmarks/examples/raw_cranelift/kernels.rs)
uses preallocated storage. At None with --collections --latch
--overflow-checks=on, it and the generated vec_array (wire 154)
use urem and smul_overflow, lowered to udiv/msub and smull with
a sign extension comparison. Neither leaves native code per operation.
Hand SpeedAndSize uses reciprocal multiplication. The 196 vs 472
bytes at None include separate Kagari allocation, diagnostics and
remaining array guards. Investigate the converted induction and extent
at their shared proof owner.

**Decision.** From scratch complete the existing segment's dedicated
i32 arithmetic family. OpenJDK 25 [AArch64 templates](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp#L1260-L1321)
perform arithmetic inside interpreter dispatch. Kagari has typed banks
and different overflow semantics. Test a full signed product or quotient
before committing. Leave the original PC and inputs on any exception
for Rust to apply the body's policy. Keep the full signed remainder
divisor, including zero and MIN % -1 errors in both policies. No
workload recognition, new dispatch key, KBC change or new poll.
The macOS ARM64 segment grew from 3676 to 3848 bytes.

**Checks.** A verified overlapping product used to stop at word 1.
It now commits the negative remainder and two products, stopping with
the correct destination at the overflowing square at word 5. Seven
focused arm64, control and numeric cases passed each with cancellation
off and on. Structure, formatting, workspace all-target Clippy and diff
checks passed. Other platforms and full suites remain CI scope.

**Measurement.** Same M1 Max, Rust 1.100.0, default parallelism,
normal GC, cancellation off, locked Release and warm sampling as
[active admission](#na05-active-call-admission). Against d9b1c0134 the
four standalone controls took 0.992/0.849/0.884/0.775× respectively.
That diagnostic overlapped a cancellation test build. Six alternating
script_collections pairs gave VM vec_array 21.21 → 16.46 µs, ratio
0.782 (0.759–0.811), map_expanded full 105.71 → 83.75 µs, 0.794
(0.765–0.816), map_chain full 0.948, map_std full 0.994 and vec_std
reserved 0.986. JIT ratios 1.000/1.000/1.002/1.003/1.015.
Against 9b4e5a6b2 the same five VM controls took
0.836/0.830/0.942/0.971/0.958×. No claim for other CPUs or producers.

### NA05 counted indices and converted extents

**Decision.** From scratch keep relational bounds in the shared
[SSA guards](../crates/kagari-codegen/src/compact/guards.rs). For
`[0; n as u64]` and `a[i as u64]`, an interval on either operand alone
loses their relationship. The existing BindArrayLength names the exact
constructor and count. Index definitions, counts, constants and tests
now share one sparse table. Carry 0 ≤ i < n through the initial copy
and simultaneous join. Demand agreement on every edge, including the
latch feeding precisely the parameter it advances. Drop the proof on
replacement of the compared limit. Only the same two widened operands
can consume it. Never reuse an array base across collection.

Go 1.25.0 [loopbce](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/ssa/loopbce.go#L147-L223)
relates a parameter to its update and tests progress and overflow.
Kagari has an explicit less-than latch. On its successful edge a
positive checked step preserved nonnegativity. Under wrapping, a unit
step fits because i < n ≤ MAX. The step and its original failure and
poll remain. A negative initial value, unrelated recurrence, descending
step, possible wrap or independent array length retains the access check.
No target-specific recognition or extra information in KBC.

**Evidence.** Same M1 Max, Rust 1.100.0, locked workspace Release,
default parallelism, checked script_collections and sampling as
[the arithmetic control](#na05-arithmetic-in-the-interpreter-segment).
Against 363ce1a1b, six alternating fresh pairs with warm kernels,
JIT vec_array reserved 2334 → 2041 ns, paired ratio 0.875 (0.842–0.893),
vec_expanded 1.000, vec_std 0.954 (0.939–1.048), map_std full 1.001,
map_chain full 1.005, map_expanded replace 1.023 (1.000–1.046).
Unchanged Compact projection throughout the collections image.
Only wire 154 changed optimized IR. All four extra bounds branches
identified against hand CLIF disappeared. ARM64 472 → 364 bytes,
total 137836 → 137728. Allocation, arithmetic traps and managed return
remain. No build-time or overall performance claim.

**Checks.** The focused SSA test failed at the first positive before
implementation. Four guard and three Cranelift range cases passed.
A separate stripped Release control allocated an array of twos and
summed it with an i32 index. With checked and wrapping products the
VM and actual JIT returned 0, 2 and 128 for 0, 1 and 64 trips. Length
3 with two trips returned 4. Length 2 with three trips and a negative
start both failed at ArrayGetScalar word 10, IndexOutOfBounds. Reuse
returned 16. Seven native entries vs zero per product. Five counted
JIT and three cancellation SDK cases, structure, formatting, workspace
all-target Clippy and diff checks passed. Full suites, other targets
and LLVM execution remain open.

### NA06 local roots across mixed direct calls

**Decision.** From scratch, derive the suspended caller's local references
from verified operations. The choice of callee engine does not determine
which caller slots remain live. Keep the physical handoff and correction
of dead slots in Runtime. A prepared interpreter body can share the
same immutable map as the projection or loaded entry. Missing native
code no longer forces every caller local to survive a direct call.
[Verification](../crates/kagari-bytecode/src/verify/roots.rs) uses the
sealed flow without SSA or source. Native placement alone asks for
per-slot usage counts.

[Go 1.24.0](https://github.com/golang/go/blob/go1.24.0/src/runtime/mgcmark.go#L934-L990)
scans local and argument bitmaps separately at collection. [HotSpot
21u](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/runtime/frame.cpp#L823-L887)
uses the interpreted frame's own method and bytecode position, accounting
for who holds call arguments. Its reference type maps do not prove a
Kagari local dead. Our collector accepts an initialized slice. Clear dead
slots in the local prefix only after the admitted child owns its inputs.
A debug observer can inspect additional values. Keep its locals intact.
See [call ownership](architecture/runtime/calls.md#same-image-machine-calls).

**Reproduction.** Build the stripped [SDK fixture](../crates/kagari/tests/fixtures/aot/root.kgr)
at OptLevel None. With 14 KiB, pressure(2048) must fail at consume's
array repeat, word 2. Keep the same actor and retry with 1024. Three
4 KiB payloads and their headers fit, four do not. The caller must
keep one array, transfer another and retire expired. A later allocation
tests the returned root. Before this change the interpreted caller kept
expired through the child and the retry failed. A native caller returned
42 with either callee. The physical quota stays unchanged.

Run the aot-build SDK tests including static_llvm_package with the
pinned tools. Windows CI checks actual full and sparse DLL counts.
For a local diagnostic on M1 Max, retarget only this fixed module to
arm64 with clang 22.1.8 -O2 -fstack-usage, inspect the linked symbols,
and attach the verified maps and host frame bounds to the same KBC.
All six entries used static 32–64 byte frames and no private edges.
Exercise all entries and omit each of pressure and consume independently
before emission. All three routes and the interpreter now fail at the
correct word and recover with 42. This diagnostic establishes neither
Windows execution nor a new deployment target.

**Scope.** This step covers committed synchronous interpreter CallDirect
frames on both preallocated and growing paths. Inline results have no
suspension. Extend the ownership rule to other physical transfers, check
hot call and link costs and keep async watch and park masks independent.
Local SDK, projected loop and staging, JIT handoff, Runtime collection,
park and watch, loader-only build, scoped graphs and local gates passed.
Windows execution and broader CI coverage remain open.

### NA06 resolve frame liveness when collecting

**Diagnosis.** For a checked loop calling `step(p) { p.hp += 1; }`,
keep N other freshly constructed players outside the loop and add their
zero hp fields to the result afterwards. N = 0, 8, 64, 256 leaves 1, 1,
21, 213 physical local reference slots after Release optimization.
At N = 64 the JIT's before and after CLIF and emitted bytes for run
agree across 7627c3d45, dc00ba8bb and this change. Compare the recurrent
body with hand Cranelift 0.137.1 SpeedAndSize taking a player pointer
and i32 count, skipping nonpositive trips, loading the word at +8,
adding one with overflow, sign extending and storing before advancing
the bounded counter. Both have one field read and write, an overflow
exit and a backedge. Kagari reloads the player from its home and uses
a compare against MAX-1 for overflow. The control takes the pointer
directly and uses adds and a flag test. Neither walks roots. The
interpreter in dc00ba8bb called clear_dead on every admission, with
a variable shift and bit test for every slot even without collection.

**Decision.** From scratch use the frame and code lease for all engines.
Follow the collection-time lookup in the [Go and HotSpot comparison](#na06-local-roots-across-mixed-direct-calls).
[Publish](../crates/kagari-runtime/src/vm/roots.rs) an operation and phase
in the existing 24 bytes. The VM, JIT and LLVM can share the verified
map for a synchronous body. Remove the direct-op search, per-invocation
image for root lookup and eager clearing of private chains in spare
capacity. Complete transfer before any collection. Resolve pending
masks when tracing becomes necessary. The collector still accepts a
fully initialized slice. Consume the input mask before a fused concat
creates its intermediate array, since the first collection can occur
after creation. See [call ownership](architecture/runtime/calls.md#same-image-machine-calls).
A simulated native chain formerly ran without any map and expected two
dead replacements to survive. Give the middle frame a continuation
use and require the identical outer value to disappear while the
innermost argument and guard survive.

**Measurement.** Apple M1 Max, Rust 1.100.0, locked Release kagari-bench
dependencies with kagari-codegen-cranelift/jit-dump, default build
parallelism, automatic cancellation off, normal GC. Load identical
checked Release KBC in core_engine with and without with_jit. Ten
sequential process triples reversing order, warm filesystem, fresh
engine and actor, verify and link once. Assert zero and one trip then
4096 trips per call. Median of nine batches of eight after three warmup
batches, then median by process. Numbers include construction and
final summation amortized per step.

| N | VM ns 7627c3d45 | VM ns dc00ba8bb | VM ns here | VM link µs in the same order |
| --- | ---: | ---: | ---: | --- |
| 0 | 28.91 | 31.88 | 28.82 | 75 / 84 / 79 |
| 8 | 28.77 | 32.14 | 28.70 | 74 / 81 / 82 |
| 64 | 29.17 | 54.88 | 28.99 | 86 / 98 / 91 |
| 256 | 30.27 | 196.36 | 30.26 | 180 / 210 / 200 |

At N = 256, paired VM ratios 0.154 (0.153–0.159) vs eager and
1.001 (0.988–1.009) vs pre-fix. Decode and verify 1.207 / 1.202 /
1.201 ms, peak RSS 14.63 / 14.82 / 14.84 MB. VM preparation still
pays for the map. JIT N = 0 and 64 held at 1.57 and 2.47 ns across
all three, current link including compilation 1.03 and 4.97 ms.
This isolates calls without managed allocation in the loop. Collection
cost and preparation at scale need separate evidence.

**Checks.** Sixteen focused Runtime cases including root windows,
reentry, both interpolation forms and parked watches, twelve compact
JIT cases with stdlib including collection, retention and Host,
four SDK AOT cases, the [local full and sparse arm64 diagnostic](#na06-local-roots-across-mixed-direct-calls),
loader-only check, scoped dependency graphs, structure, formatting,
workspace all-target Clippy and diff checks passed. Actual Windows
execution, other targets and full suites remain CI scope.

### Shared fixed arrays and Storage (2026-12-16)

The [array contract](spec/value-semantics.md#repeat-arrays-and-bulk-replacement)
separates one evaluated value from one call per index. Java 17
[Arrays.fill and setAll](https://docs.oracle.com/en/java/javase/17/docs/api/java.base/java/util/Arrays.html)
illustrate the distinction. Rust 1.100
[array::from_fn](https://doc.rust-lang.org/std/array/fn.from_fn.html) visits
ascending indices and skips the empty case. Kagari accepts a runtime `u64`
count and owns a shared GC object. Its [runtime](architecture/runtime.md#arrays-buffers-and-guards)
roots a private result through callback reentry. Each callback still incurs a
synchronous call. The implementation uses no intermediate collection.

Repetition keeps Compact's typed scalar and reference operations and exact
operand verification. The compiler and verifier no longer require recursive
proof of immutable identity. Host storage checks remain mandatory. Sealed
Core declarations and the existing Native import path cover `from_fn`, `fill`,
`copy`, `copy_from` and `copy_within`, with refreshed Core and Std images.
The wire schema is unchanged. Cranelift can ask Runtime to initialize a
small reference repeat without collection. The ordinary effect still owns
Host admission, large allocations, pressure and faults on misses. LLVM keeps
the general effect. No additional portable representation is needed.

The [Storage](../benchmarks/suites/awfy/micro/storage.kgr) leaf now repeats
`Tree::Empty` using one RNG draw. The old ten-arm literal version kept its
fixed allocations on the fast path. A first dynamic implementation entered
the general effect for 4,096,000 leaves per 1,000 trees and took 546.82 ms
in each JIT run. An attached-page leaf reduced this to 127.69 and 129.38 ms.
Allowing Rust to inline the shared layout and initialization for the known
reference kind gave the final measurements below.

| Checked Storage, ms per 1,000 trees | Ten arms | Dynamic repeat |
| --- | ---: | ---: |
| Cranelift JIT, full-native | 124.79 / 126.36 | 112.07 / 112.06 |
| Interpreter | 893.40 / 890.50 | 806.68 / 806.18 |
| Standalone KBC bytes | 3,223 | 2,843 |

Local arm64 M1 Max, 32 GiB, macOS 26.6.2, rustc 1.100.0, Cranelift 0.137.1,
Cargo release with default parallelism, source + jit + stdlib, cancellation
off and default GC. Combine `som/random.kgr` and the Storage source with
`fn main() -> i32 { run(1000) }` under the same filename, using the version
at `5b6a5236d` for the ten arms. Prebuild with `kg build --release --overflow-checks on`.
Run `kagari-bench awfy jit full 6 11 0 true storage 0 FILE.kbc` and the
`vm full 2 5` counterpart. Each pair reports warmed sample medians, alternating
old/new then new/old in fresh serial processes with frame observation outside
timing. The measurement excludes compilation. It covers this workload only.
The [window probe](../benchmarks/tools/storage_windows.py) reconstructs literal
arms separately to preserve the cold argument-window experiment.

Local checks passed for semantic inference, Compact repeat emission and
malformed operands, heap reservation and GC, Host rejection, Core-only
source-free execution, and VM/JIT staged arguments, callback failure and
overlapping moves. The bulk fixture also passed with cancellation enabled.
Both 17-slot window probes (cold references and rare scalars) ran full-native.
The initial image build lacked the new Native selectors. Registering the
adapters and regenerating Core then Std resolved it and image verification
passed. Structure, formatting, workspace Clippy and diff checks passed.
The full CI matrix, LLVM execution and other AWFY cases were outside this
focused check. No speedup was measured for per-element callbacks.

#### Deferred review of shared small allocations

Revisit if profiles show material cost in allocation callbacks or class
selection. This review does not block NA05 or NA06. The Storage comparison
above changed the source as well as the allocation path, so it cannot predict
the benefit of removing the remaining callback.

Objects, arrays and Buffer already draw from the same actor heap.
[Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
can consume a linked bitmap directly for eligible fixed layouts. Dynamic
reference repeats and Buffer creation use [Runtime helpers](../crates/kagari-runtime/src/heap/arrays.rs).
[LLVM](../crates/kagari-codegen-llvm/src/function.rs) still routes constructors
and repeats through ordinary effects.

1. Evaluate extending the existing allocation description to cover a checked
   runtime count, element width and initialization policy. Preserve the
   distinction between a complete fixed array and vacant Buffer slots.
2. Let each backend lower the same reservation rules using target-linked
   layout data. Keep process-local offsets out of portable artifacts.
   Check Host eligibility, quota and GC pressure before committing. Fully
   initialize and publish before any safepoint. On a miss, leave the heap
   unchanged and resume the original operation at its PC.
3. Compare against today's helpers at identical source and optimization
   settings. Measure callback counts, code size, time and heap charges on
   Storage, Bounce, CD and Havlak. [NA04](#na04-consuming-the-linked-bitmap)
   found that duplicating the sequence in expanded calls could slow Bounce.

Defer a variable-size thread-local allocation buffer (TLAB). OpenJDK 25
[C2 advances a thread-local cursor](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/gc/shared/c2/barrierSetC2.cpp#L704-L750).
Kagari relies on page strides for marking and sweeping. If allocation still
dominates, first evaluate the [per-class cursor](#allocation-on-the-existing-heap)
with its rollback, reentry and quota rules.

### NA05 shared optimization and interpreter acceptance

**Local integration, 2026-12-17.** Baseline `777a453cf`. The first three P0
repairs have reproductions and local controls. See [stability checks](#na05-optimization-stability)
and the [integrated screen](#na05-e-workload-and-regression-acceptance)
for the limits of that evidence. Native expansion retains [private struct
results](#na05-scalar-replacement-after-expansion), [loop field placement](#na05-field-reads-in-expanded-loops)
and [exact closure arguments](#na05-closure-arguments-in-complete-expansions).
Keep the nested identity refusal and retained binding controls. Earlier
retained entry costs, platform checks and final scorecard remain open.

| Step | Status and next decision |
| --- | --- |
| [Tiered JIT](#na05-p0-tiered-jit-publication) | Incremental publication and bounded scheduling implemented. Measured queue pressure, executable mappings and mixed execution separately. |
| [NA05-A](#na05-a-nonallocating-enum-construction) | Isolated Host eligibility and added linked enum execution. Track the boxed control and JSON build sensitivity under E. |
| [NA05-B](#na05-b-mir-value-and-loop-simplification) | Pruned proven dead edges before promotion. Added scalar reuse, comparison normalization, return reconstruction and loop controls. |
| [NA05-C](#na05-c-shared-call-effects-and-binding) | Measured [surviving calls](#na05-c-p0-native-call-protocol) and adopted [ranked expansion](#na05-c-jit-inline-budget-allocation). [P0](#na05-p0-mid-end-ssa-and-specialization-consolidation) includes typed VM frames, one shared native graph and two calling conventions. [P0-R](#na05-c-post-consolidation-performance-repair) and [Route B](#na05-c-concrete-iterator-types-through-adapters) completed the repair and protocol checkpoints. |
| [NA05-D](#na05-d-guarded-vm-inlining) | Retired at P0-4 under Option A+. |
| [NA05-E](#na05-e-workload-and-regression-acceptance) | Ran the checked screen. Adopted hash hit changes, retained string materialization and rejected the loop-only division filter. |

Apply the [fast path review](#na05-fast-path-review) within A–E.
Keep Compact as the only executable KBC representation. Reuse MIR,
verified Compact facts and the existing native SSA projection. C defines
the shared boundary for [LLVM](llvm-aot-design.md#implementation-and-evidence).

#### NA05 execution order

The numbers below are local checkpoints. The [project schedule](implementation-roadmap.md#implementation-order)
places checkpoint 13 in step 08, checkpoints 14–15 in [24–26](implementation-roadmap.md#value-layout-and-allocation)
and the follow-up in checkpoint 16 in [28 and 30](implementation-roadmap.md#execution-performance-and-integration).
Keep the earlier controls when resuming.

**Single machine, 2026-12-18.** Work from the integrated tree in the
order below. Steps 1–7 supply regression controls. Step 8 pairs the
original worker with the [P0 baseline](#p0-exit-controls) before any
further changes. A–E identify owners. E runs at each checkpoint. Start with
the first failing control, keep the other variables fixed and record
the result before moving on. Run timed processes serially without
concurrent builds or tracing. Keep historical Windows results separate.

1. **P0 — surviving calls.** Run the [four preparation modes](#na05-c-p0-native-call-protocol)
   on identical stripped KBC. Start with a direct call, then a forwarded
   closure and an interface. Trace the actual transfer before changing
   the protocol. On each eligible hit require 50,003 transfers for 50,003
   iterations, zero Runtime dispatches and zero interpreted entries at
   that edge with both substitutions disabled. Verify the misses and
   the matched called-CLIF limit separately. Keep the two budgets fixed.
2. **P0 — shared analysis and binding.** Use the [proof owners](#scope-of-the-shared-optimizer)
   for target selection, read and write effects, aliasing, escape,
   range and invalidation. Require the [field control](#na05-c-shared-call-effects-and-binding)
   to read once across the pure call and observe both values after a
   write through an alias. Check actual VM and native work with stripped
   input. Enforce [fixed infrastructure](#fixed-infrastructure-across-updates)
   before relying on library implementations. Check both ordinary calls
   and calls from retained closures and resumed frames. Both P0 exits
   block NA05 acceptance.
3. **P1 — [VL1](value-layout-design.md#vl1-direct-managed-payloads).**
   Establish one linked decision for direct managed payloads. Reproduce
   and eliminate per-value wrappers for eligible Buffer and user enum
   cases. Retain the one-word ABI and verify the fallback and GC controls.
   The 2026-12-17 linked Buffer checkpoint removed all 10,000 wrappers
   with 10,000 surviving calls for both shapes. The private
   [Havlak replay](native-runtime-workloads-plan.md#w3-reduce-allocation-and-page-churn)
   removed 732,039 wrappers. See VL1 for the offline and platform limits.
4. **P1 — [W2 iteration](native-runtime-workloads-plan.md#w2-remove-integer-iteration-overhead-at-the-source).**
   Reproduce DeltaBlue and an independent game loop. Eliminate cursor,
   tuple and interface work on eligible integer ranges. Keep endpoint
   order, zero trips, inclusive maxima and custom iteration. Where proof
   arrives only at binding, leave the protocol in Compact. Recheck W4
   separately with cancellation enabled before extending that route.
   The 2026-12-17 checked arm64 run removed all 60,162 DeltaBlue
   interface calls and all 60,160 tuples. Both expansion controls off
   still preserve 50,003 user calls in the game while retiring its
   private iterator. The polling
   path now retains displaced call polls. Async and offline AOT retain
   ordinary protocol execution.
5. **P1 — [VL2](value-layout-design.md#vl2-small-groups-through-real-calls).**
   Start with a wide Option across an ordinary and a generic call.
   Require zero wrapper growth without inlining, independent decoding,
   precise roots and correct fallback. Recheck P0 on the new call shape.
   [Wide integer calls](value-layout-design.md#vl2-wide-integer-calls-2026-12-17)
   preserve 150,009 private calls without wrappers or Runtime transfers
   with expansion off. [Storage callers](value-layout-design.md#vl2-storage-callers-and-shared-declarations-2026-12-17)
   now preserve their existing managed boxes without forcing the other
   callers to allocate. [Scalar tuples](value-layout-design.md#vl2-scalar-tuple-calls-2026-12-17)
   keep 150,009 private calls off, with zero wrappers. The unchanged
   pair VM control recovered from 1.236 to 1.012.
   [Nested scalar enums](value-layout-design.md#vl2-nested-scalar-enums-2026-12-17)
   remove both wrappers with a 1.007 pair VM control.
   [Rooted fields](value-layout-design.md#vl2-rooted-fields-2026-12-17)
   remove both transient wrappers and the game's 50,003 residual
   interface calls. P0 retains the 1.225 mixed hand-CLIF gap and
   root placement review.
   [Propagation through real methods](value-layout-design.md#vl2-propagation-through-real-methods-2026-12-17)
   removes all 35,000 wrappers while retaining 35,000 direct calls off.
   Removing redundant tag branches brought the called-CLIF ratio
   from 1.336 to .963. The [unsigned step](#unsigned-steps-through-copies)
   now loses its carry branch independently of expansion.
   [Parked owners](value-layout-design.md#vl2-resumed-callers-2026-12-17)
   now cross both signature changes under GC pressure.
6. **P1 — [expansion policy](#na05-c-jit-inline-budget-allocation).**
   Adopted ranked expansion at 256 after a fixed-128 comparison.
   Indistinguishable loops still depend on placement under pressure.
7. **P0 — [shared native SSA](#na05-p0-mid-end-ssa-and-specialization-consolidation).**
   The P0-1 and P0-2 review is closed. P0-3 retired the separate solvers.
   P0-2A installed typed VM frames. P0-4 retired the VM evaluator and
   moved expansion, virtual fields and materialization to shared SSA.
   P0-5 consolidated physical lowering and the two calling conventions.
   Keep the surviving-call, tiering and binding controls.
8. **[P0-R — Post-consolidation performance repair](#na05-c-post-consolidation-performance-repair).**
   R1–R3 established the baseline and repaired VM transfers and shared
   optimization losses. [R4](#p0-r4-bounded-acceptance) records the
   bounded comparison after integration. Stop before changing iterator
   protocols.
9. **P2b — [Iterator Route B](#na05-c-concrete-iterator-types-through-adapters) and W2.**
   P0-2 covers the former P2a layout work. Concrete pulls now survive
   loops, adapters, terminal delegation and ordinary calls. The
   [loop planner](../crates/kagari-bytecode/src/verify/iteration.rs)
   recognizes only verified direct pairs with [installed Core evidence](../crates/kagari-runtime/src/code/fixed/ranges.rs).
   Keep it until general lowering matches both work and semantics.
   The [VL2 check](value-layout-design.md#layout-consistency-review-2026-12-17)
   found two managed objects per successful map pull on JIT and zero
   on VM. The measured chains fit the unchanged compiler limits. Keep
   the dynamic opening, proof walk and code growth costs visible.
   [P2b-R](#na05-c-p2b-r-type-proofs-and-language-coverage) closes the
   dependent type and executable coverage gaps exposed by Route B.
10. **[P2b-V — Compact verification](#na05-c-p2b-v-compact-verification).**
    Remove source proof search from executable consumers. Accept safe
    transformed programs and check update compatibility separately.
11. **[P2b-S — Large project scalability](#na05-resource-limits-and-large-programs).**
    Follow [S1–S3](#p2b-s-implementation-sequence) after V6. Complete the
    [scale cases](#large-project-acceptance) before H0.
12. **[Incremental hot reload](architecture/runtime/reload.md).**
    Local acceptance through [HR7](performance-baseline.md#hr7-paired-acceptance).
    The [scale and startup comparison](performance-baseline.md#incremental-reload-and-tiered-startup)
    separates cold KAPP activation, warm execution, publication,
    adoption and reclamation. Keep the [reload performance criteria](#hot-reload-acceptance)
    for later native work.
13. **[Compact verifier storage](#compact-verifier-storage-after-hot-reload).**
    Use the post-HR7 baseline. Remove repeated expansion and bound
    backward analysis and VM root solving before relaxing the forward
    flow limit. Replace Watch snapshots with per-word changes.
14. **P2c — [VL3 temporary elimination](value-layout-design.md#delivery-sequence).**
   Eliminate private cursors, adapters and temporary aggregates after
   Route B. Include the [VL3 collision result comparison](value-layout-design.md#vl3-eliminate-temporary-aggregates).
   Keep an escaping and a genuinely dynamic control. Preserve
   existing VL4 array, Buffer and enum storage. [Compact scalar fields in
   ordinary structs](value-layout-design.md#vl4-compact-scalar-fields-in-ordinary-structs)
   remain deferred beyond NA09 pending evidence from large live heaps.

   *Completed evidence carried into P0-2, P2b and P2c:*
   [Private components](value-layout-design.md#vl3-private-components-through-block-arguments-2026-12-17)
   now cross joins in MIR, with zero temporary objects on the three
   measured paths. Retain the 167→221 ns short VM entry discrepancy
   for NA07. It follows the executable, with no matching increase on
   sustained calls. [W5](native-runtime-workloads-plan.md#w5-guarded-direct-arguments-2026-12-17)
   now eliminates all 50,003 rejected keys and preserves one identity
   on acceptance. Full CD took .870 of baseline. [VL4 Buffer storage](value-layout-design.md#vl4-sealed-buffer-elements-and-placement-after-binding-2026-12-17)
   now shares the fixed-array capacity proof and uses one byte for
   Option of bool. At 10,000 items the JIT scans took .798 of baseline
   and 1.094× matched CLIF, VM 1.048 of baseline.
   [Fixed arrays](value-layout-design.md#vl4-fixed-arrays-from-declaration-evidence-2026-12-17)
   now share that stride through admission, execution, conversion and
   reload. The fixed scan took .934 of baseline JIT, 1.079× matched
   CLIF and .854 of baseline VM. The reservation trial took .624 JIT
   or 1.041 with 22,000 real calls, and .915 VM. Keep that off control.
   [Nested domain reuse](value-layout-design.md#vl4-nested-domain-reuse-2026-12-17)
   removes all 7,500 nested wrappers and 28,750 optional comparison
   results in the two source-free probes. Sharing the ARM64 storage
   codec corrected the initial VM regression. VM took .741 and .912
   of baseline. [Shared pattern decisions](value-layout-design.md#vl4-shared-pattern-decisions-2026-12-17)
   removed repeated checks before Compact. [Reverse bounds](value-layout-design.md#vl4-bounds-on-a-reverse-scan-2026-12-17)
   eliminated the decrement and index guards and reduced plain Buffer
   time to .819 of baseline. Removing the same checks in hand CLIF
   exposed a larger gap for nested flags (23.93 vs 13.24 µs).
   [Packed choices](value-layout-design.md#vl4-packed-choices-across-joins-2026-12-17)
   remove the managed round trip at qualifying joins and combine
   disjoint bit tests. Local nested, fixed and Buffer scans take
   1.124, 1.104 and 1.069× their tightened CLIF controls.
   [Full-width integer arrays](value-layout-design.md#vl4-full-width-integers-in-arrays-2026-12-17)
   retain both words through construction and indexed access. The
   sensor table saves 62.5% rooted bytes. [Sealed Buffer transfers](value-layout-design.md#vl4-sealed-transfers-of-whole-integer-payloads-2026-12-17)
   keep the rooted receiver and eliminate both per-element wrappers.
   [Private literals](value-layout-design.md#vl4-private-literal-arrays-at-constant-indices-2026-12-17)
   now meet the time gate with expansion disabled.
   [Rooted receivers](value-layout-design.md#vl4-rooted-receivers-with-grouped-operands-2026-12-17)
   keep Vec writes unboxed with 50,032 surviving calls on growth and
   50,002 on update. [Shared cells](value-layout-design.md#vl4-shared-mutable-captures-2026-12-17)
   preserve one mutable owner and eliminate 10,000 wrappers on a
   timestamp stream. Unexpanded calls take 1.155× hand CLIF.
   [Immutable captures](value-layout-design.md#vl4-immutable-captures-and-surviving-calls-2026-12-17)
   remove the second object in price snapshots. A surviving call
   with 255 or 256 scalar words takes 1.13× hand CLIF. [Page-backed construction](value-layout-design.md#vl4-page-backed-construction-and-target-facts-2026-12-17)
   removes the independent 12→13 word cliff and preserves forwarded
   targets. [Full-width fields](value-layout-design.md#vl4-full-width-fields-and-managed-returns-2026-12-17)
   now remove 10,000 wrappers from an aliased update and 20,000
   from a rolling archive. The surviving call takes .979× hand CLIF.
   Core RangeCursor still misses the time gate with 10,003 Runtime
   interface dispatches and 10,001 managed results. Keep this separate
   from field costs. [Parked groups](value-layout-design.md#vl4-values-across-suspension-2026-12-17)
   hold one 32-byte object across 1–10,000 updates, with a 32-byte
   scalar prefix cost on the pressure probe. [Homogeneous wide alternatives](value-layout-design.md#vl4-homogeneous-alternatives-and-rooted-storage-2026-12-17)
   meet the historical 1,024-item collection gates, −54.9% net
   requested bytes after a rooted sweep. Include slack after doubling
   and warm-page reuse in P2. After Route B, separate residual dynamic
   dispatch from direct result transport above and apply the layout
   plan's [measurement gates](value-layout-design.md#measurement-gates).
15. **P2d — strings, remaining allocations and GC.** Run the [string
    controls](#na05-e-string-costs) before changing string representation.
    Recount necessary allocations, slow reservations, collections, page
    reuse and retained bytes after elimination. Include the 512→520 B
    transition to individual blocks. Apply the [shared allocation review](#deferred-review-of-shared-small-allocations)
    before changing constructors. Keep W3 settings until matched evidence
    justifies a change. W6 remains an NA07 generational GC study.
16. **Integrated scale follow-up.** Reuse the [P2b-S inputs](#large-project-acceptance).
    NA07 checks JIT isolation and NA09 checks sustained execution and
    live publication. Capacity fixes and initial scale validation belong
    to P2b-S above.
    For NA07, isolate Planck2D joint dispatch (R-2/R-5). Compare matched
    direct, single-type and mixed `Vec<Joint>` solver calls at zero, two
    and twenty joints. Sample JIT entry deltas immediately around the
    physics step, excluding rendering and host setup. Record the counting
    feature, dynamic call count, resolved targets and time spent dispatching.
    Check the same simulation state after each step. The reported 24 and
    227 entries per frame include other calls and do not measure dispatch
    time. Inspect existing specialization and fallback before considering
    a cache. Require measured savings, explicit ownership and invalidation,
    current target selection after reload, retained frames, rooted operands
    and cancellation on all paths.

#### NA05 P0 mid-end SSA and specialization consolidation

**Option A+, 2026-12-18.** The audit at `00a7a4fc7`
found >7,000 LOC of repeated inference, single-benchmark matchers, dual
backend lowering and Runtime fast-path duplication. Follow two binding rules
throughout `P0-1`–`P0-5`:

1. **Freeze new ad-hoc specializations immediately:** no new benchmark-specific
   matchers, `verify/` instruction-adjacency peepholes, or bespoke private
   entry variants (`Entry::Fields`, `Entry::Guarded`, `recursion::Kernel`).
2. **Option A+ keeps a single type-driven VM layout.** One logical
   value may occupy several words. P0-2 removed interpreter group
   instructions, split call paths and duplicate executable bodies. Keep
   those deletions and the P0-4 retirement of `InlineAction`. Select
   one VM layout per exact application and environment, independently
   of native transport and heap storage. Use checked boundary conversions
   on a version mismatch. Preserve the public C entry. Retire each
   superseded implementation in its replacement checkpoint.

##### Compilation order

Use one mutable native graph per compilation unit. Within a compilation, run
the following sequence, skipping optional work when its budget is spent:

1. Project verified Compact and bind eligible targets, effects and explicit
   cancellation poll sites. Preserve typed construction, tags, projections,
   indices, closures, call sites, original PCs and failure edges.
2. Optimize on high-level SSA: resolve exact receivers and closures before
   charging for inlining; run bounded inlining, refresh effects/aliases,
   eliminate private aggregates (escape/SROA/guarded sinking), propagate
   symbolic intervals/ranges and simplify guards and loop accesses within
   budget.
3. Lower only surviving operations to the selected physical layouts, call
   transport, explicit checks, root handoffs and recovery operations. Backends
   assign final locations, stack bounds and machine PC maps.

For example, after inlining `Some(Point { x, y })` followed by a match
that reads only `x`, the optimizer can see the tag and both fields.
It may eliminate an unobservable temporary while still evaluating
an effectful or trapping `y` in order. If the point escapes, preserve
its identity. Expanding the constructor into allocation and stores
first would force the optimizer to recover these relationships.

[Go 1.25.5's SSA pipeline](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssa/compile.go#L443-L467)
runs generic CSE and proof before call expansion, built-in decomposition
and target lowering. Kagari additionally needs verified word origins,
adoption-scoped assumptions and managed recovery. Keep those explicit
as the graph changes. No new KBC section or parallel persistent IR.

##### Delivery and acceptance (`P0-1` → `P0-5`)

**P0-1 — Lightweight baseline, editable checked SSA, explicit polls & observation decoupling.**
Record a lightweight regression baseline (current commit, release worker
hashes, warm AWFY + called-CLIF + retained + cancellation controls; reserve
full 14-case three-way Go/Java/Kagari deep attribution for P0 exit / NA07
rather than blocking graph work). Keep the verified product and canonical
projection immutable. Give `kagari-codegen` an owned working graph from
[Exec](../crates/kagari-exec/src/jit.rs) (`JitBody` + `NativeSsa`), keeping
value identity separate from reusable bank positions. First reproduce both
native consumers with transformations disabled, including stripped input.

- Check definition dominance, typed edges, join arity, root uses,
  call signatures and origins after edits in diagnostic builds. Start
  with whole-unit recomputation on affected analyses; CFG and call/store
  edits invalidate affected dominance, loops, ranges, liveness, effects,
  alias, escape and publication assumptions.
- Retain the original [verified root map](../crates/kagari-bytecode/src/native/bundle.rs)
  for its original PCs, compute optimized liveness at surviving transitions,
  and map inlined origins to exact owner, PC and recoverable state. Bound
  graph growth, analysis work, inline depth and temporary bytes from the
  first mutable pass (see [NA07 isolation](#na05-resource-limits-and-large-programs)).
- **Explicit cancellation polls from day one:** represent script calls and
  taken backward transfers as explicit poll sites with their original PCs.
  With `EXECUTION_CANCELLATION` off, emit zero instructions. With it on,
  emit a fast-path relaxed load of `JitVmCtx.cancel_flag` (backed by the
  live `CancellationToken` borrowed for the synchronous activation) branching
  to the cold `native_poll` callback for exact fault PC publication and
  cleanup—avoiding hot-path C-ABI callback detours.
- **Decouple `observation` counters early:** stop `start_backend_observation()`
  from flipping `private = false` or disabling `tiered.sample` actor-wide so
  P0 attribution measurements do not suffer observer-effect distortion.

**P0-1 evidence (2026-12-17).** The editable [graph](../crates/kagari-codegen/src/compact/graph.rs)
is compilation-local. Both emitters start with the same unmodified working
image. Each candidate has its own credit (256 growth units, depth 3, two
million analysis steps, 64 MiB estimated temporary storage). Sparse JIT
selection declines oversized candidates independently. Required object
images fail before emission. Edits work on a private snapshot, recompute
dominance, edge inputs, live roots and poll sites, then commit or discard
the snapshot. Original Compact recovery and the source projection stay
immutable. A diamond returning a join value illustrates the verifier. Using
the left arm directly at the return fails dominance. Supplying a Boolean
to the I32 join fails even if that definition dominates both arms.
[Go 1.27.3 checks Phi inputs at predecessors](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/check.go#L451-L475)
and [checks between passes](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/ssa/compile.go#L138).
Kagari also checks the implicit ABI edge, hit-only definitions, root
windows, call snapshots and original word origins. Validation runs on
diagnostic ingress and on every committed edit.

A quiet loop takes one atomic byte read on its taken latch with cancellation
enabled. The token outlives synchronous execution and reentry. LLVM uses
monotonic ordering. [Cranelift 0.137.1 atomic_load](https://docs.rs/cranelift-codegen/0.137.1/cranelift_codegen/ir/trait.InstBuilder.html#method.atomic_load)
only exposes sequential consistency (one acquire byte load on AArch64).
This stronger ordering preserves atomicity. Only a set flag takes the
cold publication and callback path. Disabled builds omit the flag access
and branch. Entry counters leave binding and tier sampling alone. The
explicit diagnostics-only public-entry control isolates admission tests.
A quota test now requires a dynamic repeat or retained reference array
so scalar replacement cannot remove the observed allocation.

**Entry measurements.** Baseline `6f55bfe19` includes the working-tree
variant header proof and projection reads. The other incoming edits had
an unmatched interface-result action (E0004), isolated for this build and
owned by P0-2. Apple M1 Max (10 cores, 32 GiB), macOS 26.6.2 arm64,
Rust/Cargo 1.100, workspace release, locked dependencies, default build
parallelism and reused Cargo target. Build `kagari-bench`, `raw_cranelift`,
`embedding_jit` and `game_tick` with `jit-call-controls` (55.33 s), then
`embedding_jit` with additional `kagari/cancellation` (43.76 s).
SHA-256 digests in that order, followed by the cancellation worker.

```text
dd101b6902e69f1131bc515a7e5a1d80cd36ea0f3863288b692510171b8fff0f
8c36f988d0baba802ff38a2907ddf7a0db6f02c4aeaad88d6b893c6e659dedbc
d220e6e75fed302559f4460caed4ae695d2fe17df2a5dc693256e79ad0cce988
820f25a894bb5f124fb1b41bc5de6ce632b1b4d6651424cb3f08c926ab0cc643
a522d7c345989b6fff5cb58924e95c0bed7daa9d7c582bf2cdb60462302b5620
```

Serial AWFY full sizes, checked overflow, one alternating round, two
warmups, three samples, fresh worker processes with warm executions.
Setup 1.44 s, workers 99.64 s. All 14 JIT probes were full-native.
Median ms in [suite](../benchmarks/suites/awfy/README.md) order.

```text
      sieve   mandel  nbody   queens  permute list    towers  bounce  storage json    richards deltablue cd       havlak
VM    327.590 194.626 390.053 536.137 655.508 588.982 837.861 543.250 825.745 704.214 1449.976 428.575   1245.692 1971.814
JIT    35.257  40.333  20.884  23.972  27.134  27.034  26.527  24.257 119.920 123.172   50.368  26.891     60.596  162.026
```

Warm per-invocation medians from the [controls](../benchmarks/README.md).
`jit-calls direct` on the stripped call fixture (50003, summary and regions
disabled) vs `raw_cranelift none --increment --latch` was 52.950/48.786 µs
(1.085×). `embedding_jit --reload` old/fresh closure loops were
2826.55/2704.86 ns (1.045×). Plain pre-reload direct/call (5000) was
1807.97/1814.99 ns off and 11567.67/21312.58 ns on (reverse order).
Interpreter-only micro-ops at 50003 for call_one_arg_scalar, delta_pair,
option_chain and result_chain were 626042, 2784458, 3356208 and 3370542 ns.
These are regression controls. P0-5 owns the serial cross-language baseline.

**Local P0-1 checks.** Zero-transform runs in both cancellation builds
passed the 40 Cranelift compact, 76 source/stripped JIT and 22 LLVM
example checks per mode, including native execution and cross-linking.
The graph transaction test, Runtime poll/watchdog and GC root-window
checks, observed tiering/reload and entry-counter checks passed. The
diagnostic call worker passed 170 route probes, including disabled
expansion. Structure, formatting, workspace Clippy and diff checks passed.
The workspace test matrix and execution on other platforms stay in CI.

**P0-2 — Separate layout decisions & simplify VM to one canonical slot representation (formerly P2a).**
The [applied value table](../crates/kagari-exec/src/layout/logical.rs)
records ordered components, inhabited alternatives, checked indirection
and per-case demands. The [VL2 and VL4 decisions](value-layout-design.md#layout-consistency-review-2026-12-17)
follow Rust 1.90's separation of layout and argument passing. Kagari
also needs a vacancy code, independently traced roots and lease-bound
admission. The logical table follows aggregate bodies through NativeSsa
even for a managed call. Each [component home](../crates/kagari-exec/src/jit.rs)
records the original reference slot, the scalar bank offset and the
carrier. The graph checks the declared application and each physical
type without inferring tuple membership from adjacent words.
Physical storage may choose a different codec.
No new transport shapes or persistence changes.

For `identity(Some(i64))`, the earlier interpreter could insert two
scalar words into each participating frame. A managed caller could
select another body. The P0-2 control always passed one managed slot and
used VL1 where eligible. Debugger and parked homes stay canonical.
The native projection owns its own bank placement and map. Only the
[native boundary](../crates/kagari-runtime/src/code/boundary.rs)
describes bank changes. The caller's lease identifies its staging,
and the adopted target supplies its actual entry. Equal admitted native
layouts can share a window. Otherwise [conversion](../crates/kagari-runtime/src/vm/jit/boundary.rs)
keeps the source live until each replacement is rooted. Publication
checks the whole reply including inactive roots before changing a
destination. Cells and immutable capture tails have a single heap
encoding. Removed interpreter group dispatch, its ARM64 segment cases,
mixed-demand body copies, parking rewrites and interpreter call adapters.
An interface call uses the same component result contract as a direct
call. This completes the previously unhandled input-tree projection.
One Compact PC can generate several numeric operations. The diagnostic
verifier now checks the operation and signature among all steps at that PC.

**Matched Option A control.** Measured before the review fixes below.
Same machine, checked defaults and toolchain as P0-1. Release `kagari-bench` with `jit-call-controls`, warm Cargo
cache, 32.59 s build. Worker SHA-256
`0626c655f7d801308f85d3322aceb8928eb8440c3275de1ace717ae2d5835ce9`
against `dd101b69…` above. Run `jit-calls compile` on
[jit-calls.kgr](../benchmarks/tests/fixtures/jit-calls.kgr) once and
reuse the same stripped 16,416 bytes (SHA-256
`590a461abf675b81a770bca4ca6a6a4d8652f2f52fb938f73fc4ad7ffb22b838`).
Invoke `jit-calls FILE EXPORT 50003 CHECKSUM` with the
[fixture oracles](../benchmarks/tools/jit_calls.py). Set `KAGARI_CALL_VM=1`
for VM, and `KAGARI_CALL_HEAP_BYTES=4096` for pressure. Normal GC
otherwise, no observation, cancellation off. Four serial AB BA BA AB
process pairs per row, adaptive batching, six warmups, eleven samples.
Execution in ms, median of process medians. Ratios use paired medians.

| Route | Before | P0-2 | Ratio | Paired range |
| --- | ---: | ---: | ---: | ---: |
| VM direct | 0.644 | 0.668 | 1.037 | 1.032–1.191 |
| VM pairs (Option i64) | 4.987 | 6.637 | 1.330 | 1.329–1.337 |
| VM pairs (4 KiB) | 5.002 | 6.633 | 1.328 | 1.302–1.328 |
| VM tuples | 5.240 | 10.363 | 1.977 | 1.968–1.991 |
| VM mixed | 5.478 | 9.566 | 1.748 | 1.436–1.773 |
| JIT direct | 0.016 | 0.016 | 0.999 | 0.999–1.000 |
| JIT pairs | 0.039 | 0.039 | 0.999 | 0.977–1.000 |
| JIT tuples | 0.031 | 0.031 | 1.000 | 0.999–1.000 |
| JIT mixed | 0.054 | 0.054 | 1.000 | 0.999–1.001 |

For pairs, median verify/link ms went from 7.153/1.393 to
7.152/1.281 (VM) and 7.120/17.586 to 7.159/17.748 (JIT).
Reported native bytes stayed 22,888. Component-heavy VM work at P0-2
allocated and traced canonical wrappers. A two-element wide Buffer
fills 32 bytes. VM construction of Some also needs a 16-byte leaf,
while the native transfer fits at 32 bytes. This is the accepted
Option A cost. Keep the tight native allocation oracles. On the
stripped cursor probe with 10,000 iterations, both modes use five
objects (112 bytes) and zero Runtime interface calls. With expansion
disabled there are 20,007 internal calls, with expansion enabled 10,007.
The iterator protocol and source remain unchanged.

**Local P0-2 checks.** Both cancellation modes passed the 40 Cranelift
Compact tests, 76 JIT integration tests and 22 LLVM regressions, including
execution and the Windows link control. The 170 diagnostic call probes
passed. Focused checks covered component and storage decisions, graph
admission, complete and malformed replies, parked roots, immutable
captures and mutable cells after forced GC, Host borrowing, stripped
enum quotas, retained calls across layout changes and rejection of
incompatible live values. Tiering and watchdog tests and the four
local repository checks passed. Full workspace tests and platform
coverage remain CI work.

**First independent review.** The verifier formerly accepted relabeling
a backward jump as a forward jump. The resulting cycle lost its only
poll. Now the [origin check](../crates/kagari-codegen/src/compact/graph/check/origins.rs)
requires every cycle to cross a polling edge and preserves the multiset
of original poll sites. It compares each surviving effect with the
original binding, layout and typed operands. A missing tier sibling
must still have a valid index. Ingress layout, frame extents, exports
and overflow policy are frozen. A select must keep its hit and miss
predecessors distinct and staged roots must fit the outgoing bank.
A local root join preserves its published slot on every incoming edge.
A window join only borrows the declaration's type. Charge bank declarations,
dispatch arms and branch tables to the same compilation budget. A failed transaction
keeps the original body. A test also switches an I32 cell load to a
live Boolean cell and requires rejection. This stage leaves the original
root maps in force. The first edit changing transition liveness must
publish from the edited graph. Removed redundant absolute stage records,
unused argument and constructor fields and the obsolete parameter view.

A forced capture allocation failure in a declined native closure
reported word 3 of the child instead of its entry at word 2. The
interpreter had overwritten the child PC using the parent call ordinal.
Only admission failures restore the caller mask now. Capture conversion
runs in the admitted child, with its own entry PC, live edges and
cleanup. The same closure can resume normal calls after the failure
without a spurious write to its shared cell. Independent read-only
reinspection found no outstanding blockers, surviving interpreter group
path or new specialization. The graph rejection and rollback tests, both
closure configurations and targeted native transfer controls passed.

**P0-3 — Shared language-level proofs.**
The [working graph](../crates/kagari-codegen/src/compact/graph.rs) owns
the checked [solver](../crates/kagari-codegen/src/compact/guards.rs).
Both JIT and object emission consume it. The bytecode side still records
where a single assignment permits caching an immutable length. It no
longer computes per-use bounds. No Compact schema, ABI or VM opcode was
added. Rebuild native code from the checked product.

For example, in `while i < n as u64 { last = if first { i } else { last }; i += 1u64; }`
the two columns initially carry the same zero, but the latch can change
them independently. [Simultaneous binding](../crates/kagari-codegen/src/compact/guards/state.rs)
renames the old columns together. Widening alone initially lost the strict
bound for `i` in the stripped `remember` test. After convergence, seed the
cyclic edges from that conservative solution, then narrow forward once
in reverse postorder. All arriving edges now exclude the unsigned maximum
at the increment. The exit inherits no strict relation. If a different
input can be `u64::MAX`, the addition still traps at the original word
after the preceding array store.

- [Intervals](../crates/kagari-codegen/src/compact/guards/interval.rs)
  use mathematical endpoints with signed and unsigned domains. An
  unrepresentable analysis product keeps the check. Checked success
  intersects the result with the destination domain. A possible wrap
  loses the nonwrapping relation. Signs, masks, remainders, immutable
  lengths and differences `x <= y + c` use the same transfer and join
  logic. A decrement from zero can fit and still yield a failing index.
  Buffer vacancy and reference storage checks remain independent.
- The same edge state tracks tested enum variants. This incorporates
  the incoming working tree's header proof and representation-safe
  residual payload read. The selected ordinal does not prove a boxed
  address. A forwarded immediate scalar must be decoded before any
  dereference. Further physical representation work belongs to P0-5.
- `OptConfig` defaults to 24 ranges, 24 selectors and 48 difference
  bounds per edge. Evicting a fact or exhausting the work budget
  conservatively keeps checks. Never publish an unfinished fixed point.
  The [graph tests](../crates/kagari-codegen/src/compact/graph/tests.rs)
  include growth refusal, simultaneous inputs, poll identity and an
  entered-edge split that changes a sorted join row.
- [Managed memory analysis](../crates/kagari-codegen/src/compact/graph/memory.rs)
  traces each demanded scalar or component group to a dominating read
  or store. Check all intervening paths for clobbers. Typed copies
  preserve identity. A fresh object is distinct from another fresh
  allocation or an incoming object. Different parameters can alias.
  A first version of the test assumed recycling a Compact register
  destroyed its earlier definition. SSA keeps that value across a
  call or multiply. Both register-reuse controls still check the
  executed sum. A writing helper must observe both alias outcomes.
- [ModRef](../crates/kagari-codegen/src/compact/graph/memory/effects.rs)
  propagates written payload words back through direct calls and
  recursive components. Large ordinals share a conservative last bit.
  A dynamic call, missing body, static initialization or arbitrary
  callback can write everything. A bound negative proof requires
  the current installation. Retain the original as the JIT general
  entry and rederive summaries after rebinding. Rebindable offline
  entries assume no mutable-field preservation by ordinary calls.
- [LICM](../crates/kagari-codegen/src/compact/graph/memory/loops.rs)
  moves nontrapping scalar reads from a natural loop header when
  a uniquely assigned receiver is available on its single entry
  and loop writes cannot overlap. Split a conditional entry to avoid
  zero-trip loads. Never cache addresses across collection. No root
  use is extended across an earlier safepoint. Preserve the original
  recovery map and recompute exact working-graph liveness after edits.
- Removing the adjacent getter shortcut first exposed a quota failure
  in `fresh`. The existing field promotion proof now also accepts a
  directly initialized tail handed off on its last use to a complete
  expansion. It accounts for all reads and live transfers. A second
  call, public fallback or missing admission retains materialization.
  General inlining and escape analysis remain P0-4 work.

[Go 1.25.5 prove](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssa/prove.go)
scopes order and numeric facts to proven outcomes. Its
[loop rules](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssa/loopbce.go)
separate induction bounds from arithmetic overflow. Kagari must also
join different receiver and index pairs and retain exact checked faults.
[LLVM 22.1 MemorySSA](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Analysis/MemorySSA.cpp)
and [LICM](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/Scalar/LICM.cpp)
walk clobbers and check whether execution can be moved safely. Our
bounded predecessor walk avoids maintaining a second memory graph.
Its domain is declared managed fields under a pinned installation,
with no claim of address stability or arbitrary pointer disjointness.

Removed the separate extent and countdown solvers, Cranelift's
range, finite-choice and invariant passes, verification-time field
reuse, adjacent substitution and consumed-constructor paths,
`Field.prior`, the VM copy and its fused call. Keep upstream generic
scalar optimization in the target compilers. The existing recursion
worker temporarily consumes the shared interval arithmetic until
its scheduled removal in P0-4.

**P0-3 local evidence (2026-12-18).** With cancellation off and on,
27 compact backend tests, 76 source/stripped JIT checks and 22 LLVM
examples passed in each build. The 14 shared tests now own the graph,
ModRef and guard cases. The old target-IR matcher fixtures were retired.
Additional runs passed 17 projection checks, 27 mutation, GC and poll
checks, retained async reads across collection and update in VM and
both JIT modes, two source-free numeric modes, 11 entry and tiering
checks and 170 diagnostic call probes. Rechecked the 23 affected field,
variant and array cases after tightening the last proofs. Structure,
formatting, workspace Clippy and both diff checks passed. The full
workspace and platform matrix remain CI work.

Same release setup and inputs as P0-1. The pre-format call-controls
worker SHA-256 was
`87b4af6f255da4c92515d3fde5e5db5abe40c27a809758ca03bc64c19cb72eea`.
The first saved-worker wrapper printed results then failed on missing
Cargo timing metadata. A clean repeat with the existing binary, 14/14
KBC hits, 0.19 s setup and 78.73 s workers confirmed all 14 full-native
routes. Retained and fresh closure loops were 4207/7562 ns (0.556×).
Both absolute costs increased from P0-1. The unequal costs deserve
rechecking after shared inlining. Plain pre-update direct/call were
2631/4209 ns off and 3427/6080 ns on. Disabled expansion measured
64.342 µs vs 48.050 µs for called CLIF. The separate diagnostic run
counted 50,003 direct calls, one outer entry and zero Runtime calls,
with the guarded total and unchecked proven latch visible in CLIF.

A fixed-artifact repeat isolates a regression to the expansion path.
At 1500 iterations (two warmups, five samples), List took 26.992,
26.920 and 45.666 ms for the starting, P0-2 and P0-3 workers. Disabling
regions gave 50.038, 50.060 and 50.115 ms. The recursive function still
calls itself directly and includes the comparison loop. Its two
successful tag tests jump away from the fallthrough path, the second
to a far block after the recursive body. P0-3 retired target-specific
exit reordering and post-egraph branch folding. The exact contribution
of block placement vs code size is unisolated. Recheck with general
graph expansion in P0-4 and physical lowering in P0-5. Do not restore
the target passes or introduce a benchmark rule.

**P0-2A — Canonical multiword VM frames (after P0-3, before P0-4).**
The [frame contract](value-layout-design.md#canonical-vm-frame-layout)
is per applied type and installed environment. A wide local keeps one
complete set of positions across ordinary transfers, joins, suspended
frames and source-free execution. A tagged value overlays mutually
exclusive fields. A tuple keeps both live references, even though the
current native transport can admit only one. A missing proof or a width
above three uses managed storage. VL1 retains its immediate and non-null
carrier. Compact remains unchanged.

- [Mono .NET 10](https://github.com/dotnet/runtime/blob/v10.0.0/src/mono/mono/mini/interp/transform.c#L954-L1011)
  sizes value types in the transformation. The interpreter
  [moves the value](https://github.com/dotnet/runtime/blob/v10.0.0/src/mono/mono/mini/interp/interp.c#L7402-L7404)
  and [returns into caller storage](https://github.com/dotnet/runtime/blob/v10.0.0/src/mono/mono/mini/interp/interp.c#L4312-L4314).
  Kagari assigns disjoint traced and untraced banks at link time.
  Only a completed value changes the suspended caller's destination.
- [GHC 9.10.1 unboxed tuples and sums](https://downloads.haskell.org/ghc/9.10.1/docs/users_guide/exts/primitives.html#unboxed-sums)
  concatenate product fields and overlap alternatives by compatible
  representation classes. Exec uses separate GC and scalar coordinates.
  The VM clears inactive references before the next observation.
- [Go 1.25.5 internal ABI](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/abi-internal.md#function-call-argument-and-result-passing)
  recursively assigns aggregates, rolling back an unsuccessful register
  assignment to pass the whole argument on the stack. Here native
  transport has an independent budget. No compiler owns a caller's
  live heap roots or can assume a reload never changes the target.

A retained closure can still know its signature while lacking the
new caller's enum definition. Comparing before target selection lost
that case in the first cross-version test. Ordinary calls now select
the adopted slot first. A closure, Future or admitted frame keeps its
lease. Compatible layouts copy intact, otherwise the boundary converts
the complete value under the original PC and roots. This removed the
P0-2 requirement to materialize a wrapper at every VM transfer. Scalar
cells and immutable captures can feed component homes directly when
the heap uses that storage. Installation, parked masks, checked watches
and returns share the frame layout. No grouped dispatch, dual body or
new synthetic instruction was introduced.

**P0-2A measurements and local validation.** Use the P0-2 AB BA BA AB
protocol and host above, with byte-identical stripped input. Keep the
original specialized VM at 1.000×. The P0-2 ratios are the independent
single-slot measurements above. A+ ratios use a fresh paired run of
the original binary. A+/single compares the recorded medians across
runs and is descriptive only.

The release worker SHA-256 was
`84fd7bd99979896091060f705c86f8f38f691fa87391721b5cf58b6a5fefb6ae`.
The same P0-1 Cargo commands took 10.73 and 20.29 s, with a warm
build cache and other local checks active. Timed execution controls
ran serially after the checks. Execution times in ms.

| VM workload | Original | Single | A+ | Single/original | A+/original (range) | A+/single |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| direct | 0.661 | 0.668 | 0.784 | 1.037 | 1.186 (1.178–1.190) | 1.174 |
| pairs | 5.094 | 6.637 | 10.283 | 1.330 | 2.017 (1.998–2.026) | 1.549 |
| tuples | 5.368 | 10.363 | 13.005 | 1.977 | 2.420 (2.366–2.444) | 1.255 |
| mixed | 5.500 | 9.566 | 14.544 | 1.748 | 2.648 (2.637–2.731) | 1.520 |
| pairs 4 KiB | 5.068 | 6.633 | 10.279 | 1.328 | 2.029 (2.028–2.043) | 1.550 |

| JIT | Original | A+ | Paired | Original off | A+ off | Paired off |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| direct | 0.016 | 0.041 | 2.648 | 0.051 | 0.062 | 1.231 |
| pairs | 0.039 | 0.047 | 1.199 | 0.140 | 0.140 | 1.000 |
| tuples | 0.031 | 0.042 | 1.333 | 0.132 | 0.132 | 1.000 |
| mixed | 0.054 | 0.070 | 1.285 | 0.163 | 0.179 | 1.095 |

Off sets `KAGARI_JIT_NO_SUMMARY=1` and `KAGARI_JIT_NO_REGIONS=1`.
Verifying/linking pairs took 7.237/1.400 to 7.301/1.335 ms in VM and
7.232/17.805 to 7.176/19.160 ms with JIT. Source compilation to the
shared KBC took 222.6 ms. Native bytes went from 22,888 to 24,040
(26,820 to 27,456 off). This comparison includes P0-3. In particular
direct with expansion disabled already took 64.342 µs at that checkpoint.
The warmed diagnostic worker still counted 150,009 private calls and
zero Runtime calls for each of pairs, tuples and mixed off. With expansion,
none survived for these three cases. VM direct timing includes the old
scalar evaluator until P0-4. Entry observation disables that evaluator
in the separate VM route check. The warmed retained/fresh closure
loop in the same `embedding_jit --reload` protocol measured
4268/6671 ns (0.640×), inside the 1.20× handler budget.

The [diagnostic worker](../benchmarks/src/jit_calls.rs) with
`jit-dump`, `KAGARI_JIT_METRICS=1` and `KAGARI_CALL_VM=1` measured
three executions per case, first with observation and then without.
At 101 and 50,003 iterations, the observed count was 1 + n direct or
nested, 1 + 3n for pairs, tuples and mixed. Machine entries were zero.
Direct, pairs, nested and tuples allocated zero objects with normal
or zero heap allowance. Mixed allocated one Player (16 bytes) per
execution and completed with a 16-byte limit, including collection.
In `sampled`, one two-element array per iteration remained. At 1,000
iterations the initial wire conversion cost 2,500 objects, 56,000 bytes
and 13–14 collections at 4 KiB. Using the same verified storage codec
as a machine callback reduced this to 1,000 objects, 32,000 bytes and
7–8 collections (zero collections with normal limits).

The 1.10× VM investigation line was exceeded. One 1 ms macOS
`sample` trace of tuples before the last call changes put 254/413 samples
in the dispatcher (including inlined work), 43 in frame entry and 21
each in construction and projection. At that point pairs, tuples and mixed
took 13.258, 15.706 and 17.563 ms. The frame allocator already proves
separate homes for distinct operands. Copy those disjoint spans directly
and retire staged arguments once on successful admission. Restoring a
non-overlapping caller now drops only the child. Native adapters still
clear their windows on both success and failure.

To separate value work from calls, construct `Some(i as i64)` or
`(i as i64, 1i64)`, forward through zero, one or three ordinary
`keep<T>(v: T) -> T { v }` calls and sum the extracted first value
as i32 at 50,003 iterations. Same stripped input per pair, AB BA, VM
ns per iteration. Frame counts matched 1 + depth × n with no allocation.

| Value | Calls | Original | A+ |
| --- | ---: | ---: | ---: |
| option | 0 | 15.83 | 18.32 |
| option | 1 | 43.68 | 111.05 |
| option | 3 | 106.53 | 225.62 |
| tuple | 0 | 15.83 | 18.31 |
| tuple | 1 | 44.79 | 103.06 |
| tuple | 3 | 110.68 | 217.24 |

Local construction and projection alone account for a small part
of the gap. Forwarding dominates this control.

A frame with extra positions cannot use the unchanged macOS ARM64
segment. It assumes wire-sized references. The portable path also
copies both the Compact window and the separate component spans into
a child above the caller. The load, copy and dispatch costs have not
been independently isolated. No grouped instruction, width-specific
call path or assembly rewrite was added.

A failed capture quota check exposed a conversion of a scalar cell on
every VM entry. Immutable captures and shared cells now enter compatible
homes directly. A Buffer regression initially faulted at the sealed
write, after the obsolete constructor allocation had disappeared.
The same 32-byte owner now fits in either engine. At 31 bytes both
fail at the creating call. Hole and index faults still name the read.
The retained Tracker test now reaches the replacement method at
48 bytes in VM, keeping the old closure and returning 120. Its exported
native argument still needs a managed conversion. At 47 bytes even
the original closure and owner cannot both fit.

Local checks covered 97 focused VM tests and 27 cancellation cases
including Host ingress, reentry, shared cells, retained callbacks,
watch reconstruction and parked roots. The [component fixture](../crates/kagari-runtime/tests/fixtures/compact-frame-values.kgr)
forces collection at the receiving entry, checks both active roots and
cleared positions, then attempts an incomplete overwrite. A larger
alternative forces the entire type to stay managed. A small Result that
first needs a wrapper on exit reports allocation failure at ReturnRef.
Both feature modes passed the three stripped layout and publication
checks, retained async reads, 27 Cranelift checks, 76 JIT integration
cases and 22 LLVM checks including execution and Windows linking.
Additional checks covered source VM resume, two source-free overflow
modes, 11 counter/tiering tests, 20 verifier tests and five each for
logical layouts and graph validation. Eighteen reservation, root,
range, tail and segment checks passed. The 170 call controls passed,
with 14 affected transfer probes repeated after final changes. The four
repository checks passed. Workspace tests and other platforms remain CI
work.

**P0-4 — Expansion, escape and allocation sinking (2026-12-18).**
The [working graph](../crates/kagari-codegen/src/compact/graph.rs)
owns one candidate per wire body. The [inliner](../crates/kagari-codegen/src/compact/graph/inline.rs)
uses the canonical batch for every expansion. A unique closing definition
through copies or an exact supplier can expose a callee after a factory
returns. Dynamic joins keep ordinary dispatch. Rank loop sites and
aggregate inputs before smaller costs. Bound depth at four, recursive
unfolding at two levels, and total growth at 256 by default. Charge
snapshots, edges, joins, temporary bytes and analysis work separately.
Discard an unsupported edit. Missing targets and rebindable calls keep
their original operator. A current-only proof retains the original
body for the general entry.

[Go 1.25.5](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/inline/inl.go#L169-L266)
bounds inline work by traversing the callee.
[Rust 1.91](https://github.com/rust-lang/rust/blob/1.91.0/compiler/rustc_mir_transform/src/inline.rs#L1104-L1158)
remaps MIR blocks, locals and source scopes when cloning a call.
Kagari [splits the caller](../crates/kagari-codegen/src/compact/graph/inline/splice.rs)
and connects every normal exit with typed join arguments. Keep the
actual Compact word, caller chain and independent arguments for each
scope. Native cancellation keeps call and latch polls, including the
distinct increment and taken-edge origins for a fused loop. Retire a
staged window only on successful return. A nested terminal failure
can unwind a private scope. A collecting operation needs a physical
frame and publishable live roots. Verify these conditions after edits.

[Graal VM 25.0.1](https://github.com/oracle/graal/blob/vm-25.0.1/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L630-L643)
tracks virtual state and limits [merge work](https://github.com/oracle/graal/blob/vm-25.0.1/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L1210-L1247).
Kagari has no deoptimization snapshots. Follow one [fresh identity](../crates/kagari-codegen/src/compact/graph/escape.rs)
through copies. Initialize fields in argument order, replace reads and
writes with SSA definitions, and carry independently mutable fields
around loops. Keep separate object identities physical at joins. Reject
Host checks, unresolved uses and unpublished roots across collection.
Recompute flow, intervals and guards on the changed body. Field reuse
and loop motion use the resulting graph and selected call effects.

For example, the [index](../benchmarks/tests/fixtures/jit-keys.kgr)
can test two coordinates before storing a key in two places. A
[total prefix](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
can bypass the consumer only under its frame check and only if an
[allocation moves](../crates/kagari-codegen/src/compact/graph/escape/sink.rs)
to the corresponding residual path. On rejection the graph runs the
matching polls and clears the unused physical home. On acceptance
the original producer and consumer own the allocation, publication,
identity, collection, faults and polls. Evaluated arguments are reused.
This conservative scheme can repeat total field reads and arithmetic.
It cannot cross a write, fault, observable call or another allocation.

**Deletion.** Removed the verifier expression builder, `ScalarExpr`,
`InlineAction`, interpreter action dispatch and conditional exits. The
VM admits each ordinary child. Removed the old projection substitution
pass, object/guard proofs, Cranelift selection, placement, speculative
region emitter, recursion worker, `InlineLoop` and specialized field and
guard entries. P0-3 already removed `Field.prior`. No equivalent VM
instructions or private argument conventions replace them.

**Matched controls.** Same Apple M1 Max, Rust 1.100.0, Cranelift 0.137.1,
default Cargo release parallelism, `jit-call-controls`, warm file cache,
checked arithmetic, default GC. Compare `af800cc6c` (A+), P0-4 with
`KAGARI_JIT_NO_INLINE=1`, and P0-4 ordinary. Release worker SHA-256
`881f592b4165ff006bd7f0f3e7fd90f1efc44e964fc4821a1c919d6586cc5c57`.
Four serial fresh processes per arm in varying order. Medians of process
medians. [jit-calls](../benchmarks/README.md#surviving-jit-calls) used
the same stripped public functions, six warmups and eleven samples.
The [two recurrences](#na05-fast-path-review) expose the recursive body
directly as the public entry. Times in µs, link includes eager JIT
after verification, text in bytes. Counts include the outer entry from
a separate `jit-dump` build.

| Input | A+ warm | Off warm | On warm | Off/on link | Off/on text | Off/on entries |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| fib(23) | 72.99 | 524.35 | 269.65 | 935/3592 | 1080/4232 | 92735/30965 |
| leaves(32) | 11.09 | 70.00 | 34.88 | 939/3545 | 1088/4264 | 11683/4247 |
| keys(50003) | 266.51 | 559.66 | 234.53 | 2901/4293 | 3660/4504 | 150010/25001 |
| keys(-50003) | 134.54 | 514.65 | 101.13 | 2835/4227 | 3660/4504 | 150010/1 |

The recursive expansions still admit each surviving call and preserve
checked operations and status edges in the copies. They cost more text
and preparation than the retired scalar tree worker. The general policy
cuts execution time relative to off on both inputs. Verification took
139–159 µs for the recurrences and 385–428 µs for keys. Mixed keys
used 62,506/25,003 objects off/on. All rejected used 50,006/3. Only
original constructors needed Runtime. In the [game tick](../benchmarks/examples/game_tick/main.rs)
`jit 2 512 2000 42` all scores and final states matched Rust. Discard
200 ticks. A+/off/on medians were 12.10/12.19/5.75 µs per pair, with
load and bind 10.41/10.47/11.38 ms. Full-size `awfy jit full 3 7 10`
gave List 44.08/48.53/43.99 and CD 60.76/84.68/70.69 ms.

CD still makes physical calls to twelve coordinate factories and eight
recursive sites. The expanded predicate spans 39 blocks at approximately
194 growth units. Copying it at eight consumers exceeds the shared
budget. The [previous field ABI](native-runtime-workloads-plan.md#w5-guarded-direct-arguments-2026-12-17)
could pass those coordinates to a different signature. Do not restore it.
With inlining off/on a checked metrics run reported 26,427,580/6,496,468
private calls, 3,337,072/3,282,844 allocations and 664/654 collections.
Under a 4096 B heap mixed keys still had 62,506/25,003 objects and
505/201 collections. This leaves observable space and execution costs
for workloads with repeated large predicates.

The P0-1 light screen (two warmups, three samples per full input)
remained fully native on all 14 JIT cases. With expansion disabled,
direct took 62.17 µs against called CLIF 46.59 µs. Eager installation
of the shared call fixture took 22.36 ms with expansion and 19.48 ms
without. The retained and fresh handler took 4439/4186 ns (1.060×).
Plain before-update 5000-call loops took 2480/5174 ns with cancellation
off/on. Remaining physical cancellation exclusions are P0-5 work.

Four paired stripped VM controls against the P0-1 input worker with
its original multiword paths gave direct 2.700×, pairs 1.963×, tuples
2.327× and mixed 2.587×. The P0-2 single-word reference was
1.037/1.330/1.977/1.748×. The VM now admits 50,004 or 150,010 frames
including the outer call, even for tiny helpers. Verification and
link medians were 7.12–7.16 and 1.30–1.31 ms. At 101 and 50,003
iterations there were zero allocations (one 16 B player for mixed),
including with the exact heap allowance. The separate dynamic array
control allocated 1000 arrays and took 7–8 collections at 4096 B.
The direct VM regression thus includes the newly mandatory handoff
and return. Keep typed frames and the retirement of the evaluator.

**Local coverage.** Shared graph, authenticated projection, compiler
field checks, VM mutations, nested cancellation, actual JIT in default,
cancellable and counted modes, stripped input, async retained reads
and the existing LLVM IR, execution and cross-link samples. All 112
[call probes](../benchmarks/tools/jit_calls.py) checked their requested
routes. Known forwarded captures now eliminate storage. Joined closures
and a mutable captured cell returned by a factory keep the dynamic
call. The disabled-inline arm requires the ordinary machine calls.
Both cancellation builds passed 26 Cranelift checks, 76 SDK checks
and 22 LLVM samples each. Structure, formatting, workspace Clippy and
diff checks passed. Across Rust and Python sources, including tests,
this step removed 2,669 net lines. Full workspace tests and other
operating systems remain CI scope.

**P0-5 — Shared representation lowering and two calling conventions (2026-12-18).**

[Physical lowering](../crates/kagari-codegen/src/compact/physical.rs)
consumes the rewritten graph after expansion, scalar replacement,
load motion and renewed guard proofs. Each surviving instruction
requests a sequence of target primitives directly. This avoids a
second graph of machine operations. As in Rust 1.91's
[checked rvalue](https://github.com/rust-lang/rust/blob/1.91.0/compiler/rustc_codegen_ssa/src/mir/rvalue.rs#L928-L946)
and [builder interface](https://github.com/rust-lang/rust/blob/1.91.0/compiler/rustc_codegen_ssa/src/traits/builder.rs#L163-L222),
the common layer selects a checked operation and the emitter supplies
its machine result and overflow bit. Kagari also has to preserve the
original failure PC, the committed prefix of managed writes and
the installed integer policy. Carry integers at the language width
inside the operation. Extend only successful results to their carrier.
Both [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/emit.rs)
and [LLVM](../crates/kagari-codegen-llvm/src/function/emit.rs) translate
the same [numeric decisions](../crates/kagari-codegen/src/compact/physical/numeric.rs).

For example, an indexed store of `Some(i64::MIN)` receives the evaluated
index and payload once. [Common access lowering](../crates/kagari-codegen/src/compact/physical/access.rs)
checks the entire index against the length unless the graph has already
proved the bound. This follows the division between proof and access in
[Go 1.25.5](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssagen/ssa.go#L4813-L4855).
A wide element stores eight unaligned bytes and an ordinal plus one,
with no transfer between them. For a Buffer read, zero in the code
byte means a vacant position. Bounds precede vacancy. A miss uses
the original operation and operands. An Array read never treats its
first variant as vacant. Reference writes retain their admission
checks. The offline producer has no installed Buffer binding and
keeps the original Native call there. Its verified Array accesses
use the same decomposition. Packed fields and array codes use
[one enum implementation](../crates/kagari-codegen/src/compact/physical/enumeration.rs).
This removed the two backend enum and numeric implementations,
duplicate address and check sequences, and the Cranelift `EnumValue`,
`packed_joins`, `returned_variants` and `pending_branch` paths.

[One schedule](../crates/kagari-codegen/src/compact/physical/call.rs)
computes frame exposure, stack reservation order, physical admission
and ordered inputs. The public C entry remains `JitEntryFn`. Internal
calls pass the same logical prefix, explicit arguments and any reply
area. A register-only leaf omits bank state. The control word reserves
zero for unpublished success, bit 31 for failure and the upper half
for the status or successful root home. Terminal successes carry the
return PC plus one. This also represents a positive Runtime failure
without confusing it with a root. Cranelift Fast and
[LLVM 22 fastcc](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/docs/LangRef.rst#L304-L313)
assign their own locations within a compiled image. Keep the existing
offline scalar admission boundary. The LLVM-only planner is gone.
P0-4 already removed the specialized field and guard entries.

[Polls](../crates/kagari-codegen/src/compact/graph.rs) survive an
installed Native operation, a substituted range call and an expanded
call. Hash keeps its two checks. A taken fused edge retains its separate
origin. On a requested cancellation a register-only callee returns
the terminal status to the nearest real frame. That frame publishes
its ancestors and restores the original failure site. The Runtime
checks the sticky token before accepting that status. No result or
return PC is published on the failed edge. A framed
slow poll still publishes roots before the hook. Keep P0-1's single
byte read and its stronger Cranelift ordering. Only an actual Host
walk needs the transitive capture checks. Installed operations, method
rows, closure tags, stack credit and old-code bindings are now
independent of this switch.

[Interface linking](../crates/kagari-runtime/src/code/interfaces.rs)
resolves each supplier, its ancestry and targets once. The native
row array projects this same relation. Removed the second method
linker. A cold old loop still reads adopted slots. A hot old loop
submits its defining body and newly selected callees to the
[engine's shared compiler](../crates/kagari-runtime/src/compact/jit.rs).
One queue serves tiering and retained work. Its jobs hold weak
destinations. No worker owns actors, old capture values or publication
leases. A changed supplier or adoption cannot reuse the old expansion.

**Independent review and corrections.** The P0-5 read-only audit
found four gaps. A [managed return](../crates/kagari-runtime/src/vm/tests/jit/groups.rs)
could overwrite a parked caller before the last fallible conversion.
Use the same verified destination for the suspended root mask and
the full commit. An invalid wrapper now leaves both banks and the
caller PC untouched. The test forces a collection while the incoming wrapper
and previous output are live. The same conversion handles the
[Native interface](../crates/kagari-runtime/src/vm/tests/interfaces/native.rs)
path without a script child.

Retain the callee’s component identity through the [scope mapping](../crates/kagari-exec/src/jit/working.rs).
In [two expansions](../crates/kagari/tests/fixtures/embedding/jit/inline-components.kgr)
of one child, even a scalar-only parent can recover both pair
declarations. A substituted `u64` tag cannot stand in for a `u64`
payload. The original input keeps a four-field tuple beyond the
transport budget. Its construction follows the same retention rule
as the VM, so an unobserved tuple can now reach shared scalar
replacement. Actual JIT execution of the stripped fixture needs no
heap allocation. The diagnostic test fits two unoptimized copies
under an explicit 2,048-unit limit. The execution uses the default.

Expansion spends the greater of the existing call cost and the
added instructions plus join inputs. Static selector data, type
records and snapshot bytes consume work and temporary storage.
Charging those bytes as executable operations as well initially
changed four private entry counts. Keeping the measures separate
preserves their original assertions. Scalar replacement and sinking
also debit the positive structural delta, including new root homes,
copies and join rows, even with zero inline depth. A failed debit
discards the candidate. The [budget test](../crates/kagari-codegen/src/compact/graph/tests.rs)
checks the exact three-unit boundary and zero growth.

**Boundary found by the exit run.** The first implementation of
`Emit` required every scalar input and result to travel as integer
bits. That is a legal representation for the [offline producer](llvm-aot-design.md#la01-ieee-operations-and-constant-references).
It forced a pair of bank transfers at every use and definition of
a floating value in typed CLIF. For `x * y`, a floating register
went into a general register and straight back before the multiply.
The resulting AArch64 code kept those moves.

An initial full run with release worker
`a1e0a6edbb890958aa321cb46d487e21dda9bbcbb1bfc2a2f1d2f0b559d8ebc0`
reported 345.25 ms for Mandelbrot and 108.22 ms for NBody, with
JIT/Java 2.796 and JIT/Go 2.238 overall. Both loops passed the
oracles and native routing checks. In a separate `jit-dump` run,
the post-lowering CLIF for wires 2 and 20 respectively contained
82 and 304 bitcasts. These counts include boundary operations.

The common interface now distinguishes scalar arithmetic from
[raw transfers](../crates/kagari-codegen/src/compact/physical/memory.rs).
Each target keeps its SSA representation. The same two functions
now have 0 and 40 bitcasts, respectively. The primitive operations
and rounding policy remain unchanged. Moving a 32-bit
float through an installed Buffer and then a Compact Array
[preserves both signed zero and a NaN payload](../crates/kagari/tests/compact_jit/variants.rs).
All four engines ran again after this change. The exit tables below
use only the corrected run.

**Independent follow-ups (off the P0 critical path).** Track MIR
`Terminator::Switch` and loop reconstruction, dense numeric dispatch IDs,
explicit Native `Guard` intrinsic metadata, per-body debugger exclusions and
the macOS-only ARM64 interpreter segment separately at their existing owners.

**Exit rule.** Apply [NA05-E](#na05-e-workload-and-regression-acceptance)
at every checkpoint. Preserve stripped VM, actual JIT and supported LLVM
semantics. Include non-inlined calls and cancellation-enabled controls.
Each step must delete its targeted obsolete paths upon passing its controls.
The [P0 exit controls](#p0-exit-controls) cover both A+ interpreter
baselines, the independent review of all six checkpoints and the
14-case [three-way protocol](../benchmarks/suites/awfy/go/README.md#comparison-protocol).
Use the [scorecard](#scorecard) ratios from process medians for
subsequent comparisons with this pre-Route B baseline.

Run [NA06 regression checks](#na06-llvm-integration) on affected shared
contracts. Track unavailable platform checks at their owner. LA owns
new LLVM deployment evidence.
The order above schedules work across plans. VL1–VL4 retain their own
exits and combined NA09 acceptance. The [scorecard](#scorecard) governs
NA07 synchronous and NA09 final results. Keep the tiered Host budget and
CLI follow-up separate from eager JIT attribution.

##### P0 exit controls

**Local method (2026-12-18).** Same Apple M1 Max, macOS 26.6.2
arm64, 32 GiB, Rust 1.100.0 and Cranelift 0.137.1 as P0-1. Use locked
release, default build parallelism, a warm Cargo target, checked
arithmetic, automatic GC and no tracing. One timed process at a
time. Rebuild the P0-1 controls with `jit-call-controls` and repeat
`embedding_jit` with `kagari/cancellation`. These two builds took 11.83
and 9.17 s after the default worker. SHA-256 in order for
`kagari-bench`, `raw_cranelift`, `embedding_jit`, then its cancellable
build.

```text
d2b10533206aef2f1c2f1a6fc443e84c12c6e516d37825a303c77f5c91b76489
06df62924b79d0524e834fe9b7b1c905603c626b7afc1f44b650b152d9a53049
9341f3d57e5f1e8e161e6051ddc745c348d963c8188cb49bcb9d50ac3d38a9d4
17c6f752919e11bd33f118b16099d0a886de4235efa9b958a97e6c46357bcdd4
```

**VM and native transport.** The stripped [calls fixture](../benchmarks/tests/fixtures/jit-calls.kgr)
compiled in 218.3 ms. All workers read the same 16,416 bytes (SHA-256
`590a461abf675b81a770bca4ca6a6a4d8652f2f52fb938f73fc4ad7ffb22b838`).
Repeat P0-2's 50,003 iterations with four fresh AB BA BA AB pairs,
20 ms calibration, six warmups and eleven samples. Report median
process medians in ms. Original multiword is 1.000 in each pair.
P0-2 ratios are the original recorded pairs. The last column divides
this run by P0-2's recorded times, an unpaired comparison.

| Work | Original VM ms | A+ VM ms | P0-2 / original | A+ / original (paired range) | A+ / P0-2 |
| --- | ---: | ---: | ---: | ---: | ---: |
| direct | 0.660 | 1.792 | 1.037 | 2.715 (2.697–2.751) | 2.682 |
| Option i64 | 5.089 | 10.031 | 1.330 | 1.973 (1.958–1.975) | 1.511 |
| tuples | 5.329 | 12.542 | 1.977 | 2.353 (2.337–2.371) | 1.210 |
| mixed | 5.522 | 14.267 | 1.748 | 2.582 (2.546–2.597) | 1.491 |

VM verification took 7.16–7.28 ms and linking 1.31–1.34 ms across
the four rows. At 4 KiB the Option run took 10.031 ms (1.972 paired).
Both cancellation builds of the separate diagnostic worker executed
50,004 or 150,010 VM frames.
At 101 and 50,003 iterations, direct, Option, nested and tuple work
required no allocation even with a zero-byte heap. Mixed used only
the original 16-byte player. Forcing a real two-element array on
every iteration allocated exactly 1,000 arrays (32,000 bytes) at
1,000 iterations, with 7–8 collections per invocation at 4 KiB.

All four VM times exceed the 1.10 investigation line. Repeat P0-2A's
two-order `keep<T>` control with 0/1/3 forwards. Option costs
15.83/43.57/105.31 ns per element originally and 18.31/106.93/216.05
now. Tuple costs 15.82/44.29/111.79 and 18.33/100.39/209.33.
The difference grows with forwarding depth while allocations stay
zero. Even a scalar call now admits a frame. A wide call moves
component windows and commits a complete result at each return.
Keep the single type-driven layout and the evaluator retirement.
Any further VM work should measure the general frame operations.

| Stripped JIT | Ordinary µs | Paired vs original | No expansion µs | Paired vs original no expansion | Unexpanded private calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| direct | 22.43 | 1.432 (1.430–1.450) | 62.21 | 1.231 (1.228–1.232) | 50,003 |
| Option i64 | 46.66 | 1.199 (1.199–1.201) | 139.79 | 1.000 (0.993–1.000) | 150,009 |
| tuples | 31.16 | 1.000 (0.999–1.000) | 126.82 | 0.961 (0.960–0.962) | 150,009 |
| mixed | 69.97 | 1.286 (1.284–1.287) | 178.54 | 1.095 (1.095–1.095) | 150,009 |

For direct, median verify/link was 7.13/22.35 ms, 24,836 native
bytes. With `KAGARI_JIT_NO_INLINE=1` it was 7.13/19.57 ms, 27,228
bytes. The original control also disables its old summary and
region optimizations. Against the same called
`raw_cranelift none --increment --latch`, four process pairs
gave 62.173/46.534 µs, 1.336 (1.334–1.344). This exceeds the
later surviving-call scorecard target. The private edge carries
the uniform failure test and origin. Keep the surviving call and
record its cost. In both modes the [112 probes](../benchmarks/tools/jit_calls.py)
with `jit-dump` agree on every count. Without expansion, interface
getter and writer each enter 50,003 private targets, the wide
closure enters 50,004 and the forwarded one 50,005. These and the
four rows above have no Runtime call helper. They distinguish
surviving transfer from allocation elimination.

A separate diagnostic dump of the unexpanded direct loop preserved
the call at word 5 and the taken latch at word 8. The arm64 caller
had zero atomic loads with cancellation off and one `ldarb` at each
of those two sites with it on. Both indirect calls were on the
cold branches. Both runs counted 50,003 private entries with zero
poll callbacks, published chains or managed allocations. The
instrumented caller occupied 236/352 bytes and its child 56/56.
These text sizes include diagnostic counters.

**Cancellation and adoption.** Run [embedding_jit](../benchmarks/README.md#jit-isolation-controls)
and its `--reload` mode separately. Pair off/on in AB BA BA AB
order and reverse the actor order on runs two and four. Fresh
processes, 10 ms calibrated batches, three warmups and eleven samples.
Times in ns. Ratios are medians of within-pair ratios.

| Work | First / second ns | Ratio (range) |
| --- | ---: | ---: |
| plain direct loop, on / off | 3318 / 2472 | 1.342 (1.337–1.345) |
| plain call loop, on / off | 5175 / 2487 | 2.081 (2.075–2.088) |
| scoped read, on / off | 250651 / 245522 | 1.023 (1.011–1.025) |
| old / fresh handler, off | 4289 / 3872 | 1.106 (1.074–1.115) |
| old / fresh handler, on | 5731 / 5587 | 1.026 (1.026–1.038) |
| old / fresh single entry, off | 302 / 155 | 1.949 (1.915–1.976) |
| old / fresh single entry, on | 335 / 191 | 1.753 (1.734–1.761) |
| live / fixed loop, off | 2478 / 2408 | 1.029 (1.028–1.036) |
| live / fixed loop, on | 5178 / 5115 | 1.012 (0.984–1.012) |
| current loop with old state / fresh, off | 3875 / 3874 | 1.000 (0.999–1.001) |
| current loop with old state / fresh, on | 5580 / 5580 | 1.000 (1.000–1.000) |
| repeated / once loop, off | 3872 / 3872 | 1.000 (0.997–1.002) |
| repeated / once loop, on | 5580 / 5580 | 1.000 (1.000–1.000) |
| unrelated / repeated loop, off | 3880 / 3872 | 1.002 (0.998–1.004) |
| unrelated / repeated loop, on | 5580 / 5580 | 1.000 (1.000–1.000) |

Both warm 5,000-call handlers meet the 1.20 budget. The off-mode
ratio is higher than the historical 1.027. The cost of a short
retained entry remains visible. Across the four kernel medians,
unused Host registration before adoption ranged from 1.000 to 1.005 with
cancellation off and 0.989 to 1.001 with it on.

Off/on source export of v1 took 60.74/61.36 ms. Median times were
9.63/10.30 ms for initial JIT load and
11.18/12.09 ms for first update preparation. Publication took
90.10/88.10 µs. The first current call took 16.52/13.71 µs and
the second 250/333.5 ns. The cold old handler took 14.31/17.50 µs
including entry, about 2.86/3.50 ns per iteration at 5,000 calls.
The [gated publication test](../crates/kagari/tests/compact_jit/tiered.rs)
counts two Runtime entries while four cold adopted calls execute
privately. The diagnostic reload run reaches two physical entries
from 5,002 in both modes. Its wait includes scheduling and sampling.
The independent tagged check distinguishes the old and new final
additions. Only ordinary inner calls rebind.

**Local verification.** Both cancellation modes passed the Cranelift
compact checks (26 each), actual JIT SDK suite (77), composition
suite (20), LLVM IR, execution and link checks (22) and static package
checks (3). Use LLVM 22.1.8 and put the matching `lld-link` on PATH
for SDK publication. Setting only the example's linker variable
initially failed executable lookup. The affected cases passed on
rerun. After the audit, reran the two JIT and LLVM suites and the five
composition cases covering layout and linked replacement. Sampled
15 shared graph and proof tests, 20 bytecode checks,
five layout tests, Runtime roots, pressure, borrowing, back edges,
driver cleanup, queue publication, async and retained workloads.
The entry-count run also checked the surviving cold slots under
observation. Structure, formatting, workspace all-target Clippy
and diff checks passed. Windows x64 objects were cross-linked.
Actual Windows execution, other platforms and full workspace tests
remain in CI.

###### Checked AWFY baseline for Route B

The 2026-12-18 run used P0-5 revision `465dd6d58` with a clean
working tree. The final amendment changes only documentation.
The measured Git trees for `crates` and `benchmarks` are
`544a3519c0a627a28cc71b6d94cb740d57a79f54` and
`153f91afc15c31887d1c1b8757bc5f4551e7ecbd`.
Use the same host, Rust toolchain and release profile as the controls
above. Build the default worker without diagnostic features. This
enables Kagari source, JIT and stdlib. Cancellation is off. Each Kagari case
uses checked arithmetic and normal collection. The release build took
10.33 s. SHA-256 for both VM and JIT was
`5d62716ab24645b29859b28e0e13a9f441132e8226eea087dae8cc91f44ede0d`.

```sh
uv run python scripts/bench.py run awfy --full --engines vm --runs 3 --warmups 30 --samples 11 --overflow-checks on
uv run python benchmarks/tools/go_awfy.py --java target/release/kagari-bench
```

Run VM first, then the [three-engine rotation](../benchmarks/suites/awfy/go/README.md#comparison-protocol).
Timed processes run serially. Use [all official arguments](../benchmarks/suites/awfy/cases.csv),
including the 50 additional Havlak recognition passes, and the same result
checks in each round. Each case gets a fresh process per engine
and round, 30 warmups and 11 checked samples at one invocation per
sample. Go, Java and Kagari JIT each occupy each position once.
A separate actor probes routing before JIT warmup. VM probes use
round one. All 42 JIT probes executed only native script frames.
All 14 VM probes executed only interpreted frames. The 168 processes
supplied 1,848 validated samples.

Use [upstream AWFY](../benchmarks/upstream/awfy/README.md) at
`6ef79b27` and Zulu OpenJDK 17.0.7+7 HotSpot with `-Xss16m`
and JVM defaults. Warmup alone cannot establish C2 compilation or
convergence. Go 1.27.3 targets darwin/arm64 v8.0 with its default
scheduler and collector and one benchmark goroutine. Use the ordinary
[Go layouts](../benchmarks/suites/awfy/go/README.md#differences-that-affect-attribution).
For example, Storage uses three-word slice descriptors and JSON can
share substring bytes. Java and Go integer overflow wraps. Kagari
keeps its checks. These differences constrain comparisons of generated
code, allocation and GC costs.

The fixture, harness and upstream digests match the P0-1 light
screen. That screen used fewer warmups and samples, so it supplies
only an unpaired comparison. The official harness spent 0.11 s
checking the warm release build and 2.00 s compiling all 14
uncached Compact artifacts with four preparation processes.
They exited before timing. JIT then reused the same 14 stripped
artifacts after digest checks. The Java class cache was warm.
The Go build used `go build -trimpath` and took 0.21 s.
VM workers took 1,583.00 s. The three-engine workers took
235.93 s. Both wall times include warmups and startup,
which are excluded from the sample medians.

SHA-256 values in order for the workload and harness, pinned
upstream inputs, Java compilation cache key and Go binary.

```text
3540ee5c7414ee757143781bc482dcbb50eacea43208e5717ff1d09b2b1ca21d
f600cd675ced5569228574199d6720fcb411fc0f7c77218f20ae15f5fb2d2b37
42e9ad6ab33c41fc44ea9845e0084fc02e07b1884b4c9ed79b0a1c386e2baff5
d7960e9093b5596b5aa58b4e0e7f662c55a9d37500efe8ec5f54369050ada7ea
```

Milliseconds are medians of the three process medians. Parentheses
show the minimum and maximum process medians. All reported ratios
use the unrounded values.

| Case | VM | CLIF JIT | HotSpot | Go |
| --- | ---: | ---: | ---: | ---: |
| sieve | 313.25 (312.86–313.57) | 28.22 (27.88–28.68) | 31.55 (31.09–32.39) | 26.91 (26.90–26.91) |
| mandelbrot | 187.29 (186.99–187.51) | 38.69 (38.67–38.72) | 37.70 (37.69–37.87) | 36.48 (36.46–37.38) |
| nbody | 391.23 (391.12–391.39) | 20.59 (20.58–20.60) | 14.92 (14.92–14.93) | 41.39 (41.38–41.45) |
| queens | 617.41 (617.23–617.71) | 23.81 (23.80–23.86) | 11.15 (11.05–11.19) | 10.13 (10.13–10.15) |
| permute | 818.12 (816.13–834.14) | 42.38 (42.33–42.41) | 17.30 (17.26–17.82) | 18.77 (18.71–19.21) |
| list | 667.31 (665.45–702.05) | 45.78 (45.73–45.91) | 17.41 (17.39–17.75) | 17.27 (17.25–17.27) |
| towers | 1006.76 (1005.95–1009.34) | 27.93 (27.74–28.00) | 17.39 (17.35–17.39) | 13.46 (13.46–13.47) |
| bounce | 609.68 (607.72–611.13) | 31.72 (31.52–32.06) | 10.94 (10.91–11.10) | 23.75 (23.59–23.84) |
| storage | 929.17 (928.41–931.82) | 119.67 (118.61–121.15) | 18.12 (18.10–18.24) | 217.88 (214.26–219.25) |
| json | 953.55 (953.52–962.60) | 123.11 (123.10–123.27) | 53.22 (53.20–60.81) | 14.76 (14.64–14.80) |
| richards | 1684.25 (1682.14–1685.14) | 52.83 (52.80–52.84) | 72.70 (72.69–72.72) | 44.75 (44.70–44.77) |
| deltablue | 664.70 (660.92–666.68) | 25.31 (25.29–25.32) | 11.47 (11.34–11.79) | 8.04 (7.89–8.13) |
| cd | 1675.17 (1671.33–1677.57) | 70.23 (70.12–70.38) | 25.11 (25.10–25.28) | 46.02 (45.92–46.20) |
| havlak | 2112.50 (2109.04–2114.28) | 144.71 (144.70–145.44) | 28.61 (28.55–28.98) | 66.85 (66.61–68.36) |

The [scorecard](#scorecard) columns divide process-median summaries.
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

The incoming light screen and this baseline have the same interpreted
probe counts on all 14 cases. For example, DeltaBlue visited
7,573,914 frames. The old observer already suppressed the interpreter
evaluator. Equal diagnostic frame counts therefore do not imply
equal work in unobserved execution. Relative to that screen, median
VM time increased by 16.0% geometrically. DeltaBlue (1.551),
JSON (1.354) and CD (1.345) show the largest differences. The call
and forwarding controls above isolate a cost of frame admission
and copying. They cannot apportion the full workload differences
between those operations, dispatch, heap work and collection.

Against the same light screen, unpaired JIT time increased by 7.6%
geometrically. List (1.693) and Permute (1.562) are the largest
increases. Both involve recursive calls. A separate `jit-dump` run
on the same artifacts with `KAGARI_JIT_METRICS=1` counted private
machine entries per invocation. With expansion off/on, List took
8,509,164/4,294,164 private entries, 46,501 allocations and five
collections in either mode. Permute took 18,738,633/8,659,633
private entries, 1,002 allocations and zero collections. Millions
of calls survive even after expansion. The matched controls above
isolate the cost of a surviving handoff. The two screens alone do
not establish how much of the difference comes from those calls.

The 2.010 / 2.208 / 2.079 JIT-to-Java ratios exceed the respective
NA07 micro, macro and overall targets of 1.30 / 1.80 / 1.50.
These numbers establish the pre-Route B baseline. The largest
Java gaps here are Storage and Havlak. The largest Go gap is JSON.
The three implementations differ in representation and allocation.
The measurements alone cannot assign these gaps to one pass.

###### Consolidation and review

Across all six checkpoints including A+, the two emitters shed
8,112 net source lines. Shared codegen gained
6,215. The full change added 17,902 and removed 19,714, a net reduction
of 1,812 lines against `6f55bfe19` or 1,905 against the incoming working
tree. Count Rust, assembly and Python including tests and benchmark
tools with `git diff --numstat --no-renames`. The incoming edits to
interface result handling and variant proofs contributed 93 net lines.
The table uses each commit's parent. Intermediate edits can cancel
between commits, so only the net column adds to the final diff.

| Checkpoint | Added | Removed | Net | Retired work |
| --- | ---: | ---: | ---: | --- |
| P0-1 | 1,972 | 411 | +1,561 | Bytecode-only renamer, hot poll callbacks, observation-wide exclusions |
| P0-2 | 3,092 | 2,700 | +392 | Separate VM group dispatch, transport and parallel body views |
| P0-3 | 2,479 | 5,044 | −2,565 | Countdown solver, backend ranges and invariants, adjacent field reuse |
| P0-2A | 2,178 | 384 | +1,794 | VM single-word assumptions for complete values, outgoing windows and parked roots |
| P0-4 | 4,917 | 7,586 | −2,669 | Scalar evaluator, specialized entries, recursive and region expansion, object placement plans |
| P0-5 | 4,415 | 4,740 | −325 | Backend representation logic, enum side tables, second method linker, cancellation exclusions |

The independent review after P0-2 verified the removal of the
parallel VM views and the fixes to graph and frame validation
before P0-3. The second independent review covered the full
change and A+, found the four gaps above and verified the corrections.
The final source check retained only the public C entry and a single
internal convention. Native projection actions describe component
transport at the C boundary. The VM uses the original Compact
operations with precomputed frame offsets. No grouped interpreter
dispatch or per-shape call entry was restored.

#### NA05-C post-consolidation performance repair

**P0-R closed, 2026-12-18.** The [R4 review](#p0-r4-bounded-acceptance)
kept the [P0 architecture](#na05-p0-mid-end-ssa-and-specialization-consolidation)
and stopped before P2b. The original investigation separated two costs.
A local `Some(i64)` and one passed through three calls both allocated
zero wrappers, yet the latter took about twice the original VM time.
The two largest JIT increases also appeared at different checkpoints.
The P0-1 and P0-5 screens used different sampling. Do not use their
difference as a gate.

1. **P0-R1, paired baseline.** Compare the saved input and P0-5 release
   workers with the [paired driver](../benchmarks/tools/awfy_pair.py).
   Require byte-identical stripped inputs, checked arithmetic, default GC,
   unobserved timing and full native JIT probes. Retain every official
   input, four alternating process pairs, 30 warmups and 11 samples.
   Record ratios in each pair separately from the scorecard. Repeat
   the frame, called-CLIF, cancellation and adoption controls.
2. **P0-R2, VM.** Separate frame admission, transfer, commit and dispatch
   from boxing. Investigate unnecessary re-derivation and duplicate moves.
   Keep the [one layout per application](value-layout-design.md#canonical-vm-frame-layout)
   rule, caller and child roots through the last fallible operation,
   checked cross-version boundaries and exact fault PCs. Check scalar
   and wide arguments, dual and exclusive roots, empty windows, growth,
   collection, parking, debugger, Host and native handoffs. Review the
   diff independently before the shared native work.
3. **P0-R3, shared native work.** Isolate the first changes to expanded
   control flow, checked operations and surviving calls. Compare expansion
   on and off, generated code, actual calls, faults, code size and
   preparation with independent inputs. Preserve the C entry, one logical
   internal handoff, work bounds, original polls and failure publication.
   The shared graph owns semantic decisions. Keep each backend a translator.
4. **[P0-R4, bounded acceptance](#p0-r4-bounded-acceptance).** Pair the
   local R3 and integrated workers on full VM and JIT inputs. Reuse
   verified Go and Java references separately. Keep the [P0 exit controls](#p0-exit-controls),
   the [stability checks](#na05-optimization-stability), source and stripped
   regression checks in both cancellation modes, existing LLVM coverage,
   zero wrapper growth for legal transfers and the 1.20 warm retained
   handler limit. Audit the final diff and code counts independently.
   Report outstanding costs and stop. P2b and NA06–NA09 stay separate.

Apply [NA05-E](#na05-e-workload-and-regression-acceptance) at each step.
Require evidence on a second workload. Keep the 1.10 VM microbenchmark
line for diagnosis. Remove any displaced path with its replacement.
No evaluator, shape dispatch, synthetic VM operation, private ABI variant,
target-side semantic pass, adjacent peephole or workload matcher may
return. Hold Compact, the iterator protocol and the assembly interpreter
fixed.

##### P0-R1 matched comparison

Use the saved P0-1 input (`dd101b69…`, including the working-tree
qualification in the [entry measurements](#na05-p0-mid-end-ssa-and-specialization-consolidation))
as A. Use the [P0-5 control](#p0-exit-controls) (`d2b10533…`,
code and benchmark trees at `0285f40fb`) as B. Both use
`jit-call-controls` with no override set for AWFY. Keep the same M1 Max,
Rust, release and default parallelism as the exit controls. Exclude
builds, route observations, startup and warmups from execution.
The [production run](#checked-awfy-baseline-for-route-b) used a
separate default-feature binary.

```sh
uv run python benchmarks/tools/awfy_pair.py "$A" "$B" --full --engines vm,jit --runs 4 --warmups 30 --samples 11 --overflow-checks on
```

Alternate AB and BA by round and case. Use a fresh process per
case, engine, worker and round with one checked invocation per sample.
The process statistic is the median of the eleven samples. Times are
medians of the four process statistics. Compute the median and range of
the four B/A ratios within rounds before computing equal-weight geometric
means across cases. Keep the ratio of time summaries for the scorecard.
Below one favors B. Use these same definitions for the exit pairs.

Both worker digests matched. The original had 14 cache hits. Four
preparation workers built all 14 B artifacts before timing. Source and
stripped bytecode digests agree case by case. All 224 processes
completed in order with 2,464 verified samples. Separate probes
reported 28 interpreted-only VM and 112 fully native JIT runs.

| Case | VM A / B ms | Paired VM B/A (range) | JIT A / B ms | Paired JIT B/A (range) |
| --- | ---: | ---: | ---: | ---: |
| sieve | 312.81 / 311.99 | 0.997 (0.992–1.003) | 33.78 / 27.79 | 0.822 (0.822–0.831) |
| mandelbrot | 187.11 / 187.02 | 1.000 (0.999–1.000) | 38.52 / 38.70 | 1.005 (1.004–1.005) |
| nbody | 375.55 / 390.67 | 1.041 (1.037–1.049) | 20.06 / 20.59 | 1.027 (1.026–1.027) |
| queens | 514.26 / 619.30 | 1.207 (1.189–1.208) | 22.83 / 23.80 | 1.043 (1.042–1.047) |
| permute | 630.15 / 823.16 | 1.307 (1.304–1.310) | 26.24 / 42.37 | 1.617 (1.568–1.626) |
| list | 566.35 / 651.74 | 1.152 (1.137–1.157) | 25.91 / 45.71 | 1.764 (1.752–1.771) |
| towers | 798.13 / 1005.38 | 1.260 (1.256–1.269) | 25.50 / 28.05 | 1.100 (1.085–1.113) |
| bounce | 520.39 / 612.66 | 1.177 (1.175–1.186) | 22.64 / 31.77 | 1.406 (1.380–1.412) |
| storage | 783.99 / 934.99 | 1.193 (1.187–1.197) | 118.24 / 119.41 | 1.016 (0.981–1.032) |
| json | 668.98 / 957.70 | 1.431 (1.427–1.454) | 115.95 / 123.13 | 1.062 (1.046–1.067) |
| richards | 1387.98 / 1681.18 | 1.213 (1.208–1.215) | 48.34 / 52.84 | 1.093 (1.092–1.095) |
| deltablue | 390.50 / 666.75 | 1.708 (1.699–1.719) | 23.06 / 25.35 | 1.099 (1.099–1.191) |
| cd | 1181.70 / 1677.05 | 1.419 (1.416–1.422) | 57.08 / 70.11 | 1.228 (1.227–1.229) |
| havlak | 1785.76 / 2115.19 | 1.185 (1.177–1.188) | 135.12 / 144.77 | 1.072 (1.070–1.075) |

| Group | Paired VM | VM scorecard | Paired JIT | JIT scorecard |
| --- | ---: | ---: | ---: | ---: |
| Micro | 1.143 | 1.143 | 1.165 | 1.164 |
| Macro | 1.379 | 1.378 | 1.109 | 1.109 |
| All | 1.222 | 1.222 | 1.145 | 1.144 |

The increases exceed the earlier unpaired 16.0% and 7.6%. The
largest VM changes are DeltaBlue, JSON and CD. The largest JIT
changes are List, Permute and Bounce. Even the low end of each
range exceeds 1.37. Sieve improves in the JIT. Keep its checked
bounds proofs as a control. The observed route only answers which
engine ran. It cannot establish equal call counts in unobserved
execution.

**Matched boundary controls.** Repeat the [exit protocols](#p0-exit-controls)
with the same stripped 16,416 bytes and four AB BA BA AB pairs. B
compiled the source in 210 ms. VM verify/link took 7.12–7.25/1.31–1.32 ms.
For JIT direct, verify/link/text were 7.18/22.43 ms and 24,836 bytes or
7.17/19.55 ms and 27,228 bytes with expansion disabled. Disable both
summary and region expansion on A and set `KAGARI_JIT_NO_INLINE=1` on B.

| Input | VM A / B ms | VM paired B/A | JIT B µs, on / off | JIT paired B/A, on / off |
| --- | ---: | ---: | ---: | ---: |
| direct | 0.646 / 1.744 | 2.701 | 22.49 / 62.17 | 1.437 / 1.230 |
| Option i64 | 4.995 / 9.863 | 1.968 | 46.69 / 139.77 | 1.199 / 1.000 |
| tuples | 5.230 / 12.297 | 2.353 | 31.18 / 127.40 | 1.001 / 0.964 |
| mixed | 5.968 / 14.018 | 2.370 | 69.96 / 178.54 | 1.285 / 1.094 |

Mixed VM varied from 2.081 to 2.595. At 4 KiB the Option pair was
4.992/9.846 ms. With zero, one and three generic forwards, Option on
A took 15.83/43.59/105.40 ns per element and B took 18.32/106.95/216.08.
Tuple took 15.85/44.22/110.40 and 18.32/100.23/211.85. B's diagnostic
invocations showed zero allocations and exactly one outer frame plus
one per forward.

Called CLIF took 46.562 µs against 62.182 µs for B with expansion off
(1.335, range 1.335–1.337). Cancellation on/off for plain direct and
call loops was 3,320/2,475 and 5,178/2,479 ns. Old/fresh handlers took
4,276/3,874 ns off (1.105, range 1.100–1.138) and 5,734/5,592 ns on
(1.026, range 0.996–1.057). The single-entry ratios were 1.972 and
1.751 respectively. Keep the 1.20 gate on the warmed handler.

**Independent VM contrast.** Keep `Some(n)` live across a scalar sum
and match it once after the loop. Produce the saved value in a
separate call with `None` for negative inputs. Compare `i + 1`,
`inc(i)` and `step(i)` with an extra return for a negative argument.
Only the measured nonnegative inputs are equivalent. Use the call
fixture protocol above on this separate stripped program. B's
diagnostic invocation saw two outer calls including setup and one
frame per explicit inner call, with zero allocations.

| Saved value | Expression A / B ns | Increment A / B ns | Guarded increment A / B ns |
| --- | ---: | ---: | ---: |
| Option i32 | 3.89 / 3.81 | 12.84 / 35.04 | 27.05 / 35.87 |
| Option i64 | 3.93 / 11.50 | 12.90 / 46.92 | 27.00 / 47.65 |

The loss persists without an inner call. With component locals the
ARM64 segment is ineligible across the body. The increment and
guarded increment have nearly equal costs on B. A could eliminate
the simple scalar call using the retired evaluator. On B both
exercise ordinary frame admission, even when only the caller keeps
a wide value. An additional sampling run on B found the dispatch
loop dominant in all four calls and frequent value unpacking on
DeltaBlue. Sampling and the paired deltas cannot assign exact
fractions of time to those operations.

**Where the native losses first appear.** For attribution only,
reuse A's checked artifacts and the saved control workers at each
checkpoint. Run the ordinary then disabled setting in checkpoint order,
then repeat the entire sequence in reverse. Same input, 30 warmups,
11 samples and frame checks. All 96 processes ran fully native.
Each cell gives on / off ms across two process medians. The original
summary and region controls predate the unified work budget, so
disabled results compare surviving workloads under each implementation.

| Case | Input | P0-2 | P0-3 | P0-2A | P0-4 | P0-5 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| List | 25.89 / 48.52 | 25.83 / 48.27 | 43.90 / 48.70 | 43.96 / 49.24 | 43.95 / 48.55 | 46.10 / 48.82 |
| Permute | 26.21 / 47.01 | 26.16 / 47.16 | 27.13 / 47.32 | 26.59 / 47.45 | 42.38 / 47.19 | 42.46 / 50.97 |
| Bounce | 22.71 / 33.18 | 22.86 / 33.79 | 25.79 / 38.79 | 25.88 / 38.89 | 32.40 / 39.61 | 32.01 / 36.80 |
| CD | 57.10 / 84.68 | 57.42 / 84.29 | 60.47 / 84.80 | 59.65 / 83.48 | 70.47 / 84.50 | 70.17 / 84.97 |

The large changes in List at P0-3 and Permute at P0-4 disappear
with expansion disabled. CD also loses most at P0-4. Bounce changes
even with expansion disabled at P0-3. Check language proofs and
expansion independently in R3. Preserve full failure reporting on
residual calls.

**R1 local checks.** No execution code changed. The saved artifacts,
controls and diagnostic counts establish the starting point for the
next two commits. For each P0-R checkpoint use the same focused
selection covering frame values and failed transfers, faults, roots,
Host, parking and reload, checked and wrapping stripped inputs,
tiering, the shared graph and Compact Cranelift tests. Run the
existing compact JIT integration, LLVM IR example and compact AOT
regressions with cancellation off and on. The R1 selection passed,
as did both sets of 24 VM pressure probes, the 112 matching native
route checks per mode, structure, formatting, workspace Clippy and
diff checks. Full workspace tests and the platform matrix stay in CI.

##### P0-R2 VM frame transfers

**Reference mechanisms.** [Lua 5.4.9](https://www.lua.org/source/5.4/)
[places the callee over the staged arguments](https://www.lua.org/source/5.4/ldo.c.html#luaD_precall)
after checking stack space. Its [return path](https://www.lua.org/source/5.4/ldo.c.html#luaD_poscall)
moves results while the callee still owns its call record. Lua uses
one tagged stack and permits variable result counts. In [.NET 10's
Mono interpreter](https://github.com/dotnet/runtime/blob/v10.0.0/src/mono/mono/mini/interp/transform.c#L3926-L3937)
the transformer retains the argument variables for offset allocation.
[Instruction sizing](https://github.com/dotnet/runtime/blob/v10.0.0/src/mono/mono/mini/interp/transform.c#L8576-L8585)
allows for additional argument moves. Kagari's verifier already knows
the source of each staged component. Keep the Compact words and use
those offsets. Check capacity before consuming either bank. Preserve
the parked caller's logical roots, select ordinary calls from the
current image and check a retained caller's layout against that
selection. Neither reference supplies Kagari's reload guarantees.

**First divergence.** Consider a caller retaining a pair while
forwarding a `Result<Player, Enemy>`. The P0-5 link already knew the
component offsets, but every mapped call reconstructed both root
ranges even when no adapter needed them. It copied the vacant
Compact cell and revisited the callee's component inputs to copy
the tag and active edge. Returning to the same caller resolved its
body for the destination, for cleanup and again for dispatch.
None of this work created a wrapper.

Keep both physical bank ends on the [linked function](../crates/kagari-runtime/src/code.rs).
Remove the redundant Compact ends on the [component map](../crates/kagari-bytecode/src/verify/frame.rs).
On this machine this adds 16 bytes per linked function and removes
16 bytes per mapped function. Frame size and argument coordinates
are unchanged. After capacity and lease admission the [handoff](../crates/kagari-runtime/src/vm/call.rs)
binds each script argument once in bank order. Prefix positions count
towards the destination index. A receiver or capture can still
displace ordinary arguments within the child. Only a vacant cell with an installed
component home takes its staged words. Keep supplied wrappers through
checked import. One [cleanup](../crates/kagari-runtime/src/vm/frame.rs)
drops the two outgoing root ranges after the copy, local operation or
adapter. A return uses the receiving body for commit and resumption.
A retained caller reopens its lease in the outer loop. Guard release,
frame retirement and PC advancement now have one owner for component
and managed replies. Construct a layout fault only on a failed
lookup. Even a successful eager error argument had recursive drop
glue. Keep bank admission and clearing inline in Rust so the dispatch
loop avoids extra calls. This does not expand script functions.

**Rejected variants.** For screening, alternate two process pairs
on the fixed call inputs. Comparing successive candidates showed a
cost for combining the direct and dynamic dispatch paths. It cut a
wide closure by 9% but added 14% to direct and 17% to Option.
Looking up the Compact end indirectly to save two words per function
cost 21–23% on two closure inputs. Retain the existing separate
admission sites and one common reservation and commit protocol.
Passing two extra body references down the direct path gave no
consistent improvement. These are local comparisons between
prototypes. Use the matched workers below for the retained change.

**Independent review.** The VM review found no restored evaluator,
shape dispatch or calling convention. First, check a captured mutable reference in front of an
ordinary argument and a mixed pair. The [closure test](../crates/kagari-runtime/src/vm/tests/closures.rs)
forces GC at both calls and makes both components affect the result.
Second, a successful Native adapter could retire a mapped window and
then run generic completion over it again. [Register commit](../crates/kagari-runtime/src/vm/frame/boundary.rs)
now checks the entire incoming value before assigning it. A returning
script, a Native result and a resumed reference use this same write.
The [Native interface test](../crates/kagari-runtime/src/vm/tests/interfaces/native.rs)
checks the successful tuple and the provider failure both with the
machine window and through a declined entry.

Keep noncollecting Buffer transfers on the existing borrowed banks.
Forcing every such transfer through full frame publication added 55%
to the plain integer Buffer and 27% to the boolean Option Buffer in
two matched pairs against the first VM candidate. The array control
was within 1%. The adapter now clears its own arguments, retaining
the reference result through commit, without another completion
pass or an extra poll after a destructive edit.

The wider test selection also reproduced a stale expectation in the
[scalar branch test](../crates/kagari-runtime/src/vm/tests.rs) on a
pre-repair binary. Only the caller fit, but the test still expected
the retired evaluator to skip frame admission. Both observation modes
now check stack exhaustion at the caller's direct call. With space,
each unselected arm stays cold and the selected overflow still names
the multiply in the callee. Cancellation after entry still names the
call when enabled.

The follow-up review also found that an immediately available or
[resumed reply](../crates/kagari-runtime/src/vm/futures.rs) could
write a Compact cell before decoding the value. Keep the source
root through the single checked commit. The verifier already
requires an empty outgoing window and a managed input for `Await`.
Keep its output metadata for old-root protection but exclude it from
the generic conversion pass. A failed decode leaves both the old
value and the await PC intact. The independent recheck found no
outstanding blocker.

The [SDK map test](../crates/kagari/tests/sdk_values.rs) originally
reserved only the Compact banks. That denied entry to `from_entries`
itself, so an input conversion overflow had no script location.
Reserve the actual installed VM banks including the `(K, V)` homes.
Check the same conversion stage and field, and also check the exact
word PC of the nested `HashMap::new` call. Native tests retain their
original overlapping windows. Share only the byte accounting.

**R2 worker.** Same locked build and protocol as R1. The release
control worker SHA-256 is
`9f825196f8b2a4b8d33c793d2f92a1d112984c08fd2af7160feea1d32b2bbef2`.
The default, control and cancellable builds took 19.03, 21.23 and
18.04 s on the warm Cargo target. The arm64 interpreter function
grew from 30,528 to 30,720 bytes between symbol starts, with 155
and 150 direct call sites respectively. These are static counts.
The assembly interpreter is unchanged.

**R2 checks.** The R1 selection and four local checks passed.
Both modes passed 81 focused VM tests, two completion tests and six
SDK conversions including the repaired map case. Rechecked all 77
compact JIT cases per mode after separating the fixture budgets.
The follow-up review confirmed the original assertions and the new
PC check. The 112 native route checks matched across modes.
All 24 pressure controls per mode matched the P0 exit counts, including
zero wrappers as 101 iterations grow to 50,003, only the original
16-byte object for mixed values, and exactly 32,000 bytes in 1,000
real arrays. The disabled direct caller has one machine call,
zero flag loads off and two on (call and latch). Both cold paths
still publish through Runtime.

Called CLIF took 48.07 µs against 64.30 µs with expansion off
(1.334, range 1.329–1.349). JIT direct took 23.20 µs with expansion.
Verify/link/text for that case were 8.12/24.73 ms and 24,836 bytes
or 7.77/21.26 ms and 27,228 bytes with expansion off. Plain direct
and call loops took 3,370/2,503 and 5,236/2,521 ns on/off.
The old/fresh handler used 4,326/3,898 ns off (1.108, 1.105–1.114)
and 5,995/5,837 ns on (1.028, 1.023–1.029). The single-entry ratios
were 2.111 and 1.777 respectively.

**VM measurements.** The same stripped call fixture took 233 ms
to compile, 7.78–8.08 ms to verify and 1.43–1.66 ms to link for VM.
Repeat the four-pair protocol against each saved worker separately.
Times in the first two columns refer to the original/R2 pairs.
Keep the P0-2 observations in the [original table](#p0-exit-controls).

| Work | Original ms | R2 ms | R2 / original (range) | P0-5 → R2 ns per iteration | R2 / P0-5 (range) |
| --- | ---: | ---: | ---: | ---: | ---: |
| direct | 0.670 | 1.608 | 2.406 (2.380–2.414) | 35.64 → 31.66 | 0.898 (0.875–0.904) |
| Option i64 | 5.170 | 9.226 | 1.784 (1.772–1.790) | 197.55 → 181.52 | 0.920 (0.896–0.923) |
| tuples | 5.424 | 11.568 | 2.126 (2.105–2.147) | 245.95 → 222.24 | 0.902 (0.891–0.907) |
| mixed | 5.642 | 13.135 | 2.325 (2.316–2.359) | 280.32 → 249.41 | 0.890 (0.882–0.892) |

At 4 KiB the Option ratio to original was 1.775 (5.160/9.179 ms).
Zero, one and three generic forwards cost 19.78/104.54/204.21 ns
for Option and 19.77/97.44/196.99 for the tuple. With the R1
saved value and a guarded increment, narrow/wide took 32.68/43.11 ns
(0.893/0.890 of P0-5). Unconditional increment took 31.31/41.92 ns
(0.875/0.864). With arithmetic alone the corresponding R2 times
were 3.84/12.34 ns (0.976/1.041). The additional call cases
`getter`, `writer`, `wide` and `forwarded` used 0.935, 0.928,
0.943 and 0.919 of P0-5 time.

The four transfers still exceed 1.10 of original. Retiring the
expression evaluator adds real frames. The segment eligibility cost
persists independently of calls, as does the cost of moving complete
values at every handoff. Keep the single VM representation and
measure the end-to-end effect again in R4.

**Independent controls.** Use 10,000 iterations from
[flags](../benchmarks/tests/fixtures/jit-flags.kgr),
[niche](../benchmarks/tests/fixtures/jit-niche.kgr) and
[readings](../benchmarks/tests/fixtures/jit-readings.kgr) with the
same four VM pairs. R2 / P0-5 was 1.004 for `plain`, 1.009 for
`flags`, 1.037 for `fixed`, 1.005 for `niche`, 1.015 for `readings`,
1.018 for `buffered`, 1.038 for `latency` and 1.028 for `receipts`.
The large Buffer penalty from the rejected candidate did not recur.

Run [game_tick](../benchmarks/examples/game_tick/main.rs) with two actors,
512 players, 2,000 ticks and seed 42. Compare every result and both
final states against Rust. Verify routes separately over 64 ticks.
Discard 200 ticks and take the median over four paired process medians.
For P0-5 → R2 the VM took 107.34 → 103.79 µs per tick (0.967,
0.963–0.973) with 8.40 → 8.37 ms load/bind and 35.34 → 35.49 MiB
peak RSS. JIT took 5.79 → 5.81 µs (1.003, 0.979–1.015) with
12.80 → 12.84 ms load/bind and 37.20 → 37.09 MiB peak RSS.
Both used the same 9,118 byte KBC size.

A short regression screen used the same stripped full inputs,
two reversed pairs, two warmups and five samples. VM ratios to P0-5
were 0.865 DeltaBlue, 0.984 JSON, 0.917 CD, 0.907 Permute, 0.913
Queens, 0.929 Bounce and 1.047 NBody. All 14 JIT ratios were
0.994–1.042, with JSON at the high end. Check NBody and JSON
again in the full paired run. These screens do not replace R4.

##### P0-R3 shared native optimization

**Ownership and evidence.** A list walk still passed through 4,294,164
direct calls after P0-3. The loop test in machine code jumped beyond
the recursive continuation and copied registers on each taken arm.
A permutation, in contrast, kept entering a frame even when the
only remaining work was to increment the counter and return.
Restoring loop layout alone cannot fix both costs.

Use the [R2 worker](#p0-r2-vm-frame-transfers) and successive locked
release candidates. Keep R1's checked, stripped full inputs, machine,
features and serial timing. The following local comparisons use two
process pairs in reverse orders with two warmups and five samples,
or the [R1 call fixture](#p0-r1-matched-comparison) for ns per
iteration. Use separate diagnostic runs for the counters, budgets,
projected SSA, target IR and machine instructions. Compare the
pre-proof projection at `ba79ec632` for attribution. R4 rechecks
the retained set with the bounded paired protocol.

**Representation and successful checks.** [Rust 1.91 scalar tag
lowering](https://github.com/rust-lang/rust/blob/1.91.0/compiler/rustc_codegen_ssa/src/mir/operand.rs#L425-L465)
uses layout knowledge to distinguish a niche from an explicit tag.
Kagari's [physical lowering](../crates/kagari-codegen/src/compact/physical/enumeration.rs)
can answer a membership test on a verified direct application using
the unique object carrier or the complete canonical empty word.
Keep ordinal decoding for an actual ordinal request. Other carriers,
including a Buffer vacancy, keep their existing checks. This step
took List from 47.89 to 44.77 ms, Towers from 28.81 to 25.86 ms and
Richards from 54.72 to 52.88 ms.

[Go 1.25.5 prove](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssa/prove.go#L641-L653)
records facts on the successful bounds edge. In the [shared
solver](../crates/kagari-codegen/src/compact/guards/transfer.rs)
a successful access adds `0 <= index < owner.length` only to its
normal continuation. The length belongs to the SSA identity of
an immutable extent. Element contents, occupancy, access rights and
Host checks are separate. For example, the first store at zero into
a dynamic repeat must still fail if the count is zero. Re-reading
zero after the store needs no second bounds check. Permute took
44.27 → 41.70 ms in this step.

**Loop structure.** [Go 1.25.5 branch
likelihood](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/ssa/likelyadjust.go#L140-L164)
prefers remaining in a loop. A single budgeted [dominance
walk](../crates/kagari-codegen/src/compact/graph/flow.rs) owns
natural loops across latches. Remove the separate inliner and load
motion walks. Prefer the continuing arm as fallthrough, swapping
the entire edge argument lists when negating the condition. Keep
the CFG, fault PCs and original polls. Both translators receive
the same decision. The List loop took 44.97 → 27.28 ms with
unchanged calls and 46,501 allocations. Bounce and Richards took
0.896 and 0.940 of their preceding times.

**Expansion.** [LLVM 22.1's
inliner](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/IPO/Inliner.cpp#L206-L226)
uses a call graph worklist. Its [partial
inliner](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/IPO/PartialInlining.cpp#L787-L811)
accounts for the cost of outlining. Kagari must keep selected bodies,
reloadable bindings and exact admission checks. Use the existing
[bounded expander](../crates/kagari-codegen/src/compact/graph/inline.rs).
Replace the totality-only traversal with a bottom-up summary that
also charges mandatory child growth and identifies calls leading to
cycles. Debit the work before updating any estimate. Unavailable
summaries leave the per-body estimates in place.

In Bounce the loop expanded successfully. Other factories escaped.
Each retry filled the vacated space with more speculative work until
the 64 MiB allowance ran out and discarded the entire expansion.
Allow only proven total substitutions to refill such space. Retain
previously admitted candidates that have not failed. Calls dropped
from 7,651,400 to 151,400 with the same 153,000 allocations.
Time fell from 29.43 to 22.33 ms. Prohibiting every refill raised
CD's direct calls from 6,496,468 to 7,617,929. Total refills restored
6,496,468 without losing the loop. The [independent
test](../crates/kagari/tests/compact_jit/fields.rs) checks the hot
loop and exact cold publications with one and 129 stores. The old
retry rule lost the loop in the latter case.

A [partial expansion](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
can now also bypass a recursive transfer on an early return.
Retain only the reachable, noncollecting decision with a normal
return. The capacity test comes first. An independent, total test
can select the path before a checked increment. All successful
paths must agree on the same sequence of pending polls, checked
operations and stores. Use one ordered vector and compare prefix
lengths at joins. Reject dependencies in a branch or join and
prevent loads from crossing a delayed store. The bypass performs
the original poll, effects and complete commit. The residual call
owns its poll, the evaluated arguments and every effect on a miss.
No cloned callable or additional ABI is needed.

Permute took 40.74 → 21.11 ms with 8,659,633 → 3,619,633 calls,
the earlier call count, and 1,002 objects both ways. The other
13 JIT ratios were 0.978–1.013. A separate attempt to carry root
readiness across successful accesses exposed four more temporary
values in CD, then failed at the next materializing consumer.
It left 3,282,844 objects and was removed. An exposed predicate
costs 194 growth units at each of eight sites under a 256-unit
budget. Keep the ordinary transfers. The remaining 6,496,281 calls
and 3,282,844 objects exceed the original 4,602,695 and 2,566,064.
Do not restore a field ABI or increase the budget for this input.

**Intervals and branches.** [LLVM 22.1
ConstantRange](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/IR/ConstantRange.cpp#L2013-L2043)
distinguishes directions of signed overflow. Kagari must still trap
at the original word. If every mathematical result of a signed
operation of width w lies in `[0, 2^w)` or `[-2^w, 0)`, the opposite
sign in the narrowed result is an exact overflow test. Excluding
zero in the second case and excluding a second wrap matter. Outside
the proof keep the full check unless the operation already fits.
Both targets use [one lowering](../crates/kagari-codegen/src/compact/physical/numeric.rs).
The direct checked sum took 0.454 → 0.321 ns per iteration. Its
inner test no longer materializes a separate overflow boolean.

Use the same integer predicate for branch refinement and exclusion,
including immediate comparisons and both difference bounds.
A later predecessor or widening can reopen an edge. Only publish
the stable decision. Preserve the graph and polls. Carry an exact
grouped ordinal and propagate an active scalar interval only after
selection. For an inlined choice fed by a nonnegative index,
removing the impossible arm reduced the Option cost from 0.934 to
0.624 ns per iteration. Carrying the ordinal through that join
took 0.625 → 0.488 ns in a separate pair. Tuple took 0.624 → 0.442
in the first comparison. Mixed ratios were 0.999 and 1.002.

[Miné's analysis of widening on difference-bound matrices](https://arxiv.org/pdf/cs/0703073#page=8)
explains why closing a widened left operand can prevent convergence.
In DeltaBlue two equivalent zeroes kept rebuilding a dropped bound
as 29, 30, 31 and so on. Only 119 bytes of analysis budget remained
at the failing wire. Once widening starts at an entry, stop
rebuilding links there. Widen growing bounds only on backward
edges. Recover implied facts during the one bounded narrowing
sweep. Kagari retains the sparse budgeted
domain. The affected body retained ten scopes and 46,934,639 bytes
of budget. Direct transfers fell from 2,004,870 to 1,980,568 with
the same 780,415 allocations. Times were 25.537 and 25.536 ms.
This is a convergence repair with no measurable timing claim.

The first version also widened forward inputs arriving at an inner
loop. A later outer index can be larger than an earlier one while
still satisfying the same guard. Losing the upper bound put two
overflow checks back in Sieve. The caller grew from 308 to 412 bytes.
Four pairs measured 1.068 of R2 and 1.074 of the previous candidate.
A [nested loop test](../crates/kagari-codegen/src/compact/guards/tests.rs)
with two unsigned counters first failed on the outer increment
after the inner loop. The new join retains the forward bound
without rebuilding discarded links. A guard on another input
still cannot protect the step. The 308-byte body and both the
optimized CLIF and instruction dump matched the pre-widening
candidate. Four fresh pairs gave 30.16 → 27.78 ms (0.922,
0.917–0.931), retaining the DeltaBlue work reduction. The other
13 ratios for this change were 0.994–1.023.

**Oracles.** The first projection run still expected a dynamic
check after the successful store and five exact length checks on
the same index. The first length-one check already forced zero.
Keep the [successful continuation](../crates/kagari-bytecode/src/evidence/tests/jit_projection/managed.rs)
and use [independent indices](../crates/kagari-bytecode/src/native/jit/tests/arrays.rs)
to retain the exact-length assertions. A loop replacement by an
empty array still requires the dynamic check. In the range tests
keep an independent input for the overflowing step. Check a later
loop visit, conflicting predecessors, different owners, NaN,
positive and negative signed limits, second wraps and unsigned
controls. The LLVM differential checks distinguish faults on the
first and second operations from wrapping execution.

The recursive walk now needs two actual frames on the short path.
The forced public route still enters three. Check that the outer
increment commits before a terminal overflow and that capacity
exhaustion wins at the call. A first draft also lost an existing
guarded allocation by treating a nested poll as an aliasing store.
Keep its ordering while distinguishing it from a mutation. The
original publication assertions pass unchanged.

**R3 checks and controls.** All 17 shared graph and guard tests and
the R1 selection passed. Each cancellation mode passed 81 VM cases,
two completion and six SDK cases, 78 Compact JIT cases, 26 Cranelift
regressions, 22 LLVM IR cases and three compact AOT tests. The 20 projection and layout cases passed on rerun.
The first route run still expected 22,000 physical calls with expansion
in [seating](../benchmarks/tests/fixtures/jit-seating.kgr).
The three sites now expand. Check zero on, 22,000 off and 22,000
through the forced public path, with exactly two arrays in each case.
All 112 route probes agree across cancellation modes, and the other
111 counts match R2. All 24 pressure controls in each mode retain
the same allocations. The unexpanded direct caller still has one
machine call, zero atomic loads off and two on, both with cold
publication. The structure, formatting, workspace Clippy and diff
checks passed. Keep full workspace tests and other platforms in CI.

The locked default, control and cancellation builds took 10.24,
11.74 and 9.07 s on the existing Cargo target. The 0.12 s control
recheck produced the same worker. Its SHA-256 is
`d5cbf232819476033465c9fa470923a877c0db383e179f552c5451b2f15ecf10`.
The same 16,416-byte call fixture compiled in 213 ms.

Direct verify/link/text were 7.13/22.53 ms and 24,516 bytes with
expansion and 7.15/19.54 ms and 27,200 bytes without. The original
with expansion took 7.21/18.19 ms and 22,888 bytes. The additional
preparation cost remains.

| Stripped JIT | Ordinary µs | R3 / original | No expansion µs | R3 / original disabled | Unexpanded private calls |
| --- | ---: | ---: | ---: | ---: | ---: |
| direct | 15.65 | 1.000 (0.999–1.000) | 62.21 | 1.230 (1.221–1.231) | 50,003 |
| Option i64 | 24.51 | 0.629 (0.629–0.630) | 139.82 | 1.000 (0.970–1.000) | 150,009 |
| tuples | 22.10 | 0.709 (0.706–0.717) | 124.35 | 0.942 (0.941–0.942) | 150,009 |
| mixed | 54.44 | 0.999 (0.971–1.000) | 163.08 | 1.000 (0.999–1.000) | 150,009 |

In the called-CLIF pairs direct took 62.19/46.54 µs (1.336,
1.334–1.337). Keep the same failure and origin contract. The old
handler took 2,682/2,508 ns against fresh with cancellation off
(1.068, 1.067–1.101) and 5,531/5,272 ns on (1.049, 1.048–1.054).
Single-entry ratios were 2.107 and 1.790. Plain direct and call
loops took 3,322/1,740 and 5,179/1,737 ns on/off. The disabled
time fell from about 2,500 ns at R2. Enabled time was similar,
so the relative cost of polling rose. Unused Host registration
ratios were 0.999–1.003.

**Cross-checks against R2.** The seven VM regression screens were
0.997–1.007 and the eight VM call cases 0.999–1.005. The two-pair
JIT screen gave 0.488 Permute, 0.570 List, 0.645 Bounce, 0.910
Towers, 0.912 Richards and 0.970 CD. All eight others were
0.989–1.015, including Sieve at 0.994 and JSON at 1.000.
Use the longer R1 attribution protocol with expansion on and off
for four of these cases. All 16 R3 processes ran fully native.

| Full case | Expansion on / off ms | Direct calls on / off | Objects on / off |
| --- | ---: | ---: | ---: |
| List | 26.10 / 30.97 | 4,294,164 / 8,509,164 | 46,501 / 46,501 |
| Permute | 20.77 / 50.01 | 3,619,633 / 18,738,633 | 1,002 / 1,002 |
| Bounce | 21.19 / 34.13 | 151,400 / 10,391,900 | 153,000 / 153,000 |
| CD | 69.21 / 83.79 | 6,496,281 / 26,427,580 | 3,282,844 / 3,337,072 |

Counts are from separate single-invocation diagnostics. Check the
initial route and repeated invocation against each other. For both
workers the two cancellation modes agreed on all 14 full inputs
and the four disabled controls. Allocated objects, bytes and GC
cycles matched R2 for every corresponding run. With expansion off
all four transfer counts also matched. Summing emitted text over
the 14 instrumented images gave 765,540 → 761,168 bytes off and
1,007,092 → 1,004,772 on.

The four-pair JIT comparisons against R2 gave 0.699 direct, 0.525
Option, 0.709 tuples, 0.779 mixed and 0.857 wide. Across the eight
call cases without expansion the range was 0.913–1.001. Repeat
the R2 storage controls with [seating](../benchmarks/tests/fixtures/jit-seating.kgr).
The nine ratios were 0.978–1.010 VM and 0.656–0.990 JIT. Seating
alone gave 0.679 JIT and 0.906 without expansion.

The independent game loop and both final states still matched Rust.
Per tick VM took 102.06 → 101.84 µs (0.999), JIT took 5.75 → 5.63 µs
(0.975) and JIT without expansion took 12.17 → 12.17 µs (1.000).
JIT load/bind went from 11.38 to 11.21 ms and peak RSS from
36.68 to 36.61 MiB.

##### P0-R4 bounded acceptance

**Protocol decision, 2026-12-18.** Reserve the [R1 sampling depth](#p0-r1-matched-comparison)
for explicit precision work. With two workers, four pairs and 30 + 11
invocations, R1 executes each official VM input 328 times before probes.
For example, at two seconds per invocation Havlak alone would take almost
eleven minutes. Use [the full-input workflow](../benchmarks/suites/awfy/README.md#daily-workflow)
to reduce repetition while preserving inputs, oracles, arithmetic and
actual execution routes.

[OpenJDK JMH 1.37](https://github.com/openjdk/jmh/blob/1.37/jmh-samples/src/main/java/org/openjdk/jmh/samples/JMHSample_12_Forking.java#L43-L50)
isolates tests in fresh processes to avoid profile interference. Kagari
keeps process isolation and separates probe and execution state. The
runner owns worker identity, order and the wall deadline. Each worker
owns its runtime and checks results. Two warmups are a local VM/JIT
regression screen. Retain HotSpot's own longer warmup in its reference.

| Use | Sampling at checked official sizes | Evidence |
| --- | --- | --- |
| Daily, 180 s | One candidate, two warmups and three samples, all 14 VM and JIT | Optional frozen historical comparison, always labelled unpaired. |
| Acceptance, 600 s | Two alternating live pairs, two warmups and five samples, all 14 VM and JIT | Median of paired process ratios and range. Include separate cancellation, reload, frame and called-CLIF controls. |
| Precision, on request | Four rounds, 30 warmups and 11 samples on the selected inputs | Use for narrow margins or a new precise claim. Refresh external engines independently for a live language score. |

Charge precompilation of scripts, worker startup, probes, warmups,
execution and controls to the measurement budget. Report release builds
and total wall time separately. A timeout is inconclusive. Preserve
paired logs, check the source and stripped hashes and reject mixed JIT
routes. The 1.20 warm retained handler gate applies separately in both
cancellation modes. Investigate repeated VM increases above 3% overall
or 5% per case. A wide range or a historical delta alone calls for
inspection. Avoid inferring small speedups from a short screen.

Freeze the local R3 release executable before integrating the remote
changes. Check the machine, build and workload identity on reuse.
Historical Go and HotSpot medians require the original raw rotation,
matched sources, flags and toolchains. Keep these observations outside
the live ratios. Reuse the R1–R3 evidence for unchanged mechanisms.
Repeat affected semantic, allocation, route and LLVM checks separately.
Keep the full platform and feature matrix in CI.

**Runner checks.** The first full daily run with local R3 on the R1
machine took 84.32 s plus 0.26 s setup with a warm release build.
All 28 probes and oracles passed. Replaying archived controls checked
the cancellation, retained and called-CLIF readers without rerunning
the workloads. The Python benchmark suite passed 62 tests with two
Windows-only profiling tests skipped. Structure, format, workspace
Clippy and whitespace checks passed.

**Integration decision.** Use local R2 (`5db64b718`) and R3
(`a84b91afd`) as the first-parent implementation. The independent
Windows branch (`0d7b27646`, `f7bd2d562`) reported 0.892× JIT time
over 14 and 0.982× VM over seven cases against `282c9e274`. That
branch used a different target, control build and sample counts.
Its measured ratios do not predict this integration.

- Use the [R2 ownership rules](#p0-r2-vm-frame-transfers). Exec marks
  [contiguous tails](value-layout-design.md#canonical-vm-frame-layout)
  and the verifier binds a projected member to its relative offset and
  width. Move conversion and storage preparation outside the dispatch
  loop. Keep local call reservation, caller publication and cleanup.
  Reject width-specific copy arms and a second unsafe heap decoder.
  Keep a single checked gather for nested boundary values.
- Comparing `Some(7i64)` with `None` only by tag can miss stale data.
  A store into a wide array requires both the correct tag and a zero
  inactive payload. The remote direct writes cleared only roots.
  [Check a populated destination](../crates/kagari-runtime/src/vm/tests/aggregates.rs)
  through a managed return and a local constructor followed by a wide
  array store. Keep the existing failed commit and forced GC checks.
- Reuse the [R3 range solver](#p0-r3-shared-native-optimization).
  On the final pass, meet the independent divisor, signed overflow
  and sign facts at each PC. For example, `n > 0` excludes both
  division faults in `x / n`. Requiring `x >= 0` as well permits
  unsigned division. The same checks protect remainder under both
  arithmetic policies. Preserve negative results, zero traps and
  signed minimum with divisor minus one whenever the proof is absent.
  Compare an immediate enum tag in place using its installed bit range.
  Both targets consume the same [physical decisions](../crates/kagari-codegen/src/compact/physical.rs).
- Retain R3's successful-access constraints, expansion budget and
  shared loop layout. Omit the competing backend loop scan, same-block
  escape filter and repeated scans of staged arguments. Cranelift
  translates physical address scales to shifts or multiplications.
  Its Windows object fixture now supplies the current SSA fields.
  No change to Compact, assembly segments, the two calling conventions
  or the compiler and scheduler for retained calls.

**Integration checks.** The [R1 local selection](#p0-r1-matched-comparison)
passed, including the 18 shared graph and guard tests. Each cancellation
mode passed 81 focused VM tests, 78 compact JIT tests, 26 Cranelift
tests, 22 LLVM tests with the local toolchain and three compact AOT
tests. This samples the modified frame, heap, numeric and enum paths
and their fault, GC, Host, parking, source-free and reload boundaries.
Structure, format, workspace Clippy, fixture format and diff checks
passed. The Windows object test and full workspace remain CI work.

Both modes matched all 112 R3 native routes and 24 VM pressure controls.
At 101 and 50,003 iterations direct, wide Option, tuple and nested calls
allocated no objects. Mixed values kept one 16-byte object. With 4 KiB,
1,000 real arrays used 32,000 bytes and forced collection. With expansion
disabled the direct loop retained one machine call and 50,003 private
entries. The caller had zero flag loads off and two on, at the call and
latch. The child had none.

Diagnostic execution on the same 14 checked artifacts and the four
[R3 disabled controls](#p0-r3-shared-native-optimization) kept each
case's entry, direct call, allocation and GC counts in both modes.
Total instrumented text for the 14 cases changed from 761,168 to
760,568 bytes off and from 1,004,772 to 1,004,136 on. CD still uses
6,496,281 calls and 3,282,844 objects. Do not infer a timing win from
text size.

The independent [game loop](../benchmarks/examples/game_tick/main.rs)
used the same R2 four-pair protocol with both actor states and every
tick checked against Rust. R3 → integrated times in µs per tick were
103.79 → 100.79 for VM (0.971×, 0.969–0.974), 5.70 → 5.71 for JIT
(1.002×, 0.993–1.007) and 12.33 → 12.42 without expansion
(1.007×, 1.000–1.017). JIT load/bind was 11.40 → 11.38 ms, peak RSS
36.74 → 37.05 MiB. Both workers used 9,118 bytes of bytecode.

**R4 results, 2026-12-18.** The baseline freeze used `a84b91afd` as A with
`quick awfy --save r3-local` using the runner from `9530c4649` in
development. Its release executable matched the existing R3 image
byte for byte. B was the clean integration at `dd8a24d01`. We ran
`quick awfy --baseline r3-local`, then
`accept awfy --baseline r3-local --references DIR` through
[bench.py](../scripts/bench.py) with the completed [Go and Java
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

The two right-hand columns replay the checked 2026-12-17 21:28 UTC
rotation of Go 1.27.3 and Zulu HotSpot 17.0.7. The driver verified
the toolchains, environment, pinned inputs, Go binary and all 126
logs. Its three rounds used 30 warmups and 11 samples per worker.
These medians give context only. No new live cross-language score
is implied.

| Case | VM A / B ms | Paired VM B/A (range) | JIT A / B ms | Paired JIT B/A (range) | Historical Go ms | Historical HotSpot ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| sieve | 313.91 / 314.73 | 1.003 (0.996–1.009) | 27.84 / 27.92 | 1.003 (1.000–1.005) | 26.91 | 31.55 |
| mandelbrot | 189.21 / 187.66 | 0.992 (0.985–0.998) | 38.67 / 38.63 | 0.999 (0.999–0.999) | 36.48 | 37.70 |
| nbody | 411.06 / 409.65 | 0.997 (0.996–0.997) | 21.03 / 20.70 | 0.985 (0.970–0.999) | 41.39 | 14.92 |
| queens | 567.34 / 529.17 | 0.933 (0.932–0.933) | 23.96 / 23.93 | 0.999 (0.998–0.999) | 10.13 | 11.15 |
| permute | 740.90 / 688.58 | 0.929 (0.928–0.930) | 20.76 / 21.03 | 1.013 (1.002–1.024) | 18.77 | 17.30 |
| list | 606.20 / 580.95 | 0.958 (0.951–0.966) | 26.27 / 26.55 | 1.011 (0.994–1.027) | 17.27 | 17.41 |
| towers | 909.38 / 840.28 | 0.924 (0.921–0.927) | 25.29 / 25.34 | 1.002 (0.999–1.004) | 13.46 | 17.39 |
| bounce | 572.63 / 534.00 | 0.933 (0.932–0.933) | 21.78 / 21.19 | 0.973 (0.957–0.988) | 23.75 | 10.94 |
| storage | 870.12 / 811.28 | 0.932 (0.932–0.933) | 124.28 / 119.90 | 0.965 (0.958–0.971) | 217.88 | 18.12 |
| json | 949.58 / 904.73 | 0.953 (0.952–0.953) | 126.92 / 126.87 | 1.000 (0.999–1.000) | 14.76 | 53.22 |
| richards | 1538.96 / 1444.90 | 0.939 (0.938–0.939) | 48.31 / 48.23 | 0.998 (0.998–0.999) | 44.75 | 72.70 |
| deltablue | 568.85 / 578.58 | 1.017 (1.017–1.017) | 25.48 / 25.41 | 0.997 (0.996–0.999) | 8.04 | 11.47 |
| cd | 1537.40 / 1432.39 | 0.932 (0.930–0.934) | 69.16 / 69.19 | 1.000 (0.999–1.002) | 46.02 | 25.11 |
| havlak | 1970.21 / 1832.67 | 0.930 (0.928–0.932) | 145.02 / 144.84 | 0.999 (0.994–1.003) | 66.85 | 28.61 |

| Group | VM B/A | JIT B/A |
| --- | ---: | ---: |
| Micro | 0.955 | 0.994 |
| Macro | 0.954 | 0.999 |
| All 14 | 0.955 | 0.996 |

The two round scores were 0.956 and 0.953 for VM, 0.993 and 0.999
for JIT. VM time fell about 4.5% overall. DeltaBlue was 1.7% slower
on both pairs. JIT was close to even. Storage and Bounce improved
while Permute and List were slightly slower. No AWFY case reached
the 5% investigation threshold. These results isolate integration
against R3. The [original comparison](#p0-r1-matched-comparison)
used different sampling and feature settings. Do not multiply
the two sets of ratios.

**Transfer controls.** Use the [call fixture](../benchmarks/tests/fixtures/jit-calls.kgr)
with `jit-call-controls`, the same stripped 16,416 bytes
(`590a461a…`), 50,003 iterations and 11 calibrated samples. The
acceptance runner compares the B engines in two opposite orders.
Because the historical micro results moved in different directions,
a separate 12.27 s check also compared the two VM control workers
on the same artifact, AB then BA. VM columns use this live check.
The JIT columns are B process medians from acceptance.

| Work | A → B VM ns/iteration | Paired B/A (range) | B JIT µs | B JIT without expansion µs |
| --- | ---: | ---: | ---: | ---: |
| Direct | 30.98 → 27.37 | 0.883 (0.881–0.886) | 15.88 | 62.17 |
| Option i64 | 179.88 → 175.44 | 0.976 (0.960–0.991) | 24.50 | 139.80 |
| Tuples | 221.45 → 230.58 | 1.041 (1.041–1.041) | 22.08 | 124.36 |
| Mixed | 250.02 → 258.51 | 1.034 (1.027–1.041) | 54.48 | 162.97 |

Direct and Option improved. Tuples and mixed values saw small repeatable
increases. The latter two use multiple projections per iteration.
Each local projection now enters the out-of-line frame handler, copies
a span and returns to dispatch. The direct scalar loop skips that
handler. Counts exclude wrapper growth and extra calls. This test does
not isolate the share due to dispatch versus copying. The old evaluator
avoided some physical calls altogether. The [original VM cost gap](#p0-r2-vm-frame-transfers)
remains, including the 1.10 investigation line.

The call artifact took 212.24 ms to compile. Direct VM, JIT and disabled
JIT verification took 7.16, 7.12 and 7.12 ms. Link took 1.42, 22.65
and 19.67 ms, with 0, 24,516 and 27,200 native bytes. Called CLIF
took 46.53 µs. The surviving direct call ratio remains 1.336×,
above the later 1.25× target. Keep the uniform failure flag and
precise origin.

**Cancellation and adoption.** Use the [embedding control](../benchmarks/examples/embedding_jit/main.rs)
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
live / fixed loop still exceeds the later [1.03 subscription target](#hot-reload-acceptance).
Keep those costs separate from the warmed retained handler gate.

**Independent review and stop.** The read-only review checked the P0
deletions, A+ frame and root publication, numeric and enum proofs,
failure and reload boundaries, worker identity and raw records. It found
one build selection risk. A custom Cargo output directory could leave
an old executable at the default path. The runner now obtains each
executable from the current Cargo build, including cache hits. It also
rejects empty names and selections before starting a run and flags
repeatable aggregate VM regressions. The five candidate and control
hashes from this check matched the measured binaries. Replaying the
records gave the same findings. There were 63 passing Python tests
and two Windows-only skips. All four local implementation checks passed.
The reviewer found no remaining blocker.

Use the [P0 source count](#consolidation-and-review) including tests,
Rust, assembly and Python with renames disabled. The first-parent
comparison counts the selected integration once.

| Change | Added | Removed | Net | Replaced work |
| --- | ---: | ---: | ---: | --- |
| R2 | 400 | 336 | +64 | Repeated frame bounds, argument setup and result copying |
| R3 | 906 | 257 | +649 | Separate loop walks, totality-only traversal and speculative refills |
| R4 runner | 553 | 18 | +535 | Pair collection and reporting tied to a single command |
| R4 integration | 459 | 153 | +306 | Repeated member lookup, unconditional unpack and second copy, conversion inside dispatch |
| R4 review | 77 | 31 | +46 | Assumed executable paths and incomplete regression checks |

R4 alone added 1,065 and removed 178 lines against R3, a net increase
of 887. The extended Kagari test fixture adds 11 further lines outside
this count. The complete repair since `0285f40fb` added 2,358 and
removed 758, a net increase of 1,600. From `6f55bfe19` through R4,
the cumulative change is 19,672 added and 19,884 removed, a reduction
of 212 lines. Rust alone fell by 621 lines across the repository and
654 under `crates/`. Within that total the two backends shed 8,077
Rust lines and shared codegen gained 6,899. The performance gaps above
remain open. This closes P0-R and leaves P2b and NA06–NA09 untouched.

#### NA05 resource limits and large programs

**NA05-C P2b-S — Large project scalability.** This phase follows
[P2b-V V6](#na05-c-p2b-v-compact-verification) and precedes incremental
reload H0. The implementation and scale results are recorded at
[S1–S3](#p2b-s-implementation-sequence). The
[post-implementation audit](#p2b-s-post-implementation-audit) records
the single-body repairs and local verification before H0. Apply the
[scalability rule](architecture.md#large-project-scalability) to the
[scale cases](#large-project-acceptance) below. Preserve the repaired
V6 baseline and repeat affected controls after migration. Existing
specifications remain authoritative until each replacement lands.

##### P2b-S review baseline

At `98c7ad1ce`, two local cases isolated the first rejection on each
route using the dev build with JIT off. Throughput and downstream
capacity remain unmeasured.

- **Source.** Each public wrapper passed a distinct single-field struct
  through `apply<T>(x: T) -> T`. The entry called the first and last
  wrappers. With 1,024 types, `kg build --app` and `kg run --no-jit`
  succeeded. The 1,025th distinct application failed during lowering
  with `E0503` (generic instances). Keeping all 1,025 wrappers and
  structs and reusing the first type in the last call restored success.
- **Independent Compact.** Using the [source-free producer](../crates/kagari/tests/compact_composition/producer.rs),
  each function loaded 42 into one scalar slot 999 times and returned
  it. With 600 functions in the root and 400 in its dependency, the
  in-memory graph verified, linked and returned 42 on the VM. Adding
  one load to the last dependency body raised the total from 1,000,000
  to 1,000,001 words. The [catalog](../crates/kagari-bytecode/src/catalog/graph.rs)
  rejected it with `Limit("instruction words")`. A 600,000-word root
  and 500,000-word dependency hit the same limit.

Two further controls used `SourceSession::core`, `compile_source` and
`CheckedModule::lower` on the same revision. All cases passed source
checking. Success here means verified MIR only.

**Instances per declaration.** Set only `max_generic_instances` to 8,192
to isolate the next barrier. Distribute distinct wrapper applications
between two generic identity functions. Moving a single call to the
second function changed the outcome without changing the total.

| Total instances | Split rejected with `Identity(LimitExceeded)` | Split accepted |
| --- | --- | --- |
| 4,097 | 4,097 + 0 | 4,096 + 1 |
| 4,098 | 4,097 + 1 | 4,096 + 2 |

The [current rule](spec/module-activation.md#retained-demand-coverage-and-bounds)
limits the length of each nested list. One declaration can produce many
independent bodies without increasing type depth.

**Distinct callees.** Use default options and N public functions that
add one to their argument. In `main`, start at zero and assign each
result to the same variable. Calling 500 distinct functions passed.
At larger sizes keep all N declarations and N calls in both variants.

| N | Call each function once | Call the first function N times |
| --- | --- | --- |
| 1,000 | `Updates(LimitExceeded)` during MIR verification | Passed |
| 1,500 | `LimitExceeded` earlier during demand summarization | Passed |

##### P2b-S implementation sequence

| Checkpoint | Change | Evidence to carry forward |
| --- | --- | --- |
| S1 — Compiler and MIR | Remove repeated body and call searches before retiring blocking evidence limits and lowering quotas. Reuse signature and module indices, simplify visibility checks and separate analysis scratch from retained facts. | Compare the [two source distributions](#p2b-s-review-baseline), growing recursion, module visits and live storage. Record downstream blockers at their owners. |
| S2 — Compact and delivery | Remove graph and file ceilings through encoding, decoding, relocation and verification. Share layout definitions and instruction analysis. Migrate consumers of changed representations in the same step. | Run the independent graph in memory and through KBC and KAPP. Verify shared layouts, optional diagnostics, malformed inputs and actual field boundaries. |
| S3 — Installation and execution | Remove remaining slot, linking and backend ceilings. Complete the [RuntimeLimits migration](#runtime-limits-api-migration) and exercise the current whole-successor update path. | Complete the [scale cases](#large-project-acceptance) on VM and actual JIT, including one edit, retained calls and rollback. Recheck affected V6 and native consumers. |

Keep each checkpoint buildable. Reuse passing evidence for unchanged
paths and extend the same inputs as each downstream consumer becomes
available. Leave incremental patch delivery and repeated edits to H0–H7.

**S1 implementation and focused evidence.** Module lowering deduplicates
concrete applications in its existing worklist and checks recursive growth
along the request chain. It no longer totals independent module work or
recounts emitted products. Authored associations and signature lookup use
indexed identity. A per-body ordered hash directory assigns the same call
index on repeated uses. Final refresh reuses one inventory and extraction
for each body. Source compilation collects pre-optimization obligations and
initializer recipes without encoding an ordinary pre-optimization body.
The independently editable optimize and verify entries compare supplied
instruction records and surviving operand bindings. The scoped visibility
walk checks evidence after placement admission with one module's closure
live at a time, plus the root closure. A direct dependency on the root
reuses that same full scope after the root's reachability has been proved.

The generated source controls use `SourceSession::core`, `compile_source`
and `CheckedModule::lower` with all default lowering options. Each
specialization uses a distinct single-field record and is reachable through a
public wrapper. Call controls keep the same declarations and number of call
sites in both distributions. The table gives medians of three fresh dev
processes on Apple M1 Max, ARM64 macOS, 32 GiB, Rust 1.100 and Cargo's
workspace dev profile (opt level 1, default parallelism, warm build). The
reported stages exclude executable delivery and JIT. Some runs shared the
machine with Cargo builds.

| Input | Checked source (ms) | Verified MIR (ms) | Process peak RSS (MiB) |
| --- | ---: | ---: | ---: |
| 1,024 + 0 | 132 | 111 | 60.6 |
| 1,025 + 0 | 144 | 99 | 61.2 |
| 4,097 + 0 | 823 | 665 | 181.9 |
| 4,096 + 1 | 1,055 | 895 | 182.5 |
| 4,097 + 1 | 1,229 | 834 | 180.0 |
| 4,096 + 2 | 803 | 597 | 181.8 |
| 500 distinct / repeated | 73 / 83 | 22 / 23 | 31.9 / 32.2 |
| 1,000 distinct / repeated | 104 / 111 | 46 / 45 | 44.4 / 45.2 |
| 1,500 distinct / repeated | 155 / 152 | 69 / 68 | 57.1 / 56.8 |

The six application cases produced 2,049, 2,051, 8,195, 8,195, 8,197
and 8,197 bodies respectively. Separate allocator instrumented runs
observed about 33–34 MiB of retained allocations at 1,024–1,025
applications and 122 MiB at 4,097–4,098. At 1,500 calls, the distinct and
repeated variants retained 29.5 and 29.4 MiB. Hash lookup replaces the
1,124,250 insertion comparisons in the 1,500 distinct case. Independent
verification checks each used call index directly.

One checked matrix is reused for forward and backward dataflow in a
function. Its storage and convergence guards are local to that function.
Retained point sets account for allocated dense words. The split sparse
MIR test produced 393,240 points across 24 linked modules. The old dense
payload estimate was 75,502,080 bytes. Those points have zero dense payload
in the new representation. Separate dev test processes measured 0.44 s
and 226.4 MiB peak RSS for the split case, and 0.03 s and 73.8 MiB for the
wide sparse plus dense rejection case. The no-exit case verifies backward
liveness through a cycle without a terminal block.

For 10,000 otherwise empty linked MIR modules, the star took 11.0 ms
and the chain 3.65 s, with about 25.5 and 26.0 MiB of peak RSS.
The two old module-directory scans accounted for 200 million candidate
visits on either shape. The reachability walk visits 19,999 vertices on
the star and 50,005,000 on the chain. The chain still computes transitive
reachability, with at most the current closure and the root closure live.

**S2 implementation and focused evidence.** Compact layouts are indexed
once by closed type. Raw and file inputs supply the same ordered operand
keys. Verification and execution resolve each operand against the canonical
row and share the derived physical layout. When 256 modules each reference
a structure with 1,024 fields, the shared case retains 1,024 fields and the
independent case retains 262,144. Fresh dev processes took 0.36 and 26.1 ms
for in-memory verification and 0.57 and 51.3 ms for wire decode. They used
4.9 and 56.2 MiB of peak RSS and emitted 13,556 and 131,439 bytes.

Companion framing and the selected header commitment are checked before
pool expansion. Decoding allocates against actual framed items and words
and bounds remaining dictionary-reference copies in proportion to expanded
input. LZ4 block sizes and repeated edges in expanded types are checked
before materialization. The writer releases records as it partitions them,
reuses companion digests and writes relocated word extensions directly.
Diagnostic admission shares required instruction positions and preserves
program liveness when watches are dropped. Source-free instruction editing
keeps short branches that fit. An out-of-range displacement promotes the
short branches together and recomputes positions once, bounding relocation
to linear work even when widening one branch moves another branch's target.

The independent word controls load 42 in bodies of at most 1,000 words.
Their root calls the last body. The 10-million-word case assigns 4, 3,
and 3 million words to three modules and shares one dependency. KBC
supplies two companions in reverse order. A separate program loads and
compares a 270 MiB printable string generated by Xorshift64 with seed
`0x940c3bae127f54d1` and ASCII bytes from `33 + state % 94`. This
references the stored data and returns true.

The flat 100,000-application control reached MIR and first hit the module's
16-bit struct operand table because emission populated it with all closed
layouts. First addressed use now assigns each operand slot. The definitions
remain available from the graph's type index. For example, a Native
`partial_cmp` adapter returns `Option<Ordering>` even if no body constructs
that enum. Runtime and frame preparation now use the bound storage for its
verified definition. An instruction that does construct the enum still uses
its caller's local operand plan.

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

**S3 installation and backend changes.** Named slots retain checked 32-bit
identities across successor installations. Direct calls, closure tags and
Native reservations separately check their actual packed operand widths.
Moving a body within a candidate does not move the inherited named slot.
Optional Native compilation checks trap and poll coordinates before entry.
Runtime and Native ABI identifiers remain unchanged. AOT manifest records
keep their fixed encoding and are checked against the available input
before allocation. A manifest control admitted 65,537 rows at high
function and module offsets.

The first 100,000-function source run used a 3,100,256-byte document with
100,007 lines. It stayed in source checking and was stopped after profiling.
Each body filtered the result of a complete module type-reference walk.
For one annotation per function, that performs about ten billion visits.
Sema now asks HIR for the current body's sites, while signatures and
other scopes retain their existing checks.

The first 10,000-module source run spent 51 CPU seconds in signature
preparation before it was stopped. Each source unit enumerated its complete
accessible namespace, including the same package's other source units. The
body environment repeated the walk for callables, statics and constants.
HIR already resolves written qualified paths when it records participation.
It now retains those foreign declaration hits together with direct scope
bindings. Sema projects contracts from those references, checks their exact
source units, and follows inherited trait and associated constraints. Local
trait surfaces use the owning module's headers, and checked alias templates
are shared across signature environments. Provider-supplied type identities
without a source path still require namespace access, including re-exports.
The package lock reader and writer also follow the actual graph. The former
package count, edge count and encoded-byte limits were removed together.

Independent review checked cyclic public aliases, initializer evidence,
optional section isolation and packed Native slots. Ordinary namespace
comparisons visit canonical pairs once. Retargeted edges can create a
product graph even for two sparse cycles, so only their additional pair
work is bounded in proportion to the stored declarations and edges.
Compact constants and Host field names share resolved dictionary strings.
Runtime linking reuses a literal by exact input identity during one link,
and publication compares each immutable string pair by contents once.
Debug, Reflection and Reload each receive an independent dictionary-copy
allowance. Stable Native admissions use checked 32-bit indices, and direct
Native relocation checks the 24-bit field where it is used.

##### P2b-S post-implementation audit

**All 23 repairs implemented and locally verified.** The baseline at `29d2dbc5a` passed all eleven
source checks. Five application builds failed at the boundaries below.
The six remaining applications ran with the expected returns. The repair
covers the three P1 findings, nineteen P2 findings and the P3 traversal.
The sections below retain the original inputs, mechanisms and references.
The following decisions supersede their descriptions of the old code.

| Finding | Implemented change and remaining protection |
| --- | --- |
| P1-01 | Compact clears written indices on consumption and block restoration. Rewrites reuse an index. Joins retain definite pairs and separately increase possible dirtiness, including scalar-only writes. Scratch and snapshot capacity count against 32 MiB. |
| P1-02 | Verified MIR owns instructions. Exec owns publication contracts and original initializer recipes. Editable MIR alone carries exact listings. Comparison streams normalized rows with typed references and bound call positions. Variable payloads use checked sizing and fallible reservation. Nested operands and local representations remain bounded. |
| P1-03 | Removed the shared pass counter, public allowance, estimates and debit-only tests. Cancellation, invalid input, representation failures and final verification remain observable. |
| P2-01 | Deleted linear SSA and optional self-tail accounting. Dense point construction, scope walks, reference expansion and convergence can multiply input and retain their owner checks. |
| P2-02 | Promotion reuses placement marks and can decline before commit on repeated frontier, predecessor or alias work. The local million-visit bound has no effect on another pass. |
| P2-03 | Rotation retains real row duplication and temporary capacity checks on the unmodified graph. |
| P2-04 | Private construction retains field-use eligibility and local undo on nested placement decline. Only a committed removal exposing another object restarts discovery. |
| P2-05 | Copy propagation uses entry facts for compatible single-store direct homes in call-free, non-suspending bodies, plus touched block-local slots. Scalar facts surviving synchronous calls have separate reset indices. Mutable joins stay with promotion. |
| P2-06 | Tuple aliases reverse the active chain in definition slots and compress it to the constant. Every use checks bounds and result type. Cycles and nonconstant endpoints fail. |
| P2-07 | Consecutive points of one lexical scope in a block share visible locals until initialization changes. Live rows and retained dense words remain independently bounded. |
| P2-08 | Forward and backward worklists charge amplified transfers and merges, including cyclic revisits. Empty park unions skip predecessors. Watch analysis starts fresh. Keep 100 million MIR work units, Compact F7, separate 32 MiB scratch checks and 64 MiB retained park storage for these remaining costs. |
| P2-09 | Window checking borrows types. Homogeneous ranges retain a start, bank, count and type. Mixed inputs retain order. VM root exemplars survive scalar grouping. Checked bank ends, operation IDs, materialized expansion and optional Native SSA input expansion still bound actual storage. |
| P2-10 | Interface preorder, membership and ordinal share an insertion-ordered index. Active-path cycle checks and the u16 ordinal bound remain. |
| P2-11 | Every switch arm is checked relative to its use PC and kept for dispatch. Flow propagates once per destination. Relocation moves unique tables out of one ordered set. Repeated visits retain the 32× limit. |
| P2-12 | Wire lookups borrow dictionary values and escaping shared strings use their existing owner. Owned names, applied views and parameter arrays still count against the 256× expansion bound. |
| P2-13 | Scope construction counts contributions as it builds each replacement. Watchers, simultaneous pending groups, retractions, bounded history and visit/candidate protections stay in the import solver. |
| P2-14 | Inference retries only on durable union or binding progress over finite site/role and annotation keys. Defaults preserve their order. Recursive expression depth, occurs checks, type expansion and cancellation remain. |
| P2-15 | Applied ancestry uses enter and leave events with one active declaration path. Keep independent edge, depth and expansion limits, scoped trait results and cost replay. |
| P2-16 | Both const phases share explicit per-file Host steps, including zero. The default skips counting. Depth defaults to 64. Both cache identities include presence and value. |
| P2-17 | MIR owns the append-only ordinary prefix and its planning summaries. Frozen bodies expose only dependency and external binding updates. Capture checks classifications, recomputes bridge edges and encodes static recipes. One source map reconciles supplied and discovered owners. Completion can only attach a manifest and append obligations. Optimized calls retain earlier indices. |
| P2-18 | Generated targets move from the checked inventory to publication. Supplied targets still compare against the independent inventory, including order. Editable inputs are checked before optimization or at final admission, preserving link diagnostics. |
| P2-19 | The old lease owns aggregate members. Reload history keeps access, kind, unit flags and service identity/role. Check common members against the verified candidate directory before binding and physical enum storage after binding. |
| P3-01 | Root reachability is checked once. Each importer lazily advances a shared frontier with a sibling cursor. Self lookups require no traversal. Native supplier enumeration and negative queries can exhaust that frontier. No transitive matrix survives linking. |

**Local measurements.** Windows x86-64, Core i9-12900K, 24 logical CPUs,
Rust 1.100.1, workspace dev profile, default CLI features and parallelism,
warm Cargo products, fresh standard source session per input. These are
counts and capacity measurements, without timing or throughput claims.
Temporary counters were removed. Repeat the inputs below with
`SourceSession::standard`, `compile_source`, `export` with each of
`OptLevel::None` and `Release`, application encoding, independent byte
loading and VM entry. All 22 runs returned the specified values and the
two text cases returned all bytes under both levels.

- For N = 233, 234 and 256 the measured peak windows were 234, 235 and
  257 slots. The following `pick` and 1,000 unary calls cleared 1,001
  entries in every case. Full-width clearing would visit 234,234,
  235,235 and 257,257 entries respectively. Release flow scratch plus
  retained snapshot buffers occupied 1,888, 1,896 and 2,072 bytes.
  These figures exclude CFG metadata and allocator overhead.
- The three copy-pass grids in table order had 801 × 130, 401 × 258 and
  801 × 258 blocks × locals. The former outgoing matrix would hold
  104,130, 103,458 and 206,658 local slots. The two local value arrays
  held 260, 516 and 516 slots, plus one store count per home and touched
  indices. There are zero predecessor comparisons in copies. For the
  largest grid Compact restored 116,058 initialized words with passes
  skipped and 5,285 with Release, with zero block revisits and 928,928
  and 42,320 bytes of flow buffers respectively. The six-block park loop
  revisited two blocks, copied 14 words and considered 18 merge words
  with 96 bytes of live scratch per solve.
- For `sample`, planning and capture together walked ordinary edges once
  and constructed one context without optimization. Release constructed
  two contexts and walked edges twice including final transformed MIR.
  No ordinary transcript was emitted in either case.
- With 10,000 modules each containing a local unit function, repeat the
  star and chain using module i as a dependency of the root or i−1. Enumerate the root, then ask
  each importer for itself. Both shapes visited 10,000 root vertices and
  allocated zero additional frontier entries. The prior eager traversal
  visited 19,999 and 50,005,000 vertices. These counts isolate visibility
  work within the linker.

**Local validation.** All eleven CLI checks and application builds now
pass. Independent VM loading of those files reproduced the SDK results.
The array, string and branch cases cover all five former build failures.
The following focused samples exercise distinct boundaries. Counts from
overlapping runs are kept separate.

- 67 tests across MIR, Compiler, Bytecode, Runtime and Sema covered
  placement, local snapshots, cancellation, promotion, a 32,768-link
  alias tail and cycle, admission, lost and conflicting evidence,
  retained specializations, GC and reload. A separate 13-test boundary
  run included exact array operands in both banks, no-exit liveness,
  coincident and wrong applied parents, service admission and release
  of the old image. Two additional Runtime tests independently changed
  service roles and bindings before installation and compared boxed
  versus direct storage for identical buffer variant members after binding.
  The 8 KiB static and editable literal test verifies
  rejection of a one-byte edit and preservation of the original recipe
  after explicit refresh.
- The 74 Bytecode tests selected with `wire::`, `verify::tests::`,
  `jit_projection`, `projection_keeps_partial` and `editing_between_shared`
  included valid, missing and mistyped joins, sparse park roots, watches,
  switch relocation, shared literal storage and repeated signature copies.
  A source probe added Left and Right paths to the same Parent<i32> and
  a separate Parent<bool> to the merged-parent fixture. Both upcasts
  dispatched correctly after application loading and main returned 42.
  Four Cranelift call tests and three SDK Compact JIT cases with
  `jit-entry-counts` exercised wide mixed arguments, staged roots across
  collection, self-tail calls and selection after reload.
- HIR solver tests and the explicit measurement (48 modules plus 96
  idle owners in the unrelated case) covered
  chains, diamonds, seeded cycles, idle owners and removal. Candidate
  totals for the named chain, glob chain, diamond, cycle, unrelated and
  removal cases were 124, 48, 129, 54, 220 and 76. Sema covered a chain
  of 256 dependent annotations, unresolved holes, occurs checks and
  cold/warm trait proofs. The SDK switched 2,000 shallow constants from
  default steps to explicit 100,000 and back on the same snapshot.
  Both analysis and program checking followed the selected policy.
- During integration, separate editable checking initially masked two
  link diagnostics. Final admission now preserves unresolved-function and
  invalid-instance errors, while optimization still checks supplied rows first.
  The initial 40-term const probe hit the independent depth guard. The
  16-term version isolates file-wide steps. Existing pass checks now
  assert values, remaining loads and observation points without requiring
  a later pass to remove a load already eliminated by promotion.

The repository structure check (1,916 files, zero violations), workspace
format check, workspace all-target Clippy with warnings denied and
`git diff --check` passed. The new MIR planning and visibility modules
keep snapshot ownership and importer scratch separate. No new structure
exceptions were needed.

Full workspace tests, exhaustive feature/backend combinations and
platform-specific AOT/LLVM execution stay in CI. The earlier S1–S3
large-scale measurements were not repeated wholesale. H0–H7 retain
ownership of incremental delivery.

**Original audit at `8196a1c43`.** The following reproductions isolate
work that depended on the shape of a single body.

Start with the [reproductions](#p2b-s-reproductions). Pair the MIR
changes with [optimization](#p2b-s-optimization) and
[evidence ownership](#p2b-s-evidence-and-reload). The remaining decisions
cover [verification](#p2b-s-verification), [frontend solvers](#p2b-s-frontend-solvers)
and [dependency traversal](#p2b-s-dependency-traversal).

###### P2b-S reproductions

**Reproduction and baseline.** Use `SourceSession::standard`, `compile_source`
and `export(&checked, Default::default())`. The table records export outcomes
from the retained `98c7ad1ce` build and the S3 build. On S3, compare
`kg check case.kgr` with `kg build case.kgr --app -o case.kapp` to reach
the failing lowering step. Source checking alone passes.

- Define `inc(x: i32)` returning `x + 1` and `pick(items: [i32])` returning
  `items[0u32]`. In public `main`, emit `val a = inc(0);`, then a literal
  array `val items = [a, a, …];` with N explicit elements, then
  `var x = pick(items);`. Emit M separate `x = inc(x);` statements and
  return `x`. In the split case, move the initialization through `pick`
  into `seed()` and start `main` with `var x = seed();`.
- Separately export `pub fn text() -> String` returning a literal of N
  ASCII `a` characters. Let `main` return 42.

| Input | `98c7ad1ce` | `8196a1c43` |
| --- | --- | --- |
| N = 233, M = 1,000 | Pass | Pass |
| N = 234 or 256, M = 1,000 | Pass | BytecodeLowering, F7 instruction verification work |
| N = 256, M = 1,000, split | Pass | Pass |
| M = 0, N = 507 then 508 | Pass then MIR limit | Pass then MIR limit |
| Text of 4,072 then 4,073 bytes | Pass then MIR limit | Pass then MIR limit |

These cutoffs describe the probes only. After repair, check export and
execution on the same inputs. Expect 1,001 for both call distributions,
1 with no extra calls and the exact string from `text()`.

**P1 — Peak argument window causes a new F7 rejection.**
[Window consumption](../crates/kagari-bytecode/src/verify/flow.rs) in
`State::apply` charges the input slots plus the entire window and clears
the whole window on each consume. One wide array therefore makes every
later unary call pay for the peak width. This existing work now exhausts
[the per-body allowance](../crates/kagari-bytecode/src/verify.rs) of
`64 × owned + 32,768`.

[HotSpot 25](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/classfile/verifier.cpp#L2814-L2824)
checks the current signature by popping its arguments. Compact has two
addressable banks. Check the current inputs and reset only staged state.
Both banks must be logically empty after consumption, including sparse and
surplus writes. A join can lose exact type information while a reference
may still be dirty. Preserve that distinction, definite initialization
and GC roots. Keep the existing instruction format.

Use one indexed scratch window per function and a vector of written
indices. The first write to a zero slot appends its index. Rewrites only
replace the type. On every consume, check the requested slots, zero the
listed entries and empty the list, even for a zero-argument call. This
uses [LLVM 20.1.8 SparseSet](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/include/llvm/ADT/SparseSet.h#L80-L96)'s
dense iteration idea. The current type array already gives membership,
so no inverse map, generation tags or extra set is needed.

At a reached block entry retain only definite `(slot, type)` pairs.
The first predecessor supplies them. Later predecessors filter the
stored pairs against scratch in place. Restore scratch from those pairs
after clearing the previous block's writes. Keep `staged_refs` separate,
joining by maximum including the scalar-only `Some(0)`. Queue on loss
of a definite fact or growth of possible dirtiness. Only consumption
cleans both. Include actual pair capacity and scratch in the flow memory
bound. Reuse the [partial joins and park masks](../crates/kagari-bytecode/src/verify/tests/async_cases.rs)
and [dirty backedge](../crates/kagari-bytecode/src/verify/tests/park_cases.rs).

Hold M fixed and vary N in the probe above. Count slots visited by the
later unary calls separately. Their reset work must stay independent of
N. Raising the allowance or moving the array into a helper leaves the
underlying cost intact.

**P1 — Ordinary MIR records inherit an existing opaque operand limit.**
Both builds fail in `MirLowering` with `LimitExceeded` (S3 reports
`Updates(LimitExceeded)`). [Canonical extraction](../crates/kagari-mir/src/program/updates/canonical.rs)
serializes a whole instruction, including framing, under the 4,096-byte
limit that [admission](../crates/kagari-exec/src/updates/admission.rs)
applies to `CanonicalOperand::Bytes`. Array width and literal length can
reach it independently of type depth and Compact encoding. Revise the
[activation contract](spec/module-activation.md#retained-demand-coverage-and-bounds)
first. Bring forward only the part of H4–H6 needed to retire ordinary
instruction transcripts on this path. Preserve pre-optimization initializer
recipes, retained call obligations, call index meaning and rejection of
independently edited MIR with stale evidence. Keep bounds on actual opaque
operands, nesting and allocation.

**MIR ownership after cutover.** [Rust 1.100.0](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_transform/src/lib.rs#L728-L750)
separates optimized function bodies from constant evaluation. Kagari
also has independent editable inputs and reload obligations. Use the
existing [MirProgram evidence parameter](../crates/kagari-mir/src/program/records.rs)
to keep those lifetimes distinct.

| Input and owner | What survives | What to remove |
| --- | --- | --- |
| Source compilation and verified programs | Keep origin, role, signature, captures, ordered call requirements, source ownership and required selections. The verified function owns its frame and instructions. | Remove `actual_format` and `actual_instructions` from [BodyRecord](../crates/kagari-exec/src/updates.rs), their reference walks and the ordinary instruction encoder on this path. |
| Static initializer and its lexical children | Capture the original recipe once before optimization, including direct bindings. Ordinary callees have their own contracts. | Do not clone the recipe as a second final listing. Leave Compact Recipe and Demand delivery unchanged. |
| Independently editable MIR | Build the exact normalized frame and instruction comparison input only at editable export, `updates::build` or `refresh`. Keep it in MIR alongside the editable evidence. Compare it against a streamed walk of the checked input before optimization or final admission. Discard it after comparison. | Move the comparison out of Exec. Avoid a second materialized listing, digest shortcuts and any way to skip comparison on supplied data. |

Use one normalization walk for the last two cases. Keep exact literal
bits, ordered operands, declaration references and call indices. A
`CanonicalOperand::Call` must still select the same typed requirement.
Move the encoded instruction, block parameters and edge arguments out
of the opaque leaf category into the existing normalized record. Size
its payload from the actual input with checked arithmetic and fallible
allocation. Keep typed references visible to the reference walk. Remove
the `Bytes` variant with its last producer. Never split one value into
arbitrary 4 KiB pieces. On the
editable path reject missing or extra rows, a changed frame, 42 → 43
with stale evidence and a rebound call index. An explicit refresh must
allow the valid edit. Extend the [existing owner test](../crates/kagari-mir/src/program/updates/tests.rs)
with the large literal through editable and initializer paths. Update
the activation clause before changing the representation. See the
[current activation contract](spec/module-activation.md#retained-demand-coverage-and-bounds).

**P1 — Optional MIR optimization exhausts the shared allowance.**
Reproduced on the local S3 dev build only. The first affected revision
is unknown. Generate `pub fn sample(arg: i32) -> i32` with N variables
`var x0 = arg;` through `x{N-1}`. For each j from 0 through M−1, emit a
separate `if arg > j { xK = xK + 1; }` with the literal j and K = j modulo N.
Initialize `var sum = 0;`, add each variable to it in order and return
`sum`. Let public `main` return `sample(1)`. Compare `kg check probe.kgr`
with `KAGARI_DEV_MIR=sample kg build probe.kgr --app -o probe.kapp`.

| Variables N | Branches M | Source check | App build | Expected result after repair |
| --- | --- | --- | --- | --- |
| 128 | 400 | Pass | Pass | 129 |
| 256 | 200 | Pass | Pass | 257 |
| 256 | 400 | Pass | MIR optimization work limit | 257 |

On the failing input the [pass trace](../crates/kagari-mir/src/passes/diagnostics.rs)
reported 35,811 units for constants and 21,218 for rotation.
[Promotion](../crates/kagari-mir/src/passes/promotion.rs) spent 471,485
units with no MIR change. Copy propagation failed after charging another
471,685, bringing the total to 1,000,199 against 1,000,000. A declined
optimization can therefore prevent a later pass from finishing. Retire
the shared debit without adding refunds. Verify the same
results with optimization enabled and skipped. Only the first branch
executes its increment for `sample(1)`.

###### P2b-S optimization

**P2 — Remove general work counters from compilation and verification.**
The remaining budget findings come from code inspection. Remove repeated
work and its accounting together.
Use the existing owners. Avoid a shared budget API, replacement multipliers,
new caches or a second verification pass.

**Delete directly.** Drop step charges from single scans of explicit
inputs such as [MIR block parameters and edge arguments](../crates/kagari-mir/src/verify/ssa.rs).
Keep their semantic checks. Remove the charge for each pair in
[Compact self-tail recognition](../crates/kagari-bytecode/src/verify/tail.rs).
This optional scan can currently reject an already verified body. Retain
cancellation in the traversals and delete accounting-only helpers, errors
and tests as their last consumers disappear.

**Make expensive optimizations optional.** [Rust 1.100.0 constant propagation](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_transform/src/dataflow_const_prop.rs#L29-L64)
can skip a large body or track fewer places. [HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/compile.cpp#L2833-L2871)
can abandon a compilation when its graph grows too large. Apply the
decision at the transformation that incurs the cost. Keep Kagari's
verified input usable when an optional transformation is declined.

In [MIR passes](../crates/kagari-mir/src/passes.rs) remove the cause of
amplification before deleting `PassOptions.max_work`, `Work.used/limit`,
fractional allowances, cost estimates, charge callbacks and the tests
that bisect debit totals. Keep cancellation polls in long traversals,
including dominance and cleanup. Use the current final verifier once.
Cancellation, invalid IR and failed allocation remain errors.

- [LLVM 20.1.8 mem2reg](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/PromoteMemoryToRegister.cpp#L754-L782)
  prunes join placement with live-in blocks. Keep Kagari's existing
  [placement](../crates/kagari-mir/src/passes/promotion/placement.rs)
  for eligible direct homes. Reuse its marks. Keep the single-store
  and write-only paths free of frontier construction. Charge only
  actual repeated frontier and predecessor visits if a local planning
  bound is still needed. A declined plan leaves the body unchanged.
  Commit only representable parameters and parallel edge inputs.
  Suspension, cells and observable debug homes retain their exclusions.
- [Rotation](../crates/kagari-mir/src/passes/rotation.rs) already limits
  duplicated rows and checks temporary capacity. Keep both checks on
  the immutable CFG. Delete the second estimate of rewrite effort.
- [Private constructors](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
  currently reserve a quarter of the remaining work. Keep the existing
  field-use, temporary-home and placement checks. Only a committed
  removal exposing a nested object may restart the walk. Delete row
  debit estimates. Nested SSA placement can still decline after stores
  were inserted. Keep the local undo for that case until placement can
  decide before insertion. Do not add a speculative CFG copy or transaction.

**P2 — Delete the block-by-local snapshot matrix with the P1 pass fix.**
[Rust 1.100.0 copy propagation](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_transform/src/copy_prop.rs#L10-L45)
unifies single-assignment copies. In [Kagari](../crates/kagari-mir/src/passes/copies.rs)
leave joins of mutable definitions to promotion. Delete predecessor lists,
the `outgoing` vectors and their full-width meets. Keep temporary aliases,
constant reuse and one block-local scratch vector cleared by touched
index. Invalidate affected facts at calls and suspension.

Preserve the [common snapshot in both profiles](../crates/kagari-compiler/src/tests/passes.rs)
without a second solver. During the existing definition scan identify
direct non-parameter homes with a single entry-block store of a unique
compatible value. In call-free, non-suspending bodies that store dominates
reachable successor loads. Use the value only after the store, preserving
the store, observation points, carrier and type. For other cross-block
cases keep the load unless promotion already supplied the value. Check
`agreed`, `divergent`, `across_call` and the loop in the
[fixture](../crates/kagari-compiler/tests/fixtures/debug-local-snapshots.kgr).
On the P1 grid measure retained slots and predecessor comparisons. Neither
should include a blocks-times-locals term from copies.

###### P2b-S verification

The limits retained here remain in force through H7. The
[post-reload storage review](#compact-verifier-storage-after-hot-reload)
covers window and Switch expansion, forward and backward scratch,
retained suspension maps and optional Watch analysis.

**P2 — Keep one worklist per analysis.**
[Rust 1.100.0 MIR](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_dataflow/src/framework/mod.rs#L284-L354)
processes dirty blocks in flow order. Keep Kagari's changed-block queues.
[Java 25](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.10.1)
can check incoming states against declared stack maps. Compact derives
them from final instructions. Add no serialized proofs.

- In [MIR SSA](../crates/kagari-mir/src/verify/ssa.rs) resolve a tuple
  index once by following aliases iteratively. Mark the active path in
  the existing definition slots, reject a cycle or nonconstant endpoint
  and replace the traversed aliases with the resolved index. Keep each
  use's tuple bound and result type checks. Exercise a long shared tail
  and a cycle. In [point analysis](../crates/kagari-mir/src/verify/analysis.rs)
  reuse the preceding visibility result only within the same block and
  lexical scope while local initialization is unchanged. Preserve every
  logical point. Keep the existing matrix reuse and separate limits on
  live rows and retained dense words.
- Forward joins intersect initialized bits and exact window facts.
  Possible dirtiness only increases at an entry. Backward liveness
  unions bits. Seed every reachable block, including no-exit cycles.
  Requeue once per outstanding change. In [park analysis](../crates/kagari-bytecode/src/verify/liveness.rs)
  skip empty unions and unchanged outputs. Reuse the CFG and scratch
  with fresh facts for optional watches. Preserve independent program
  roots when debug information is discarded.
- Finite monotone joins establish termination. They do not bound the
  cost of repeatedly scanning a wide loop. Remove ordinary visit debits.
  For cyclic revisits retain a local work bound on repeated transfers
  and edge merges while those can amplify input. Keep the current
  100-million and `64 × owned + 32,768` guards on uncovered work until
  its owner demonstrates equivalent protection. Delete each old counter
  with its last such use. Keep the separate 32 MiB flow, park scratch
  and watch storage checks and 64 MiB retained park check. Compare
  revisits, words copied and peak bytes on straight lines, repeated
  edges, no-exit loops and sparse awaits. A single linear scan should
  never exhaust a convergence guard.

**P2 — Keep Compact expansion proportional to actual use.**

- [Window construction](../crates/kagari-bytecode/src/verify/structure.rs)
  should borrow ordered signature and layout slots during checking.
  Represent a homogeneous run by bank, start, count and one type.
  Iterate the run for required slot checks. Preserve mixed-bank order,
  per-use bases and original root types through [sealing](../crates/kagari-bytecode/src/verify/operands.rs).
  Migrate consumers of contiguous slices together. Keep the 16 MiB
  expansion check on still-materialized rows until checked range ends,
  `u32` offsets and [Native SSA IDs](../crates/kagari-bytecode/src/native/ssa.rs)
  have their own bounds. A compact range also needs a bound on repeated
  expansion if consumers still enumerate it. Check mixed, empty and
  repeated wide calls through verification and actual Native lowering.
- [Interface ancestry](../crates/kagari-bytecode/src/catalog/interfaces.rs)
  already constructs a seen set and preorder. Replace the pair with
  one insertion-ordered index for membership, ordered iteration and
  target position. Keep active-path cycle checks, visibility and the
  `u16` ordinal bound. Drop the per-upcast linear search. Exercise a
  diamond with distinct applied arguments.
- [Switch verification](../crates/kagari-bytecode/src/verify/structure/control.rs)
  validates choices once per table and resolves offsets from each use PC.
  Validate every target. Collapse repeated destinations for propagation
  only where consumers need a set. Preserve ordered arms for dispatch.
  In [editing](../crates/kagari-bytecode/src/edit.rs) relocate directly
  into one insertion-ordered collection keyed by the resulting table.
  Its position is the emitted index. Move unique tables out in order,
  deleting the map-key clone and parallel output copy. Two PCs can
  relocate the same input differently. Keep the 32× check on cases
  actually visited until repeated relocation is bounded even for
  identical outputs. Test both identical and distinct relocations.
- [LLVM 20.1.8 StringRef](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/include/llvm/ADT/StringRef.h#L40-L53)
  borrows storage for its owner's lifetime. In [wire decoding](../crates/kagari-bytecode/src/wire/decode.rs)
  borrow dictionary values during lookup and reuse existing shared
  strings where they escape. Never keep an input buffer alive for a
  small name. Keep the [256× bound](../crates/kagari-bytecode/src/wire/io.rs)
  for owned names, signature arrays and applied views that still expand.
  Debit each actual copy once. Preserve independent optional sections
  and [F7](spec/bytecode/encoding.md#limits-and-invalidation). Compare
  shared literals and repeated owned signatures separately.

###### P2b-S frontend solvers

**P2 — Give each frontend solver an explicit stopping rule.**

- [Rust 1.100.0 imports](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_resolve/src/imports.rs#L724-L764)
  retry unresolved imports while progress is possible. Kagari's strong
  slots and globs can reverse a selection. Keep the [existing watchers](../crates/kagari-hir/src/imports/solver.rs),
  simultaneous closure of pending groups, bounded exact history and
  deterministic queue. Count final contributions during scope assembly
  or replacement, including removals. Delete the accounting-only scope
  scan. Keep the visit and candidate bounds for now. Eight checkpoints
  cannot exclude a longer oscillation. Removing these guards requires
  a decreasing measure covering retractions and reseeding. Reuse the
  [pending-glob and idle-module controls](../crates/kagari-hir/src/imports/tests/solver.rs).
- [Body inference](../crates/kagari-sema/src/typeck/body/solving.rs)
  already keys [variables](../crates/kagari-sema/src/typeck/inference.rs)
  by expression and role or annotation hole. Check that every role
  comes from a finite source or declared binder position. Each durable
  union or binding eliminates one unresolved root. Retry only on such
  progress, keeping numeric, propagation and divergence defaults in
  their current order and one final diagnostic pass. After confirming
  stable keys and irreversible transitions remove the 128-round cap.
  Keep cancellation, occurs checks and bounds on actual type expansion.
  Test a long dependent chain, an unresolved hole and an occurs cycle.
  Avoid a second constraint graph or a new per-expression cache.
- [Rust 1.100.0 trait caching](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_type_ir/src/search_graph/global_cache.rs#L73-L107)
  checks the available depth on a hit. Kagari's [root queries](../crates/kagari-sema/src/typeck/trait_solver.rs)
  can spend the remaining candidate allowance on associated outputs.
  Keep the existing constant-time cost replay for bounded queries.
  Preserve scope, minimum depth, remaining checks and cancellation.
  Never reuse provisional or unresolved results. Use the [warm and cold
  tests](../crates/kagari-sema/src/typeck/trait_solver/tests.rs) for
  selection, ambiguity, projections and exhaustion. In [applied ancestry](../crates/kagari-types/src/ty/inheritance.rs)
  replace path clones per pending parent with enter and leave events
  and one active declaration path. Check cycles before deduplicating
  normalized applications. Keep the distinct depth, edge and expansion
  protections. Do not share normalized views across proof scopes.

**P2 — Separate default constant evaluation from explicit Host limits.**
[Rust 1.100.0 CTFE](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_const_eval/src/const_eval/machine.rs#L903-L959)
tracks long evaluation in its interpreter. Kagari's [scalar evaluator](../crates/kagari-sema/src/typeck/const_eval.rs)
already memoizes each constant and breaks active cycles. Keep validation
of cycles, short-circuit behavior and the default depth of 64. Use
`Option<usize>` for [ConstLimits.max_steps](../crates/kagari-sema/src/typeck/const_budget.rs).
Default to `None` and skip step counting. An explicit
[Host limit](../crates/kagari/src/engine/source.rs) of `Some(n)`, including
zero or the former default 100,000, spans [both phases](../crates/kagari-sema/src/typeck/check.rs)
for the entire file. Update callers directly. Include presence, value
and depth in [cache identity](../crates/kagari-sema/src/db/semantic_cache.rs).
Reuse [SDK controls](../crates/kagari/src/engine/tests/source_snapshots.rs)
for the first exhaustion span, invalid initializers, zero and cancellation.
Switch the same many-constant source from default to explicit 100,000
and back across snapshots. Require the correct result on both query routes.

**Keep targeted protections.** Preserve recursive specialization and type
expansion guards, checked arithmetic, fallible allocation and Host resource
limits. Keep a local complexity bound for [pattern exhaustiveness](../crates/kagari-sema/src/typeck/body/joins/exhaustiveness.rs).
Pattern matrices can branch exponentially. [Rust 1.100.0](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_pattern_analysis/src/usefulness.rs#L789-L800)
also bounds this search locally. Preserve optional watch, query fingerprint,
spelling, native projection, inlining and tiered JIT limits where exhaustion
only declines optional work. [Required offline images](../crates/kagari-codegen/src/compact/graph.rs)
must report missing candidates before emission.

###### P2b-S evidence and reload

**P2 — Consolidate evidence preparation with the MIR cutover.**

1. [Candidate assembly](../crates/kagari-compiler/src/source/program/candidate.rs)
   selects source records once and passes authored associations with
   the frozen bodies. Move the merge from [attach_bodies](../crates/kagari-compiler/src/source/program/update_records.rs)
   to [MIR capture](../crates/kagari-mir/src/program/updates.rs). Build
   one source index and body-to-owner map there. Reject duplicates in
   supplied lists and conflicting owners. Coalesce repeated discovery of
   the same association. Retain foreign defaults and lexical children.
2. The original planning pass (retired with complete successors)
   owns summaries until the candidate freezes. Use the same [edge walk](../crates/kagari-mir/src/program/updates/edges.rs)
   for capture. Transfer a summary only for an unchanged body, target
   numbering and named-origin classification. Recompute for rewritten
   bridges or independently supplied inputs. Restrict completion to
   manifest attachment and [appending boxing obligations](../crates/kagari-compiler/src/source/program/boxing_evidence.rs).
   Replace the unrestricted mutable evidence callback before trusting
   generated associations. Preserve cancellation and the existing
   before-optimization notification.
3. With `OptLevel::None`, admit that completed candidate once. For
   transformed MIR, verify the final bodies and derive surviving calls
   in the same ordered directory seeded by earlier requirements. Never
   renumber a retained call. Rebuild only invalidated facts. Release
   preparation maps when linking finishes.
4. [Inventory](../crates/kagari-mir/src/program/updates/inventory.rs)
   supplies generated targets directly. Delete the swap, rebinding and
   self-comparison in `admit_generated`. Keep [independent admission](../crates/kagari-exec/src/updates/admission.rs)
   for a supplied target list. Both paths check initializer membership,
   source references, selections and final coverage. Count contexts and
   extraction walks with optimization off and on. Reject stale inventory,
   conflicting owners and missing optimized-away obligations.

**P2 — One owner for published aggregate members.**
[HotSpot 25 redefinition](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/prims/jvmtiRedefineClasses.cpp#L899-L963)
checks field identity and physical offsets. Kagari also has services,
applied generics and a separate enum representation.

- Keep [AggregateContracts](../crates/kagari-runtime/src/code/aggregate.rs)
  on `CodeLease` as the Runtime owner of ordered fields, variants and
  physical enum storage. Replace [ReloadFacts.layouts](../crates/kagari-runtime/src/code/reload.rs)
  on `LineageReloadState` with only the remaining declaration facts
  keyed by applied type. Keep access, shape kind, unit flags and service
  binding and role. Delete cloned member vectors from reload state.
- At the [existing compatibility check](../crates/kagari-runtime/src/code.rs)
  borrow the previous image's aggregate contracts and the candidate's
  checked layout directory. Compare common members once, before consuming
  the candidate. Later `check_reload` checks only independent installed
  storage facts. Preserve schema, demand and declaration error precedence.
  Neither owner needs a reference to an older image or a new global
  interner. Test same-size reorder, unit versus empty variant, changed
  storage, access and services, rejection atomicity and retained calls.
  Observe one member comparison and release after the last old lease.

###### P2b-S dependency traversal

**P2 — Retain recursive scope ownership.**
[Rust 1.100.0 monomorphization](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_monomorphize/src/collector.rs#L609-L649)
tracks recursion by declaration. Kagari [queues child batches](../crates/kagari-compiler/src/source/lower/lifecycle.rs)
and resumes [foreign requests](../crates/kagari-compiler/src/source/lower/instances/requests.rs)
after the original caller returns. A stack depth alone misses shallow
permutations of seven arguments (5,040 combinations). Keep the existing
[shared family counter](../crates/kagari-compiler/src/source/lower/recursion.rs)
and its 1,024 bound. Share across descendants, charge after exact-key
deduplication and isolate independent roots. Keep the empty ordinary
path. No ordering failure or measured reason to change the persistent
map or atomic representation was found. Vary which local or foreign
path discovers the same key first. A different admission result would
require fixing origin propagation before changing storage.

**P3 — Resolve visibility on demand.** The S1 star and chain visit
19,999 and 50,005,000 vertices respectively for 10,000 modules.
[LLVM 20.1.8 reachability](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/CFG.cpp#L146-L196)
uses a visited worklist. Kagari needs an exact authorization answer.
Keep the [root closure](../crates/kagari-mir/src/program.rs) once to
reject unreachable modules. For each importer answer self and direct
owners first. On a transitive query advance one local worklist until
the owner is found or the frontier empties. Preserve pending siblings
for the next query. Share that walk with [scoped evidence](../crates/kagari-mir/src/verify/ownership.rs)
and bindings. Exhaust it only on a miss or when [Native selection](../crates/kagari-mir/src/program/native.rs)
requires enumerating visible suppliers. Drop it after that importer.
No graph-wide closure matrix. Repeat the star and chain, check zero
additional transitive walks for modules using only local declarations, and keep
facades, cycles, missing owners and unrelated suppliers distinguishable.

**Acceptance for this repair pass.** Reuse the three P1 inputs and
affected [scale controls](#large-project-acceptance). Compare visits,
copied state and peak storage on the same inputs. For optional passes
compare observable results with the pass skipped and enabled. For
Compact, exercise independent bytecode with a valid join and a missing
or mistyped input on one path. Preserve cancellation and GC checks.
Remove temporary instrumentation. Record the work actually deleted
and the resource protected by each remaining guard. Keep CI-only
platform and full workspace results separate from local evidence.

##### Whole-program limits to remove

The table records the pre-S1 barriers and the intended replacements.
See [S1–S3](#p2b-s-implementation-sequence) for the implemented changes.

| Baseline barrier | P2b-S change | Protection that stays |
| --- | --- | --- |
| [Lowering](../crates/kagari-compiler/src/source/lower/instances.rs) defaults of 1,024 generic instances and 1,000,000 MIR instructions, including [module prefix debits](../crates/kagari-compiler/src/source/program/scheduler.rs) | Remove program quotas, remaining-allowance propagation and duplicate output debits. Deduplicate by concrete identity. Keep counts for measurement. | Deterministic order, cycle detection, growing type and specialization chains, checked storage and cancellation. Count distinct functions, layouts, interface instances and Native targets in the study. |
| [MIR analysis](../crates/kagari-mir/src/verify/analysis.rs) reserves a cumulative 64 MiB dense estimate and caps work at 100 million | Charge live scratch only while in use. Keep compact retained facts. Remove fixed request-wide estimates and step cutoffs for independent bodies. | Bound real per-analysis allocations and pathological convergence. Test sparse and dense inputs and a no-exit cycle. |
| [Compact directories](../crates/kagari-exec/src/decode_limits.rs) cap modules at 1,024, functions at 65,536, words and aggregate records at 1,000,000 each | Remove these graph caps from producers, readers, writers, relocation, catalog, verifier and [stable slot allocation](../crates/kagari-runtime/src/code/slots.rs). Separate module-local fields from graph counts. | Check actual field widths, reserved values, operand addressing and allocation arithmetic. Preserve per-bank and per-body encoding constraints. |
| [Input acquisition](../crates/kagari/src/engine/source/inputs.rs) and [artifact loading](../crates/kagari-bytecode/src/artifact.rs) impose independent 64 MiB totals. F7 also limits expanded input and 1,024 companion files. | Remove arbitrary aggregate source, file, companion, expanded manifest and vector allowances. Follow the same data through archive emission, linking, canonicalization, attachments and SDK file reads. Check package discovery and compiler-unit inputs for equivalent blockers. | Validate framing and counts before allocation. Bound individual expansion, overlapping buffers and cumulative amplification, including unused input. Honor Host restrictions and reject malformed dependencies. |
| [Graph](../crates/kagari-bytecode/src/catalog/graph.rs) and [verifier](../crates/kagari-bytecode/src/verify.rs) use fixed multiples of the old totals, including 32 million work units, two million expanded operands and 64 MiB of park maps | Remove multipliers tied to old ceilings. Bound the algorithm using validated structure and actual expansion. Retain only necessary maps. | Preserve complete control-flow, initialization, watch, safepoint, GC and suspension checks. Prevent repeated references or retries from bypassing real resource protection. |
| [Source records](../crates/kagari-compiler/src/source/provenance/update.rs) and [update evidence](../crates/kagari-exec/src/updates/admission.rs) formerly shared aggregate ceilings during ordinary compilation or installation | Remove blocking totals in P2b-S, including direct application-count comparisons. Move forward the necessary MIR, evidence and accounting deletions from H4–H6. A large eligible installation must remain reloadable. | Preserve complete current obligations, initializer bindings, fixed providers, cancellation and atomic rejection until the incremental path replaces whole-successor comparison. |

**Contract changes.** At the checkpoint that owns each change, specify
the affected rules in
[F7](spec/bytecode/encoding.md#limits-and-invalidation),
[artifact delivery](spec/artifacts.md#current-executable-contract),
[MIR and executable verification](spec/bytecode.md#verification-requirements)
and [publication](spec/module-activation.md#retained-demand-coverage-and-bounds)
before changing their readers or rejection rules. Include paired compiler
units where their contract changes. Keep the baseline and target distinct.

Trace counts through [archive headers](../crates/kagari-bytecode/src/wire/archive/header.rs),
directory arithmetic, relocation, [operand encoding](../crates/kagari-bytecode/src/word.rs),
Runtime and backend tables. Audit narrowing before removing each guard.
A u32 function ID does not widen a 24-bit instruction operand. Check
count versus highest index, reserved values, byte offsets and allocation
products on 32- and 64-bit hosts. Keep local u16 bank bounds. Where a
real format width blocks the target, specify and migrate that field and
all consumers together. Never truncate, silently omit code, or trust a
producer's declared size.

Apply matching checks to in-memory and file products.
Retire obsolete counters, error paths and old-limit
tests with their final consumers. Preserve an independent oracle for
each surviving rejection. Invalidate affected unpublished products
together. No parallel loader or global limits API.

##### Runtime limits API migration

**S3 API migration implemented.** The
[ordinary SDK surface](architecture.md#user-facing-resource-settings)
has two optional tuning choices. The same defaults serve small and large
programs. This Rust field rename is independent of Compact capacity and
requires no file, ABI or project configuration change.

1. Rename [`RuntimeLimits.bytes`](../crates/kagari-runtime/src/vm.rs)
   directly to `max_stack_bytes`. Retain `max_heap_bytes`, the `usize`
   types and defaults of 8 MiB and `usize::MAX`. Remove the old spelling
   without an alias, duplicate field or fallback. Preserve existing byte
   accounting, including spare capacity, and independent Native guards.
2. Change field reads, literals and destructuring together across Runtime,
   SDK, Std, Web, examples, benchmarks and tests wherever used. Cover
   [Scratch](../crates/kagari-runtime/src/vm/scratch.rs), Host reentry,
   guards and resumed execution. Leave unrelated byte fields alone. Update
   the [embedding contract](spec/embedding-api.md#synchronous-callbacks-and-typed-calls),
   [execution controls](spec/security.md#execution-control) and Rustdoc
   with the code. Keep the existing builder and actor constructors.
3. Verify default construction and overriding either field independently.
   Exercise both program kinds, engine inheritance and an actor override
   that leaves a sibling unchanged. Reuse stack and GC boundary cases for
   exact fit, exhaustion, cleanup and retry. Preserve distinct stack,
   heap and allocation failures. Check that conversion settings survive
   an actor override and a live update preserves both limits. Compile
   impacted consumers and confirm no old field use remains.

Keep advanced conversion, JSON and analysis options at their existing
owners. Do not expose internal resource counters through SDK defaults,
project manifests or CLI flags. Use default actor settings for the scale
cases unless the workload itself requires different execution storage.

##### Ownership and accounting

The S1–S3 decisions below describe the migration from the review baseline.
Use the [audit](#p2b-s-post-implementation-audit) for remaining work.

Apply the [validation reuse rule](architecture.md#large-project-scalability)
before removing a check. Eliminate repeated work first, then remove the
counters that measured it. Preserve independent validation of source-free
products, Host restrictions and cached inputs.
Use existing measurements. Exclude a global `ProgramLimits` API, size
presets, shared budget frameworks and speculative caches.

**S1 — Lowering.** The [scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs)
previously rebuilt the remaining allowance each round, even for unchanged
modules, and checked the final output again. S1 removed that bookkeeping. Use concrete
identities already collected by lowering to check deduplication and
reachability in the [existing cases](../crates/kagari-compiler/src/tests/lower.rs).
The [pending request queue](../crates/kagari-compiler/src/source/program/update_requests.rs)
uses an insertion-ordered index for each product kind. It deduplicates new
keys by membership and delivers each suffix in first-use order. Keep the
growing recursive case independent of project size.

Distinct applications reached from one recursive seed can also grow without
larger types. A seven-parameter swap and rotation reached 5,040 applications
with constant type depth. The local planner processes a root's newly discovered
bodies depth-first, using the active authored function IDs to count fresh
applications across descendant branches. In a second 840-byte control, separating
two mutually recursive declarations into different modules reached 10,080
applications before the guard, because each late call arrived as a fresh module
request. The source scheduler now carries the authored path and call span with
the first such request and hands it to the receiving module for actual admission.
The path uses the structurally shared [rpds 1.2 hash trie](https://docs.rs/rpds/1.2.1/rpds/map/hash_trie_map/struct.HashTrieMap.html)
so carrying an outgoing path does not copy its ancestors. A foreign generic
call, including a script callback selected by an authored body, retains this
temporary metadata when the caller has an active path. An existing concrete
key does not add an application. Independent roots open separate scopes
and completed MIR retains the assigned slot order. This follows the active path
used by the Rust 1.100.0 mono collector below, adapted to count branching
families across Kagari's append-only slots and module request boundaries.
Type shape and depth checks still stop expanding type expressions.

**S1 — Function signatures.** Replace the
[per-function signature scan](../crates/kagari-compiler/src/source/provenance/update.rs)
with the existing [module-local lookup](../crates/kagari-sema/src/semantic/signatures.rs).
This needs no format change. Preserve declaration ownership and missing-ID
failure. Compare work as the number of named functions grows. The
[library collector](../crates/kagari-compiler/src/source/provenance/update/library.rs)
already uses that lookup for templates. Keep its distinction between
template spelling and ordinary implementation references.

The first 100,000-function source run sampled a second quadratic frontend
operation. Each function's alias validation visited the module's complete
type-reference site inventory to filter by that function's owner, including
types on other declarations. One return-type annotation per function requires
about 10 billion candidate visits. Body validation now borrows the original
type sites from the HIR owner's source rows and applies the same body-range
and alias-bound checks to that slice.

The 100,000-application probe also exposed repeated nominal contract lookups
in linked MIR. `verify_members` scanned the defining module's complete
private-type list for each layout. It now uses the same exact declaration
index as public export verification, after applying the caller's dependency
scope. External Host bindings continue to require a public declaration.

After the source import fix, the 10,000-module probe sampled nearly all
remaining compiler time in the module scheduler. Its seeds iterated visible
implementations and aggregate declarations to select the current owner.
The seeds now read only the current owner's ranges in the checked catalog,
preserving the catalog's original visibility and ordering.

**S1 — Module visibility.** After computing transitive dependencies,
[linked MIR verification](../crates/kagari-mir/src/program.rs) formerly scanned the
whole module table twice per module to build a closure and a second,
retained evidence scope. Even a root with 9,999 independent leaves implies
200 million candidate visits in those two scans alone (`2 × 10,000²`
by inspection). Traversal of the dependencies adds further work.

- Resolve a known owner through the existing module index and check
  membership in the current module's dependency set. Preserve public
  facade traversal and public-only lookup for external types. Enumerate
  reachable modules only where a consumer such as [Native target selection](../crates/kagari-mir/src/program/native.rs)
  needs to search beyond the declaration owner.
- Group [scoped references](../crates/kagari-mir/src/verify/ownership.rs)
  by their source or body origin. Reuse the corresponding visibility
  set and release it after its last use. Preserve the [admission order](../crates/kagari-mir/src/program/updates/tests.rs).
  Reconcile body placement before checking references. An authored
  default can still be materialized by a foreign implementation. Avoid retaining
  every transitive closure or adding a global reachability matrix.
- Compare module visits and peak storage for a sparse star and a chain.
  A chain can still require quadratic traversal after removing the two
  scans. Check a permitted transitive call and an unrelated owner.
  [Compact access](../crates/kagari-bytecode/src/catalog/graph.rs) still
  requires the caller's own module or a direct import.

**S1 — Frontend and MIR analysis.** Reuse package and source input
counts where acquisition and ownership match. Inspect repeated HIR import
visits and candidate scans before changing work limits. Preserve parser
recursion and tree depth, constant evaluation, type expansion, generic
termination checks and deterministic module order. Simplify
[Trait search cost replay](../crates/kagari-sema/src/aggregates/implementations.rs)
only if cold and warm lookups agree at the same boundary, including
ambiguity, depth exhaustion and cancellation. Separate
[MIR scratch](../crates/kagari-mir/src/verify/analysis.rs) from retained
point sets. Release transient rows at last use and account for the
actual retained representation. Bound dense working state before
allocation. Compare sparse and dense bodies and split-module inputs.

**S1 — Authored ownership.** [Attaching bodies](../crates/kagari-compiler/src/source/program/update_records.rs)
already indexes each concrete body by owner. Use the insertion result
to append once, accept a repeated association and reject conflicting
owners. Remove the second linear search. Use the [admitted ownership map](../crates/kagari-exec/src/updates/admission.rs)
for the expected source check in [MIR](../crates/kagari-mir/src/program/updates.rs).
Preserve rejection of duplicate records in supplied evidence. Remove the
4,096-entry cap on source bodies and distinct call requirements across
construction, admission, accounting and reference walks. Keep independent
depth, operand width and allocation checks.

**S1 — Call requirements.** [Demand planning](../crates/kagari-mir/src/program/updates/edges.rs)
and [instruction extraction](../crates/kagari-mir/src/program/updates/canonical.rs)
both searched a growing call list before S1. For 1,500 distinct calls, insertion alone
requires 1,124,250 comparisons. At 1,000, looking up the existing entries
and then scanning again for membership in [edge validation](../crates/kagari-exec/src/updates/admission.rs)
requires 500,500 visits each against one million shared visits. These
counts follow from the loops. Replace the searches with a per-body index
keyed by the full requirement. Preserve first-use order and check
index meaning at each
call operand. Check membership through the same index and keep obligations
that survive an optimized-away call.

**S1 — Evidence lifetime.** On the optimized path, [linking](../crates/kagari-mir/src/program.rs)
previously refreshed the final evidence and later extracted the same
unchanged MIR again. S1 removed the second extraction.

| Boundary | What can differ | Decision |
| --- | --- | --- |
| [Before and after optimization](../crates/kagari-mir/src/passes.rs) | A removed call can still be required by an old caller. Frame layout and control flow can change. | Preserve original obligations and initializer recipes. Verify the final MIR and derive its execution facts once. |
| [Refresh and admission](../crates/kagari-mir/src/program/updates.rs) within one link | The linker holds the same final bodies throughout. Source associations, recipes and call indices still need checking. | Reuse the final extraction and inventory. Perform the remaining checks once before exposing the verified program. |
| [Separately supplied MIR and evidence](../crates/kagari-mir/src/program/updates/tests.rs) | A caller can change a constant from 42 to 43 or change a frame slot while keeping the old record. | Compare supplied records with the actual bodies. A successful earlier extraction cannot cover an editable input. |
| [Installed applications](../crates/kagari-bytecode/src/patch/directory.rs) | Each ordinary slot keeps its original contract. | Check replacements and new references against the installation. Reject incompatible drafts without changing the base. |

S1 removed the former 65,536-body/target ceiling in MIR,
[admission](../crates/kagari-exec/src/updates/admission.rs) and
[reference checking](../crates/kagari-exec/src/updates/references.rs)
with the shared accounting. Coverage and duplicate, missing or misplaced
record checks still apply.

**S2 — Layouts.** [KBC encoding](../crates/kagari-bytecode/src/wire/encode.rs)
already writes type references. Replace [expanded operand copies](../crates/kagari-bytecode/src/wire/decode.rs)
with references to checked definitions for file and in-memory products.
Preserve the ordering of local operand slots when resolving type keys.
Move [catalog](../crates/kagari-bytecode/src/catalog/definitions.rs),
VM and native consumers together. Remove deep equality and the
corresponding clone estimates once duplicate layouts cannot be supplied.
Keep type, kind, ownership, access and uniqueness checks. Compare one
large layout used by many modules with independent layouts.

**S2 — Diagnostics.** [Optional sections](../crates/kagari-bytecode/src/program/sections/admit.rs)
currently decode bodies with origins or watches again. Derive valid
positions from the [mandatory scan](../crates/kagari-bytecode/src/verify/structure/control.rs).
Exclude capture records and distinguish poll origins from watch
boundaries. Replace the [whole-program retry](../crates/kagari-bytecode/src/verify.rs)
with local handling of optional failures. Separate mandatory dataflow
from extra debug liveness. A valid watch can affect roots across await.
When discarding all watches, recompute roots in every affected
body before exposing them. Preserve fault and poll
PCs, current metadata discard semantics and cancellation. A bad watch
must neither mask invalid code nor restart unrelated verification.

**S2 — Verification.** [Direct calls](../crates/kagari-bytecode/src/catalog.rs)
look up the owner and dependency twice through `visible` and `access`.
Resolve once and keep [distinct failures](../crates/kagari-bytecode/src/verify/tests/access.rs)
for an absent dependency, denied access and an invalid body role. Reject
empty bodies once at catalog admission. Both the [catalog](../crates/kagari-bytecode/src/catalog/graph.rs)
and the [function scan](../crates/kagari-bytecode/src/verify/structure/control.rs)
debit every body against separate copies of the same word ceiling.
Remove both counters and the optional diagnostics debit. Keep [wire expansion](../crates/kagari-bytecode/src/wire/io.rs),
[graph work](../crates/kagari-bytecode/src/catalog/graph.rs), dataflow
scratch and retained park maps bounded where their costs differ. One
enclosing traversal cannot reset its allowance inside a module loop.
Preserve independent bounds on direct in-memory input and allocation
before decoding. Check bytes, elements, nested widths and depth where
they govern different growth.

**S3 — Stable slots.** [Installation](../crates/kagari-runtime/src/code/slots.rs)
uses the function count ceiling for a table inherited across generations.
Check the current body index and the next stable slot against their own
representations before narrowing. Replacements reuse their stable slots.
Verify a high-index replacement and an incompatible update on the same
base used for execution.

**Incremental publication.** [Patch verification](spec/bytecode/patches.md)
replaces whole-successor comparison. Retain checked static recipes,
layout requirements, ordinary slot contracts and provider authority.
H7 [measured](performance-baseline.md#incremental-reload-and-tiered-startup)
the original and incremental paths with the same scale inputs.

**P0-1 through NA07, optional native work.** Keep
[SSA controls](../crates/kagari-codegen/src/compact/graph.rs) internal.
Retire counters that track only eliminated work or duplicate the same
growth. Bound actual graph growth, compiler work, scratch, queued jobs
and resident code. Preserve actor and conversion limits, explicit
cancellation, GC safety, stack checks and cleanup.

##### Large project acceptance

**Scale cases demonstrated locally.** Generate reproducible inputs
using existing producers and independent source-free controls. Scale
each dimension separately so an early failure cannot hide another
barrier. Also run a representative mixed project with shared dependencies,
generic containers, traits, closures, statics and ordinary business logic.
These are test sizes only. No implementation may branch on them.

| Workload | Required observation |
| --- | --- |
| 1,000,000 source lines and 10,000 linked modules, varied independently | Compile, emit, load, bind and execute known results. Record physical files, source bytes, reachable modules and emitted products. |
| 100,000 functions and separately 100,000 distinct generic specializations | Resolve and execute low and high indices. Check actual emitted instances, deduplication and stable slot identity. Include a recursively growing negative control. |
| 10,000,000 Compact words and a separate valid artifact of at least 256 MiB | Exercise direct in-memory products, separate KBC dependencies and KAPP. Measure actual input, expanded and retained bytes separately. Use referenced data for the large file. No padding-only witness. |
| Same large program, one edited function | Verify current whole-successor correctness, preserved eligibility, retained calls and failed publication rollback. H7 separately measures incremental work and 10,000 successive fixes on this base. |

Reuse the [review inputs](#p2b-s-review-baseline). All instance splits
and both call distributions must reach verified MIR under default
settings. Compare lookup counts as the number of distinct callees grows
to confirm the quadratic searches are gone. Require the split graph to
return 42 in memory and through KBC and KAPP. Vary dependency order and
sharing. Check
that exact and adjacent true encoding boundaries still behave correctly.
Exercise truncated lengths, decompression amplification, oversized
windows, deep types, interrupted verification and failed reservations.
Keep source-free editing, optional metadata, provider and stripped controls.

Use [existing scaling findings](toolchain-and-frontend-architecture-review.md)
to investigate repeated construction and dense cross-products. Record
stage times, peak and retained memory, work counts, file sizes, first
failure and actual VM and JIT execution under the [scorecard](#scorecard).
Compare successive scales and the unchanged small baseline. Keep local
runs focused and put heavy generated cases in CI or the designated
measurement environment. Recheck affected AOT and LLVM consumers under
their existing contracts. An unrun or blocked case stays open. A clean
rejection alone cannot establish capacity.

###### Source-route measurements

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

The first generic run spent 2,331 of 2,342 samples in the aggregate catalog's
per-declaration binder lookup. A file of 100,000 independent structures was
repeatedly enumerated even for owners with no binders. [Sema](../crates/kagari-sema/src/declarations.rs)
now follows the exact HIR identity from ordinal zero through its contiguous
owner-local binder records. It no longer scans or sorts the module inventory.
On retry the source check finished in 35.167 s with 859,616 KiB retained
RSS. A source sample attributed the remaining verification time to alias
context lookup visiting aggregate headers for primitive references. Alias
validation now selects only actual alias applications and locates their
non-function owners by binary search over the existing HIR item order. MIR's
subsequent layout validation hit a second repeated scan over the declaration
inventory. The checked declaration index now supplies those lookups.
The first explicit flat case then reached verified MIR and failed F7 during
Compact verification. Each concrete type reserved an operand row even though
the code used the type only as a specialization argument. The emitter now
retains closed definitions from checked MIR and assigns each narrow struct
or enum operand position when an emitted instruction first addresses that
shape. The split control independently reached the full 100,000 applications
through the earlier emitter with 25,000 applications per owner. The flat
control passed through KAPP and actual JIT after this separation. Both checked
the exact number of emitted `apply` instances even with repeated low/high calls.
The actual struct operand control used `MakeStruct` on every declared shape
within one module. At 65,535 shapes it passed verified MIR, Compact, KAPP,
VM and JIT, with a 6,237,069-byte KAPP, 622,261 words and 1,484,161,024 B
compile peak RSS. At 65,536 shapes the same route reached verified MIR and
rejected the first out-of-range operand at its `MakeStruct` source span
with `CompileLimitExceeded` for `compact module struct operands`. The
adjacent compile attempt peaked at 1,452,408,832 B.

##### Delivery and acceptance across decoupled checkpoints

**Local scale results at `8196a1c43`.** The
[post-implementation audit](#p2b-s-post-implementation-audit) records subsequent repairs separately.
S1 admitted the instance splits and covered
recursive growth, owner visibility and MIR allocation boundaries. S2 passed
source-free relocation, optional-section isolation and the direct and split
delivery routes. S3 passed the default scale cases, actual VM and JIT execution,
and whole-successor publication and rollback with retained provider calls.
The exact addressed layout boundary was checked on both sides. The full
pipeline uses the wide definition directory even when a function has no
instruction that addresses its type argument.

The structure checker, workspace formatter, workspace Clippy and diff check
passed. Focused checks covered source imports and generic recursion, linked
MIR, independent Compact verification and editing, provider and closure
retention, package lock validation, and Native packing. The SDK AOT consumer
build and the compiler-free loader check passed. Local LLVM tests covered
IR emission. Windows DLL loading and actual LLVM execution, full workspace
tests and exhaustive feature/backend matrices remain in their CI scope.

1. **P2b-S through H7.** Finish the P2b-S checks above before H0. Carry
   forward the same workloads and baseline metrics. H0 records extraction
   passes, decoded bodies, layout copies and live storage. H7 measures
   changed and unrelated work separately. Distinguish memory improvements
   from wire savings. Keep current source-free and backend coverage.
2. **P0-1 through NA07, JIT isolation.** Bound transformations from
   the first mutable pass. Observe cancellation at safe boundaries and
   identify non-interruptible backend work. Decline optional work before
   entry where fallback is permitted. Prevent repeated failed submissions
   for unchanged inputs. A missing [required entry](spec/jit.md) fails
   linking or publication. Exercise a huge body beside a small hot sibling
   in both orders, with expansion on and off. Check actual entry, results,
   faults, roots, retirement and no replay of completed effects. Recheck
   park accounting at NA08.
3. **NA09, integrated scale.** Run the same million-line project through
   compilation, encoding, loading, verification, binding, first call,
   sustained execution and reload with a retained caller. Report source
   bytes, words, phase times, peak memory, retained bytes and code size.
   Vary module count, generics, closures and body size independently.
   Compare cold and warm cases under the [scorecard](#scorecard) and
   [stability checks](#na05-optimization-stability). Keep formal runs
   serial. Verify no JIT setup cost on interpreter-only hosts. Larger
   probes are sizing studies only. Keep the existing independent hypotheses
   of ten million lines, one million words per body, ten million per package,
   fifty million per graph, one million functions, 65,536 modules and 1 GiB
   of aggregate input separate from defaults and supported capacities.

**Reference mechanisms.** The [Rust 1.100.0 mono collector](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_monomorphize/src/collector.rs)
indexes uses, traces roots and checks recursion along the instantiation
path. Its [MIR pass manager](https://github.com/rust-lang/rust/blob/1.100.0/compiler/rustc_mir_transform/src/pass_manager.rs#L298-L369)
gates per-pass validation separately from phase checks.
Kagari also accepts independently produced code, so compiler reachability
cannot exempt a Compact body from verification. [JVMS 25 §4.11](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.11)
ties representation limits to individual classes and methods. Compact
must check its own operand widths and Runtime must separately account
for slots inherited across updates.

[wasmparser 0.240.0](https://github.com/bytecodealliance/wasm-tools/blob/v1.240.0/crates/wasmparser/src/validator/func.rs#L22-L52)
returns storage for reuse by the next function validator. Its
[module limits](https://github.com/bytecodealliance/wasm-tools/blob/v1.240.0/crates/wasmparser/src/limits.rs#L15-L24)
serve cross-engine consistency. Kagari can reuse scratch while keeping
suspension facts with their body. Its linked graph can span many files.

OpenJDK 25 build 36 [shares instruction positions](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/classfile/verifier.cpp#L674-L690)
across handlers, locals and stack maps. It [rechecks linkage](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/oops/instanceKlass.cpp#L884-L928)
after work that can link the class recursively. Kagari can share immutable
positions while checking the current installation at commit.

The [Rust MIR dataflow guide](https://rustc-dev-guide.rust-lang.org/mir/dataflow.html)
describes consumers querying computed facts. Kagari also needs separate
receiver validation and debugger roots across suspension. OpenJDK 25
build 36 separates stream bytes, depth,
references and array size in [ObjectInputFilter](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/java.base/share/classes/java/io/ObjectInputFilter.java#L818-L824)
and checks [C2 node consumption](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/compile.cpp#L2834)
inside compilation. Kagari must also bound decompressed linked graphs,
prove all Compact bodies and honor explicit JIT entry requirements.

#### Compact verifier storage after hot reload

**08 implementation after [HR7](performance-baseline.md#hr7-paired-acceptance).**
The [verifier results](scale-audit/i-verifier.md#combined-solver-and-linking)
supersede the original cost model below. All five fixed byte tests were
removed. Forward state transfers ownership across single-predecessor
paths. Its shared groups and staged pages are bounded by local bank
widths and charged forks, intersections and revisits. This avoids
replaying the CFG once per group. Suspension and local roots use a
single-word solver, with event storage charged to actual reads, writes
and changes. Canonical fingerprints stream F5 words from the seal.
CV04 `verify cliff 1 1 13` passed 54 pairs and 734 JIT runs. Focused
verifier, lowering, Runtime and reload tests, structure, formatting,
workspace Clippy and diff checks passed. The dense suspension peak and
arbitrary-site query penalty remain documented. Full matrices stay in CI.

**Original storage review.**
Use current reload ownership and the [replayed threshold pairs](architecture-audit/README.md#priorities-on-main)
as the baseline. Keep the [P2b-S protections](#p2b-s-verification) until
each replacement is verified. The goal is to
retire five fixed per-body byte ceilings by eliminating the allocations
they protect or bounding the remaining expansion at its consumer.
[Verification](spec/bytecode.md#verification-requirements) and
[F7](spec/bytecode/encoding.md#limits-and-invalidation) still apply to
independent input and changed bodies. Keep derived state out of the file.
Specify any change to rejection rules before implementation.

**Why the two 32 MiB dataflow checks overlap today.** In
[function verification](../crates/kagari-bytecode/src/verify/structure.rs),
forward flow finishes and releases its snapshots before backward analysis
starts. Let `B` count reachable blocks, `R` reference locals and `S` scalar
locals. The formulas below count bitmap payload. Forward flow charges
additional storage for the outgoing window.

| Owner | Bytes charged today | Lifetime |
| --- | --- | --- |
| [Forward flow](../crates/kagari-bytecode/src/verify/flow.rs), `MAX_STATE_BYTES` | At least `8 × (B + 1) × ceil((R + S) / 64)`, plus the working window, written indices and per-entry definite slot/type pairs | One working state and a snapshot per reached block until CFG construction finishes |
| [Backward liveness](../crates/kagari-bytecode/src/verify/liveness.rs), `MAX_LIVE_STATE_BYTES` | `8 × (B + 1) × ceil(R / 64)` for a body with any Await | One working row and one live-out row per reached block, reused with fresh facts for Watch |

For example, 8,192 reachable blocks and 32,768 reference locals fill
32 MiB with the block rows alone. The working row adds 4 KiB. Forward
flow fails first even with one Await and no live references at suspension.
Today a successful forward check implies the backward row check passes.
Neither counter covers predecessor lists or the entire CFG. Reducing
forward storage breaks the implication. **Bound backward storage before
relaxing forward admission.** Deleting the duplicate check alone saves
no rows and admits no additional bodies.

**1. Remove repeated expansion (`expanded_bytes`, 16 MiB).**

- Keep homogeneous runs. For mixed [windows](../crates/kagari-bytecode/src/verify/structure.rs)
  derive relative slots from the existing signature, fields or captures.
  Migrate [sealed operands](../crates/kagari-bytecode/src/verify/operands.rs)
  and their VM and Native readers together. Share ordered layouts where
  they must survive verification. Keep use-specific bases, ancestor,
  exact Value/Cell types, root exemplars and initialization checks.
- Validate Switch choices once per table. Resolve every relative target
  at every use under V-EDGE, including unreachable uses. Share ordered
  offsets, iterate distinct destinations for propagation and preserve
  parallel edges for consumers that need arm identity. Replace per-use
  target arrays through `Control`, `VerifiedFlow` and
  [Runtime dispatch](../crates/kagari-runtime/src/code/control.rs).
  Sort keys once per used table and measure resolving the selected offset
  with `Starts` against prelinked dispatch. Editing between two uses can
  split a table. Never share absolute targets by table ID alone.
- Delete the debit after both migrations. Account for real predecessor
  edges, repeated enumeration, checked range ends, edge offsets and
  Native SSA IDs at their owners. Keep optional Native expansion isolated
  from executable admission and honor required entry.

**2. Bound backward scratch and retained suspension maps separately.**

- Keep the changed-block queue. Start live-out empty, share unchanged
  words and propagate only changes. Seed all reachable blocks, including
  no-exit cycles. Avoid allocating dense rows for blocks with no demand.
  For dense, distinct states, solve independent groups of reference words
  with reusable block scratch. For a group of `k` words, the row payload
  is at most `8 × (B + 1) × k` bytes. Release each group before the next.
  Index relevant reads, kills and Watch events once. Skip untouched groups
  and keep ranges compact. Count repeated edge visits and range expansion
  against the existing work protection. Retire `MAX_LIVE_STATE_BYTES`
  only after bounding total scratch, including indexes and predecessors.
- Record only PC and ordinal during the scan. Emit exact sets at Await
  during the final backward traversal. Share empty and equal maps within
  the selected body. For 16,384 sites and 32,768 slots the old program
  bitmaps alone cost 64 MiB, even for a single shared live set. If every
  site changes one word, whole-map deduplication still copies and hashes
  full rows. Track changed words and compare indexed deltas with shared
  chunks. Bound reconstruction for arbitrary sites by starting a fresh
  snapshot when replay would cost a full row. Emit directly from grouped
  analysis without assembling a site-by-slot matrix. Bound genuinely
  distinct output against verified input and charged expansion before
  removing `park_bytes` (64 MiB each for program and Watch budgets).
- Migrate [parking and inspection](../crates/kagari-runtime/src/vm/parking.rs)
  with the [suspension contract](spec/bytecode.md#current-suspension-data).
  Keep unreachable sets empty, kill the old result, root the pending
  operand independently and retain disjoint debugger-only demand.
  Preserve aggregate root locations, ordered saved references and old
  frames across publication. Release indexes after construction and
  maps with the last body owner. Discard optional Watch demand on
  resource exhaustion and propagate cancellation. Step 4 covers the
  temporary index that supplies Watch demand to both analyses.

**3. Retire the forward limit (`MAX_STATE_BYTES`, 32 MiB).** Pass state
through single-predecessor acyclic paths and keep snapshots at merges
and cyclic entries while they can change. Preserve reachability and
the staged reference prefix needed by sealing even after releasing a row.
Share unchanged initialization words and definite window entries. An
intersection can lose an exact type while a staged root remains possible.
Keep scalar-only dirtiness distinct from clean. Consume resets the whole
window and every back edge requires a clean window.

For dense joins with unrelated facts, partition initialization words
and exact window slots separately. Each position depends only on that
position in the incoming states and the block's writes and resets. Track
possible dirtiness and the maximum staged reference prefix across the
whole window independently. Preserve entry seeds, reads before writes,
pre-step watches and convergence on late back edges. As in the backward
pass, release one group before processing the next. Include live window
pairs and grouping costs in the peak. Keep ordinary acyclic paths to one
pass. Sparse storage alone cannot justify deleting either guard.

**Downstream requirement for step 3.** [Root preparation](../crates/kagari-bytecode/src/native/jit.rs#L67-L113)
can call the [local root solver](../crates/kagari-bytecode/src/verify/roots.rs#L44-L111)
for an ordinary function with references even without JIT or Await.
It propagates one word at a time but keeps `input` and `killed` for every
block and word. At 8,192 blocks and 32,768 references, admitting the
example above would expose `8,192 × 512 × 16 = 64 MiB` of lanes alone.
The current rejection precedes this allocation.

Before increasing accepted widths, bound live lanes, predecessor storage,
the reverse recording pass and repeated edge visits together. Evaluate
reusing step 2's word grouping strategy for this independent solver.
Preserve exact roots before and after each instruction and at suspended
calls, usage counts where requested and placement-specific maps. Account for checked growth and cancellation.
Measure peak simultaneous lanes and retained runs on chains, joins and
cycles. Compare maps to a small independent solution. Exercise
[complete installations](../crates/kagari-runtime/src/code/compiled.rs#L169-L208)
and [patches](../crates/kagari-bytecode/src/patch.rs#L210-L226) with JIT
off, canonical Native placement and changed placement. Verify a collection
at an active frame and a suspended frame independently.

**4. Replace Watch snapshots (`MAX_WATCH_BYTES`, 32 MiB).** The
[Watch sweep](../crates/kagari-bytecode/src/verify/origins.rs) charges two
events per interval, one alias count per local and a mask containing
every active word whenever any slot changes visibility. It omits empty
words but repeatedly copies unchanged ones. The counter excludes tree
nodes and spare vector capacity. This scratch overlaps forward analysis
and debug liveness. It is independent of both 32 MiB row checks above,
the [Watch work budget](../crates/kagari-bytecode/src/verify.rs) of
33,554,432 units and the retained Watch roots in step 2.

For a sizing example, watch one slot in each of 512 words throughout
4,097 one-word instructions. Also watch a second slot in the first word
at each odd PC for one instruction. The 2,560 intervals yield 4,097
masks with 2,097,664 word entries. At 16 bytes per entry the requested
payload alone exceeds 32 MiB. Recording only changed words needs 512
initial values and 4,096 updates, excluding terminal events in both
counts. Measure peak bytes separately.

- Reuse checked half-open intervals. Sort endpoints by bitmap word, PC
  and bit. Process one word with 64 checked alias counts. Combine ends
  and starts at the same PC before emitting one changed `(pc, bits)`
  value, including transitions to zero. For `N` intervals there are at
  most `2N` changes and at most one directory entry per touched word.
  Reserve fallibly, release events after construction and drop the index
  after verification. Preserve names, ranges and ambiguity rules in
  [Runtime binding](../crates/kagari-runtime/src/vm/debug.rs).
- Seek each relevant word at block entry for forward flow or the last
  instruction for reverse flow, then walk changes in traversal order.
  Reposition on worklist revisits. Check definite initialization at
  block entry for active watches and on activation before the instruction
  writes. Within a block initialization only grows. Test interval overlap
  with unreachable blocks even when no Await exists. In reverse, include
  active pre-step watches after killing writes, including a watched old
  Await destination. Exclude scalar bits sharing the last reference word.
  Bound seeks, sorting and revisits under optional work accounting. Avoid
  replaying from PC zero or materializing a block-by-word index.
- Remove `Step.watch`, full snapshots and the byte counter together
  once all three consumers migrate. Preserve [F6](spec/bytecode/encoding.md#optional-sections).
  Invalid positions discard diagnostic metadata. Unprovable watches or
  optional resource exhaustion drop watches across the product, including
  prior debug-only roots, while retaining valid origins and program roots.
  Cancellation and mandatory failures propagate. Check overlapping aliases,
  adjacent intervals, reverse visits and late failure against direct interval
  membership. Measure peak live storage and work on the sizing example.

**Reference mechanisms.** [LLVM 19.1.7 live ranges](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/llvm/include/llvm/CodeGen/LiveInterval.h#L242-L270)
support indexed seeks and sequential traversal. Kagari needs both for
out-of-order block visits and must combine overlapping debug aliases
before querying a word. [wasmparser 0.225](https://github.com/bytecodealliance/wasm-tools/blob/v1.225.0/crates/wasmparser/src/validator/operators.rs#L999-L1024)
borrows call types and [iterates branch targets](https://github.com/bytecodealliance/wasm-tools/blob/v1.225.0/crates/wasmparser/src/validator/operators.rs#L1854-L1884).
Compact uses banked windows and shared PC-relative tables.
[Rust 1.92 dataflow](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_mir_dataflow/src/framework/mod.rs#L247-L280)
requeues changed joins and [chunked bitsets](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_index/src/bit_set.rs#L426-L474)
compress uniform chunks. Width partitioning addresses Kagari's additional
need to bound dense analysis of independent bytecode.
[HotSpot 21 build 35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/oopMap.cpp#L711-L739)
shares empty and consecutive equal maps. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/liveness/plive.go#L824-L885)
indexes unique maps per function. [V8 15.0](https://github.com/v8/v8/blob/branch-heads/15.0/src/codegen/safepoint-table.cc#L416-L435)
encodes XOR changes and [.NET 9](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/gcinfo/gcinfoencoder.cpp#L1914-L1967)
indexes chunks of lifetime transitions. Kagari must also recover debugger
demand and resume the exact leased body after reload.

**Exit evidence.** Compare each change with the same post-HR7 inputs. Vary
shared Switch uses, mixed calls, block count, slot width, staged writes
and Await count independently across the old thresholds. Isolate the
backward solver while forward admission masks its old limit, then repeat
end to end. Include sparse, identical and dense distinct states, diamonds
and no-exit loops. Cross-check small cases against an
independent dense solver, including [partial joins](../crates/kagari-bytecode/src/verify/tests/park_cases.rs)
and [loop and Watch cases](../crates/kagari-bytecode/src/verify/tests/async_cases.rs).
Sample source and independent split bytecode, malformed targets and
windows, VM and actual Native execution, GC during suspension and a patch
with a retained frame. Report first blocker, peak scratch, retained bytes,
edges visited, words copied and time for verification, linking, dispatch
and parking separately. Preserve checked arithmetic, fallible allocation,
Host limits, cancellation and work bounds on amplification. Keep any
guard whose replacement lacks worst-case evidence and record the gap here.
Full workspace tests and exhaustive backend and platform coverage stay in CI.

#### Towers reconstruction baseline

**Why investigate.** In [Towers](../benchmarks/suites/awfy/micro/towers.kgr),
`pop_disk_from` reads an option, updates the pile, clears the disk link and
returns `Some(top)`. The caller immediately tests and projects that result.
[Direct storage](../crates/kagari-bytecode/src/verify/layout.rs) already avoids
a box for this payload on arm64. Each successful reconstruction still stages
an operand and executes `MakeEnum`.

On `777a453cf`, returning the original option after the same writes reduced
`MakeEnum` from 14,762,400 to 9,847,800 per 600 towers. Direct calls stayed
at 19,668,601. VM process medians were 927.10 / 922.03 ms before and
847.09 / 843.83 ms after. This source control also removed one staged move
per transfer. It does not isolate dispatch cost or predict an automatic gain.
Reproduce with `val original = self.piles[pile]`, `val top = original?` and
`original` as the success result. Keep the official input unchanged.
M1 Max arm64, macOS 26.6.2, rustc 1.100.0, default Cargo parallelism,
release worker with source, jit and stdlib, VM selected, checked arithmetic,
normal GC, cancellation off. Prebuild both KBCs, use fresh serial processes
in reverse order on round two, two warmups and three samples each. Count
instructions separately. See [IE20](compiler-mir-modernization-plan.md#ie20-one-reference-options-and-temporary-elimination)
for the earlier storage and fixed-target experiments.

#### NA05 fast path review

**2026-12-16, `777a453cf`.** A scan of compiler, verifier, VM and native
selection found no dispatch keyed to the AWFY case names. Two controls
did expose large costs from changes unrelated to the work performed.
Address them within A–C and repeat the controls under E. These are local
diagnostics, outside the official scorecard.

**A. Registering an unused Host type.** Compare the same KBC bytes with
[standard_engine and host_engine](../benchmarks/src/micro_ops.rs). Only
the latter binds the empty `Marker` type. Neither issues a handle. Times
are µs per entry, before and after registration. Ratios above one are slower.

| Workload | VM | VM ratio | Cranelift JIT | JIT ratio |
| --- | ---: | ---: | ---: | ---: |
| [Arithmetic](../benchmarks/suites/matched/arithmetic.kgr) | 192.32 → 514.65 | 2.68× | 31.18 → 31.51 | 1.01× |
| `i = add(i)` with `add(x) = x + 1` | 659.40 → 1316.52 | 2.00× | 15.64 → 15.62 | 1.00× |
| [Reference array exchange](../benchmarks/suites/matched/micro_ops/data.kgr) | 451.11 → 1599.15 | 3.54× | 19.75 → 19.66 | 1.00× |
| [Towers](../benchmarks/suites/awfy/micro/towers.kgr), 600 | 916286 → 1490471 | 1.63× | 28638 → 28624 | 1.00× |
| [Ray sampling](../examples/numeric-sampling.kgr) | 41.51 → 50.62 | 1.22× | 32.77 → 32.82 | 1.00× |

Before the repair, [VM dispatch](../crates/kagari-runtime/src/vm/dispatch.rs) used the presence
of a Host store to disable the entire macOS arm64 segment and several
call shortcuts. Even arithmetic loses the segment. The array case also
enters [storage checks](../crates/kagari-runtime/src/vm/host.rs). These
timings do not isolate each contribution. [Native entry](../crates/kagari-runtime/src/vm/jit.rs)
already distinguishes registration from handle issuance for guarded writes.

**Implemented 2026-12-16.** VM and JIT share the first-handle check.
Registering a schema leaves scalar and verified call operations eligible.
The ARM64 segment continues after handle issuance but exits at either
retaining reference store before mutation. The existing Rust handler
checks the original rooted values at the original PC. Revocation never
resets issuance history. The first handle cannot appear inside one
synchronous activation. Stepping still uses the portable path.

Repeat the same checked KBC with and without the unused schema. Median
VM µs without/with were arithmetic 198.06/192.40, helper 661.81/662.22,
array exchange 502.95/502.08, ray sampling 41.81/42.34 and Towers
919924/917424. The four short JIT ratios were 0.994–1.005. Same M1 Max
Release setup as above. Four fresh processes per side in balanced order,
one warmup and five timed batches (50, 40, 70 and 160 calls respectively).
Towers used two processes per side and single-entry batches. For arrays
the matched pre-change VM control without registration was 497–507 µs,
versus 498–502 µs after the change. Do not infer absolute speedup against
the older 451 µs measurement.

Split eligibility by operation. Let scalar work proceed with an installed
schema. For potentially retaining operations, prove admission for the
current activation or exit to Rust at the original PC before committing.
The [arm64 safety contract](../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
currently excludes active storage checks. Removing the outer condition
alone would allow unchecked stores. Reacquire facts and register loans
after reentry. Check live scoped borrows, issued and revoked handles,
rejected stores, debug stepping, cancellation and mixed native fallback.
Keep call selection and observation independent. Apply the existing
[unused Host control](#scorecard) separately to VM and JIT. CPython 3.11
[PEP 659](https://peps.python.org/pep-0659/) similarly limits a miss to
one instruction. Kagari can use verified operations and activation state.

**B/C. Recursive admission depended on operand encoding (repaired below).**
[Branch fusion](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/branches.rs)
turns `n <= 1` into an inverted register comparison against 1. Both
`n < 2` and `2 > n` use `JumpIfLtI32Imm`. [Projection](../crates/kagari-bytecode/src/native/jit.rs)
preserves the distinction. The former Cranelift worker
requires an empty entry and a right-hand immediate. For `n <= 1`, Compact
and NativeSsa retain the definition of 1, the operands and the branch
polarity. Together they still prove the base case `!(1 < n)`. The worker's
`prove` rejects this encoding before deriving the cutoff. This case needs
no extra KBC hints or serialized SSA. All JIT probes ran entirely in native
code and returned matching results within each pair. Timings include all
changes in code generation, including recursive calls.

| Checked i32 input and change | VM µs | JIT µs | JIT ratio | Image text bytes |
| --- | ---: | ---: | ---: | ---: |
| [fib(23)](../benchmarks/suites/matched/fibonacci.kgr), `n < 2` → `n <= 1` | 2573 → 2703 | 71.67 → 699.54 | 9.76× | 2408 → 1636 |
| `leaves(32)`, `n < 3` → `n <= 2` | 335.71 → 350.88 | 11.10 → 87.79 | 7.91× | 2252 → 1636 |
| `leaves(156)` with `n < 127` → `leaves(157)` with `n < 128` | 336.92 → 342.05 | 11.07 → 88.55 | 8.00× | 2252 → 1636 |

`leaves` returns 1 at the cutoff and otherwise adds `leaves(n - 2)` and
`leaves(n - 3)`. All four inputs return 5842 with identical tree shape.
Only 127 fits the signed byte in the last pair. Swapping operands to
`2 > n` in Fibonacci retained 2408 bytes and 71.51 µs.

Normalize typed integer predicates in B where representable, as in
[LLVM 22.1 InstCombine](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/InstCombine/InstCombineCompares.cpp#L6671-L6690).
C must also derive the bound from verified constant definitions on
source-free input. The immediate width should affect encoding only.
Respect signed extrema, evaluation order and branch polarity. Keep the
ordinary route for unresolved or effectful inputs. Preserve the worker's
decrease, overflow, stack and cancellation requirements. [HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/bytecodeInfo.cpp#L405-L435)
limits recursive inline depth. Kagari additionally needs its proof before
omitting managed frames.

**Former private worker control, resolved in P0-4.** Compare the worker against
ordinary recursive calls with the same range facts and general inlining
budget. Measure surviving calls, warm time, preparation and text size on
both recurrences above. Retain the worker only for a repeatable benefit
beyond Fibonacci that justifies its separate proof and emission code.
Otherwise retire it once the general path meets the same correctness and
[performance requirements](#scorecard). Record the decision before adding
more worker patterns.

**Other findings from inspection.** See C/D for the field and guard
controls and E for the measured selector decision.

- C/D should test an independent instruction between field reads and an
  equivalent guard with reversed arms. [Field reuse](../crates/kagari-codegen/src/compact/graph/memory.rs)
  now uses dominance and selected call effects. P0-4 retired the
  VM conditional exit and the dedicated loop expansion route.
- E varied a cold division or call and a second loop helper. Measure
  warm execution, preparation and growth before changing the shared
  [expansion budget](#na05-p0-mid-end-ssa-and-specialization-consolidation).
- Keep representation-based enum storage, [shared bounds proofs](../crates/kagari-codegen/src/compact/guards.rs)
  consumed through [shared indexed access](../crates/kagari-codegen/src/compact/physical/access.rs)
  and class-based heap reservation. Go 1.24 [nextFreeFast](https://github.com/golang/go/blob/go1.24.0/src/runtime/malloc.go#L881-L906)
  also consumes available slots from a bitmap. Kagari owns actor quotas,
  initialization and publication. Reference repeats and Buffer already
  share `try_array`. Use the [allocation review](#deferred-review-of-shared-small-allocations)
  before adding more constructor callbacks.

**Method.** Same machine and release configuration as the Towers control
above, Cranelift 0.137.1. A temporary optimized driver linked the release
libraries. Prebuild checked KBC, verify and link per fresh process. Check
results and exclusive tier selection on a separate actor. Time a fresh
unobserved actor with a 32 MiB stack limit after one warm batch. Report
the median of process medians over five batches each. Run serially in
forward and reverse order, four processes per alternative, two for Towers.
Use 50,003 iterations for the first three rows. Batch sizes in table order
were 50, 40, 70, 1 and 160, then 15 for Fibonacci and 20 for leaves.
A shorter pilot had one unstable reference array JIT process (31–92 µs
per entry). The table uses the longer matched batches for both engines
and both configurations. The four JIT process medians per side were
19.58–20.21 and 19.64–19.95 µs.
Ray sampling includes eight extra processes per alternative after the first
four gave a 1.11× JIT ratio. JIT process medians spanned 27.22–33.31 and
27.08–34.09 µs. VM ranges were disjoint across all five workloads.
Fibonacci JIT ranges were 71.47–72.97 and 695.59–702.91 µs. No live
handle workload, LLVM execution or other platform was measured here.

#### NA05 optimization stability

**Integrated under [NA05-E](#na05-e-workload-and-regression-acceptance).**
The [tiered test](../crates/kagari/tests/compact_jit/tiered.rs) first failed
at `tick16` with the original code on `e804b5469` (docs only since
`777a453cf`). It now checks all 17 results and actual native routes in
both orders using one product, with distinct per-body addends. Existing
Compact JIT CI runs it. The dead branch and forwarded closure pairs
landed with their P0 repairs. Keep the owner checks and
[SDK budget test](../crates/kagari/tests/compact_jit/fields.rs) alongside
the transformations.

**Design rules.** Resolve semantics and safety before choosing expansion
or spending dispatch budget. Derive facts from typed operations and reaching
values across equivalent encodings. Scope dependencies to the affected
value, operation, binding and lifetime. On a miss, preserve independent
proofs and optimized sites. Widen fallback only where a shared invariant
requires it. Record the failed premise at its owner. A budget, layout
choice or source spelling cannot establish correctness.

**Metamorphic tests.** Define a baseline, one controlled transformation,
the input domain, the affected site and a relation to check. Generate
bounded variants deterministically at the owning test. Use existing
fixtures for fixed programs and generated scales for threshold cases.
Distinguish equivalent programs from tests that hold only the measured
path constant. For the latter, check the changed path against its own
oracle. Keep diagnostic variants outside the scored workloads.

| Transformation | Required evidence on the matched path | Control that can legitimately differ |
| --- | --- | --- |
| Add a folded-away branch before the Item loop or reorder independent pure locals | Both loop bodies have zero `MakeStruct` and no reads of the eliminated fields. Check the same result and live effects. | Escaping object, capture evidence or observable evaluation order |
| Swap equivalent integer comparisons or change immediate width with matched recursion depth | Recover the right cutoff and preserve admission and the overflow proof. | Signed extrema, nondecreasing recursion or cancellation |
| Nest an independent guard or add a cold array access | Preserve the dominated range or `Fits` fact, including on stripped KBC. | Changed receiver, conflicting join or overflowing input |
| Add unused same-signature closures or move a cold call across a budget boundary | At 1/8/9 candidates and 128/129 sites preserve the exact forwarded target. Count surviving Runtime calls separately from expansion. | A different live closure tag or an ordinary call rebound after reload |
| Register an unused Host type or publish only an unrelated native entry | Run identical KBC. Confirm eligible scalar dispatch and ordinary frame admission at the unchanged target. | A retaining store requiring Host checks or a newly selected native callee |
| Reverse independent root arrival with sufficient memory | Synchronize publication in the test worker. Require all 17 entries and the same late-root tier in either order. | Actual resource exhaustion must preserve admitted code and a safe fallback |

Keep the fixed pairs small. Periodically vary constants, block placement,
declaration order and candidate counts with a recorded seed. On failure,
shrink the changed input while preserving the behavior oracle, the route
and the missed optimization. Retain a minimal witness at the owning layer.
[DEAD, ASPLOS 2022](https://ethz.ch/content/dam/ethz/special-interest/infk/ast-dam/documents/Theodoridis-ASPLOS22-DCE-Paper.pdf)
compares surviving markers to expose missed eliminations. Prefer existing
Kagari operations as witnesses so probes cannot introduce an escape or
an extra effect.

**Three checks.** Apply the first two to the selected deterministic cases
on every [CI run](../.github/workflows/ci.yml). Run the third periodically
on a dedicated performance machine.

1. **Behavior.** Check each result against an independent expectation.
   Compare effects, fault kind and mapped origin, committed writes, cleanup
   and reload selection where relevant. Include the negative control and
   prove it reaches the intended guard. Sample VM, actual native execution
   and stripped input at their existing integration boundaries.
2. **Work.** Assert the required property on each side as well as the
   relation between them. Two equally slow variants can otherwise pass.
   Inspect selected MIR, verified Compact, native proofs and actual routes
   at their owners, following [Rust mir-opt](https://rustc-dev-guide.rust-lang.org/tests/compiletest.html#mir-opt).
   Count allocations, field reads, guards, calls and dispatches appropriate
   to the case. Distinguish static sites from dynamic counts. Use narrow
   assertions that survive renumbering and legal instruction selection.
   [Observed VM counts](../benchmarks/src/profile.rs) can disable fast paths.
   Verify the ordinary route separately with non-stepping counters and
   existing `jit-entry-counts` diagnostics. Never gate shared CI on elapsed
   time, asynchronous completion order or an exact machine-code listing.
3. **Cost.** Compare variants within one revision and each workload against
   its matched prior revision. Alternate process order, run unobserved,
   report paired ratios and variation per case, and separate preparation,
   time to native coverage, warm time, code bytes and peak memory. Apply
   the [scorecard](#scorecard) and [reload budgets](#hot-reload-acceptance).
   Use the existing [paired VM gates](../benchmarks/README.md#gates-and-uncertainty)
   only for supported same-workload comparisons. Predeclare separate
   variant and JIT limits. Report noisy or incomplete results as inconclusive
   and investigate them with identical-input controls.

**Explain the first divergence.** Extend the opt-in [MIR trace](../crates/kagari-mir/src/passes/diagnostics.rs)
and owner diagnostics with structured decisions, following
[LLVM optimization remarks](https://llvm.org/docs/Remarks.html). Record
stage, rule, function, operation or call site, applied or missed outcome,
specific reason, relevant evidence and any budget used and allowed.
Correlate by fixture role and operation origin, mapping each variant to
its own body and PC. A stripped case must work without debug source.
Distinguish an unknown target from an exact target denied expansion.
Compare the first differing decision with surviving work and report the
pair, seed, build settings, route and reproducer. Tests assert behavior
and work independently of the remarks. Keep diagnostics out of KBC and
off the production hot path when disabled.

**Region diagnostics implemented, 2026-12-17.** With `jit-dump` enabled
and `KAGARI_JIT_DUMP` set, the [projected body](../crates/kagari-codegen-cranelift/src/dump.rs)
previously ended with the selected routes. A missing route did not
explain its cause. [Planning](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
now also records the outer region decision per wire and word PC. Report
guarded and forwarded calls separately, selections and growth on success,
and remaining capacity against the caller limit. Only report `growth_budget`
if qualification succeeds with the original budget. Ranked selection
now reuses that qualification without diagnostic replay. Other failures include
dynamic receiver, missing body, cancellation poll, variable or argument
constraints and a residual `region_ineligible`. A later machine call or
partial path is a separate decision. Disabled builds omit the remarks.

Enable `jit-entry-counts,kagari-codegen-cranelift/jit-dump` on the SDK
`compact_jit` test. The forwarded expansion boundary, dynamic join and
checked-use controls passed independently of their dumps. The two
budget misses in the forwarded pair identified target 1, wire 2 at
PC 391 or 383 with zero remaining. Four unresolved receiver sites were
reported separately. Structure initially flagged a long diagnostic
type path. The corrected structure check, formatting, workspace Clippy,
dump-feature Clippy and diff checks passed.

**Exit.** Each repaired failure has a repeatable positive assertion and
an applicable counterexample. Verify that losing the intended optimization
fails the check even when both answers remain correct. Record measured
costs and unresolved cases under the owning step before closing E.

#### NA05 P0 Tiered JIT publication

**Incremental publication and bounded scheduling implemented, 2026-12-16.**
[Optional background compilation](spec/jit.md#optional-background-compilation)
and the [retained specialization](../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
use the same worker machinery. Eager preparation, including required
entry, must still complete without waiting on the background queue.
Interpreter-only and offline AOT configurations start no JIT worker.

**Reproduction.** Build one checked KBC with 17 independent public functions
`tick0` through `tick16`. Each sums `i % 97` for i32 indices from zero
to `n` exclusive. Call each 12 times with `n = 10`, waiting for publication
after each of the first 16 roots. Reverse that order in a fresh process.
Then call `tick16(50003)` another 100 times and check 2398968. On
`777a453cf` both orders report 16 batches, 16 entries, 2880 bytes of code
and `tiered image budget reached`. When first, the target runs natively
in 33.79 µs. When last, it remains interpreted at 194.88 µs (5.77×).
The 2880 bytes count emitted text only. They exclude entry tables,
executable page rounding and compiler memory.
This limit counts successful publications. One publication can include
many callees. See [measurement conditions](#na05-e-workload-and-regression-acceptance).

Before cutover, [JV06's worker](../crates/kagari-runtime/src/compact/jit/tier.rs) retained
one dense [entry table](../crates/kagari-exec/src/jit.rs) per batch and
[cloned prior leaf bindings](../crates/kagari-runtime/src/compact/jit.rs)
when present. At 16 batches, 8 MiB of text or the estimated 8 MiB table
limit, it retired all remaining candidates. Small independent roots can
exhaust the first limit while most storage is unused. A larger cap keeps
the repeated tables. Combining queued jobs alone cannot fix serial arrivals.

**First checkpoint.** [Runtime ownership](architecture/runtime.md#background-compilation-and-activation-snapshots)
covers the cutover. A generation-filtered, write-once index avoids even
copying the entry directory. A short lock pairs the cutoff with the
adopted leaf directory. Stack bounds and machine offsets remain trusted
compiler responsibilities. Link checks entry, origin and export associations
before publication. No changes to Compact, eager admission or AOT loading.

Repeating the serial reproduction with the same KBC, waiting for every
publication by yielding with a two-second bound, gave 17/17 native in
both orders, 3060 text bytes and 8316 installed table bytes. There is
never a second queued job to coalesce in this control. Across four fresh
processes (early, late, late, early), median `tick16` times were 31.81
and 31.64 µs respectively (five groups of 20 per process after 100
warmups, counters off). Verification through actor creation took
0.80–1.06 ms, 204 foreground warmup calls took 60–102 µs total, and
all entries were visible after 3.30–4.33 ms from verification. Peak
process RSS was 40.5–41.2 MiB. Cranelift 0.137.1's system provider
rounds executable allocations to pages. Seventeen separate modules
need at least 272 KiB of executable mappings here (16 KiB pages).
Process RSS does not isolate compiler memory.

For the interface control, use the same source changes as
`an_interface_caller_uses_a_method_published_in_a_later_batch`.
Warm `selected(false)` 5000 times. Check 19 and one public JIT entry
per call across five groups of 20,000 calls per process. Median end-to-end
cost was 123.22 ns eager and 135.43 ns with two tiered publications
(eager, tiered, tiered, eager). This includes snapshot acquisition.
It does not isolate page lookup. Both probes used M1 Max arm64, macOS
26.6.2, rustc 1.100.0, default parallelism, warm Release build of
`kagari-bench` with source, stdlib and JIT, one foreground actor and
one worker for tiered execution. Local diagnostics only.

Local checks passed for the six SDK tiered cases (including publication
between two synchronous callbacks), seven Runtime publication and JIT
call cases, and three Cranelift cases for sparse origins and paged calls.
The manual worker installed 257 units before exact text exhaustion.
When a new page exceeded the table limit, a smaller later unit still fit.
Structure, formatting, workspace Clippy and diff checks passed. CI owns
the broader platform, feature and workspace matrices.

**Scheduling checkpoint.** On the same machine and Release configuration,
hold the first completed `tick0` compile, enqueue eight independent loops
with eight calls each, then give the last 96 more calls. Record compiler
completion from gate release. Four fresh processes per policy in alternating
pairs (FIFO, ranked, ranked, FIFO, then reversed) showed the busy root
eighth in FIFO and first with waiting-sample ranking. Median delay was
1196.5 µs (1042–3303) and 164.5 µs (157–219) respectively. All eight
finished in 1138 µs median with ranking. Compiling all eight captured
inputs together after the trace took 821.5 µs median in the warm compiler.
That excludes publication and the per-job test barriers. It would delay
the first result and couple resource failures. Keep separate jobs.

The worker ranks only the already waiting group, with FIFO ties and
saturating entry samples. This is a count during the wait, not a rate
estimate. No new request can displace that group. Drained jobs still
count against the eight pending requests. A deterministic Runtime test
checks hot-first service, FIFO ties, retry and bounded admission.
Five tier tests, six SDK cases, structure, formatting, workspace Clippy
and diff checks passed locally.

A policy simulation with room for four equal units (720 text bytes)
covered 32 of the sampled calls in FIFO and 128 with ranking. Reserving
one unit for a later wave covered 120 with no later arrival, or 224 if
another 104-call root arrived. Defer a fixed reserve without measured
arrival evidence. Neither this simulation nor these local timings set
a CI threshold. The immutable index holds only installed units and live
binding directories. The COW control pins exactly one extra 64-slot page
and a replaced directory across an update. The serial probe pins no old
pages. See the separate mixed-execution control below.

**Pressure and compiler memory, 2026-12-17.** E machine, Release libraries
at `4a5a968f9` with concurrent NA05 development, checked stripped inputs,
single actor, one compiler worker, normal GC, cancellation off. Wrap the
compiler in an optimized SDK driver. For each policy use four fresh serial
processes in forward, reverse, reverse, forward order. In a wave, invoke
each of 257 independent roots eight times with 10 and check 45. When
revisiting continuously, all 257 publish in 117–119 waves, median 32.85 ms
(32.35–33.54). Waiting after each admission took 33.87 ms. In a single wave
followed by 50 ms idle, only nine published (one busy, eight waiting).
Later samples recovered all remaining roots. A separate pass checked
2398968 on every root with 257 native and zero interpreted entries.

From just before the eighth call to compiler entry, p50/p95/p99 were
16.74/31.06/32.20 ms under repeated pressure versus 4/8/30.5 µs serially.
This includes retries and input selection. Median compilation took
115/117 µs and foreground p95 for eight calls was 1.13/5.40 µs. These
are medians of process statistics. The process RSS range under continuous
pressure was 46.66–47.02 MiB.

Separate serial memory probes in both orders used a thread-local Rust
allocator counter scoped to `compile_jit` and executable region deltas
from `mach_vm_region`. Compiler peak is net live Rust bytes over entry.
It excludes prepared inputs, stack, non-Rust allocations, mappings and
publication. All columns are bytes except the last.

| Roots | Text | Installed tables | Input slice | Compiler peak | Executable KiB |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 17 | 3060 | 8316 | 3128 | 70972 | 272 |
| 65 | 11700 | 27868 | 11960 | 80572 | 1040 |
| 257 | 46260 | 103996 | 47288 | 118972 | 4112 |

Mappings returned to baseline after the final actor, binding and program
dropped with the engine still alive. A 180-byte independent unit occupies
a 16 KiB executable page here. The logical text budget cannot bound mapped
bytes by itself. Account for page rounding before offering a physical
memory limit. Mappings and resident memory measure different costs.

Repeat with a 32 MiB actor, 128 calls, then 50 ms idle before observation.
Four fresh processes per workload and four separate memory probes each.
DeltaBlue `run(32)` produced eight batches, 72 entries and 111908/39728
text/table bytes. The largest group had 63 entries. The slowest compile
took 71.01 ms (70.89–71.52), with peak 3213422 Rust bytes and 240 KiB
mapped in the run. Observe 22603 JIT and 35 VM entries. Towers `run(1)`
produced eight entries in one batch, 9160/6176 bytes, 6.40 ms, 597002
peak Rust bytes, 16 KiB mapped and 32782/0 entries. Both returned one.
These short probes expose long non-preemptible jobs even with bounded
waiting. They do not estimate production arrivals or measure eager AWFY.

**Target architecture.** Keep one logical entry index per exact code lease.
Separate publication from code ownership and keep each compiled unit immutable.

1. **Build privately.** Keep one bounded worker per opted-in engine, weak
   destinations and per-body sampling. Separate countdown and queue state
   from the installed entry reference. Remove the byte-sized batch selector
   and fixed array of 16 publications. Validate the complete compiler result
   against its input indices, origins, stack bounds and exact destination.
   Dense compiler scratch may live for one job. Retain only produced entries,
   required metadata and their executable owners. Preserve original wire
   IDs for recovery, including dependencies outside the job.
2. **Share unchanged entries.** Publish an immutable snapshot containing
   the wire-body index, a separate stable-slot index for private leaves,
   the maximum stack demand of visible leaves and the generation. Use
   shared fixed-size pages and copy only changed pages and their directory
   paths. Leave holes for VM calls.
   Pin code owners through the entries and their dependencies. Avoid a
   chain that keeps every superseded snapshot alive. Retained variants
   stay keyed by defining lease and body under the exact adopted bindings.
   Their copied helpers cannot overwrite ordinary entries.
3. **Publish once.** Stage every entry, leaf, origin and charge before
   making the group visible. Commit the complete snapshot and worker
   generation together from the reader's perspective. On a race, acquire
   a consistent snapshot or retry before admission. Hold it across stack
   checks, entry, callbacks and synchronous reentry. Use the activation's
   visibility cutoff for older leases too. Within each lease, tag each
   newly installed entry with its first visible generation and keep it
   immutable. A late lookup in an older lease ignores entries newer than
   the cutoff. New bindings belong to the successor image. An old closure
   keeps its defining body and captures while ordinary inner calls use the
   adopted image. Release replaced snapshots after their last reader.
   Never patch running code or replay a committed prefix.
   A cancelled job, stale lease or failed reservation publishes nothing.
4. **Migrate both consumers.** [VM entry](../crates/kagari-runtime/src/vm/jit.rs)
   and [Cranelift leaf calls](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
   must see the same admitted bindings and capacity. Today's `JitVmCtx.bindings`
   points at a contiguous array. Change its producer and generated lookup
   together for paged access. Never cast a directory to that pointer or
   rebuild a dense table on every activation. Verify direct and interface
   calls across batches, missing slots and stack exhaustion. Leave the
   current ordinary call available on a miss.
5. **Budget real work.** Keep queue, per-job work and body limits. Initially
   keep the 8 MiB text and 8 MiB table budgets, charge actual installed
   text and incremental metadata, and count shared pages once. Report
   pinned old pages, executable allocation overhead and peak compiler
   memory separately. Bound pending projections. An oversized root may
   fall back without disqualifying a smaller one. Back off on transient
   pressure and reclaim retired storage. Under sustained pressure, test
   reserving room for later roots and prioritizing recent activity against
   FIFO. Keep useful code eligible when no requests compete.
   [HotSpot 25](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/compiler/compilationPolicy.cpp#L693-L737)
   ranks pending work by rate. Kagari can use existing entry samples
   without instrumenting every loop iteration. If the queue fills, retry
   eligible roots on later samples. Keep batch count as a diagnostic.

**Cutover and exit.** First instrument coverage, waiting time and live
bytes. Compare the current worker, coalescing alone and incremental
publication with identical inputs. Migrate ordinary and retained users,
then remove the dense per-batch retention and count-based retirement.
Update [runtime ownership](architecture/runtime.md) at cutover. Adapt the
[limit test](../crates/kagari-runtime/src/compact/jit/tier/tests.rs) to
force real resource exhaustion and preserve the checks for existing entries,
bounded diagnostics and release of unclaimed inputs. Under available budgets,
require all 17 roots to reach native entry in both orders. Wait for the
last asynchronous publication with a bounded timeout. Repeat beyond the
old selector's range. Check cancellation, simultaneous actors, publication
during reentry, old closures after adoption, current inner calls and final
owner release with [tiered integration tests](../crates/kagari/tests/compact_jit/tiered.rs).
Show retained space scales with indexed bodies, installed code and live
changes. Report cold start, foreground latency, native coverage and
cross-batch throughput. A faster already-compiled function cannot close P0.

**Queued follow-up, 2026-12-16. Host budgets.** The
[worker](../crates/kagari-runtime/src/compact/jit/tier.rs) fixes
text and table limits at 8 MiB each per tiered product.
[JIT mode selection](spec/jit.md) is independent of budget configuration.

Expose separate text and table byte limits on the Engine before linking.
Document defaults, units, zero handling and exhaustion diagnostics.
Evaluate a shared Engine ceiling across linked programs and reloads.
Two live versions can each consume a full per-product allowance.
Count shared allocations once and release charges with the final owner.
Report executable page rounding, pinned old pages and compiler scratch
separately before promising a total memory bound. Test a small configured
limit, fallback, continued use of admitted code and release after reload.

**Mixed execution, separate control.** [VM dispatch](../crates/kagari-runtime/src/vm/dispatch.rs)
formerly suppressed verified substitutions in an interpreted caller after
any unrelated publication. The [paired SDK control](../crates/kagari/tests/compact_jit/tiered.rs)
reproduced a stack overflow at the direct call after only A published.
Hold B's compilation and compare B calling a small helper before A publishes,
after only A publishes and after the helper publishes. Select the actual
target in the pinned snapshot before choosing a VM shortcut. Preserve
sampling, observer, exclusions, Host and required-entry rules. Check
interface and closure transfers as well as direct calls. Measure unobserved
substitutions and time separately from frame probes. [HotSpot 25](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/oops/method.cpp#L1251-L1288)
switches method entries individually. Kagari must keep activation visibility
fixed even when a new native entry appears.

**Implemented 2026-12-16.** Resolve direct, interface and active closure
targets individually. Admit a selected native body normally. Otherwise,
an unobserved VM can still use its verified substitution. Each control
fits one caller frame before and after unrelated publication, also with
an unused Host schema. Publishing the helper produces one JIT entry.
A rejected closure previously left the suspended GC mask installed.
Restore the caller's fault PC and full roots when transfer never commits.
The unchanged reservation test then passed with cancellation off and on.

For the same [stripped source](../crates/kagari/tests/fixtures/embedding/jit/mixed-tier.kgr)
input with later compilation requests rejected, repeat calls with argument
41. With only A published the direct, interface and closure calls took
101/186–187/186–189 ns before and 91/149–154/139–144 ns after. With no
publication the new costs were 84/144–148/134 ns. With the helper published
all 150,000 direct calls entered JIT and cost 154–155 ns. Two fresh
processes per configuration on the same local Release setup, 5000 warmup
calls and median of five unobserved groups of 30,000, including SDK ingress.
These times do not justify ignoring native selection.

Local validation covered seven SDK tiered cases, Host reentry, all four
ARM64 segment cases, sampled borrowing, storage, revocation, retained
closures and interfaces, debugger, exclusions and cancellation controls.
Structure, formatting, workspace Clippy and diff checks passed. CI owns
other targets and the full feature matrix.

**Feature follow-up.** The SDK `compact_jit` test failed to compile with
`--no-default-features --features source,jit` (E0432). Only the unused
Host fixture needs the `stdlib` test module. Scope its import and check
accordingly. The shallow caller and publication test passed with and
without `stdlib`.

#### NA05-A Nonallocating enum construction

[VL1](value-layout-design.md#vl1-direct-managed-payloads) owns the direct
payload proof. A consumes the linked operation for each admitted case.
Keep the dispatch and representation measurements independent. Use
[VL2–VL4](value-layout-design.md#delivery-sequence) for grouped results,
scalar replacement and stored values across both native backends. Retain
the current P0 order and include the delivered routes in NA09.

First isolate [Host eligibility](#na05-fast-path-review) on the existing
instruction set. Measure that change separately from enum construction.

At link time use [AggregateSite](../crates/kagari-runtime/src/code/aggregate.rs)
for the actual root width. Select one operation for immediate tags and
supported scalar payloads, and one for a direct reference. Cover user enums,
`Option` and `Result` by representation. Keep boxed, unsupported and uncertain
cases on the [original effect](../crates/kagari-runtime/src/vm/dispatch/effects.rs).
[PEP 659](https://peps.python.org/pep-0659/) groups equivalent operations
with a generic fallback. Kagari can choose from verified layouts at link
time without introducing adaptive counters.

Start in portable [VM dispatch](../crates/kagari-runtime/src/vm/dispatch.rs).
Use the same selection in the [ARM64 segment](../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
where its register loan permits it. Keep the original PC and staged operands
on a miss. Prove Host admission or run the existing check. Read inputs before
an aliasing result store, then retire the entire outgoing root window as
[publication](../crates/kagari-runtime/src/vm/aggregate.rs) requires, even
for a zero-input variant. If the segment cannot prove cleanup, stop before
commit. Preserve debug stepping and the distinction between `None` and a
vacant GC slot. Do not add a KBC opcode.

**Exit.** Show fewer general effects on both reference and immediate cases.
Verify destination aliasing, surplus staged roots, forced GC after publication,
Host rejection, nested `Some(None)` and boxed payloads. Check portable and
segment execution separately. A lower Compact instruction count is unnecessary
when only the execution handler changes.

**Implemented 2026-12-16.** The linker selects from the actual site
layout. The Rust loop handles surplus staged roots. On Apple ARM64 the
segment also handles tag-only and scalar variants with no outgoing roots
and a single reference occupying the whole outgoing window. A Host check
or unsupported scalar stops before the store. The original site key
remains available for observation and fallback. Boxed sites take the
ordinary route directly. No KBC or opcode change.

Count general `MakeEnum` effects on the four aggregate, propagation and
native option controls, including a direct reference and surplus roots.
On 64-bit the original 2 direct, 9 immediate and 2 boxed effects fell to
0/0/2 with the portable loop alone. Regression assertions cover the root
width and the [segment](../crates/kagari-runtime/tests/fixtures/compact-kernel-enum-segment.kgr)
checks signed and unsigned extremes, Host refusal and root cleanup.
Twenty runtime cases passed, including forced GC, allocation failure,
propagation and nested options. Fixture formatting, structure, formatting,
workspace Clippy and diff checks passed. Other targets remain with CI.

Use the Host checkpoint Release setup, stripped checked
[data kernels](../benchmarks/suites/matched/micro_ops/data.kgr) with
50,003 iterations, VM only, no added Host type. Alternate forward/reverse
order, six processes per variant, one warm batch and median of five
batches of six per process. A first run overlapping other work varied
from 3.3 to 7.0 ms on the boxed case. Repeating after the build gave
median times of 4.78 → 4.35 ms for `option_chain`, 5.01 → 4.41 ms for
`result_chain` and 3.38 → 3.47 ms for `enum_construct_match`. The mixed
scalar/reference enum still allocates on both arms. Earlier probing on
every construction cost about 9% there. Towers varied too widely in
this run. See E for the same-binary control and remaining boxed delta.

#### NA05-B MIR value and loop simplification

**P0. Promotion after constant folding implemented, 2026-12-16.** Start with i32
`total = 0` and `i = 0`. Insert `if 1 + 1 == 3 { total = 9; }` before
a loop over `i < n` that constructs `Item { a: i, b: 2 }`, adds both
fields to `total` and increments `i`. Call `sum(50003)`. Both return 1250225009. In the
[original pass order](../crates/kagari-mir/src/passes.rs), folding left
an unreachable block. [Promotion](../crates/kagari-mir/src/passes/promotion.rs)
skipped the entire function and [private field rewriting](../crates/kagari-mir/src/passes/memory/constructors/private.rs)
rolled back. Compact grew from 10 to 16 instructions. The loop regained
one `MakeStruct` and two field reads per trip. VM time went from 246.48
to 1566.74 µs (6.36×), JIT from 23.92 to 168.88 µs (7.06×).

Release now reuses SCCP executable blocks after folding. It checks all
retained successors, then compacts eligible dead blocks with the existing
removal plan before rebuilding dominance for promotion. [Rust 1.90](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/simplify.rs#L301-L347)
also uses reachable blocks. If any unproven edge or unreachable
[closure, Future or native import evidence](../crates/kagari-mir/src/passes/dead.rs)
remains, leave the function to the final mark pass. Never invent inputs.
`KAGARI_DEV_MIR=folded` reports the rule, outcome, block count and work
budget in a debug compiler. `main` shows the retained evidence and
conservative promotion miss.

The [paired fixture](../crates/kagari-compiler/tests/fixtures/folded-branch-promotion.kgr)
failed before the fix with identical answers but one construction and
two field reads only in the folded case. Both MIR and round-tripped
Compact now have zero in both loops. Both functions emit 10 instructions
and 12 words. Escape and capture controls retain their constructors.
Twenty MIR cases, six compiler cases, fixture formatting, structure,
formatting, workspace Clippy and diff checks passed locally. CI owns the
full matrix.

Repeat the original two standalone sources with `kg build --release
--overflow-checks on` and `kg inspect`, calling `sum(50003)` from
`main`. With the same local Release runtime as the queue checkpoint,
normal GC and cancellation off, medians were 262.30/263.15 µs VM and
25.44/25.43 µs JIT (baseline/folded). Both emitted 488 native bytes.
Four fresh processes per variant in balanced order, one warmup and
five timed batches of six calls, median of process medians. Check routes
on a separate actor and exclude build, link and observation from timing.
These measurements show parity for this pair only.

**Checked scalar reuse.** For `q = x / y`, `t = add(q)` and `t + x / y`,
Compact executes two divisions. Computing both quotients before the call
leaves one. With `add(q) = q + 1`, both return 11 for (16, 3).
[Memory forwarding](../crates/kagari-mir/src/passes/memory.rs) invalidates
checked expressions with mutable reads. Let [dominator CSE](../crates/kagari-mir/src/passes/cse.rs)
reuse a successful operation on identical immutable SSA operands with
the same type and arithmetic policy. [LLVM 22.1 EarlyCSE](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/Scalar/EarlyCSE.cpp#L1418-L1467)
separates available values from memory-dependent loads. Require one
division and the original call. Check zero, signed minimum divided by
−1, a failing call, a bypass edge and a fresh field read after mutation.
Preserve the first fault PC. Machine-level savings remain unmeasured.

Use the [integer comparison controls](#na05-fast-path-review) to check
MIR normalization separately from C's verified input handling. For i32,
normalize `n <= 1` to `n < 2`. Check the maximum signed operand without
forming an overflowing successor. Preserve evaluation order and origins.

**Scalar controls implemented 2026-12-16.** The
[division pair](../crates/kagari-compiler/tests/fixtures/checked-scalar-reuse.kgr)
first showed 2 versus 1 divisions at both MIR and Compact. Reuse direct
scalar snapshots across synchronous calls in Release. Cells and mutable
reads still lose their facts. Dominator CSE now owns checked scalar
results, keyed by operation, exact operand definitions and result type
under the function's arithmetic policy. Keep the first check in place.
Both bodies now contain one division and one call. The VM checks the
answer, original failure and effects. Bypass and changed-field controls
retain two divisions. No machine-time claim.

After SCCP convergence, canonicalize inclusive signed i32 cutoffs only
when the successor exists. Insert a fresh bound with the original
comparison's span and scope. Do not change another user of the bound.
The [pair](../crates/kagari-compiler/tests/fixtures/signed-cutoff.kgr)
went from register versus immediate to two immediate branches at 2.
The maximum and narrower types stay intact. MIR constant, rotation,
copy cleanup, CSE and memory tests passed. One cleanup count moved
to DCE after earlier edge rewriting. Compiler pass tests exposed an
obsolete positive shift trap expectation. Keep the fault control with
a negative count and check masking separately per D07. Both affected
cases passed on rerun. Fixture format, structure, formatting, workspace
Clippy and diff checks passed. CI owns the remaining matrix.

Extend [constructor simplification](../crates/kagari-mir/src/passes/memory/constructors.rs).
It already folds some projections from private scalar constructors. Add the
reverse direction where justified. Track the exact instantiated enum, variant
and reaching payload definitions. Fold a dominated test, forward a known
payload, or reuse the original enum when all fields are reconstructed unchanged.
At joins keep only facts proved on every incoming path. Rust 1.90
[MIR value numbering](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/gvn.rs#L598-L620)
illustrates projection from known aggregate values. Kagari must separately
justify managed storage, Host admission and failure behavior.

For `Some(player)`, a change to `player.hp` can preserve the original reference.
A fresh load of a replaced player cannot inherit that proof. Preserve all
writes, checked arithmetic, residual conversions and trap origins. Never infer
a portable no-allocation guarantee from the build machine's pointer width.
If eliminating a constructor depends on the linked carrier, leave it to A
or a verified target-specific consumer. Keep the original operation when
allocation failure, retention, escape or aliasing remains unresolved.

**Exit.** Compare MIR and Compact for both directions and run with JIT off. Include
a changed payload, a mixed-variant join, an effectful `?` conversion and
a nested option. Show which operations disappeared and which checks remain.
Use independent examples for enum folding and loop placement.

**Reconstruction implemented 2026-12-16.** In the
[return control](../crates/kagari-compiler/tests/fixtures/enum-reconstruction.kgr),
`keep` extracts a player, increments its HP and returns the same player
in `Some`. Before the change MIR and Compact each rebuilt the enum once.
Now both retain the successful payload check, arithmetic and store, but
drop reconstruction. Compact goes from 10 to 8 operations and 15 to 12
words, staged references from one to zero, local reference slots from
three to two. The original value and payload can both be live (peak
logical roots 1 → 2). Limit the proof to a direct return in the same
block, exact enum application, variant and single payload definition.
Keep calls, allocation and suspension as barriers. Reject transparent
or Host payloads. Reusing an existing immutable value also works with
an already boxed carrier under [physical heap charging](spec/runtime.md).
No target width or single-allocation assumption enters MIR.

The VM distinguishes replacement, alias mutation and absence. A new
load, another variant, a call, nested options and error conversion retain
their constructions. The conversion runs once. Overflow retains its
source and the actor remains usable. Debug still constructs and exposes
the source locals. Release exposes no additional watch. Fourteen MIR
memory tests and the compiler Debug/Release comparison passed, as did
fixture formatting, structure, formatting, workspace Clippy and diff
checks. No 32-bit execution or general Towers gain is claimed.

**Guarded loop reads rechecked 2026-12-16.** The [existing implementation](#na05-guarded-stable-loop-reads)
already moves the guaranteed stable prefix on the taken edge. Keep it.
For `total += player.cfg.damage * levels[i]`, call the
[fixture kernel](../crates/kagari-compiler/tests/fixtures/compact-loop-reads.kgr)
without progress writes or array replacement, using damage 7, `[2; 64]`
and an independent u64 trip count. Count only the kernel via
`drive_observed` on stripped checked Release input with JIT and cancellation
off, test profile on the same M1 Max. Zero, one and 64 trips cost 5/13/454
VM instructions versus 5/15/456 with a manual zero-trip guard and one
read before the loop. Both read 0/2/2 fields and 0/1/64 elements. Automatic
placement needs 14 operations and 19 words, manual 18 and 24. At 64 trips
both return 896.

Extend the existing fault control. With `[1, i32::MAX]` and two iterations,
replacing the array by `[1]` on the backedge faults on the second index.
Without replacement it faults on multiplication. Both retain the first
write of 7. The guarded field chain test also checks addition, a changing
receiver, zero trips and exact PCs. It passed locally, as did fixture
formatting, structure, formatting, workspace Clippy and diff checks.
No new LICM implementation or speed estimate is needed.

#### NA05-C Shared call effects and binding

**P0. Exact forwarded binding implemented, 2026-12-16.** Original control follows.
Run [vec_each](../benchmarks/suites/matched/micro_ops/abstraction.kgr) with
50,003 as its loop limit. Add eight unused public factories returning
one-argument unit closures. Change only the last closure's parameter from
i64 to i32. Both return 225036. The nine Compact instructions of `for_each`
are unchanged. [Image indexing](../crates/kagari-bytecode/src/native/jit.rs)
counts eight then nine matching closures. [Projection](../crates/kagari-bytecode/src/native/jit/calls.rs)
drops the whole dispatch group at nine. [Expansion](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
then loses the chance to select the known argument. The generic closure
route goes through Runtime. Both JIT probes recorded zero VM entries.

| Same-signature closures, 8 → 9 | VM µs | JIT µs | JIT ratio |
| --- | ---: | ---: | ---: |
| Vec iterator callback | 10912 → 10947 | 57.67 → 6747.13 | 117.00× |
| Alternate two callback arguments adding 1 and 2 | 1774 → 1772 | 70.00 → 6637.40 | 94.82× |
| Callback computing `(x * 7 + 19) % 65521` | 2221 → 2213 | 216.35 → 7005.97 | 32.38× |
| Increment callback passed to a loop | 1402 → 1395 | 15.64 → 6183.60 | 395.40× |
| Same increment closure created inside the loop's function | 1200 → 1202 | 31.18 → 31.19 | 1.00× |

Preserve the verified call site, reaching constructor, capture layout and
defining lease through argument forwarding. Resolve an exact target in
the caller's context before applying expansion cost. Keep the ordinary
call in the unspecialized callee. [Go 1.25](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/inline/inl.go#L790-L823)
separates closure resolution from inline cost. For genuinely dynamic
sites evaluate a small guarded target set with an ordinary miss, following
[HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L210-L293).
A truncated set never proves exhaustiveness. Require stable exact binding
at 1, 8 and 9 candidates and after an earlier cold site spends the budget.
Measure surviving Runtime transfers and code growth. Test a different
live tag, mutable captures and pre-reload closures with current inner calls.

**Binding checkpoint.** [Expansion](../crates/kagari-codegen/src/compact/graph/inline.rs)
preserves the installed generated constructor, exact SSA receiver and
capture layout independently of the number of dispatch candidates.
Both a generic callback and a guarded group retain their call site and
operands. Only a fully qualified expansion may use this contextual target.
Unbound calls and named values keep ordinary selection. Callers with
proven constructors scan again to spend the same growth budget first
on edges that would otherwise lose the binding. Compile cost of that
scan remains to be isolated.

With one, eight and nine candidates the original unobserved entry
counts were 1/1/2. An earlier cold site also forced 2. All four now
take one entry. At 128/129 calls the selected forwarding site stays
expanded in either order. A remaining cold arithmetic step at 129
still needs a private call. Nine-candidate text fell from 2572 to 2436
bytes in the small control. The [SDK tests](../crates/kagari/tests/compact_jit/fields.rs)
cover both boundaries. Sampled normal, private-counting and cancellable
JIT, live captures, dynamic targets, old closures and reloaded ordinary
calls passed locally. The checks under cancellation require three frames.

Reusing the five original stripped inputs per side, four fresh Release
processes per side, balanced order, one warm and five timed groups of six,
same machine and runtime options as the original probes, the JIT medians
in µs at eight/nine were Vec 56.82/57.15, increment 15.79/16.07, arithmetic
219.05/219.38 and local construction 31.65/31.82. Vec text was
71248/71068 bytes. A **dynamic** alternating receiver still costs
70.74/5446.80 µs. With a diagnostic two-tag subset of the eight-way
projection and an ordinary miss, covering both, one or neither live
tag took roughly 64, 2672 and 5112 µs (one process each, all returned
75004). Reject arbitrary truncation by declaration order. Carry the
dynamic case into C/E for a bounded target set based on actual incoming
values or measured receiver activity. Never treat selected arms as
exhaustive.

**Dynamic receiver checkpoint 2026-12-16.** The
[alternating closure control](../crates/kagari/tests/compact_jit/fields.rs)
takes two input closures. Twelve invocations originally entered Runtime
once at eight compatible targets and 13 times at nine. Both now take one
entry with normal JIT. The factory caller still works on a tag miss.
Choose guarded groups once [after SSA projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs).
For an overfull signature, index constructors passed as SSA arguments
to direct calls by receiving function and signature. Use this set only
as a prediction for local choices. Skip overfull sets, never truncate to
a declaration prefix, retain the existing per-body limit, and always
check the live tag. An unrepresented input takes the original call.
Canonical projection, polling and KBC are unchanged.

Applying that prediction to incoming parameters too grew the nine-target
Vec image by 68 bytes and changed 57.49 to 63.71 µs. The caller already
specializes those inputs exactly. Restrict the new speculation to local
definitions. Repeat the same stripped 50,003-iteration probes with the
E baseline method, alternating before/after builds. Four processes per
variant gave the following medians. Link includes compilation after
verification. The first diagnostic build of D had its choice gate off.

| Case | Before / after µs | After range µs | Link ms | Text bytes |
| --- | ---: | ---: | ---: | ---: |
| Alternating, 8 | 69.94 / 73.19 | 70.25–74.49 | 2.35 / 2.43 | 3100 / 3100 |
| Alternating, 9 | 5362.03 / 62.15 | 62.12–64.09 | 1.77 / 2.13 | 2552 / 2864 |
| Vec, 8 | 57.64 / 56.99 | 56.06–59.03 | 39.01 / 38.93 | 71248 / 71248 |
| Vec, 9 | 58.07 / 58.35 | 57.88–58.38 | 38.91 / 38.98 | 71068 / 71068 |

Keep the dynamic fix. It costs preparation and text for new arms.
The eight-target delta varied across runs (previous pair 72.12/71.28).
Monitor it in E. Sixteen projection controls and sampled ordinary,
private-counting and cancellation SDK cases passed, including capture
updates, original faults and observation. After narrowing, rerun the
normal five and counted join control. Structure, formatting, workspace
Clippy and diff checks passed.

**Shared range proofs.** [Guards::derive](../crates/kagari-codegen/src/compact/guards.rs)
currently starts the solver for array or selected enum operations only.
For `if i < 4u64 { i + 1u64 } else { 0u64 }` the projected add has
`Fits = false`. Replace the untaken alternative with `a[0u64]` and it
becomes true. Guard the addition with a nested `if enabled` and it is
false again. These are measured proof results. Final machine checks and
timings remain open.

Trigger analysis by demand, including checked u64 addition. Carry scoped
facts through nested branches using bounded dominance traversal as in
[Go 1.25 prove](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/ssa/prove.go#L1409-L1459).
At joins require agreement after edge renaming. Bind lengths to the actual
receiver and installed dependency. Require the same successful proof in
all three controls. Keep checks for changing arrays, disagreeing incoming
values, real overflow and exhausted analysis budgets. Compare [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/emit.rs)
and [LLVM](../crates/kagari-codegen-llvm/src/function/emit.rs) before and after
backend optimization. Verify fault origin and completed effects.

**Range checkpoint 2026-12-16.** Stripped [bare, cold, nested and
changed inputs](../crates/kagari/tests/fixtures/embedding/jit/checked-ranges.kgr)
first returned false/true/false/false for `fits`. A checked u64 add plus
a matching comparison now requests analysis even in a scalar body.
Propagate facts to both successors, preferring nearby tests, with at
most eight distinct facts per block. Count each predecessor arm once
after renaming. A duplicate comparison on one path cannot cover a
different path. Overflowing the budget retains checks. Both projections
now prove precisely the first three. LLVM still emitted all four checks
until its integer lowering consumed the same per-PC proof as Cranelift.

On Apple ARM64 with Rust 1.100.0, default optimized test profile and
Cranelift 0.137.1, run `compact_jit source_free_checked_add` with features
`jit,aot-build,kagari-codegen-cranelift/jit-dump` and `KAGARI_JIT_DUMP`.
Before and after CLIF optimization only the fourth function has
`uadd_overflow.i64`. Decode the relocated text with `llvm-mc`. Ordinary
adds survive in the first three. In the last, the store precedes `adds`
and `b.hs`. VM and JIT agree on the committed write and trap PC 11.
For each canonical body, inspect `emit_ir` before and after LLVM 22.1.8
`opt -verify-each -passes=default<O2>`. Only the last calls the checked
intrinsic. With the [Windows object settings](../crates/kagari-codegen-llvm/src/win64/tools.rs)
`llc` and `llvm-objdump -d` show the last store before `incq/je` and
the original failure code. No Windows execution or timing claim.
Six guard cases and two SDK controls passed, including the JIT-only
configuration. Fixture format, structure, formatting, workspace Clippy
and diff checks passed locally.

Derive [recursive bounds](#na05-fast-path-review) from reaching NativeSsa
constants and branch polarity. Keep the worker and its budget local to
Cranelift. Exercise both encodings on stripped input independently of B,
so MIR normalization cannot hide a projection miss. Require the same
cutoff and admission for equivalent predicates. Across 127/128, require
the correct distinct cutoffs and equal eligibility at equal recursion
depth. A conflicting definition at a join or a skipped effect must still
force ordinary execution.

**Recursive cutoff checkpoint 2026-12-16, superseded by P0-4.** The
former private worker had the following costs. Before changing recognition, disable only worker preparation
in a diagnostic Release build. On the exact same stripped strict inputs,
with unchanged expansion budgets and the Host checkpoint setup, six
processes per arm in balanced order, medians of five warm groups of 24
after one warmup gave the following. Link includes JIT after verification.
Physical entries include the outer call and use a separate unobserved
`jit-entry-counts` build. Baseline counts use the equivalent rejected
register forms. Observation always sees the full call tree.

| Input | Ordinary / worker µs | Link µs | Text bytes | Physical entries |
| --- | ---: | ---: | ---: | ---: |
| fib(23) | 694.07 / 71.55 | 1174 / 1678 | 1644 / 2400 | 92736 / 24648 |
| leaves(32) | 93.58 / 11.85 | 1229 / 1823 | 1644 / 2244 | 11684 / 3906 |

This benefit holds on both recurrences at a cost in preparation and
space. The diagnostic switch was removed. Interpret constants and
copies reaching the comparison, normalize branch polarity and reject
entry joins, effects and an unrepresentable successor. No new worker
shape. Before repair the reversed comparison exceeded the one-frame
limit. After repair repeat the original stripped controls without MIR
normalization. Six fresh processes per case gave 75.43/76.25 µs for
Fibonacci and 11.78/11.81 µs for leaves. The 127/128 cases now take
11.80/11.82 µs. Both pairs have the same respective physical entry
counts as the worker above. These are local diagnostics.

The stripped recurrence control rebuilds the entry independently of
MIR. It covers signed cutoffs, a preceding remainder trap at PC 0,
the caller overflow and the stack limit. With counting, equal-depth
cases take 17 entries. With cancellation they take 31. Signed extremes,
a copy and an entry join passed the backend test. Structure, formatting,
workspace Clippy and diff checks passed locally.

The [shared field analysis](../crates/kagari-codegen/src/compact/graph/memory.rs)
replaced the narrow read/call/read sequence at P0-3. Follow [calls and effects](#calls-and-effects) for alias regions,
retention, allocation, collection, traps, reentry and suspension. Unknown
targets stay conservative. Keep a reusable proof separate from the decision
to expand a body. The installed image owns assumptions about actual callees,
including transitive dependencies. Discard or revalidate them when adopting
a new binding. [OpenJDK 25 method dependencies](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/dependencies.hpp#L103-L107)
track replacement of methods used by compiled code. Kagari must also retain
old executable bodies while their ordinary inner calls select current code.

Start with verified summaries of direct scalar helpers.
Keep [MIR's call barrier](../crates/kagari-mir/src/passes/memory.rs) when
purity depends on the current body. Separate [semantic effects](#calls-and-effects)
from [native transfer requirements](../crates/kagari-codegen/src/compact/guards.rs).
Feed the same proven effect to [VM call preparation](../crates/kagari-runtime/src/code/control.rs)
and native planning. First handle a straight-line scalar reread with the
same receiver, field and still-live result. Preserve the original operation
for other incoming paths, observation and unproved or stale bindings.

Read `p.hp` before and after `d = calculate(enemy, x)` and return
`before + after + d`. With `hp = 7`, `x = 2` and a checked `x + 1` helper,
require 17 and one field read on the optimized path. Overflow must still
fail inside the helper. After publishing a helper that first stores 19
to `enemy.hp`, require 29 on an
alias and 17 for distinct players. Exercise a reentrant Host write and a
collecting successor. Check fresh calls, a retained closure and real
park/resume with current inner calls. Revalidate transitive dependencies
or execute the original read without replaying the call. Resume testing
here uses the scheduler. Native resume coverage remains in NA08.

**Field checkpoint 2026-12-16.** Use the
[scheduler fixture](../crates/kagari/tests/fixtures/embedding/async/selected-effects.kgr)
with JIT off, checked Release input in the SDK test profile. To avoid
disabling substitution, trace the completed scalar field load in the
Apple ARM64 segment with LLDB, grouping hits by frame and instruction.
The initial call and retained closure each read 7 once. Following
replacement, the resumed task, retained closure and fresh alias each
read 7 then 19. Distinct inputs read 7 twice. The existing immediate
successor substitution already covers this case.

Evaluating `x * 2` before argument staging instead restored two loads.
Both projections lacked the prior value. Allow checked scalar evaluation,
literal loads and scalar copies while the receiver and first result are
intact. An overwritten slot, changed receiver or incoming bypass still
prevents reuse. No new VM state. Through a relay and a leaf, the VM now
reads once, including on multiplication overflow. Observation sees all
three frames. After replacing only the leaf with a writer, the two loads
return 7 and 19 and the result is 34. The scheduler control without
JIT and two counted JIT controls passed, along with fixture formatting,
structure, formatting, workspace Clippy and diff checks.

Keep an intervening operation *after* the call conservative. Computing
`d * x` before the second read took two loads on success and only one
on overflow. The normal return PC alone cannot establish substitution.
Passing an unused reference through another helper also loses the scalar
summary. Neither warrants a flag on every dispatch or moving a check.
Revisit with D only if a guarded continuation can prove the binding.

**Surviving pure calls, 2026-12-17.** Forward the reference through
[calculate to leaf](../benchmarks/tests/fixtures/jit-fields.kgr).
At `d10614a18` this erased the prior value in both native projections.
With expansion off the final score body loaded the same payload at
offset eight before and after its call. The verifier had required an
inlineable scalar expression. The VM also required substitution to
succeed, excluding ordinary returns even when the proof survived.

**Historical implementation, superseded at [P0-3](#na05-p0-mid-end-ssa-and-specialization-consolidation).**
The verifier previously followed direct callees from same-block
rereads and propagated one barrier bit through cycles. The VM could
fuse a field copy with a successful scalar substitution. Dropping that
fusion alone cost 45.07 → 47.04 ns per iteration in the one-hop
control. The [current rule](architecture/runtime/calls.md) belongs
to the compilation graph and rechecks the selected callees.

**Measurement.** M1 Max arm64, macOS, Rust 1.100, Release, default
parallelism and GC, cancellation off, checked arithmetic. Use the
[call workers](../benchmarks/README.md#surviving-jit-calls) with
`jit-call-controls`, warm files and identical stripped KBC, four
serial processes per build in alternating order, six warmup and
eleven measured batches. Divide process medians by 50,003. For VM
append a main returning one iff the result is 1,250,875,048 and use
`awfy vm full 6 11 20 false sieve 0 FILE` as the measurement harness.
For the single hop change only `calculate` to return `x + 1`.
Compile source once outside timing. Compare against `d10614a18`.

| Control | Old → new ns | Verify ms | Link ms | Text bytes |
| --- | ---: | ---: | ---: | ---: |
| VM one hop | 45.97 → 45.71 | — | — | — |
| VM relay | 72.76 → 73.50 | — | — | — |
| JIT one hop both off | 2.269 → 2.262 | .406 → .368 | 1.63 → 1.59 | 1828 → 1828 |
| JIT relay both off | 2.593 → 2.639 | .395 → .369 | 1.85 → 1.82 | 2308 → 2292 |
| JIT relay normal | 1.087 → 1.085 | .359 → .375 | 1.81 → 1.91 | 1832 → 1828 |
| Vec iterator with nine callbacks, normal | 1.254 → 1.246 | 17.02 → 17.01 | 41.26 → 40.80 | 70644 → 70644 |

The off relay is 1.031× the fastest [called CLIF](../benchmarks/examples/raw_cranelift/kernels/fields.rs)
control (speed latch, 2.560 ns, six loop and level choices).
It still got slower, 2.588–2.606 → 2.635–2.649 ns. Three calls
remain and the raw control passes no actor context or managed allocation.
The fast path shrank and changed register allocation. No demonstrated
elapsed-time gain from avoiding the reread, no evidence for another
specialization. Whole-process median peak RSS changed by under 0.4 MiB
in these JIT probes. This does not bound retained library records on
larger installations.

Separate `jit-dump` workers in all four modes returned the exact sum.
With regions off, the sole hot chain makes 150,009 private calls and
one Runtime entry. The final ARM64 score now has one `ldr` at byte
12, a direct `bl` to the relay at 28 and `adds w1, w19, w19` at 52.
The old second load at 68 is gone, saving 50,003 accesses. Both raw
and generated score reuse that register. With regions on the loop
already had one field load and no physical children. Do not double
count this saving. The [scheduler control](../crates/kagari/tests/async_facade/scheduling.rs)
now forwards the actual player to the changed leaf. Both VM and JIT
observe 7 then 19, preserve fault sites and resume the retained body.
The Host reentry witness still returns 7 + 19 + 3 + 9. The stronger
transitive proof does not move the second read through unrelated
post-call work. Native async resumption remains NA08.

At this checkpoint the focused recursive static barrier, VM copy with
and without cancellation, VM and JIT scheduler, binding, reentry,
publication and checked and wrapping CLIF controls passed locally.
The changed fixtures, structure, format, workspace Clippy and diff
checks passed. Full CI and other platforms remain open.

**Exit before integrating shared proofs into NA06.** Compare canonical
and inline projections from the same verified product. Preserve ordinary targets, range and
variant proofs independently of expansion budgets. Keep installation-only
assumptions explicit. Check both surviving and expanded calls. Remove a
duplicate analysis only after all its consumers have migrated and negative
cases still reach the intended checked path.

##### NA05-C P0 Native call protocol

**Open, 2026-12-17.** Block inline budget tuning and NA05 acceptance on
this checkpoint. In `apply(f, x)`, an unexpanded caller may enter compiled
`apply` directly while each invocation of `f` still crosses Runtime. The
historical 8/9 closure cliff had zero interpreted entries on both sides.
Reproduce the current surviving edges before changing them. Distinguish
missing compiled bodies, Runtime-mediated native calls, private machine
calls and eliminated calls at each site. Keep eager compilation coverage
independent of specialization. A required entry checks only that entry.

**Protocol.** [HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L272-L370)
can generate a guarded call with a virtual miss and retain direct or
virtual calls when inlining fails. Kagari must keep the original call
available before effects and cannot rely on JVM frame deoptimization.
Extend the existing [private ABI](#entry-and-private-calls) in this order.

1. Keep verified PC, evaluated inputs, result home, target evidence and
   effects available through [projection](../crates/kagari-bytecode/src/native/jit/calls.rs).
   Plan the legal surviving route independently of spending either budget.
   Reuse [machine admission](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
   and recompute frame exposure and stack bounds over the final surviving
   graph. Use a direct private call for a compatible exact local target.
   Reserve unframed paths only with a finite proof. Keep checked framed
   calls for roots, collecting descendants and recursive edges where legal.
2. For a forwarded closure, first check whether the existing
   [guarded machine arms](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
   can consume the live tag and captures in the receiving body. For an
   interface, resolve the receiver view and method slot. Where a measured
   gap remains, bind a compatible typed indirect entry through the owning
   installation. Validate signature, layout, lease, generation and capacity.
   Ordinary calls follow current bindings. Closures keep their defining
   body and captures. Never bake a caller's prediction into a shared callee.
   Reuse the binding directory where its ABI fits. No per-site clone tree.
3. Preserve the [ordinary call](../crates/kagari-runtime/src/vm/jit/call.rs)
   on a guard miss, incompatible ABI, unavailable body or required Runtime
   service. Classify each miss. Do not charge Host work or GC helpers as
   script dispatch. Admit before effects using the staged arguments once.
   Preserve polls, logical depth, root publication and cleanup, exact
   caller/callee fault PCs and committed writes. Never restart a callee
   after entry. Keep mixed execution and observation available.

**No-inlining experiment under [E](#na05-e-workload-and-regression-acceptance).**
Add diagnostic preparation controls to the same eager Cranelift pipeline.
Run normal, summary substitution off, region expansion off and both off.
Disable full and partial expansion explicitly, including zero-growth cases.
Keep SSA, target discovery, dispatch guards, ordinary calls, checks and
backend optimization identical where applicable. `CallPolicy::Canonical`
alone also changes target indexing. A zero growth cap still permits free
expansions. Neither isolates the protocol. Reject a folded or tail-restarted
edge as evidence for a surviving call.

- Start with the same stripped checked KBC before and after each repair.
  Use 50,003 iterations of direct scalar and managed helpers, exact and
  forwarded captures, and stable and alternating interface receivers.
  Include the existing 1/8/9 and 128/129 reordered controls, a collection
  callback and a game tick. Reuse controls where possible. Pair an unseen
  receiver with a guard miss, replace a pure target with a collecting writer
  and exercise retained callers, cancellation, low stack and traps.
- In a separate diagnostic run inspect the actual loop call and callee
  in CLIF and machine code. Correlate wire and PC with physical entries,
  Runtime transitions by reason, interpreted entries and helper calls.
  For one eligible call per iteration require 50,003 actual transfers
  at that edge, zero interpreted entries and zero Runtime dispatches on
  proven hits after warmup. Account for wrappers separately. Assert the
  expected miss, result, effects and cleanup on negative controls.
  Gate CI on these facts, keeping elapsed time off shared runners.
- On dedicated hardware alternate fresh unobserved Release processes.
  Report paired ratios and ranges, ns per iteration, preparation, text
  bytes and peak memory. Compare both-off before/after and against normal
  to quantify dependence on inlining. Compare surviving edges with the
  fastest equivalent **called** hand-CLIF control, matching direct or
  indirect transfer, work and checks under [JIT isolation](../benchmarks/README.md#jit-isolation-controls).
  Apply the [scorecard](#scorecard) ceiling of 1.25× for matched ordinary
  calls. List unmatched managed costs and unresolved regressions separately.
  Confirm normal production routes independently. Keep failed, ambiguous
  or unmeasured required cases open. Record the first expensive transition
  and its owner before reconsidering budgets.

**First single-machine control, 2026-12-17.** The following checked
source isolates a surviving body. Compare with the negative branch
removed. Append seven or eight public factories of the form
`pub fn make1() -> fn(i32) -> i32 { |n| n - 1 }` with distinct suffixes
and constants. None runs. The ninth compatible closure changes no input.

```text
pub fn run(n: i32, f: fn(i32) -> i32) -> i32 {
    if n < 0 { val cold: [i32] = [n; 2]; return cold[0i32]; }
    var i = 0;
    var total = 0;
    while i < n { total += f(i); i += 1; }
    total
}
pub fn apply(x: i32) -> i32 { run(50003, |i| i + x) }
fn main() -> i32 { apply(1) }
```

At `d798e32e9`, the cold allocation prevents complete expansion of
`run`. At eight candidates, the standalone body can check each tag.
At nine, [projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs)
skipped the incoming parameter on the assumption that the caller would
expand it. Wire 0 PC 11 then ran `CallClosure` through Runtime 50,003
times, with zero interpreted entries. Removing the branch hid this gap.
Suppressing expansion exposed it even in the smaller body at PC 5.
The verified SSA constructor and argument were already available.

Use [one input mapping](../crates/kagari-exec/src/jit.rs) for exact
[expansion bindings](../crates/kagari-codegen/src/compact/graph/inline.rs)
and speculative arms. For overfull signatures, keep bounded predictions
per receiving body, signature and formal SSA input. Local joins still
use the pooled group. The [planner](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
first selects ordinary expansions across the image. Spend residual
growth on the new predictions only for a body with a surviving incoming
call carrying references. This is a conservative profitability test.
Other calls to the body may pass different closures. Every arm still
checks the live tag and uses live captures. Keep the ordinary miss,
existing 8/128 limits, KBC and frame admission. Recompute exposure
over the selected edges. Generating arms even for fully expanded
callers raised nine-candidate Vec from 60.36 to 64.43 µs in the first
comparison. Reject that version.

**Local measurement.** Apple M1 Max, macOS 26.6.2 arm64, Rust 1.100.0,
workspace Release with default build parallelism, `kagari-bench`
source, jit and stdlib, eager JIT, default GC, 32 MiB actor, cancellation
off. Build once per input with `kg build --release --overflow-checks on`.
Reuse each stripped KBC across the baseline and working tree. Link
after verification. Check observed frames separately and time a fresh
actor without tracing. Four fresh process pairs in AB, BA, BA, AB order,
serial, warm file cache, one warm and five measured batches of six
entries. Execution is the median of process medians per entry. Vec
repeats `values.iter().for_each(add)` on integers 1–8 for 6,251 rounds
with a captured sum and unused matching factories. Results were
1,250,175,006 and 225,036 respectively.

| Input | Execution µs before → after | After range µs | Link ms before → after | Text bytes before → after |
| --- | ---: | ---: | ---: | ---: |
| Plain 8 | 44.42 → 46.19 | 45.53–48.10 | 2.85 → 2.76 | 3452 → 3452 |
| Plain 9 | 44.49 → 46.31 | 45.49–49.32 | 2.24 → 2.25 | 3204 → 3212 |
| Cold branch 8 | 47.10 → 48.79 | 47.50–49.54 | 2.75 → 2.82 | 3832 → 3832 |
| Cold branch 9 | 5929.38 → 48.96 | 47.51–50.17 | 2.25 → 2.83 | 3544 → 3896 |
| Vec 8 | 58.91 → 57.28 | 57.12–57.76 | 40.81 → 41.25 | 71088 → 71088 |
| Vec 9 | 60.58 → 58.45 | 57.65–60.96 | 40.22 → 40.42 | 70908 → 70916 |

For the cold nine-target input the paired after/before range was
0.0080–0.0085. The change costs 352 bytes and about 0.58 ms of link
time in this input. The other scalar medians rose 3.6–4.1%, including
unchanged text sizes. Repeating with reversed pair order and batches
of 60 gave 41.98 → 41.77 µs for plain 8, 42.12 → 42.43 for plain 9,
48.40 → 48.41 for cold 8 and 60.27 → 58.58 for Vec 9. The scalar
slowdowns did not repeat. These probes establish no suite-wide speedup.

A separate temporary `jit-dump` build disabled substitution after
target collection and independently suppressed full and partial regions.
All four modes returned the same sum on direct increment, captured
increment at 1/8/9, both cold variants, a stable interface increment
and a getter. With both off, the direct and interface cases recorded
50,004 private calls including one wrapper. The closure cases recorded
50,005 including two wrappers, one outer entry and no Runtime loop
dispatches. The cold nine-target CLIF calls the guarded child and
arm64 `bl` lands at its recorded entry. The ordinary miss remains.
In normal mode that callback expands inside the surviving `run`.

The [regression](../crates/kagari/tests/compact_jit/fields.rs) gives
[the loop](../crates/kagari/tests/fixtures/embedding/jit/forwarded-loop.kgr)
two same-signature inputs. Overflow one input and pass an unseen factory
result to the other. Cold allocations keep both calls present. Normal
execution requires one outer entry on the hit, private counting requires
14 physical entries, and cancellation retains 14 polled entries.
Local `compact_jit` checks passed for 10 normal cases covering these
routes, captures, traps, retained code and reload, and four focused
cases each with private counting and cancellation. P0 stays open for
repeatable preparation controls, the matched called-CLIF bound, memory,
remaining managed and lifecycle cases and independent workload checks.
Windows and the full CI matrices remain unverified here.

**Selecting a scalar at a join, 2026-12-17.** At 978f825a6
[ControlFlow propagation](value-layout-design.md#vl2-propagation-through-real-methods-2026-12-17)
took 1.336 times the called control with expansion off. In both the
loop and Try::branch the two arms produced ordinals, forwarded the same
value and joined. The verifier had already placed the groups and
NativeSsa had proved the projections. At MIR and in portable KBC the
arms can still execute managed constructors. Only after emission into
the actual calling context were both branches reduced to constants and
jumps. Cranelift 0.137.1 emitted separate conditional transfers on arm64
even after removing the shared block parameters.

[LLVM 22 SimplifyCFG](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/Utils/SimplifyCFG.cpp#L3727-L3905)
checks all incoming values, speculation cost and branch weights before
folding PHIs into selects. Kagari has no comparable frequency data.
The CLIF edge scan retired at P0-3 combined
only exclusive non-cold, parameter-free arms with the same continuation.
Move only integer constants. Pay for at most one select with the branch
removed. Equal arguments and equal literals pass through unchanged.
Keep the original route for any other work, including every poll, load,
store, trap and shared predecessor. Decide before mutation so no nested
branch can move the same instructions repeatedly. This is linear in
blocks, instructions and edge arguments, with one transient record per
block and per accepted join. The 8,192 entity and edge budget still
bounds repeated interval scans. A large unrelated block no longer
disables linear edge preparation. The VM, LLVM, KBC and both expansion
budgets are unchanged. If upstream codegen performs this fold at the
selected optimization level, repeat the controls and remove this pass.

**Local comparison.** Same machine, toolchain, release features, input,
serial order and warmup as the propagation run. With the step check
unchanged, both tag branches became CSEL. Keep all 35,000 private calls,
three status checks per iteration plus one on each early exit, the
checked sum and zero wrappers. Four alternating pairs measured 43.57
to 31.36 µs off (.719–.721), 15.65 to 9.43 µs on (.602–.614). Direct
relay without propagation measured .717 off. Mixed was .987 off.
The independent game measured .948 on and 1.009 off (.992–1.015).
Whole-image text changed from 3,612 to 3,608 bytes off and 2,972 to
2,816 on for flow, 14,924 to 14,900 off for the game. Flow verification
and eager binding off measured 1.002 and .975. Game ratios were 1.005
and .999. The first comparison matched the fastest of none, speed and
speed_and_size (32.59 µs, speed_and_size) at .963. Whole-process peak
RSS for flow off was 45.7–45.8 MiB before and 45.6–46.1 MiB after.
After separating discovery from mutation, another four pairs measured
.963 (.947–.966) against none. Full DeltaBlue JIT with three warmups,
seven samples and 10 ms batches was 25.17 to 25.37 ms, peak RSS
60.9–61.8 to 61.1–63.1 MiB. No speedup claimed there.

The join regression checks operand order, an unrelated region above
the interval budget, a shared target and a conditional store. The 48
call controls, focused range, ABI, JIT alias, reentry and fault checks
and local gates passed. This closes the measured flow gap. The separate
unsigned step, other call shapes, memory gates and CI remain open.

###### Unsigned steps through copies

**2026-12-17.** For the same flow input at 556790f6f the loop tests
`i < n as u64` at entry and again at the latch. A negative n can
give MAX, so the strict edge proves a unit step fits even when nothing
else is known about n. It proves neither a step of two nor an array
extent. The [shared guard solver](../crates/kagari-codegen/src/compact/guards.rs)
previously needed a recognized length or literal and moved a fact to
one copy. Two columns start at zero. Only the index is checked again.
Later an enum payload takes a copy while the index remains live.

Extend the [existing branch model](#na05-guarded-unsigned-operations).
Normalize the strict arm and signed-to-unsigned bound at the comparison,
never the step. Flatten scalar SSA copies to their dominating definition,
stopping at parameters. Keep the original fact until overwritten. Require
independent agreement on each renamed column from every predecessor.
This reuses the eight-fact bound per block. Extra scratch is linear in
copies plus the widest join and expires at projection. Additional
operands need no persistent data, guard variants or interpreter work.
Both native backends consume Fits from stripped Compact. Source
compilation, KBC and VM checks are unchanged.

Four serial release pairs under the preceding protocol measured
31.38 to 31.16 µs off (.993–.994) and 9.43 to 9.43 on. ARM64 word
36 now adds one directly. Word 34 keeps the checked sum and its
original trap. Text was 3,608 to 3,584 bytes off, 2,816 to 2,780 on.
Verification and eager binding ratios off were 1.011 and 1.012.
Game off kept 14,900 bytes and measured 1.017 (.993–1.029).
Full NBody and Bounce retained their overflow counts. NBody measured
20.17 to 20.16 ms with peak RSS 48.3–48.8 to 48.3–48.6 MiB.
In advance the outer addition at word 127 crosses the inner loop.
Its cyclic incoming edge cannot establish its own proof. Keep the
check for NA07's review of repeated operations on that path.

The stripped remember control fails if a second join consumes the
original proof. The VM, JIT, LLVM IR, signed and unsigned counterexamples,
fixture formatting and local gates passed. No application speedup claimed.
CI and integrated measurements remain open.

###### Pressure from expanded inputs

**2026-12-17.** The earlier Storage 26/27 staging repair still holds.
At 04121faaa an active call exposed a different failure. In the
[width generator](../benchmarks/tools/jit_calls.py) six checked operations
compute i + 1 using the last two arguments. NativeSsa retained every
operand. Adding a formal moved the number of scalar definitions from
32 to 33. At wire 2 the planner accepted PC 55 for five units of growth,
then rejected PC 57 with all 128 units available. Expansion declared
each input as a fresh variable and defined it once from the snapshot.
That repeated work alone changed 0 calls into 50,003. No target or
effect information was missing.

[Cranelift frontend 0.137.1](https://docs.rs/cranelift-frontend/0.137.1/src/cranelift_frontend/frontend.rs.html#417-424)
tracks definitions of mutable variables and [reads](https://docs.rs/cranelift-frontend/0.137.1/src/cranelift_frontend/frontend.rs.html#471-485)
the reaching SSA value. An expanded scalar input already has such a
value dominating the whole expansion. [Bind it once](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs)
at the site, checking the same arity, types and input homes as before.
Keep callee recovery homes. A later assignment to the same home has
a different ID. Joins, stand-alone entries and restarts retain writable
variables. References still require live root bindings. Charge the
[existing limit](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
for every local scalar definition, even on partial paths, plus capture
loads. Counting stops on the first excess. The 32 and 128 budgets and
surviving ABI are unchanged. This saves one declaration and definition
per explicit input at any width. Reading the argument list and storing
bindings still scale with arity. More callees share no mutable state.
Keep the remaining local definition cap under review for placement
effects. VM, LLVM, source compilation and serialized KBC are unchanged.

**Measurement.** [Reproduction](../benchmarks/README.md#surviving-jit-calls)
uses the same M1 Max arm64, Rust 1.100.0, warm file cache, workspace
release, default parallelism, checked arithmetic and 32 MiB actor as
the direct reference below. Use jit-call-controls without counters for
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
against [called CLIF](../benchmarks/examples/raw_cranelift/pressure.rs)
gave 1.136 (1.134–1.136) and 1.126 (1.122–1.128). Match the context
argument, stack arguments, checked intermediates, status, PC and sum.
The hand caller uses a constant context and omits actor publication.
Check static machine call counts and both helper and caller overflow
outside timing. This passes the two pressure controls only.

All 80 four-mode cases passed locally, including the negative arm and
the independent Storage tree with 5,462 private calls on and 9,560
off at both widths. Storage timing ratios on were 1.024 (.996–1.081)
and 1.015 (.985–1.039). Full DeltaBlue at three warmups and seven
samples measured 25.11 to 25.12 ms. Game on measured 265.00 to
265.13 µs with unchanged 15,256 bytes. No application win claimed.
Focused JIT snapshots, tail calls, joins, fresh captures, partial
expansion, faults, ABI, cancellation and local gates passed. CI,
remaining dynamic controls and integrated acceptance stay open.

###### Closures selected at joins

**2026-12-17.** At 52533130d choose a callback before a loop in
`apply(n, x)`. Run from `run(n) { apply(n, 1) }`. Use both local
dispatch and moving the loop into `walk(n, f)`. Pad the image with
six, seven or 88 unused public factories of the same signature as
in the first single-machine control. Keep both selected bodies live.

```text
val f: fn(i32) -> i32 = if (n & 1) == 0 { |i| i + x } else { |i| i - x };
var i = 0;
var total = 0;
while i < n {
    total += f(i);
    i += 1;
}
total
```

At eight candidates the local loop took 51 µs on. At nine it took
5.39 ms. Stripped NativeSsa already had receiver 13 at wire 0 PC 16,
joining definitions 4 and 5. The [target solver](../crates/kagari-bytecode/src/native/jit/dispatch.rs)
followed direct arguments only. Generalize the same finite propagation
used for [forwarding](#surviving-callbacks-and-writers) to root copies
and join columns, including staged origins. Predict per definition
and signature, resolving origins after the scan. One opaque operand
still receives the body's incoming predictions. In an early experiment
`if even { a } else { saved[0] }` lost 50,003 hits when only a had an
SSA edge. Retain that counterexample in the [SDK](../crates/kagari/tests/compact_jit/fields.rs)
with an independent factory miss. Never treat the pool as an alias
proof. Bound queued changes to eight identities and one overflow
witness per definition and signature. Propagate each change once per
edge, including cycles. Keep dispatch in signature order regardless
of discovery order. All scratch expires with projection. The live
lease tag, current captures and ordinary miss remain mandatory.

**Surviving transfer.** Screen both loop forms at three raw levels
in both orders. Freeze speed with latch for the [two-way control](../benchmarks/README.md#surviving-jit-calls).
The forwarded addition took 1.252 times hand CLIF with substitutions
off. Restoring the original arm order and using a single zero-extending
tag load removed repeated UXTHs, but left 1.251. Cranelift 0.137.1
[lowers both loads to LDRH](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/aarch64/lower.isle#L2676-L2724).
The I32 result also proves the upper bits zero for every comparison.

Compare the uncounted dump (`jit-call-controls,kagari-codegen-cranelift/jit-dump`)
of walk PC 5 with the hand loop. A negative private leaf status
already proves a trap. The framed caller invoked finish on that edge
and generated a success continuation, reloading roots and joining
the pending depth and base at each arm. Use the [terminal exit](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
of expanded traps for machine leaf failures too. Publish live roots,
expose the physical caller and pass the precise origin to its adapter
or its parent's finish. Stateful children still resume normally.
The two per-arm finish sites and result moves through x27 disappear.
The real miss still renews the root base. No change to VM, LLVM, KBC,
public behavior or the projection and expansion budgets.

**Local evidence.** Same machine, releases, process order and warmup
as [input pressure](#pressure-from-expanded-inputs). Four paired
medians in µs per 50,003 inputs. The Vec control uses the visit
case below, selecting add or subtract of each element into the same
mutable capture before traversal. It still returns 225,036 for odd n.

| Case | µs before → after | Paired ratio | Link ms before → after | Image bytes |
| --- | ---: | ---: | ---: | ---: |
| Local on | 5390 → 53.65 | .010 | 2.03 → 2.32 | 2680 → 3040 |
| Local off | 5399 → 78.39 | .015 | 1.99 → 2.24 | 2680 → 3388 |
| Forwarded on | 5403 → 53.00 | .010 | 2.18 → 2.52 | 3412 → 3724 |
| Forwarded off | 5399 → 77.78 | .014 | 2.18 → 2.53 | 3412 → 4124 |
| Vec on | 6243 → 192.26 | .031 | 38.05 → 38.53 | 71268 → 71464 |
| Vec off | 6359 → 310.98 | .049 | 37.74 → 38.01 | 71648 → 72148 |

The extra guarded arms cost link time and text. Off at 90 candidates
measured 78.50 µs, link 9.64 to 9.89 ms. The array control was
1.000 (.998–1.000). Verification ratios spanned .947–1.027.
Peak process RSS off for local 9, local 90 and Vec was 44.9–45.4,
45.6–46.1 and 48.9–49.0 MiB before, 45.1–45.8, 45.7–45.9 and
48.6–49.0 after. No source compilation change.

For 50,003 subtractions and 50,002 additions respectively the final
paired ratios off against called CLIF were 1.002 and .980 locally,
1.002 and 1.002 forwarded. Across all pairs .977–1.014. Each
local or forwarded hit now takes a private call without Runtime off
and expands on. Closure dispatches through Runtime in Vec fell from
50,008 to zero, leaving 250,043 private calls off. On still has 102
direct Runtime transitions. The 88 CI controls passed locally, including
the new backedge and forwarded joins. Additional stripped controls
at 2/8/9/90 candidates and focused SDK, cancellation, entry count,
projection, physical failure origin, trap cleanup, raw call checks and
local gates passed. See [overfull receivers](#overfull-closure-receivers) for the
remaining dynamic case. CI and integrated resource checks remain open.

###### Overfull closure receivers

**2026-12-17.** At 445578d3d let nine callers each pass a different
constructor to `walk(n, f)`, which sums `f(i)` over `0..n`. The selected
one captures `x = 1` and returns `i + x`. Eight predictions fit, nine
leave the original call. With both expansions off this changed 50,003
private calls to 50,003 Runtime dispatches. Hiding that constructor
behind `getter(x)` also reproduced it with ordinary planning. No
interpretation was needed in either case. Use [dynamic_source](../benchmarks/tools/jit_calls.py)
and the [indirect control](../benchmarks/README.md#surviving-jit-calls).

- Keep the original call, including its evaluated inputs and PC, on
  [every group](../crates/kagari-exec/src/jit.rs) even without arms.
  When predictions leave a gap, [projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs)
  interns the semantic signature and verified explicit bank lengths.
  Check every generated declaration against demand. The ninth ID is
  only an overflow witness. Never derive the set of exports from that
  truncated list. Only managed closure signatures are eligible. The
  verifier already requires external transport at closure construction.
- [Go 1.27.3 ABIInternal](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/abi-internal.md#closures)
  passes an environment pointer in a designated register beside the
  explicit signature. Kagari cannot embed an executable address in the
  heap. Its interpreter supplies two separate banks. Borrow both prefix
  addresses for an unframed core and keep the explicit arguments typed.
  The same [entry](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
  accepts a direct call, a public adapter and an indirect hit. Variable
  capture counts require no thunk or per-site copies.
- [Link](../crates/kagari-runtime/src/code/closure_tags.rs) assigns a
  tag in the existing lease pool. [Publication](../crates/kagari-runtime/src/compact/jit/bindings.rs)
  reuses immutable 64-entry pages in a separate directory, grown only
  through the highest published tag and its sentinel. The signature ID
  fits the existing 16-byte binding on arm64. The active snapshot pins
  code, pages and the stack peak together. A tier can fill a missing
  slot without patching a caller. Old callers cannot look up new
  signature IDs. See [execution and fallback](spec/jit.md#runtime-abi-and-safepoints).
  The change is confined to JIT preparation and execution. No new VM,
  LLVM, KBC or source compilation work.
- The first indirect prototype still tried eight unrelated constructors
  before a factory result (156 µs off). Wire 9 returned a known closure
  to a direct call at PC 2. NativeSsa retained the edge but predictions
  only followed arguments. Join returns once per producer and propagate
  through direct results in the same bounded worklist. This removes
  eight tag comparisons and direct branches from wire 0 PC 5. AArch64
  reads the tag and prefix length with `ldrh`, checks the directory,
  bounds, signature, entry and credit and uses `blr`. A second `blr`
  belongs to cold replay. All predictions still check live identity.

Same checked stripped input per pair, M1 Max arm64 macOS 26.6.2,
Rust 1.100.0, Cranelift 0.137.1, release `jit-call-controls`, default
Cargo parallelism, warm build cache. Serial fresh processes AB/BA/BA/AB,
six warm batches then median of eleven per process. Execution in µs,
paired after/before ratios, link including eager JIT in ms, text in
bytes. Use the same Vec visit as the join experiment but pass a distinct
callback from each of eight other callers. Only the factory workload
changed machine code after adding return propagation (compared every
dumped body). Remeasured it separately.

| Case | Execution | Ratio range | Link | Text |
| --- | ---: | ---: | ---: | ---: |
| First of 8 off | 62.37 → 63.19 | .975–1.025 | 3.84 → 3.86 | 7868 → 7868 |
| First of 9 off | 5394 → 104.99 | .019–.019 | 3.37 → 4.08 | 6500 → 7772 |
| Last of 9 off | 5394 → 104.29 | .019–.020 | 3.32 → 4.07 | 6500 → 7772 |
| Last of 90 off | 5411 → 105.12 | .019–.019 | 21.87 → 25.63 | 54764 → 65108 |
| Last of 90 on | 38.54 → 38.85 | .983–1.040 | 41.90 → 45.64 | 77404 → 87708 |
| Factory 9 off | 5498 → 103.51 | .019–.019 | 4.00 → 4.04 | 8380 → 7700 |
| Factory 9 on | 5481 → 103.45 | .019–.019 | 5.83 → 5.91 | 9072 → 9944 |
| Vec off | 6336 → 349.27 | .055–.055 | 39.23 → 39.97 | 76820 → 78248 |
| Vec on | 6235 → 227.10 | .036–.037 | 39.46 → 40.26 | 76496 → 77968 |

Off now takes 2.07–2.10 ns per callback (plus two outer private
calls), with zero Runtime or interpreted calls on that edge. Comparing three
raw levels with both latch forms put `speed --dynamic --latch` first
over two opposing orders. Paired off against this called control,
last of nine measured 1.095 (1.084–1.126), factory 1.105 (1.089–1.106).
The first arm of a short chain is still cheaper. Keep prediction and
expansion independent. Ten times the targets adds published code but
no further probes per indirect call. Verification ratios .966–1.023.
Two peak RSS samples per worker off at nine, 90 and Vec spanned
45.0–45.3, 45.7–46.3 and 48.9–49.0 MiB before, 45.1, 46.0–46.1 and
48.6–48.8 after. Exporting adapters for reachable bodies costs text and
link time. Revisit that cost with the integrated resource gates.

Vec retired 50,008 Runtime closure transfers, retaining 250,043 private
calls off. On still has 102 ordinary transfers. Cold collection, invalid
or missing entries, observation, retained leases, tag exhaustion and
cancellation keep ordinary selection. Focused tests covered two-batch
publication, mixed capture banks, an already staged argument, aliasing
and a write before a precise fault. Warm the allocating callback's frame
independently now that its factory sibling expands. All 104 call controls,
fixture formatting, structure, Rust formatting, workspace Clippy and
diff checks passed locally. CI and other targets remain open.

###### Surviving callbacks and writers

**2026-12-17.** The
[diagnostic worker](../benchmarks/README.md#surviving-jit-calls) now
separates summary substitution from complete and partial expansion.
Use the same stripped artifact in all four processes. The [CI probe](../benchmarks/tools/jit_calls.py)
checks the ordinary observed frame count, then a separate actor's warmed
physical entries and Runtime transfers. For 50,003 iterations the direct
loop loses its calls only with regions on. The getter loses them only
with summaries on. With both off the direct call, managed field increment,
stable and alternating interface methods, and captured closures all
made 50,003 private loop calls with zero Runtime script dispatches.
Account separately for one public entry and zero to three private
wrappers. The interface controls construct one or two boxes outside
the loop. No interpreted entries in the coverage probes.

At `821cabf11` four independent changes each caused 50,003 Runtime
dispatches, even though every callee ran natively.

- Give the cold-branch control above eight then nine scalar parameters
  on the callback, passing zeros after the index. Only the summary
  snapshot needs the arity limit. Remove it from indexing and guarded
  machine selection. The [wide CI control](../benchmarks/tests/fixtures/jit-calls.kgr)
  consumes stack arguments and a capture.
- Give [walk](../crates/kagari/tests/fixtures/embedding/jit/forwarded-loop.kgr)
  two call sites and four then five compatible closures. The first site
  spent five of eight arms, leaving too few for the second. Nine worked
  again. Compute demand across the whole body before enumerating any
  group. Keep the 8/128 budgets. At pressure, narrow predictions by
  formal, retaining the checked tag and ordinary miss. Local choices
  still use pooled candidates.
- With nine closures, insert `relay(n, f) { walk(n, f) }`. A constructor
  only reached the first callee. [Projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs)
  now propagates evaluated SSA identities through direct argument edges.
  Staging preserves origin. Exact capture substitution separately
  requires deferred inputs. As in [Go 1.25 SSA propagation](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/ssa/sccp.go#L16-L55),
  enqueue only changes in a finite domain. Here a formal accepts at
  most eight IDs and one overflow witness, including on cycles.
  Overflow propagates and disqualifies that set. Only pressured
  signatures need the graph. It dies with projection. These are
  predictions about inputs in this image, never constants or proof
  that other callers cannot exist. Unlike [HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L272-L303),
  no profile, deoptimization or uncommon trap is required.
- Change an interface getter to increment the field before returning.
  The installed summary already distinguished a committed store from a
  possible transfer. [Frame selection](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
  rejected both. Supersede the private writer restriction in
  [ordered writes](#na05-ordered-writes-in-complete-expansions).
  A store alone cannot expose the frame. Keep its write effect for
  aliasing, motion and replay decisions. Reserve the final acyclic
  stack as for reads. Keep frame admission for potential Runtime
  service, collection, cyclic calls and poll paths. A selected
  [terminal writer](spec/jit.md#runtime-abi-and-safepoints) can commit
  before a later trap. Test a retained closure after adoption of such
  a writer, checking its location and the next result on two actors
  to distinguish omission and replay. No change to VM, canonical LLVM
  input, KBC or ABI. A shared design should keep target discovery,
  effect classification and physical admission independent even
  without expansion.

**Local comparison.** Same M1 Max, Rust, Release, checked arithmetic,
default parallelism, GC, actor limits and cancellation as above.
Build A from `821cabf11` with just the worker and diagnostic switches.
Build B with the repairs. Use warm file caches and identical KBC,
serial fresh processes in forward, reverse, reverse, forward order.
Double batches to 20 ms, warm six, measure eleven. Report median
process medians per unit of input (50,003), paired B/A range, eager
link after verification and whole-image text. Off disables both
optimizations. On uses ordinary choices. All timings omit counters.
The direct scalar increment returns 1,250,175,006.

| Case | ns A → B | Paired B/A range | Link ms A → B | Text bytes A → B |
| --- | ---: | ---: | ---: | ---: |
| Direct off | 1.011 → 1.011 | 0.999–1.001 | 0.88 → 0.88 | 732 → 732 |
| Eight arguments off | 1.866 → 1.865 | 0.982–1.001 | 1.70 → 1.69 | 2788 → 2788 |
| Nine off | 115.503 → 1.904 | 0.0161–0.0167 | 1.36 → 1.71 | 1980 → 2816 |
| Nine on | 115.605 → 0.937 | 0.0080–0.0082 | 1.37 → 1.77 | 1980 → 2420 |
| Two sites, five closures off | 99.864 → 2.718 | 0.0269–0.0275 | 2.61 → 2.40 | 4488 → 3980 |
| Relay off | 113.078 → 1.360 | 0.0118–0.0121 | 2.48 → 2.78 | 4248 → 4868 |
| Relay on | 114.190 → 0.934 | 0.0081–0.0083 | 2.47 → 2.85 | 4248 → 4600 |
| Interface writer off | 111.320 → 2.365 | 0.0212–0.0217 | 1.01 → 1.06 | 672 → 764 |
| Player update off | 112.545 → 4.080 | 0.0357–0.0369 | 1.38 → 1.42 | 1504 → 1612 |
| Player update on | 113.683 → 4.129 | 0.0360–0.0371 | 1.37 → 1.42 | 1504 → 1612 |
| Vec off | 8.662 → 5.804 | 0.661–0.681 | 36.72 → 37.26 | 71320 → 71056 |
| Vec on | 1.223 → 1.205 | 0.973–1.025 | 38.01 → 38.08 | 70644 → 70644 |
| Vec through visit off | 121.653 → 6.156 | 0.0503–0.0507 | 36.98 → 37.08 | 71820 → 71884 |
| Vec through visit on | 117.735 → 3.814 | 0.0319–0.0329 | 37.54 → 37.17 | 71256 → 71344 |

Median process peak RSS from macOS `time -l` was 42.7–43.1 MiB for
the small cases and 46.4–46.6 MiB for Vec, including SDK setup.
Verification medians spanned 0.16–0.58 ms and 15.5–16.3 ms respectively.
Source preparation was shared. No isolated allocator or compiler
memory claim.

**Direct reference.** In a prior four-process screen at none, speed,
speed_and_size, header/latch ns were 1.285/0.958, 1.597/0.961 and
1.596/0.962. Direct on/off was 0.323/1.042. Freeze none with latch.
In the comparison above it took 0.932 ns (0.931–0.960), B off
1.011 (1.011–1.012), paired median 1.085× (1.053–1.086).
Both have a surviving call, checked i32 helper and sum, and a safe
induction step. In separate dumps verify relocated AArch64 `bl`
destinations against `perf.map`. Raw function 90 offset 52 calls 89.
Direct wire 1 PC 5 calls wire 0 at function 2 offset 64. Nine arguments
PC 20 and relay PC 11 call their guarded targets at offsets 168 and
128. Both arms on the five-closure case survive. Writer PC 9 calls
through the installed binding. Its core loads at +8, checks overflow
and stores once. The raw helper returns an overflow flag without
actor context or source positions. This meets the direct incremental
control only. Managed and indirect costs are unmatched here.

**Independent controls.** Alternate two controllers implementing
[game tick](../benchmarks/examples/game_tick/world.kgr) resolve and
commit in one interface method. Initialize (gear, base, buff, energy)
as (5,23,0,45) and (8,30,3,90), pulse i modulo 31. Total points
plus final energies and 200 times both buff counts is 572371.
At wire 1 PC 38 each call now goes to the private writer. Separately
the unchanged game_tick worker at 2 actors, 128 players, 40 ticks,
seed 271 matched Rust scores and final state with JIT on and both
substitutions off. The first off tick grew Scratch through Runtime.
The other 79 ticks took 128 private calls each.

With nine closures, insert `visit(v, f) { v.iter().for_each(f) }`
into the Vec control above. At wire 106 PC 9 all 50,008 Runtime
callback dispatches disappeared. With both off, 250,043 private calls
and one public entry remain. Normal planning still costs more than
the direct form. In the direct form wire 111 expands the iterator
factory and the terminal consumer together, allowing scalar replacement.
In visit the factory can allocate and its consumer has no exact callback.
The two do not qualify together. The probe found 6,257 objects vs six,
200,224 vs 192 bytes, one collection vs zero and 51 reservation misses
with two Runtime direct calls each. Carry this interaction to shared
escape and [VL3](value-layout-design.md#delivery-sequence). Keep P0 open
for remaining call shapes, pressure, proof invalidation and fixed
infrastructure. Do not raise the expansion budget.

**Local checks.** Repeat the [128/129 control](../crates/kagari/tests/compact_jit/fields.rs)
with the hot arm summing 50,003 calls to apply, the cold arm running
127/128 steps starting at −1 and both placements. All four modes
returned the correct sums. Regions off took 100,006 hot and 127/128
cold private calls. Regions on took zero hot and zero/one cold.
Only one Runtime entry in each run. The five new worker cases passed
in all four modes. The probe also rejected the intermediate build
before the writer repair at exactly 50,003 interface dispatches.
Checked and wrapping raw increments passed, including the first
overflowing sum. Fifteen focused SDK cases each in normal and
entry-count builds, eight with cancellation and three backend
ABI, reservation and fault cases passed. These cover the affected
alias, reload, negative, stack, GC transition and guarded call paths.
Fixture formatting, structure, Rust formatting, workspace Clippy and
diff checks passed locally. CI, other platforms and integrated
scorecards remain open.

##### NA05-C P2b-R Type proofs and language coverage

**R0–R6 locally accepted on 2026-12-18.** This work preserves the
[trait contract](spec/traits.md#ordinary-associated-types), [body inference](spec/syntax.md#types),
Compact authority and reload semantics. It adds no new protocol roles,
general type equations, higher ranks, backend recognizers or VL3 work.

For `C: Iterable<Iter = ArrayCursor<i32>>`, the declaration implies
`C::Item = i32`. Both a second bound `D: Iterable<Item = C::Item>` and an
explicit map callback parameter must see that equality. At `a71e084f4`
the two uses failed with E0304 and E0204 respectively. Writing the item
explicitly worked. Source acceptance alone also hid later failures. Of
eight associated family examples and nine callable examples that passed
source checks, only four reached execution.

**R0 coverage.** The [contract inventory](../crates/kagari/tests/fixtures/language/contracts.txt)
covers 233 SDK inputs and 50 syntax examples. The old list selected 91 of
244 ordinary scalar cases. Of the other 153, a cold survey reached 112
expected results, 17 source failures, three MIR failures, twelve emission
failures and nine independent admission failures. Separate owners supply
the non-scalar setup, diagnostics, lifecycle and grammar assertions.

**Design evidence.** The [Rust 1.90 solver](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_next_trait_solver/src/solve/alias_relate.rs)
relates aliases by reducing their outer types in the goal's environment.
The [compiler guide](https://rustc-dev-guide.rust-lang.org/typing-parameter-envs.html)
documents the circular dependency in normalizing assumptions using only
their original form. The [Swift 6.2 requirement machine](https://github.com/swiftlang/swift/blob/swift-6.2-RELEASE/lib/AST/RequirementMachine/RequirementMachine.cpp)
uses generic signatures to query reduced types and conformance together.
Local rustc 1.100 and 1.102 nightly 5f4effd57 with the global next solver
rejected both analogous Range examples without an explicit Item. Apple
Swift 6.4 reduced the dependent Element to Int. Keep Kagari's direct sibling
rule, bounded proof search and body-local caches. Do not import Rust region
solving or unrestricted term rewrite completion. A projection is identified
by receiver, declaring trait, positional inputs, member and member inputs.
Its other equalities remain obligations. Declarations retain binders.
Inference can wait on unknowns. Independent executable admission must
prove closed applications without Sema or body-local state.

**R1–R4 scoped type checking.** The [proof scope](../crates/kagari-sema/src/typeck/trait_solver.rs)
owns the expanded assumptions of a body, constant or associated family.
The solver charges parent applications, dependent requirements and
projection searches against one budget. Simultaneous rounds propagate
equalities under the exact receiver and positional inputs. Competing
outputs remain separate until proven equal. Replaying a determinate
answer costs the original work. Ambiguity, recovery, unresolved variables,
cancellation and exhaustion cannot seed the cache.

Direct checking and inference check written applications before reducing
them. Calls, callback annotations, constructors, patterns, joins, operators
and completion share the resulting facts. A pending receiver can take its
ordinary numeric defaults before a subscript is given its newly available
`u64` context. A terminating argument supplies no value constraint. An
explicit `!` still needs its own proof. Implementation methods must match
under the declaration's predicates. Recursive calls substitute once, and
two inputs that become the same type retain both sets of obligations.

**R5 independent execution.** The former loader also checked unused
families and method predicates. P2b-V returns those obligations to Sema.
Each parent interface points to a visible supplier and exact table
row. An importer emits an alias only for a construction instruction it owns.
A mere upcast cannot establish an intrinsic helper. Actual dynamic forwarding
remains available where the protocol provides it.

The source and retained call paths use the same construction selection
for user implementations, intrinsic operations and interface upcasts.
Generated helpers, lexical closures, async entries and adapters keep
distinct placement and lifetime checks. The existing formatting operation
implements [automatic Debug](spec/builtins.md#primitive-operations-and-formatting) with the retained aggregate
layout, bounded output and cancellation. An explicit outer method wins.
Object internals and host addresses stay opaque. Outdated examples now
use current imports, ranges, default construction and immutable hash keys.

**R6 regression checks.** The [executable inventory](testing.md#executable-language-inventory)
compares discovered inputs, declared contracts and successful test output
in [CI](../.github/workflows/ci.yml). Run
`uv run python scripts/check_language_coverage.py --execute`.
Eight negative controls check missing, duplicate, misclassified, interpreted
and repeated line-ending evidence. The seeded proof checks compare small
graphs with a concrete oracle, exercising binder identity, order, duplicate
constraints, repeated expansion and cold and warm costs. Equivalent source
programs rename parameters, reverse requirements and vary the written item
and callback types.

All 283 contracts passed locally. Of these, 258 paths require execution
routes. Two also require a second line ending. The resulting 260 stripped
VM and JIT pairs account for 520 route records. Paired modules share their
program's result. The [coverage follow-up](#compact-jit-coverage-before-04) requires a native
entry for all 260 JIT records, including both interpolation programs.
Entry counts alone cannot establish which calls ran natively. Separate
dispatch tests assert the selected call sites and typed evidence.

On an Apple M1 Max with rustc 1.100.0, the final incremental run used
the workspace test profile, default parallelism and SDK features
`stdlib,jit,cancellation`. The SDK suites took 0.60 s and 30.07 s after
1.41 s of builds. The formatter took 0.01 s after 0.05 s of builds.
These are local test durations, including source preparation.

Independent read-only review covered the source solver, portable checks
and test inventory. Follow-up confirmed repairs to inherited member bounds,
merged predicates, recursive substitution, ambiguity handling, implicit
helpers, async identity, open interface results and execution evidence.
A stripped adapter remains the only root of a captured receiver across GC
and publication. Its ordinary calls select current methods. Source and
stripped reload tests now use the same lowering profile. Existing fixed
library controls continue to reject changed instructions.

Local checks covered both proof seeds, 87 semantic and five analyzer cases,
portable proof failures, 18 compiler and 14 runtime interface and lowering
checks, seven generic reloads, two fixed library and eight native boundary
tests with cancellation, and 32 selected SDK checks without cancellation.
Three linked LLVM 22.1.8 checks passed in both modes using the separate
pinned LLD path. Fixture formatting, structure, Rust formatting, workspace
Clippy and diff checks passed. CI owns workspace tests and the remaining
platform and feature combinations. This checkpoint makes no performance
claim. P2c remains separate.

##### NA05-C P2b-V Compact verification

V6 covers the Compact boundary, publication and the original comparison
workloads. [P2b-S](#na05-resource-limits-and-large-programs) owns the
subsequent capacity migration and large project acceptance.

**V0 and V1 were reviewed.** The user authorized V2 through V6. Enforce the
[Compact verification boundary](architecture.md#compact-verification-boundary).
P2b-R established the source rules and regression controls. Retire its
parallel executable solver along with the older proof searches it extended.
Keep the [current file contract](spec/artifacts.md#current-executable-contract)
documented until each replacement lands. This phase changes what can be
loaded as independent bytecode. Preserve source legality and Host
authority. Apply the [revised update contract](spec/module-activation.md#compatible-declaration-changes)
at V4. See [implementation notes](#v2-through-v6-implementation) for current coverage.

**User review after V1.** Favor body fixes and compatible additions.
Preserve published concrete identities and their obligations for the
installation's lifetime. This avoids heap walks, caller liveness tracking
and state migration. Remove restrictions needing a parallel inventory of
unused source declarations. The [initial audit](#v1-specification-review)
predates this change. Include the revised F6 and B3 in V6 review.

[Java SE 25 class redefinition](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/Instrumentation.html#redefineClasses(java.lang.instrument.ClassDefinition...))
keeps active frames on the old code and existing static values in place.
Kagari also retains cold Futures, actor-local lazy recipes and explicit
application identities. The installation owns coverage across updates.
[Temporary scripts](architecture.md#temporary-scripts-on-an-actor) will
consume already published concrete game exports. They remain independent
publication units. Keep cross-installation linking, APIs and file format
extensions outside P2b-V.

**Why duplication arose.** Sema can reason about unknown types in a
partially checked body. The former portable catalog
was given open implementation headers and asked to reconstruct decisions
from them. The [source solver](../crates/kagari-sema/src/aggregates/refinements.rs)
and the former executable solver ran separate rounds for sibling equalities. The editor already
uses Sema. Sharing a second search algorithm with the loader would still
force every producer to supply its inputs.

For `C: Iterable<Iter = ArrayCursor<i32>>`, Sema establishes `C::Item = i32`.
The compiler selects the concrete cursor, operations and any dynamic
views. A consumer checks the actual receiver, representations, return
contract and callable slots. It has no reason to derive `C::Item` from
the original clause. A slot returning an incompatible payload must fail
even if every optional declaration and digest claims it returns an integer.

**Reference.** Java SE 25 specifies [bytecode verification](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.10)
and [method selection](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-5.html#jvms-5.4.6)
separately. Oracle's JVM leaves [generic Signature checks](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-4.html#jvms-4.7.9)
to consumers of that metadata. A [transformer](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/ClassFileTransformer.html)
can edit bytes before verification. The [JDK class-file API](https://docs.oracle.com/en/java/javase/25/docs/api/java.base/java/lang/classfile/ClassFile.StackMapsOption.html)
regenerates incompatible stack maps. Adopt that separation. Kagari has
concrete type applications, precise GC roots, installed Rust services and
retained callers across publication. Keep those checks at their consumers.
Neither Java erasure nor a general linear-time bound is assumed.

**Migration and required deletions.** Use the same reader for every
producer. Each step replaces its consumers and removes the superseded
path together. Do not add a trusted compiler bypass, a second loader,
a new certificate language or a fallback to source search.

1. **V0. Inventory actual consumers and freeze controls.** Trace
   `ProofCatalog`, `ProgramProofs`, `TraitDef`, `TraitContract`, bounds,
   source anchors and update records from compiler and MIR through wire,
   verification, installation, reflection and publication. Record the
   unsafe operation each rejection prevents, or the separate feature that
   needs it. Distinguish a syntax node, a language declaration, a wire
   encoding and an execution record by use. Mark data with no consumer
   for deletion at its owning step. Measure the baseline on this tree.
   Start with the [stripped rewrite helper](../crates/kagari/tests/compact_composition/stripped.rs)
   and [interface target control](../crates/kagari-compiler/src/bytecode/compact_emit/tests/interfaces.rs).
   Establish which edits currently require source or producer-only facts.
2. **V1. Specify Compact before changing code.** Maintain the
   [bytecode specification](spec/bytecode.md) and its linked chapters.
   Define concrete records, word forms, safety checks, file encoding,
   conformance vectors and edit rules. Require independent read-only review
   of V0 and V1. Resolve findings and stop before implementation.
3. **V2. Give Sema sole ownership of source proofs.** Keep the scoped
   solver, inference, negative diagnostics and editor queries. Route
   specialization and [retained requests](../crates/kagari-compiler/src/source/program/update_requests.rs)
   through the same checked decisions, including closed substitutions
   discovered later. Emit concrete call identities, type arguments used
   as keys, layouts, effects, interface slots, parent views and suppliers.
   Keep result and operand checks on actual MIR. Remove its
   former catalog builder, source
   replay through Exec and duplicated selection in MIR application,
   Native and update validation. Compiler-only records stay with the
   compiler. No new dependency on Sema in MIR core or the loader.
4. **V3. Replace executable search with concrete checks.** Migrate
   [catalog admission](../crates/kagari-bytecode/src/catalog.rs),
   [product verification](../crates/kagari-bytecode/src/verify/product.rs)
   and Exec call, layout, export and Native users. For each concrete
   application check the referenced owner, accessible supplier, slot
   order, receiver, arguments, result, effects and calling convention.
   Validate parent mappings against concrete views. Check Host capability,
   intrinsic and storage facts against independent installed definitions.
   Never authorize a privileged operation from a script label or matching
   bit width. Remove open family validation, method predicate comparison,
   blanket candidate search, source coherence and generic ancestry
   expansion here. Move malformed source-only cases to Sema. Preserve
   negative tests for malformed concrete operations and forged authority.
   Keep constructor, helper and async role checks only where the execution
   protocol depends on them. When an edited body loses eligibility for
   an intrinsic, use ordinary execution. An installed fixed provider
   retains its own independent [binding checks](../crates/kagari-runtime/src/code/fixed.rs).
5. **V4. Separate executable edits from publication.** Rebuild flow,
   roots, safepoints, dependencies and executable identity from final
   instructions. Remove source correspondence and prior call selections
   from [ordinary verification](../crates/kagari-bytecode/src/evidence.rs).
   Preserve every published named application and concrete dependency,
   even private ones, through the installation's cumulative requirements.
   Compare stable identities, actual layouts, dispatch, public paths,
   installed access and per-cell recipes. Replace the second
   Runtime catalog
   and Exec update proof search with indexed concrete coverage against
   the installation's own history. Remove separate comparisons of source
   predicates, implementation headers, unused declarations and private
   constants. Keep checks on concrete uses and exported constants.
   Keep source-only diagnostics at Sema and retain direct initializer
   commitments. Reject missing concrete coverage during preparation,
   without mutating the base. A fresh load needs no reload section.
   Retire `ProofCatalog`, `ProgramProofs` and their search modules after
   the last consumer moves. Keep necessary bounded record lookup at its
   actual owner.
6. **V5. Remove redundant payloads and make rewriting practical.** Delete
   unused generic templates, copied proof declarations, search inventories
   and compiler-only evidence from executable records and codecs. Keep
   bounded optional descriptive data for reflection and debugging, the
   [per-static recipes and additional demands](spec/bytecode/encoding.md#reload-contract)
   for reload and actual binding requirements for Host imports. Emit no
   declaration freeze table or auxiliary declaration links.
   Access checks always apply. Preserve framing, relocation, pool integrity
   and cache invalidation. The writer rebuilds dependent indices, branch
   offsets, origins where supplied and commitments after edits. Drop stale
   diagnostic attachments. Reuse the existing Compact reader and writer.
   Rebuild affected unpublished images, caches and AOT inputs together.
   Keep ISA and ABI identifiers. Leave the existing compiler-only
   [library units](spec/toolchain-tools.md#library-units) unchanged.
7. **V6. Enforce the boundary.** Run the controls below. Require a final
   independent read-only audit of the implementation. Ensure artifact-only
   builds remain independent of source crates. Add an automated dependency
   check for production edges from Exec, Bytecode and Runtime to the
   frontend, excluding development dependencies. Run the non-source
   producer and instrumentation controls in existing CI. A new source-only
   trait rule must require no loader change unless it introduces a concrete
   execution invariant. Review the diff for renamed
   searches, producer-only requirements, unverified JIT assumptions and
   remaining payloads without consumers. Report deletions, net lines and
   measured changes. Preserve this baseline for P2b-S.

**Acceptance cases**

- Construct a small valid program without Sema, source files or compilation
  history. Instrument a stripped package with a counter across a branch and
  a collecting call. Rewrite a call to an accessible, compatible helper.
  Verify, encode, reload and check changed results and exact effects in VM
  and actual JIT. Exercise a packaged application and existing LLVM path.
  Source and untouched stripped products still agree. Edited products use
  the edited behavior as their oracle.
- Exercise the same-signature `snapshot_raw` case in two forms. A direct
  call rewritten to the helper must work. An interface call must follow
  the slot declared by the final image. Changing a method's implementation
  consistently in a fresh image is legal even when the original producer
  chose a different body. Reject a dangling reference, an
  invalid receiver or ABI, forged Native identity, invalid parent row,
  uninitialized slot, bad branch or unsafe GC edge. Recompute digests in
  negative tests so failures reach their intended layer. Retain checks for
  async resume, cancellation, faults and Host reentry. Treat untrusted
  optimization hints as disposable unless independently established.
- Pair a valid fresh load with an incompatible update of the same bytes.
  Accept changed unused private declarations and additional nonconflicting
  rows. Keep failures for invalid source, changed published contracts and
  missing private applications distinct. Check atomic rejection, old
  closures and Futures, and ordinary calls to current methods. Exercise
  fixed installed providers independently. Keep the P2b-R invalid family
  and method predicates as source diagnostics. A safe concrete program
  with no family or predicate records must load. Giving it contradictory
  optional debug text must never grant access or alter execution.
- Use the [language inventory](testing.md#executable-language-inventory),
  focused owner checks and the repository engineering checks. Keep full
  workspace tests and platform matrices in CI. Compare the same Core,
  Full and reload inputs before and after, reporting wire bytes by section,
  decode, verification, initial linking and staging separately. Record the
  machine, toolchain, profile, features, parallelism and cache state. The
  [historical review](toolchain-and-frontend-architecture-review.md)
  measured whole stages and aggregate image data. It supplies no guaranteed
  saving from removing proof search.

**Generated checks in V6.** The
[quick and continuous runs](testing.md#generated-compact-checks) share a
bounded generator, source-independent scalar model and reload state model.
The word owner compares all 256 tag choices with chapter 6. The producer
owner checks rewritten branch displacements, decoded words, arithmetic
results and fault PCs in both engines. For example, seed 2 traps at word
46 in the package and 54 after inserting copies. An independent history
model checks static state and retained closures and Futures against current
helper selection after rejection and publication. The synchronous probe
witnesses JIT entry. Async execution has no per-operation native claim.

Local selection used an Apple M1 Max, aarch64 macOS, rustc 1.100.0,
the workspace test profile, default parallelism, warm dependencies and
`--no-default-features --features source,stdlib,jit-entry-counts`. Eight
fixed seeds took 0.16 s in the initial Rust test. With failure capture
enabled the driver measured 0.83 s for the sample, excluding Cargo build
and snapshot setup. Separate launches passed [8, 72) and [72, 136) with
one checkpoint. A temporary incorrect expected fault PC reproduced on
the copied build and reduced from ten branches to three. Both recipes
passed after restoring the oracle. The failed range stayed uncredited.

Focused producer, tag inventory, malformed word and driver controls
passed, along with structure, formatting, workspace and feature-specific
Clippy checks. Scope excludes arbitrary instruction graphs, broad reload
compatibility classes, LLVM and full platform matrices. Existing owner
tests, V6 measurements, independent final review and CI requirements
remain in force. The separate machine can run continuously without a
minimum duration or case count for acceptance. Save original failures
before reduction, replay on the current tree and turn confirmed defects
into focused regressions. Continue independent work while investigating.
A known contract failure still blocks acceptance of that contract.

###### V2 through V6 implementation

**2026-12-19. The migration landed at `f31bf05df`.** The reader and writer
were replaced together. No format probe, fallback or embedded declaration
stream. The independent chapter 14 file and its mutation controls are
acceptance inputs, including the previously observed invalid root failure.

1. Separate bundled Native signatures and storage definitions from the
   portable executable. The offline sealer writes only those trusted
   installation inputs into the existing selector map. Compiler and
   installer consume the same selected records, with independent image
   identity, owner, schema, selector, callback and binding checks. No
   application file can populate that inventory. Keep arbitrary Host
   registrations separate. This follows the installed authority rule in L3.
2. Close views, row references, layout definitions, body roles and exports
   in the compiler. Consume the same concrete program in both source and
   file admission, including B3 history, reflection and native projection.
3. Replace the payload and optional sections under F1–F7. Rebuild all
   installed images and mapped selectors, exercise direct production and
   rewriting, then rerun the local checks, controls and measurements.
   Require a new independent read-only review after acceptance.

**First pass.** The initial tree, workload and
measurement procedure are recorded [below](#v0-consumer-audit-and-controls).

- **V2.** Removed the MIR proof cache and retained-request catalog. The
  compiler [collects dependencies](../crates/kagari-compiler/src/source/program/dependencies.rs)
  from emitted uses and asks Sema to check late concrete applications,
  including layouts demanded by prior publications. Tightening a bound
  on a previously instantiated private function or type can therefore
  fail source preparation after its last source caller disappears.
- **V3.** The producer [closes MIR applications](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/definitions.rs).
  The [executable catalog](../crates/kagari-bytecode/src/catalog.rs)
  checks concrete scopes, definitions, targets, views and parent edges.
  For example, when two modules box an i32 as Hash, MIR may own two
  intrinsic wrappers. Compact emits one wrapper and one definition.
  Aliases refer directly to that definition. Changing a same-signature
  script or installed Native target is a valid edit. Publication must
  still preserve a previously assigned dispatch slot.
- **V4.** Derive the executable inventory, current targets and outgoing
  requirements from final instructions. Keep all published layouts,
  applications and dispatch slots, including views without instances.
  Compare direct static commitments, lexical children and reachable
  protocol helpers. Skip unused private declarations and source bounds.
  Installed providers retain independent checks. Require valid reload
  sections on both sides of an update, including the explicit empty case.
- **V5.** A single [reader and writer](../crates/kagari-bytecode/src/wire.rs)
  share the closed type table and record grammar. [Separate sections](../crates/kagari-bytecode/src/program/sections.rs)
  describe debug locations, reflection and publication commitments.
  The [trusted registrar](../crates/kagari-exec/src/declarations/executable/bundled.rs)
  supplies Native signatures and storage schemas separately. A compiler
  session may still need a source library unit. The loader never reads
  such a unit. [Logical edits](../crates/kagari-bytecode/src/edit.rs)
  relocate jumps, switches, poll locations and watches.
- **V6 controls.** The [producer](../crates/kagari/tests/compact_composition/producer.rs)
  builds a private entry and helpers without declarations or source.
  Package and application results change from 20 to 42. Script and
  vtable retargeting change 4041 to 4241 then 4242. A counter observes
  each attempted invocation including a fault under collection pressure.
  Check actual JIT entry separately from reading the counter. CI runs
  these controls and the production dependency check.

**First-pass review.** Repaired missing historical views, private
applications and layout requests, self versus ordinary parameter names,
sibling function identities, nested initializer helpers, missing versus
empty reload sections, duplicate demands, descriptive function labels,
new unmapped bodies in mapped programs and attachment invalidation by
publication metadata. Added assertions for both sibling branches across
three versions, the table index used by each rewritten Switch and JIT
entry during the collecting call itself.

**Integration in progress.** The [independent chapter 14 file](spec/bytecode/conformance.md)
now loads through the regular artifact reader. The initial invalid root
came from reading the former per-record dictionaries. The new loader
has no fallback. SDK producer and rewrite controls and the two directions
of retained map cursor handoff pass. A concrete dispatch still required
after the last MakeInterface disappeared must be rematerialized by
source lowering. A closure's capture prefix has no executable PC.
The producer now omits its location records. A member call enters
through the typed receiver adapter. Treating it as an untyped export
forced an Option wrapper and broke the existing 16-byte allocation
test. The original quota now passes.

**Second pass.** The active acceptance scope remains V3, V5 and V6.
The following observations use the actual format in chapters 1–14.

- T1 and L3 preserve closed Host arguments even in offline readers.
  Two Player applications formerly failed to decode or collapsed to
  one definition. Fields now name the whole application. A registrar
  with only the zero-argument type rejects either specialization at B2.
- M1 member lookup is global by receiver, name and method arguments.
  Reject competing module definitions before building Runtime's index.
  For example, toggling the receiver bit on a public Native echo method
  leaves the ABI unchanged. B2 checks the independent registration's
  receiver mode and method arity before publishing any callable handle.
- F7 charges expanded Blocks and all record lengths, including borrowed
  data. The six graph prefix bytes belong to framing. C1 capture banks
  and T1 type expansion have distinct limits. The focused reproductions
  failed at the inclusive block boundary and at 4,096 scalar captures
  plus one parameter. Both now pass. M2 checks distinct Switch choices
  once per table, including unused tables. V-EDGE resolves every use.
- Verification reports the rule, owning graph record and logical PC
  where known. Mutations of the hand-authored package exercise the
  corresponding errors after recomputing its digest.

**Final integration.** The chapter 14 file executes without the source
feature. Its rewritten return value changes from 42 to 43 in VM and
actual JIT. Both files omit the F6 reload section. The [SDK regression](../crates/kagari/tests/artifact_features.rs)
checks `MissingReloadContract` and runs the same entry again after rejection.
It shares the [independent input](../crates/kagari-bytecode/tests/support/chapter_14.rs)
with the wire and archive tests. A separate edit of a sparse F6 map previously invented
locations for capture words and unmapped moves, invalidating an unrelated
watch. Relocate only the mapped executable instructions and poll edges
that survive the edit.

**Offline scalar calls.** A public or private function with a scalar first
argument can also occupy a dispatch slot. Rejecting every such receiver
from the [offline schedule](../crates/kagari-codegen/src/compact/physical/call.rs)
sent `thrice(i32::MAX, 0)` through a Runtime callback before `checked`
could report overflow. For a root-free direct call without captures, the
offline caller and adapter now pass the first scalar at its declared width.
The JIT receiver convention and calls requiring Runtime remain unchanged.
The [LLVM private-call control](llvm-aot-design.md#la03-direct-scalar-calls-in-a-static-image)
passed with cancellation off and on, including the original trap and call
PCs. The producer checks the pinned LLVM 22.1.8 tools explicitly.
On the Homebrew host with a separate linker, run the following with
and without `--features kagari-codegen-llvm/cancellation` before `--`.

```sh
KAGARI_LLVM_BIN="$(brew --prefix llvm@22)/bin" \
KAGARI_LLD_LINK="$(brew --prefix lld@22)/bin/lld-link" \
cargo test --locked -p kagari-bench --example llvm_ir -- --ignored \
  admitted_scalar_restarts private_scalar_calls stripped_scalar_execution
```

The source-free SDK case and seven wire and archive checks passed locally.
The language inventory retained 283 contracts and 520 stripped routes.
The restart and stripped scalar controls passed in both cancellation modes.
Rooted calls and tuple replies covered the adjacent LLVM paths. Structure
checks passed with the locked dependencies cached for offline use. Full
workspace tests and platform matrices remain with CI.

The second Exec `Bindings` index and linked-only callers are gone.
MIR checks the surrounding type shape, selected operands, Native
application and dispatch contracts. Sema supplies the projected type.
For example, choosing `i32` for `T.Item` still leaves the `bool` in
`(T.Item, bool)` subject to exact checking.

The same separation applies to a child calling an inherited slot. Given
`Child<T>: Parent<T.Item>` and a selected output of `i32`, substituting
the parent again in MIR used to accept any output in that position.
The emitter also derived slot signatures from whichever implementation
it saw first. Instead, source lowering owns the immediate closed parents
and ordered signatures of each value view. MIR checks the actual receiver
path, arguments and result against those views. The writer consumes the
same signatures even when no object has been boxed. A dynamic call carries
only the view and slot. This applies the method-selection boundary above
while retaining Kagari's exact type arguments. The source-independent
reader still validates the entire concrete graph and every target.

**V6 review repairs.** Six failing witnesses reached the affected owners
before the fixes. These changes use the existing V2–V5 split and F4, F6,
M1, M4 and B3 contracts. The wire grammar and ISA identifiers are unchanged.

- [Source view closure](../crates/kagari-compiler/src/source/program/views.rs)
  requests aggregate layouts for slot parameters and results even without
  a projection. A `Holder<i32>` return can hide an `Item<i32>` field.
  Sema's closed application check also covers a retained `View<i32>`
  after the last closure using it disappears. A new bound must hold
  before source publication. The loader has no source predicate input.
- [MIR](../crates/kagari-mir/src/program/views.rs) checks each parent
  against the substituted declaration, preserving the shape around
  projections. For `Child<T>: Parent<T> + Parent<i32>` at `T = i32`,
  the emitter uses the first occurrence of each distinct closed parent
  in both the view and the table. The stripped upcast returns 42.
  Optimized-out constructions still require a selected table. The
  compiler omits the redundant Dispatch demand, and the reader continues
  to validate independently supplied demands.
- [F4](spec/bytecode/encoding.md#manifest-and-relocation) determines
  package access independently of an installed binding namespace.
  Source emission assigns realizations before verification. On decode
  `CompactModule.realization_of` retains the directory package only
  when it differs from the binding namespace. Repacking and publication
  preserve this distinction. A call to a package-visible sibling named
  `@1:q` now works in P0 and fails when the supplier belongs to package
  `q`. Changed fingerprints invalidated the bundled binding maps.
  Regenerating Core and then Std restored the provider pairs.
- The earlier whole-program reload allowance is retired. See
  [patch eligibility](spec/bytecode/patches.md#eligibility).
  [Cell compatibility](spec/module-activation.md#static-publication-compatibility)
  compares scope and grants by published identity. Changing a `char`
  cell to `u32` also changed the initializer and initially masked the
  storage error. Checking schema first restores `IncompatibleStatic`
  for source and decoded updates while preserving the actor's old value.

Local checks passed for 37 distinct tests across the repair and affected
reruns, including nine SDK integration cases. They sample closed slots,
inherited dispatch, retained source constraints, package and application
delivery, Host fingerprints, static state, optional evidence limits and
stripped execution. The eight quick seeds, bundled image consistency,
production dependencies, fixture formatting, structure, Rust formatting,
workspace Clippy and diff checks passed. The numbers
below describe the first pass only.

**Publication review and consumer migration closeout (2026-12-19).** The
interrupted publication-path review completed read-only against the
repaired tree. All eleven reviewed contracts — F6 capture budgets and
first-load discard, B3 fresh-first candidate checking, published
layouts, applications and dispatch slots, fresh load versus update of the
same bytes, static identity, schema-first ordering, recipes and grants,
installer-owned provider contracts, staging atomicity, retained bodies
with current inner-call selection, and source-free loading — hold with
witness tests at their owners. No behavioral defect was found. The
review deleted two never-constructed migration leftovers
(`LinkError::IncompatiblePublicContract` and
`LinkError::InterfaceSignature`), and its update-path gap for repair 4
gained a focused witness
([reassignment test](../crates/kagari-runtime/src/code/tests.rs)):
a successor moving a module's realization to another directory package
fails publication as `MissingModule`.

The consumer migration updated the following regression controls.

- A lost closed layout reports `RetainedDemand(MissingCoverage)` before
  layout comparison. Reordering same-size members still reports
  `IncompatibleAggregateLayout`.
- The [Host test](../crates/kagari-runtime/src/api/tests/host.rs) compiles
  the same field access with Hidden and Metadata. Both fingerprints match.
  The Hidden product binds the exact schema supplied by the Metadata
  installation and updates the Host payload. Public script struct lookup
  rejects Player as `NotStruct`. This checks binding and the script
  reflection boundary without claiming a Host metadata query API.
- The hand-built Future control uses all package deliveries. The Host
  carrier fixture keeps its provider in a child module for the single-file
  route. Four SDK artifact cases needed the disposable mixed fixture
  regenerated after the format and fingerprint changes.
- The buffer foundation count includes `to_array` from `5050b1528`.
  The standard capture uses the matching installation introduced in
  `5e6589fb3`.
- In [async diagnostics](../crates/kagari/src/engine/tests/async_diagnostics.rs),
  `observe` and `other` both await `task.await`. Checking the expression
  alone missed swapped observers and left an unused variable in Clippy.
  Resolve each factory's MakeFuture target in the decoded graph and
  compare the exact resume identities for failures, waits, cancellation
  and the queued event.
- The [provider control](../crates/kagari/src/engine/source_providers/compact.rs)
  keeps every other Core document fixed. Editing the task document
  fails its anchor comparison. Renaming it without editing its text
  fails the anchor lookup for that same owner. The editable snapshot
  separately rejects the substitution as a capture mismatch.
- Three [binding cases](../crates/kagari/src/engine/source_bindings/tests.rs)
  failed before selector checks because their shared fixture used a
  Native trait default and an open generic implementation. The
  [closed declaration rule](spec/standard-declarations.md) requires a
  concrete receiver. The fixture uses a Script default and distinct
  Native override and inherent methods on the same `Packet<i32>`.
  Signature, duplicate, missing and non-Native target checks now reach
  the intended layer.

A final independent read-only review then confirmed the V6 boundary: one
verification path for every producer, no producer trust, no source-proof
replay downstream, publication preserving concrete contracts with atomic
rejection, and validated consumer-owned optional sections. Three
record-keeping notes remain, none with a failing scenario: the
compiler-only publication-evidence records (`SourceRecord`, `BodyRecord`,
`InterfaceTableApplication`) still live in the shared `kagari-exec`
crate while only the compiler and MIR read them; Bytecode and Runtime
frontend edges are checked directly under all features but reach the
no-source graphs only through the SDK and compiler feature selections;
and no run of a fixed schedule covered cancellation arriving during
first-load evidence capture, which the budget arm excludes by matching
only `LimitExceeded` and re-polling the token.

**Local V6 acceptance.** The review follow-up changed tests and planning
only. Nine SDK tests with `stdlib` and the Runtime Host case passed.
The eight binding and async cases also passed with default SDK features.
Fixture formatting, structure, Rust formatting, workspace Clippy and
diff checks passed. Earlier owner, language inventory, generated producer,
image, dependency and LLVM results cover unchanged execution code.
Full workspace tests and platform matrices remain pending in CI.
[P2b-S](#na05-resource-limits-and-large-programs) retains the scale work
as a separate follow-up before H0.

**First-pass local controls.** Against the V0 working tree, Rust files under
`crates/` changed by +4,051 / −8,139 lines (net −4,088, rename-aware).
The owner selection covered Bytecode, Compiler, Exec, MIR and Runtime
(320 passed including the corrected mapped-async assertion rerun, one
ignored). SDK controls passed (22 integration, 8 retained-generic and
3 cancellation-disabled producer cases). The language inventory passed
283 contracts and 520 stripped routes. Two interpolation inputs still
use the interpreter on the JIT engine. LLVM 22.1.8 passed the three
explicit restart, private-call and stripped execution controls. The
artifact-only build, new execution dependency check, structure, formatting,
workspace Clippy and diff checks passed. The broader
`scripts/check_features.py --boundaries-only` now passes, including
the Sema production dependency check. Full workspace and platform
matrices remain CI-only.

**Post-change measurements.** Same V0 host, toolchain, profile, inputs,
cache state, feature set and five serial rounds. Both handles returned
42 before publication and 43 afterwards. Module, function and instruction
counts stayed constant. These are stage observations, not estimates of
the cost of any one change.

| Root | Framing and ID / packed manifest / packed local pool | Total bytes → successor | Raw graph bytes |
| --- | ---: | ---: | ---: |
| Core | 108 / 188 / 256 | 552 → 551 | 1,257 |
| Full | 108 / 30,462 / 6,380 | 36,950 → 36,956 | 621,968 |

| Median µs | Initial artifact read | Initial link | Successor read | Stage | Raw decode | Raw verify |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Core | 212 | 86 | 71 | 47 | 27 | 29 |
| Full | 30,444 | 7,132 | 28,907 | 18,650 | 5,078 | 18,508 |

**Final measurements on the repaired tree (2026-12-19).** After the six
repairs and the consumer migration closeout, the same host (Apple M1
Max, macOS 26.6.2 arm64, rustc 1.100.0 `0ef1bc386`), workspace dev O1,
default Cargo parallelism, warm cache, single-threaded SDK driver,
no JIT or cancellation and five serial rounds alternating Core then
Full with one fresh process per input reproduced the workload. Both
handles returned 42 before publication and 43 afterwards in all ten
rounds. Module, function and instruction counts stayed constant: Core
1 / 2 / 6 words, Full 23 / 155 / 3,809 words (15,236 instruction bytes,
matching the V0 baseline exactly). The full-closure artifact borrows
its Core, Alloc and Std records from the installed platform image, as
recorded below.

| Root | Framing and ID / packed manifest / packed local pool | Total bytes → successor | Raw graph bytes |
| --- | ---: | ---: | ---: |
| Core | 108 / 218 / 68 | 394 → 394 | 394 |
| Full | 108 / 28,641 / 13,182 | 41,931 → 41,945 | 41,931 |

| Median µs | Initial artifact read | Initial link | Successor read | Stage | Raw decode | Raw verify |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Core | 41 | 61 | 22 | 13 | 8 | 5 |
| Full | 3,168 | 1,212 | 3,129 | 1,450 | 922 | 1,311 |

Comparability limits. The V0 row comes from the pre-migration working
tree and the first-pass rows from the pre-repair tree, so no saving
follows from subtracting any of these columns; they are stage
observations on three different trees. The final raw-graph control
encodes the original linked graph through the public `wire::encode`,
which on this tree partitions borrowed records through the installed
catalog and therefore equals the artifact bytes; the first-pass
raw-graph column (1,257 / 621,968) used an input definition that no
longer reproduces through that API and no ratio is drawn from it. The
expanded (decompressed) manifest and pool content measure 214 / 76 bytes
for Core and 46,438 / 22,618 bytes for Full. Against the whole-phase
commit range (`646e93014` to `f31bf05df`, rename-aware), Rust files under
`crates/` changed by +22,510 / −36,788 (net −14,278). The closeout
including review corrections adds 218 lines and removes 115 in Rust files. The recorded first-pass V0-relative
statistic (+4,051 / −8,139, net −4,088) was taken against the mid-P2b-R
working tree, whose later tail landed inside this commit range, so the
two deltas describe different baselines and neither is a saving claim.

###### V0 consumer audit and controls

**2026-12-18.** Baseline `a71e084f4` plus the P2b-R working tree. Both
[source emission](../crates/kagari/src/engine/source/driver.rs) and
[delivery](../crates/kagari-bytecode/src/artifact.rs) enter
[one verifier](../crates/kagari-bytecode/src/verify.rs). The split lies
inside the proof inputs. Sema imports the declaration model from
`kagari-types` and also reads HIR syntax nodes. These serve distinct
purposes. The editor consumes Sema. A duplicate spelling of `TraitDef`
alone is insufficient reason to merge syntax with an executable record.

| Current path and consumer | Concrete risk or other owner | Decision and deletion point |
| --- | --- | --- |
| [Sema](../crates/kagari-sema/src/typeck/trait_solver.rs), [retained compiler requests](../crates/kagari-compiler/src/source/program/update_requests.rs), former MIR proof scopes | Only the source compiler needs to choose a candidate under a binder. Invalid MIR must still fail before emission. | V2 uses the checked source environment for late demands. Remove the compiler catalog builder, MIR scope cache and search in applications, native and updates. Keep operand, effect and control-flow checks. |
| [ModuleContract and InterfaceTable](../crates/kagari-exec/src/exec_types.rs), [declarations](../crates/kagari-bytecode/src/catalog/declarations.rs), former family solver | Open predicates and unused associated families are source diagnostics. A type used to access storage must resolve independently. | V3 remove expansion, normalization, overrides and impl search from admission. V5 remove duplicate trait definitions, references, templates, private proof-only types and generic inputs from executable records. Preserve nominal identity and applied keys. |
| [Storage](../crates/kagari-bytecode/src/catalog/storage.rs), [layouts](../crates/kagari-exec/src/layout/definition.rs), [product](../crates/kagari-bytecode/src/verify/product.rs), [strings](../crates/kagari-bytecode/src/catalog/strings.rs) | Wrong banks, tag, field or payload can yield an invalid root. Debug traversal must stay within a concrete payload. | V3 validate exact types, layout ownership and operations once. Delete bound proofs for unread types and the Debug candidate search. Source override selection ends in a call or explicit builtin. |
| [Interface tables](../crates/kagari-bytecode/src/catalog/interfaces.rs), [call contracts](../crates/kagari-exec/src/call_contracts/interface.rs), [construction](../crates/kagari-exec/src/call_contracts/construction/evidence.rs) | Wrong receiver, target mode or parent row can break dispatch. Symbol spelling and source origin alone have no authority. | V3 replace `InterfaceTableApplication`, `TypeNormalization`, construction proofs and method-origin walks with exact views and checked target references. Keep one definition for foreign aliases. |
| [Native imports](../crates/kagari-exec/src/native_import.rs), [Host calls](../crates/kagari-bytecode/src/catalog/host_calls.rs), [fixed libraries](../crates/kagari-runtime/src/code/fixed.rs) | An import cannot invent a capability, callback, private helper, layout or borrow. A substituted provider can invalidate a fast path. | V3 check closed callback and result adapters, owner, field access and installed provider schema. Replace generic requirements and source tokens as authority. Drop any optimization lacking independent evidence. V4 replaces fixed selection's dependency on authored body inventories with installed owner checks for relocated defaults, specialized and generated bodies and their resolved dependencies, including cycles. |
| [Exports](../crates/kagari-bytecode/src/catalog/exports.rs), [reflection](../crates/kagari-runtime/src/code/reflection.rs), [installed namespace](../crates/kagari-bytecode/src/patch/exports.rs) | Access, alias resolution and binding need actual exports. The current loader also retains otherwise unused declarations. | V3 look up exact exported instances. V4 compare public paths and published concrete identities without replaying source predicates. V5 remove executable copies of descriptive metadata. |
| [Evidence](../crates/kagari-bytecode/src/evidence.rs), [admission](../crates/kagari-exec/src/updates/admission.rs), [installed contracts](../crates/kagari-bytecode/src/patch/directory.rs) | Old callers need current targets. Existing cells need stable recipes. No installed history exists for an ordinary fresh load. | V4 replace `SourceRecord`, `BodyRecord`, original edges and second catalog with final-code facts plus reload-only commitments. Remove `ProgramProofs`, `ProofCatalog` and remaining demand searches. V5 drop corresponding codecs. The reader currently restores some canonical instructions from words, so deleting an in-memory field alone saves no proven wire bytes. |
| [Origins](../crates/kagari-bytecode/src/verify/origins.rs), [flow and roots](../crates/kagari-bytecode/src/verify/roots.rs), [delivery](../crates/kagari-bytecode/src/wire/archive.rs) | Fault PCs and live roots are necessary. Source spans are diagnostic. Pool references must bind the intended bytes. | V4 compute PCs and execution facts from final words. V5 make source maps independent and optional. Keep bounded framing, supplier checks and integrity. Never serialize machine addresses, liveness or backend choices. |

**Observed controls.** The [hand-built VM test](../crates/kagari-runtime/src/vm/tests.rs)
already executes direct calls without any text. Its [builder](../crates/kagari-runtime/src/code/tests.rs)
inserts declarations, synthetic origins, source and body rows and projects
evidence. Five evidence tests, two compiler tests (unused family and
same-signature interface substitution) and the VM bank/root case passed
locally. The interface control currently rejects redirecting a slot to
`snapshot_raw` by authored identity. Preserve dispatch and access checks
while adding the legal redirected-call control below. The six unused
family mutations move to source diagnostics or concrete operation tests.

On the stripped Core product below there was no text attachment, but
there were a manifest, two source rows and two body rows. Clearing the
body rows failed verification with `compact update evidence` and failed
`project_evidence` with `preserved compact body inventory`. Changing
`main`'s `LoadImmI` from 1 to 2 alone failed the former check. Rebuilding
evidence with the old rows allowed the VM to return 2. This isolates
producer bookkeeping from instruction safety. V6 must repeat the edit
without those rows or a source session.

**Measurement baseline.** Apple M1 Max, macOS 26.6.2 arm64, rustc 1.100.0
`0ef1bc386`, workspace dev O1, default Cargo parallelism, warm filesystem,
no JIT or cancellation. Build with `cargo build --locked --offline -p kagari --no-default-features --features source,stdlib`.
Use a single-threaded O1 SDK driver. Export once outside timing at
`memory:///main.kgr` with default options and Core or standard source
providers. The text is `PRE\npub fn probe() -> u64 { EXPR }\nfn main() -> i32 { probe(); 1 }\n`
where `\n` denotes LF. Core uses empty PRE and `42u64`. Full uses
`use std::math::gcd;` plus LF and the unchanged [Random fixture](../crates/kagari/tests/fixtures/sdk/random.kgr)
for PRE, and `count() + gcd(78i64,39i64)` for EXPR. Append ` + 1u64`
to EXPR in the successor. Use the same standard portable installation
for both loads. Five serial rounds alternated Core then Full, one fresh
process per input. Exclude file I/O, startup and engine construction.

| Root | Modules / functions | Instruction bytes | Framing and ID / packed manifest / packed local pool | Total bytes → successor | Raw graph bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 1 / 2 | 24 | 108 / 267 / 258 | 633 → 632 | 2,273 |
| Full | 23 / 155 | 15,236 | 108 / 39,096 / 6,384 | 45,588 → 45,792 | 939,274 |

| Median µs | Initial artifact read | Initial link | Successor read | Stage | Raw decode | Raw verify |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Core | 240 | 91 | 86 | 53 | 40 | 32 |
| Full | 38,746 | 8,839 | 37,460 | 20,576 | 8,047 | 23,482 |

Time `CompactArtifact::from_bytes` including delivery verification, then
`Engine::link` through `into_shared`. Bind and assert 42. Read the successor
separately, stage the verified result with `prepare_update_with`, publish
and assert 43 through the same handle. The last two columns are a separate
in-process control on `wire::encode` of the original linked graph. Time
`wire::decode` then `VerifiedCompactProgram::new`. These times cannot be
added to, or subtracted from, the packed read. Borrowed platform records
explain why instruction bytes may exceed the local pool. Compare V6 on the
same inputs. No estimate of isolated solver savings follows from these totals.

###### V1 specification review

**2026-12-18. V0 and V1 reviewed before implementation.**
The [14 chapters](spec/bytecode.md) describe the target. They keep the
existing ISA assignments and envelope identifiers. The ordered records,
relocation maps, block format and optional sections in the
[file chapter](spec/bytecode/encoding.md) are design choices for the
unpublished replacement payload. Their size and load time remain
unmeasured. Do not treat the V0 numbers as estimates for this layout.

Three independent read-only reviews covered wire encoding and editing,
instruction semantics, and execution and publication boundaries. The
revised rules and [counterexamples](spec/bytecode/conformance.md) cover
shared switch relocation, private and local static access, reserved
operations, clean loop windows, RangeFull and dedicated Native imports.
Installed platform bindings are checked after relocation. Offline tools
do not invoke providers. Publication preserves each initializer's own
children and direct bindings while retained ordinary closures keep their
old captures. The reviewers checked the corrections. The source spelling
of the explicit application entry is clarified in the delivery guide.

Checked the 105 primary assignments and Wide against the current word
grammar, including register lanes, mode restrictions and extension sizes.
Tags 25 and 26 remain unsupported. Twelve word fragments were decoded
with the existing codec. This checks word parsing only. Independently
parsed the 162-byte example, verified offsets, type maps and both pool
digests, including the edit from 42 to 43. These are specification
checks. Running this target file, exercising invalid and valid edits
through admission, and checking active native execution remain V2–V6
implementation work. No implementation change or target compatibility
claim is part of this review.

##### NA05-C Concrete iterator types through adapters

**Route B public protocol approved, 2026-12-17. P2b and W2 locally accepted, 2026-12-18.**
Preserve the concrete cursor until an explicit dynamic boundary. Keep
[MC01](compiler-mir-architecture-design.md)'s ordinary interface slots,
concrete instance collection and independent executable validation.
Do not restore `InterfaceViewRecord`, `InterfaceResultAdapter`, special
result witnesses or collection-specific vtable logic. The [current
iteration contract](spec/builtins.md#iteration-protocols) owns the
applied output and traversal rules. User approved the public changes below
(`Iterable::Iter`, removing `Iterable` from `List`/`Map`/`Set`, naming
the erased method `dyn_iter`, and moving `filter`/`take`/`skip`/`enumerate`
to `IteratorExt`). Use the [NA05 sequence](#na05-execution-order) and E
controls throughout.

**Implementation checkpoints (2026-12-18).**

1. Freeze the clean R4 worker at `05ab77d82` and measure surviving calls,
   allocations and concrete demand before changing Core. Keep the bounded
   [AWFY workflow](../benchmarks/suites/awfy/README.md#daily-workflow).
   Explicit producer comparisons allow different stripped bytes across
   revisions. Match all sources, cases, policies and oracles, verify
   the frozen producer against its own digest and use each worker's
   own products. Preserve byte identity by default.
2. Cut over both associated outputs, selection, checked generic applications,
   Core, Alloc, Std, custom providers, consumers and installed W2 together.
   Check a fully bound dynamic parent with a concrete result, a generic
   projected result and an explicitly erased cursor independently. A
   surviving direct call must work with expansion disabled. Exercise
   stripped installation, failure, escape, polling and retained callers.
3. Carry both source types through lazy adapters and the current position
   through reductions. Check short circuit, resumable sources, aliases,
   reentry, revision checks, async suspension and GC. Measure direct,
   dynamic and escaping cases and increasing chain depth. Keep the P0
   expansion cap and the compiler's generic limit. Use the surviving
   P0 controls, since separate summary substitution was retired.
4. Recheck VM and actual native work on rebuilt products, including
   W2 enabled and disabled, HashMap tuple returns and the bounded
   daily and paired screen. Review the complete diff independently.
   Leave VL3 elimination, new transports, backend changes and broad
   performance work in their scheduled phases.

The [Rust for-expression lowering](https://doc.rust-lang.org/reference/expressions/loop-expr.html#iterator-loops)
separates the one conversion from the repeated pull. The Rust 1.90
sources below also retain the input cursor inside each adapter.
Kagari owns the selection in Sema and substitutes the two applications
in ordinary method planning. Its shared cursor can be copied and resumed
through an alias. Unlike Rust's [method exclusions](https://doc.rust-lang.org/reference/items/traits.html#dyn-compatibility),
Kagari checks the entire interface, so adapters returning a type containing
`Self` belong on the static extension. The installed range proof needs
two executed roots once the conversion stops constructing a vtable.
Compare both bodies and their transitive dependencies against the existing
Core client. A replacement successor adding two must still yield 1 and 3
for `1..5`, including in a stripped product.

**R4 input, 2026-12-18.** The clean worker matched R4 B byte for byte.
`quick awfy --save p2b-r4-05ab77d82` took 80.42 s plus 0.31 s setup.
All 28 probes and oracles passed. Use the [R4 host and settings](#p0-r4-bounded-acceptance)
and a separate locked release `kagari-bench --features jit-dump` worker
for attribution. Compile once per input via `jit-calls compile SOURCE KBC`.
Use `jit-calls KBC run 1000 EXPECTED` with `KAGARI_JIT_METRICS=1`, optionally
`KAGARI_CALL_VM=1`, `KAGARI_JIT_NO_INLINE=1` or `KAGARI_NO_COUNTED_RANGES=1`.
Use the final invocation with ordinary entry selection. Count original
PCs independently via `drive_observed` on a checked main returning 1.
Original PCs can stand for replaced actions in W2. Count actual allocations
and physical calls separately.

Fill a Vec with 0 through 999 using a while loop. Sum via `for`, a
generic `C: Iterable<Item = i32>` loop or an explicitly erased cursor.
Each checked 499500 with 1,001 VM interface pulls and one conversion.
Repeat `.filter(|x| x >= 0).map(|x| x + 1)` before `.sum::<i32>()` and
check 499500 + 1000 times depth. Count non-generated Compact identities
with type arguments, all words including cold bodies and complete stripped
bytes. These are emitted instances, not a compiler limit estimate.

| Input | Instances | Words | KBC bytes | VM interface / closure calls | JIT interface helpers / objects |
| --- | ---: | ---: | ---: | ---: | ---: |
| Range 0 to n exclusive | 14 | 324 | 10279 | 1001 / 0 | 0 / 0 |
| Vec | 17 | 1994 | 22777 | 1001 / 0 | 0 / 16 |
| Generic Vec | 18 | 1998 | 23035 | 1001 / 0 | 0 / 16 |
| Array of n ones | 11 | 202 | 9658 | 1001 / 0 | 0 / 3 |
| Depth 1 | 41 | 2304 | 40978 | 3003 / 2000 | 2002 / 22 |
| Depth 8 | 41 | 2430 | 41782 | 17017 / 16000 | 16016 / 64 |

One observed blocker belongs to cutover. Exporting a Script
`HashMap<i32, Cell>` cursor as `Iterator<Item = (i32, Cell)>` failed
Compact validation with `origin file outside body module`. Direct pulls
and two Script object types succeeded. Keep independent origin validation.
The two-reference control uses an integer-backed key with Script Eq and
Hash. Formatting integer keys into strings introduced an interpreted
frame in the original JIT and cannot serve as a full-native control.
The baseline checks passed for the AWFY driver, structure, formatting,
workspace Clippy and diff. Full workspace and platform tests remain in CI.

**Cutover prerequisite closed.** A vtable demand from an inherited
default placed a shared primitive helper in the implementing module.
The first request came from Core. Its file cannot describe the
unanchored generated body in the other module. [Compact emission](../crates/kagari-compiler/src/bytecode/compact_emit/metadata.rs)
uses a synthetic origin for such helpers and bridge wrappers when the
document does not contain their placement. Keep same-document positions,
authored defaults, call sites and independent validation unchanged.
The [two-module default](../crates/kagari-compiler/tests/fixtures/source_package/default-origin-provider.kgr)
reproduced the failure with a scalar-to-Hash conversion. All 19 compiler
origin tests passed after the correction. The original erased map
control built and ran from KBC. Structure, format, workspace Clippy
and diff checks passed.

**Checkpoint 2, 2026-12-18.** The selected cursor now survives a generic
loop. In the [forwarding case](../crates/kagari/tests/fixtures/language/collection_interfaces/closed_iterable_view.kgr),
`Wrapper<C>` declares `Item = C::Item` and `Iter = C::Iter`. The old
header comparison saw a projection where the caller expected `i32`
and left the direct call result unresolved. Body checking and
[concrete demand](../crates/kagari-compiler/src/source/lower/instances/selection.rs)
use bounded application normalization. Projection assumptions include
the sibling equality. Nested impl search reuses the current proof budget
without restarting blanket discovery. Conflicting inherited cursor
equalities fail at the loop. The [stripped oracle](../crates/kagari/tests/compact_composition/language.rs)
checks two different conversions, one shared pull and repeated concrete
demand. Closing the parent over a concrete cursor changes only the
conversion to dynamic. Explicit Iterator erasure keeps the dynamic pull
and the existing identity conversion.

The [role check](../crates/kagari-types/src/language/iteration.rs)
requires both outputs, exact projection owners and item equality.
Linked MIR and Compact value validation use scoped executable proofs,
including for closed interfaces nested beside generic parameters.
Array and range views use ordinary traced receiver slots with exact
application evidence. Core and Alloc name the cursor with private
state. Std uses one conversion per concrete collection. Its six
applied collection interfaces delegate to `dyn_iter` and keep an ordinary
Iterator. The [Native test](../crates/kagari/tests/artifact_features/native_results.rs)
returns an installed opaque cursor without a result adapter and pulls
through a checked mutable receiver loan. Both typed and erased aliases
advance that same object. Foundation pairs were rebuilt without changing
schema or ABI identifiers. Rebuild pre-migration artifacts and caches.
The ordinary declaration compatibility rules prohibit an in-place
protocol change.

The [W2 integration](native-runtime-workloads-plan.md#w2-route-b-integration)
removed interface recognition. A zero-heap sweep caught unrelated
inherited defaults blocking method indexing. Matching considers only
corresponding candidates and still requires both executed roots and the
full dependency proof. The Std quota retry test also failed on clean
`05ab77d82`. The P0 frame completed a three-word result before failing
at the DTO boundary. The [two current controls](value-layout-design.md#layout-consistency-review-2026-12-17)
test that committed advance and a managed construction failure before
the advance. No rollback or extra allocation was introduced.

Local checks covered 16 executable and 18 semantic cases, four
compiler cases, 12 Std execution cases and five composition cases
including stripped language fixtures. The SDK image, staging, native
results with and without JIT, async example and runtime range cases
passed. A temporary all-eight-width zero-heap sweep supplemented the
retained cancellation and changed-library controls. The foundation
image check, fixture formatting, structure, workspace formatting,
workspace Clippy and diff checks passed. Full suites remain in CI.
The 14-case quick screen passed on VM and full native in 81.81 s
including setup. Nine cases had different stripped bytes. Historical
unpaired time ratios were 1.011 VM and 1.007 JIT. Reserve comparisons
for the paired acceptance run after adapter cutover.

**Checkpoint 3, 2026-12-18.** [Core](../library/core/core/iter.kgr)
stores the selected upstream cursor in all eight lazy adapters. The four
additional methods with Self in their results moved to IteratorExt. Each
Zip and Chain obtains the right cursor once. Their inputs keep independent
types. Map and Filter still own ordinary function values. A mapped
`VecIter` can make a direct pull while its callback is unknown. In
[the stripped control](../crates/kagari/tests/compact_composition/language.rs)
four concrete map instances call their corresponding pull. Repeated
custom demand shares one instance. The erased upstream calls its
Iterator slot. A callback remains a closure call on either route.

The private Script `Current<I>` gives FromIterator, Sum and Product the
same cursor on each conversion. [The restart control](../crates/kagari/tests/fixtures/language/conversion_traits/iterable-terminals-delegate-and-fold-allocated-values-in-source-order.kgr)
advances the original, then asks for two traversals. Dispatching
`I.iter()` here would start again. An Iterator-only source needs no
Iterable impl. The previous explicit interface handoff is gone. This
change does not attempt VL3 elimination of private objects.

Three ordinary contract problems appeared on surviving calls.

- A field such as `fn(I::Item) -> bool` cannot be compared literally
  to `fn(i32) -> bool` before linking. Local checks retain the rigid
  shape. [Linked checks](../crates/kagari-exec/src/layout/definition.rs)
  require exact equality in the applicable dependency scope for all
  owned and borrowed instances. MIR and Compact both reject a forged
  callback parameter even in an unread field. The selected implementation
  and destination of MakeInterface also normalize independently.
- Erasing a chain with identical cursor types turned an identity equality
  into six extra operations. Nested forwarding left a projected callback
  receiver unresolved. [Bound planning](../crates/kagari-compiler/src/source/lower/instances/operation_dependencies.rs)
  removes identity outputs before the closure, proves substituted
  applications and selects distinct normalized operations. [Executable
  validation](../crates/kagari-exec/src/call_contracts/witness.rs)
  derives them separately. If the input is itself an interface, its
  checked copy or parent view supplies its own slots when erasing the
  adapter. Other bound targets still require explicit selections.
- Erasing a Zip of two adapters serialized the same recursive selection
  twice in MIR update evidence. The opaque copy alone took 6,056 bytes
  against the 4,096 nested cap. [Canonical MIR](../crates/kagari-mir/src/program/updates/canonical.rs)
  now uses the typed requirement index and the two registers. The
  requirement still owns the full exact tree. No limit, wire version
  or Runtime ABI changed. Rebuild affected images and caches.

Local checks covered the 18 executable construction and interface
cases, MIR update evidence, projected layouts, generic demand, native
contracts, completion and navigation. A temporary filter override
reported E0228 at the trait member. The ten selected Std cases included
callback reentry and failure, captured state across GC and suspension,
revision faults and partial traversal across publication. Three
composition tests covered stripped language programs and actual
Cranelift execution. Separate source-free Bag package and application
runs checked the same alias position, conversion count and collection
results on both engines. SDK tests included a checked sum trapping
after the consumed item and its wrapping counterpart. The standard-only
artifact check, image comparison, fixture format, structure, workspace
formatting, workspace Clippy and diff checks passed. Full suites and
platform matrices remain in CI.

**Checkpoint 4, retained map pulls, 2026-12-18.** The
[pair handoff](value-layout-design.md#layout-consistency-review-2026-12-17)
exposed a projection defect. A generic pull erased `HashMapIter<K, Cell>`
to Iterator and a later edit restored direct pulls. Staging the original
stripped product by itself correctly lacked the additional table demands.
Relowering against the installation did request the applied tables and
both placements of the primitive Hash bridge. Compact emission could
only find the new bodies' constructions. It lost the tables and the
verifier correctly rejected the unselected generated bodies.

The [compiler](../crates/kagari-compiler/src/source/program/boxing_evidence.rs)
now records each remaining imported construction in the existing
publication selections, preserving the first demand after declaration
correspondence. This separates historical obligations from fixed body
identity as required by the [installation comparison](#fixed-infrastructure-across-updates).
Each [linked inventory](../crates/kagari-exec/src/updates/admission.rs)
independently checks the root and nested declared applications. Compact
requires the physical supplier, even if its importer no longer has a
MakeInterface. The existing catalog checks the types, bounds and methods.
The retained proof never authorizes a body or table by itself. The
complete witness stays under the original budgets and wire commitment.
Ordinary static dispatch still requests no boxed table.

Six executable update cases, seven MIR evidence cases, six compiler
cases and four SDK composition cases passed. They cover missing
root and bound tables, duplicate and non-construction claims, stripped
commitment and both update directions on VM and actual Cranelift.
The reverse edit uses the original artifact's lowering options.
Changing the optimization level also changed the fixed Core default
body and correctly failed installation comparison. Fixture and image
checks, structure, formatting, workspace Clippy and diff checks passed.
Full suites remain in CI.

**Checkpoint 5, cost review.** The first paired screen on `f366d158a`
against R4 took 495.77 s including setup and the retained controls.
The VM and JIT ratios were 0.998 and 1.000 with no trigger. Two
narrow controls exposed redundant work. With two independent List
implementations, 1,000 three-item comparisons published 3,016 frames
instead of 1,016. Each already-erased operand passed through a new
Iterable method before calling the dynamic slot. Use the declared
slot directly in Std operations taking those views. Preserve generic
calls and their actual selected implementations.

Eight filter/map pairs also grew stripped verification from about
27 to 58 ms. A stack sample found repeated shape walks under header
matching, including a full walk of the nested cursor for tables of
unrelated traits. [Rust 1.90](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_middle/src/ty/trait_def.rs#L118-L153)
enumerates implementations per trait and narrows non-blanket candidates
by receiver. Keep Kagari's scoped, budgeted scan. Reject unrelated
trait identities before recursive header matching. Validate all
tables at admission, including parameter counts, retain cancellation
and charge each entry. Every candidate of the requested trait still
needs full matching, bound and output checks, including blankets.
The same locked release reader with only the proof edit and the same
Std dependencies read each `f366d158a` product 13 times in memory per
process. In A/B then B/A order, the two depth-eight medians fell from
57.60 and 57.75 ms to 38.54 and 38.56 ms. Depth one fell from about
21.9 to 21.3 ms. Scope-local verification of the additional projected
fields and nested bounds still costs time. Loading the old product
under the changed Std correctly failed the dependency check.

The [Std comparison](../library/std/std/collections/comparison.kgr)
now publishes 1,016 frames with 2,000 dynamic calls. The two process
medians changed from 645 and 643 µs to 541 and 540 µs per thousand
comparisons on the R4 host, close to the original 543 and 543 µs.
The same change covers view formatting and sorted copies. Generic
traversal of an erased view retains one ordinary forwarding body per
opening. An unresolved nested dispatch needs a frame under the
[current expansion rules](../crates/kagari-codegen/src/compact/graph/inline.rs).
Do not encode a redirect for that type or bypass call selection.

The 19 executable proof cases include a table over the header limit
without any consuming query. Eight Std cases, the offline image client
and three stripped composition cases covered comparator order, debug
callbacks, sorting, alias changes, GC and retained cursors. Rebuilt
the three affected Std images and checked the result. Structure,
format, workspace Clippy and diff checks passed. CI covers full suites.

**Checkpoint 6, generic storage.** A source probe declared
`Open<C: Iterable>` with a field or variant containing `C::Iter`. Constructing
it inside a function taking `C: Iterable<Item = i32>` produced E0218
or E0204 for the same projected output. Even with identical bounds
the variant failed MIR preparation with InvalidPublicAbi.

Two distinct checks matter. A stronger sibling binding leaves the
[symbolic output](spec/traits.md#ordinary-associated-types) unchanged
for the same parameter, trait inputs and member. Keep the receiver and
member arguments exact, and retain the two sets of proof obligations.
If the caller also fixes Iter to RangeCursor, [use that equality](../crates/kagari-sema/src/typeck/body.rs)
when applying signatures, constructing aggregates, reading, writing
and binding their members. Comparing two symbolic projections alone
would still reject a concrete argument or return. A different receiver
does not acquire that equality.

The [local check](../crates/kagari-exec/src/layout/applications.rs)
compares each closed enum against its cold template without constructing
an executable layout by substitution. The open template may contain
a scoped projection. Linked [MIR](../crates/kagari-mir/src/program/applications.rs)
and [Compact](../crates/kagari-bytecode/src/catalog/storage.rs)
require the exact normalized payload just as for a struct field.
An unresolved projection cannot enter the frame. Keep the existing
declaration checks and the Host and Native schemas.

The [alias example](../crates/kagari/tests/fixtures/language/collection_interfaces/closed_iterable_view.kgr)
stores one cursor in two different aggregates, advances it through
each alias and checks exhaustion. The range control supplies a concrete
fallback to a generic function. A different parameter's Iter fails at
the return. Both verifiers independently reject a substituted, unread
payload in the [layout test](../crates/kagari-compiler/src/tests/verify.rs).
Targeted checks passed for Sema, executable and MIR declarations,
template binders, imported layouts, Runtime Native Option and range
rejection, and stripped VM and Cranelift execution. A separate package
declared both aggregates. Its client repeated the alias check with
Bag and array cursors on both engines after removing sources, with
separate KBC dependencies and with KAPP. Standard images, fixtures,
structure, formatting, workspace Clippy and diff checks passed. Full
suites and platform coverage remain in CI.

**Audit, layout applications.** An unused
[Delivery](../crates/kagari-compiler/tests/fixtures/projected-layout.kgr)
with the right i32 payload but a missing Marker passed MIR. A missing
Iter inside the unused second argument passed both verifiers. Proving
Family::Item covers neither obligation. Both linked inventories now
apply the [declaration bounds](../crates/kagari-exec/src/layout/definition.rs)
in the using scope and check every nested layout argument as a value
type. Keep static bounds separate. The strengthened negative control
checks the intended failures after local acceptance. Five compiler,
six executable, three MIR and three stripped composition cases passed,
as did fixture and image checks, structure, formatting, workspace
Clippy and diff checks. Workspace tests remain in CI.

**Audit, projected parents.** Given
`Source<C: Iterable>: Iterable<Item = C::Item, Iter = C::Iter>`,
a loop on `Source<Bag>` could reach MIR with an unbound opener.
An upcast failed with E0218 and passing the same value to a generic
consumer failed with E0225. Even the unused type `Source<[i32]>`
could fail linked validation. Its array argument names no declaration
in the module implementing the bound. An unrelated call to array
`iter` accidentally supplied the edge.

[Rust 1.90 vtable construction](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_trait_selection/src/traits/vtable.rs#L110-L126)
instantiates and normalizes supertrait references before testing
applied identity. Kagari uses that ordering in the
[bounded ancestry walk](../crates/kagari-types/src/ty/inheritance.rs).
Keep Kagari's checked table per view, existing stable slots and original
payload. Rust's prefix sharing and vptr layout do not apply. Signature
and instance demand use [bounded implementation search](../crates/kagari-sema/src/typeck/applications/dependencies.rs)
to retain the owners required by structural arguments, including
nested obligations. Cold declarations and slots request no body or
box. Declarations use the defining scope. Closed layouts and bodies
use the admitted compilation including private type arguments.

The compiler carries each selected parent in construction evidence,
including parents with no additional bounds. Compact emission no
longer reselects parents by raw table shape. MIR and Compact check
ancestor slots in the using module's proof scope. Compact keeps the
charged selections over shared records through operand validation and
then drops them. Public type exports charge the resolved bounds on
the same admission walk. Reflection reads the verified parent types
retained with the view. Reload and other suppliers must agree on
their order. A child in the [composition fixture](../crates/kagari/tests/fixtures/language/collection_interfaces/closed_iterable_view.kgr)
has one dynamic opener and the same concrete pull as the parent.
The [export test](../crates/kagari-compiler/src/tests/source_programs/type_exports.rs)
uses demand-loaded providers so an eager prelude cannot hide a
missing dependency. A separate package exported a projected view,
its array alias and a Bag cursor. Both engines observed three opens
for the child loop and two generic calls after source removal with
separate KBC dependencies and with KAPP. Local checks passed for
four Sema, 21 executable, two MIR, 17 compiler and one Compact
operand test, plus stripped reflection, Native result adaptation and
four composition cases including the authored language corpus.
The compiler cases exercise Compact admission of mutated products.
Fixture formatting, standard images and all four engineering checks
passed. The workspace and platform suites remain in CI.

**Audit, static refinements.** A generic constrained by both
`Iterable<Item = i32>` and a child supplying the same item and
a cursor could loop, yet `source.iter()` was ambiguous (E0112).
Use the [static parent identity](spec/traits.md#trait-inheritance-and-upcasting)
for projection paths, normal methods and operators. Header lookup
keeps the written concrete equalities while projected ones await
the implementation catalog. A qualifier must justify its own
bindings. Checked lookup normalizes the applications and combines
compatible refinements. Conflicting cursor types remain ambiguous
in either order. Dynamic parents must still be complete individually.

The stripped composition case reopens the same value in a default
method, a qualified projection and a loop. Both orders of a projected
diamond also ran through separate KBC on VM and JIT. Conflicting
cursors produced E0112 on the explicit call and E0304 on the loop.
The added explicit call accounts for the seventh diagnostic in the
negative fixture. Thirteen Sema cases, three composition cases including
the authored corpus, standard images, fixture formatting and four local
engineering checks passed. Exhaustive suites stay in CI.

**Audit, partial static bounds.** With
`C: Iterable<Iter = core::ops::RangeCursor<i32>>`, the output
checker tried to prove that the cursor produced an unconstrained
`C::Item` (E0208). The loop compared that symbol to `i32` (E0304).
The [ordinary associated type rules](spec/traits.md#ordinary-associated-types)
allow partial static bounds and require the sibling equality.
[Rust 1.90 IntoIterator](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/iter/traits/collect.rs#L283-L292)
provides the declaration pattern. Local rustc 1.100.0 rejected
`let item: Option<T::Item> = arg.into_iter().next();` with E0308
for both `T: IntoIterator<IntoIter = Range<i32>>` and
`T: IntoIterator<IntoIter = I>, I: Iterator<Item = i32>`.
Kagari's two checked loop calls require the direct equality to
be usable when either output is omitted.

[Static bound expansion](../crates/kagari-sema/src/aggregates/refinements.rs)
recognizes an exact declaring Self projection before substitution.
It projects the corresponding output using only the applied inputs.
Every written requirement must still hold under bounded search.
Parameters, local annotations, explicit arguments and returns use
the same body assumptions. Public signatures keep the declared
bounds. Dynamic values still require both outputs. Header resolution
still requires any equality added inside an explicit qualifier to
be written in the receiver's bounds. Use `C::Item` or
`<C as Iterable>::Item` for the implied sibling. No inference of an
impl parameter from its result or general inversion is involved.

The [conditional trait fixture](../crates/kagari-sema/tests/fixtures/typeck/traits/conditional-application.kgr)
uses a separate user trait with a positional input and a symbolic
output. The stripped composition case uses a generic cursor and
stores a concrete range cursor. Missing cursor evidence, conflicting
outputs and incomplete dynamic parents are rejected. Source-free
KBC and KAPP with a separate Bag package retained the three expected
opens on VM and JIT. Nineteen Sema and three composition cases
including the authored corpus passed, along with fixture formatting,
standard image comparison and all four engineering checks. The
workspace and platform matrices remain in CI.

**Independent follow-up.** The second read-only pass found two cases
where applied ancestors were still compared too early. Two paths
through `Source<A>` and `Source<B>` could supply the same cursor but
lose `Self::Iter` in a default, `C::Iter` in a local or a qualified
projection. A caller with `T: Source<[i32]>` could iterate yet fail to
forward T to a consumer expecting `Iterable<Item = i32>`. Header
resolution now defers projected conflicts. The [static proof scope](../crates/kagari-sema/src/aggregates/refinements.rs)
normalizes parents before combining them, both for lookup and generic
obligations. Different cursors still reject a projection in an unused
signature. When a sibling equality rewrites a symbolic output, carry
its declaration and where constraints on that exact subject in the
same scope. A different receiver cannot use those methods.

The [cold export](../crates/kagari-compiler/tests/fixtures/type_exports/projected-supertrait.kgr)
now uses `Rows<T>: Source<[T]>`. The outer declaration needs no
implementation itself, but its ancestor needs the array provider.
The demand walk records both applied constraints and projections in
the bounded ancestry, including a projection appearing only as a
positional input. The export needs neither a root body nor a table.
Separate KBC probes ran on both engines with expansion disabled.
Twenty-two Sema, two compiler and five composition cases passed,
including the authored corpus, changed step and retained map cursors.
After isolating static bound preparation, six of those Sema cases,
the export and the double projection case were rechecked. Fixture,
standard image and four engineering checks passed. Independent
read-only inspection of `931c2d327..c7f388bdc` confirmed the four
follow-up repairs. Exhaustive workspace and platform validation
remains with CI.

**Route B measurements, 2026-12-18.** Compare `05ab77d82` and
`c7f388bdc` with the R4 procedure above. Apple M1 Max arm64 (ten
logical cores, 32 GiB), macOS 26.6.2, Rust 1.100.0, Cranelift 0.137.1,
locked release, default Cargo parallelism, checked integers, warm file
cache, fresh processes and serial runs. Use the diagnostic worker only
for attribution. Separate source preparation, verification, JIT link
and execution. Of 27 controls, nine matched checkpoint 3 byte for
byte. Reuse their unexpanded, VM and original-PC observations. Rerun
all 18 affected by the Std edit. After review the final build matched
26 of the 27 products at `0590ab7f5`. The alternating List grew by nine
bytes. Rechecked the VM, both JIT expansion settings and original PCs.
Its instruction, helper and allocation counts were unchanged. R4 could
not export the erased scalar-key map.

| Input | Named generic bodies | Compact words | Stripped bytes | VM interface / closure calls | JIT interface helpers / objects |
| --- | ---: | ---: | ---: | ---: | ---: |
| Range | 5 | 171 | 8,284 | 0 / 0 | 0 / 0 |
| Vec | 7 | 1,688 | 20,491 | 0 / 0 | 0 / 14 |
| Generic Vec | 8 | 1,692 | 20,718 | 0 / 0 | 0 / 14 |
| Array | 2 | 86 | 8,111 | 0 / 0 | 0 / 1 |
| Standalone Iterator | 3 | 171 | 24,884 | 0 / 0 | 0 / 1 |
| Explicit Iterator over Vec | 13 | 1,779 | 21,660 | 1,001 / 0 | 0 / 16 |
| Alternating List | 45 | 2,470 | 28,300 | 5,012 / 0 | 1,002 / 3,011 |
| Depth 1 | 14 | 1,778 | 37,947 | 0 / 2,000 | 0 / 20 |
| Depth 2 | 18 | 1,851 | 38,662 | 0 / 4,000 | 0 / 24 |
| Depth 4 | 26 | 1,997 | 39,981 | 0 / 8,000 | 0 / 32 |
| Depth 8 | 42 | 2,289 | 42,635 | 0 / 16,000 | 0 / 48 |

**Surviving work.** With expansion disabled, inspect the same
`CheckedModule::lower` result via `render_mir` and stripped export.
Match the bytes, read the Compact targets, then use the [JIT dump](../benchmarks/README.md#inspect-jit-code)
and relocated arm64 BL targets resolved against the image's perf map.
The generic Vec sum has two MIR Script calls, a test and a payload.
Compact PCs 2 and 5 select the Vec opener and VecIter pull at 84 and
85. The 744-byte native loop body calls the corresponding framed and
leaf entries at +0xd4 and +0xfc. No interface conversion or dispatch.
There are 6,030 private transfers for the entire run, including Vec
construction, and one outer entry. Normal expansion leaves 2,013.
The plain integer hand loop has no calls or allocations.

The same check follows Sum → Map → Filter → VecIter through real
private calls. At eight pairs of stages, 16,016 interface helpers
and 17 conversions disappear. The inner loop still checks 17,017
variants and extracts 17,000 payloads. Struct reads move from 47,048
to 47,049. Staging the direct arguments also raises MoveToOutRef
from 8,108 to 25,125. Total original PC visits increase 5.4% from
315,557 to 332,557. With expansion off, 38,064 private transfers, one outer
entry and zero interface or closure helpers remain. The VM still calls
all 16,000 callbacks. Comparing 32, 1,000 and 2,000 items to plain
Vec on the VM and the unexpanded JIT adds a constant five objects
at depth one and 33 at depth eight. These are the current wrapper,
adapters and closures. The R4 increments were six and 48. At an
8,100-byte quota, depth eight visits 60 roots over two collections
against 32 before. The last live requested bytes remain 2,120.
The larger set of reference slots did not disappear with erasure.

Choose one of two capturing callbacks `x + bias` and `x - bias` by
the input sign, with bias equal to length modulo 31. At ±1,000 they
give 507,500 and 491,500. Compact executes 1,000 closure calls. The
Map body in native code calls VecIter directly and selects between
two checked leaf targets at the callback PC. This is a closed target
set. For a second control, index an array of 12 such closures by
length modulo 12 and add the index in the corresponding callback.
Lengths 1,000 and 1,001 return 511,500 and 514,514. The projected
Map at PC 13 now uses ClosureDispatch followed by a CLIF indirect
call. VecIter remains a direct leaf. The 8,034 private transfers,
one outer entry and zero closure helpers at 1,000 with expansion
off include an indirect callback per item.

Alternate Vec and a delegating List over [1, 2, 3] for 1,000 sums followed by
`list_content_equal`. Both versions check 6,000 and preserve all
5,012 interface calls on VM and 1,002 actual JIT helpers. A known
explicit Iterator on Vec needs a conversion and 1,001 logical pulls
but no JIT interface helper.

The [revision pair](../benchmarks/examples/runtime_storage/revisions.kgr)
retains 1,001 variant tests and 11,018 conditional branches for the
iterator over 1,000 elements. VM allocations fall from 16 to 15,
against 14 for growth alone. [vec_iter and vec_each](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
both return 4,500. The latter preserves 1,000 callbacks. Both drop
125 direct calls over 125 traversals. See [W2](native-runtime-workloads-plan.md#w2-route-b-integration)
for private and escaping loops and [the layout review](value-layout-design.md#layout-consistency-review-2026-12-17)
for managed pair results.

**Growth.** Depth counts one Filter and one Map. R4 emitted 41
generic bodies independent of depth. Its KBC grew from 40,978 to
41,782 bytes, verification from 26 to 27 ms and native text from
95,904 to 113,652 bytes. On the typed path, lower the same checked
module with smaller `max_generic_instances` and `max_type_depth`
values to find the minimum passing limits. One lower gives E0503 or
an implementation search depth error respectively. This measures the
compiler's actual aggregate debit and required depth for nested
projection and bound search. Counting named bodies alone undercounts
the first. The unchanged limits are 1,024 and 64.

| Depth | Minimum instances / depth | Source to KBC ms | Max RSS MiB | Verify / JIT link ms | Native bytes |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 76 / 7 | 251 | 76.8 | 22 / 47 | 69,956 |
| 2 | 86 / 11 | 258 | 77.1 | 23 / 51 | 75,652 |
| 4 | 106 / 19 | 266 | 77.6 | 26 / 58 | 88,636 |
| 8 | 146 / 35 | 303 | 79.5 | 40 / 74 | 120,700 |

These are single diagnostic process observations, including the SDK
in process RSS (`/usr/bin/time -l`). The compile clock starts after
SDK preparation. Ten separate one-stage functions over the same Vec
instead of one keep 14 named generic bodies and both minima 76 / 7.
KBC rises from 38,173 to 39,782 bytes. Ten different modules, each
implementing a distinct custom cursor over 0 to n with those two
stages, grow from 7 to 70 bodies, 257 to 2,182 words and 26,310 to
35,608 bytes. Branch on the sign of the input so nine modules can
stay cold, then check all ten. A warm-file offline CLI build without
incremental reuse takes 0.44 to 0.52 s, process peak 72.6 to 83.1
MiB. Verification and link rise from 13/12 to 24/86 ms and native
text from 14,260 to 138,404 bytes. The corresponding R4 ten-module
product had 24 generic bodies, 35,245 bytes and 107,736 bytes of
text. Distinct concrete applications have a real code-size cost.
Keep this input with the existing compiler scale review.

**Execution and tradeoffs.** Freeze the uninstrumented release
workers separately. Use the [ordinary call runner](../benchmarks/src/jit_calls.rs)
on each worker's checked product with the same expected result.
Calibrate to 20 ms, warm six batches and take the median of eleven.
Run A/B then B/A. Report median times in µs per whole invocation and
the median paired candidate / R4 time ratio. No compilation, load
or link time is included. These small controls isolate effects on
the same machine. They do not predict a suite-wide gain.

| Work per call | VM R4 → Route B | VM ratio | JIT R4 → Route B | JIT ratio |
| --- | ---: | ---: | ---: | ---: |
| Generic Vec sum | 289.10 → 270.75 | 0.937 | 12.12 → 10.56 | 0.871 |
| One Filter and Map | 517.44 → 452.63 | 0.875 | 315.50 → 17.63 | 0.056 |
| Eight Filter and Map pairs | 1,972.92 → 1,698.71 | 0.861 | 3,055.63 → 81.37 | 0.027 |
| Generic over alternating List views | 836.65 → 859.58 | 1.027 | 340.47 → 391.56 | 1.150 |

The last input opens a new cursor for each three-item sum. Removing
the Iterable parent means that calling the ordinary Iterable method
on a List value now enters a Script body and dispatches `dyn_iter`
inside it. The JIT publishes 2,009 frames instead of 1,009. Holding
the receivers, item count, oracle and helper count fixed but opening
through the dynamic slot directly gives 1,009 and 339 µs (R4 341).
Increasing length to 64 keeps the extra 1,000 publications with
generic opening and gives 564 µs (R4 508). The separate comparison
control takes 536 µs (R4 541). Retain the costs of the generic view
and deep proofs in the shared call and compiler reviews. Keep normal
dispatch and the existing expansion caps.

**Integrated comparison.** Run
`uv run python scripts/bench.py accept awfy --baseline p2b-r4-05ab77d82 --compare-producers`
using frozen R4 (`64bb801f6705`) and the clean `c7f388bdc`
worker (`e4874e5d0886`, SHA-256 prefixes). Rechecked both worker hashes
and every input and stripped digest. All 14 R4 cache hits matched the
frozen screen. All 14 newly built products matched the checkpoint 3
quick screen. Nine differed from R4. Use two live processes per case
and engine on each side with two warmups, five samples and reversed
order in round two. All 112 observations passed. Every JIT probe was
full native. The warmed retained / fresh loop ratios were 1.0677 and
1.0685 with cancellation off, 1.0469 and 1.0480 with cancellation on.

The screen took 499.08 s including setup (49.18 s) and the call,
cancellation and retained controls (59.20 s). The 14-case geometric
mean candidate / R4 ratios were 1.0158 VM (0.9952–1.0316) and 1.0022
JIT (0.9874–1.0389). List on VM and Storage on JIT had the largest
increases. Neither the paired nor the aggregate investigation rule
tripped. Twelve VM ratios were above one. The earlier paired screen
at `0590ab7f5` gave 1.0027 VM and 1.0016 JIT with matching candidate
KBC. These observations do not isolate the cause of small time shifts.
Keep earlier P0 gaps, the dynamic view cost, general pair transport
and code growth open
at their owners. Full workspace tests, platform matrices and the
later NA gates remain separate.

**Reason for the initial protocol change.** The former inherent [Vec method](../library/std/std/collections/sequence/vec.kgr)
returned `VecIter<T>`. A `for` over the same Vec obtained the interface
declared by [Core](../library/core/core/iter.kgr). Even an explicit
`values.iter().filter(p).map(f).sum()` lost the source type at each
adapter and again at the terminal conversion. Monomorphization then
sees the declared interface. Recovering an implementation requires a
separate proof at every erased edge. A declared conversion alone cannot
establish actual dispatch or allocation counts.

**Protocol sketch and binding rules**

```text
trait Iterator {
    type Item;
    fn next(self) -> Option<Self::Item>;
}

trait Iterable {
    type Item;
    type Iter: Iterator<Item = Self::Item>;
    fn iter(self) -> Self::Iter;
}
```

| Source or bound | Cursor at the use | Required behavior |
| --- | --- | --- |
| `Vec<T>`, array, bounded range, VecDeque, HashMap, HashSet | Concrete implementation output | Resolve both selected methods for the exact application. Keep legal direct calls when expansion fails. |
| `C: Iterable<Item = T>` | `C::Iter` until substitution | Prove the item equality from the declared bound. Normalize after choosing C. An implementation may itself choose an erased cursor. |
| `Iterable<Item = T>` as a value | Unknown output | Reject and identify missing `Iter`, including through parents. Suggest a generic bound or an explicitly bound view. |
| Fully bound `Iterable<Item = T, Iter = I>` | Exactly I | Admit only if the ordinary interface rules prove all outputs, bounds and parents. Dynamic `iter` can return a concrete I. Check `next` independently. |
| `Iterator<Item = T>` as a value | Same interface and position | Preserve explicit identity `Iterable`, one ordinary dynamic pull and no extra wrapping on reuse. |
| Dynamic List, Map, Set and mutable variants | Explicitly erased cursor | Keep ordinary `for`, lazy pulls and collection identity across upcasts to remaining parents. |

**Dynamic collections.** Under [whole-trait compatibility](spec/traits.md#interface-compatibility-rules),
[Std](../library/std/std/collections.kgr) retains Index and the
mutable-to-readonly parents. List, Map and Set no longer inherit an
incompletely bound Iterable. Each base interface has an ordinary
method `dyn_iter` returning
`Iterator<Item = T>` or `Iterator<Item = (K, V)>`. A concrete implementation
obtains its cursor once and converts it at this declared return boundary.
The distinct method name avoids competing with static `iter`.

Each applied collection interface value implements `Iterable`
explicitly, including mutable views. It delegates to that slot with
the applied Iterator itself as `Iter`. [Identity iteration](../crates/kagari-compiler/tests/fixtures/language_foundation/erased-iterator-identity.kgr)
preserves the existing cursor. No forwarding cursor is needed.
A blanket `Iterable for C: List<T>` would overlap concrete providers.
These rules grant no general interface self-conformance.

The approved public tradeoff is explicit. A generic `C: List<T>` needing
static traversal also requests `Iterable<Item = T>`. Code intentionally
using dynamic traversal may call `dyn_iter`. The old upcast to
partially bound Iterable disappears. Audit user subtraits, imports,
qualified calls, collection formatting and comparison, existing overrides
and public adapter type annotations, and update migration diagnostics
and the [collection contract](spec/collection-access.md) together at
cutover. No silent rewrite of an incomplete interface to an erased one.

**Coordinated cutover under C and W2**

1. Update the [language role validator](../crates/kagari-types/src/language/iteration.rs)
   and declaration checks for both outputs, exact projection ownership,
   the Iterator bound and equal items. Check malformed and missing
   bounds independently on external declarations. In [Sema](../crates/kagari-sema/src/typeck/body/iteration.rs)
   reuse `select_operator` and `ResolvedIteration`. Preserve the receiver
   from its checked expression, the selected Iterable application,
   cursor result or projection, Item and matching Iterator application.
   Reject missing or ambiguous evidence before lowering. Do not assume
   every cursor is an interface in [foundation checks](../crates/kagari-sema/src/analysis/external/foundation.rs).
2. Migrate the providers and consumers together. Keep array and range
   cursor types publicly nameable with private state. Audit their public
   bounds, including the private RangeStep dependency. Change the
   [range helper](../library/core/core/ops.kgr) as well as its callers.
   Include both bounded ranges, arrays, Std collections, [Alloc string
   cursors](../library/core/alloc/string.kgr), custom and Native providers,
   defaults, examples and fixtures. Cursor identity implementations
   return the same cursor. Keep standalone `Iterator` implementations
   legal without `Iterable`. Review visibility without exposing private
   construction, mutation or new range semantics. Update the owning
   builtins, traits and collection specifications with the approved
   protocol. Keep each buildable checkpoint consistent across providers,
   lowering, verifier and installed products.
3. Substitute and normalize `C::Iter` and its item during existing
   concrete demand collection. Deduplicate the two method applications,
   their dependencies, adapter bodies and retained demands by exact
   identity. Use [ordinary lowering](../crates/kagari-compiler/src/source/lower/stmt.rs)
   and [method selection](../crates/kagari-compiler/src/source/lower/expr/operators.rs).
   Evaluate the source once, call the selected `iter` once, then pull,
   match and bind. Preserve continue, break, return and cleanup edges.
   Direct calls still select current implementations. An erased input
   retains the ordinary checked interface route. No new opcode, KBC hint
   or backend trait search. Rebuild affected foundation products and
   invalidate stale caches. Reject incompatible live protocol changes.
4. Migrate [W2](native-runtime-workloads-plan.md#w2-remove-integer-iteration-overhead-at-the-source)
   in this same checkpoint. The [installed loop planner](../crates/kagari-bytecode/src/verify/iteration.rs)
   previously required `CallInterface` and a method slot for `next`.
   Derive the actual direct receiver, staged arguments, result and
   target from the new verified operands. Feed the existing lifetime,
   loop and [installation proofs](#fixed-infrastructure-across-updates).
   A direct call alone proves neither a unit step nor a stable body.
   Preserve a legal protocol loop on any failed proof. Retain interface
   recognition only for independently justified live dynamic cases.
   Never reinsert erasure to satisfy the old matcher. Recheck retained
   and new callers with the real installed methods and dependencies.

**Adapters and terminals after direct pulls.** Move `filter`, `take`,
`skip` and `enumerate` to the static `IteratorExt` alongside `map`,
`filter_map`, `zip` and `chain`. Results containing Self would break
dynamic compatibility on Iterator. Keep eligible non-generic reductions
and ordinary default dispatch there. Preserve access to extensions on
applied Iterator values. Validate method lookup and override diagnostics.

- Use `FilterIterator<I>`, `MapIterator<I, U>` and analogous shapes
  with `source: I` and `I: Iterator`. A Vec chain now retains
  `MapIterator<FilterIterator<VecIter<i32>>, i32>`. Store both cursor
  types independently in Zip and Chain, including `R::Iter` for the
  right input. Chain requires equal items. Acquire the right cursor
  exactly once at construction. Never pull either side during setup.
- Keep `fold` and the default `for_each` consuming the current cursor.
  For `collect`, `sum` and `product`, preserve existing generic
  FromIterator, Sum and Product inputs. First evaluate a private Core
  `Current<I>` implementing `Iterable` with `Iter = I`. Its `iter`
  returns the stored I unchanged on every request. Calling the user's
  own `I.iter()` could restart a partially consumed iterator or run a
  side effect. Test a cursor implementing only Iterator, one whose
  Iterable starts over and a destination requesting two traversals.
  Check generic visibility and reentry. Measure any temporary wrapper
  with expansion disabled and eliminate private instances under VL3.
  Keep the current explicit interface handoff as a measured control
  until the replacement preserves progress without a new allocation
  slope. Remove the redundant handoff at cutover.
- Keep function-typed callbacks first. A [callable bound](spec/traits.md#unified-callable-protocol)
  alone cannot distinguish two closures sharing a signature. Use existing
  exact-target and capture proofs independently of cursor selection.
  Created closures retain their selected bodies and environments. Inner
  ordinary calls still select current bodies. Unknown callbacks stay
  indirect without erasing the source. At the 256-unit expansion
  limit, a callback can stay indirect even when its cursor is concrete.
  The P0 contract rules out restoring specialized folds, per-cursor
  optimizers or a second closure ABI. Measure instance growth and KBC
  size under `max_generic_instances` and known compiler costs.
  New closure semantics require a separate product decision.

**Optimization order and evidence**

- Establish direct pulls before inlining. Recheck VL1/VL2 for surviving
  Option and tuple results including managed fallback. Under B/C and VL3
  simplify known matches, scalar-replace private cursors, captures and
  adapters, then inspect induction, invariant length and bounds checks.
  Fuse only when the same observable pulls and callbacks survive. A
  read-only view cannot exclude mutation through an alias. Preserve
  Vec revision checks on the next pull, even after the last item, unless
  effects exclude modification. VL4 sizes escaping objects afterwards.
  Reassess W2 and existing specializations against the general path.
  Remove redundant mechanisms only after matching safety and work.
- Preserve [shared progress](spec/builtins.md#iteration-protocols) across
  aliases, reentry and suspension. Check consumption before a callback
  trap, resumable sources after None, no pull for take(0), short-circuit
  without an extra pull, Zip's left-first consumption and Chain's permanent
  switch. Include custom effects, overflow, fault locations, cancellation,
  GC roots and cleanup. Retain W2's empty, reversed, inclusive maximum,
  reused range, ordered endpoint faults and changed-successor controls.
- **NA05-E.** Compare an equivalent hand loop, direct and generic Vec,
  array, Range, HashMap, alternating dynamic collection implementations,
  explicit Iterator, custom cursors and shallow and deep filter/map
  chains. Reuse [vec_iter and vec_each](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
  and [revision_iterator](../benchmarks/examples/runtime_storage/revisions.kgr)
  with its growth control. Include [Std comparison](../library/std/std/collections/comparison.kgr)
  across two collection implementations for dynamic traversal. Keep
  unchanged DeltaBlue for W2. The historical counted prototype and later installed W2
  results cannot establish Route B gains. Rebuild matched source for the
  protocol change. Compare configurations on identical stripped products
  within each revision. P0 retired the separate substitution pass.
  Toggle the surviving expansion control and W2 independently, including
  both off.
- Trace source → MIR → Compact → NativeSsa → backend IR → machine code.
  On statically resolved edges require no unnecessary interface creation,
  lookup or dispatch and no unrelated Runtime detour when inlining misses.
  Assert actual direct, interface, closure and Runtime counts separately.
  Keep an explicitly erased and escaping control beside the historical
  [u64 cursor](value-layout-design.md#vl4-full-width-fields-and-managed-returns-2026-12-17)
  with 10,003 interface crossings and 10,001 boxed returns. At 10,000,
  the [cursor fixture](../benchmarks/tests/fixtures/jit-history.kgr)
  yields 10,001 values through the inclusive maximum and observes None
  twice. Preserve the second observation and checksum 50,005,000.
  Attribute remaining boxes to their actual producer. Require no per-item wrapper
  growth on eligible private paths. Count pulls, field reads, checks,
  objects, rooted bytes and emitted instructions independently of timings.
- Measure generic instances, projection depth, compile and load time,
  peak memory, KBC and machine bytes at increasing chain depth and tenfold
  module and callback diversity. Include same-signature callbacks and
  cold implementations. No budget increases to mask repeated work.
  Check source and stripped VM, KBC dependencies, KAPP, actual Cranelift
  and affected LLVM paths under NA06. Use matched hand CLIF for surviving
  calls and optimized loops under NA07. Recheck suspended cursors under
  NA08 and integrated reload and scale under NA09. Apply the [scorecard](#scorecard)
  and [layout gates](value-layout-design.md#measurement-gates) unchanged.

**Reference and boundary.** Rust 1.90 [IntoIterator](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/iter/traits/collect.rs#L283-L292)
retains the associated cursor. Its [for_each](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/iter/traits/iterator.rs#L797-L806)
uses fold, and [Map](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/iter/adapters/map.rs#L117-L122)
and [Filter](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/iter/adapters/filter.rs#L141-L146)
compose callbacks into the upstream fold. Kagari uses shared mutable
objects, whole-trait compatibility and live replacement. Keep its
ordinary pull loop so callbacks, overrides, progress and traps retain
their specified order.

##### NA05-C JIT inline budget allocation

**Historical decision, 2026-12-17.** Adopt ranked selection and 256 growth units
per caller. Leave projection, 128 recovery and 128 recursion allowances,
32 variables and eight predictions independent. No persisted change.

A captured lambda passed as a local lost its target even before planning.
In stripped Compact the generated allocation at root definition 3 was
copied to 4 before the direct call at PC 18. The summary only indexed 3.
[Expansion](../crates/kagari-codegen/src/compact/graph/inline.rs) follows
exact SSA copies back to the constructor, keeping 4 as the live receiver.
The constructor slot may have been reused. The proof lasts for that
body and its selected dependencies. It does not follow opaque loads or
assume that a predicted arm is exact. An inline literal avoided the copy
but still exhibited the ordering cliff.

**Resource model.** [OpenJDK 21 C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/bytecodeInfo.cpp#L147-L180)
uses call-site frequency and separately checks
[graph size and recursion](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/bytecodeInfo.cpp#L340-L450).
[Go 1.27.3](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/internal/inline/inlheur/scoring.go)
scores sites with a static loop adjustment and argument properties.
Kagari eager compilation has no branch profile. Function heat cannot
resolve sites. Keep profitability private to
former Cranelift selection (now [shared](../crates/kagari-codegen/src/compact/graph/inline.rs)).

- Qualify each complete candidate once with the full cap, even after an
  earlier rejection. This replaces two traversal passes and diagnostic
  replay. Bound each search by charged operations, nesting and local limits.
  A guarded arm costs a test and retains the miss. A direct replacement
  credits the removed call. Nested bodies charge at least one. Never
  refund shrinkage. Partial paths spend the remainder. Existing target,
  dependency, poll, credit, trap and GC checks still decide legality.
- If multiple candidates compete, rank by (one entry plus resolved nested
  dispatches) divided by at least one unit of growth. Double the numerator
  on a CFG cycle, the smallest integer repeat estimate. Count neither
  independently expandable children nor possible allocation removal.
  Distinct copies pay independently. An arm's score assumes a hit.
  Tie by smaller growth, word PC and target. Skip non-fitting sites.
  The dump records cost, evidence, benefit, rank, outcome and final route.
- The ranked experiment used iterative SCCs to classify cyclic blocks
  on contended bodies. The current [shared SSA expander](../crates/kagari-codegen/src/compact/graph/inline.rs)
  replaced this planner. It no longer builds a separate repetition map.

**Single-machine policy experiment, 2026-12-17.** Compare the two passes
and ranked qualification with the same exact-copy proof and 128 units.
Then change only complete and partial region allowance to 64/128/256.
Keep projection, recovery and recursive lowering limits fixed. In advance
require unchanged semantics and surviving work off, no repeatable warm
regression over 5% on independent controls, and no increase over 10%
in median total JIT, text or peak RSS on those controls. Investigate
planning increases above both 20% and 50 µs. Use four fresh pairs with
balanced order for ranking and four rotated rounds for caps. Judge a
timing regression repeatable when at least three rounds agree beyond
the margin. Require gains beyond 5% on a distinct use before adopting
a policy. Prefer the smallest feasible cap within 3% of the fastest
on each representative workload. If no cap meets that condition, retain
128 and report the tradeoff. Report tied static loop placements separately,
including which input loses. Do not infer dynamic hotness from syntax.

**Work controls.** On stripped checked inputs use 50,003 iterations,
`b = n & 1` and a copied `f(v) = v + b`. Sum a two-add helper (ac)
or a forwarding helper calling `f(i)` (cc). A negative n exits the
loop via a competing callback with seven 15-add chunks and 15 further
adds before f. Growth is 1 versus 128. With exact copies alone either
source order left 50,003 private entries at 128. Ranked selection left
zero in both orders, also when swapping arithmetic and callback.
With regions and summaries off, ac retains 50,003 and cc 100,006
private entries, no Runtime calls. At 255/256/257 competing units
the small region still wins either order. Negative inputs execute
the cold body correctly, including a surviving entry at 256 and 257.

For h1/h2 choose one of two loops by the sign of n. Each forwards
through four 15-add chunks then f (65 units). Both run 50,003 iterations
on their respective input. At 128, changing the winner improves h1 but
penalizes h2. The called body still checks each add on ARM64 while
expansion exposes the masked operand. Both fit at 256. Eight chunks
per arm (129 units) reproduce the tie there. Reversing arms swaps zero
and 50,003 private entries with identical sums. Static evidence cannot
resolve this. Keep this sensitivity open for site profile or independent
range transport. Do not raise the cap to chase it.

**Measurement.** M1 Max arm64 macOS 26.6.2, Rust 1.100.0,
Cranelift 0.137.1, release with `jit-call-controls`, default build
parallelism and warm build caches. Serial fresh workers, no concurrent
builds, dumps, cancellation or entry instrumentation. Time preparation
and total backend compilation with `KAGARI_JIT_PLAN_TIMES`. Peak process
RSS from `/usr/bin/time -l`. Use [jit-calls](../benchmarks/README.md)
on identical KBC, six warm batches and eleven samples, or full AWFY
DeltaBlue and CD with three warm and seven measured batches. AWFY
text sums separate diagnostic machine images. No front-end, KBC,
loader or persistent layout changes. Load time was not isolated.

Divide/return and pdiv/pret repeat the cold division and Player controls.
Ordinary is the scalar sum at 10,000. Callback, collection and game
reuse the nine-target factory, Vec and reward controls. Terrain uses
[checked trilinear sampling](../benchmarks/tests/fixtures/jit-terrain.kgr).
Entries are medians across four rounds. Equal columns collapse.
First read old/ranked at 128 with ranked/old paired warm extrema.

| Case | Warm µs | Paired range | Plan µs | JIT ms | Text B | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| divide | 24.13/23.87 | 0.986–0.991 | 10.2/12.8 | 0.694/0.690 | 816 | 44.7/44.5 |
| return | 23.39 | 1.000–1.000 | 10.2/11.7 | 0.869/0.865 | 652 | 44.9/44.8 |
| pdiv | 23.76/23.80 | 1.000–1.026 | 10.1/11.6 | 0.675/0.689 | 824 | 44.5 |
| pret | 24.09/23.69 | 0.951–0.999 | 10.4/11.7 | 0.845/0.842 | 664 | 44.9/44.7 |
| ordinary | 3.23/3.25 | 1.002–1.026 | 159.9/161.1 | 59.758/58.804 | 117868 | 49.5/49.0 |
| callback | 103.02/102.97 | 0.999–1.000 | 26.0/28.5 | 5.654/5.729 | 9944 | 45.2/45.3 |
| collection | 223.08/223.07 | 0.999–1.001 | 106.9/106.2 | 36.673/36.564 | 77968 | 48.6 |
| game | 263.70/263.31 | 0.973–1.031 | 51.7/55.7 | 9.348/9.343 | 15324 | 46.5/46.3 |
| delta | 24982.40/24931.08 | 0.994–1.000 | 197.6/207.2 | 82.152/82.033 | 143664 | 60.9/60.5 |
| ac | 93.27/46.70 | 0.500–0.517 | 21.4/25.5 | 5.681/3.973 | 11428/9760 | 45.9/45.7 |
| cc | 132.09/51.36 | 0.383–0.403 | 22.6/25.9 | 6.314/4.078 | 12708/10020 | 46.1/45.7 |
| h1 | 1431.16/502.42 | 0.331–0.467 | 20.8/24.1 | 5.261 | 11440/11452 | 45.6/45.4 |
| h2 | 513.77/1288.47 | 2.453–2.519 | 19.1/24.1 | 5.262/5.250 | 11440/11452 | 45.6/45.3 |
| cd | 67595.71/67729.75 | 0.999–1.006 | 204.7/207.9 | 106.544/105.674 | 186952/186948 | 54.6/54.0 |
| terrain | 552.19/316.82 | 0.572–0.575 | 18.7/22.6 | 4.392/4.382 | 6144/6020 | 45.6/45.5 |

Then read ranked 64/128/256. Paired warm extrema are 64/128 and 256/128.

| Case | Warm µs | Paired range | Plan µs | JIT ms | Text B | Peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| divide | 23.79/23.82/23.81 | 0.970–1.002 / 0.966–1.005 | 12.0/11.6/11.5 | 0.689/0.690/0.687 | 816 | 44.5 |
| return | 23.41/23.40/23.40 | 0.999–1.001 / 1.000–1.000 | 11.8/11.6/11.6 | 0.871/0.869/0.856 | 652 | 44.9/44.8/44.8 |
| pdiv | 23.79/23.81/24.13 | 0.997–1.030 / 1.003–1.024 | 11.4/13.0/12.9 | 0.695/0.692/0.685 | 824 | 44.4/44.5/44.4 |
| pret | 23.74/23.70/23.67 | 1.000–1.028 / 0.996–1.000 | 11.6/11.6/11.8 | 0.834/0.829/0.836 | 664 | 44.8/44.7/44.7 |
| ordinary | 3.24 | 0.998–1.001 / 1.000–1.030 | 159.4/161.6/159.3 | 58.855/58.822/58.858 | 117868 | 49.1/49.0/48.9 |
| callback | 102.97/103.02/102.98 | 0.999–1.000 / 0.999–1.029 | 27.8/28.2/27.8 | 5.649/5.636/5.657 | 9944 | 45.1 |
| collection | 222.98/224.09/223.25 | 0.971–0.998 / 0.971–1.002 | 106.4/105.8/109.6 | 36.588/36.660/36.589 | 77968 | 48.6/48.4/48.6 |
| game | 263.50/263.39/263.44 | 0.970–1.029 / 0.971–1.028 | 56.5/56.2/55.2 | 9.362/9.405/9.334 | 15324 | 46.3 |
| delta | 25426.81/24987.29/24952.98 | 1.014–1.020 / 0.997–1.002 | 202.3/201.9/203.0 | 82.111/82.087/82.224 | 143304/143664/143664 | 60.4/60.4/60.7 |
| ac | 46.72/46.72/46.69 | 0.999–1.003 / 0.998–1.001 | 26.1/25.3/17.7 | 3.759/4.002/5.602 | 8528/9760/11292 | 45.5/45.8/45.9 |
| cc | 50.64/50.65/50.59 | 0.999–1.001 / 0.998–0.999 | 26.9/26.9/17.9 | 3.880/4.111/5.779 | 8788/10020/11532 | 45.6/45.7/45.8 |
| h1 | 1397.07/502.56/503.77 | 2.629–2.781 / 0.948–1.013 | 22.8/23.7/16.1 | 3.595/5.270/5.912 | 9864/11452/11448 | 44.9/45.5/45.7 |
| h2 | 1436.36/1274.39/517.32 | 1.114–1.145 / 0.401–0.412 | 22.8/24.2/15.5 | 3.597/5.286/5.724 | 9864/11452/11448 | 44.8/45.6/45.8 |
| cd | 68002.71/67358.17/67101.44 | 1.005–1.010 / 0.984–0.998 | 208.5/206.5/206.6 | 105.344/105.536/105.329 | 187988/186948/186392 | 53.9/53.8/53.9 |
| terrain | 346.69/316.87/244.57 | 1.093–1.095 / 0.763–0.775 | 23.2/22.6/14.1 | 4.160/4.393/4.493 | 5992/6020/5800 | 45.4/45.5/45.6 |

Terrain supplies independent evidence. Eight initializers cost 18
each and seven interpolations cost three each. Taking seven initializers
first left 350,021 loop calls plus one initializer. Ranked 64/128/256
leave six/three/zero initializer calls and no loop calls. Keeping all
masked heights visible allows four first-level subtractions without
overflow branches versus two at 128 and one at 64. This is an additional
benefit of exposing ranges, independent of dispatch elimination.
With both switches off the same checksum requires 350,029 private calls.
The [hand control](../benchmarks/examples/raw_cranelift/terrain.rs)
checks i32 arithmetic and returns failure status, without Runtime
materialization. After two reversed screens of three levels with and
without latch, four balanced pairs give 1.130× called (1.114–1.132,
speed) and 0.641× expanded (0.635–0.663, none with latch). The latter
keeps checked operations which Kagari proves safe.

Only 256 meets the 3% criterion across representatives. No independent
case exceeds the declared regression bounds. On ac/cc it also admits the
cold body, adding about 15% text and 40% JIT time over ranked 128, still
below the original costs. CD private entries change from 5,608,812 to
5,625,174 then 5,543,832 at old/ranked 128/256. Failed reservations rise
from 11,053 to 11,188 at 256, adding 135 outer entries at the two early
vector sites. All three still allocate 3,337,072 objects. Follow these
calls in W5. No other competing winners in the sampled JSON, Richards,
private Havlak, Storage and numeric sampling images at 128.

**Checks.** SDK normal, counted and cancellation selections cover
reordered sites, copied receivers, traps, reload, aliasing and committed
effects. The equal-cost [control](../crates/kagari/tests/fixtures/embedding/jit/competing-regions.kgr)
keeps both exits real and the loop expanded. Dense switch data stays
larger than the new cap. SCC, origin, 109 diagnostic dispatch cases,
raw called and inline failure checks, fixture formatting, structure,
Rust formatting, workspace and diagnostic Clippy and diff checks passed
after correcting two qualified paths. Full matrices remain CI-owned.

#### NA05-D Guarded VM inlining

**Retired by [P0-4](#na05-p0-mid-end-ssa-and-specialization-consolidation).**
Option A+ uses [ordinary handoff](../crates/kagari-runtime/src/vm/call.rs)
with one typed VM layout. Compare interpreter costs with the original
grouped and P0-2 controls. There is no separate VM expansion project.

#### NA05-E Workload and regression acceptance

Run the [automated stability checks](#na05-optimization-stability) for
each repair. The results below are diagnostic baselines. They do not
establish automated coverage.

**Checkpoint decision.** In the owning step record the input pair,
negative control, independent application, [first lost fact](#compact-and-ssa-reconstruction),
changed work, cost and disposition. Reject incorrect behavior or loss
of a required work invariant in CI regardless of timing. On dedicated
hardware investigate a repeatable slowdown above 5% on an unrelated
JIT route or a matched variant. This is an investigation threshold.
Keep stricter [scorecard](#scorecard), reload and layout gates. A
reproducible cliff blocks adoption until resolved. Treat a noisy or
single-round result as a screen. Revert a candidate that moves cost
into a different application and keep its counterexample here.

Use [three-way controls](../benchmarks/suites/awfy/go/README.md#comparison-protocol)
to select investigations. DeltaBlue exercises surviving callbacks and
iteration, Havlak tests wrapper and collection pressure, JSON tests
substring copies and calls, and Storage tests necessary allocations.
Check CD for partial escape and Towers for residual field and enum work.
Keep unchanged official inputs and an independent game tick. Reproduce
the rejected cold-division experiment below before changing global
optimization selection. Report checked and wrapping, fixed and live,
JIT and any available LLVM evidence separately. Never infer a regression
by comparing a quick round with a different warmup protocol.

**Integrated checked screen, 2026-12-17.** Run `uv run python scripts/bench.py run awfy --full --engines vm,jit,java-jit --overflow-checks on`
at `f22aeb48f` (only documentation dirty). Same M1 Max and Release
configuration as the baseline below, Zulu HotSpot 17.0.7 with `-Xss16m`,
default GC, no cancellation or tracing. Reuse the Cargo build. All 14
KBCs were cold, 1.57 s total precompilation with four workers. Exclude
setup, probe and preparation from warmed timing. Two rounds of fresh
single-threaded benchmark processes, rotated engine order, two warmups
and three samples per process, full inputs and original checks. All
14 eager JIT route probes were full-native. Report median of process
medians in ms and their range. JIT/Java uses unrounded times.

| Case | VM | JIT | HotSpot | JIT/Java |
| --- | ---: | ---: | ---: | ---: |
| sieve | 318.20 (316.09–320.31) | 34.26 (34.10–34.42) | 28.90 (28.86–28.93) | 1.186× |
| mandelbrot | 190.93 (188.98–192.88) | 38.85 (38.82–38.88) | 39.05 (38.70–39.40) | 0.995× |
| nbody | 356.51 (355.64–357.39) | 25.39 (25.31–25.46) | 15.33 (15.18–15.48) | 1.656× |
| queens | 518.60 (517.59–519.61) | 23.17 (22.98–23.36) | 11.47 (11.39–11.55) | 2.020× |
| permute | 633.69 (631.86–635.52) | 26.72 (26.58–26.86) | 17.67 (17.58–17.76) | 1.512× |
| list | 568.43 (567.54–569.32) | 26.28 (26.27–26.29) | 17.79 (17.76–17.82) | 1.477× |
| towers | 809.27 (801.22–817.33) | 30.02 (29.71–30.33) | 17.80 (17.77–17.82) | 1.687× |
| bounce | 520.58 (518.03–523.14) | 24.51 (23.99–25.03) | 11.24 (11.14–11.34) | 2.180× |
| storage | 760.80 (756.19–765.42) | 117.19 (115.05–119.33) | 77.40 (77.37–77.43) | 1.514× |
| json | 669.51 (668.41–670.61) | 119.03 (118.22–119.85) | 55.62 (55.24–56.01) | 2.140× |
| richards | 1434.80 (1429.22–1440.37) | 56.48 (56.20–56.75) | 74.17 (73.53–74.81) | 0.761× |
| deltablue | 428.72 (428.09–429.34) | 36.15 (35.85–36.46) | 18.63 (18.58–18.68) | 1.941× |
| cd | 1201.50 (1197.25–1205.74) | 69.09 (68.36–69.81) | 58.58 (56.06–61.10) | 1.179× |
| havlak | 1847.26 (1826.62–1867.91) | 139.66 (136.95–142.36) | 30.23 (29.35–31.11) | 4.620× |

Geometric means are 1.541× micro, 1.767× macro and 1.618× overall.
Only the macro group is inside the [NA07 limits](#scorecard) on this
screen. Havlak is the largest remaining relative gap, followed by Bounce,
JSON and Queens. VM/JIT is 13.96× overall. No claim about wrapping,
tiered startup, Windows, Linux, LLVM or final platform acceptance.

The earlier unpaired VM and JIT runs at `5b6a5236d` with pending array
work used the same workload digest (`3540ee5c7414` prefix), settings
and host. Overall ratios to that historical screen were 0.994 VM and
1.000 JIT. VM Towers fell 13.8%, Richards 8.3% and Storage 6.2%. VM
DeltaBlue rose 2.7% and JSON 8.4%. JIT Towers rose 4.1% and Havlak fell
6.0%. These differences select controls, without establishing attribution.

Run `bench.py count awfy --only towers,deltablue,json --overflow-checks on`
separately. Observation counts source operations even when the unobserved
VM substitutes a call or stays inside a segment.

- Towers still performs 14,762,400 enum constructions, 19,668,601
  direct calls and over 68 million outgoing moves in 277,611,013
  observed instructions. Its success path crosses blocks and still
  reconstructs the value. B's same-block rule cannot claim this gain.
- [DeltaBlue](../benchmarks/suites/awfy/macro/deltablue.kgr) traverses
  constraints and executes plans through `for_each`. Of 97,193,565
  instructions, 17,619,410 are field reads, 5,641,899 direct calls,
  2,929,467 native calls and 1,992,233 closure calls. Only 1,236,747
  construct an enum. Profile surviving collection calls and callback
  transfers before further expansion. Counts alone cannot assign time.
- JSON has 873,700 enum constructions, 11,380,707 string loads and
  10,736,400 string comparisons in 136,771,034 instructions. Repeat
  the original checked KBC with prebuilt Release drivers in forward
  and reverse order, a separate route check, one warmup and five timed
  samples. Median ms were 639.96 before the P0 repairs, 641.81 before
  A's enum changes, 663.41 after them and 664.98 after dynamic binding.
  All returned one with 6,895,004 interpreted entries observed. A second
  pass already showed a change with only the portable prototype
  (645.88 to 674.87), before adding ARM64 handlers.

**Enum attribution.** With the final Release libraries, keep the binary
and checked products fixed. In a local probe leave `MakeEnum` records
at their default dispatch during linking, then allow normal specialization.
Run off/on/on/off, one warmup and three full VM samples per process.
Medians of process medians in ms were as follows.

| Work | Default word | Linked enum | Ratio |
| --- | ---: | ---: | ---: |
| Towers | 946.30 | 799.91 | 0.845 |
| DeltaBlue | 441.66 | 439.62 | 0.995 |
| JSON | 674.61 | 672.86 | 0.997 |
| Sieve | 317.07 | 316.31 | 0.998 |

Keep linked execution. The observed JSON difference across builds did
not reproduce by changing the linked route. Forcing the portable
constructor out of line gave 0.998/0.994/1.024/0.981 on JSON, Towers,
DeltaBlue and Sieve with the same protocol across two binaries. Discard
that prototype and the link switch. The cross-build JSON cost and
earlier boxed control remain unexplained. Check dispatch layout and
string effects on stable hardware before changing enum eligibility.

**Collection integration.** At `92ef4a3c1` on the same Release setup,
run the `script_collections` example with `--only vec_reserved` or
`--only hashmap_full` in forward then reverse order. With 1,000 items,
three warmups and eleven samples, `vec_std` VM medians were 345.58
and 361.25 µs, JIT 5.25 and 5.58 µs. For `map_std` VM took 2123.00
and 2116.83 µs, JIT 233.71 and 236.21 µs. Separate checks returned
141985 and 47995. The micro worker rejects `--kagari-only` with JIT.
Run `kagari-bench --micro-ops --only=vec_iter,vec_each` with its default
engines. One process, 50,000 items, three warmups, eleven samples,
both checksums 225000. VM medians were 7708.63/10840.13 µs, JIT
56.17/60.38 µs. VM link took 5.99/4.99 ms, native preparation
59.40/55.64 ms. All four JIT probes had zero VM frames. These results
only check integration. Use paired runs to judge a cost change.

**Rejected loop-sensitive Cranelift selection, 2026-12-17.** On the E
machine and Release setup, compile checked standalone functions with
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

The [selector](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
rejected the entire function on any surviving integer division or
remainder. Temporarily suppressing that veto in the same binary took
29.04 → 24.36 µs but regressed `inc(i) % 97` from 31.81 to 44.43 µs.
The prototype kept the [reciprocal cost control](jit-v2-architecture-design.md#selective-cranelift-optimization)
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

Use [array_i32_rw](../benchmarks/suites/matched/micro_ops/data.kgr)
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
The next experiment belongs in the [JIT scorecard](#scorecard) work.
Separate exit ordering and range cleanup from e-graph rewriting and
measure loop-carried field dependencies, constant placement and cold
costs independently. Require all three workloads. Do not encode a
special case for HP or the immediate. Keep the original selector and
the known cold-edge sensitivity pending that evidence.

**Local validation.** The retained implementation passed the scoped
checks recorded at each step, structure, formatting, workspace Clippy
and diff checks. The discarded selector passed 13 lowering and four
SDK cases but failed its cost control. Rebuilt the Release worker after
removing the experiment. Full workspace tests and cross-platform
matrices remain with CI. Do not infer stage acceptance from this screen.

**Second review baseline, 2026-12-16.** The new tiered, MIR and closure
controls above used `777a453cf` on M1 Max arm64, macOS 26.6.2, rustc
1.100.0 and Cranelift 0.137.1. Release libraries, default Cargo parallelism,
source, jit and stdlib, checked stripped KBC, normal GC, cancellation off.
Time warm execution in fresh serial processes with balanced order. Exclude
source compilation, verification, linking and first call. Probe tier
selection separately from timing. For MIR and closures, use four processes
per variant, one warm batch and five batches of six entries. Take the
median of process medians. Vec JIT ranges were 56.56–58.81 and
6738.81–6869.47 µs. The standalone callback loops start at zero and
run 50,003 iterations. Tiered used two processes per order and five
batches of 20 calls after warmup. These diagnostics isolate sensitivity
to the inputs. They do not predict whole-application gains. LLVM execution
and other platforms were outside this review.

**Hash table hits.** Inserting 17 into [HashSet](../library/std/std/collections/hash/set.kgr)
1,000 times returns length one. Compact still constructs a replacement
`HashRow` and calls Buffer write on a hit. [HashMap lookup](../library/std/std/collections/hash.kgr)
also converts a bucket to a dense index and back to reload the row.
Measure probes, row reads, writes, allocations, GC and steady time.
Share one guarded search in the table. Distinguish insert-if-absent from
value replacement and let reads consume a hit directly. [OpenJDK 25](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/java.base/share/classes/java/util/HashMap.java#L626-L633)
reuses the matched node. Preserve the original key, value admission,
probe cleanup, revision rules and reentrant equality. Require no replacement
on a Set hit and no extra hash or equality call on a miss. Check collisions,
map replacement, reload and growth failure. See the hit measurements below.

**Hash decision 2026-12-16.** Distinguish member insertion and value
replacement inside the existing guarded search. A Set hit keeps the
original key and revision. A Map hit still re-admits the value. Let
lookup return the actual bucket. Only removal needs the dense index.
Keep the second row read for `get`. A separate generic result protocol
reduced reads from 2,000 to 1,000 but saved only about 10 µs per 1,000
hits versus a bucket-only prototype and slowed replacements by about
5% in the test profile. A row wrapper also risks boxing on narrow roots.
Keep probe and leave in one frame.

For a fresh table, insert 17 into a Set 1,000 times. In separate work
probes the VM went from 91,079 to 79,093 instructions, 1,998 to 999 row
reads and 1,000 to one row construction and write. Both perform 1,000
probe/leave pairs. With 64 calls on one actor, diagnostic allocation
counts fell from 64,384 to 448, charged bytes from 2,067,456 to 21,504
and collections from seven to zero. The two-insertion minimum fell from
368 to 336 bytes on this target. After inserting `17 → 9`, 1,000 gets
return 9000 with 91,159 → 82,161 VM instructions. Observe work and
heap counters separately in the optimized test profile.

Use the E Release runtime to link both checked products. With a fresh
actor per operation, four fresh processes per version in balanced order,
one warmup and five groups of 12, median µs per 1,000 operations follow.
All separate JIT route probes were fully native. The two products include
all controls and an async observation wrapper.

| Work | VM before / after | JIT before / after |
| --- | ---: | ---: |
| Duplicate Set | 395.87 / 321.93 | 43.15 / 38.93 |
| Map hit | 407.07 / 358.31 | 42.43 / 41.38 |
| Map miss, key 25 | 290.77 / 290.86 | 40.37 / 39.91 |
| Map replacement | 392.18 / 395.86 | 42.87 / 43.19 |
| Distinct Set, 0 to 999 | 866.44 / 865.07 | 78.94 / 78.88 |

The two VM hit ranges after the change were 320.86–322.84 and
357.95–358.57 µs. Replacement pays a branch. Serialized bytes changed
from 52,225 to 53,272, JIT text from 132,532 to 132,900. Verification
and decode took about 34 ms on either side, VM link 6.23/6.07 ms and
link including eager JIT 80.89/80.18 ms. The [collision control](../crates/kagari-stdlib/tests/fixtures/collections/hash-collision-order.kgr)
checks hash and equality counts, iteration and original key identity.
Ten table cases plus Host containment passed, including reentry, reload,
growth failure and source-free execution. Fixture formatting, structure,
formatting, workspace Clippy and diff checks passed.

**Bundled inputs.** The first full checked AWFY attempt stopped before
timing. `kagari-std::collections::hash` no longer matched its source
anchor after the table change. The Core-only generator check also
reported stale Compact output after MIR changes. Regenerate Core first,
then the six dependent group pairs using the [registration procedure](native-registration.md#regenerate-the-bundled-images).
The full generator check, staged SDK stripped Future consumer, Release
Sieve compilation, structure, formatting, workspace Clippy and diff
checks passed. All seven map changes are image digests only. No format
or ABI identifier changed. Discard incompatible cached inputs.

**String interpolation.** [StrConcatN](../crates/kagari-bytecode/src/word.rs)
fuses dispatch but [still constructs the temporary array](../crates/kagari-runtime/src/vm/strings.rs).
Measure fragment count, allocation, copied bytes and GC for short and long
inputs. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/runtime/string.go#L24-L56)
sizes and copies from a fragment slice. Kagari's current opcode promises
an initialized array local. Keep it under fixed KBC. If measurements
justify a different contract, record a coordinated compiler, verifier,
root map, VM and native design here before changing that promise. Cover
once-only Display order, observable array reads, allocation failure, GC
between phases, cancellation and [interpolation tests](../crates/kagari-runtime/src/vm/tests/interpolation.rs).
Close this review with a measured decision. No format change is implied.

**String decision 2026-12-16.** Retain the materialized array. Render
two or 17 copies of one ASCII String argument, separated by a single
colon, via checked Release interpolation. Pass a 3 or 1,024 byte literal
and sum the output lengths. Check `kg inspect` for 3 or 33 fragments.
With the test-profile diagnostic VM on the E machine, cancellation off,
a new actor per sample and normal collection, zero iterations allocate
nothing. One and 1,000 iterations allocate two objects per join. The
copy column counts output UTF-8 bytes from the checked lengths. It
excludes the separate array copy of 8-byte references. Display aliases
its immutable inputs.

| Fragments | Argument bytes | Copied output per join | Charged bytes per join | GC cycles in 1,000 |
| ---: | ---: | ---: | ---: | ---: |
| 3 | 3 | 7 | 48 | 0 |
| 3 | 1024 | 2049 | 2092 | 7 |
| 33 | 3 | 67 | 640 | 2 |
| 33 | 1024 | 17424 | 17944 | 71 |

The temporary matters most with many short parts. A future change needs
a distinct verified operation without a readable array result, retaining
staged roots across both phases and polls. Require matching compiler,
verifier, VM and native coverage before revisiting. Do not silently
elide the published local or its allocation failure in `StrConcatN`.

Six compiler tests cover evaluation order, failure and origins. The
cancellation configuration of the [VM test](../crates/kagari-runtime/src/vm/tests/interpolation.rs)
failed on a stale 4,095-byte expectation. Since `243a39447`, Display
checks cancellation on every size after the format limit. Exercise
short Display and the actual join independently. Both configurations
now pass, including exact locations, GC between allocations and cleanup.
No runtime change. Structure, formatting, workspace Clippy and diff checks
passed locally.

For every candidate select an independent workload and a counterexample
before tuning. Select operations by verified semantics and cost. Reject
rules keyed to benchmark names, source paths or constants and instruction
sequences unique to a workload. Keep diagnostic rewrites outside the scored
programs.

| Workload | Positive evidence and control |
| --- | --- |
| Game logic | Trace a player lookup and damage update through aliases, missing players and changed bindings. Use [ray sampling](../examples/numeric-sampling.kgr) for hit/miss paths with a boxed `f64` payload. |
| Collections and enums | Exercise [Vec and iterator operations](../benchmarks/suites/matched/micro_ops/abstraction.kgr), [enum and result chains](../benchmarks/suites/matched/micro_ops/data.kgr) and [HashMap lookup](../library/std/std/collections/hash.kgr). Check empty, populated and reentrant cases, including user-defined equality. |
| Runtime boundaries | Force collection, Host reentry and cancellation around a committed prefix. Verify original failure locations, root release and actor reuse across adoption and resume. |
| Regression screen | Diagnose Towers and DeltaBlue independently. Keep unrelated arithmetic and allocation controls. Review all 14 checked AWFY cases at integrated acceptance under the [scorecard](#scorecard). |

**Decision.** Require a measured reduction in the intended work and a
repeatable benefit outside the motivating benchmark. Record regressions,
variation and costs at unaffected sites. Investigate unexpected slowdowns
with a matched control. Narrow or remove a path if gains stay isolated
or recovery and maintenance costs outweigh them. Record adopted, revised
or rejected status with the evidence under the owning step. Keep full
backend and platform matrices in CI.

Hold KBC format fixed. Compare before/after MIR, Compact,
prepared VM operations and generated code on source and stripped inputs.
With JIT disabled, demonstrate fewer executed field reads in B's loop
and across C's call. Measure changes in dispatches, calls, checks, allocations
and charged bytes where relevant. Count actual fast-path work separately
when observation disables substitution.
Time unobserved VM execution and report short-loop and collection regressions
alongside steady-state gains. Separate build, bytes, verification, VM link,
peak memory and JIT preparation. Keep [input experiments](#compact-and-ssa-reconstruction)
separate. Native timings alone cannot close this work.

##### NA05-E string costs

Capture the baseline at P0-1 / P0-5 exit and investigate surviving work at P2d.
The [historical Windows comparison](native-runtime-workloads-plan.md#three-way-windows-controls)
measured checked JSON at 6.55× Go and 2.61× Java. It does not isolate
the parser, calls, storage or GC. Keep the scored [RAP parser](../benchmarks/suites/awfy/macro/json.kgr)
and input unchanged. Use a separate game message parser or token scan
to check generality.

- Trace a one-character read, a captured number and an escaped string
  from source to machine code. Count surviving calls, boundary checks,
  equality operations, copied bytes, wrapper objects, allocations and
  collections. Distinguish [JIT literal hits](../crates/kagari-runtime/src/vm/jit.rs)
  from [shared short strings and materialization](../crates/kagari-runtime/src/native/bundled/string/text.rs).
  A slice operation alone does not establish a copy.
- Compare inlining on and off, repeated and distinct tokens, ASCII and
  multibyte input. Include an invalid UTF-8 boundary and an escaping
  short token held across collection after dropping a large input.
  Preserve exact string contents, bounds errors, original PCs and
  completed effects. Measure retained bytes as well as temporary work.
- Separate native call overhead from allocation and copying before
  choosing an optimization. Compare a borrowed or shared representation
  only if copies dominate and lifetime, retention and cleanup are proven.
  Keep the existing interpolation decision separate from slicing.

### Evidence at each checkpoint

For the changed path, retain a small positive and counterexample at the
semantic owner, reusing existing coverage. Verify behavior independently,
then trace actual execution through the public SDK or deployed host.
A generated function, a native wrapper or an entry count alone cannot
show that the original hot operation ran as intended. Correlate the final
call site and machine code with a separate transfer probe. Include an
separate untimed run with normal private dispatch alongside any forced public-entry probe.

| Workload | What must be demonstrated |
| --- | --- |
| Scalar and recursive calls | Actual surviving calls and argument locations. Repeat 26/27 arguments across the 32-word stage and both placements of 128/129 sites. Keep unrelated calls native with expansion disabled. |
| Fields, loops and abstractions | Stable `val` chains, aliased `var` writes, equal and unequal extents, zero trips, late array replacement and checked failure after a committed prefix. Compare concrete, generic, closure, interface and collection forms against equivalent direct work. |
| Allocation and roots | Compare nonescaping and escaping objects, mixed size classes, tight quotas, rollover, rollback and reused holes. Force GC during argument evaluation, nested calls, Host reentry and return. Verify subsequent actor reuse. |
| Host and reload | Separate unused registration, active loans, past use, revoked handles and actual Host callbacks. Run retained and fresh closures, interfaces, queued calls and resumed tasks after repeated updates. Check code release after the last owner drops. |
| Native async execution | Distinguish ready, cold, parked and resumed work. Trace the async body itself and each executed resume target on stripped JIT input. Report mixed routes separately. |

### Scorecard

Use [paired workers](../benchmarks/README.md#jit-isolation-controls) and
[official workloads](../benchmarks/suites/awfy/README.md#official-size-comparison).
Record commit, machine, toolchain, features, overflow policy, GC, cancellation,
parallelism, cache state, inputs, warmup, process order, medians and variation.
Use independent processes, alternate engine order and time unobserved runs.
Separate source compilation, verification, native preparation, linking,
adoption, first call and warm execution. Preserve official inputs and oracles.
Report checked and wrapping separately. Never substitute a wrapping result
for a checked target or exclude a slow case after seeing the results.

**AWFY equivalence.** Freeze the suite revision, algorithms, object model,
inputs and oracles for each comparison. Keep ordinary shared structs in the
scored programs, including CD's vectors. Measure any future value structs,
manual scalarization, pooling or rewritten loops in separate controls only.
Compiler transformations must preserve observable behavior. A workload
revision requires a fresh matched baseline. No language extension relaxes
the NA07 or NA09 targets.

**JIT finish line.** Use Kagari elapsed time divided by reference elapsed
time. For AWFY compute the ratio of the two engines' median process medians
for each case, then the geometric mean over the specified cases. Publish
all individual ratios and ranges. Calculate each platform independently.
The measured hand-CLIF reference estimates avoidable overhead on matched
work. Use the [strongest measured legal control](../benchmarks/README.md#jit-isolation-controls)
per kernel, fixed before scoring the candidate. Report code generation
settings and call survival on both sides. A hand-written implementation
cannot establish an absolute theoretical ceiling.

| Comparison | Required result |
| --- | --- |
| Production JIT vs equivalent hand-written Cranelift | Geometric mean ≤1.10×. Compute ≤1.05×, branches and proven fields ≤1.10×, arrays ≤1.15×, surviving calls ≤1.25× and recursion ≤1.30×. Match widths, work, checks and call shape. List unmatched managed costs separately. |
| Full checked AWFY vs warmed HotSpot | NA07 micro / macro / overall ≤1.30× / 1.80× / 1.50×. Track ≤1.30× overall on the way to **NA09 ≤1.20× overall across all 14 cases**. Retain the group bounds. Parity remains the ambition. |
| Stability | Keep unrelated hot routes stable across 16, 32 and 128 boundaries with cold and rare arms. Unused Host registration ≤1.10× its matched control. Apply the separate [reload budgets](#hot-reload-acceptance). Investigate repeatable interpreter increases above 3% overall or 5% individually. |
| Go controls | Run the [14-case Go controls](../benchmarks/suites/awfy/go/README.md#comparison-protocol) and document representation and arithmetic differences. Keep the [historical nine-case comparison](jit-v2-architecture-design.md#go-controls-at-the-nine-official-micro-sizes) separate. Score [LLVM performance](llvm-aot-design.md#performance-objectives) independently under LA. |

Score the ordinary release JIT with normal collection and supported
reload semantics, using the declared script overflow policy. Record any
required-entry or diagnostic configuration separately. Keep fixed-image
optimizations and the hot-reload path distinguishable. A benchmark-only
backend, a disabled safety check or an interpreted script body disqualifies
a native result. Retain failed and unsupported rows as open evidence.

### Hot reload acceptance

These targets replace the earlier 1.10× current-code reload screen in
this migration. NA00 freezes the matched workloads and sampling protocol.
NA07 must meet the synchronous JIT rows. NA09 includes native JIT
resumes. [LA performance objectives](llvm-aot-design.md#performance-objectives)
own the separate LLVM comparisons. Measure warm elapsed time per workload
and platform. Use the median of
paired process ratios and report ranges. Keep the AWFY scoring rule above.

| Warm work, numerator / denominator | Maximum ratio |
| --- | ---: |
| JIT pure computation with subscription / fixed installation | 1.03× |
| JIT ordinary business tick with subscription / fixed installation | 1.05× |
| Unchanged hot code after an unrelated compatible update / before | 1.05× |
| Current code after repeated updates / one update to the same final version | 1.05× |
| Current code with many old computations live / equivalent fresh state | 1.05× |
| Warm retained JIT handler / equivalent fresh handler | 1.20× |

Match inputs, executed work, results, safety policy,
Scratch strategy, actor count and live state size. Update an unrelated
body for the unchanged control. For the retained comparison keep the
handler's work identical while replacing its ordinary callee. Check the
different final additions separately to verify body selection.
Also report actual public entry costs in ns with production storage.
Keep mismatched controls visible and resolve them before acceptance.

Measure cold and first-use costs even if warmed specialization meets its
target. Count native entries, surviving calls and Runtime transfers in
a separate run that preserves the measured dispatch choices. Inspect
generated calls when observation changes them. A pure native loop that
returns to Runtime for every retained call fails even if both ends are
compiled. For cold paths and retained calls report ns per
surviving call and whole-handler latency against the same work. The
JIT target applies even if the general route needs no specialization.

### Sustained server run

1. Drive multiple actors through combat, entity updates, Buff and event
   handlers, Rust Host access, configuration reads and short-lived objects.
   Retain v1 closures, queued work, cold Futures and parked tasks.
2. Change damage in v2, then AI and skill logic in v3. Let one actor finish
   an admitted tick while another adopts. Run old and fresh handlers and
   resume v1 work under v3. Assert exact outputs, current inner calls and
   once-only effects. Repeat updates at a fixed live workload and compare
   with a matched run without publication.
3. Release owners in stages, collect and verify retirement of roots,
   type environments and specialized code after the last real dependency
   ends. Account for any remaining layout or provider leases. LA repeats
   this control with library retirement for Reloadable AOT.

Record workload sizes, duration, sample counts and update cadence. Split
preparation, publication, per-actor adoption and first tick from warm
execution. Report throughput, tick p50/p95/p99 and maximum around each
update and between updates, allocation per tick, GC pauses, code size,
retained bytes by generation and peak memory across actors. Investigate
drift across cycles, latency spikes and unreleased owners before closure.

### Closing the plan

A passing average cannot hide a recurring call-route cliff, an unexplained
workload regression or a semantic failure. On a miss, isolate the first
lost fact or extra operation using matched inputs, machine code and
transfer counts. Test one causal change, report the counterexample and
remeasure the affected controls. Continue at the responsible phase.
An explanation diagnoses the gap. The failed target stays open until
met or explicitly revised by the user. Keep the original baseline and
decision visible if a method or target changes.

Complete NA09 when the following hold together for the interpreter and
Cranelift JIT. Reuse still-valid evidence for unchanged paths. Repeat
affected measurements after changes to shared lowering, register use,
allocation, root publication or code installation.

- The [NA05 interpreter evidence](#na05-shared-optimization-and-interpreter-acceptance)
  holds with JIT off on the integrated product.
- [Route B](#na05-c-concrete-iterator-types-through-adapters) preserves
  static calls without inlining, explicit dynamic traversal and shared
  cursor progress through reload. Recheck [W2](native-runtime-workloads-plan.md#w2-route-b-integration)
  and report instance growth and residual allocation separately.
- [Resource admission and scale](#na05-resource-limits-and-large-programs)
  hold across KBC, KAPP, retained updates and optional JIT exhaustion.
  Report million-line measurements separately from prospective capacities.
- Required JIT routes, including retained code and compiled async entry
  and resume, execute correctly. No synchronous bridge or duplicate
  production pipeline remains to perform migrated work.
- The live JIT meets the hand-CLIF and full HotSpot targets and the
  [reload budgets](#hot-reload-acceptance).
  Go controls and sustained application results have been independently
  reviewed. Resolve or explicitly adjudicate regressions in preparation,
  footprint, pauses and tail latency.
- [NA06](#na06-llvm-integration) shows no regression in existing LLVM
  consumers of changed contracts. LA delivery and acceptance remain
  independent when this plan closes.
- Required platform and CI results are available. Missing, unstable,
  unsupported or unrun checks remain open. Record local passes and
  pending CI separately.
- Update the architecture, specifications, SDK documentation and benchmark
  guide with the delivered behavior. Retire the plan only after acceptance.

At implementation checkpoints run focused affected contracts and repository
structure, formatting, workspace Clippy and diff checks. Reserve exhaustive
suites and platform matrices for CI, including target-specific Windows x64,
macOS arm64 and Linux x64 evidence. A missing platform result remains open.

### Reference mechanisms

Use the [pinned implementation studies](jit-v2-architecture-design.md#reference-mechanisms-and-adaptation)
and record new evidence at its decision point. Go's register assignment,
spill ownership and stack maps inform handoff. Kagari uses the embedding
thread's stack. HotSpot C2's allocation and scalar replacement inform
NA04–NA05. Kagari must respect its own nonmoving page layout, precise
faults and retained bindings. Cranelift and LLVM supply lowering and physical
metadata. Runtime owns publication, resource admission, Host safety and
cleanup. No OSR, speculative deoptimization, value structs or collector
replacement are prerequisites.
