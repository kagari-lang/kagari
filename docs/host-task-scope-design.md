# Host Task Scopes and Actor Dispatch

A synchronous script handler can admit independent async business work and return
before it starts. A host-owned Task scope controls that work's lifetime; the shared
Runtime scheduler executes it only when the host calls `drive_ready()` or
`drive_observed(observer)`. An Actor mailbox is one integration, not a language
or VM dependency.

[Async execution](async-execution-design.md) owns Future/Task semantics, suspension
safety and native completion. The [embedding contract](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)
owns exact SDK admission, driving and cleanup APIs. The SDK driving section below
reflects [IP14 await-only driving](interpreter-performance-plan.md#ip14--await-only-driving-in-progress);
other historical design sketches are not replacement API contracts.
[IP15](interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
is the single owner for allocation-driven GC and opt-in execution cancellation;
this document adds no separate implementation queue.

## Script admission

This earlier factory-admission sketch is retained as design context, not as a
current API example. Current scope admission accepts an already-created cold
Future; the [embedding contract](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)
owns that surface. The SDK driving section below uses the implemented Runtime API.

```text
fn handle(tasks: TaskScope, id: i32) -> bool {
    match tasks.spawn(async || query_and_apply(id).await) {
        Ok(_) => true,
        Err(_) => false,
    }
}
```

`TaskScope.spawn<T>(fn() -> Future<T>) -> Result<Task<T>, SpawnError>` is an
ordinary registered `core::task` method. Callable coercions accept async closures,
ordinary Future-producing closures, user `Fn` implementations and generic forwarding.
`|| async { query_and_apply(id).await }` is also a factory; a bare async block is a
Future, not a callable, and cannot be passed directly to spawn.

Admission validates runtime/scope identity, callable/capture contracts and the
execution phase, reserves bounded ownership/readiness state, then publishes the
Task without invoking its factory. First scheduled activation invokes that factory
once and drives exactly one returned Future layer. A later factory or execution
failure is a Task outcome, not a failed admission. Reusing a factory creates another
execution; it does not restart Futures already captured by that factory.

`SpawnError::{ScopeClosed, CapacityExceeded, DispatchUnavailable}` describes
admission rejection. Forged/foreign capabilities, unsafe captures and prohibited
candidate execution are traps or host API errors. A terminated caller cannot turn
cancellation into an ordinary spawn Err. Failed admission leaves no hidden runnable
Task; prior argument/handler effects are not rolled back.

## Ownership model

| Value or owner | Contract |
| --- | --- |
| Cold Future | Runtime-local, one-shot computation retaining captures and pinned code; creation starts no body or IO |
| Host `TaskScope` | `scope.close(&mut runtime)` retires active work on its actor; drop requests cancellation |
| `TaskScopeRoot` | Rooted capability from `scope.handle(&mut runtime)`; does not keep a closed/dropped owner open or grant driver access |
| Script `Task<T>` | Shared observation/cancellation handle; dropping it does not cancel admitted work |
| Runtime scheduler | Owns readiness, execution selection, terminal retirement and bounded failure events |
| Host Waker | Requests another host turn; carries no authority to access the heap or execute script |
| Native completion endpoint | Publishes owned typed result data for a checked operation identity |

Successfully admitted Tasks survive handler return or a later handler trap. Nested
spawns belong to their explicitly selected scope, not to the spawning invocation.
By contrast, `join`/`try_join` own internal branch executions: parent termination
closes those branches. A branch waiting on a shared Task removes only its subscription
on cancellation, never the Task. See [structured composition](spec/execution.md#structured-two-input-composition).

Task await returns T or propagates execution failure/cancellation, without adding an
outer Result. Business Err remains ordinary data. Repeated/multiple awaits observe
the cached outcome with ordinary shared-object aliasing. Terminal frames, IO state
and admission slots retire independently of retained Task handles.

## SDK setup and host driving

Create an actor with `program.runtime(Default::default())`, then use:

- `runtime.task_scope()` to create a host-owned `TaskScope`, and
  `scope.handle(&mut runtime)?` for its script-facing `TaskScopeRoot`.
- `program.bind::<(TaskScopeRoot,), R>(name)` to bind a synchronous handler;
  pass the rooted scope as an ordinary typed argument. The outer tuple is the
  argument list.
- `runtime.call_with_cancel(handler, (&scope_handle,), cancel)` for that handler.
- `runtime.drive_ready()` on a tick or host notification to advance queued work,
  or `runtime.drive_observed(observer)` for the same policy with observation.
- `runtime.set_task_waker(waker)` to arm a one-shot host notification before
  sleeping; registration rechecks already queued readiness.

The [runnable async_tasks host](../crates/kagari/examples/async_tasks/host.rs)
implements this sequence, including a capacity-one coalescing mailbox and two
independent native providers. Its artifact consumer needs no source frontend.

Both drive APIs drain the shared ready FIFO across managed Tasks, submitted
invocations and structured branches. `DriveStatus::Idle` means no active work
remains, not that Runtime is closed; `Waiting` means work is parked with nothing
currently ready. A racing wake can leave `Runnable` work for another drive.
Individual invocation results/errors are read from task outcomes; managed script
Task failures become events rather than failing an unrelated invocation.

Only an unfinished Await parks a running chain. Loops, ordinary calls and ready
awaits continue without a quantum or automatic CPU fairness. Observation/step
matching is not a pause mechanism. The default-off
[`cancellation` feature](spec/execution.md#opt-in-execution-cancellation) enables
cooperative interruption, not a hard deadline. Neither cancellation nor
allocation-driven GC creates a scheduling slice.
J07 allows eligible synchronous JIT calls during unobserved drives in JIT
installations. Async resumes, whole observed drives and AOT scheduling remain
interpreted; synchronous reentry inherits that capability. No native suspension,
`yield_now` or shared-memory browser cancellation is added. Web explicitly enables
cancellation for Runtime and Std in both source and artifact-only products, and
for the SDK when present. That cannot make a same-Worker message preempt an infinite
loop. Playground Stop/Reset still terminate and replace the Worker instead of
waiting for it to process a message.

An Actor can interleave business messages with notifications that request another
drive, but a CPU-bound drive does not yield periodically to that mailbox. Re-arm
its one-shot Waker before waiting for messages and preserve durable notification
delivery. A full capacity-one mailbox may coalesce a duplicate wake because a turn
is already requested. Waker cannot report channel disconnection: the application
must detect loss of its driver and close owned scopes or drop Runtime rather than
silently discard the only notification. Runtime stores readiness/result data;
the mailbox is not result storage. Completion threads never resume script.

For a typed async request, bind with `program.bind_async::<A, R>(name)` and call
`runtime.submit_with_cancel(function, arguments, cancel)?`. Submission evaluates the factory
once and queues its cold Future; it does not run the resume body. The returned
`Task<R>` exposes `outcome()` and `cancel()` but does not drive Runtime. Alternatively,
`create_future` returns an unqueued Future for `scope.spawn(&mut runtime, &future)`.
`start_entry(cancel)` admits an entry without running it and returns an `EntryTask`.
Drive explicitly, then inspect `task.outcome()` and `outcome.result()`; actor
idleness is not the result of any particular invocation. There is no
`Runtime::poll`, `call_async`, `submit_async`, borrowed driving `Call` or implicit
background executor. A Rust async adapter must arrange the same explicit driving
and wake lifecycle.

## Completion, reporting and shutdown

Native producers reserve a result slot before submission. Immediate/deferred
completion stores owned host data and notifies readiness; the exclusive driver
claims it once and converts it under retained type/session authority. Duplicate
or late completion cannot restart an operation. Operation identities include
runtime ownership and slot generations; reincarnated scopes cannot accept old work.

`runtime.take_task_event() -> Option<TaskEvent>` drains detached managed-Task
failures:

- `TaskEvent::Failed` carries task/scope identities, spawn origin and `TaskFailure`,
  including cancellation cause and original dependency-failure provenance.
- `TaskEvent::Suppressed { count }` reports overflow after buffered failures drain.

Failures observed by script waiters are still reported. This is not an unhandled-error
detector. Business Err is a successful output, not a failure event. There is no success
result stream here: retain a script Task or use typed invocation results when the host
needs output. Ignoring events never blocks terminal retirement or admission-slot reuse.

`scope.close(&mut runtime)` rejects further admission and synchronously retires
active work in that scope on its owning actor, without running script bodies or
waiting for remote cancellation acknowledgement. Dropping the scope owner instead
requests cancellation; continue driving or drop Runtime for cleanup. Retained
capabilities cannot reopen the scope, and completed result values remain available.
There is no separate `runtime.close()` or `scope.is_closed()` SDK API.

`Task::cancel()` requests cancellation through driving; dropping its result handle
alone is not cancellation. Dropping an `EntryTask` requests cancellation, not
synchronous cleanup. These actions do not cancel independent scope Tasks. Remote
effects already completed are not rolled back. Playground Worker termination is a
separate host boundary and promises neither destructor execution nor delivery of
unsent output.

## Threading, policy and reload

Runtime is Send and not Sync. It may move between workers outside active synchronous
borrow scopes, but one heap always has one exclusive execution domain. IO services
may run elsewhere and publish owned results. Task scopes do not transfer captured
values between runtimes or provide script threads.

Installed API, borrow, ownership and resource checks remain mandatory. Scope
close still retires owned work at its serialized lifecycle boundary in both
cancellation modes; it cannot force a nonterminating active drive to return.
Cancellation can discard an unpublished success without replacing a provider
failure. Return itself is not a cancellation check; [native Return PC handoff](spec/jit.md#runtime-abi-and-safepoints)
keeps the location available for terminal arbitration.

Async bookkeeping limits bound admission/storage; they are not instruction charging
or heap quotas. Hosts own aggregate IO concurrency, admission rates and deadlines;
a hard stop needs external isolation. Ordinary nested awaits and structured branches
retain parent execution controls; independent Tasks use their scope's context.

Cold Futures, admitted factories and parked frames retain their selected bodies and
matching type environments. Compatible reload does not cancel or retarget those
computations. Ordinary named typed handles and calls from resumed bodies instead
select current implementations without rebinding; see the
[publication contract](spec/module-activation.md#live-installations-and-call-selection).
Shared mutable state may change while execution is parked, so business logic must
revalidate assumptions on resumption. Suspended executions are not migrated or
serialized by publication.

## Backend integration boundary

The SDK delegates to the private VM driver for the same checked admission,
ready FIFO, await continuation and retirement paths. There is no parallel public
manual-scope dispatcher or sliced-execution driver to integrate. Host adapters
should use the Runtime APIs above rather than reproduce execution or cleanup.
The [Runtime architecture](architecture/runtime.md) owns those implementation
boundaries.
