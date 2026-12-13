# Authoring native library modules

Kagari declarations define the visible script API. A Rust registration supplies
the implementation. An application import can select only a declaration
authorized by the installation. See the [embedding API](spec/embedding-api.md)
and the [runtime contracts](architecture/runtime.md#closed-native-bindings).

## Choose the authoring boundary

- For a bundled module, keep declarations, documentation, trait defaults and
  Script algorithms in the library source. Collect any Rust operations and
  storage selectors in a `NativeModule`. See the
  [module examples](#registering-operations-in-a-bundled-module).
- For an external provider, select trusted `ExecutableModule` records in
  the host. [HostPackage::install](../crates/kagari-runtime/src/api/engine/registration.rs)
  starts without bundled providers. Use `install_with_providers` to extend
  an owned Core or standard installation. Both take the selected records,
  a cancellation token and a configuration closure. On success they return
  the engine and the closure's result. Failed installation publishes no engine.
- For external Rust state use the separate [Host APIs](#registering-host-fields).
  A typed Native receiver loan is also a separate registration because
  the method declares its required access.

## Authored source providers

A source host selects the provider documents and matching executable
contracts with [SourceSession::with_providers](../crates/kagari/src/engine/source/exports.rs).
Use `compile_source` or `compile_package` to check the client and
`source::prepare` or `source::export` for direct execution or a portable
artifact. The host still selects implementations separately.

The [typed Native example](../crates/kagari/examples/typed_native.rs) pairs
[authored text](../crates/kagari/examples/typed_native/text.kgr) with an
independently checked `ExecutableModule`. The declaration is closed even
though the result applies a generic enum:

```text
pub native fn split_once(text: String, separator: String) -> Option<(String, String)>;
```

After exporting the client, the example installs the selected contract and
binds its exact declaration ID. The installation does not need the client
source or compiler session:

```rust
let providers = CompactProviders::core(&cancel).unwrap();
let (engine, ()) = HostPackage::install_with_providers(
    providers,
    slice::from_ref(&contract),
    &cancel,
    |package| package.bind_native(&binding, typed::<SplitOnce>()),
).unwrap();
```

## Closed declarations and typed calls

Check the declaration **before** choosing an adapter. An ordinary Native type,
function, method or enclosing impl cannot introduce type parameters, even
unused ones. A trait default has implicit `Self` and cannot be Native. A Script
default can call a closed helper, and a closed impl may supply a Native method.
Normalize aliases, `Self` and projections and check every nested type and
obligation. A concrete call or a list of exact bindings cannot close an open
declaration. Keep generic algorithms in Script or register distinct closed
operations backed by a shared Rust helper.

- Use `bind_native` with a Rust function for zero through four scalar arguments
  and a scalar, `Option<scalar>` or `Result<scalar, NativeFault>` result.
- Use `typed::<N>()` for a `NativeFn` with exact argument and result carriers.
  In `SplitOnce`, the two `NativeRef` arguments identify managed strings for
  this call. Borrow text with `cx.string`, copy the fields into owned strings,
  then use `cx.encode_dto` to return the rooted pair inside `Option`.
- Closed types still require supported carriers. Passing an exact Script
  struct reference does not expose its fields, permit retention or turn a
  `Vec<i32>` into a Rust vector. Use Script methods for collection operations.
  Link checks the declared application, access and callable evidence; it does
  not infer trait operations from Rust code.

A Rust `NativeFault` signals an execution failure. A Script `Err(e)` is an
ordinary enum value and does not capture diagnostics. A `NativeFn` can call
`cx.capture_backtrace()?` explicitly and keep the returned `ErrorTrace` in
Rust. See [Native backtrace capture](spec/embedding-api.md#error-and-diagnostic-model).

## Exports, documentation and storage

For an opaque managed type, declare its exact storage in the provider contract.
The [receiver loan example](../crates/kagari/examples/scoped_host.rs) defines
an edge-free `Player` with `native_data!`, identifies its declaration through
`ManagedType` and calls `package.bind_native_storage::<Player>(&id)`. It binds
`Heal` and `Inspect` with `bind_native_loan`. Their `NativeLoanFn` receivers
are `MutableReceiver<Player>` and `SharedReceiver<Player>` respectively. During
the loan Rust has the declared access and a cancellation token, not a context
for collection or Script reentry. The actor roots the instance with `root_native`.

For a generic container, write a Script struct with private storage and ordinary
methods. [Vec](../library/std/std/collections/sequence/vec.kgr) illustrates the
[Buffer and Guard contracts](architecture/runtime.md#arrays-buffers-and-guards).
Neither an opaque payload nor an exact carrier registers a generic layout.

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
owner or duplicate HIR signature source. For example, Sema checks
`range_bound(self, false)` by the ordinary private declaration, and the compiler
records its applied signature and dependency. The same verified contract is used
when loading a compiled artifact without source.

The loader selects these operations by canonical declaration identity.
Normal registration cannot replace them. The other [language-owned contracts](spec/standard-declarations.md#language-owned-contracts)
for tasks, Futures, arrays and Alloc storage are likewise not extension points.
They are not additional range helpers or a blanket exemption for Core.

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
temporary scopes and Host loans stay local to the runtime. Use
`cx.check_cancel()?` on potentially unbounded paths such as a retry loop
that never calls Script. Do not split a finite copy or parse just to poll.
A blocking Host operation needs its own timeout or cancellation mechanism;
checking before a blocking call cannot interrupt it. Preserve completed effects
on cancellation or a trap. See [execution](spec/execution.md#opt-in-execution-cancellation).

### Registering operations in a bundled module

A bundled module collects its Rust selectors in `NativeModule`. The
[Std installer](../crates/kagari-stdlib/src/source.rs) assigns the module
identity. The independently checked declaration remains authoritative for
both source preparation and portable linking.

- [Math](../crates/kagari-stdlib/src/math.rs) registers
  `m.function("gcd", integer::gcd)` and `m.method(header, "lerp", lerp_f64)`.
  Scalar parameters and the return encoding follow the Rust signature.
  External providers use `package.bind_native(&id, integer::gcd)?` with
  an authorized declaration. A provider implementing `NativeFn` uses
  `package.bind_native(&binding, typed::<SplitOnce>())?`. The
  [typed example](../crates/kagari/examples/typed_native.rs) shows the complete
  declaration, installation, stripped artifact link and result conversion.
- [Collections](../crates/kagari-stdlib/src/collections.rs) binds only the
  closed `inconsistent_collection_length` trap. The Script comparison helpers
  call it when an observed iterator length disagrees with `len()`. The module
  registers no Rust container, cursor, hash probe or sorting callback.
- [JSON](../crates/kagari-stdlib/src/json.rs) registers scalar limit getters
  capturing installation configuration, plus typed `parse_tape`, `read_header`
  and `format_tape` functions. [Script](../library/std/std/json.kgr) builds and
  walks the DOM using public Vec and HashMap operations, checks cycles and
  accounts for output. Only managed text, scalars and the exact header result
  cross the codec boundary. No Rust adapter projects a private collection field.
- [Random](../crates/kagari-stdlib/src/random.rs) binds only `range_span`.
  [Script](../library/std/std/random.kgr) owns the four stream words, retries
  and shuffle. A retry does not publish an intermediate generator state.
- [String](../library/core/alloc/string.kgr) keeps cursor positions and builder
  bytes in Script. The [UTF-8 adapter](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs)
  consumes an exact `[u8]`, not an arbitrary element type.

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
