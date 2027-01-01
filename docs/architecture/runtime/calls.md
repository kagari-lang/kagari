# One call through the Runtime

## Selection and frame entry

A typed host handle binds an exported checked declaration to its linked program.
The actor checks that binding and argument carriers before entry. A direct script
call uses the checked outgoing scalar/reference bank windows. A dynamic call also
uses the receiver's exact applied interface table.

After conversion, a synchronous call resolves the adopted slot to an index
and borrows its prepared definition. Scratch sizing, frame admission, JIT
sampling and entry selection share this borrow. The interpreter consumes
it on the first frame only. A transfer, resume or retained computation uses
its own selected definition. The borrow cannot outlive the admitted drive.
Checking a reserved native call still requires the actual stack headroom
at machine entry.

The [linker](../../../crates/kagari-runtime/src/code.rs) records the end of
the local slots and the end of the whole window in each bank. For example,
two local references and three outgoing slots give boundaries 2 and 5.
At base 10 the caller stages arguments starting at 12. Returning from a
narrower child restores the bank to length 15 and clears slots 12–14.
The limits apply even when this particular call passes a single reference.

The VM admits a frame with the selected body, bank bases and continuation.
[Scratch](../../../crates/kagari-runtime/src/vm/scratch.rs)
checks representable bank and lease indices and the current byte limit.
The charge includes unused capacity in both banks, frames, retained images
and guard cleanup storage. Growth budgets the proposed allocations before
changing lengths. When storage fits, a direct or validated closure call
in the active image and a return to a caller register can switch frames
inside the dispatch loop. [Call handoff](../../../crates/kagari-runtime/src/vm/call.rs)
handles other script frame transitions, including growth, retained images
and returns to static initializers. A frame or queued task retains that
exact executable body.

Live synchronous calls and task drives borrow scratch from a thread-local
pool. A loan moves the box owning the bank headers. A missing or
unsuitable loan allocates one header. Returning a loan clears the banks
and drops retained owners.
The pool accepts up to eight idle loans per thread with at most 64 KiB
of committed bank capacity each. A larger loan is discarded. No pool
borrow survives into execution, allocation or destruction. A fixed actor
keeps its own synchronous scratch and checks its size before reuse.

Linking selects component effects from verified access rows. Moves use
the source home directly. A reference stage with room for component roots
also needs cleanup when a plain reference replaces a wider value. Ordinary
instructions skip both access lookup and result conversion. A cold static
load retries its original site after initialization. Native calls commit
their own results. The native projection sees the underlying operation.

For a type with a [component home](../../plans/value-layout.md#canonical-vm-frame-layout),
the logical reference position also names disjoint root and scalar
spans. The caller stages the value there. The linker records both
bank ends including all additional positions. The child starts beyond
each bank with component storage and overlaps outgoing arguments in
each ordinary bank. A scalar pair can therefore keep its words across
a call while the child consumes reference arguments in place. A vacant
reference input may still require a copy from the scalar stage. Parked
frames use the same two independent boundaries. Admission clears
unused outgoing roots and preserves the caller's live homes. For example,
`Result<Player, Enemy>` moves one tag and one active edge. A pair
of those two objects moves two edges.
A return supplies the whole value before guard cleanup and child
release. A provider returning a managed value, a script result
crossing layouts and a resumed reference use the same
[register commit](../../../crates/kagari-runtime/src/vm/frame/boundary.rs).
For an immediately ready or parked await, keep the reply rooted and
the old destination intact until decoding succeeds. Advance the PC
only on success. The active caller resumes using the body that
accepted the value. A retained caller resumes from its own lease.
Across different layouts the boundary keeps the source roots through
conversion. An allocation failure leaves the destination intact.

For `next(x) = inc(x)` and `inc(x) = x + 1`, the VM admits both
script frames and executes the checked add in `inc`. A storage
shortfall stops at the corresponding call. Native compilation can
eliminate both frames under current binding. The add still reports
the body and word of `inc` on overflow.

## Same-image machine calls

Consider `retain(make(17), make(3), spare, divisor)` in the
[handoff fixture](../../../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr).
The two constructors run left to right. The second can collect.
The caller must protect the first result. Inside `retain`, the first
array must survive another call to `consume`, even though it is absent
from that call's arguments. A successful nested return makes the result
reachable from the caller before the child disappears.

[Direct projection](../../../crates/kagari-bytecode/src/native/jit/calls.rs)
keeps the wire target, argument placement and result destination.
Each projected return names its own source and exact PC. The
[image compiler](../../../crates/kagari-codegen-cranelift/src/jit/compact.rs)
declares local targets before emitting calls, including recursive edges.
One finalized module owns the graph. The active invocation pins that
module. A different image, exclusion or sticky reentry failure prevents these same-image calls. A Host scope does not by itself
change script call admission. Host operations expose the active operation
and use the original field or Native adapter. A private target
can attach its own literal table on first read.

Only eligible noncollecting cores export leaves. When a checked local
call misses, its stateful target cannot supply a leaf. Go directly to
ordinary Runtime admission at the original PC with the evaluated
arguments. Without a local route, including in a retained general
entry, the caller can still consult the current leaf directory.

Before committing a reserved call, require room for at least one
eligible [entry and its stack bound](../../../crates/kagari-exec/src/jit.rs).
On execution recheck the actual remaining stack before entering the
implementation. Prefer current code when eligible and its bound fits,
otherwise use general code if it fits. The admitted image index and
frozen publication determine eligibility. The local lease pins the
selection across callbacks. Exclusions or a sticky reentry failure
withhold private permission independently of available storage.

A body with a full or partial image expansion or a terminal call
reserved in its stack bound has a distinct general entry. That entry keeps the original calls for retained and explicitly forced public
execution. The current entry and its private callees can use the
expansion without testing activation at each site. They still check
dynamic receiver identity, physical admission for surviving machine
calls and all operation-specific guards. Other bodies share code. Charge all emitted text to the image, and only current
implementations to the largest private stack bound.

[Linking](../../../crates/kagari-runtime/src/code/compiled.rs) attaches
the ordinary stable slot alongside the dense target. A [JIT publication](../../../crates/kagari-runtime/src/compact/jit.rs)
owns a single flat table. Named bodies use their stable slots. Exact
methods follow that prefix and a final null slot stands for missing
implementations. Leave the table empty until a leaf is available.

The [engine compiler](../../../crates/kagari-runtime/src/compact/jit.rs) owns one
queue. Tiering and hot retained loops submit work to that same worker.
An eager engine starts the worker on demand when linking an eligible
retained program. Each publication still owns its own exports and
lifetime. Tiering extends an immutable snapshot of earlier exports
before publishing the next batch. The snapshot owns its executable batches. The [activation](../../../crates/kagari-runtime/src/vm/jit.rs)
freezes the worker clock and the latest visible adopted batch together.
A retained caller can enter the general implementation for its exact
definition and read adopted bindings through synchronous reentry.
Each present entry names the noncollecting core and adopted trap body.
No historical image pair is cached. A null table or entry leaves
the original call intact. See
[retained leaf calls](../../spec/jit.md#code-lifetime-and-reload).

For example, a call from module A to a literal-free B wrapper and
then to B's `label()` still carries A's table. The leaf checks the
invocation's module index and takes the ordinary bridge to install B's
table. With B as the outer caller the leaf can run directly. The
index is meaningful only within the pinned image.

Host schema registration creates an empty [store](../../../crates/kagari-runtime/src/host/store.rs).
Only outer ingress issues new handles. Revocation leaves a slot behind,
so an empty slot vector rules out even stale proxies throughout a drive.
Use that fact only where a guard replaces an actual Host check.
[Tail plans](../../../crates/kagari-bytecode/src/verify/layout.rs) classify
the concrete fields of a struct and each variant independently. A reference
array uses its verified element type. The
[carrier rule](../../../crates/kagari-exec/src/abi/representation.rs)
excludes a Host proxy and a transparent tuple in ordinary storage. For
example, an array of players defined as script structs can use a
reservation even after a Host call. An array of Host players still needs
the original storage check. Never infer transitive safety from the
outer type. A closure with captured edges or a Buffer receiving a new
edge needs the stronger exclusion or the full retention walk. In a
[partial expansion](../../spec/jit.md#non-collecting-reservation),
combine the same activation flag with stack admission before skipping
a closure. The original constructor and physical call still handle
issued handles, admission misses and nonempty traversals.

`through(callback, value)` in the same fixture can see either a
scalar capture or both an array and a scalar. Projection indexes
generated bodies by signature once, then drops the index. Up to eight
alternatives across a caller can use its existing call budget.
When the sites together exceed that limit, [projection](../../../crates/kagari-bytecode/src/native/jit/dispatch.rs)
follows evaluated constructor IDs through explicit direct-call inputs.
For example, two callback parameters of the same type may have five
matching constructors but only one observed source each in the image.
Propagate candidates separately for the two inputs. Pool them by
signature for local choices. Stop propagating new IDs after one
overflow witness. An overfull group cannot select an arbitrary prefix.
The prediction survives argument staging, but exact expansion still
requires access to the original definitions.

Runtime
[assigns a short identity](../../../crates/kagari-runtime/src/code/closure_tags.rs)
to each projected target of a dynamic call before specialization.
The interpreter and native constructor put the same value in the
callable header. A match selects a private target and fixes
both capture prefixes. Each route checks its own physical requirements.
[Terminal transfers](reload.md) may borrow captures of the same definition
across adoptions. A local arm that can transfer to Runtime additionally
requires the actor's row to select the current image. Named and untagged
receivers take the original call.

The dispatch identity names one defining unit and local body. Successors
and sibling drafts share a pool. Zero keeps ordinary selection and
65535 identifies named functions. The defining unit returns its tag
at final drop. Each actor's [callable table](../../../crates/kagari-runtime/src/heap/callables.rs)
maps a generated tag to a one-based row holding the exact body and lease.
Zero in the index denotes absence. Only untagged generated values need
individual weak address keys. After reload a new body at the same wire
index cannot reuse the old tag while any actor retains its lease.
Ordinary dispatch recovers the selection from the rooted receiver.

The first mark of a tagged instance marks its actor's row, even with no
captures. A private header flag distinguishes closures from unrelated
objects with the same numeric tag. Clear row marks at the start of each
trace. Prune only after the complete trace and external weak callback.
Repair any moved index before dropping a lease, since a backend owner
can unwind during destruction. A later mark starts afresh.

For a generated closure capturing `x`, each execution must create a
distinct object, even if its first consumer never calls it. The linker
combines the exact body and the allocator class into a request local to
the pinned image. Only the [heap](../../../crates/kagari-runtime/src/heap/storage.rs)
interprets it. Older images keep the ordinary constructor. After handle
issuance this also applies to closures capturing references. Counting
backend entries leaves selection and tier sampling enabled. A separate
diagnostic switch explicitly requests public entries.

```mermaid
flowchart LR
  A[Verified MakeClosure] --> B[Check capture roots and weak capacity]
  B -->|miss| C[Original PC with staged captures]
  B -->|fit| D[Reserve existing page slot]
  D -->|miss| C
  D --> E[Use the tag binding or register a weak address]
  E --> F[Fill header and captures, then root result]
  F -->|last instance unreachable| G[GC retires the binding before reuse]
```

No collection or reentry can intervene from reservation through retirement
of the outgoing roots. While the object is live, the ordinary graph keeps
its captures reachable. The weak entry keeps only the code alive.

The shared [inliner](../../../crates/kagari-codegen/src/compact/graph/inline.rs)
chooses sites from the same frozen batch. It ranks loops and
opportunities to expose aggregates before estimating relative growth.
It clones SSA definitions, snapshots and joins, splits the caller and
reconnects all successful returns. Every cloned instruction retains
its original body and word and the full chain of caller coordinates.
A loop carries its original back-edge poll. An expanded store executes
in program order. A later trap cannot replay any completed work.

For a dense integer match, the defining switch owns one
[column encoding](../../../crates/kagari-codegen-cranelift/src/jit/compact/column.rs)
per JIT image. Two callers can both use inline scope one for the same
lookup. The [graph check](../../../crates/kagari-codegen/src/compact/graph/check/origins.rs)
preserves the defining function, original switch word, lower bound and
values. Each expansion uses that function and word to find the column,
keeping its own selector, range check, destinations and default edge.

A [partial expansion](../../../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
can defer an identity to the residual call, bypass recursion or select
a scalar path around a nested call. Only total, read-only operations may select the
path. A miss enters the original call with its evaluated arguments.
When the bypass only polls and the residual only calls, the caller
can decide without spare child storage. A miss still admits the original
call. For deferred work, check admission and execute the original call poll
before the first observable operation. A checked increment before
a depth test can run on this path when the test is independent of
the increment. Keep its original position relative to other effects.
When all paths to the residual call except admission misses are proven untaken
after argument substitution, no physical child is needed. The final
branch proof folds the admission decision while keeping the successful poll.
Reject conflicting effect sequences, dependencies through a branch
or a join, changes in binding and unrepresentable safepoints. See the
[storage contract](../../spec/jit.md#non-collecting-reservation).

### Private handoff and admission

After expansion, the shared [schedule](../../../crates/kagari-codegen/src/compact/physical/call.rs)
separates transitive effects from stack admission. A recursive scalar search
can need a stack check without live roots. A single allocation miss can make
a body collecting even without recursion. The [Cranelift plan](../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
binds surviving routes to concrete targets; unresolved calls use Runtime.

Rust calls only the [platform C entry](../../../crates/kagari-exec/src/jit.rs).
A standalone entry uses Runtime banks directly. An adapter loads the checked
inputs and calls its core using the same [Fast convention](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
as a generated caller:

```text
Fast(ctx, [group_out], [receiver or environment], roots..., typed args...) -> (control, payload)
```

The optional caller-owned group area immediately follows the context.
Only a noncollecting closure leaf can borrow the two capture bases. Other
cores receive captured values before user arguments in each bank. Roots are
opaque words. Scalars use their Compact register types. The target assigns
registers and overflow slots. Whether a core can stop in Runtime affects its
storage and export eligibility, not the signature order. Reloadable Cranelift
AOT retains context calls and [LLVM AOT](../../../crates/kagari-codegen-llvm/src/function/abi.rs)
retains its own closed scalar `fastcc` convention. Neither uses the JIT walker.

The [verifier](../../../crates/kagari-bytecode/src/verify/structure/interfaces.rs)
retains the position of the declaring view in the receiver's applied
trait closure. The [catalog](../../../crates/kagari-bytecode/src/catalog/interfaces.rs)
pairs each ancestor with the same concrete receiver's exact local
table in that order. Aliases use the physical supplier. Both current
substitution and residual calls consume this relation.

The [interface linker](../../../crates/kagari-runtime/src/code/interfaces.rs)
resolves the physical supplier, ancestor applications and targets once.
The interpreter uses those relations directly. Native linking flattens
them into one array of word indices. A stable application indexes its
row base. Positions before the base hold ancestor bases, in reverse
order. Starting at the base each method ordinal holds a binding slot.
For example, if `Step` extends `Offset` which extends `Base`, and
`bias` is the first method of `Base`, a `Step` box at application
`a` selects `rows[rows[rows[a] - 2]]`. Calling the first method
of `Step` instead selects `rows[rows[a]]`. Each physical supplier
owns its own row even if the current code has no corresponding call
site. Only the receiver and application survive in the box.
The adopted publication identifies the callee for fault reporting.

Projection fixes the private method signature from the verified
declaration and first parameter, independently of visible applications.
If that parameter is a scalar, pass its bits as the first i64 after
the context and any group output pointer. The method unpacks them to its
register type. For `value.mix(input, scale)` with a scalar result, both a
boxed f64 and a managed receiver
thus use `(context, receiver word, input root, f64 scale)`. The same
core accepts a direct machine call, a stable import or the public
adapter. The receiver word of a scalar method never enters the root
set.

[`JitCapacity`](../../../crates/kagari-exec/src/jit.rs) expresses permission,
not a storage budget. `CURRENT` permits current-image routes and eligible
adopted bindings. `RETAINED` allows only ordinary stable slots in the
adopted directory, not image-local closure dispatch. `INACTIVE` disables
both. A reserved edge relies on the admitted variant. A checked local edge
requires current permission; a bound leaf also requires a populated, compatible
entry. Keep the same pinned target from check through call.

Before entering code, check the final frame size including the adapter
and reserve helper headroom on the embedding thread's stack. The
[Cranelift bound](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
counts linkage and the final spill, save, slot and outgoing argument areas.
The caller owns incoming stack arguments and Win64 home space. Include
the deepest inline probe, which can touch beyond the allocated frame.
Runtime samples SP and remaining thread stack in the fixed public caller,
leaving 128 KiB for helpers and failure handling. Private nesting also
preserves 128 KiB for a synchronous Rust drive. Reentry probes again.
The three-register C entry is invoked directly. Cranelift's
fixed outgoing areas keep SP stable from a private check through the call.
Before a checked edge, compare caller SP with the segment floor and then
compare their unsigned distance with the selected core's immutable peak.
[Generated checks](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
use the local target's final bound or the frozen directory's maximum export
peak for an indirect call. A shortfall takes the ordinary call at the original
PC with the same evaluated arguments. No private edge reserves a VM frame,
appends a PC or subtracts a bank displacement from a shared budget.

Reserve the deepest unchecked call path once in both cancellation modes.
[Stack evidence](../../../crates/kagari-codegen-cranelift/src/jit/compact/stack.rs)
joins emitted call offsets with lowering tags and direct relocations. Check
final direct destinations or transparent veneers before publishing the image.
Remove leaves iteratively, rejecting unchecked cycles and overflow. Take the
maximum of transient probe reach and the held frame plus the largest
unchecked child peak or helper linkage. Adapters are separate callers;
internal calls skip them.
Siblings and loop iterations reuse the reservation. The module owns the
read-only bound table indexed by the same function ID as each checked call.
A public caller too close to the thread stack limit can take
the general entry from the start. That implementation admits each
original call only when reached. Enabled cancellation retains the original
poll on either path.

For `before = p.hp`, `d = calculate(enemy, x)`, `after = p.hp`,
[shared native memory analysis](../../../crates/kagari-codegen/src/compact/graph/memory.rs)
can replace the second read with the first SSA result on a normal return.
The Compact slot can be overwritten in between. The defining value must
dominate the reread and every path between them must preserve the field.
A possible alias write, lazy static initializer, dynamic call, suspension
or Host reentry blocks reuse of mutable fields. Traps still terminate at
the original operation. Immutable fields make no assertion about objects
reachable through their contents.

A negative write summary from an ordinary callee is valid only under
its selected installation. A JIT entry using it keeps an independent
general entry for callers with other bindings. Retained compilation
recomputes the proof after adopting slots. A closure created before
`calculate` acquired an assignment to `enemy.hp` therefore sees the new
value when `enemy` aliases `p`. The VM executes the original reads.

An [expanded call](../../../crates/kagari-codegen/src/compact/graph/inline/splice.rs) uses the caller's values. Its private temporaries
belong to the generated frame. It needs permission to substitute even
when it consumes no spare Scratch space. A miss uses ordinary admission
at the original site with the evaluated arguments.

A partial expansion's `FrameFits` follows the residual call's admission:
a reserved edge already fits; a checked edge needs the same permission and
SP check as the call. The successful prefix still polls before effects.

[Bounded self-recursion](../../../crates/kagari-codegen/src/compact/graph/inline.rs)
uses the same expansion and growth limits. A call that remains after
unfolding is an ordinary machine call with the same permission, stack and
fault rules. With two levels expanded, a path of three recursive
transfers needs one new physical activation. All three polls and both
sides of a branching recurrence retain their evaluation order.

### Root placement and return sites

The [bytecode analysis](../../../crates/kagari-bytecode/src/verify/roots.rs)
solves local reference liveness over the sealed reachable graph.
Start with the live continuation, including any used result. A
call defines its result on success, so the suspended mask
excludes that definition. Add local reads, including the receiver and
any local array run, to obtain the input mask for the original operation.
The [map](../../../crates/kagari-exec/src/roots.rs) describes one exact
body. At collection, the VM also protects the previous contents of
a component destination until the whole result can commit. Use the
installed VM access or the native call's logical output for this step.
For example, a managed reply can still fail validation while its
caller holds a live reference and scalar pair.

Each synchronous body owns this map across the interpreter, JIT and
AOT. [Frame publication](../../../crates/kagari-runtime/src/vm/roots.rs)
records the original operation's position and the phase of its roots.
Observed execution keeps the full initialized bank. Async frames retain
their independent park and watch policy.

* [Calls through Runtime](../../../crates/kagari-runtime/src/vm/jit/call.rs)
  publish the suspended site. Admission, capture copying and receiver
  transfer cannot collect. Before the first possible collection the
  child or Native window owns its inputs, including the unboxed
  [interface receiver](../../../crates/kagari-runtime/src/vm/interfaces.rs).
* [Active effects](../../../crates/kagari-runtime/src/vm/jit/effect.rs)
  publish their inputs. A fused concatenation consumes that mask before
  constructing its temporary array. The join can then collect even if
  the constructor did not. Reapplying the original mask could discard
  the new array.

When allocation pressure requires collection, resolve each VM root site
through its frame's exact lease, including retained code. Clear dead
homes once in the local prefix before tracing the initialized bank.
Never extend this clear into an overlapping child or outgoing window.
Partially staged arguments remain rooted even after their source locals
die. If a later site replaces a publication before collection, its own
verified mask describes all locals then required. No bank pointer needs
to survive a resize. Poll failures and completed returns cannot replay
the operation.

The [verifier](../../../crates/kagari-bytecode/src/verify/flow.rs)
intersects definite types and joins the **maximum possible staged
reference index plus one** at incoming edges. A scalar move dirties the
window even if this count stays zero. A consuming operation resets both
facts. Only nonempty incoming reference prefixes need a record in the
verified product. Projection addresses them by function and instruction
ordinal. No external product supplies these proofs.

[Projection](../../../crates/kagari-bytecode/src/native/ssa/definitions.rs)
marks the exact root destinations of an uninterrupted suffix in the
new operand range, then fills that range with the evaluated definitions
in declaration order. Remove only a complete run of distinct moves.
The argument record carries that decision through substitution,
linking and ordinary dispatch. A Native leaf borrowing real roots
materializes the window on both routes. Other private operations
can use the definitions and reconstruct the window on a miss.

[Physical lowering](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
gives a banked core a fixed machine-stack window. Initialize parameters
and clear remaining root words, including the outgoing area. Track staged
prefixes through joins. Before exposing a window, initialize any gaps
without overwriting earlier arguments. A non-consuming operation keeps
those arguments alive; a consuming operation retires the entire window.

For instance, suppose one path writes outgoing slot 32 and a second
path skips that move. A zero-argument call is valid on either path.
The first path needs its first 32 holes initialized and the second
needs 33 nulls at the join. An operation that can collect before
the call must retain the first path's staged value. The call consumes
all 33 words even though the argument count is zero. A separate cold
operation reserving another 200 words changes the window extent, not
which inputs the zero-argument call consumes.

A local reference has one placement at every join. Private leaves
and expanded regions use SSA throughout. In a physical frame the
[lowering](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
compares static counts per home. Keep the local in SSA when live
appearances before and after potentially stateful instructions do
not outnumber reads, writes and ingress. A reserved unframed call has
no transfer cost. A checked edge can miss even with a noncollecting hit. Otherwise use the initialized
bank directly. A body without a map uses the bank for every local.
For example a loop rotating two inputs can keep both in registers,
while objects first read after dozens of later allocations can stay
in their homes. Placement never changes a root's lifetime.

For a potentially collecting private call, [placement](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs)
selects suspended locals and the previous root of a mixed result. Spill
live SSA references before the call. A core defines local parameters
directly from its incoming values and stores them in fixed stack homes.
An unmodified input already occupies its mapped word. A standalone entry
copies even unchanged bank inputs because a younger core may reuse its VM
slot. A noncollecting edge has an explicit empty root set.

Initialize all local homes at ingress, including old group destinations
that have no SSA use. Initialize outgoing gaps on staging, joins and
before exposing a frame. A failed child bypasses recovery. On success
renew any relocated entry base, reload live references and clear unmapped
locals, even for an empty suspended set. Otherwise a later grouped call
could expose a dangling word.

For a restore that would emit a clearing loop, save the invocation's
`stop_epoch` before calling. A no-stop child leaves every address valid.
Branch to the cold restore only if the current epoch differs from the saved
value. Clamp the saved value below saturation so a saturated counter always
forces recovery. Short straight-line restores omit the comparison. Both
use the same emitter and the same maps.

Scalar locals are SSA values. In any body, a scalar argument can
outlive the local value it captured. A move of 7 followed by a write
of 9 to the source still passes 7. Each predecessor supplies its own
evaluated value at a join. Materialize the selected inputs for Runtime,
including on a private admission miss. The C adapter reads canonical
words before entering the core. A private edge and an expansion
[bind the same typed definitions](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs).
Unpack captures and any scalar method receiver at their ABI boundary.
Each [consuming operation](../../../crates/kagari-bytecode/src/verify/flow.rs)
retires the whole outgoing window, including arguments outside the call's
actual range. A non-consuming effect can intervene. For example, a
caller can stage its second argument, allocate an array, then stage
the first argument. The second scalar stays in SSA across collection.
A reference in the same position must remain rooted throughout.

A core spills only the declared scalar operands for a Runtime operation.
Root-free calls can lend an explicit native-stack snapshot. Neither scalar
storage nor an interior address is a GC root.
A successful scalar return defines the caller's typed SSA
variable at that exit. A reference first merges in a private pointer
variable. Use the continuing parent root window for the result.
A miss cannot reach the success join. Unit carries no result word.

For [scalar snapshots](../../spec/codegen-backend.md), one ordered
range identifies the evaluated operands. Each expanded body owns its
value IDs. Restore the caller's table before publishing its result.
An uncommitted miss uses the original checked spill.

For a complete adjacent sequence of outgoing root copies, the
[argument proof](../../../crates/kagari-exec/src/jit.rs)
can identify each original local. The bytecode projector keeps this
mapping on a call. After linking, physical planning and lowering use
the same evaluated operands for installed primitives, fixed constructors
and immediate variants. The hit consumes locals directly. Construction
reads the final input before replacing even an aliased destination.
Before an uncommitted miss, rebuild the original arguments in both
banks. An intervening effect or incomplete input keeps the physical
staging moves. A local array run uses its own live declarations.
After success clear the initialized
prefix, including arguments outside the selected range. Short clears
use individual stores. Larger ones use a bounded loop with no transfer
point. The expansion limit controls just the local machine sequence.

### Stopping a JIT segment

Each Runtime → JIT invocation links one same-thread [NativeSegment](../../../crates/kagari-runtime/src/vm/segments.rs)
for the duration of the C call. Validate bounds before opening a native
window or charging entry counters. The stack-local record borrows the exact
`JitImage` selected after rebinding, saves the bounds, ingress and index,
and links the previous segment. Publish the callback pointer only after
all direct setup accesses to the invocation. Private calls add machine
frames within the segment. A nested Runtime → JIT entry pushes another. Pop before
releasing its code lease. Only a synchronous stop permits inspection.

The [final site inventory](../../../crates/kagari-codegen-cranelift/src/jit/compact/origins.rs)
reconciles `UserStackMap` homes with the exact return PC of every `Private`,
`Call`, `Effect` and `Adapter` transfer. Empty lists need explicit maps even
when Cranelift emits no entries. Each function owns one span, optional
tail slot and a pool of count-prefixed 32-bit byte offsets. Each return
site carries a 31-bit word mask or a tagged pool index. Zero means an
explicit empty map. Polls carry no map. [Installation](../../../crates/kagari-runtime/src/compact/jit.rs)
checks ordering, bounds, exact pool consumption and aligned, disjoint homes.
Only a private site can have roots. The separate volatile tail word starts
at zero and changes to one on the first successful self-tail restart.

[Production checks](../../../crates/kagari-codegen-cranelift/src/jit/compact/stack.rs)
verify the frame record, actual call instruction, final target or veneer
and emitted homes. Cranelift 0.139 can also record a tail jump as a call
site. Its [decoder](../../../crates/kagari-codegen-cranelift/src/jit/compact/stack/cranelift_0139.rs)
therefore checks the bytes. The naked exits accept indirect branches via
`endbr64` or `bti c`. Signed return addresses remain unsupported.

At a `Call` or `Effect` callback, record the entry FP and its saved return
PC plus the exit FP and return PC. Validate the boundary, youngest link,
transition kind and word. The entry identity persists across callbacks.
A guard disarms the active stop on every exit, including unwind. Within
one stop the [walker](../../../crates/kagari-runtime/src/vm/segments/walk.rs)
reuses the checked youngest frame and resolves older PCs in the pinned
image on demand. Each pass borrows consecutive root runs directly from
the machine homes so writes reach the suspended caller. For Cranelift x64
and arm64 frames the parent FP and return PC occupy the two words at FP.
Check alignment, thread bounds, monotone links, non-overlap and entry identity.
Stop at the recorded `Entry` or `Adapter`, never follow its saved FP into Rust.
A mapped word lives at `fp - span + offset`. The span locates words; it is
not the bound used to admit the prologue.

With `gc-stats`, each `WALK` row records elapsed nanoseconds, segments,
frames, empty maps, lookups and contiguous root runs across the collector
passes of one stop. This includes the root visitor. The `GC` root interval
also includes other root providers. Do not add the two times.

[Projection](../../../crates/kagari-runtime/src/vm/jit/direct.rs) makes only the
**youngest** core visible in the ingress VM slot for this operation. An
`Entry` already uses Scratch. For a core, the adapter's immediate child is
the ingress even in recursive code; the body number alone cannot distinguish
it from a private copy. Keep the ingress's exact retained selection or use
the private descendant's adopted body as appropriate. Preserve the ingress
return destination and image lease. Replace stale mirrors, charge the new
extents, copy all initialized roots and read only the specified scalar inputs.
A call can supply one range and an effect up to two separate reads.

Publish the operation's checked PC and root phase. Scratch supplies its
roots; the `Call` or `Effect` map has no roots to scan again. [Root enumeration](../../../crates/kagari-runtime/src/vm/roots.rs)
combines VM banks with mapped ancestor homes from **all** suspended segments.
The collector can revisit these alongside scoped roots on each pass, including
pressure retries. On success check frame, image and bank ends, reacquire
possibly moved vectors, copy roots back and restore the ingress. Copy
the scalar window back only for effects with scalar output. Calls have a
separate reply pointer. Clear stale reference mirrors and retire the old mask. On failure leave the
projected operation or failing VM child available for location and unwind.

### Replies and failures

The [verifier](../../../crates/kagari-bytecode/src/verify/structure/ops.rs)
checks each return against the signature and requires a source origin.
The projected return names the bank and local slot. For example, a
function returning either of two arrays reads the selected root at
that exit. The caller knows just the destination. Only verified
returns can succeed. Dynamic arms share the original PC and evaluated
arguments but check their own receiver, selection and stack requirements.
A miss can use ordinary dispatch only before the selected child starts.

Every private arm returns `(control, payload)`. Check bit 31 of control
before using any value. On success the low half encodes Return PC plus one;
the high half can name the source root home. The payload carries scalar bits,
a reference word or no useful value for Unit. Group words use `group_out`;
any root travels separately in the payload. Protect the result at the caller
before another transfer. The C adapter writes a returned reference to the
renewed bank at the indicated home and publishes its own `return_pc` only
on success. Runtime checks the actual Return before consuming the result.

A [synchronous Script bridge](../../../crates/kagari-runtime/src/vm/jit/call.rs)
owns one typed, non-copyable [BridgeSink](../../../crates/kagari-runtime/src/vm/jit/boundary.rs).
It saves frame and image counts, the projected caller and leased operation,
`ResultSlot` and optional `ComponentHome`. The nested drive uses the expected
layout for `vm_reply`. `return_reply` consumes the sink, checks the child and
destination, then commits matching components or a converted result before
releasing the child. It does not infer the destination from a predecessor or
advance the ingress. A nested Host drive gets its own completion. A cold
initializer retains `ReturnTo::Static` and completes or poisons its cell.
A projected descendant can restart itself without owning that destination.
An inlined trap or poll uses its own logical origin and never inherits
the physical caller's restart bit.

The linker marks Guard-capable activations before primitive substitution,
including dynamically selected Native interface calls. A pure length read
needs no Guard floor. The invocation restores the previous floor on drop.
A cleanup panic returns terminal failure before any result publication.
Subsequent helpers and leaves cannot resume the failed operation.

On private failure the high half of control carries the signed status and
the payload carries fault provenance. If A calls B at word 3 and B calls C
at word 8, a trap in C keeps C's body and fault word as each caller rebases
the enclosing call coordinate. The C exit records `JitVmCtx::trap_origin`,
not a result. A callback preserves its first failure. No failure can retry a
started child or undo a committed write. Fault attribution cannot depend on
walking a frame after it returns.

[JIT instruction lookup](../../../crates/kagari-exec/src/jit/origins.rs)
can attribute a checked guard or its cold status code to an expanded
operation. Look up an instruction inside its half-open range in the
defining image. Follow caller positions out to the physical body.
A guard may succeed. Only an actual failure status reports a trap.
An unlabelled instruction has no such path. Never substitute the
nearest label or turn expansion positions into captured script frames.

### Capturing mixed calls

[Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs)
walks real VM children above each ingress, then substitutes that segment's
physical Script frames for its VM slot. Skip adapters and workers. For
`JIT A → private B → VM C → Host → JIT D`, B temporarily occupies A's slot.
Capture reports `D, C, B, A` exactly once. Resolve the ingress from its
saved lease and private callers from the adopted body mapping. Keep the word,
dynamic `tail_calls_elided` and symbols for lazy resolution. Retain up to 128
frames and count all omitted Script frames. A reentry floor limits cleanup,
not capture.

With Runtime's `jit-dump` feature and `KAGARI_JIT_METRICS=1`, each
explicit capture prints `JIT_STACK` and its innermost-first `JIT_FRAME`
rows. Record VM, JIT, private and AOT routes and synchronous Rust reentry
independently. These markers add no Rust frames to the Script trace.

## Native call, prepared slots and mutable services

An exact [installed operation](../../../crates/kagari-exec/src/jit.rs)
can be total for its checked arguments. A square root takes the
declared floating-point width even in a function with no managed
arguments. String byte length, array length and Buffer capacity
all read the same header field. A current entry can expand these
operations without a miss or additional root slots. This includes
an adopted core reached through a retained caller's binding. The
general entry of the enclosing body still has the original Native
call and its evaluated operands. Guarded operations in a shared
entry use the same current-image check as ordinary substitutions.

An [installed Native leaf](../../../crates/kagari-runtime/src/code/compiled.rs)
can return a root or commit a Unit operation without a stateful stop.
Generated code lends the initialized argument addresses and supplies the
logical Guard floor. The linker requires a sealed adapter and a direct
result without an interface conversion. It stores the installed slot in the JIT projection. No
function name or provider address is a proof. Like other installed
primitives this requires the current image, no exclusions and no sticky
reentry failure. Poll the original call before committing the operation. A move
between Buffer positions reuses already admitted elements. An edit
that imports a new edge must keep the storage and parking guards.

```mermaid
flowchart LR
    L[Linked invoker and direct result] --> J[Image-local leaf slot]
    J --> A{Eligible invocation and operation}
    A -->|Yes| R[Read current staged inputs]
    R --> B{All checks passed without GC}
    B -->|Yes| S[Root a result or commit a Unit operation]
    S --> T[Retire outgoing roots once]
    A -->|No| C[Original Native call and PC]
    B -->|No| C
    C --> P[Expose the youngest operation in Scratch]
```

The [leaf](../../../crates/kagari-runtime/src/vm/jit.rs) reads the
running frame's argument windows only for the duration of the call.
For `Buffer<i16>::new(2)` the [heap](../../../crates/kagari-runtime/src/heap/arrays.rs)
can charge an existing 16-byte slot and initialize two zeros. For
`"aé".slice(0, 1)` the same callback can obtain the existing
[static String](../runtime.md#values-and-roots) on an unlimited heap.
For `left.partial_cmp(right)`, only the sealed String invoker and
the [linked ordering layout](../../../crates/kagari-runtime/src/code/aggregate.rs)
authorize the leaf. Read both rooted inputs before the reservation.
The first UTF-8 batch can determine a total order. A second batch
or missing slot leaves both arguments intact for the original call.
Return the declaration's fieldless variant for `cmp` or initialize
an ordinary Some slot containing that variant for `partial_cmp`.
The ordinary adapter also shares fieldless construction with native
Result and Spawn errors. Only a heap payload needs a temporary root
across allocation of the wrapper.

For `buffer.copy(0, buffer, 1, 2)` the same two roots may name a
single Buffer. The [shared edit](../../../crates/kagari-runtime/src/vm/native/buffer.rs)
uses the linked argument counts and the normal heap operations. Copy,
release, swap and left shift only move or retire previously admitted
slots. Check full-width indices, both spans and the non-null success
word before mutation. Copy preserves holes and overlap. The receiver
signals Unit success and never becomes a result root. A committed edit
cannot be replayed. Writes that introduce elements still require their
own storage and retention checks.

A synchronous [Guard](../runtime.md#arrays-buffers-and-guards) acquisition
needs both a cleanup record and a scoped root. The leaf can commit only
when both fit. Otherwise the original operation handles admission.
The [scope](../../../crates/kagari-runtime/src/vm/native/guard.rs) records the
owner, scoped root and previous state. VM scopes use frame depth. Machine
scopes use the guard count saved on logical entry: B can share A's ingress
slot without acquiring the right to release A's Guard.

Bound both explicit release and reverse cleanup by that floor and the
current drive's floor. A release searches for the actual matching receiver
within the owned suffix and compacts scoped roots when needed. Return,
tail replacement, fault, cancellation and panic must restore remaining
scopes without relying on a resumable helper. [Reentry](../../../crates/kagari-runtime/src/vm/reentry.rs)
saves and restores the previous floor independently of VM stack depth.

No leaf may change bank addresses or collect. A miss leaves
both arguments and heap ownership intact. Only the ordinary Native
call can grow the heap, collect, or report a range or quota fault.

A Native call uses an installed adapter and checked import layout and callable
requirements. The [call site](../../../crates/kagari-runtime/src/vm/native.rs)
borrows the executing body and record from its lease. These determine
the outgoing window even after reload. The current installation supplies
the admitted adapter for the target slot. If a Host callback reenters script, the nested frames occupy a distinct suffix. Returning or
trapping releases the inner suffix without invalidating rooted outer values.

For a managed result the [linked adapter](../../../crates/kagari-runtime/src/code/native.rs)
names the concrete carrier before interface conversion. When a Native
function returns a scalar implementing the declared interface, validate
its bits against that carrier and pass the scalar to ordinary interface
allocation. A reference needs a temporary root across this admission.
Both become a single boxed interface value. For a typed `Some` result
the adapter names the payload. An adapter returning an existing
reference carries its actual type and root to materialization. Check them
against the linked type and the actor's current root table before boxing
or publishing. Sealed Runtime operations can return a root directly when
the operation itself establishes the carrier.

For example, a provider storing an array in a
[traced field](../../../crates/kagari-runtime/src/vm/native/traced/typed.rs)
must supply an argument of the type bound at storage registration.
Loading that field uses the same registration even after publication.
Querying the provider again could yield a different type. Likewise, one
[named conversion](../../../crates/kagari-runtime/src/vm/conversion/named.rs)
uses one declaration for admission, layout and root identity. Nested
conversions still validate their actual children independently.

For `state = step(state)`, the checked receiver and RHS are evaluated once in
source order. The returned value becomes visible at the assignment's commit
point. A failure before that point releases the uncommitted result without reversing
earlier completed effects. A later ordinary call selects the current implementation
even when the enclosing code was retained across publication. See
[execution](../../spec/execution.md) and [reload](reload.md).
