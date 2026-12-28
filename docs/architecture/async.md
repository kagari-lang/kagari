# Async Script and Native Execution

A Future is work to drive once. A Task is a shared view of work already
admitted. Each actor has one exclusive driver; other actors and external
services can run concurrently. Start with the [script](../../crates/kagari/examples/async_tasks/script.kgr)
and [host](../../crates/kagari/examples/async_tasks/host.rs) of the two-service
example. This guide connects the language, executable and embedding contracts.

## Spawn input contract

The [Core declaration](../../library/core/core/task.kgr) takes a `Future<T>`,
not a function. For example, a synchronous handler can submit a request:

```text
use core::task::{SpawnError, Task, TaskScope};

async fn answer(id: i32) -> i32 { id + 1 }

fn handle(scope: TaskScope, id: i32) -> Result<Task<i32>, SpawnError> {
    scope.spawn(answer(id))
}
```

The handler evaluates `answer(id)` now. Even a closed scope sees the effects
of argument evaluation. Success claims the Future but does not add one to
`id` inside the handler. The actor does that when it dispatches the work.
See [admission and ownership](../spec/execution.md#futures-and-scope-admission)
and [driving and shutdown](../spec/embedding-api.md#driving-a-long-running-actor).

| Input expression | What happens before admission |
| --- | --- |
| `answer(id)` | Evaluate the argument and construct the cold computation. |
| `async { answer(id).await }` | Capture now; call `answer` only when the block runs. |
| `async { answer(id) }` | Construct a Future whose output is itself a Future. Spawn does not flatten it. |
| `make()` where `make: fn() -> Future<i32>` | Call the factory now. `make` alone is not a Future. |

An ordinary `|| answer(id)` and `async || answer(id).await` can have the
same [callable type](../spec/traits.md#async-callable-contract). The former
executes its synchronous body when called; the latter only captures inputs
for its body. Both must be called before passing their results to `spawn`.
Neither a contextual type nor a nested async expression makes an ordinary
callback suspendable. See [async syntax](../spec/syntax.md#async-syntax).

```text
var count = 0;
val next = async || { count += 1; count };
val first = next();
val second = next();
```

The calls leave `count` at zero. Driving `first` and then `second` yields
1 and 2: separate activations share the writable capture. Conversely, two
calls to `async || pending.await` capture the **same** `pending`. If it is
a Future, the second claim fails. Use a Task to share a result, or create
fresh work inside the body. For two parent-owned branches use
[`join` or `try_join`](../spec/builtins.md#structured-future-combinators).

## Executable contracts

Source compilation and independent artifact loading meet at the
[Compact async contract](../spec/bytecode.md#async-execution-contract).
Follow one `request().await?` through these checks:

1. **Construct.** Resolve the installed nominal `Future<T>` or `Task<T>`
   role by declaration and exact application, not spelling or an `await`
   member. A Script factory uses `MakeFuture` with initialized captures and
   arguments for a private, local resume body returning `T`. An async block
   constructs this value directly. An ordinary call cannot enter the resume
   body. A [Native producer](../spec/host-interop.md#native-async-producers)
   instead snapshots owned inputs under the checked provider contract.
2. **Await.** Only a resume body can await. Evaluate the operand once.
   Check its role, output and destination, clean outgoing windows and
   resource state. Derive [suspension data](../spec/bytecode.md#current-suspension-data)
   from the final control flow, independently of source lowering. Neither
   a producer's safety flag nor an actor ID belongs in the artifact.
3. **Wait if necessary.** An unfinished await can park the chain. The VM
   checks actual [reachable Host state](../spec/host-interop.md#external-host-access-and-scope),
   including aliases changed since capture. It roots the pending operand
   separately from the locals needed after resume. A debugger's demand for
   the previous destination is not a program read of the new result.
4. **Resume.** The [driver](runtime.md#owned-task-driving)
   converts a reply on the actor, commits the whole output once and only
   then advances. `?` applies to that value. A failed await never executes
   the continuation. A [publication](../spec/module-activation.md#async-activation)
   can change the next ordinary call, not the selected resume body.

A parked `for` loop retains a traced cursor and its source, not a storage
borrow. The [library cursor tests](../../crates/kagari-stdlib/src/tests/execution/library_collections/async_cursor.rs)
contrast visible element replacement with a structural edit that invalidates
the next read. Resuming does not repeat `iter`, earlier `next` calls or
completed writes. Custom iterators own their consistency rules. Await is
not a transaction; recheck business assumptions before applying a reply.

## Failure and cancellation

For `Task<Result<T, E>>`, an `Err(e)` is a cached successful output. No
stack is captured just for returning or propagating it. A trap in an error
conversion is an execution failure at that conversion. A waiter cancelled
before consuming the result cannot continue, even if the producer finished.
Compare [directional cancellation](../spec/execution.md#task-results-and-cancellation)
with [structured cleanup](../spec/execution.md#structured-two-input-composition).

A failed Task retains the original execution error, source task and recorded
cancellation cause. Each dependent extends its own [causal prefix](../../crates/kagari-runtime/src/vm/async_failure.rs)
from the producer outward, up to 32 spawn/await sites with a separate omitted
count. This is not a snapshot of one synchronous stack. See the
[diagnostic tests](../../crates/kagari/src/engine/tests/async_diagnostics.rs)
and [source-free completion tests](../../crates/kagari/tests/async_execution.rs).
