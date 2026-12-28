# Native execution: design and acceptance

**Open.** The [roadmap](../implementation-roadmap.md#implementation-order) schedules
work. Finish the pre-20 review before counting integrated scale. The
[execution boundary](../architecture/native.md) describes the implementation;
[execution](../spec/execution.md), [JIT](../spec/jit.md), [AOT](../spec/aot.md) and
[backend](../spec/codegen-backend.md) specifications govern it. This plan owns
shared execution, the interpreter benefits and Cranelift acceptance, not
new LLVM delivery or a replacement collector.

* **Performance is below target.** The [Windows wrapping comparison](native-workloads.md#windows-awfy-and-the-redesign-decision)
  misses all three groups and five cases. The Mac 1.738× is checked,
  not a second wrapping score. Neither the [hand-CLIF](../performance/native-controls.md#na00-baseline-and-attribution)
  nor [reload](#hot-reload-acceptance) controls close the integrated gates.
* **Next evidence:** use the [workload protocol](native-workloads.md#research-protocol-for-the-next-machine)
  on W6. Compare complete implementations before adopting new recovery,
  object motion or promotion rules. These are not scheduled migrations.
* **Independent delivery:** [LLVM LA02](llvm-aot.md#implementation-and-evidence)
  still needs a real Windows deployment. [NA06](#na06-llvm-integration)
  protects the existing subset. [NA08](#async-native-lowering) is not J07.

## Compact JIT coverage before 04

At `a23b50dfb`, an untaken but reachable formatting arm could prevent an
entire loop from projecting. A literal or an extracted helper hid the gap.
The pre-04 audit classified 106 primary tags: 100 synchronous routes,
`Wide` and two capture descriptors, two rejected immediates and `Await`.
That inventory is not a promise for every operand, current tag count or
native path. Formatting and cold Future creation now use rooted Runtime
effects with original PCs and complete staged windows. Keep the skipped,
taken and unreachable cases, an extracted helper, both branch orders,
partially staged operands and stripped input. Check parkability and the
saved lease before Future publication; no entry into its resume body.

Distinguish a missing entry, projection rejection (including PC, carrier
and workspace limits), backend omission, failed compilation and a Runtime
bridge inside an admitted body. Test optional fallback and required
rejection at link and patch with rollback. Use [route diagnostics](../spec/jit.md)
and the [cliff controls](#na05-optimization-stability), not successful
verification as an execution oracle.

### Synchronous execution and platform gates

J01–05 established synchronous execution behind `Engine`, `LinkedProgram`,
`Actor` and `TypedFunction`, not public native pointers or new handle
kinds. Reuse one typed handle through v1, successful v2, stale rejection
and both update preparation routes. Keep per-actor exclusions scoped to
the exact image/body. On source-free SDK `jit`, require actual entries,
scalar and rooted arguments, mixed JIT → VM → JIT scoped returns, `?`
residual payloads, callbacks, statics, retained literals and reentry.
Check cancellation swallowed by a provider, panic and subsequent loan
and actor reuse. [Runtime calls](../architecture/runtime/calls.md) owns
admission and handoff; [JIT](../spec/jit.md) owns eligibility and observation.

J06's Windows x64 Cranelift multi-body DLL control returned 42 with two
AOT frames and no JIT or VM frames in a compiler-free process. Each
compiled route in the 47-workload comparison was 46 full-native and one
mixed. Keep wide arguments, floating remainder, overflow word and source
span, both entry policies, missing symbol, cancellation cleanup and
library retirement. This is not LLVM DLL evidence.

J07 passed selected synchronous scheduler controls locally. Recheck
unobserved `drive_ready()`, full observed-drive exclusion through branches
and reentry, post-Return cancellation at the actual PC, small-stack failure,
queued entry, retained static initialization and returned roots. Keep
resume, mid-body restore, AOT scheduling and browser execution separate.
No OSR or native suspension. Verify Linux x64, macOS arm64 and Windows x64
ABI/differential and source-free jobs in CI, plus Windows bundle, reload,
loader-only and checksum coverage. Rust-side Miri does not execute generated
code. The Windows scoped callback unwind witness ran normally but its
historical Miri run hit `GetCurrentDirectoryW` isolation and timed out on
retry; do not count it as a Miri pass.

## Final architecture

**Target, not current coverage.** Kagari compiles the same verified program to an optimizing Cranelift JIT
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

### JIT execution cost model

Count work on the final path. Distinguish evaluation, selected implementation,
physical traffic, state exposure, allocation, tracing and exit. A caller may
need capacity without using it; a pending edge can need initialized roots
without a Runtime frame. A pure call removed by expansion is not a faster
surviving call. Measure preparation, first entry, steady execution and
retirement separately. Match actual transfers to final code and the
[whole-invocation model](native-workloads.md#whole-invocation-awfy-work-model).

### Semantic facts and proof ownership

Sema and MIR own source decisions. Compact verification owns executable
safety. Runtime owns linked declarations, layouts, access, current bindings
and live state. Codegen owns proofs over its exact SSA revision and selected
dependencies. A backend maps surviving inputs, effects, roots and failures
to physical locations; it cannot infer source intent. Keep actual faults,
observable evaluation and commit order. Preserve positive facts only while
all reaching values agree. Recheck transformed output, not the source proof.

### Compact and SSA reconstruction

Trace the first missing fact through typed MIR, emitted operations, decoded
operands, definitions and block arguments, linked selection, rewritten graph,
target IR and machine code. Distinguish information erased before encoding,
a reconstructible fact not recovered, a lost proof during rewriting and a
legal but unprofitable lowering. Test alternate slot assignments, a loop
backedge, joins and stripped independently generated KBC. Recover from the
final executable first. A MIR-only comparison must establish correspondence
per operation including fused origins, access and update assumptions. No
second portable graph, compiler-dependent verifier or unchecked hints.

## Product decisions

Ordinary structs and arrays preserve shared identity; [explicit value structs](value-layout.md)
are a separate choice. Preserve full-width bounds and conversions, checked
or wrapping arithmetic from the verified program, NaNs, signed zero, explicit
fusion, cursor invalidation and reentrant Hash/Eq. D07 masks nonnegative
primitive shift counts in both policies; reject negative signed counts at
full width. Resource, index and offset checks are not wrapping operations.

### Integer arithmetic

**D04–D06 are settled.** Apply the [integer policy](../spec/value-semantics.md#explicit-integer-arithmetic)
before optimization in the interpreter, Cranelift and LLVM. Development and
default SDK builds check addition, subtraction, multiplication and signed
negation. Release scripts wrap by default. An explicit script override wins,
including for compound assignments. In both modes signed `MIN / -1` and
`MIN % -1` trap, as do division and remainder by zero. Keep required constants
checked and explicit arithmetic methods independent of profile. Remove a
check only when failure is provably unreachable. Otherwise preserve the
original fault location and preceding effects.

### D03 Field stability

A stable `val` path can preserve the identity of a field, not the contents
of the object reached. An alias can mutate a `var` through a readonly view.
Distinguish two equal layouts from the same object. Test mixed and all-`val`
chains, late receiver replacement, zero trips, joins and an intervening call
that collects or writes. Never move a fault ahead of a committed store.

### D14 Compound assignment

The [assignment contract](../spec/value-semantics.md#evaluation-and-assignment)
and [Compact ordering](../spec/bytecode.md) now specify the D14 decision.
[Place lowering](../../crates/kagari-compiler/src/source/lower/place.rs)
previously reused an initialization read as the arithmetic operand.
With S initially 1, `S += rhs()` stored 3 even when the RHS wrote 10 and
returned 2. The first load still ensures initialization. A direct compound
update now reads the same slot after the RHS and stores 12. A projected
update continues to traverse the captured object using the original
indexes. The [SDK case](../../crates/kagari/tests/fixtures/sdk/static-update.kgr)
also checks once-only initialization and a trapping RHS that leaves 10.

## Execution contract

### Call depth and storage

No logical frame quota or synthetic charge for eliminated calls. Preserve
actual Scratch capacity, retained images, independent machine stack and
heap checks, cancellation and diagnostic truncation. Prove native headroom
before a prologue consumes it, including spills, outgoing arguments,
adapters, probes, recursive cycles and synchronous reentry. Unknown bounds
block unsafe entry. Test actual exhaustion, exact origin, cleanup and retry,
not identical recursion counts across platforms.

### Entry and private calls

Use [admission and publication](../architecture/native.md#admission-and-publication).
The private convention may omit unnecessary interpreter work, never a
required poll, dynamic guard, rooted transfer or ordered failure. Pending
PC words use the high end of spare frame storage; reserve a whole slot per
edge and read the next PC before filling from the low end. The exact code
lease identifies live maps and fault coordinates. Keep result protection
through callee retirement and reborrow after transfers. A root mask is not
an initializer: spare capacity may be unwritten, and an old sibling can
leave dead references. A published frame must be fully initialized.

In the [arm64 Storage control](../performance/native-workloads.md#storage-controls),
word 46 suspends the caller with slots 0, 1 and 3 live (receiver, Random
and parent array). Slot 2 joins them on success. This says nothing about
the child's seven locals. Today the recursive call stores two inputs and
clears the other five before a repeat miss can collect. Even a word the
collector skips must be initialized before [publishing the length](https://doc.rust-lang.org/std/vec/struct.Vec.html#method.set_len).
A [return-site lookup](../../crates/kagari-exec/src/jit/origins.rs) decodes a
known PC in an exact image. It cannot walk suspended callers or recreate
values. Keep the common scanner and pending PCs until a replacement proves
both properties.

### Root handoff before frame retirement

Keep the existing banks and pending chain until every collecting descendant
can expose all its callers. Only proven scalar paths without managed
exposure may migrate independently. Precise shadow slots at transfers are
a valid long-term design. Replace them with physical maps only for a
measured residual cost and a demonstrated end-to-end benefit, including
spills, reloads, map size and walking costs.

* **Before transfer:** expose live caller references, partially evaluated
  argument windows, exceptional successors and the base of any live interior
  pointer. Protect even a last-use input until the callee owns it. If
  admission fails, ownership must never lapse. A caller's live-across map
  need not include that argument.
* **On return or failure:** protect the result before retiring callee roots.
  Reacquire movable bank addresses after callbacks even on a nonmoving heap.
  Preserve interpreter and parked roots, Native payload edges, active loans
  and cleanup independently. No restart after effects. Retire `Shadow`,
  `JitLink`, pending publication or return validation only where a replacement
  owns all root, recovery, origin and cleanup obligations.

**Physical map limits.** Cranelift 0.137.1 computes [live-across values](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/frontend/src/frontend/safepoints.rs#L421-L464)
before adding ordinary argument uses in reverse traversal. It records
[SP-relative locations at return PCs](https://github.com/bytecodealliance/wasmtime/blob/c307ec81de02852d815e9849f7c89d955c03c30d/cranelift/codegen/src/machinst/buffer.rs#L1858-L1877).
Use typed final entries for **64-bit roots**. The `from_sp_offsets`
convenience constructor uses `I32`. Filter tagged words by the verified
carrier. The [platform probe](../performance/native-controls.md#cranelift-feasibility-controls)
lost the last-use entry and reported no `frame_offset` even with frame
pointers. Neither a known PC nor an FP chain is a stack walker.

Require a decoder for each backend and platform: map the actual SP, frame
size, saved registers, offsets and return PC to the right roots. Bind maps
to the exact code lease, bound each step and stop at the correct segment
anchor across nested Rust reentry. Check [LLVM stack maps](https://llvm.org/docs/StackMaps.html)
and [statepoints](https://llvm.org/docs/Statepoints.html) against the pinned
toolchain, not Cranelift offsets. Reject unsupported layouts before entry.

**Acceptance on real stacks.** Use the [handoff fixture](../../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
and [independent assertions](../../crates/kagari/tests/compact_jit/pending.rs).
In `retain(make(17), make(3), spare, divisor)`, the first result survives
both the second allocation and a collection in `consume`, which does not
receive it. Starting at 10, divisor 5 returns 20 and leaves `spare[0]` at
19. Divisor zero must trap at `consume`'s division after exactly one +3,
leaving 22. Retry with 3: both results read 20 and `spare[0]` becomes 35.
With the 80-byte quota, two attempts must fail at `MakeArrayRef` without
changing the held 9. These banked controls alone do not validate a walker.
On each supported target force GC and failure during admission, handoff,
nested Host reentry and return through real native/Rust/VM stacks. Check
actual callbacks, mixed-stack traversal, unwind, exact roots and fault PCs,
released state and actor reuse. Cross-generation of code does not count.

### Delayed initialization ABI gate

**Independent JI3 proposal, not implemented.** This does not depend on
virtual frames or a moving heap. First distinguish redundant outgoing
clears from a change to local initialization. At Storage word 35 four
clears precede four complete tagged writes. Consider subtraction only with
the existing complete deferred argument proof, disjoint sources, no
intervening read or transfer and full suffix coverage. At word 46 only
two of four words are restored: keep the clears. Preserve sparse staging,
ambiguous joins and gaps. The upper bound at word 35 was 4 × 4,782 = 19,128
zero stores in that invocation. Reject extra analysis or a new dynamic branch.

**Separate ABI decision.** Move responsibility
for the contiguous non-input local suffix of a fresh, private framed
call from [caller setup](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
to the callee only when it can return without observing that suffix.
The callee knows which branch runs. Reuse the physical handoff decision
for all callers of the same core. Keep full capacity admission, argument
and capture placement, parent root synchronization and PC recording
unchanged. Decide eligibility at compile time, without a new entry
variant or a per-call test.

1. Start with a single-entry region ending in a return or a boundary.
   Keep the whole suffix untouched until then. A private success can
   leave it unused, apart from the existing terminal result write.
   A noncollecting helper is eligible only if it cannot observe the
   range, including on failure. Keep public and observed entries fully
   initialized. Prove that a shared core cannot erase a public value.
2. On every other edge, complete initialization **before** the first
   read, partial write, live spill, argument reconstruction, borrowing
   operation, publishing descendant, cancellation hook, fault exposure
   or stateful callback. Normalize before loops and ambiguous joins.
   A terminal join can share the final store when no other access
   remains. Never repeat initialization on resume or a tail restart.
   If any proof is missing, keep eager caller setup for that target.
3. For example, a repeat hit can reach the return with both input
   homes intact. A miss must complete the suffix before exposing word
   18. The count and random seed have already changed. Resume at the
   original operation with evaluated operands, never rerun the prefix.
   Initialize the recursive branch once before its first such boundary.

This changes the [JIT contract](../spec/jit.md#runtime-abi-and-safepoints)
and [private call invariant](../architecture/runtime/calls.md#same-image-machine-calls).
Specify the new producer guarantee and audit every unsafe consumer
before implementation. Preserve full initialization at Runtime
publication. Reject per-frame initialization bits, a second graph walk
at collection or replicated cold clears that outweigh the deletion.
Leave VM and unconverted native entries on the current contract.

In the [checked arm64 control](../performance/native-workloads.md#storage-controls), of 5,463,001 direct entries, 23,987 chains published 83,641 frames.
The recursive edges alone execute about 27.3 million local clears.
Skipping five on all 4,096,000 − 19,205 repeat hits would remove at
most 20,383,975 stores, roughly 1.5% of the estimated process instruction
count. This estimates work only. C2 also removes
physical leaf calls. Keep call elimination and allocation cost separate.

**Leave other changes out.** The parent array is saved on each loop
iteration even when unchanged. Moving that save requires proof that
the home stays current across every incoming path, including publication.
Do not add runtime dirty bits. The [return store](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)
serves both the [C adapter](../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
and [published completion](../../crates/kagari-runtime/src/vm/jit/direct.rs).
Keep it unless private success is already isolated without adding a hot
branch. Do not widen clears, globally suppress reloads or duplicate
the body to optimize a single return.

**Checks before adoption.** Reuse the [wide sibling and trap](../../crates/kagari-codegen-cranelift/src/jit/compact/tests/origins.rs),
[root window](../../crates/kagari-runtime/src/vm/tests/jit_roots.rs)
and [partial result](../../crates/kagari-runtime/src/vm/tests/jit/groups.rs)
cases. Force a collecting miss at first exposure with stale sibling
words and fresh spare capacity. Keep the sole live alias in a suspended
parent and verify it by mutation after return. Compare observable
identity, exactly-once effects, fault PC, cleanup and immediate retry
with the VM. The [heap oracle](../../crates/kagari-runtime/src/heap/verify.rs)
checks the graph from supplied roots and cannot detect every omitted
root on its own.
Exercise cancellation, a published grandchild, Host reentry with bank
growth, retained closures, public returns and an affected AOT route.
Inspect final stores, spills and code size. Pair uninstrumented runs of
isolated recursion, repeat alone, the combination and unrelated call
workloads under the [existing protocol](native-workloads.md#jit-measurement-protocol).
Discard the migration if it only moves work or the benefit is unstable.

### Design required before general non-leaf expansion

Leave residual calls on physical frames under NI03. Consider an extension
only for a measured case that remains costly with JI1's checked physical
call and W5's legal prefix. Require a separate decision before changing
the recovery contract.

1. Identify every live reference, scalar, argument window and result at
   each surviving call. Specify the physical location or legal reconstruction
   of each value after register allocation. A static PC chain cannot recover
   a register that has already been overwritten.
2. Prove frame depth and bank capacity before entry. Specify traced slots,
   initialization, reuse and retirement. Account for pending physical callers
   during [publication](../../crates/kagari-runtime/src/vm/jit/direct.rs)
   and synchronous Host reentry.
3. Preserve call and loop polls, innermost fault coordinates, completed
   mutations, cleanup and once-only argument evaluation. A recovery path
   must never replay a completed effect.
4. Record all selected dependencies under the existing [invalidation rules](../spec/jit.md#optimization-dependencies-across-patches).
   Keep saved closures on their selected bodies and ordinary inner calls
   current. Preserve the general entry and reloadable AOT restrictions.

**Acceptance.** Compare against partial expansion on identical inputs.
Inspect committed expansions and remaining helper causes. Require observable
equivalence under collection, faults, cancellation, reentry and replacement.
Measure steady execution, code size, compilation, root storage and cold
publication. A virtual frame table, extra shadow slots and zero fast-path
cost are unproven proposals. Keep the simpler route if it meets the need.

### Bindings and hot reload

Separate the checked declaration and application from the entry address.
Publish one coherent revision atomically. The [patch path](../spec/bytecode/patches.md)
shares unchanged code and invalidates only affected backend assumptions.
Each actor adopts one view on outer entry or drive. Synchronous reentry
shares it. Another actor can still be finishing an older activation.
Follow [publication and adoption](../architecture/runtime/reload.md)
and [call selection](../spec/module-activation.md#live-installations-and-call-selection).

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

### Fixed infrastructure across updates

Enforce [reload scope](../spec/module-activation.md#reload-scope) at installation
and successor preparation. Foundation source replay restrictions alone do
not protect an independent graph. Bind trusted Core, Alloc and Std origins,
implementation evidence and providers; names, signatures and a candidate's
digest cannot authorize a substitution. Admit new checked applications of
the same definitions and cover retained demands. Reject implementation or
provider drift before publication, including a bytecode-only replacement.
Keep user callbacks and ordinary third-party implementations reloadable.

#### Assumptions across publication

Use the [outer entry check](../../crates/kagari-runtime/src/vm/publication.rs)
to select the image. Verify and link individual changes while admitted
executions finish on their own view. Apply the same rules to shared code
units and [backend dependencies](../spec/jit.md#optimization-dependencies-across-patches).
Bound the lifetime of each optimization as follows.

| Assumption | Owner and validity | Action on adoption |
| --- | --- | --- |
| Fixed library implementations and Rust providers | Installation with [verified infrastructure](#fixed-infrastructure-across-updates) | Reuse independent facts. Recheck selected user callbacks, trait methods and type environments. Machine addresses still require leases. |
| Existing signatures, field order, types and writeability, existing trait relationships | Installation under [compatible declaration changes](../spec/module-activation.md#compatible-declaration-changes) | Check at publication. Resolve physical offsets for each target layout at link time. A stable field layout needs no per-access version check. New receiver types can still appear. |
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

### NA05 hot retained loop binding

Reuse an installed expansion only while all dependencies and the backend's
no-private-transfer proof hold. The original lease still supplies captures,
roots, literals and PCs. Otherwise specialize an exact retained loop on
measured demand, not every old body on every patch. Keep queued owners weak,
freeze visibility per activation and attach compiled batches to the adopting
image. Bind ordinary slots to its live dependencies. Clear stale cross-call
reads. Preserve ordinary dispatch for an effectful replacement and report
traps in the selected helper. Never publish a pending child from an unsupported
mixed unit. Retry a declined specialization only when relevant inputs change.

For nested active graphs rebuild missing entries with needed private copies
of still-installed definitions. Validate against the active snapshot, record
transitive dependencies, publish only missing entries. A private copy does
not authorize a retained frame. Check unrelated edits, changed dependencies,
reversion, stale workers and staged release under [reload acceptance](#hot-reload-acceptance).

### Async native lowering

**Intermediate delivery through NA07.** Async bodies and resumes may
still run in the interpreter.
Eligible synchronous helpers can already execute natively. Record this as
mixed execution. An interpreted state machine calling a compiled helper
does not satisfy native async acceptance.

**NA08 delivery and NA09 acceptance.** Define the shared continuation
contract and compile async functions, blocks and closure bodies with
Cranelift JIT. Lower verified entry, await and resume operations once in
the shared compiler. LA owns [LLVM entry and resume emission](llvm-aot.md#compiled-async-state-machines).
Runtime retains the [driver](../../crates/kagari-runtime/src/vm/driver.rs),
ready queue, wakeups, task ownership and [parked state](../../crates/kagari-runtime/src/vm/parking.rs).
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

**Acceptance.** Use [the interpreter contract](../spec/execution.md#owned-interpreter-driving)
as the oracle. Prove actual Cranelift JIT entry and resume PCs
on stripped input, with a ready await, multiple real suspensions, forced
GC while parked, external wakeup, failure and cancellation. Check a v1
Future resumed after v2 adoption calls the v2 helper without replaying a
pre-await write. Compare completion, ordering, roots, cleanup and actor
reuse. Report fallback separately.

## Standard library intrinsics

NI01–06 passed local integration: matched controls, exact provider selection,
guarded calls, numeric paths, text/storage and Core defaults including checked
range moves. NI07 and the subsequent JB2 scalar extension are installed
paths. Rebuild disposable images before comparison. Keep process-only calls
out of offline bundles.

### Ownership and selection

Keep Script composition and ordinary Native imports, checked dependencies
and original failure PCs. Registration supplies operation identity. Runtime
matches provider, signature, receiver, result encoding and policy. An exact
fixed implementation does not freeze callbacks. Use [installed operations](../architecture/native.md#installed-operations)
for managed effects. A name, slot, annotation or matching signature grants
no permission.

### General Native calls

Keep process-local scalar leaves distinct from [managed operations](../architecture/native.md#installed-operations).
Like [V8 12.4 Fast API](https://github.com/v8/v8/blob/12.4.254.21/include/v8-fast-api-calls.h#L4-L48),
restrict allocation and reentry at a typed boundary. Kagari can use the
installed import directly. A total scalar leaf needs no fallback argument.

#### Select once at the existing boundary

An installed closed scalar call such as `x.sin()` can use evaluated SSA,
the call poll and one typed C call. `powi` keeps its checked thunk;
`gcd(i64::MIN, 0)` can fault and a slice can allocate. None is licensed by
its spelling. Preserve ordinary fallback before effects, reentry checks,
retained provider selection and actor authority. No second call on failure.

#### Scalar call contract

Admit only bounded computation with one direct scalar output and no
observable side effects or failure on valid inputs. This gives no proof of
bitwise repeatability. [Extended math](../spec/value-semantics.md#precision-and-implementation-references)
can vary even within a process. Do not merge calls, fold them, introduce
implicit FMA or reassociate operations on this evidence.
Review the transitive implementation
including platform library calls, stack use and arithmetic in debug and
release. Exclude allocation, handles, reliance on mutable provider state,
blocking, locks, callbacks, reentry, suspension and any possible unwind.
A noncapturing function can still read a global or panic. The ordinary
`Fn` adapter keeps its contract. A panic escaping a non-unwinding Rust
[ABI can abort the process](https://doc.rust-lang.org/reference/items/functions.html).
A potentially panicking provider stays behind the existing panic boundary.
Do not add a panic sentinel to the scalar result. All bits can be data.

Use the [exact builtin and bank mapping](../../crates/kagari-exec/src/abi/representation.rs).
Different semantic types can share a physical slot. The generated VM
adapter consumes only the linked prefix of the live words. Decode each
word once under the existing `valid_scalar_bits` contract. Where conversion
itself validates the word, use that result. Exec owns any shared pure
word conversions. The [Runtime scalar codec](../../crates/kagari-runtime/src/scalar.rs)
keeps its embedding traits and Runtime maps a failed decode to
`InvalidScalar`. Exec has no dependency on Runtime. Carry canonical,
typed SSA values into the JIT call.

| Logical scalar | Private C carrier on supported targets |
| --- | --- |
| f32, f64 | Corresponding float, preserving width, signed zero and the operation's NaN and bit semantics |
| i8, i16, i32 and u8, u16, u32 | Sign- or zero-extended to i32 or u32. Restore the exact destination representation on return. |
| i64, u64 | Same width and signedness, including the high bit |
| bool, char | Canonical u32, never a Rust bool or char at the FFI boundary. Require 0 or 1 or a valid Unicode scalar respectively. |

Check transformed operand count, carriers, receiver order and actual result
type before emission. Keep canonical bool and Unicode validity checks, VM
cleanup and polls. No transmuted Rust ABI or process pointer in an object,
cache or KBC. Missing ABI support keeps the checked path; malformed transformed
sites fail compilation. Test finite and exceptional values, stack alignment,
malformed inputs, retained selection and offline rejection independently.

Process lifetime protects code memory only. A retained expansion can reuse
an immutable scalar selection while its exact binding remains authorized;
this grants no actor access. VM polls before and after transfer. JIT keeps
the call poll and cold publication. A general entry takes the original call
before any leaf runs. Exclude process targets at [offline selection](../../crates/kagari-runtime/src/native/binding/link.rs),
including Core. Keep the ordinary import for Cranelift and LLVM AOT and
reject a leaked process target in the backend.

### NI03 guarded calls

Expand a total prefix only when the residual arm can still call the original
body with evaluated arguments, its own admission and exact PCs. Preserve
roots, bypass polls, ordered stores and all dependencies. Decline if recovery
would require an unrepresented local. See [W5](native-workloads.md#w5-materialize-escaping-keys-once).

### Guarded call review replay

[Candidate discovery](../../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
now follows control flow even with reference arguments. Removing the old
filter alone still gave 17 entries at 16 iterations. The expanded region
passed recovery checks but the probe needed a spare frame and six reference
slots. The fresh actor had zero spare frames and one slot. Inspect the
final exits after sinking. When a total decision ends in only the call poll
or the original call, only the miss needs physical admission. Keep the
original checks for staged arguments, live roots, current bindings and
[guarded allocations](../spec/jit.md#non-collecting-reservation).

The [solver](../../crates/kagari-codegen/src/compact/guards.rs) now distinguishes
a dead predecessor from a reachable branch of unknown direction. Reuse
drained worklist storage to retain final reachability while releasing each
block's facts. The [nested case](../../crates/kagari/tests/fixtures/embedding/jit/guarded-scalar.kgr)
has a checked increment to exercise this proof independently of the poll-only
case. With only caller storage it returns 43 for 42. A dynamic miss still
reports the caller word when denied or the child panic when admitted.
A skipped invalid clamp remains silent. A taken one keeps its original word
and the preceding mutation.

The [review](../review/codegen.md#intrinsic-and-offline-call-checks) and [timings](../performance/native-controls.md#guarded-call-review-replay)
separate the cold reference and nested branch-order failures. Keep both
orders and first and warm routes, not just elapsed time.

### Intrinsic measurements

Keep library, thin helper and expression variants with exact checksums,
real providers, matching images and identical exported bytes within each
build. Compare VM, eager JIT and Reloadable Cranelift AOT; report setup,
allocation and actual routes separately from timing.

#### NI01 local control

Use the [driver and corpora](../performance/native-controls.md#ni01-local-control)
for small and large scalar loops, dynamic bounds, ASCII, mixed and emoji
text, overlapping array/Buffer moves and reserved versus growing appends.

#### NI06 library decisions

Separate the [45-body Script trial and negative controls](../performance/native-controls.md#ni06-library-decisions)
from the final replay. NI06 moved 12 constant defaults and NUL into Core,
not all 45 replacements. Integer min/max and String emptiness retained
installed scalar operations. Keep String construction in Runtime and Std
math under its selected provider. The JIT could eliminate work in the
default loop; Reloadable AOT still made 65,537 entries instead of one.

#### Same-machine replay

Use the [corrected Unicode oracle on both builds](../performance/native-controls.md#same-machine-replay).
Do not infer general fault equivalence from valid timed inputs. Retain
AOT wrapper dispatch and costs of growth as controls. In the supplemental
NI06 run, `zero` and `nul` each went from about 64 to 160 ns in Reloadable
AOT while the JIT dropped below 1 ns. NI09 must address ordinary calls
without freezing a replaceable callee.

#### External demos and acceptance

The [five smoke workloads](../performance/native-controls.md#external-demos-and-acceptance)
cover reload and restoration, not a portable performance guarantee. Keep
the independent Planck2D dispatch test: zero, two and twenty joints, direct,
single-type and mixed receivers, identical physics state. Count calls around
the step only. Rendering and setup entries do not measure dispatch time.

### NI07 scalar math

Installed `sin`, `cos` and `tan` at both widths and subsequent closed leaves
such as `asin` use the [scalar contract](#scalar-call-contract). Compare
ordinary versus wrapped calls and generic `powi`. Offline Std retains the
Runtime call. The [Windows screen](../performance/native-controls.md#ni07-scalar-math)
removed 65,536 bridges on VM and JIT but not AOT.

#### Later intrinsic work

| Phase | Integration and decision |
| --- | --- |
| **NI07 · After 04** | [Measured scalar math](#ni07-scalar-math) uses closed installed leaves in VM and JIT. Extend the [scalar call contract](#scalar-call-contract) under [JB2](native-workloads.md#jit-performance-priorities). Keep effectful services and offline process calls on their Runtime paths. |
| **NI08 · Steps 24–26** | Checked and overflowing integers use [the existing result model](value-layout.md#connect-the-existing-producers). Follow [producer and consumer controls](native-workloads.md#ni08-value-flow-and-deletion-gates) through actual calls and storage. Recheck VL5 without introducing a Native-only representation. |
| **NI09 · Alongside 28** | Evaluate ordinary cross-function AOT expansion separately from NI02. Compare static and reloadable builds. Preserve [current inner calls](../spec/module-activation.md#live-installations-and-call-selection) from retained closures, Futures and admitted frames. Include a changed callee and an unrelated update. Keep rebindable edges wherever assumptions can expire. |
| **NI10 · At 30** | Recheck integrated execution, build costs, memory and reload. When the demo repository is available, pin its revision and inputs for ray-craft (pixel math), planck-2d and neon-pinball (physics), arena-sim (concurrent ticks) and mini-sql (text and allocation). Report external coverage separately from repository controls. |

#### Implementation precedents

The [OpenJDK C2 comparison](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/library_call.cpp) motivates
selection by operation identity. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/inline/inl.go#L503)
accounts for calls left inside an inlined body. Kagari additionally needs
recoverable managed state at those calls. [Rust 1.85](https://github.com/rust-lang/rust/blob/1.85.0/library/alloc/src/string.rs)
appends a byte slice to owned storage. Kagari must preserve managed access
and polling. [.NET 9 ReadyToRun](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/coreclr/botr/readytorun-overview.md#version-bubbles)
permits optimization within jointly updated assemblies. Kagari's existing
[reload scope](../spec/module-activation.md#reload-scope) defines which
implementations stay fixed. No new package opt-out follows from that analogy.

## Migration and acceptance

| Scope | Status and next check |
| --- | --- |
| NA00 | [Frozen controls](#na00-baseline-and-attribution), not a current score. |
| NA01–04 | Verified native SSA, independent call selection, private scalar and managed paths, guarded access and heap reservations have local evidence. Preserve the execution and publication controls above. No blanket elimination or ABI parity claim. |
| NA05 | Recheck interpreter benefits, surviving calls, effects, pressure and integration in [roadmap order](#na05-execution-order). |
| NA06 | Protect existing LLVM users whenever a shared contract changes. |
| NA07 | Synchronous JIT including current and retained code, real calls, tiering, scale isolation, sustained ticks, reload and first scorecard. Carry each miss explicitly. |
| NA08 | Shared continuations and actual compiled JIT entry and resume. |
| NA09 | Integrated interpreter, live JIT, async, scale, server, retirement, final thresholds, independent review and CI. |

### NA00 baseline and attribution

Use [historical comparisons](../performance/native-controls.md) to reproduce
specific failures, not as a new denominator. Include checked and wrapping,
both cold placements and rare arms, matched hand CLIF and Go, current and
retained calls and a stateful tick. [JIT review](../review/jit.md#compiler-and-jit-audit)
keeps the open MIR and update evidence investigations distinct from execution.

### NA06 LLVM integration

Keep the existing LLVM producer working as shared contracts evolve.
Use the [implemented LA paths](llvm-aot.md#implementation-and-evidence)
as the baseline. A change that breaks an already supported path blocks
the responsible NA checkpoint. Record missing LLVM features under LA.
Do not add placeholder interfaces for future lowering. The [C6 and B2
review](shared-codegen.md#c6-and-b2-remaining-shared-work)
identifies cases to compare when both emitters need a managed operation.
Shared semantics, root obligations and target-specific placement are distinct.
The CG proposals have not been approved as a migration or prerequisite.

- **Input and analysis.** Trace source and stripped KBC through the same
  verifier and `NativeSsa` projection. Share call targets, effects, alias
  and range facts with their validity conditions. The [shared scheduler](../../crates/kagari-codegen/src/compact/physical/call.rs)
  consumes checked facts for both producers. Use one internal contract
  and allow target-specific register and stack assignments.
- **Runtime and layout.** Recheck affected scalar calls, managed handoff,
  fields and arrays against the same linked VL decisions. Preserve live
  roots, exact fault PCs, committed writes and cleanup. For a shape
  outside existing coverage, verify the permitted fallback or required
  rejection. Never count an interpreted path as native execution.
- **Exit.** Compare supported coverage before and after the shared change.
  For example, the [stripped checked-add control](../../crates/kagari/tests/compact_jit/scalar_cfg.rs)
  must keep the overflow check on the changed input and eliminate it
  on the three proven inputs in both projections. For a changed root
  contract, use the [existing managed handoff](llvm-aot.md#la04-effect-handoff-in-published-frames)
  and its failure controls. Distinguish IR, object and actual execution
  evidence. Keep required platform regressions open until verified.

LA owns additional instruction and ABI coverage, target linking, LLVM
optimization, Static and Reloadable deployment, library retirement and
compiled async execution. Keep their evidence and outstanding work in
the [LLVM plan](llvm-aot.md#implementation-and-evidence).

### NA06 local roots across mixed direct calls

Keep a live array as the only alias in an interpreted caller and a second,
dead array across a collecting native consumer. Check release of the dead
array and identity of the live one on recovery, with a partial and a full
image. Verify both directions and actual entries under [LA04](llvm-aot.md#la04-collection-across-an-interpreted-caller).

### NA05 shared optimization and interpreter acceptance

With JIT disabled demonstrate fewer executed reads inside a loop and across
a proven call. Preserve aliases, repeated evaluation where required, ordered
faults and traps after writes. Count dispatch, checks, allocations and bytes;
separate VM preparation, short loops and collections from steady throughput.
Native timings cannot close this work.

#### NA05 execution order

Use the [roadmap](../implementation-roadmap.md#implementation-order): review
before 20, integrated scale and sustained operation at 20–23, escape and
erased values at 24, retained storage and page demand at 25–26, interpreter
and shared execution at 27, synchronous JIT at 28, async at 29 and integration
at 30. W6 is the local collector baseline, not a future prerequisite.
Keep [workload decisions](native-workloads.md) and [layout gates](value-layout.md#measurement-gates)
with their owners. The earlier P0 sequence supplies regression inputs.

#### NA05 P0 mid-end SSA and specialization consolidation

Option A+ keeps one verified Compact program, typed VM frames and one
rewritable native graph for both targets. The interpreter retains ordinary
handoff; no separate guarded VM inliner. Preserve graph verification after
expansion, exact origin chains, effects, joins, alias invalidation and
polls. No duplicate specialization pipeline.

##### P0 exit controls

Compare identical stripped products with expansion enabled and disabled.
Keep real recursive calls, cold failure, live parent roots, mutable captures,
stored interfaces and collection pressure. Report `map_std`, `vec_std`,
`vec_each`, `vec_iter` and independent ticks, including remaining boxes.

##### Checked AWFY baseline for Route B

The [14-case rotation](../performance/native-controls.md#checked-awfy-baseline-for-route-b)
at `465dd6d58` is checked. Regenerate matched source when the protocol
changes; compare switches on identical products within one revision.

#### NA05-C post-consolidation performance repair

P0-R closed a bounded local repair, not the performance targets.

##### P0-R1 matched comparison

Freeze input hashes, features, worker identities and reference tools. Avoid
empty selections and stale executables from custom Cargo output locations.

##### P0-R2 VM frame transfers

Check argument setup, actual storage bounds and result copies with the same
VM layout. Keep tiny-heap pressure, nested calls, GC, reentry and actor reuse.

##### P0-R3 shared native optimization

Compare proof and loop reuse with cancellation on/off. Require preserved
call and latch polls, real calls with expansion off and no object growth
for eligible direct and grouped private results. Keep a mixed managed control.

##### P0-R4 bounded acceptance

[Paired integration](../performance/native-controls.md#bounded-repair-and-reload)
kept VM DeltaBlue and JIT Permute/List regressions visible. Warm handlers
met their local budget but short entries and subscription still need work.

#### NA05-C shared call effects and binding

Separate reads, writes, escape, failure, collection, cancellation and reentry.
Unknown operations remain barriers. Track actual targets through copies and
forwarding, not by signature or reusable slot. Recompute affected summaries
and withdrawal of root or alias proofs when a selected helper changes.

##### Unsigned steps through copies

Propagate full-width bounds across exact copies only. A cyclic backedge
cannot prove itself. Check negative inputs, maximum values, conflicting
joins, checked overflow and the original fault position on stripped input.

##### NA05-C P0 Native call protocol

**Acceptance gate before budget tuning.** In `apply(f, x)`, a private call
into compiled `apply` does not prove that `f` avoids Runtime. The 8/9
closure cliff had zero interpreted entries on both sides. Classify each
site: missing compiled body, Runtime-mediated native dispatch, private
machine call or eliminated call. Eager coverage is independent of
specialization; a required entry checks only that entry. Do not close
NA05 or tune around an unexplained surviving-edge failure.

1. Preserve verified PC, evaluated operands, result home, target evidence
   and effects through [projection](../../crates/kagari-bytecode/src/native/jit/calls.rs).
   Plan legal calls independently of expansion budgets. Recompute exposure
   and [machine admission](../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
   on the final graph. Prefer a compatible exact private target. Unframed
   paths require a finite proof; keep checked frames for managed, collecting
   and recursive edges where needed.
2. Check the live closure tag and captures in the receiving body, or the
   actual interface view and method slot. Never make one caller's prediction
   a fact for a shared callee. A typed indirect route needs the owning
   installation's signature, layout, lease, generation and capacity. Keep
   ordinary bindings current and closure bodies and captures selected.
3. Keep the [ordinary call](../../crates/kagari-runtime/src/vm/jit/call.rs) on a
   guard miss, unavailable body, incompatible ABI or required service. As in
   [HotSpot 25 C2](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/doCall.cpp#L272-L370),
   failed expansion need not eliminate a guarded call. Kagari cannot rely
   on deoptimization: decide before effects, use staged arguments once and
   never restart a callee after entry. Preserve polls, depth, publication,
   committed writes, caller/callee fault PCs, cleanup and mixed execution.

**Isolation.** Reuse identical stripped checked KBC before and after a
repair. The original four preparations were normal, summary substitution
off, region expansion off and both off. Disable full and partial expansion
including zero-growth cases; keep SSA, discovery, guards, ordinary calls,
checks and backend optimization otherwise fixed. `CallPolicy::Canonical`
also changes target indexing; a zero growth budget still allows free
expansions. Neither isolates dispatch. The [historical matrix and current
tool limits](../performance/native-controls.md#surviving-calls-and-preparation-controls)
distinguish the retired summary pass from today's expansion switch.

**Required evidence.** Run 50,003 iterations for direct scalar and managed
helpers, exact and forwarded captures, stable and alternating interface
receivers. Vary 1/8/9 targets and both 128/129 placements. Include a
collection callback and a game tick. In a separate diagnostic run inspect
the loop and callee in CLIF and machine code. Match wire function and PC
to physical entries, interpreted entries, helpers and transitions by reason.

* For **each eligible edge** called once per iteration, require **50,003
  actual transfers at that edge**, zero interpreted entries and zero Runtime
  script dispatches on warmed proven hits. Count public entries and wrappers
  separately. Host and GC helpers are not script dispatch. A folded edge,
  self-tail restart or aggregate entry count cannot establish this result.
* Exercise an unseen receiver and guard miss, a pure callee replaced by a
  collecting writer, retained callers, cancellation, stack denial and traps.
  Assert the expected miss or denial, results, effects, original coordinate,
  cleanup and retry. Gate CI on behavior and route evidence, not elapsed time.
* Alternate fresh unobserved Release processes on dedicated hardware.
  Compare disabled before/after and against normal; verify production routes
  independently. Use the fastest equivalent **called** [hand CLIF](../../benchmarks/README.md#jit-isolation-controls)
  with matching direct or indirect transfer, work and checks. Apply the
  [1.25× ceiling](#scorecard). Report paired ratios and ranges, ns/iteration,
  preparation, text bytes, peak memory and unmatched managed costs. Leave
  failed, ambiguous or unmeasured cases open. Identify the first expensive
  transition and its owner before reconsidering budgets.

##### NA05-C JIT inline budget allocation

Qualify with a bounded search, rank competing candidates by useful work and
growth, charge nested and guarded arms, keep the miss and spend only the
remainder on partial paths. Never raise limits to hide a route cliff. Check
[staging versus expansion](../review/jit.md#scalar-staging-and-expanded-inputs),
repeated receivers, unrelated ninth targets and both 128/129 placements.

##### NA05-C Concrete iterator types through adapters

Route B retains concrete associated cursor types across adapters. Preserve
explicitly erased dynamic traversal, shared mutable progress, overrides,
callback order and current calls on reload. Vary expansion and W2 separately
and together. On [the cursor fixture](../../benchmarks/tests/fixtures/jit-history.kgr)
check 10,001 inclusive values, two `None` observations and checksum 50,005,000.
Keep the old erased 10,003 interface dispatches and 10,001 managed results
separate from direct value transport. Require no per-item wrapper growth on
eligible private paths. Vary chain depth and tenfold callback and module
diversity; report instances, compile/load cost, memory, code and KBC size.

##### NA05-C P2b-R Type proofs and language coverage

Use checked applications, receiver identity and associated results through
source, independent KBC, KAPP and retained updates. Reject unresolved or
ambiguous proofs; do not replay trait solving in a backend. Include wrong
applications, a changed implementation and suspended cursor progress.

##### NA05-C P2b-V Compact verification

Follow the [Compact boundary](../architecture.md#compact-verification-boundary).
Keep the independent verifier, never optimizer provenance, authoritative.

###### V0 consumer audit and controls

Trace every retained fact to its final execution, publication or tooling
consumer. Include a stripped product and independently edited call graph.

###### V1 specification review

Require the owning [bytecode rule](../spec/bytecode.md) and concrete execution
invariant for rejection. Separate framing, linking, reload and debug data.

###### V2 through V6 implementation

Keep independent positive and malformed controls for final operands, types,
access, application and activation coverage. Preserve source-free generation,
rewriting, companion order and loader checks, not obsolete catalog paths.

#### NA05 P0 Tiered JIT publication

[Background compilation](../spec/jit.md#optional-background-compilation) and
retained specialization share bounded work. Interpreter-only and AOT hosts
start no JIT worker. Eager entry cannot depend on that queue. Measure late
roots, queue pressure, time to actual native execution, executable mappings,
patch races and last-owner release. A publication count is not a memory limit.

#### NA05 optimization stability

**Integrated under [NA05-E](#na05-e-workload-and-regression-acceptance).**
The [tiered test](../../crates/kagari/tests/compact_jit/tiered.rs) first failed
at `tick16` with the original code on `e804b5469` (docs only since
`777a453cf`). It now checks all 17 results and actual native routes in
both orders using one product, with distinct per-body addends. Existing
Compact JIT CI runs it. The dead branch and forwarded closure pairs
landed with their P0 repairs. Keep the owner checks and
[SDK budget test](../../crates/kagari/tests/compact_jit/fields.rs) alongside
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
on every [CI run](../../.github/workflows/ci.yml). Run the third periodically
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
   [Observed VM counts](../../benchmarks/src/profile.rs) can disable fast paths.
   Verify the ordinary route separately with non-stepping counters and
   existing `jit-entry-counts` diagnostics. Never gate shared CI on elapsed
   time, asynchronous completion order or an exact machine-code listing.
3. **Cost.** Compare variants within one revision and each workload against
   its matched prior revision. Alternate process order, run unobserved,
   report paired ratios and variation per case, and separate preparation,
   time to native coverage, warm time, code bytes and peak memory. Apply
   the [scorecard](#scorecard) and [reload budgets](#hot-reload-acceptance).
   Use the existing [paired VM gates](../../benchmarks/README.md#gates-and-uncertainty)
   only for supported same-workload comparisons. Predeclare separate
   variant and JIT limits. Report noisy or incomplete results as inconclusive
   and investigate them with identical-input controls.

#### NA05-E Workload and regression acceptance

Require the affected positive and negative cases and an independent application.
Record first lost fact, final work, elapsed cost and decision. Investigate
repeatable unrelated JIT or matched variant slowdowns above 5% on dedicated
hardware. A reproducible cliff blocks adoption. Keep stricter gates below.
Reject a change that merely shifts cost: the [cold division filter](../performance/native-controls.md#cold-division-counterexample)
helped a scalar loop but nearly doubled a player update. Keep materialized
interpolation and string slicing separate. Never relax collision, callback
or mutation semantics to optimize a hash hit.

##### Object and array allocation

Prove exact linked class, lifetime and Host eligibility before consuming a
reservation. Check full counts, inclusive charge, initialization, barriers,
last bit, holes, refill, rollback and pressure. Compare fixed, repeated and
escaping allocation, mixed classes and the 512→520 B transition. Recount
page demand after elimination; preserve distinct empty objects. Follow [W3](native-workloads.md#w3-reduce-allocation-and-page-churn).

##### NA05-E string costs

Recheck surviving work at step 25.
The historical Windows comparison
measured checked JSON at 6.55× Go and 2.61× Java. It does not isolate
the parser, calls, storage or GC. Keep the scored [RAP parser](../../benchmarks/suites/awfy/macro/json.kgr)
and input unchanged. Use a separate game message parser or token scan
to check generality.

- Trace a one-character read, a captured number and an escaped string
  from source to machine code. Count surviving calls, boundary checks,
  equality operations, copied bytes, wrapper objects, allocations and
  collections. Distinguish [JIT literal hits](../../crates/kagari-runtime/src/vm/jit.rs)
  from [shared short strings and materialization](../../crates/kagari-runtime/src/native/bundled/string/text.rs).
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

## NA05 resource limits and large programs

Bound local representations and disproportionate work, not whole projects.
Separate independent instances from recursive growth. Trace the narrowest
conversion and allocation through producer, loader, linker and execution.
Honor explicit Host limits and cancellation. Scale evidence below is not
step 20 or NA09 acceptance.

### Runtime limits API migration

`max_stack_bytes` (8 MiB default) includes spare committed storage;
`max_heap_bytes` defaults to `usize::MAX`. Test independent overrides,
engine inheritance, unaffected siblings, conversion settings and preservation
on update. Exercise exact fit, stack, allocation and heap failures, cleanup
and retry. Keep Native stack checks separate.

### P2b-S implementation sequence

S1 separated growth checks from instance counts and indexed demands. S2
separated closed definitions from addressed operands, bounded decoding,
relocation and independent file verification. S3 retained checked named
slots across publication and isolated optional native work. [Scale fixtures](../performance/native-controls.md#scale-and-delivery)
include first blockers, successful sizes, peak memory and timings.

### P2b-S post-implementation audit

Recheck dense and sparse joins, repeated propagation, wide literals and
distinct versus repeated callees, import chains and cycles, recursive types,
annotation dependencies, evidence remapping and dependency order. Compare
star and chain graphs; indexing direct edges cannot remove transitive work.
Keep exact collision comparisons, interrupted checks, checked growth and
stack protection. Treat source checking, MIR, emission and deployment as
separate observations. Follow the [scaling rules](../architecture.md).

### Compact verifier storage after hot reload

Step 08 removed all five fixed byte tests. Preserve transferred forward
state on single-predecessor paths and charge forks, intersections and
revisits. Bound staged groups by local bank widths. For suspension, Watch
and local roots solve one word at a time, charging actual events and changes;
compare mixed last words, pre-write destinations, aliases, loops and late
failure. Stream canonical F5 words from the seal. Keep the [dense suspension
peak and arbitrary-site query penalty](../performance/scale/verification.md#combined-solver-and-linking)
visible. Independent input, malformed framing and changed bodies still
require verification. These ceilings are not a pending removal project.

### Large project acceptance

**Required cases, with historical local samples only.** Generate reproducible inputs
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
| Same large program, one edited function | Verify current whole-successor correctness, preserved eligibility, retained calls and failed publication rollback. Separately measure incremental work and 10,000 successive fixes on this base. |

Reuse the [review inputs](../performance/native-controls.md#scale-and-delivery). All instance splits
and both call distributions must reach verified MIR under default
settings. Compare lookup counts as the number of distinct callees grows
to confirm the quadratic searches are gone. Require the split graph to
return 42 in memory and through KBC and KAPP. Vary dependency order and
sharing. Check
that exact and adjacent true encoding boundaries still behave correctly.
Exercise truncated lengths, decompression amplification, oversized
windows, deep types, interrupted verification and failed reservations.
Keep source-free editing, optional metadata, provider and stripped controls.

Use the [verification study](../performance/scale/verification.md#control-flow-and-root-storage)
to investigate repeated construction and dense cross-products. Record
stage times, peak and retained memory, work counts, file sizes, first
failure and actual VM and JIT execution under the [scorecard](#scorecard).
Compare successive scales and the unchanged small baseline. Keep local
runs focused and put heavy generated cases in CI or the designated
measurement environment. Recheck affected AOT and LLVM consumers under
their existing contracts. An unrun or blocked case stays open. A clean
rejection alone cannot establish capacity.

### Delivery and acceptance across decoupled checkpoints

1. Use the same base for source, independently generated and edited KBC,
   split packages, KAPP and whole successors. Track extracted and decoded
   bodies, layout copies, retained memory, changed versus unrelated work
   and 10,000 successive fixes. Do not infer incremental cost from one edit.
   Distinguish retained memory reductions from wire savings.
2. **P0-1 through NA07, JIT isolation.** Bound transformations from
   the first mutable pass. Observe cancellation at safe boundaries and
   identify non-interruptible backend work. Decline optional work before
   entry where fallback is permitted. Prevent repeated failed submissions
   for unchanged inputs. A missing [required entry](../spec/jit.md) fails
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

### Evidence at each checkpoint

For the changed path, retain a small positive and counterexample at the
semantic owner, reusing existing coverage. Verify behavior independently,
then trace actual execution through the public SDK or deployed host.
A generated function, a native wrapper or an entry count alone cannot
show that the original hot operation ran as intended. Correlate the final
call site and machine code with a separate transfer probe. Include a
separate untimed run with normal private dispatch alongside any forced public-entry probe.

| Workload | What must be demonstrated |
| --- | --- |
| Scalar and recursive calls | Actual surviving calls and argument locations. Repeat 26/27 arguments across the 32-word stage and both placements of 128/129 sites. Keep unrelated calls native with expansion disabled. |
| Fields, loops and abstractions | Stable `val` chains, aliased `var` writes, equal and unequal extents, zero trips, late array replacement and checked failure after a committed prefix. Compare concrete, generic, closure, interface and collection forms against equivalent direct work. |
| Allocation and roots | Compare nonescaping and escaping objects, mixed size classes, tight quotas, rollover, rollback and reused holes. Force GC during argument evaluation, nested calls, Host reentry and return. Verify subsequent actor reuse. |
| Host and reload | Separate unused registration, active loans, past use, revoked handles and actual Host callbacks. Run retained and fresh closures, interfaces, queued calls and resumed tasks after repeated updates. Check code release after the last owner drops. |
| Native async execution | Distinguish ready, cold, parked and resumed work. Trace the async body itself and each executed resume target on stripped JIT input. Report mixed routes separately. |

### Scorecard

Use [paired workers](../../benchmarks/README.md#jit-isolation-controls) and
[official workloads](../../benchmarks/suites/awfy/README.md#official-size-comparison).
Record commit, machine, toolchain, features, overflow policy, GC, cancellation,
parallelism, cache state, inputs, warmup, process order, medians and variation.
Use independent processes, alternate engine order and time unobserved runs.
Separate source compilation, verification, native preparation, linking,
adoption, first call and warm execution. Preserve official inputs and oracles.

**AWFY arithmetic for NA07 and NA09.** Score the release JIT with the
[script policy](../spec/value-semantics.md#explicit-integer-arithmetic) set
explicitly to `--overflow-checks off` against the unmodified Java programs
on warmed default HotSpot. This matches [Java 17 ordinary integer arithmetic](https://docs.oracle.com/javase/specs/jls/se17/html/jls-4.html#jls-4.2.2)
for same-width addition, subtraction, multiplication and negation. Account
for promotions, index widths, shifts, division, conversions and port-specific
work separately. Keep all checks required by the selected semantics,
including bounds, allocation limits and cancellation. A release Rust binary
alone does not select the script policy.

Keep `--overflow-checks on` as an independent correctness and regression
control. For the cost of the policy compare on/off process medians within
the same round using the same worker and separately compiled artifacts.
Never mix policies in a score, reuse historical checked times as a wrapping
baseline or exclude a slow case after seeing results. The [daily regression
workflow](../../benchmarks/suites/awfy/README.md#daily-workflow) remains checked.
Hand-CLIF comparisons still match the selected semantics on both sides.

**AWFY equivalence.** Freeze the suite revision, algorithms, object model,
inputs and oracles for each comparison. Keep ordinary shared structs in the
scored programs, including CD's vectors. Measure explicit value structs,
manual scalarization, pooling or rewritten loops in separate controls only.
Compiler transformations must preserve observable behavior. A workload
revision requires a fresh matched baseline. No language extension relaxes
the NA07 or NA09 targets.

**JIT finish line.** Use Kagari elapsed time divided by reference elapsed
time. For AWFY compute the ratio of the two engines' median process medians
for each case, then the geometric mean over the specified cases. Publish
all individual ratios and ranges. Calculate each platform independently.
The measured hand-CLIF reference estimates avoidable overhead on matched
work. Use the [strongest measured legal control](../../benchmarks/README.md#jit-isolation-controls)
per kernel, fixed before scoring the candidate. Report code generation
settings and call survival on both sides. A hand-written implementation
cannot establish an absolute theoretical ceiling.

| Comparison | Required result |
| --- | --- |
| Production JIT vs equivalent hand-written Cranelift | Geometric mean ≤1.10×. Compute ≤1.05×, branches and proven fields ≤1.10×, arrays ≤1.15×, surviving calls ≤1.25× and recursion ≤1.30×. Match widths, work, checks and call shape. List unmatched managed costs separately. |
| Full AWFY with `--overflow-checks off` vs warmed HotSpot | **NA07 ≤1.30× overall**, micro ≤1.30× and macro ≤1.80×. **NA09 ≤1.20× overall** with the group bounds retained. Both stages also require every case below 2× under the paired comparison below. |
| Stability | Keep unrelated hot routes stable across 16, 32 and 128 boundaries with cold and rare arms. Unused Host registration ≤1.10× its matched control. Apply the separate [reload budgets](#hot-reload-acceptance). Investigate repeatable interpreter increases above 3% overall or 5% individually. |
| Go controls | Run the [14-case Go controls](../../benchmarks/suites/awfy/go/README.md#comparison-protocol) and document representation and arithmetic differences. Keep the [historical nine-case comparison](../review/jit.md#go-controls-at-the-nine-official-micro-sizes) separate. Score [LLVM performance](llvm-aot.md#performance-objectives) independently under LA. |

**Per-case consistency.** For each of the 14 cases, take the median
of within-round JIT / Java time ratios. Apply the 2× limit independently
to each case. A fast case cannot offset another case missing this limit.
Show the range, number of pairs at or above 2×, worst case and median
across cases alongside the aggregate. Investigate borderline results in
fresh balanced runs. Aim to narrow the gaps by removing work from the
slow cases. Keep ratios below one in the score. See the [individual
diagnoses](native-workloads.md#individual-awfy-diagnoses).

Score the ordinary release JIT with normal collection and supported
reload semantics, using the declared script overflow policy. Record any
required-entry or diagnostic configuration separately. Keep fixed-image
optimizations and the hot-reload path distinguishable. A benchmark-only
backend, a skipped required check or an interpreted script body disqualifies
a native result. Retain failed and unsupported rows as open evidence.

### Hot reload acceptance

These targets replace the earlier 1.10× current-code reload screen in
this migration. NA00 freezes the matched workloads and sampling protocol.
NA07 must meet the synchronous JIT rows. NA09 includes native JIT
resumes. [LA performance objectives](llvm-aot.md#performance-objectives)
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
  cursor progress through reload. Recheck [W2](native-workloads.md#w2-route-b-integration)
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

Use the [pinned implementation studies](../review/jit.md#reference-mechanisms-and-adaptation)
and record new evidence at its decision point. Go's register assignment,
spill ownership and stack maps inform handoff. Kagari uses the embedding
thread's stack. HotSpot C2's allocation and scalar replacement inform
NA04–NA05. Kagari must respect its own nonmoving page layout, precise
faults and retained bindings. Cranelift and LLVM supply lowering and physical
metadata. Runtime owns publication, resource admission, Host safety and
cleanup. No OSR, speculative deoptimization or collector replacement is
required. Explicit value structs are available but cannot replace shared
objects in a scored program.
