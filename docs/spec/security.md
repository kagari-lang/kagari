# Installation Access and Execution Control

Kagari primarily embeds trusted scripts. The host chooses the native functions,
types, objects and services it installs. Installation determines available APIs;
an offline signature never supplies an executable implementation. Binding still
validates identity, complete signatures, layouts, effects and generation data.

There are no language profiles, per-execution function allowlists, general
capability bits or per-instruction CPU quotas. The CLI has no security profiles.
Debugger attachment and JIT selection are host tooling/backend decisions.

## Language and interface contracts

Member visibility, val/var, readonly views, declared reflection metadata and host
getters/setters remain enforced. These are static or runtime interface contracts,
not configurable permissions. Reflection cannot manufacture undeclared members,
bypass readonly fields or expose unrestricted Rust references. Host field and
method access preserves scoped borrows, no-escape, identity and lifetime checks.

[Publication](module-activation.md#publication-boundary) installs validated
executable metadata without executing the candidate. It runs no initializer
or Host callback and mutates no actor cell. An actor adopts a coherent selection on outer entry
or drive; synchronous reentry cannot change it mid-turn. Another actor need
not be idle. A scope handle, wake notification or completion endpoint gives
no authority to publish code, access the heap or extend a Host loan.

## Execution control

The SDK exposes execution storage through `RuntimeLimits`. Its
`max_stack_bytes` field defaults to 8 MiB and bounds the committed capacities
of [Scratch](../../crates/kagari-runtime/src/vm/scratch.rs), including the
scalar and reference banks, frame records, retained code leases and guard
cleanup records. Synchronous reentry shares this storage. Even an empty
materialized frame needs a record. Inlining uses no extra Scratch.
The managed heap enforces `max_heap_bytes` against [occupied storage](runtime.md#gc-heap),
including slot rounding. For example, a 36-byte layout in a 48-byte slot
requires 48 bytes even with a finite limit. The fixed empty/ASCII table is
shared outside this limit; range, UTF-8, cancellation and reentry checks still
apply. Neither limit bounds
arbitrary Rust callback state or process RSS. Exceeding the execution
storage limit reports `StackOverflow`. Allocator failure within the limit
reports `AllocationFailure`.

Generated code needs a separate pre-entry bound on the embedding thread's
machine stack. Unknown or insufficient headroom prevents entry. The
[Runtime](../../crates/kagari-runtime/src/vm/jit.rs) reserves room for
the target and its helpers. Synchronous Host reentry also checks a
[separate Rust nesting guard](../../crates/kagari-runtime/src/vm/reentry.rs).
Hosts remain responsible for adequate thread stacks and their own callback
recursion. Machine stack exhaustion reports `StackOverflow` with a distinct
Native admission reason.

[Host conversions](embedding-api.md) have independent limits.
Nested calls, Native callbacks and synchronous reentry share the root token
and sticky termination state. A handler cannot swallow an observed termination,
stack exhaustion or allocation failure and resume that root. Cleanup releases
frame roots, borrow leases and generation retention. A fresh root can execute
after cleanup; explicit admission checks reject reused cancelled tokens.

The default-off `cancellation` Cargo feature lets hosts stop runaway Script
execution cooperatively. Native loops that can run indefinitely outside VM
checks must cooperate; finite primitives need no polling interval. Hosts must
bound input and resource use independently of cancellation. Prepared Host field writes check
between preparation and guarded commit when enabled; commit itself neither
checks cancellation nor reenters. Explicit provider token checks and task
lifecycle cancellation remain independent. Neither mode can forcibly preempt a
blocking Rust callback or guarantee a wall-time bound. See
[execution cancellation](execution.md#opt-in-execution-cancellation).

## Retained validation

Static typing, verified bytecode/native contracts, bounds and overflow checks,
GC roots, ownership, borrow validity, exact computation retention and invariant-failure
quarantine remain required. Structural decode and compiler work limits protect
analysis and artifact validation; they are independent of execution control.
GC occupancy and call/module counts serve collection and lifecycle diagnostics.
Optional tracing owns observation; there are no always-updated instruction,
cumulative-allocation, host-call or reflection quota counters.

Hosts own service admission, IO deadlines, rate limiting and isolation for
untrusted code. Kagari does not promise hard preemption, process isolation or
per-script CPU/memory guarantees. See [runtime](runtime.md),
[failure semantics](failure-semantics.md) and the
[execution contract](execution.md).
