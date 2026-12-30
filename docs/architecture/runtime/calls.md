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

For a type with a [component home](../../plans/value-layout.md#canonical-vm-frame-layout),
the logical reference position also names disjoint root and scalar
spans. The caller stages the value there. The linker records both
bank ends including all additional positions. A child of a caller
with component locals starts beyond the complete caller. It binds
each incoming position once and clears the two outgoing root ranges,
preserving every caller local between them. For example,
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
change script call admission. Host operations still publish pending
callers and use the original field or Native adapter. A private target
can attach its own literal table on first read.

Only unframed cores export leaves. When a checked local call lacks
capacity, its framed target cannot supply a leaf. Go directly to
ordinary Runtime admission at the original PC with the evaluated
arguments. Without a local route, including in a retained general
entry, the caller can still consult the current leaf directory.

Before committing a reserved call, require room for at least one
eligible [entry and its stack bound](../../../crates/kagari-exec/src/jit.rs).
On execution recheck the actual remaining stack before entering the
implementation. Prefer current code when eligible and its bound fits,
otherwise use general code if it fits. The admitted image index and
frozen publication determine eligibility. The local lease pins the
selection across callbacks. Only a current JIT frame
with no exclusions or sticky reentry failure receives
active capacity. Active capacity can have zero spare storage.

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
Each present entry names the unframed core and adopted trap body.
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
combine the same activation flag with frame admission before skipping
a closure. The original constructor and physical call still handle
issued handles, capacity misses and nonempty traversals.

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
across adoptions. A pending frame additionally requires the current
selection. Named and untagged receivers take the original call.

The dispatch identity names one defining unit and local body. Successors
and sibling drafts share a pool. Zero keeps ordinary selection and
65535 identifies named functions. The defining unit returns its tag
at final drop. Each actor's [callable table](../../../crates/kagari-runtime/src/heap/callables.rs)
maps a generated tag to a one-based row holding the exact body and lease.
Zero in the index denotes absence. Only untagged generated values need
individual weak address keys. After reload a new body at the same wire
index cannot reuse the old tag while any actor retains its lease.
Publication recovers the body from the suspended caller's rooted receiver.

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
call. For deferred work, check capacity and execute the original call poll
before the first observable operation. A checked increment before
a depth test can run on this path when the test is independent of
the increment. Keep its original position relative to other effects.
When all non-capacity edges to the residual call are proven untaken
after argument substitution, no physical child is needed. The final
branch proof folds the capacity decision while keeping the successful poll.
Reject conflicting effect sequences, dependencies through a branch
or a join, changes in binding and unrepresentable safepoints. See the
[storage contract](../../spec/jit.md#non-collecting-reservation).

After expansion, the shared [schedule](../../../crates/kagari-codegen/src/compact/physical/call.rs)
maps each surviving call site and target to a frame requirement and
admission cost. An unresolved target retains the Runtime call. The
[Cranelift plan](../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
binds admitted calls to symbols and stack reservations.

Rust sees only the [C entry](../../../crates/kagari-exec/src/jit.rs).
A surviving machine target or exported unframed leaf also has an
internal core. The [Cranelift ABI](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
uses Fast. [LLVM](../../../crates/kagari-codegen-llvm/src/function/abi.rs)
uses fastcc for its closed scalar call graphs. Both iterate the same
ordered logical inputs and encode the same two-word reply. These
physical functions cannot call into each other. A context precedes
the required frame state or borrowed capture bases, receiver, explicit
roots and typed scalar arguments. A grouped reply area comes last.
The adapter bridges Runtime banks to this contract.
For a scalar leaf `inc(5)` this lets a generated caller pass context
and the value 5 directly. A child that can expose its frame also
receives remaining capacity. The child returns one value word
and one control word. A terminal success encodes the return PC plus
one in the low half, with an optional root home in the high half.
Bit 31 signals failure. Then the high half contains the signed status,
including positive callback errors. Zero control means the frame is
still unpublished on success. The value word can hold scalar bits, an
opaque reference or zero for Unit. A child never publishes a PC for its
caller. A C adapter publishes its own PC only on success and can
write only a scalar to the output pointer.
Each ordinary scalar input uses its Compact register type, including for
looping bodies. The platform assigns registers and outgoing stack
locations. Only a compatible JIT leaf signature may cross images.
AOT calls retain their own checked boundary.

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

Projection fixes the unframed method signature from the verified
declaration and first parameter, independently of visible applications.
If that parameter is a scalar, pass its bits as the first i64 after
the context. The method unpacks them to its register type. For
`value.mix(input, scale)`, both a boxed f64 and a managed receiver
thus use `(context, receiver word, input root, f64 scale)`. The same
core accepts a direct machine call, a stable import or the public
adapter. The receiver word of a scalar method never enters the root
set. A framed child still uses the regular bank and credit protocol.

For example, an adopted `read(card)` can require only a field load.
Whether a frame can become visible depends on all selected operations
and cold exits. A managed input alone says nothing about visibility.
An [unframed leaf](../../../crates/kagari-codegen/src/compact.rs)
receives the context, reference words, then typed scalar arguments.
Within each bank, captures precede user arguments. The public adapter
loads initialized references from the caller's Scratch frame. Private
callers use the evaluated arguments, reading already staged references
from their window even if their original locals changed. Local root
homes stay in SSA through the last read. A private parameter without
a verified local write retains its incoming definition, including when
expanded from a caller with multiple reaching definitions. Reassigned
homes merge at joins. Collecting frames still refresh live references
from the shadow bank after a transfer. No operation in the core can
collect or reenter. The caller owns the next observable transition.
On a reference return, the private caller protects the returned word
at its destination. The public adapter instead uses the supplied
home to store the word in the exact slot Runtime will read after
checking the returned PC. Neither operation can collect. A fixed-array read can return an index trap directly.
Variant checks, guarded Buffer operations and stateful helpers still
require a recoverable frame.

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
An unknown floor or a shortfall takes the ordinary miss before publication.
Scratch supplies the spare
physical frame slots and the reference and scalar bank capacities.
A private child that can expose its frame reserves one slot for its
pending PC and eventual publication as a complete frame. On these
edges [generated code](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs)
checks both full bank ends before subtracting the displacement to the
child's outgoing starts. A shortfall follows the original call, which
can grow Scratch, report a fault or enter another backend. A
leaf that cannot publish needs only permission and machine headroom.

Reserve the deepest unframed call path once in both cancellation modes.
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

Partial expansion keeps a direct call for the slow path. The
[Cranelift plan](../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
uses that edge's final admission for the prefix's `FrameFits` test. A
reserved child already fits, even when its parent has a frame. A checked
edge uses its scheduled demand and the same physical SP check as the call.
Without a private route the original
demand still applies. The SSA graph can retain the test even after
branch folding makes its result unnecessary.
Only a proven reservation lets the test succeed without reading credit.
The successful prefix still polls and the slow path still owns its call.

[`JitCapacity`](../../../crates/kagari-exec/src/jit.rs) packs these four
amounts in unsigned 16-bit lanes. Clamp available space to 32767 per
lane and decline demands above that limit. Subtract once. If every
lane fits, no borrow occurs and all high bits remain clear. Otherwise
the least significant deficient lane has no incoming borrow. Its
negative difference sets its high bit even if a higher lane absorbs
the borrow. Never reuse a rejected difference. A child receives only
the verified displacement charge after its full ends have passed.
An eligible invocation can have zero available in every lane.
`INACTIVE` encodes a different decision. Every lane starts at 0xffff,
so subtracting even the largest valid demand leaves every guard bit set.
This excludes even a zero-storage substitution in a retained
body, an excluded activation or one with a sticky reentry failure.
With an admitted table a retained general entry can instead receive
one machine credit. Its publication lane stays at 0xffff, so every
current-image route still fails the packed check. Only a non-null
binding table allows the separate machine lane test. Current children
spend the remaining machine credit of their caller. For caller-checked
Cranelift images this lane grants permission, not stack bytes. Indirect
calls also check SP against the pinned directory's maximum export peak,
without reloading the selected address. For images without caller checks
each credit still covers the larger of the image and export peaks.

```mermaid
flowchart LR
    I[Pinned image and admitted Scratch] --> E[C entry or adapter]
    E --> W[Current caller windows and credit]
    W --> A{Private route allowed and required storage fits}
    A -->|No| B[Original call and PC]
    A -->|Yes| F[Initialize child locals and pass scalar arguments]
    F -->|Can expose state| P[Append parent PC to spare frame storage]
    F -->|No publication| L[Private scalar entry]
    L -->|Success| R
    L -->|Fault| X[Pass child origin and parent PC]
    X --> M
    P --> C[Pass remaining credit, root base and private depth]
    C -->|Unpublished success| R[Protect result and retire outgoing roots]
    C -->|Stateful transition or failure| M[Publish frames oldest first]
    B --> M
    M --> S[Commit windows, copy youngest scalars and clear skipped roots]
    S --> G[Runtime, collection or reentry]
    G -->|Success| V[Refresh windows and complete published returns]
```

[Bounded self-recursion](../../../crates/kagari-codegen/src/compact/graph/inline.rs)
uses the same expansion and growth limits. A call that remains after
unfolding is an ordinary machine call with the same capacity, stack and
fault rules. With two levels expanded, a path of three recursive
transfers needs one new physical activation. All three polls and both
sides of a branching recurrence retain their evaluation order.

The reference bank overlaps the caller's outgoing suffix. Empty user
windows start at that same base even with captures. Read captures before
filling the prefix. Initialize every child local, including unused ones,
even beyond the current vector length in admitted spare capacity.

The [bytecode analysis](../../../crates/kagari-bytecode/src/verify/roots.rs)
solves local reference liveness over the sealed reachable graph.
Start with the live continuation, including any used result. A
pending call defines its result on success, so the dataflow mask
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
* [Private chains](../../../crates/kagari-runtime/src/vm/jit/direct.rs)
  resolve each receiver, publish the same site and initialize gaps before
  exposing the bank to Runtime. An unpublished return needs no map lookup.
* [Active effects](../../../crates/kagari-runtime/src/vm/jit/effect.rs)
  publish their inputs. A fused concatenation consumes that mask before
  constructing its temporary array. The join can then collect even if
  the constructor did not. Reapplying the original mask could discard
  the new array.

When allocation pressure requires collection, resolve each pending site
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
tracks the remaining prefix.
The prefix contains initialized words, including nulls in gaps. The
remaining suffix is null on entry from Runtime. A child can borrow
those words while the parent is executing native code. Only a pending
machine child may leave the suffix uninitialized. Before a sparse
write, initialize the gap. Before
a join, initialize up to the maximum required by its successors. Before
a trap or possible Runtime transfer, complete the suffix **before**
restoring any omitted inputs. A non-consuming helper preserves the
prefix, even across a collection. A requested cancellation completes
the suffix on the cold edge before the poll hook. A clear flag leaves
the prefix alone. None of these facts is a mutable counter in a frame.

For instance, suppose one path writes outgoing slot 32 and a second
path skips that move. A zero-argument call is valid on either path.
The first path needs its first 32 holes initialized and the second
needs 33 nulls at the join. An operation that can collect before
the call must retain the first path's staged value. The call consumes
all 33 words even though the argument count is zero. A separate cold
operation reserving another 200 words changes admission and publication
size without adding 200 stores to an unrelated successful substitution.

For example a child can use slots 4 and 5 as locals and reserve slots
6 through 9. Its caller has already initialized 4 and 5. If the next
child starts at 8, publication fills 6 and 7 without overwriting the
descendant's arguments. A later sibling must initialize its own locals
again. A returned child can leave live words in any part of this suffix.

A local reference has one placement at every join. Private leaves
and expanded regions use SSA throughout. In a physical frame the
[lowering](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
compares static counts per home. Keep the local in SSA when live
appearances before and after potentially stateful instructions do
not outnumber reads, writes and ingress. Otherwise use the initialized
bank directly. A body without a map uses the bank for every local.
For example a loop rotating two inputs can keep both in registers,
while objects first read after dozens of later allocations can stay
in their homes. Placement never changes a root's lifetime.

At a callback, poll, framed child entry, local fault or public return,
publish live SSA locals that can have changed. A nested child can
expose the entire chain. Payload writes and actual argument staging
retain their original order. A terminal private call needs publication
only on failure. On success its returned reference joins the miss
result in the caller's chosen placement. A stateful callback can
replace both the bank and its contents. Reload the base and live
continuation values only on success. On failure never touch the
old base. A successful poll preserves both.

Prefilling child slot zero leaves parent local zero unchanged.
A miss reconstructs deferred arguments from the caller's evaluated
definitions. A successful expansion can omit outgoing root clears
only when the window is known empty or private. Consuming calls
always retire the full window logically.

Scalar locals are SSA values. In any body, a scalar argument can
outlive the local value it captured. A move of 7 followed by a write
of 9 to the source still passes 7. Each predecessor supplies its own
evaluated value at a join. Materialize the selected inputs for Runtime,
including on a private capacity miss. The C adapter reads canonical
words before entering the core. A private edge and an expansion
[bind the same typed definitions](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs).
Unpack captures and any scalar method receiver at their ABI boundary.
Each [consuming operation](../../../crates/kagari-bytecode/src/verify/flow.rs)
retires the whole outgoing window, including arguments outside the call's
actual range. A non-consuming effect can intervene. For example, a
caller can stage its second argument, allocate an array, then stage
the first argument. The second scalar stays in SSA across collection.
A reference in the same position must remain rooted throughout.

A [private child](../../../crates/kagari-exec/src/jit.rs) borrows raw
scalar storage from the published caller's outgoing start through the
admitted capacity. Only the youngest needs to spill operands there.
Every child begins at or above that start, so admission of its full
extent covers all its offsets. A published frame spills in place.
The [consumer](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs)
packs typed values into raw words on demand. An expanded
region owns its own values. Scalar slots still count against the
original limits. No scalar spill can replace a GC root.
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

The [frame exposure proof](../../../crates/kagari-codegen/src/compact.rs)
belongs to the selected compiled body. Consider a checked add reached
through two private calls. The middle frame can transfer to Runtime.
Its PC is already pending. The arithmetic child accepts only scalar
inputs and returns a value or a terminal status. On success the parent
retains its pending count and banks. On overflow the status carries
the exact fault and word. The otherwise unused result identifies the
child body and the parent's call site. Only the pending ancestors need
publication. A checked write to an admitted field or element can
commit in an unframed child. Its effect still prevents treating the
operation as a pure read. Neither a normal return nor a terminal trap
can replay that write. A call with a stateful miss requires exposure
from entry. Polls alone never require a physical activation. A cold
[unframed poll](../../../crates/kagari-exec/src/jit/working.rs) returns
a terminal cancellation status naming the original word and distinguishing
a taken fused back edge. The nearest real caller publishes the failure.
The terminal path cannot collect or resume the discarded activation.

Determine exposure after shared graph edits and before declaring
any machine target. Start with local operations. Include the effects
of every nested expansion. A surviving direct edge to a proven
unframed core needs no separate admission when included in the
caller's bound. Propagate this proof from callees to callers until
no more qualify. Cycles and all paths to a possible admission miss
keep their frames. This order also covers forward calls.

For example, if the middle frame calls an unframed child at word 8
and the child expands another add at word 14, overflow in that add
reports its own body and fault word. Replace only the low half of
the failure result with the encoded call at 8. If the middle
caller is also unframed and entered at word 3, propagate the same
failure to its parent with call word 3. If the child runs through
its public adapter, its frame is physical and the call stays at 14. A native fault has no successful output. A public exit writes
the origin in the invocation context, leaving the return PC and
result untouched. An expanded trap first restores the physical
caller's root state for publication.

The first observable Runtime transition
[publishes the chain](../../../crates/kagari-runtime/src/vm/jit/direct.rs)
oldest first. Runtime reserves one word PC per spare frame at the high
end of the same allocation. A framed call appends its PC there.
Pass the child root base and incremented depth as private arguments.
Each framed private core keeps the count in one native stack word
included in its machine frame bound. The count holds no root.
The public adapter starts at depth zero. A scalar-only public entry
may have opaque callback state, so it borrows a root base only when
an admitted operation needs one.

Before a stateful transfer or native fault, the youngest pending
frame supplies its depth and root base in `JitBanks`. A successful
poll restores the published prefix. A successful stateful callback
resets depth to zero, including a scalar tail restart. Never write a
suspended parent's pointer over a child's fault or a renewed bank.
Publication consumes PCs in order and
writes full frames from the low end. Each remaining frame has room for
at least one word, so this cannot overwrite an unread PC.
Each step clears skipped parent roots and records the exact logical
frame. The image stays pinned through this walk. Resolve each child
once and borrow its prepared body as the next caller. A closure still
requires the rooted receiver's exact current selection. The borrow
ends before the effect or callback.
The transfer identifies one contiguous scalar argument range or
up to two distinct scalar reads. Move these initialized words to the
youngest frame in descending order before initializing new gaps. For
example, moving slots 1 and 3 up two words must save slot 3 before
slot 1 overwrites it. Never rely on spare words after a change of
vector length. Older scalar locals resume from SSA.
Commit the root and frame lengths before any
operation can collect.
An effect, interpreter or Host call can now use the existing precise
scanner, type environments, guard ownership and error handling.
Publication resets the pending count. Subsequent execution uses the renewed
Scratch bases. A published child returns via ordinary Runtime validation.

The [verifier](../../../crates/kagari-bytecode/src/verify/structure/ops.rs)
checks each return against the signature and requires a source origin.
The projected return names the bank and local slot. For example, a
function returning either of two arrays reads the selected root at
that exit. The caller knows just the destination. Only verified
returns can succeed. A same-image closure dispatch must first
match that exact target in the current image.

At a dynamic call, candidates share the original PC, user argument
window and result destination. Each arm loads its own captures and
checks its target's capacity before entry. All pre-call misses
share the same ordinary call. Machine arms that entered with a pending
frame share a completion block. Expanded arms and unframed arms handle their own results. No return or failure
of an actual child can retry the call.

A framed child returns zero control only on unpublished success.
No collecting or reentrant operation intervened. The parent still
has its own base and depth and can immediately protect the returned
word at its destination. A standalone entry clears its outgoing roots. A private core
logically retires the suffix even when it entered from Runtime.
An ordinary continuation in that core cannot inspect the dead words.
Before a stateful transfer it initializes the suffix as above. Its
[C adapter](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
clears the whole outgoing window through the renewed bank on success.
A child returning through a published frame gets the same protection
from Runtime's non-collecting return and caller-window restoration.
Decode the same control word on the completion edge and at the
public adapter. Neither a terminal failure nor an unpublished
success supplies a return PC.

The completion callback receives the control word. Its second payload
is scalar bits on scalar success, a [trap origin](../../../crates/kagari-exec/src/jit.rs)
for an unframed leaf failure, or zero otherwise.
Runtime resolves the actual return word once in the selected body's
[instruction index](../../../crates/kagari-runtime/src/code/control.rs).
An in-range start with the expected return opcode already has a
mandatory verified origin. Publish that ordinal and read any reference
from its original root in Scratch. A numerical
trap publishes pending frames and records the failing instruction in
the physical frame or the invocation's fault origin. Earlier writes
are final. Each invocation
contains failures inside Rust callbacks. A stopped chain unwinds with
status alone and its first failure wins.

[JIT instruction lookup](../../../crates/kagari-exec/src/jit/origins.rs)
can attribute a checked guard or its cold status code to an expanded
operation. Look up an instruction inside its half-open range in the
defining image. Follow caller positions out to the physical body.
A guard may succeed. Only an actual failure status reports a trap.
An unlabelled instruction has no such path. Never substitute the
nearest label or turn expansion positions into captured script frames.

### Capturing mixed calls

[Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs)
reads the published script frames through the outermost caller, subject
to the snapshot bound. The reentry floor limits cleanup. It cannot
truncate a snapshot. Resolve each word using the frame's own lease.
Keep only the symbols needed for lazy resolution after the call.

With Runtime's `jit-dump` feature and `KAGARI_JIT_METRICS=1`, each
explicit capture prints `JIT_STACK` and its innermost-first `JIT_FRAME`
rows. A JIT or AOT entry marks the start of a segment. A private
child belongs to its parent's segment. Record synchronous Rust
reentry independently of the selected execution tier. These markers
occupy spare bits above the verified result or linked static slot.
They add no Rust frames to the script trace.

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
can return a root or commit a Unit operation without publishing pending
callers. Generated code passes the initialized argument addresses and
private depth directly. The leaf can use that depth for Guard ownership
without inspecting unpublished frames. The linker requires a sealed adapter and a direct result without
an interface conversion. It stores the installed slot in the JIT projection. No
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
    C --> P[Publish pending frames before any safepoint]
```

The [leaf](../../../crates/kagari-runtime/src/vm/jit.rs) reads the
running frame's banks, which may be ahead of the last published frame.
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

A synchronous [Guard](../runtime.md#arrays-buffers-and-guards) release
still requires the actual owner at the current logical frame depth.
An acquisition may stay pending only with space for both the GuardScope
and its scoped root. A miss publishes the call chain first. Reverse
instruction order pairs each open with a distinct later release in the
same block. Only block zero can also use the minimum remaining releases
over all normal returns, and only when no edge can re-enter it. Switch
and counted-loop terminators conservatively disable this last step.

The [scope](../../../crates/kagari-runtime/src/vm/native/guard.rs)
holds the actual root, previous state and depth (published plus pending).
A release of another owner at the same depth is valid only for a scope
it holds. It reduces the total at this depth by one. A pending child
starts with zero scopes, so every fast normal return has zero left.
A failure or a stateful callback instead publishes outstanding callers
and marks the corresponding frames from the active scope suffix. Normal
return and unwind then use the ordinary cleanup. No duplicate scope
stack or object address is stored in generated code.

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
[named conversion](../../../crates/kagari-runtime/src/vm/dto/named.rs)
uses one declaration for admission, layout and root identity. Nested
conversions still validate their actual children independently.

For `state = step(state)`, the checked receiver and RHS are evaluated once in
source order. The returned value becomes visible at the assignment's commit
point. A failure before that point releases the pending result without reversing
earlier completed effects. A later ordinary call selects the current implementation
even when the enclosing code was retained across publication. See
[execution](../../spec/execution.md) and [reload](reload.md).
