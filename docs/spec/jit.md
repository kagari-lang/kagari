# Kagari synchronous JIT

With the SDK `jit` feature, `engine::with_jit` opts an existing installation into
Cranelift preparation. `Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

Supported synchronous bodies can use scalar and reference arguments, locals
and results. JIT handles scalar operations and control flow, direct and
exact-helper calls, closures, interface dispatch, installed Native calls and
Host fields, statics, and supported managed operations. Unsupported bodies,
including those that suspend, stay in the interpreter. A native caller can
enter an interpreted body, which can in turn call native code.
`require_jit_entry` rejects a missing or unsupported normal artifact entry at
link or update, not unrelated bodies. `kg run --jit` uses this engine
configuration. [Windows AOT](aot.md) shares the same projection, lowering and
Runtime ingress; it supplies a precompiled image instead of compiling at link.
See the [backend contract](codegen-backend.md).

Runtime projects verified bodies before consuming the seal. The
[ordinary call](../../crates/kagari-exec/src/jit.rs) carries its word PC,
binding, evaluated scalar inputs, root range and exact result destination.
Exhausting the substitution budget leaves an independent private call
candidate where the ABI permits one. Both canonical AOT and JIT receive
verified single-writer lengths at successful array constructors and
per-use bounds facts at individual indexed operations.

Once imports
are linked, exact installed adapters may authorize length, capacity,
packed reads, Buffer reads and writes, and width-specific square roots.
Only the exact active installation without exclusions, sticky
failure or execution cancellation may take that route. It requires no
spare Script frame. A selected square root, length, element read or
scalar element write can execute without any Runtime transition,
including inside an adopted private call. The general entry preserves the original Native call
whether its arguments use scalar snapshots or rooted banks.
Where a store bypasses the Host retention checks,
the verified input and activation must rule out a violation. Registering
a schema alone creates no proxies. On a failed guard,
call the original operation at the same word PC and preserve its outgoing
arguments. Keep other providers and result adapters behind Runtime.

## Optional background compilation

`engine::with_tiered_jit` starts eligible code in the interpreter.
A fresh drive can request a hot synchronous entry and a bounded set of
its direct dependencies. An in-progress activation, including its Host
reentries, uses one snapshot of completed batches for all admissions.
A cold image may interpret retained bodies. Never switch an admitted
frame or replay a prefix. Tier choice does not change body selection.
A compiled caller may use a private leaf from another visible batch.
Publishing a later method keeps earlier bindings alive and cannot
change a call in an activation that has already started.

The engine shares one worker and a bounded queue across its images.
Workers own immutable projected input. They cannot borrow an actor,
enter script or publish into another generation. A missing, failed,
over-budget or cancelled optional job leaves interpretation available.
`Program::tiered_stats` describes its exact image and
`SharedProgram::tiered_stats` describes the current publication. Each
reports completed batches, published entries, text bytes, installed table
bytes and the first bounded diagnostic. Tables cover the wire index,
sparse units, machine origins and current leaf directory. They exclude
allocator overhead, shared roots and superseded pages held by active readers.
Batch count does not limit publication. Eager and interpreter configurations return no tiered stats.
`require_jit_entry` forces eager preparation regardless of builder order.
Offline AOT loading never starts a JIT worker.

## Runtime ABI and safepoints

JIT and AOT share interpreter ingress and
[physical storage admission](execution.md#optimized-synchronous-calls).
`Opcode::Poll` is permanently retired, and verified bytecode remains
cancellation-mode neutral. Runtime and native producers use only
[`kagari_exec::abi::native_call::EXECUTION_CANCELLATION`](../../crates/kagari-exec/src/abi/native_call.rs)
as their effective Cargo policy. The default-off `cancellation` feature is
forwarded through the SDK/Runtime/codegen stack. When enabled, calls and taken
Compact back edges check cancellation; the native poll helper never checks GC.
Generated polls borrow the live token's atomic flag through `JitVmCtx`.
Only a set flag transfers to the cold poll hook. A clear flag touches
neither frame nor root bank. Disabling execution cancellation removes
the load and transfer together.
The projection carries the verified program's [integer policy](value-semantics.md#explicit-integer-arithmetic)
into eager and background compilation, substitutions and ordinary calls.
Cranelift selects fixed-width instructions at emission. A fused `ForLoop`
commits a successful step, including a wrapped result, before the branch
test. Only a taken back edge can check cancellation. Checked step overflow
and back-edge cancellation retain
distinct source origins at the same logical word PC. Numeric traps retain the
interpreter's fault kind and word PC.

For an installed zero-argument Native that always reports a fixed
failure, a current expansion can report that failure at the Native
call word. Runtime resolves the message from the admitted adapter
at the faulting instruction. The general entry still invokes the
provider. An arbitrary Native returning `!` can have side effects
and does not qualify on its signature alone. Execution cancellation
keeps the Native call and its poll.

Every invocation has a fixed-layout
[`JitVmCtx`](../../crates/kagari-exec/src/jit.rs) with `return_pc: usize` initialized
to `usize::MAX`. The entry writes its actual terminal word PC to
`ctx.return_pc` on successful return, without calling a poll or effect helper.
Runtime consumes that PC only after successful status and after excluding a
sticky helper failure. It requires a mandatory Return origin identifying a real
instruction start in the selected body, verifies the return opcode against the
result bank/type, then reads a reference result from the still-rooted Runtime
bank. An extension word of a Wide Return is not a valid return PC. Failure status
never consumes `return_pc` or publishes a result. This records the actual Return
for later scheduler terminal arbitration without making Return an automatic
cancellation or GC checkpoint. All context fields, including the poll hook and
`return_pc`, exist in both feature modes; the feature does not change their layout.
See [native ingress and return validation](../../crates/kagari-runtime/src/vm/jit.rs)
and [direct Return lowering](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs).

A verified pure scalar call can use a bounded sequence of typed operations
when current dispatch is guaranteed. A retained caller
cannot use this route. An eligible activation needs no spare frame or
additional bank capacity for eliminated calls. A complete scalar
expansion reports terminal arithmetic faults directly, including
those in discarded computations. Preserve the innermost body and word,
and leave the nearest physical caller at its original call. A speculative
miss instead discards private intermediates and transfers the evaluated
arguments to the original call. With execution cancellation enabled, only a single
direct, pure scalar leaf is eligible. After private computation succeeds,
poll once at its call PC before committing the result or clearing roots.
On a miss the original call owns the poll. A successful poll does not
publish a frame or touch either bank. A failed poll reports the original
PC and origin, including the distinct counted-loop back edge.

The same selection rules apply to verified getters and terminal scalar
setters, to known generated closures with live captures and to exact
interface implementations. An exact interface view can share one action
only when every admissible supplier in the active image proves the same
operation and parameter shifts. A partial list cannot
establish this. Body selection must agree with current dispatch. Read
any used capture or receiver from the live instance.
Field access retains the declaring body's authority. A setter must finish
all fallible checks before committing its store. A later trap cannot
undo it. Only a complete run of argument copies from live locals into
distinct outgoing slots can be moved to the miss path. A call that never
executes cannot raise a storage fault.

A bounded region can compose these scalar and getter actions with
verified reads from the installed provider. Nested operations keep private
temporaries. In a region with speculative guards they share the
outer call's miss edge. Such a region leaves a block ending in a trap
to the original call, including all preceding effects in that block.
A complete scalar expansion executes those instructions in order,
so an earlier checked failure can precede the terminal trap.
Only a returning path can commit. It cannot precede such a transfer.

Small branches may substitute a whole chain under this guard. A
verified loop can participate when its repeated part cannot commit,
collect or require a cancellation poll. Identify a back edge from the
verified transfer, independent of block numbering. Expansion depth
bounds compilation work and determines whether nested polls are required.
Read-only intermediate roots can live in registers only until the end of
the non-collecting region. A miss must resume the original outer call
with the exact already evaluated inputs. A successful substitution
counts no physical callee entry. A block can stage ordinary
field, scalar Cell, array and installed Buffer writes using the same
access and storage checks as the original operations. A nested body
may do this only when every substituted ancestor returns immediately
after that call with no staged writes of its own. Preserve the value
and address at each store. Subsequent field, array and installed Buffer
element reads observe the latest matching write, including through another
alias. Establish full index validity first. Forward the actual stored bits before
extending a packed element or testing Buffer vacancy. Unit still requires
a valid index and occupies no bytes. No unmodeled reader, managed call, poll or
collection can intervene.
Commit the block's writes in program order only if every continuation
must return without a miss, poll, call or trap. For example, a branch
selecting a constant scalar store on each arm is safe. If either arm
can fail a bounds check, the preceding store cannot commit at the branch.
An acyclic full expansion may keep an ordered prefix from its entry
because the same values dominate every exit. Only the returning block
can extend this prefix. Each successful exit commits the prefix before
its own writes. No fallback may follow the first visible store. On any
earlier miss the original call owns the entire sequence, including
effects before a trap.

An expanded [reservation](#non-collecting-reservation) can commit only
as the final instruction before a return, without pending writes. Every
expanded caller on the path must also return immediately. On a miss
before acquiring storage, resume the outer call. On success, fill the
entire object before returning through the private results. No poll,
callback or recovery edge can intervene between commitment and return
to the original caller.

A [same-image direct call](../architecture/runtime/calls.md#same-image-machine-calls)
may share the invocation context and overlap the caller's outgoing
area with the child's roots. Check private permission and machine
stack headroom before entering the child. A bound established at
caller admission can cover repeated terminal calls. Include
the largest such callee's final private stack requirement. Without
that space select a compatible implementation that fits before any
effects, or report real stack exhaustion. When the child can publish,
also require a spare frame and both complete bank extents. A pending
child may reuse the published caller's outgoing scalar storage
for the current transfer. Preserve partially staged arguments across any
non-consuming operation. Retain the precise parent PC and all live bank
contents. Initialize all physical root locals before entry. An unstaged private
suffix may remain uninitialized until first use. At a control-flow
join, a partial argument on even one incoming path can still be a root.
Losing a definite type does not establish an empty slot. Publication
initializes skipped slots and includes the youngest frame's full
outgoing bank without overwriting any staged inputs. Consuming an
operation retires the entire window logically, including unused inputs.
The size of an inline clear alone cannot disqualify an unrelated call.
Before any collection, reentry or error inspection, publish every
pending frame in order. Protect the receiver through target selection
and inputs through handoff. Once the child owns its arguments, the
caller need only retain local roots readable before replacement on
any continuation. Preserve independently rooted aliases, including
Host loans and SDK roots. The executing operation retains its inputs
through their last reads, including any receiver and local array run.
Protect intermediate roots across further allocations by the same
operation. On success the verified terminal determines the result slot.
A private caller may take a copy of a framed child's selected
reference only while the child is pending. An unframed leaf can pass
the selected word directly. Protect the result before clearing its
source or allowing another transition. An internal return must
leave the outer entry's sentinel untouched. A materialized child returns
via Runtime, which resolves references by the actual verified return PC.
Neither path exposes a reference through the C scalar output.
`Runtime::jit_entries()` counts transfers from Runtime into JIT code,
including reentries and faulted entries. A private machine call within or across
images has no Runtime transfer. The SDK's explicit
`jit-entry-counts` diagnostic build also counts those private machine
entries, including faulted children. Expanded operations and AOT
entries contribute to neither JIT count. A diagnostic count does not
establish which edge ran in a different build.

Backend observation counts Runtime transfers and interpreted entries.
It preserves private binding, expansion, retained dispatch and tier sampling.
A private machine entry contributes to diagnostic `jit_entries()` only.
The debugger's observed drive still withholds native capability.

A private leaf without shared staging, polls or stateful transfers
needs no additional Scratch frame or bank space. A checked store
can commit directly when no subsequent exit can replay the call.
A later trap keeps the write. A store that needs a Runtime admission
check still requires a recoverable frame.

An unframed leaf can receive opaque references directly. No root word may
outlive the noncollecting interval without a protected home. Its machine call leaves
the pending chain and root base untouched. On a terminal trap, publish
any pending ancestors, preserve the parent's call PC and identify the
fault by the selected child's image-local body and faulting word.
Check this obligation for each selected dispatch arm. A stateless
scalar helper can satisfy it even if arithmetic can trap. Apply the
same rule after full terminal expansion and across acyclic
private calls whose entire machine stack requirement is reserved
before entry. A private failure result carries the original body
through every unframed child and the call word of the nearest
physical caller. The public entry conveys that origin in `JitVmCtx::trap_origin`
on a native trap. Initialize it to zero for each invocation. A fault
in the physical frame needs no separate origin.

A pure self-recursion can [prepay a bounded subtree](../architecture/runtime/calls.md#same-image-machine-calls)
when every operation and return is proved total. Check private permission,
the input and the worker's machine stack requirement before entry. This
worker uses no additional Scratch, frame slots or pending PCs.
It cannot observe, poll, collect, trap or change shared state. Preserve
both child evaluations. Count recursive machine entries only in the
diagnostic build. Insufficient machine stack or an unproved input keeps
ordinary execution from the start.
The ordinary route owns any failure, including the first failing call
or arithmetic PC.

For generated closures a bounded group of code targets can share the
call site. Resolve the rooted callable against the active image on
each dynamic execution. A matching signature alone conveys no authority.
A short identity may select only a verified target in the exact owning
lease. Reuse requires retirement of that lease. Exhaustion keeps ordinary
selection for every unassigned target, including in a partially assigned group.
Read the live capture prefix before entering the selected body. A miss,
including a retained closure or a missing compiled target, keeps ordinary
selection. A child using literals must match the module that actually
owns the invocation's table, even through a literal-free intermediate.

An incomplete group may use an indirect private entry, including when
no arm fits. The active publication pins a separate directory indexed by
the live tag. Require a populated entry in bounds, the same projection's
verified function signature and explicit bank lengths, and sufficient
machine stack. Recheck on each invocation. An older caller cannot use
this directory even when it may use current named slots. A later tier
can supply a previously missing target only to a new snapshot.

Only a noncollecting leaf can borrow the receiver's root and scalar
capture tails. Their lengths belong to the selected body. The explicit
arguments still use their evaluated values, including any previously
staged roots. A public adapter supplies the same prefixes from the
incoming banks. Keep both pointers local to the call. After entry,
commit the result or propagate the terminal fault with the selected
body's origin. A completed store cannot be replayed.

An exact generated constructor or a match on the receiver's live image
and body fixes the capture prefix. Both construction paths initialize
the same reference and scalar tails. Load from the current receiver
on each execution, even after a successful call to the same body. A
verified Cell slot always refers to one mutable payload. A copy preserves
that identity. A reference write still requires Runtime's parking checks.
Neither proof permits assuming an ordinary field or an enum tag is fixed.

A scalar-only argument captures its value at the original move, even if
a later operand overwrites the source. Preserve the selected value
through joins. All scalar call plans use the same ordered definition
IDs as ordinary scalar operations. An outgoing move aliases the evaluated
definition, regardless of intervening work. An expansion or private
machine entry takes the typed values directly, including stack arguments.
The C adapter reads contiguous words. The Runtime path receives the original
call-site word PC and a native-stack scalar snapshot, including when
private admission fails. For calls in bodies with reference slots or
outgoing reference windows, generated code stages the roots and
materializes evaluated scalar words on transfer to Runtime. Runtime resolves the
target and reserves actual frame and bank storage
before committing a child frame. Each native entry also checks thread stack
headroom independently of VM limits.

References never travel through the public scalar ABI. An internal reference return
writes to the caller's protected slot before clearing the callee's bank. Only an
external return applies the Host escape check. The Runtime invocation begins with
`JitBanks`. Between transfers its bases identify the last published
frame. A private framed entry receives its own reference base and
unpublished depth. Expose these to Runtime on a stateful transfer
or native fault. A successful poll preserves the original bases and
private depth. A noncollecting Native leaf receives the exact argument
addresses and depth for that operation only. Pending machine
children consume ingress values before reusing the admitted outgoing
storage. Staged scalars can remain in SSA across a collection. Only
initialized operands may be read from borrowed scalar storage. A
successful stateful callback publishes all pending frames, retires
the scalar input description and renews all bases. All live references are visible to the ordinary
collector on every such transfer. No interior address survives a transfer.

On little-endian 64-bit targets, direct compact fields and packed array
elements require independent receiver and member proofs and a matching
live layout. For Struct, Tuple and Cell the verifier fixes the concrete
application, initialized local, bank and ordinal. Runtime guarantees
that a value of this type is a live non-null object and that the layout
survives publication, including [typed ingress](../architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services).
If both tail counts fit in u16, use the verified displacement regardless
of the allocation epoch. Wider layouts stay with Runtime. This proves
neither a field's contents nor the absence of aliases. A boxed variant
still needs the live discriminator and shape. An interface receiver
still needs the selected implementation and checked carrier. For an
admitted substitution a unique verified constructor or agreement by
all suppliers establishes the hidden receiver's bank. Read the current
word of the rooted interface box. A field access additionally requires
the verified concrete layout of the method parameter. An old image
cannot reuse this selection after publication.

All guards precede a write. A miss runs the original effect
with the same fault PC. A direct edge write additionally requires that the
verified carrier cannot be a Host proxy or a tuple. Runtime retains the
complete storage check for other carriers. The compiler writes only the
scalar inputs required by an effect into their verified slots. It calls
Runtime with the activation and word PC and reloads a scalar output from
the renewed bank only after success. A certified self-tail restart renews
the bases as well.

Every observable transition sees the live local roots in the bank.
Between transitions a generated frame can keep local references in
SSA, including newly allocated objects and returned values. Materialize
the required roots before a collecting or stateful operation, a framed
child, a cancellation poll, a fault or a public return. Preserve staged
arguments independently. See [root publication](../architecture/runtime/calls.md#same-image-machine-calls).
After a successful effect, ordinary call or published return, reacquire
the bank and any local words needed by the continuation, including
new results. A successful poll and a certified noncollecting leaf
leave the caller's bank unchanged. Use the current root to read the
payload. Aliased mutation remains visible and reference stores retain
their carrier and Host restrictions.

For a fixed array, verification fixes the element layout and publication
requires every slot initialized. A reference read may return an inline
enum but never a vacant slot. An installed Buffer adapter fixes the same
physical layout while permitting holes. Read its capacity, check the
full index, then reject a vacant reference at the original call site.
Both paths must respect the extent of the current receiver, including
the zero-stride Unit case. For verified String operands
and installed String length, the extent counts initialized UTF-8 bytes,
including immutable literals.

A non-parameter fixed array root with exactly one reachable writer,
including hidden writes, may also carry its immutable length across
transitions. The successful constructor must dominate every direct use.
Each execution snapshots the new count, even if a copied alias still
names an earlier allocation. Private expansion can pass this fact with
an explicit argument. Each such parameter gets its own SSA count. Any
write to its exact-typed local binds the new array's physical length,
including on just one arm of a branch. Returning restores the caller's
bindings before assigning any result. An index still needs a full-width
unsigned bounds proof. No binding implies unique ownership or stable
element contents.

An indexed operation can also carry an exact extent when every
reachable input to that use has the same length. A reference copy
preserves the value at the copy site. A later reassignment affects
only subsequent reads of its destination. Loop backedges and hidden
writes participate in this proof. When a switch folds into a table,
include every possible selected index and every incoming value that
can reach the access through the default. For a repeated element, the count
is the full U64 value at construction. A count that cannot fit the
projected extent must never be truncated.

The comparison can be omitted if every reaching index, interpreted as
an unsigned carrier before narrowing, is below every reaching length.
For example, `i & 7` fits both eight and nine elements. If the proof is
incomplete, compare against an exact length when available or obtain
the dynamic extent. These facts do not identify the object, validate a
store value or authorize reusing an interior pointer across collection.

For a direct fixed-array operation, installed element read or installed
scalar Buffer write, a failed bounds comparison reports
`ArrayIndexOutOfBounds` through the [native trap status](../../crates/kagari-exec/src/jit.rs)
at the original access or Native call word. A managed Buffer read
also reports a script trap for an in-range vacancy. Never resume after
the failed access.
A speculative substitution can still replay the original call before
committing its writes. Reference stores requiring Host admission stay
in Runtime. There, conversion to a valid index carrier precedes Host
checks and the physical length comparison follows them. A guarded
reference write to a Buffer must preserve that same order on a miss.

A verified scalar store to a fixed array or an exact installed Buffer
takes the canonical value of the element type. Use its storage width
and preserve floating-point bits. For example, an i8 in an i32
register stores its low byte. The input type and producer guarantee
the signed range. An arbitrary Runtime word has no such guarantee.
Check dynamic inputs before mutation, including for zero-width Unit.

Enum values retain their exact application-specific encoding. Each
variant test or ordinal read observes the current live value. An
immediate can include a high scalar payload. A direct reference's
object header belongs to the payload, so its only possible ordinal
comes from the exact enum layout. A boxed enum stores the ordinal in
its own header. Empty variants are immediate in all three layouts.
A forwarded error from `try_join` can retain its scalar immediate
even when a newly constructed pair result would occupy a box. Read
only the ordinal bits of either immediate form.
Construction publishes the result before retiring the entire outgoing
root window. Projecting the wrong payload takes the original fault path.

A literal indexes the
executing lease's constant table. String equality checks identity and
byte length before reading either tail. Equal one-byte lengths permit
two byte loads. For other equal lengths within one poll batch the
context's `compare_bytes` returns a C integer with zero indicating
equality. Neither pointer escapes. Longer comparisons preserve Runtime's
polls. Cell reads and scalar writes can use the field
layout. Cell reference writes retain Runtime parkability checks. Ranges,
strings and tuples being hashed, and checked character hashes use the
ordinary effect callback. With execution cancellation disabled a verified
built-in integer, boolean or unit hash may use the shared scalar leaf.
It preserves the structural hash's atom tag, carrier width and count
prefix. It cannot access Runtime or introduce a safepoint. Cancellation
retains both checks around the original hash operation.

GC checks occur only
before managed allocation/backing growth with complete roots, including when the
unlimited-quota estimate is zero (`collection_due_for(0)`). Pure loops, calls,
copies and returns do not query heap pressure. Garbage from the final allocation
can survive until a later collecting allocation or heap destruction; pure
computation does not promise prompt finalization. A failure retains
the originating frame and word PC. Native providers use the interpreter's
binding and reentry checks; a terminal nested fault wins over a provider's
return value. A Rust provider panic resumes unwinding only after control is
back in Rust. Cold static access uses the exact initializer recipe, then
retries the parked access without replaying prior effects.

The linker can project a verified reference read to its stable actor
slot. The actor admits the complete [static prefix](runtime.md#persistent-static-cells)
before entering the body. A non-null word, including an immediate enum,
is a committed reference. Copy it into the local root. For a null word
run the original effect at the access PC to handle initialization, a
cycle or a previous failure. Read the current slot on every execution
and renew its base after stateful callbacks. Stores and scalar accesses
remain with Runtime.

In a JIT-enabled installation, unobserved `drive_ready()` can enter eligible
synchronous JIT bodies, including calls made by interpreted async resumes and
synchronous Host/Native reentry. Entry admission still occurs once; resuming an
await does not restart its containing body in native code. Async resume bodies
remain interpreted and an admitted native body never suspends or restarts in the
interpreter after failure.

`drive_observed(observer)` withholds native capability for the whole drive,
including private structured branches and synchronous reentry. AOT installations
retain interpreter-only scheduling; synchronous `run_entry`/calls keep their AOT
policy. This change does not enable JIT on the browser target or add a new native ABI.
`Runtime::set_jit_exclusions` replaces one actor's entry exclusions using exact
image/body locations. It neither pins code nor affects a replacement image or
another actor. It does not change the link-time `require_jit_entry` policy or
provide mid-frame debugger inspection.

The default-off policy does not disable tokens, preparation cancellation,
explicit provider token checks, Host ingress/lifecycle cancellation, queued/waiting
or scope retirement, sticky failures, borrowing or limits. Active execution without
the feature need not interrupt; enabled execution is cooperative, not a hard
deadline. Cargo features are additive: use independent consumers to verify both
effective modes and default generated code without cancellation helpers; workspace
`--all-targets` unification cannot establish the default-off path. These policies
are owned by [execution](execution.md#opt-in-execution-cancellation), with integration
and validation tracked only in [IP15](../interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress).
J07's synchronous scheduler capability, observed-drive exclusion and AOT fallback
selection above are unchanged.

## Code lifetime and reload

An admitted native computation retains its exact code lease. Linked actors can
share the immutable image while owning their independent mutable state. Both
update preparation APIs compile the exact candidate off the publication lock:
compile failure or observed cancellation produces no update, and a stale update
cannot replace the active image. Ordinary typed handles and `CallDirect` select
the actor's current adopted publication; `CallHelper` selects from the exact
caller lease. Generated closures retain their creation lease and captures;
named callable values select the current body. String literal reads use the
exact executing lease. A
certified scalar self-tail site reuses its frame only if the resolved
call satisfies Runtime's tail-reuse rules, including exact lease and body
identity. Success records tail elision and proves that every certified
self-tail site of this scalar-only frame can reuse its native entry
until the frame exits. Each restart takes a parallel snapshot and checks
cancellation when enabled. A later invocation starts without this proof.
If reuse is denied the site uses ordinary call admission. See
[activation](module-activation.md#live-installations-and-call-selection) and
[execution](execution.md).

A retained general JIT entry can call an adopted unframed leaf
implementation through an ordinary stable slot. Keep the original
argument evaluation and the compatible signature checked at link.
The adopted implementation supplies its own effect and stack proofs.
The old caller receives no current-image capacity. Bind only without
execution cancellation, exclusions or sticky reentry
failure. When the implementation cannot be bound, including for
insufficient headroom or a stateful replacement, use the ordinary
call at its original PC. Never replay a started call. On a terminal
native trap the caller's lease owns the call word and the adopted
lease owns the failing body and word, including nested private and
expanded children.

Eager JIT installations can also compile a hot retained closure loop
against the adopted ordinary callees. Keep the exact caller's captures,
literals, root maps, return and fault PCs. Rebind only ordinary edges.
Discard defining-image field reuse across those edges. A surviving
substitution, installed operation or unproved dependency keeps the
general route. The initial implementation admits independent unframed
exports with execution cancellation off. No retained specialization
can publish a pending adopted frame.

The adopted image owns the optional batches. The worker uses weak
references to defining inputs and receives no actor or capture values.
Freeze visibility at activation, recheck stack space before entry and
continue using the general entry if compilation fails, runs late or
cannot start. A new adoption cannot select an older batch. Exclusions and sticky reentry failure still suppress private execution.

An interface call can select an adopted leaf in its own view or
a verified ancestor. Keep the receiver's applied ancestry position
at the call site and the method ordinal within the declaring view.
Two calls using the same contract can require different adjustments.
The box supplies the application and concrete receiver. Follow
the selected application's row without reboxing. A conversion
that produces a new interface value still uses the original operation.

Pass the receiver word first, preserving scalar bits or the opaque
reference, followed by user roots and typed scalars. Direct callers
of that leaf must agree on the same signature even when a tier omits
the target. The adopted publication supplies the method address and
trap body. Apply the same private entry, stack and failure rules as
for a stable slot. This grants no permission to expand a method from
a retained image. A missing binding takes ordinary dispatch with the
evaluated arguments.

## Non-collecting reservation

A linked JIT constructor can request a slot of its exact allocator class
from an existing page. The reservation leaf preserves both bank bases
and the entire pending chain. It cannot collect, reenter or grow storage.
A miss consumes no slot or charge and executes the original effect at its
original PC. The ordinary path owns collection, resource faults and
storage checks. A successful reservation charges the physical stride.
Generated code must initialize the complete header and both typed tails,
publish the result and retire outgoing roots before any possible transfer
or failure. This requires the active installation, proof
that the stored edges need no Host check, and space for all metadata.
For ordinary struct, variant and array construction, the verified
incoming types can prove that no Host proxy or transparent tuple can
reach the storage check. Apply that proof to the selected variant only.
It cannot replace a transitive capture or parking check. Runtime may
instead exclude all issued handles for the duration of the activation.
Scalar-only construction, sealed reads and moves of elements already
in Buffer storage require no such exclusion.
The linker can encode a struct's [inline allocation epoch](../architecture/runtime.md#values-and-roots)
in the initialized header. Overflowing epochs use the ordinary struct
allocator. Reference arrays and boxed variants never require this record.

A generated closure requires a live binding in the actor's weak callable
table or room to install one before exposing the initialized object.
Instances of the same tagged body in the same lease may share a binding.
Each instance still has its own identity, capture tails and allocation
charge. Sweep retires a tagged binding only when no instance is reachable
in that actor. Untagged bindings expire before individual address reuse.
Named callables keep ordinary current-body selection. A build with
cooperative cancellation retains the full capture walk and its polls.

An admitted getter may consume the scalar value of a fresh
object without allocating it if no other use can observe the object or
its identity. Preserve checked argument evaluation, the exact declaring
field, call polls and current call selection. A guard miss
must restore construction before the call, including its original fault
location. Heap quotas charge actual storage only.

Complete direct expansions can also return a fresh struct into
private field variables. The [shared proof](../../crates/kagari-codegen/src/compact/objects.rs)
requires a verified struct constructor with no Host check, a unique
result definition, and all original uses accounted for as field
accesses. A deferred argument must bind an unchanged input of a
complete terminal expansion with the same use restrictions. Keep the
object for identity, reference stores, unknown uses or any possible
stateful transfer while live. Even a nonescaping object can hold the
only reference to a child needed after collection.

Each execution initializes the fields in evaluated argument order.
The caller owns them across branches, loop iterations and expanded
returns. They have no physical object word. Preserve checked effects
and terminal failure locations, including before construction. Public
cancellable calls keep their ordinary material route.
Recompute the proof for each installation.

A fresh, scalar-only struct may also be the unique argument of an
immediately following direct call that returns Unit on a failed test.
The [argument proof](../../crates/kagari-codegen/src/compact/objects/guard.rs)
requires a total predicate that observes only fields of this formal,
a dead caller value after handoff and no intervening exposure. Admit the
consumer even on rejection. The current private entry may supply those
field words before allocation and forward the successful boolean after
a noncollecting reservation. Publish exactly one ordinary object before
the continuation, including when more than one destination retains it.
A collecting or binding miss must use the original construction and
ordinary test. No proof survives reentry, suspension or replacement.
Cancellation polls and material arguments retain their
original behavior.

A linked Buffer operation must preserve vacant-slot faults, full-width
bounds, storage and parking checks. Publish a loaded reference before
retiring inputs. No miss may follow a committed write. A Buffer
constructor can use an existing page only when no collection is due.
Charge the full stride and produce a distinct initialized Buffer even
at zero length. A [linked reference result](../architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services)
can also select an existing empty or one-byte String for a valid
UTF-8 slice on an unlimited heap. This must preserve both boundary
checks, even for an empty range. A finite quota keeps normal String
allocation admission. Neither fast path accepts an adapted result.

A sealed String comparison can finish within one bounded UTF-8 batch.
Use the installed declaration's variant ordinals. A direct Ordering is
fieldless. A partial comparison still constructs a fresh one-edge Some
with the same charge and collection point as the ordinary result.
An adapted result, further input batch, or failed reservation keeps the
original Native call with both arguments and its diagnostic PC.

A linked scalar
square root uses the [specified width](value-semantics.md#utilities-bounds-and-exact-bits)
and the ordinary adapter on any installation miss. A method name alone
never establishes either optimization.
