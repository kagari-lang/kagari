# Failure and Side Effects

This is the authoritative v1 failure contract. Execution cleanup is not business
rollback. A failed call stops further execution but preserves completed effects.

## Explicit script failures

Core `panic(message)`, failed assertions (including the `_with` forms), and
extraction of the wrong Option or Result variant stop the current execution.
The SDK reports `ScriptPanic`, `AssertionFailed` and `WrongVariant` respectively.
Identify the requesting Script frame outside the Core helper when available.
A stripped or tail-elided frame has no invented source location. Keep up to
4096 UTF-8 bytes of diagnostic text on a character boundary so a failure
does not retain an arbitrary Script string after cleanup.

`core::panic::todo() -> !` marks unfinished code. `core::panic::unreachable() -> !`
marks a branch excluded by a program invariant. Both use `panic`, reporting
`ScriptPanic` with `not yet implemented` and `entered unreachable code`
respectively. Neither permits the optimizer to assume the call cannot be reached.

Assertions remain active in Release. Evaluate operands once in source order
and compare once using PartialEq. A failed comparison does not format
operands implicitly. `assert_with`, `assert_eq_with` and `assert_ne_with`
take a final `message: fn() -> String`. Ordinary argument evaluation includes
the callback expression. Invoke its body once on failure and never on success.
Use the returned text as the `AssertionFailed` diagnostic. A trap during
comparison or message construction remains the original trap.

`unwrap` and `expect` return the Some or Ok payload. `unwrap_err`
and `expect_err` return the Err payload. Expect messages are eager. No implicit
payload formatting or logging occurs. Completed effects and normal trap
cleanup follow the same rules as other execution failures.

## Business-value propagation

`Err(e)` is a normal return value, not an execution failure. It has no implicit
origin, backtrace or diagnostic. A script can explicitly save
[`std::debug::Backtrace`](error-reporting.md#explicit-script-backtraces) in its
payload. A host can inspect the [typed entry payload](embedding-api.md#entry-results)
or [capture the active stack](embedding-api.md#error-and-diagnostic-model) during
a Native call. Neither operation attaches metadata to the value.

Standard Core Option and Result `?` evaluates the operand once and tests it
directly. `Some` and `Ok` yield their payload. `None` and `Err` return from the
nearest function or closure, reusing the failed value for an identical carrier
or constructing the failure at the target type otherwise. Changing only the
success type runs no conversion. If the error type changes, the selected `From`
runs once on `Err`, before construction. A trap there remains a trap at the
conversion, not a returned `Err`.

Propagation does not roll back completed effects, catch traps or clear root
termination. Normal return releases the frame's roots and host resources.
See [Option and Result](builtins.md#option-and-result) for constructors and
matching and [propagation protocols](builtins.md#propagation-protocols) for
custom carriers. An Error/cause protocol is deferred.

## Failure classes

- Business rejection is an ordinary Result value that scripts can handle.
- Bounds errors, checked overflow, and invalid handles trap the current root call.
- Cancellation and resource exhaustion terminate the root call; ordinary Result
  handling cannot swallow them or clear root termination through reentry.
- An internal invariant failure makes recovery unsupported; isolate or discard
  the affected runtime rather than presenting it as an ordinary business error.

Ordinary traps and termination release frames, host leases,
temporary roots, and reentry state. Cleanup does not poll cancellation or resume
script execution. Owned native waits may invoke their bounded cancellation hooks
and destroy host-owned payloads, wakers and hook captures under the
[completion cleanup contract](host-interop.md#completion-transport-foundation).
The runtime may be reused after ordinary failure cleanup, but a cleanup invariant
failure quarantines it. Completed business mutations remain present. Rust panic
recovery is not a transaction mechanism.

The approved foundation collection algorithms likewise provide no operation-wide
transaction. Sort, reverse, retain and dedup propagate callback, receiver and
cancellation failures while preserving valid storage and completed effects.
Vec sorting retains every original element, but may change their order;
custom container writes may leave partial progress. This does not relax individual
write validation or the separate Host field and reload publication contracts.
The [collection contract](collection-access.md) defines these mutation guarantees.

Frame scopes share one session-owned stack. Each scope unwinds only its own suffix
on failure, preserving suspended callers that may handle an ordinary nested trap.
Frame roots and call counters are released after cancellation and quarantine too.
Invalid frame slots, mutation through a suspended scope and out-of-order scope
destruction are engine invariant failures and quarantine the runtime.
Missing linked function, module or Host field slots and unsupported verified call targets
also indicate broken execution state, not recoverable script traps. Quarantine
still unwinds frames and releases their roots and execution storage for reuse.
Candidate access to any static cell is an execution-phase violation, including
Ready cells and indirect or host-reentrant access. It leaves the runtime usable
and the active entry unchanged; publication does not grant candidate execution
permission to read shared state.
Holding a mutable module-instance borrow across another runtime entry violates
the execution ownership contract; the second entry reports an engine fault and
quarantines without a Rust borrow panic.
An invalid reference in registered or module-state GC roots is likewise an
engine invariant failure: collection quarantines the runtime instead of
reporting a recoverable script trap.
The loader rejects bytecode functions that can fall through their final
instruction. Reaching the end of a verified function without a terminator is an
engine fault and quarantines the runtime rather than synthesizing a `Unit` return.
Host resource scopes apply the same unconditional cleanup to temporary roots and
borrow leases. Rejected argument preparation releases prior leases before returning;
expired/foreign tokens and borrow conflicts never invoke the target callback.
Quarantine and termination forbid new borrowing while still permitting guard Drop.

Candidate execution and ordinary calls release their version retention, frames,
temporary roots, and host resources on failure, including after quarantine.

## Static initialization failures

[Lazy static activation](module-activation.md#lazy-static-activation) distinguishes
failure to admit an attempt from failure after it starts. Admission failure before
the transition to Initializing leaves the cell Uninitialized. After that
transition, a trap, cancellation, stack exhaustion, observer/GC failure or dropped
execution stack must leave the cell Failed, never stranded Initializing. A
successful result is rooted through frame retirement and semantic validation
until the Ready commit.

Reentering an Initializing cell is an initialization cycle and poisons it
immediately. This includes indirect cycles and native callbacks that swallow the
reentry error: the outer initializer cannot subsequently commit success over the
poisoned cell. Dependencies that already completed remain Ready. Cleanup retires
all still-active initialization attempts without callbacks that resume script.

Failed cells retain a detached cause of at most 1024 UTF-8 bytes and an optional
origin span, not live frames or an executable recipe root. Later access reports
the retained initialization failure; it does not retry, reset the cell, or turn a
past cancellation into fresh session cancellation. Compatible reload does not
repair Failed cells or replace their recipes. A fresh installation has fresh cells.
Runtime quarantine, when required by the underlying failure, still takes precedence.

A business `Result::Err` returned by the initializer is an ordinary Ready value,
not Failed. Failure does not roll back completed host effects or mutations to
other cells/objects. For example, if A initializes B successfully and then traps,
A is Failed while B remains Ready. Static initialization is not a transaction over
all effects that occurred while computing its result.

## Modification guarantees

Standard container mutations validate the target, types,
declared access, arithmetic, and capacity before committing. Rejection
leaves the target's logical contents unchanged by that operation; backing-capacity
reservations have the separate accounting rule below. This does not undo effects of
evaluating the receiver, indexes, or RHS, nor earlier operations in the call.

Heap allocations and container growth validate types, checked logical occupancy
and capacity before publishing logical contents. A rejected new object publishes
neither its identity nor its charge. `HeapCharge` separates logical units from
retained backing bytes; checked storage transitions commit the charge for storage
actually retained, not merely the requested growth. A multi-step reserve can grow
one backing allocation and then fail at a later step. The operation publishes no
new entry, but keeps and charges the successfully reserved capacity. For example,
a hash insertion can retain extra table capacity without inserting its key.

Removal, clear and truncate reduce logical occupancy without necessarily releasing
backing capacity. Detached sequence edits keep the buffer charged through callback
failure and restoration. Sweep releases the runtime-recorded charge without
calling a provider's size hook again. Charge release does not
poll execution and still works after termination or quarantine. Sealed Task failure
publication likewise accounts its retained error message during cleanup; it grants
no permission for new execution or ordinary mutations. Accounting underflow is an
engine invariant failure, not a wrapping counter or business rejection.

These counters describe attributed occupancy/pressure, not cumulative allocations,
RSS or a heap quota. See [GC accounting](runtime.md#gc-heap) for byte coverage and
safepoint scheduling. Resource failure does not cause emergency collection inside
allocation or a scoped storage mutation.

Standard removals returning an Option prepare that result before removing the
entry. Result allocation failure leaves the entry present. Peak heap occupancy
includes the prepared result before the removed entry's units are released.
Resource exhaustion keeps its structured classification through builtins and
the VM; it does not become a script trap or a different resource limit.

A direct Host field write validates the receiver, new value and write authority,
then calls the [prepared setter](host-interop.md#host-field-reads-and-writes) under
a unique loan. Preparation can fail or do fallible work without changing the
target. The runtime protects its inputs across preparation and synchronous
reentry, polls for cancellation and sticky termination after preparation, and
revalidates the receiver before guarded commit. Dropping the uncommitted action
releases its reservations. No implicit getter, write log or dirty record accompanies
the operation.

Commit cannot execute script, mutate script heap storage, allocate through the
runtime, or collect. An unwinding panic or attempted reentry quarantines the
runtime, even if the action swallows the rejected nested operation. These return
EngineFault (embedding EngineInvariant), not a business Result or ordinary trap.
There is no promised target rollback after a broken commit invariant. Effects
already completed by evaluating the RHS or by earlier operations remain visible.

Cancellation and resource termination remain recorded for the active session and
cannot be swallowed to continue executing that root. `ResourceState` owns admission
of these failures: native conversion limits and frame preparation failures record
termination before returning, while native and VM boundaries admit propagated
errors before unwinding their frames. Constructing a detached error alone does not
terminate a session. Standalone conversion without an active session returns its
error without establishing root termination. Business-value admission rejection,
such as a rejected Task spawn, remains a value rather than resource termination.

Admission retains the first termination and its origin. For example, a host that
ignores a nested native output-conversion resource failure cannot make another
successful reentry or return success for that root. An ordinary Trap observer
failure cannot replace the recorded termination; EngineFault or quarantine still
takes precedence. Releasing the final session scope clears termination without
quarantining the runtime. New root calls use fresh execution state; a reused
cancelled token still rejects immediately. Commit actions do not poll cancellation; a request during a valid commit is
observed at a later poll, after the update has been published.

External database writes, network messages, and other irreversible effects belong
to explicit host APIs or host transactions. Custom host functions may partially
succeed only under an explicitly documented result contract. Whole-call atomicity
requires a host-owned transaction; Kagari does not infer or emulate one.

## Acceptance examples

- Deducting gold and then failing to grant an item retains the deduction.
- A failed array insertion leaves its target unchanged.
- A Host setter preparation failure or cancellation before commit does not publish
  the prepared field update.
- A trap during nested host reentry clears all execution resources exactly once.
- Reentry shares the outer version, cancellation state and execution storage budget.

## Async outcomes

Future/Task waiting, directional cancellation and Task failure provenance are
implemented. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

Await returns T, without an implicit Result wrapper. Business Err is an ordinary
value; cancellation, traps and resource exhaustion terminate the waiting execution
with their original class and provenance. Cancelling a waiter detaches it without
cancelling its target; a target termination propagates to its waiters. Task
self/transitive dependency cycles trap before parking. One driver terminal
transition decides cancellation versus completion; queued payload is not success.

Task reports identify the reported task separately from the originating failed task.
Dependent cancellation reports use Dependency while task_origin retains the initial
task's cause. Ordinary owned-root SDK errors also expose task_origin when awaiting a
failed Task. Traces preserve the original failure snapshot. A host waiter-wake panic
quarantines the runtime after terminal publication; it cannot rewrite a committed
producer outcome or restore its already retired execution. Guarded owned-session
retirement continues releasing waits, frames and roots after a host cleanup panic;
a retirement drain that discovers quarantine also drains the remaining inactive
owned sessions, including those whose handles the host retains. Runtime destruction
uses the same guarded path for standalone owners as well as Task-owned executions.
