# Kagari Host Interop Specification

Kagari declarations define script-visible types, functions, fields and methods.
The host selects and seals executable provider contracts before linking an
application. External Host state and dynamically scoped loans remain outside
the script heap. A verified program may name only declarations and operations
for which it carries checked contracts. See the SDK's
[ownership models](embedding-api.md#ownership-models) for choosing a carrier.

[Actor data](embedding-api.md#actor-data) belongs to a Runtime. A trusted
synchronous callback can access it even when the script has no Host
handles. It adds no script declaration, parameter or provider contract
field and leaves existing Host reservations in force.

## Type registration

Use `HostPackage::install` or `install_with_providers` with trusted
`ExecutableModule` records. The package validates the exact authorized
identities and signatures before configuring callbacks. `bind_type` and
`bind_derived` bind a checked Host root schema to one Rust payload type.
`#[derive(HostType)]` projects explicitly declared fields from that Rust type.
Derived bindings must agree with the independent Kagari schema.
Registration of the schema is separate from granting an actor
[access to an instance](#external-host-access-and-scope).

For example, `host struct Player { var health: i32 }` declares a readable and
writable field whose checked carrier is `i32`. Registration must authorize the
actual `Player.health` identity, type, visibility and mutability. The getter and
write preparation then lend only the matching Rust payload and value type. A
separate declaration with the same spelling cannot read that payload.

### Host field registration

`HostPackage::bind_field` pairs a checked `HostFieldRef` with
`HostFieldBinding::new(getter)`. Use `.with_setter(prepare)` exactly for writable
fields. Registration rejects duplicates, wrong carriers, missing setters for
writable fields, and setters for readonly fields. The linked artifact's exact
Host root schema and field requirements are checked before any application
entry, including carried requirements for a field the entry never reaches.

### Host field reads and writes

A read validates the live receiver and read access, takes a shared loan, calls
the getter and validates the result carrier. A write evaluates the checked
receiver and RHS, validates writable access and obtains the required loans.
The typed setter prepares an owned commit action that takes `&mut T`. It may
validate or reserve while borrowing shared state, then the Runtime observes
cancellation and revalidates the receiver before committing under unique
access. Dropping the action releases its reservations. The commit publishes the
prepared value without reentry or fallible work. A set performs no implicit get.
See [modification guarantees](failure-semantics.md#modification-guarantees).

## Fixed-width numeric host boundary

Native declarations use exact fixed-width carriers including `i64`, `u64` and
Unicode `char`. Host-specific indices and allocation sizes cross typed checks.
A borrowed typed buffer uses the matching physical width and element type. It
cannot be reinterpreted as a different numeric domain. A character is distinct
from its integer code point and from a managed `String`.

### Fixed array loans

A [numeric array loan](embedding-api.md#fixed-numeric-array-loans) covers
one live, fully initialized fixed array. The installed Rust adapter selects
shared or exclusive access. Both use the same exact Script `[T]` parameter
and existing provider authorization. Calls can change aliased array contents
even when one implementation takes only a shared view.

Evaluate arguments once in order. Stage borrowed argument positions while
finishing owned conversions and snapshots. A conversion can collect, so
resolve object identities in the live rooted window after conversion.
Reject a writable loan that aliases any other loan of the same array,
including an empty array, before creating views or invoking the callback.
An owned snapshot and a writable loan of its source may coexist.

Keep all views in one uninterrupted borrow. Exclude collection, Script
reentry, suspension and reload adoption on that actor until the callback
returns. Release views before converting the result. A callback error,
failed result conversion or observed cancellation preserves completed
writes. A loan neither copies the payload nor extends its lifetime.

### Bulk exchange scope

BX01 uses fixed numeric array loans for the Retro-NES pixel and audio
streams and the packed KUIF UI frame. KUIF v1 uses three header words,
17 words per preorder node, exclusive subtree ends and a separate UTF-8
byte array. The host validates the used ranges before building its own tree.
See [frame transfer](../../benchmarks/README.md#frame-transfer) and
[UI production costs](../performance/records.md#ip20-validation).

BX02–04 are closed. External scoped slices (BX02a) would require
non-escape proofs on every backend and in source-free verification.
Persistent exchange channels (BX02b) belong to host Rust code.
The UI measurements do not justify layout-dependent record loans (BX03).
External-buffer hoisting and C typed views (BX04) depend on the retired
buffer model. Each Native projection remains a separate call.

### Character Host boundary

Rust `char` uses the checked script character carrier. Integer code points and
character strings cross only through checked conversions.

## Function registration

The provider declaration must be [closed](standard-declarations.md#closed-provider-declarations),
including its impl, receiver, arguments, result and obligations. This applies to
Host methods too. A typed binding cannot specialize an open declaration. An exact
`Option<Player>` is closed, but still requires an admitted carrier and the
appropriate authority over `Player`.

`HostPackage::bind_native` takes a scalar operation or `typed::<N>()` for a
`NativeFn`. `bind_native_loan::<N>` instead requires a `NativeLoanFn` with the
declared shared or mutable receiver access. No Script call or allocation may
overlap that payload loan. `bind_host_native::<N>` binds a `HostFn` under the
explicit `HostCallPolicy` with a typed `HostCtx`. `HostCtx::read` and `write` validate
the actor, schema, generation and borrow conflicts before lending a Rust value.
`HostCtx::reenter` calls an exact typed script target synchronously. Tokens and
intermediate views remain in their callback scope. A reentrant trap unwinds the
inner suffix and restores outer access before the callback continues.

A synchronous free function can combine several Host loans with strings,
fixed numeric array loans and owned arguments. Its installation validates
each Host parameter against the corresponding payload and passing style.
Array access stays local to the installed adapter. After staging owned
inputs, resolve current slots, check cancellation, array aliases, actor,
generation, scope, schema and readonly authority. A unique request conflicts
with any other loan of that entry, even through distinct proxies or an
outer Host call. Reserve the batch before exposing any views. End all
views and release reservations on return, error or unwind. Encode results
after release. A failed output conversion preserves completed writes.

An SDK `HostContract` admits a [retained callback](embedding-api.md#retained-script-callbacks)
only as a direct parameter of a synchronous free function. Its own parameters
and result may contain nested owned values, as in `fn(Option<[i32]>) -> ()`,
but not another callback. Neither `Option<fn(i32) -> ()>` nor a function-valued
provider return is supported.

A synchronous context adapter can receive a retained function whose
parameters or result include durable Host handles. For example, in
`on_save(handler: fn(Buffer) -> ())`, `handler` is passed by value. The
installation checks the nested `Buffer` declaration and payload identity
and all Native storage obligations. This form grants **no** top-level Host
loan. It does not authorize a direct Host argument or a detached producer.
The call may allocate, trap, call Host services and mutate Host state; it
is neither pure nor suspending. Execution checks actor, generation and
access again at the actual transfer. Retaining a callback does not extend
a registration or make a revoked proxy usable.

For a synchronous SDK Host method, the first parameter is the exact Host
receiver. Its passing style grants a shared or exclusive loan. Borrowed
`&str` inputs use shared String views. Other arguments and the result use
Value conversion, including registered records, collections, `Option` and
`Result`. A method may take or return a registered
[Shared snapshot](embedding-api.md#rust-snapshot-ownership), even inside
a structural wrapper such as `Option<Shared<Skill>>`. The verifier requires
the visible opaque declaration. Installation also checks the snapshot
carrier. An ordinary `NativeRoot<T>` can only cross this adapter in a
registered record, which retains its own actor and type checks.

The verifier checks the closed signature. The [Compact import](bytecode/records.md)
records the Native receiver loan. The selected installation supplies Host
passing styles and the effect summary, including a Host method's receiver
access. Installation checks the Rust payload, access and exact binding.
The effect summary allows allocation, traps and changes to external
services even for shared receivers. Only the receiver loan and handle access
determine whether the callback can obtain mutable payload access. Field
write permission is checked separately.

For example, calling `player.send(text, reward)` evaluates the receiver and
arguments once in order. Decoding a map field of `reward` may run script.
After conversion the Runtime checks the live receiver, schema, generation,
access and conflicting reservations. Borrowed strings and the payload loan
are confined to the synchronous closure, which cannot reenter the VM, collect
or suspend. The loan ends before encoding an owned return value. A failed
argument conversion skips the closure. A failed return conversion preserves
a message already sent. A nested method call from a reentrant `HostFn` sees
its outstanding reservations even after a payload accessor returns.

Inherent methods, explicit Native trait implementations and associated functions
resolve through checked declaration and application identities. A trait default
has implicit `Self`; use a Script body, optionally calling a closed Native helper.
Retained typed member bindings require verified call witnesses and do not infer
arbitrary instantiations from runtime types. A surviving binding remains usable
after compatible publication when its demand is covered. See
[typed Native embedding](embedding-api.md#typed-native-registration).

### Binder traits

`NativeFn`, `NativeLoanFn` and `HostFn` select typed argument and result
carriers. Their associated declarations and type arguments are validated at
registration and link admission.

## Protected Native values

### Native payload accounting

`bind_native_storage::<T>` associates one authorized opaque declaration with
its exact managed payload, separately from external Host roots. The linked
image admits only the payloads it resolved. A short name or matching Rust
layout cannot substitute for the installed declaration and storage tag.

The [NativeData contract](../../crates/kagari-runtime/src/native/payload.rs)
requires fixed-size, edge-free data. Every field must satisfy it recursively.
Copying or editing the payload must preserve that invariant. An empty trace
function cannot justify hidden references, actor roots, pointers, interior
mutation or indirectly owned allocations. Script collections and
[Alloc buffers](../architecture/runtime.md#arrays-buffers-and-guards) are not
Rust payload registrations. An exact struct carrier can preserve identity but
cannot expose private storage or imply a Rust collection conversion.

A synchronous NativeData method stages owned inputs in declaration order
before checking cancellation and resolving the rooted receiver again. Only
validated string views and one edge-free payload loan may coexist. Collection,
reentry and output conversion cannot run in that window. A subsequent output
failure does not undo a committed receiver edit.

Traceable payloads expose declared typed edges. Native
callbacks use protected values and a bounded dynamic loan while accessing the
payload. A displaced edge remains temporarily rooted through a collecting
safepoint. Cleanup releases loans, scratch and roots when a call returns, traps,
is cancelled or exhausts stack storage.

### Snapshot projection safety

A [Shared handle](../../crates/kagari-runtime/src/native/shared.rs) pairs a
strong `Arc<dyn Snapshot>` owner with a private typed `NonNull<T>` target.
Selecting an element once avoids repeating the lookup on every read.
The implementation relies on all of the following conditions.

- **Stable storage.** The strong [Arc owner](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/sync.rs#L1913-L1941)
  keeps the original allocation alive.
  Every reachable field and element, including skipped fields, satisfies
  the unsafe `Snapshot` contract. Interior mutation, borrowed data, pointers
  into another owner, actor roots and Host capabilities are excluded.
  A shared owner therefore cannot remove a selected element, move it or
  reallocate its collection.
- **Selection.** A `SharedField` selects a direct member without callbacks.
  For a direct scalar or unit result, the interpreter may borrow the exact
  tagged snapshot, select the field and encode the result within one
  non-collecting operation. The installation supplies the tag at link
  time. Interface results still require the linked result adapter.
  An audited [collection view](../../crates/kagari-runtime/src/native/shared/collections.rs)
  selects an element borrowed from its immutable source. The child retains
  the same original owner after every ancestor drops. A matching Rust
  lifetime alone cannot prove that an arbitrary selector returned a member.
  A `SharedList<T>` indexes standard and custom list sources
  with checked `u64` indices. Out-of-range indexing traps at the expression,
  while `get` returns `None`. Empty lists and zero-sized elements follow
  the same logical length checks.
- **Custom sources.** Every [source](embedding-api.md#custom-snapshot-collections)
  operation must be pure and non-reentrant. Length, membership and lookup
  must agree for the lifetime of the snapshot. The entire reachable graph
  must satisfy `Snapshot`, including hidden storage. A lookup can only
  return a stable member of that graph. A key argument or a temporary
  buffer cannot back the result. If `as_slice` returns `Some`, its length,
  order and element addresses must agree with indexed access. The list
  adapter borrows the slice during lookup and retains the original owner
  for the projected child. Without a slice it checks the index against
  the source length before calling `get`.
- **Transfer and release.** [`NonNull::as_ref`](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/ptr/non_null.rs#L425-L456)
  reborrows the target only for the handle's lifetime. The implementation
  never writes through it. Both owner and target are `Send + Sync`.
  Their complete graph is immutable and destruction on any thread can only
  release owned snapshot data, without user callbacks or VM reentry.
  These conditions justify transferring the pair across threads.

A manual implementation must uphold the same proof. The actor's Native
slot has no managed edges and releases one strong share on retirement.
Collection timing is unspecified. Keeping one projected child can retain
an entire table. Script publication still requires the exact installed
[snapshot schema](embedding-api.md#rust-snapshot-ownership).

## External Host access and scope

[`register_host`](../../crates/kagari-runtime/src/api/runtime/host.rs) moves
an owned payload into one actor's Rust store. `root_host` creates a
`HostRoot<T>` proxy. `remove_host` revokes the registration even if a Rust root or boxed
script interface keeps the proxy alive. Reusing the slot never revalidates
the old generation. A [scoped entry](embedding-api.md#scoped-external-host-entry)
instead lends `&mut T` for one synchronous activation. Its capability expires
on return, trap, cancellation or unwind. A nested call can return that
capability within the active scope, but it cannot escape to Rust.

SDK registration resolves the exact `HostType` in the current installation.
Only `RegisteredHost<T>` authorizes SDK payload access. A `HostRoot<T>`
result requires the originating actor, exact schema, live generation,
retention permission and transfer authority at conversion. A readonly alias
cannot become a writable SDK result. Low-level `register_host_as::<D, P>`
instead uses an explicit schema for `HostDeclaration` D and payload P,
producing `RegisteredHost<D, Declared>` and proxies `HostRoot<D, Declared>`.
These identities remain distinct even when one type implements both traits.

Both routes check actor, schema, generation, access and loan conflicts.
Shared loans can coexist. An exclusive loan conflicts with any other
loan on the same registration. A live reservation blocks removal.
Readonly access constrains the selected alias. Another authorized alias
may write when the loan permits it.

A proxy is an immutable, actor-local GC leaf. It identifies a registry,
actor, slot, generation, kind and readonly restriction, not a Rust pointer.
Script may store scoped or durable proxies in otherwise legal positions,
including fields, statics, tuples, enums, arrays, Buffers, interfaces,
closures and Futures. Storage, capture, parking and resumption preserve GC
edges without walking the graph for Host authority. They never extend a loan.
Detached async transport still excludes proxies; no Rust loan can suspend.
Storage grants no implicit equality, identity comparison, hashing or JSON codec.

For example, a [range](syntax.md#range-expressions) can store a start of
`(0, (player, 1))` within a scope. After scope exit the tuple still contains
both integers, but reading a field of `player` fails even if the slot has
been reused. Prior effects stand. The same rule applies without source.

Before exposing a direct proxy to Rust or C, validate [transfer authority](../../crates/kagari-runtime/src/host/store.rs)
in constant time: require a live, exact-schema, durable registration with no
outstanding reservation. Preserve readonly status. This applies to `root_host`,
execution and synchronous reentry results, directly selected Native returns,
reflected fields, indices and interface results, [entry payloads](embedding-api.md#entry-results)
selected from `Err` or `Ok`, Native enum payloads, Watch extractions and
conversion leaves. External providers must validate nested Host results as
well. Internal Script returns are not exports.

An opaque root such as `ArrayRoot`, `FutureRoot`, `NativeRoot`, `ValueRoot`
or an uninspected `EntryValue` may retain a graph containing expired proxies.
It grants no access to their payloads. Exporting the container does not walk
its descendants to validate Host authority.

For [retained callbacks](embedding-api.md#retained-script-callbacks), inspect
the entire reachable capture graph before first handing a `CallbackRoot` or
`DynamicCallbackRoot` to Rust or C through a synchronous provider argument or
a dynamic Script result. Reject any scoped proxy, including one nested in a
container. A revoked durable proxy does not prevent retention, but access to
it fails. Cloning a delivered root shares the lease without another traversal.

For asynchronous results, `read_outcome` for SDK `HostRoot<T>` and
`read_dynamic_task` for dynamic Host values revalidate transfer authority on
each read. For a low-level `HostRoot<D, Declared>`, validate the direct
proxy at publication while the actor owns completion. Detached `Outcome::result()`
only clones the published lease. Later revocation does not invalidate the clone
operation. Ingress and use still check liveness.

## Kagari-side semantics

Compile-time resolution chooses the checked field/method and receiver carrier.

### Interaction with traits

Whole object-safe trait values preserve their exact applied associated types.
For example, a [Native provider](../../crates/kagari/tests/fixtures/embedding/native-results/cursor-provider.kgr)
can expose `Iterable<Item = i32, Iter = ScalarBox>`. Calling `iter`
through its checked table returns the opaque `ScalarBox` cursor.
Its `next` still requires the registered receiver loan. `IteratorExt` operations are ordinary checked methods and
retain callback/iteration behavior through the selected body. Dynamic interface
boxing stores a proxy without acquiring a loan. Dispatch checks receiver
liveness even for a Script method that ignores `self`; a mapped Host method
acquires its declared receiver loan exactly once. Boxing cannot authorize
private members. Reflection remains within the linked metadata and declared
access contract.

### Host conversions

Host results use the checked scalar, protected reference, schema or record boundary
chosen for their declaration. A conversion must preserve exact owner/type and
never turns a borrowed payload into an unrestricted reference.

## Native async producers

### Completion transport foundation

The [detached completion](embedding-api.md#typed-async-calls-scheduling-and-native-waits)
publishes owned data or a Host failure into a reserved reply slot. Install
the endpoint before starting the producer: an immediate reply must survive
startup. Publish before waking. Only the owning driver may claim a reply,
validate it under the retained result contract and convert it into a rooted
script value. Publishing does not mean conversion or execution succeeded.
Retirement does not require a reply. A duplicate or late send cannot resume
the wait twice or complete another operation. A Rust borrow, `HostCtx` or
`NativeCtx` cannot cross suspension.

### Registered cold producers and VM waits

The [async registration routes](embedding-api.md#registering-asynchronous-native-functions)
snapshot owned arguments inside the Native call. Input conversion errors
carry the argument index and prevent startup. A queued producer receives
only detached values, a completion and a cancellation token. A spawned
worker can receive the token but never the endpoint. The endpoint can
publish a Rust value or failure without entering the VM. The driver remains
responsible for output conversion and script resumption.

Providers must limit requests at admission and enforce a maximum reply
payload size in bytes before publication. Scheduler and endpoint counts
do not bound the size of queued Rust values. Driver-side conversion limits
apply too late to bound that storage.

Cancelling one waiter does not retire a producer still needed by others.
When cancellation retires an unresolved endpoint, the runtime requests
host-owned cleanup without running script or waiting for remote
acknowledgement. Provider cleanup must be bounded, nonblocking and invoked
at most once per producer.

A service that needs access after a wait must acquire it again. For example,
send an owned player ID, then check the current registration before applying
the reply. Host services own IO limits, timeouts and any remote transaction.
Stopping a local wait cannot reverse a completed remote write. See
[task cancellation](execution.md#task-results-and-cancellation).
