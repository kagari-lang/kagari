# Kagari synchronous JIT

With the SDK `jit` feature, `Engine::builder().with_jit(mode)` or
`engine::with_jit(engine, mode)` selects Cranelift preparation. Runtime owns
`JitMode`: `Eager` prepares eligible bodies at link and update, while `Tiered`
starts interpreted and compiles hot bodies in the background. Without a JIT
selection the engine interprets. Runtime embedders supply `with_jit(mode, backend)`.

`require_jit_entry()` is independent of selection and valid only with `Eager`.
Validate the final configuration at SDK build or low-level ordinary link, not
in the setters: requiring the entry before selecting `Eager` is valid. Reject
VM or `Tiered` with this requirement in either order, without changing modes
or starting a worker. `link_aot` ignores JIT settings and uses `AotPolicy`.

`Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

Supported synchronous bodies can use scalar and reference arguments, locals
and results. JIT handles scalar operations and control flow, direct and
exact-helper calls, closures, interface dispatch, installed Native calls and
Host fields, statics, and supported managed operations. Unsupported bodies,
including those that suspend, stay in the interpreter. A native caller can
enter an interpreted body, which can in turn call native code.
`require_jit_entry` rejects a missing or unsupported normal artifact entry at
link or replacement of that entry. `kg run --jit=eager` requires this entry.
`--jit=off` (default) uses the interpreter and `--jit=tiered` starts in
the interpreter without requiring an upfront native entry. Select one
mode for a project, source, KBC or KAPP run. The two compiling modes
require the `jit` feature, enabled by default for the CLI and opt-in for
the SDK. An explicit mode conflicts with `--aot`.
[Windows AOT](aot.md) shares the same projection, lowering and
Runtime ingress; it supplies a precompiled image instead of compiling at link.
See the [backend contract](codegen-backend.md).

Synchronous formatting runs through the same rooted Runtime effect as
other local operations. Constructing a cold Future stages the complete
verified capture and argument window. Runtime roots the managed inputs and
retains the selected resume body before publishing the result. The resume
body, including any `Await`, stays in the interpreter. Skipping either
construction or formatting incurs no call to its Runtime helper.

A required entry can be absent, rejected during projection or omitted
by the backend. Link and patch errors distinguish these cases.
[Single-body projection](../../crates/kagari-bytecode/src/native/jit.rs)
reports the wire function and reason. Instruction failures include the
opcode and word PC. Other reasons identify a resume body, PC range,
scalar carrier or native workspace budget. In a Runtime `jit-dump` build,
`KAGARI_JIT_METRICS=1` emits `JIT_REJECT` for projection misses, including
optional callees. This records admission, even for bodies never called.
Use backend observation for actual execution. An interpreter entry during
tier warmup or observed debugging does not imply projection failure.

With Cranelift and Runtime `jit-dump`, the same switch reports
`JIT_DECLINE` at initial analysis or a declined optional transformation.
Backend compilation errors still follow the preparation error path.
`JIT_DIRECT` in logged invocations and the measured work record can
identify the first outer call bridge when the first entry is active.
Without a bridge, a sole planned site is static evidence only. The first helper can
be nested and is observed separately. These observations never authorize
execution or alter the machine interface.

Only unambiguous original ordinary direct calls are attributed. A private
child, a VM child and a reentrant invocation are distinct from the outer call.
Retained entries and recursive copies sharing a word cannot borrow the
outer observation. A missing batch target is unknown and absence of a
local route still permits a bound leaf. Match body and word within a
product. Compare logical sites across products.

Runtime projects verified bodies before consuming the seal. The
[ordinary call](../../crates/kagari-exec/src/jit.rs) carries its word PC,
binding, evaluated scalar inputs, root range and exact result destination.
Exhausting the inline budget leaves an independent private call
candidate where the ABI permits one. For both AOT and JIT, the
[shared graph analysis](../../crates/kagari-codegen/src/compact/guards.rs)
derives lengths from successful constructions and proves bounds at
individual indexed operations. A known length alone still needs a check.
After a successful access, another use of the same index and immutable
extent may reuse the bound. This does not establish occupancy or authorize
a write. Publish branch and arithmetic facts only after all reaching
paths, including loop-carried arguments, agree. An equivalent sign
test must trap at the checked operation's original word and width.

Once imports are linked, exact installed adapters may authorize length, capacity,
packed reads, Buffer construction and access, numeric and character operations,
immutable text queries and checked range moves.
This route requires the exact active installation without exclusions
or sticky failure. Both cancellation modes use the same route. When
enabled, the call poll precedes the operation. It requires no spare
Script frame. Selected square roots, lengths, element reads and Buffer
writes (scalar or reference) can execute without a stateful Runtime
transfer, including inside an adopted private call. The general entry preserves the
original Native call whether its arguments use scalar snapshots or rooted
banks. On an installation miss, call the original operation at the same
word PC with its outgoing arguments intact. Keep other providers and
result adapters behind Runtime.

Installed checked and overflowing integer methods may produce the
components of the [specified result](value-semantics.md#explicit-integer-arithmetic)
directly. Preserve the linked Option case order and the complete
verified destination for general replay. In particular None clears
the inactive payload and Some(0) is present. Only an exact active
case proof permits reading a forwarded payload. A zero divisor or
signed minimum divided by −1 must select None without issuing an
invalid division or remainder. Preserve the call poll and argument
retirement even if a consumer uses only the flag. Materialize any
representation required by an actual receiver before publication.

An exact, installed scalar binding may name a closed function from
[Exec](../../crates/kagari-exec/src/abi/leaf.rs). It must be bounded,
nonallocating and infallible for every valid input, and cannot unwind,
reenter or access Runtime state. Preserve operand order, the call poll
and the selected provider. A matching signature alone grants no authority.
Only the in-process JIT may embed its C entry. Floating arguments and
results retain their widths. A boolean result crosses this boundary as
a canonical u32. The VM uses the same function on checked scalar words.
Offline code keeps the original import even for a Core function.
This selection grants no proof of repeatability for extended math.

## Optional background compilation

`JitMode::Tiered` starts eligible code in the interpreter. The first ordinary
link starts the shared worker and reports startup failure as a link error.
Each background request publishes at most one hot synchronous entry.
Its bounded context may include cold and already compiled dependencies.
Ordinary calls can independently sample those dependencies. An in-progress activation, including its Host
reentries, uses one snapshot of completed batches for all admissions.
A cold image may interpret retained bodies. Never switch an admitted
frame or replay a prefix. Tier choice does not change body selection.
A compiled caller may use a private leaf from another visible batch.
Publishing a later method keeps earlier bindings alive and cannot
change a call in an activation that has already started.

The engine shares one compilation worker and a bounded queue across its
images. [Initial linking](../architecture/runtime/reload.md#initial-link)
can use one temporary thread for the directory and a second for initial
publication encoding on large directories.
Eager and background compilation can use the same checked callee
context independently of the presence of a standalone callee entry.
An imported private body cannot replace that entry. Its defining image
owns its core, machine maps and dependency evidence even without a C entry.
Count its text once, independently of any adapter or exported address. A retained caller
keeps its own generation. Preserve each inlined scope's generation or
leave the checked call intact, including for allocations inside an
adopted callee. A missing optional cache row permits interpretation
before entry. Required admission and general entry obligations still apply.

Workers own immutable projected input. They cannot borrow an actor,
enter script or publish to an unchecked destination. A missing, failed,
over-budget or cancelled optional job leaves interpretation available.
When an edit revokes the last optimization of an active optional
Tiered worker entry, the successor releases that row. A new call may
interpret before recovery. Old views keep their code until release.
An Eager recovery keeps its admitted general entry available if the
replacement loses its proof. Cancellation permits another attempt with the same context on fresh
demand. A context refusal can retry an uninstalled root alone. Invalid
backend evidence never authorizes a smaller retry. A second refusal
waits for a subsequent publication. A temporary split
cannot restrict the next revision's compilation inputs, even if a
standalone entry was installed before the edit. Temporary pressure
from older readers does not by itself force a smaller projection.
At the Compact layer, `Program::tiered_stats` describes its exact image
and `SharedProgram::tiered_stats` describes the current publication. Each
reports completed batches, published entries, detached general entries,
text bytes, installed table
bytes and the first bounded diagnostic. Only saved selections can reach
a detached general entry. Count its allocation once while the current
snapshot owns it, separately from the count of published entry indices.
Tables cover installed body rows, retained alternatives, dependency edges,
machine origins, private stack bounds and current leaf directory. The dependency subtotal
covers the runtime index, including retained alternatives, forward evidence,
reverse keys and their distinct members. Original backend assumptions
count separately in image tables. Tables exclude
allocator overhead, uncompiled input projections, shared roots and
superseded pages held by active readers.
Batch count does not limit publication. Eager and interpreter configurations return no tiered stats.

Offline AOT loading never starts a JIT worker.

### Incremental adoption

A fresh drive selects the actor's adopted root and
freezes one native view. Wait for neither compilation nor other actors.
Keep that selection through synchronous reentry. Cache it across drives
while the adopted revision and observed worker generation match. A
fixed tiered installation observes the worker. Eager code with retained
background work must also observe it, even after the queue empties.
An unchanged drive needs no batch lock or directory clone to refresh
visibility. Sampling continues on eligible cold calls.

Capture the worker generation before obtaining the corresponding
synchronized view. A cold image can have cutoff zero after other images
publish. Keep this distinct from the generation observed for reuse. A
new program revision always requires initial capture for that revision.
Commit the actor cache only after successful static adoption. A concurrent
advance remains detectable on the next boundary. Generation exhaustion
rejects the optional batch before any entry becomes visible. Never wrap.

### Optimization dependencies across patches

The final optimized consumer owns each mutable assumption it uses,
including assumptions absorbed through inlining or folding. Invalidate
the shortcut in a new view when an assumption changes. Recompute affected
derived effects through recursive groups until stable. A call through a
stable slot with conservative effects needs no dependency on its target's
implementation. A direct address requires the allocation that supplies it.

A backend may precheck the final private graph before emission. Charge
one unit per reported assumption, expanding each private body at most
once per root. The limit is 32 times the root's direct evidence, capped
at 32768. Only Runtime can resolve live identities and authorize publication.
An over-limit Eager target keeps a required-capable general entry and can
be sampled again; it has no current route or leaf export. This differs from
a single implementation valid with an empty proof. Keep any private core
needed by another admitted root. An ordinary worker's structural skip
neither publishes nor retries alone. Exact detached and retained requests
bypass this precheck, not Runtime's retained-entry checks.

Resolve each consumed ordinary implementation by stable slot. A private
transfer also imports the evidence of the specific private implementation
in that artifact, irrespective of any public entry for the same body.
A folded input contributes the facts actually used by the fold. It does
not import unrelated optimizations of its public entry. For unguarded
receiver-set proofs, use the declaring view, including inherited views
affected by a newly installed application. A verified constructor with an
exact receiver requires no closed-world assumption. A prediction of a
generated target without an ordinary slot depends on the target's exact
definition. Retiring that target revokes the prediction, including in
other factories' consumers, before reusing a short dispatch tag.
Ranking closure predictions before truncation does not close the set of
possible targets. Preserve dynamic dispatch on a miss; an interface view
cannot stand in for the closure's definition, tag or capture layout.

* If `tick` inlines `apply`, which folds `damage`, changing `damage`
  invalidates the folded result in `tick` even without an entry for `apply`.
* A new receiver can break a unique-target proof. A guarded call with a
  general fallback can keep a still-valid exact receiver binding.
* A newly collecting call invalidates elided roots and safepoints based
  on its earlier effects. Recheck any changed stack and transport facts
  before selecting a retained entry. Use the same selection for reservation
  and actual entry. Preserve already admitted code through its last reader.

Order batch installation and patch commit at the destination installation.
If the batch wins, account for new consumers of changed facts and preserve
unrelated bindings, including neighbors in a shared allocation. If the patch wins,
discard results compiled against the predecessor, even if every input
body survives. The set of interface implementations may have changed.
Queued work which has yet to select its inputs can use the new context.
A fixed actor retains its revision's last snapshot after the destination
moves. Its demand cannot enqueue work for the new revision.
A stale result cannot fill a reused ordinal. An unrelated worker advance
cannot force a patch retry. Serialize the affected row merge with worker
installation while keeping the semantic publication lock free. Check the
live predecessor again at commit. A stale snapshot cannot overwrite
a newer binding. Publish eligible code, bindings, dependencies
and cutoff together. A rejected batch exposes none of them.

For invalidated optimizations or discarded stale work, permit renewed
sampling when the target remains eligible. Optional execution can fall
back before entry. A missing required entry rejects preparation. Do not
retry effects or weaken ordinary failure and budget handling. Static AOT
rejects patches. Reloadable AOT requires valid entries or adapters for
all affected and retained calls.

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

Native trap statuses encode the exact word PC in a 24-bit lane. A
cancellation callback encodes a 20-bit poll word, and an inlined poll on a
64-bit host also carries the nearest physical caller word plus one in a
20-bit lane and the selected body index in a 22-bit lane. The high two
bits keep their taken-loop and unframed meanings. These limits apply to
individual native sites. A backend declines a body with an unrepresentable
required site before entry, and the optimizer can keep a call unexpanded
when only the inline coordinate would overflow. Compact execution and
project-wide body indexes do not use these lane widths.

For an installed zero-argument Native that always reports a fixed
failure, a current expansion can report that failure at the Native
call word. Runtime resolves the message from the admitted adapter
at the faulting instruction. The general entry still invokes the
provider. An arbitrary Native returning `!` can have side effects
and does not qualify on its signature alone. Poll the Native call
before reporting the installed failure when cancellation is enabled.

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

The [shared working graph](../../crates/kagari-codegen/src/compact/graph.rs)
can expand calls only when the installation fixes the selected target.
Use the verified body, the exact interface supplier or the live closure's
unique constructing definition. A parameter, changing view or coincident
signature supplies no such proof. Capture and receiver fields come from
the actual instance. Access keeps the declaring body's authority.
Only a complete run of argument copies from live locals into distinct
outgoing slots can be deferred to a physical call.

An eliminated call needs no spare Script frame. Preserve the original
call poll before any observable callee operation and poll only taken
back edges. Every expanded operation executes in program order,
including discarded arithmetic and stores. A later failure preserves
completed writes and reports the innermost body and word. The closest
materialized caller stays at its original call. A counted loop's taken
back edge and checked step have different source origins even when
both execute inside a parent frame.

A normal exit commits the complete result and retires staged roots.
No collector or reentrant callback can observe an unrepresented
activation or an unpublishable live root. Keep the ordinary call when
an expansion might need such a transfer. Its evaluated arguments and
admission checks remain intact. A total, read-only decision can bypass a
nested transfer or expose a [guarded allocation](#non-collecting-reservation).
A bypass retains the call poll. If the return requires only this poll
after the total decision and a miss enters just the original call, only
the miss needs child storage. Otherwise check admission before the decision
and poll before any effect, including deferred work and guarded allocation.
When argument propagation proves that every path requiring a physical
call is unreachable, the call is fully eliminated. It retains its poll
and needs no child storage.
Keep nested polls in order with other observations. A checked operation
or store can move to the returning path only if no decision depends on
it and every returning path requires the same sequence. A miss cannot
follow a committed store.

### Private JIT calls

Rust enters generated code only through the platform C ABI. The
[Cranelift JIT](../architecture/runtime/calls.md#same-image-machine-calls)
uses one convention for private cores, including recursive and collecting
calls:

```text
Fast(ctx, [group_out], [receiver or environment], roots..., typed args...) -> (control, payload)
```

The selected signature fixes each optional input. `group_out` is caller-owned
storage for grouped words. A noncollecting closure leaf can borrow capture
bases; otherwise pass captures by value in the root and scalar prefixes.
Check control before using any result. Success identifies the actual Return
and, where applicable, its root home. The payload carries scalar bits or a
reference word, including a group's root component. Unit needs no value.
Failure carries status and fault provenance, never a successful payload.
Protect the complete result before releasing its source. Only the C entry
publishes `return_pc`; references never use the C scalar output. These JIT
rules do not change [AOT](aot.md) calling conventions or stack evidence.

Private permission is independent of storage. `CURRENT` allows current-image
routes and eligible adopted bindings. `RETAINED` permits only eligible
ordinary stable-slot bindings, not image-local dispatch. `INACTIVE` permits
neither. Check the selected route's permission and machine stack headroom
on the caller side before entering the child's prologue.
A physical bound covers the deepest access from pre-call SP until the next
checked edge, including linkage, alignment, probes, saves, spills, outgoing
areas, adapters, exits and unchecked descendants. Count caller-owned areas
once. A stack-map span alone is insufficient. Reserve helper and failure
headroom separately. Unknown bounds, unknown headroom and arithmetic
overflow cannot authorize entry. Use the same pinned target and bound
through the call. A bound established at
caller admission can cover repeated terminal calls. Include
the largest such callee's final private stack requirement. Without
that space select a compatible implementation that fits before any
effects, or report real stack exhaustion. A checked private miss uses the
original operation with the evaluated arguments before the child starts.
No private edge consumes a VM frame or a quota of future calls.

Preserve partially staged arguments across non-consuming operations. At a
join, a partial argument on even one incoming path can still be a root.
Losing a definite type does not establish an empty slot. A consuming
operation retires the whole window, including unused inputs. Protect the
receiver through selection and inputs through handoff. Retain independent
aliases, live continuations and any old destination needed until commit.
The executing operation protects its inputs through their last reads and
intermediate roots across further allocations.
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

A noncollecting leaf can receive opaque references directly. No root word
may outlive the noncollecting interval without a protected home. Enabled
polls test the same token. A checked store can commit directly when no
subsequent exit can replay the call. A later trap keeps the write.

Each dispatch arm must propagate the selected faulting body and word,
including expanded operations and taken-edge cancellation. Carry the
origin through private returns, updating the enclosing call coordinate
without replacing the fault. The C entry conveys a native trap origin in
`JitVmCtx::trap_origin`, initialized to zero for each invocation. Do not
reconstruct faults by walking machine frames that may already have returned.

A scalar recursive edge can use the same [bounded expansion](../architecture/runtime/calls.md#same-image-machine-calls).
Preserve operand order and checked failures in both children. Each
surviving call requires ordinary admission and a physical parent PC.
The diagnostic count includes only the machine entries actually taken.

For generated closures a bounded group of code targets can share the
call site. Resolve the rooted callable against the active image on
each dynamic execution. A matching signature alone conveys no authority.
A short identity names one defining unit and local body across live
selections of an installation. Reuse requires retirement of that unit.
A terminal call may borrow the live capture prefix across publications
when the active binding proves that same definition and all its consumed
dependencies. Its faults retain the defining body's source location.
A local arm that can transfer to Runtime also requires the actor's binding
for that tag to select the current image. Otherwise enter Runtime under
the receiver's original selection. Missing targets and unassigned tags
keep ordinary resolution, including in partially assigned groups.
Literal ownership is checked at the executing load. It
does not restrict private call admission. A mounted image uses module
ordinals within its own image. JIT uses the identity of the live table
because different edits can reuse an ordinal.

A closure call's result placement is independent of the selected body.
The caller can request a small scalar Product even when a named value or
retained closure supplies a managed result. Runtime converts under the
supplier's live selection before retiring its frame. Private expansion or
entry must agree on the reply convention, not just the number of words.
A generated zero-capture body can return a directly constructed Product
without changing the declared explicit argument banks. Keep the managed
route when a required allocation would cross a fault or committed effect.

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
that identity. Neither proof permits assuming an ordinary field or an
enum tag is fixed.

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

### Synchronous Runtime stops

Each Runtime → JIT entry links one same-thread frame-pointer (FP) segment
with its VM ingress slot, selected code image and checked stack bounds.
Resolve return PCs in that image even for rebound or retained entry.
Private calls stay in that segment.
Reentry can nest another segment. Only a synchronous stop can expose a
segment for walking. Never follow a frame pointer into Rust, AOT or another
segment. Unlink before releasing the code or returning Scratch to its pool.

Every `Private`, `Call`, `Effect` and `Adapter` return site requires an exact
map in its owning JIT function, including sites with **zero** roots. Reconcile
Cranelift `UserStackMap` locations with the final site inventory. An omitted
empty list in compiler output does not waive the image's map requirement.
An adapter must record the return from its call to the private core.
Only a `Private` map may name roots. Reject a nonempty `Call`, `Effect`
or `Adapter` map before entry. Root homes must be initialized, ordered,
distinct, aligned, within the frame and disjoint from the optional
tail-elision word. Polls do not expose the stack for collection or
inspection. A successful poll preserves the caller's windows. An audited
noncollecting leaf borrows only its operation's inputs.

At `Call` or `Effect`, match both the transfer kind and the requested word
against the stopped machine site before running the callback. Advance the
invocation's saturating stop counter even if the operation only relocates
banks without collecting. Only an unchanged, unsaturated counter proves
that a private child made no such stop. Expose only the youngest operation
in the ingress VM slot. A standalone entry already uses its Runtime banks.
For a core, project its exact body and initialized root window, including
outgoing roots, and read only the declared scalar inputs. Preserve the
ingress destination and lease. Publish the checked operation and its root phase before observation.
Scratch owns the exposed roots; the stop's map has no duplicate roots.
Suspended callers contribute their live continuation homes through private
return maps. Every collector pass must be able to revisit all stopped
segments alongside VM, scoped and other actor roots.

A synchronous bridge from generated code to a Script child owns a typed,
non-copyable `BridgeSink`. It binds the caller's leased operation, expected
result, protected destination and saved drive floor. Direct and converted
returns validate the complete result before committing once. Nested drives
do not inherit the sink. An internal Script return may pass a scoped Host
proxy within its scope. Before publishing a direct Host result to Rust,
including on synchronous reentry, Runtime validates the live capability
and permission to transfer it. Returning an opaque root does not export
its children. A static initializer completes its cell, not the bridge reply.

On success, reacquire moved banks, copy back the core's updated roots
and required scalar outputs and restore the ingress before resuming.
Clear the operation-specific mask on entry resumption and ordinary
reference returns. Reload live references from their current homes.
No borrowed interior address survives a transfer. On failure
keep the projected site or failing VM child available for attribution and
cleanup. Bound both explicit Guard release and unwind by the logical scope's
saved Guard floor, not the number of VM or machine frames.

Explicit [Script capture](../architecture/runtime/calls.md#capturing-mixed-calls)
merges physical JIT callers with VM frames, counting each ingress once.
Adapters, workers and inlined operations add no Script frames. Preserve the
selected image, word PC and dynamic tail elision independently of the root
count. On a terminal fault, preserve the failing activation's own restart
flag before unwinding; a relaying caller must not replace it.

### Managed operations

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
admitted expansion a unique verified supplier establishes the
hidden receiver's bank. Read the current
word of the rooted interface box. A field access additionally requires
the verified concrete layout of the method parameter. An old image
cannot reuse this selection after publication. Boxing is not a capability
check. Even a unique or inlined target must validate a Host receiver at
dispatch or use Runtime. A mapped Host method acquires its loan only once.

Managed stores, captures and parking copy typed slots, not authority over
Rust payloads. They neither traverse the graph for Host proxies nor depend
on whether the actor has issued handles. A rooted proxy can outlive its
registration; each Host access still checks current authority and liveness.

All guards precede a write. A miss runs the original effect with the same
fault PC. The compiler writes only the scalar inputs required by an
effect into their verified slots. It calls
Runtime with the activation and word PC and reloads a scalar output from
the renewed bank only after success. A certified self-tail restart renews
the bases as well.

Between stops a generated frame can keep local references in SSA,
including newly allocated objects and returned values. Before a private call
that can stop in Runtime, spill the live continuation to mapped homes. Even
an allocation-free descendant can miss a stack check and cause the ingress
banks to be reused or relocated.
Preserve staged arguments independently. After success restore live values,
retire dead homes and use the current root to read the payload. Aliased
mutation remains visible. Reference stores require the exact carrier and
write barrier. See [root placement](../architecture/runtime/calls.md#same-image-machine-calls).

The [store barrier](codegen-backend.md#managed-reference-stores) can call
the noncollecting `remember` leaf inside a private call or from retained
code. The leaf preserves bank bases, roots and values. It may grow the
actor's dirty log, refresh the heap borrow and close the reservation ceiling.
Mark each affected card of an old parent even if it is already remembered.
Use the physical extent, not a shorter proven bound, to locate the cards.
If logging fails, the write stands and `full_required` disables further
leaf reservations until full collection.
No callback, safepoint, unwind or retry of the committed store is permitted.

For a fixed array, verification fixes the element layout and publication
requires every slot initialized. A reference read may return an inline
enum but never a vacant slot. An installed Buffer adapter fixes the same
physical layout while permitting holes. Read its capacity, check the
full index, then reject a vacant reference at the original call site.
Both paths must respect the extent of the current receiver, including
the zero-stride Unit case. For verified String operands
and installed String length, the extent counts initialized UTF-8 bytes,
including immutable literals.

For a grouped root-free Product Buffer, the installed operation retains
its exact application and physical field recipe. A proven in-range index
can omit the comparison, not the capacity needed to locate the occupancy
bitmap after the payload. Test occupancy before a read, including when
stride is zero. Commit all fields before setting the corresponding bit,
preserving neighboring bits. No miss, poll or collection can split this
write.

A direct grouped Buffer read checks cancellation on entry, then checks the
full `u64` index (`IndexOutOfBounds`) before occupancy (`ScriptTrap`). Load
and decode every field into bounded scalar temporaries before the inline
exit cancellation check at the original Native word PC. Neither failure nor
cancellation may publish any destination, including one sharing the index's
home. Publish the complete group before retiring the argument window. Both
polls disappear when execution cancellation is disabled. Fixed array reads
have no Native exit check. The general entry still uses the original banked
Native operation and its fault location.

A fixed-width Buffer constructor can pass the linked physical kind and
original u64 count to a noncollecting reservation. It must produce
fresh initialized, vacant storage even at length zero or replay without
consuming a slot. A Guard or managed range operation commits once. Its
completion status carries no result and a committed edit forbids replay.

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
scalar or reference Buffer write, a failed bounds comparison reports
`ArrayIndexOutOfBounds` through the [native trap status](../../crates/kagari-exec/src/jit.rs)
at the original access or Native call word. A managed Buffer read
also reports a script trap for an in-range vacancy. Never resume after
the failed access.

`InstalledOp::Write(ArrayKind::Ref)` is a `NativeEffect::Store`, not a
recoverable call. With execution cancellation enabled, cancellation observed
at the original call's entry poll wins even for `u64::MAX`. Next require
the `u64` index to fit `u32`, then check it against physical capacity.
Both failures report `ArrayIndexOutOfBounds` (`IndexOutOfBounds` to the
caller). One unsigned comparison of the full index against the zero-extended
capacity is equivalent. There is no intermediate or exit poll. Cancellation
requested after the poll cannot mask a bounds fault or split the write.
Keep the receiver and non-null value rooted through the store and its
barrier, then retire the window. Never replay a committed write.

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

Entry attaches its ordinary table to the Actor. Non-mounted empty and
single-byte ASCII literals reuse immutable process-lifetime objects.
Only the in-memory JIT can embed those addresses. KBC and offline
objects use module rows. Ordinary loads can use the outer base only
for the same owner.
Otherwise the first read exposes the executing operation at the original
word. Runtime attaches its exact table before writing the destination.
Registration cannot collect. Failure unwinds at the read, preserving
prior effects without restarting the call.

Only that successful effect may supply a borrowed immutable base for
later reads in this frame. Consume it immediately after bank renewal.
The definition pins the rows and Actor attachment protects the leaves
across collection and reentry. No base crosses a frame replacement.
All literal operations retain their recoverable frame and root maps.

An active installation may return the shared empty or ASCII literal
for an exact String slice only when Runtime permits sharing. Check the
original full-width range and both UTF-8 boundaries before publication.
The fixed table is available even with zero heap quota. A miss replays the
original call with the same inputs, roots and fault location.

String equality succeeds immediately on identical references. Only
distinct references need header loads. Unequal byte lengths decide
inequality before reading either tail. Equal one-byte lengths permit
two byte loads. For other equal lengths within one poll batch the
context's `compare_bytes` returns a C integer with the sign of the
unsigned lexicographic order. Zero indicates equality. Neither pointer
escapes. For ordering compare only the common extent, skipping an empty
prefix. Equal prefixes use the full byte lengths. The installed result
must be the exact immediate Ordering or Some(Ordering) from the linked
layout. Longer common extents keep Runtime's inter-batch polls.

Cell reads and scalar writes can use the field layout. Reference writes
preserve the Cell's identity and follow the same managed store rules.
[Range values](builtins.md#range-values-and-bounds) use ordinary struct
operations. Concrete integer loops poll at emitted calls and taken back
edges. Explicit cursor calls retain normal call selection, allocation
accounting and polls. String, tuple and checked character hashes use the ordinary effect
callback. A verified built-in integer, boolean or
unit hash may use the shared scalar leaf in both cancellation modes.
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
are owned by [execution](execution.md#opt-in-execution-cancellation).
J07's synchronous scheduler capability, observed-drive exclusion and AOT fallback
selection above are unchanged.

## Code lifetime and reload

A native invocation pins its selected machine code through return or trap.
A saved computation owns its exact interpreter selection independently of
optional machine code. A reusable address alone cannot identify a body. Linked actors can
share the immutable image while owning their independent mutable state. Eager
preparation compiles changed bodies off the publication lock. Compile
failure or observed cancellation produces no update. A stale update
cannot replace the active image. Ordinary typed handles and `CallDirect` select
the actor's adopted publication. `CallHelper` follows the caller's exact
selection. Generated closures retain their creation selection and captures.
Named callable values select the current body. String literal reads use the
executing body's table. A certified scalar self-tail site reuses its frame only if the resolved
call satisfies Runtime's tail-reuse rules, including exact environment and body
identity. Success records tail elision and proves that every certified
self-tail site of this scalar-only frame can reuse its native entry
until the frame exits. Each restart takes a parallel snapshot and checks
cancellation when enabled. A later invocation starts without this proof.
If reuse is denied the site uses ordinary call admission. See
[activation](module-activation.md#live-installations-and-call-selection) and
[execution](execution.md).

A retained general JIT entry can call an adopted noncollecting leaf
implementation through an ordinary stable slot. Keep the original
argument evaluation and the compatible signature checked at link.
The adopted implementation supplies its own effect and stack proofs.
The old caller receives no current-image permission. Exclusions or
a sticky reentry failure prevent binding. Cancellation preserves the
same slot selection and checks the call before entering the target. When the implementation cannot be bound, including for
insufficient headroom or a stateful replacement, use the ordinary
call at its original PC. Never replay a started call. On a terminal
native trap the caller's selection owns the call word and the adopted
selection owns the failing body and word, including nested private and
expanded children.

Eager JIT installations can also compile a hot retained closure loop
against the adopted ordinary callees. Keep the exact caller's captures,
literals, root maps, return and fault PCs. Rebind only ordinary edges.
Discard defining-image field reuse across those edges. A surviving
substitution, installed operation or unproved dependency keeps the
general route. Both cancellation modes admit independent noncollecting
leaf exports. A retained specialization cannot treat its ingress as an
adopted body.

The frozen JIT snapshot owns the optional batches. The worker uses weak
references to defining inputs and receives no actor or capture values.
Freeze visibility at activation, recheck stack space before entry and
use the general entry when retained expansion is unavailable. If an
optional Tiered row was evicted, interpret the selection. A new adoption
cannot restore an invalidated optimization. Exclusions and sticky reentry failure still suppress private execution.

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
the target. An indirect interface slot does not establish whether the
selected leaf expects a group reply pointer. Only Unit and scalar results
use this shortcut; dispatch root and group results through Runtime.
The adopted publication supplies the method address and
trap body. Apply the same private entry, stack and failure rules as
for a stable slot. This grants no permission to expand a method from
a retained image. A missing binding takes ordinary dispatch with the
evaluated arguments.

## Non-collecting reservation

A linked JIT constructor can request a slot of its exact allocator class
from an existing page. The reservation leaf preserves the caller's windows
and cannot collect, reenter or grow storage.
A miss consumes no slot or charge and executes the original effect at its
original PC. The ordinary path owns collection and resource faults.
A successful reservation charges the physical stride.
Generated code must initialize the complete header and both typed tails,
publish the result and retire outgoing roots before any possible transfer
or failure. This requires the active installation, the exact verified
layout and space for all metadata. Preserve count, capacity and collection
guards for reference repeats and keep the seed rooted until publication.
The linker can encode a struct's [inline allocation epoch](../architecture/runtime.md#values-and-roots)
in the initialized header. Overflowing epochs use the ordinary struct
allocator. Reference arrays and boxed variants never require this record.

`ArrayRepeatScalar` can use a non-collecting Runtime leaf for every scalar
kind and length. Pass the exact element kind, canonical seed bits and original
u64 count. Reject an unrepresentable length before polling; never truncate it.
A hit returns fresh, completely initialized storage, including for empty and
zero-stride arrays. Publish it before any transfer. Both hits and clean misses
renew the writable heap loan, with no credit while `full_required` is set.
The short reference-repeat table is not used for scalars.

A collecting preflight publishes both evaluated scalar operands, even on
last use. Reload both from their current homes after the stop. A miss after
preflight completes at the same PC with those inputs without polling again;
an unsplit miss uses the ordinary effect. Neither edge consumes unrelated
staged arguments.

A generated closure requires a live binding in the actor's weak callable
table or room to install one before exposing the initialized object.
Instances of the same tagged body in the same selection may share a binding.
Generated code may reserve from the existing bitmap only when the
nonzero tag is in the actor table and its binding selects the executing
image. A miss leaves the bit and charge untouched for Runtime to resolve.
Each instance still has its own identity, capture tails and allocation
charge. Sweep retires a tagged binding only when no instance is reachable
in that actor. Untagged bindings expire before individual address reuse.
Named callables keep ordinary current-body selection.

[Scalar replacement](../../crates/kagari-codegen/src/compact/graph/escape.rs)
can represent a fresh struct, tuple or closure by its private fields.
Check every use of the same definition and its aliases. Preserve
left-to-right initialization, writes, loop-carried values and faults.
A field lane can acquire a join parameter. Identities with different
definitions cannot merge. An identity comparison, unknown use or
publication still needs storage. A rooted child cannot lose its last
owner across a possible collection. Heap quotas charge actual storage
only. A closure immediately before a partially expanded call may defer
construction to the path that needs it. `FrameFits` tests call admission
without consuming storage or inspecting captures. On a miss, preserve the
original construction and call sites. Keep the evaluated captures live
until the decision and preserve the call poll. Never move a staged argument
window.

A [guarded allocation](../../crates/kagari-codegen/src/compact/graph/escape/sink.rs)
can move to the first observation that dominates all escapes. No
intervening fault, mutation, other allocation, unknown call or loop
may reorder effects. For example, an index can reject a candidate key
using two coordinates before publishing it. Check the consumer's
admission requirements before bypassing it. When a key survives, the original
constructor or factory runs at its own PC with the same evaluated
arguments. Two destinations retaining it see one identity. The bypass
preserves each call poll and clears the unused home. The physical path
can repeat only total reads and calculations without observable effects.
No proof survives a change of the selected implementation.

A [private decision](../../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
may borrow a sunk factory's root-free struct or tuple fields for one
machine call. The checked, currently selected callee must be a total
leaf returning a scalar. It cannot use identity, read a header, retain a
reference, write, trap, poll or enter Runtime. An aligned outgoing scalar
snapshot supplies the verified field offsets. The address must never
enter a root bank, a result or a recoverable frame. Include the machine
edge in stack admission and invalidation. The bypass owns the displaced
call poll. A residual transfer keeps its own original calls and polls.

An installed Array copy_within or Buffer copy with nonzero root-free
storage can use a [single range move](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs).
The verified input and output have identical element layouts. Check each
full-width start against its own length and count against the remaining
extent before writing anything. Trap at the original call word on failure.
Preserve overlap and holes, including aliases through distinct roots.
The move cannot collect or call Script. Keep managed edges under Runtime
ownership. A [Core-dependent AOT export](aot.md) uses the same proof.

A linked Buffer operation must preserve vacant-slot faults, full-width
bounds and the exact physical layout. Publish a loaded reference before
retiring inputs. No miss may follow a committed write. A Buffer
constructor can use an existing page only when no collection is due.
Charge the full stride and produce a distinct initialized Buffer even
at zero length. A [linked reference result](../architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services)
can also select an existing empty or one-byte String for a valid
UTF-8 slice regardless of quota. This must preserve both boundary
checks, even for an empty range. Longer results still require admission.
Neither fast path accepts an adapted result.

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
