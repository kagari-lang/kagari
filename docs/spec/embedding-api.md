# Kagari Embedding API Specification

Use the `kagari` crate as the SDK. Its `Engine` holds a frozen provider installation,
and `Program` owns a live installation shared by its clones.
The SDK re-exports `Runtime` from `kagari-runtime`. Each [actor](#threading-and-isolates)
owns its script state, roots, Host capabilities and pending work.

## Getting started

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile("pub fn add(a: i32, b: i32) -> i32 { a + b }")?;
    let add = program.bind::<(i32, i32), i32>("add")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    assert_eq!(actor.call(add, (3, 4))?, 7);
    Ok(())
}
```

`Program::bind` checks a signature once. Reuse the handle across sibling
actors. Each call checks the lineage and selects the actor's current
implementation. An unrelated installation, even one loaded from the same
bytes, rejects the handle with `InvalidHandle`. A root from a sibling actor fails with `StaleHandle`.
The prelude leaves Rust's `Result<T, E>` available. SDK setup and publication
use `kagari::Result<T>`. Actor operations return `ExecutionError`. Propagating
with `?` preserves the execution error, its kind and diagnostic provenance
inside `kagari::Error::Execution`. Use `is_cancelled()` to recognize cancellation
across preparation and execution.

Use a dynamic handle when the calling host discovers the signature at run time.

```rust
use kagari::prelude::*;

fn add(program: &Program, actor: &mut Runtime) -> kagari::Result<()> {
    let function = program.function("add")?;
    assert_eq!(function.params(), &[ValType::I32, ValType::I32]);
    assert_eq!(function.return_type(), &ValType::I32);
    let result = actor.call_dynamic(&function, &[Value::I32(3), Value::I32(4)])?;
    assert!(matches!(result, Value::I32(7)));
    Ok(())
}
```

Dynamic calls support unit, exact scalar types, strings and actor-local struct,
Host, synchronous callback and fixed numeric array roots. `Value::StringRoot` passes an existing actor string as input without
copying its text. `call_dynamic` and `call_dynamic_with_cancel` return owned
`Value::String` results subject to conversion limits. `call_dynamic_rooted_with_cancel`
and `entry_dynamic_rooted` instead return the original string as an actor-local
`Value::StringRoot`. No text copy or second script allocation is needed.
`Func::check_signature` compares the bound parameter and result
`ValType`s exactly without another lookup. Cloning a `StructRoot` shares its
lease, not the object: two arguments can name the same live object, and both
retain the original actor and generation checks. An exported value struct uses
the same opaque root API.
Its exact type and public fields are retained. The root owns a shallow
snapshot and grants no field write or object identity. A method can
return a replacement. Unsupported signatures fail at lookup. Argument count and
type errors report expected and actual values, including the zero-based
position of a type error, before the script runs. The checked result never
implicitly coerces a number. `bind_method` takes the type path and member
name. Pass the rooted receiver separately to `call_method`. Use
`bind_associated` for an associated function and the `_with_types` forms for
linked generic applications. `bind_async_method` and `bind_async_associated`
accept the same paths and type arguments (via `_with_types`) and check the
Future output. Use `call_async` for the associated function. For an instance,
`call_async_method` drives the invocation; `submit_async_method` only admits
it. The latter's `_with_cancel` checks through admission, whereas
`call_async_method_with_cancel` also forwards cancellation while parked.
See the [SDK tests](../../crates/kagari/tests/sdk.rs)
and [examples](../../crates/kagari/examples).

## Synchronous C11 embedding

The [generated header](../../crates/kagari-capi/include/kagari.h) defines ABI
version 1. `kagari-capi` depends only on the public SDK. Its defaults are empty;
`source`, `jit`, `stdlib` and `cancellation` are independent opt-ins. Query
`kagari_capabilities()` before enabling optional services. All builds expose the
same symbols. Without `source`, compilation, source reload and declaration export
return `KAGARI_ERR_UNSUPPORTED`. Cancellation handles are always available;
cooperative interruption during execution requires `cancellation`.

- Build consumes the builder, including on failure. Invalid setter arguments do
  not consume it or change the selection. `kagari_engine_builder_enable_std`
  replaces the whole group mask; zero clears it. Engines, programs, bound functions, immutable errors and
  cancellation tokens may be shared while live. Builders and drafts have one
  owner. Never free a handle during use. Borrowed slices use explicit byte
  lengths, not terminators. Null with length zero means empty. Release each
  owned error or buffer with its matching destructor, not the host allocator.
- A runtime has one owner at a time and may move between threads. Actor data
  transfers on successful creation or replacement. Its destructor must be valid
  on the owning thread and must not unwind. Replacement drops the old data
  synchronously. Nested access through the same runtime ID returns
  `KAGARI_ERR_INVALID_STATE` before borrowing the actor. A caught actor panic
  returns `KAGARI_ERR_PANIC` and permanently poisons that actor. Free it when idle.
- Status calls clear writable outputs first. Only `out_err` is optional; when
  supplied it receives an owned diagnostic on failure. Runtime errors can include
  a code, execution location and conversion stage. An entry returning an outer
  Core `Err` succeeds with `out_is_script_err` set, unlike a script trap.
- Bind with `KAGARI_CALL_SYNC`, `KAGARI_CALL_SCOPED` or `KAGARI_CALL_ASYNC`.
  Unknown kinds and tags return `KAGARI_ERR_INVALID_ARGUMENT`. A signature or
  call-mode mismatch returns `KAGARI_ERR_BIND`.
- A null signature requests dynamic binding. Optional lookup returns success
  with a null function only for absence. Descriptors use exact scalar tags,
  `KAGARI_VAL_HOST_OBJ`, `KAGARI_VAL_CALLBACK`, or `KAGARI_TYPE_STRING`,
  `KAGARI_TYPE_STRUCT` and `KAGARI_TYPE_ARRAY`. A carrier code does not grant
  authority to substitute a different nominal type or signature. Calls still
  check the bound SDK types, installation, actor and live leases.
- `KagariVal` occupies 24 bytes: two 32-bit words and a 16-byte payload. Set
  reserved bits to zero. Integers must fit their tagged width, booleans are 0 or
  1, characters are Unicode scalars, and floats use their exact-width member.
  Strings, structs and arrays use `KAGARI_VAL_ROOT`. Host proxies and callbacks
  use their own tags with the root member. Each 16-byte `KagariRoot` names an
  actor, slot and non-wrapping generation. Copying bits does not create another
  lease. Arguments borrow roots, even when repeated; clone or accept a result
  to own a new table entry. Drop it on the issuing actor. Actor destruction
  releases all entries. Stale and foreign root operations fail with invalid state.
- `kagari_struct_get_field` reads a [public field](reflection.md#access-control)
  by UTF-8 name. Missing or private fields return `KAGARI_ERR_BIND`; unsupported
  carriers return `KAGARI_ERR_UNSUPPORTED`. A non-struct root or invalid UTF-8
  returns `KAGARI_ERR_INVALID_ARGUMENT`. Managed results from calls, entries and
  field reads receive independent table entries without copying string contents.
- A complete artifact starts a new installation. Load package companions together.
  For a [patch](#incremental-update-target), pass the opaque package ID separately
  from its module segments; zero segments denote the package root. Never split
  the package string. Publication consumes the draft even on conflict. Free an
  abandoned draft instead. Fixed actors retain their original code selection.

Run `uv run --locked python scripts/check_capi.py` with cbindgen 0.29.4 and a C11 compiler
for header, export, static-link and dynamic host checks.

### Dynamic providers

`ModuleBuilder::dynamic_func` accepts exact `ValType` descriptors for unit,
scalars, strings and synchronous callback inputs over those built-ins. It uses
the same conservative effects as `func_with_ctx`
and requires no source parser. String arguments are actor-local leases. Rust
callbacks may return a lease from this actor or an owned string.

Use `kagari_module_add_fn` with `KAGARI_EFFECT_CONTEXT`. Success transfers
thread-safe userdata to the provider. Its destructor runs once on final release,
not necessarily when the engine handle is freed. `kagari_engine_builder_add_module`
consumes the module. Callback context IDs and argument roots are valid only on
the invoking thread during that call. Use context helpers, not the active runtime
handle, to inspect actor data, create or copy strings, or observe cancellation.
`kagari_ctx_set_error` records a Host failure. Returning success cannot override
observed cancellation, stack exhaustion, allocation failure or resource limits.

`KagariFnDesc.callbacks` supplies one exact signature per callback parameter,
in order. `kagari_ctx_call_callback` reenters on the active publication using
callback-local roots. `kagari_ctx_root_retain` promotes a callback-local root to
an independently owned actor handle. `kagari_runtime_call_callback` adopts the
current publication: the retained body stays pinned but ordinary inner calls
use current implementations. The [capture check](#retained-script-callbacks)
precedes delivery of the callback to C, not the later retain operation.
Release actor handles with `kagari_root_drop`.

`ModuleBuilder::dynamic_host_type` declares nominal types. Bind a qualified
name with `Program::dynamic_host_type` or `kagari_program_bind_host_type` for
one installation. The schema and installation, not the payload type, authorize
registration. A durable registration outlives its proxies; removal revokes all
aliases. Foreign payloads and destructors must be movable between actor threads.
A scoped binding lends the leading Host argument exclusively for one synchronous
call without transfer of ownership. Methods and field callbacks cannot reenter;
scalar writes prepare under shared access and commit only after revalidation.

`kagari_array_with_slice` lends one exact numeric array to a synchronous visitor.
Only the selected read or write pointer is valid during the visit. The actor
rejects reentry and conflicting loans even for empty arrays. Visitor failure
does not undo writes.

## Dynamic async embedding

`Program::async_function` and `try_async_function` bind a closed Future factory.
`Func::return_type` describes its awaited output. `submit_dynamic_with_cancel`
runs the factory and admits the task under the supplied token. A `DynamicTask`
can be cancelled or checked for readiness without driving the actor. Read the
cached outcome with `Runtime::read_dynamic_task` on its owner. Each read keeps
strings rooted and revalidates Host authority.

- `kagari_runtime_submit` uses an async binding. Its token stops governing the
  task after admission. Use `kagari_task_cancel` and drive to retire the wait.
- Repeat `kagari_runtime_drive_ready` on `KAGARI_DRIVE_RUNNABLE`. Idle means no
  active work. Waiting can coexist with completed results. Before sleeping,
  arm `kagari_runtime_set_waker`; it rechecks readiness and may fire immediately.
  The one-shot callback may run on any thread and must schedule, not perform,
  actor work. Replacement or shutdown releases userdata after any in-flight wake.
- `kagari_task_poll` inspects one task. `kagari_task_take_result` consumes one
  terminal outcome, including failure. A pending take returns invalid state and
  leaves the handle usable. `kagari_task_free` discards observation without
  cancelling execution. Actor shutdown releases outstanding task handles.
- `ModuleBuilder::dynamic_pending_func` snapshots built-ins and owned strings.
  `kagari_module_add_pending_fn` lends the snapshot during cold startup, without
  a VM context. Copy `KAGARI_VAL_BYTES` UTF-8 slices, clone the producer token
  and retain one completer reference per independent worker before returning.
  Release each retained reference after its last use. Abandonment cancels the wait.
- Resolve with an exact scalar or copied UTF-8 bytes, reject with a Host message,
  or cancel. Actor roots are never detached replies. Invalid input does not
  claim the producer. `KAGARI_COMPLETE_ACCEPTED` reports publication, not actor
  conversion or resumption. Competing producers observe `ALREADY_COMPLETED`;
  a reply after retirement observes `RETIRED`.

## Build features and installation

Core and Alloc are included. Defaults enable `source` and `native`. A host
loading only binary packages or applications can turn defaults off. Select
optional features on the same dependency, including when it is renamed.
Add `derive` for `HostType`, `NativeType`, `SharedType`, `NativeData`,
`KagariType` and `KagariValue`. Enable `serde` as well for `KagariSchema`.
Derive expansions use the SDK's hidden support
module so the host need not depend directly on implementation crates.
`kagari::advanced` exposes explicit cancellation, conversion policies, reflection
and Host adapters, source sessions and package inputs, and trusted AOT admission
under their respective features.

| Cargo feature | Engine selection | Additional selection |
| --- | --- | --- |
| `std-collections` | `StdModule::Collections` | |
| `std-math` | `StdModule::Math` | |
| `std-json` | `StdModule::Json` | Collections |
| `std-random` | `StdModule::Random` | Collections |
| `std-debug` | `StdModule::Debug` | |
| `std-io` | `StdModule::Io` | |
| `stdlib` | `with_stdlib()` | All six groups above |
| `std-log` | `with_log_sink(sink)` | Selects Log and supplies the destination |
| `std-time` | `StdModule::Time` | Pure duration arithmetic |
| `std-digest` | `StdModule::Digest` | CRC-32 and SHA-256 without the Bytes group |
| `std-bytes` | `StdModule::Bytes` | Includes binary, hex and base64; no Collections dependency |

A host implements [`kagari::log::Sink`](../../crates/kagari-stdlib/src/log.rs).
The sink is shared by that installation. `enabled` filters by level and
target. `write` receives an owned `Event` with ordered, potentially repeated
keys and typed values. Returning false yields `Err(LogError::Rejected)`.
Filtered writes return `Ok(())`. Script arguments are evaluated eagerly.
Use `std::log::enabled` before constructing expensive arguments.

`with_stdlib()` preserves explicit selections in either order. Selecting
`StdModule::Log` without a sink fails engine construction. The CLI
`full-stdlib` build explicitly installs a stderr sink. Neither enabling a
feature nor loading an artifact grants another engine that destination.

For example, a host built with `stdlib` may still create one engine with
`Engine::builder().with_std_modules([StdModule::Math]).build()?` and another
with all six groups. Selections form a union. The math-only engine sees
`std::math::gcd` and has no `Vec` in either the prelude or the explicit
collections namespace. No other group opts into I/O. `with_output` accepts a
shared sink taking the borrowed message and the suffix (`""` or `"\\n"`).
Building with an output sink requires I/O. Its default sink writes to stdout.
`with_json_limits` sets the adapter's byte limits. The selected documents,
aliases, prelude and installed bindings agree for checking and linking.
Each group has a [verified product](../../crates/kagari-image-data/image) and a
[matching selector map](../../crates/kagari-stdlib/image).
Products may import records from Core/Alloc or another selected group. The
engine still validates the required bindings against this installation.

Use `with_jit(mode)` under `jit` to request native execution for eligible bodies.
Initialization can fail at build time. `link_aot` takes a previously authenticated
and loaded bundle, a policy and a cancellation token. See the
[trusted host](../../crates/kagari/examples/aot_host.rs). Native deployment
requires separate trust in executable code.

The [Core failure contract](failure-semantics.md#explicit-script-failures)
defines the `ExecutionError::kind()` outcomes for explicit Script failures.
Use `location()` to inspect the reported frame and `code()` for its diagnostic.

## Ownership models

Choose a representation by deciding who keeps the data alive and where a
write should land. A single call can combine all three registration models
below. The [Host data interaction models](../architecture.md#host-data-interaction-models)
also cover snapshot sharing, root leases, temporary borrows and proposed
buffer exchange.

| Model | Registration on `ModuleBuilder` | What the actor holds |
| --- | --- | --- |
| Value | `value_type::<T>()` | An ordinary script value converted directly from Rust fields. Changing a copied field leaves the Rust input unchanged. |
| Native | `native_type::<T>()` or `shared_type::<T>()` | A managed object owning a Rust payload or a strong share of an immutable snapshot. Only an authorized exclusive loan can edit an owned payload. |
| Host | `host_type::<T>()` | A checked proxy. An authorized write changes the live Rust object. The host controls the lifetime of the capability. |

For example, copy a request into the actor, retain a configuration entry
as `Shared<Skill>` and update a live player in a synchronous Host method.
If the update depends on an asynchronous reply, send an owned player ID
and acquire fresh checked access when applying the reply. Any reservation
that spans the wait belongs to the service.

Passing a record by value copies its ordinary data without an intermediate
byte stream. Explicit `advanced::NativeRoot<T>` fields preserve object identity.
Roots keep actor-local objects or [Host proxies](host-interop.md#external-host-access-and-scope)
alive. A `NativeRef<'call, T>` lasts only for the callback. A
[Shared snapshot](#rust-snapshot-ownership) has its own Rust owner and can
outlive the actor.

## Actor data

Give each live actor a Rust value when one installed callback needs
different state in different instances. Provider captures can still hold
shared services. The script calls the same function with the same signature
in both rooms. Entity storage, identity and validity stay with the host.

```rust
use kagari::prelude::*;

struct Room { score: i32 }

fn example() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |m| {
            m.func("add_score", |ActorData(room): ActorData<&mut Room>, n: i32| {
                room.score = room.score.saturating_add(n);
                Ok::<_, NativeFault>(room.score)
            })
        })?
        .build()?;
    let program = engine.compile(
        "use game::add_score; pub fn reward(n: i32) -> i32 { add_score(n) }"
    )?;
    let reward = program.bind::<(i32,), i32>("reward")?;
    let mut a = program.actor_with_data(Room { score: 0 });
    let mut b = program.actor_with_data(Room { score: 100 });
    assert_eq!(a.call(reward, (5,))?, 5);
    assert_eq!(b.call(reward, (5,))?, 105);
    assert_eq!(a.actor_data::<Room>().map(|r| r.score), Some(5));
    Ok(())
}
```

Choose presence and exact type at creation. The value must be
`Send + 'static`. The Runtime can move between threads and needs neither
`Sync` nor `Clone` on the data. `actor_with_limits_and_data(limits, data)`
overrides execution limits. Both constructors inherit the engine's value
conversion limits. Plain actors, fixed actors and script test cases start
without data. An explicit `()` is a value.

| Receiver | `actor_data::<T>()` | `actor_data_mut::<T>()` |
| --- | --- | --- |
| `Runtime` | `Option<&T>` | `Option<&mut T>` |
| `NativeCtx`, `HostCtx` | `Result<&T, NativeFault>` | `Result<&mut T, NativeFault>` |

Lookup happens on demand. Missing or mismatched data yields `None` on the
Runtime. In callbacks the corresponding `NativeFault::Failed` messages are
`actor has no data` and `actor data type mismatch`. Propagating the fault
with `?` produces `RuntimeErrorKind::HostCallFailure`. Existing terminal
reentry failures take precedence. Unrelated calls can still run.

Synchronous `func` accepts an optional leading `&CancellationToken`, then
optional `ActorData<&T>` or `ActorData<&mut T>`, then up to sixteen script
arguments. Neither prefix changes the script signature or loan positions.
Owned conversions, cancellation, array alias checks and Host reservations
precede data lookup. All loans end before result conversion. `cancel.check()?`
in a `Result<_, NativeFault>` callback preserves `RuntimeErrorKind::Cancelled`.
`method` does not inject actor data. `func_with_ctx` and `host_func` also
support synchronous access. Any trusted provider can request the exact type. Prefer a private
application type. A downcast provides no isolation between providers.
Scripts see only exposed operations. Host reservations, payload checks
and reentry permissions still apply.

A reference borrows the accessor receiver. End the borrow before reentry
or suspension. During an async drive a synchronous callback can start a
producer with owned inputs or cloned handles. Detached workers cannot
borrow the actor. Edit the data between manual drives and reacquire it in
the next callback. A pending `call_async` borrowing the Runtime excludes
direct access until completion or drop.

Writes take effect immediately and survive traps, cancellation and compatible
reloads. Actor teardown retires outstanding tasks before dropping the value.
Shared producers may outlive an individual wait. GC does not trace Rust
data. Retained script handles still require roots and the correct actor.

## Registering modules and values

```rust
use kagari::prelude::*;

fn configure() -> kagari::Result<Engine> {
    Engine::builder()
        .module("game::combat", |module| {
            module.func("bonus", |attack: i32| attack.saturating_mul(2))
        })?
        .build()
}
```

The first path segment identifies the package. For reusable installations
configure a `NativeModule::builder(path)`, call `build()?` and use
`add_module`, `add_modules` or `add_bundle`. `extend` runs another configuration
function on the same builder. Callbacks can execute concurrently on different
actors. Keep captured services thread-safe. The builder resolves all module
owners before linking any callback. Duplicate definitions and missing or
ambiguous types fail the installation. A closed declaration supplies metadata.
The separately installed callback supplies the implementation. Source builds
can publish matching provider documents with `engine.export_declarations(dir)`.
This writes custom declarations and a [sibling profile](packages.md#editor-declaration-exports)
for the installed Std groups. A source-only Engine with no Std providers
exports an empty selection. The analyzer embeds the library text. Standalone
`kg check --offline` needs ordinary path package inputs for that source or
an actual Host input supplied by the embedder. The editor tree alone grants
no implementation. See [borrowed strings and owned results](../../crates/kagari/examples/typed_native.rs).

Register an opaque actor-owned payload with `module.native_type::<T>()`
and a Rust-owned Host object with `module.host_type::<T>()`. Derive
`NativeType` on an edge-free `Copy + Debug + Send + 'static` struct or
`HostType` on a Host object. Both use the Rust name in the registering
module by default. Use `#[kagari(name = "Player")]` for a short rename or
`#[kagari(path = "game::combat::Player")]` to require one exact path.
If specified together, the names must agree. Native payloads also accept
a `target` descriptor in place of a path. A manual `HostType` implementation
must provide `NAME` and may set `PATH`. These names do not grant Host access.

A module-relative Native type may have different owners in independent
engines. One installation must resolve each Rust payload type uniquely.
The builder indexes all Native registrations before resolving Value fields
or callback types. A record can contain a `NativeRoot<T>` even when another
module registers `T` later. Linked images admit only their own payloads.
For low-level operations requiring a static `ManagedType`, supply an exact
Native path or descriptor. `NativeData` still proves storage safety for
nested data independent of its declaration.

Register a provider record with `module.value_type::<T>()`. A nested record may
also be registered explicitly once, before or after its containing type.
Repeated explicit registration or conflicting Rust carriers and schemas fail.
For a script-owned record, give
the derive an exact `#[kagari(path = "game::players::Score")]` and opt in
with `authorize_value::<Score>()?`. Use `compile_module("game::players", text)`
for a loose document with that identity. Matching field names alone never
grant access. See [value interop](../../crates/kagari/examples/value_interop.rs)
and [Serde](../../crates/kagari/examples/serde_interop.rs).

### Value collections

By default `KagariValue` maps named fields to public `var` fields on an
ordinary struct. Add `#[kagari(value_struct)]` for a value struct with
public `val` fields. The attribute is invalid on enums. Both forms use
`value_type` or `authorize_value`. The category is exact even for zero
fields. A mismatch reports `RecordSchema`. A value struct retains snapshot
semantics through roots and reflection. Its referenced children may still
have mutable aliases. The Serde derive keeps its ordinary struct and enum
contract.

For direct `KagariValue` fields, owned calls and module callbacks, `Vec<T>`,
`Box<[T]>`, `VecDeque<T>` and sets convert to packed `[T]`. Maps convert
to `[(K, V)]`. Both tree and hash containers use their Rust iteration order.
Hash order is unspecified. This representation needs only Core. A `Vec<u8>`
preserves all byte values. An array can contain another collection, a
registered record or a structural value such as `Option<Score>`. Nested
declarations use the enclosing installation's bindings.

Conversion charges the container and each child against the node budget.
Depth and string byte limits apply recursively. Encoding roots reference
elements before publishing the array. Decoding snapshots the immediate
scalar values or references before visiting them. If a visitor replaces
a later element through another alias, the decoder still visits the
original element. This snapshot is shallow. For a map or
set, a duplicate under the destination's key or element rules fails at the
second occurrence. The error identifies its zero-based index and any
enclosing fields. A failed output conversion discards the partial Rust
collection and keeps script effects. See the
[collection example](../../crates/kagari/tests/fixtures/sdk/values/packed-collections.kgr).

A named `KagariValue` field can opt into the installed
[`std::collections::HashMap`](collection-access.md) using
`#[kagari(as = "std::collections::HashMap")]`. Enable `std-collections` and
select `StdModule::Collections` on the engine. For example, a Rust
`BTreeMap<i32, i64>` field then appears as a script `HashMap<i32, i64>`.
The [script](../../crates/kagari/tests/fixtures/sdk/values/map-adapter.kgr)
can use `get` and `insert` directly. Unannotated fields keep the array
representation. The adapter accepts a pair-array carrier and follows the
script map's equality and replacement rules when constructing the map.

The compiler retains the public synchronous `HashMap<K, V>::from_entries`
constructor and `to_entries(self)` exporter whenever the record's module
participates, even if no script names them. Installation checks the exact
provider, concrete type arguments and signatures in both directions,
including when loading stripped bytecode. A matching record alone cannot
provide a missing exporter. Encoding roots the pair array before calling
the constructor. Decoding roots the exported array before visiting it.
Each direction runs one ordinary script call per field, outside payload
loans and borrowed string views. Both the collection and its temporary
array consume a node and a level of nesting. A conversion error retains
the field path and the failing script location when available.

### Actor access

Use `root_string(text)` or `root_string_with_cancel(text, cancel)` for a
string lease and `root_native(payload)` for a registered native payload.
`snapshot(&root)` copies a `Root<T>` to `T`, a `StringRoot` to `String`, or a
numeric `ArrayRoot<T>` to `Vec<T>`. Both snapshot methods validate the actor
and apply output conversion limits. Use `snapshot_with_cancel` for interruptible
copies. The sealed `advanced::SnapshotRoot` and `advanced::BorrowRoot` traits
select the result from the lease. `borrow` also views strings as `&str`.
Borrowing takes constant time and excludes mutable actor operations.
`Root<Vec<T>>` supports snapshots only.

### Fixed numeric array loans

Use `ArrayRoot<T>` for a fixed Script `[T]` returned by a typed entry. Between
calls, `actor.borrow(&root)?` borrows the elements for reading and
`actor.borrow_mut(&root)?` borrows them exclusively. The actor validates
the root before access. A foreign or expired root fails with `StaleHandle`.
The slice borrows the actor, preventing execution and collection while the
slice is in use. Releasing a root queues cleanup for mutable actor access.

A synchronous `ModuleBuilder::func` can instead take the slice directly.
For example, given a renderer and an owned ROM image in the registration
closure, these callbacks consume a frame and fill an existing array.

```rust
m.func("present", move |rgb: &[i32]| sink.present_rgb(rgb))?;
m.func("read_rom", move |dst: &mut [u8]| {
    if dst.len() != rom.len() {
        return false;
    }
    dst.copy_from_slice(&rom);
    true
})?;
```

Both routes accept the sealed `ArrayElement` types `i8`, `u8`, `i16`, `u16`,
`i32`, `u32`, `i64`, `u64`, `f32` and `f64`. The exact element type must match.
No slice escapes the callback. Context callbacks, methods, async producers
and results cannot use this adapter. Script collections keep their private
storage. Use an [owned conversion](#value-collections) for a copy that
survives the call.

Two reads of the same array are valid. If either view writes, aliasing
fails with `HostBorrowConflict` before the callback runs. Completed writes
remain visible on failure. Check lengths before writing for all-or-none
updates. See [array access rules](host-interop.md#fixed-array-loans).

### Synchronous callbacks and typed calls

Typed entry calls, reentrant calls, `func`, `func_with_ctx` and Native or
Host `method` callbacks support zero through sixteen user arguments.
Injected contexts, cancellation tokens, receivers and completion endpoints
are separate. This bound applies to generated Rust adapters. Script functions
can have wider signatures. For wider entries supported by the dynamic API,
pass `call_dynamic` a `&[Value]` matching the declared length and types.
This does not change the supported shapes of tuple values or generic types.

Use a concrete error type when returning `Result` from a closure. For
example, `Ok::<_, NativeFault>(score)` selects a fallible callback that
returns `Score` to the script. An owned `Result<Score, String>` carries the
script's business result instead.

Synchronous `m.func` closures may borrow registered `HostType` arguments
as `&T` or `&mut T` in any position, including types from another module.
For example, `m.func("damage", |n: i32, p: &mut Player| { p.hp -= n; })?`
lends the player only during the call. Repeated shared loans are legal.
A writer conflicts with any other loan of that entry. Host arguments
restrict results to scalars, owned conversions and their checked failures.
Opaque `ManagedOutput` remains available to functions without Host arguments.
Async and pending callbacks cannot borrow Host payloads.

A context callback using a `NativeRef` can name the shared call lifetime
explicitly, as in the [module tests](../../crates/kagari/src/module/tests.rs).
Register a synchronous `method` in the same module as its receiver. An
owned Native or Host receiver can take `&T` or `&mut T` for one callback.
A Shared receiver permits only `&T`. The declaration, Rust payload and
access must match. For example, after
`m.host_type::<Player>()?`, a method can take a borrowed message and return
a registered score with `m.method("send", |p: &mut Player, text: &str| p.send(text))?`.
The receiver's declared name selects the local method namespace at registration;
installation still checks the exact identity. Native methods accept scalars,
borrowed text, owned strings, records and vectors, not numeric array loans or
additional Host borrows.
The [Host call contract](host-interop.md#function-registration) stages owned
arguments before taking the loan and releases it before encoding the result.
Use `host_func` with a `HostFn` for explicit handle arguments and reentry.

Use `T` for independent snapshots or `Root<T>` to preserve identity across
calls and collections. Pass a root argument as `(&root,)`. `actor.root(value)`
creates a lease and `actor.snapshot(&root)` takes a fresh snapshot. See
[error boundaries](#error-boundaries) for conversion failures. Configure
`with_conversion_limits` separately from `with_runtime_limits`. All
[actor constructors](#installed-programs-and-public-paths) inherit the conversion budget.
Use `Runtime::with_conversion_limits` to override it on one actor.

The `max_stack_bytes` field of `RuntimeLimits` bounds [committed execution storage](security.md#execution-control)
and defaults to 8 MiB. The `max_heap_bytes` field bounds the live managed
heap and defaults to `usize::MAX`. Actual frame and bank storage, retained
images and machine stack space determine which calls fit. The number of
calls that fit can differ across targets and optimization modes.

### Retained script callbacks

A synchronous `func_with_ctx` can receive a script function by value as
`CallbackRoot<A, R>`. For example, `CallbackRoot<(i32,), i32>` accepts
`fn(i32) -> i32`. Store it in actor data or another host-owned registry.
Clones share one root lease without requiring `A` or `R` to be cloneable.
The lease is `Send + Sync` and may outlive the actor, but calling it on
another actor, even a sibling, fails with `StaleHandle`.

Script can capture and store Host proxies without walking the graph. Before
first handing a `CallbackRoot` or `DynamicCallbackRoot` to Rust or C as a
synchronous provider argument or a dynamic Script return value, the runtime
checks the entire reachable capture graph. Any scoped Host proxy prevents
handoff, even if the provider would not retain the callback. A revoked durable
proxy may remain captured, but accessing it still fails. Cloning an existing
callback lease does not repeat the check.

`Runtime::call_callback(&hook, args)` and `call_callback_with_cancel` use
normal synchronous entry, including publication adoption, the one-shot
watchdog and conversion limits. The signature uses the same sealed carriers
as typed calls: scalars, unit, owned strings, collections, records, options,
results and supported typed roots with their exact storage obligations.
Detached producers (`async_func` and `pending_func`) cannot receive a
callback. A callback signature cannot carry Futures or task scopes.
For `fn(Buffer) -> ()`, register `Buffer` and receive a
`CallbackRoot<(HostRoot<Buffer>,), ()>`. Pass `(&buffer_root,)` when
invoking it. The [Host policy](host-interop.md#function-registration)
checks durable handles without lending the Rust payload at registration.

Inside a synchronous provider, use `NativeCtx::call_callback(&hook, args)`
after ending any actor-data or payload borrow. It returns `Result<R, NativeFault>`
and shares the active turn's publication, cancellation token, conversion limits
and execution storage. A publication made by the provider becomes visible only
on the next outer entry. An ordinary inner trap releases the nested frames and
can be handled by the provider. Observed cancellation, stack exhaustion,
allocation failure and terminal resource limits still fail the outer operation
even when the provider returns success. Neither case rolls back completed effects.

[Call selection](module-activation.md#live-installations-and-call-selection)
depends on the retained value. If a closure computes `10 + helper()` and
an update changes `10` to `20` and `helper()` from `1` to `2`, the old
closure returns `12` rather than `11`; registering the new closure gives
`22`. A retained named `helper` returns `2`. The host chooses whether to
keep or replace its registrations.

The [plugin host](../../crates/kagari/examples/plugin_host/main.rs) gives each
plugin an independent installation and actor. Its registry stores routing IDs,
not callback roots. A command from a shortcut runs in a later host tick and
checks both plugin generations. `KeepCallbacks` publishes to the same actor;
`Reregister` stages setup and checks route conflicts before swapping actors.
A failed setup leaves the old routes intact. Unloading removes routes before
calling optional `teardown`, so a teardown trap cannot keep them live.
These are host policies, not Runtime guarantees about application state.

### Registered module identity

The [resolved module declarations](../../crates/kagari/src/module.rs)
describe the script-visible provider independently of its Rust callbacks.
Source checking, editor export and the registration fingerprint use the
same resolved owners. Module and method registration order is immaterial.
Field, variant and parameter order within a declaration remains significant.
In the [module example](../../crates/kagari/src/module/tests.rs), two
receivers define `multiplier`. Their exact owners distinguish the calls
even after source removal and registration in reverse order.

With the `source` feature, `engine.registered_modules_fingerprint()` returns
a 32-byte digest of the custom modules registered with the builder, or
`None` if there are none. Compare digests within one SDK build. The
[fingerprint](../../crates/kagari/src/module/fingerprint.rs) covers declaration
identities, Value schemas, storage and field access, Shared projections,
call signatures, receiver loans, async results and required collection
operations. Changing the Rust type behind an identical Value schema, a
callback capture, a spawner or the contents of a snapshot leaves it unchanged.

Built-in providers, importer aliases, source documents and script-owned
record authorizations are separate build inputs. An editor export can supply
names and signatures for diagnostics. Neither that export nor a matching
digest grants authority to call Rust or approves a reload. Each installation
validates its own [bindings and imports](#authored-source-providers).

### Compile-only Host contracts

Use `Engine::host_contract()` with the `source` feature to borrow the resolved
custom module declarations. It returns `None` without registrations. Clone
the contract for a detached compiler or write its `to_bytes(cancel)` output
for [CLI builds](toolchain-tools.md#host-contract-inputs). A caller can
decode the same bytes with `kagari::module::HostContract::from_bytes`.

The [contract reader](../../crates/kagari/src/module/contract/decode.rs)
accepts one bounded record (up to 8 MiB) with a matching compiler identity.
It checks the digest, canonical encoding, declaration order, portable
definition references, schemas, callable policies and adapter requests.
The digest detects mismatched data. It does not authenticate the publisher.
Avoid using a declaration tree or an executable as a contract file.

Call `SourceSession::bind_host_contract(alias, contract, cancel)` before
compiling. A single package can be renamed. For multiple packages choose
one by its top-level name. The others remain available to the provider
graph without adding aliases to the script. Distinct imported contracts
must have disjoint package owners. Only the selected root gets the alias.
Package dependencies retain their own import scopes. The session checks
the declarations with its selected Core and Std providers and compares
them with the supplied callable evidence before accepting a binding.
A failed binding preserves the previous selection.

In the [batch example](../../crates/kagari/tests/sdk_values/automation.rs),
the map conversion needs Std Collections even though no script explicitly
invokes the adapter. The [purchase example](../../crates/kagari/tests/sdk_values/game.rs)
checks a script without Rust services and executes the stripped package
with the actual bindings. Changing a method parameter from `i32` to `i64`
requires rechecking the caller and a compatible installation. A rejected
reload preserves the old program.

For editor integration, `Engine::export_declarations` prefixes each generated
custom module with a [declaration digest](packages.md#editor-declaration-exports).
To check another export tree against contracts loaded independently, bind them
to a source session and pass `session.host_declarations(cancel)?` to
`EditorWorkspace::set_host_declarations`. A mismatched selection remains active
after the error. Refresh the declarations or replace the supplied evidence
to reconcile them. An empty map clears the independent checks.

### Rust snapshot ownership

With the `derive` feature, `#[derive(SharedType)]` checks a nongeneric
named record and generates a `shared_<field>()` selector with the field's
Rust visibility. `#[kagari(skip)]` hides the selector while retaining the
storage check. All fields must recursively be snapshot data. Locks, atomic
mutation, actor roots, borrowed data and custom destructors are excluded.
A compatible record may also derive `KagariValue` independently.

Create a `Shared<T>` with `Shared::new(value)` or `Shared::from_arc(owner)`.
Read through `as_ref()` and retain a field with
`handle.project(Skill::shared_price())`. The child keeps the original
allocation alive even after all parent handles are dropped. It can be
sent to a different worker. Its strong reference can therefore retain a
whole table beyond the lifetime of any particular actor.

Register `module.shared_type::<Skill>()` to install the snapshot as a closed
Native type. The provider chooses the script module. Its short name defaults
to `Skill` and an explicit path must match. A Value and a Shared declaration
with the same short name need distinct owners, for example `data::Skill`
and `game::Skill`. The [reload scenario](../../crates/kagari/tests/sdk_values/shared.rs)
uses both from one Rust record.

Each selected field becomes a public readonly field and a shared Native
getter in the script module. For example, `skill.damage` calls
`skill.get_damage()`. Keep that method name free when registering other
methods. Use `#[kagari(skip)]` to omit a field from both forms. A nested
record needs its own Shared registration. A projected record retains
the original owner. Field access evaluates its receiver once and keeps
the field expression's location for failures. The linked operation calls
the installed getter without embedding a Rust field offset. Reading a
string materializes only that member, checking the actor's conversion
limit before copying bytes.

Use `module.method("damage_at", |s: &Skill, level: i32| ...)`
for a read. The adapter checks the payload tag and retains a snapshot
before decoding other arguments. It cannot lend `&mut Skill`. Actor calls,
callbacks and record fields carry `Shared<Skill>` by value. Encoding creates
an actor-local Native slot. Decoding clones the handle after checking
the installed type. Neither operation copies the table. GC releases each
slot's share and an outstanding Rust handle remains valid independently.
The host budgets the backing table separately from the actor's handles.
See the [projection safety contract](host-interop.md#snapshot-projection-safety)
and [reload rules](#hot-reload-api).

[SharedList, SharedMap and SharedSet](../../crates/kagari-runtime/src/native/shared/collections.rs)
are readonly Rust views constructed with `From` on a shared collection.
List sources include vectors, boxed slices, fixed arrays and double-ended
queues. Maps and sets accept standard tree or default hash storage with
built-in ordered keys. List and map `get` return a projected handle or
`None`. See the [nested selection example](../../crates/kagari-runtime/src/native/shared/tests.rs).

A [script](../../crates/kagari/tests/fixtures/sdk/values/shared-collections.kgr)
can read `table.skills.get(group)` and use the returned list directly.
Every view offers `len() -> u64` and `is_empty() -> bool`. Maps have
`contains_key`, sets have `contains` and lists support `get(index: u64)`
and `list[index]`. Missing lookups return `None`. Only strict indexing
traps on bounds failure. Scalar elements copy, strings obey conversion
limits and projected records retain the original allocation.

Let the compiler infer the view type. Each module generates names such as
`SharedMap0` and `SharedList1` from its projected fields. Identical Rust
views in different modules have distinct script identities and storage
tags. A collision with an explicit declaration fails installation.
Script views stay local to their actor and cannot serve as detached record
fields. Pass a registered `Shared<T>` to a worker to share the underlying
data across actors.

#### Custom snapshot collections

Use the [source traits](../../crates/kagari-runtime/src/native/shared/collections/sources.rs)
and their field wrappers from `kagari::advanced` for an immutable Rust
container with its own storage layout. The container must implement
`Snapshot`. Each source implementation is unsafe and must uphold the
[projection contract](host-interop.md#snapshot-projection-safety).

| Rust field | Source contract | Script operations |
| --- | --- | --- |
| `ListView<C>` | `SharedListSource` with `Item: Snapshot`, `len`, `get(usize)` and optional `as_slice` | List lookup and strict indexing |
| `MapView<C>` | `SharedMapSource` with `Key: SharedKey`, `Value: Snapshot`, `len` and `get(&Key)` | Map lookup and membership |
| `SetView<C>` | `SharedSetSource` with `Item: SharedKey`, `len` and `contains(&Item)` | Set membership |

Construct each wrapper with its source, for example `MapView(my_map)`.
Fields may nest, including [`Vec<MapView<MyMap>>`](../../crates/kagari/tests/sdk_values/custom_views.rs).
All three views support `len` and `is_empty`. Map membership defaults to
testing the lookup result. Keys remain sealed to the built-in key types.
Values and list elements must have a supported snapshot projection.
Register any returned record with `shared_type` as usual.

The wrapper chooses collection access even if `C` also derives `SharedType`.
The same module can expose a `Vec<i32>` and a custom list of `i32` through
one list declaration. Storage layout and the optional slice stay private
to Rust. Script code cannot request an underlying Rust reference.

## Source packages

With `source`, `SourceSession::core` selects Core and Alloc. With `stdlib`,
`SourceSession::standard` selects Std documents and the standard package profile
as well. `compile_source` checks a loose document. `compile_package` consumes an
acquired `ProgramInputs` package selection, physical source bytes and aliases.
Each result pins the checked capture and its environment. Runtime linking remains
independent of source acquisition.

## Native operation adapters

`HostPackage::bind_native(&id, operation)` binds an authorized, closed
Native declaration. Use a Rust function with zero through sixteen sealed scalar
arguments and a scalar, `Option<scalar>` or `Result<scalar, NativeFault>`
return. For exact typed arguments and results, pass `typed::<N>()` for a
`NativeFn`. Its `NativeCtx` protects managed arguments and results. A
`NativeRef` is call-local, not an owning handle or a Rust reference into the
heap. `NativeCtx::alloc_bytes` copies a byte slice into a fresh rooted `[u8]`
under the array length and heap limits. End any `NativeCtx::bytes` loan first.
Structural conversions such as `encode_value(Vec<u8>)` remain subject to the
actor's conversion limits. See the [typed example](../../crates/kagari/examples/typed_native.rs).

A closed signature can mention `Option<String>` or `Vec<i32>` without giving
Rust a layout for the Script value or converting a collection to a Rust `Vec`.
Neither an exact call nor a set of exact bindings can authorize an open
function, enclosing impl or storage declaration. Put generic algorithms in
Script and use [closed helpers](../native-registration.md#closed-declarations-and-typed-calls)
for operations with supported carriers. The [language-owned contracts](standard-declarations.md#language-owned-contracts)
are not registration hooks.

## Explicit source requests

Choose a [SourceSession](../../crates/kagari/src/engine/source.rs) with Core,
selected Std groups via `with_std_modules`, or the installed providers of an
Engine. Use [analyze_standalone and compile_standalone](../../crates/kagari/src/engine/source/standalone.rs)
for one file or one bounded module tree. Both return the actual source paths.
For a freshness decision use `Driver::capture_standalone`, inspect `inputs()`
and `fingerprint(cancel)`, then call `compile(cancel)` on that same capture.
This fixes the documents and prepared providers across a disk edit. Changes
to the session limits require a fresh capture. Include the requested delivery,
toolchain and build options separately when keying a compiled product.
Acquisition precedes replacement of the session's documents. A capture
that succeeds can still produce diagnostics. Previous snapshots keep their
own inputs. Package requests continue to use the complete `ProgramInputs`.

Resolve the requested profile and optional overflow override through
`ArtifactOptions::for_profile`. A live update uses the current program's
policy. To inspect MIR and build a product together, call `checked.lower`
once. The [lowered result](../../crates/kagari/src/engine/source/driver.rs)
lends its verified bodies to `render_mir` and consumes them in `into_program`
or `into_artifact`. The checked compilation and cancellation token remain
the same throughout.

For progress, borrow a [CompileObserver](../../crates/kagari/src/engine/source/observer.rs)
through `Driver::new(Some(observer))`. Use that driver for analysis, checking
and lowering. The driver reports parsing and HIR preparation once after the
session borrow ends when those operations actually run. A reusable snapshot
can omit both. Checking, MIR optimization and bytecode emission have distinct
stage boundaries. Notify `CompileStage::Linking` before caller-owned linking.
The observer can cancel through the request token. Independent drivers may
call a shared observer concurrently. Checked modules and artifacts retain no
observer or workspace progress state.

`Driver::with_jobs` bounds concurrent compiler workers in one selected
program, including the caller. The default SDK driver runs serially.
Checking shares the frozen view and prepared signatures. Independent
MIR optimizations use the same limit after concrete instances settle.
The caller retains the session. Diagnostics and artifact records follow
logical order regardless of worker completion. Offline Cranelift builds
take their own [job limit](aot.md).

For an artifact and optional local compiler records, use
[Driver::build_package](../../crates/kagari/src/engine/source/driver/incremental.rs).
Pass the captured program directly for a single build. For multiple
roots create one `PackageBatch` from the acquired programs. Call
`batch.select(inputs)` once for each selection and pass that request
in place of the program or drop it on an exact delivery hit. This
shares checked source suppliers across those roots when their physical
inputs and semantic dependencies still match. It confers no executable
authority. Keep one session for the batch.

Pass `None` to bypass persistent queries. Otherwise supply `QueryInputs`
with the compiler build, target and effective codegen settings hashed
into `toolchain` and up to two prior generations for this root, newest
first. The `previous` field accepts `Cow<'_, [Vec<u8>]>`. Pass
`frames.into()` to transfer a vector and release it after admission or
`frames.as_slice().into()` to retain it in the caller.
Use only records from a trusted local compiler store. The returned
generation belongs to this successful product. Publish it alongside the
delivery and retain its bytes for the next request. `Generation::bodies` counts
actual checks, rebindings and retained tables for acquired packages.
It excludes installed providers and in-memory memo hits. `Generation::mir`
counts successfully rebound and retained unoptimized instances. A generic
function can yield several concrete records. The SDK also binds the
provider environment and limits, and rechecks recorded query dependencies.
A rejected record falls back to ordinary compilation. These records are
unsuitable for importing libraries or updating a live installation.

### Independent libraries

Use [StandaloneCapture](../../crates/kagari/src/engine/source/standalone.rs)
with a named producer and call `compile_library(overflow, cancel)`. Transfer
the two buffers returned by `LibraryUnit::into_parts`. The consumer supplies
its own providers and calls `LibraryUnit::from_bytes` on the pair. Add each
unit to [LibraryInputs](../../crates/kagari/src/engine/source/units.rs)
with `insert(Some(alias), unit)` for a direct import or `insert(None, unit)`
for a transitive supplier. Call `with_libraries(inputs, overflow, cancel)`
on the consumer capture before fingerprinting and compilation. The effective
overflow policy must also match at lowering.

Pair decoding checks framing and identity. Compilation independently checks
the [records](artifacts.md#compiler-inputs) with the supplied providers.
Imported documents have generated locations and are read-only. The caller
owns acquisition and may relocate the pair without changing the supplier.
The `interface()` digest describes checked declarations and template
dependencies after verification. Use the complete capture fingerprint
and output settings for product reuse.

## Direct source preparation

The `source` feature enables `Engine::builder().with_overflow_checks(bool)`.
Source compilation, package builds and exports check integer overflow
by default. Pass `false` for [wrapping arithmetic](value-semantics.md#explicit-integer-arithmetic).
Direct exports can use `ArtifactOptions::release()` or override either
profile with `.with_overflow_checks(bool)`. The optimization level and
the host's Cargo profile are independent. Loading always honors the
artifact. `Program::overflow_checks()` reports the installed policy.

`engine::source::prepare(&checked, &lowering)` returns a verified executable
without encoding an artifact. `engine::source::export(&checked, options)` produces
a portable artifact. The source facade shares checked lowering and verification
between the two routes. Code generation consumes a verified product, with no
source session or actor required.

## Authored source providers

Extend a source session with `with_providers(snapshot, evidence, cancel)` using
the selected authored documents and their callback-free executable contracts.
A separate Runtime provider package is authorized through `HostPackage`.
The SDK checks exact provider owners, source capture, package scope and evidence
before admitting a program. The engine verifies exact imports and storage against
its own sealed bindings before returning a linked program. Names and imported
signatures alone confer no Host or Native registration authority.

## Declaration export

`declaration_export::ModuleDecl` describes an authored module document and keeps
its canonical module identity. Declaration export and semantic queries inspect
source before executable preparation. They do not install Native callbacks or
transfer compiler facts to an engine.

## Source snapshots

A session owns source and overlay revisions and query settings. `set_source`,
`load_source`, `bind_module` and `close_overlay` update that session. A captured
snapshot remains valid independently of later changes. Explicit snapshot checking
keeps package selections and physical module identities. Editor overlays take
precedence over supplied base text. `prepare_session_snapshot` applies the
session's convenience default profile to loose recipient packages.

## Installed programs and public paths

SDK compilation and artifact loading use the Runtime engine's `link` operation
to check a verified executable against the installed providers. They return an
SDK `Program`. Its clones share publication authority, the current revision
and any source replay state. Cloning creates no actor. For invocation alone,
give the caller a checked handle and access to its own `Runtime`.

Each constructor creates an independent heap, static cells and task scheduler.
Use one actor for one game or several actors for independent rooms.
Constructors accepting [actor data](#actor-data) also give each
instance its own Rust value.

| Constructor | Code selection | Execution limits |
| --- | --- | --- |
| `actor()` | Follow compatible publications | Engine defaults |
| `actor_with_limits(limits)` | Follow compatible publications | Supplied limits |
| `actor_with_data(data)` | Follow compatible publications | Engine defaults |
| `actor_with_limits_and_data(limits, data)` | Follow compatible publications | Supplied limits |
| `fixed_actor()` | Pin the image committed at construction | Engine defaults |
| `fixed_actor_with_limits(limits)` | Pin the image committed at construction | Supplied limits |
| `fixed_actor_with_data(data)` | Pin the image committed at construction | Engine defaults |
| `fixed_actor_with_limits_and_data(limits, data)` | Pin the image committed at construction | Supplied limits |

A fixed actor starts with fresh state. It neither copies an existing game nor
provides a separate publication history. Each bind and each actor construction
observes one committed revision independently. Bind before creating a fixed
actor if the target must exist in its image. That actor rejects a slot added
only in a later revision.

`bind::<Args, Return>(path)` selects a checked exported function and
verifies its carriers before calls. The same typed handle can be used in sibling
actors created from the linked program. A foreign program, wrong carrier or
foreign actor-local root rejects at its corresponding binding or invocation
boundary.

For optional hooks, `Program::try_bind`, `try_bind_async`, `try_bind_scoped`
and `try_function` perform the same single-publication lookup as their required
counterparts. Only `NotFound` (`BindError::Missing`) returns `Ok(None)`.
A malformed path, wrong target kind or inconsistent graph returns
`BindError::Path` with the original lookup error. Signature and Host failures
remain errors. For example, a missing `teardown` can be skipped, but a public
module named `teardown` cannot stand in for the hook.

`function_metadata` and `public_type` expose the declared public surface.
`bind_struct::<A>(function)` resolves the verified signature and public
struct or value-struct layout in one publication. A public closed alias
exposes only its exact application. Use `bind_struct_as` to assert the
expected type path and arguments. `call_struct` and `call_struct_with_cancel`
select the current target before converting SDK arguments, then return an
actor-local `StructRoot`. No untyped root is a generic typed argument.
`bind_struct_field::<T>(ty, field)` and `bind_struct_field_with_types` bind
generation-specific fields. `Error::Struct` and `Error::StructField` preserve
binding errors. Direct Runtime consumers can also bind interface and Native members.
Reflection and record APIs only inspect or convert values supported by the checked
contract. Readonly capabilities do not gain write access. The APIs do not expose
raw pointers or add arbitrary types/member metadata to the installation.

### Public object types and binding errors

A binding resolves a declared public path and checks its exact type, member and
carrier contract. A different same-spelled identity or incompatible result
produces a binding error before execution. Reflection stays within the retained
public metadata and access of the selected actor object.

For example, an exported [range](syntax.md#range-expressions) of closed type
`core::ops::Range<u8>` retains that exact application, not `RangeInclusive<u8>`
or a same-shaped user struct. Its opaque root permits public field reads,
not writes or transfer to another actor. Even the empty `RangeFull` fails
[writable record binding](#value-collections) with `RecordSchema`.

## Compile and load flow

1. Build an engine once. Use `compile`, `compile_file` or `compile_package` with
   `source`. Pass the package directory or its `Kagari.toml` to select one
   root by the workspace defaults. Use explicit project inputs for member
   selection or wider trees.
2. To distribute a program, choose a [package or application](#artifact-api).
   Loading returns a linked `Program` without invoking its entry. An optional
   source attachment allows inspection only. For individual compilation steps,
   open `engine.source_session(None)` with the same frozen provider profile.
3. Create an actor. Bind typed functions or use `run_entry` and `start_entry`
   for the checked main entry. Use `bind_async` and `submit` for async work.
4. For cooperative cancellation, append `_with_cancel` and pass a final
   `&CancellationToken` to a builder, compilation, loading, reload, synchronous
   call, conversion or submission operation. Default calls have independent
   cancellation state. The first clone, subscription, cancellation or identity
   comparison initializes the shared state for that token. Polling alone
   requires no allocation. Submission cancellation ends at admission.

### Package inputs

With `source`, the four Engine methods `compile_package`, `export_package`,
`export_app` and `compile_tests` and their `_with_cancel` variants accept
`Into<PackageInput<'a>>`. Pass `&str`, `&Path`, `&PathBuf` or an owned `PathBuf`
for disk defaults. Use `PackageInput::disk(path).with_options(&options)` for a
host catalog, selection and acquisition limits. Disk programs retain these
options across cache hits, polls, full reloads and staging.

`kagari::advanced::package` exposes `PackageError`, `HostSourcePackage`,
`PackageFamily`, `VirtualSources`, `ProjectInputs`, `ProjectOptions` and
`ProgramInputs`. For a virtual project assign a stable source ID and call
`ProjectInputs::load`. Pass `PackageInput::captured(&project.programs()[member])`
to use that complete root. Captures skip disk caches and reject acquisition
options and disk reloads. Ordinary compilation and exports reject test roots.

`EngineBuilder::with_provider_import(family, "api", "kui_native")` binds
the installed provider as `api` for exactly that package family when selected.
An invalid or repeated alias or an unknown provider fails installation.
Conflicts with selected package dependencies fail source preparation.
See [package scopes](packages.md#authored-native-provider-captures).

Use `engine.export_package_declarations(&project, member, output, cancel)`
to publish [editor inputs](packages.md#editor-declaration-exports) from one
selected normal root. The dedicated output directory and its sibling profile
form one digest-checked generation. Give the writer exclusive access. Readers
reject incomplete or mixed generations and can retry after publication.

### Script test suites

`Engine::compile_tests(input)` and `compile_tests_with_cancel(input, token)`
force test selection on disk and require a test root for captures. Only the root
includes [test declarations](syntax.md#test-selection). Check the entire
variant, then compile, verify, link and bind all entries before returning
`engine::source::testing::TestSuite`. A missing provider can fail preparation.
The token passed to `compile_tests_with_cancel` controls preparation only.

`TestSuite` privately owns one immutable linked program and all typed test
bindings. It exposes no raw slots, program or generated adapter paths. Cases
cannot accept a caller's actor or rebind to another image. Repeated runs
reuse the installation, not the actor. Changing providers requires a new
suite. There is no disk cache, artifact export, publication or reload path.

`suite.cases()` yields borrowed `TestCase` values ordered by module path
segments and function name. `name()` includes the package name.
`source_name()` and `byte_range()` identify the function name in the physical
source, using a half-open UTF-8 byte range. The source tooling entry
`engine::source::testing::check` also accepts acquired Test inputs for
listing without linking. Its result can prepare the same checked variant.

`engine::source::testing::analyze_for_tools` uses an existing source
session's provider declarations and analysis limits in a fresh query
context. `TestAnalysis::check` validates the closure and marked signatures.
Its snapshot and root are available for optional rules even when strict
checking fails. No runtime installation is required.

`case.run()` and `case.run_with_cancel(token)` use a fresh actor per run.
The latter token controls only that invocation. The ordinary typed unit call
through the [generated adapter](../architecture/script-testing.md#one-inventory-two-consumers)
retains the marked declaration's source origin and counts toward the engine's
limits. Unit return passes. Preserve the original error on failure. Neither
preparation nor invocation calls an ordinary `main`.

Discarding the actor even on a trap does not reset shared Rust state or roll
back external writes. The host owns fixture setup, synchronization and teardown
for each invocation, including cleanup on error or cancellation. A setup
failure is not a passing case.

### Package compilation cache

SDK compilation defaults to no disk cache. On `Engine::builder()`, choose
`with_compile_cache()` for disk packages in the project's `target/kagari/`
or `with_compile_cache_dir(path)` for disk packages and `compile_file` in
that exact store root. Relative cache paths use the working directory at
engine construction. The last setting wins. Use a directory private to
trusted local writers. A configured debug server bypasses the cache.
In-memory compilation, captured packages, explicit exports and artifact
loads do not consult this store.

Loose files never create a workspace cache. With an explicit directory,
each logical absolute filename has its own delivery. `compile_file` and
`compile_file_with_cancel` read the file once per request. Exact reuse
requires matching text, providers, compiler and analysis settings, overflow
and artifact policy. `reload_source` can recover the installed baseline
from that capture even after the file and cache are removed. It does not
write edits to the store. `reload_changed` remains disk-package-only.

Every disk package compile captures current source and resolves dependencies.
After a package edit the compiler can reuse checked bodies from the last
two generations. These private records can contain source text.

For both inputs, exact reuse verifies the complete delivery and links the
current Host callbacks. Missing or corrupt entries permit a rebuild. Invalid
ownership and unsafe paths are errors. The program retains its startup
inputs for first-edit recovery, even if files change or the cache disappears
before the edit. This source capability belongs only to the compilation request.

The same host loop works for all three cache settings. A directory
selects its own `Kagari.toml` without searching ancestors.

```rust
use kagari::{Engine, Result};

fn example() -> Result<()> {
    let engine = Engine::builder().with_compile_cache().build()?;
    let program = engine.compile_package("scripts")?;
    let _actor = program.actor();
    // Call from the host event loop when files may have changed.
    if program.reload_changed()? {
        println!("Published the updated scripts");
    }
    Ok(())
}
```

Use `compile_package_with_cancel(path, cancel)` and
`reload_changed_with_cancel(cancel)` for cancellation. See
[source updates](#source-updates) for the effect of in-memory edits.

### Entry results

`Runtime::run_entry` and a completed `EntryOutcome::result` both yield an
`EntryValue` on successful execution, even when `main` returns `Err(e)`.
`EntryValue::ty()` identifies the verified return type. On the originating actor,
`Runtime::entry_failure(&value)` returns `Result<Option<EntryFailure>, ExecutionError>`.
It inspects only the outer canonical Core `Result::Err`, without running script
or formatting the payload. `Ok(Err(e))`, `None` and lookalike enums yield
`Ok(None)`.

For an exportable `Err(e)`, the host receives `Ok(Some(failure))`.
`failure.payload` is an `EntryValue` of the returned error type `E`, not a
preview or trace. A heap-backed payload has its own actor-local root and
survives dropping the enclosing result.
Use `scalar::<T>()` for an exact scalar match or `string_root()` for a `String`;
other references can remain opaque. Presentation is a host decision.

`Runtime::entry_dynamic(&value, &cancel)` returns `Some((Value, is_script_err))`
for supported dynamic carriers, unwrapping only the outer Core `Result`.
Plain values and `Ok` set the flag to false. Unsupported payloads return `None`;
execution or conversion failures remain errors. Exported struct layouts are
those of the entry's selected revision, not a later publication.

Each inspection that exposes a direct Host payload checks its current
[transfer authority](host-interop.md#external-host-access-and-scope).
`entry_failure` skips `Ok` without inspecting its payload. Both `entry_dynamic`
and `entry_dynamic_rooted` check either selected variant. For example, after
revocation `entry_failure` can still extract the inner opaque `Result` from
`Err(Err(player))`, but extracting `player` from that result fails.

### Durable external Host entry

After `m.host_type::<Player>()?`, `actor.register_host(player)?` moves the
payload into the actor and returns a `RegisteredHost<Player>`. Use
`actor.read_host(&reg, |p| p.hp)?` or `actor.edit_host(&reg, |p| p.hp += 1)?`
for one Rust loan. All operations take mutable actor access. Dropping a
registration token is not removal; `actor.remove_host(&reg)?` revokes it.

`actor.root_host(&reg)?` returns a `HostRoot<Player>`. Bind that carrier
and pass `(&root,)` for synchronous calls, cold Futures, `call_async` or
`submit`. A returned proxy is not a registration. Read submitted SDK Host
results via `actor.read_outcome(&outcome)?`, not detached `outcome.result()`.
Like `read_dynamic_task` for dynamic Host results, each read repeats the
[transfer checks](host-interop.md#external-host-access-and-scope), even after
a successful read. In contrast, the low-level `HostRoot<D, Declared>` is
checked at publication. Its detached `Outcome::result()` only clones the
published lease; revocation prevents subsequent use, not cloning.

### Scoped external Host entry

Use `bind_scoped::<T, A, R>(path)` for a leading Host parameter of Rust type
`T`. The argument tuple `A` excludes that receiver. Binding checks the installed
schema from the signature. Pass the handle by reference to `Runtime::scope_host`
with the Rust payload and remaining arguments. The borrowed value is available within
the synchronous activation and obeys the same readonly, owner and dynamic loan
checks as durable external Host capabilities. The scope ends when the call
returns, traps, is cancelled or unwinds. See [Host interop](host-interop.md#external-host-access-and-scope).

## Typed Native registration

`HostPackage::install` configures authorized provider records in one transaction.
Use `bind_native`, `bind_native_loan`, `bind_host_native`, and `bind_native_storage`
for their respective checked records. Field and record bindings have separate
schema validation. A Rust adapter uses typed scalar/reference carriers or an
explicit borrowed receiver, with fresh scoped checking of ownership and access
at invocation. Installation and invocation errors cannot create a partially
admitted provider or silently select an unverified alternative.

## Execution cancellation and collection policy

Embedders that need cooperative interruption of active scripts enable the SDK's
`cancellation` Cargo feature. It is off by default, additive across dependencies,
and not a per-actor switch or wall-time deadline. Admission, queued/waiting
retirement, and terminal publication can still reject cancelled work in either
mode. `NativeCtx::check_cancel` preserves an observed nested failure before
applying the optional execution check. Explicit use of the `cancel()` token is
independent.

Opaque roots protect values across managed allocation/backing growth. Releasing a
root does not itself collect. Do not rely on Native finalizers for prompt cleanup
during a non-allocating workload. See [execution](execution.md) for both policies.

## Retained objects and prepared calls

A managed result carries an opaque [root lease](runtime.md#external-roots),
not a borrowed heap pointer. Keep it across calls and collections. A lease
preserves identity, not a snapshot of mutable fields. A rooted Host proxy
cannot prevent revocation or extend a `scope_host` loan.

Bind public functions, fields and methods once on the linked program. Reuse
those descriptors with compatible actors of that installation. A cache key
must distinguish the installation, declaration, applied types, access and
Rust carriers. A name or Rust `TypeId` alone is insufficient. Binding does
not compile code, pin a named body or remove receiver, ownership, generation
and loan checks at use. A retained binding keeps its declaration; ordinary
calls select its [current implementation](module-activation.md#live-installations-and-call-selection).

In [host_objects](../../crates/kagari/examples/host_objects.rs),
`bind_struct_field::<i32>` checks `Player.hp`. Writing 90 through an alias
and calling `damage(10)` on the original receiver returns 80. The method's
argument tuple excludes the receiver. `bind_interface_method` checks an
applied view; `call_interface_method` uses that view's checked table, not a
new trait search. A descriptor gives no right to apply an offset to a
foreign object. For comparison, [scoped_host](../../crates/kagari/examples/scoped_host.rs)
uses a `NativeRoot<Player>`: the Script call changes 60 to 70 and a checked
`edit_native` makes 71 visible through the same root.

## Error and diagnostic model

### Error boundaries

Use the [SDK error variants](../../crates/kagari/src/failure.rs) to identify
the failing operation. For instance, a script calling an unknown method
gets a source diagnostic. A verified import whose installed Native
receiver loan differs fails at link time. A live receiver already held under a conflicting
loan produces `RuntimeErrorKind::HostBorrowConflict` during execution.

| Boundary | How to handle failure |
| --- | --- |
| Engine setup, compilation, installation, linking or binding | Inspect `kagari::Error`. A rejected update leaves the published installation unchanged. |
| Actor call or drive | Inspect `ExecutionError::kind()` and the available location. Preserve cancellation through the initiating API. |
| Typed conversion | When present, `conversion_stage()` identifies `Input { index }` with a zero-based argument index or `Output` for a return or producer reply. The underlying cause still determines the error kind. |
| Pending service failure | Publish transport errors with `Completion::fail(HostError)`. The caller sees `HostCallFailure` at the script await. |
| Business rejection | Return a script `Result::Err`. The call succeeds with that value and script can use `match` or `?`. |

Input conversion failure prevents entry into the requested function.
Earlier effects, including those of a [collection adapter](#value-collections), survive.
An output failure after a Host method changed a player leaves the change
in place. The receiver loan has ended and a subsequent call can borrow
the player again.

### Source reports

SDK source preparation reports [compiler codes, slugs and source revisions](error-reporting.md#source-tool-diagnostics).
With the `source` feature, call `diagnostics()` on an `Error`, `EmbeddingError`
or `SourceUpdateError` to borrow a failed candidate's report. Read the ordered
records with `report.records()` or print the [plain text report](error-reporting.md#source-tool-diagnostics)
with `eprintln!("{report}")`. Use `report.is_truncated()` to detect
[collection limits](error-reporting.md#diagnostic-recovery-and-collection).
For a record's `FileSpan`, `report.source(span)`
returns the captured source and `report.excerpt(span)` borrows the selected
text. Both return `None` for unavailable files, other revisions, reversed or
out-of-bounds ranges and offsets inside a UTF-8 character.

For example, if a reload changes a function returning `i32` to return `false`,
the running program keeps its last published body. The report still shows
the rejected source after a corrected reload and after the session is dropped.
Cloning the report shares its records and referenced source text. The last
reader releases the report's references. Package discovery reports parser
findings when syntax alone prevents capture. Acquisition and configuration
errors, cancellation, link failures and runtime errors keep their own error
kinds and return `None` from `diagnostics()`.

Enable the optional `diagnostic-help` feature to call
`kagari::error::explain("E0204")` or
`kagari::error::explain("argument-type-mismatch")`. The result borrows
static Markdown and is `None` for unknown queries, lint names and runtime
codes. This feature can be selected independently of `source`.

### Execution traces

`ExecutionError` has a `RuntimeErrorKind`, the available origin, and optional
bounded async provenance. Debug or attached source text can augment locations
without changing executable results or authority.

Constructing or propagating a script `Err` does not capture diagnostics. A Native
callback can explicitly call `NativeCtx::capture_backtrace() -> Result<ErrorTrace, NativeFault>`.
The caller owns a snapshot of the current synchronous script stack, independent
of any payload. Capture can fail on allocation; a call without script frames
returns an empty snapshot. This is not a script API.

Capture keeps at most 128 physical script frames. `ErrorTrace::frames()` resolves
them on first inspection from versioned symbols and word PCs, innermost first.
Source locations are optional.
`omitted_frames()` counts additional outer frames, distinct from a frame's
`tail_calls_elided()` flag. The snapshot retains neither script heap roots nor
the executable image.

## Hot reload API

### Incremental update target

`Program::patch_predecessor()` returns the
[portable predecessor](artifacts.md#patch-predecessors) of a patchable
installation. `EngineBuilder::require_patch_support()` rejects
an execution-only installation before returning a live handle.
`Program::prepare_patch(bytes, owners, cancel)` takes an independent
[patch](bytecode/patches.md) and a host-supplied set of writable script
modules. This authority does not extend to fixed providers or authorize
new relationships on installed types. A complete artifact is an initial
load input.

A host built without `source` can consume
[CLI watch output](toolchain-tools.md#watching-a-package). Load the
root and its companions once, then submit each patch in sequence.
The host supplies the writable set from its own policy. Only advance
the consumer's sequence after publication succeeds.

```rust
use kagari::{ArtifactInput, Engine, Program, Result};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use std::collections::HashSet;

fn load(engine: &Engine, root: &[u8], deps: &[&[u8]]) -> Result<Program> {
    let input = ArtifactInput::bytes(root).with_dependencies(deps);
    engine.load(input)
}

fn update(
    program: &Program,
    bytes: &[u8],
    owners: &HashSet<ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<()> {
    let draft = program.prepare_patch(bytes, owners, cancel)?;
    program.publish_with_cancel(draft, cancel)
}
```

Capture the current revision before acquiring input. Resolve a patch
against that revision and private additions. An omitted application
retains its previous implementation. A source edit instead applies to all
installed applications of each changed declaration, even after its last
source caller disappeared. Close new dependencies in the compiler. For
example, replacing only `work` in a patch leaves `helper<i32>` unchanged.
Editing both declarations in source replaces that specialization too.
An old queued `work` still selects the adopted `helper<i32>` when calling it.

Publish the checked result and its source replay action together. Successful
source edits advance replay. Independent binary commits clear it even when
diagnostic source is attached. Preserve `MissingCompilationContext` for
subsequent source edits and `UpdateConflict` for foreign or stale drafts.
Two clones cannot both commit from the same revision. Failure or cancellation
before commit preserves the last successful inputs, names, code and cells.
Make the final cancellation check under the publication lock.
Cancellation after [commit](module-activation.md#publication-boundary)
cannot roll back the change.

Use `publish` or `publish_with_cancel` to commit the prepared patch.
The installation fixes its integer policy. Each actor keeps its own
statics and capabilities. An older invocation or pending Future retains
its body and environment. Ordinary inner calls use the adopted code.

An engine fixes its Rust-provided types, fields, methods, payload layouts
and access contracts at installation. A script update requiring a missing
field or method fails before publication. Changing that Rust contract
requires a new installation.

For example, a reload can change `cfg.damage * 2` to `cfg.damage * 3`.
Independently the host can replace the table used for new lookups. An
existing `Shared<Skill>` still reads the original damage even when passed
to the new formula. New lookups use the replacement table. Neither change
migrates existing objects.

## Source updates

Use the same `Program` for [package polling](#package-compilation-cache)
and execution. An ordinary actor adopts committed code at its next outer
[execution boundary](module-activation.md#publication-boundary). Existing
statics and bound handles survive compatible changes. A live actor can
still adopt the last commit after the host drops all `Program` handles.
A fixed actor continues to run its original code.

```rust
use kagari::{Engine, Result};

fn example() -> Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile("pub fn score() -> i32 { 1 }")?;
    let score = program.bind::<(), i32>("score")?;
    let mut game = program.actor();
    let mut control = program.fixed_actor();
    assert_eq!(game.call(score, ())?, 1);
    program.reload_source("pub fn score() -> i32 { 2 }")?;
    assert_eq!(game.call(score, ())?, 2);
    assert_eq!(control.call(score, ())?, 1);
    Ok(())
}
```

| Operation | Successful change |
| --- | --- |
| `reload_source(text)` | Replace the sole loose document and preserve its identity. |
| `reload_files(edits)` | Replace physical documents in the last committed capture. Package paths are relative to the acquisition root. Immutable host trees are excluded. Unknown, ambiguous, duplicate and provider targets fail the batch. |
| `reload_inputs(&inputs)` | Replace a captured normal root with a compatible capture of the same family. Disk and loose programs reject this operation. |
| `reload_package()` | Reacquire the manifest and dependency closure from disk, replacing in-memory edits. |
| `reload_changed()` | Poll a source package. Return `false` without publishing if the selected disk inputs and physical origins are unchanged. Otherwise publish the new disk version, replacing in-memory edits, and return `true`. |
| `reload_package_from(path)` | Use a staged directory for the same logical manifest tree. Change the directory for subsequent reloads. |

`reload_inputs_with_cancel` checks and publishes against the installed
predecessor under the [incremental publication contract](module-activation.md#incremental-publication-contract).
Compatible updates preserve actor state. Rejection, cancellation and stale
drafts leave the winning code and capture intact. No replacement program is
created. A complete capture supersedes earlier in-memory file edits.

Polling works with or without a disk cache. The comparison point is the
last successful disk capture. `reload_files` leaves it and the disk cache
alone. A failed poll can be retried. Use `reload_changed_with_cancel` for
cooperative cancellation. The host schedules polls. A successful package
update may synchronously export a complete restart delivery when caching
is enabled. Optional export failure cannot undo publication.

Each successful source publication advances the checked source capture
and its concrete application index. Recheck touched declarations and
affected uses. Preserve source contracts and [static initializer
bindings](module-activation.md#local-initializer-comparison-and-body-provenance)
even for references removed by optimization.

An artifact-only installation has no replay state. Successful binary publication
clears source replay even when source is attached. Subsequent source edits return
`MissingCompilationContext`. A failed or cancelled candidate leaves the
last successful inputs and implementation intact. Two drafts prepared against
the same base cannot both commit. Foreign or stale drafts return
`UpdateConflict`. Prepare a new candidate explicitly after resolving a conflict.
For example, after changing A in an A/B pair, a later edit to B retains the
new A unless the first update failed. Reloading the whole package replaces
both with disk contents.

For lower-level source tooling, `SourceSession::check_file_replacement` rechecks a detached captured replacement
without editing the session. SDK source publication owns its replay
context and selects the installed compilation profile.

## Exact source inspection

The stripped artifact keeps exact executable origins and source manifest anchors.
When `ArtifactOptions::retain_source` is requested, the optional attachment
contains the matching authored documents. A different valid program cannot accept a
transplanted attachment. The attachment provides inspection and diagnostic text.
Source updating requires the checked, replayable source capture and environment.

## Artifact API

Choose a package when the host supplies dependencies or custom services.
Choose an application to ship a runnable script and all its project dependencies
in a single file. Both forms require a matching installation of any standard
groups they use. Neither carries live Rust callbacks.

| Distribution | One document | Manifest selecting one root |
| --- | --- | --- |
| Package (`.kbc`), entry optional | `engine.export_bytes(text)` | `engine.export_package(manifest)` |
| Application (`.kapp`), requires `main` and rejects custom Host and Native requirements | `engine.export_app_bytes(text)` | `engine.export_app(manifest)` |

These exports require `source` and return stripped bytes. The manifest package
export returns a `Vec<kagari::PackageBytes>` with the root first. Each item has
an `id`, a `root` flag and its own `bytes`. Keep the matching dependency bytes
with the root. Two revisions with the same package name may require different
records. See the [workspace example](../../examples/README.md#packages-and-workspaces).

For one binary, use `engine.load_bytes(bytes)` or `engine.load_file(path)`.
`kagari::ArtifactKind::detect(bytes)` reads the header for routing. Loading
verifies the complete graph. Files must also use the matching extension.
For an external dependency set, pass `engine.load(input)` with
`ArtifactInput::bytes(root).with_dependencies(deps)` or
`ArtifactInput::file(path).with_dependencies(deps)`. Supply all dependency
package bytes as `&[&[u8]]` in any order, excluding the root. The loader
borrows these inputs for this request only. It never searches adjacent files
or reuses a previous selection. Applications reject external package inputs.
Loads default to execution-only diagnostics. For [local inspection](debugger.md),
pass `input.debuggable()` to `engine.load` before any code is prepared.

These binary export and load operations accept a final cancellation token
through their `_with_cancel` variants. For a file root this covers acquisition,
verification and linking. A token observed after publication cannot undo it.

At the Bytecode layer, use `CompactArtifact::from_bytes` for a single input or
`from_bytes_with_dependencies` for a package graph. `into_parts` separates
the verified executable from the optional diagnostic attachment. The engine
still checks the actual providers before handing the host a program.

## JIT control

With the optional `jit` feature select `Engine::builder().with_jit(mode)`
or `engine::with_jit(engine, mode)` with `kagari::JitMode::Eager` or
`JitMode::Tiered` for [background compilation](jit.md#optional-background-compilation).
`require_jit_entry()` needs Eager, in either order. Incompatible settings return
`Error::Configuration` at build or `LinkError::Jit` at ordinary Runtime link.
The same typed handles select current bodies after a
successful update; unsupported bodies interpret unless the engine explicitly
requires a JIT entry. In JIT-enabled installations, `drive_ready()` also allows
eligible synchronous calls from interpreted async bodies to use JIT. A
`drive_observed(observer)` remains wholly interpreted, including synchronous
reentry and private branches. Async resume bodies never suspend native code.
Use an engine without JIT for interpreter-only execution.
[AOT](aot.md) uses a separate bundle of the verified artifact, per-body manifest
and trusted platform library. Mount with `AotPolicy::RequireEntry` for a required
native normal entry, or `AotPolicy::AllowFallback` for a library exporting named
functions or a program whose entry may interpret. Its manifest's single
`cancellation: bool` must match the loader's effective Exec policy before DLL
loading. Both native backends write their actual Return word PC directly to the
fixed-layout `ctx.return_pc: usize` (initially `usize::MAX`), not through a
poll/effect call. Only a successful status permits Runtime to validate a mandatory
Return origin and read the still-rooted reference result; failure does not consume
that PC or result. See [JIT return admission](jit.md#runtime-abi-and-safepoints)
and [AOT policy admission](aot.md#bundle-and-trust-contract). J07 scheduler JIT,
observer exclusion and AOT fallback selection are unchanged.

## Debugger API

The SDK `debugger` feature enables in-process debugging without transport.
Use `kagari::advanced::{DebugCommand, DebugEvent, InspectQuery, InspectReply}`
with the endpoint returned by the actor.
On non-Wasm targets `debug-server` adds the DAP adapter. TCP is off by
default. `EngineBuilder::with_debug_server(addr)` selects a loopback address.
Call `Program::debug_actor()` to bind and obtain `(actor, server)`; keep the
server alive and read `server.local_addr()` for port zero. For a custom
transport `Program::debug_target()` returns `(actor, target)` without binding.
Ordinary sibling actors remain disabled. Binding errors are reported to the host. Closing the server releases any stop and never exits
the embedding process.

Debug launches use `Debuggable` admission and `OptLevel::Debug` for source,
retaining the configured integer overflow policy. They do not reconstruct
missing watches in Release artifacts or recover write permissions from
serialized metadata. Only captured source or verified matching attachments
may map offsets to lines. Artifact URIs are labels, not permissions to read
host files. Missing or mismatched text leaves instruction coordinates usable.
Publishing from another thread during a stop does not adopt the update.
A debug actor follows ordinary [call selection](module-activation.md#live-installations-and-call-selection)
with [revision-specific source references](debugger.md#publication-and-source-references).
Inspect parked tasks at a live stop through the endpoint, not through an
additional borrow of the actor. `ThreadId` identifies an execution within an attachment;
`ThreadKind` distinguishes a synchronous execution from a stable scheduler task.

For a custom catalog, initialize `Runtime::listen_debugger_with_sources` from
`Runtime::debug_sites`. `DebugSources` callbacks run synchronously on the actor,
not on a transport thread. Keep only detached locations and weak body liveness
indicators. A dead body needs no further breakpoint mapping; a source reference
can still serve its captured text. Use `BreakpointTarget::Source` for logical
positions and `BreakpointTarget::Instruction` for exact image-relative stops.
A closed endpoint no longer accepts new source adoption callbacks. Transports
can check whether a stop remains current without issuing an inspection or
borrowing the actor. For partial replacements, `BreakpointRule::counter_id`
may identify one unchanged rule within the current attachment. Use a fresh
ID for a changed rule. Omitted IDs reset hit counts on replacement.

With Runtime's `debugger` feature use `Runtime::listen_debugger()` only at
construction or a top-level idle boundary without active execution frames.
Listening allows late attach but disables JIT, AOT entry and ARM64 fast
segments for that actor even without a client. Service the owned endpoint on
a separate thread: a [stop](debugger.md#actor-control) blocks the original
caller, retaining its Host loans. No debug operation terminates the host.
The host controls access to private Script fields and Host getters separately;
clients cannot grant themselves access. Use the current stop's opaque handles
for [inspection and editing](debugger.md#stopped-frames-and-edits), never as
roots. A retained watch and a live inspection have different lifetimes.
Interactive steps and trap handling belong to the endpoint, independently of
observer `Step`. [Tier 1](debugger.md#tier-1-evaluation) is compiler-free and
does not invoke Host getters, even when explicit inspection permits them.

An actor can observe pre-instruction points with `drive_observed(observer)` and
inspect await-parked frames using debug targets. Observing or matching a `Step`
does not pause a drive. `DebugPoint::resolve_origin(depth, cancel)` can also
resolve deferred artifact origins without acquiring local inspection rights.
Diagnostic products distinguish admission and optimization policy even when
executable content is identical. Observations stay bound to the executing body's verified
locations and source availability. A source-free program can provide positions,
stack frames and runtime state from its verified metadata.

## Threading and isolates

The SDK's `Engine` and `Program` are `Send + Sync`.
`Runtime` is `Send`, not `Sync`. Move ownership between workers outside
active calls, scoped loans and borrowed views. Parked actor-owned work moves
with the actor. Only its current exclusive driver executes script; there is
no permanent OS-thread affinity, concurrent heap access or implicit executor.
See the [SDK trait and binding checks](../../crates/kagari/tests/sdk.rs).

Moving a transferable root lease or dropping it on another thread does not
transfer the object to another actor. Access still requires its owner.
Actor-owned Rust payloads must support transfer; shared provider callbacks
must also support concurrent use by different actors. Keep thread-affine
resources in a Host service and exchange owned IDs or messages. A detached
completion can wake the driver but cannot run script or access its heap.

## Typed async calls, scheduling and native waits

`bind_async` checks the exact Future declaration and matches its single
output argument against the installed result codec. Ordinary and async
bindings accept the same typed inputs. The actor prepares the inputs once
for the factory call. No argument bank or borrowed Rust value is saved in
the suspended frame. A host can retain the resulting cold Future without
claiming it. [Host task admission](#host-task-scopes) depends on its kind.

`actor.call_async(function, inputs).await` submits once and drives until
that call has an outcome, even when another invocation is still waiting.
`call_async_with_cancel` takes a trailing token reference and forwards
cancellation throughout the wait. Dropping a pending call requests
cancellation. Subsequent driving performs cleanup. `actor.drive_async().await`
waits for idle. Dropping this wait releases its wake registration
and leaves task ownership unchanged.

Both convenience futures borrow the actor exclusively. For concurrent
admission, keep one actor owner, use `submit` and inspect `Task::outcome`.
The token passed to `submit_with_cancel` covers factory execution and
admission. Use `Task::cancel` after admission. `Outcome::result` remains
available for direct carriers without borrowing the actor. Use
`actor.read_outcome(&outcome)` or `read_outcome_with_cancel` to decode
an owned reply or [revalidate an SDK Host result](#durable-external-host-entry).
Only the owning actor can resolve a reference.
The outcome retains its raw root, so each read can make an independent
copy of the current value. An execution failure keeps its original location.
Decoding a business `Result::Err` succeeds with that value. Explicit host
signatures can use `kagari::advanced::{FutureRoot, StringRoot, Outcome}`.

`drive_ready()` and `drive_observed(observer)` drain the same FIFO of
submitted invocations, managed Tasks and structured branches. The observed
drive stays entirely interpreted, but exposes pre-instruction events only
for host-owned Script invocation roots, not for Script-spawned Tasks or
internal branches. Observation does not pause execution. Neither drive
limits CPU time per task: a loop can prevent the drive from returning.
See [owned driving](execution.md#owned-interpreter-driving)
and [execution cancellation](execution.md#opt-in-execution-cancellation).

### Host task scopes

`actor.task_scope()` creates a host owner. `scope.handle(&mut actor)?`
produces an `advanced::TaskScopeRoot` for a typed handler such as
`program.bind::<(TaskScopeRoot,), bool>(name)`. Pass `(&handle,)` to the
call. The rooted capability permits [Script admission](execution.md#futures-and-scope-admission),
not driving, closing or keeping the owner open. See the
[two-service host](../../crates/kagari/examples/async_tasks/host.rs).

`actor.create_future(function, inputs, cancel)?` evaluates the factory once
without claiming its result. `scope.spawn(&mut actor, &future)?` admits only
a cold Script Future or a structured composition (`join` or `try_join`) as
the top-level task. `submit` and `submit_with_cancel` run the factory once
synchronously, then apply the same rule without a scope.

A direct Endpoint Future such as the input from `actor.pending::<i32>()`
fails host admission with `Fault::InvalidEntry` (SDK classification:
`RuntimeErrorKind::EngineFault`). A Script wrapper can instead take the
Endpoint as an argument and await it or pass it to Script `TaskScope.spawn`.
Rejected admission leaves a cold input unclaimed. Host `spawn` returns a
typed task or an execution error without running the task body.

A task handle lets the host observe the outcome or request cancellation.
Dropping it alone does not cancel the task. Dropping the `EntryTask` from
`start_entry()` or `start_entry_with_cancel(&cancel)` requests cancellation.
The latter also keeps the external subscription until the handle is dropped.
Both reject required AOT. Use `run_entry()` or `run_entry_with_cancel(&cancel)`
for synchronous execution; any armed watchdog still applies.

`scope.close(&mut actor)?` checks the owning actor, closes admission and
synchronously retires active members without running their bodies or waiting
for remote acknowledgement. Completed results survive. Dropping the owner,
even on another thread, instead requests cancellation; drive the actor for
cleanup or drop it. Retained capabilities cannot reopen the scope. Neither
operation forcibly interrupts an active drive.

### Driving a long-running actor

The [actor example](../../crates/kagari/examples/async_tasks/admission.rs)
keeps a bounded inbox and retains a task per admitted player. The host
chooses queue and in-flight limits, rejection and retry policy. Keep
shutdown and worker notifications deliverable when the inbox is full.

1. Admit a bounded batch, call `drive_ready()`, collect outcomes, release
   capacity and drain task failures and overflow counts with `take_task_event()`.
2. On `Waiting`, arm `set_task_waker` before sleeping. Registration rechecks
   readiness. The one-shot wake requests another drive. Listen for new host
   input and shutdown as well, even when all current tasks are parked.
   On `Idle`, no active work remains.
3. On shutdown, stop admission, cancel owned tasks or close their scopes,
   then drive retirement. Late replies cannot resume retired work. The host
   reconciles any external effects already completed.

A racing notification can leave `Runnable` work; drive again. `Idle` is
not a particular invocation's result. Read `outcome()` for that. The actor
keeps the ready queue and replies. A capacity-one wake mailbox can coalesce
notifications only if a turn is already guaranteed. Re-arm before each
sleep. A `Waker` cannot report disconnection: detect loss of the driver and
arrange shutdown rather than silently losing the only request to drive.

`take_task_event()` drains bounded diagnostics for failed managed Script
Tasks, **including failures observed by waiters**. `TaskEvent::Failed`
identifies task and scope, available origin and spawn site, and the original
failure with cancellation cause and bounded dependency history. Buffered
failures precede `Suppressed { count }` for overflow. Success, including a
business `Err`, produces no event. Ignoring reports does not delay retirement
or consume active task capacity.

### Registering asynchronous Native functions

Both routes expose a cold `core::future::Future<R>`. Calling the Native
function snapshots up to sixteen owned arguments before returning. A later
mutation of the script request cannot change that snapshot. The first drive
starts the producer once. Dropping a cold Future starts no work.

- `module.async_func(name, callback)` accepts an optional leading
  `advanced::CancellationToken` followed by the arguments. The callback
  returns a `Send + 'static` Rust future with output `R`. Supply
  `Engine::builder().with_async_spawner(spawn)`, where the executor accepts
  an `advanced::BoxFuture`. Building without that executor fails. Retirement
  of the last wait signals the worker token, including for a string output.
- `module.pending_func(name, callback)` passes a `Completion<R>` and a
  producer token before the arguments. The callback hands work to a host
  queue and returns `Result<(), NativeFault>`. It needs no executor.
  An explicit reply wins even if the callback later fails. If the queue
  rejects the request and drops its endpoint during startup, the callback's
  error takes precedence over cancellation.

Installation checks both directions for detached values. The two routes
have the same script contract for identical argument and result types.
A business `Result::Err` crosses as data. A startup error, explicit Host
failure or caught unwind in startup or worker polling reports
`HostCallFailure` at the await. The panic hook still runs and aborting
panics cannot be recovered. The [purchase example](../../crates/kagari/tests/sdk_values/purchase.rs)
uses a spawned quote and queued payment.

### Detached completions

`actor.pending::<T>()` returns an actor-local Future input and a detached
[`Completion<T>`](../../crates/kagari-runtime/src/api/runtime/completion.rs).
A scalar input uses `FutureRoot<T>`. An owned Rust `String` uses
`FutureRoot<StringRoot>`. Owned structural results including records,
arrays, `Option` and `Result` use `FutureRoot<Root<T>>`. For example, the
input for `pending::<Result<Wallet, String>>()` has type
`FutureRoot<Root<Result<Wallet, String>>>`. The binding checks the entire
result against the installed image. A Native provider can instead return
`cx.pending::<T>(start)`. Its first drive calls `start` once with the
completion and a producer cancellation token. No script runs on the sending
thread. The actor materializes an accepted value when driven.

The codec must support owned conversion and the Rust reply must be
`Send + 'static`. Eligibility covers the complete schema, including all
variants, recursive fields and collection entries. For example,
`Result<Vec<Score>, String>` cannot cross if `Score` contains an actor-local
Native root, even when the producer intends to send `Err`. An installed
`Shared<T>` carries its independent immutable owner and is eligible, including
as the direct output of `pending::<Shared<T>>()`. Missing or ineligible
schemas reject pending input creation with `ModuleValidation`. Only the
receiving actor retains the code lease needed to convert a structural
reply. A parked await and a scheduled join both consume the Rust message
once, check cancellation, enforce conversion limits and root the result
before resuming. The sender never runs a script collection adapter.
Conversion errors retain `ConversionStage::Output` and any earlier effects.

`complete(value)` returns `Ok(true)` if publication won. Actor-side conversion
can still fail. A duplicate or retired endpoint returns `Ok(false)`, including
while the actor is converting the first reply. `fail(HostError)` competes
for the same slot and reports whether it won. Dropping an unfinished endpoint cancels
its waits. The winning publication wakes the registered driver. A string
producer supports separate inputs via `actor.pending_string_waiter(&completion)`
even after success. Cancelling one input leaves the producer available for
cold or later waiters. Host code observes task outcomes or drains bounded
task failure events. Shared wait cancellation does not cancel its
producer. Task scopes and their parked work clean up at their documented
termination boundaries. See [owned execution](execution.md#owned-interpreter-driving).
