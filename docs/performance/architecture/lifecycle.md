# D · Who owns the next wake and the last code reference?

**Verdict.** The required selection passed. It missed four reproducible integration defects,
including self-cancellation in an ordinary script. [Scope and forwarding controls](handoff.md)
show further consequences when a Host catches an unwind, including a committed write despite a
cancelled read. A separate three-case failure is an index mismatch in the existing test. Preserve
both the original failures and the narrower positive evidence.

## Conditions and replay

- Git `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`, macOS 26.6.2 arm64, M1 Max 8P + 2E, 32 GiB, AC,
  automatic power mode. Rust/Cargo 1.100.0, uv 0.12.19, Python 3.14.7.
- Cargo locked, workspace test/dev opt-level 1, default job count and test threads unless shown.
  Empty target initially, existing Cargo registry, warmed incremental outputs thereafter. Rust
  tests use unwinding. The SDK Rust probes use the feature-specific dev rlibs, `rustc --test`,
  opt-level 1, unwind, one test thread. The Host shapes use `source,derive` and separately
  `source,derive,jit` on top of defaults. The waiter probes use `source,derive` with automatic
  cancellation off and on. VM and JIT routes are identified separately. No performance sample in
  this section. Command wall times include setup and are unsuitable for latency comparisons.
- Standalone suite and D selection preceded the integrated checks. The D subset has 31 Rust tests,
  2,880 modeled handoffs and 16 detected negatives. A model using a durable cancellation check
  does not prove that an actual dispatch makes that check.
- The three requested test invocations selected 11, 11 with cancellation and 8 SDK cases. All
  passed. Runtime hits per selector were 3, 2, 4, 1, 1. 55 extended cases passed with automatic
  checks off. The enabled run passed 52 and failed 3. 17 further controls and one stripped facade
  test passed. SDK extra has four relevant hits and **zero** for two Host filters gated by
  `derive`. The corrected Host test run covers both plus four array-loan cases. Real Cranelift
  integration 17 off and 2 on passed. Counts overlap across feature settings.
- The [portable SDK cases](../../../benchmarks/architecture.md#integrated-witnesses) exercise the
  public API. Internal lifetime counts below used a byte-checked copy of the Runtime with
  test-only observers. The observers are outside the portable cases.

## Reproduced failures and negative controls

### 1. A cancelled script task can remain parked until its producer replies

[Script](../../../benchmarks/tools/architecture_cases/self_cancel.kgr) ·
[SDK experiment](../../../benchmarks/tools/architecture_cases/owners.rs). A starts with a
reference to its own Task. A requests its own cancellation, then awaits independent Task B, which
is waiting on a Host endpoint. Keep the scope and producer open. Three drains without a producer
reply, then a batch of unrelated work, distinguish the handoff from a sluggish producer.

| Mode | Failure events before / after B replies | Fresh admissions before reply | Script effect before / after |
| --- | ---: | ---: | ---: |
| No cancellation, both builds | 0 / 0 | 254 | 11 / 42 |
| Cancel A while queued, both builds | 1 / 0 | 255 | 0 / 0 |
| A cancels itself, automatic checks off | **0 / 1** | **254** | 11 / 11 |
| A cancels itself, automatic checks on | 1 / 0 | 255 | 1 / 1 |

The default-off active prefix reaching 11 is legal. Waiting for a reply to retire is the breach of
[waiting cancellation](../../spec/execution.md#task-results-and-cancellation). Once B actually
completed, A produced exactly one Explicit cancellation with no post-wait mutation. A second
completion lost. All 256 admissions were available again. This is a liveness and retention failure
during the wait. The observations give no evidence of an irreversible leak.

**Source explanation.** [Dispatch](../../../crates/kagari-runtime/src/vm/driver.rs#L663) removes
the running record.
[Script cancellation](../../../crates/kagari-runtime/src/vm/driver/script.rs#L142) sets the token
but cannot find that ticket. A default-off call may continue. The ordinary
[wait](../../../crates/kagari-runtime/src/vm/driver.rs#L860) registers with B, and the park path
handles watchdog expiry but does not close the gap for A's token.
[Ticket::park](../../../crates/kagari-runtime/src/task/ready.rs) can requeue only an already
notified ticket. Scope cancellation has a separate ticket reference. Queued cancellation therefore
misses this failure.

Test the smallest repair at running-to-waiting handoff. Validate pending state first, recheck
lifecycle cancellation there, preserve the await origin, request exactly one local turn or retire,
and leave independent producers intact.
[Tokio's transition_to_idle](https://github.com/tokio-rs/tokio/blob/tokio-1.49.0/tokio/src/runtime/task/state.rs#L140-L165)
explicitly distinguishes cancellation from idle and pending notification. Kagari has a single
driver. It needs the decision, without importing a multithreaded executor.

### 2. Panic while disposing of a wake failure can skip a peer

A shared String producer has two registered Script waits. Its one-shot Host hint fires once.
Normal wake and a simple panic both leave two results and effects 1 + 10. If the panic payload
itself panics on drop, publication unwinds and two subsequent drains report Waiting with exactly
one completed peer. A duplicate publication loses. Cancelling the stranded task restores Idle and
a new input sees the cached value. The surviving peer may vary with map order.

[FutureWait::signal](../../../crates/kagari-runtime/src/task.rs#L48) takes the waiter map before
iterating. [notify_host](../../../crates/kagari-runtime/src/task/ready.rs#L169) catches the first
unwind, then implicitly drops its payload. The second interrupts iteration after removing the
registrations.
[Rust's catch_unwind contract](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html) warns
about dropping the error. The existing
[discard_panic](../../../crates/kagari-runtime/src/task.rs#L428) is a candidate for containment.
The producer Drop control below reproduced the same loss. The [64-consumer study](handoff.md) also
observed this with an opaque secondary payload. No abort-panic recovery was tested.

### 3. Dropping an owned async call can lose cancellation

Poll `call_async` once to Waiting. Drop the caller's Waker, leaving the actor as last owner, then
drop the pending call under an outer unwind catcher. Normal Drop gives Idle, rejects a late reply
and leaves effect 0. With a panicking Waker destructor both builds stayed Waiting, **accepted 37
and committed +37** on the next drive. This separate experiment requires no multi-waiter producer.
[Drive::drop](../../../crates/kagari-runtime/src/api/runtime/driving.rs) clears the hint before
requesting cancellation. [clear_waker](../../../crates/kagari-runtime/src/task/ready.rs) releases
it outside the lock, which avoids reentrant deadlock but still permits unwind before cancellation.
Guarantee cancellation across hint teardown and keep borrowed `drive_async` disarm-only. The
replacement control below exercises a different order. [Actor shutdown](handoff.md) settled all
eight tasks despite an escaping unwind. Do not simply move a wake under the queue lock.

### 4. External Host methods reject supported arities

[Host adapter cases](../../../benchmarks/tools/architecture_cases/arity.rs). All generated Rust
callbacks compiled and `module.method` registration succeeded. Both an actual shared `&Report`
with i32 inputs and a unique `&mut Report` with injected token and mixed text/i32 inputs hit the
same boundary.

| User count | Engine build | Contract and stripped execution |
| ---: | --- | --- |
| 0 and 6 | Success | Contract bytes round-trip. No source attachment. Two calls check all positions and effects. Shared result 501 twice, state 500. Unique 501 then 502. JIT counter 0 in VM, 1 then 2 with JIT. |
| 7 and 16 | **Installation(Native, Method score, Mismatch)** | Blocked before export, load or execution. Four failed assertions per feature configuration. |
| 17 | Expected E0277 at Rust `IntoCallback<Method, _>` | Separate 17-argument Script dynamic call returns 1,785 and rejects 16 inputs. |

[Generated prefixes](../../../crates/kagari-runtime/src/call_arities.rs) count users.
[Host preparation](../../../crates/kagari-runtime/src/native/binding/callback.rs#L494) prepends
the receiver. [Installation](../../../crates/kagari-runtime/src/api/engine/registration.rs#L134)
invokes [host_value_method](../../../crates/kagari-exec/src/declarations/host.rs#L258) with a
seven-**total**-parameter test. This conflicts with the
[0–16 user contract](../../spec/embedding-api.md#synchronous-callbacks-and-typed-calls). A passing
NativeType method would be irrelevant. Retire the redundant count at this owner, keeping actual
adapter construction, exact receiver, local method, passing policy, carrier, storage, payload and
wire checks. Retest 7/16 through both backends and bad schemas. The evidence does not justify
generalizing the carrier codec.

### Boundary extensions and negative controls

The complete range narrows the method defect precisely. **Every count from 7 through 16 fails
installation** for both receiver forms. All 34 registrations succeeded per backend configuration.
All 14 installations at 0–6 passed contract round-trip and 28 checked invocations per
configuration. The other 20 failed with the same `score` method mismatch before any source
execution. The separate 17-parameter Script dynamic control passed in both test binaries. The two
suites each remain red at 15 passed and 20 failed.
These two representative carrier families do not exhaust all type combinations.

[Wait and teardown cases](../../../benchmarks/tools/architecture_cases/owners.rs). Both VM
extensions passed eight and failed two of ten. The real JIT run included those ten and the
original eight. It passed thirteen and failed five, reproducing the original three plus the two
new paths below. Machine counters are positive for the JIT-enabled program. They include
synchronous checks and cannot identify the resumption backend.

| Intervention | Observation | What the control rules out |
| --- | --- | --- |
| Drop the unfinished shared String producer | Normal or simple wake panic cancelled both consumers. A secondary panic during wake error disposal delivered one cancellation and left one task waiting over two drains. Explicitly cancelling the survivor restored Idle with zero effects. | The skipped peer does not require a successful result or a second completion attempt. [Endpoint Drop](../../../crates/kagari-runtime/src/task.rs#L420-L423) uses the same publication path. |
| Drop `call_async_with_cancel` with a fresh, uncancelled token | The final hint destructor again unwound before cancellation. A late +37 committed. Ordinary Drop and cancelling the token first with an ordinary hint yielded zero and rejected the reply. | Merely wiring the token into the drive does not protect the owned teardown. |
| Drop `drive_async` while retaining the Task | Both ordinary and panicking final-hint release left the borrowed task waiting. It later committed 37 exactly once. | The same observable result is correct when the drive has no cancellation authority. Cancelling every task on disarm is unsafe. |
| An owned poll replaces an older manual hint while an independent peer waits | With both normal and panicking prior Drop the new owned call retired, its late +37 was rejected, and the peer alone committed 9 before Idle. An unwind escaped in the latter case. | Changing the point of unwinding changes the outcome. Failure during replacement and failure during final disarm require separate reasoning. |

### Scope ownership and admission

[Results, failed assertions, control table and source analysis](handoff.md). Each of the three
configurations reproduced nine failing assertions across 28 scope and notification cases. The most
consequential case left 255 of 256 parked tasks able to commit after scope shutdown unwound. A
separate external subscriber failure allowed a write of 37 despite a Cancelled result. Distinguish
these conditional failures from ordinary cancellation and successful scope close.

The 19 normal-order and capacity tests passed in each configuration, including 256 cancellation
races, atomic join refusal, retry, FIFO order and exact StackOverflow coordinates. The
[depth oracle](handoff.md#resolving-the-depth-assertion) follows the factory to the selected
resume body and checks both the word and source span. No runtime correction was necessary for that
assertion.

## Repeatability, resource checks and the test oracle

Eight fresh off processes failed all three driver probes each time. Eight on failed both unwind
probes each time. Each execution reached its semantic assertion and exited 101. Both possible
surviving peers occurred. The controls with ordinary Drop, a simple wake panic, queued
cancellation and normal waiting passed in the original suites. These are deterministic orderings
with selected failures, not estimates of production incidence.

To check the admission proxy directly, the second witness records active tickets, external root
slots and live heap charge in bytes after forced collection between drives. Two read-only
accessors are restricted to the copied test build. Ordinary waiting retained (2, 3, 32), queued
cancellation (1, 1, 16). Self-cancellation retained **(2, 3, 32)** without automatic checks, **(1,
1, 16)** with checks. The former failed its assertion in smoke and on repeat. All six states
converged to (0, 0, 0) after reply and collection. Root slots and object charge measure separate
resources. Neither measures process memory.

The three stock cancellation failures have a different cause.
[Original test](../../../crates/kagari-runtime/src/vm/driver/tests.rs#L576) fails for a handle,
cross-thread scope drop and watchdog, including serial rerun and original checks in the copied
harness. It compares an active address with an image-local debug address.
[Direct selection](../../../crates/kagari-runtime/src/code.rs#L365) resolves the installed slot.
[Code selection](../../../crates/kagari-runtime/src/code/selection.rs) and
[Location](../../../crates/kagari-runtime/src/vm.rs) carry a defining body and its own PC. In this
program active 98, wire 109, selected local 109, reported 109, saved and reported PC 3. The
parallel oracle obtains the ordinal independently from the verified input before initial link,
checks exact concrete function, image, origin and local PC, then checks sticky StaticFailed at the
same cause and a sibling yielding 119. All three passed. Keep the original run red. Repair the
assertion using the selected definition and a deliberately non-identity mapping. Do not infer that
any later patch can use the original wire ordinal.

## Coverage by boundary

| Boundary and expected invariant | Observed result | Evidence | Discriminating check still needed |
| --- | --- | --- | --- |
| Two drafts from A need the exact base, even with equal successor epoch. Only the winner grants access. | Losing publish and binding rejected. Source-free edit of a caller continued through the installed slot. Failed static reservation left the actor unadopted and retry used its own snapshot. | Runtime, reserve failure | Count projection, member exposure and untouched directory reads as a one-body patch grows. |
| Admission selects a body. Ordinary inner calls use the adopted installation. | Stripped queued 1,046, newly submitted 2,046. Fixed and live produced 38 and 47. Wrong lineage rejected. | Facade, selection | Combine queued entry, changed provider and a concurrent losing sibling. |
| A cold or suspended Future retains the resume body, captures and original fault coordinates. | After three replacements and GC, v1 +100, current +30 and input 5 gave 135. Overflow used v1's site. The old helper expired earlier than the selected unit. | Runtime, [source](../../../crates/kagari-runtime/src/vm/tests/async_execution.rs) | Count native resume PCs directly if native resume is introduced. |
| A parked callback survives GC without authorizing an old layout by ordinal. | 17 vs 29. A stale guard was rejected after short-tag reuse. No extra JIT entry on the measured resume. These particular tests use a controlled compiler. | 11-case suite, [test backend](../../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs) | Race new tagging with the final reader of a shared, real allocation. |
| Generic defaults, overrides, Try, receiver and static state survive source removal. | Current operations changed retained results. Lexical state remained distinct. Dropping the retained value changed the sentinel to −1. Both char paths produced 97 → 128578 → 128579 vs 98 on a new actor. Integer retyping rejected. | SDK, [cases](../../../crates/kagari/src/engine/tests/generic_reload.rs) | Joint stale worker, generic witness and losing edit in a single test. |
| Optional native publication cannot cross incompatible revisions. | Real Cranelift passed both publication orders, late-image rejection, neighbor preservation, fixed/live closures, synchronous reentry and retained loops. | Integration, [gates](../../../crates/kagari/tests/compact_jit/tiered.rs) | Attribute update CPU and code size independently of the number of readers. |
| A lost notification must never strand an eligible waiter. | Pre-park notification coalesced behind a sibling. Removed registrations stayed silent. Completion did not run Script inline. A second panic skipped a peer. | [Wake failures](../../../benchmarks/tools/architecture_cases/scope.rs) | After repair repeat [scope, registration and 64-peer controls](handoff.md) with mixed task ownership. |
| Cancelled work retires once. No continuation mutation after cancellation. | Wake-then-cancel and shared results passed. Self-cancel before installing the wait failed with checks off. Waker destructor failure lost owned cancellation in both builds. | [Ownership](../../../benchmarks/tools/architecture_cases/owners.rs) | Move the handoff test across wait kinds, caught invocation failures and competing cancellation reasons. |
| Closing a scope and forwarding a token must protect pending effects. | Ordinary races cancelled cleanly. An interrupted wake left 255 late writes. A failed external subscriber blocked forwarding. | [Scope and forwarding](handoff.md#when-notification-fails) | Specify unwind guarantees and test mixed owners and subscriber order after repair. |
| Admission, partial restore and join failure leave no partial publication. | At 256 tickets another Future stayed cold. A pair could not consume the one available slot. A one-unit restored stack budget faulted with StackOverflow and preserved the prefix 17. Join closed its owned siblings. | Driver, restore, [join and depth](handoff.md#normal-order-capacity-and-depth) | Fail every reservation in turn and count cleanup operations under queued cancellation. |
| Reentry preserves outer roots, loans and first failure. | 32 KiB heap. Machine run and reentered producer observed. Default cancellation policy allowed 997 with writes 999. Enabled cancellation was sticky with writes 22. Panic preserved writes and allowed another call. Observed async drive counted the factory. Unobserved drive counted factory, run and producer. Neither count proves native resumption. | Off, on, [source](../../../crates/kagari/tests/compact_jit/effect_calls.rs) | Cross small logical and physical limits with faults inside nested ownership transfer. |
| Scoped Host authority is checked at entry, conversion and return. | Conflicting array loans rejected before entry, including empty arrays. Shared inputs survived collecting conversion. Bad input kept hp 100. Bad output left the committed 97 and reacquisition worked. All Host method arities from 7 through 16 failed before entry for both tested receiver families. | [Host methods](../../../benchmarks/tools/architecture_cases/arity.rs) | After repair require every blocked arity to run. Check denied local members, invalid return aliases and changes in installation and storage kind. |
| Final reader controls storage release. | Controlled 8-byte batch stayed charged after the last dispatch row vanished until the sibling snapshot dropped. External root owner validation and unwind cleanup passed. | [Publication](../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs#L164), results, eight controls | Check fragmentation, OS executable page release and allocator RSS separately. |

The extra-release selector for running-entry cancellation selected zero without the feature. One
case ran and passed with cancellation enabled.
The [replay guide](../../../benchmarks/architecture.md#integrated-witnesses) includes the corrected
feature selections for running-entry cancellation and Host tests.

## Old units, current routes and native allocations

[Retention question R13](../../review.md#r13--type-and-layout-provenance-retains-retired-code).
Ten separate trajectories replace the helper, report, callback and asynchronous body 128 times.
Check at 1, 16 and 128 after adoption and full GC. The test keeps a weak reference to each prior
revision, helper, report constructor and, when applicable, the exact selected computation. It then
consumes the retained work and releases it. N counts prior revisions, not actors unless specified.

| Holder | Old revisions / old helpers / old report units | Selected units | External roots / live bytes at N=128 | Expected use and release |
| --- | --- | ---: | ---: | --- |
| None, descriptors alone, old binding, diagnostic location (four trajectories) | 0 / 0 / 0 | 0 | 0 / 0 | Epoch chain remains readable, helper binding follows latest and fails on an unrelated lineage, function name and source remain readable. |
| One old ordinary Report per revision | 0 / 0 / 0 | 0 | 128 / 2,048 | Current reader returns original 2000+i. No callable in the value. |
| One lagging live actor | 1 / 1 / 1 | 0 | 0 / 0 | Its next entry adopts the last helper. |
| One fixed actor per revision | N / N / N | 0 | 0 / 0 | Each still returns 1000+i. |
| One rooted closure per revision | 0 / 0 / 0 | N | 128 / 2,048 | Captured 2, argument 5, original 3000+i, latest 1000+128. |
| One parked Task per revision | 0 / 0 / 0 | N | 256 / 4,096 | Each returns 17 + 4000+i + 1000+128. |
| One unclaimed Future per revision | 0 / 0 / 0 | N | 128 / 6,144 | Same value only after a late claim and reply. |

All trajectories ended with zero tracked old units, roots and live bytes. A closure's last Rust
root dropping left all 128 selected units until collection. Parked and cold selections were
already gone after completion before that final collection. This distinction makes a before-GC
snapshot a poor leak oracle. The counters describe the instrumented actor, excluding other actors'
heap capacity.

A further test used the same program with the **real eager Cranelift** backend. The unified test
dependency build enables gc-stress and jit-call-controls, with stress inactive. Every sampled
current helper adds exactly one native entry. This guard applies to helper dispatch, without
assuming async bodies execute as native code. One additional control saves the exact native view
on every iteration. Directory bytes below mean the current index's reported **code text**,
excluding directory structures, table bytes, executable page rounding and RSS. Sampled old bytes
sum distinct live compile batches that carried prior helpers. These two sets overlap and must
never be added.

| N=128 | Current entries / detached rows / batches | Indexed text B | Sampled old batches / B | Old batches after dropping holders and GC | After 8 additional edits |
| --- | ---: | ---: | ---: | ---: | ---: |
| No holder, descriptor, binding, location or ordinary object | 114 / 5 / 3 | 69,208 | 2 / 68,056 | 2 | 1 |
| One lagging actor | 114 / 10 / 3 | 69,208 | 2 / 68,056 | 2 | 1 |
| Native reader per version | 114 / 5 / 3 | 69,208 | 128 / 213,208 | 2 | 1 |
| Fixed actor per version | 114 / 640 / 129 | 214,360 | 128 / 213,208 | 128 | 7 |
| Rooted closure per version | 114 / 132 / 129 | 214,360 | 128 / 213,208 | 128 | 1 |
| Parked or cold per version | 114 / 5 / 3 | 69,208 | 2 / 68,056 | 2 | 1 |

**Interpretation.** A reader kept a real allocation without keeping its helper Unit or revision. A
closure required callable code. A parked computation kept its selected Unit without that native
growth. The cold case refutes pricing all retained computations as a full native image each. One
lagging actor held a single prior revision even at 128 replacements. The 66,904-byte initial batch
remained shared with the live installation. All eleven sets of sampled batches expired after final
teardown. A weak allocation witness cannot say when physical pages were returned to macOS.

**Counterexample to immediate refund.** In a focused rerun with holders gone and a full collection
complete, 256 successful machine entries without an edit still left 128 old helper batches for
both fixed and closure controls. After one edit the counts fell to 114 and 52. Only the initial
shared batch remained by edit 9 and 2 respectively, and still at edit 32. This fits
[bounded invalidation work](../../../crates/kagari-runtime/src/compact/jit/tier/index.rs#L443) and
changes the diagnosis from a metadata leak to potentially delayed cleanup of a real former owner.
No claim that an idle duration guarantees a refund. Next, apply optional code pressure without
another edit, tracking the same weak handles, indexed text and worker budget separately. The
controlled 8-byte test covers the reader rule, not this eager product's pressure behavior. Escaped
record codecs, provider destructors, mounted AOT and OS page accounting remain open.

## Architectural implications

1. [10 scheduling](../../plans/proposals/architecture/async-and-scheduling.md) has direct support
   for lifecycle checks at park and unwind-safe cleanup. Enforce them in the existing driver
   first. No evidence justifies implicit yielding or a larger ticket cap. The negative controls
   specifically distinguish the running-to-wait transition from normal queue throughput.
2. [13 adapters](../../plans/proposals/architecture/host-and-sdk.md) predicted the precise
   six/seven discontinuity. An independent Host length cutoff duplicates constructibility and
   disagrees with it. Dynamic authority, receiver, loan and post-callback checks still protect
   different states. A smaller reservation log has no measured benefit here.
3. [06 ownership](../../plans/proposals/architecture/linking-and-code-management.md) and
   [07 execution](../../plans/proposals/architecture/execution-engine.md) should preserve current
   ordinary selection and retain exact computation leases. A narrower metadata representation
   alone would not address the observed delayed release. Expose separate counts of indexed,
   detached and reader-only code when evaluating cleanup. A fixed number of epochs is unsafe.
   [Erlang's code replacement](https://www.erlang.org/doc/system/code_loading.html#code-replacement)
   similarly redirects qualified calls, but its old/current model can purge old processes.
   Kagari's 128 valid retained invocations cannot tolerate that policy.
   [HotSpot's dependency cleanup](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/code/dependencyContext.cpp#L149-L171)
   also separates unlinking from safe reclamation of dependency records. That distinction is
   useful without adopting frame deoptimization.

No production fix, new API or artifact version was applied. These probes establish specific
orderings on an unwind build. They do not establish all scheduler interleavings, timing costs,
fairness, or safety under process abort.
