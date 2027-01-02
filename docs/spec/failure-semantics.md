# Failure and Side Effects

Failure stops the affected execution. Cleanup releases its resources but does
not undo completed effects. A returned business error is a value.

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

`core::panic::assert_approx_eq(left: f64, right: f64, abs: f64, rel: f64)`
requires finite nonnegative tolerances. Invalid tolerances trap even for equal
operands. Exact equality includes same-sign infinities and both signed zeros.
NaN never compares equal. Otherwise both operands must be finite and their
absolute difference must not exceed `abs` or their difference relative to
the larger magnitude must not exceed `rel`. The Std `approx_eq` methods use
the same rule at the receiver width. A failed assertion uses the ordinary
assertion reporting path.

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
nearest function, closure or async block, reusing the failed value for an identical carrier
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

On a trap or termination, retire the affected frames, temporary roots,
provider leases and borrow guards even when cancellation has been requested.
Do not run Script to perform cleanup. Invalid or conflicting Host loans must
not invoke the target. A synchronous [Host reentry](host-interop.md#function-registration)
unwinds its own frame suffix and restores access to the caller. A callback
can handle an ordinary nested trap. It cannot discard a [terminal failure](../../crates/kagari-runtime/src/vm/reentry.rs)
such as cancellation, stack exhaustion or a heap limit, reenter successfully
or return success for the same execution. [Native exit](../../crates/kagari-runtime/src/vm/native.rs)
checks the recorded failure and applicable cancellation before accepting a
provider result or error. A fresh call does not inherit a prior execution's
termination; an already cancelled token is still cancelled.

Keep invalid handles and ordinary execution failures distinct from broken
engine invariants. Never resume an invalid frame, synthesize a return for a
missing terminator or treat an inconsistent layout as business data. An
ordinary failure does not by itself quarantine an actor. A [Native finalizer
panic](runtime.md#collection-pressure-and-failure) requires mandatory cleanup
and quarantine. Rust panic recovery is not a transaction mechanism.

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

For one store, check the target, value, access and arithmetic before writing.
An invalidated target or a failed RHS prevents that store, not earlier effects
of evaluating the receiver, index or RHS. See [assignment order](value-semantics.md#evaluation-and-assignment).
During ordinary execution, including observation with `drive_observed`, Script
[cancellation](execution.md#opt-in-execution-cancellation) is cooperative.
When enabled, Script checks occur at calls and taken backward transfers, not
between the stores of a valid commit. A request does not interrupt or undo it.

**Collections.** Validate growth before publishing new contents. In ordinary
execution, including cooperative cancellation, a failed reserve or rebuild
preserves the original contents and cursor revision. Cancellation at an
[interactive debugger stop](debugger.md#actor-control) can instead unwind
between individual stores. Runtime safety and cleanup still hold, but Script
multi-field updates are not transactional at arbitrary instruction boundaries.
Retained capacity and storage awaiting reclamation still count against managed
limits. Clearing or truncating does not promise immediate release. Follow
[allocation boundaries](execution.md#allocation-driven-collection) and
[heap accounting](runtime.md#collection-pressure-and-failure); exhaustion
is not a missing element or a business error.

Returning `Option` does not imply a common commit point:

- [Vec](../../library/std/std/collections/sequence/vec.kgr) `pop` and `remove`,
  and [deque](../../library/std/std/collections/sequence/deque.kgr) pops, keep
  the item live, update storage, length and revision, then construct `Some`.
  Failure after removal does not restore the element.
- [HashMap](../../library/std/std/collections/hash.kgr) prepares `Some` of the
  old value before erasing or replacing a matching entry. Failure preparing
  that value skips the edit. A later failure delivering an already computed
  result does not reverse a commit. Neither rule requires a heap allocation
  for every `Some`.

[Sorting, retention and deduplication](collection-access.md#foundation-algorithms)
are not atomic. Vec sorting preserves the original multiset on failure but may
change order. Completed removals and callback effects survive a later trap.
Custom container writes can leave partial progress. Release guards on all exits.

**Host fields.** A [prepared setter](host-interop.md#host-field-reads-and-writes)
requires a live writable receiver and checked input. The [Host store](../../crates/kagari-runtime/src/host/store.rs)
reserves exclusive access, prepares an owned action using shared access to
the payload and checks cancellation when enabled before committing under
unique access. Preparation must not modify the target or reenter. Dropping an
uncommitted action releases its reservations. Commit must not reenter, run
Script, allocate through Runtime, collect or perform fallible work. No implicit
getter, write log or rollback is supplied.

External database writes, network messages, and other irreversible effects belong
to explicit host APIs or host transactions. Custom host functions may partially
succeed only under an explicitly documented result contract. Whole-call atomicity
requires a host-owned transaction; Kagari does not infer or emulate one.

## Acceptance examples

- Deducting gold and then failing to grant an item retains the deduction.
- An out-of-bounds array replacement leaves the array unchanged by that store.
- A Host setter preparation failure or cancellation before commit does not publish
  the prepared field update.
- A nested trap releases the inner execution resources without losing the caller’s roots.
- Reentry shares the outer version, cancellation state and execution storage budget.

## Async outcomes

See [task results and cancellation](execution.md#task-results-and-cancellation)
for admission, wait ownership and terminal arbitration.

Await returns T, without an implicit Result wrapper. Business Err is an ordinary
value; cancellation, traps and resource exhaustion terminate the waiting execution
with their original class and provenance. Cancelling a waiter detaches it without
cancelling its target; a target termination propagates to its waiters. Task
self/transitive dependency cycles trap before parking. One driver terminal
transition decides cancellation versus completion; queued payload is not success.

[Async diagnostics](error-reporting.md#async-terminal-reporting) distinguish
the reporting task from the original failed task. A dependent wait must not
rewrite the producer's cached result or another waiter's trace. Retire waits,
frames and roots even if a Host cleanup hook fails. A late completion cannot
revive retired execution or replace a published outcome. See the
[completion transport contract](host-interop.md#completion-transport-foundation).
