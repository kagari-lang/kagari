# Compiler, MIR & Bytecode Modernization Plan (`CM01`–`CM06`)

**[OC01–OC10](#oc01oc10-cross-function-optimization-and-abstraction-costs)
completed local acceptance. CM06 compiler scaling remains open.**
See the [integrated decision](#oc10-integrated-decision) and
[final measurements](performance-baseline.md#oc10-integrated-comparison).
CM00–CM05 are implemented.
[IE14–IE23](#ie14ie23-inlining-reload-and-abstraction-costs)
[completed local acceptance](#ie23-integrated-decision) with
[1.0384× Lua and 1.0087× paired interpreter speed](performance-baseline.md#ie23-integrated-comparison).
[IE06–IE13](#ie06ie13-arm64-interpreter-study) reached 1.0343× PUC Lua 5.4.9
in the [14-case live comparison](performance-baseline.md#ie13-final-m1-max-comparison) on M1 Max.
See the [integration decision](#ie13-integration-decision) for limits.
The [Windows x64 follow-up](performance-baseline.md#post-ie13-awfy-on-windows-x64-2026-12-14)
measured 0.9919× Lua with the portable Rust loop. The [earlier evaluation](#integrated-evaluation)
and [pre-study Windows baseline](performance-baseline.md#post-ie05-awfy-against-lua-windows-2026-12-13)
remain specific to their revisions and machines.
The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up) owns activation.
`CM00` prepares the six compiler modernization phases. Their IDs are
independent of the historical VM package migration. Keep the [interpreter plan](interpreter-performance-plan.md)
as the record of earlier experiments and the [benchmark guide](../benchmarks/README.md)
as the owner of runner commands and comparison rules.

**Objective:** reduce the work required to interpret ordinary Kagari programs.
First generate fewer instructions with existing operations, then reduce the
cost of executing the remaining ones. Keep the register VM, separate Scalar
and Ref banks, independently verified Compact programs and a portable Rust
interpreter. Native execution is a compatibility boundary, not a performance
target of the original phases. IE18 also requires isolated JIT experiments.

## OC01–OC10 Cross-function optimization and abstraction costs

The OC experiments below predate [physical storage admission](spec/execution.md#optimized-synchronous-calls).
Their frame quotas and inline bank demands describe the measured baseline.
Current substitution preserves call polls and selection without reserving
space for eliminated calls.

Started 2026-12-14 on clean `7e0acd701`. The owner authorized
autonomous experiments, implementation, independent review and verified
phase commits. Measure real allocation. A physical layout change may
move the heap-limit failure threshold and collection schedule. Preserve
all actual quotas, failure cleanup, shared identity, source access,
checked arithmetic, logical depth, current calls, retained computations,
cancellation and observation. No publication or other semantics changes.

| Phase | Decision and required evidence |
|---|---|
| OC01 | Freeze the Release worker, full AWFY, micro, forms, generated compiler scale and reload controls. Trace typed facts into executed work. |
| OC02 | Select a single verified enum layout. Check occupied and vacant carriers through GC, Native, DTO, reflection, retained code, quota and independent object chains. |
| OC03 | Compare typed expansion, product-local summaries and image selection. Preserve delegated access and ordinary calls across updates including mixed-age tasks. |
| OC04 | Implement bounded production cross-function substitution. Measure copies, physical frame removal and simplification separately. Prove admission, precise faults and observer fallback. |
| OC05 | Audit propagation, alias barriers, CFG and work limits. Quantify pass and scaling costs before extending data flow. |
| OC06 | Test aggregate forwarding and materialization boundaries with real allocation counts. |
| OC07 | Trace concrete type, receiver and capture information. Preserve escape, current target choice and mutation through aliases. |
| OC08 | Compare library methods with direct operations, SOM and custom wrappers. Attribute actual calls, copies and object costs. |
| OC09 | Verify applicability to real Cranelift code, frame costs, retained code and failure recovery. Keep native results separate. |
| OC10 | Compare combinations and simpler replacements, review independently, remove experiments, run paired full VM and fresh live VM/Lua, record costs and residual limits. |

Use the [benchmark protocol](../benchmarks/README.md) with sequential
processes and isolated builds. The 1.15–1.30× Lua challenge on this Mac
is diagnostic. Keep an unchanged input and oracle for each comparison.
Use focused local contract and backend samples and the [repository
checks](../AGENTS.md). Full workspace tests and exhaustive matrices
remain CI work. The [previous conclusions](#ie23-integrated-decision)
are controls, including rejected alternatives and their limitations.

### OC01 Starting evidence

Run the [IE23 full protocol](performance-baseline.md#ie23-integrated-comparison)
again on the same M1 Max, macOS 26.6.2, Rust/Cargo 1.100.0, default jobs,
Release, single-threaded measurement, normal GC, cancellation off.
Worker SHA-256 `487c3fbf59bab5e2c90c4aaa2d5e5ea367753525527b1fe208b8d452e3f72010`
matches the prior production worker. All 14 KBC hits. Setup 0.49 s
including Cargo 0.28 s, workers 258.18 s. Six leads, micro 1.0303×,
macro 1.0727×, overall 1.0452× Lua, rounds 1.0381× and 1.0519×.
All 14 probes exclusively interpreted. Load averages 8.64/5.58/4.37
to 21.31/9.77/6.22 with no reported power or thermal warnings. Treat
cross-session changes cautiously. The same binary previously measured
1.0384×. Repeat the IE23 micro and forms commands, three processes each.
All 46 checksums pass in the independent count run. Flat / step / generic /
forward 3.27 / 13.53 / 14.71 / 56.09 ns per update. Getter 17.03 vs
direct 5.40. Option and Result chains 87.09 / 95.97 vs 7.75 / 9.64.
Vec index / get / iter / each 84.66 / 133.92 / 169.90 / 239.50.
Count-run cumulative source, preparation, link and init times
17.2474 / 2.4698 / 0.3875 / 0.0001 s. Same 17,128 B drive loop.

For `s = step(s)`, the [source session](../crates/kagari/src/engine/source.rs)
checks parsed syntax and lowered module bodies. The [scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs)
closes concrete demands and [build](../crates/kagari-compiler/src/source/program/candidate.rs)
attaches trait and boxing evidence before optimization. The [pass driver](../crates/kagari-mir/src/passes.rs)
runs constants before rotation and local promotion, then copies, memory,
CFG, CSE, LICM and dead cleanup, ending with fresh verification. The
[slot allocator](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs)
fixes parameters and assigns typed live intervals. Step_call words 5–6
still stage s3 in s4 then call into s2. After [admission](../crates/kagari-bytecode/src/verify.rs)
the [linker](../crates/kagari-runtime/src/code.rs) asks for native code
before relocating direct edges to stable slots. Current VM selection
only recognizes a single operation followed by a return. Forward's
seven instructions include two identity calls and the same increment.
Its three target edges and physical slot reuse must survive in the
canonical product for updates, diagnostics and partial admission.

**Initial design constraints.** Derive substitution proofs on the
verified product before relocation, scoped to the exact revision. A
private field must keep the callee's already checked field site. Never
reinterpret its layout index against another module. Reject unresolved
effects. Compare bounded substitution with the earlier full expansion
and alternate stream. [HotSpot recursion checks](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/bytecodeInfo.cpp#L438-L468)
and [RyuJIT budget policy](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/inlinepolicy.cpp#L468-L523)
limit compiler expansion separately from runtime stack admission.
[V8 rewires frame state and exceptional exits](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-inlining.cc#L99-L184).
A statically substituted expression with no observable intermediate
effect can instead miss into its unchanged canonical call before
commit. Preserve the original edge and check the deepest logical call
and both bank ends. Compare this policy to [broader models](#ie16ie17-validity-and-frame-controls)
before adding a second durable execution format.

### OC02 Single-struct enum storage

**Sources.** [Swift 6.1 IRGen](https://github.com/swiftlang/swift/blob/swift-6.1-RELEASE/lib/IRGen/GenEnum.cpp#L43-L76)
classifies payload cases, [maps extra inhabitants to empty cases](https://github.com/swiftlang/swift/blob/swift-6.1-RELEASE/lib/IRGen/GenEnum.cpp#L2497-L2536)
and [discounts consumed states](https://github.com/swiftlang/swift/blob/swift-6.1-RELEASE/lib/IRGen/GenEnum.cpp#L3470-L3482)
when computing the next enclosing layout. Rust 1.90 [reserves niches and
checks physical fit](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L640-L747)
before keeping a payload's representation, with [specific Option guarantees](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/option.rs#L119-L156).
Neither null optimization nor assumptions about unused virtual addresses
are necessary here. Kagari owns a disjoint, already admitted encoding of
empty variants on 64-bit targets. A struct payload is always an actual
rooted non-null object. Its reference preserves pointer provenance.
Null remains exclusively empty storage. No new header bits or GC masks.

**Scope and ownership.** For a user enum with Missing, Found(Node) and
Expired, selecting Found reuses the Node slot. Its authored ordinal is
one even though an ordinary struct header stores zero. Empty variants
keep their distinct immediate ordinals. The precise application in
[AggregateContracts](../crates/kagari-runtime/src/code/aggregate.rs)
selects storage once, linear in its variant count. A lease owns that
classification, includes it in normalized reload equality, and copies
only the required decisions to the existing temporary plans, Native
adapter and instruction operands. Canonical KBC, original observer opcode,
record width and stack layout are unchanged. The independent [layout
checker](../crates/kagari-bytecode/src/catalog/storage.rs) reconciles
applications. [Aggregate verification](../crates/kagari-bytecode/src/verify/structure/aggregates.rs)
checks exact declaration, substituted arguments, tag, payload type,
register bank, initialized inputs and declared access. A raw Ref or
a header tag cannot prove eligibility. Multiple payload variants,
mixed scalar/struct variants, strings, tuple, array, interface, closure,
Host, Native and Future payloads retain the existing rules. Nested
Option values and Result with two payloads cannot take this route.
The outer Some of Some(None) stays an actual box, so the inner empty
immediate cannot collide with outer None. The same holds for
Some(Some(node)) where the outer box traces node. Even on a 64-bit
target, ordinal 255 or higher keeps boxed construction to leave the
execution operand unambiguous. On non-64-bit targets all carriers stay
boxed. This is an internal storage choice, not an enum syntax limit.

**Read proof.** [AggregateRead](../crates/kagari-bytecode/src/word/form.rs)
has a required extension, A and B registers and C as a data byte.
Wire decoding rejects dirty high data lanes. An optional Wide precedes
the primary. [Admission](../crates/kagari-bytecode/src/verify/structure/control.rs)
accepts a branch only to an exact decoded start. [Linking](../crates/kagari-runtime/src/code.rs)
computes the expected ordinal and bank-relative field offset from
the decoded member or the tag test's expected ordinal and upper bound
before rewriting C of the primary (next word PC minus two). Every enum
read resets C, even if the original position was greater than zero.
Zero means ordinary projection. A nonzero byte gives struct ordinal + 1.
There is no second entry at that primary when a Wide precedes it.
Rust and ARM never load a header through a direct payload for a tag
or projection. Empty projections cannot publish an edge. The ARM path
stops before that operation and Rust reports WrongEnumVariant there.
[Native effect dispatch](../crates/kagari-runtime/src/vm/jit/effect.rs)
uses the same record and leased frame after resolving the canonical PC.
Independent Rust matching, the ARM jump table and current codegen
require no new opcode. Any future direct native lowering would have to
consume the same authenticated decision.

**Other readers.** The remaining raw layout_tag consumers in
[entry_failure](../crates/kagari-runtime/src/api/runtime/entry.rs)
and [try_join](../crates/kagari-runtime/src/vm/driver/join/fallible.rs)
read only verified Core Result. Both Result payloads remain present,
even when one type is Never, so this carrier is excluded. A Result
may still transport a direct inner slot unchanged. The ordinary struct
reader keeps its exact type and generation checks. Native Option
materialization protects the input and retains the Host storage check.
The checked enum API validates the variant before a bad field number.
[Named DTOs](../crates/kagari-runtime/src/vm/dto.rs) lacking a linked
application use the same classifier on the admitted closed schema.
A direct wrapper adds no ancestor to a DTO walk. Pass the outer chain
on to its single child, keeping logical depth and node limits. Real cycles
are still rejected. Reflection checks the exact declared field type
before accepting a rooted receiver. The wrapper has no public identity
under [object_identity_type](../crates/kagari-exec/src/operations.rs).
Host reservations still traverse the entire reachable graph. Physical
heap usage and allocation-triggered collection can change. Real admission,
cancellation and outgoing root retirement remain required.

**Controls.** The new Lookup fixture tests an ordinal other than zero,
two empty ordinals, an explicit EnumTag and verified unguarded payload
trap, precise source PC, finite physical limits including one byte below
the struct and collection after returning the value. The existing Packet
fixture has a nonzero authored field position, guarding ordinary C reset.
Use the existing source-free Native Option fixture for a real registered
provider returning Some, consuming it as an exact enum, projecting a
field, rejecting an invalid ordinal before an invalid index, reconstructing
it and preserving alias mutation through a nested option array. The
additional DTO graph has two shared children and an optional real back
edge. The Host fixture reaches a reserved player only via the wrapped
closure's capture cell. The parked and cold Future fixture retains a
conditional arithmetic decision across await and two publications.

**Measurement.** Same OC01 environment. Build the changed worker with
`cargo build --release --locked -p kagari-bench`. Freeze each worker's
own KBC and use [per-case ABBA](performance-baseline.md#paired-interpreter-effect)
for full inputs after a grouped 14-case ABBA screen (45 ms samples).
Development elapsed GM −2.05%, including +2.69% Havlak and +2.35%
Storage. Full ms and successful managed object reservations, both on
one complete input. Counts use a distinct diagnostic executable with a
link-time policy switch and the same KBC, one invocation, no observer,
no ARM segment. Record successful reserve_object_storage and finish_string
charges and completed collect_with_weak sweeps independently of time.

| Input | Boxed ms | Direct ms | Objects before → after | Object bytes before → after | Sweeps | Peak charged at reserve B |
|---|---:|---:|---:|---:|---:|---:|
| List | 691.04 | 567.25 | 93,001 → 46,501 | 2,232,016 → 1,488,016 | 8 → 5 | 262,144 → 262,160 |
| Towers | 1,019.40 | 934.45 | 9,846,602 → 9,002 | 157,689,648 → 288,048 | 603 → 1 | 262,144 → 262,160 |
| Richards | 1,755.24 | 1,630.67 | 12,396,200 → 3,600 | 198,457,600 → 176,000 | 762 → 0 | 262,144 → 176,000 |

These are object charges, excluding separate backing buffers. Maximum
VM root slice lengths observed at sweeps 38 → 29, 29 → 12 and 36 → no
sweep. A paced heap can approach the same threshold even after millions
of objects disappear. Every removed object corresponds to a separately
counted successful direct constructor, respectively 46,500, 9,837,600,
12,392,600. In the [ARM projection](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
the direct tag path subtracts one from the marker, and payload uses
the source word with a null and immediate check instead of chasing
the wrapper. No exemption from store or Host checks.

For an independent user enum, build a 2,000-element Node list with
Link.End at ordinal 0 and Link.More(Node) at 1. Insert items 0 to
1,999 at the head then sum it twenty times via while-val, expecting
39,980,000. Include construction in each invocation. Two processes,
three warmups and eleven samples as for micro. Cost per visited node
10.99 → 9.33 ns, 4,000 → 2,000 reservations, 96,000 → 64,000 B, zero
collections either way. A diagnostic attempt using the AWFY adapter
correctly rejected the chain's different oracle. Discard it and use the
independent collection worker with the actual expected sum for both
counter runs. Correct two temporary instrumentation errors by measuring
frame depth on transfer and exposing the test byte counter locally.

**Review.** A first finite-limit test used the unlimited heap sizing
shortcut and received zero. Measure the stride on a finite heap and
verify both the one-object cap and a failing smaller cap. Independent
review exposed a DTO ordering issue. A direct Some pointing at an
ancestor raised DtoCycle on the wrapper before the child budget check.
Reproduced with the shared-child test, then defer the comparison to
the actual child and assert where the fault occurs. No extra unsafe
pointer interpretation. New unsafe calls take already rooted live slots
within the exact checked layout and complete before any safepoint.
A schema-only DTO may scan its variants again. No evidence justifies
another cache for that exceptional path.

**Acceptance.** Retain the single classifier and operand relocation.
Local Runtime aggregate, Native, failure order, DTO, Host, reflection,
async and AOT fallback controls pass, including cancellation-enabled
samples. SDK compact_composition with stdlib and serde passes both
stripped map-entry reflection and enum quota checks. The retained
closure JIT witness now captures Option<Key> and projects it under
current and retained code, checking hash effects and the new callee
trap. Rust structure, fixture formatting, workspace format, all-target
Clippy, internal links and diff checks pass. No new re-export or
exception. Real Windows AOT, 32-bit and full feature suites remain CI
scope. Address measured point-analysis growth next, independently of
the call experiment, so later passes share the same compiler baseline.

### OC01 and OC05–OC08 MIR audit

**What survives a wrapper.** The [candidate builder](../crates/kagari-compiler/src/source/program/candidate.rs)
freezes concrete demands and construction evidence before optimizing.
[Program verification](../crates/kagari-mir/src/program.rs) checks the input
module before edits, then seals the result under a separate shared program
budget. [Passes](../crates/kagari-mir/src/passes.rs) consume the old seal.
Neither removing an instruction nor recognizing a call gives authority
to drop a selected witness, private-access rule or retained demand.

At the starting revision, SCCP tracks scalar constants and executable
successor ordinals, including two arms entering the same block. Each
fact changes at most twice. Its operand-user list is specific to the
supported transfers. It runs before bounded rotation (16 condition
operations, 256 units growth), local promotion and copies. Release
promotion reserves half the remaining module budget for planning and
skips suspending or incompletely reachable CFGs. It uses pruned dominance
frontiers, block arguments and trivial-parameter folding. Capture cells
and parameter homes survive. Copies meet only identical immutable
snapshots on all incoming edges. Then Release runs memory, CFG, scoped
scalar CSE and literal LICM. DCE marks effect and evidence roots,
forwards live moves and folds joins before stable compaction of aligned
operations, spans and scopes. There is no whole-pipeline fixed point.

[Memory](../crates/kagari-mir/src/passes/memory.rs) reuses previously
successful checks. A repeated division on the same operands can use the
first result. It cannot speculate or delete the first check. Read
facts are keyed by concrete field, element or cell and SSA inputs,
with at most 32 outgoing facts and no optimistic backedge assumption.
A call, possible module initializer, suspension or unknown write kills
memory facts. [Constructor elimination](../crates/kagari-mir/src/passes/memory/constructors.rs)
requires matching projections accounting for every use in one region,
including uses as edge arguments. Only admitted scalar inputs qualify.
A variant folded here misses the earlier SCCP round. Different
incoming payloads may still agree on a tag. A test on the false edge of
an earlier test of the exact same binary enum can also be redundant.
With three variants a failed test leaves two possibilities.

**Controls.** In [field_direct](../benchmarks/suites/matched/micro_ops/abstraction.kgr),
writing a checked sum and immediately reading it can reuse the stored
operand after successful commit. A write through a different SSA
receiver kills the whole field class, even when two references happen
to be equal. A read through a readonly view cannot assume the object
is frozen. Keep the alias-write, clean join, backedge, call, cell and
Host barriers in the [memory tests](../crates/kagari-mir/src/passes/memory/tests.rs).
A setter may be replaced during reload. A separate Script call still
kills facts. Reusing an input after a successful store does not prove
deadness of that store on traps, suspension or observation. Do not
infer array bounds from an earlier check on an interveningly mutated
array. No general range analysis, heap DSE, virtual-object graph,
interprocedural side-effect inference or devirtualization pass is
present in this sequence.

Concrete [callable uses](../crates/kagari-mir/src/function/uses.rs)
schedule exact instances but do not certify a dynamic target.
[Propagation](../crates/kagari-compiler/src/source/lower/expr/propagation.rs)
already specializes Core success tests. Identical failure carriers
return the original value and therefore escape. A different error
type can introduce one selected conversion. In vec_each, retaining
a callback through a replaceable iterator implementation makes its
captured mutable Cell observable by additional aliases. An inliner's
target and escape proof would need to cover both edges. Replacing
the callback allocation alone leaves the repeated transfers.

**Scale.** One million units bound each module's pass work. Different
passes compute fresh CFG snapshots for rotation, promotion, forwarding
and CSE. They cannot all share a single tree across changes to edges or
block IDs. Two-phase [flow](../crates/kagari-mir/src/verify/flow.rs)
and [liveness](../crates/kagari-mir/src/verify/analysis.rs) are bounded.
Before compression each program point retains three dense sets over
temps plus locals, including unreachable points. With P points and W
64-bit words, payload alone is 24PW bytes. The [allocator](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs)
walks entry and tail liveness plus explicit operands. Suspension and
debug checks still consume point facts. At 512 generated diamonds,
OC01 observed 8,410,464 B before passes and 4,907,016 B after. Keep
the dense worst-case preflight and active fixed-point scratch. Compare
small sorted inline sets for sealed sparse rows, dense fallback otherwise.
An inline ID must span the sum of two u16 domains. Check index 65,536
plus word, namespace and empty boundaries. Measure payload separately
from headers, allocator peak and process RSS. Dense initialization and
live-entry matrices can still be quadratic.

#### Sources for bounded MIR transformations

- Rust 1.90.0 [dataflow constant propagation](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dataflow_const_prop.rs#L26-L56)
  bounds blocks and tracked places at ordinary pass levels. Its
  [aggregate transfer](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dataflow_const_prop.rs#L299-L341)
  tracks a discriminant apart from the projected fields. Its
  [GVN](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/gvn.rs#L5-L55)
  uses symbolic value IDs, dominance and reference provenance. Kagari
  cannot import Rust's Freeze inference for a readonly script handle.
- LLVM 20.1.8 [SCCP](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/SCCPSolver.cpp#L1149-L1189)
  merges feasible incoming values with bounded range widening, declining
  struct PHIs and high-degree merges there. A single typed enum ordinal
  needs no aggregate lattice. [Jump threading](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/JumpThreading.cpp#L2126-L2178)
  excludes self edges and loop headers. A known successor can instead
  use the existing branch rewrite without copying either arm.
- LLVM 20.1.8 [GVN](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/GVN.cpp#L1235-L1269)
  accepts an available store only after checking type and ordering.
  [MemorySSA](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/MemorySSA.cpp#L927-L963)
  queries aliasing clobbers with a traversal limit. [DSE](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/DeadStoreElimination.cpp#L8-L25)
  additionally needs proof of overwrite on all paths, without intervening
  observers. Kagari can use exact receiver and field plus existing kills
  to forward a stored value without a new memory graph.
- Rust 1.90.0 [MixedBitSet](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_index/src/bit_set.rs#L1107-L1148)
  chooses dense or chunked by domain. LLVM 20.1.8
  [SparseBitVector](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/include/llvm/ADT/SparseBitVector.h#L25-L61)
  stores occupied elements. Kagari repeatedly updates dense scratch,
  but the sealed point sets never mutate, so it can choose by observed
  population once and keep membership queries bounded.

#### OC05 Sealed liveness results

Keep [dense transfer scratch and compact snapshots](../crates/kagari-mir/src/analysis.rs).
Inline up to four sorted u32 IDs in a former Vec header on this host,
two on 32-bit. Use a boxed dense slice above that. Enumerating a sparse
point now examines occupied slots. The independent initialization,
liveness and lexical visibility calculations still use bitsets, and
preflight still reserves the old dense worst case. No new pass.
Preserve point ordering, duplicates across namespaces and access only
through the original sealed API.

Measure on the OC01 host, two processes each, SDK Core source+jit
Release, fresh compilation of generated files in one warm session
with one thread. Use the [CM06 recipe](#integrated-evaluation), plus
2 linear increments, 32 and 256 public identity wrappers chained or
all calling f0, 16 levels calling the previous function twice, 12/48
distinct struct arguments to id<T>, 64/128-element arrays of one-field
objects and 3/6 nested applications of a generic wrapper. No execution
of the exponential call graph. Wrap the example allocator's successful
System calls to count requests, full requested sizes including realloc
and peak live bytes. Time from compile_source through admission,
lower_program_with_demands, emit_with_level, verification and link.
Trace lexer/parser, lower_module_controlled, check_bodies_controlled,
demand closure, module passes, analysis and allocator inside those
phases. Diagnostic timings include trace overhead, exclude generating
the source and destroying retained outputs. Generated shapes' word,
body, block and operation counts agree. Instrument both old and new.

| Input | Old total ms | New ms | Old MIR ms | New ms | New words |
|---|---:|---:|---:|---:|---:|
| linear 512 | 23.21 | 20.96 | 7.96 | 7.51 | 520 |
| branch 128 | 24.10 | 21.75 | 7.33 | 6.78 | 584 |
| branch 512 | 63.63 | 51.16 | 30.54 | 26.41 | 2312 |
| chain 256 | 57.79 | 58.12 | 24.52 | 24.49 | 1031 |
| fan 256 | 49.05 | 50.07 | 23.84 | 24.29 | 1031 |
| doubling 16 | 24.25 | 23.87 | 2.74 | 2.55 | 135 |
| generic 48 | 35.74 | 35.58 | 10.20 | 10.75 | 485 |
| array 128 | 17.87 | 18.24 | 2.30 | 2.42 | 518 |
| nesting 6 | 23.16 | 23.39 | 10.21 | 10.35 | 36 |

Branch 512 MIR requests 320,002 → 290,777, bytes 79.31 → 65.99 MB,
allocator peak 26.26 → 21.35 MB. External point word payload fell to
zero before and after passes on this sparse shape. Inline IDs, headers
and dense transient state remain. New 51.16 ms includes 21.63 frontend
(0.51 parse, 0.27 HIR, 8.43 body checks), 0.11 admission, 26.41 MIR
(6.11 closing demands, 2.26 passes, 3.37 flow inside verification),
2.08 emit (0.73 fusion/intervals/slots), 0.78 product verification
and 0.15 link. Nine passes, 367,379 charged units. A separate ABBA
using linear 2 then the largest branch, chain, fan, generic, array and
nested cases gave 60.71 / 59.35 → 49.98 / 49.65 ms on branch 512,
emit 9.44 / 9.10 → 2.03 / 2.02. Whole-process RSS 58.75 / 58.79 →
49.18 / 49.77 MB via `/usr/bin/time -l`. Original long sequences
used 0.45–0.46 s user CPU vs 0.44 s. Small changes on other inputs
are inconclusive. Retain the sparse representation. Keep dense-scale
and compile-limit investigation open. Three MIR analysis/suspension
and nine compiler analysis and point tests pass, as do structure,
format, workspace Clippy and diff checks. No new exemptions, unsafe,
re-exports or backend dependencies. Full matrices remain with CI.

#### OC05–OC06 Projection, post-store and tag facts

Keep three bounded changes in existing passes. On normal continuation
after a successful mutable field store kill every alias of that field,
then seed only the exact SSA receiver. Preserve the store, its original
access, the exact declared type of any substituted result and all old
barriers. A second reference can invalidate the first even through a
readonly view. Use SCCP's existing meet and executable-edge worklist for
the immutable enum ordinal in Release. Different payloads can agree,
a different backedge tag widens. Do not treat a matching tag as a value
or remove a failed payload projection. Use the memory pass's current CFG
for a single incoming edge from a variant test to another test of the
same value. With two alternatives the first failure fixes the second.
With three it does not. Rewrite after the final CFG query, including
the selected parallel edge arguments, then let CFG and DCE clean up.
No duplicated blocks. No assumption that a physical reference implies
a particular tag.

Extend the same all-use constructor proof to tuples. For
`val (a, b) = (x, 1); x = a + b;` each pass over 50,000 loop
iterations used to stage both scalars, allocate, read fields 0 and 1
and add. Direct constant tuple indices use the verifier's interpretation
on current SSA definitions, since positions in the earlier analysis
can be stale. Substitute both operands. Compact emission now produces
AddI32Imm without any tuple records. Retain an unprojected narrow
element's admission, any object use at another boundary, uncertain
index, capture, alias, store, join or exposed identity. No stack object,
new GC map, late boxing or deoptimization. Do not virtualize mutable
objects across unknown calls, especially not an initializer or a
suspension. An escaped enum, array or Cell still uses its ordinary
representation. Release verification and canonical access checks remain
mandatory.

OC01 host and profile. Same collection harness as IE21, two orders,
11 samples each. Increment x and the loop index independently from 0
to 50,000, check 50,000. Tuple 54.39 / 53.48 → 3.99 / 4.26 ns,
450,009 → 200,007 canonical operations, 100,000 → zero stages. In
the separate heap probe 50,000 objects, 1.60 MB charged, 262,144 B
peak and 6 sweeps → zero. No claim of this ratio for escaping tuples.
Before the tuple extension compare the OC02 and new compiler products
through one frozen OC01 VM, dev AWFY ABBA two warmups and three
45 ms batch samples. Elapsed geometric mean +0.36%, versus −1.33%
when changing both executables. No general speed claim. Same-worker
micro ABBA on OC01 and candidate KBC shows field_direct 5.67 / 5.37
→ 4.27 / 4.15 ns, 17 → 15 words. Option and Result chain 29 → 24
and 32 → 27 words, 89.99 / 87.06 → 87.13 / 86.63 and 98.20 / 95.27
→ 93.61 / 93.31 ns. Enum_match 34 words unchanged. Keep the bounded
facts for actual work removed, with no change to KBC grammar, layout
or machine handlers. No general heap DSE or speculative range pass.

Nineteen memory and constant cases and the compiler's fused/unfused
source-match test passed, including backedge withdrawal, unprojected
admission, alias kills, both sides of a binary match and a third-variant
counterexample. Structure, format, workspace Clippy and diff passed.
No new exemptions or public API. Full suites remain CI work.

### OC03–OC04 Current-image substitution

**Decision.** Keep one serializable program and the current 12-byte
linked records. Derive [one bounded expression](../crates/kagari-bytecode/src/verify/inline.rs)
for each eligible target **after** checking the original instructions,
origins, dependencies, capture layouts and reload evidence. It cannot
be supplied by the artifact. Share the [expression](../crates/kagari-exec/src/inline.rs)
with both engines, including parameter mapping and checked-operation
identity. The verified product indexes it by wire function. A VM target
retains it with its own prepared operations. JIT consumes it before
relocation and owns only the resulting code with the same lease.
A new product independently derives all proofs. Adoption cannot occur
halfway through a synchronous activation. A retained frame never uses
its own proof for a replaceable edge, even if the old slot still exists.
A newly entered current callee can use its own proofs. No mutable cache
or separately retired reference. Retaining an exact frame still pins its
code, providers, literals and types. See [publication](simplified-hot-reload-design.md#publication-and-adoption).

**Scope.** Four bottom-up sweeps with cancellation per function, at most
16 operations and 16 scalar lanes per candidate, no unbounded traversal.
Skip longer wrappers, async, unknown calls, recursion and any effect
without a transfer. Cycles cannot bootstrap a proof. A join, loop,
multiple exit, mutable alias or capture boundary remains explicit.
A pure call can consume moves, parameter copies, immediates and other
proved calls. Symbolically evaluate their ordered snapshots, invalidate
outgoing lanes on consumption, and require any fallible computation
to be unique and present in the returned expression. An ignored
overflow cannot disappear. In `relay(step(relay(x)))` the three
inner calls reduce to a checked addition with the original parameter.
The logical depth below the caller is two, not four. The scalar bank
bound uses the maximum end across the sequential calls. Nested reference
windows are declined. A direct getter requires a verified parameter,
the matching return lane and the original body-local **ordinal**.
OC07 removed the initial restriction to scalar destination zero.
Its relocated tag and offset stay with that body. No field operation
changes its declared accessor. The earlier attempt to emit the read
under a caller with no private access was correctly rejected. Domain
checks remain at [Compact admission](../crates/kagari-bytecode/src/verify/structure/aggregates.rs).
A MIR splice before checking access would have to carry non-forgeable
scope and original body provenance through independent verification.
The [prior typed and linked alternatives](#ie18-linked-interpreter-candidates)
remain relevant. A new whole-program SSA layer or offline KBC rewrite
would duplicate code, origins and reload dependencies at this scale.

**Recovery.** A link-only dispatch tag replaces the old leaf whitelist.
No new opcode, activation field or VM operand. Preserve once-only
evaluation, complete argument staging and the original call PC. Check
the active lease, normal poll, debug, observation, Host, Native routes,
nested logical depth and both ends against existing capacities and limits.
Disable nested substitution with execution cancellation enabled. On a
miss the canonical call may grow storage or fail at the appropriate edge.
On arithmetic or field failure it reproduces the exact original fault
with no committed prefix replay. On success clear all outgoing references.
No helper, GC point, observable stack inspection or suspend inside an
elided operation. Extending across those would require virtual roots,
source frames and commit-aware continuation state. An ordinary Script
call that may read a backtrace stays physical.

**Ablation.** OC01 host and count KBC, same Release worker, VM only.
Choose the maximum depth once at verification, run 0, 1, 2, 4 then
reverse in fresh processes with three warmups and eleven samples.
No probing in the hot path. ns per iteration, both process medians.

| Work | 0 | 1 | 2 | 4 |
|---|---:|---:|---:|---:|
| Step | 27.53/27.46 | 11.87/11.57 | 11.63/11.95 | 11.85/11.63 |
| Generic | 27.95/27.84 | 12.77/12.72 | 12.71/13.11 | 12.66/12.74 |
| Forward | 89.58/91.93 | 53.28/53.59 | 11.69/12.01 | 11.57/11.77 |
| Getter | 28.80/29.05 | 16.13/16.13 | 16.23/16.80 | 16.19/16.14 |
| Set and get | 50.20/49.53 | 37.19/37.31 | 37.39/38.57 | 37.09/37.34 |
| Five arguments | 29.69/29.17 | 13.98/13.58 | 14.04/13.62 | 13.57/13.97 |
| Option chain | 89.15/91.10 | 88.65/88.37 | 88.82/88.39 | 88.11/89.65 |

Step_forward product, 281 functions, 3,915 records. Six proofs at one
level including two getters, seven direct sites. One additional proof
and site at two levels. None beyond two here. No use-based or recursive
cloning. Reserve four levels to cover longer thin wrappers at constant
expression size. Option chain requires a managed carrier across a join.
Against the previous leaf code the tagged implementation screened
13.33 → 11.67 ns Step, 55.55 → 11.67 Forward, 16.76 → 16.31 Getter.
Different executables. On dev AWFY ABBA (two warmups, three 40–45 ms
samples) elapsed +1.03%, Bounce +6.06%. Do not infer algorithmic gain.
Measured drive 18,224 B / 393 static SP references vs 17,924 / 355.
Check integrated layout again. Two alternatives:

- Remove the site tag and branch directly on callee metadata. Step
  15.47/14.09, Forward 15.49/13.68 and Getter 18.67/18.72. Dev +1.58%,
  drive 16,008 B / 239. Shorter machine text alone did not help.
- Activate a second linked array only **after** a successful inline
  in a loop with one direct site. Reuse the same ARM handlers until the
  next uncommitted stop. Require intact stages without incoming interior
  edges and no extra reference staging. With copies, replace the call.
  Without copies, place the expression at the first stage, then jump over
  the call. On a miss resume the original stage. Further forward an
  immediately preceding identical committed field store into a getter.
  One-worker mirror order base / copies / no copies / store forwarding.
  Step 13.40 / 6.57 / 6.96 / 6.99, generic 14.73 / 7.20 / 6.81 / 6.89,
  Forward 13.41 / 6.57 / 6.87 / 6.90, Getter 19.05 / 18.99 / 7.52 /
  6.67. The copy trial excludes references. The jump itself costs a
  dispatch. Two-site methods still cost ~41 ns. Dev +2.29%, Queens
  +7.30%, drive 16,380 B / 286. Reject the extra leased stream, separate
  cursor recovery and ARM-only continuation. Correct arithmetic on the
  sampled inputs alone does not establish general recovery correctness.

**Actual selection.** Temporarily trace successful VM substitutions
and retained direct dispatch before slot lookup. In the [typed handle
case](../crates/kagari/tests/async_facade/typed_calls.rs) repeat the
initial call once to ensure warm capacity. Generated body 122 uses
slot 103, Immediate(1) in A, declines its marked InlineCall from a
retained frame, then the new closure uses Immediate(2) in B. Results
11, 12, 102. Repeat the [parked and cold Future](../crates/kagari-runtime/src/vm/tests/async_execution.rs)
case with Release in both compiler invocations. Both retained transfers
from 102 to slot 100 decline InlineCall. Without Release the original
fixture uses unmarked calls. The same ordinary slot still selects v3.
Keep the existing general test and remove temporary tracing. In the
mutation case the depth-two proof actually returned zero before the
outer divide trapped. With limits one and two, isolate the exact caller
and intermediate call PCs after a committed field write. With three
frames confirm both overflow and division by zero at their own callee
expressions. Debugger and cancellation use original boundaries.

### OC09 Native projection and eligibility

**Source chain.** The [SDK](../crates/kagari/src/engine/jit.rs) projects
synchronous [verified instructions](../crates/kagari-bytecode/src/native/jit.rs)
in exact body order. This happens after the stable slot plan and before
consuming the seal to relocate each call and publish a
[lease](../crates/kagari-runtime/src/code.rs). The [module](../crates/kagari-codegen-cranelift/src/jit/compact.rs)
finalizes generated code for that one image. [AOT](spec/aot.md) starts
from the same seal, emits an object and checks exact correspondence
before mounting. Neither needs source or MIR. A wire function number
identifies its body only in that product. Under a retained invocation
the old wire target for an ordinary call can be wrong. Keep the original
[helper](../crates/kagari-runtime/src/vm/jit/call.rs) and word PC for
those invocations, including exclusions, observer and admission misses.

**Primary source checks.** Rechecked the Cargo-pinned Cranelift 0.137.1
sources at Wasmtime `c307ec81de02852d815e9849f7c89d955c03c30d`.
Its [inline driver](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L133-L244)
cannot select the target of a call through JitVmCtx. For direct calls it
[remaps metadata](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L370-L489)
attached by the embedding. [Wasmtime's policy](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/compile.rs#L693-L793)
isolates mutually dependent strata and excludes trampolines whose
physical stack frames are essential. The [CLIF adapter](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/compiler.rs#L1007-L1067)
borrows an exact function after its own transformations. This requires
neither an unbounded inliner nor native re-entry through a Rust callback.
A bounded reduction of pure functions from the verified product can feed
both interpreter and Cranelift before the [snapshot stores](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs).
The [prior ABI controls](#ie18-native-lowering-controls) isolate direct
calls and CLIF substitution under a fixed call target.

Cranelift's [stack map opt-in](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L544-L565)
requires explicitly identified GC values. Its [backward liveness](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend/safepoints.rs#L180-L236)
revisits predecessors until sets stabilize and conservatively treats
branch arguments as live. [Finalization](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend.rs#L728-L748)
inserts spills when required. Kagari retains managed edges in Scratch.
Moving any of them into scalar CLIF registers across a helper would
require identification, tracing and relocation rules across both engines.
Pure scalar substitution needs none of that machinery.

**Candidate.** In the scalar step loop the verified argument is staged
at word 5 and the call at 6 returns to a caller local. Match only
consecutive stages in the same reachable block. Defer those stores to
a cold arm. The hot arm reads the already evaluated locals, performs
checked arithmetic and commits only on success. Consume the callee
proof only if the caller is in the adopted image, outside observation,
Host and actor-local exclusions, and all logical frames and relative
bank ends fit currently committed capacity and limits. Capacity can
grow during helpers but the same caller and bank bases are restored
on successful return. A conservative lower bound suffices. On an
arithmetic failure request the original call at its exact PC. No
committed prefix repeats, so that call owns failure ordering and
source location. Keep enabled cancellation, managed windows, recursion,
reference projections and non-adjacent staging on their existing routes.
A machine frame containing a cold call may still reserve a packet and
save registers even if the hot path never uses them. Inspect both the
actual frame and stores. The [entry](../crates/kagari-runtime/src/vm/jit.rs)
still admits the generated frame and retains the lease until status and
return checks complete. There is no extra native child frame on success.

**Production experiment.** Share the callee expression unchanged with
Cranelift. Require a scalar-only caller and checked blocks, no interior
entry into the consecutive stage suffix, at most eight stages, u16
argument sources and bank headroom. The cold callback takes a contiguous
snapshot. Runtime restores the real bank offsets from the original call.
Bound the number of deferred stores even for an ignored argument. Preserve
the ordinary projection for AOT and independent instruction consumers.
JitVmCtx gains two u32 lower bounds, depth and scalar room. The observation
probe, retained caller, Host, exclusions, AOT and cancellation do not
grant inline capacity. No generation lookup or native frame on fast success.
The native stack preflight still covers actual machine frames. Unknown
effects and managed transfers retain their existing helpers, locations
and roots. The 24-byte optional target is per body during admission and
in the VM. ScalarInstruction measures 40 B in this build. JitVmCtx is 64 B.

Use the OC01 matched worker and the actual SDK backend. Toggle the
projection policy once per compile. ABBA fresh processes, reversed case
order in the second half. Original oracle, same KBC, three warmups and
11 timed invocations. Inspect actor-native entry totals outside the
timer, and separate per-frame probes. Dump CLIF before finalization and
the code buffer for bodies without relocations, check CLIF, disassemble
as ARM64 with llvm-objdump. The former [fixed ABI controls](#ie18-native-lowering-controls)
use this same compiler and target. Compared all four relevant function
sections of kg inspect including operands and origins for old and OC01
Step and Generic. They match, whole artifact hashes differ including
unrelated Std JSON code. Use the prior isolated results as mechanism
controls only. No fixed-edge code installed.

| SDK JIT | Canonical ns | Shared ns | Unobserved native entries, 14 invocations |
|---|---:|---:|---:|
| Step | 107.63/107.49 | 1.40/1.43 | 700070 → 50031 |
| Generic | 108.02/108.47 | 1.48/1.48 | 700070 → 50031 |
| Forward | 430.82/431.00 | 1.46/1.43 | 2800196 → 50031 |
| One parameter | 108.45/108.42 | 1.36/1.30 | 700070 → 50031 |
| Five parameters | 116.83/109.85 | 1.36/1.36 | 700070 → 50031 |
| Getter | 160.44/167.24 | 160.26/160.35 | 700070 → 700070 |

The first invocation can spend a full loop on the initial capacity
miss. Later invocations retain the two outer native entries. Step's
observed run still has 50,005 JIT entries, Forward 200,014. Neither has
VM or AOT entries. Step native preparation 56.44 → 56.41 ms, image
152,068 → 152,448 B. Step caller text 220 → 296 B, 64 B frame, 14
static SP references both times. Generic 244 → 316 B, 96 B frame.
Forward's own body 220 → 376 B, three cold call sites still present.
No frame-size saving on these guarded expansions.

For Step a stack argument store at +64, BLR x25 at +84 and reload
at +92 formerly ran in the loop. Now CLIF loads the two u32 bounds
at context offsets 56/60, uses sadd_overflow, branches and joins the
value. ARM64 compares against depth one and two scalar slots, uses
ADDS at +100, tests overflow and retains the value in a register.
Only a miss stages the argument at +264, supplies word PC 6 and
executes BLR x20 at +284. Inspect static frame references rather than
claiming a precise spill count. Hoisting both bounds into the prologue
increased Step to 308 B / 80 B frame / 17 SP references, Generic to
328 B / 112 B / 21. Step 1.35/1.43 ns and Generic 1.46/1.44 do not
justify that cost. Drop hoisting. Extending the initial two-stage
projection made the five-parameter identity eligible, formerly ~107 ns.
No changes to managed callback ABI or to native helper semantics.

**Lifecycle tests.** A real scalar closure calls through to combine.
After warming the static and capacities, saved(7,2) takes two JIT
entries and returns 9. Keep that closure, publish subtraction, and it
takes three entries and returns 5. The old closure calls the new
through, which can consume the new combine. Cancellation-enabled runs
take four entries on both versions. Check exact overflow, admission
failure, observer, stale publication, mixed tier, alias, native recursion
and synchronous Host reentry separately. The earlier generic benchmark
asserted 5,001 entries for unobserved execution. It exposed the new
physical count of one. Preserve the 5,001 assertion under observation
and assert the one actual entry independently, also for five parameters.

**Verification.** The compiler's field fixture now has a public
cross-module getter for a private i32. The getter owns an inline field
ordinal and the caller retains the original direct call. Rewriting a
read in a foreign body to the same private field is rejected specifically
for struct field read access. Both field tests, 12 bytecode projection
and admission cases, typed handle reload, seven Runtime selection and
fault cases and four cancellation cases passed. Actual JIT samples
cover mixed scalar and reference execution, retained closures, recursive
stack bounds, Host reentry, observed generic and five-argument counts,
reload and stale publication. Three cancellation-enabled SDK cases
passed. The first structure check flagged expanded formatting in a test
module. Importing the exact canonical policy variant kept uses short.
No new re-export, unsafe production code or structure exception.
Fixture formatting, structure, Cargo format, workspace Clippy and diff
checks passed. Windows AOT and full suites remain CI-only.

### OC07 Dynamic receiver selection and shared call admission

A closure created once and called 50,003 times rarely benefits from
saving just its allocation. In a disposable VM experiment prove an
unaliased single receiver in a synchronous scalar-only region, with
no reentry, no other ref use and no branch into the defining prefix.
Supply either no capture or a captured constant. Constructor removal
is legal only within that closed region. Keep depth checks and overflow
fallback with the original effective prefix. No dynamic guard or typed
escape proof allows treating a mutable Cell as its current value.

Same OC01 micro KBC and single Release worker. Mirror order normal /
known target and prefix with box / omit private box / also inline.
Stateless 56.13 / 32.28 / 32.68 / 13.11 ns. Captured read 57.99 /
36.58 / 36.99 / 12.93. In separate checks count 50,003 physical entries
in the middle two arms. Last arm removes one constructor and completes
50,002 calls without physical entry after one capacity miss. Cell and
rotating interface do not enter the prototype. Remove this second
arithmetic interpreter, constant-capture recognizer and per-function
flag. The materialization difference alone is below resolution.

**One receiver proof.** As in [V8's call reduction](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-call-reducer.cc#L4311-L4329),
distinguish a known lexical constructor from observed target frequency.
After [definite initialization](../crates/kagari-bytecode/src/verify/flow.rs),
count [reachable definitions](../crates/kagari-bytecode/src/verify/receiver.rs)
including incoming parameters, captures and temporary writes. Follow at
most eight single-writer reference moves back to the matching constructor.
Both sweeps are bounded by the verified word count and check cancellation.
Resolve the two ordinals under the exact lease after relocation. A unique
writer does not prove identical contents or non-escape. Always read the
current rooted object and its immutable capture tail. In particular
overwriting the staged argument at word 10 in closure_captured_read
must not change the captured one. Multiple applications flowing through
the loop in interface_poly are dynamic. Guard an interface contract's
one known Script site by ordinal and actual application, use the original
view and current table for all misses and Native providers. Rebuild on
publication. The actual witness, provider, ownership and dynamic result
rules are unchanged. No new generic dictionary. A named closure remains
a current-slot selection.

**Transfer.** Poll before selecting the dynamic target. Reuse ordinary
Script admission with a receiver or capture prefix. On eligible active
interpreter calls read logical parameters from that prefix and then
the already staged windows, using the same expression and stack limits
as a direct call. A getter reads the checked callee field from the rooted
prefix or outgoing receiver. This also removes the old destination-zero
restriction. Advance the original caller only after a successful result.
Retained code, Host, native tiers, stepping and observation keep ordinary
calls. A captured mutable Cell still runs the actual body. A boxed
argument to for_each is a parameter, and the invoked method may itself
be updated. A local constructor in the caller proves neither ownership
nor a particular target inside that replacement.

**Evidence.** OC01 host and settings. Same micro KBC, unchanged forms
source, Rust oracles, named cases in forward and reverse, three warmups
and eleven samples. Each comparison uses fresh mirrored processes and
separate Release binaries except the private experiment. Fixed interface
79.57/79.92 ns → 54.12/54.42 keeping table lookup but reusing active
admission → 51.19/51.56 also binding the known site. Rotating receiver
73.90/73.62 → 47.73/49.52 → 48.17/49.07. Separate check worker counts
5,000 known on the former and all 50,003 dynamic on the latter.
After integrating scalar substitution, removing just static interface
resolution gave 56.41/54.54 vs 51.69/51.46 and dev AWFY −0.22%.
Retain the shared proof and guard for the verified fixed case.

Binding the closure slot reduced stateless / read / Cell from
56.16 / 58.53 / 78.06 to 33.87 / 37.88 / 58.38. Adding shared
expression substitution gave 24.69 / 25.71 / 57.83. Rotating interface
fell to 36.29 with ordinary target selection still occurring. Vec_each
238.94. Against the direct-only candidate, dev AWFY ABBA (40 ms)
−2.04%, including changes on zero-hit paths. Treat as sensitivity to
binary layout. The final integrated comparison supersedes it.

**Review.** An independent review caught a weak oracle where two
specializations would have returned the same number. The strengthened
loop rotates to a receiver returning 17 and constructs a fresh closure
capturing the previous sum each turn. Check 77 → 107 through reload,
with separate positive and negative receiver-source assertions. A first
draft used PartialOrd in a source-only fixture with no Core imports.
Use the Boolean backedge control instead. Nineteen Runtime interface,
closure, mutation and mixed-entry cases, five cancellation cases and
three real JIT cases passed. Reviewed the new read-only field borrow,
live prefix, stale image rejection and capture aliases. No new exemption,
re-export or feature. Structure, formatting, Clippy and diff checks pass.

### OC08 Successful unit exits and collection costs

[Vec.index](../library/std/std/collections/sequence/vec.kgr) reads
the shared [Guard](../library/core/alloc/buffer.kgr), checks the length
and calls Buffer.read. A get also forwards, constructs Some on success
and has a consumer match. Iteration checks the revision and commits
the next position after the read. Each adds a callback with an aliased
accumulator. An alias can change a guard between calls. Storage still
has an independent tail, vacancy and owner contract. [IE21](#ie21-collections-callbacks-and-sealed-storage)
separates dense hash probes, callbacks, SOM and the rejected Native
selector. No knowledge of a library name or private layout belongs
in dispatch.

**Decision.** Extend the current direct call annotation with two
VM-only exits at [link time](../crates/kagari-runtime/src/code/control.rs).
Keep a typed action per eligible body in place of the previous optional
expression. One path ends with the original scalar store and unit return.
The other reads a field, compares a literal and branches directly to a
unit return. Only a taken return edge completes in place. Preserve the
verified field receiver, both input operands and comparison polarity.
Read the actual field each time. No look-through into the opaque suffix.
A miss, including a trap or inadequate storage, has committed nothing.
The [handoff](../crates/kagari-runtime/src/vm/call.rs) applies the same
logical depth and window checks before a terminal write as before a
pure result. Use the existing register operation to perform that write.
The original root and call site survive any miss. Ignore self tails,
async bodies and closure entries. No per-element cache, new operation,
library rewrite, extra Native path or permanent benchmark setting.

**Evidence.** OC01 environment, Release, same micro and IE21-style
collection KBC per pair, default heap, three warmups and eleven samples
per process in mirrored order. Add an ordinary object with put(i) vs
directly storing i for 50,000 updates, checking the final value 49,999.
Enable only these exits in one experimental worker at link time. Setter
25.11 → 17.34 ns, field methods −17.74%, two Guard checks on each of
32,768 iterations 59.09 → 39.11 ns, index −9.36%, get −5.54%,
iterator −4.31%, each −2.13%, push/pop −6.15%. Map hit +3.11%, miss
+0.99%, replace −0.77%, grouped hash −0.74%, deque −2.59%. A read-only
control changed +0.92%. No general hash speed claim.

Re-reading the caller to combine all writebacks cost +2.27% dev AWFY
elapsed, 17,316 bytes and 348 SP-relative operands in the drive loop.
Returning bits to dispatch kept 17,132 / 314 vs 17,260 / 350 before
the change. Discard the variant that inferred the action from positions
on each call (+0.06% dev). Record the explicit action once instead.
Final vs OC07, two orders, field methods 37.44/38.85 → 31.99/32.10 ns,
index 82.29/84.96 → 73.04/73.38, get 131.83/132.23 → 120.70/120.79,
iter 163.12/163.26 → 152.62/152.29, each 238.35/239.13 → 227.12/226.98.
Dev AWFY ABBA, 40 ms batches, −0.04%. Do not infer an AWFY improvement.

**Review.** The independent reader requested an explicit action and a
changing-field oracle. Check the same actor and receiver on both edges,
depth denial before the store and a later overflow after exactly one
suffix mutation. Keep dynamic checks on all unknown closures. Reuse
an existing closure site without recloning its type and make the JIT
arithmetic choice exhaustive. Scoped runtime mutation, cancellation,
guard, collection, equality, async retention and actual native call
checks, fixture formatting and the four repository gates passed.

### OC10 Array payload follow-up

The first integrated build `1b9f3e8da` was measured on clean main
with the complete OC01 protocol. Live micro 1.0758× Lua, macro
1.1114×, overall 1.0884×. Independent per-case full ABBA A/B
1.0433×, 1.0294× and 1.0383×. List 1.2433× but Storage 0.9655×.
All routes and artifact hashes matched. Investigate that regression
before closing. Same input and full ABBA, OC01 worker with A and B
products 1,054.77 → 1,035.86 ms. Fixed A product across original,
OC02 and integrated workers in ABCCBA order 1,048.41 / 1,072.18 /
1,067.47 ms. The slowdown follows the executable. No proof of a
specific machine instruction as cause. In the same diagnostic VM,
Storage uses 221,955,011 → 217,859,011 instructions, including
4,096,000 fewer field projections. Both still reserve 10,923,001
objects, 433,808,016 object bytes and collect 1,999 times. There
are no substituted calls.

In [a tree](../benchmarks/suites/awfy/micro/storage.kgr),
`Tree::Array(children)` wraps an actual non-null managed array.
A root of the precise array type cannot be an uninitialized slot
or an immediate enum, even if every element is immediate. The
[OC02 proof](#oc02-single-struct-enum-storage) extends directly to
this case. Element writes still mutate the same array, including
when the wrapper is stored into its own payload. Retain element
bounds, storage and alias checks and trace the original array.
Use the same ordinal marker, layout equality and both Rust and ARM
readers. Rename the linked action to DirectRef. No new metadata,
tag bit, branch in the interpreter, special collection method or
wire change. This supersedes the initial exclusion of arrays.
No generalization to arbitrary references. In particular, nested
enums can carry their own empty immediates. Strings have separate
leaf storage, closures and interfaces have additional ownership
contracts. Retain their boxes absent separate evidence.

Toggle only array eligibility while linking in a temporary Release
worker. Full Storage ABBA, same product as the integrated build,
two warmups and three samples. A 1,069.05 / 1,090.11 ms and B
964.02 / 981.36 ms, all oracles pass. Remove the switch. Keep the
general rule and test a separate recursive enum around an array.
Force collection with the back edge present, cut it and retain
only the projected alias across another collection. The change
must still be visible through that alias.

A separate check of the OC08 mutation fixture showed that i32
equality was already fused to JumpIfEqI32. Thus the behavior test
passed without exercising the intended conditional path. Use the
same u64 comparison as the library and verify actual branch selection
in a temporary trace. Keep all depth, trap and state assertions.
Observed left inputs 7 / 2,147,483,647 / 7 and taken / fall-through /
taken, with a single suffix mutation and two admitted terminal stores.
Remove all tracing. The array change vs the first integrated worker,
14-case grouped dev ABBA with 40 ms samples, yielded −9.81% Storage,
−1.06% geometric mean. Use the subsequent full pairing for acceptance.

Review of the eight consumer files found no new access or borrow.
The two added unsafe collections in the test have external roots and
no loans. No new production unsafe, import scope, re-export, layout
size or structure exception. Runtime mutation, recursive array, enum
projection, Native, DTO, switch and induction differential tests passed.
The source-free inspection tests live under core_calls, not a standalone
compact_facade target. Corrected the command and both async stepping
and declared-field reflection passed. Fixture format, structure,
workspace format, Clippy and diff checks passed.

### OC10 Integrated decision

**Ownership.** Independent reviews covered the MIR lattice and point
storage, Native entry, receiver proofs, access, transparent enums and
the final call path. They changed the DTO traversal order, receiver
test oracle, layout of the VM action, handling of fresh captures,
arithmetic exhaustiveness and the coverage of failed admissions.
The final read-through found no blocking defect. Keep the original
product as the sole source of executable authority. Retain explicit
access checks, observer paths and current-target selection. No new
per-instruction allocation, platform backend, persistent dependency
graph, virtual object protocol, cache epoch or second executable stream.
The extra summaries are bounded facts, not a second control-flow IR.

The [field borrow](../crates/kagari-runtime/src/vm/call.rs) and
[variant readers](../crates/kagari-runtime/src/vm/aggregate.rs) rely on
live, typed slots. An instruction, rooted dynamic prefix or Native adapter
supplies a receiver from this heap with a verified exact application.
Only its own layout may replace the ordinal. No value may escape the
borrow except copied bits or a still-rooted edge. A null, stale generation,
untrusted handle, different application or suspended loan cannot establish
that contract. No new dereference of a tagged address. Changing collection
to move objects, allowing user code between checking and reading or
accepting unschematized slots would require a new proof. Canonical stores
still apply access, tag, offset and ownership checks. See the
[heap rules](spec/runtime.md#collection-pressure-and-failure).
The ARM segment uses the same markers, has no safepoint and still exits
before an unsupported operation.

**What remains expensive.** A VM successful substitution saves the
callee's physical work but the producer still writes an outgoing slot.
The interpreter fetches the call, checks admission, locates the target,
returns bits and advances the cursor. A native projection can keep a value
in a register through the loop. In contrast, an option returned by a
replaceable function remains a real sum. Its consumer cannot assume
which arm succeeds. Even a cheap carrier must cross that edge. A callback
that changes a captured Cell and a mutable iterator must expose their
commits to aliases and traps. Neither can use the pure expression.
Specializing one more numeric opcode, assuming stable method selection
or privately duplicating the ARM loop would leave those costs intact.

**Follow-up.** First measure managed JIT transitions by separating packet
construction, root publication, argument windows, helper dispatch and
fault reconstruction on getters, option producers and callbacks. Preserve
the fixed meaning of ordinary calls. Explore extending the shared proof
only where a normal and a failing continuation both have independent
oracles. Require estimates of code growth, retained bytes, compile cost
and actual hit counts before expanding to arbitrary CFGs or speculative
guards. Keep CM06 open for dense analysis and repeated module preparation.
Retain the portable Rust path and measure on Windows and Linux before
considering platform kernels. No measured need to change the language.

**Layout limits.** On a 64-bit host an Option of Node or an array uses
one immediate for None and otherwise the original rooted edge. A
single-payload user sum with extra empty cases behaves the same way.
Option of String, function and interface as well as user sums around
such values retain one traced carrier on the occupied arm. Their payloads
have separate storage or dispatch and lease behavior. No evidence here
establishes a material gain from expanding their eligibility. In
Option of Option of either Node or i32 the inner alternative can be
immediate. A boxed outer Some keeps it distinct from the outer None.
User sums with a nested sum follow the same rule. Scalar Result branches
fit if all payloads satisfy the scalar rule. With two reference-bearing
alternatives there is no unique implicit ordinal. Nothing here establishes
zero propagation cost or a different public identity rule.

**Cost of the design.** Compare `7e0acd701` to `c313ad10e` using
the structure checker's lexical Rust parser. Blank comment ranges,
strip outer whitespace and compare remaining lines per file with
SequenceMatcher and autojunk disabled. Count tests.rs and tests/
files separately. Production-file estimate +1,574 / −329 effective
lines, test files +747 / −97. Mixed files stay with their owner.
Fixtures +251 / −12 raw lines. ARM assembly +20 / −1, including
comments. Two new internal unsafe functions centralize variant reads.
The production patch has twelve added and seven removed lines containing
an unsafe block start, including rewrites. No new raw slot encoding,
FFI dependency or globally disabled check.

On this host the [drive loop](../crates/kagari-runtime/src/vm/dispatch.rs)
measured by adjacent text symbols is 17,128 → 17,132 B. Static SP
operands 295 → 314, branch-with-link sites 62 → 63, indirect jumps
five in both. Whole worker Mach-O __TEXT 19,415,040 → 19,431,424 B
including alignment and read-only data. These are not dynamic instruction
counts. The VM's prepared record remains 12 B. No new frame field.
Measuring the old header with the same field types next to B gives
376 → 400 B per prepared function. An optional summary and optional
action each occupy 24 B at their respective stages. A receiver proof
is 12 B per known origin before link. An optional closure site occupies
16 vs 8 B in a table allocated only in functions with closure calls.
An interface call occupies 24 vs 8 B. No new public IR or pass in the
Release MIR sequence. The verifier adds bounded expression and receiver
analysis. The linker discards the call eligibility bitmap.

The three largest debts are duplicated checked scalar execution between
backends, the retained general ABI for effectful operations and the
dense analysis bound. The first keeps genuine backend-specific lowering.
The second preserves checked state transfer while the native tier has no
general managed register map. Neither justifies another execution stream.
The independent [cost comparison](performance-baseline.md#oc10-independent-pairing)
and [work counts](performance-baseline.md#oc10-work-and-storage)
show why wholesale expansion is not a prerequisite for useful gains.

**Independent closeout.** An additional read-only review of the
[allocator](../crates/kagari-runtime/src/heap/arrays.rs) confirmed
that even an empty array has a header. Element vacancy cannot become
an exposed value. The recursive array and the Guard branch probes
test distinct boundaries. VM, DTO and Native consume the same storage
choice. No outstanding local integration error. CI owns full workspace,
feature and platform suites, especially Windows x64 and actual AOT,
Linux and 32-bit carriers. Machine evidence is specific to macOS
ARM64. Keep the reproducible workload, checks, assumptions and negative
findings in this plan and the [measurements](performance-baseline.md#oc10-integrated-comparison).
No publication, protocol version bump or product compatibility promise.

#### One update from source to a register

Extract [step and step_call](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
with `__N__ = 50003`. The small Core translation unit includes
`use core::cmp::PartialOrd;` and main returning step_call(). Print the
typed module at entry to the Release passes and just before final local
verification. The assembly and KBC excerpts below are from the full
matched product. Function IDs are local to each compilation.

```text
fn step(x: i32) -> i32 { x + 1 }

pub fn step_call() -> i32 {
    var state = 0;
    var i = 0;
    while i < 50003 {
        state = step(state);
        i += 1;
    }
    state
}
```

Abbreviated MIR with the observed temp numbers. All numeric values are
I32. Comparisons produce Bool. The callee keeps LoadLocal 0, LoadConst 1,
Binary Add and Return. The emitter can combine the last constant use
with the checked operation. The caller changes more substantially.

```text
before, bb2 of four blocks
  t5 = LoadLocal 0
  t6 = Call Function(0), t5
  StoreLocal 0, t6
  t7 = 1
  t8 = LoadLocal 1
  t9 = CheckedAdd(t8, t7)
  StoreLocal 1, t9
  jump bb1

after, three blocks
  bb0    t0 = 0, t3 = 50003, t7 = 1, t4 = Lt(t0,t3)
         branch t4, bb1(t0,t0), bb2(t0)
  bb1(t11,t5)
         t6 = Call Function(0), t11
         t9 = CheckedAdd(t5,t7)
         t13 = Lt(t9,t3)
         branch t13, bb1(t6,t9), bb2(t6)
  bb2(t8)
         return t8
```

No mutable local loads in the hot caller. Block parameters carry both
values in parallel. The call is still an ordinary call with an origin.
The [emitter](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs)
assigns four scalar locals and one outgoing slot to body 261. No refs.
Body 255 uses two scalar locals. Caller 12 instructions in 15 words,
callee two in two. Selected instructions from kg inspect follow.

```text
261.0005 MoveToOutScalar a=4, b=3
261.0006 CallDirect refs=0, scalars=4, result=scalar[2], target=255
261.0008 AddI32Imm dst=0, lhs=0, imm=1
261.0009 JumpIfLtI32 lhs=0, rhs=1, invert=true, +4
261.0011 MoveScalar a=3, b=2
261.0012 JumpBack -7
255.0000 AddI32Imm dst=1, lhs=0, imm=1
255.0001 ReturnScalar a=1
```

The verifier infers AddI32(Param(0), Immediate(1)), depth 1, ends
[0,2]. Relocation marks the call InlineCall with a stable slot. The
VM reads staged s4, admits the two slots starting there, returns to s2
and continues at word 8. The JIT can defer the stage itself. Below are
actual CLIF lines from the [native experiment](#oc09-native-projection-and-eligibility),
omitting intermediate comparisons and definitions. v22 combines the
capacity checks and v28 tests no overflow. On the cold arm v35 is 6.

```text
v16 = load.i32 notrap aligned v0+56
v19 = load.i32 notrap aligned v0+60
v25, v26 = sadd_overflow v23, v24
v29 = band v22, v28
brif v29, block8, block9
block8:
    jump block10(v52, v25)
block9 cold:
    v31 = sextend.i64 v30
    v32 = stack_addr.i64 ss0
    store notrap v31, v32
    ...
    v36 = call_indirect.i64 sig0, v5(v4, v35, v33, v34)
```

The corresponding ARM64 text has `adds w0, w7, w0` at +0x64.
The cold call through x20 is at +0x11c. The callee's own code and
original call coordinates still exist for recovery and retained images.
This is where the two consumers of one summary diverge.

## IE14–IE23 Inlining, reload and abstraction costs

Authorized on 2026-12-14, starting at clean `b509dba64` on Apple M1 Max.
Autonomous research, reversible experiments and verified phase commits are
in scope. No publication, changes to public semantics or weakening of
validation. Keep the full interpreter as the semantic reference. Separate
fixed-target upper bounds from candidates preserving all contracts.

| Phase | Question and evidence required |
| --- | --- |
| IE14 | Freeze the actual worker. Measure official live VM/Lua pairs and internal costs with independent oracles, separate counters and native route checks. |
| IE15 | Measure call removal vs subsequent optimization on small functions and hot algorithms. Check actual MIR, KBC, code and storage. |
| IE16 | Compare image isolation with dependencies, guards, stable operations and mixed-age specialization. Execute old closure 11 → 12 vs new 102, retained tasks, conflict and adoption cases. Measure staged update, retention and release. |
| IE17 | Separate physical work from logical depth, scratch limits, origins, cancellation, GC and cleanup. Preserve effect order on failure. |
| IE18 | Compare typed MIR, verified linked operations and Cranelift call lowering. Measure a bounded real candidate against the simpler alternatives. |
| IE19 | Recount remaining moves. Compare destination constraints, windows and consumer strategies. Distinguish physical capacity, accessible extent and live roots. |
| IE20 | Compare type-directed reference projection and private temporary elimination. Audit identity, providers, nesting and allocation observability. |
| IE21 | Attribute Std collections, Buffer, Guard, Native leaves and higher-order calls separately from SOM. |
| IE22 | Reassess portable execution, ARM64 handoffs and byte conversions. Compare platform maintenance models. Windows execution needs a Windows host. |
| IE23 | Test interactions, remove superseded paths, independently review the result, rerun official and paired controls and publish limits and remaining decisions. |

Use [benchmark controls](../benchmarks/README.md) and the
[local acceptance rules](../AGENTS.md) at implementation checkpoints.
One timing job at a time, no concurrent builds. Escalate targeted tests
to all development workloads and independent alternating full VM workers
before adopting substantial changes. Only full official 14-case live pairs
support a Lua aggregate. The stretch range of 1.10–1.20× is a diagnostic.
Close on measured diminishing returns or a concrete contract boundary.
Keep compiler, verification, linking, adoption, first use, steady execution
and memory evidence separate. Full workspace tests and platform matrices
stay with CI.

### IE14 starting boundaries

For `sum(p) = add(p.x, p.y)`, MIR release promotion, copies, memory,
CFG, CSE and LICM run within a body before dead cleanup and fresh
verification. Compact fixes the parameter prefix per bank and allocates
temporaries from live intervals. Two independently verified outgoing
writes survive. The linker maps the named target to a stable slot. The
actor selects the body, checks admission and reuses outgoing storage as
the callee prefix. A retained caller can have a different lease from
that selection. The native projection also calls back through Runtime.
Inlining before verification would lose the ordinary edge unless the
product retained equivalent evidence. Start with controls that expose
all three costs and keep an unmodified executable for later pairing.

The [control](performance-baseline.md#ie14-m1-max-controls-2026-12-14)
scored 1.0441×. The new micro group shares the existing runner,
Rust oracles, fixture hashes, precompilation, native probes and reports.
Fifty thousand and three increments cost 3.21 ns each in the flat loop
vs 25.33 with a direct helper, 0.73 vs 103.95 under actual JIT.
The direct caller has four scalar locals. Word 5 stages s3 into s4,
word 6 calls the two-instruction body returning into s2 and the loop
copies s2 back to s3. Inspect the loop shape as well as each removed
call. IE15 will vary argument copies and reoptimization independently.

New cases pass check, native and observed runs. The Python harness tests
initially expected 37 images. Replace stale totals with exact workload
and image membership including the one shared forms module. All five
matched tests then passed, other selected harness tests passed with two
skips. Structure, format, fixture format, workspace Clippy and diff
passed. No new Rust imports, unsafe, state in production or ABI changes.
Use separate diagnostic builds for roots, GC and generated instructions.

### Primary sources for the IE15–IE20 experiments

#### IE15–IE18 source checks for inlining and invalidation

The probes below distinguish hypotheses. These mechanisms alone establish no
Kagari speedup.

**HotSpot, OpenJDK 25 build 36**

- C1 [GraphBuilder::try_inline](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/c1/c1_GraphBuilder.cpp#L3493-L3545)
  tries intrinsics before [full expansion](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/c1/c1_GraphBuilder.cpp#L3854-L3916).
  Depth, recurrence and size bound compiler work. C2's compilation-local
  [InlineTree](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/bytecodeInfo.cpp#L41-L101)
  associates each edge with a caller bytecode index (BCI) and charges ancestors.
  [Frequent sites](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/bytecodeInfo.cpp#L155-L189)
  and some constructors or iterator producers with escape analysis can earn
  larger budgets. [Expansion](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/bytecodeInfo.cpp#L361-L480)
  also considers accessors, graph growth and indirect recursion. For eager
  Kagari linking, start with finite direct leaves. Compare identical-size
  targets on hot and cold edges, measuring link work as well as removed calls.
- [MethodData receiver counts](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/oops/methodData.hpp#L1151-L1276)
  inform [Compile::call_generator](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L109-L169).
  [Predicted receivers](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L262-L367)
  need a miss path. Class hierarchy analysis can depend on a unique implementor
  and method, yet still guard the incoming value. Dynamic class loading can
  invalidate those assumptions via [class dependencies](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/codeCache.cpp#L1225-L1239).
  [LibraryCallKit](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/library_call.cpp#L221-L286)
  instead recognizes VM-defined operations such as checked addition. Compare a
  linked leaf against two alternating receivers. An exact declaration does
  not freeze an ordinary Kagari body or identify a dynamic receiver.
- The code cache owns compiled methods (nmethods). [JVMTI redefinition](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/prims/jvmtiRedefineClasses.cpp#L4071-L4103)
  at a safepoint marks broadly if dependencies are incomplete. With coverage,
  the [cache scan](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/codeCache.cpp#L1297-L1332)
  still visits nmethods and selects those with old method metadata. This is
  distinct from a reverse graph for every edge. [Closing entry](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/nmethod.cpp#L2004-L2070),
  [walking threads to deoptimize](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/runtime/deoptimization.cpp#L1061-L1074)
  and [reclaiming code](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/nmethod.cpp#L2091-L2171)
  are separate. [OSR](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/compiler/compilationPolicy.cpp#L1484-L1522)
  compiles a loop entry at a specific BCI to change tiers during a long run.
  Kagari can let an active synchronous chain finish on its adopted image.
  Compare changing a shared helper with changing a cold leaf, retaining A
  during B. Check that A's closure under B selects A's canonical body and
  calls B's helper. Preserve cumulative generic demand before expansion.
- C2 [JVMState](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/callnode.hpp#L200-L223)
  links inlined scopes and locates locals, stack, monitors and scalarized
  fields. [Code emission](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/output.cpp#L1001-L1050)
  records physical GC maps and [logical scopes](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/output.cpp#L1196-L1224).
  [ScopeDesc](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/code/scopeDesc.cpp#L163-L191)
  decodes the chain on demand. [Exception routing](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/runtime/sharedRuntime.cpp#L756-L808)
  walks senders by BCI and depth. For a non-suspending Kagari divide, test
  whether a cold callee PC plus caller site suffices for faults. Use canonical
  calls under observation or insufficient frame and bank headroom. Verify
  conditional overflow after a committed effect.
- [ConnectionGraph](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/escape.cpp#L284-L321)
  separates escape from scalar replaceability. [Macro expansion](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/macro.cpp#L1058-L1100)
  checks uses and [describes scalarized objects](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/macro.cpp#L746-L783)
  at safepoints. [Frame reconstruction](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/runtime/deoptimization.cpp#L542-L577)
  can itself encounter allocation failure. Compare immediate match with storage
  into an escaping field under bounded heap and forced collection. Kagari also
  has admission and GC timing obligations at the original allocation.

**V8 13.8.258.6**

- [FeedbackNexus](https://github.com/v8/v8/blob/13.8.258.6/src/objects/feedback-vector.cc#L1130-L1176)
  records property IC map/handler feedback. TurboFan [pins bytecode and
  rechecks feedback](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-inlining-heuristic.cc#L75-L117),
  [budgets small sites separately](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-inlining-heuristic.cc#L289-L330)
  and [splices arguments, effects, control, FrameState and exceptions](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-inlining.cc#L123-L184).
  [MaglevGraphBuilder](https://github.com/v8/v8/blob/13.8.258.6/src/maglev/maglev-graph-builder.cc#L8565-L8694)
  rejects direct recursion and applies a hard depth limit even to eager small
  calls. Compare a bounded straight-line expansion with a full CFG splice.
- [Call feedback](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-call-reducer.cc#L4766-L4818)
  predicts the target. An incoming argument can change without mutating any
  shared metadata, so the specialization checks identity or closure feedback
  cell. [MapInference](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/map-inference.cc#L109-L138)
  can instead rely on a tracked stable map or emit map checks. On the cold path
  [CompilationDependencies::Commit](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/compilation-dependencies.cc#L1456-L1478)
  revalidates before installation. [Weak code wrappers](https://github.com/v8/v8/blob/13.8.258.6/src/objects/dependent-code.cc#L64-L101)
  let objects [invalidate dependency groups](https://github.com/v8/v8/blob/13.8.258.6/src/objects/dependent-code.cc#L135-L182)
  without keeping dead code alive. [With leaptiering](https://github.com/v8/v8/blob/13.8.258.6/src/objects/code-inl.h#L521-L579)
  marking redirects a still-matching dispatch entry. Kagari can test an
  immutable image instead of installing reverse links. Alternate closure
  captures and bodies under one image to expose any unjustified substitution.
- [Array.forEach lowering](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-call-reducer.cc#L1542-L1603)
  checkpoints index k for eager failure before the callback and k+1 for lazy
  deoptimization on return. [Stack patching](https://github.com/v8/v8/blob/13.8.258.6/src/deoptimizer/deoptimizer.cc#L353-L405)
  directs marked activations to a trampoline. [Reconstruction](https://github.com/v8/v8/blob/13.8.258.6/src/deoptimizer/deoptimizer.cc#L1989-L2012)
  preserves returned values. [EscapeAnalysisReducer](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/escape-analysis-reducer.cc#L136-L200)
  represents virtual fields and repeated object IDs in deopt state.
  [Generic lowering](https://github.com/v8/v8/blob/13.8.258.6/src/compiler/js-generic-lowering.cc#L89-L129)
  distinguishes builtin descriptors from runtime C entry. Keep Kagari
  callback and suspension continuations canonical until there is a measured
  reason to reconstruct them. Test a callback that commits once, reenters,
  then fails. Separately isolate a linked non-reentrant leaf.

#### IE16–IE18 — Ownership lessons from CoreCLR and BEAM

**CoreCLR, [dotnet/runtime v10.0.0](https://github.com/dotnet/runtime/tree/v10.0.0/src/coreclr)
(`60629d14374c`).** Distinguish three protocols before borrowing any of them.

- During [tier promotion](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/tieredcompilation.cpp#L252-L326)
  the manager attaches a pending `NativeCodeVersion` to one IL version.
  Call counting and optional instrumentation buy profile data. Hot ReadyToRun
  code can go to instrumented Tier 1 to avoid falling back to unoptimized code.
  The worker compiles off the calling path.
  [SetActiveNativeCodeVersion](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/codeversion.cpp#L1037-L1066)
  changes that parent's active child but only publishes its entry if the IL
  parent is active. Test a late worker result against the original image
  identity. An unchanged function name says nothing about its inlined callees.
- Profiler [ReJIT with inliners](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/rejit.cpp#L543-L594)
  can batch affected code versions. The block-inlining flag triggers both
  [ReadyToRun map and JIT lookups](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/rejit.cpp#L712-L848).
  With tracking enabled, [successful inline reports](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/jitinterface.cpp#L8099-L8106)
  record the final compiled root even for nested inlinees.
  The [module's map](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/inlinetracking.cpp#L737-L795)
  deduplicates under a lock and associates inliners with their loader allocator.
  This moves discovery out of each call. For a future incremental Kagari
  experiment, count distinct roots containing a changed leaf versus a cold
  edit. Preserve concrete application, layout and provider dependencies.
- [Hot Reload via ApplyUpdate](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/assemblynative.cpp#L1369-L1408)
  uses Edit and Continue (EnC). The [module](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/encee.cpp#L199-L253)
  copies delta IL into loader memory and updates method definitions.
  [UpdateMethod](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/encee.cpp#L357-L392)
  resets stable entries for future calls, walking loaded generic instantiations.
  CoreCLR [excludes EnC, collectible and dynamic methods](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/codeversion.cpp#L2107-L2121)
  from the version manager above. [canInline](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/jitinterface.cpp#L7803-L7817)
  rejects debuggable callees. Resetting an entry alone could never repair
  already copied code. Kagari can instead bind that copy to an immutable
  execution environment and select canonical code for retained bodies.

RyuJIT separates eligibility from profitability. A root [InlineStrategy](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/inline.cpp#L887-L943)
limits depth and estimates compilation effort. The [default policy](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/inlinepolicy.cpp#L912-L940)
compares native size with displaced call cost times a multiplier.
[ProfilePolicy](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/inlinepolicy.cpp#L3111-L3191)
weights estimated instructions saved per extra byte by frequency.
For a guessed receiver it can [spill effectful arguments before testing](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/indirectcalltransformer.cpp#L600-L733)
and [retain the indirect call on misses](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/indirectcalltransformer.cpp#L1172-L1221).
[Generic sharing](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/vm/generics.cpp#L27-L56)
canonicalizes reference arguments where enabled. [Physical promotion](https://github.com/dotnet/runtime/blob/v10.0.0/src/coreclr/jit/promotion.cpp#L5-L32)
splits eligible struct locals and reconciles aggregate accesses with reads
and writebacks. For Kagari, try bounded concrete leaves, count growth and moves,
change the receiver on the second call, and require a separate nonescape,
identity and allocation proof for GC objects.

**BEAM, [Erlang/OTP 28.0](https://github.com/erlang/otp/tree/OTP-28.0/erts/emulator/beam)
(`9e6f6742c4d9`, interpreter path).** [Each module](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/module.h#L30-L53)
holds current and old versions. Separately, [three global table indices](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/code_ix.h#L30-L50)
allow staging without immediately overwriting entries still in use by builtins.
[Commit](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/code_ix.c#L102-L154)
rotates the active index. The [loader](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/beam_load.c#L410-L486)
rewrites generic instruction windows, including [light builtin selection and
move-to-X0 plus external call](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/emu/ops.tab#L912-L943),
and [patches imports to exports](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/emu/emu_load.c#L605-L624).
[Local dispatch](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/emu/macros.tab#L175-L220)
uses a relative target. External calls consult the active export address,
so [local recursion can stay old](https://github.com/erlang/otp/blob/OTP-28.0/system/doc/reference_manual/code_loading.md#L78-L119).
[Soft purge](https://github.com/erlang/otp/blob/OTP-28.0/erts/preloaded/src/erts_code_purger.erl#L107-L195)
can abort if processes remain in old code. Hard purge can kill them before
[code reclamation](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/beam_bif_load.c#L2200-L2238).

Kagari selects even ordinary recursion in the actor's adopted image. Preserve
the selected outer body across A → B → C, hold another actor in A, and verify
that each actor's inner helper observes its own adopted version. Release the
last lease and test reclamation. Borrow cold operation selection for proven
runtime leaves, keeping script wrappers replaceable and observable.

#### IE15–IE20 source comparison for typed expansion and placement

Reference releases are Rust 1.90.0 and LLVM 20.1.8. These are design
comparisons, separate from the worker toolchain. The passes below own
compile-time facts about a particular body or module. They rewrite the IR
and update or discard analyses as it changes. The running program pays for
surviving instructions and storage. Neither compiler supplies Kagari's
runtime rule for selecting a current callee from a retained body.

**Inline legality and cost.** rustc's [resolve_callsite and try_inlining](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/inline.rs#L545-L709)
resolve a direct instance, check definition history (including recursion
through different type arguments), normalize the cloned MIR and check the
signature. [NormalInliner](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/inline.rs#L352-L490)
tightens growth beyond its depth limits, visits reachable callee blocks and
accounts for concrete drop requirements. [inline_call](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/inline.rs#L850-L939)
isolates a return edge that could have other predecessors and stabilizes an
indexed destination against mutation. It [reuses moved temporaries](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/inline.rs#L1111-L1136)
and [attaches callee scopes to the call site](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/inline.rs#L1237-L1257).
Kagari can map already evaluated SSA inputs, preserve success-only assignment
and record a cold pair of source PCs for a leaf. Recursion bounds constrain
compilation. Stack overflow, scratch admission and cancellation still belong
at the original logical call or require an entry proof with canonical fallback.
Try a conditional division after a committed write at the depth limit.

LLVM's [CGSCC InlinerPass](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/Inliner.cpp#L333-L408)
asks an advisor, invokes InlineFunction and queues exposed sites with history.
It [updates the call graph and invalidates caller analyses](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/Inliner.cpp#L489-L529)
including protection against repeated recursive component splits.
[CallAnalyzer](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/InlineCost.cpp#L2737-L2854)
seeds actual constants, identifies stack arguments amenable to splitting and
skips provably dead successors. [Thresholds](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/InlineCost.cpp#L1923-L2012)
can reflect hot and cold sites. [FunctionSpecializer](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/FunctionSpecialization.cpp#L745-L811)
can instead budget [internal clones for constant arguments](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/IPO/FunctionSpecialization.cpp#L1037-L1058),
redirect matching calls and propagate facts. This leaves a call and differs
from type monomorphization. Compare a fixed flag and a variable flag with
identical leaf size, counting live blocks and frame transitions. Start with
bounded expansion inside one adopted image. Keep canonical target obligations
even when every local call vanishes.

**What expansion exposes.** [InstCombine](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/InstCombine/InstructionCombining.cpp#L5126-L5156)
removes dead chains on a worklist. [GVN's processLoad](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/GVN.cpp#L2170-L2218)
checks memory dependence and availability. [AAResults](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Analysis/AliasAnalysis.cpp#L211-L253)
refines possible call reads and writes by location. [LICM](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/LICM.cpp#L915-L922)
also needs [execution safety](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/LICM.cpp#L1788-L1811)
and checks [memory clobbers](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/LICM.cpp#L1173-L1203).
Compare two getters before and after expansion, then insert an alias store
or a callback. Kagari's [memory pass](../crates/kagari-mir/src/passes/memory.rs)
kills field classes on stores and facts across calls. Expanding a getter
before that pass can expose equal reads. A readonly path permits writes via
another alias. A checked operation on an untaken edge cannot trap early.

**Temporary objects.** rustc's [escape visitor](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs#L65-L149)
excludes arguments, return storage, enums and unions. It [flattens eligible fields](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs#L186-L212)
into typed locals. LLVM [SROA](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/SROA.cpp#L5591-L5628)
partitions stack storage by use, stopping on escape or restricting read-only
escape to forwarding. [Promotion](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Scalar/SROA.cpp#L5696-L5709)
sends eligible slices to mem2reg, which [restricts address uses](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/PromoteMemoryToRegister.cpp#L66-L103)
and [uses live-in blocks, dominance frontiers and renaming](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/Transforms/Utils/PromoteMemoryToRegister.cpp#L826-L873)
for general SSA joins. Kagari already [elides projected scalar constructors](../crates/kagari-mir/src/passes/memory/constructors.rs)
through single-predecessor arms. Compare local and returned-then-matched
values, retaining controls for escaping objects, a shared mutation, quota
failure and debug stops. A managed allocation hidden behind a helper needs
Kagari's proof of admissibility, identity, effects and surviving roots.

**Destination and ABI.** rustc's [DestinationPropagation](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dest_prop.rs#L151-L237)
is gated at MIR opt level 3 in this release. It considers [same-type unborrowed locals](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dest_prop.rs#L718-L798),
rejects [conflicting writes](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dest_prop.rs#L452-L535)
and unions live intervals after merging. LLVM's [CCState](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/CodeGen/CallingConvLower.cpp#L82-L178)
applies target assignment rules to inputs and results. Its [register coalescer](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/CodeGen/RegisterCoalescer.cpp#L3661-L3691)
resolves conflicts between live values before joining intervals. [Greedy allocation](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.8/llvm/lib/CodeGen/RegAllocGreedy.cpp#L2422-L2516)
may evict, split or spill. Kagari can constrain a last-use producer to a
typed outgoing destination without implementing machine allocation. In
`f(x.a, g(x.b), x.c)`, the inner call consumes staging. Keep the first
snapshot across it. Try direct placement of the last field, checking
[per-slot definite writes and possible dirtiness](../crates/kagari-bytecode/src/verify/flow.rs#L112-L147)
at joins. In [native lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs),
passing addresses of staged arguments and result storage to an indirect
helper makes that storage visible. Expand an eligible scalar leaf before
staging, then inspect generated calls, spills and stack traffic.

**Niches.** [Rust layout selection](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L640-L706)
reserves invalid scalar states and checks other variants fit. It [compares size and remaining niches](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L1114-L1131),
preferring an explicit tag on a tie. [Option guarantees](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/option.rs#L119-L157)
cover selected types. In [GcSlot](../crates/kagari-runtime/src/heap/storage.rs#L237-L293)
null already means empty storage. On 64-bit targets test an existing empty
immediate against an unchanged non-null object pointer only when the linked
concrete layout proves disjoint states. A pointer alone cannot tell a reader
whether it carries a Node or Some(Node). Require the exact type at every
projection and boundary, preserve that layout across reload, and box nested
cases lacking a proof. Distinguish None, Some(None), Some(Some(node)) and
an empty Buffer slot through collection and retained access.

### IE15 Fixed-target experiments

**Upper bounds only.** Keep canonical KBC for every production installation.
The experimental builds below deliberately froze some current calls. Their
source spans describe the caller and their stack limit and cancellation
behavior would be wrong for production. No such artifact is a reload
candidate. All still passed the independent verifier before timing.

Use the [IE14 environment](performance-baseline.md#ie14-m1-max-controls-2026-12-14).
After normal Release dead cleanup, take a snapshot of one-block, returning,
non-recursive direct leaves with ordinary parameter reads, constants, moves,
scalar operations, aggregate reads/writes or construction. Require ordinary
carriers and a matching concrete function, at most 18 instructions. Replace
a call with cloned operations and fresh typed temporaries. Return the SSA
value through a move. Repeat at most four waves. Reverify MIR, emit, verify
and link on every path. Three variants isolate different opportunities.

1. **Copy** each loaded argument into a local temporary. This removes
   physical calls but still pays for copies including result assignment.
2. **Alias** immutable inputs to the caller's already evaluated temporaries.
3. **Reopt** also repeat the existing Release passes after expansion.
   This exposes the result copy, loop rotation and physical slot choices.

In the controlled run the worker loaded each variant's own KBC. Two
processes per variant in mirrored A B C D D C B A order, reversed case
order in the second half, separate backend probes, otherwise the IE14
micro sampling. All probes exclusively used the requested engine.
VM / JIT ns per operation. No Lua aggregate.

| Loop | A unchanged | B copy | C alias | D reopt |
|---|---:|---:|---:|---:|
| step_flat | 3.17/0.73 | 3.25/0.73 | 3.25/0.74 | 3.17/0.84 |
| step_call | 24.72/103.85 | 8.99/0.94 | 7.62/0.79 | 3.20/0.83 |
| step_generic | 25.99/103.74 | 8.97/0.94 | 7.61/0.79 | 3.18/0.84 |
| step_forward | 86.16/415.53 | 15.02/0.75 | 11.78/0.94 | 3.21/0.80 |
| field_direct | 5.44/57.78 | 5.42/80.16 | 5.35/56.80 | 5.37/56.48 |
| field_getter | 27.90/160.60 | 9.33/68.88 | 9.09/56.79 | 5.36/56.65 |
| field_methods | 48.45/283.85 | 11.10/81.93 | 9.06/56.72 | 5.38/56.75 |
| option_chain | 86.42/358.46 | 86.82/357.90 | 86.10/358.18 | 86.09/357.08 |
| result_chain | 93.81/383.83 | 95.55/389.55 | 93.19/380.89 | 93.30/380.04 |
| vec_get | 135.41/632.50 | 135.25/630.04 | 135.20/630.57 | 138.52/641.13 |
| vec_push_pop | 351.27/1729.65 | 349.14/1728.54 | 348.49/1717.64 | 347.47/1717.53 |
| vec_each | 246.66/1137.79 | 246.81/1139.09 | 247.72/1141.49 | 245.09/1128.66 |

In the optimized input MIR, step_call's loop parameters t11 and t5
carry state and index. The call to instance 0 defines t6 from t11.
In D, Add(t11, t7) defines t15 with t7 the hoisted one. Both increments
still execute. Step_call dispatches 400,030 / 350,027 / 300,024 / 100,012
instructions. Ordinary moves 50,004 / 150,010 / 100,007 / 1. All expanded
forms remove 50,003 outgoing moves and 50,003 of 50,005 frames, leaving
the wrapper call. Only D emits 50,003 counted steps. A → B saves about
15.7 ns including frame transitions, returns, register rebinding and
segment breaks. B → C saves another 1.37 ns. C → D saves 4.42 ns.
None is a pure cycle cost for one opcode. With getter, the direct call
disappears but 50,003 field reads survive **even in D**. B increases
dispatches from 350,031 to 450,035 yet beats A.

**Compilation control.** Rebuild those twelve micro products in fresh
processes A D D A with the same experimental Release compiler, one
process per set, no KBC reuse. Check each byte against the timed inputs.
Cumulative source-to-artifact ms A 4,081/4,053 vs D 4,109/4,054.
Process maximum resident bytes from `/usr/bin/time -l` A
111,935,488/110,690,304 vs D 112,607,232/110,985,216. D also logs
copied edges. Preparation sums in the earlier mirrored VM run
635/620 vs 620/616 ms and link 95.84/92.15 vs 92.37/91.92 ms.
Total KBC bytes A–D 16,265,874 / 16,327,880 / 16,306,296 / 16,235,080,
including repeated libraries. No large cost on these small inputs.
Do not extrapolate to CFG expansion, which hit the work bound and
grew some algorithm products materially, or to retained heap.

Separate diagnostic builds counted successful class/individual object
reservations, GC entry, argument gap and reference tail fills, and
non-stepping Rust dispatches following the segment. No collections or
new string blocks in these entries. Totals include wrapper and setup.
For a successful no-tail loop, canonical dispatch count minus these
Rust steps gives completed segment instructions. The stop fetch hands
the same operation back to Rust. Do not count a stop as two commits.

| A | Managed objects | Reference slots filled | Rust steps |
|---|---:|---:|---:|
| step_flat / step_call / step_forward | 0 | 0 | 3 / 100009 / 400027 |
| field_direct / field_getter / field_methods | 1 | 1 / 50005 / 100008 | 4 / 100010 / 200016 |
| option_chain / result_chain | 0 | 150010 | 375027 / 400028 |
| closure_captured_read | 1 | 1 | 100010 |
| array_index / buffer_read | 1 | 1 / 50011 | 50004 / 100012 |
| vec_index / vec_get | 4 | 300051 / 500052 | 400030 / 600030 |
| vec_iter / vec_each | 6254 / 6256 | 606303 / 787557 | 712530 / 925033 |
| vec_push_pop | 5 | 1150032 | 1500023 |

Step_call and step_forward both fall to three Rust steps in B–D.
Field_getter D has one object, one fill and four Rust steps.
Inspecting Cranelift text for the same loop in the 50,000-item module
shows 220 / 128 / 124 / 108 bytes. A saves FP/LR and six registers,
reserves 16 more bytes, loads the helper from context+16, stages at SP,
uses BLR and reloads at SP+8. D keeps both accumulators in registers
with ADDS and overflow branches, no stack or helper call. This experiment
changes the loop body before CLIF. IE18 isolates the ABI.

**Algorithm screen.** Same worker A from IE14 for every KBC. All 14
development inputs, one warmup, three calibrated 40 ms samples, grouped
processes in the same mirrored order. Times exclude setup. Copy vs alias
vs reopt changed elapsed GM by −6.14%, −7.10%, −7.58%.

**Why broaden the experiment?** The leaf form removed Permute swap
(−38.28% elapsed after reoptimization) and Queens set_row_column
(−10.96%) but could not enter the short-circuit test, List traversal,
Towers push/pop or Option/Result propagation. The next prototype splits
the caller at each accepted direct edge. Copy blocks with fresh IDs,
map each parameter load to an evaluated argument, rename SSA values and
edge tuples and route returns to a continuation block parameter. This
preserves conditional execution within the experiment. At most three
waves, 24 callee blocks and 64 operations including terminators.
Skip large callers above 128 blocks or 1,000 temporaries. Run Release
cleanup once after expansion. Exclude recursion, non-parameter local
storage and unsupported carriers. The first version repeated all passes
per wave and hit CD's million-unit work limit. Leave the limit intact.

A separate failure affected even Sieve. Emitting an inherited iterator
default method with a concrete next implementation copied private field
reads into the wrong lexical scope. The independent [field verifier](../crates/kagari-bytecode/src/verify/structure/aggregates.rs)
rejected `struct field read access`. Requiring equal placement modules,
even excluding imported local origins, still failed. [Authored scope](../crates/kagari-bytecode/src/catalog/graph.rs)
also follows inherited methods. For this screen exclude modules with
interface tables as well as generated callers and imported origins.
Leave checks unchanged. This limits DeltaBlue, CD and Havlak coverage.
A real MIR optimizer would need authenticated scope for each copied
operation as well as demand preservation.

A second mirrored run compares initial, one-block reopt and CFG.
Elapsed change against A in that run, followed by KBC bytes including
the library. The last variant changes both policy and coverage.

| Case | Leaf | CFG | A bytes | Leaf bytes | CFG bytes |
|---|---:|---:|---:|---:|---:|
| sieve | -0.79% | -0.55% | 1287079 | 1287744 | 1321038 |
| mandelbrot | +1.54% | +0.33% | 1293071 | 1293809 | 1325971 |
| nbody | -0.06% | +0.07% | 1325925 | 1335032 | 1372421 |
| queens | -9.93% | -56.52% | 1296368 | 1297533 | 1330455 |
| permute | -37.49% | -38.37% | 1290506 | 1291441 | 1323691 |
| list | -0.17% | -16.81% | 1302792 | 1303530 | 1336996 |
| towers | -0.01% | -40.88% | 1301253 | 1301866 | 1344387 |
| bounce | -3.08% | -11.52% | 1324236 | 1326300 | 1384302 |
| storage | -9.09% | -10.37% | 1298964 | 1299381 | 1331631 |
| json | -0.40% | -24.34% | 1444458 | 1445768 | 1605591 |
| richards | -5.46% | -13.78% | 1347617 | 1349735 | 1389223 |
| deltablue | -5.90% | +0.22% | 1563900 | 1562866 | 1596800 |
| cd | -8.32% | +0.09% | 1706016 | 1715506 | 1738916 |
| havlak | -12.22% | -1.22% | 1586235 | 1588228 | 1619135 |

Elapsed GM −7.12% and −17.52% respectively. The CFG run copied
get_row_column, swap, is_shorter_than, both disk helpers and then
move_top_disk. NBody already does the pair arithmetic inside advance,
so expanding creation helpers hardly changes this run. With the same
CFG model, two additional processes at 50,003 items observe one script
frame instead of 100,008 and no direct calls for Option and Result.
Medians 45.26/144.32 and 51.88/167.15 ns VM/JIT respectively. The
loops still execute 75,005 MakeEnum and 125,007 variant tests each,
with 750,055 and 825,059 instructions. Object elimination and branch
simplification are distinct. The data motivate IE20.

**Decision.** Do not ship these passes. Link-local optimization can
use the already admitted callee and leave the original edge, lexical
scope, type applications, literal pool and retained target coverage
intact. Measure the cost of keeping those contracts next. MIR remains
the promising place to optimize across branches if a verified,
version-dependent implementation can be derived cheaply.

### IE16–IE17 Validity and frame controls

An installed slot identifies a declaration, not a body. Linking prepares
a complete immutable successor. Publication commits the checked image
and demands under one lock, then advances the epoch. The actor already
makes a single-image decision before outer execution. A newly selected
body can use implementation facts from that exact image. A parked body
rechecks lease identity on restore. Even a resumed caller underneath a
parked child can be old. Its continuation must have the original PC,
live masks and window. A stale sibling draft can have the same epoch,
so never key code by epoch alone.

| Mechanism | Implication for this runtime |
|---|---|
| A. Image-local expansion | Rebuild on every link. Reject selection across leases. Keep canonical calls for old computations, debugger and admission misses. No global invalidation walk. |
| B. Incremental dependencies | One hot edit can reach 21 other bodies in the control vs zero for cold. Savings require reusable code with compatible layout, constants, addresses, providers and transitive targets. A source hash or an old slot number proves none of them. |
| C. Guards | Reuse the active-frame distinction already checked for direct transfers. A version comparison inside every loop adds no fact during one synchronous chain. A dynamic value such as a closure could still change without publication. |
| D. Stable leaves | Checked numeric operations and standard residual branching can be selected statically. An ordinary private or monomorphic method can still change. Distinguish an installed Native operation from its replaceable Script wrapper. |
| E. Mixed-age specialization | A retained caller from A could be reoptimized for B. Keeping all such pairs makes retention depend on combinations of living versions. No measured demand for that cache. |
| F. Target-owned leaf | Derive a small executable summary per concrete target. Resolve through the already current slot. No copied target embedded in old code and no additional version choice. Compare with A before adding dependencies. |

Closing future entry and letting existing synchronous work finish suffice
for A. There is no arbitrary concurrent mid-frame image swap. No OSR,
machine state reconstruction or restart of an effectful prefix is
necessary. An optimizer must still handle actual failure at the logical
call. A maximum-depth estimate may select a simpler path, never raise
StackOverflow before earlier effects. Scratch admission accounts for
committed capacity including retained images and guard storage. A miss
can grow storage on the ordinary route.

Use the original calls under observation. Explicit Backtrace reads the
current physical stack, up to 128 frames. An ordinary fault reports its
own location. A leaf with no safepoints, suspension, callback, guard,
Native, explicit capture or reentry permits a narrower solution than a
full inline tree. On an uncommitted pure failure, run the original call
with intact inputs at its original PC. Never replay a committed store.
An effectful expansion instead needs precise callee origins and any
logical frames visible at boundaries. Poll each enabled call and taken
back edge. Preserve temporary references across every allocating step
and clear outgoing references before exposing the result.

**Executable controls before optimization.** The existing SDK typed
handle scenario now executes the exact closure sequence 11 in A, 12
for retained A after adoption and 102 for a fresh B closure. Its first
artifact has no source package. A Host callback publishes a successor,
observes 43 in a peer and reenters the outer actor at 42. Its next
external call sees 43. A weak lease check across four further publishes
distinguishes a lagging actor from skipped generations. One new failure
case warms both frames, commits a field increment, then optionally
calls divide. At depth one the untaken path succeeds, the taken path
reports the call site. With depth two division by zero reports the
callee expression. Each attempt increments exactly once and leaves
idle scratch. No changed production imports, storage, unsafe or ABI.

Local tests pass. Thirteen runtime library selections include these
limits and release checks, source positions, awaiting an old body,
queued and cold calls, cumulative generic demand, static recipes,
adoption failure, sibling conflict, failed and cancelled JIT preparation,
native exclusion, old AOT and current inner calls. Six SDK cases
(`--features jit,stdlib`, library and async_facade, artifact_features,
compact_composition, compact_jit) cover both generic closure origins,
Host reentry, retained typed values, 42/100 tasks with a retained
generic demand and actual JIT closure failure. Fixture formatting
checked. These establish the reference behavior. The optimized route
itself still needs a selection witness.
Structure, workspace Clippy, Rust formatting and diff checks passed.

### IE18 Native lowering controls

Use the IE14 machine, no simultaneous builds or timings, same Cargo
dependencies and optimized Rust harness. Load step_call and step_generic
from the verified count run. From entry follow two direct edges to a
no-argument scalar counting loop and its one-block, checked i32 add
leaf. Require one or two consecutive staged arguments, matching SSA
types and no other call, managed or effect sites. No function names or
addresses identify eligible operations. The SDK route uses the real
JIT. An isolated copy of Compact lowering instead fixes that target,
links exactly two functions in a private JITModule, runs at most two
generated frames on a 16 MiB thread and checks their combined reported
bound below 32 KiB. Reject polls and effects. Separate output, argument
and context storage live through entry. Finalized text is read within
its reported length while its module is alive. No foreign function
address survives the run. These prototypes do not install optimized
entries, implement dynamic stack admission, recover full location
chains or support updating the fixed edge.

Four independent process rounds in alternating order, four warmups and
eleven samples. ns per increment at 50,003 iterations. Batch one for
SDK, 64 for isolated code. Compare mechanism sizes, not nanosecond
differences across harnesses. One-argument caller text and Cranelift
frame-to-FP bytes exclude the separately emitted leaf and the 128 B
admission margin. Backtracking allocator throughout.

| Path | One | Two, generic | One at Speed | Caller B | Frame B |
|---|---:|---:|---:|---:|---:|
| Current SDK | 104.00 | 104.40 | untested | 220 from equivalent shim lowering | 64 |
| Same indirect ABI, fixed Rust shim | 4.61 | 4.27 | 4.62 | 220 | 64 |
| Direct generated call, packet on stack | 4.44 | 4.43 | 4.47 | 204 | 48 |
| Explicit CLIF inline, same packet | 2.66 | 2.23 | 1.47 | 208 | 16 |
| Direct Fast scalar call with status | 1.56 | 1.57 | 1.56 | 196 | 32 |
| Explicit CLIF inline, Fast | 0.99 | 1.04 | 0.98 | 132 | 0 |
| Expand scalar operation before CLIF | 0.77 | 0.73 | 0.94 | 124 | 0 |

The SDK probe observed 50,005 JIT and zero interpreted or AOT frames.
One-argument SDK medians span 103.88–104.65 ns, pre-CLIF 0.769–0.780.
On ARM64 the shim caller uses BLR x25 at +84, direct uses BL +80
to the actual resolved leaf, Fast BL +60. Default CLIF inlining removes
the branch but still writes and reads SP and SP+8 and updates the
context's return PC. Fast and pre-CLIF expansion remove the packet.
The isolated callee still has 64 B of text with ordinary ABI or 32 B
with Fast. Verify CLIF before and after rewriting. An injected first
addition overflow on both arities in all six isolated modes returns
the exact leaf trap PC without publishing an output or terminal PC.
The shim bypasses target selection, VM frames, roots and nested native
admission together. Its gain cannot be attributed to branch prediction.
Prefer typed substitution before staging. The isolated measurements
do not establish a reason to introduce tiering or change public ABI.

#### IE18 Cranelift and Wasmtime source comparison

The lock resolves Cranelift 0.137.1, Wasmtime source
`c307ec81de02852d815e9849f7c89d955c03c30d`, and regalloc2 0.15.2,
`2fe490bc9dda433f70c54f90f7633ed929f693d9` (published crate VCS records).
Kagari's [host ISA](../crates/kagari-codegen-cranelift/src/lib.rs) sets
PIC and libcall placement. Consequently even a release worker has Cranelift
[defaults](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/settings.rs#L486-L502)
of `opt_level=none` and backtracking allocation. [Context](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/context.rs#L131-L205)
removes unreachable blocks and constant phis, resolves aliases, and enables
the e-graph at higher levels. [JITModule::define_function_with_control_plane](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/jit/src/backend.rs#L464-L515)
compiles that function and saves relocations. Neither step requests inlining.

**Who supplies the target?** [Context::inline](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L36-L90)
requires an embedder policy, exact signature and valid callee CLIF. Its
[walker](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L143-L244)
ignores indirect calls and skips patchable ordinary calls. [Expansion](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/inline.rs#L356-L495)
splits blocks, maps entities, rewrites returns and carries supplied debug tags
and stack maps. Kagari's [projection](../crates/kagari-bytecode/src/native/jit.rs)
keeps the call PC. [Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
emits a context-loaded indirect Runtime callback with input and output
addresses. Even enabling Cranelift optimizations cannot give that callback
the semantics of a direct scalar leaf. Compare direct CLIF with the existing
stack ABI, then inline that CLIF. Repeat with scalar arguments and a checked
value/status pair. Finally splice the operation before emitting staging.

**Which copies remain?** Cranelift [gen_call_args](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs#L1814-L1873)
constrains register arguments and emits stack stores when needed.
[gen_call_info](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/abi.rs#L2131-L2161)
accounts for clobbers and defined results.
[Machine lowering](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/compile.rs#L25-L69)
selects Ion for backtracking. [Ion](https://github.com/bytecodealliance/regalloc2/blob/2fe490bc9dda433f70c54f90f7633ed929f693d9/src/ion/mod.rs#L83-L134)
computes liveness, merges bundles, allocates, handles spills and inserts
moves within a machine function. Inspect argument stores separately from
spills and callee saves. Explicit addressable staging survives as long as an
opaque call can consume it. Keep exact target and bank semantics in Kagari
and leave physical register assignment to Cranelift.

**Where should policy and lifetime live?** With inlining enabled,
[Wasmtime](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/compile.rs#L670-L815)
holds unlinked outputs by FuncKey and processes a stratified graph bottom
up. Hiding the current layer prevents recursive expansion. Its
[policy](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/compile.rs#L867-L974)
caps aggregate size and protects trampoline frames used for unwinding. In
this revision the small-callee branch and final fallthrough both accept
after earlier filters. The [adapter](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/cranelift/src/compiler.rs#L995-L1067)
counts CLIF values and lends the resolved function with no recursive visit.
[EngineCode](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/code.rs#L85-L142)
owns signatures and shared code. [StoreCode](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/code.rs#L326-L400)
can own a private debugging copy. [Publication](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/code_memory.rs#L418-L474)
sets permissions and registers unwind data, with [registrations released](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/crates/wasmtime/src/runtime/code_memory.rs#L53-L74)
before unmapping. Kagari already [owns finalized pages](../crates/kagari-codegen-cranelift/src/jit.rs).
For a single leaf, the verified call PC plus a target resolved in the same
adopted image suffices to identify the pair. The optimizing implementation
must be ineligible for a retained caller in a different image. Test a retained
closure after adoption. Body identity alone and a direct code address cannot
establish this condition. A scalar-only experiment adds no GC roots and
does not establish safe elimination of Runtime-owned roots, safepoints, stack
admission, logical frames or observer semantics.

### IE18 Linked interpreter candidates

All use the original admitted KBC, default GC and opt-in cancellation
contract. Screen with IE14's 14 development inputs in one group,
alternating ABBA processes, one warmup and median of three calibrated
35 ms samples per process. Compare medians across processes. Micro
ABBA uses the count run's KBC, three warmups and eleven samples, no
Lua. The extra fixtures change the worker. Micro control uses the same
harness as the candidates, algorithm control uses the original AWFY
worker. The two initial drive loops both occupy 15,512 B and have 234
static SP-relative references at different addresses. Count `[sp` in
the symbol bounded by `nm -n` and `xcrun llvm-objdump -d`. Static
references include saved registers and stack locals, not just spills.
No JIT or AOT code in the VM timings.

| Experiment | Increment ns | Generic ns | Forward ns | Getter ns | AWFY elapsed change | Drive B / SP refs |
|---|---:|---:|---:|---:|---:|---:|
| Control near first candidate | 24.71 | 25.98 | 85.55 | 27.73 | reference | 15512 / 234 |
| F target summary | 15.74 | 17.08 | 64.63 | 19.57 | +0.29% | 15700 / 234 |
| A alternate records | 6.58 | 7.19 | 78.50 | 29.62 | +2.45% | 16980 / 298 |
| Delayed physical frame | 24.17 | 25.41 | 93.62 | 27.09 | +3.17% | 16388 / 296 |
| C linked call action with target copy | 10.31 | 11.32 | 47.47 | 13.53 | −0.85% | 17416 / 256 |

**F.** Record one instruction on a returning scalar leaf including
constant, checked i32 addition/subtraction, identity or scalar getter.
After current slot selection and capacity/depth checks, read staged
arguments and produce the result without a frame. An instrumented
4,096-step middle → leaf loop falls from 8,193 to 4,097 frames,
191 to 158 µs. The first screen also elided a frame during explicit
backend observation, failing jit_entry_exclusions_are_actor_local
(1 vs expected 2). Excluding observation restored the test, leaving
all expected counts intact. Other controls pass. Reject a summary
load in every direct call, especially for ineligible bodies.

**A.** Build a second contiguous array only for modified bodies. Keep
the exact number of records. Replace pure one-operation scalar calls
with the operation itself using offset argument indices and a remapped
caller result. Exclude outgoing references. At frame selection and
resume, choose the array once for active-image ordinary VM execution,
outside Host, observation and cancellation, if Scratch already admits
one more frame and the maximum bank end. Otherwise use canonical
records. Overflow hands the untouched operation back to the original
call, preserving its PC. Branches and ARM64 segment bases use the
selected array. No site guard. This achieves the strongest scalar
result but adds a live stream pointer and checks at every rebinding,
including returns from ineligible bodies. Permute regressed 6.34%.
No evidence that this additional execution representation pays broadly.

**Actual invalidation.** Run the typed handle test with a temporary
trace at initial and subsequent stream selections. In this execution
the generated closure body's local index was 122 and the helper site
ordinal 1. A selects LoadImmI 1 after the first headroom miss. In B
the retained A body still has that alternative but declines it both
times it binds. The original call selects B. A new B closure selects
LoadImmI 2. Assertions give 11, 12, 102. The same candidate passes
the 13 Runtime and six SDK controls above. Also see the
[update costs](performance-baseline.md#ie16ie18-reload-and-reselection).
This is executable evidence for invalidation without OSR even if the
alternate array itself is discarded.

**Delayed materialization.** Let ARM64 run a newly admitted child on
its own banks before pushing the frame. At a return, restore immediately.
At any other stop, push the reserved frame at the exact uncommitted PC,
including after a completed store. No version speculation. Queens
improves 3.30%, Towers regresses 10.48% and Vec index regresses 15.1%.
A second segment exit, return and resume path costs more than the
eliminated push/pop. Remove this extra handoff.

**C.** At link time mark calls to eligible leaves with an execution
action. Original operands and canonical opcode survive. A retained
caller, Host, observation or active native dispatch takes the normal
route. An ordinary active caller can use the proof after polling and
checking actual frame and storage headroom. Overflow falls back at
the call with inputs intact. The first version retains the target's
operation twice and Bounce regresses 17.49%. Test deriving the action
without retaining a copy and checking interaction with window clearing.

**C2 and C3.** Drop the redundant target copy. A transient boolean per
active slot is used only during construction. Each eligible site gets
one action in the existing 12 B record, restoring CallDirect for canonical
inspection. Keep the proof with the image. No new root, pointer, version
counter, per-frame state or recursive expansion. C2 duplicates direct
admission dispatch. C3 selects inside the existing transfer after current
target lookup. This changes the price of C2's more isolated fast arm.

| Candidate | Increment | Generic | Forward | Getter | Drive B / SP refs |
|---|---:|---:|---:|---:|---:|
| C2 matched control | 24.78 | 25.92 | 85.43 | 28.05 | 15512 / 234 |
| C2 | 10.64 | 11.71 | 48.87 | 14.09 | 18104 / 293 |
| C3 matched control | 25.41 | 25.91 | 85.51 | 27.71 | 15512 / 234 |
| C3 with local arrays | 13.42 | 14.72 | 55.87 | 17.00 | 17116 / 296 |

The combined C3 screen gives −1.58% GM time. Prefer its single admission
and fallback path over C2 pending integration. Neither control establishes
an algorithm-level win for call removal. Across all full AWFY inputs
only 97,154 of 162,685,263 ordinary direct calls completed as scalar
leaves (96,154 DeltaBlue, 1,000 Queens). Count successful returns without
observation in a separate diagnostic VM with Rust dispatch. A 1–2% change
on unrelated workloads with zero hits cannot be credited to call removal.
The independent script microcases provide the positive evidence.
Other leaf shapes would need evidence for their own operation semantics.

**Control.** In the nested `divide(10, increment(x))` fixture, warm a
successful pair first. Check that a one-frame limit permits the untaken
arm but fails on the inner call even for MAX. With two frames assert
overflow at `x + 1`, then use −1 and assert division by zero at `x / y`.
The count store commits once even on each error. Check body, PC, source
span and idle state. The first C3 build needed a labeled dispatch continue
from the direct admission block (E0695). Fixed before measuring.

### IE19 Consumers and outgoing capacity

**Case and mechanism.** Consider `[first(), second()]` of managed
objects. Release already has both results live at the array operation.
A call between elements could overwrite outgoing storage. If the final
values are in r1 and r2, name r1 as the base only *at the consumer*.
This reuses the constructor and preserves rooting, quota, Host checks,
element order and once-only evaluation. No alias or mutation inference.
Unordered, repeated and mixed locations keep their copies. The String
concatenation temporary already uses the same array operation in both
verification and execution. No scalar extension because native scalar
locals need not exist in VM memory.

In the full Bounce product, inspect benchmark with `kg inspect` before
and after. The same 102 locals include the objects in r1–r100 and the
destination in r101. Replace 100 MoveToOutRef operations into r102–201
by MakeArrayRef at word 303, base 1 count 100. The new body holds
224 instructions / 333 words with one outgoing reference. A direct call
inside the loop uses one staged argument. At 7.5M such returns, the
accessible suffix to restore falls from 750M to 7.5M slots. This is
separate from the 150,000 copies removed over 1,500 literals. Capacity
remains a reusable allocation, the accessible vector length determines
the conservative scan, and only non-null managed edges can keep an
object alive. A parked frame uses verifier liveness. No change to
ordinary access cost, staging semantics or return admission. No high
water marker. The physical size checked for a new product can shrink.

**Factorial screen.** Use worker A, local array consumption alone,
C2 alone, both, then reverse. Development grouping with 40 ms, one
warmup and three samples gives GM elapsed −0.75%, +1.45%, −1.46%.
For the five algorithms with changed KBC repeat per case at full size
with two warmups, three samples and no batching. Medians in ms.

| Case | A | Local | C2 | Both |
|---|---:|---:|---:|---:|
| NBody | 365.27 | 368.92 | 367.36 | 365.57 |
| Towers | 1031.72 | 1024.36 | 1027.43 | 1038.61 |
| Bounce | 599.00 | 540.80 | 706.48 | 537.66 |
| Storage | 1076.95 | 1071.17 | 1078.39 | 1080.72 |
| Richards | 1760.68 | 1753.73 | 1795.74 | 1787.15 |

The same C2 code with and without the wide window differs by 23.90%
of its old elapsed time. That is an interaction, not an additive gain.
The exact cause of the large sensitivity to unrelated dispatch changes
is unproved. Keep local consumption and check the combined worker again.
The first compiler tests expected the old physical layout and failure
reason. Explicitly check both modes, literal order, no outgoing copies,
mistyped local range and out-of-window inputs. Verify independently
that an array keeps both roots across Await and that a missing final
input fails on definite assignment. A forged range cannot straddle
the two areas. Charge both structure and repeated flow visits.

#### IE19 argument locations and lifetime

These mechanisms separate producing a value at its destination, encoding
where it already lives, copying it and borrowing the same storage.

- **Lua 5.4.9.** [explist and funcargs](https://github.com/lua/lua/blob/v5.4.9/lparser.c#L1013-L1069)
  place each nonfinal argument before parsing the next. [discharge2reg](https://github.com/lua/lua/blob/v5.4.9/lcode.c#L857-L867)
  patches a relocatable producer's A operand, moving a fixed result only
  when necessary. A [single call result](https://github.com/lua/lua/blob/v5.4.9/lcode.c#L749-L765)
  lives at the function's base. [OP_CALL](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1681-L1698)
  sets the current top for fixed arity. [luaD_precall](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L623-L635)
  reserves frame space and fills missing parameters.
  [RETURN1](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1763-L1789)
  normally writes back over the function and adjusts top. In `f(a(), g(b()), c())`
  the single tagged stack lets g work above the first result. Kagari's
  [consume](../crates/kagari-bytecode/src/verify/flow.rs)
  invalidates the staged window. Preserve earlier snapshots, then compare
  a final producer and a whole suffix free of intervening consumers.
- **LuaJIT 2.1, b82d612f.** [Parser](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/lj_parse.c#L2183-L2187)
  reserves the extra frame slot for FR2. ARM64 [CALL and CALLT](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_arm64.dasc#L3517-L3563)
  illustrate the difference. Ordinary calls advance BASE by `8*A+16`,
  [save the return PC](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_arm64.dasc#L257-L272)
  and enter over the inputs. Tail reuse can still copy arguments down.
  [RET1](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_arm64.dasc#L3819-L3851)
  reads A at PC−4 to invert the slide. [Growth](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_arm64.dasc#L493-L510)
  reacquires the base before retry. Kagari already overlays staged inputs.
  Measure usable dead suffixes independently in each bank, excluding
  watched locals, surviving roots and values needed after the call.
- **ART android-15.0.0_r1.** [DoCall](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/interpreter_common.cc#1416)
  decodes either a DEX 35c list or 3rc count and first register.
  [DoCallCommon](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/interpreter_common.cc#1287)
  places parameters at the end of a fresh shadow frame. ARM64 nterp
  [clears shadow references](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/mterp/arm64ng/main.S#392)
  and [range setup](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/mterp/arm64ng/main.S#624)
  copies register and reference words backwards before installing new bases.
  A contiguous encoding can still pay both costs. Count writes, clears
  and traced words separately on rare wide and frequent narrow calls.
- **Wasmi v0.46.0.** The translator's [RegisterAlloc](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/translator/stack/register_alloc.rs#L39-L84)
  grows temporaries and preserved snapshots from opposite ends and compacts
  preservation indices at finish. [encode_local_set](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/translator/instr_encoder.rs#L697-L797)
  can redirect the previous result, falling back on preservation conflicts.
  [Single-result calls](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/translator/relink_result.rs#L126-L143)
  qualify too. [visit_call](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/translator/visit.rs#L481-L513)
  selects internal/imported and zero/nonzero arity. Trailing
  [register lists](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/executor/instrs/call.rs#L194-L260)
  supply grouped copies under one call. [Return](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/executor/instrs/return_.rs#L15-L96)
  writes a distinct caller span before truncation. Compare gathering from
  exact source lanes with destination placement, preserving independent
  verification of every entry, consumer and result.
- **Pulley, Wasmtime c307ec81.** [Call lowering](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/pulley_shared/lower/isle.rs#L75-L120)
  relaxes up to four integer argument constraints except under PreserveAll.
  [Allocation](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/pulley_shared/inst/mod.rs#L155-L186)
  still accounts for fixed results and clobbers. [Emission](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/pulley_shared/inst/emit.rs#L169-L196)
  trims a matching trailing suffix before selecting call through call4.
  [Execution](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/pulley/src/interp.rs#L1355-L1416)
  snapshots inputs before writing ABI registers. Test swaps and repeated
  arguments. Only a proved placement removes the corresponding data traffic.

#### IE22 what a handler generator actually shares

- **LuaJIT b82d612f.** [DynASM build](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/Makefile#L675-L679)
  produces an architecture-specific header. [buildvm](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/host/buildvm.c#L189-L216)
  links and encodes actions at build time. Compare ARM64 CALL above with
  [x64 CALL](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L4219-L4230).
  Both implement the same slide independently. Shared assembler tooling
  still leaves two implementations to audit.
- **HotSpot jdk-25+36.** [Initialization](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/interpreter/templateInterpreter.cpp#L41-L78)
  allocates a StubQueue and generates codelets. A [table](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/interpreter/templateTable.cpp#L367-L381)
  describes input/output states and a generator. The [common driver](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L367-L401)
  owns ordinary dispatch around it. Java i2b still has separate
  [AArch64](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp#L1628-L1650)
  and [x86](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/cpu/x86/templateTable_x86.cpp#L1566-L1588)
  sign-extension templates. Kagari's unsigned byte requires zero extension.
- **V8 13.8.258.31.** [Builtin setup](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/builtins/setup-builtins-internal.cc#L282-L299)
  schedules each bytecode/scale generator. [InterpreterAssembler](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-assembler.h#L19)
  builds on CodeStubAssembler. The [compilation job](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/compiler/pipeline.cc#L2490-L2507)
  supplies a dispatch descriptor and [Turboshaft](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/compiler/pipeline.cc#L2415-L2446)
  emits target code. [Tail dispatch](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/compiler/code-assembler.cc#L1488-L1505)
  is a graph operation. Sharing the body this way requires control of
  register conventions and a compiler for the handlers.
- **CPython 3.14.0.** The [integer-add definition](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/bytecodes.c#L632-L665)
  combines guards, cache space and a micro-op. Compare [tier one](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/generated_cases.c.h#L142-L199)
  and [tier two](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/executor_cases.c.h#L919-L945).
  Both publish and reload the stack pointer around the same C operation,
  with different failure exits. The [generator](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Tools/cases_generator/stack.py#L311-L337)
  tracks logical versus materialized storage. Sharing this policy requires
  accurate effects for every operation that can invalidate a loan.
- **Pulley c307ec81.** The [opcode list](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/pulley/src/lib.rs#L85-L112)
  generates dispatch around Rust visitor methods for the [match loop](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/pulley/src/interp/match_loop.rs#L20-L38)
  and [tail loop](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/pulley/src/interp/tail_loop.rs#L155-L187).
  This revision's latter mode needs explicit tail calls or a manually
  audited compiler assumption. [Lowering](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/pulley_shared/lower.isle#L1372-L1400)
  can reuse low bits on reduction and [extend by use width](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/pulley_shared/inst.isle#L773-L799).
  Kagari's [canonical carriers](architecture/runtime/scalar-execution.md)
  reverse this opportunity. A verified u8 already contains the u64 bits.
  Narrowing 256 back to u8 must produce zero before exposure.

These generated handlers belong to the executable or VM, independently of
individual script updates. Kagari already derives [dispatch keys and layouts](../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
from Rust. Compare unchanged KBC with and without the leaf after shared
selection changes. Inspect exit PCs on overflow, cancellation and a mixed
width loop. A second ISA needs its own measured coverage and ABI tests before
a generator's cost can be assessed.

#### IE19 Producer placement and sliding calls

Instrument one invocation of each full input in C3. Disable the ARM64
segment in this **untimed** worker to count every committed Rust dispatch
and every successful leaf completion without enabling a debugger or
backend observer. Record body and instruction ordinal. At verification
record local reads including Watch and array ranges, ordinary and temporary
writes, exact successors, and outgoing effects. Backwards fixed point
per instruction, set union over successors and kill definitions before
adding uses. Count repeated execution, with separate static plans for
each scale. Two diagnostics agreed on all dynamic figures.

| Dynamic count | Full inputs summed |
|---|---:|
| Dispatches including staging | 3,475,572,830 |
| Local moves ref / scalar | 34,497,014 / 16,583,420 |
| Outgoing ref / scalar | 364,776,370 / 172,618,026 |
| Before direct / Native / closure | 360,518,707 / 70,281,630 / 23,516,358 |
| Before arrays / enums / structures | 27,491,000 / 34,017,027 / 17,364,708 |
| Before closure construction / tuples / concatenation | 4,084,637 / 120,322 / 7 |
| Last use at staging | 313,630,211 |
| Redirectable with tested operation set | 117,925,388 |
| Of which non-adjacent | 87,071,728 |

**Sliding opportunity.** Of 230,418,411 reference and 130,100,296
scalar inputs staged before direct calls, ordered contiguous sequences
cover 131,917,988 and 88,581,637. Exclude an entire bank if any slot
from its first input to the end of the locals survives across the call
or is read at the call including watches. This leaves 38,938,682 and
38,295,117, of which 17,713,471 and 6,365,942 end exactly at the bank
boundary. Requiring both nonempty banks to pass together gives 64,111,630
moves, 1.84% of dispatches, before implementing new clobber, stack limits,
park restore and resume rules. This is a screen, not permission to
overwrite any live caller. Interface calls (60,162) have distinct prefix
placement. No immediately staged arguments there in this sample. Managed
constructors consume storage without transferring ownership of a frame.
Prefer the useful contiguous consumer over dual variable-base admission.

**Producer experiment.** Walk back from the staging use over a straight
line with a single entry per instruction. Reject additional reads,
watches, competing writes, suspension and intervening window effects.
This includes multiple producers before one call, unlike the earlier
adjacency estimate. Generate the final destination as an explicit
constraint on the producer before assembly relaxation. Remove the copy
while mapping labels, origins and watch boundaries through the new PCs.
Extend independent verification in the isolated VM to derive an exact
window write from the checked operation result and a separately bounded
destination. No local initialization as a side effect. The earlier
inputs in `f(a(), g(b(), c()), d())` cannot be placed in a single
fully consumed window. Even returning g directly there would leave it
exposed to d. The screen found 11,780,057 direct results and 8,890,367
Native results as sole producers before staging, outside this experiment.
A useful allocator would need separate nested spans or fixed result
locations, then prove every join. Current JIT scalar staging has a
separate packet and managed effects. Do not project experimental window
bodies to native.

Apply this research pass only to unmodified products from the same
compiler and input. Cross-process hashing of interned definitions first
produced byte-identical controls. Discard that run. An assertion caught
a full-size constant differing from a development immediate in NBody.
Regenerate the constraints per scale using concrete identities and check
each original producer and copy. Discard the incomplete run. Run one
Release VM worker with original, adjacent, aggregate reads, and all
selected producers (also typed constants and arithmetic), then reverse.
Three samples with 50 ms calibration, one warmup, 14 development cases.
GM elapsed changes −0.19%, −0.56%, −0.36%. All-producer CD falls
32.25 → 31.62 ms, Towers 33.92 → 33.46, Storage rises 31.69 → 32.11.
Havlak's two controls span 69.63–74.84. CD KBC shrinks 1,705,080 →
1,682,772 B. Same machine loop and input bounds. ARM64 still issues the
producer store but omits the subsequent load, store and indirect dispatch
of the move. Projected savings of 64.80M direct and 45.19M Native copies
are not a prediction of time. Reject this extra destination class for
now. Preserve evaluation order, including aliases and traps in later
arguments.

**Review and checks.** The first depth control's overflowing input
could mask a missing admission on a successful leaf. Add a successful
addition under a one-frame limit and check the inner call PC. Correct
the StrConcatN inspector's old outgoing-only label. Reviewed production
imports, visibility, typed roots and native projection with a second
reviewer. No new unsafe, re-export or exception. Scoped Compact array
and interpolation compiler tests (9), bytecode park and join controls
(3), Runtime array, alias, async, cancellation and fault controls, the
13 Runtime and six SDK reload controls, cancellation-enabled Runtime
sample (3), and three actual JIT cases including a rejected Host array escape pass. Structure, formatting,
workspace all-target Clippy with warnings denied and diff checks pass.
Full workspace, other platform and exhaustive backend tests remain CI.

### IE20 One-reference options and temporary elimination

**Hypothesis.** Distinguish frequency of construction from dependency
depth. List can afford 46,500 wrappers more easily than serially loading
one wrapper after another during traversal. Towers repeatedly rebuilds
links. GC time alone cannot explain either result. Keep empty and narrow
inline values. Do not tag every object pointer.

**Typed storage experiment.** Recognize the linked Core declaration,
single concrete struct argument, exact variant identities, positions
Some 0 / None 1, arity, shapes, payload and bank. Limit to 64-bit slots.
The Some carrier is the live, unmodified struct pointer, None the existing
odd immediate and a vacant slot null. No inference from pointer alignment
or tag zero. The outer value of Some(None) is a box with one immediate
edge and Some(Some(n)) has a real outer box pointing at n. Interface,
closure, tuple, Native object and Host payloads do not get this privilege.
Mark ordinary objects as usual. The field still has Option type for
reflection and rooting. Script enum identity is unavailable. Aliases of n
still share n. The same layout decision has to hold for constructor,
tag, variant, payload, Native return and enum operations, DTOs, JIT
effects and retained leases. Compare decisions as well as normalized
layouts on reload. Do not allow a fallback box from an unlinked DTO for
this application. A header with tag 0 and a first reference field could
then be mistaken for the payload, violating the type and root proof.
Skip the transparent wrapper in physical DTO ancestry to avoid a false
cycle, keeping the parent and all real nodes in the cycle test.

Use a private process-constant choice, after link mark the three read
actions without increasing the 12 B record. Two extra ARM64 paths use
a null/low-bit check, compare an immediate or copy a managed slot,
no pointer dereference. Failed projection stops before commit. Rust
retains the error PC and checks every unhandled case. On the same
binary and C3 KBC, fresh processes per case ABBA, one warmup and
three 40 ms calibrated development samples, time −18.89% List, −11.22%
Towers, −10.44% Richards and −3.24% GM. The independent compare with
C3 gives −1.88% GM including +5.17% Json, +3.36% Bounce and +2.82%
Storage. Rust-only projection with the old ARM segment increases List
time 35.46%, Towers +0.72%, Richards −1.32%. The frequent boundary
matters. This is not a Windows timing. A separate counter at successful
script MakeEnum publication confirms substitution of 46,500 / 9,837,600 /
12,392,600 one-edge boxes in List / Towers / Richards at full size.

**Full-size isolation.** With the selection switch in the same worker,
ordinary full sampling, per-case ABBA. List 695.67 → 550.43 ms,
Towers 1047.58 → 935.06, Richards 1880.62 → 1684.34.
Independent baseline processes span 692.47–698.86, 1038.31–1056.85,
1863.52–1897.71 respectively. These are research timings.

**Correctness and decision.** Run the same seven focused controls in
boxed and direct mode. Exercise forced collection, source-free Native
wrap and projection, wrong variant before field index failure, untouched
destination on failed payload (verified ordinal read and exact failure
at PC 1), nested options including Some(None), Buffer holes, arrays,
interface, closure, shared identity, reflected Option field, Host
reservation through a captured field, parked and cold work through two
updates, immediate tracing and DTO ancestor checks. Both pass. A separate
source-free Serde map-entry control passes. This does not prove all
Native providers or actual native tiers and non-64-bit execution.

There is a concrete difference. In fresh actors call a function returning
`Some(Node { value: 17 })` with one i32 field, no other live allocation,
and `Limits.max_heap_bytes` 15, 16, 31 and 32. Both modes return
Heap(LimitExceeded) at 15. At 16 and 31 the original fails with 16 B
live and direct succeeds. At 32 both succeed with 32 vs 16 B live.
This follows the [physical accounting](spec/runtime.md#gc-heap) but
can change an observable resource failure and collection schedule. No public
guarantee of a particular object size was found. Keep this an isolated
semantic experiment under the study's quota constraint. Do not invent
virtual charges or run two representations inside an actor. A future
decision to allow physical representation changes to move this threshold
should still require one application-level storage decision shared by
all producers and projections. The prototype touched 15 files including
tests, introduced three actions, a construction case and two assembly
handlers. Reject that spread as a permanent implementation.

**Compiler alternative.** Use IE15's three-wave expansion on current
KBC inputs, followed by the existing Release simplifications. For an
unobserved result passed as the sole argument to a join whose only
operation is a variant test, split out the successful projection when
its arm has one predecessor and starts by reading the sole payload.
Require only those two uses of the parameter, a single use of the test,
matching variant and types and no internal carriers. Redirect a proven
single-use constructor at the incoming jump to supply its payload as an
SSA argument to that arm. Unknown paths retain the original check and
a residual projection. Re-run CFG cleanup and dead elimination and verify
MIR and product. Additional cleanup means byte-size changes alone are
not evidence of removed objects.

In Towers, after expansion `move_top_disk` bb4 builds Some(t18)
as t27, then bb5 tests its parameter t2 and bb2 projects it to t4.
Forward t18 directly into bb2. The read of top.next and both pile
and link writes remain in their original order. At 20 development
passes, MakeEnum single-edge counts fall from 327,920 (source-derived)
to 164,100 (measured), exactly 8,191 fewer per pass. The remaining new
link escapes. C3, expanded, expanded + forwarding, then reverse in one
worker, one warmup and three calibrated 60 ms samples. Towers
33.92 → 20.46 → 17.06 ms (expanded KBC 1,343,038 → 1,342,858 B).
List 18.35 → 15.46 → 15.49, Richards 34.90 → 30.22 → 30.53.
On the same forwarded product switch storage separately, boxed → direct
17.90 → 15.99 ms Towers, 15.72 → 11.90 List and 31.07 → 28.14 Richards.
The two mechanisms overlap only on temporary values. Neither restores
the missing logical boundaries of fixed-target expansion. Repeated
small-wrapper calls also require snapshot selection and a precise origin.
No production changes to constructors, shared identity, GC or Native.
An object that escapes through a field, argument, pending task or possible
alias must be materialized before that boundary. Keep the existing
[all-use scalar proof](../crates/kagari-mir/src/passes/memory/constructors.rs)
for private struct and enum projections. Partial materialization across
effects would also need the original storage eligibility and failure order.

### IE21 Collections, callbacks and sealed storage

C3 with local arrays. Use the IE14 worker profile, default allocator,
GC and features. Temporary interpreter-only example using the same
three warmups, eleven samples, expected checksums, independent KBC
loads and reversed second pair. Seed outside timing, fresh mutable
state per worker. The count pass checks first-seen body and opcode at
each original PC using the step observer. It counts semantic work,
not ARM exits. The first key setup tried to repeat a shared object
and was rejected. Explicitly building 1,000 object literals exceeded
the preoptimization evidence limit. Use a pre-seeded Vec of 1,000
distinct queries, the same for both hash experiments. An 8 KiB
expected builder literal also hit the evidence limit. Compare 256
appends and verify the exact 1 KiB result. No change to limits.

Use A C3, B a Buffer input selector, E checked numeric selection in
IE22, F both. Same KBC per case, A B E F F E B A. Times in ns per
operation or loop iteration. Canonical counts for a complete entry
including setup where specified.

| Operation | A | B | E | F | Steps | Out | Direct | Native |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| map_hit | 482.44 | 468.33 | 460.96 | 465.21 | 103084 | 22008 | 6002 | 5503 |
| map_miss | 425.69 | 411.77 | 391.75 | 393.08 | 93125 | 16312 | 5002 | 4155 |
| map_replace | 479.44 | 456.29 | 453.25 | 443.21 | 103082 | 26008 | 5002 | 6503 |
| map_insert | 944.81 | 930.23 | 902.46 | 895.08 | 211986 | 42215 | 9078 | 9773 |
| map_contains | 399.15 | 392.42 | 379.73 | 376.12 | 86069 | 17006 | 5001 | 4503 |
| set_contains | 395.69 | 390.69 | 378.73 | 375.73 | 86069 | 17006 | 5001 | 4503 |
| custom_hit | 559.04 | 533.35 | 540.38 | 522.5 | 126008 | 29000 | 10001 | 6000 |
| custom_group | 726.0 | 696.94 | 695.85 | 684.15 | 171008 | 35000 | 11501 | 7500 |
| array_ring | 27.47 | 28.16 | 27.69 | 28.22 | 98385 | 8 | 1 | 0 |
| deque_ring | 450.2 | 436.71 | 410.68 | 403.63 | 992222 | 221405 | 65602 | 41001 |
| guard_idle | 7.2 | 8.92 | 7.11 | 9.02 | 131091 | 2 | 3 | 0 |
| guard_checks | 68.93 | 68.64 | 59.61 | 59.51 | 589843 | 65538 | 65539 | 0 |
| guard_probe | 45.0 | 44.88 | 44.49 | 46.33 | 262163 | 65538 | 3 | 65536 |
| guard_exclusive | 45.72 | 45.03 | 44.5 | 46.34 | 262163 | 65538 | 3 | 65536 |
| builder_reserved | 334.47 | 330.4 | 299.64 | 302.82 | 19492 | 4618 | 772 | 1539 |
| builder_grow | 388.26 | 397.3 | 361.82 | 364.83 | 27726 | 4636 | 773 | 1548 |
| builder_char | 266.76 | 258.95 | 241.54 | 240.23 | 15653 | 3594 | 516 | 1539 |

**Decomposition.** Reuse the [map input](../benchmarks/examples/script_collections/maps.kgr)
with step 17, positive keys, 1,000 lookups after fill. Check post-replacement
contents. Separately time fresh insertion and growth then verify each key.
Map hit rereads the dense row and constructs Some. Contains and HashSet
avoid it. Insert includes a final static transfer. Replacement creates
1,000 rows even without table growth. For custom keys return hash 2i
or 8 floor(i/4) from a Script implementation. Independent same-value
query keys come from a Vec in both runs. Same 1,000 hashes, equality
calls 1,000 → 2,500, find_slot operations 31,000 → 68,500 and Native
reads 3,000 → 4,500. This measures collision work including additional
loads, not the cost of Eq alone.

Compare an eight-element ring with 8,192 weighted replacements plus
drain. Deque uses 16,400 capacity calls, 8,200 each read, release
and write, one new. Array has none of that policy. For Guard alternate
check_read and check_write around an accumulation 32,768 times. Compare
with a single acquisition / leave per turn and with no pair. The checks
are Script methods with a conditional failure call. Acquisition owns
frame cleanup. The u64 equality in both checks interrupted loaded-field
and branch sequences. Optimize the shared typed comparison, without
freezing a Guard method or removing an alias check. StringBuilder pushes
256 four-byte code points. Reserved string pushes still do 1,024 byte_at
and 513 len calls plus final copy. Char pushes use char_byte instead.
Growth adds nine Native calls. Capacity alone cannot remove repeated
UTF-8 extraction.

**Selection.** Buffer already has a sealed bounded adapter, no generic
output box or callback frame. B marks the first move only when the
current adapter is exactly Buffer read, write or capacity and all 1–3
moves name the exact required staging positions and banks. Consume
initialized source coordinates at the original call PC. Keep any later
entry canonical, preserve root retirement, cancellation, bounds, vacant
slots, parkability and Host checks. No exit poll after a destructive
write. No Script substitution. The first ABBA measured 20.95 → 18.34
ns for Buffer read and 88.56 → 86.00 for Vec index. The four-way
micro comparison (same protocol as IE18) follows.

| Item | A | B | E | F |
|---|---:|---:|---:|---:|
| buffer_read | 21.42 | 18.34 | 21.42 | 18.60 |
| vec_index | 90.66 | 88.23 | 84.08 | 82.04 |
| vec_get | 139.42 | 136.68 | 133.81 | 129.35 |
| vec_each | 259.20 | 243.69 | 239.85 | 233.17 |
| vec_push_pop | 353.69 | 346.48 | 326.97 | 315.97 |
| vec_iter | 179.85 | 173.93 | 167.63 | 162.55 |
| step_call | 13.57 | 11.90 | 13.47 | 11.93 |
| field_getter | 16.96 | 15.63 | 16.84 | 15.53 |
| option_chain | 88.49 | 86.68 | 86.74 | 86.62 |
| result_chain | 95.11 | 93.40 | 93.80 | 93.49 |

**Ablation and decision.** E vs F changes unrelated steps and getters
by 8–12%. E's Rust loop occupies 17,128 B with 295 static SP references,
F 17,572 B with 243. Do not assign the whole change to storage. In one
executable, select the Buffer input run only in B processes. Pair ABBA
with 45 ms development calibration then full-size sampling for the three
SOM-heavy cases. Overall development elapsed −1.35% with controls moving
as well (Bounce −3.49%). At full size DeltaBlue 431.42 → 420.99 ms,
CD 1212.91 → 1206.93, Havlak 1783.71 → 1725.79. In the fixed collection
example map hit 449.62 → 444.42 ns, replace 442.98 → 440.60,
deque 399.06 → 400.01 and grouped keys 681.50 → 678.58.
The extra action, staging matcher, call path and source indexing in
five files are hard to justify for these effects. Remove the selector.
The [SOM Vector](../benchmarks/suites/awfy/som/vector.kgr) maintains
absolute indices and first/last over Buffer. It does not pay the same
revision, Guard and iterator policies as Std Vec. Preserve both Script
implementations. Reuse sealed adapters for sqrt and length. The earlier
[Native reads experiment](#ie12-residual-exits-and-selected-callers)
already compared new scalar dispatch, and no new evidence justifies
a dedicated wire operation per method.

**Callbacks.** Compare [vec_iter and vec_each](../benchmarks/suites/matched/micro_ops/abstraction.kgr)
in E. At 50,000 items the difference is 72.22 ns per item. Both
drivers create one cursor per eight elements. For_each adds 6,250
direct calls, 50,000 closure calls, 62,501 outgoing moves and 56,250
observed frames. Both have 50,018 Native calls. The callback adds to
a captured cell, so this includes state handling. One closure is
created outside the loop. Eliminating just that allocation cannot
explain the repeated overhead. The [iterator default](../library/core/core/iter.kgr)
takes an argument that could instead escape through a replacement
method. The [active callable proof](../crates/kagari-runtime/src/heap/callables.rs)
is scoped to the receiver and image and checked site. Resolve captures
and admit a frame with prefix and user arguments on each call. The weak
entry cannot justify bypassing the lease or mutations through other
aliases. A proven nonescaping target plus an image-specific iteration
body could expose the cell for SSA promotion. Manually spelling the
same cursor loop demonstrates the available saving. A fixed closure
target alone cannot authorize this transformation.

### IE22 Portable selection and ARM64 numeric exits

**Mechanism.** Reconstruct `x = ((x as u64) + (f as u64)) as u8`
in a function taking f and n, starting x at f and i at zero, increasing
i once per turn to n. Check f=1 and n=250,000 returns 145. At words
8 and 10 widen s3 and s0 to s5 and s6. At 12 add s5 and s6 into s5.
At 14 narrow back to s3. At 16 use ForLoopI32. The original segment
stops four times per iteration. Only the latch runs there.

Follow the [numeric recurrence protocol](#ie10-typed-execution-selection).
Use the same KBC and worker harness, mirrored process order, one warmup
and three calibrated 50 ms samples per process. Compare C3, K (+two
portable checked direct keys), C (+segment byte conversions), W (+u64
register add), and P (C3 forced through Rust only). Medians in ns per
iteration including the final check amortized over 250,000 updates.

| Loop | C3 | K | C | W | P |
|---|---:|---:|---:|---:|---:|
| u8 via u64 | 28.01 | 19.62 | 10.25 | 7.76 | 21.79 |
| u64 add | 5.16 | 5.14 | 5.13 | 3.40 | 5.28 |
| u32 add | 5.37 | 5.35 | 5.34 | 5.34 | 5.67 |
| i64 add | 4.90 | 4.89 | 4.88 | 4.90 | 4.43 |
| i8 xor | 6.20 | 6.24 | 6.24 | 6.51 | 6.84 |
| i32 shift and xor | 9.00 | 9.14 | 9.01 | 9.00 | 8.15 |
| i32 divide and add | 6.85 | 6.84 | 6.89 | 6.65 | 9.00 |
| f64 multiply and add | 6.83 | 6.83 | 6.84 | 6.82 | 6.83 |

**Compiler alternatives.** Model a dominating loop-invariant widening
with a local step, keeping x narrow. Also widen x at entry but restore
its range every turn, or mask the sum by 255. Build independent sources
using `kg build` and inspect them. At loop entry both values are in
0..255, so the sum is at most 510. Low bits prove the mask equivalent
and preserve the invariant even on repeated wrap. This reasoning
does not authorize dropping the overflow check on unbounded addition,
reordering effectful loads or treating a narrow type as u64 in KBC.

| Experiment | C3 | W | P |
|---|---:|---:|---:|
| unchanged | 28.29 | 7.75 | 21.10 |
| hoist f | 21.40 | 6.62 | 16.69 |
| keep wide | 19.58 | 6.61 | 16.49 |
| keep wide and mask | 10.24 | 6.84 | 9.00 |

The last form reduces the number of checked numeric operations but
crosses back for the mask. Existing [LICM](../crates/kagari-mir/src/passes/licm.rs)
moves speculatable literals only. A real transformation needs invariant
proofs at joins and a range-preserving replacement through all uses.
There is no general license for a different arithmetic width. Retain
the shared direct keys and a small extension to existing handlers.
E also selects u64 equality for the Guard workload. P vs C3 in the
14-case development screen is +32.60% elapsed including +123.15%
Sieve and +40.16% List. W vs C3 is +0.45%. E vs C3 in the next
screen is −0.03%. This is a specific numeric and library improvement,
not an AWFY attribution.

**Machine check.** E and the final candidate are byte-identical.
Inspect the worker with `nm -n`, `otool -l` and
`xcrun llvm-objdump -d --no-show-raw-insn`. At 0x1006ed000 the
segment loads the table at +0x9d8, so 2,520 B instructions plus 1,024 B
of offsets. All 256 offsets land on aligned addresses within the leaf,
214 at its uncommitted stop. At +0x84 compare with UXTB, at +0x98
mask the valid full word. At +0x48c CSET EQ follows a 64-bit comparison.
The register and immediate adds share +0x4c4 ADDS and +0x4c8 B.HS
before the destination store. The same verifier, key and scalar evaluator
remain authoritative. No new pointer arithmetic, wire op, frame layout
or additional calling convention. Disabled polling stays compile-time.
In Rust dispatch, the scalar leaf addition at 0x100606110 branches on
overflow at 0x100606120 and stores the sign-extended result at
0x100606194. No child frame push on that route. Argument staging and
conditional reference clearing still exist.

**Residual risk.** Fresh A vs E ABBA process medians. Byte recurrence
27.14/26.25 → 7.58/7.58, u64 addition 4.45/4.45 → 3.47/3.46,
u32 addition 4.77/4.76 → 5.33/5.40, i8 xor 5.93/5.92 → 6.50/6.51,
division 6.63/6.64 → 7.09/7.09. Shift/xor and f64 stay within 0.3%.
The u32 cost is already visible at C3. Unhandled binaries still pay
secondary comparisons and the return to a larger Rust loop. The precise
share of spill, branch and code placement costs is unknown. The prior
full-input numeric exit inventory finds only 11 register i32 divisions
and no material u32 add or i8 xor traffic there. These micro regressions
remain real concerns for other programs. Revisit the handoff as a group
if mixed-width code becomes a principal workload. Stop adding separate
arithmetic semantics to recover every synthetic recurrence.

**Portability decision.** Keep Rust as owner and the small
[macOS AArch64 projection](../crates/kagari-runtime/src/vm/dispatch/arm64.rs).
The segment source grows by 21 lines net to 440, glue by three to 163.
It is part of the executable. No code generation at startup. Table keys,
lane offsets, constant layout, GC kinds, poll mode and tests are shared.
The [generator comparison](#ie22-what-a-handler-generator-actually-shares)
explains why a shared opcode list solves less than a shared compiler.
Hand-written variants would duplicate numerical checks and the GC
contract. A handler compiler would additionally own register allocation,
unwind, relocation, and reentry rules. P shows why deleting the leaf is
premature. C3 also shows much higher leverage in changing the executed
work than in tuning dispatch on an unchanged script.

A Windows x64 release uses the Rust loop. Start there with
`cargo test -p kagari-runtime --lib -- compiled_numeric_escapes conditional_call_checks_depth`,
then repeat with `--features cancellation` before `--lib`. Run
`uv run python scripts/bench.py run micro --runs 3` and
`uv run python scripts/bench.py run awfy --full --engines vm,lua` on
both revisions, saving the distinct Release workers, their matching
KBC manifests and input identities for the ABBA procedure. Compare
call-heavy and mixed-width cases and CPU samples before attempting a
minimal Windows x64 segment. An x64 leaf would require x64 instructions
and Windows ABI tests. Even Windows on ARM would need an ABI, assembler
and unwind review. No such host is available in this session.

**Checks.** Strengthen the existing numeric witness with a high-half
difference for u64 equality and the wide add of a widened byte followed
by truncation. Check 2 + 255 → 1 and MAX + 1 → overflow at the exact
add source before truncation. Default and cancellation-enabled Runtime
filters each pass five tests including both ARM segment stops, shifts,
NaN, rounding, traps, depth and observation. Five Std controls pass
including Guard conflicts, cursor/option quota, sort cancellation,
failure cleanup and callback reload. The independent review found two
test gaps. Also reject dirty staging before local array construction in
the existing bytecode park control. That focused test passes. Correct
the stale route count in the CI step title without changing its command.
Structure, Rust and fixture format, workspace all-target Clippy and
diff checks pass. No new unsafe block or re-export. Windows and other
platforms, full tests, full backend coverage and CI remain unrun.

### IE23 Integrated decision

**Accepted locally on macOS ARM64.** Use the [full measurements](performance-baseline.md#ie23-integrated-comparison)
and [review](runtime-architecture-review.md#15-calls-and-abstraction-costs).
Keep C3, local reference-array consumption (including interpolation) and E.
Retain the shared Rust interpreter, CLI controls, cost fixtures and boundary
tests. No experimental switch, second instruction stream, changed public
semantics, generator, startup code writer, JIT specialization or platform
requirement. Refresh local products when comparing implementations. Format
and ABI IDs are unchanged.

**Selection witness.** Repeat the typed reload control with a temporary
trace on leaf admission. The first generated A caller is eligible but
misses. Its retained invocation in B has a noncurrent frame lease and
bypasses the action. The new B caller hits the action with value 2.
The original assertions remain 11, 12, 102. Remove the trace. Run
a compiled nested-call witness separately in the Release VM and check
its result. In an unobserved diagnostic run with C3, 50,002 of 50,004
direct calls in step_call and field_getter avoid a physical frame,
150,009 of 200,013 in step_forward. No hits in the two propagation
chains, vec_get or vec_each. The canonical observer still sees every
boundary. The successful leaf removes one physical level only, with
no change to the logical graph, backtrace policy or maximum admitted
depth. A warm call can succeed without a child frame even though
a depth violation at that same PC still precedes arithmetic.

**Review.** Independently check retained routes against original
admission, lane and liveness rules. The second review's successful-depth,
dirty array, display and upper-half comparison gaps are closed in
IE19 and IE22. A direct action reads staged lanes after target lookup.
There is still one exceptional miss path into canonical execution.
No spill-free claim for the larger drive loop. Branch and instruction
placement remain potential confounders. No control with a faster scalar
case also justified the second representation or a new recovery contract.
The integrated case for retaining the changes rests on reproducible
small-call, wide-window and specific numeric effects. The full macro
pair is essentially flat. Neither a fixed-target ceiling nor a private
carrier experiment is a production speedup.

**Acceptance scope.** Reuse IE14–IE22 focused test results and the
final structure, fixture, format, workspace Clippy and diff checks.
Both live comparisons passed all 14 oracles and exclusive VM probes.
No known integration failures. Other targets, exhaustive feature and
backend combinations and full-workspace tests remain CI work. Close
IE14–IE23 here. The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up)
keeps CM06 scaling open and separates any future heap-limit decision
from a possible next step on optimizing admitted bodies.

**Size review.** Compare the changed Rust files to `b509dba64` using
the structure checker's lexical comment masking. Drop empty lines,
trim exterior whitespace and compare line sequences within each file
with Python SequenceMatcher, autojunk disabled. Production +201/−27,
test paths +213/−24, benchmark Rust +31/−3. The largest affected file
is code.rs at 1,155 effective lines. No new exception. The assembly
growth is separate. Revisit the whitelist of pure operations if
maintaining two versions of any checked operation stops being tenable.

## 1. Evidence and diagnosis

### Four-workload attribution at `a7ab9a22c`

These four [AWFY ports](../benchmarks/suites/awfy/micro/) executed no `CallNative`.
The ratios below are **Kagari divided by the other engine**, so lower is better.
They are not the 14-case speed score in the [historical baseline](performance-baseline.md#awfy-windows-2026-12-13).

| Benchmark | Dynamic Instrs (Kagari / Lua) | Amortized ns/Instr (Kagari / Lua) | Wall Time (Kagari / Lua) | Wall Time (Kagari / Java `-Xint`) |
| :--- | ---: | ---: | ---: | ---: |
| `Mandelbrot` | **1.55×** (173.2M / 111.7M) | **1.52×** (2.38 / 1.57 ns) | 2.35× | 1.95× |
| `Sieve` | **1.52×** (399.5M / 262.1M) | **1.36×** (2.49 / 1.83 ns) | 2.07× | 2.69× |
| `List` | **2.88×** (614.9M / 213.2M) | **1.24×** (2.95 / 2.38 ns) | 3.59× | 2.65× |
| `Permute` | **1.47×** (328.0M / 223.5M) | **1.45×** (3.74 / 2.58 ns) | 2.13× | 3.75× |

Windows 11, i9-12900K, 64 GiB, Rust 1.100.0 x86-64 MSVC, LLVM 23.1.5,
workspace Release, default Cargo jobs, `kagari-bench` defaults including source,
stdlib and native backend support, execution cancellation off. Cached KBC and
Java classes; setup, compilation and linking excluded. Official inputs, normal
GC, sequential isolated workers pinned to logical CPU 4, one warmup and median
of three samples per engine. PUC Lua 5.4.9 and Zulu OpenJDK 17.0.7 `-Xint`.
This is one exploratory round, not a stability claim.

Counts came from separate runs: Kagari's [observed entry](../benchmarks/src/profile.rs#L51-L73)
and a temporary counter at Lua's [`vmfetch`](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute)
for one verified invocation after module setup. A comparison consuming a jump
or arithmetic skipping a metamethod instruction did not dispatch that skipped
word. Lua debug hooks are not a substitute. Amortized time includes all work
in the invocation; it is neither handler latency nor pure dispatch overhead.
Observing Kagari can disable [self-tail reuse](../crates/kagari-runtime/src/vm/dispatch.rs#L347-L360).
Do not assume the two counts describe identical units of work.

### Pre-implementation experiments at `a7ab9a22c`

| Case | Evidence | What remains unproven |
| --- | --- | --- |
| [Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L3-L18) | Replacing both integer `a <= b` conditions with `!(b < a)` selected `JumpIfLtI32` instead of `NumericBinary(Le)` plus `JumpIfFalse`. Two full-input ABBA pairs took 15.7% and 12.5% less time. The original ran 50.214M `NumericBinary` operations. | A source-shape experiment, not a shipped compiler speedup. The broader variant run timed out during List; Mandelbrot and Permute timings were noisy. |
| [List](../benchmarks/suites/awfy/micro/list.kgr#L39-L51) | In a temporary MIR probe, ordering blocks `0,1,4,2,8,5,7,3,6` reduced a successful two-node traversal from 18 to 13 dispatches and from six unconditional transfers (three `JumpBack`) to one `JumpBack`. Reverification and the full oracle passed. | Roughly 135M fewer dispatches on that path is an estimate, not a measured time saving. A general layout must not hardcode block IDs. |
| [Permute](../benchmarks/suites/awfy/micro/permute.kgr#L4-L28) | About 37.476M `LoadConst ()` operations (11.43% of 328M instructions) split between callers and callees. Changing five unused call destinations to `DiscardUnit` removed caller-side loads and passed the full oracle. | Callee returns and joins still materialized Unit. The timing benefit and elimination of both halves remain open. `v` is **`var`**, not `val`; optimized `swap` reads the field twice, not three times. |
| [Mandelbrot](../benchmarks/suites/awfy/micro/mandelbrot.kgr#L19-L30) | Release MIR still joins a comparison result and `false` before branching on `not_done && z < 50`. An explicit exit exposed `JumpIfLtI32Imm`. | No stable timing win from that spelling. Test direct condition lowering independently of numeric specialization. |

The earlier [List profiling run](performance-baseline.md#what-to-investigate-first)
used Release plus symbols. Of 4,901 samples, 1,548 (31.6%) landed in the
common fetch/dispatch sequence spanning the PC check, 12-byte record address
calculation and indirect jump. Sampling location is not removable time. The
26.4% reference moves in List and 32.3% total moves in Permute are dynamic
instruction shares, not evidence that all copies are redundant.

### Systemic causes at baseline

1. **Different kinds of liveness are mixed.** A source binding, an SSA value,
   a physical slot and a GC root have different lifetimes. Debug availability
   contributed to MIR liveness. Removing a statement stop alone
   neither frees a local slot nor proves a reference dead.
2. **Consumers rediscover facts from incidental instruction order.** A literal
   hoisted by LICM can cease to match an adjacent-immediate pattern. Promoting a
   loop variable can destroy the `StoreLocal` pattern used by `ForLoop`.
   Optimize from definitions and control flow, not accidental adjacency.
3. **Legality is coarser than the transformations.** Eliminating a first read,
   reusing a successful read and executing it before a guard require different
   proofs. A write to an array element is not a write to the struct field that
   holds the array. Different SSA receivers, however, may alias.
4. **Identity, order and representation were conflated.** `BlockId`
   influenced both traversal and branch direction. A wire word PC was also
   the executing frame's cursor. Separate these at the owning boundary, not
   by introducing a second general-purpose compiler IR.
5. **Optimization has a cost.** Longer live ranges, extra block arguments,
   larger frames, repeated analyses and link-time tables can outweigh fewer
   instructions. Measure them before retaining a more complex model.

## 2. Target architecture and ownership

```text
Checked HIR / Sema
  → context-aware source lowering (value / condition / discard)
  → verified MIR (existing SSA temporaries, explicit locals and cells)
  → Release: constant simplification, rotation, pruned local promotion,
             copies, memory and CFG simplification, CSE, LICM,
             final cleanup and fresh verification
  → Compact backend: operand selection, block layout, typed slot allocation,
                     edge copies, branch assembly and source locations
  → independently verified portable KBC
      ├─ Runtime linker → dense interpreter instructions → register VM
      └─ existing checked Compact projection → Cranelift JIT / AOT
```

The [architecture](architecture.md#L20-L21) does not give native codegen a
second source or SSA entry point. No source analysis is required at execution.
Debug and Release share language semantics, evaluation order, exact checked
arithmetic, completed effects, [call selection](spec/module-activation.md#live-installations-and-call-selection),
[execution boundaries](spec/execution.md) and source attribution. Physical PCs
and optimized-out local availability need not be identical across builds.

| Fact | Owner and lifetime | Consumers |
| --- | --- | --- |
| Exact types, carriers, field mutability and layout | Verified declarations and MIR semantic slots; derive field facts from `(owner, slot)`, not a duplicated writable flag | Legality, operand selection, independent Compact verification |
| CFG, dominance, loop membership, def-use | Function-local analysis of the current MIR; invalidate after relevant edge or definition changes | Promotion, SCCP, GVN, rotation, LICM, layout |
| Effects and proof of a legal transformation | Instruction effects plus operation-specific facts at that program point | DCE, forwarding, motion and specialization |
| Binding identity, statement stops and fault origins | Source provenance through MIR; backend maps surviving points to physical locations | Debugger, faults, backtraces, update evidence |
| Execution order and physical slots | One backend layout per selected function; runtime execution indices belong to the linked body and its lease | Branches, intervals, edges, assembly, runtime transfer and resume |

Prefer short-lived analysis over a permanent pass manager or cross-build cache.
Recompute invalidated facts when needed. A transform must never publish stale
verification, suspension masks or update records. The List probe initially
failed with `Updates(InvalidEvidence)` after semantic block renumbering; the
normal [update refresh](../crates/kagari-mir/src/program/updates.rs#L139-L164)
and [program verification](../crates/kagari-mir/src/program.rs#L199-L219) are
mandatory for edited MIR. Physical layout alone should not rewrite semantic IDs.

### Primary sources and limits of the analogy

| Mechanism | Reference | Kagari decision |
| --- | --- | --- |
| SSA promotion | LLVM 18.1.8 [PromoteMemoryToRegister](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/lib/Transforms/Utils/PromoteMemoryToRegister.cpp); Braun et al. (2013), [Simple and Efficient Construction of SSA Form](https://doi.org/10.1007/978-3-642-37051-9_6) | Kagari already has a complete CFG, block arguments and typed SSA temporaries. Use pruned placement on this graph, not a second sealed-block builder. Preserve captured storage. |
| Speculation and memory effects | LLVM 18.1.8 [ValueTracking](https://github.com/llvm/llvm-project/blob/llvmorg-18.1.8/llvm/include/llvm/Analysis/ValueTracking.h) and [MemorySSA](https://releases.llvm.org/18.1.8/docs/MemorySSA.html) | Distinguish motion from reuse. Start with a small set of memory locations and conservative joins, not LLVM's full memory IR. Checked overflow and script traps are observable. |
| Allocation and observation | Wimmer and Franz (2010), [Linear Scan Register Allocation on SSA Form](https://doi.org/10.1145/1772954.1772979); Rust 1.85.0 [MIR variable debug information](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/mir/mod.rs) | VM slots are typed memory, not scarce CPU registers. Reuse noninterfering locations; do not extend Release live ranges to preserve names. |
| Interpretation | [Lua 5.4 VM](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute); OpenJDK 17.0.7+7 [template dispatch](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L343-L390) and [resolved field access](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L3493-L3535) | Resolve known operands once at link time. Neither Java's stack machine nor assembly templates nor runtime bytecode patching are required. |

### What `javac` already avoids before interpretation

The local Zulu OpenJDK 17.0.7+7 `javap -c -p` disassembly of AWFY
[Java Sieve](../benchmarks/upstream/awfy/java/Sieve.java#L34-L53) illustrates
three decisions relevant to [Kagari Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L3-L18).
These inform existing phases, not new passes:

- **Consumer demand (`CM02`).** Both `<=` loops branch directly to their exits
  with `if_icmpgt` (bytecode offsets 8 and 33). In the same class, `verifyResult`
  needs a boolean return and emits `iconst_1`/`iconst_0`. [Conditional generation](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Gen.java#L2144-L2175)
  keeps short-circuit edges until [a value is requested](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Items.java#L777-L798).
  Likewise, [statement context](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Gen.java#L1736-L1749)
  can avoid saving the old value of `i++`. Java `void` is not Kagari Unit:
  omit an unused payload, not effects or a required value at a typed boundary.
- **In-place updates (`CM02`, `CM04`).** `primeCount++` and `i++` use
  [`iinc`](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Items.java#L413-L424)
  at offsets 20 and 53; `k += i` still loads, adds and stores. Prefer an existing
  immediate operation with shared source/destination when legal. Unlike Java
  `int`, checked updates must trap before committing an overflowing result.
- **Simple cleanup (`CM04`).** `javac` [removes jumps to the next instruction](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Code.java#L1480-L1504)
  and [reclaims local slots at scope exit](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/jdk.compiler/share/classes/com/sun/tools/javac/jvm/Code.java#L2231-L2235).
  Its operand stack carries expression temporaries. Kagari's register VM must
  account for those lifetimes explicitly; scope reuse alone is not a substitute.

These are class-file observations, not dynamic dispatch counts or evidence for
any particular speedup. See [post-CM06 research](#post-cm06-hotspot-interpreter-research)
for what HotSpot can still do without a method JIT.

## 3. Phased remediation

Each phase must build and preserve existing behavior outside its stated policy
change. Substeps are checkpoints within the same phase. An experiment can end
with a documented rejection; a failed correctness gate cannot. Keep the
cheapest model that meets the measured need.

### `CM00` — Establish diagnostics before implementation

- Freeze the current interpreter baseline before changing lowering. Use the
  [AWFY workflow](../benchmarks/suites/awfy/README.md) for general performance,
  `matched` and `micro` for isolated mechanisms. Keep input, worker, features,
  machine, toolchain, GC mode, cache state and process order with the evidence.
- Expose developer-only, function-filtered MIR before/after dumps, CFG edges,
  pass changes/work/time and final KBC disassembly. Reuse MIR `Display`, the
  existing compiler entry points and `kg inspect`; do not introduce another
  compiler, benchmark runner or permanent execution probe.
- Record absolute counts of moves by kind (value, edge, argument), branches,
  immediate operands, logical instructions, wire words, locals/temporaries,
  peak live values, per-bank slots and outgoing maxima. Measure compile, verify,
  link and execute separately, including peak analysis memory and linked bytes.
- Distinguish observer events, wire instructions and real execution dispatches.
  Attribute counts and timings in separate runs on identical inputs. Only divide
  time by counts when routing is comparable; flag self-tail or fusion differences.
  Do not combine `count --reduced` (check inputs) with dev or full timings.

**Gate:** reproduce the four original shapes or explain current differences.
One command per selected diagnostic is sufficient; no IDE or reporting UI.

### `CM01` — Separate observation, execution and root lifetimes

- `None` and `Debug` preserve statement stops and inspectable local homes.
  `Release` preserves fault, call, backtrace and cancellation origins and
  best-effort variable locations, not execution solely to preserve a watch.
  Keep source retention independent of optimization and debugger attachment.
  Exercise real [CLI defaults](../crates/kagari-cli/src/compact.rs#L68-L101),
  [export/prepare defaults](../crates/kagari/src/engine/source/exports.rs#L38-L51)
  and explicitly selected debug builds, not just a test-only emitter setting.
- Separate program demand from [debug availability](../crates/kagari-mir/src/verify/analysis.rs#L116-L160)
  at terminators **and** ordinary instructions. Derive Release variable ranges
  from surviving locations or constants; report unavailable rather than a stale
  reused slot. Do not emit watch-only retention for unavailable variables.
  Preserve shadowing, captures and Debug-only references across real awaits.
- Address [statement retention](../crates/kagari-mir/src/passes/dead.rs#L180-L199),
  [copy provenance](../crates/kagari-mir/src/passes/copies.rs#L206-L234),
  [CSE](../crates/kagari-mir/src/passes/cse.rs#L88-L124), [LICM](../crates/kagari-mir/src/passes/licm.rs#L201-L230),
  [CFG barriers](../crates/kagari-mir/src/passes/cfg.rs#L410-L415) and
  [physical watches](../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs#L81-L122)
  consistently. `StoreLocal` has no SSA output and is an effect; removing
  `distinct_stop` alone cannot delete it. Leave general dead-local removal to
  promotion in CM03 rather than adding a temporary store eliminator.
- Running allocations currently pass [Scratch refs](../crates/kagari-runtime/src/vm/aggregate.rs#L273-L276)
  to [marking](../crates/kagari-runtime/src/heap.rs#L805-L819). Parked chains
  [distinguish program and watch demand](../crates/kagari-runtime/src/vm/parking.rs#L177-L197).
  Preserve these ownership rules. Measure scanned/retained references and
  parked bytes; do not assume MIR root masks already drive running collections.

**Gate:** compare Release and Debug values, traps and completed effects, including
shadowed watches across GC/await. Release may omit dead pure statements, never
required update evidence or actual program roots. Update the [debugger contract](spec/debugger.md)
when implementing the policy; do not merely move failing Release tests to Debug.

### `CM02` — Lower by context and select operands by definition

1. Introduce value, condition and discard contexts in source lowering. Branch
   directly for `if`, `while`, `&&`, `||`, `!`, pattern tests and match guards.
   Keep a value-producing join when a boolean is actually consumed. Evaluate
   operands once, left to right, including effects in guards and short circuits.
2. Use [`DiscardUnit`](../crates/kagari-mir/src/instruction.rs#L43-L55) for
   unused successful Unit results of calls/awaits. Eliminate unconsumed Unit
   joins and emit `ReturnUnit` without loading `()` on the return path. Keep
   `Diverges` distinct. A generic argument, `Some(())`, a used binding or an
   observable Debug value can still require materialization. See [completion](../crates/kagari-compiler/src/source/lower/completion.rs#L52-L64)
   and [result emission](../crates/kagari-compiler/src/bytecode/compact_emit/function/result.rs#L15-L46).
3. Canonicalize the six built-in integer comparisons using operand order and
   branch polarity **after** evaluation. For `a <= b`, branch to the false edge
   on `b < a`. Do not apply integer complement rules to NaN or overloaded
   comparisons. [Compact](../crates/kagari-bytecode/src/word.rs#L17-L25) has
   `JumpIfEqI32`, `JumpIfLtI32` and signed-i8 `JumpIfLtI32Imm`, not a family for
   every width. Use them where legal; retain typed fallback elsewhere. Do not
   narrow operands or rewrite boundary constants with overflowing `+1`.
4. Use [def/use information](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs#L145-L179)
   and [literal facts](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/literals.rs#L23-L96)
   at each consumer, even after sharing or hoisting. Select an encodable immediate
   even if another use needs a register; erase the producer only if all demands
   are satisfied. Retain order constraints for effectful multi-op patterns.

**Gate:** Sieve branches without `NumericBinary I32.Le` in its hot conditions;
Permute removes both unused Unit loads; Mandelbrot has no transient boolean
join for the loop guard. Check shared/nonadjacent literals, signed extremes,
NaN, short-circuit effects, used Unit and diverging paths. Inspect final code
as well as MIR. Do not require new wire operations for these cases.

### `CM03` — Promote locals without losing existing optimizations

#### A. Legality, memory facts and pruned SSA

- Build on [instruction effects](../crates/kagari-mir/src/instruction.rs#L280-L360)
  and [DCE roots](../crates/kagari-mir/src/passes/dead.rs#L372-L379). Answer
  separately whether an operation may be deleted, reused after a dominating
  successful evaluation, or speculated onto a new path. For example, a checked
  division cannot be moved above its guard; a second identical division may
  reuse its successful result. Preserve first traps, allocations with observable
  effects, update evidence, checked widths and floating-point bit semantics.
- Refine [memory forwarding](../crates/kagari-mir/src/passes/memory.rs#L75-L151)
  with struct field `(owner, slot)`, array element, cell, static and unknown
  locations. Consult the [verified field layout](../crates/kagari-mir/src/verify/operation.rs#L695-L720)
  rather than copying `mutable` into every `AggregateFieldRef`. In `swap`,
  `self.v[i] = x` changes array contents, not `self.v`; `alias.v = other` can
  change the field. Immutable bindings do not freeze their referents.
  Start within a block. Across blocks, require the same available value on
  **all** incoming paths, including backedges. Dominance alone misses alias
  writes on one arm. Conservatively kill relevant facts at unknown calls,
  callbacks, initializers and suspension. Keep [alias and trap oracles](../crates/kagari-mir/src/passes/memory/tests.rs#L154).
- Promote only eligible direct locals. Reuse [dominance](../crates/kagari-mir/src/function/dominance.rs)
  and [typed block parameters](../crates/kagari-mir/src/verify/ssa.rs#L146-L204);
  place parameters only at live joins, rename uses and eliminate trivial
  parameters. Preserve entry parameter/capture homes, exact carriers, definite
  initialization and uninhabited paths. Captured mutable storage remains a
  `Cell`; no invented default values. Preserve parallel edge semantics.

#### B. Keep loop analysis and selection working across promotion

- Before enabling promotion by default, migrate [rotation](../crates/kagari-mir/src/passes/rotation.rs#L28-L56)
  and [counted-loop selection](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs#L137-L237).
  Rotation used to exclude parameterized headers; fusion expected an adjacent
  `StoreLocal`. Both assumptions break for `header(i) → next = checked_add(i, step)
  → header(next)`. Share natural-loop headers, latches, members, exits and
  preheaders derived from dominance. Recognize induction from the backedge
  value. Fall back to ordinary control flow for unsupported or irreducible CFGs.
- Model `ForLoop` as a constrained update: the old/new counter must be able to
  share a home, the limit must be distinct and stable, and required edge copies
  must run on the correct edge. Preserve update overflow, commit-before-test,
  `!=` steps that can skip the limit, cancellation on taken backedges and both
  source origins. Keep [existing fused and unfused controls](../crates/kagari-compiler/src/bytecode/compact_emit/tests/branches.rs#L184-L309).

#### C. Bounded cleanup and analysis cost

- Run promotion once. Reuse the [SCCP worklist](../crates/kagari-mir/src/passes/constants.rs#L100-L242),
  [dominator-scoped scalar CSE](../crates/kagari-mir/src/passes/cse.rs#L40-L83)
  and constructor elision. Follow early simplification with forwarding, then
  bounded loop transforms, then copy/parameter cleanup, CFG simplification and
  DCE. Repeat cheap cleanup only on reported changes with a finite cap. Do not
  rerun every pass three times. Keep a function-wide growth cap for rotation;
  [collect backedges once](../crates/kagari-mir/src/passes/rotation.rs#L135-L166)
  rather than walking the whole CFG per candidate.
- Separate mandatory input/verification limits and cancellation from optional
  optimization effort. [`Work`](../crates/kagari-mir/src/passes.rs#L156-L183)
  exhaustion is an error; do not catch it and publish partial edits. Skip an
  optional transform **before** mutation if its bounded work cannot fit, or
  discard the candidate and use a complete reverified result. Never skip final
  verification or silently increase hard limits.
- [Point analysis](../crates/kagari-mir/src/verify/analysis.rs#L14-L91) budgets
  three dense bitsets per point: `points × ceil((temps + locals)/64) × 24`
  bytes before headers and scratch. At 10,000 points and 10,000 IDs this is
  about 36 MiB; at 20,000 each, 143 MiB, above the shared 64 MiB limit. These
  are estimates, not measured peaks. [Compaction](../crates/kagari-mir/src/passes/compaction.rs#L15-L26)
  deletes instructions and blocks, not all dead value IDs. Measure peak bytes,
  work and retained IDs on scaled straight-line and branch-heavy functions.
  Prefer dense live-ID remapping and block live-in/out plus reverse scans where
  justified. Preserve per-point facts required for suspension, tuple projection,
  diagnostics or verification; audit consumers before removing storage.

**Gate:** promoted loops retain eligible fusions, `swap` needs one field load,
no avoidable SSA aliases survive, and checked errors remain ordered. Cover a
one-arm alias write, loop-carried values, nested exits, captures and await.
Compare compile time, peak analysis bytes and accepted input scale against CM00.

### `CM04` — Lay out blocks and allocate typed registers

#### A. Separate block identity from physical order

- Own a single layout in `compact_emit`, mapping `BlockId` to emission position
  and back. Start with reverse postorder, keep loop traces contiguous, prefer
  common fallthrough and place cold exits later. Infer direction from
  [layout positions](../crates/kagari-compiler/src/bytecode/compact_emit/layout.rs#L17-L75), never numeric IDs.
  Source identities and verified MIR logical offsets are not physical addresses.
- Use that order consistently for fusion eligibility, [interval positions](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs#L35-L108),
  edge copies, watches, polarity and assembly. Select operands first; resolve
  layout-dependent forms against actual positions. [Conditional jumps are
  forward-only](../crates/kagari-bytecode/src/verify/structure/ops.rs#L272-L305).
  Invert or use a legal transfer block when necessary. Never skip edge copies
  or remove the only cancellable backedge of a cycle.

**Gate:** List's successful traversal has at most 13 dispatches and one
unconditional transfer, itself the `JumpBack`. Exercise nontrivial joins,
multiple exits, switch targets and cancellation, not just that trace.

#### B. Unify eligible locations, retaining exact slot types

- Combine promoted locals and temporaries in one linear scan per bank, still
  keyed by **exact `SlotType`**. [Compact verification](../crates/kagari-bytecode/src/verify/structure.rs#L173-L218)
  fixes parameter prefixes and each slot's semantic type. Nonoverlapping `i32`
  and `f64` do not yet share a KBC slot. Measure a bank-only lower bound before
  considering a new type-state verifier or a second physical remap.
- Coalesce compatible values and block arguments only when live ranges allow.
  Keep the [parallel-copy cycle resolver](../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs#L169-L229).
  Allow cheap literal rematerialization instead of extending a live range over
  calls or awaits. Track peak slots, frame bytes, scanned refs and [parked
  scalar prefixes](../crates/kagari-runtime/src/vm/parking.rs#L68-L93), not just moves.

**Gate:** compare absolute value/edge moves and frame sizes on List and Permute.
Retain required swaps, source snapshots, GC roots and suspension masks. Check
both same-type reuse and rejection of mistyped source-free programs.

#### C. Decide the call-window contract separately

[Staging](../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L852-L890)
places arguments after locals. [`MoveToOut*`](../crates/kagari-bytecode/src/verify/structure/ops.rs#L183-L203)
establishes an exact typed write consumed by [window dataflow](../crates/kagari-bytecode/src/verify/flow.rs#L78-L130).
This is not merely allocator affinity. For `foo(a + b)`, compare a verified final
producer writing directly to the outgoing area against calling from a contiguous
ordinary range. Measure against today's overlapping [frame handoff](../crates/kagari-runtime/src/vm/call.rs#L418-L456).

**Decision gate:** retain staging unless one model wins and has a complete
proof for `foo(a(), b(), c())`, nested calls, live-through values, aliasing,
closures, reentry, failed calls, clean windows at await/backedges and reference
retirement. Keep input evaluation once and left to right. Any change to KBC
admission, calling convention or other consumers requires an explicit bounded
migration decision before integration; do not weaken verification or ship both
protocols as speculative alternatives.

### `CM05` — Reduce work per interpreted instruction

Test each mechanism separately on the post-CM04 compiler. Do not change the
wire format for execution-only specialization. Use profiling symbols and
optimized machine code to verify actual checks, dispatches and addressing.

#### A. Dense execution PC

- Translate verified instruction starts and targets once per linked body into
  contiguous `ExecPc` positions. Keep the same coordinate in the interpreter,
  frames, ordinary calls/returns, effects, parking and resume. [Return advances
  the caller directly](../crates/kagari-runtime/src/vm/dispatch.rs#L468-L477);
  converting PCs on every return would move rather than remove work.
- Translate closure entry, switch destinations, self-tail sites and park facts
  at link time. Preserve the executing call/await location separately from its
  continuation semantics. Map word PCs only at actual consumers such as source
  origins, debugger ranges and [native projection boundaries](../crates/kagari-runtime/src/vm/jit/call.rs#L22-L38).
  Use the frame's selected body/lease across reload. Measure whether a retained
  full reverse map is needed. Include maps, padding and specialization tables
  in linked bytes, not just the [record size](../crates/kagari-bytecode/src/word/read.rs#L285-L294).

#### B. Frame-local register access

Compare today's [absolute bank indexing](../crates/kagari-runtime/src/vm/dispatch.rs#L100-L159)
with frame-local slices and a narrowly verified window. Establish capacity and
operand guarantees at admission/entry. Reacquire windows after frame changes,
Scratch growth, observation, host reentry, unwinding and park/restore. No live
borrow or cached pointer across invalidation. Verify bounds-check elimination,
spills and code size in assembly; do not assume slices are faster or introduce
unchecked access on the strength of static types alone.

#### C. Typed handlers and leaf operations

- [Float add/multiply already have direct keys](../crates/kagari-runtime/src/code/numeric.rs#L42-L75).
  Measure remaining indexed operations such as `f64` subtraction, division and
  comparisons. Specialize only justified hot forms at link time, preserving one
  numeric semantics owner and tested fallback for other forms.
- Distinguish pure, leaf, frame-transfer, managed and cold-error work when
  designing handlers, **not** via another runtime classification switch.
  [Effect dispatch](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L18-L38)
  now accepts the fetched record after PC publication. List ran
  58.39M `GetEnumPayloadRef` operations. Investigate a direct leaf path with
  precise cold fault construction. Reuse positive bank/offset proofs without
  deleting dynamic variant, array bounds, object validity, aliasing, borrow or
  GC obligations. Publish state before allocation, reentry, suspension and
  observation; preserve the exact faulting operation on failure.

**Gate:** accept only measured wins without unexplained control regressions.
Check retained old frames, ordinary inner calls, cancellation, GC under reentry,
source-free execution and resumed awaits. Confirm that a denser loop did not
make calls, linking or memory use disproportionately more expensive.

### `CM06` — Integrated interpreter acceptance

- Compare pre-CM01 and post-CM05 on the [official 14-case AWFY suite](../benchmarks/suites/awfy/README.md#official-size-comparison)
  and focused `matched`/`micro` controls. Use live VM/Lua pairs for scoring;
  `java-int` is a reference. The engineering target is parity with Lua, not a
  guaranteed result. Report all cases, outliers, incomplete rounds and unscored
  comparisons. Do not score library or embedding workloads as AWFY.
- Report wall time, compatible dynamic counts and amortized time, compilation
  and link time, peak analysis memory, KBC/linked size and frame pressure. If a
  target is missed, diagnose the remaining dominant mechanism before adding
  another specialization. An observed reduction in instructions is not itself
  performance acceptance.
- Sample affected compiler, verifier, interpreter, debugger, GC, async, reload
  and existing native-projection contracts locally. Follow [repository checks](../AGENTS.md)
  at implementation checkpoints; full workspace tests and exhaustive backend,
  platform and safety matrices remain CI scope. Do not call an unrun gate passed.

Focused feedback examples (not a request to run every suite at every step):

```sh
uv run python scripts/bench.py run awfy --only sieve,mandelbrot,list,permute
uv run python scripts/bench.py count awfy --only sieve
uv run python scripts/bench.py run matched --only calls --interpreter-only
uv run python scripts/bench.py run awfy --full --engines vm,lua
```

### Integrated evaluation

**CM06 is not performance acceptance.** On the [recorded machine, build and inputs](performance-baseline.md#compiler-modernization-awfy-windows-2026-12-13),
the CPU-pinned development comparison took **16.0% less time** overall. The
separate official VM/Lua run scored **0.7181×**; only Storage, Richards and
Havlak were faster than Lua. No isolated CM02/CM04 timing snapshots or full-size
old/new ABBA were collected. Do not attribute the overall gain to one pass.

**CM00 diagnostics.** Freeze before editing with `uv run python scripts/bench.py
freeze --name cm00-a7ab9a22c --suite awfy`. In a debug-assertions build, set
`KAGARI_DEV_MIR` to an exact MIR function name. For example, `counted` on
`kg build crates/kagari-compiler/tests/fixtures/compact-branches.kgr` shows
[pass work and CFGs](../crates/kagari-mir/src/passes/diagnostics.rs) and
[emission counts](../crates/kagari-compiler/src/bytecode/compact_emit/assembly.rs#L135-L182):
6 instructions, 7 words, 1 branch, 1 immediate, 2 edge moves, no value or
argument moves and 4 scalars in Release output. Use `kg inspect` for operands.
The diagnostic code is absent from the workspace Release compiler.

**CM01.** Running GC still scans Scratch refs. In the [shadowed-watch test](../crates/kagari-runtime/src/vm/tests/async_execution/debug_shadowing.rs),
a temporary probe at the two real awaits measured the following. Each resumed
through forced GC to result 7. Payload counts initialized frame, reference and
scalar vector contents only, excluding capacity, root slab and traced objects.

| Policy | Locals at stops | Retained refs | Watch-only refs | Parked payload B |
| --- | ---: | ---: | ---: | ---: |
| None | 8 / 9 | 4 / 3 | 3 / 3 | 200 / 176 |
| Debug | 6 / 4 | 4 / 3 | 3 / 3 | 160 / 136 |
| Release | 3 / 2 | 1 / 0 | 0 / 0 | 72 / 48 |

**CM02–CM04.** [Condition lowering](../crates/kagari-compiler/src/source/lower/expr/control.rs)
keeps short-circuit effects without materializing a boolean just to branch.
The [pass order](../crates/kagari-mir/src/passes.rs#L124-L153) rotates closed
conditions before copies share their snapshots (growth cap 256 per function).
[Pruned promotion](../crates/kagari-mir/src/passes/promotion.rs#L18-L88)
keeps parameter and Cell homes, skips suspending functions and unreachable
CFGs, reuses eliminated load IDs and skips optional plans that exceed their
budget or widen verifier bitsets. Forwarding distinguishes concrete field
slots, elements and cells; unknown effects invalidate memory facts. More than
32 available facts or an unprocessed backedge yields no propagated snapshot.
The final dead-code mark also identifies aliases; no whole-pipeline fixed point.

Physical reverse postorder prefers true fallthrough, not profile-guided order.
[Typed linear scan](../crates/kagari-compiler/src/bytecode/compact_emit/slots/scan.rs)
shares eligible homes in Release. [Loop fusion](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs#L261-L290)
commits only after allocation confirms a shared counter, distinct limit and
copy-free taken edge. **Keep `MoveToOut*`**: neither alternate protocol has
proved the CM04-C lifetime and verifier requirements. No speedup assumed.

Static Release disassembly, before → after; moves exclude outgoing staging.
Slot columns are refs/scalars, not dynamic scans. `swap` reads `v` once instead
of twice. List's successful traversal takes **9** dispatches instead of 18,
with one `JumpBack`. `tak`'s unchanged total still adds two scanned ref slots.

| Function | Instructions | Value + edge moves | Slots |
| --- | ---: | ---: | ---: |
| `is_shorter_than` | 24 → 15 | 6 → 2 | 10/1 → 7/1 |
| `tak` | 56 → 52 | 7 → 7 | 12/4 → 14/2 |
| `swap` | 10 → 6 | 2 → 0 | 3/5 → 2/4 |
| `permute` | 43 → 28 | 7 → 3 | 2/9 → 2/4 |
| `sieve` | 33 → 19 | 5 → 0 | — |
| `mandelbrot` | 98 → 73 | 25 → 18 | — |
| `advance` | 108 → 96 | 5 → 1 | — |

Full-size `count awfy --only sieve,mandelbrot,list,permute` is a separate
observed execution. Old counts are rounded. The last column divides full VM
time by observed events for scale only; observer-dependent self-tail routing
precludes treating this as handler latency or a before/after cost comparison.

| Case | Old events | New events | Remaining work | ns/event |
| --- | ---: | ---: | --- | ---: |
| Sieve | 399.5M | 294,204,009 | 50.211M `JumpIfLtI32`, no generic hot `Le` | 2.84 |
| Mandelbrot | 173.2M | 138,091,422 | 74.507M `NumericBinary`, no guard join | 2.21 |
| Permute | 328.0M | 218,416,013 | 47.557M outgoing moves, 18.740M direct calls; 37.476M unused Unit loads gone | 4.39 |
| List | 614.9M | 355,291,511 | 66.849M false branches, 62.634M variant tests, 58.391M payload and 57.339M field reads, 29.672M outgoing moves | 3.65 |

**CM05.** [Dense linked records](../crates/kagari-runtime/src/code/control.rs#L15-L146)
use an 8-byte rank/start index per 32 words only for mixed-width functions.
Switch targets are site-relative on wire and linked per use. The frame stays
24 B. List's 247 functions shrank from 1,366,099 to 1,312,181 KBC bytes.
Prepared records plus start index: `5748 × 12 = 68,976` B before versus
`3634 × 12 + 2504 = 46,112` B for 5,139 words now. This combines compiler
and linker changes and excludes headers, switch data and other side tables.

- **Reject frame slices.** In optimized dispatch assembly, checked absolute
  indexing → frame slices left 63 bounds panic sites, increased slice failure
  sites 3 → 25, stack space 600 → 616 B and instruction lines 4,328 → 4,607.
  These are static counts, not executed branches. No unchecked window added.
- Linked `f64` subtract, divide and greater-than use the shared evaluator.
  [Reference payload reads](../crates/kagari-runtime/src/vm/aggregate.rs#L316-L387)
  check the tag on the leaf path and delegate faults to the full handler.
  CPU 4, identical KBC, ABBA against the intermediate generic tag-check path:
  NBody −9.3%, Bounce −11.7%, List −13.0%, Sieve +0.8%, Json −0.9% time.
  This isolates tag handling, not the dense PC or numeric keys individually.

**Remaining costs and acceptance limits:**

- NBody dev time rose 4.5% in the suite. With CPU 4, two warmups, seven
  samples, 100 ms target and median of three runs per combination, old/new
  KBC took **49.326/46.769 ms on the old VM** and **52.694/50.066 ms on the
  new VM**. The compiler helped both VMs; the interpreter lost time on both
  streams. Profile the same KBC before blaming PC layout, numeric keys or
  field dispatch. Do not add another specialization on this evidence alone.
- `matched --only calls --interpreter-only`: VM 260.4 µs, Lua 205.3 µs.
  `micro --only result_chain,option_chain --kagari-only --runs 2`: 4,588.90
  and 4,211.95 µs respectively; checksums passed. Separate CPU 4 ABBA setup
  medians (four records per revision across both micros): source to artifact
  422.51 → 412.52 ms, prepare 67.87 → 68.00 ms, link **10.92 → 12.15 ms**.
  Recheck link cost separately; too few samples for a stable cold-start claim.
- With `KAGARI_DEV_MIR=scale`, build `scale(b: bool, x: i32) -> i32` starting
  at `var v = x`, repeating `v += 1;` or `if b { v += 1; } else { v += 2; }`,
  then returning `v`. At 128/512 repeats, retained point bitsets before → after
  passes were 86,688 → 22,008 / 1,231,200 → 309,000 B (linear, module work
  13,323 / 52,491) and 554,400 → 323,640 / 8,410,464 → 4,907,016 B (branches,
  work 95,166 / 379,710). All built, but growth is still near quadratic.
  These are not peak RSS, a prior-compiler comparison or a maximum-input proof.
- Local filtered tests covered MIR promotion, rotation, aliases and traps,
  lowering, typed layout, invalid Compact inputs, debugger stops, source-free
  execution, async GC and resume, calls, cancellation, reload, CLI/SDK and
  sampled native projections. Structure, formatting and workspace Clippy passed.
  Full workspace tests and exhaustive feature, backend and platform matrices
  remain CI-only. Peak analysis allocation and total linked memory remain unmeasured.

### Field dispatch follow-up

**CM06 follow-up against `2663762ad`.** The [paired measurements](performance-baseline.md#linked-field-dispatch-awfy-windows-2026-12-13)
show −10.47% time across 14 dev cases and −20.07% for full NBody on identical
KBC. Full live VM/Lua score: **0.7329×**, still below parity. This addresses a
measured cost, not a unique causal explanation of the previous NBody regression.

`uv run python scripts/bench.py count awfy --only nbody` observed 201,250,773
instructions: 84,250,231 `NumericBinary`, 73,000,159 field accesses and 9,250,037
`CallNative`. Unlike the original four controls, [NBody](../benchmarks/suites/awfy/micro/nbody.kgr#L118-L148)
uses array length and `sqrt` in the loop. Its total time is not a scalar-only
measurement. With `profile awfy --only nbody` use the profiling build, not
ordinary Release (98.84% unresolved). The symbolized control had 4,341 RIP
samples: 922 in `try_field` (21.2%) and 2,446 in `drive_until_boundary` (56.3%).
`llvm-objdump -d` at the PDB-verified function RVAs showed four dispatch call
sites to one out-of-line handler, which checked a site index, addressed a
24-byte record and decoded the field kind before checking the receiver.

Keep [direct field operands](architecture/runtime/scalar-execution.md) and
inline just the nonallocating field transfer. As with the OpenJDK 17 resolved
field mechanism above, the opcode already identifies the kind. Unlike HotSpot,
Kagari knows its split-bank layout when linking a verified body and never
patches live bytecode. The [wire selectors](../crates/kagari-bytecode/src/word/form.rs#L480-L515)
fit in 16 bits; no change to KBC or native ABI. The selected body owns its
packed extension across reload. Wrong variants, bounds and storage faults
still go through the precise effect path. On the candidate, the sampled
field arm compares the actual tag against the high half of the operand
inside dispatch. 3,234/4,482 samples now fall inside the loop **including**
field work, not 72% dispatch overhead. Release PE `.text` grew 1,568 bytes;
the profiling loop's stack reservation rose from 568 to 584 bytes.

Exploratory CPU 4 dev ABBA screens used the same settings as the paired run.
Keep the combined design, not a general policy of inlining more handlers:

- Packing alone with a generic decoder was slower in both orders. Against
  inlining alone, the combined version reduced NBody/Bounce/List time by
  4.2/5.0/5.4% respectively in one screen. Changes to unrelated scalar cases
  indicate layout sensitivity; do not attribute the entire gain to table reads.
- Also forcing `try_enum_tag` inline cost 3.1% across the eight-case screen
  (NBody, Bounce, List, Mandelbrot, Sieve, Permute, Towers, Json). Splitting
  observed/unobserved loops via a const parameter cost 0.06% on all 14 dev
  cases and added 13,312 executable bytes. Reject both.
- Routing array length through the scalar Native adapter and reusing the
  caller's body helped NBody by roughly 2–5%, but the eight-case aggregate
  slowed in both orders. Retain the original Native protocol. Next isolate
  call-window staging/retirement on call-heavy workloads, not a `sqrt` or
  array-specific opcode. No unchecked bank access or templates introduced.

Local tests covered mixed layouts, wrong-tag fault PC and no failed write,
GC, reload, field mutations, projected roots and selected cancellation paths.
`check awfy --engines jit --only nbody,list,richards` confirmed actual native
routes and oracles without scoring. The new width boundary test writes scalar
field 256 without changing field zero. A generated 257-field **constructor**
hit `Update { stage: "capture preoptimization evidence", error: LimitExceeded }`
while lowering, before runtime. Reproduce by constructing all `f0: 0` through
`f256: 256` in `main` and calling `update` in the [width test](../crates/kagari-runtime/src/vm/tests/aggregates.rs#L145-L172).
The runtime test instead supplies the same rooted layout. Compiler update
evidence scaling remains open under CM03-C; no limits were relaxed. Structure,
format, workspace Clippy and diff checks passed. Exhaustive matrices remain CI-only.

### Call window follow-up

**CM04-C decision: retain verified staging.** On `030515784`, Permute has
18.740M direct calls and 47.557M outgoing moves, not two copies per argument.
`kg inspect` on the cached AWFY KBC shows `permute(self, n - 1)` staging one
Ref and one Scalar; `swap` stages one Ref and two Scalars. Like Lua 5.4.9
[`OP_CALL`](https://www.lua.org/source/5.4/lvm.c.html#luaV_execute) and
[`luaD_precall`](https://www.lua.org/source/5.4/ldo.c.html#luaD_precall),
the child uses the staged slots in the same interpreter loop. Unlike Lua's
single tagged stack, Kagari has independently verified split windows and
traces the entire live reference bank. A last-use local is not an outgoing
slot: it can remain observable, and a nested argument call consumes its own
window. No KBC, verifier, evaluation order or native ABI change.

- [CallHandoff](../crates/kagari-runtime/src/vm/call.rs#L250-L302) owns
  placement even on the active direct path. Resolve the current target each
  time and carry the already selected body into [dispatch](../crates/kagari-runtime/src/vm/dispatch.rs#L347-L396)
  and back to the [caller](../crates/kagari-runtime/src/vm/dispatch.rs#L430-L477)
  only across that transfer. No persistent target cache. Retained images,
  growth, stack failures, guards and Native preflight retain their slow paths.
- [Scratch](../crates/kagari-runtime/src/vm/scratch.rs#L151-L170) clears the
  gap before the arguments and rebuilds the suffix once, instead of growing
  it with nulls then clearing those slots again. The [window test](../crates/kagari-runtime/src/vm/tests.rs#L393-L428)
  now dirties both sides of the argument; the first unused slot above it
  becomes a callee local. See [root ownership](architecture/runtime.md) and
  [paired results](performance-baseline.md#call-window-handoff-awfy-windows-2026-12-13).

With `uv run python scripts/bench.py profile awfy --only permute`, control
had 172 `memset` and 72 Ref `Vec::resize` samples out of 4,244; final had
0 and 130 out of 4,567. No attribution of every `memset` to calls. Final
`try_enter_direct` appeared in 416 inline samples. `llvm-objdump -d` at the
PDB-resolved dispatch entry shows a 584-byte stack reservation; Release
worker `.text` shrank by 416 bytes (`llvm-objdump -h`). These are separate
builds, not instruction-level proof of individual timing contributions.

Exploratory dev screens (Permute, Towers, List, Json, Sieve, Mandelbrot,
NBody, Bounce; CPU 4, ABBA, means of process medians) ruled out wider changes:

- A loop following `MoveToOut*` fallthrough into `CallDirect` still decoded
  each move, needed a separate observer path and changed aggregate direction
  with order (−1.14%, then +2.42% relative to suffix reset alone). No extra
  staging interpreter or link table. Preserve legal entries between moves.
- Passing the general `ScriptCall` and `ReservedCall` through direct entry
  cost 7.04% against suffix reset alone. Two outlined helpers accounted for
  627 + 424 of 4,593 Permute samples. Forcing both inline still cost 8.56%.
  Share placement, root retirement and restore, not the full reservation.
- Skipping PC publication on ordinary returns had inconsistent results under
  load. Retain publication, the capacity recheck and scalar initialization.

**Open:** full Sieve regressed in both orders. `count awfy --only sieve`
reported 9,001 `CallDirect` among 294,204,009 instructions but 48,204,000
array reads/writes. The [inner loops](../benchmarks/suites/awfy/micro/sieve.kgr#L6-L16)
have no calls. [IE01](#ie01-release-path-reconstruction) reproduced the
regression and compared machine paths; its microarchitectural cause is open.
No full Lua rescore. Local validation: 27 focused runtime cases (windows,
failed admission, GC, capture/receiver binding, reload, parking, debugger,
Native reentry and JIT roots), 7 cancellation-enabled cases and actual
`full-native` oracle checks for Permute, Towers and List. Structure, format
and workspace Clippy passed. Exhaustive matrices remain CI-only.

## 4. Explicit deferrals

| Deferred work | Reopen only when |
| --- | --- |
| MIR inlining, escape analysis and broad scalar replacement | Call selection, allocation observability and measured escaping objects justify it. Private visibility alone does not freeze a callee. |
| Range proofs and bounds/overflow check elimination | Loop facts and guarded range proofs preserve trap order, checked updates and every legal edge. |
| Bank-only heterogeneous slots, full memory SSA or precise running GC maps | Measured slot pressure, alias misses or retained roots justify the new proof and storage costs. |
| Tiering, PICs, native ABI changes and reload-safe native inlining | A separately activated native plan owns them. This plan preserves existing verified projection only. |
| Persistent compiler daemon and function-level incremental compilation | Separate edit/check latency evidence and invalidation ownership exist. |
| Template dispatch, physical register caching, runtime rewriting or new instruction pairs | Reassess [after CM06](#post-cm06-hotspot-interpreter-research) against the portable interpreter, not the original baseline. |

### Post-CM06 HotSpot interpreter research

**IE01–IE04: research and design only.** These IDs are local to this study,
not the older IP13 remediation items. No new backend, ABI or KBC change.
[IE04](#ie04-execution-boundary-and-decision) keeps portable Rust as the
reference and recommends testing the cost of one verified operation before
changing how all operations dispatch. [IE05](#ie05-portable-leaves-and-dispatch-experiments)
subsequently tested that decision. IE06 begins from the post-IE05 implementation.

#### IE01 Release path reconstruction

[Paired timing, machine, hashes, PE ranges and raw RIP classification](performance-baseline.md#interpreter-anatomy-windows-2026-12-13)
compare A (`030515784`) to B (call handoff). Sieve slowed 4.49% and 5.98%
on two logical CPUs; Permute improved 11.90% and 10.15%. The difference is
real for these builds. The claim that the loop simply grew or spilled more
is not supported. Inside the identified Release loop, Mandelbrot has 99.93%
of all samples but its shared fetch path has only 22.42%. Sieve has 68.47%
and 36.89% respectively. Neither percentage measures the cost of `match` alone.

**Which code actually runs?** `kg inspect` on the full Sieve KBC, function
`@238`, shows the following repeating path through [the inner loop](../benchmarks/suites/awfy/micro/sieve.kgr#L10-L13).
The boolean slot also carries the outer test. A constant false is materialized
again each iteration. [Integer immediates](../crates/kagari-bytecode/src/verify/structure/ops.rs#L49-L53)
are not a legal substitute for a boolean. The table counts x64 instructions
on one successful **continuing** iteration from each opcode target up to but
excluding the common observer check. Follow actual branches, counting jumps,
NOPs and calls once, not their callees. These are static path counts, not
retired instructions, micro-ops, latency or a comparison to JVM bytecodes.

| Word / operation | A → B Release target RVA (hex) | A → B instructions |
| --- | --- | ---: |
| 11 `SubI32Imm` k − 1 | `cf7641` → `d09979` | 20 → 20 |
| 12 `LoadConst` false | `cf712e` → `d09485` | 20 → 20 |
| 13 `ArraySetScalar` | `cf79dd` → `d09d07` | 14 → 13 |
| 14 `AddI32` k + i | `cf7987` → `d09cb1` | 23 → 23 |
| 15 `JumpIfLtI32` exit not taken | `cf76e7` → `d09a1f` | 22 → 22 |
| 17 `JumpBack` to word 11 | `cf6fd6` → `d09334` | 3 → 2 |
| Six shared fetches | 6 × 19 | 114 → 114 |
| Total excluding called bodies | | **216 → 214** |

- The [fetch path](../crates/kagari-runtime/src/vm/dispatch.rs#L140-L159)
  tests the observer, checks `ExecPc` against record count, computes `PC × 12`
  with two LEAs, loads the opcode at +11 and range-checks `opcode - 1`.
  The final **one** primary indirect branch uses a signed table displacement
  load, add and `jmp rdx`. Both whole ranges have 32 register-indirect jumps;
  the others are not 31 additional opcode dispatch sites. B uses `r12d` for
  PC and `r14` for body here; A has the opposite assignment. These are local
  observations, not an ABI. `AddI32` reloads the scalar base from `[rbp+198h]`,
  checks both inputs and destination against the scalar bank, branches on
  overflow, sign-extends and stores. Bounds, language overflow and PC validity
  are **three different proofs**. A range branch can also implement the
  `match` default; it is not necessarily redundant validation.
- Release loop range 21,642 → 20,773 bytes; `sub rsp, 0x258` (600 bytes)
  in both, excluding saved registers. The corresponding symbol builds are
  20,042 → 19,163 bytes, `sub rsp, 0x248` (584). Do not mix builds.
  On the path above, instructions mentioning `[rbp…]` or `[rsp…]` fell from
  18 to 16, **not** a spill count. Taking the union of instruction byte
  intervals, excluding callees, yields 529 → 511 bytes but **16 → 18**
  distinct aligned 64-byte blocks. Count every block touched by a straddling
  instruction. This is a layout difference, not an I-cache miss measurement.
  A load-dependent indirect jump can attract samples even without a mispredict.
  Isolate placement with equivalent builds and counters before blaming the
  branch predictor, front end or register allocator.
- **One boolean store is much more than one dispatch.** In B, `d09d35`
  calls the former `try_array_access` wrapper (removed in IE05-A)
  at `d141b0` (96 bytes of stack reservation, reloads opcode and lanes,
  writes four outgoing arguments); `d141e4` calls `array_access` at `d13db0`.
  That body switches on the opcode again. [Scalar set](../crates/kagari-runtime/src/heap/arrays.rs#L206-L213)
  uses [insert with zero shift](../crates/kagari-runtime/src/heap/storage/arrays.rs#L198-L224).
  The move is optimized away, but `d13f02` calls [ArrayKind::admits](../crates/kagari-runtime/src/heap/arrays.rs#L74-L88)
  at `cb96e0` (Bool: compare against 2), then a separate kind dispatch
  selects the byte store at `d140cb`. Following the successful edges adds
  22 wrapper + 75 body + 8 carrier instructions including returns, giving
  **319** with the six dispatches. For reproduction select opcode table
  entry `0x49 - 0x47` and kind 2 in both kind tables. The equivalent A/B
  wrapper and array-body disassemblies agree after stripping addresses and
  RIP-relative displacements. This identifies recurring work, **not** a new
  cost introduced by the handoff. With 48,204,000 accesses including
  33,207,000 stores, the success paths imply 129,615,000 nested machine
  `call` executions (two per access plus one per store), not script calls.
- **Compiler opportunity, separate from dispatch:** the two loop tails test
  for forward exit then run a separate `JumpBack` on continuation. The full
  count has 47,100,000 `JumpBack` (16.01% of all instructions). Check a
  conditional back-edge with explicit taken-edge cancellation and the original
  back-edge fault PC before spending effort on a faster unconditional jump.
  This is an opportunity count, not a speedup prediction. A checked update
  may neither move across the store nor change overflow order. `k += i`
  has a variable step, unlike the [literal-step fusion](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs#L253-L270).
  [Forward-only targets](../crates/kagari-bytecode/src/verify/structure/control.rs#L104-L112)
  rule out simply reversing the encoded comparison.

#### IE02 HotSpot templates and transitions

On the local x86-64 Zulu OpenJDK 17.0.7+7, `java -Xint -XX:+PrintFlagsFinal -version`
reported `UseCompiler=false`, `UseInterpreter=true`, `ProfileInterpreter=false`,
`RewriteBytecodes=true` and `RewriteFrequentPairs=true`. `-Xint` disables method
compilation, not interpreter specialization. Enabled flags do not establish
which pairs ran or how much time they saved. Separate four mechanisms:

1. **Template interpreter.** HotSpot [generates shared machine-code handlers and dispatch sequences](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L293-L390)
   at VM startup, not a native copy of each user method. If dispatch remains
   dominant, compare a small handler set against optimized Rust on identical
   instruction streams. Inspect branch sites, spills and instruction footprint;
   include startup cost and platform maintenance before considering adoption.
2. **Top-of-stack caching.** [Typed entry points](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreterGenerator.cpp#L334-L354)
   let [integer arithmetic](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L1339-L1349)
   consume and leave a value in a CPU register. Kagari has no implicit stack
   top. First measure adjacent producer/consumer reuse and actual bank traffic.
   Try one scalar result only if the saved loads outweigh spills and state
   transitions. Publish required values before observation, faults, calls or
   suspension; a cached reference would also need an explicit GC root contract.
3. **Quickening.** HotSpot can [patch a resolved integer field read](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L2866)
   to a typed handler. Prefer `CM05` link-time selection for known facts. Only
   study runtime specialization for measured, repeatedly resolved facts unknown
   at link time. Identify the owning linked body, layout validity and reload
   invalidation first; do not patch portable KBC or freeze ordinary call targets.
4. **Frequent pairs.** HotSpot can combine [two local loads](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L614-L671)
   or [receiver load plus field access](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L904-L960).
   Count *remaining* dynamic pairs after redundant work is removed. Try one
   link-time fusion before runtime rewriting. Exclude interior entry points and
   preserve precise faults, observation, cancellation and resume boundaries.
   Compare actual dispatches, elapsed time and code size, not opcode count alone.

**Local machine check.** `java -Xint -XX:+UnlockDiagnosticVMOptions
-XX:+PrintInterpreter -version` on that Zulu build printed 271 codelets,
77 KiB reported code size. This includes adapters and slow paths, not just
opcode bodies. `javac -g:none` and `javap -c` on static methods with the
following bodies produced the sequences below (omit final return). These
are class-file inputs; the emitted codelets are available, not evidence of
which entries a timed execution took.

| Operation | `javap` and local x64 interpreter | What transfers to Kagari |
| --- | --- | --- |
| `int a, b; a += b; return a;` (parameters) | `iload_0 iload_1 iadd istore_0 iload_0`. `iadd` 64 B including padding; cached entry skips `mov eax,[rsp]; add rsp,8`, then loads the other operand, advances SP and adds. | Compare the entire producer/consumer chain, not one cached Java add against one checked three-address operation. Java wraps. |
| `return a[i];` on `int[]` | `aload_0 iload_1 iaload`. [Index check](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L742-L778) sign-extends, compares unsigned, then `mov eax,[rdx+rax*4+16]` on this build. | Inline a checked, typed leaf, not an unchecked address. Kagari also accepts wider indices. |
| `a[k-1] = false;` on `boolean[]` | `aload_0 iload_1 iconst_1 isub iconst_0 bastore`. [bastore](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L1168-L1189) 96 B: distinguishes byte/boolean arrays, conditionally masks and stores one byte. | Kagari knows the exact element type at verification. Do not mask malformed host values to manufacture a valid Bool. |
| `return obj.field;` on an int field | `aload_0 getfield`. `fast_igetfield` 64 B still [loads the cached offset](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L3407-L3466). Fused [fast_iaccess_0](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L3493-L3536) adjusts BCP around the faulting access. | Our [linked field](architecture/runtime/scalar-execution.md) already embeds the offset. Preserve interior origins when combining instructions. |
| `return add(a,b);` | `iload_0 iload_1 invokestatic`. [Prepare invoke](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateTable_x86.cpp#L3541-L3617) saves BCP and selects a result continuation; [normal entry](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateInterpreterGenerator_x86.cpp#L1275-L1329) reuses arguments, [return entry](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateInterpreterGenerator_x86.cpp#L205-L240) restores caller state. | Reuse arguments, not a permanent target. Script frames and handler transfers are independent. |

The printed `iadd` tail `41 0f b6 5d 01 49 ff c5 49 ba <imm64> 41 ff 24 da`
loads the next opcode at `[r13+1]`, increments BCP, selects the dispatch
row and jumps through `[r10+rbx*8]`. [Handler-local dispatch](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/interp_masm_x86.cpp#L825-L871)
uses a [TOS-state × bytecode table](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreter.hpp#L66-L80).
`r14` addresses locals; `rax` or `xmm0` holds **one** typed top value.
`vtos` means not cached, not necessarily empty. [Adapters](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateInterpreterGenerator_x86.cpp#L1690-L1725)
materialize unmatched input states. A C++ generator helper is not a runtime
C++ call. Replicating dispatch and eliminating operand traffic are independent.

[VM transitions](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/interp_masm_x86.cpp#L254-L316)
distinguish nonblocking, non-GC leaves from calls needing saved BCP/locals.
[Safepoint entries](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/x86/templateInterpreterGenerator_x86.cpp#L364-L372)
push cached values before VM entry; [interpreted roots](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/runtime/frame.cpp#L815-L893)
use bytecode-specific maps. [Dispatch-table switching](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/interpreter/templateInterpreter.cpp#L302-L344)
and explicit polls coexist. Do not import JVM safepoints, implicit null-fault
handling or Java stack layout into the actor heap. The transferable rule is
that an operation must declare what can change while execution leaves it.

#### IE03 Other interpreter mechanisms

Source comparisons unless explicitly measured. None establishes a Kagari speedup.

- **Lua 5.4.9.** [Configuration](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L38-L44)
  and [jump-table macros](https://github.com/lua/lua/blob/v5.4.9/ljumptab.h#L8-L19)
  distinguish a C switch from computed goto. The vendored Windows worker's
  `lvm.o` was built by MSVC 19.44.35229.0; `luaV_execute+0x1da..+0x206`
  masks seven opcode bits and dispatches via a compiler-generated jump table.
  This comparator does not require computed goto. [Fetch and Protect](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1110-L1180)
  publish state and handle stack relocation. [Integer table access and fields](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L1270-L1368)
  use different fast paths with metamethod fallback. [Ordinary calls](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L623-L635)
  reuse the argument area; [the GC check](https://github.com/lua/lua/blob/v5.4.9/ldo.h#L26-L52)
  is conditional on stack growth, not a fixed tax on each call.
- **LuaJIT 2.1 x64 GC64 interpreter**, commit `b82d612f`. [Win64 aliases](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L15-L50)
  bind BASE/KBASE/PC/DISPATCH to `rdx/rdi/rsi/rbx`. [Replicated tails](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L211-L254)
  load a 32-bit word, decode opcode/A, advance PC and jump. [Stack growth](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L539-L568)
  publishes and reloads state. [Arithmetic](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L3381-L3467)
  depends on numeric mode; [table access](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L3872-L3975)
  distinguishes array bounds and string hash chains. [Return](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_x64.dasc#L4478-L4545)
  can reconstruct the caller from the call operand. One tagged base and a
  saved PC cannot replace Kagari's two banks, result destination and lease.
- **CPython 3.14.0.** [One generator](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Tools/cases_generator/tier1_generator.py#L217-L270)
  supplies [three build-time strategies](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/ceval_macros.h#L50-L120):
  switch, computed goto or uniform functions using `musttail` **and**
  `preserve_none`. The latter pass frame, SP, thread, IP and operand (plus
  last opcode with stats). [Windows opt-in](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/PCbuild/build.bat#L39-L43)
  uses LLVM 19+, not ordinary MSVC. [Python calls](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/bytecodes.c#L4019-L4059)
  still push a frame and save a continuation. A tail jump to the next
  handler is not script recursion elimination.
- **V8 Ignition 13.8.258.31.** [Generated handlers](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-generator.cc#L45-L65)
  use an [internal x64 descriptor](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/codegen/x64/register-x64.h#L287-L290):
  accumulator, offset, bytecode array and dispatch table in `rax/r9/r12/r15`.
  [Dispatch](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-assembler.cc#L1285-L1318)
  may absorb a short `Star` before the tail transfer. [Calls invalidate cached state](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-assembler.cc#L713-L751);
  [reload](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-assembler.cc#L73-L151)
  is selective. Borrow that invalidation contract, not an implicit accumulator
  or a second bytecode format.

#### IE04 Execution boundary and decision

**Keep the Rust loop. First remove avoidable work inside a handler; only
then decide whether the remaining shared dispatch cost buys another ABI.**
The target is an ownership contract, not a new `Cursor` allocation, a second
interpreter, or a requirement to split every arm into a function.

| Transition | Authority and obligations |
| --- | --- |
| Local step | Selected `CodeLease` owns immutable records and origin mapping. Keep `ExecPc` and both bases local. Scratch slots are canonical. Checked arithmetic commits once on success; publish the failing PC before raising a fault. No register-only GC roots. |
| Checked leaf | No allocation, observation, reentry or bank growth. Borrow operands after any observer. Validate dynamic state **before** the first write. On rejection the untouched instruction can go to the existing [effect path](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L65-L78) for precise faults. A completed effect must never be retried. |
| Transfer | Publish the call PC before cancellation and admission. [CallHandoff](../crates/kagari-runtime/src/vm/call.rs#L250-L302) owns placement, not the dispatch ABI. Ordinary calls select current code; retained frames/closures keep leases. Only successful return advances the caller; static initialization retries its access. Respect guards and drive floors. |
| Escape or resume | Publish exact PC and roots before debug callbacks, allocation, Native or [reentry](../crates/kagari-runtime/src/vm/reentry.rs#L104-L137). Discard borrowed pointers across growth or reentry. [Parking](../crates/kagari-runtime/src/vm/parking.rs#L47-L133) captures verified live values and selected images, not outgoing windows or machine registers. Reacquire banks from the surviving frame. A taken back-edge observes the configured cancellation policy, not a new per-op poll. |

**Choice of mechanism:**

1. **Portable Rust first.** Try a linked scalar-array leaf using the exact
   [verified element and bank](../crates/kagari-bytecode/src/verify/structure/arrays.rs#L164-L202).
   Existing [kind metadata](../crates/kagari-runtime/src/code.rs#L1075-L1089)
   covers constructors, not every user of an array parameter. Resolve the
   element kind from the verified operand at link time; do not assume a local
   constructor or introduce a second per-access table. Keep null/tag, actual
   storage compatibility, full-width signed/unsigned index and length checks.
   Only omit repeated carrier admission with end-to-end [producer proof](architecture/runtime/scalar-execution.md)
   for the exact kind. Keep heap/host ingress checked, and reference stores
   with their retention policy. Do not duplicate width/extension semantics.
   Preserve the [earlier ARM64 win](performance-baseline.md#g13b--ie02-checked-scalar-array-dispatch-retained)
   from skipping generic effects on success. The new question is whether
   the wrapper can finish that operation without nested generic calls.
2. **Rust function-per-opcode: no production route.** On stable rustc 1.100.0
   `pub fn f(x:u64)->u64 { become g(x) } fn g(x:u64)->u64 { x }` with
   `--edition=2024 --crate-type=lib --emit=metadata` fails E0658. Optional
   LLVM sibling-call optimization is not a bounded-stack guarantee. Returning
   to a trampoline on each opcode is a different experiment.
3. **Generated handlers: conditional research only.** [Locked Cranelift
   0.137.1](../Cargo.lock#L228-L231) has [Tail](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/call_conv.rs#L90-L97),
   [matching convention/result checks](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/verifier/mod.rs#L1710-L1734)
   and [x64 indirect lowering](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/lower.isle#L3556-L3579).
   [Integer arguments](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/abi.rs#L1022-L1041)
   are not Win64 Fastcall. A possible private signature is `(context, body,
   ordinal, scalar_base, ref_base) -> exit_reason`; an ordinary call from a
   platform ABI wrapper enters the tail chain. On escape, return to Rust at
   the original uncommitted PC. No tail transfer through a Rust frame with
   live borrows or destructors. Verify nonvolatile registers, stack alignment,
   unwind metadata and bounded stack on Windows before any use. This is not
   Kagari's [script JIT call ABI](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L41-L59),
   a fixed-register guarantee, or evidence of working Windows integration.
4. **Handwritten assembly: reject for now.** No measured portable ceiling
   warrants per-target handlers, duplicate semantics or a new unwind contract.

**IE05 experiment protocol:** isolate (a) typed array leaf, (b) loop-tail
selection and (c) dispatch topology in that order. Freeze KBC and oracles.
For (b) start with a link-only fallthrough pair, not a new wire opcode.
Preserve independent entry at the second instruction, its clean-window proof,
debug stepping and precise poll PC. Count actual dispatches separately from
observed bytecodes; observing may disable the optimized path.
Compare actual disassembly, calls, stack traffic, aligned hot blocks and
paired Release times in both orders. Use Sieve, Permute, Mandelbrot and List,
then the 14 dev cases for a surviving candidate. Check negative/oversize
indices, narrow carriers, failed-write state, overflow after a completed
store, observed execution, cancellation, reentry, roots, reload and resume.
To distinguish code placement from changed instructions, vary layout alone
and verify equal hot paths before interpreting hardware counters. Do not
promote a template prototype without repeatable gains over **that** portable
baseline, one semantic owner, bounded stack, full fault equivalence and
accounted startup, executable size and platform costs.

#### IE05 Portable leaves and dispatch experiments

**Keep one checked array operation; do not ship the branch pair or generated
handlers.** [Measured results, build identities and reproduction](performance-baseline.md#ie05-interpreter-experiments-windows-2026-12-13)
use the handoff worker as the control, not `030515784`. The subsequent
[full live comparison](performance-baseline.md#post-ie05-awfy-against-lua-windows-2026-12-13)
scored **0.7808× Lua** at `4545d5235`. Json (0.347×) and Towers (0.493×)
show the largest gaps. Lua parity remains open; no second engine is authorized.

- **A — separate the work from the wrapper.** The exact kind was linked from
  the verified array operand (including parameters) into the spare record
  payload in the first prototype. It still needed the live header and a kind
  switch: a runtime tag is not compile-time specialization. Dropping that
  extra comparison and the payload gave comparable results with less code.
  Keep the verifier's exact element proof, the live array's own physical kind,
  and one [outlined access](../crates/kagari-runtime/src/vm/arrays.rs#L257-L294).
  The [loop](../crates/kagari-runtime/src/vm/dispatch.rs#L499-L505) now gets the
  actual error, publishes the original PC and returns it, rather than dropping
  it and repeating the operation through effects. [Projected effects](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L65-L71)
  share the same operation. Reference writes still go through retention checks.
  Keep the [carrier check](../crates/kagari-runtime/src/heap/arrays.rs#L74-L90)
  inline, **not removed**. On a bool store LLVM can select validation and
  width together. Inlining the entire operation into the loop won more on
  Sieve alone but penalized unrelated workloads. No additional unsafe code,
  per-site metadata or wire/ABI change. Recheck on ARM64 before extrapolating.
- **B — a real dispatch saving, not a general win.** For `JumpIfLtI32[Imm]`
  immediately followed by `JumpBack[Long]`, cache the nonzero backward
  ordinal distance (1–255) in the verified unused high byte of C at link.
  Zero, longer spans, observers and independent entries execute normally.
  Only on fallthrough, poll at the original second PC and subtract the distance
  from that PC. Neither origin nor record disappears. A temporary verified
  mixed-width latch checked direct entry, observer visits, cancellation at word
  3 after increment, and no cancellation on exit in both builds. Full Sieve
  saved 47.1 million dispatches, but List saved none and Richards only 599.
  The marginal 14-case result was near neutral and several controls worsened.
  Removed the experiment and its certificate. Revisit as a compiler layout
  question only with wider coverage, not as an accumulating list of VM pairs.
- **C — do not replace the Rust loop.** A single experimental emitter built
  both shared-dispatch and tail-linked Cranelift handlers for the same three
  scalar operations. No script compilation to machine code. x64 lowering
  [requires frame pointers](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/isa/x64/inst/emit.rs#L1886-L1889):
  the default configuration failed that assertion; `preserve_frame_pointers=true`
  produced bounded transfers but a per-handler prologue and epilogue. Emitted
  unwind data was not registered with Windows. Tails lost even in this small
  no-escape loop. No production generator, extra dependency or ABI. A larger
  opcode mix might differ; no claim about all template interpreters. No GC,
  reentry, debugging, cancellation, general unwind or cross-platform proof
  for the prototype. Those remain gates, not implementation work in IE05.

Local acceptance: 29 focused runtime cases and seven with cancellation,
including [oversize indices and effects before overflow](../crates/kagari-runtime/src/vm/tests/arrays_strings.rs#L44-L126),
narrow carriers, reference retention, reentry, observation, parking and reload.
Sieve, Permute and NBody passed actual full-native JIT oracles (integration
only). Fixture and Rust formatting, structure, workspace Clippy and diff checks
passed. CI owns the workspace and platform matrices. The remaining performance
question is common scalar-bank addressing and loop layout, particularly the
Mandelbrot slowdown; PMU causes remain unverified. No new phase activated.

### ARM64 interpreter research leads

**Review against `04b79c20e`.** Investigate how much work survives from source
through MIR, verified bytecode and linked records into the Release interpreter.
These are competing explanations, not permission to skip checks, change the
language, or start a second engine. The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up)
still owns activation. JIT/AOT bridge costs cannot explain interpreter timings.

**Measured on Windows, not on the Mac:** the [full comparison](performance-baseline.md#post-ie05-awfy-against-lua-windows-2026-12-13)
scored 0.7808× Lua. Json, Towers, List, Mandelbrot and NBody are the largest
relative gaps. **Sensitivity calculation, not a forecast:** bringing just these
five to parity gives `0.7808 / (0.347 × 0.493 × 0.615 × 0.615 × 0.635)^(1/14)`
≈ **0.981×** with the other nine unchanged. Use them to isolate mechanisms,
not as a substitute for the suite. Watch for regressions even in Storage,
Richards and Havlak, where the Windows interpreter already leads.

#### First attribution experiments

1. **Json: separate allocation from result lifetime.** The [AWFY parser](../benchmarks/suites/awfy/macro/json.kgr#L62-L94)
   advances by one ASCII substring. This is not [Std JSON stringify](runtime-architecture-review.md#13-string-and-bulk-byte-operations-after-sc06).
   [Slice](../crates/kagari-runtime/src/native/bundled/string.rs#L191-L204) →
   [copy](../crates/kagari-runtime/src/native/bundled/string/text.rs#L21-L30) →
   [build_string](../crates/kagari-runtime/src/vm/native.rs#L799-L833) uses an
   [individual block](../crates/kagari-runtime/src/heap/storage.rs#L595-L603) and
   [registers a root before committing bytes](../crates/kagari-runtime/src/heap.rs#L379-L400).
   [Lease creation and deferred release](../crates/kagari-runtime/src/heap/roots.rs#L22-L123)
   are real, but [not every Native reference result creates a lease](../crates/kagari-runtime/src/vm/native.rs#L645-L715).
   Count sites, output lengths, leases, allocation bytes and GC time separately
   from equality, ordering and `len`. Do not assume a fixed lock count or that
   a Rust allocation is an OS call.

   Compare individual vs [eligible page storage](../crates/kagari-runtime/src/heap/strings.rs#L15-L56)
   and durable vs call-local roots independently, then together. Page completion
   charges bytes; simply rooting afterward changes failure behavior. Reserve
   before commit and keep the result live through [outgoing cleanup and publication](../crates/kagari-runtime/src/vm/native.rs#L560-L594),
   including any allocating conversion. Test quota edges, failed registration,
   GC, reentry and traps; escaping values still need durable roots. Separately
   measure [formatting, equality and concat staging](../crates/kagari-runtime/src/vm/strings.rs#L35-L115)
   before changing validation order or removing the temporary parts array.

2. **Towers vs List: allocation and projection are different costs.** On 64-bit
   targets [eligibility is enum-wide](../crates/kagari-runtime/src/code/aggregate.rs#L120-L143).
   A reference variant sends even empty variants through [tail construction](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L220-L244).
   Fully fieldless enums already qualify. [Towers](../benchmarks/suites/awfy/micro/towers.kgr#L16-L90)
   spells two `Some` and one `None` per successful move: `600 × 8191 × 3 =
   14,743,800` source constructions excluding setup, **not measured allocations**.
   [List](../benchmarks/suites/awfy/micro/list.kgr#L31-L65) repeatedly traverses
   existing wrappers. Count constructors by variant, tag tests, payload reads,
   outgoing root clears, allocated bytes and GC separately. Compare empty-variant
   immediates alone, then a one-reference representation, against current boxing.

   This refines [reference niche research](enum-layout-design.md#boundaries-and-retirement-gate),
   not the scalar return ABI. `None = NULL` conflicts with [vacant slots](../crates/kagari-runtime/src/heap/storage/arrays.rs#L170-L185);
   an odd sentinel can collide with [managed immediates](../crates/kagari-runtime/src/heap/storage.rs#L167-L214).
   `Some(ptr)` cannot read its variant from the payload object's layout tag.
   Require disjoint encodings for `None`, `Some(None)` and holes, or fall back
   to boxing. Check GC tracing, identity, Host retention, Native/DTO/reflection,
   source-free loading, suspended frames and reload before adopting any layout.

3. **Mandelbrot and NBody: distinguish arithmetic selection from calls.**
   [Observed counts](#integrated-evaluation) include 74.507M `NumericBinary`
   in Mandelbrot. [NBody](#field-dispatch-follow-up) has 84,250,231 such events,
   73,000,159 field operations and 9,250,037 `CallNative`. For the [full sizes](../benchmarks/suites/awfy/cases.csv#L1-L11),
   [five bodies](../benchmarks/suites/awfy/micro/nbody.kgr#L92-L148) predict
   `6 + 15 + 6` length tests and ten pairwise square roots per step. Including
   initialization and [one energy pass](../benchmarks/suites/awfy/micro/nbody.kgr#L151-L202)
   gives `250000 × 37 + 6 + 21 + 10 = 9,250,037`. Use this as a counter check,
   not a measured per-target split or fraction of time.

   [Linked keys](../crates/kagari-runtime/src/code/numeric.rs#L26-L102) already
   cover `u64` add and `f64` add/multiply/subtract/divide/greater-than. `u64`
   less-than via `NumericBinary` uses the indexed fallback. Count by operation
   and inspect generated code before comparing linked keys, top-level handlers
   and compare/branch selection. Preserve NaN and checked arithmetic. Isolate
   exact non-reentrant `len`/`sqrt` leaves from loop hoisting: `bodies` is a
   `val` here, not proof that every receiver expression is invariant. Prove
   binding stability, evaluation order and zero-trip behavior. The [previous
   length adapter and forced enum-tag inlining](#field-dispatch-follow-up)
   lost on broader controls; do not repeat them as new models.

#### Which checks can actually move?

For each hot check record **producer → proved fact → consumer → invalidation →
remaining dynamic check**, then identify its surviving machine instructions.
A Rust `Result`, a match arm or a bounds expression is not a branch count.
Use one semantic implementation with checked ingress and narrowly proved
internal operands, not a parallel unchecked heap API. Extend the [earlier audit](runtime-architecture-review.md#53-repeated-validation-map-producer--consumer)
under [IE04's transition rules](#ie04-execution-boundary-and-decision):

| Source observation | Discriminating experiment and limit |
| --- | --- |
| [Field transfer](../crates/kagari-runtime/src/vm/aggregate.rs#L318-L376), [tuple validation](../crates/kagari-runtime/src/vm/aggregate.rs#L548-L581) and [tail projection](../crates/kagari-runtime/src/heap/storage.rs#L430-L547) | Compare one typed projection with generic shape recovery. A bank index is not a byte offset until mixed tails, alignment and mutability are proved. Keep live variant tests and [Guard state and cleanup](../crates/kagari-runtime/src/vm/native/guard.rs#L89-L128). |
| [Array initialization](../crates/kagari-runtime/src/heap/arrays.rs#L122-L150) and [integer domains](../crates/kagari-exec/src/numeric_exec/payload/integer.rs#L26-L77) | Separate list-initializer scans from repeat initialization and steady-state stores. Prove canonical bits at **all** producers, including Native ingress and resume. A `u64` round trip is already an identity. Keep bounds, Buffer holes, division, overflow, conversion and shift faults. Compare against IE05-A, not pre-IE05 wrappers. |
| [Admission and zero fill](../crates/kagari-runtime/src/vm/scratch.rs#L115-L181) | Compare initialized high-water storage with logical frame ends. Capacities can change during [growth, even on failure](../crates/kagari-runtime/src/vm/scratch.rs#L196-L290). Require an invalidation owner across growth, guard reservations, limits and reentry. Definite assignment does not initialize a Rust `Vec` or make dead references safe to scan. |
| [Record and switch lookup](../crates/kagari-runtime/src/code/control.rs#L165-L176), [effect entry](../crates/kagari-runtime/src/vm/dispatch.rs#L494-L528) | Measure PC/bank checks, constant loads and effect transitions separately. Compare direct switch-site indexing (not selector elimination) and fetching the epoch only at [struct construction](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L220-L244). Preserve original fault PC and selected lease. |
| [Callable proof reuse](../crates/kagari-runtime/src/heap/callables.rs#L56-L88) and [interface dispatch](../crates/kagari-runtime/src/vm/interfaces.rs#L111-L169) | Count active generated hits, named calls, retained misses and signature comparisons independently. Generated closures already reuse an image/site proof. A verified signature does not select the current target or establish lineage, live captures or receiver retention. |
| [Host storage](../crates/kagari-runtime/src/vm/host.rs#L325-L369) | Compare Host absent (already short-circuited) and installed. Prove negative containment for direct Host and transparent tuples per concrete store; do not substitute it for parking, revocation, generation or loan checks. Revisit if a wrapper becomes transparent. |

Only pursue secondary costs where counters show exposure. Separate argument
placement from frame admission and small-callee inlining (reload and depth
remain observable). [HashRow replacement](../library/std/std/collections/hash.kgr#L145-L162)
reconstructs a row even on hit; measure it in collection workloads, not as an
explanation of AWFY's own helpers. Profile [page marking](../crates/kagari-runtime/src/heap/page.rs#L65-L85)
before assuming a hardware divide dominates. Compare field packing, page
waste and weak-table traffic against live bytes and actual GC share.

### IE06–IE13 ARM64 interpreter study

Authorized 2026-12-14 at clean `9f985d07f`. Scope covers pure interpretation
through compiler, verifier, linker, VM, heap and Native boundaries. Isolate
experiments that change semantics or omit capabilities. Production keeps
observable contracts, independent validation, roots and safety guarantees.
Measure elapsed time without profiling, counting or concurrent builds. Keep
the initial worker and inputs for live pairs. A 14-case geometric mean below
1.0× PUC Lua 5.4 leaves the goal open. Parity alone does not end research.

| Phase | Evidence or decision required | State |
| --- | --- | --- |
| IE06 | Freeze M1 Max worker, KBC identities and full live Lua control. Check measurement tools. | Frozen, 0.6160× |
| IE07 | Compare necessary work with optimized MIR, emitted, linked and executed operations. | Promotion, guarded hoisting and input reuse retained |
| IE08 | Map Release ARM64 paths and dependencies to ownership and proof boundaries. | Traced through final segment and Rust exits |
| IE09 | Check versioned runtime implementations and transfer assumptions. | Source mechanisms reviewed |
| IE10 | Compare execution, register, call and numerical models with layout controls. | Borrowed banks, sequential cursor and numeric keys retained |
| IE11 | Separate representation, allocation, GC, Script collection and Native costs. | Native, managed and heap changes measured |
| IE12 | Combine survivors, check interference and remove superseded paths. | Combined, counted loop follow-up in IE13 |
| IE13 | Repeat full pairs and Lua comparison, audit architecture and run local acceptance. | 1.0343× Lua on M1 Max, local checks passed, CI pending |

#### Experiment protocol

- **IE06–IE08:** establish a fresh Mac ARM64 VM/Lua baseline. Count separately
  from timing; observers can change dispatch. Derive the minimum semantic work
  for a representative iteration, then reconcile MIR, bytecode, linked records,
  Rust and Release assembly, including callees, spills and dependency chains.
- **IE09–IE11:** use versioned primary sources to compare mechanisms (e.g.
  Pulley/Wasmi register access, ART nterp, LuaJIT ARM64 and BEAM loading)
  against IE02–IE04. Prototype materially different models independently;
  separate representation and boundary changes from dispatch. Keep language
  changes experimental and report which guarantees they trade away.
- **IE12–IE13:** combine only surviving mechanisms; remeasure interactions.
  Run paired, alternating Release measurements serially with identical inputs
  and oracles, fixed KBC for runtime experiments and explicit KBC differences
  for compiler experiments. Report preparation, memory, code size and full
  14-case results separately. Prefer the simpler model for indistinguishable
  results. Stop when remaining costs and rejected alternatives are explained,
  not at the first win, parity, a time limit or a preset experiment count.

#### IE09 source checks for ARM64 experiments

These are source mechanisms. The costs on this Mac require separate measurements.
Use the [IE04 transition rules](#ie04-execution-boundary-and-decision) for all
variants. A register may cache a location while its owner stays fixed. It cannot
extend that owner's lifetime.

- **PUC Lua 5.4.9.** [Words](https://github.com/lua/lua/blob/v5.4.9/lopcodes.h#L14-L29)
  pack the opcode in seven bits. [Arithmetic](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L913-L977)
  skips the metamethod word on success. Integer add wraps. [CallInfo](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L525-L538)
  overlays staged arguments. [Stack relocation](https://github.com/lua/lua/blob/v5.4.9/ldo.c#L227-L261)
  temporarily converts frame and open-upvalue pointers into offsets even on
  the failure route. [Tracing](https://github.com/lua/lua/blob/v5.4.9/lgc.c#L633-L655)
  stops at top. Test scalar reuse separately from live reference extent.
  [Numeric for](https://github.com/lua/lua/blob/v5.4.9/lvm.c#L199-L236)
  captures bounds once. For five bodies, [Lua](../benchmarks/upstream/awfy/lua/nbody.lua#L108-L138)
  evaluates seven lengths per step versus [Kagari](../benchmarks/suites/awfy/micro/nbody.kgr#L118-L149)'s
  27. Hoisting and reducing cost per call measure different things.
  [Lua Json](../benchmarks/upstream/awfy/lua/json.lua#L498-L507) also takes
  one-byte substrings. [Short-string interning](https://github.com/lua/lua/blob/v5.4.9/lstring.c#L189-L232)
  can reuse even a dead unswept hit. [Sweep](https://github.com/lua/lua/blob/v5.4.9/lgc.c#L805-L810)
  unlinks it. Test allocation and return separately before introducing a weak
  pool or changing the cost of Kagari's UTF-8 copies.
- **LuaJIT 2.1** [ARM64 VM](https://github.com/LuaJIT/LuaJIT/blob/b82d612fe6d4d9901e63cb9fb9d7ddd201b03180/src/vm_arm64.dasc#L229-L272).
  BASE, KBASE and next PC live in x19–21. Replicated `ins_NEXT` uses a
  post-increment word fetch, overlaps lane extraction with a target load and
  branches. BC_CALL slides the base, RET1 recovers the caller from the preceding
  word. Stack growth publishes state before reacquiring it. Reconstructing one
  tagged base would lose our second bank, selected lease and typed destination.
- **ART android-15.0.0_r1** [nterp](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/mterp/arm64ng/main.S#57).
  x22–25 hold current PC, first unit, handler base and shadow references.
  x29 addresses virtual registers. `GOTO_OPCODE` adds opcode × 128 directly
  to the base, trading a dependent load for padded handlers. `EXPORT_PC`
  publishes before runtime entry. Invoke setup copies arguments and clears
  reference slots. [Arithmetic](https://android.googlesource.com/platform/art/+/refs/tags/android-15.0.0_r1/runtime/interpreter/mterp/arm64ng/arithmetic.S#17)
  can prefetch the next unit. Compare shared, replicated and fixed-stride
  transfers under one frame with checked arithmetic. DEX wrapping add and
  shadow roots are different contracts.
- **HotSpot jdk-17.0.7+7** [iop2](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp#L1334-L1351)
  keeps a typed top in w0. [Dispatch](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/interp_masm_aarch64.cpp#L460-L521)
  selects a state-dependent table. [Safepoint entry](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/cpu/aarch64/templateInterpreterGenerator_aarch64.cpp#L571-L579)
  spills that top. As with [IE02](#ie02-hotspot-templates-and-transitions),
  reuse resolved field facts, avoid a mutable class cache. Count adjacent
  numeric dependencies before attempting forwarding across steps.
- **Pulley v39.0.0** [BinaryOperands](https://github.com/bytecodealliance/wasmtime/blob/v39.0.0/pulley/src/regs.rs#L168-L206)
  packs three five-bit indices in two bytes. [MachineState](https://github.com/bytecodealliance/wasmtime/blob/v39.0.0/pulley/src/interp.rs#L744-L765)
  owns fixed register arrays and an aligned stack. Ordinary indexing can use
  those bounds. Its [byte cursor](https://github.com/bytecodealliance/wasmtime/blob/v39.0.0/pulley/src/decode.rs#L195-L253)
  assumes valid control flow. Padding each recursive Kagari frame to a fixed
  maximum could cost more than the eliminated checks. Compare narrow operands
  and a variable frame separately.
- **Wasmi v0.46.0** [FrameRegisters](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/executor/stack/values.rs#L386-L454)
  addresses a vector through signed offsets including negative constants.
  [Compiled calls](https://github.com/wasmi-labs/wasmi/blob/v0.46.0/crates/wasmi/src/engine/executor/instrs/call.rs#L182-L205)
  rebind after growth, copy parameters and initialize locals. Test a slice
  and a bounds-proved window. For Kagari even failed partial growth invalidates
  views. Reentry, observation, parking and frame changes also end the borrow.
- **BEAM OTP-28.0 interpreter.** [Loader](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/beam_load.c#L410-L538)
  rewrites generic operations and selects forms by operand masks. [Emission](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/emu/emu_load.c#L862-L913)
  writes handler addresses and register offsets to the loaded image.
  [Tuple pairs](https://github.com/erlang/otp/blob/OTP-28.0/erts/emulator/beam/emu/ops.tab#L702-L725)
  require the same receiver, adjacent fields and no clobber. Count those
  opportunities before considering a pair. Kagari keeps record indices for
  alternate entry and precise recovery, and ordinary local calls must also
  follow current code.
- **Ignition 13.8.258.31.** The [ARM64 descriptor](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/codegen/arm64/register-arm64.h#L607-L610)
  holds accumulator, offset, array and table in x0/x19/x20/x21.
  [DispatchWide](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/interpreter-assembler.cc#L1313-L1352)
  selects wider handler banks. [RegisterTransfer](https://github.com/v8/v8/blob/82ea130494ea43ed0e1bba1ccf97e5db06668ba1/src/interpreter/bytecode-register-optimizer.cc#L456-L539)
  can substitute one materialized temporary but respects observable stores
  and contiguous lists. Test argument placement with Kagari's bank and
  outgoing-window rules before introducing a new accumulator.
- **CPython 3.14.0.** [Slot specialization](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/specialize.c#L1218-L1240)
  caches a byte offset with a type version. [LOAD_ATTR_SLOT](https://github.com/python/cpython/blob/ebf955df7a89ed0c7968f79faec1de49f61ed7cb/Python/bytecodes.c#L2451-L2472)
  guards that version and handles an absent value. Prefer lease-owned static
  offsets only if every reachable physical shape agrees. The linked bank
  ordinal alone does not establish that proof.

#### IE06–IE08 first attribution

The [official control](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14)
scores **0.6160×**. Only Havlak leads. Respect the [input differences](../benchmarks/suites/awfy/README.md#what-is-comparable).
Freeze the executable before another build. Use the same [worker protocol](../benchmarks/tools/awfy.py)
and [sample validation](../benchmarks/tools/awfy_results.py) on both sides.
For VM work check the original KBC digests and feed those paths directly.
For compiler work also execute each changed KBC on the same original VM
when the format permits. Keep independent processes in mirrored order.
The timing worker, count build and debug compiler have distinct roles.

For example, build `cargo build --locked -p kagari-bench -p kagari-cli`,
then run `KAGARI_DEV_MIR=sieve target/debug/kagari-bench awfy compile full 0 0 0 false sieve 0 target/sieve.kbc`
and `target/debug/kg inspect --function @238 target/sieve.kbc`. The trace
reports Release MIR. All ten traces below and the Havlak driver check
used identical KBC to the corresponding Release artifact (ten hot functions
plus Havlak run). Match each word start to its projected record and count
at actual dispatch. Do not infer dispatch frequency from static disassembly.

| Source operation | MIR local loads/stores before → after | Records / words | Dynamic path and remaining work |
| --- | --- | --- | --- |
| [Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L10-L13) | 15/6 → 6/0 | 19/23 | The continuing inner step needs a checked index, one bool store, checked recurrence and conditional transfer. SSA bb5 carries k. Records 9–14 reload false and separate exit from back edge. 33,207,000 stores, 32,106,000 taken inner back edges. |
| [Mandelbrot](../benchmarks/suites/awfy/micro/mandelbrot.kgr#L20-L30) | 38/31 → 24/31 | 73/101 | Records 32–42 perform eight f64 operations, load 4.0, compare and jump 8,195,047 times. Keys 10/0/2 implement subtract/add/multiply. Preserve separate rounding and unordered comparison. Record 30 copies the counter 8,345,192 times. 40,975,235 consecutive dependent NumericBinary pairs across the workload. |
| [NBody advance](../benchmarks/suites/awfy/micro/nbody.kgr#L118-L149) | 65/15 → 8/0 | 96/176 | Dynamic u64 comparisons use indexed operations, increments use key 5. Native records at words 5/18/134 select linked length slot 243, word 55 selects sqrt 244. With setup and energy, 6,750,027 lengths and 2,500,010 square roots. No GC. |
| [List traversal](../benchmarks/suites/awfy/micro/list.kgr#L39-L51) | 6/6 → 2/0 | 15/21 | Records 2–10 test y then x, branch twice, project twice, follow both next fields and jump back. 27,075,000 complete steps. 62,634,000 variant tests across List but only 51,000 enum allocations. |
| List tak | 18/0 → 16/0 | 52/68 | 19 static staging moves. Nested results and possible early returns constrain staging. |
| [Towers pop](../benchmarks/suites/awfy/micro/towers.kgr#L29-L34) | 7/1 → 2/0 | 14/21 | Read and test before updating pile and next. Whole workload has 4,924,800 payload-free and 9,837,600 reference enum constructions, including setup. |
| Towers move_disks | 17/1 → 13/0 | 28/33 | 14 argument moves. Both recursive and intervening ordinary calls select current code. |
| [Permute](../benchmarks/suites/awfy/micro/permute.kgr) | 16/3 → 5/0 | 28/37 | 20.156M reads and as many writes, 18.740M direct calls across the workload. |
| [Bounce](../benchmarks/suites/awfy/micro/bounce.kgr) | 25/7 → 6/7 | 52/83 | 30M ref and 24.642M scalar local moves in this workload. |
| [Json read](../benchmarks/suites/awfy/macro/json.kgr#L82-L94) | 8/1 → 2/0 | 22/33 | Record 3 commits the new index, 4 reloads it, 8 gets length, 16 slices 2,582,000 times, 20 stores current. Entire parser executes 10,736,400 StringEq, builds 2,848,100 Native strings (2,607,300 one-byte), registers 3,297,300 durable roots. |

Two concrete compiler failures of opportunity emerged. Rotation makes a
conditional predecessor which [LICM](../crates/kagari-mir/src/passes/licm.rs)
rejects before checking dominance. Separately, a temporary skip trace in
[assign_ids](../crates/kagari-mir/src/passes/promotion.rs) caught Mandelbrot
and Bounce precisely at the verifier bitset growth guard. Test guarded
hoisting and ID recycling separately. Keep hard analysis limits.

#### First M1 Max screens

[IE06 setup](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14)
with dev inputs, one grouped process per worker per round, ABCDDCBA, one
warmup and three calibrated 50 ms samples per case. Compare medians across
the two process medians, geometric mean of candidate/control times. The
original VM executed all compiler variants. Runtime variants used identical
dev KBC. Positive changes are slower. Small differences are inconclusive.

| Mechanism | Evidence | Decision |
| --- | --- | --- |
| Scalar access through a frame-relative suffix | +0.14% overall, loop 13,868 → 14,460 bytes | Reject. Slicing introduces another range condition. |
| Locally projected scalar lanes after observation | +0.21%, Sieve −3.06%, Mandelbrot +3.02%, NBody +5.98%, loop 12,836 bytes | Reject in isolation. [Verifier](../crates/kagari-bytecode/src/verify/structure/ops.rs#L183-L221) checks locals and outgoing destinations, [admission](../crates/kagari-runtime/src/vm/call.rs#L270-L302) provides initialized extents. Only actual register lanes used unchecked indexing in this disposable probe. No pointer crossed a transition. AddI32 fell from 23 to 14 instructions at 0x1006043c4 but still follows Execution → Scratch → Vec and shares dispatch. No production unsafe change. |
| Align the same records to 16 bytes | +0.22%, Mandelbrot +6.92%, loop 13,992 bytes | Reject. Replaced mov/umaddl by one shifted add at 0x1006039d0 at 33% more record storage. |
| Allow release literals to move before a conditional loop entry | +0.33%, Sieve −9.15%, Mandelbrot +1.30% | Revise. Sieve loads 1,660,650 → 450, seven scalar slots instead of six. Mandelbrot loads 609,774 → 8, but slots 21 → 28 and moves 685,134 → 715,598. Limit live-range extension. |
| Allow promotion to grow one bitset word in an isolated build | +0.47%, Bounce −4.05%, Mandelbrot +2.28% | Reject widening. Bounce loses 1.2M moves, Mandelbrot loses 610,508. Investigate cheaper ID reuse and the actual recurrence. |
| Combined compiler probes | −0.10%, Sieve −8.98%, Bounce −3.84%, Mandelbrot +5.09% | Do not stack these. Mandelbrot executes 8,125,620 vs 9,305,309 dispatches but takes 29.716 vs 28.277 ms. |

The [ARM64 paths](performance-baseline.md#ie08-m1-max-instruction-paths)
motivate a second comparison on Sieve, Mandelbrot, NBody, Permute, Json and
CD with two warmups. One flat numeric key table removed the dual-precision
computation but added a second indirect branch and still materialized the
Result on the stack (0x100603d68–88). Mandelbrot **+8.54%**. Adding a direct
u64 less-than key gives +8.35%. Separating infallible float results as well
kept f64 add in registers through the bank store at 0x100603974. Mandelbrot
**−4.72%**, NBody **−7.05%**, CD **+3.12%**. Test direct primary selection
against that split before retaining any table. Layout and control-flow
changes are confounded. No hardware misprediction claim.

#### IE10 dispatch and cursor experiments

[Machine, profile and baseline](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14).
The same mirrored dev screens as above, except the six-case numeric screen
uses two warmups. Prototype code is disposable.

- **Primary selection.** At link, select five additional internal tags for
  f64 add, multiply, subtract, divide and greater-than. Keep the wire opcode
  for observers and effects and call the shared Exec operations with constant
  inputs. In a 16-byte record with two independent tags, Mandelbrot fell
  19.39%, but NBody rose 9.67% and Permute 11.48%. The original opcode load
  at 0x100603c78 is distinct from the dispatch key at +11. LLVM no longer
  specializes field transfer, calling try_transfer at 0x1006047ec and 4818.
  Forcing the selected operation through the field arms removed those calls.
  In the 14-case screen this gave −21.09% Mandelbrot, −5.83% NBody and
  +16.37% Bounce. Packing the wide bit with the dispatch byte (12 bytes)
  gave −21.86%, −4.77%, +17.91%. Turning off all five selections under that
  encoding still cost Bounce 18.02%. The unrelated regression survives
  removing the numeric specialization. The field path now separates its tag
  test at 0x100604640 from a kind mask at 4934 and shape recovery at 4cd4.
  Neither variant materially improved the aggregate (−0.01%, −0.13%).
  Reject the two-tag design and handwritten tag duplication.
- **PC and register movement.** Caching the full record slice with ordinal
  indexing cost 0.78% overall. Running consecutive Move and MoveToOut
  records together without an observer cost 1.43%. Each needs a lookahead,
  bank selection and a fresh destination. A different model keeps the
  selected body's remaining slice, splits off the current record and
  rebuilds that slice only on transfer. The exact ordinal is the difference
  of lengths. It survives reentry because the body is immutable and leased,
  and no bank reference crosses the observer. This saved 4.85% overall,
  14.50% Sieve, 7.11% NBody and 6.90% List but cost 5.21% Mandelbrot.
  At 0x100603c28 fallthrough adds 12 directly to the record pointer. Two
  length counters still advance and the body length is reloaded at 3c34.
  Retest with simpler ordinal recovery and the surviving Native changes.

**Shared ARM64 handler experiment.** Independent mechanism measurement,
Rust 1.100.0 `rustc -O --edition=2024` and Apple clang 21.0.0 assembler,
same Mac, no Cargo dependencies. No script compilation. The generic
handlers share one entry, code base x0, 16-lane scalar bank x1, current
record x2, dispatch base x3, scratch x5–13. The 12-byte records carry
ordinal target, three u16 lanes and byte opcode. Checked add/sub use
`adds/subs`, branch on overflow before the store, sign-extend, then commit.
Check failure at the first instruction with MAX + 7 and compare all
final registers against checked Rust on each invocation.

Repeat add 7, xor 12345, subtract 7, xor 12345 on one register, then
increment a counter and branch while less than the limit. Use 4.5M turns.
The second stream repeats the quartet 13 times rotating across six
destinations before each latch for 500k turns. Both execute 27M operations
plus exit. Four fresh processes forward/reverse/reverse/forward, one warmup,
four samples per model and stream. Median ns per operation across samples:

| Model | Single dependency chain | Rotating registers |
| --- | ---: | ---: |
| Safe Rust match | 1.594 | 1.677 |
| Rust match with established stream and lane bounds | 1.605 | 1.023 |
| Shared pointer-table dispatch | 1.502 | 1.295 |
| Replicated pointer-table dispatch | 1.480 | 1.117 |
| Replicated 128-byte slots | 1.481 | 1.154 |
| Replicated pointers, record padded to 16 | 1.478 | 1.133 |
| Signed handler offset at +12 in 16-byte record | 1.478 | 1.103 |
| Replicated pointers with 36 bytes before handlers | 1.478 | 1.154 |

Pointer dispatch loads opcode then target. Fixed slots add opcode shifted
by seven. Direct records load a displacement from the closed handler list.
The ranges up to the next 128-byte-aligned entry, including padding, were
256, 384, 896, 384 and 384 bytes respectively for the five assembly variants
before the placement control. The shifted layout produced process medians
0.923–1.155 ns on rotating lanes. The same shift barely moved the serial
stream. Do not infer cache or predictor events. No reliable advantage over
Rust across both streams warrants an assembly migration. The kernel omits
managed state, frame transitions, cancellation, callbacks and unwinding.
Its throughput cannot be multiplied by AWFY opcode counts to predict time.

#### IE11 first retention decision

Keep [link-prepared comparison and owned string output](architecture/runtime.md#scoped-native-values).
[Paired evidence](performance-baseline.md#ie11-native-result-lifetime-on-m1-max)
rejects the hypothesis that most Json overhead is allocation of the
substrings themselves. The existing typed comparison repeatedly constructed
the Core enum identity, found the same fieldless members and retained a
temporary external handle even for an immediate. Validate the provider's
exact result, including Option, at link. Keep the live comparison at execution.
Use the same scoped wrapper path for comparison and string results.
Existing public provider returns still need their own durable handles.

Focused Runtime acceptance passed 19 distinct cases across quota admission,
root release, aliasing, Native reentry, cancellation and unwind, publication,
stripped String access, interface calls, propagated errors and JIT capability.
The extended source-free slice case checks direct and reversed optional
Ordering for all outcomes, invalid UTF-8 boundaries and continued validity
of the earlier retained result. Fixture format/check, structure, workspace
formatting, all-target Clippy and diff checks passed. No wire or ABI change.
Workspace tests and exhaustive backend, feature and platform checks stay in
CI. Next compare the sequential cursor and typed numeric selection on this
implementation, then measure field projections, call setup and remaining
representation costs before integrated acceptance.

#### IE10 sequential execution and call controls

Keep a borrowed record suffix and one direct numeric key list, including
u64 less-than. See the [cursor invariant](architecture/runtime/scalar-execution.md)
and [paired runs](performance-baseline.md#ie10-sequential-execution-on-m1-max).
Link establishes types, direct keys and branch ordinals once per body.
The suffix consumes no additional per-body or per-frame storage. Dynamic
indices, widths, integer errors and taken-edge polls retain their owners.
Direct floating arms propagate faults before joining on the scalar result.
The generic operation remains available for indexed cases.

**Controls on the Native checkpoint.** Same dev method as the first screens,
ABCDEEDCBA. Relative to indexed fetch, splitting after the observer saved
7.09% over 14 cases. Splitting before it saved 3.37% but lost 7.58% on
Bounce. Recovering the ordinal by byte address difference divided by 12
saved 1.98%. Adding flat numeric keys to early splitting saved 5.16%, still
losing 6.55% on Bounce. Choose the later split. It keeps the reentry rule
and avoids an address dependency for PC recovery.

**Placement.** Compare the suffix alone with inline assembly emitting
0, 5 or 13 nops once before entry. ABCDDCBADCBAABCD, Sieve, Mandelbrot,
NBody, Permute, List, Bounce and Richards. Inserting assembly itself changes
the dispatch table from u16 scaled offsets to signed byte displacements
stored in i32. Compare the three assembly variants to isolate placement.
After removing the prefix and normalizing addresses and internal targets,
all 3,522 instructions match for 0 and 5. The 13 case also shifts 36
data offsets by 64 bytes. The frame, register choices and branch graph
agree. Elapsed geometric means relative to no assembly are −0.17%, +0.14%
and +0.01%. List moves from 30.099 to 30.925 and 30.884 ms. Small individual
effects need caution. This shift alone cannot reproduce the aggregate win.

**Call storage.** Against the suffix, bound scalar logical length separately
from initialized high water, reuse previous initialized cells on reentry to
an admitted frame and retain reference clearing. Dev ABCDDCBA gave +1.42%
overall, −1.45% Permute and +13.01% Mandelbrot. Extra slice length checks
also reach scalar-only loops. A second probe expired storage admission on
growth instead of comparing all capacities at each call. +0.11% overall,
−1.93% Permute and +6.80% Havlak. Combined +0.25%. Reject both. The latter
probe assumes all capacity changes use the growth owner. That assumption
does not cover independent storage changes checked by the Scratch tests.

Runtime with cancellation passed 14 focused cases covering control flow,
wide return PCs, checked numeric carriers, back-edge and JIT origin handling,
retained async bodies, observation, Native reentry and interface GC. Structure,
format, workspace all-target Clippy, diff and documentation links passed.
No carried failures. Continue with register windows spanning straight-line
steps, projected transfers and enum representation. Full workspace and
platform matrices remain in CI.

#### IE10 windows, segments and shared ABI on linked workloads

Use the [IE06 worker and KBC protocol](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14)
with [sequential execution](performance-baseline.md#ie10-sequential-execution-on-m1-max)
as control. All results below are dev elapsed changes against that live control
across 14 cases, one grouped process per worker in forward then reverse order,
one warmup and three calibrated samples. Negative changes save time. Each
screen has its own control. Do not chain percentages or infer a Lua score.

| Representation | Mechanism and result | Decision |
| --- | --- | --- |
| Two borrowed windows | Bind the suffix of each bank at frame selection. End loans at observation, field and array helpers, effects, back-edge polls and frame switches. Rebind on continuation. +3.36%, Mandelbrot −14.14%, List +13.95%, Sieve +7.21%. Loop 15,048 B, 195 static sp references vs 160. | Reject. Stable bases across arithmetic sequences cost more at boundaries. |
| Whole-bank borrows | Same lifetimes, retain base additions. +0.96%, Mandelbrot −12.55%, List +5.20%. 14,128 B. | Reject. |
| Verified windows | Project only verified scalar register lanes and ref move lanes without indexing checks during those same borrows. +0.52%, Mandelbrot −20.87%, Sieve +16.86%, List +11.02%. 14,100 B. | Reject. Shorter arithmetic paths alone cannot justify unsafe access or the rebind rules. |
| Numeric segments | Consume following NumericBinary records in one arm until a different opcode, using the current suffix for precise faults. No grouping across observations. Ordinary indexing +0.35%, borrowing a checked local slice +1.06%, verified projection −1.21%. The latter saved 18.26% on Mandelbrot but cost Permute 4.10% and List 3.21%. | Reject. An additional loop and proof for a concentrated, layout-sensitive win. |
| Linked argument groups | Use the free C and extension lanes of MoveToOut to gather up to two more sources into consecutive outgoing slots of that bank. Preserve individual entries. Up to 19.67M, 16.85M and 22.92M fewer primary dispatches in full Towers, List and CD from adjacent record counts. Actual dev times +1.57%, +2.59%, +1.24%, overall +1.60%, loop 14,744 B. | Reject. Group checks and decoding remain even for single moves and mixed bank lists. |

**Larger ARM64 experiment.** The six-operation kernel could not predict the
cost of transitions. Build the worker with a temporary generic interpreter
segment in global assembly. Keep x0 first record, x1 current record, x2/x3
frame scalar/ref bases, x4 constants, x5 handler table and x6 stride. No
private stack, no calls inside a segment. The link probe copies each record
to an extra 12 bytes (payload, A, B, C, dispatch byte, spare byte), resolves
f64 and u64 keys, duplicates scalar constants per body and uses a 256-entry
pointer table. The current record returns to Rust on an unsupported operation
or before committing a failed check. The caller recovers the ordinal, does
the operation or reports the fault, then reacquires all bases. Rust retains
all frame changes, GC, allocation, Native calls, host validation and parking.
Only observer-free, cancellation-off execution uses the segment. Check signed
overflow, dynamic array bounds and kind, live variant, field bounds and
write restrictions. No ref field stores, opaque storage, source-specific code,
fused float rounding or altered oracles. No test of this experimental private
ABI outside the selected benchmarks.

- Moves, constants, common integer and float arithmetic and conditional
  transfers alone cost **+13.42%**, List +47.25%. Too many exits. Add
  common scalar and ref field transfers, tag tests and bool/i32/ref array
  access. Replicating the fetch at handler ends gave **−8.63%**, jumping
  back to shared fetch gave −6.22%. Symbol spans 1,044 / 1,796 / 1,556 B
  respectively, plus the table and the Rust loop (14,444 B).
- Prechecking membership before calling the replicated segment gave
  **−9.39%**, NBody −40.70%, Permute −23.49%, Sieve −14.77%, List −13.11%
  but Json +4.36%, Richards +2.96%, Havlak +2.48%. The static data shape
  and transitions also changed. This experiment cannot assign the whole
  gain to threading.
- Repeat the split in Rust, using existing checked operations. A separate
  function using Execution cost 3.48%, two local bank slices with inlined
  field and array helpers cost 2.99%, verified arithmetic and move lanes
  cost 1.94%. Inlining that last loop gave +0.38%, Permute −13.93%, Sieve
  −15.14% and Bounce +12.89%. The Rust probes retained the ordinary numeric
  selector and a different set of array kinds. No language-level comparison.

Reject a permanent second engine, duplicated per-body data and mirrored
physical access rules. Frequent escapes penalize workloads with calls and
short arithmetic sequences. The effect of direct operations and stable
bases on longer sequences warrants further work on the single interpreter.

#### IE11 aggregate projections and independent collections

Same protocol, six-worker screen. Packing the expected u16 and maximum
possible u16 ordinal into a TestEnumVariant extension (and full count into
EnumTag) removed the site lookup. +0.17% alone, inlining the helper alone
+0.48%, both −1.03% with List −8.44%, 14,580 B. The dynamic ordinal still
needs checking. A separate checked struct projection encoded the physical
tail start alongside the element index. On this machine a homogeneous tail
starts at 8, mixed refs at 16, mixed scalars at 16 + 8 × ref count. Checking
shape, actual bounds and write eligibility alongside the new address saved
no time (+0.12% overall, List +2.96%, NBody −0.30%). Reject duplicate layout
computation. The [allocation owner](../crates/kagari-runtime/src/heap/storage.rs)
also handles futures, tuples, arrays and non-aggregate storage. A constant
offset alone cannot grant access to those shapes.

**Managed variants.** Against the Native checkpoint before sequential fetch,
eight dev cases (Mandelbrot, List, Towers, Bounce, Storage, Json, Richards,
CD), ABCDDCBA and two warmups. Inline empty Script variants in the existing
odd immediate, or use low bits 10 to carry a non-null aligned object edge
for tag zero with exactly one reference, or both. Use map_addr to preserve
provenance and untag for marking and projection. Never consume null, odd
immediates or a previously tagged word as a child of this optimization.
Nested values can still box.

| Change | Eight-case GM | Towers | List | Storage | Richards | Json |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Empty | −3.17% | −4.76% | −1.41% | −12.19% | −5.40% | +0.67% |
| Tagged edge | −4.31% | −12.69% | −5.23% | −1.83% | −9.03% | −0.02% |
| Both | −6.54% | −16.65% | −5.55% | −9.61% | −12.33% | +0.23% |

The tagged probe supports these Script paths and GC only. A synthetic
reference tail would have to survive reflection, DTO export, Native root
handling, reload and suspension with no observable change. Defer that
representation pending an integrated test. An empty variant needs no new
slot form. Combined with direct tag selection and inlining on the sequential
control, it saved 2.79% over 14 cases, Storage 13.11% and List 9.02%.

**Script containers.** Standalone [Vec](../benchmarks/suites/matched/arrays.kgr)
and [HashMap](../benchmarks/suites/matched/maps.kgr) sources with n = 16,384
and 4,096. Wrap main to return 1 iff the result equals the sum of
3 × (i mod 97) + 1 or (i mod 97) + 1 respectively over 0 ≤ i < n.
Compile once with kg build. Two warmups, five calibrated samples, ABCCBA.
Initial → sequential → sequential with projected tags and empty variants,
medians in ms. Vec 8.989 → 8.244 → 8.311, HashMap 11.025 → 10.392 → 10.416.
Separate count worker, one invocation per input.

- Vec executes 1,999,239 instructions, 491,662 outgoing moves, 163,873
  direct calls, 81,951 Native calls and just 18 allocations, zero GC.
  [Index](../library/std/std/collections/sequence/vec.kgr#L416-L422) needs
  a guard, logical length check and initialized Buffer read. Its 32,768
  executions each dispatch 13 records including a guard call, two local
  copies and three staging moves.
- HashMap executes 2,184,659 instructions, 455,409 outgoing moves, 106,498
  direct calls, 109,955 Native calls, 8,228 allocations and two collections.
  find_slot alone accounts for 682,754 records. Both [HashRow constructors](../library/std/std/collections/hash.kgr#L135-L160)
  execute 4,096 times. Replacement retains the original key and checks
  Buffer admission again. The shared ARM64 segment with entry check also
  lost to the sequential worker in a separate pair, 8.58 vs 8.40 ms on
  Vec, 10.94 vs 10.58 on HashMap. Keep these controls distinct from AWFY.

#### IE11 selected linked operations

Choose [empty variants](architecture/runtime.md#values-and-roots), direct
[variant operands](architecture/runtime/scalar-execution.md) and the existing
scalar Native return for unadapted array length. The [paired results](performance-baseline.md#ie11-array-length-and-enum-representation-on-m1-max)
separate these from a more invasive shortcut through scalar cleanup and a
special registration just for sqrt. Reject both shortcuts.

At 0x100604718 the integrated CallNative enters call_native directly in 26
instructions through the call, including two frame lookups, publication
and copying the 24-byte frame and 12-byte record. The adapter at 0x10066bbb8
takes another 24 instructions on success through 0x10066bc08 then bc20–28.
One loads the actual length. The others include a 48-byte frame, the
NativeCtx → Execution → Scratch chain, index and receiver checks and
result transport. This is a partial count excluding call setup inside
call_native, cleanup and exit checks. It costs no second effect dispatch,
epoch lookup or general NativeOutput conversion. By contrast the ordinary
f64 sqrt closure at 0x1006f12b8 in the sequential control takes 14 instructions
through return, including one fsqrt and three result stores, before general
materialization. Neither change hoists the operation. The dynamic Native
provider must still come from the current installation.

The new TestEnumVariant boxed path at 0x100604198–41f8 and 4b28–30 has 28
instructions including two bank bounds, immediate and null branches and a
load of the live tag. The high half of the extension bounds it, the low
half tests it. Both are known to this lease even after reload. The separate
helper calls at 0x100604058 and 0x100604074 in the control disappear. Empty variants
reuse the existing non-null odd word. The outer reference of Some(None)
remains traced, and no pointer tag or nullable-value convention is required.

Focused Runtime with cancellation passed 22 cases including the aggregate
and Result modules, source-free Native Option, live quota pressure, range
bounds, array mutation, adapters, post-call cancellation, reentry, reload
and retained futures. The quota witness now holds a full Some and its
payload, then attempts another wrapper around the same string. It still
requires LimitExceeded on that real allocation. It checks the separate
no-charge None on 64-bit targets. The source-free test checks the active
form and traces the retained payload across forced collection. Structure,
workspace formatting, all-target Clippy, links and diff passed. No carried
build errors. Other platforms and exhaustive tests remain in CI. Next
isolate release loop preparation and the remaining transfer overhead.

#### IE07 retained loop changes

[Paired evidence](performance-baseline.md#ie07-loop-preparation-on-m1-max)
supports revising both failed compiler probes. Keep pruned SSA placement,
the original dense verifier size bound and the [promotion ownership](architecture/runtime/scalar-execution.md).
A function-wide free list of deleted direct loads replaces the local lists.
In the extended test a bool load provides one of two IDs needed for i32 joins
while a captured cell remains distinct. Reverify the edited function. No
new release or debug ABI. The guard case has one proven self predecessor
and the DFS parent. Keep the entry span and compare tail. Hoisting through
a larger conditional region is still declined. The comparison test checks
both the moved literal and the unmoved guard's origin.

Local acceptance passed 11 MIR promotion and LICM tests, four compiler
cases covering copy cycles, immediate origins, source-free windows and
loop liveness, and five Runtime cases covering checked carriers, induction,
switches and array failures with cancellation. Reran the affected five MIR,
three compiler and four Runtime cases after adjusting comparison placement.
Structure, workspace formatting, all-target Clippy, links and diff passed.
No carried errors. CI retains full workspace and platform coverage. Next
compare shorter transfers and branches on the new KBCs.

#### IE10 transfer, packing and branch screens

[IE06 method](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14).
As in the window screens, all 14 dev inputs, one warmup and three calibrated
samples in forward and reverse processes. First compare seven variants on
the [IE11 worker](performance-baseline.md#ie11-array-length-and-enum-representation-on-m1-max)
with original KBC. Then use [the new compiler](performance-baseline.md#ie07-loop-preparation-on-m1-max)
and the same freshly compiled KBC per case for runtime comparisons.

At 0x100605aa4 the non-tail CallDirect first spends 14 instructions through
5ad8 publishing PC and decoding the call before the plain path at 5b40.
It reads the frame vector again at 5b68, follows the selected slot into
a 376-byte PreparedFunc at 5ce8 and compares both needs and recorded
capacities. A dense active call does not require a hash lookup or an Arc
increment. The frame uses 24 bytes with two u32 bases, a body index,
ordinal, image and packed destination. The 6-instruction per-word scalar
growth path includes a capacity branch. The Ref path calls Vec::resize
at 5e48. A nonempty receiver must still be live in the outgoing window
before publication.

- Return the exact frame copy from PC publication (−0.31%), omit PC stores
  when retiring an ordinary frame and immediately resuming a caller inside
  the loop (−0.52%), or both (−1.36%, Havlak −4.01%, Towers −2.10%).
  Boundary and slow returns still publish before faultable work. Retest
  together with the new representation before retention.
- Filling initialized tails directly after capacity checks cost 1.50%.
  Pushing individual nulls instead of Vec::resize saved 5.20% on Havlak
  but cost 32.59% on Bounce (49.491 → 65.619 ms, 65.60 and 65.63).
  The combined publication and push probe still cost 31.99%. Reject.
  Bounce body 243 has 102 local refs and **100 outgoing refs** for the
  [array literal](../benchmarks/suites/awfy/micro/bounce.kgr). Its call
  at word 417 passes one ref into body 242 with just two ref locals.
  7.5M returns therefore rebuild 750M slots. Replacing bulk clears with
  per-element pushes penalizes exactly this case. Frame-wide reservation
  and clearing all potential staging slots are separate decisions.
- Look ahead on i32 conditional fallthrough and take a following JumpBack
  with its own cancellation PC. −5.03% Sieve but −0.29% overall. Linking
  a bit into C instead gave −2.45% and +0.58%. Combining a tag test with
  an adjacent boolean branch on the destination saved 8.45% List but only
  0.61% overall. Both lookaheads together saved 1.05%. They still need
  separate entry points and must never skip observers. Do not add the
  link bit. Test the tag case with the representation it accelerates.
- All executed lanes and loaded body bank extents in these cases fit u8.
  Requiring that narrow form and deriving length from opcode shape reduced
  records to eight bytes but elapsed time by just 0.39%. No wide support.
  A different experiment selects f64 add, multiply and subtract in the
  primary byte. For the diagnostic build only, borrow the three non-executed
  prefix/capture discriminants. This omits correct observer and external
  opcode recovery and cannot ship. The selector saves 26.12% Mandelbrot,
  10.31% NBody and 2.74% overall. Narrowing as well saves 2.93% overall.
  Keep u16 operands. Compare genuinely typed one-byte selection next.

#### IE10 typed execution selection

Same new compiler and dev protocol. The [HotSpot and BEAM studies](#ie09-source-checks-for-arm64-experiments)
suggest selecting common typed register operations while linking, with a
recoverable original PC. Two safe one-byte representations tried three
register binaries (f64 add, multiply, subtract), then six (also f64 divide,
greater-than and u64 less-than). Neither changes the 12-byte record.

| Primary selection | GM | Mandelbrot | NBody | Sieve | Bounce |
| --- | ---: | ---: | ---: | ---: | ---: |
| Generated flat enum, three | +2.52% | −9.93% | −5.75% | +16.05% | +23.80% |
| Generated flat enum, six | +1.24% | −14.54% | −9.28% | +16.54% | +22.60% |
| Word(Opcode) plus three | −2.65% | −24.76% | −13.35% | +4.79% | +1.06% |
| Word(Opcode) plus six | −3.40% | −27.49% | −15.01% | +4.93% | −0.30% |

The flat enum emitted a lookup for observation and a second jump table
on the exceptional path at 0x100604740 in the six-key build. Neither table
alone explains the regression. In particular an ordinary AddI32 loads its
base twice from [sp, #0xd8] at 0x1006043d0 and 4408 before addressing lanes.
The nested enum lets the common path retain the original tag. In the
subsequent disjoint-key build the main fetch at 0x1006041a0 gains cmp and
b.hi before the existing jump table. A multiply then takes 24 instructions
from 0x10060425c through 42b8, including three bounds comparisons and a
direct fmul, followed by the shared store. It skips both the primary
indirect jump and the secondary extension dispatch. This does not reduce
bytecode count. Sieve still pays the two extra classification instructions
on practically every dispatch. Repeating the six-key prototype against
disjoint keys (no redundant secondary arm) gave −3.01% and −2.50% respectively.

**The aggregate missed a regression.** Dev ABCDEFFEDCBA, six-key
disjoint −2.46%. Replace the entire secondary table with indexed
ScalarOperation and either inline evaluation (−3.21%) or call it
(−2.49%, 11,168 vs 15,612 B). Four f64 operations with indexing
also saved 3.40%. Deferring opcode recovery to each handler cost 10.91%
overall. Now a Word dispatch first executes sub, cmp, csel, cmp, b.le,
cbz at 0x1006041bc–1cc and 422c to synthesize and test the discriminant
before even starting the Word jump table. Sieve lost 30.65%.

Independent kg-built loops on the same machine, 250,000 updates with
initial x = f = 1, returning 1 iff the final x matches the stated result.
One warmup and three 50 ms calibrated samples, ABCDDCBA. ns per iteration
including the loop. The comparison is against the same KBC in all cases.

| Recurrence | Result | Original | Six + secondary | Six + indexed | Four + indexed |
| --- | ---: | ---: | ---: | ---: | ---: |
| x * f + f, f32 | 250001 | 11.20 | 11.28 | 12.24 | 12.29 |
| x * f + f, f64 | 250001 | 11.30 | 7.05 | 7.11 | 6.91 |
| x + f, u64 | 250001 | 4.96 | 5.04 | 6.52 | 6.23 |
| (x << 1u32) xor f, i32 | −1 | 7.58 | 8.01 | 12.63 | 12.31 |
| x / f + f, i32 | 250001 | 8.10 | 8.70 | 9.63 | 9.32 |

Keep secondary keys. The indexed case loses constant evaluation of the
domain and operator in the interpreter's Rust compilation. For example
the u64 addition then has to select integer addition again from the
body table. The shift also has an independent right operand domain.
Prefer four arithmetic cases for primary selection if comparable in
the combined model.

**Store forwarding control.** Same compiler protocol as the [loop changes](performance-baseline.md#ie07-loop-preparation-on-m1-max).
In MIR, clear the written alias class then make the exact successful store
available to subsequent reads of that same base in the block. Try fields,
also array indices and cells, then also canonicalize Move operands.
Dev ABCDDCBA on a single unchanged VM gave −0.07%, −0.38% and −0.15%.
All three removed 432,000 of 3,349,440 scalar field reads on Bounce
(−1.75%, −2.09%, −1.88%) and 122,880 of 409,620 on Storage, with
unchanged scalar move counts. Towers stayed at 9,663,633 dispatches.
Reject these extra alias and availability rules for the limited gain.

#### IE10 register lifetime and observation

A register loan used to end even for simple field access in the first
window experiment. Instead keep both slices through arithmetic, branches,
non-collecting field transfers, array reads and scalar writes. Split the
heap borrow. Poll the token independently of the bank borrow. No loan
across an observer, allocator, transfer, reference store effect or reentry.
Use the six disjoint-key version as control. Same dev protocol, seven
workers in each direction.

| Change | GM | Sieve | Permute | NBody | List | Loop bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Extended checked windows | −2.91% | −3.12% | −5.36% | −6.62% | −5.16% | 15456 |
| Also inline array transfer | −4.95% | −11.15% | −17.80% | −7.97% | −5.16% | 16312 |
| Also unchecked arithmetic and move slots | −6.07% | −13.19% | −18.84% | −10.38% | −5.38% | 14916 |
| Inline array only | −2.37% | −12.09% | −16.55% | −1.52% | +2.11% | 16076 |
| Separate observer instantiation | +0.69% | −19.99% | +5.59% | +1.77% | +3.44% | 10752 + 8300 |
| Separate observer, checked windows and inline array | −1.41% | −15.81% | −7.17% | −9.64% | −3.30% | 11392 plus observer |

Separate observation duplicates machine code and hurts CD by 9.11% or
7.06%. Reject. Keep ordinary checked indexing. The unchecked probe still
required all dynamic bounds on arrays and tails. It saved about one
additional percentage point over these checked windows. That does not
justify a new unsafe interface for all registers. Keep the array access
inline for combination studies. This revises the Windows choice only for
the changed interpreter. The shared helper still owns all projected reads
and scalar writes. Edge stores need the full Execution for Host checks.
Against the original post-MIR control, ABCDDCBA, four arithmetic keys
alone −3.16%, with checked windows and inline arrays −7.58%, six with
those windows and arrays −7.33%. Prefer four.

#### IE10 integration and a stronger placement control

The first integrated version gave **+1.19%**, compared with −7.21% for
the checked prototype on the same inputs (dev ABCCBA). It reacquired
frame bases after every effect. It also lost on Mandelbrot, 19.91 vs
17.39 ms, despite the same instructions for both operand loads, fmul and
store. The call model alone cannot explain this.

On this slower variant place 0, 1, 2, 9 or 10 nops in inline assembly once
before entry. These binaries use the same i32 jump-table scheme. Compare
within this set. Removing the prefix, normalizing addresses and stripping
symbol comments, 3,956 instructions agree for 0/1/2, also for 9/10 with
40 different data offsets relative to the first group. Run the IE06 dev
method on Sieve, Mandelbrot, NBody, Permute, List and CD in ABCDEEDCBA
then EDCBAABCDE order. The first indirect branch lands at 0x1006042d8,
42dc, 42e0, 42fc and 4300 respectively. Six-case GM changes from zero
padding are **−7.32%, +0.60%, −7.29%, +0.13%**. For Mandelbrot, 19.96,
17.64, 20.37, 17.90, 19.96 ms. List 29.38, 27.25, 29.63, 27.43,
29.51 ms. All four process medians of each fast variant beat every slow
one on both cases. This reproduces the regression by position alone.
Many branches move together. It does not prove which alignment or
prediction mechanism dominates. No alignment padding in production.

Keep the active bases from frame selection for rebinding. Read live PC
and return metadata at their actual uses. Compare dev ABCDEFFEDCBA on
all 14 against the loop worker. Re-reading the frame +0.19%, keeping
bases −6.79%, keeping bases with both publication changes −1.01%,
publication changes alone −1.90%, keeping bases, publication changes
and pushing nulls only for at most four slots −8.62%. The ordinary
dispatch branch ends at 42bc, 42c0 and 42fc for the three base-retaining
cases. Do not credit the full difference to small clears.

Repeat with bases retained and the same order. With ordinary publication
−6.05%, adding short clears −6.17%. On top of short clears, returning the
published frame −7.19%, deferring publication on infallible in-loop returns
−6.70%, both −7.56%. These versions all keep the primary branch near the
end of its 64-byte region. The short clear alone took Bounce from 47.43
to 45.64 ms but Permute from 40.41 to 41.67 ms. Use one shared tail reset
with the bulk path for wide restores. Retain the two publication changes
because they remove redundant lookups and stores. On a plain same-image
return the new suffix determines the caller PC, with no operation between
the pop and resumption that could need the frame PC. A slow or boundary
return still publishes. The ordinary observer sees every original site.

#### IE11 integrated tagged edge probe

Against the loop worker, dev ABCDDCBA. Return to a single-edge tag-zero
enum with low bits 10. Allow only an aligned non-null object, never
another tag or inline word. Use [Rust strict provenance](https://doc.rust-lang.org/std/ptr/index.html#strict-provenance)
`map_addr` for setting and clearing bits. This preserves provenance on
address transformation. It supplies no lifetime guarantee. Normal pointer
access must reject tagged words, marking must reach the original child,
and reflection, DTO export, Native, join and entry projections must all
see a synthetic one-element reference tail. Unlike the first probe, apply
these adaptations in the worker and include the Native return route.

Construction in the general tail path saved 1.65%. Selecting at MakeEnum
saved 1.66%. Also selecting the single edge directly at ref_at saved 2.10%,
Towers 12.31%, List 6.03%, Richards 8.31% but cost Bounce 4.73% and Storage
3.31%. The representation adds tests even on unrelated ordinary pointers.
This was a partial diagnostic, with no full proof of root handling, quotas
or platform coverage. Do not adopt based on these percentages. Recheck
with the retained bank model and the placement evidence.

#### IE10 retained bank and dispatch checkpoint

Keep [checked loans, primary arithmetic](architecture/runtime/scalar-execution.md)
and the [call publication rules](architecture/runtime.md) with the noted
[placement limits and Storage regression](performance-baseline.md#ie10-borrowed-banks-and-primary-arithmetic-on-m1-max).
The [walkthrough](architecture/runtime-reading-guide.md#5-walk-through-a-field-read-and-two-calls)
uses inspected KBCs with and without a materialized Point. The arithmetic
test now compares the observer's full word-PC and opcode trace to independently
decoded product instructions for a multiply followed by an add. It still
checks numerical results including NaN, separate rounding and signed zero.

Passed 22 focused Runtime tests with cancellation including reentry and
bank growth, observer and JIT effects, retained and resumed frames,
checked arithmetic, aliases, failed array writes, enum variants, wide
operands, self-tail and interface calls. Two Bytecode operand tests and
the prepared record doctest passed. Structure, formatting, workspace
all-target Clippy, diff and links passed. No carried build errors. Full
workspace and platform matrices remain CI-only. Next compare remaining
call, branch and managed representation costs with these combined changes.

#### IE10 other transfer and layout comparisons

Use the [borrowed bank worker](performance-baseline.md#ie10-borrowed-banks-and-primary-arithmetic-on-m1-max)
and the same dev protocol. Probe results refer to elapsed time.

- Four workers ABCDDCBA with inert assembly before entry, zero or one
  nop. Plain at 42fc, plain at 4300, tagged edge at 4400, tagged edge
  at 4404. Relative to the first, +7.24%, +5.37%, −1.42%. Without
  assembly the tag version costs 5.85%. Compare like positions where
  possible. Against the fast plain run the fast tagged build saves
  12.49% Towers, 8.60% Richards and 4.92% List. Against slow plain,
  slow tagged saves 11.42%, 9.52% and 3.02%. Costs on unrelated cases
  include +4.09% and +4.15% NBody. Real local effect. The broad GC and
  projection obligations remain disproportionate for the present benefit.
- Linked tag test and following conditional, retaining both original
  entries, materializing the condition. Also recognize successful
  fallthrough to a same-receiver same-variant reference read, preserving
  the separate payload entry on error. Alternatively link an i32 checked
  add to a following strict less-than exit and a polled JumpBack. Store
  the limit lane and direction in the unused payload of the add and
  commit before polling. Skip lookahead under debug. These probes do not
  implement all test observers. The last comparison exposes a branch
  on every ordinary add too. ABCDEFFEDCBA, plain, tag, tag with payload,
  step, step with direct bool array check, bool alone. GM +5.56%, +3.81%,
  +6.22%, +6.43%, +0.02%. List −12.42% with payload, Sieve −20.20% with
  step, −0.76% with bool alone. Bool special handling did not justify
  duplicating the scalar access rules. Recheck the other two at controlled
  positions. A one-instruction shift left both variants in the slower band,
  with six-worker GM +7.30% for shifted plain vs +4.06/+4.18% for tag with
  payload and +6.58/+6.53% for step. The last also costs 16.55–17.34%
  on Permute. The first indirect branch's low bit pattern alone does not
  predict a favorable build.
- Pack a direct caller destination from verified result-kind bits and C
  on direct admission. Leave full decoding on the slow route. Or lay out
  PreparedFunc with the six bank counts and record slice in the first 64 B.
  Dev ABCDEEDCBA, destination −0.94%, layout +0.27%, combined −0.79%.
  Those dispatch branches all end at 42fc. The packed form saves 6.26%
  Permute but only 0.55% Towers. Reject a special struct layout and
  handwritten mirroring of wire flag bits. A combined loop executing
  adjacent staging moves through the next direct call costs 6.07%, with
  the branch now at 4328. No evidence for changing the staging contract.

#### IE07 cross-block snapshots

An immutable input already occupies a dedicated slot but a load of it
can serve several successor blocks. For example, a Ball receiver is
read before x changes and is used again to test y. Mutation through
the receiver does not replace that slot. The release linear scan refused
this alias as soon as a use was in another block. Use the complete
StoreLocal inventory before the second walk. If no store exists, retain
the alias. Otherwise apply the existing local version test at every use.
No change to cell carriers, standalone observations, type matching,
edge moves or the treatment of a binding that can be overwritten.

On the unchanged bank VM, dev ABCDEEDCBA, compare the loop compiler,
relaxing statement exclusions on reference loads, cross-block reuse,
both, and both also relaxing adjacent initialization. GM −0.02%,
−2.46%, −2.70% and −2.50%. The second and third alternatives have the
same per-case moves, total dispatch counts and record counts, including
no change to the number of executed instructions on Sieve or Storage.
Keep only cross-block reuse. Removing statement exclusions does not
explain this win. Permute loses 433,000 moves in each bank, Queens loses
613,200 reference and 927,500 scalar moves. On Bounce the 1,600,000
fewer reference moves already equal the total dispatch reduction.
Do not add the reduced number of scalar moves to that total.
The additional 57,040 fewer scalar moves coincide with 57,040 more
jumps in the dev counter.

**Retain.** Same [IE06 setup](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14),
the [same interpreter](performance-baseline.md#ie10-borrowed-banks-and-primary-arithmetic-on-m1-max)
for both products. Rebuilt compiler worker SHA-256
`5672e5a87ff888f0048f9f4f614158d381eabb6d2c9066358dcfb82947d36557`
(11.78 s incremental Cargo). Full ABBA, two warmups, three samples. Process
medians in ms. Dynamic reductions from separate counters. Static counts
include dependencies. No different native code on the timed path.

| Case | Before | After | Elapsed | Dispatches removed | Records removed | KBC bytes removed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Queens | 690.36 / 687.84 | 646.28 / 646.32 | −6.21% | 22,010,000 | 64 | 7509 |
| Permute | 834.96 / 835.38 | 763.75 / 762.79 | −8.61% | 17,320,000 | 62 | 7223 |
| Bounce | 864.24 / 862.17 | 805.03 / 804.50 | −6.77% | 30,000,000 | 63 | 7310 |
| Richards | 2439.09 / 2415.01 | 2370.88 / 2378.60 | −2.16% | 25,855,200 | 77 | 9083 |

The slot test now carries a seed through a join beside a required
pre-assignment snapshot. It checks the four-slot bound, exact subtraction
order, watch and rejection of a mistyped replacement. Six compiler and
eight cancellation-enabled Runtime tests passed, covering source-free
emission, closure and async watches, reentry, aliased updates, arithmetic,
resume, GC and reload. Structure, formatting, workspace Clippy, links and
diff passed. No carried build errors. Full workspace and platform tests
remain with CI. Next evaluate bounded, immutable UTF-8 result sharing.

#### IE11 immutable text results

[CPython 3.14.0 unicode_char](https://github.com/python/cpython/blob/v3.14.0/Objects/unicodeobject.c#L1823-L1840)
selects an existing Latin-1 singleton for small code points. Kagari
[String values](spec/value-semantics.md) have UTF-8 byte boundaries.
Use an immutable leaf for a validated empty or one-byte range, keeping
NUL distinct. No assumption about the input language or character count.
The [lifetime and quota rules](architecture/runtime.md#scoped-native-values)
use the existing immortal flag and the sealed Native output. No actor
pointer is retained by the table. Multibyte characters still copy.

On the borrowed-bank worker and loop products, dev Json, Storage and
Mandelbrot ABCDDCBA. Transport up to eight bytes through NativeOutput
and probe the image literal pool at publication, allocate a page slot
at publication, or select a static single byte. Json −2.23%, −2.39%,
−9.69%. The page variant also regressed Mandelbrot 14.20%. Reject
hashing and the extra copy. Return a static reference or the original
builder directly. Dev all 14 ABBA −1.15%, Json −9.64%. Confirm on the
[latest full product](performance-baseline.md#ie11-immutable-utf-8-leaves-on-m1-max).

At 0x1006a4e48 the copy routine still has a 208 B frame, receiver and
UTF-8 range checks at 4e7c–4ef4 and the quota check at 4ef8–4f00.
The single byte takes 5180 then 51dc without the builder. Preparing
the leaf during the first range check and carrying it beside the range
gave 793.31 / 795.10 ms vs 793.85 / 802.68 ms in another full ABBA.
Reject the extra representation for that overlapping 0.51% difference.

Nine Runtime cases passed, covering UTF-8 validation, escaped literals,
marking, rollback, quota and cancellation-enabled Native return. Extended
the mark and weak query test across empty, NUL and DEL. Rechecked the
slice failure case with zero quota and exact Native site. No new unsafe
operation, import exception or re-export. Structure, formatting, workspace
Clippy, diff and links passed. No carried build errors. CI retains the full
matrix. Next compare linked control transfers at matched positions.

#### IE12 control transfers and single-byte selection

Use the [static text worker](performance-baseline.md#ie11-immutable-utf-8-leaves-on-m1-max)
and products from `48f874452`. Dev all 14, one grouped process per variant
in each direction, one warmup and three calibrated 50 ms samples, median
of process medians. Compare elapsed time to the live control. Do not
multiply results across experiments.

Repeat the [linked transfer tests](#ie10-other-transfer-and-layout-comparisons)
with the first indirect jump at byte 60 of a 64-byte region. Use an inert
prefix of 11, 12, 8 or 2 nops once on entry. This controls one address,
leaving other changes including table width. ABCDEEDCBA.

| Selector | Loop B | GM | Sieve | List | Permute |
| --- | ---: | ---: | ---: | ---: | ---: |
| Test, conditional, payload | 16096 | +3.46% | +4.62% | −12.48% | +3.10% |
| Add, exit, back edge via extension | 15996 | +4.79% | −19.51% | +9.76% | +10.95% |
| Same with two extra primary keys | 16140 | +7.50% | −25.89% | +12.09% | +20.79% |
| Both using primary keys | 16464 | +4.90% | −27.17% | −6.18% | +21.11% |

The extra keys remove the extension test on ordinary adds but introduce
a different dispatch on **every** ordinary word. At 0x100604098–40ac
and 40c8–40cc, ldrb, sub, cmp, csel, cmp, b.le, cmp, b.gt precede
the ordinary table. The control has just ldrb, cmp, b.hi through
0x10060404c. Static sp references rise from 179 to 234. Even the first
two probes move a suffix update before dispatch, at 4078 and 4080.
Reject these encodings. A back edge could still be part of the verified
loop operation. That would also require origins, verification, native
lowering and a new wire shape for a register step.

**Cursor controls.** ABCDEFGGFEDCBA. A slice iterator comparing two
pointers at end +7.19%, lazy ordinal recovery in the original loop
+8.28%. A diagnostic assuming verified nonempty fallthrough and using
the current address distance from the same leased slice for the ordinal
+6.05%. The last grows to 275 static sp references and 16,164 B. Reject
this extra proof. Flatten selection again, operating directly on the
selected key and only recovering the word where required. Move the
non-executable prefix to the end, or number all in-loop operations first,
or combine the latter with the iterator. +1.81%, +3.14%, +2.22%.
The first two reduce ldrb through br from 15 to 11 instructions at
0x100604050–4078 and the second reduces the range comparison from
109 to 60. Both grow to 224 static sp references and cost Permute
11.37–11.88%. No reliable overall benefit from another enum mapping.
No production padding, unsafe cursor or secondary engine.

#### IE11 object allocation and field shape

Same dev method as [IE12 control transfers](#ie12-control-transfers-and-single-byte-selection).
An ordinary MakeEnum already has a linked tag and two counts. For a single
reference payload it still passes two slices to GcHeap::alloc at 0x10068b6f4.
The unlimited actor's poll skips layout computation. Allocation then checks
both counts for u32, creates a 144 B frame and computes candidates for
single and mixed tails at b73c–b794 before calling reserve_object_storage.
The reference-only route even calls memcpy at b810 for one word. The
collector does little work in Towers. In the earlier full counter, 603
collections took about 1 ms total for 9.85M allocations. Target construction.

- Dev ABCDEFGGFEDCBA. Add the entire computed ObjectLayout to constructor
  sites and use it at ordinary allocation and generation-zero struct sites.
  +0.07%. It still passes dynamic lengths, dispatches copy operations and
  needs the page class. Do not enlarge the site table.
- Instead use the known one-edge shape for an ordinary wrapper. Keep
  polling, storage rejection, heap ownership, active variant, tracing and
  clearing. The 64 B frame at 0x1006d3478 requests the 16 B layout directly
  at 34a0 and stores the edge at 34e8. −1.05% overall, −7.65% Towers,
  −5.14% Richards. Outlining page acquisition alone −0.32%. Both +6.48%,
  including +15.26% Mandelbrot. Only the first three alternatives retain
  the 15,584 B loop and 0x10060407c indirect branch. The combined loop
  has different stack positions, 15,592 B and branch at 4100.
- Dispatch construction directly in the main loop +7.62%. Allowing
  non-Host reference writes directly in the field and array paths +5.89%,
  despite −7.33% Towers. Separately +6.06% and +6.86% on the next screen
  (ABCDEFGHHGFEDCBA). Keep shared Host policy in the effect.
- On that screen the early shape choice saved 1.30%. Choosing inside the
  general heap allocator saved 0.46%, forcing its tail initializer inline
  0.37%, selecting after preparing slices 0.26%, selecting in construct_tail
  0.65%. Towers respectively −6.66%, −0.44%, +0.50%, −0.59%, −1.11%.
  The cost includes reaching the general constructor and forming its inputs.

**Header.** [OCaml 5.3.0 block header](https://github.com/ocaml/ocaml/blob/5.3.0/runtime/caml/mlvalues.h#L143-L190)
packs size, color and tag in a word. Its [major collector](https://github.com/ocaml/ocaml/blob/5.3.0/runtime/major_gc.c#L793-L821)
uses the scannable range and tests individual values. Kagari scalars can
look like addresses. Preserve precise edges by packing **two lengths** into
the existing auxiliary u32. Keep full counts for wide objects and the
mutable capture shape of a Future. There is no new tag on managed words.

Dev ABCDEFFEDCBA. Replacing the two ordinary homogeneous kinds and the
small mixed layout by this one kind costs 1.59% on the general access
path. Adding a checked field projection, with tag, kind, bounds and write
eligibility, saves 3.06%. The latter includes a Richards outlier (45.76 /
58.93 ms). Combining with single-edge allocation saves 5.03%, including
11.47% List and 9.42% Towers. This probe used raw addresses on a 64-bit
host. Repeat with typed slice loans bounded by exclusive heap access.
Against the same live control the raw combination saved 5.35%, slices
alone 3.19% and slices with one-edge allocation 4.22%. Extending the last
to reference field stores cost 2.47%, also doing array stores cost 1.30%.
Keep these writes out of the ordinary projection.

**Convergence.** Dev ABCDEFFEDCBA. The same slice model with ordinary
inlining −4.25%, keeping the old three physical shapes behind a unified
view −2.19%, read-only slices and the existing scalar setter −4.41%.
Repeat, selecting inline, single-edge or general construction at link.
With shared slices −4.60%, moving the poll before selection for both
allocating cases −4.69%. With writable scalar slices −4.08% and −4.21%.
Prefer read-only loans. Keep the same setter as the general projection.
Encode the three alternatives directly in AggregateSite so a compact
constructor carries just its tag and any payload presence bit. Unify
publication and remove the forwarding layer around construct_tail.
Dev ABCDDCBA, previous shared control −4.91%, deriving slices by calling
both general projections −3.46%, directly lending both initialized arrays
after the kind and tag test −5.74%. Keep the last with a single layout
calculation for both extended and compact prefixes.

The [integrated measurements](performance-baseline.md#ie12-aggregate-layout-on-m1-max)
use the same quota contract and actual allocation sizes. A mixed object's
charge can shrink if it crosses a class boundary. A wide homogeneous
object now uses the extended header. The call and wire contracts are
unchanged. The layout proof lives in storage. Only that owner builds
slices from raw parts. No loan survives a write or collection. An enum
reference is still traced, including an immediate child. Every writer
retains its mutability and Host checks.

25 cancellation-enabled Runtime tests passed including exact 512 B
placement, an oversize reference bank and mixed scalar tail, iterative
tracing, interface sealing, Future capture clearing, faults and reload.
The Host fixture now rejects a single-edge enum containing a tuple with
a Host proxy, at MakeEnum after the completed write. The fixture format
check, structure, Rust formatting, workspace all-target Clippy, links and
diff passed. No carried build error. Full workspace and platform tests
remain in CI. Next investigate mixed-bank argument groups at direct calls.

#### IE12 transfers on the compact field layout

[Field control](performance-baseline.md#ie12-aggregate-layout-on-m1-max),
identical input products, 14 dev cases, one warmup, three calibrated 50 ms
samples. Each variant ran in a fresh grouped process in both orders. Report
elapsed geometric mean relative to the live control. Separate full counters.
These were temporary release probes. Lookahead was disabled for debug,
without support for all test hooks.

**Mixed arguments.** Match consecutive MoveToOut instructions immediately
before a direct call at the same dynamic frequency. This estimates an
opportunity, without proving all control-flow edges. Permute 47,557,001 of
47,557,003 moves, including 30,234,000 in ref/scalar/scalar runs and
17,322,000 in ref/scalar runs. Towers 59,004,001 of 68,860,203 and Queens
37,273,001 of 37,273,005. The scalar move at 0x100604e68–4e90 costs 11
instructions including two bounds and continuation, in addition to fetch.
Pack two 3-bit counts and up to four u8 source slots in the first move's
unused C and extension only if the outgoing lanes match the call exactly.
Keep every entry available. ABCDEFFEDCBA.

- Loop then dispatch +9.43%, loop joined to CallDirect +3.53%, unroll
  +10.37%, unroll joined +4.42%, unroll including Native staging +9.63%.
  The second saves 3.42% Permute and 2.55% Towers but costs Mandelbrot
  9.21%. Code grows 15,148 → 16,152 B and static sp references 180 → 227.
  The branch position changes too. Reject. Grouping still transfers each
  argument and requires additional selection in the hottest loop.
- Count executions of record zero where all records of the body were seen
  and consist of loads, moves, field reads, Eq/Lt and returns. This can
  include back edges in the denominator and misses alternate entry PCs.
  Only 1,000/18.74M Permute and 600/19.67M Towers, 4.426M/27.57M Havlak.
  Permute's six-record swap alone accounts for 10.078M, with two array
  reads and two writes. After the first write a fault cannot restart the
  body. List's is_shorter_than has its own polled back edge. Even a tiny
  checked add requires current target selection, cancellation, depth, byte
  admission and an observable frame on error. Replacing a call statically
  would freeze the ordinary target. A linked shortcut must guard the
  selected body and preserve those effects. Simple getters alone offer
  little coverage of the heaviest recursion. No general inliner retained.

**Arithmetic segments.** Full NBody has 15M consecutive dependent
multiply pairs. Mandelbrot has 8,195,047 subtract/add and as many
multiply/add pairs. Restrict pairs to a second destination and left input
equal to the first destination, with distinct right input. Preserve two
roundings. ABCDEEDCBA. A local loop over consecutive f64 operations
+7.83% (Bounce +27.64%), looking ahead for two multiplies +9.49%,
linking that pair +8.99%, accepting the add pairs too +8.49%.
The last executes fmul at 0x100603f64 then both fmul and fadd at
3f98–9c followed by fcsel. Dispatch moves from 3efc to 3f08 and static
sp references rise to 212. Even with fewer dispatches on the intended
workload the control and live ranges change elsewhere. Reject.

**Other domains.** Compare the IE06 and compact field workers with
identical KBC built by the initial kg. Use the
[250,000 iteration method](#ie10-typed-execution-selection), ABBA.
Start x and parameter f at one, true or 火. Check the final value.
Process medians in ns per iteration include loop control.

| Update | IE06 | Compact fields |
| --- | ---: | ---: |
| i64 x + f | 4.965 / 4.966 | 4.034 / 4.042 |
| u32 x + f | 5.900 / 5.927 | 5.275 / 5.373 |
| i8 x ^ f | 7.773 / 7.844 | 6.215 / 6.210 |
| u8 addition via u64 then cast back | 20.488 / 20.474 | 19.850 / 19.865 |
| bool !x | 6.510 / 6.517 | 6.270 / 5.447 |
| char if x == f then 水 else f | 17.009 / 16.977 | 14.421 / 14.347 |
| f32 x * f + f | 12.390 / 12.395 | 11.109 / 11.103 |
| f64 x * f + f | 12.394 / 12.396 | 6.831 / 6.847 |

The conversion chain remains relatively expensive. This measures the
combination including branch layout and slot access, not individual Rust
arithmetic costs. Wide bool spread precludes a precise comparison.

#### IE12 remove redundant stack state

The old fast path rechecks a cached budget, four cached capacities and
four current capacities (0x100604964–49f8, 38 instructions). Guard growth
must refresh the cache too. For a recursive call, all five allocations
already exist. [Rust 1.100 Vec guarantees](https://doc.rust-lang.org/1.100.0/std/vec/struct.Vec.html#guarantees)
and [capacity constraints](https://doc.rust-lang.org/1.100.0/std/vec/struct.Vec.html#method.from_raw_parts)
bound each individual byte count. Use the actual capacities. Check all
additions, depth, u32 ends and current byte limit. Keep checked products
for prospective allocations. No more invalidation on growth, including
independent growth in a bank. Keep the separate thread-local pool.

Same dev protocol. First ABCDEFFEDCBA. Calling stack_bytes on every
admission costs 12.19% overall and 41.75% Permute. The call remains
at 0x100604a30 with Result cleanup. Inlining with checked products and
Option +1.05% (two umulh remain), widened arithmetic +2.38%. Retaining
a cache with exact comparisons and an ordinary fallback for large
capacities +7.48%, also packing the destination +7.24%. The latter
two change dispatch placement. Second ABCDEFFEDCBA, count existing
storage using checked sums only +0.64%, exploiting isize bounds to sum
pairs +0.16%, combining the requested u32 tests −0.07%, counting directly
on 64-bit after bounding every capacity by u32 +0.22%, combining request
tests and packing the destination +7.77%. Reject packed destinations.

**Combination.** With shared limits and capacity checks, dev ABCDEEDCBA
(also repeat the uncached combined-bit probe at −0.04%). Limits first
+7.04%, capacity first +0.25%, limits first with combined u32 tests
−0.24%. The first branch moves to 0x100603e80 in the first and stays
at 3efc for the last two. The capacity-first form emits the bitwise OR
test at 0x1006049b4–49c0 from three ordinary comparisons. Use those
readable checks. Dev ABBA +0.65%, full ABBA +2.47% on Queens, Permute,
Towers and Havlak. Permute 718.85/719.10 vs 761.59/729.85 ms. Repeat
BCAACB including combined tests. +1.10% and +0.38% respectively, with
Havlak still +2.57% and +1.46%. Do not claim a cache removal speedup.

**Prepare frame extents.** At 0x100604944–4950 and 4964–4970 a direct
call still loads two counts per bank, adds them and adds each base.
The verified [local counts](../crates/kagari-bytecode/src/catalog/graph.rs)
and outgoing u16 counts belong to a specific body. Preserve both local
boundaries. Replace the outgoing counts with the two physical ends
relative to base, including the full staging area. This removes the
sum at entry, admission, restore and resume. Keep the checked base
addition where restoring a frame. Parking still saves locals alone.
No target caching across publication.

Dev ABCDEEDCBA against the same field control, scratch alone +0.42%,
with paired usize ends −0.74%, named usize ends −0.90%, paired u32
ends −0.43%. Prefer one usize pair
shared with the entry, scheduler and pool APIs. No extra per-body data.

[Integrated check](performance-baseline.md#ie12-stack-ownership-on-m1-max)
supports the simpler owner. 29 Runtime tests with cancellation passed,
including guard growth before push, capacity gained independently,
reservation failure, native reentry and traps, restored leases, wider
suspended callers, JIT roots and tail reuse. Local structure, formatting,
workspace all-target Clippy, documentation links and diff passed. No carried
build failures. Full workspace and feature matrices stay in CI. Revisit
the shared ARM64 ABI on the selected record shape, the remaining closure
proof cache and the representation of counted back edges.

#### IE12 exposure after linking bank extents

Use the [stack checkpoint](performance-baseline.md#ie12-stack-ownership-on-m1-max)
as control with the same products and grouped dev protocol. Count separately
on full inputs. The counters below use the previous field worker. The
stack changes alter neither the instruction sequences nor target selection.

- Active generated checks vs signature comparisons were 6,579,000 vs
  600 on Richards, 1,992,233 vs 264,207 on DeltaBlue, 1,506,566 vs
  823,935 on Havlak and 280,559 vs 943 on CD. No named entries or
  retained-image misses here. Compare these and Permute, ABCDDCBA.
  Recheck every signature with the cache slot still present, remove
  the slot too or keep two successes per weak entry. Active closure
  entry shrinks 1,360 → 1,288 B on removal but Richards costs 9.29% /
  9.77% and DeltaBlue 2.80% / 2.92%. A second slot changes Richards
  +0.42%, Havlak +0.40% and the Permute control −1.55%. Keep the
  existing single proof. Its validity ends at a change of image,
  receiver slot in the verified body, or weak entry retirement.
- Whole-suite totals of 60,162 interface calls on DeltaBlue and
  3,707,004 switches (3,707,000 at Storage body 240 word 23) give
  little exposure for a general dispatch table redesign. Five executed
  MakeArrayScalar sites count once each. 63,602 ArrayRepeatScalar
  operations check one value each. Neither scans the 62,585,377
  elements written by ArraySetScalar. At 0x100605870–78 and 58b8–c4
  the store checks bool or canonical signed i32 bits and directly
  executes the width-specific store on success. There is no second
  width dispatch to remove here. Keep checked Buffer and ingress.

**Loop selection.** Earlier linked step probes made every add pay or
expanded primary dispatch. Instead reuse the existing ForLoopI32 arm in
an isolated simulation. Recognize an in-place checked i32 add with a
narrow register or immediate step, followed by a strict reversed less-than
exit to the next word after a JumpBack. Use high C bits to select this
form, carry the limit and back target in B and payload, skip two on
exit. Preserve commit before transfer. This models the operation only,
without observer, cancellation-origin and native projection support.
No wire change. Dev ABCCBA, sharing the ordinary counter handler −1.58%
overall, isolating this form inside the same primary key −2.10%. Sieve
−26.91% and −27.78%, Towers +3.16% and +1.23%. The dispatch branch
remains at 3ebc. Full counts on the actual three instructions are
48,204,000 adds, as many compares and 47,100,000 taken back edges.
Only Sieve matched. Across 14 cases just 9,912,763 existing ForLoopI32
operations ran. Limiting the added logic to this arm explains the
different cost exposure vs the [previous add probes](#ie12-control-transfers-and-single-byte-selection).
Do not ship an ambiguous operation at the first record. Investigate a
general counted tail only with explicit step, edge and origin semantics.

#### IE12 ARM64 branch dependency

Use the [private segment ABI](#ie10-windows-segments-and-shared-abi-on-linked-workloads)
with the field and stack controls. Use the actual 12-byte records directly,
including the existing scalar constants (16 B tagged entries on this host).
Pin record offsets and check the mapping from Dispatch to its one-byte key
in the diagnostic build. Support direct arithmetic including the four f64
keys, signed i32 add/sub and comparison, two secondary comparisons and
immediate u64 addition, branches, moves, constants, tag tests, ordinary
fields and bool, i32 and reference arrays. Rust handles unsupported
operations, failed checks and every transfer out of this loan. Do not
enter with Host, observation or cancellation. No extra copy of each body.
The pointer table occupies 2,048 B. This is an experimental interpreter
of the unchanged KBC. It cannot implement an arbitrary deployment.

On the field control ABCDEEDCBA, no reference stores +7.43%, checking
ordinary reference field and array writes in the segment +4.91%, also
fetching the next key at offset 23 before the handler +5.06%, common
fetch instead +7.60%. NBody saves 18.58% with writes but Mandelbrot
costs 40.84%. Its hot iteration has three data-dependent conditional
PC selections. For each one, csel uses the result of a load through
the scalar bank to choose a pointer. The next key, handler pointer
and indirect jump all depend on this choice.

**Matched layout.** Repeat against the stack checkpoint, ABCDEEDCBA.
Keep the same Rust loop (15,916 B, br at 0x100603e44). Use csel, add one
nop after each csel, replace the pair with b.cond and an optional mov,
or branch to the ordinary jump handler only when taken. In the middle
two builds the assembly spans the same 2,012 B at 0x1006f0180 and the
Rust dispatch disassemblies agree. First two +6.09% / +5.74%, last
two **−13.02% / −13.14%**. In the equal-size comparison Mandelbrot
25.583 → 13.099 ms and Sieve 32.143 → 16.131. A predicted path can
begin the following fetch without waiting for the compared value. This
is consistent with breaking the dependency. No measured prediction rate.
The production Rust code already takes b.ne at 0x100603ee0 and 4330
to a shared jump at 43b4. This finding corrects the assembly model.
It does not describe a csel regression in production.

Second screen ABCDEFFEDCBA. Replicated fetch with branch −13.39%,
shared fetch −8.64%, early fetch −13.19%. Without reference writes
−11.03% and −6.59% for replicated and shared. Moving reference stores
to Rust alone changes Towers from −18.80% to +1.25%, NBody from
−25.95% to −26.01%. Segment length between transitions matters.
Even in the best of these aggregate screens Json +1.25%, CD +1.26%,
Havlak +5.03%. The handoff at 0x100603e48–3ea8 builds a pointer from
the ordinal, calls, recovers an ordinal by subtract, shift and multiply,
then rebuilds the suffix. Test direct pointer transfer and the Rust
equivalent before deciding ownership.

**Portable controls.** Extract a temporary Rust run of the same ordinary
operations. Use the checked heap helpers and register slices. Include the
ordinary i32 multiply and remainder, i64 add, subtract and comparison,
string constant and tag loads. Exclude both reference stores. Return
before a failing check or unsupported word. Reuse the same dev protocol.
First ABCDEFFEDCBA. Checked +5.68%, skip calls, returns and selected
effects before entering +7.86%, also use verifier-proved indexing for
ordinary register lanes and cursor +6.63%, add the entire numeric
evaluator +8.87%, inline the smaller projection +13.73%. The third
saves 19.28% Sieve but costs Permute 31.30%. It passes Registers by
address at sp+240, then reloads through sp+256/264 on return. The
2,468 B segment saves three register pairs and reserves 80 B. It
generates two csel on ordinary PC progression at 0x1006075dc–5e0.
Even unchecked split leaves the length involved.

Repeat ABCDEFFEDCBA, advancing a current pointer inside the leased
slice. +6.95%, with checked target +7.06%, directly matching key
bytes +7.32%, both +8.41%, key bytes with safe register indexing
+6.29%. At 0x1006075a4 the direct-key case increments by 12 without
csel, yet still saves the three pairs and splits f64 off before the
opcode table. Mandelbrot −23.16% but Queens +16.86%. No raw Rust
cursor or parallel run loop retained.

Dev ABCDEFGHHGFEDCBA. ARM control with replicated fetch −13.60%.
Rust passing slices as separate arguments +5.03%, also skipping
certain entries and using verified indices +9.50%, skipping those
entries with the flat pointer loop +6.17%. At 0x100603f48–3f64
seven moves set up the call in the middle case. In ARM supply the
current pointer directly (−14.88%), also form the remaining slice from
the original end and returned pointer (−16.83%), also omit entry
classification (−17.57%). All three return the address of the first
word still to execute. Unsupported keys already select a return.
The last removes a separate switch from Rust and changes the body
of the Rust loop to 15,580 B. No precomputed per-body data.

**Retention gate for an architecture-specific segment.** A shared
instruction-set projection now warrants a production-shaped comparison.
Require a bounded implementation and one authority for each transition.
Use [AAPCS64 2025Q1](https://github.com/ARM-software/abi-aa/blob/2025Q1/aapcs64/aapcs64.rst#L670-L693)
and [Rust naked function rules](https://doc.rust-lang.org/reference/attributes/codegen.html#the-naked-attribute).
The no-call subset needs no stack or saved registers. Leave x18, callee
saves and return address alone. Compare native pointer, relative and
branch tables. Require link and shape facts checked against their Rust
owners, no second code image or opcode stream, no per-program generation,
no activation or root ownership inside a handler. An unsuccessful step
must return the original record before any write. Require direct tests
against the ordinary step semantics, including rejection and the resulting
cursor. Prefer a small architecture module over per-script selection
or a separate build tool. A generic fallback remains necessary on
other targets and for every observer. Reject if the maintained subset
does not justify the additional proof and verification burden.

**Full-size decision evidence.** Stack checkpoint vs the last prototype.
[IE06 environment](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14),
same products as the [stack comparison](performance-baseline.md#ie12-stack-ownership-on-m1-max).
Experimental Release 25,607,056 B, SHA-256
`1df35c20dac8a0bc99ded0492bf78864de2347f204e44e01eaa076631a3242fc`.
Full ABBA, two warmups and three samples per fresh process, medians
in ms, **−17.70%** across 14. Separate instrumented worker increments
a counter before each table fetch. Subtract the final uncommitted lookup.
The remaining steps plus one Rust instruction per return exactly match
the dynamic instruction count of each ungrouped workload. Count even
empty visits when computing means and the fraction of runs with at most
two committed instructions. Sieve's 100.0% is rounded (27,003 Rust
operations out of 263,004,009). This is neither a Lua score nor the
result for a maintained implementation.

| Input | Rust | Segment | Elapsed | Steps inside | Steps/run | ≤2 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 628.60 / 628.54 | 315.35 / 316.22 | −49.76% | 100.0% | 9738.81 | 77.8% |
| Mandelbrot | 255.35 / 257.45 | 188.36 / 187.92 | −26.62% | 99.4% | 171.02 | 33.3% |
| NBody | 520.19 / 525.80 | 384.12 / 383.15 | −26.65% | 95.1% | 19.62 | 2.6% |
| Queens | 610.74 / 611.34 | 503.84 / 514.67 | −16.66% | 80.7% | 4.17 | 30.0% |
| Permute | 706.69 / 719.09 | 613.04 / 604.70 | −14.59% | 81.4% | 4.36 | 23.1% |
| List | 858.80 / 857.59 | 678.59 / 679.51 | −20.87% | 95.1% | 19.38 | 25.7% |
| Towers | 1330.92 / 1322.70 | 1012.38 / 1028.14 | −23.10% | 80.7% | 4.18 | 36.4% |
| Bounce | 744.83 / 745.84 | 596.62 / 598.14 | −19.85% | 89.8% | 8.76 | 25.4% |
| Storage | 1151.45 / 1159.49 | 1068.93 / 1082.32 | −6.91% | 75.0% | 3.00 | 54.1% |
| Json | 778.39 / 771.56 | 749.39 / 743.25 | −3.70% | 63.4% | 1.73 | 80.2% |
| Richards | 2176.60 / 2192.07 | 1907.39 / 1908.80 | −12.65% | 79.8% | 3.94 | 49.6% |
| DeltaBlue | 487.65 / 485.81 | 463.13 / 464.73 | −4.68% | 74.5% | 2.92 | 61.1% |
| CD | 1438.20 / 1437.78 | 1355.61 / 1354.11 | −5.78% | 75.5% | 3.09 | 55.4% |
| Havlak | 1918.88 / 1913.23 | 1905.79 / 1893.49 | −0.86% | 68.1% | 2.14 | 60.8% |

#### IE12 bounded segment decision

Against the same [stack control](performance-baseline.md#ie12-stack-ownership-on-m1-max)
and KBC. First compare table layouts in a single private naked function,
dev ABCDEFFEDCBA. Earlier prototype −17.52%, relative i32 −17.61%,
relative i16 −17.63%, jumping via a branch table −14.35% and absolute
pointers −17.67%. The last needs 2,048 B of pointers, the first relative
form uses 1,024 B in the same function and no address relocations.
Take i32. Avoid a manual span bound for i16.

Next ABCDEFGGFEDCBA. Relative −17.88%. Returning to Rust for constants
−16.25%, for three direct numeric keys −16.92%, for array operations
−13.70%, for fields and tags −3.89%, for backward jumps −16.92%.
Without fields List is 15.77% slower than the portable control, without
arrays Permute 12.89% slower. Keep both. Drop the secondary numeric
keys from this segment. The one percentage point does not justify a
second list of numeric descriptors. Hand backward edges to Rust when
polling is enabled. Keep the existing typed selector, no per-instruction
dynamic test of whether to use the segment.

**Decision.** Retain one [bounded projection](architecture/runtime/scalar-execution.md#arm64-instruction-segments-on-macos)
on macOS AArch64. The revisions to the earlier rejection are the measured
gain across arithmetic, heap and call workloads, direct consumption of the
same immutable execution image, and exclusion of calls, GC and effects
from the private ABI. There is real maintenance cost. The portable arms
remain authoritative. Changes to arithmetic, write barriers, field layout,
tag representation or polling must update or withdraw the corresponding
entry. The [mapping](../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
binds actual dispatch keys to handlers once. Every other key returns.
Field offsets are asserted in the storage and record owners. ARM has no
own execution context, target selection, trap code or allocation logic.
No new runtime configuration or optional backend. Other platforms stay
on the Rust path. Do not infer equivalent gains there.

26 focused Runtime cases with default features and 18 with cancellation
passed. They include original word observation, wide calls and branches,
checked math, float rounding, mixed objects and wrong variants, array
bounds, Host storage rejection, GC, reentry, reload, suspension and
failure cleanup. A direct projection test stops before overflow on a
wide destination, first returning the back edge in the cancellation
build. After consolidating the key declarations, 11 Release cases and
two cancellation cases passed. The segment and Rust dispatch bytes
match the previous worker exactly. Structure, formatting, workspace
all-target Clippy, links and diff passed. No carried build failure.
Platform and full workspace matrices remain CI work.

The [production comparison](performance-baseline.md#ie12-arm64-segments-on-m1-max)
confirms large gains on long segments. Before IE13, recheck the cost of
combining short transfers now that a staged argument costs nine instructions.

#### IE12 short transfers after segmentation

[Segment checkpoint](performance-baseline.md#ie12-arm64-segments-on-m1-max)
`634fc4247`. Same KBC. Dev all 14, one grouped process per variant
in each direction, one warmup and three calibrated samples. Separate
counters and machine code inspection. Changes are elapsed geometric means.

**Encode inputs at the call.** In an isolated projection replace the first
move before a direct non-tail call with the call and pack up to two u8
local sources per bank in A and B. Require consecutive canonical staging
destinations, preserve C and the current target, use two counts in bits
26–29, publish the original call PC. This tests a future call shape,
without a complete mapping for stepping, native projections or validation.
ABCDEEDCBA, loop −1.56%, unrolled −1.41%, unrolled assuming source and
destination bounds −1.46%, out of line −0.69%. At 0x100604238–44 two
ubfx, adds and b.eq classify every direct call. At 4268–4284 the first
reference copy still has two bounds checks. Rust grows 15,428 → 16,120 /
16,060 / 15,828 / 15,836 B. Even the first three retain the original
stores. Permute −7.22 to −7.78%, Queens −4.90 to −5.94%, but Storage
+0.97 to +2.14%, Bounce +1.30 to +1.39%. Decline a new calling contract.

**Keep individual records.** ABCDEFGGFEDCBA. Branch directly from a
MoveToOut handler to another based on the next byte. Separate handlers
per bank without chaining +0.18%, same bank only −0.39%, either bank
−0.36%, returning directly on CallDirect +0.26%, both −0.33%. The last
saves only 1.59% Permute. Predicting the next word in software adds a pair
of instructions per key. Separately checking a variant test's next word
for JumpIfFalse and its receiver after committing the bool saves 0.16%
overall and 0.18% on List. Reject all six.

**Dependency controls.** ABCDEFGHHGFEDCBA. Same Rust loop start and
size. A single shared fetch shortens the segment including table from
2,916 to 2,568 B but costs 13.01% overall and 51.35% Sieve. Preserve the
distinct branch sites. Loading the next key using offset 23 before adding
12 to the cursor +0.12% (identical Rust loop bytes). Loading A and B
together for three-register operations then splitting +0.57%, aligning
handlers to 32 B +0.27% at 3,360 B. Detecting a JumpBack after an untaken
compare +0.27% overall and +0.32% Sieve. Reject. The earlier secondary
numeric subset alone −1.12% (3,100 B), together with the variant pair
−1.29% (3,132 B). Investigate which operations break up whole runs.

#### IE12 consume branch polarity

In Richards body 243 the first four executed word PCs on one path are
0, 2, 4, 5. Read a bool field, negate it into the same slot, branch
on true, read another field. A single boolean branch on false suffices.
The old [selector](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/branches.rs)
already separates polarity from the comparison for i32. For any other
producer it gave up and emitted NumericUnary. This leaves the ARM run,
evaluates a secondary operation, stores the result and enters again.

Compare two ways of deleting this work. First, use the same scope, type
and single-use tests as the compare selector, keep the producer, extend
its operand's live interval through the branch and flip the condition of
the jump already chosen for the layout. Second, change the MIR CFG before
threading by swapping both successors and both lists of edge arguments
after a same-scope boolean negation. Let the existing dead sweep decide
whether to discard the result.

Use the same [executable](performance-baseline.md#ie12-arm64-segments-on-m1-max)
on all three sets of products. Dev ABCCBA −0.85% and −0.91% across 14.
One full invocation per input in the separate ungrouped counter. Both
remove 23,442,894 unary executions, including 14,754,300 Richards and
3,821,900 Json. Emission removes 726 static words and 363 records
summed over the 14 products including dependencies, with no further
dynamic change beyond branch direction. MIR also changes physical
ordering. In Json body 251 it drops the round trip through scalar 3
and ref 3 before the back edge (words 68–71, 1,288,600 times).
In Havlak it adds 190,845 jumps. Loop selection uses the original true
edge for continuation. Keep polarity in emission. It adds no new opcode
or runtime path. Preserve argument lists, copies and polling points.
The extended comparison test checks a negated floating less-than on
ordered and unordered inputs and the absence of an explicit unary.

Full BCAACB, two warmups and three samples per fresh process, medians
in ms. Product identities by the [IE06 digest method](performance-baseline.md#ie06-arm64-interpreter-baseline-2026-12-14)
in column order
`815ae6f18cde26d3d3c3c91661ae21d6a88b30aa8add4e490758146cfdcb0a71`,
`28c2fac6e2847494333498d5cf93c3faa85cdc958d6e158736e2071e17a679fa`,
`feac263a3ed80245c723e4aecc7eb1217861b961a052190214e1b5fad13bc98a`.

| Input | Unchanged | Emission | Swap MIR edges |
| --- | ---: | ---: | ---: |
| Richards | 1878.10 / 1853.96 | 1782.00 / 1783.92 | 1777.65 / 1769.83 |
| Json | 757.49 / 760.94 | 738.43 / 735.85 | 730.69 / 723.73 |
| Storage | 1107.12 / 1110.93 | 1097.30 / 1100.38 | 1098.98 / 1102.41 |
| Mandelbrot | 191.67 / 186.59 | 186.80 / 186.43 | 186.78 / 186.53 |

Emission saves 4.45% Richards and 2.91% Json. The Mandelbrot control
moves by 1.33% without a dynamic change. Do not count that as a win.

Integrated worker 25,590,384 B, warm incremental Release 11.36 s,
SHA-256 `f4a4de447f35c3378ad4ea877f9fc6ee259ceab91f113f8565197c3afcf0578d`.
All 14 full KBCs byte-identical to the emission probe. Six compiler
tests covering typed comparisons, liveness, back edges and origins and
three cancellation-enabled Runtime comparisons passed. Structure,
formatting, workspace all-target Clippy, links and diff passed. No carried
build errors. Leave exhaustive feature and platform combinations to CI.
Check remaining Native reads and secondary operations against this worker.

#### IE12 residual exits and selected callers

[Polarity control](#ie12-consume-branch-polarity), identical inputs,
same grouped dev setup. Separate instrumented Release build also counts
each segment fetch including the final failed lookup. Subtract one per
visit. For each of 14 full inputs that count plus the number of Rust steps
equals the previous ungrouped count. Number of visits equals the number
of Rust steps including returns. Count the original operations at link
by body and word. Read only the Rust exits to measure remaining work.

**Native reads.** The three scalar invokers are string length, array length
and scalar array index. Replace the function pointer with one enum of these
three operations, or leave it and retire just outgoing references on a
read-only scalar call, or reuse the selected caller for frame coordinates.
ABCDEFFEDCBA in that order followed by enum plus retirement and all three.
Elapsed GM −0.18%, +0.28%, −0.90%, −0.96%, −0.98%. NBody −1.20%,
−3.46%, −2.94%, −3.92% and −6.28%. Even Sieve with no Native traffic
changes −1.71% to −3.25% (first control pair 16.82 / 15.60 ms).
Discard the extra selection and separate cleanup rules.

On a current frame, call_native reloads the body at 0x10060c3e8,
checks the image at c3f0–f8 and follows two more pointers at c4a0–b4
before scaling the body number by 376 at c428–30. Both the interpreter
and the JIT effect projection already hold that exact body. Lending it
directly preserves both the caller's **selected layout** and the
**current adapter**, looked up independently. The function shrinks
440 → 312 B. In the probe c408 and c41c use two paired loads from a
single borrowed pointer. Check also borrowing the record itself.

**Numerics.** Across full workloads the Rust exits include 25,010,357
u64 less-than operations, 23,068,244 u64 additions (including register
forms), 23,113,842 i32 to u64 conversions, 1,865,447 u32 to u64, and
13,046,462 / 8,002,451 / 7,498,949 / 6,389,798 f64 greater, equal,
less and less-or-equal tests. Index operations split up ordinary field
and arithmetic sequences. NBody has 22,750,134 exits. Of those 6,750,027
are unsigned comparisons and 6,250,025 are immediate unsigned additions.
By contrast 8,195,047 f64 greater-than comparisons interrupt Mandelbrot,
but little time is saved on that workload by removing them alone.

Dev ABCDEFGHHGFEDCBA against the same control. Test direct secondary
handling, including fallbacks on unsupported operations. Rust loop
and ARM segment sizes in bytes, including table. The widening primary
experiment recognizes a conversion whose target canonical bits are
identical for the entire admitted source domain. The secondary one
selects just the two counted conversion pairs. This changes neither
the typed slot identities nor the number of instructions.

| Change | Rust | ARM | GM | NBody | CD | Havlak |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| u64 less and immediate add | 15428 | 3040 | −1.00% | −4.25% | +0.63% | −1.76% |
| f64 greater alone | 15428 | 2980 | +0.36% | +0.41% | −0.57% | +1.51% |
| u64 and four f64 tests | 15500 | 3280 | −1.61% | −4.83% | −8.61% | −1.78% |
| u64 and secondary conversions | 15476 | 3056 | −1.60% | −5.31% | +0.20% | −4.51% |
| Primary conversions | 15528 | 2916 | −0.62% | −0.27% | −0.90% | −3.71% |
| Primary conversions plus u64 | 15528 | 3040 | −1.37% | −5.49% | +1.18% | −4.40% |
| Primary conversions plus u64 and f64 | 15584 | 3280 | −2.19% | −5.31% | −8.96% | −4.91% |

**Combine with the Native caller loan.** ABCDEFGGFEDCBA. Borrow caller
−1.19%, borrow caller and instruction −1.32%, add five Rust direct keys
for three more floating tests and both conversions −1.45%, also handle
the selected comparisons and unsigned addition in ARM −3.15%, also
the two conversions −3.57%, instead use primary widening with ARM
comparisons and unsigned addition −3.28%. NBody −3.94 / −3.86 / −3.48 /
−9.78 / −10.15 / −9.20%. CD −0.06 / +0.13 / −2.72 / −8.71 / −8.73 /
−8.77%. Favor secondary selection. It keeps a single meaning for
the four primary keys and does not add an operation to observer recovery.
A production trial must get the numeric discriminants from the existing
linker list, preserve source-domain validation on casts, reject unordered
comparisons correctly and return the overflowing u64 operation before
its write. Use the same selected body for Native calls in both projections.

**Decision.** Revisit the earlier decision to omit three secondary keys.
The stronger set now removes repeated handoffs on both index and floating
workloads. Generate discriminants from the one Rust list. No new opcode
or prepared field. Against the Native loan control, dev ABCDEFGHHGFEDCBA
including the independent string controls below. Trust already admitted
cast operands −2.03%, check both domains −2.19%. Keep the checks. NBody
−6.24%, Json −4.73%, CD −8.35%, Havlak −3.45%, Sieve +1.58%. The latter
has no exposure to the selected keys. No claim at that scale.

Release SHA-256 `dd6d7b61db2733826a02bf8eadb3cfcfb9ca1a7a8c74a22ffaf01e0e2a99c3d0`,
25,590,368 B (incremental 9.25 s). The integrated worker is byte-identical
to the checked probe. Same 14 products. Rust 15,512 B, segment 3,356 B.
Read the ADR at 0x1006e8f00 for the table at 981c. The next symbol
includes a further 60 B gap. All 256 offsets target aligned code, 215
select the return at 8f18. At 8f5c / 8f70 check sign or zero extension.
At 923c / 9270 / 92a4 / 92d8 FCMP pairs with LS / MI / EQ / GT.
All produce false on unordered inputs. At 930c–10 compare the full
unsigned lanes. The 15-instruction immediate addition at 932c–64
uses adds and b.hs before the write. The extended numeric fixture
checks conversion of −2 and −1 followed by adding one, including the
original failing source span and clean stack in the overflow case.

**Local acceptance.** The default Runtime selection first passed 18 and
failed `installed_native_host_loans_admit_before_callback_and_release_without_rollback`.
Reproduce with `cargo test -p kagari-runtime --lib -- installed_native_host_loans`.
The test expected an automatic cancellation fault even with execution
cancellation off. As in the [Native ingress case](../crates/kagari-runtime/src/vm/tests/native.rs)
and [execution policy](spec/execution.md#opt-in-execution-cancellation),
assert the exact provider failure when off and Cancelled when on. Verify
the token in both cases, retain the mutation and verify the released
loans. No runtime policy change. The failed case passed after correction
and all seven cancellation-enabled cases passed. Other cases sampled
active and retained reentry, caller cleanup, Host access, snapshots,
GC, suspended execution, stepping and traps. Structure, format, fixture
format, workspace all-target Clippy, links and diff passed. CI matrices
remain outstanding.

#### IE12 string comparison and last combined controls

Json still compares strings 10,736,400 times per full invocation.
Selecting an immutable slice does not intern the corresponding literal.
On different pointers with equal lengths, the old string arm still calls
compare_utf8 at 0x10060987c, even for two single-byte values. Both
inputs have already been validated. A single byte cannot reach the
second chunk or an intervening cancellation check.

First compare against just the borrowed Native caller and record,
same dev screen as [the secondary probes](#ie12-residual-exits-and-selected-callers).
After the two numeric alternatives, enter directly from ordinary
dispatch and reborrow (+0.70% overall, −7.35% Json, +20.20% Bounce),
use borrowed registers instead (−1.97%, −9.21% Json), test a one-byte
pair inside the existing effect (+0.02%, −6.47% Json), compare up to
one whole chunk directly (−0.00%, −2.49% Json) or combine the register
loan and one-byte check (−0.66%, −13.34% Json).

Repeat with the retained numeric keys and domain checks. ABCDEEDCBA.
Borrow registers for both interpreter and projected effects +0.39%
overall, test one byte after existing pointer and length checks −0.98%,
combine +0.03%, force the combined comparison out of line +0.09%.
The combinations save 11.71% / 7.93% Json but cost 5.37% / 4.72%
Richards, 3.49% / 3.53% CD and 3.10% / 2.36% Towers. Both grow the
Rust loop from 15,512 to 15,600 B. Keep only the small check inside
string equality. Dev Json −8.14%. The two byte loads and equality
at 0x100609868–74 follow the size check at 9860, the common comparison
call remains at ab50. The effect function grows 7,652 → 7,744 B.
Exercise literal vs static zero byte, unequal bytes and empty input,
including the previous invalid-operand checks.

Full BCAACB on the [polarity products](#ie12-consume-branch-polarity).
Two warmups, three samples, medians in ms in fresh processes. Control
`1e89556cc`, selected callers and numeric keys `7a5a487a9`, also one-byte
equality (25,590,368 B, SHA-256
`1c0040feb8cf2c0d2bd3a85a9a443a695a07149b67b177aac694bd61af4db67d`).
The first change saves 7.13% across **these six**, both together 8.49%.
The second change alone saves 8.65% on Json. On CD and Richards the
last two medians differ by less than 0.2%.

| Input | Polarity | Caller and numeric | Also one-byte equality |
| --- | ---: | ---: | ---: |
| NBody | 408.85 / 407.60 | 373.25 / 372.56 | 373.46 / 371.66 |
| Bounce | 687.07 / 671.89 | 602.12 / 599.93 | 599.86 / 602.82 |
| Json | 751.22 / 750.69 | 695.03 / 697.60 | 642.80 / 629.36 |
| Richards | 1771.83 / 1776.31 | 1760.73 / 1757.99 | 1759.86 / 1764.49 |
| CD | 1353.06 / 1363.20 | 1230.11 / 1235.03 | 1233.15 / 1233.85 |
| Havlak | 1895.94 / 1894.09 | 1804.19 / 1802.87 | 1810.57 / 1796.46 |

The integrated worker matches the last column byte for byte (warm Release
9.17 s). All 14 full products match the polarity compiler. Five focused
tests with cancellation passed, covering string inputs, UTF-8 polling,
quota admission, rooted Option construction, precise slice failure and
numeric carriers. Local structure, formatting, workspace all-target Clippy,
links and diff passed. No carried error. Freeze this version for IE13.

#### IE13 integration and first freeze

The SDK run (`cargo test -p kagari --features jit,aot-build,stdlib,cancellation --test compact_jit scalar_cfg_reaches_switch`)
caught an IE07 regression. The original compiler emits JumpIfEqI32 at
word 1 and ForLoopNeI32 at 5 for [until_equal](../crates/kagari/tests/fixtures/embedding/jit/scalar-cfg.kgr).
At `e57c716ef` the same test saw EqI32, NumericUnary, JumpIfFalse and
the loop at 7. With `KAGARI_DEV_MIR=until_equal` the entry block ends
in Eq, Not, the hoisted loads of 1 and 2 and Branch. Selection happens
before immediate folding removes those loads. The adjustment for a final
binary guard had overlooked the negation.

Move the condition's adjacent unary producers and final binary across
only the appended literals, consumers first. This works even with one
literal and two guard operations. Move spans and scopes with them and
preserve the first instruction. No new matcher or branch semantics.
Strengthen the existing LICM guard test to check both original spans.
The unmodified JIT case passes again, including actual execution,
sentinel skip and the overflow PC. All five LICM cases passed and the
strengthened case passed separately. Both old and new full AWFY products
after this correction have digest `28c2fac6e2847494333498d5cf93c3faa85cdc958d6e158736e2071e17a679fa`.
The worker moved. Freeze the rebuilt executable for the final comparison.

Two directly affected compiler branch and induction tests, structure,
formatting, workspace all-target Clippy, documentation links and diff
passed. No carried JIT failure. The same SDK selection had also passed
seven other JIT cases, two composition cases and the AOT manifest check.
See the final integration record below for the other target selections.

#### IE13 short numeric loops

The first [IE13 comparison](performance-baseline.md#ie13-first-m1-max-comparison)
at `d5cf19a00` clears parity. Independent [numeric loops](performance-baseline.md#independent-numeric-controls)
show regressions as large as 57% for i32 shift and xor. In particular
an i64 addition and ForLoopI32 both return immediately. Each step
pays to enter the leaf, fetch a key, return and recover the suffix before
doing any useful work. Reopen only this transition. Preserve existing
numeric validation, trap and polling behavior.

**Causal check.** Gate segment use once on entry to drive_until_boundary
in a temporary executable. Same binary with and without the segment.
As in the [250,000 iteration method](#ie10-typed-execution-selection),
one warmup, three calibrated 50 ms samples with fresh processes forward
then reverse. Medians in ns per iteration. First two columns use the
same binary (Rust loop 15,436 B). Remaining columns are interventions on
the initial IE13 worker. They include layout effects.

| Recurrence | Enabled | Disabled | ARM counted step | Stay in Rust one step | Partial filter | Full filter |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| i64 add | 5.781 | 4.551 | 3.704 | 4.438 | 5.725 | 6.007 |
| u32 add | 7.726 | 5.692 | 4.857 | 5.578 | 6.968 | 7.271 |
| u64 add | 7.588 | 5.449 | 4.463 | 5.375 | 6.706 | 6.957 |
| i8 xor | 9.367 | 6.947 | 5.902 | 6.646 | 7.777 | 8.378 |
| u8 via u64 | 28.623 | 20.989 | 26.675 | 19.922 | 24.555 | 26.375 |
| shift and xor | 13.276 | 7.957 | 9.168 | 7.944 | 10.750 | 10.764 |
| char alternation | 12.288 | 16.473 | 8.942 | 16.160 | 12.913 | 13.430 |
| f64 multiply and add | 6.833 | 6.957 | 6.838 | 6.841 | 6.909 | 6.953 |

Compare (1) adding the existing checked i32 less-than counted step to
the segment only with execution cancellation off, (2) suppressing entry
for one operation after a Rust numeric evaluator, counted loop or i64 add,
(3) prechecking common unhandled opcodes, (4) also checking numeric keys
(partial filter), (5) checking membership in the whole primary set with
those secondary checks (full filter). Dev ABCDEFFEDCBA with the initial
IE13 worker first. All 14 grouped, one warmup, three calibrated samples,
same polarity KBCs. Elapsed changes −0.72%, 0.00%, −0.96%, −1.13%,
−0.88%. Rust loop 15,512 / 15,732 / 15,732 / 15,820 / 15,776 B vs
15,512. The filters add work before every entry. The one-step delay
loses the ARM path on char alternation. The counted step removes a
transfer without classifying anything else.

**Layout control.** Compare the counted step worker
`8c5230c1ff72aa904b21a23b92d82c05b7fb16122e47deda76563d0e0664c911`
with the same code but pointing entry 32 at the ordinary uncommitted
return (`37dee4f394eeba1267c975bb793e9876a659bdbaff12aeb8bc999efbb24fb0fc`).
Byte-identical Rust dispatcher and ARM instructions. Only two bytes
differ in the relative table. ABBA, same recurrence protocol.
Disabled → enabled process medians in ns per iteration.

| Loop | Disabled | Enabled |
| --- | ---: | ---: |
| i64 add | 6.251 / 6.201 | 3.612 / 3.656 |
| u32 add | 8.061 / 8.071 | 4.652 / 4.654 |
| u64 add | 8.120 / 8.082 | 4.357 / 4.394 |
| i8 xor | 9.618 / 9.612 | 5.786 / 5.971 |
| u8 via u64 | 28.538 / 29.391 | 26.047 / 26.042 |
| i32 shift and xor | 13.981 / 13.954 | 9.004 / 9.005 |
| char alternation | 12.794 / 12.778 | 8.780 / 8.748 |
| bool negation | 7.461 / 7.478 | 4.389 / 4.357 |
| f32 multiply and add | 12.453 / 12.399 | 11.030 / 11.025 |
| f64 multiply and add | 6.837 / 6.832 | 6.987 / 6.846 |
| i32 divide and add | 8.995 / 9.003 | 6.462 / 6.462 |

**Broader controls.** Extract [direct and byte_state](../benchmarks/suites/matched/source_forms.kgr)
unchanged with 5,000 iterations. Also use [arithmetic](../benchmarks/suites/matched/arithmetic.kgr)
and [branches](../benchmarks/suites/matched/branches.kgr) at 250,000. Wrap
each in a result check against a separate integer implementation of the
same recurrence. Use kg build once per source. ABCDEEDCBA two warmups,
five calibrated 50 ms samples. Process medians in µs.

| Loop | IE06 | First IE13 | Disabled | Enabled | Stay in Rust one step |
| --- | ---: | ---: | ---: | ---: | ---: |
| Direct | 70.39 / 68.42 | 73.69 / 71.52 | 71.52 / 71.54 | 53.27 / 53.10 | 54.99 / 53.40 |
| Byte state | 493.66 / 493.83 | 550.35 / 538.75 | 537.53 / 538.65 | 538.53 / 538.23 | 465.42 / 464.89 |
| Arithmetic | 2094.60 / 2138.10 | 1966.80 / 1938.64 | 1942.68 / 1938.53 | 1138.40 / 1070.37 | 1354.81 / 1354.45 |
| Branches | 6827.20 / 6830.49 | 6716.71 / 6713.99 | 6657.96 / 6662.01 | 5944.70 / 5951.50 | 6231.90 / 6291.78 |

Full BAAB before/after with unchanged KBC against `d5cf19a00`, two
warmups and three samples, fresh process medians in ms. NBody
366.15 / 366.05 → 367.65 / 365.28, Queens 525.74 / 522.89 → 513.63 /
514.60, Richards 1762.46 / 1757.77 → 1765.90 / 1755.22 and Havlak
1803.62 / 1811.16 → 1801.51 / 1808.06. Across all 14 full inputs
9,912,763 counted i32 updates, 8,691,000 in Queens. The small change
on AWFY alone would give little reason for adoption. Ordinary Script
numerical loops supply the independent evidence.

**One more comparison.** Dev ABCDEFFEDCBA followed by the same mixed
programs and selected scalar controls in the same process order. Times
are µs per invocation for the two Script functions and ns per iteration
for the three scalar recurrences.

| Change | Rust B | Dev elapsed | Direct | Byte state | u64 add | u8 via u64 | char |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First IE13 | 15512 | — | 71.47 | 537.90 | 8.236 | 28.543 | 12.815 |
| Counted i32 step | 15512 | +0.05% | 53.12 | 537.66 | 4.354 | 26.068 | 8.747 |
| One Rust step after taken counted edge | 15440 | −1.47% | 54.45 | 528.50 | 5.906 | 27.691 | 14.525 |
| Also after a Rust numeric evaluation | 15448 | −1.79% | 59.09 | 493.15 | 5.583 | 22.378 | 17.902 |
| Only after a Rust numeric evaluation | 15428 | −2.60% | 66.86 | 465.02 | 6.669 | 22.038 | 14.139 |
| Counted i32 step plus keep adjacent numeric evaluations in Rust | 15676 | −1.65% | 53.13 | 550.01 | 5.160 | 23.571 | 9.065 |

The strongest dev GM also improves Permute by 5.06%, although its
loop does not depend on a chain of Rust numeric evaluations. The loop
layout and register allocation change too. Keep the counted i32 step.
It addresses the common transition and has evidence under matched
placement in both mixed and isolated code. Adding 64 B to the leaf
avoids an extra decision on other entries. No dispatch policy flag or
copy of the key classifier. Byte state and u8 casts remain risks on
this machine. A delay after arbitrary arithmetic can help those cases
but loses on others. Avoid growing a second numeric evaluator.

The verifier requires distinct typed index and limit slots, a valid
back target and fallthrough. The signed step update checks overflow
before the store. The updated index controls the branch. With execution
cancellation enabled Rust owns the whole instruction, including the
write before a taken poll. A new direct projection case uses a negative
step at the lower limit. A VM-level overflow test with an instruction
observer cannot catch a leaf writing before it returns. Keep the original
cancellation and source-location checks at their existing owner.

The integrated worker is byte-identical to the counted step trial
(8.90 s warm incremental Release). At 0x1006e9568–90 the step loads
two lane numbers and the signed increment. The overflow branch at
957c precedes the store at 9584. A taken branch at 9590 goes straight
to the common target calculation and fetch. 42 handler keys, all 256
relative table entries checked. No changes to any of the 14 KBCs.
Eight focused Runtime tests passed with default features and the same
eight with cancellation enabled, including both projection boundaries,
fused and unfused loops, overflow state, polling, numeric escapes,
wide calls and transfers. Structure, formatting, workspace all-target
Clippy and diff checks passed. No carried failure. The final comparison
uses this implementation.

#### IE13 integration decision

Apply the [ARM64 results](performance-baseline.md#ie13-final-m1-max-comparison)
only to the measured workload and machine. The original worker also ran
against the final one in independent processes in mirrored order. This
includes compiler changes. In that BAAB comparison the VM took 41.79%
less time across the 14 full cases. The two final Lua rounds scored
1.0360× and 1.0324×. The independent u8 round trip still costs 26.53%
more than IE06. See the [independent review](runtime-architecture-review.md#14-interpreter-convergence-on-apple-arm64)
for remaining costs and the [walkthrough](architecture/runtime-reading-guide.md#5-walk-through-a-field-read-and-two-calls)
for the actual field, allocation and call model. The source-facing change
to the low-level Rust API is intentional. Read the original opcode through
`PreparedInstruction::opcode()`. The new dispatch field names the selected action.
No KBC or runtime ABI version change.

**Boundary checks.** Reuse the focused results at the implementation
checkpoints for unchanged behavior. These included verified and rejected
products, numeric faults, fields and array stores, enum and generic
layouts, object identity, GC under pressure, rooted returns, Host loans,
reentry, parked frames, cancellation, stepping, reload, stack limits and
cleanup. The final changes after the string checkpoint cover the guard
correction and the macOS counted step. Both have targeted retests.

- SDK with jit, aot-build, stdlib and cancellation. Eight selected
  compact JIT cases pass including the correction above. They sample
  integer and float behavior, control flow, reference calls, native
  snapshots, crossing tiers, retained closures and Host reentry. Two
  composition cases cover reload and source-free residuals. The AOT
  manifest test rejects altered callee metadata. No native Windows
  DLL execution here.
- SDK without default features. Missing generated mixed and Native
  async artifacts initially blocked the selection. Use the fixture
  emitters in [check_features.py](../scripts/check_features.py), then
  rerun the four affected cases. Source-free carriers and corrupt
  import rejection in artifact_features plus async string failure and
  independent waiter cancellation in async_execution all pass.
- `uv run python scripts/bench.py check awfy --engines jit --only sieve,nbody,json,richards`
  passed on the full-native route for all four. Correctness only.
- Local implementation gate passed. Structure checked 1,615 Rust files,
  zero violations, 21 documented exceptions. Cargo format, workspace
  all-target Clippy with warnings denied and diff checks passed. Full
  workspace tests, feature, platform and backend matrices belong to CI.
  No outstanding local integration failure.

**Stop decision.** Additional fetch variations, staging chains, call
packing, fused variant projections, broad edge tagging and redundant
caches either moved costs, regressed controls or required a larger
lifetime and verification contract for narrow gains. A private leaf is
justified here by the full comparisons with the portable implementation,
the matched branch control and the common immutable program. It introduces
no program-specific native code. Keep the operation set bounded. Reopen a
specific transfer only with evidence of removable work and a complete
account of observers, roots and error recovery. The subsequent
[Windows x64 run](performance-baseline.md#post-ie13-awfy-on-windows-x64-2026-12-14)
establishes a portable control, not an x64 segment comparison. Compiler
scaling and other platform evaluations remain open.
