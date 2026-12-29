# 07 · One execution contract, independent engine frames

## Status and links

**Candidate design, not shipped behavior.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [Execution contract](../../../spec/execution.md) ·
[One call today](../../../architecture/runtime/calls.md) · [Selection](linking-and-code-management.md) ·
[Value model](object-and-value-model.md) · [GC](managed-memory.md) · [Scheduling](async-and-scheduling.md).

This proposal owns the meaning of entry, transfer and completion. The
[execution data model](execution-data-model.md) owns candidate storage and lifetimes. The
[private call ABI](../native-call-abi.md) owns cursors, physical stack bounds and
site layouts; [backends](native-backends.md) own the evidence in emitted code.
Until coordinated cutover, [full pending publication](../../../spec/execution.md#optimized-synchronous-calls)
is mandatory. The first VM change below does not require that cutover.

## Goal and non-goals

Keep small calls affordable in tools, browsers and services. Keep one iterative
interpreter for compiler-free stripped execution. Let compiled Script make
private calls without building a second interpreter stack.

For `out = transform(next())`, suppose `next` consumes a record, `transform`
is an old closure and a callback installs a patch. A capacity miss must not
consume a second record. A failed capture conversion must not invoke the body
at all. A failed result conversion must not overwrite `out`. The next **outer**
drive may see the patch; a nested call still uses this turn's view. These are
independent requirements, not reasons to allocate a common frame object.

No new public API, bytecode, GC algorithm, scheduler policy, universal virtual
call interface, general deoptimizer or second debug VM. Here *machine* means
compiled Script; a *provider* is installed Rust code, not another Script engine.

## Key decisions and invariants

### 1. Who owns a call?

An **activation** is the execution of one selected Script body, including its
entry conversions and responsibility for one outcome. It is a reasoning unit,
not a Rust struct. Recursion creates distinct activations of one definition;
inlining can put several activations in one physical frame. An eliminated call
still owes its checks, effects and fault origin, not a fictitious storage charge.

| Lifetime | Authoritative owner | What it must not own |
| --- | --- | --- |
| Installation / revision | `runtime::code` binds declarations, layouts, providers and slots. The chosen body and its descriptors can come from different generations. | Actor roots, scratch pointers or a grant to any arbitrary actor. |
| Actor | [`Vm`](../../../../crates/kagari-runtime/src/vm.rs) owns heap, statics, Host state, tasks, limits and adopted view. | A machine address valid forever or an active borrow across thread transfer. |
| Turn | Outer call or drive pins its view and permitted execution routes. `Execution` borrows services, effective token and Scratch for active work. | A new revision per inner call, or one permanent cancellation token for every task. |
| Drive boundary | A synchronous caller owns the suffix above its saved floor and the destination of its reply. The scheduler owns admitted tasks. | Permission to pop the caller, consume an unrelated completion or suspend Rust. |
| Activation | Exact selection, current operation when exposed, live inputs, cleanup and return obligation. Use the enclosing pin where sufficient; retain a lease where necessary. | An unconditional heap node, independent copy of all locals or separate reference count per call. |
| Transfer | The producer keeps each needed value alive until its consumer takes ownership. Temporary views end at the transfer. | Cached pointers across growth, callbacks, collection or parking. |

Keep the [existing execution borrow](../../../../crates/kagari-runtime/src/vm.rs),
[Scratch](../../../../crates/kagari-runtime/src/vm/scratch.rs) and `CallFrame` for the VM.
A fixed actor may keep its synchronous storage; a live actor can borrow pooled
storage. Scratch owns capacity, never the semantic lifetime of a value. Charge
committed capacity including slack, retained selections, guards and any future
shadow areas. Check bank arithmetic, heap quota, machine headroom and Rust
reentry depth separately. The same byte limits need not allow equal recursion
depths across engines. Do not charge by source-level call count.

### 2. Three decisions, two ownership transfers

**Select** the computation, **admit** the child, then **start** its implementation.
They can fuse on a fast path but have different failure rules. In particular,
frame admission is not proof that the machine stack still fits. Neither a fresh
entry PC nor a machine address proves an activation has not executed.

```text
caller stages -> selected -> reserved -> child owns inputs -> running -> private reply
                        |                 |                              |
               no child on denial     entry can fail                protect + convert
                                         |                              |
                                    unwind suffix               commit -> retire -> resume
```

| Phase | Obligation and failure owner |
| --- | --- |
| Stage | Evaluate once, left to right. Protect earlier arguments even during a later constructor. Preserve prior writes. An operand fault belongs to its own operation. |
| Select | Preserve the original instruction's receiver checks, poll and failure ordering. Keep caller word and evaluated windows. A failed optional prediction is not a failed language check. |
| Prepare and reserve | Adapt inputs where required, then reserve checked extents, lease slots and headroom. A fit probe cannot consume inputs. A real admission failure belongs to the caller's call site; earlier conversions or effects are not undone. |
| **Transfer inputs** | For a VM Script call, `ReservedCall::enter` binds prefix and users, installs selection and destination, and switches ownership without failure, collection or reentry. The caller is suspended, not retired. |
| Start | Import the child's inputs or materialize its captures once. Failures here belong to the child entry. Choose only an eligible route for this representation; recheck actual machine headroom before its prologue. Never repeat an import to switch engines. |
| Execute | Continue in the selected activation through helpers and nested calls. A guarded inner call may miss before **that child** starts, never by replaying the enclosing function. Keep the faulting operation live for attribution. |
| **Transfer result** | Protect the complete source, check the exit and adapt privately. Commit once to the designated sink; only then release the provider/child protection and retire its suffix. On failure do not publish a partial result or advance the waiting caller. |

At [Host and reentry ingress](../../../../crates/kagari-runtime/src/vm.rs), exposing bank space is **not** admission.
A bad second argument can fail after writing the first. Keep that staging private;
restore the suffix without blaming a nonexistent child. Once published, preserve
the receiver through the last stored-capture read; copy its scalar tail before
any collecting conversion. Frame installation alone is not proof of last use.

A checked ordinary call resolves against the adopted slot. Named values and
ordinary recursion follow it. Generated closures and lexical children retain
their selected code, provider and environment. An interface uses the actual
boxed application, the caller's checked view and current method selection.
Reusing an earlier selection never bypasses dynamic receiver, generation,
loan, limit or cancellation checks. A v1 closure executing under v2 can call
a v2 formatter and then resume v1. No per-instruction epoch test is required.

**Fallback rule.** Distinguish `not applicable` from `fault`. A private miss can
route the same evaluated inputs through normal admission. For an already admitted
fresh frame, an unavailable optional machine entry may leave it for VM import
only if its input representation is VM-compatible and no body work has run.
A machine-only grouped window must meet its selected contract or fail; adapt
before admitting it if unsure. [Selected machine entries](../../../../crates/kagari-runtime/src/vm/jit.rs)
that all fail the actual stack check mean native exhaustion, **not** VM fallback.
`require_jit_entry` governs preparation, not every execution. Preserve exclusions
and required AOT entry policy, including rejection of unsupported scheduling.
Never reselect the Script definition to rescue a failed route.

### 3. Make the interpreter fast without making it another compiler

Keep [dispatch](../../../../crates/kagari-runtime/src/vm/dispatch.rs) in charge of
instruction order, the borrowed cursor and when the loop must exit. Use the
existing `drive_until_boundary` distinction explicitly at call sites:

- **Fresh** selects an execution route, not a new definition. A queued v1 body
  `10 + helper()` first driven in v2 where the entry is now `100` and `helper`
  returns 32 produces **42**. Try machine entry or VM import once. A fitting
  direct VM call can switch frames inside the loop. Keep its selected body in a
  local, not a second lookup or a boxed event. No per-instruction PC write.
- **Continue** resumes the caller or restored task without entry selection or
  another import, even if the saved PC equals entry. Its next fresh child can
  still use an eligible machine entry. Reborrow both banks on every transition.
- **Boundary** returns a protected reply, an attributed fault, or a real wait to
  the driver. Leave the completing frame live above `floor` until its owner has
  consumed the reply. No Rust recursion per VM-to-VM call and no universal event
  returned for each opcode. Keep verified scalar self-tail replacement only when
  selection, observation, cleanup and argument permutation permit it. A [retained
  caller](../../../../crates/kagari-runtime/src/vm/tests/tail.rs) calling a new self target is not that case.

**One placement rule per representation.** Keep the existing
[`CallHandoff` and `ReservedCall`](../../../../crates/kagari-runtime/src/vm/call.rs).
Compute checked user counts after separating receiver/capture prefixes. For an
ordinary bank use the staged base, or outgoing start for zero users. For a mapped
VM caller start beyond **both complete caller extents**, preserving component
locals. Transfer active parts only. Move overlapping users before binding the
prefix. At base 10 with two locals and three outgoing references, a one-user
call at 12 with one capture moves user 12 to 13 before writing capture 12.
On return restore end 15, clear relinquished reference windows, not the locals.
Consume both [outgoing windows](../../../spec/bytecode.md#outgoing-argument-windows),
including surplus staging. A zero-user wire base of zero never targets locals.
Park and advance the body-local `ExecPc` **ordinal**; translate through the
selected body for word attribution. Adding one to a Wide word PC can land on
an extension. Do not apply VM placement to a private machine stack.

**First implementation candidate: one closure selection on a capacity miss.**
Today [`try_call_active_closure`](../../../../crates/kagari-runtime/src/vm/closures.rs)
returns `false` both before resolution and after `try_enter_active` fails. The
outer path can resolve the same receiver and read its prefix again.
[Interface calls](../../../../crates/kagari-runtime/src/vm/interfaces.rs) already retain selection.

1. Keep the original call poll and batch eligibility. Restrict the experiment
   to already validated active VM closures, no selected machine entry, stored
   capture conversion or layout transfer. Unknown, old or unsupported cases
   take existing full resolution. Genuine invalid inputs still receive its fault.
2. Preserve the exact `(index, retained)` from `active_closure`. Even a
   [current-image closure](../../../../crates/kagari-runtime/src/heap/callables.rs) can have a
   unit-local index requiring its selection. Only translated or named targets
   without that owner use the active directory. Check image capacity separately
   from banks and frames. Feed one checked placement to fit or cold reserve
   inside the closure helper; keep precise overflow and resource errors.
3. On a fit, enter directly. On a miss, reserve using the same selection without
   another call poll or receiver lookup. Do not consume `ScriptCall` or clone a
   retained lease twice to probe. Keep indices across growth, never bank slices.
   A prefix borrowed from the heap is valid only across disjoint noncollecting
   Scratch work. Otherwise retain the rooted receiver and reacquire its prefix.
   Split borrows: reserve Scratch, check stack, then enter. Only before entry
   restore the caller ordinal with `RootSite::All` on error. After entry, import
   once through the child's owner; on failure keep the child current. Retained
   children continue via the frame loop, not a directory lookup.
4. If the slow route cannot prove the same caller state and import behavior, keep
   the current retry. Do not cache receivers between calls. Measure hot-path
   register pressure, not just removed lookups on rare misses.

Keep mapped VM homes to avoid boxing. Test [arm64 segment eligibility](../../../../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
separately from admission. Neither [combined VM changes](../../../performance/interpreter.md#dispatch-and-calls)
nor [Mac segment timings](../../../performance/applications.md#arm64-segment-control) predict a call speedup.

### 4. Minimum state at each crossing

| Crossing | Live storage and continuation |
| --- | --- |
| VM → VM | Caller at call word, checked windows, child frame and destination. In-loop transfer and cold admission share the commit rule. |
| VM → machine | Keep the ingress frame, exact code pin, completion destination and entry checks. A successful machine return feeds the caller once, never a second VM execution. |
| Machine → machine | Today use the admitted private ABI including required pending records. Under the [candidate ABI](../native-call-abi.md), use typed calls, stack proof and only the required shadow/capture ranges. No VM record per private edge. |
| Machine → VM | Suspend the machine caller. Today [the bridge](../../../../crates/kagari-runtime/src/vm/jit/call.rs) publishes the chain and drives above a floor. With shadow slots, use a disjoint charged VM suffix, operation site and explicit result sink. No synthetic VM ancestors. Never suspend this synchronous bridge. |
| Either → Rust → Script | Publish the inputs and continuation required by the actual adapter. Release conflicting borrows; keep reservations. Reenter on the same turn above a fresh floor, with independent admission and a protected nested reply. |
| Task → wait → task | Only unfinished awaits park Script frames. Reject a guard or initializer before claiming even ready inputs. Own operand, live state, leases, cancellation and site before release. Resume once, without machine stack, prepared write or loan. [Frameless waits](async-and-scheduling.md) belong to the scheduler. |

**A bridge owns its reply.** In machine A → private B → VM C, the VM frame
beneath C may describe A. Today's [`vm_reply` / `return_reply`](../../../../crates/kagari-runtime/src/vm/jit/boundary.rs)
use the materialized predecessor. Without pending frames, pass B's leased site,
expected transport, protected destination indices and saved floor to the nested
drive. Both direct component return and conversion must use this sink, **not**
`frames[len-2]`. Retire C's suffix without advancing A or writing A's result.
On failure preserve B's site and C's fault through unwind. Check Rust driver
headroom even when C is interpreted; check each later machine entry separately.
A wait crossing a synchronous drive fails with `SuspensionUnavailable`.

**Do not equate a stop with a frame.** Before a collecting transfer protect
last-use inputs, caller continuation, partial windows, cleanup uses and derived
address bases. The child protects consumed inputs before it can collect.
[VM retirement](../../../../crates/kagari-runtime/src/vm/roots.rs) consumes a publication
mask once; the collector may scan the resulting live storage repeatedly. A
second allocation may need the first output, absent from the old mask. Retire
or replace the mask **before** installing such a temporary, even if the first
poll skipped collection ([`StrConcatN`](../../../../crates/kagari-runtime/src/vm/dispatch/effects.rs)). A
suspended mask that omits a needed receiver is not valid for collection until
handoff or separate protection. There must be no stop in that gap. Explicit
inspection needs physical callers even with zero roots; a divide fault needs a
logical word even without inspection. A stack check alone implies neither.

### 5. Completion, failure and cleanup

- **Ordinary result:** `return_local` or direct component commit copies matching
  homes; managed adaptation uses the actual caller layout and destination. A protected
  result must survive conversion and any second allocation. Release guards,
  child and lease after transfer; advance the ordinary caller once. Script
  `Err` and `None` are values. A completed static initializer instead commits
  its cell and retries the parked access, not its preceding operands. Denial before
  `Initializing` leaves an uninitialized cell. Later failure poisons it; even if
  Rust swallows a [recursive cycle](../../../spec/failure-semantics.md#static-initialization-failures),
  cleanup cannot erase the poison or allow the outer attempt to commit.
- **Boundary result:** do not write through the enclosing invocation's reply.
  A machine ingress validates status, sticky state and actual selected Return
  word/type before reading a payload. A Host result needs its own protection
  before dropping execution roots. Task terminal arbitration can still discard
  unpublished success, not replace an already determined execution error.
- **Fault:** record the selected logical operation and origin while its owner
  is live, before suffix cleanup. Preserve nested causes. In a fused loop a
  step overflow leaves the index unchanged; cancellation on a taken edge sees
  the increment. A [physical capture](../../../../crates/kagari-runtime/src/vm/backtrace.rs)
  reports up to 128 frames plus omissions, not every inlined logical activation.
- **Reentry:** [save the floor](../../../../crates/kagari-runtime/src/vm/reentry.rs),
  bank lengths and retained-owner marks. Each scoped owner restores its own
  guards, abandoned initializers, loans, temporary roots and any native cursors
  in dependency order on success, fault or panic. Restore logical ends, never
  stale addresses or old capacities. A provider may handle an ordinary nested
  trap. Terminal failures including observed cancellation and exhaustion stay
  sticky through wrappers. At [provider exit](../../../../crates/kagari-runtime/src/vm/native.rs),
  nested termination wins over applicable cancellation, then provider error or
  success. A queued response is not a determined execution error. Never unwind
  Rust through generated frames.
- **Cancellation:** keep enabled call and taken-backedge checks and explicit
  provider/lifecycle rules. Neither Return, a capacity retry nor GC introduces
  an automatic check. Record the true Return origin for later arbitration.
  Do not split committed effects to service a request. Debug-observed drives
  stay interpreted including callbacks, even on branches without debug events.
  Backend counting is not stepping. AOT scheduling and async resume keep their
  [current restrictions](../../../spec/jit.md#runtime-abi-and-safepoints).

### 6. Ownership and alternatives

| Owner | Proposed responsibility |
| --- | --- |
| `kagari-bytecode`, `kagari-exec` | Keep verified words, flows and projection facts separate from shared layout/ABI vocabulary. No mutable execution stack or actor state in either. |
| `runtime::code`, `vm::dispatch` | Link and classify stable sites once in `code`; dispatch executes the prepared stream. No cache that can bypass live selection. |
| `vm::call`, `vm::frame`, `vm::scratch` | Own placement and transfer, representation conversions and storage reservation respectively. Move duplicated fit reasoning here, not opcode policy. |
| `vm::jit`, `vm::native`, `vm::reentry`, `vm::driver` | Own machine transition, provider boundary, nested suffix and task lifecycle respectively. Keep provider permissions out of code generation. |
| `kagari-codegen` and targets | Derive effects and live transfer obligations on final SSA; prove real machine sites, bounds and placement in each target. No VM pointer retained as a compiler fact. |

Borrow [CPython's in-loop calls](https://docs.python.org/3/whatsnew/3.11.html#inlined-python-function-calls), not adaptive executable words;
[HotSpot's selective machine calls](../../../performance/native-workloads.md#hotspot-call-sites-and-roots), not mandatory stack walking.
Share obligations and differential oracles, not necessarily a Rust helper.

## Remaining steps and acceptance

1. **Independent model.** Run `uv run python benchmarks/tools/activation_handoff.py`.
   The standalone model (`activation_handoff.py`) checks a mutable
   reference window against a value-level oracle: 0–4 users × 0–3 captures ×
   overlapping/disjoint × fit/grow/refuse × six outcomes × tight/padded windows ×
   current/old image = 2,880 combinations, not distinct traces. Earlier refusal
   masks later outcomes. Require each of 16 mutations to fail its designated
   invariant. This models reference transfers and observed cancellation, not the
   optimized branch, real selection, exact GC, Rust lifetimes, stack or speed.
2. **VM-only slice.** Extend [closure staging](../../../../crates/kagari-runtime/src/vm/tests/closures.rs),
   [renumbered interfaces](../../../../crates/kagari-runtime/src/vm/tests/interfaces.rs) and
   [reentry](../../../../crates/kagari-runtime/src/vm/tests/native/reentry.rs) with forced fit,
   partial growth, refusal and post-entry failure. Compare fast and forced general
   execution, both banks, exact fault words, physical routes, releases and actor reuse.
   The current staging test's `before_instruction` disables batching. Instead use
   non-stepping test hooks at selection and reservation, without backend counting.
   Prove the eligible route, one selection, original poll when enabled and zero or
   one admission. Force image-only exhaustion, bank growth then frame denial,
   and import failure after admission. Keep older images and observation as controls.
3. **Mixed engines.** Extend [pending coverage](../../../../crates/kagari/tests/compact_jit/pending.rs)
   with VM → machine → Host → VM → machine, stack denial before and after admission,
   alternating Rust-stack pressure, both B sinks, skipped first collection and
   repeated scans, sticky failure, static cycles, capture and patch. Compare VM
   effects on stripped inputs. Test queued, fixed and cold selections, publication
   between dispatches in one drive, repeated reentry after sticky failure, both
   cancellation policies and observed park → unobserved resume → fresh machine child.
   Require the [ABI cutover gates](../native-call-abi.md#remaining-steps-and-acceptance)
   before removing pending records; no simultaneous publication by two owners.
4. **Price each change independently.** Separate cold load, warm inner calls,
   patch recovery, failures, code bytes, storage and teardown. Use identical-binary
   A/A and alternating release pairs. Count selections, growth, root traffic,
   packs and transfers separately: backend observation disables dynamic batching.
   Keep [W4](../../native-workloads.md#w4-separate-cancellation-from-collection-and-dispatch),
   [NA05-E](../../native-execution.md#na05-e-workload-and-regression-acceptance), Wasm,
   field loops, JSON and callbacks. Investigate repeatable >5% regressions; reject
   displaced costs or no repeatable benefit. A JIT gain cannot waive a VM regression.
