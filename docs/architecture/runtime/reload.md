# Shared program publication

[`Engine::link`](../../../crates/kagari-runtime/src/api/engine.rs) binds a
verified image to the selected sealed providers. A usable publication
contract also produces a [directory](../../../crates/kagari-bytecode/src/patch/directory.rs)
of immutable installation facts and stable slots. An execution-only
installation can still run. The SDK creates a live installation from the
linked Compact program. Its `Program::actor()` follows publications while
`Program::fixed_actor()` pins the image captured at creation.

## Preparing a change

The publisher holds one [Published](../../../crates/kagari-runtime/src/code.rs)
pair under a mutex. Its revision combines an immutable interpreter
`ProgramImage` and execution backend. Only the publisher and preparing
clients need the matching directory and link inputs. Initial linking
creates this pair directly. A `Draft` owns one private successor and
identifies its base by image ID. No revision links to a predecessor.

The [SDK](../../../crates/kagari/src/program/reload.rs) pins the committed
Runtime base together with its source capture before acquiring edits.
The compiler checks affected declarations and lowers their installed
applications, including private specializations whose last source call
disappeared. A stripped producer submits [patch bytes](../../spec/bytecode/patches.md)
against the portable predecessor. The host supplies writable owners.
Neither the patch nor attached diagnostic source can authorize a provider
change or invent a relationship on an existing receiver.

The installed graph records the edges needed by the original product.
The patch directory also knows the fixed module identities in the host's
selected provider images. It retains no extra executable bodies for them.
For example, a new `rules` call to `n.min(10)` may need both a forward
edge to the numeric provider and an export pointing back to the binding
in `rules`. [Compact emission](../../../crates/kagari-compiler/src/bytecode/compact_emit/metadata/dependencies.rs)
collects these edges after member projection, including targets that
refer to installed bodies. The SDK pairs this list with the exact checked
candidate during preparation. The verifier borrows it for the original
patch ordinals and still checks access and service contracts. The list
is absent from the byte stream and the committed directory. See
[P4](../../spec/bytecode/patches.md#authority).

Both paths resolve local operands against that directory and the private
additions. [Linking](../../../crates/kagari-runtime/src/code/patch.rs)
consumes the verified bodies, maps ordinary references to stable slots
and resolves lexical edges within each supplied family. The [binding table](../../../crates/kagari-runtime/src/code/slots.rs)
copies the touched radix paths and 64-row pages. A replacement keeps
the slot introduction ID, all prior named-callable demands and any
earlier loss of uniform physical transport. New named uses mark even
unchanged targets. A new slot takes the successor's image ID.
For example, sibling drafts can both add slot 70. A handle created
against the losing draft fails the introduction check on the winner. The installation keeps
contracts and grants. It does not accumulate previous function bodies.

[Publication](../../../crates/kagari-runtime/src/vm/publication.rs) checks
the exact live base and cancellation before switching the root. JIT
changes belong to the draft even when its base has no native entries.
A worker can populate that base before staging. Interpreter drafts skip
native staging and allocate no invalidation data. The SDK
serializes its replay action with that switch. A successful source edit
advances replay. An independent patch clears it. A stale or failed draft
leaves both usable. No script, initializer or host callback runs at commit.

## Source and installation indexes

The [source checker](../../../crates/kagari-sema/src/program/update.rs)
keeps checked results with the committed baseline. Memo eviction cannot
turn a one-body edit into rechecking all installed bodies. Reuse an
unchanged file's declaration inputs with its exact HIR arena and
workspace assumptions. A new catalog still owns its own IDs and import
environment. A changed header or constant can affect other files, including
shadowing of glob imports, transitive constant users and initializer
recipes. Follow those dependencies before reusing a result. Acquiring
a package can change physical file identities. Reading and parsing a
whole edited file remains a cost even with a single affected body.

A use can change without its spelling changing. In `Player::make()`,
a different trait import can select another implementation or make the
call ambiguous. [Selection dependencies](../../../crates/kagari-sema/src/program/update/declarations.rs)
include implicit method lookup, even for anonymous imports. Explicit
qualification and inherent calls do not depend on that choice. Follow
changed constants through their existing user lists. For an installed
anonymous implementation, its source ordinal is sufficient only while
the arena and occurrence order agree. A reordered inventory keeps the
inverse mapping. Within the same checked module an unchanged slot and
spelling identify a free function. A local or method also needs its
enclosing identity.

The [scheduler](../../../crates/kagari-compiler/src/source/program/scheduler.rs)
opens changed owners and delivers each new instance, layout, box and
construction request in compilation order. Register all new products
before routing the batch's uses. New signature references can reopen
an owner for more ABI declarations, including enum schemas and closed
aliases. Provider admission and the program's module list remain
separate from this demand-driven lowering. A new generic application
needs grants for its lexical cells even when its first body ignores
them. Its replacement cannot request a wider grant.

For example, replacing the body of a generic with 100 installed
applications checks the source body and supplies 100 replacements.
Deleting the last source use cannot withdraw an old caller's right to
invoke an installed application. A new specialization of another function
can require more applications, including hidden children. Lower that
closure of requirements from the changed roots. Unchanged calls name
installed targets. Only Sema can establish new source relationships or
lexical grants. See [patch authority](../../spec/bytecode/patches.md#authority).

The [checked namespace](../../../crates/kagari-bytecode/src/patch/exports.rs)
serves both path lookup and addition collision checks. An alias exports
a target without necessarily exposing the target's containing module.
Function metadata reads the current slot's signature and optional
[labels](../../../crates/kagari-runtime/src/code/reload/descriptions.rs).
Changing the implementation updates every alias. An input without labels
clears them only for its supplied bodies. The low-level Compact program
retains its original lookup facts until moved into a live installation.

## Actor entry and the published epoch

The actor's `ExecutionView` pairs one revision with its optional native
snapshot for a complete outer call or scheduler drive. A fixed actor only uses its captured
image. For a live actor, outer entry compares the adopted epoch
with the installation's published epoch. On a mismatch it captures a
committed root under the publication mutex, then releases the mutex.
A first entry also checks the visible static prefix. Reserve the missing
suffix of cells and roots before advancing either length or the view.
A failed reserve leaves all three unchanged. A publication that overtakes
the capture is visible at the next outer boundary. Synchronous reentry
uses the existing activation throughout.

The synchronous entry path borrows the resolved definition for bank
sizing, argument placement, native selection and initial dispatch.
Keep resource, handle and cancellation checks at entry. The drive uses
[actor-owned or pooled scratch](calls.md). Reentry cannot borrow the
outer drive's live banks. A synchronous return releases any loan. An
escaped computation needs its own exact selection.

For example, if B adds a lazy cell and C changes its ordinary helper, an
actor skipping B allocates one cell at C. First access enters B's recipe,
which calls C's helper. Ready values, failures and roots survive adoption.
The immutable prefix replaces delivery queues and actor registration.

## Exact old bodies, current ordinary calls

The [ordinary route](../../../crates/kagari-runtime/src/code/selection.rs)
borrows a stable slot's `BodyRef` and the adopted descriptors. The
[lexical linker](../../../crates/kagari-runtime/src/code/units.rs) collapses
cycles and preserves sorted sparse body ordinals. A body reference stores
the immutable member index. The member supplies both the function and
its definition-local ordinal. The defining image and ordinal form a `BodyId`. Sibling drafts with the same epoch get distinct
image IDs. Ordinary edges own no definitions. Iterative destruction
detaches each last owner's outgoing edges before dropping it.

An escaping `Selection` owns the exact body and execution descriptors.
Closures, Futures, static recipes, queued entries and parked frames keep
these two owners without a dispatch root. Running frames index the turn
or an owned selection in Scratch. The same selection determines maps,
argument layout, provider, traps and execution generation. A v1 factory
reused in v2 creates a child with v1 code and v2 descriptors. If invoked
under v3, that child still calls the v3 ordinary helper. See [activation](../../spec/module-activation.md#live-installations-and-call-selection).

An executing table leases its referenced string literals. Before exposing
a raw leaf the actor [attaches the table](../../../crates/kagari-runtime/src/heap/strings.rs).
Collection preserves externally reachable leaves independently of their
retired code and protects tables that can still be read by native frames.
Interning uses weak references. Live objects keep layout and diagnostic
facts without holding unrelated executable units.

## Initial link

On the two [precompiled controls](../../performance/runtime.md#precompiled-startup)
initial directory construction and JIT projection were independent
contributors to foreground latency. The [tiered linker](../../../crates/kagari-runtime/src/code/compiled.rs)
can build the directory on one temporary system thread while the caller
projects the verified program. Both borrow the same sealed input after
placement and frame binding. Neither runs script or receives an actor.
The scope joins before consuming the program. Both results must succeed,
and a failed spawn leaves the serial path available. Failure to allocate
the directory or cancellation still aborts the link. The temporary
thread has a stack and scheduling cost for each concurrent tiered load.
There is no pool or dependency on the engine's compiler queue. That
queue can be paused by an unrelated compilation. Patches never fork
this work.

For reloadable input, the [directory](../../../crates/kagari-bytecode/src/patch.rs)
also overlaps initial P2 encoding with independent contract capture
from 4,096 functions onward. This scheduling threshold amortizes a
second stack on the large directory control. It has no validity effect.
A VM link can use one temporary thread and a tiered link up to two.
All join before the seal is consumed, with serial fallback at each
spawn. Only the resulting digest and installed contracts survive.
P2 uses original verified instructions and first-use relocation order.
The verifier flags bodies containing script targets while checking
operands, so an operand-free word range needs only a little-endian copy.
Independent editable inputs still require decoding and range checks.

The [instruction map](../../../crates/kagari-bytecode/src/verify/positions.rs)
that validates branch targets moves into the execution projection.
Relocation preserves each instruction's width. An extension can name a
debug location but cannot become a branch target. Direct native method
relocation records the importer's member witness on the draft, including
for a new site using an existing import.

## Native publication

A revision owns a `ProgramImage` and, when enabled, a `JitCache`.
A drive borrows its frozen `JitSnapshot`. Once the interpreter selects a
body, its `BodyId` selects a single optional `CachedEntry` row. A
`MachineCode` borrows its entry from a shared `CompileResult` containing
the validated image, storage owner and origin map. Reading a hit needs
no lock, weak upgrade or ownership transfer. Missing optional entries
leave the same selected body executable in the VM.

The [active directory](../../../crates/kagari-runtime/src/code/machine.rs)
uses the same persistent pages as ordinary bindings. It covers reachable
generated bodies as well as ordinary targets. A generated closure may
borrow its body from the adopted image after signature or constructor
validation when the descriptor image and exact member match and the
call needs no frame conversion. Otherwise its selection owns the frame.
For example, if B reuses A's closure address for a new function, the
closure keeps A's body and layouts while its ordinary calls select B.

Only native-enabled images supply addresses for ABI transfers, fault
locations and projection relocation. Pure interpretation needs no
machine entries, projections, tier state or closure tags. An AOT mount
owns required code separately.

### Verified compiler inputs

Eager linking and queued `CompileRequest` work both pass a dense
`CompileInput` to the same backend and result validator. The input owns
no actor state. Linked projections retain checked layouts, operations,
slots and origins independently of generated code. Incremental eager
batches can import unchanged definitions. A worker borrows the adopted
program only while assembling its bounded graph, then releases it before
compilation. Ordinary direct operands follow compatible current slots.
Lexical operands cannot follow recycled addresses. A missing target
keeps ordinary checked execution.

For example, compiling A can use the verified body of B both before and
after B gets an entry. If B is already installed, a private copy in A's
batch does not replace B. Recovery leaves a separately selected closure
loop independent when its frame needs the original execution generation.
The backend certifies the whole retained entry including its unframed
calls. Merely constructing a closure does not request a public entry for
its body. The requested root must fit its own work budget. A larger
budget bounds the graph, including private callees. Like a
[HotSpot compile task](https://github.com/openjdk/jdk/blob/master/src/hotspot/share/compiler/compileTask.hpp),
a worker request names one root. Only that root consumes samples and
publishes a row. Eager link and patch still admit batches.

### Native entry lifetime

Each optimized entry records its final assumptions. Removing a
target invalidates its consumers. The frozen JIT view owns optional code. When an
address leaves ordinary routing, exact calls can still select its general
entry by definition identity. The cache holds only a weak reference to
the lexical unit. Edits and budget-blocked worker requests scan detached
entries in bounded chunks. The worker publishes removal even when a reader
still pins the allocation. Waiting requests remember the measured cost
until the destination, visible generation or available capacity changes.
AOT general entries stay with their definitions. Installed machine code
and code on the stack retain their allocation owners until their last use.

Each JIT revision owns one cache state and the state has a weak link to
the revision for projection. The installation cursor targets that state
weakly. A hot entry borrows code from the frozen snapshot. Only a real
submission tries the cursor without waiting. A busy or retired destination
leaves demand eligible. Jobs hold weak references to the cursor and root.

The [worker](../../../crates/kagari-runtime/src/compact/jit/tier.rs)
selects the latest destination when dequeuing. It keeps only its weak
identity and owned projections during compilation. After compilation
the writer checks that exact destination, including for a change which
only adds an interface implementation. The same state still has the same
ordinary and lexical inputs. A detached root must also have a live unit.

One worker per engine serializes all cache publications, including
pressure cleanup across installations. It rejects clock overflow before
swapping the snapshot, then advances the clock with Release. Actors
read it with Acquire before capturing a snapshot. A race therefore
leaves a detectable change at the next outer boundary. On a match the
actor reuses its view without a lock or clone. A fixed actor can observe
worker updates until its revision retires. Its snapshot then stays fixed.

A worker requests ordinary code, an exact definition or a retained
loop alternative. Only the last needs an existing general entry. Check
that prerequisite again on dequeue. Retry an uninstalled root alone on
fresh demand after context refusal. The split belongs to one revision.
A queued retry for A can include B again after a patch. Cancellation
restores eligibility. Invalid evidence cannot trigger a smaller graph.

Record only successful split roots that actually omitted callees in
`Entries.isolated`. Hits use the installed code without polling for upgrades.
At the next semantic publication, revoke their current proofs and
reopen recovery. Even an unrelated edit can free
space. Complete leaves keep their entries. Old views retain their code.

Split a cold or reclaimed request if the resident snapshot leaves
insufficient space. When only superseded readers prevent admission, preserve the
full context until refund. If a valid image cannot fit alongside
other live allocations, remember its measured cost weakly against the
destination, visible generation and selection kind. Wait for room or reconsider
on a different destination. The interpreter remains available throughout.

The cursor serializes the worker and the semantic commit. Reload
applies its prepared changes once to the latest snapshot under the
writer guard, including any intervening worker publications. Keep
the guard across the semantic commit and cursor switch. Hold the inner
snapshot lock only for an Arc read or swap, releasing it before taking
the publication mutex. Readers release the publication mutex before
acquiring a snapshot. An unrelated engine clock change cannot reject a
draft. Never replace a frame in a running turn.

Worker text and metadata stay charged once through their last reader,
including private definitions in the same allocation. Tiered directory accounting
includes resident rows, reverse keys, membership, proof storage, batch
records and leaf pages. Eager foreground storage is admitted at link.
For its background additions, reserve worker rows and proof storage
conservatively as if keys and batch records were unshared. Count
actual leaf directory growth above the admitted foreground storage.
Blocked jobs can still request maintenance. Rotate through detached
projections outside the writer lock, including past live prefixes.
An edit scans up to twice the retirement count plus a fixed allowance
so a moving tail cannot consume the entire sweep budget.
Commit a removal only if both revision and snapshot still match. A
reader may delay the actual refund. At patch commit discard an active optional
Tiered worker row if neither current nor retained optimization survives.
Remove exports and reverse edges and reopen demand. For example, if B
changes while its caller A is dormant, C can use A's former budget after
the last reader exits. The sampling record remembers prior compilation
so recovery still excludes independently admitted lexical loops across
refusals. A worker cannot publish an ordinary row without an admissible
proof. Detached exact entries and Eager admission keep their general
routes. When a worker supersedes an admitted Eager
entry, the row keeps the original general implementation. Invalidation
restores it and releases the worker allocation after the last reader.
Later demand checks capacity again
without needing an edit or a notification from the collector.

### Final optimization consumers

The patch linker builds `ChangedFacts` for a JIT destination, even when
the predecessor cache is empty. It identifies displaced definitions and
the addresses to retire, changed `Binding(FunctionRef)` slots, and
`Receivers(ViewId)` for new applications and their ancestor views.
Interface aliases keep the installed view identity. The interpreter
does not allocate or consult this index.

Each compilation reports folded inputs, private transfers and any
receiver-set proofs. The [index](../../../crates/kagari-runtime/src/compact/jit/tier/index.rs)
translates these through the checked origins of that artifact. Follow
private implementations once per root through cycles, even when a child
also has a public entry. Stop at folded evidence. A predicted closure
can belong to a different factory and has no ordinary slot. Record its
`Definition(BodyId)` in the same index so retiring the factory revokes
the prediction before its short tag can be reused. Private ordinary
calls inside the closure contribute their own proofs.

Each root pays for its direct evidence and has a bounded allowance for
repeated private expansion. A private ring cannot produce a quadratic
index or spend the allowance of an independent root. Exhaustion leaves
the general entry available regardless of artifact order.

A worker missing a projected callee or exhausting its input budget
can still publish the root with ordinary checked calls. Only the root
records the omitted inputs. Siblings remain private inputs and can
independently request their full budget.
The same reverse index wakes the root on retirement of an omitted
definition. This scheduling hint is separate from executable proofs.
It never revokes a valid entry or its leaf. An attempt that writes no
rows cannot advance the worker clock and wake other declined jobs.
Shortening a previously oversized callee lets the caller recompile
while existing readers keep the checked call.

For example, if `tick` calls a private `apply` which folds `damage`,
changing `damage` invalidates both consumers. A different body that
calls `apply` through an ordinary slot with conservative effects stays
valid. An independent optimization of the public `apply` cannot change
the private copy's proof.

A single persistent reverse index maps a fact to consuming body IDs.
The general entry, current implementation and optional retained expansion
share one row. The latter two keep their own evidence. A successor
collects just the changed keys' consumers and retired bodies, removes
expired proofs and exports and re-enables sampling after publication.
No reload traversal follows ordinary calls. An unreachable row loses
all reverse edges when removed.

A reachable ordinary fallback can sample again. An old loop can still
bind an unchanged compatible leaf, so initial eager export selection
includes actual direct and interface destinations. Later batches can
have callers outside their input. Store an exact interface supplier's
method slot in the linked projection and resolve it against the adopted
layout before dense relocation. Recheck the adopted target's transport,
stack and GC conditions before using it. Never repeat an admitted effect.

Private staging can still be cancelled. The final semantic check precedes
both the cursor switch and the epoch store. Apply sampling resets only
after success. If an internal draft is staged again, rebuild initial
ownership counts against the predecessor.
A public update remains single-use. Dropping the last closure needs no cache callback. A later writer
checks the weak unit during bounded maintenance. Its last machine allocation
owner and its last index row can have different lifetimes.

A lexical unit pins its compact closure tag. A live tagged receiver
keeps the defining unit and capture layout alive. Within the installation,
a current local arm with that tag or a current leaf binding with that
tag and signature can borrow the receiver across adoptions if the final
schedule proves the call cannot publish a frame. Terminal faults use
the defining body's symbols. A framed private call also requires the actor's
exact selection to match the executing image before admission. This
preserves the generation of allocations and newly created children.
Exhaustion or a competing live selection of the same tag leaves ordinary
dispatch usable. A stale worker cannot install against the new owner
of a released tag. A shared native allocation remains charged once
through the last selecting view or retained computation.
The [worker controls](../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs)
distinguish this charge from logical entry removal. See the
[measurements](../../performance/runtime.md#incremental-reload-and-tiered-startup).

## Reference mechanisms and differences

- Rust 1.100.1 [scoped thread creation](https://doc.rust-lang.org/std/thread/struct.Builder.html#method.spawn_scoped)
  supports fallible launch while borrowing a scoped input. Kagari uses
  scoped work for initial directory construction and tiered projection.
  Both join within the link. The worker that may outlive the link
  uses separate weak destinations.
- OpenJDK 21 [StringTable](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/classfile/stringTable.cpp)
  and [ConstantPool](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/oops/constantPool.cpp)
  separate weak interning from strong resolved constants. Kagari also
  maintains an actor lease while raw slots can outlive code.
- [Wasmtime 35.0.0](https://github.com/bytecodealliance/wasmtime/blob/v35.0.0/crates/wasmtime/src/runtime/type_registry.rs#L79-L120)
  scopes shared type registrations to a live owner. Kagari keeps local
  body numbers scoped to their unit and guards short tags until last use.
- [Roslyn 4.0.1](https://github.com/dotnet/roslyn/blob/v4.0.1/src/Compilers/Core/Portable/Emit/EditAndContinue/DeltaMetadataWriter.cs#L262-L274)
  distinguishes a generation ordinal from the previous edit identity.
  Kagari also checks the live installation and independent patch authority.
- [.NET 9.0.0](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/codeversion.cpp#L973-L999)
  checks the active IL version before publishing a native entry. Kagari
  additionally permits retained code under checked ordinary bindings.
- [Rust static items in generic scopes](https://doc.rust-lang.org/reference/items/static-items.html)
  share one static across monomorphizations. Kagari confines each cell
  to one actor and verifies access by concrete bodies.
- [Java SE 25 method redefinition](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/Instrumentation.html#redefineClasses(java.lang.instrument.ClassDefinition...))
  separates active frames from new invocations. Kagari extends that
  separation to actor adoption, cold Futures, closures and queued calls.
- [OpenJDK 25 HotSpot](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/prims/jvmtiRedefineClasses.cpp)
  invalidates dependent compiled code during redefinition. Kagari must
  let another actor finish on its old snapshot and preserve parked code.
  Restrict optimization selection per snapshot and lease executing code.
- OpenJDK 25 [DependencyContext](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/code/dependencyContext.cpp#L58-L90)
  finds compiled consumers of a changed assumption. [Compiler installation](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/ci/ciEnv.cpp#L943-L997)
  validates dependencies while excluding intervening changes. Kagari uses
  per-installation commit ordering and immutable actor views. It can select
  a different entry before admission and never deoptimizes an active frame.
- [Rust 1.90.0 monomorphization](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  discovers uses from roots through MIR. Kagari adds installed instances
  of changed declarations as roots. [Rust incremental queries](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  illustrate result-based reuse. Compiler query evidence stays in the
  compiler and cannot authorize an installation.
