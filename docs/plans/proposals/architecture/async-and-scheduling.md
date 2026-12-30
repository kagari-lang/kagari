# 10 · Async, continuations, cancellation and scheduling

## Status and links

**Proposal, not shipped behavior.** [Lifecycle witnesses](../../../performance/architecture/lifecycle.md)
and [handoff controls](../../../performance/architecture/handoff.md) exercised `5400d80c9`.
[Overview](../architecture-overview.md) · [07 · Engine](execution-engine.md) ·
[07a · Storage](execution-data-model.md) · [13 · Host](host-and-sdk.md) ·
[Current driver](../../../architecture/runtime.md#owned-task-driving) ·
[Execution](../../../spec/execution.md#owned-interpreter-driving) · [Host API](../../../spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).

**P0: repair the drain.** Connect each owner's token to its tickets through
retirement, recheck at park, isolate notification and final `WakeRegistration`/
`Waker` release failures, and preserve owned cancellation on disarm. Internal
delivery and owned teardown can land first; external subscriber panic
propagation needs an explicit Owner decision and contract update.
Coordinated with the converged P0–P3 sequence in [Host interop and async](../host-interop-and-async.md).

## Goal and non-goals

A cancelled waiter must retire without its producer's help. A broken Host wake
must not strand other waiters or let a later reply run a cancelled continuation.
Rust owns IO, admission pressure, deadlines and scheduling the next drive.
`Runtime` is `Send`, not `Sync`; one driver owns the heap. No rollback of IO,
preemption, fairness promise, new executor, format change or larger task cap.

## Key decisions and invariants

### 1. Define the turn at the outer driver, not in dispatch

Keep one [`Vm::drive`](../../../../crates/kagari-runtime/src/vm/driver.rs). Check the
one-activation watchdog even on an empty drive. If runnable, adopt once before
pop; failure leaves work queued. Keep the revision and native cutoff through
conversion and reentry. Fixed actors do not follow patches. Observation disables
JIT throughout; instruction events cover only Host Script invocation roots.
Drain FIFO to quiescence. Finish each dispatch, including expiry arbitration,
park or retirement and publication, before another pop. Task faults are outcomes.

[`await_call`](../../../../crates/kagari-runtime/src/api/runtime/driving.rs) drains before
reading its target. In `[A, B]`, A can publish and B spin forever in one poll.
No hidden yield: if A publishes v2, splitting permits [adoption](../../../spec/module-activation.md#live-installations-and-call-selection).
B's retained v1 `10 + helper()` gives 42 with v2 helper 32, not the drain's 11
with v1 helper 1, nor the replacement body's 100.

### 2. Keep the scheduling graph private and admission transactional

`kagari-runtime` owns the lazy boxed `TaskRuntime` on `Vm`, not on an SDK
handle or installation. [`task`](../../../../crates/kagari-runtime/src/task.rs) owns
cross-thread controls, not phases. No actor pointer in a wake or Script policy
in `kagari-base`.

| Actor-local owner | Contents and last use |
| --- | --- |
| `TaskRuntime` | Ready queue, scope authority, checked monotone IDs, task and group maps, bounded events. Count active tickets including provisional and running work, not map length. |
| `Task` | `Arc<Ticket>`, owner and phase. Host: handle, optional membership and successful Return site through arbitration. Script: scope subscription, rooted Task, state and origin. Branch: group ID, input index, depth and group token. |
| `Phase` | Selected entry, rooted cold input, [Endpoint](../../../../crates/kagari-runtime/src/vm/driver/endpoint.rs), [Pair](../../../../crates/kagari-runtime/src/vm/driver/join/owned.rs) or `Waiting(ParkedChain, ParkedWait)`. Only the last has suspended frames. |
| `JoinGroup` | Two branch IDs, optional rooted outputs, policy, control and parent cancellation subscription. First branch ID keys a separate map; that branch need not stay alive. |

**Reserve before claim.** Check actor, scope, output, single use and retention.
Host scope/submit reject direct Endpoints; [Script spawn](../../../../crates/kagari-runtime/src/vm/driver/script.rs)
accepts them, prepares Task and `Ok` together and separates `SpawnError` from
faults. Rejection preserves argument effects; admission runs no queued body.

**Durable cancellation route (proposed).** In `admit_with`, `admit_script` and
[`admit_join`](../../../../crates/kagari-runtime/src/vm/driver/join.rs#L279-L351), reserve IDs,
map/deque room, roots and tickets. Before exposing the owner, forwarding into
it or claiming inputs, subscribe each ticket to its **original owner token**:
Host `TaskControl.token`, Script `ScriptTask.cancel`, both branches to their
shared `JoinControl.cancel` (repeat for nested groups). Keep one strong
`CancellationSubscription` per `Task` across dispatch, every park and resume,
not on the handle or in a phase. Base holds a weak registration; its waker
holds only `Weak<Ticket>` and upgrades to notify. No actor, heap, strong cycle
or reverse cancellation. Retain scope/parent forwarding and cause recording;
use this route instead of map lookup or duplicate explicit ticket wakes.

Register then recheck (§4); cancellation during setup can only coalesce on a
provisional Queued ticket. Check caller and scope admission separately. On
failure retire all provisional tickets, release subscriptions, registrations
and roots, preserve errors and leave cold inputs unclaimed. On normal retirement
mark Retired before releasing the subscription; an in-flight wake is harmless.
A queued pair needs parent **plus two** immediate tickets. Validate distinct
operands and register the parent before claims; no allocation, collection or
callbacks between transfers. A running await already has a ticket. Failure to
expand a nested pair later is not admission rollback.

**Two graphs.** `try_join` closes the sibling before publishing the first observed
`Err`; `join` keeps it as data. Preserve input order. On fault or parent cancel
retire owned descendants, not independent Tasks they await. Release unused outputs
and subscriptions before group publication. Detect `TaskWaitCycle` across both
graphs, comparing the running ID before lookup; allow diamonds and terminal waits.

### 3. Linearize wake, park and host sleep separately

**P0 · Running → waiting.** [A cancels itself](../../../performance/architecture/lifecycle.md#1-a-cancelled-script-task-can-remain-parked-until-its-producer-replies)
then awaits independent B. `cancel_script_task` records Explicit and sets A's
bit, but the map lookup cannot wake the removed task. With automatic checks
off, reaching 11 is legal; keeping two tickets and three external roots after
GC until B replies is not. B's reply did release them: not a permanent leak.

**Counterexample to recheck alone (source, not D).** An unarmed callback can
clone [`NativeCtx::cancel()`](../../../../crates/kagari-runtime/src/vm/native.rs#L227-L231),
return and cancel the original token **after** park without a handle, scope,
map lookup or producer reply. No earlier sample can see that request. With a
[watchdog](../../../../crates/kagari-runtime/src/vm/watchdog.rs#L37-L67), the exposed link is
execution-local; forwarding goes into it, never back to the durable owner.

1. Keep the ticket and owner local through wait preparation (§5). Preserve
   determined faults. Arbitrate watchdog expiry first (§4). Only a successful
   `SliceOutcome::Parked` proceeds, including frameless Endpoint/Pair and branches.
2. Reinstall the complete phase by ID. Before `park`, check `Task::cancel_token()`
   in both builds. If set, notify the running ticket locally even if subscription
   delivery is delayed. A concurrent wake marks Notified before park or queues
   from Idle after it. The subscription spans both sides; never subscribe per wait.
3. `Ticket::park` coalesces running notices into **one FIFO cleanup dispatch**.
   Check before resume, endpoint consumption or pair processing; retire at the
   saved Await when present. Group closure may retire a queued branch first.

[`FutureWait`](../../../../crates/kagari-runtime/src/task.rs) publishes readiness and takes
its weak waiter map under the same lock as registration. Already ready? Notify
after unlock. Otherwise `Registration` owns removal. A taken weak reference can
outlive detach: use allocation identity, not actor-local numbers across actors.
Deliver every surviving ticket; FIFO orders enqueues, not map iteration.

[`ReadyQueue`](../../../../crates/kagari-runtime/src/task/ready.rs) locks queue then ticket.
Reserve one possible entry per active ticket at admission. Never hold latch,
publication, subscriber, queue or ticket locks across external wake or release.

| Event | Transition and responsibility |
| --- | --- |
| Admit / pop | Fresh → Queued at tail; pop head → Running. One actor owns the phase. |
| Wake | Idle → Queued, take Host hint. Running → Notified only. Queued, Notified, Retired or closed → no new work. |
| Park | Running → Idle only without notice; Notified → Queued once behind intervening peers. No allocation to requeue. |
| Retire | Discard notice or unlink queued entry, mark Retired, return one credit once. Late delivery cannot target a new occupant. |
| Arm after Waiting | Under queue lock recheck FIFO. If empty replace the hint; if runnable take the old hint and notify the incoming one immediately after unlock. On closed queue dispose of the incoming hint. |

[Tokio 1.49](https://github.com/tokio-rs/tokio/blob/tokio-1.49.0/tokio/src/runtime/task/state.rs#L140-L165)
distinguishes cancellation, notification and idle on leaving Running. Take
that decision, not its atomic refcount or multi-worker ownership model.

**P0 · Notification cannot abandon a batch.** [Completion and abandonment](../../../performance/architecture/handoff.md#when-notification-fails)
each stranded 63 of 64 consumers. `notify_host` catches wake, then implicitly
drops its error. A second unwind exits `signal` after the whole map was taken;
neither another drain nor a duplicate completion can reconstruct it.

- Commit transport or terminal state before signaling; enqueue before taking
  the one-shot hint. Invoke by reference and release the owned hint in **separate**
  unwind boundaries. Apply the release rule to replacement, clear, rejected
  registration (including no scheduler) and shutdown. A [last destructor](../../../../crates/kagari-runtime/src/api/tests/wake.rs)
  can complete a producer. Finish immediate delivery even if old release fails.
- [Rust warns that dropping `Err` can panic](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html).
  Use the [existing disposal rule](../../../../crates/kagari-runtime/src/task.rs#L430-L440):
  catch primary payload destruction, drop a secondary string safely, forget
  an opaque secondary rather than recurse. This can leak that payload. Put the
  shared disposal primitive in Base, not a Base → Runtime dependency. Do not
  wrap a whole loop or turn a scheduling panic into a Script fault.
- A failed hint cannot guarantee a poll. Preserve durable work for an independent
  drive. Distinguish the poller's own `Drive::schedule`: clone before claiming
  the slot. Let clone or direct Runnable self-wake failure escape the poll rather
  than silently return Pending without a wake. Dropping the future still follows
  §4. Hosts must detect disconnection; [FFI](../ffi.md) posts, never drives inline.

### 4. Order cancellation by the decision it can still affect

**P0 · External subscribers: isolate, continue, do not rethrow.** Today
[`kagari-base::CancellationToken`](../../../../crates/kagari-base/src/cancellation.rs)
sets its bit, snapshots live registrations and clears the list. A preceding
subscriber panic skipped `CancelTask`; retry saw the bit and returned. A later
37 committed even though [decoding](../../../../crates/kagari-runtime/src/api/runtime.rs#L250-L267)
reported Cancelled. Reversing subscriber order prevented the write. The token
bit, forwarding to the invocation and a cancelled read are different facts.

- The first `cancel` sets the bit by atomic swap, then upgrades live weak
  entries and clears the list under the subscriber mutex. Unlock and attempt
  every captured wake, even after an earlier callback unwinds. Apply §3 to each
  `wake_by_ref` and to **final** `WakeRegistration` waker disposal, whether
  the snapshot or subscription releases it last. A drop before capture can
  retire a subscription; a drop after capture cannot revoke the in-flight wake.
- Register under that mutex then recheck the bit; protect immediate late wake
  identically. Racing registration may duplicate a hint. No order guarantee,
  retry queue or waiting in recursive/concurrent losing `cancel` calls. The
  winner finishes its snapshot before returning, not actor retirement. A losing
  caller can return before forwarding. While delivery is in flight, order each
  invocation by its own cancellation and consumption, not the external bit.
- Like [.NET `Cancel(false)`](https://learn.microsoft.com/en-us/dotnet/api/system.threading.cancellationtokensource.cancel?view=net-9.0),
  continue past a failing subscriber. Unlike its aggregate exception, suppress
  these unwinds: rethrow can still skip a caller's ticket wake, endpoint signal
  or scope walk, including in Drop. This changes public panic visibility; specify
  it in Base Rustdoc and Embedding before implementation. Require nonblocking
  callbacks. No recovery from abort, double panic during unwind or stalled code.

**P0 · Ownership determines teardown.** [Final hint Drop](../../../performance/architecture/lifecycle.md#3-dropping-an-owned-async-call-can-lose-cancellation)
currently precedes owned cancellation. Both owned APIs allowed a late +37;
+37 is **correct** for the borrowed drive. Do not make queue clear cancel tasks.

| Owner | Required action |
| --- | --- |
| [`Drive`](../../../../crates/kagari-runtime/src/api/runtime/driving.rs) for `call_async` / `call_async_with_cancel` | Take the armed hint under lock without dropping it. Unlock, request cancellation on the owned handle even if unarmed, then dispose of the detached hint under §3. A hint already taken by a wake is that delivery's responsibility. Keep forwarding through the wait for the token variant. Subsequent driving retires; Drop never drives. |
| `drive_async` / ordinary `Task` | Borrowed drive only detaches and disposes its own hint. Dropping an ordinary handle does neither. `submit_with_cancel` covers admission only; [`EntryTask`](../../../../crates/kagari-runtime/src/api/runtime/entry.rs) owns cancellation. |
| [Scope](../../../spec/embedding-api.md#host-task-scopes) | Remote Drop closes admission and forwards to every live member (`CancelTask` or `ScopeWake`); drive or destroy for cleanup. Explicit close authenticates first, closes, then synchronously finishes all remaining members even if already closed. Repeat is harmless; keep completed results. |
| Actor | Mark queue closed, detach FIFO and hint, isolate hint release, drop task owners and abandon remaining groups before actor data. Settle outstanding handles; stale notifications do nothing. |

[Interrupted close and remote Drop](../../../performance/architecture/handoff.md#when-notification-fails)
allowed 255 late writes at 256 members. Close did **not** report success. Retry
worked at eight; remote Drop has no retry owner. Full actor shutdown settled
eight despite an escaping unwind. Neither control excuses losing the first walk.

**Preserve [execution precedence](../../../spec/execution.md#task-results-and-cancellation).**

- Detached publication settles transport only. During startup explicit publication
  beats later startup error; abandonment waits for startup's decision. A taken
  owned reply stays consumed. Cancellation can beat a queued success **or failure**
  before consumption. Detach registration before last exclusive endpoint retirement;
  keep shared Host string producers available even for unseen cold peers.
- Active execution follows [feature policy](../../../spec/execution.md#opt-in-execution-cancellation).
  No new Return or GC poll. On post-slice watchdog expiry `interrupt` restores
  a parked phase for retirement or discards success at the saved site. Preserve
  a determined trap. Finish that dispatch, then return a Cancelled **drive**
  error with unrelated work queued; late expiry cannot affect the next drive.
- **Terminal is not published.** Host/group requests set `cancel_requested`
  under the publication mutex, unlock, then cancel the token. For success only,
  arbitrate under that mutex against the request and (proposed) a final original
  token sample: a retained clone bypasses the request flag. That sample decides
  a racing raw cancellation, not delivery of its wake. Preserve determined errors,
  selected Return provenance and committed rooted aliases. Transfer group output
  once. Signal after unlock; no heap cleanup under the lock.
- Script records cause before token, checks scope/token on success and stores
  the traced edge before [publication](../../../../crates/kagari-runtime/src/task/script.rs).
  Preserve identity, [failure histories](../../../architecture/async.md#failure-and-cancellation)
  and [bounded events](../../../../crates/kagari-runtime/src/vm/driver/events.rs) even if awaited;
  overflow follows buffered failures. Business `Err` is not a fault.

### 5. Park a verified continuation, never a synchronous activation

1. [Await](../../../../crates/kagari-runtime/src/vm/futures.rs) rejects a guard or active
   initializer before claiming even ready inputs. Only unfinished work parks.
   **Separate outstanding [construction gate](../../../spec/module-activation.md#async-activation):**
   rejecting Await and spawn does not guard `make_future`. While any initializer
   frame is active, reject cold Script/Native Futures (including pairs) and new
   async scopes before their effects. Test direct blocks, indirect factories,
   [providers](host-and-sdk.md#7-keep-other-routes-and-products-independent) and synchronous reentry on stripped input.
   Require no claim, launch, scope or parked cell; an escaping fault leaves the
   started cell [Failed](../../../spec/failure-semantics.md#static-initialization-failures).
   Storing an async closure without invoking it remains legal.
2. [Synchronous reentry](../../../../crates/kagari-runtime/src/vm/reentry.rs) is not a scheduler.
   Protect outer roots and reservations, check depth and headroom, mark banks,
   frames, images, floor, scoped roots and any machine suffix. A wait crossing
   the suffix fails `SuspensionUnavailable`. Restore marks and refresh bases on
   return, trap or unwind. Sticky termination beats applicable cancellation then
   provider outcome. No callback, machine segment, prepared write, scoped loan
   or initializer crosses a park.
3. Check dependencies, then [capture](../../../../crates/kagari-runtime/src/vm/parking.rs)
   with running banks intact. Use final-CFG [C5](../../../spec/bytecode.md#async-execution-contract)
   per selected Await PC. Kill old result for continuation, not pre-instruction
   Watch. Save `CallFrame + Selection`, indexed refs including component homes,
   dense scalar prefix, maximum and top ends. Root operand independently. Recheck
   [actual Host graphs](../../../../crates/kagari-runtime/src/vm/host.rs) after alias mutation.
   Filter optional watches individually; never omit a forbidden mandatory edge.
4. Root remaining edges, register a simple wait or transfer the pair with parent
   registration. Keep slot, typed result and kind in `PendingAwait`. On failure
   unwind provisional roots/waits and owned claims without replay. The local
   phase owns all edges before Scratch release and map insertion. Keep registered
   roots during transfer: neither map scanning nor empty running banks suffice;
   removing `_refs` requires the Actor/Heap Continuation Root Registry across
   all GC entrypoints with explicit forced-GC injection in all 5 windows,
   transfer/cancel/rollback/retirement/capacity proofs and 256-wide-chain Minor
   scan/pause/peak parity (retain `_refs` if unproved;
   [converged P2](../host-interop-and-async.md#3-lock-free-sync-temp-roots-and-all-gc-entrypoint-continuation-roots)).
5. Restore into empty Scratch after authority checks. Reserve maximum ends, frames
   and leases under current limits; expose top ends. Protect through cancellation,
   actor-side conversion and full destination commit. Advance once, drop old phase
   before more instructions. Failure stays at Await with producer cause, conversion
   stage and earlier effects. Keep old body, literals, providers and types; ordinary
   calls use this turn's slots.

**Separate [NA08](../../native-execution.md#async-native-lowering) gate.** Transfer verified
homes and operand before retiring the segment. Never save a raw return address
or replay Await. Require two stripped resume PCs, not factory/helper counts,
plus GC, reload, cancellation and [failed restore](../../../../crates/kagari-runtime/src/vm/tests/async_execution.rs)
(99 delivered, 17 unchanged).

## Remaining steps and acceptance

Use [D](../../../../benchmarks/architecture.md#integrated-witnesses) as a frozen baseline,
not a post-fix pass list. Run revised assertions on stripped unwind builds,
VM checks off/on and JIT enabled. JIT counters alone do not identify resume.
The [model](../../../../benchmarks/tools/scheduler_turn.rs) crosses post-park
cancellation with missing subscription, batch-only catch and either final
owner. A caught panic can still skip the last ticket. This tests finite
schedules, not general liveness or concurrent registration.

1. **Park.** Before B replies require one Explicit event, effect 11 off / 1 on,
   one ticket and one external root after GC, 255 fresh admissions. B still
   completes once; no continuation write or second event, all 256 credits return.
   Keep queued cancel (0) and uncancelled (11 → 42). Force signal before register,
   cancel without wake, delayed wake either side of park, simultaneous peer,
   stale wake, expiry and failed capture. Assert FIFO, exact origin and no replay.
   **Both policies:** retain only the unarmed Native token as cancellation route,
   drive to Waiting, arm, cancel the clone off-thread, give no reply. Require a
   hint, Cancelled on drain, zero continuation writes and full credit recovery
   for Host, Script and branch cases, including a second park. Force rollback
   after subscription; no retained lease, stale wake or cancellation of new work.
   As a control, cancelling a retained watch link after park leaves the original live.
2. **Delivery.** Complete and abandon shared waits at 2 and 64, including retired
   peers. Ordinary, throwing wake, throwing payload with string/opaque secondary,
   final Drop, replacement and reentrant completion must leave every live peer
   queued or terminal. No escaping hint unwind, duplicate effect or stranded root.
   Test first/middle/last, dead, late and racing subscribers, recursive cancel
   and last release on either thread. Require forwarding and zero writes when
   the winning cancel finishes before the next poll, not just a Cancelled read.
3. **Owners.** Drop both owned calls and borrowed drive; require 0 versus +37,
   unrelated peer +9. Close twice, remote Drop then drain, and destroy actors at
   2/8/256 with Host, Script and owned branches within capacity. Assert one
   outcome each, closed admission, no late exclusive reply after retirement,
   unchanged cached results, recovered roots/credits and reuse where applicable.
   Use [13's panic oracle](host-and-sdk.md#remaining-steps-and-acceptance), not historical escape expectations.
4. **Publication.** Pause after Terminal, before `finish`. Keep [handle cancellation](../../../../crates/kagari-runtime/src/vm/driver/tests.rs#L397),
   [remote scope Drop](../../../../crates/kagari-runtime/src/vm/driver/tests.rs#L408) and [native Return shim](../../../../crates/kagari-runtime/src/vm/driver/tests.rs#L724):
   no outcome yet; cancel discards success, preserving the selected image, function
   and Return where present (shim `ReturnUnit` word 1, not entry). Published
   sibling stays pointer-identical; retry succeeds. Also cancel by retained token.
   Substitute a determined trap: preserve fault and origin. [Watchdog](../../../../crates/kagari-runtime/src/api/tests/watchdog.rs#L110-L157)
   drive fails in both builds; task retains provider error off, Cancelled on,
   queued peer later returns 42. Direct `task.run` omits driver expiry arbitration.
5. **Controls.** Preserve [reply orders, join retry and depth 32/33](../../../performance/architecture/handoff.md#normal-order-capacity-and-depth).
   Require selected image/body/PC, sticky cause and sibling 119 in the enabled
   [initializer oracle](../../../performance/architecture/lifecycle.md#repeatability-resource-checks-and-the-test-oracle), not dispatch slot 98.
   Defer [C25](../../../review/runtime.md#scheduler-costs-c25) and optional turns.
