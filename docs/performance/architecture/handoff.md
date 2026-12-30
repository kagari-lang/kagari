# Cancellation, scope retirement and join admission

[Parent report](lifecycle.md) · [replay commands](../../../benchmarks/architecture.md)

All tests use the D environment and the unchanged, frozen SDK libraries at `5400d80c9`. Three
configurations cover the VM with automatic execution checks off and on, then the JIT-enabled
engine with automatic checks off. Each uses `source,derive`, unwinding and one test thread. The
program is exported and reloaded without source text. JIT observations include synchronous calls.
They cannot identify the backend of every resumed frame. The cancellation subscription race is a
Rust-only test. These are behavioral observations without a latency claim.

| Configuration | Scope and wake tests | Admission and normal ordering |
| --- | --- | --- |
| VM | 19 passed, 9 failed | 19 passed |
| VM with cancellation | 19 passed, 9 failed | 19 passed |
| JIT enabled | 19 passed, 9 failed | 19 passed |

The nine failures are the same named cases in all three runs. The small pilot is excluded. The
audit checks exact failed sets, counts, ordered effects, accepted replies and worker identities.
Its success concerns evidence integrity only.

## When notification fails

[Probe](../../../benchmarks/tools/architecture_cases/scope.rs) ·
[effects](../../../benchmarks/tools/architecture_cases/wake.kgr) ·
[scope contract](../../spec/embedding-api.md#host-task-scopes) ·
[execution contract](../../spec/execution.md#task-results-and-cancellation)

| Operation and expected behavior | Observation per configuration | Control and remaining question |
| --- | --- | --- |
| Completion or abandonment must reach all 64 parked String consumers. | In two cases an unwind while releasing the first caught panic payload left only one terminal result after two drains. The other 63 required explicit cancellation. A successful publish committed one marker. Abandonment committed none. | Normal and simple-panic wake delivered all 64. The secondary payload is opaque. Test cleanup of distinct result types and mixed already-retired consumers after correction. |
| Off-thread scope destruction requests cancellation. Explicit close also retires members before successful return. | Six cases cover both routes with 2, 8 and 256 independent parked Host tasks. After the secondary unwind, two drives still reported Waiting. One cancellation was visible. The remaining 1, 7 or 255 producers accepted their first reply and the same number of script increments committed. Every duplicate reply lost. A new task subsequently committed exactly 1,000. | Ordinary wake worked at each size. Simple wake panic at size 8 also worked. Retrying explicit close at size 8 after catching the unwind retired all eight and rejected all replies. Test mixed Script and Host membership separately. |
| A cancelled external token should keep the parked invocation from consuming a later reply. | One initially live subscriber ahead of the forwarding registration panicked. The caller caught the unwind. The token was cancelled and a second cancel returned. There was no driver hint. Polling still found the request pending. A later 37 was accepted and committed, while the caller received Cancelled. | An ordinary subscriber, a retired registration or the same failing subscriber registered last all preserved cancellation with zero writes. Specify whether later subscribers must be notified before an external panic propagates. |
| Actor destruction should settle outstanding tasks. | With eight parked calls and the last hint throwing on release, an unwind escaped, but all eight outcomes were Cancelled and no late reply won. | Ordinary actor destruction matched the outcomes. Distinguish actor shutdown from disarming one owned call on a surviving actor. |

**Qualification.** These cases use Rust callbacks that unwind. A throwing explicit close never
returned success. The rows document observable behavior when the Host continues after catching
that unwind. They establish a failure of cleanup isolation under that condition. They do not
demonstrate lost cancellation in a normal reply race or guarantee recovery from abort. An external
subscriber panic by itself raises a contract question, since the token API does not explicitly
promise panic isolation. The first two rows also extend the already reproduced wake-disposal
defect.

**Source explanation.**
[CancellationToken](../../../crates/kagari-base/src/cancellation.rs#L58-L76) sets its bit, removes
the subscriber list and invokes each wake outside the lock. A later cancel sees the bit and
returns. [Host membership](../../../crates/kagari-runtime/src/vm/driver.rs#L355-L368) uses a
separate forwarding registration per member.
[Remote destruction](../../../crates/kagari-runtime/src/vm/driver.rs#L122-L126) only cancels the
token. [Explicit close](../../../crates/kagari-runtime/src/vm/driver.rs#L426-L448) does this
before the member walk, explaining why a fresh explicit close can finish cleanup. The first
interrupted callback can therefore leave the scope closed to new work while existing members still
own uncancelled task tokens.

[Owned driving](../../../crates/kagari-runtime/src/api/runtime/driving.rs#L38-L68) forwards
cancellation, drives the actor, then reads an outcome with the external token.
[Result conversion](../../../crates/kagari-runtime/src/api/runtime.rs#L253-L267) checks admission
again. A cancelled read and a completed write can coexist. Checking only the returned error misses
the write.

**Design consequence.** Decide durable cancellation and the remaining cleanup before relying on an
external notification. Keep callbacks outside locks. Test forwarding, disposal of the caught
payload and release of the last hint independently. Preserve completed effects, the distinction
between owned and borrowed drives, and one terminal decision per invocation. These probes provide
no evidence for replacing the queue or adding implicit preemption.

## Normal order, capacity and depth

[SDK assertions](../../../benchmarks/tools/architecture_cases/admission.rs) ·
[fixed input](../../../benchmarks/tools/architecture_cases/capacity.kgr) ·
[join admission](../../../crates/kagari-runtime/src/vm/driver/join.rs#L278-L302)

- Racing reply and token cancellation finished before the next poll in 256 trials per
  configuration. Each observed one wake, Cancelled, zero script writes and Idle. Both fixed orders
  gave the same outcome in eight trials each. Cancelling after consuming the result left eight
  committed sevens. A separate 1,024 registration races per configuration saw one hint apiece.
  Duplicate hints are permitted. No test forces every scheduling interleaving.
- At 255 and 256 active singles, closing twice preserved one cancellation per task. The 257th
  admission failed with AllocationFailure. The closed scope refused reuse. Another scope consumed
  the same remaining Future and returned 999 alongside 255 new results. Retiring 253 queued
  entries left the other three in order, producing 123.
- A scoped Script spawn of a joined pair requires three tickets. At 253 occupied it succeeded. At
  254, 255 and 256 it returned CapacityExceeded with no effects, and all remaining tickets were
  usable. After freeing the blockers the original inputs succeeded without reconstruction.
  Completing right then left produced 3 then 23, with no duplicate or task event. This establishes
  atomicity at the tested admission boundary. It does not measure lock cost or justify a larger
  bound.
- At join depths 0, 1, 31 and 32, the result was 13 plus depth with one write of 13. Repeated
  cancellation at depth 32 rejected the late reply and left zero. At depth 33 the driver returned
  Idle with StackOverflow before the base endpoint was awaited. The unclaimed producer still
  accepted its first value, rejected a duplicate and caused no script write. All six paths then
  admitted and completed 256 new calls.

### Resolving the depth assertion

The original run passed 18 of 19. Its failed assertion expected the factory name. The intermediate
check incorrectly assumed stripping removes all location data. The
[artifact contract](../../spec/embedding-api.md#exact-source-inspection) retains source anchors.
Both attempts are excluded from the corrected pass count.

The corrected witness decodes the exact exported product independently of the returned error. The
unique MakeFuture in factory 14 selects body 18. The base wait is word 4. The native join writes
reference 3 at word 21, which the second Await consumes at word 23. The error names the full
concrete identity of body 18, index 18 and word 23. Byte span 908–952 (exclusive end) matches
`join(nest(depth - 1, input), ready(1)).await` exactly in the fixture. The expected coordinates
come from the product and fixture, without relying on a generated symbol spelling. This was a
probe error. It is separate from the stock initializer assertion described in the parent report.
