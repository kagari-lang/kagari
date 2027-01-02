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
- The [SDK builder](#authored-source-providers) can author a closed module
  from a typed callback. This convenience is not a way to authorize an
  arbitrary import in an incoming artifact. In the lower-level API the
  host selects the `ExecutableModule` records; a `NativeModule` of bundled
  implementation selectors cannot replace that selection.
- For external Rust state use the separate [Host APIs](#registering-host-fields).
  A typed Native receiver loan is also a separate registration because
  the method declares its required access.

## Authored source providers

A source host selects the provider documents and matching executable
contracts with [SourceSession::with_providers](../crates/kagari/src/engine/source/exports.rs).
Use `compile_source` or `compile_package` to check the client and
`source::prepare` or `source::export` for direct execution or a portable
artifact. The host still selects implementations separately.

The [typed Native example](../crates/kagari/examples/typed_native.rs) uses the SDK
to install a borrowed string callback and publish an independently checked
closed declaration. Its return value is an owned optional pair.

```rust
use kagari::Engine;

fn install() -> kagari::Result<Engine> {
    Engine::builder()
        .module("application::text", |module| {
            module.func("split_once", |text: &str, separator: &str| {
                text.split_once(separator)
                    .map(|(head, tail)| (head.to_owned(), tail.to_owned()))
            })
        })?
        .build()
}
```

The host can [export declarations](spec/packages.md#editor-declaration-exports)
to a dedicated tooling directory with `engine.export_declarations(dir)`.
The editor mirror supplies names, not live bindings. Rebuild it after a
provider change; do not feed it back as installation evidence. An artifact-only consumer registers
the same callback and uses `engine.load_bytes(bytes)`. The installed provider
must agree with the verified call signature, regardless of available source.

## Closed declarations and typed calls

Check the declaration **before** choosing an adapter. An ordinary Native type,
function, method or enclosing impl cannot introduce type parameters, even
unused ones. A trait default has implicit `Self` and cannot be Native. A Script
default can call a closed helper, and a closed impl may supply a Native method.
Normalize aliases, `Self` and projections and check every nested type and
obligation. A concrete call or a list of exact bindings cannot close an open
declaration. Keep generic algorithms in Script or register distinct closed
operations backed by a shared Rust helper.

- Use `bind_native` with a Rust function for zero through sixteen scalar arguments
  and a scalar, `Option<scalar>` or `Result<scalar, NativeFault>` result.
- Use `typed::<N>()` for a `NativeFn` with exact argument and result carriers.
  In `SplitOnce`, the two `NativeRef` arguments identify managed strings for
  this call. Borrow text with `cx.string`, copy the fields into owned strings,
  then use `cx.encode_value` to return the rooted pair inside `Option`.
  A `NativeFn` or `NativeLoanFn` can directly return nested scalar tuples
  with one to four elements at each level, such as `(i32, (i32, bool))`.
  Conversion uses the actor's record limits after releasing a receiver loan.
  Returning a Host capability at any depth requires a Host callback.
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

[Range syntax](spec/standard-declarations.md#range-declaration-bindings) binds
six Script value structs in [`core::ops`](../library/core/core/ops.kgr).
Their `RangeBounds` methods construct `Bound<T>` in Script. Neither range
construction nor bound inspection requires a Native binding.

The [language-owned contracts](spec/standard-declarations.md#language-owned-contracts)
for tasks, Futures, arrays and Alloc storage cannot be replaced through
normal registration.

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
embedded core image. It writes [all KBC files](../crates/kagari-image-data/image)
to `kagari-image-data`. The matching selector maps stay with their providers:
[`core.map`](../crates/kagari-core-image/core.map) for Core and
[one map per generated group](../crates/kagari-stdlib/image) for Std.
Group installation shares the checked Core and Alloc seed and resolves
collection dependencies before JSON and random. Include the optional groups explicitly
to generate or check their images alongside the six standard groups.

The generator and source tools consume the same [packaged documents](../crates/kagari-source/src/library_source.rs).
A switch between CRLF and LF alone should leave every pair byte-identical.
For a reported stale image, run the check below first. If it passes but an
installed CLI still reports a source anchor mismatch, rebuild that CLI from
the same revision. It embeds the source and provider bytes at build time.

If the embedded core pair is stale and you are regenerating both sets, run the
core-only step first so Cargo embeds the refreshed pair before generating std:

```sh
cargo run --locked -p kagari --no-default-features --features source --example generate_standard_image
cargo run --locked -p kagari --features stdlib,std-log,std-time,std-bytes,std-digest --example generate_standard_image
```

The first command requires only `source` and leaves all Std products unchanged. Add
`-- --check` to check only the core pair. If the embedded core pair is current,
the full command alone is sufficient. To
check all generated image/map pairs without writing them, run:

```sh
cargo run --locked -p kagari --features stdlib,std-log,std-time,std-bytes,std-digest --example generate_standard_image -- --check
```
