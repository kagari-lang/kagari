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

Operations preserve exact numeric width, checked overflow and release behavior.
The interpreter checks cancellation cooperatively at loop polls, calls and
checkpoints of long Native operations. The actor watchdog, heap pressure and
call/scratch depth limits have distinct failures. Operations do not charge a
logical instruction or mutation tariff. Cancellation across a callback or resumed
continuation releases only the owned execution and borrow scope.

### Scalar self-tail replacement

The implementation can reuse the current frame for a verified self-tail call.
Replacement preserves the identity and argument evaluation, publishes the
outgoing values in the required order, and observes the call boundary's
cancellation and code selection rules. Other live code owners, roots and parked
activations keep their exact contexts.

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
returning; hosts use the cancellation token or an armed watchdog from another
execution agent when interruption is required.

A detached completion producer can publish a value or failure and wake a waiting
driver. The producer's completion state does not itself run script or mutate
actor-owned objects. Cancellation/GC checks remain at their execution checkpoints;
removing scheduling slices does not remove these checks.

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
