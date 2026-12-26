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
The actor watchdog, heap pressure and execution storage limits have distinct
failures. Operations do not charge a logical instruction or mutation tariff.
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

[IP15](../interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
is the single implementation and validation owner for this contract.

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
in bytes. There is no fixed number of Script calls. Eliminated calls
use no additional Scratch. A pending call must have room for its PC,
eventual frame and live bank contents. Bound machine stack separately
before entry. Backends and optimizations can therefore reach different
recursion depths within the same limits.

A failed speculative check can discard only private work. Preserve
completed effects and the evaluated call arguments.
Publish the complete pending root and frame chain before collection,
reentry or failure inspection. A backend choice cannot restart a
running activation or change the selected version.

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

## Owned interpreter driving

`Runtime::call` and `run_entry` drive synchronous entries. `submit` and
`start_entry` admit owned invocations that progress through the actor's driver.
`drive_ready` drains the ready FIFO until no task is ready. A task runs until
completion, failure or an unfinished Future await. Ordinary calls, loop back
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

A parked continuation belongs to a real unfinished await and retains only its
selected executable and live state. The awaited operand remains rooted independently
of its local's continuation liveness. It preserves the cancellation token and
relevant producer or await provenance.
Resumption validates the continuation's actor domain. Host reentry is synchronous
and opens an isolated nested frame suffix while protecting outer roots and loans.

## Public frame access

Observers receive verified executable locations and scoped debug inspection at
observable points. A debugger may step or inspect an actor's parked target subject
to its frame and source availability. Replacing the observer changes the recipient
of later events, including events from an older retained body. Inspection observes
the retained body's identifiers and source anchors and cannot install code, change
borrow authority or bypass visibility.

## Structured two-input composition

`join` and `try_join` claim input Futures as one operation. Their results retain
left/right input order independently of completion order. An observed early failure or
cancellation releases or cancels work according to its ownership and drains the
corresponding continuations. Branches cooperate at unfinished awaits: a CPU-bound
first branch can delay starting another branch, and an unstarted branch cannot
report a failure or cancel its peer. A waiter on a shared Task can cancel its own wait
while the independently owned producer and other waiters remain live.

Failed tasks expose their cached producer failure and bounded crossed await
locations. The bounded actor event queue reports unhandled failures, releases
capacity when consumed, and records queue exhaustion without silently dropping
its ownership obligations. Scope completion follows the same cancellation and
root cleanup rules. See [typed async embedding](embedding-api.md#typed-async-calls-scheduling-and-native-waits).
