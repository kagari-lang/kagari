# Authoring native library modules

Kagari declarations define the visible script API. A Rust registration supplies
the implementation. An application import can select only a declaration
authorized by the installation. See the [embedding API](spec/embedding-api.md)
and the [runtime contracts](architecture/runtime.md#open-generic-native-storage).

## Choose the authoring boundary

- For a bundled module, keep declarations, documentation, trait defaults and
  script algorithms in the library source. Register the Rust operations
  and storage together in one `NativeModule`. See the
  [module examples](#registering-operations-in-a-bundled-module).
- For an external provider, select trusted `ExecutableModule` records in
  the host. [HostPackage::install](../crates/kagari-runtime/src/api/engine/registration.rs)
  starts without bundled providers. Use `install_with_providers` to extend
  an owned Core or standard installation. Both take the selected records,
  a cancellation token and a configuration closure. On success they return
  the engine and the closure's result. Failed installation publishes no engine.
- For Rust-managed state use the separate [Host APIs](#registering-host-fields).
  A typed Native receiver loan is also a separate registration because
  the method declares its required access.

## Authored source providers

A source host selects the provider documents and matching executable
contracts with [SourceSession::with_providers](../crates/kagari/src/engine/source/exports.rs).
Use `compile_source` or `compile_package` to check the client and
`source::prepare` or `source::export` for direct execution or a portable
artifact. The host still selects implementations separately.

The [external provider test](../crates/kagari-runtime/tests/compact_facade/generic_native.rs)
shows one installation serving a checked client and standalone bytecode.
For each declared function, use its exact ID and an ordinary operation.
The following sketch assumes the IDs come from the host's selected contracts.

```text
package.bind_native(&gcd_id, integer::gcd)?;
package.bind_native(&read_id, typed::<ReadPacket>())?;
package.bind_native(&len_id, GenericAdapter::borrowed(&[CONTAINER], U64, ITEMS, |lane| {
    let len = lane.len()?;
    lane.scalar(len as u64)
}))?;
package.bind_native(&transfer_id, GenericAdapter::plain(
    &[CONTAINER, CONTAINER, BOOL],
    GenericResult::Option(ELEMENT),
    transfer,
))?;
```

Scalar functions support zero through four scalar arguments and a scalar,
`Option<scalar>` or `Result<scalar, NativeFault>` result. Use `typed::<N>()`
with `NativeFn` for exact codecs, managed references, concrete specializations
and divergent results. See [typed Native functions](../crates/kagari/examples/typed_native.rs).
Use `GenericAdapter::borrowed` for a non-reentrant operation on one
initialized prefix of a receiver with unit metadata. Here `ITEMS` is
a field index in that receiver's layout. The provider can return length
without acquiring a temporary root, even for a prefix of references.
Use `GenericAdapter::plain` for a scoped function pointer or
`GenericAdapter::configured` to capture installation state.

A Rust `NativeFault` signals an execution failure. A script `Err(e)` is an
ordinary enum value and does not capture diagnostics. If a `NativeFn` needs
the current script stack, call `cx.capture_backtrace()?` explicitly and keep
the returned `ErrorTrace` in Rust. It is independent of the script payload.
See [Native backtrace capture](spec/embedding-api.md#error-and-diagnostic-model).

## Generic contracts, defaults and selected calls

For `echo<T, U>(x: T) -> T`, parameter and result both use
`GenericParam::TypeParam(0)`. A second binder with the same concrete type
cannot stand in for the first. Installation checks every declared relationship.
Linking then checks each actual application, including the selected callable
requirements. A direct function argument is invoked through
`cx.callback_arg(index)?`. Trait requirements use their selected witnesses.

A scoped operation reads an exact scalar with `cx.scalar_arg::<u64>(1)?`
or obtains a rooted value through `cx.arg(0)?`. Use temporary scopes around
traversal steps. A value can be used inside its scope and live descendants.
Returning a child reference requires explicit promotion. Keep ordinary calls
reload-aware. A closure retains its selected body and captures.
See [module activation](spec/module-activation.md).

## Exports, documentation and storage

Declare opaque storage in the provider contract. Use `bind_native_storage`
for a typed payload and `bind_generic_storage` for an open lane layout.
Bundled modules register their layout through `NativeModule::storage`.
A generic provider binds the owner once. For example, the
[Vec provider](../crates/kagari-stdlib/src/collections/vec.rs) implements
optional lookup with a single checked read. The following sketch assumes
a one-lane Vec with unit metadata and a machine-sized index.

```text
let value = cx.arg(0)?;
let owner = cx.bind_storage::<()>(&value, 1)?;
let item = cx.lookup(&owner, 0, index)?;
Ok(GenericOutput::Option(item))
```

The handle retains the rooted owner and checked layout. Each operation
checks the lane number, shape, live scope and guard. A row read protects
all references before calling script. Growth releases the loan before
collecting. See [collection access](spec/collection-access.md) for ordering
and commit points.

## Registering Host fields

Use `bind_type` or `bind_derived` to associate a Host schema with Rust state.
Bind individual fields with `bind_field` under the declared access and
use `bind_host_native` for Host callbacks. Use `bind_native_loan` for typed
Native receiver access. Registration cannot upgrade shared access to mutable
access. A callback must release its payload loan before reentry.

## Analysis and declaration presentation

Tooling reads the selected source documents and declaration evidence.
Portable loading uses the verified contracts. Neither route infers new
overloads or field permissions from Rust callbacks. Keep documentation on
the declaration that users navigate to, including declarations implemented
directly in Rust.

### Private core Native bindings

Only the private range endpoint helpers in `core::ops` use
`FoundationNative::RangeBound`. There is no `Result` helper, second registered
owner or duplicate HIR signature source. For example, HIR checks
`range_bound(self, false)` by the ordinary private declaration, and the compiler
records its applied signature and dependency. The same verified contract is used
when loading a compiled artifact without source.

The loader selects these operations by canonical declaration identity.
Normal registration cannot replace them.

## The standard bundle and runtime boundaries

Use `CompactProviders::core(cancel)` for the Core and Alloc providers or
[`kagari_stdlib::portable::installation`](../crates/kagari-stdlib/src/portable.rs)
for the standard bundle. `InstallationOptions` selects the optional output
provider and JSON byte quotas. Without output bindings, installing Std
omits the checked I/O targets. Use `into_engine()` on the resulting providers
or extend them with `HostPackage::install_with_providers`.

### Local versus transferable pending work

The registration inventory contains Rust operations. Only the verified
executable and map travel as image data. Runtime resolves the inventories
against those records and rejects missing, duplicate or unmatched entries.
Each engine installation owns its provider configuration. Actor roots,
temporary scopes and Host loans stay local to the runtime. Poll
`cx.check_cancel()?` in long scoped operations and preserve completed effects
on cancellation or a trap. See [execution](spec/execution.md).

### Registering operations in a bundled module

A module registers operations and storage together in `NativeModule`. The
[Std installer](../crates/kagari-stdlib/src/source.rs) assigns the module
identity. The independently checked declaration remains authoritative for
both source preparation and portable linking.

- [Math](../crates/kagari-stdlib/src/math.rs) registers
  `m.function("gcd", integer::gcd)` and `m.method(header, "lerp", lerp_f64)`.
  Scalar parameters and the return encoding follow the Rust signature.
  External providers use `package.bind_native(&id, integer::gcd)?` with
  an authorized declaration. A provider implementing `NativeFn` uses
  `package.bind_native(&id, typed::<ReadPacket>())?`. The
  [external storage example](../crates/kagari-runtime/tests/compact_facade/generic_native.rs)
  passes `GenericAdapter::plain` to the same method. Parameter indices
  name the original declaration's binders, including inside managed types,
  arrays, callbacks and optional results.
- [Vec indexing](../crates/kagari-stdlib/src/collections/vec.rs) uses
  `GenericAdapter::borrowed(&[VEC, U64], ITEM, ITEMS, |lane| { ... })`.
  The first parameter names the receiver. `ITEMS` is the zero-based
  prefix field. Decode `lane.scalar_arg::<u64>(1)?`, convert to a host
  index and translate `lane.lookup(index)?` returning `None` to the
  collection's bounds fault. For set, `lane.replace_from(index, 2)?`
  returns false outside the live prefix and leaves length and revision
  unchanged. Return `lane.scalar(())` on success. Link chooses the
  execution path, including scoped retention for reference elements.
  The [external ordered tree](../crates/kagari-runtime/tests/compact_facade/generic_publication.rs)
  projects its values field for length even though its layout has other fields.
- [Hash probes](../crates/kagari-stdlib/src/collections/hash/table.rs) call
  `cx.scan_prefix` with a key lane and a closure. Use `ControlFlow::Break`
  to finish without a key or `Continue` to select a row and carry probe
  state. Invoke equality with the scoped key after the scan returns.
- [Vec sorting](../crates/kagari-stdlib/src/collections/vec/sort.rs) uses
  `GenericAdapter::plain` with explicit element and callback relationships.
  `cx.callback_arg(1)?` resolves the comparator once. Each call checks the
  arguments and returns a scoped `Ordering`. Only the actual comparator
  reenters script.
- [JSON](../crates/kagari-stdlib/src/json.rs) uses
  `GenericAdapter::configured` to capture installation byte limits.
  `with_nominals` lists the nested carriers the provider needs. Linking
  rejects duplicate or unreachable requests and records with private
  fields. An array inside an admitted payload needs no matching top-level
  parameter. Parsing reaches `JsonValue` through `Result` while writing receives it directly.
  `cx.enum_case` reads an admitted enum's active variant and `cx.enum_field`
  checks the tag before projecting a field. A constructor uses
  `cx.enum_variant` and `cx.construct_enum`, or `cx.construct_struct` for
  public fields in declaration order. Temporary scopes bound the lifetime
  of each visited child. See [scoped values](architecture/runtime.md#scoped-native-values).

### Regenerate the bundled images

The [generator](../crates/kagari/examples/generate_standard_image.rs) checks the
bundled `library/core` source and binds fresh core evidence without using the old
embedded core image. It writes [`core.kbc`](../crates/kagari-core-image/core.kbc)
and the exact [`core.map`](../crates/kagari-core-image/core.map) together.
The full run also generates the optional std
[`standard.kbc`](../crates/kagari-stdlib/image/standard.kbc) and
[`standard.map`](../crates/kagari-stdlib/image/standard.map). That std preparation
attaches to Runtime's default built-in core seed.

If the embedded core pair is stale and you are regenerating both sets, run the
core-only step first so Cargo embeds the refreshed pair before generating std:

```sh
cargo run --locked -p kagari --no-default-features --features source --example generate_standard_image
cargo run --locked -p kagari --features stdlib --example generate_standard_image
```

The first command requires only `source` and touches neither std product. Add
`-- --check` to check only the core pair. If the embedded core pair is current,
the full command alone is sufficient. To
check both generated image/map pairs without writing either one, run:

```sh
cargo run --locked -p kagari --features stdlib --example generate_standard_image -- --check
```
