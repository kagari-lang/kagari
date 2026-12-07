# Kagari Execution Model

This document specifies the execution strategy for Kagari.

The execution pipeline supports:

- strongly typed scripting
- GC-backed runtime
- host interop
- reflection
- hot reload
- a bytecode-first implementation strategy

Backend abstraction rules are defined in [codegen-backend.md](codegen-backend.md).
Bytecode rules are defined in [bytecode.md](bytecode.md).
Module execution rules are defined in [modules.md](modules.md).

## Design Goals

- make bytecode interpretation the primary semantic execution model
- support precompiled bytecode artifacts for faster loading and distribution
- support optional JIT compilation without making it the semantic authority
- avoid coupling the execution strategy directly to AST structures
- keep runtime services shared across interpreter and optional JIT backends

## Execution Strategy

The execution strategy is:

1. assemble a complete source snapshot from user, bundled core/alloc and selected provider documents
2. parse, lower, resolve and check ordinary HIR declarations and callable applications
3. lower checked facts to concrete, verified MIR
4. lower verified MIR to bytecode and portable executable contracts
5. validate and link the complete program, then execute bytecode in a VM

This makes the bytecode VM the main semantic backend.

Bytecode is a verified, distributable execution target, with observable behavior
defined by the common executable contract below.

## Native standard calls

Engine and host native calls retain distinct provider contracts. Each engine import
carries its selected declaration, concrete signature, substitutions, bounds and
protocol witnesses; validation and execution need no source-analysis dependency.
Required methods select a checked script/native/host implementation before execution.
No public standard algorithm is expanded into a second compiler implementation.

Direct native calls share existing Rust helpers. Resumable calls retain explicit
roots and continuations on the active execution frames, release dynamic borrows
before callbacks, and preserve each original logical operation's charge. Native,
script and nested native callbacks share cancellation, sticky termination and
execution-space accounting. Native/Rust-stack admission is separately guarded;
see [execution control](security.md#execution-control). Core iterator adapters are ordinary Script objects and closures. They retain
cursor progress and callback selections; ordinary calls inside those bodies
still select current implementations.

Storage mutations preserve their commit point: preparation failures publish no
partial update; an already committed update remains visible if a later charge,
callback or return-value publication fails. Unit-returning required mutations charge
storage work and Unit publication separately. Cleanup releases only the current
session/frame suffix and its guards, leaving completed side effects intact. JIT
unsupported decisions fall back before entry and never restart partially executed code.

## Why Bytecode-First Fits Kagari

Kagari is not a minimal native-only systems language.
The language model emphasizes:

- embeddability
- host interop
- reflection
- cancellation and execution phase
- hot reload

These features all benefit from a stable runtime and VM layer.

Native AOT and JIT are backend layers; they do not define language semantics.

## Implementation Status

The repository contains bytecode-first implementation components:

- `crates/kagari-bytecode/src/lib.rs`
- `crates/kagari-mir/src/lib.rs`
- `crates/kagari-runtime/src/lib.rs`
- `crates/kagari-runtime/src/backend.rs`
- `crates/kagari-codegen-cranelift/src/lib.rs`

These components are part of the bytecode-first execution model.
The Cranelift backend is optional and must preserve interpreter-visible behavior through the `CodegenBackend` boundary.

## Execution Tiers

Kagari has multiple execution tiers:

### Tier 0: Interpreter

The interpreter is the primary execution engine.

Responsibilities:

- define the concrete semantics of bytecode
- provide the first correct implementation of call frames
- integrate host interop and borrow guards
- integrate declared interface checks
- integrate reflection and type metadata
- integrate hot reload and module epochs

This is the most important tier for correctness.

### Tier 1: Baseline JIT

The first JIT tier is a baseline function compiler.

Responsibilities:

- compile eligible functions from verified MIR and explicit ABI/link descriptions
- preserve interpreter semantics
- reduce interpreter dispatch overhead
- continue using shared runtime helpers for complex operations

This tier avoids speculative optimization.

### Tier 2: Optimizing JIT

An optimizing JIT is an optional backend tier for workloads that justify it.

Responsibilities:

- inlining
- specialization
- improved register allocation
- reduced helper calls
- guarded fast paths

This tier is optional.

## Common executable contract

Verified MIR and carried ABI facts define the shared executable contract. Bytecode
is the interpreter target. Source-backed JIT uses optional in-memory verified MIR
paired with bytecode lowered from that same MIR. `.kbc` artifacts contain bytecode
and metadata, not MIR; ordinary artifact execution still uses the interpreter.

This means:

- interpreter behavior follows the verified bytecode operations and metadata
- JIT compilation preserves effects, required safepoints, traps and value contracts
- runtime metadata attaches to modules, functions, and program points
- source analysis is absent from artifact loading and native preparation

Bytecode remains a distributable, verified execution product. Interpreter functions
use a checked u32 logical `Slot` namespace, explicit `parameter_slots` and a full
semantic projection distinct from physical representations. MIR retains semantic
locals/temporaries; native backends consume those verified MIR facts rather than
recovering them from bytecode slot placement. See [bytecode](bytecode.md#execution-model).

Observer events, per-instruction cancellation/GC checks and nonzero interpreter
slices consume the final verified executable's actual instructions. Deterministic
compiler selection may remove transport, choose an atomic direct destination, or
combine a control-only comparison with its branch. Runtime preparation remains
one-to-one with that final input. The verified scalar self-tail transfer described
below may retire its caller's terminal Return; other boundaries remain present.
Recompilation need not preserve internal PCs, event/cancellation ordinals or drive
counts. Required statement/call/loop states, left-to-right once-only evaluation,
trap order, completed side effects and success-only mutation commits remain intact.

For example, a selected `x = x + y` reads both homes and commits `x` only if checked
addition succeeds; overflow leaves its old value. A `PredicateBranch` applies
explicit Boolean polarity to its original comparison, with no published temporary
Boolean or ordered-inverse substitution that would change NaN behavior. Removed
micro-steps do not require synthetic pending-store/successor phases. Existing
call/await continuations still own suspension and once-only completion. There is
no general phase engine, execution charging or cancellation-policy change.

### Scalar self-tail replacement

The interpreter can reuse a frame for a verified
[self-tail candidate](bytecode.md#execution-model) when the activation's prepared
ordinary target is that exact executing body. All arguments finish evaluation
before admission. Their values/domains are checked before destructive writes;
prepared parallel moves preserve snapshots through permutations and repeated
sources. The transfer resets scalar initialization to parameter homes and starts
the selected body at PC zero. It keeps the same stack/source marks and parent
return destination, so eventual output is published to the parent once.

Replacement allocates no parameter pack, frame or root per iteration. It consumes
the ordinary Call boundary and retains cancellation, GC and bounded-slice checks
before the next body instruction. The retired caller's following Return is not
executed. It does not promise equal drive counts or exhaustion depth between
optimized and full-history modes. Scalar arithmetic/effects retain their original
order; this is no transformation of non-tail recursion into an accumulator.

Observation, active Native/Rust-stack reentry, lexical environments and uncommon
frame cleanup use the retained ordinary Call/Return path. Managed, mutual,
async and compiled tail transfers remain outside this first scope.
Ordinary current-target selection is bound for the uninterrupted activation.
After a genuine park/resume, existing call-link refresh recomputes self eligibility.
If the target differs, the old caller uses an ordinary call to the current body;
that new body's later eligible self calls can reuse its frame. There is no
per-iteration publication lookup or version check.

ExecutionFrame::tail_calls_elided, ErrorFrame::tail_calls_elided and
DebugFrame::tail_calls_elided report that earlier self-tail callers in the active
chain were replaced. This bounded Boolean does not count or reconstruct them;
omitted_frames still counts truncated physical trace entries. ErrorTrace display
marks such frames with `[self-tail callers elided]`. Argument/admission failures
retain the current caller; failures after replacement show the real surviving
body/origin. Enabling observation after replacement disables further reuse and
reports the existing marker. A host needing complete history must observe before
entry. Supported compiled products retain their existing unsupported-before-entry
fallback for script-call bodies; no compiled recursion/deoptimization is added.

### Semantic origins

Mandatory semantic origin IDs are separate from final PCs. Interpreter traces select
the actual origin of the selected instruction; native polls/traps carry their exact
MIR origin and runtime maps it to a final PC. Neither optional debugger stripping
nor source-free loading can erase this correspondence. See
[origin metadata](bytecode.md#executable-origins-and-final-pcs).

These are implemented contracts, independent of integrated performance acceptance.
BO04 performance remains blocked after the bounded diagnosis and runtime owner
repair; the [active plan](../bytecode-optimization-plan.md) owns the gate and remaining
scope. Documenting these current contracts does not claim full acceptance.

## Bytecode Artifact Format

Kagari's `.kbc` format is a precompiled bytecode artifact, not native code.

Use cases:

- faster startup than source recompilation
- module caching
- host distribution of script packages
- signing or integrity validation
- hot-reload comparisons

This matches the naming already documented in [README.md](../../README.md).

## AOT in the Near Term

The first form of AOT for Kagari is:

- ahead-of-time compilation from source to bytecode artifact

That means:

- source AOT to `.kbc`
- not native-code AOT as the primary path

This provides AOT loading and distribution benefits without making native code the semantic foundation.

## Native AOT

Native-code AOT is a backend option for selected deployment targets.

It is not the primary execution strategy.

Reasons:

- hot reload is harder
- host interop and borrow boundaries are harder to evolve
- reflection and dynamic metadata become more backend-sensitive
- development iteration slows down

Native AOT is a backend, not the initial execution foundation.

## JIT Preconditions

JIT is not primarily blocked by code generation.
It is blocked by semantic stabilization.

JIT depends on:

- a stable calling convention
- a stable value model
- a stable runtime helper ABI
- a stable GC and safepoint model
- a stable host interop boundary
- a stable module epoch and invalidation story

Until those pieces exist, JIT is implementation work without semantic authority.

## JIT Integration Hooks

JIT backends reuse the same runtime model through these hooks:

- typed IR that is independent from AST shape
- bytecode or IR with stable function and module identifiers
- explicit runtime helper calls for complex operations
- explicit function metadata
- explicit safepoint-aware call boundaries
- epoch-aware module and function invalidation

These hooks keep JIT backends from changing language semantics.

## Runtime Helper ABI

Operations that are difficult, effectful, or security-sensitive go through runtime helpers rather than being special-cased in only one backend.

Examples:

- allocation
- GC write barriers
- host calls
- typed host path access and mutation
- declared interface checks
- reflection access
- downcast checks
- interface dispatch helpers when needed

The interpreter and JIT backends share the same semantic authority.

## Function Metadata for JIT

The runtime and IR layers record function metadata such as:

- function id
- module id
- module epoch
- local layout
- parameter layout
- return convention
- effect flags
- safepoint metadata

This metadata also supports interpreter diagnostics, verification, and runtime bookkeeping.

## Instruction Effect Classification

Instructions and IR operations are classifiable by effect.

Effect flags:

- may allocate
- may trap
- may call host
- may trigger declared interface checks
- may suspend
- may become a safepoint

This classification is valuable for:

- interpreter bookkeeping
- verifier logic
- JIT lowering
- later optimization passes

## Baseline JIT Strategy

The first JIT step is:

- function-level baseline JIT

The implemented workflow explicitly prepares eligible functions through the SDK,
installs native products into a runtime and executes a prepared entry. The interpreter
handles unsupported cases before native entry. Execution counts/hotness, automatic
first-call preparation and entry-table tier switching are future scheduling work;
the current API does not implement those policies automatically.

## JIT Backend Style

A baseline JIT has these properties:

- direct lowering from verified MIR and explicit ABI/link descriptions
- minimal speculation
- no mandatory deoptimization support in the baseline tier
- heavy reuse of runtime helpers

This keeps the baseline JIT tier aligned with interpreter semantics.

## Cranelift-Like Backends

A Rust-friendly function compiler such as Cranelift fits Kagari's baseline JIT backend requirements.

This backend style provides:

- faster implementation than hand-written machine code emission
- cross-platform realism
- good fit for function-level code generation
- enough control to integrate runtime helper calls

Cranelift-style code generation is a backend choice, not a language-semantic commitment.

## GC and Safepoints

JIT design reserves space for GC integration even when GC is simple.

That means the backend model includes:

- safepoints
- root maps or stack maps
- call boundary metadata

The architecture includes this metadata even when the interpreter does not fully exploit it.

## Host Interop and JIT

Machine code must not bypass the host interop safety model.

In particular, JIT code must still respect:

- frame-scoped host borrows
- host call guards
- borrow kind checks
- declared interface checks
- no-escape invariants

JIT code calls shared runtime helpers at these boundaries unless a specialization is proven to preserve the same safety checks.

Host interop rules are defined in [host-interop.md](host-interop.md).

## Hot Reload and JIT

Hot reload means compiled code cannot be treated as permanently valid.

The model is:

- code cache entries are keyed by module id, epoch, and function id
- function entry points are indirected through a table
- reloading a module invalidates or replaces affected entries

This avoids direct patching of every call site.

## Deoptimization

The first JIT tier avoids requiring deoptimization.

This means:

- no heavy speculative assumptions
- no aggressive type specialization that requires rollback
- no dependence on tracing-JIT behavior

Deoptimization belongs to an optimizing JIT tier.

## v1 Execution Stack

The first execution stack is:

- source frontend
- typed IR
- bytecode lowering
- interpreter
- `.kbc` bytecode artifacts for caching and distribution

This validates the language and runtime design without making JIT part of the semantic foundation.

## Future Work

Future execution extensions include:

- richer bytecode metadata
- interpreter profiling counters
- broader native coverage and scheduling over the existing function cache
- physical GC maps and observer callbacks for additional native functions

Later backend experiments include:

- speculative specialization
- inlining-heavy optimizing JIT
- native AOT experiments

## Implementation Order

The incremental implementation order is:

1. strengthen typed IR and bytecode structure
2. define VM call frames and helper ABI clearly
3. define `.kbc` artifact boundaries
4. add module and function identifiers plus epochs
5. add instruction effect metadata
6. add profiling counters
7. add baseline JIT as an optional backend

This order keeps the interpreter as the semantic foundation while preserving JIT as an optional backend path.

## Owned interpreter driving

The backend VM exposes `start` and `drive` for verified script entries, including native-wait
resume bodies. Start validates and retains arguments without executing script. An `OwnedExecution` token contains
a checked session identity and retirement/cancellation notification state, not a
Runtime borrow. `drive` borrows the runtime for one exclusive activation and returns
`Runnable`, `Waiting` or `Complete(Result<RootedValue, RuntimeError>)`. Its nonzero
instruction slice is a scheduling interval; native calls remain cooperative and a slice may overrun
until all transient resources have left. Synchronous execute/reentry uses the same
frame store and interpreter without host-visible slice exits. The slice counts
actual final executable boundaries, not removed transport or semantic-origin count;
a closed managed handoff/cold transition does not consume a second instruction.
Actual waits are polled before checking slice exhaustion. Native completion protects
its result before a runnable exit and is not reinvoked on resume.

Independent roots retain their own frames, source banks, cancellation, code pins
and committed VM-byte accounts. Logical depth is diagnostic and restored for the
selected root, zero between activations. Changing slices cannot bypass VM-byte or
Native-stack guards. Complete execution identities check owner/index/generation;
retirement clears source edges before backing reuse. Independent executions need
no bank compaction or per-frame Window identity registry.

Iterator values stay rooted in parked frames, preserving provider-owned progress.
Runtime does not implement a universal container cursor or structural-write policy.
Mutation guards, live scoped Host values, Native borrows and synchronous reentry prevent a slice exit. Off-thread owner Drop
coalesces a retirement notice; the idle driver still validates each record before
release. A terminal owner requests no new retirement.
`drain_retired_executions`, the next owned start/drive or runtime destruction releases
the frames and roots. Host control wakers can be registered on the owner token.
Independent-root entry/drive during an activation is rejected; ordinary checked
synchronous reentry remains available and shares the active root.

Ready parking proves safety and consumes the activation in one runtime-owned
transition. An ordinary declined attempt keeps the activation runnable until a
safe boundary; an error preserves frames for diagnostics and cleanup, not continued
execution. No script execution, host callback, conversion or mutation separates a
successful proof from commit. The parked state is established before readiness
notification; successful slice exit does not prove the same graph again.

At `await`, the interpreter protects the awaitable before clearing dead managed
slots in the awaiting frame using verified liveness. Parking checks the actual
managed slots of **all** frames, including suspended callers, not just the
await instruction's operands. Nested frame/Host scopes and running Native entries
cannot park. A bounded, all-inline source with only its revision dependency needs
no payload walk. Otherwise the check visits frame ranges, local, queued and pending
value banks, execution dependencies and separately rooted queued callables or
Futures. It follows captured data, including shared cells, erased receivers and
private traced Native edges, but not a selected revision's statics. Visitation
is shared only within this check: a mutable alias can change what the next
parking attempt will find. A pending poll is not itself permission to park.
One current limit is the outstanding Native wait: submission drops its decoded
capture slots, but the wait keeps a separate cold-source root for result
conversion. The parking walk does not revisit receiver data reachable only
through that root's executable dependencies.

Retention is not ordinary heap storage. For example, `(player, 1)` with a
registry root can be captured, but is not an ordinary storable tuple. Replacing
`player` with a typed path view makes the tuple ineligible for capture or parking.
A Host type annotation alone cannot distinguish these values. Closure/Future
publication and capture-cell creation or replacement inspect the actual data:
a reachable path view, root with an active shared or unique loan, or Native
object under an operation guard fails admission. An unrelated outer loan does
not by itself forbid constructing a cold Future during synchronous reentry.
Retaining a root does not keep its registry entry live; subsequent access obeys
the [Host handle contract](host-interop.md#external-host-access-and-scope).

Native and script Future waits use this same driver. Source `async`/`.await` is
implemented through checked cold factories and resume bodies. Host Task scopes
and shared waits use the same driver. Script `scope.spawn(factory)` and `task.cancel()`
are ordinary registered methods using transactional admission and cooperative cancellation.

## Public frame access

`ExecutionFrame::read_slot(runtime, Slot)` returns a protected ValueView.
`FrameStack::write_slot(runtime, Slot, &ValueView)` and `copy_slot` own exclusive
mutation; `ExecutionFrame::jump_to(runtime, offset)` redirects control. These APIs
address the current final executable, not historical local/register namespaces
or PCs. They retain Runtime/session/source ownership,
bounds, heap identity and incoming representation/domain validation. Reuse guards
also distinguish a completed logical definition from an initialized physical alias.
Unavailable scalar inspection otherwise returns an inline Unit view; scalar
execution kernels reject uninitialized operands. Manual redirection never supplies
the normal-entry verifier's initialization proof.

Function-owned immutable reuse guards restrict external access to a reused slot's
logical lifetime. A physical initialization flag for an earlier alias does not
initialize a later logical value. At the lowest ordinal of a nonparameter lifetime,
reads require successful completion only when that instruction defines the slot
without reading its incoming value. A join may precede its defining predecessors
in instruction order; its live-in inputs are already initialized by verified CFG
execution. Explicit parameter homes retain admitted entry values.
Closed scalar operations may reuse an unnamed dying input's location for their
result at the same PC. They read all inputs before computation and publish the
result only after success. Before execution, the pending result cannot be written
through public frame access; manual drivers first fetch the operation. After a
successful write, the consumed input is unavailable at that PC. A trap preserves
the input and leaves the result unavailable. Named homes and parameters keep
closed interval endpoints; managed locations do not participate in this reuse.

Writes cannot overwrite another logical lifetime. `jump_to` admits declared
CFG arms and completed-current reexecution only with intact inputs. Reexecution
cannot recover an input overwritten by same-PC result reuse. Other side entries must not require
a reused nonparameter lifetime; entry-initialized parameters may be preserved only
while still in their lifetime. Defensive runtime reads remain necessary.

The frame keeps next-execution PC, executing/suspended PC, completed publication and
native origin separately. `instruction_offset()` reports the executing point when
present; `prepare_instruction()` clears that observation/completion/native state
only when the frame resumes. A suspended caller therefore stays at its call origin.
`next_instruction()` fetches and advances without executing an operation. Manual
drivers must execute fetched operations and apply their control flow before
advancing again; interval guards do not validate arbitrary fetch-and-skip histories.

Completion publication is owned by the successful operation: the closed-region
owner marks slice/safepoint/return completion while its frame is admitted; cold
constant/tuple transitions, field operations and fixed native operations publish
after their checked destination/mutation succeeds. A reused destination is then
readable at its defining PC even before successor-PC preparation. The outer region
wrapper does not reacquire the current frame solely to mark completion. No marker
is published for failed work, and this is not per-scalar-instruction phase tracking.

## Owned async execution

Source async functions, closures and blocks, Future/Task waits, structured composition
and host scope scheduling share the runtime-owned interpreter. Async blocks directly
create cold one-shot Futures with closure capture rules and a private resume body;
`return`/`?` target that body and loop control cannot cross it. No construct implicitly
flattens nested Future outputs. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

Runtime-owned execution records survive short driver activations. The driver
returns Runnable, Waiting or Complete, and completion endpoints only publish
readiness. Direct script/native Future await drives once in the current execution;
structured composition parks that execution and admits internal branch executions.
Task await waits for a scope-owned execution. Live cursor values remain in parked frames,
so ordinary for bodies can await without retaining collection borrows.
Rust borrows, mutation guards and synchronous reentry cannot cross suspension.

### Runtime scheduling

The SDK's `call_async` returns an exclusive borrowing `Call` whose poll drives the
shared bounded scheduler. `submit_async` returns a nonborrowing `PendingCall` whose
poll only receives results; the host must drive `Runtime::poll`. Both admit cold
invocations without running the factory and convert results in the original pinned
session before publishing them after cleanup. The scheduler also advances managed
scope Tasks and structured branches, without another interpreter or background thread.

An open idle Runtime polls Pending. `Runtime::close` synchronously stops admission
and retires local owners; clean closure polls Ready(Ok(())). Fatal cleanup faults
quarantine and drain remaining work. Dropping an unfinished Call synchronously retires
its invocation and structured descendants. Dropping/cancelling a PendingCall requests
cancellation for Runtime polling, close or destruction to finish. Independent scope
Tasks remain scope-owned. Managed Tasks retire admission records automatically;
bounded failure events do not retain successful outputs or gate slot reuse.
See [SDK calls and scheduling](embedding-api.md#typed-async-calls-scheduling-and-native-waits)
for exact API, context, Waker and scope contracts. Backend owner-token driving above
remains distinct from this facade.

### Structured two-input composition

`core::task::join` and `try_join` return cold, single-drive Futures; construction
starts neither operand. Awaiting parks the parent before the shared scheduler
admits the pair. Duplicate operand identities and already-consumed Futures fail;
pre-claim admission failure consumes neither operand (the outer composition has
already been consumed). Both operands are validated and local ownership/root and
dependency reservations succeed before an atomic pair claim. Claims never submit
providers or execute script. Each branch then drives exactly one Future layer.

Groups own two internal executions, not public Tasks, tickets or reports. They
share the scheduler's stable cooperative rotation and outer granted-quanta budget,
including bounded admission/control activations. Both IO operations can be pending
at once. A waiting left branch cannot hide a completed right branch. Results use
input order, not completion order; `join` treats Result values as ordinary outputs.
`try_join` selects the first observed Err and preserves its original optional
source/stack diagnostic metadata, including absence, while rebinding its success
type. The standard library interprets Result through checked declaration identities;
the scheduler knows only normal-output policy decisions and execution failures.

A selected result remains rooted while the group closes. Descendant groups retire
leaf-first, pending native consumers detach locally, and unused outputs/frames and
dependency edges are released before the parent can observe completion. Cleanup
does not wait for remote IO acknowledgement. Late completions are stale. Sticky
parent termination overrides a ready value, and cleanup faults quarantine the
runtime while continuing to drain siblings. Dropping/cancelling a parent cannot
leave owned branches running. Waiting on an external Task remains non-owning:
group exit removes the subscription but never cancels that shared Task.

Parent-to-branch edges and Task waits share one bounded cycle check. Runtime
`AsyncLimits.max_groups` and `max_group_depth` bound group count and ancestry;
exhaustion terminates execution rather than returning a library Err. Branches
own independent bounded execution storage and inherit deterministic inputs and
one shared RNG/host-call recording stream. Their admitted bodies and lexical type environments stay exact
across reload; ordinary calls within those bodies select current implementations. These contracts also apply to source-free artifacts; composition adds no
bytecode instruction or compiler-recognized Result behavior.

### Owned readiness and cancellation notifications

Owned execution readiness is a durable coalescing bit. Host wakers only request
scheduling; registering a waker rechecks existing readiness. Activation claims the
bit, a runnable slice republishes it, and terminal retirement/runtime destruction
invalidates it. The common cancellation token supports scoped weak wake
subscriptions. Owned execution registers such a subscription, so cancelling the
original host-supplied token wakes the control path as well as cancellation through
the owner handle. Registrations do not keep completed execution owners alive.

A bytecode Await stores the continuation destination in the session and advances
the PC once. A pending poll requires a fresh safety proof of post-poll state before
parking: an earlier admission check cannot authorize state changed by polling.
Waiting commit neither sets nor clears readiness, so an already racing completion/
cancellation wake remains durable. Its closed safety proof checks Runtime health and
already admitted termination, without consuming a newly signaled cancellation.
The next driver activation observes that cancellation before execution or accepting
a result. Missing or non-suspendable pending state is an
error, with the activation retained for diagnostics and cleanup. Subsequent driver
activations poll the existing operation, never claim the Future or submit again.
Successful conversion writes the checked destination and resumes at the saved PC.
Cancellation is checked before accepting or publishing the result.

Portable Await requires a Future or Task storage role, matching semantic input/output
slots and `EffectSet::may_suspend`. This flag marks a resume body, not a suspension
safety proof: the runtime also checks the complete active resource chain before
starting any await, including immediately completing operations. Ordinary calls
and ordinary closure construction cannot select a resume body; synchronous frame
entry and native backend installation reject it before entering its body. Owned
entry can drive it. MIR Await is lowered and encoded with the same type contract.
Both verifiers check definite initialization and live slots, including debug-visible
locals; cursor retention uses the same ordinary liveness and rooting rules.
Return/trap still unwinds owned leases. Live host capabilities cannot cross an
await; owned iteration resources can. The bytecode verifier derives bounded,
non-serializable await liveness. Runtime preparation maps it through physical slot
reuse, preserving a location if any logical alias is live. Dead managed slots are
discarded before the runtime resource check so unused values cannot falsely prevent
suspension or retain heap objects. Authored core declares `core::future::Future<T>`,
`core::task::Task<T>` and `core::task::TaskScope`. Runtime binds their built-in
storage against the verified core image, without optional libraries or source at
load time. The typed SDK facade uses this driver with or without source/native
features. Each owned execution has its own cancellation token. Cancelling the owner
terminates only that execution; the host-supplied context token forwards cancellation
to all executions started with it, without receiving local cancellation requests back.
These transitions do not add polling loops, thread preemption or cancellation of
another execution merely because it is being observed.
