# 10 · Async, continuations, cancellation and scheduling

## Status and links

**Decision proposal, not a shipped budget or fairness guarantee.** Source baseline
`abde5a652`. [Overview](../architecture-overview.md) · [07 · Engine](execution-engine.md) ·
[07a · Storage](execution-data-model.md) · [Current driver](../../../architecture/runtime.md#owned-task-driving) ·
[Execution](../../../spec/execution.md#owned-interpreter-driving) · [Host API](../../../spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).

**Recommend one opt-in, dispatch-counted outer drive.** Retain drain semantics,
actor-local execution, durable tickets and registered roots independently of JIT.

## Goal and non-goals

Let editors check input between jobs and services retire one request without
cancelling shared work. Rust owns IO, deadlines, inbox pressure and shutdown.
`Runtime` is `Send`, not `Sync`: transfer only outside active loans. No concurrent
heap access, preemption, durable snapshots or rollback of external IO.

## Key decisions and invariants

### 1. Define the turn at the outer driver, not in dispatch

Today [`await_call`](../../../../crates/kagari-runtime/src/api/runtime/driving.rs) calls
`drive_ready()` **before** reading its own outcome. In FIFO `[A, B]`, A can
publish an answer and B then loop forever in the same Rust poll. An alias can
see A's success; the caller has not returned. A [Rust Waker](https://doc.rust-lang.org/std/task/struct.Waker.html)
requests another poll, not an interrupt. A budget of two still loses here.

**Candidate SDK:** `Runtime::drive_turn(&mut self, limit: NonZeroUsize)` returns
`Result<DriveStatus, ExecutionError>`. Manual, unobserved, no target handle or
stored credit. Route it and both drains through one [`Vm::drive`](../../../../crates/kagari-runtime/src/vm/driver.rs)
with a local `Drain | AtMost(NonZeroUsize)` stop policy. No change to
`drive_ready`, `drive_observed`, `drive_async`, `call_async` or their drop rules.

1. Take the [one-activation watchdog](../../../../crates/kagari-runtime/src/api/runtime.rs)
   even on an empty drive. Reject expiry; return Idle/Waiting without adoption
   if nothing is ready. Otherwise [adopt](../../../../crates/kagari-runtime/src/vm.rs)
   **once before pop**. Failure leaves work queued. Keep that revision and
   native publication cutoff through all slices, conversions and reentry.
   Fixed actors do not follow patches. An observed drain withholds JIT even
   from branches and callbacks; only Host Script roots get instruction events.
2. Check expiry before each pop. One successful FIFO pop costs one dispatch,
   including a cancelled item, branch, frameless parent or requeued ticket.
   Run to actual wait or terminal result. No charge for admission, ready await,
   inline Future entry, call, reentry, wake, GC or synchronous sibling cleanup.
   E.g. queued `join` with two immediately completing children can cost **four**:
   parent parks, left completes, right closes group, parent packs the result.
3. Sample expiry after the slice. If expired, interrupt it, finish cleanup and
   return drive error even at the limit. Otherwise commit the wait (§4) or
   retire and publish **before** stopping. Task faults are outcomes, not drive
   errors. Never cut through conversion, group closure or a mutation commit.
4. On limit or empty pop resample status: nonempty FIFO → `Runnable`, no active
   tasks → `Idle`, else `Waiting`. Not a promise about the next instant. Inspect
   outcomes independently, service inbox/shutdown, schedule another turn on
   `Runnable`; arm on `Waiting`. Even limit one cannot preempt B if it runs first.

**Observable difference.** A's Host callback publishes v2 during a v1 drive. B
already owns v1 `10 + helper()`. Draining gives 11 with helper v1 = 1. Splitting
after A permits [adoption](../../../spec/module-activation.md#live-installations-and-call-selection):
B gets 42 with helper v2 = 32, **not** its replacement body `return 100`.
`read_outcome_with_cancel` on success also calls `vm.admit`; decoding can fail
independently of the cached reply. Do not hide new turns inside a poll.
Reject target-priority dequeue and automatic yields at calls, backward edges,
allocation or repeated ready awaits. A voluntary Script yield needs a separate
verified suspension contract. A hard stop needs isolation.

### 2. Keep the scheduling graph private and admission transactional

Keep the lazy boxed `TaskRuntime` on `Vm`, not in the SDK or installation.
[`task`](../../../../crates/kagari-runtime/src/task.rs) owns cross-thread controls,
not phases. No actor pointer in a wake, Script policy in generic
[cancellation](../../../../crates/kagari-base/src/cancellation.rs) or new portable records.

| Actor-local owner | Contents and last use |
| --- | --- |
| `TaskRuntime` | Ready queue, scope authority, checked monotone IDs, task and group maps, bounded events. Count active tickets including provisional and running work, not map length. |
| `Task` | `Arc<Ticket>`, `TaskOwner`, transferable phase. Host: handle, optional membership, exact successful Return site through arbitration. Script: scope subscription, rooted Task, state and origin. Branch: group ID, input index, depth and group token. |
| `Phase` | `Entry(Selection)`, `Cold(slot, root)`, [Endpoint](../../../../crates/kagari-runtime/src/vm/driver/endpoint.rs) with optional registration, [Pair](../../../../crates/kagari-runtime/src/vm/driver/join/owned.rs) cold or waiting, or `Waiting(ParkedChain, ParkedWait)`. Only the last has inspectable suspended frames. |
| `JoinGroup` | Two branch IDs, two optional rooted outputs, policy, control, parent cancellation subscription. Group key is the first branch ID in a separate map, not ownership of that branch's result lifetime. |

**Reserve before claim.** `create_future` captures now; `submit` runs the factory
once; `start_entry` queues the selected entry itself. Receiver/argument effects
survive rejection. Authenticate actor, scope and exact output; validate cold
single-use inputs and retention. Host scope/submit reject direct Endpoints;
[Script spawn](../../../../crates/kagari-runtime/src/vm/driver/script.rs) accepts them,
prepares Task and `Ok` together and distinguishes `SpawnError` from faults.
One layer only. No body runs at admission. After success even a handler trap
or discarded handle leaves work with its scope, not the spawning task.

- Factor the existing `admit_with`, `admit_script` and [pair admission](../../../../crates/kagari-runtime/src/vm/driver/join.rs)
  rollback into a private `Reservation<N>` owning provisional tickets until
  commit. Preserve queue placement, including parent before branches; no pop
  during preparation. Reserve IDs, map/deque room, result roots, registrations
  and subscriptions; recheck applicable caller and scope cancellation. Drop on
  failure retires reservations, not cold inputs. Keep owner-specific error mapping.
- A queued pair needs parent **plus two** immediate tickets. Validate distinct
  operands and reserve both before either transfer. Register the parent before
  claims. Commit without allocation, collection or callbacks between transfers.
  A running await already has a ticket; a nested pair branch claims its outer
  layer now but expands only when driven. Failure then is not admission rollback.
- Today `drive` removes the running record. A callback can spawn into the freed
  capacity before reinsertion. For a no-allocation park commit, try
  `HashMap<TaskId, Option<Task>>`: take to `None`, release the map borrow, run
  locally, refill by ID or erase on terminal/unwind. No pointer across rehash.
  Keep the dispatch cleanup guard and running owner **outside** the map. Treat
  the marker as running, not a second wait or a missing producer. Require a
  spawn-at-capacity witness before changing storage; a marker is not a GC root.

**Two graphs.** For `try_join(fetch(), observe(shared))` cancel the sibling
before publishing the first observed business `Err`, not `shared`. `join` keeps
`Err` as data; both preserve input order on paired success. On execution failure
or parent cancellation recursively retire owned descendants, release unused
outputs and unsubscribe before group publication. Forward cancellation to a
running branch via its token, not by waiting for a parent dispatch. For cycles
walk **both** owning children and nonterminal Task waits; compare the running
waiter ID before map lookup. Reject self/back paths as `TaskWaitCycle`, not a
diamond, an already terminal dependency or an invalid initial producer.

### 3. Linearize wake, park and host sleep separately

Keep [`FutureWait`](../../../../crates/kagari-runtime/src/task.rs) as a one-shot latch
`Mutex<{ready, waiters: HashMap<identity, Weak<Ticket>>}>`. Register under the
same lock that sets ready and takes the waiters. Already signalled? Wake after
unlock. Otherwise own removal through `Registration`. A taken weak notification
can outlive detach. Use allocation identity retained by the weak reference, not
actor-local numeric IDs across actors. A shared signal has **no** registration
order guarantee: FIFO orders actual enqueues, not two waiters appending A and B.

[ReadyQueue](../../../../crates/kagari-runtime/src/task/ready.rs) owns `Mutex<Queue>`:
`VecDeque<Arc<Ticket>>`, active count, closed bit, one optional Host waker.
Ticket carries ID, weak queue and mutex state. Queue lock **then** ticket lock;
reserve one possible entry per active ticket at admission. No allocation on
requeue. No wait, publication or token lock around delivery.

| Event | Transition and responsibility |
| --- | --- |
| Admit / pop | Fresh → Queued at tail; pop head → Running. One exclusive actor owns the phase. |
| Wake | Idle → Queued at tail, take Host hint. Running → Notified only. Queued, Notified, Retired or closed → no new work. |
| Park | Reinstall complete phase and check lifecycle cancellation (§4). Running → Idle only without notice; Notified → Queued once behind intervening peers. Terminal instead discards the notification. |
| Retire | Unlink if queued, mark Retired, release one active credit exactly once. Old wake cannot target a later occupant. Never recycle a bare ID. |
| Arm / clear | Under queue lock recheck after Waiting; install/replace if empty, otherwise arrange immediate wake. Take before clearing. Invoke **and drop** displaced wakers outside locks. |

`Drive::schedule` self-wakes on Runnable; Waiting owns one hint until taken,
replaced or cleared. A [destructor can complete the producer](../../../../crates/kagari-runtime/src/api/tests/wake.rs).
[FFI](../ffi.md): post, never drive inline; retain userdata through delivery.
Coalesce only with a guaranteed turn; handle disconnection independently.

**Source question, not reproduced in Runtime.** `notify_host` catches wake but
implicitly drops the panic payload. If its destructor panics, `FutureWait::signal`
may skip a peer after taking the whole waiter set. Require separate unwind
boundaries for wake and displaced/cleared/closed hint destruction after unlock.
Use [`discard_panic`](../../../../crates/kagari-runtime/src/task.rs) on each failure:
catch payload disposal too, reclaim secondary strings, forget unknown secondary
payloads rather than risk another unwind. Continue fan-out, replacement delivery
and `Drive::drop` owned cancellation even if clearing fails. No abort recovery.

Borrow [Tokio 1.48's running/notified handshake](https://github.com/tokio-rs/tokio/blob/tokio-1.48.0/tokio/src/runtime/task/state.rs):
`transition_to_running` clears notification, a wake during poll records it,
`transition_to_idle` can return `OkNotified`. Do **not** import its packed
atomic refcount, multi-worker ownership or abort semantics. One actor installs
heap-bearing phases; the queue lock already orders removal and host registration.

### 4. Order cancellation by the decision it can still affect

**Source question, not reproduced in Runtime.** During `drive` the running Task
is absent. [`cancel_script_task`](../../../../crates/kagari-runtime/src/vm/driver/script.rs)
can set its own token without finding a ticket. With [automatic polls off](../../../../crates/kagari-runtime/src/vm.rs),
could self-cancel followed by an unresolved Task await leave it Idle forever?
**Require a lifecycle check** on every successfully prepared wait, not an
execution poll. After reinstall, before `ticket.park()`, check the task token
in both builds; if cancelled, notify the local running ticket. Next pop retires
before consuming a reply. Later requests still need durable ticket delivery;
a running map marker alone cannot wake anything. Never replace a determined fault.

| Boundary | Winner and cleanup |
| --- | --- |
| Detached transport | [Native producers](../../../spec/embedding-api.md#registering-asynchronous-native-functions) snapshot owned inputs. First drive takes `Start` under lock and invokes unlocked. During `Starting`, explicit publication beats later startup failure; endpoint drop marks abandonment until startup error or success decides. Publish before signal. Taking an owned reply leaves `Published(None)`, never an open slot. |
| Queued / waiting | Record request before notifying; no remote acknowledgement. Check before starting or consuming. A queued Host failure **can lose** to cancellation. Detach registration before retiring the last exclusive wait; Host string producers may still have cold peers, unlike worker strings. Task waiters never retire the producer. |
| Active | Keep [effective feature policy](../../../spec/execution.md#opt-in-execution-cancellation), including enabled call and taken-backedge checks, explicit provider and lifecycle checks in both builds. Neither Return nor GC adds an automatic poll. A blocked provider must cooperate. No interruption inside commit. |
| Watch expiry | [Link](../../../../crates/kagari-runtime/src/vm/watchdog.rs) only for this execution; durable groups follow the original task token. `interrupt` restores a parked phase for retirement, discards success at the saved site when available, preserves a determined error. Finish this dispatch, leave unrelated work queued. Late timer cannot poison the next turn. |
| Host / group publication | Under the publication mutex order cancel request against commit. Cancel may discard unpublished success, **not** a determined trap. Host uses selected Return, not entry; signal after unlock. Group output transfers once; Host aliases share a cached rooted outcome. |
| Script publication | Actor checks scope/token on success, stores the traced result edge before [`OnceLock` publication](../../../../crates/kagari-runtime/src/task/script.rs), then signals. Two waiters and a later reader see the same object. Keep original fault and cancellation cause, independent [32-site histories](../../../architecture/async.md#failure-and-cancellation), bounded [failure events](../../../../crates/kagari-runtime/src/vm/driver/events.rs) even if awaited, then suppressed count. Business `Err` is not a fault. |

`complete(99) → true` settles transport only. The receiver owns descriptors,
limits and rooted conversion. Later cancellation cannot rewrite a determined
conversion trap or revoke a published result.

`submit_with_cancel` covers admission, not the returned task. `call_async_with_cancel`
forwards throughout. Dropping a pending call or `EntryTask` requests cancellation;
dropping `drive_async` disarms only, dropping an ordinary handle does neither.
Scope drop requests cancellation; authenticated close blocks admission and retires
members synchronously, not cached results. On actor destruction close the queue,
detach tasks, abandon remaining groups and release task owners before actor data.
Share precedence tests, **not** one result type or a lock spanning heap cleanup.

### 5. Park a verified continuation, never a synchronous activation

1. [Await](../../../../crates/kagari-runtime/src/vm/futures.rs) rejects a guard or active
   initializer **before** claiming even ready inputs. A Script Future enters a
   child leaving its parent at Await; ready Tasks/Endpoints commit inline. Only
   unfinished work needs a wait. Scheduled Endpoints and pairs can park without
   frames: [DAP threads](../debugger.md) cannot infer a stack from a ticket.
   The [initializer construction check](../../../spec/module-activation.md#async-activation)
   remains outstanding; rejecting Await does not prove cold creation safe.
2. [Synchronous reentry](../../../../crates/kagari-runtime/src/vm/reentry.rs) is never a
   nested scheduler. Keep outer roots and loan reservations, check depth and Rust
   headroom, save VM ends, frames, images, floor and scoped roots. Under 07a also
   mark segment, shadow, capture and guard counts. Give the suffix its own sink;
   a wait crossing it fails `SuspensionUnavailable`. On return, trap or panic
   protect reply or origin, release suffix guards, fail abandoned initializers,
   restore marks and refresh bases. Never restore stale addresses. Sticky nested
   termination beats applicable cancellation then provider outcome. No callback,
   machine segment, prepared write, scoped loan or initializer crosses a park.
3. Check dependencies, then [capture](../../../../crates/kagari-runtime/src/vm/parking.rs)
   with running banks intact. Use final-CFG [C5](../../../spec/bytecode.md#async-execution-contract)
   per selected Await PC; reused destination ≠ same site. Kill old result for
   continuation, not pre-instruction Watch. Save exact `CallFrame + Selection`
   per frame, sparse `(absolute index, slot, watch_only)` including component
   homes, dense scalar prefix (full mapped extents), maximum and top bank ends.
   Root operand independently. Walk mandatory edges together; filter optional
   watches individually. Recheck [actual Host graphs](../../../../crates/kagari-runtime/src/vm/host.rs)
   after alias mutation. A forbidden live edge cannot become an unavailable watch.
4. Root a heap aggregate **only** for remaining edges. Register a simple wait or
   transfer the pair with parent registration. Keep slot, typed result and kind
   in `PendingAwait`; detach before retirement. On failure retain running
   origin, unwind provisional roots/waits and owned claims; no replay. On success
   the local phase owns all edges before Scratch release and map insertion.
5. Restore into empty Scratch after actor/authority checks. Reserve **maximum**
   ends, frame and lease counts under current limits; expose top ends, restore
   indexed refs, scalars and image indices. Keep parked protection through
   cancellation check, actor-side conversion and complete destination commit.
   Advance once, drop old phase before more instructions. Failure stays at Await;
   retain producer cause, output conversion stage and earlier effects. Use old
   body, literals, providers and types; ordinary calls use this turn's slots.

**Reject [H1/H2](../host-interop-and-async.md) as sufficient proofs.** During
capture and restore the task map lacks the chain. Adoption and `watch_parked`
can collect with empty running banks. A future direct tracer must visit queued,
parked **and in-transfer** owners on every collecting path. [Motion](managed-memory.md)
also needs writable indexed copies, cold slots and `PendingAwait.slot`, not just
a relocated aggregate. Keep registrations; no blanket type-only Host clearance.

**07 handoff for NA08.** Use a real VM boundary for a suspendable body, not
an ordinary private machine call. Index optional targets by retained binding,
Await ordinal and entry kind. A ready path can continue directly. For a pending
exit materialize the verified homes at Await and transfer the already evaluated
operand and wait state under protection before retiring the segment. No raw
return address. Runtime restores and commits once; select a post-commit block
at the successor or continue there in the VM on a pre-entry eligibility miss.
Never replay Await, reinterpret native exhaustion as a miss, or add a scheduler
field to every synchronous frame. No new `.kbc` spill map.

## Remaining steps and acceptance

1. **Independent model (`scheduler_turn.rs`).** Run
   `rustc --edition 2024 --test -D warnings benchmarks/tools/scheduler_turn.rs -o target/scheduler_turn_tests.exe`
   then `target/scheduler_turn_tests.exe --nocapture`. All 23,760 merges of seven
   actor steps, signal → delivery, cancel request → wake and peer wake agree at
   every prefix with the release-time and sleep oracle. Pre-park requests make
   cleanup eligible at park. Divergent schedules: missed wait check 5,544, lost
   latch 2,520, lost running wake 12,672, early enqueue 11,592, duplicate 11,256,
   blind arm 2,190, leaked hint 2,790, bare slot reuse 6,420. Separate witnesses:
   no-wake self-cancel with polls off/on, delayed cancellation wake, unwinding
   wake payload and displaced waker. Counts are not probabilities; spin is a
   sentinel. No Runtime, memory-order, GC, latency or general liveness proof.
2. **Before SDK change**, specify the opt-in boundary in Execution and Embedding.
   Extract one dispatch from the drain, not another loop in the SDK. Replay the
   model's split/drain, isolated spin, pair, cancellation and panic cases on Runtime.
   Force [capacity/Return races](../../../../crates/kagari-runtime/src/vm/driver/tests.rs),
   [shared waits/cycles](../../../../crates/kagari-runtime/src/vm/tests/async_execution/tasks.rs),
   [pair failure](../../../../crates/kagari/tests/async_facade/scheduling.rs), late replies,
   [nested growth and unwind](../../../../crates/kagari-runtime/src/vm/tests/native/reentry.rs).
   Require unchanged valid drain traces, peer delivery, exact faults, retirement
   and actor reuse. Resolve [reentry failures](../../../implementation-roadmap.md#known-failures-to-reconcile)
   first. Remove duplicate rollback branches only after fault injection.
3. **Scale separately.** At [C25](../../../review/runtime.md#scheduler-costs-c25) test
   255/256/257 admissions, two free for three tickets, pair depth 32/33. At 256
   queued members repeated `retain` visits 32,896 entries. Compare marking members
   Retired under queue → ticket locks then one stable filter, releasing locks before
   cleanup. Preserve survivor order and unwind fallback; count redundant Drop locks,
   token insertion (32,640 prior entries) and linear seen probes separately. No cap
   increase without replacing fixed scratch. Compare wake-to-run and publish-to-host
   p50/p99, throughput and adoption cost at 1/8/64/drain; reject regressions on drains.
   Charge parked capacity separately from Scratch: frame leases, indexed refs plus
   aggregate, `8 × scalar words`, registrations and retained units across actors.
   Measure running/parked overlap, alias visits and post-close release. [H7](../../../performance/runtime.md#ten-thousand-corrections)
   held one Future across 10,000 same-slot edits without pinning every image;
   not evidence for many chains. Defer sparse scalars unless copy savings beat
   new liveness, Watch and scatter costs.
4. **Independent [NA08](../../native-execution.md#async-native-lowering) gate.**
   [Projection](../../../../crates/kagari-bytecode/src/native/jit.rs) excludes Resume;
   [entry](../../../../crates/kagari-runtime/src/vm/jit.rs) excludes async/non-entry PCs.
   [Three entries](../../../../crates/kagari/tests/compact_jit/effect_calls.rs) count factory,
   helper and reentry, not resume. Shared codegen derives blocks from verified facts.
   Interpret observed and AOT scheduling; reject required AOT scheduler entry.
   Require stripped Cranelift entry and two actual resume PCs versus VM under GC,
   trap, cancel, reload, old Watch and [failed restore](../../../../crates/kagari-runtime/src/vm/tests/async_execution.rs)
   (99 delivered, 17 unchanged). Check final lease release and sync-only controls.
