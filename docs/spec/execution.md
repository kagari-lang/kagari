# Kagari Execution Model

Checked source lowers to verified MIR, then to the Compact executable. The
Bytecode verifier checks the whole word stream and its typed banks, call windows,
layout tables, Native imports, initialization recipes, debug origins and retained
publication demands. Runtime links the verified product to independently sealed
providers. The same linked program can be driven by independent actors. See
[bytecode](bytecode.md) and [module activation](module-activation.md).

## Common executable contract

Expressions and call arguments evaluate left to right and once. Captured target
bases, addresses and values preserve their checked access and lifetime. A
mutation publishes only at its commit point. A later trap, callback, cancellation
or result publication failure preserves completed effects. Partial work releases
its roots, frame suffix and any scoped borrow. See
[value evaluation](value-semantics.md#evaluation-and-assignment) and
[failure semantics](failure-semantics.md#modification-guarantees).

Operations preserve exact numeric width and the
[script overflow policy](value-semantics.md#explicit-integer-arithmetic).
Watchdog cancellation, heap pressure and execution storage limits have
distinct failures. Operations do not charge a logical instruction or mutation tariff.
Cancellation across a callback or resumed continuation releases only the owned
execution and borrow scope.

### Allocation-driven collection

Runtime checks GC pressure only before managed allocation or backing growth, with
all live inputs, intermediates and execution edges rooted and conflicting payload
loans ended. The allocation owner establishes this boundary; low-level allocators
and root registration never collect. The same rule covers VM aggregates, Host
proxies, Futures, Tasks, parked state, structured composition and Native wrappers
and backing storage. Copying or registering an existing reference is not a GC
checkpoint. Loops, calls and `Return*` do not query heap pressure or collect by
themselves; an allocation performed by a callee still uses its allocation boundary.

An actor that executes new string literals acquires backing leases even
when no script object is allocated. When adopting a different publication,
the idle actor runs a [synchronous full collection](runtime.md#collection-pressure-and-failure)
if new literal leases since the last literal sweep have reached the young
collection threshold. A Minor alone keeps these leases. Adoption collects
before decoding arguments, with registered handles, statics and parked
computations still rooted.
Shared immutable text does not count against a per-actor managed heap
limit. Neither an individual literal load nor an unchanged entry is a
collection boundary. For example, repeatedly replacing a function that
returns one unique string cannot keep every previous result alive just
because it allocates no script objects.

Unlimited heap quota preserves the `upcoming_tail_bytes() == 0` fast path. Zero is
an admission estimate, not permission to skip pacing: the allocation boundary
still calls `collection_due_for(0)`. Bounded quotas retain checked allocation and
peak backing-growth admission. See the [heap pressure check](../../crates/kagari-runtime/src/vm.rs)
and [heap accounting](../../crates/kagari-runtime/src/heap.rs).

For example, if an allocation creates an object that becomes unreachable before a
pure arithmetic loop, the loop and its eventual return do not trigger collection.
Garbage left after the last allocation may remain until a later allocating
boundary actually collects, or until heap destruction. Native finalizers have no
prompt-execution guarantee during pure computation; cancellation checkpoints do
not provide one either.

### Opt-in execution cancellation

**Execution cancellation lets a host stop runaway execution.** It does not
identify infinite loops, preempt individual operations or guarantee a maximum
response time. A host or watchdog requests cancellation; execution observes it
cooperatively. Without the feature, a running script need not observe the request.

The sole effective Cargo execution policy is `kagari-exec`'s
[`abi::native_call::EXECUTION_CANCELLATION`](../../crates/kagari-exec/src/abi/native_call.rs).
The `cancellation` feature is off by default and is forwarded through the SDK,
Runtime, compiler, Std and codegen crates to that shared policy.

- **Script:** when enabled, calls and taken backward transfers check the token
  in the interpreter, JIT and AOT. This covers recursion and loops without
  proving which terminate. A fused loop checks only on a taken edge. A separate
  `JumpBack` to a lower word PC still checks, even on a source-level loop exit.
- **Native:** a loop that can run indefinitely without reaching a Script check
  must provide its own cooperative check on the repeating path. A provider
  must arrange cancellation or a timeout for potentially indefinite waits;
  the VM cannot interrupt a blocked Rust callback.
- **Finite work:** operations that make progress over a fixed input without
  callbacks or indefinite waits may finish before cancellation is observed.
  A large copy, UTF-8 validation or finite JSON parse needs no poll per byte,
  element or chunk. Script callbacks still follow the ordinary call rules.
  No additional checkpoint is required just because the input is large.

For example, a request during an in-place shift may be observed after the edit
publishes its new length. Do not interrupt a [commit](failure-semantics.md#modification-guarantees)
or roll it back to service the request. A request is not an observed failure:
the next applicable checkpoint or terminal arbitration may report cancellation
with completed effects intact. Allocation and GC are not cancellation points
merely because they manage memory.

This policy does not disable `kagari-base::CancellationToken`. Compilation and
explicit provider token checks remain active, as do Host ingress/lifecycle checks,
queued/waiting cancellation and retirement, scope retirement and terminal result
arbitration. An observed nested execution failure remains sticky even when a
provider returns success. Host borrowing, owner/generation validation, roots and
heap, execution storage and native stack limits remain enforced in both modes. Host ingress
or lifecycle code may therefore reject cancelled work even in a default-off build;
this is not a guarantee that active pure computation can be interrupted.

`Opcode::Poll` is permanently retired; its tag is not reused and other opcodes
are not renumbered. Verified bytecode is cancellation-mode neutral: both modes use
the same call/back-edge operations, not different Poll-bearing products.
`Return*` has no automatic cancellation or GC check. Lifecycle arbitration before
terminal publication is separate from executing Return and can still reject an
otherwise successful result.

Cargo features are additive. Any dependency enabling `cancellation` enables the
shared policy for that resolved Exec instance; a consumer cannot turn it off with
its own `--no-default-features`. Verify default-off behavior and generated-code
absence of automatic checks with an independent consumer outside workspace/dev
feature unification. A workspace `--all-targets` build is not evidence of a
zero-check default path.

The [Web manifest](../../crates/kagari-web/Cargo.toml) leaves `cancellation`
off by default for both source and artifact-only products. Opting in forwards
the feature to Runtime, Std and the SDK when present. Both modes retain
compilation and queued or waiting task cancellation. A Worker executing an
infinite loop cannot process its own cancellation message in either mode.
Playground Stop/Reset terminate and replace the Worker.

With both `wasm-backend` and `cancellation`, a cross-origin isolated
Worker can register a separate SharedArrayBuffer on an installed actor.
A nonzero first byte requests cancellation at execution polls. The VM
and banked Wasm sample the same byte into the active token. Generated
loops dereference the token flag. Runtime calls own their own polls.
The script heap and Rust linear memory stay unshared.

### Scalar self-tail replacement

The implementation can reuse the current frame for a verified self-tail call.
Replacement preserves the identity and argument evaluation, publishes the
outgoing values in the required order, and observes the call boundary's
feature-controlled cancellation and code selection rules. Other live code owners, roots and parked
activations keep their exact contexts.

### Optimized synchronous calls

[Direct calls and substitutions](jit.md#runtime-abi-and-safepoints)
preserve target selection, cancellation points and fault origins.
The host limits actual [execution storage](security.md#execution-control)
in bytes. There is no fixed number of Script calls. Charge actual Scratch
storage, including Runtime windows, leases and Guard records. A private
JIT call does not reserve a VM frame. Check permission and machine stack
headroom independently before entering the callee's prologue. Backends and
optimizations can therefore reach different recursion depths within the
same limits.

At a synchronous Runtime operation the youngest JIT activation uses the VM
ingress slot. Scratch exposes its roots; exact return-site maps expose live
roots in suspended machine callers. Keep every suspended segment available
for collection and Script stack capture through reentry. A nested drive
owns its reply and cleanup scope, not its caller's. No machine stack survives
suspension. Each stop ends when its synchronous callback exits, including
on failure or unwind. A cleanup panic terminates generated execution before
it can publish a result or resume the caller.

A failed speculative check can discard only private work. Preserve completed
effects and the evaluated call arguments. A backend choice cannot restart a
running activation or change the selected version. Record the faulting
operation before releasing its selection or unwinding its scope. A self-tail
restart belongs to the activation that restarted. A trap or cancellation
inside an inlined child does not inherit its caller's tail-elision flag.

### Semantic origins

Verified executable locations use a word PC. A prefix and its extension words
belong to one operation. Faults and debugger state use the checked operation
origin even when multiple source operations share a transport or have a specialized
opcode. Source text can be stripped while preserving the identity, source ranges
and verification needed to interpret these origins.

## Bytecode artifact format

The `.kbc` v2 artifact carries a bounded Compact executable and, optionally, an
exact source package bound to its manifest. On-disk words are `CompactOp(u32)`
values. Verification checks the entire executable, even when a consumer asks to
inspect or run one entry. The attachment does not grant executable authority or
change executable identity. See [artifact format](artifacts.md) and
[offline validation](artifacts.md#offline-disassembly-validation).

## Native and optional compiled execution

Installed Native declarations link through exact checked signatures,
substitutions, storage, effects and callable witnesses. An ordinary call from a
Native callback selects the current checked implementation. A reference receiver
or value from another actor fails its owner checks. Dynamic loans end before
conflicting GC or nested access. Host state and Host loans remain outside the
script heap.

The optional [codegen backend](codegen-backend.md) projects verified Compact entry
operations. Admission checks the exported identity, ABI, supported carriers,
operation origins and safepoints before calling generated code. Native failures
keep the corresponding interpreter trap and cancellation semantics. Unsupported
entries can be selected for interpreter execution before native entry. A partly
executed generated body is never restarted through another backend.

## Futures and scope admission

Calling an async function or closure evaluates the receiver and arguments
once, left to right, and constructs a cold `Future<T>`. An async block
constructs one directly. Capture, conversion and allocation can fail now;
the body or registered Native producer starts only when driven. Discarding
an unstarted computation does not run it. A Future belongs to one actor.
The first await or successful admission claims it for one execution. A new
claim through any alias traps, even after completion; resuming the same
await is not a new claim. Capturing a Future alone does not claim it.

The registered [Core method](../../library/core/core/task.kgr)
`TaskScope.spawn<T>(self, future: Future<T>) -> Result<Task<T>, SpawnError>`
accepts an evaluated Script, Endpoint or structured composition Future.
Unlike [host admission](embedding-api.md#host-task-scopes), Script `spawn`
can claim an Endpoint directly. A synchronous handler can call
`scope.spawn(work(id))` or pass `async { ... }`. Passing `work` or
`async || ...` would pass a callable instead. Only one Future layer is driven.

- Authenticate the actor and scope and validate the Future's output and
  claim state. Check [retention](host-interop.md#external-host-access-and-scope)
  and reserve task, result and readiness state before committing. Do not
  run the body inline. Rejection leaves no runnable task and does not
  consume a cold input or undo effects of evaluating it.
- `ScopeClosed`, `CapacityExceeded` and `DispatchUnavailable` report a
  closed scope, unavailable scheduling capacity and unavailable dispatch,
  respectively. Invalid authority, illegal retention, execution cancellation
  and managed heap failures are not ordinary `SpawnError` values.
- Once admitted, the task belongs to the selected scope, even after its
  handler returns or traps. A nested spawn is independent of the invoking
  task. Dropping the script handle does not cancel it. Execution failures
  after admission belong to the task, not to the admission result.

## Owned interpreter driving

`Runtime::call`, `call_callback` and `run_entry` drive synchronous entries.
`NativeCtx::call_callback` instead runs a nested synchronous suffix. The
outer roots and suspended native stack maps remain live during argument
conversion, execution and result conversion. Terminal failure arbitration
covers all three steps. `submit` runs
the selected factory once and queues its Future if admitted. `start_entry` queues
the selected entry itself. Neither admission runs the queued body.
`drive_ready` drains the ready FIFO until no task is ready. A task runs until
completion, failure or an unfinished Future or Task await. Ordinary calls, loop back
edges and already-ready awaits do not yield or snapshot the stack. There is no
transfer budget or budgeted drive API, and no automatic CPU fairness between
tasks or structured branches. A nonterminating ready task can keep a drive from
returning. With `cancellation` enabled, another execution agent can request
cooperative interruption through the token or an armed watchdog; default-off
active execution has no such guarantee. Hosts needing a hard stop must use an
external isolation boundary.

A detached completion producer can publish a value or failure and wake a waiting
driver. The producer's completion state does not itself run script or mutate
actor-owned objects. Automatic cancellation follows the effective Cargo policy;
GC remains allocation-driven. Neither mechanism creates a scheduling slice, and
Return is not a checkpoint for either mechanism.

A parked continuation retains its selected executable, required state,
cancellation context and await provenance. Root the pending operand even
when its local is dead after the await. Validate the owning actor on resume
and initialize the destination exactly once on success, before continuing.
A synchronous mutation guard prohibits even an immediately ready await.
No frame borrow, prepared write, scoped Host loan or unfinished synchronous
callback can cross suspension. Host reentry uses an isolated frame suffix
and protects outer roots and loans. See [suspension data](bytecode.md#current-suspension-data).

## Task results and cancellation

Both `Future<T>.await` and `Task<T>.await` yield `T`, without a new Result
layer. A Task supports multiple waiters and repeated awaits. Its cached
result preserves shared object identity. Terminal execution releases frames,
waits and admission capacity independently of reachable results or reports.

If A waits on Task B, A does not own B. Cancelling A detaches
its wait; B and other waiters continue. If B traps or is cancelled, current
and later waiters terminate with the original failure class and provenance,
without running the continuation. A business `Err` is data. Reject self-waits
and transitive cycles before parking, including paths through owned branches.

Cancellation is a request. Queued work must not start once cancellation is
observed. Waiting work must wake for cleanup without a remote reply. Active
execution follows the [cooperative policy](#opt-in-execution-cancellation).
A queued producer reply is not yet an execution outcome. Cancellation can
win before the driver consumes either a success or a failure reply. At the
terminal transition, observed cancellation can discard unpublished success
but cannot replace an error already determined by execution. A committed
outcome never changes. Cleanup releases owned waits and roots without
running script or reversing external effects.

## Public frame access

Observers receive verified executable locations and scoped debug inspection at
observable points. A debugger may step or inspect an actor's parked target subject
to its frame and source availability. Replacing the observer changes the recipient
of later events, including events from an older retained body. Inspection observes
the retained body's identifiers and source anchors and cannot install code, change
borrow authority or bypass visibility.

## Structured two-input composition

[`join` and `try_join`](builtins.md#structured-future-combinators) construct
a cold Future. Starting the pair transfers both distinct inputs together,
not one before validating the other. Queuing a top-level pair reserves the
parent and its immediate branches together. Each branch drives one layer.
Results retain input order regardless of completion order.

`join` treats business errors as data. `try_join` selects the first observed
`Err`, preserving its payload and closing the sibling before publishing.
Execution failure or parent cancellation also retires owned descendants,
not independent Tasks they await. A CPU-bound first branch can delay the
other indefinitely: an unstarted branch cannot report failure or cancel
its peer. See [actor driving and reporting](embedding-api.md#driving-a-long-running-actor).
