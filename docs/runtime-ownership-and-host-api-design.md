# Runtime ownership and host object API

Runtime-owned checked stores, automatically retained host handles, typed conversion
and object/member calls are implemented. The
[host_objects example](../crates/kagari/examples/host_objects.rs) demonstrates
the public API. Explicitly optional generated views remain proposals.

One runtime executes exclusively and can move between host threads; it does not
permit concurrent access to a script heap. The collector is nonmoving mark-sweep.
Static typing, checked identities, GC roots, scoped access and exact computation
ownership remain enforced; ordinary calls select current implementations.
This design records the ownership constraints behind the Compact actor API.
The earlier SDK sketches are superseded. [Runtime architecture](architecture/runtime.md)
owns the physical stores and [embedding](spec/embedding-api.md) owns the public
API. The logical stores and proposed lease representation below describe design
constraints, not Rust types a provider can access.

## Relationship to existing proposals

The [registration guide](native-registration.md) covers closed providers and
[Host interop](spec/host-interop.md) distinguishes runtime-owned payloads from
external state. A root keeps an actor-local object alive. A loan grants access
only for its checked duration. Neither authorizes a different Rust layout or
extends an external capability. Shared resources inside a payload still need
their own Rust access guarantees.

The [async](async-execution-design.md) and [task-scope](host-task-scope-design.md)
contracts own suspension and scheduling. Moving an actor does not provide
concurrent script execution or require a particular host executor.

## SDK facade and core API ownership

`Engine::link` produces a verified, linked `Program`. Use `into_shared()` when
an installation needs [atomic publication](architecture/runtime/reload.md).
`program.runtime(limits)` creates an independent actor. Bind typed functions
and members on the program, then call them on an actor of that installation.
Sibling actors can share a binding but cannot share heap roots or Host values.

Source checking through `SourceSession` does not install implementations.
The SDK composes Runtime's providers, bindings and actors; it does not maintain
a second VM or execution context. A `NativeCtx` or `HostCtx` is scoped to one
callback and cannot be held over suspension.

## Central ownership and checked identities

Runtime owns the following logical stores. These are responsibility boundaries
inside existing crates, not a requirement to create new crates or one generic
untyped arena.

```text
Runtime
  Heap             script objects and registered managed payloads
  ExecutionState   sessions, frames, argument/result slots and temporary roots
  ProgramStore     runtime links, module instances and pinned program versions
  EnvironmentStore generic scopes, layouts and selected operation groups
  RootTable        externally retained values and callable/member handles
```

Mutable runtime state has one owner. Components refer to it through typed IDs such
as ObjectId, FrameId, EnvironmentId and ProgramVersionId. An ID is a reference,
not an ownership count. Store access validates runtime identity, slot generation
and the expected kind before exposing data. Cross-store IDs are not interchangeable.
Reused slots advance their generation; generation exhaustion retires a slot.
Deleting entries must not renumber live identities. Runtime-local IDs are never
serialized into portable executable artifacts.

A frame or callback uses the actor's heap, not a separate owner. Program and
environment references retain the selected type and implementation evidence,
including associated outputs. An ID lookup must not become runtime trait inference.

Immutable, runtime-independent code and verified descriptors may use Arc when
they are proven Send + Sync. Mutable caches and installed callbacks do not become
shareable merely by placing the enclosing object in Arc. RefCell may remain in a
small, justified local boundary; it is not the ownership model. No blanket unsafe
Send/Sync implementation or mechanical Rc-to-Arc replacement is permitted.

## GC boundaries and extension

Central ownership alone does not isolate the collector. Field and collection
operations and runtime type matching belong to their object and execution
owners, not the collector. Runtime coordinates focused modules; it must not
become another container for all of these implementations.

| Boundary | Responsibility |
| --- | --- |
| Host adapters | Typed conversion, automatic retention and ergonomic get/set/call entrypoints |
| Object operations | Nominal type/access checks, field and collection semantics, calls |
| Execution | Fault locations, Task failure provenance and explicit Native backtraces |
| Heap and metadata stores | Checked identities, allocation/accounting, physical storage, reference traversal and controlled edge writes |
| Collector and collection driver | Safepoint eligibility, root traversal, worklists, liveness decisions and coordinated reclamation |

The collector consumes storage references and tracing descriptions. It does not
interpret standard-library type names, Result branches or trait dispatch rules.
Callable metadata follows its storage description. An `Err` retains only its
ordinary payload edges; it has no weak diagnostic entry to prune on collection.
These are module responsibilities in existing crates, not new crate requirements.

Three internal boundaries are required during this migration:

1. **Root enumeration.** Frames, native temporaries, public handles and installed
   state expose roots through runtime-owned records. Typed adapters establish and
   transfer roots automatically. An ordinary new native function does not add a
   custom root provider. Adding a new category of runtime root requires explicit
   registration with the collection driver and cleanup coverage.
2. **Reference traversal.** Ordinary structs/enums use their checked layouts;
   collections and managed payloads expose all stored script and metadata edges
   through registered storage descriptions. Traversal does not invoke script code,
   reenter execution or mutate the graph. A new registered type using an existing
   storage representation does not add a case to the mark/sweep algorithm. A new
   physical representation may require a storage adapter and traversal support.
3. **Reference mutation.** Internal operations and public adapters use the same
   controlled storage writes. Initialization/publication, replacement, removal,
   bulk collection edits, frame/root slots and program/environment links are all
   covered. The boundary identifies the owning record and the affected references
   before discarding old edges or publishing new ones. It preserves validation,
   once-only evaluation, atomic commit boundaries and temporary protection across
   safepoints. Mutable traced slots are not exposed to arbitrary callers.

The current stop-the-world collector needs no generational or incremental write
barrier. Establish the write boundary now without implementing a second collector,
a configurable GC framework or speculative barrier state. A later collector can
attach its required barrier at that boundary; the boundary itself is not proof
that a particular future barrier protocol is correct. Safepoints remain coordinated
with execution, and no collection/reentry occurs while incompatible storage or
payload leases are active.

| Later change | Expected affected boundary and remaining work |
| --- | --- |
| Ordinary library function or registered struct/enum | Registration/object operations and existing layout traversal; no collector algorithm change |
| Managed payload with script references | Registered traced storage and checked mutation adapters; no collector algorithm change |
| Collection threshold or trigger policy | Accounting and collection driver |
| Generational or incremental collection | Collector, barriers at all reference/root writes, initialization and safepoint protocols; validate metadata-store edges too |
| Moving or compacting storage | ID-to-storage lookup, relocation and borrow/address-stability rules; Rust payloads may require separately allocated or pinned storage |
| Concurrent collection | A separate synchronization and execution design; Runtime being Send supplies no concurrent-collector guarantee |

Object IDs identify stable logical objects, not stable payload addresses. Slot
generations detect stale IDs; they are unrelated to object age in a generational
collector. Public handles and prepared bindings must retain checked identities,
not cached payload pointers. Incremental, generational, moving and concurrent
collectors remain outside the current collector; these contracts establish the boundaries
needed to evaluate them later without promising a cost-free algorithm replacement.

## Reachability and reclamation

Keep the current mark-sweep algorithm and safepoint scheduling. Its root inputs
become explicit runtime records: active installation state, active frames and
sessions, native temporaries, debugger retention, staged initialization state,
prepared mutations and externally retained handles. Arbitrary Rust stacks and
host object graphs are not scanned.

The collector walks typed edges with an explicit worklist and visited sets:

| Edge source | Edges that must be visited |
| --- | --- |
| Structs, enums and collections | Stored script values and required layout/type environments |
| Closures and interface values | Captures/receiver and checked environments; created closures additionally retain exact bodies |
| Managed Rust payloads | Declared traced script fields and stored callables |
| Generic environments and operation groups | Parent scopes, associated-type owners, required selected groups and program versions |
| Retained program versions | Exact dependencies, reachable module state and installed executable owners |

Use one coordinated reachability decision across these stores, even if each store
has a separate sweep. A program/environment table entry is not a root solely
because it is allocated. Active installations are roots; superseded versions need
a live frame, object, host handle or other reachable version to retain them.
Cycles between old module state, closures and environments must be collectable
once their external roots disappear. Immutable code independently held by a
Program may remain allocated without retaining runtime module state.

Freeze the live sets before sweeping. Detach unreachable records, then release
their storage without dereferencing already removed dependencies. Ordinary Rust
payload destruction runs once and cannot invoke scripts; a destructor panic
terminates/quarantines the affected operation according to the existing panic
policy, without permitting reuse of partially swept state. Process aborts remain
outside recoverable-error guarantees.

Frame records are removed on return or unwind. Environments that escape through
closures/interfaces remain reachable after frame removal. Non-escaping temporary
state can be released immediately. Trap, cancellation and stack exhaustion use
the same cleanup path. Existing heap-unit counters remain logical accounting,
not measurements of all Rust allocations; metadata liveness also needs bounded
retention tests rather than relying only on script-object counts.

## Public retention and internal references

The public API must never return a safe, long-lived unrooted script object.
Managed results use actor-local roots. A named function binding retains its
declaration, not the heap or a frozen body. A retained closure also keeps its
captured values and exact body alive.

The concrete target is a runtime-owned RootTable plus small Arc-backed root leases:

```text
Host handle: runtime identity + root identity + Arc<RootLease>
RootTable entry: checked value/target + Weak<RootLease>
```

A lease does not own Runtime, heap storage or a payload pointer. It can be cloned
or dropped on another host thread without accessing the runtime. RootTable prunes
expired leases when collecting or servicing root operations. A lease still alive
at a collection snapshot may conservatively retain its value for that collection.
Dropping a lease removes retention eligibility; it does not promise immediate GC.
The collector may hold a temporary lease during traversal. A successfully cloned
live lease must never lose its object during a concurrent handle drop.

Runtime teardown releases all stores even if host handles remain. Subsequent use
against another runtime is rejected by identity checks; dropping stale handles
is harmless. No public handle can dereference an object without a checked runtime
context. Closed and foreign runtimes, stale roots and incompatible member handles
have structured errors.

Runtime-owned objects store ordinary traced IDs, not public root leases. Reading
an object-valued field creates a protected public handle before any safepoint;
writing one validates the value and stores its traced edge. Returning from native
code publishes the converted value in caller-owned slots before releasing native
temporaries. Failed conversion releases all unpublished temporaries.

Native payloads containing script references use declared traced storage fields
or a checked traced-field adapter. Payload-to-closure-to-payload cycles must be
collectable. A public owning Object/Function handle is not a valid traced field
representation: hiding a permanent root inside a payload would leak such cycles.
Safe generated/registered storage adapters enforce that distinction; manually
authored low-level tracers remain an explicitly trusted advanced boundary.
Registered host callbacks that capture owning script handles count as external
roots until the callback registration is released. The engine cannot discover
arbitrary references hidden inside a Rust closure.

## Thread transfer contract

The ordinary Runtime is Send and not Sync. A host can move it and operate it on
another thread; all heap operations and execution require exclusive runtime access.
`NativeCtx` borrows that exclusive execution context for one synchronous call
and cannot escape or survive an await. Public object leases can cross threads,
but accessing the object still requires its owning runtime.

All exclusively runtime-owned Rust payloads, observers and services must be Send.
They need not be Sync when they are only accessed exclusively. Callbacks/descriptors
shared through Arc across engine installations must be Send + Sync. Mutable
callback state belongs in an exclusively accessed runtime service or a host-owned
synchronized service. This intentionally replaces acceptance of arbitrary captured
Rc state; do not add a second local-only runtime variant during this migration.

Executable code owners and backend caches must be audited for transfer and
destruction on the receiving thread. A genuinely thread-affine external resource
must remain in a host service and be accessed through messages/validated IDs.
An immutable portable Program can be shared only after all of its contents satisfy
the corresponding traits. Engine analysis state need not be Sync to make Runtime
Send; source preparation can remain independently owned.

Transfer occurs outside active synchronous calls, payload borrows and mutation
leases. A Tokio task may own Runtime across message-receive awaits. The VM has no
Tokio dependency; a development-only integration test proves the future is Send,
and a deterministic OS-thread handoff test proves operation after transfer. Long
synchronous scripts still occupy their executing thread; Send is not asynchronous
execution or a promise of cooperative Tokio scheduling.

## Registration and conversion API

Authorize exact `ExecutableModule` records independently of the program that
requests them. `HostPackage::install` or `install_with_providers` validates the
bindings as a batch. A Native function, its enclosing impl, all nested types
and obligations must be [closed at declaration](spec/standard-declarations.md#closed-provider-declarations).
A provider cannot register a template or override one concrete application.

| Need | Checked boundary |
| --- | --- |
| Scalar operation | `bind_native` with a supported Rust function |
| Exact argument and result codecs | `bind_native` with `typed::<N>()` for a `NativeFn` |
| Runtime-owned opaque payload | `bind_native_storage` and `bind_native_loan` with a `NativeLoanFn` |
| External Rust state | Registered Host schema and fields, or `bind_host_native` with a `HostFn` |
| Owned data conversion | Explicit DTO encoding and decoding under a compatible schema |

For example, [split_once](../crates/kagari/examples/typed_native.rs) reads two
managed strings from call-local `NativeRef` arguments. The callback copies the
selected text before encoding the optional pair. The borrowed text cannot live
across a collecting allocation. The managed result must remain protected until
publication. `NativeFault` signals execution failure; returning an ordinary Script
`Err` does not signal a trap or capture a trace.

A closed `Vec<String>` still denotes a shared Script object. It does not grant
Rust access to the backing storage or convert to an owned Rust vector. Use
Script methods for generic collection operations. [Buffer and Guard](architecture/runtime.md#arrays-buffers-and-guards)
are language-owned contracts, not generic Native registration facilities.

## Object access and mutation

**Script objects.** In [host_objects](../crates/kagari/examples/host_objects.rs),
`program.bind_struct_field::<i32>` prepares the public `hp` field against the
exact `Player` type. `actor.call_struct` supplies a rooted receiver. Writing 90
through one alias changes what the other alias sees. Calling the bound `damage`
method with 10 returns 80. A field handle is not an offset: reflection still
checks the receiver, actor, declared access and type. A failed conversion cannot
publish an unchecked value or reverse earlier writes.

**Runtime-owned Rust data.** In [scoped_host](../crates/kagari/examples/scoped_host.rs),
`actor.root_native` creates a `NativeRoot<Player>` for an edge-free payload.
`heal` borrows a `MutableReceiver<Player>` and `inspect` a `SharedReceiver<Player>`.
`actor.read_native` observes the Script call's change from 60 to 70;
`actor.edit_native` adds one, and `inspect` observes 71 on the same root.
The [exact loan](architecture/runtime.md#exact-native-payload-loans) checks the
storage tag, Rust type and access. It cannot overlap collection or reentry, and
it never grants arbitrary access to traced fields. A conflicting loan fails
rather than exposing an aliased mutable reference.

**External Host state.** A registered durable root and a `scope_host` loan both
validate the installed schema and access. Only the latter borrows external state
for a synchronous scope. A returned object, closure or parked computation cannot
extend that scope. Ending it releases loans on success, trap, cancellation or
unwind, not the effects already committed by the Rust operation. See the
[external Host contract](spec/host-interop.md#external-host-access-and-scope).

## Binding preparation and reuse

Prepare `bind`, `bind_struct_field` and `bind_method` on the linked program.
Retain their handles for repeated calls on compatible actors. Binding does not
generate machine code. It does not replace invocation-time capability checks.

Binding resolves the declaration once, checks visibility and the Rust-facing type
mapping, and prepares a descriptor containing a field slot or checked callable
target plus its scoped signature. The steady-state scalar field path is checked
root/object lookup, receiver/layout/access validation and indexed slot access.
It performs no member-name lookup, structural signature comparison or allocation
of another binding descriptor. The receiver/layout check can compare a prepared
identity rather than reconstructing its generic semantic type. Mutable access,
generation and active lease checks remain necessary on each operation.

Method calls reuse the checked route or an interface's verified method ordinal;
ordinary invocation selects the current implementation of that declaration.
Argument conversion, temporary retention, frame setup, cancellation and stack checks
and execution still have costs; trait implementation search is not among them.
Scalar get/set needs no new owning object handle. Object-valued reads/results may
need a host lease, and owned DTO conversion can allocate and copy. An ID
lookup is not a claim that these operations cost the same as a direct Rust field
access. Measure first binding separately from repeated scalar access, object
access, ordinary calls and trait calls before making performance claims.

If a host caches bindings, the key must distinguish installation, declaration,
applied types, access and Rust carriers. A name or Rust `TypeId` alone cannot
establish compatibility. An existing binding keeps its declaration if an export
alias is retargeted. A fresh lookup follows the new alias. Both select current
bodies on ordinary calls. Publication cannot replace a Rust layout or revoke
borrow checks. Generated views, if introduced, must reuse the same validation
rather than caching raw offsets or permanent table ordinals.

## Functions and trait methods

Function and method invocation share one conversion, rooting and execution path.
The normal API returns typed data or retained handles instead of a mandatory raw
ExecutionReport. Observers provide optional execution statistics.

At the [Compact entry boundary](../crates/kagari-runtime/src/api/runtime/entry.rs),
`Runtime::run_entry` returns an `EntryValue` even for a business `Err`.
`Runtime::entry_failure` recognizes only an outer Core `Result::Err`. In that
case, `EntryFailure` contains a typed `payload`, not a diagnostic preview or
trace. A reference payload receives an independent root before the enclosing
result can be dropped.

The outer tuple passed to `program.bind::<Args, Return>` is the argument list.
An ordinary public function with no arguments uses `()`; a method's tuple
excludes the receiver. The host passes the checked receiver separately to
`actor.call_method`. A public associated function uses `bind_associated_function`.
The presence of a body does not grant access to a private declaration.

For a dynamic interface, the [same example](../crates/kagari/examples/host_objects.rs)
uses `bind_interface_func` and `call_interface_func` to obtain a boxed view.
`program.bind_interface_method::<(), i32>(&view, "read")` checks the applied
interface and prepares the method. `actor.call_interface_method` uses that view
and the checked method table. A second async method returns the original Player;
editing the returned object is visible through the original alias. Neither call
asks Runtime to infer an impl or specialize a missing generic method.

Applied interface signatures retain the compiler's associated-type normalization
facts when substitution alone leaves a projection. Artifact validation proves each
source/result equality against the linked declarations and implementations before
the VM or host binder consumes it. Receiver and call-selected operation facts must
enter the method environment before its parameter and result scopes are resolved;
adding them after signature preparation is too late for associated outputs.

The invocation sequence is: validate/pin target and signature; convert/protect
arguments left to right; release storage borrows; enter the existing execution
session; invoke; protect and validate the result; transfer it to the caller;
release temporaries on every exit. Synchronous native-to-script-to-native reentry
shares cancellation, execution storage and installation authority. Object and method
checks prevent applying an incompatible layout to an old object. Existing closures
retain their exact bodies, while interface calls and ordinary inner calls select
current implementations. A compatible publication does not redirect an active frame.
Failed publication leaves existing handles and the source baseline usable.

`bind_async` checks the output type. `actor.submit` retains the selected
factory and its arguments before the first drive. The actor's ready queue is
driven with `drive_ready`; a task outcome is not an independent driver.
In `host_objects`, the host can drop its argument root and allocate temporary
strings before publication because the pending task keeps the argument alive.
Admitted tasks retain their bodies and environments. New submissions through
named bindings select current implementations. See [async execution](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).

## Crate responsibilities

| Owner | Responsibility |
| --- | --- |
| kagari-runtime | Stores, identities, tracing, leases, object access, conversion context, native binding validation and call services |
| kagari-runtime VM | Drive checked executable calls using the same Runtime frames; preserve return/unwind ordering |
| kagari | Ergonomic registration and typed call/binding entrypoints composed from runtime mechanisms |
| kagari-types | Existing source-independent declarations, nominal schemas, bounds, member access and documentation |
| contract, MIR and bytecode | Checked member/call evidence, scoped signatures and bounded executable validation |
| compiler/HIR | Existing analysis, trait selection and production of required executable evidence |
| kagari-stdlib | Closed Rust operations for the Script standard library |
| ABI and backends | Physical execution, code ownership and supported safepoints; no Rust authoring policy |

Do not create separate GC, registry or adapter crates without a concrete dependency
need. Do not move mixed ownership into common or make executable consumers depend
on source analysis. High-level APIs and any necessary internal fast paths lower
to the same checked operations; obsolete raw public entrypoints are replaced.

## Contract coverage

Use existing GC ownership, native boundary, typed object, host reentry and
current-call/exact-computation reload tests. Forced collection must preserve traced
fields/captures and reclaim
rootless data/metadata cycles. Foreign/stale identities, unsafe payload edits,
escaped borrows and invalid thread transfer remain rejected. Validate source-free
consumers separately from source analysis; do not infer actual native execution
from a JIT-enabled configuration. [Engineering rules](../AGENTS.md) own scoped
local checks and complete CI validation.

## Reference designs

- [Lua 5.4 GC](https://www.lua.org/manual/5.4/manual.html#2.5) supplies an example
  of tracing with incremental/generational modes. Its
  [registry reference API](https://www.lua.org/pil/27.3.2.html) illustrates
  centrally retained values accessed by integer references.
- [QuickJS](https://bellard.org/quickjs/quickjs.html) uses reference counting with
  cycle removal and explicit JS_DupValue/JS_FreeValue at its C boundary. That is
  a different collector policy; adopting automatic host retention does not require it.
- [V8 handles](https://v8.dev/docs/embed#handles-and-garbage-collection) distinguish
  scoped and persistent retention. Its moving collector does not imply Kagari needs
  object relocation to provide safe handles.
- [mlua functions](https://docs.rs/mlua/0.11.6/mlua/struct.Lua.html#method.create_function)
  and [methods](https://docs.rs/mlua/0.11.6/mlua/trait.UserDataMethods.html) are
  references for typed argument/result conversion and receiver injection. Kagari
  preserves static nominal declarations and single-value returns rather than Lua's
  dynamic table/multiple-return conventions.
