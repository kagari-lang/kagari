# Authoring native library modules

Native registrations pair explicit Kagari contracts with checked Rust implementations.
They do not infer the script API from Rust signatures. Use authored `.kgr` with the
source-enabled SDK, or keep using the structured runtime
[authoring API](../crates/kagari-runtime/src/native/assembly.rs). The
[declaration specification](spec/standard-declarations.md) defines the contracts;
[architecture](architecture.md#unified-library-registration) defines ownership.

## Choose the authoring boundary

- **[Authored source providers](#authored-source-providers)** keep signatures and
  documentation in `.kgr` and bind Rust implementations to local `native fn`
  declarations. No module-builder handles or duplicate Rust-authored signatures
  are needed.
- **`ModuleBuilder`** builds a structured module against explicit, already available
  providers. Keep using it for existing application bindings, typed Host types and
  paths for execution-only installation. `ModuleBuilder::from_declaration` adopts
  independently authored structured declarations. See the
  [structured registration example](spec/standard-declarations.md#immediate-module-builders).
- **`ModuleDefinition` + `ModuleSetBuilder`** author an interdependent batch. Each
  definition supplies one canonical `ModuleIdentity` and an owned `FnOnce` recipe.
  A `ModuleDraft` collects declarations and implementation associations under that
  owner. Use this path for same-batch references and for obtaining checked
  Runtime declaration records without preparing native adapters.

The two structured routes still produce `NativeModule` values for `install` or
`install_all`. A prepared module does not prove that its external providers are
installed in the destination engine: installation checks the actual closed batch
again. Use `builder.declarations()` as the structured authoring catalog. An engine
builder accepts either one authored provider batch or structured
registrations, not both. The structured modules supply no source declarations or
compiler hints. The optional standard sources can be part of the authored batch.

## Authored source providers

With the SDK `source` feature, create a
[`kagari::declaration_export::ModuleDecl`](../crates/kagari/src/declaration_export.rs)
with `ModuleDecl::from_source(owner, text)`. It stores an exact `.kgr` document and its
canonical `ModuleIdentity`; it is not the structured `kagari_types` record of the
same name. Use [`NativeBindings`](../crates/kagari/src/engine/source_bindings.rs)
to associate Rust callbacks with that document:

```rust
use kagari::{
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_runtime::native::typed::NativeContext;
use kagari_source::package::{PackageEnvironment, PackageScope};
use std::{error::Error, slice};

fn engine_with_numbers() -> Result<KagariEngine, Box<dyn Error>> {
    let package = PackageId::new("acme-numbers");
    let document = ModuleDecl::from_source(
        ModuleIdentity::root(package.clone()),
        "pub native fn number(value: i32) -> i32;\n",
    )?;
    let packages = PackageEnvironment::new([(package, PackageScope::default())].into())?;
    let mut bindings = NativeBindings::new(&document);
    bindings.bind(
        NativeTarget::Function { name: "number" },
        |_: &mut NativeContext<'_>, (value,): (i32,)| Ok(value.saturating_add(1)),
    )?;
    let mut builder = KagariEngine::builder()?;
    builder.install_source_providers(
        slice::from_ref(&document),
        packages,
        vec![bindings],
        Default::default(), // no Host schemas or paths
        &CancellationToken::default(),
    )?;
    Ok(builder.build()?)
}
```

[`install_source_providers`](../crates/kagari/src/engine/source_providers.rs) takes
all the provider documents and their explicit `PackageEnvironment`. Include a scope
for every document's package, even one with no dependencies. For a manifest-free
caller, pass `compile_snapshot` a snapshot with both the matching provider scope and
an importer-local edge such as `numbers` → `acme-numbers`. The SDK can then add the
pinned provider document, so `numbers::number(41)` resolves and returns `42` when
run. Installing a provider alone does not create the alias. See the
[caller snapshot example](../crates/kagari/src/engine/tests/authored_providers.rs).

For a manifest project, acquire complete `ProgramInputs` and call
`install_package_providers(&inputs, bindings, host, &cancel)` instead. Build each
binding's `ModuleDecl` from the selected physical document's exact owner and text.
Then `engine.compile_package(&inputs, &cancel)` can use that capture or another
project capture that selects the same provider scopes and bytes. Even a whitespace
change requires a matching new installation. Strict compilation never consults an
editor export or fills in missing provider documents; see the
[package capture rules](spec/packages.md#authored-native-provider-captures).

Choose a `NativeTarget` by local declaration, not by an import alias, identity
handle or impl-list index:

- `Function { name }` selects a top-level `native fn`.
- `TraitDefault { trait_name, method }` selects a trait's own `native fn` default.
  Bind it once at the trait; do not bind impls that inherit it.
- `ImplMethod { header, method }` selects an explicit Native override or inherent
  method. Give the full written `impl` header through any `where` clause, without
  attributes or `{`. Matching ignores trivia, not token boundaries.

Use `bind` for an ordinary adapter, or `bind_contract` with a `PendingBinding`
when the implementation needs a factory or extra Host facts. The configurator
receives `&FnDecl` for the checked target and a `&DeclarationCatalog`, and
returns `NativeResult<NativeCallableContract>`.
That contract can add call policy, receiver access, a path operation, ordered
callable requirements or a concrete result. It does not supply
another Kagari signature. Pass separate schemas and path adapters in
[`HostRegistrations`](../crates/kagari-runtime/src/native/installation/source.rs)
from `kagari_runtime::native::installation::source`. Installation checks the full
batch before running pending factories. Missing, duplicate or mismatched targets
reject without publishing a partial installation. A retry needs fresh binding sets.

Use `NativeBindings::bind_storage` for a locally declared managed `native struct`.
The checked header retains any declared fields for authoring queries, but the
current storage installation path requires a fieldless declaration.
For private Rust-managed fields, [`ManagedStorage::type_parameter_field`](../crates/kagari-runtime/src/native/payload/managed.rs)
can refer to an owner's parameter by position without duplicating its declaration:
for `native struct Box<T>;`, position `0` uses the checked `T` of each `Box<T>`
application. Installation rejects out-of-range positions. These fields do not enter
HIR or become script members; field access still checks the applied type and token.

`engine.native_installation()` borrows the prepared Rust installation. Clone it to
keep it after dropping the engine, then use `installation.runtime(config)` to load
the compiled program in an independent runtime without acquiring any source.
Sessions reuse preparation, not heaps or loaded programs. Loading still checks that
the runtime has the matching contracts and bindings.

## Collection, sealing and preparation

The following steps describe structured module assembly.

1. `ModuleSetBuilder::new(&providers)` retains the supplied provider catalog.
   `add` records recipes and rejects duplicate or external owners, including
   empty/export-only owners, before running them.
2. Consuming `finish()` runs recipes sequentially in insertion order, then lowers
   implementation/default intents against the complete contracts and seals the
   batch. Missing forward declarations/members, undeclared dependencies, wrong
   categories or arities, invalid bounds/requirements/concrete results, incomplete native
   associations and invalid exports reject here. Factories are not invoked.
3. `assembly.declarations()` clones an independently retained `DeclarationSnapshot`.
   `modules()` exposes this batch's records; `catalog()` includes the supplied providers.
   The snapshot contains no recipes, pending factories or runtime roots. Dropping
   an unused assembly drops its pending work without invalidating the snapshot.
4. Consuming `into_modules()` invokes each pending factory/adapter at most once,
   validates the resulting binding against its sealed target, and returns the
   complete module vector. It neither changes the declarations nor installs them.
5. The host passes that vector to the ordinary atomic batch installer. Source
   analysis, executable loading and invocation have their own checks; none can
   substitute for successful semantic sealing or adapter preparation.

Factory order is not an inter-factory communication API. If a factory fails after
an earlier module has prepared, completed candidates and remaining pending work
are dropped, later factories do not run, and no partial vector is returned.
Previously retained declarations remain usable. Rust side effects performed by
recipes/factories are **not rolled back**. Plain runtime assembly propagates errors
and does not catch unwinding panics or cache/retry a consumed assembly.

### Local versus transferable pending work

| Terminal | Retained work | Transfer rule |
| --- | --- | --- |
| `implementation(adapter)` | Local adapter | No added `Send` requirement |
| `implementation_with(factory)` | Local one-shot factory | May capture thread-local authoring state |
| `implementation_send(adapter)` | Transferable adapter | Stored adapter must be `Send` |
| `implementation_with_send(factory)` | Transferable one-shot factory | Factory captures must be `Send`; the adapter it creates need not be |

Recipes and `.configure(...)` callbacks execute locally and need not be `Send`.
The final `NativeBinding` retains its existing callback `Send`/`Sync` requirements;
Local pending work does not permit a non-thread-safe runtime callback.

`try_into_send()` consumes a sealed `ModuleAssembly` and moves only sealed facts,
storage descriptors and explicitly transferable pending work into a
`SendModuleAssembly`. It does not prepare adapters or seal again. Even a Local
entry whose captures happen to be `Send` rejects transfer: choose the `_send`
terminal explicitly. Failure consumes the assembly and identifies the first
Local module/member; retain `declarations()` beforehand if needed. A transferred
assembly uses the same one-shot `into_modules()` pipeline on its consuming thread.
This is not permission for concurrent access to a script heap.

## A complete two-owner example

The example below owns `demo::packets::Packet` and `demo::contracts::TextView`.
The Packet recipe runs first and references a trait member not yet declared.
It submits complete fluent inherent methods, a checked trait override, a raw enum
constructor, a fixed primitive, an interface result with a concrete-result proof,
and a method-local generic identity function. Reversing the two recipes also works.

The constructor factory reads its **own sealed declaration** to select the result
codec and the **same sealed catalog** to capture a symbolic variant handle. It
never captures an engine, bundle, heap root or runtime-specific enum layout.

```rust
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::declarations::TypeDefKind;
use kagari_runtime::native::{
    assembly::{
        ModuleAssembly, ModuleDefinition, ModuleSetBuilder,
        authoring::{PendingBinding, SealedPreparation},
        draft::{ModuleDraft, TraitImplementation, traits::TraitOverride},
    },
    binding::{Codec, NativeBinding, NativeResult},
    catalog::DeclarationCatalog,
    declarations::MethodDecl,
    primitive::NativePrimitive,
    types::Type,
};
use kagari_types::{declaration::VariantDef, scalar::BuiltinType};

fn owner(module: &str) -> ModuleIdentity {
    ModuleIdentity::new("demo", [module]).expect("fixed example module name")
}

fn path(module: &str, kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(owner(module))
        .and_then(|root| root.child(kind, name, 0))
        .expect("fixed example declaration name")
}

fn string() -> Type {
    Type::scalar(BuiltinType::String)
}

fn contracts(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    module.documentation("Read-only text projection implemented by packet owners.");
    let id = module.definition(DefinitionKind::Trait, "TextView")?;
    let text = module.trait_method(id.clone(), MethodDecl::instance("text").returns(string()))?;
    module.define_trait("TextView", 0, |record, _| {
        record.methods.push(text);
        Ok(())
    })?;
    let member = module.member(id, DefinitionKind::Method, "text")?;
    module.document(member, "Return the retained text without changing the receiver.")?;
    Ok(())
}

fn packets(module: &mut ModuleDraft<'_>) -> NativeResult<()> {
    let packet = module.define_type("Packet", TypeDefKind::Enum, 0, |record, _| {
        record.variants.push(VariantDef {
            name: "Text".into(), payload: vec![string().abi().clone()], reports_failure: false,
        });
        Ok(())
    })?;
    module.document(packet.id(), "An immutable packet retaining one String.")?;
    let view = module.reference_trait(&path("contracts", DefinitionKind::Trait, "TextView"), 0)?;
    let text = module.reference_method(&view, "text", 0)?;
    let concrete = packet.apply([])?;
    module.inherent(concrete.clone(), |methods| {
        methods.define(
            MethodDecl::static_method("new")
                .parameter("text", string())
                .returns(concrete.clone())
                .documentation("Retain text in a new packet.")
                .implementation_with_send(|sealed: &SealedPreparation<'_>| {
                    let packet = sealed.catalog()
                        .type_reference(&path("packets", DefinitionKind::Enum, "Packet"))?;
                    let result = packet.apply([])?;
                    let variant = packet.variant("Text")?;
                    Ok(NativeBinding::new(
                        vec![Codec::Exact(string())], Codec::Exact(result),
                        move |cx| {
                            let text = cx.argument(0)?;
                            cx.allocate_enum(&cx.result_type_argument()?, &variant, &[text])
                        },
                    ))
                }),
        )?;
        methods.define(
            MethodDecl::instance("as_view")
                .produces(concrete.clone())
                .returns(view.apply([])?)
                .documentation("Return the same packet through TextView.")
                .implementation_send(NativeBinding::new(
                    vec![Codec::Exact(concrete.clone())], Codec::Exact(concrete.clone()),
                    |cx| cx.argument(0),
                )),
        )?;
        methods.define(
            MethodDecl::static_method("byte_len")
                .parameter("text", string()).returns(Type::u64())
                .implementation_send(NativeBinding::primitive(NativePrimitive::StringByteLength)),
        )?;
        methods.define(
            MethodDecl::static_method("identity")
                .configure(|function| {
                    let item = function.type_parameter("T")?.ty();
                    function.parameter("value", item.clone())?;
                    function.returns(item)?;
                    Ok(())
                })
                .documentation("Return the argument unchanged, including object identity.")
                .implementation_send(NativeBinding::new(
                    vec![Codec::Value], Codec::Value, |cx| cx.argument(0),
                )),
        )?;
        Ok(())
    })?;
    let binding = PendingBinding::implementation_with_send(|sealed| {
        let variant = sealed.catalog()
            .type_reference(&path("packets", DefinitionKind::Enum, "Packet"))?
            .variant("Text")?;
        Ok(NativeBinding::new(vec![Codec::Value], Codec::Exact(string()),
            move |cx| cx.enum_argument_field(0, &variant, 0)))
    });
    module.trait_implementation_with(0, |_| Ok(TraitImplementation {
        receiver: concrete, interface: view.apply([])?, bounds: vec![], bindings: vec![],
    }.with_overrides([TraitOverride::new(text, binding)])))
}

fn collect(providers: &DeclarationCatalog) -> NativeResult<ModuleAssembly> {
    let mut set = ModuleSetBuilder::new(providers)?;
    set.add(ModuleDefinition::new(owner("packets"), packets))?;
    set.add(ModuleDefinition::new(owner("contracts"), contracts))?;
    set.finish()
}

fn main() -> NativeResult<()> {
    let assembly = collect(&DeclarationCatalog::default())?;
    let snapshot = assembly.declarations(); // No factory has run.
    assert_eq!(snapshot.modules().len(), 2);
    let modules = assembly.try_into_send()?.into_modules()?;
    assert_eq!(modules.len(), 2); // Prepared, not installed.
    Ok(())
}
```

For an application, call `collect(builder.declarations())`, then
`builder.install_all(assembly.into_modules()?)` and consume the engine builder with
`build()`. This example defines its own modules and uses the String scalar;
it does not need optional stdlib.
Once installed, the example supports the following Kagari operation:

```text
use demo::packets::Packet;
pub fn check() -> bool {
    val packet = Packet::new("hello");
    packet.as_view().text() == "hello"
        && Packet::byte_len("hello") == 5u64
        && Packet::identity(42) == 42
}
```

`as_view` does not invent interface evidence: sealing requires Packet's TextView
implementation. Its callback returns the concrete Packet; the ordinary linked
result adapter exposes the declared interface. A primitive selects a fixed runtime
kernel with validated codecs, not an arbitrary callback annotated as pure. Raw
`Codec::Value` bindings still obey the authored signature, handle and result checks.
The enum constructor returns immediately after allocation; another allocation or
synchronous script call would require rooting that new value first.

## Generic contracts, defaults and selected calls

Use `inherent_generic` for a local nominal generic receiver or `inherent_with` for
a structural receiver. These reuse the ordinary implementation lowerer and actual
impl/method binders. `FunctionDecl` has the same `configure`, `produces` and terminal
implementation family for complete free-function submissions. Configurations run
once, in insertion order, after fluent signature setters and `produces`, regardless
of where `.configure(...)` appeared in the chain.

For a nominal type, call `draft.reference_type(&owner, name)`: the owner supplies
kind and arity through its declaration, a forward `ModuleDefinition::with_type_header`,
or the selected provider catalog. Sealing checks the owner's headers against the
completed records, including unused headers. For an existing nominal declaration,
use `TypeRef::from_module` or `DeclarationCatalog::named_type`, then apply its type
arguments. The result uses the same declaration name without conversion; sealing
still checks the owner and dependencies. Do not guess a type's kind from its spelling.
Trait and member forward references are still incomplete promises; sealing checks
that they are fulfilled. `DraftMember::projection`/`bind` express associated outputs. `DraftMember::requirement` creates a `DraftCallableRequirement`;
`FunctionBuilder::requires_draft` submits that selected member call;
`bound_draft` expresses an admission bound. A bound alone is not a selected call.
Preserve requirement insertion order: distinct slots remain distinct even when
they describe the same obligation. A
[`NativeCallableRequirement`](../crates/kagari-types/src/language/operation.rs)
is symbolic member-call evidence, not a function pointer or runtime argument list:
its `arguments` are method type arguments; trait arguments belong to `interface`.

Admission bounds and selected calls have different owners. For example, a
library algorithm may require `T: Eq` while calling `PartialEq::eq`. An override
must declare the calls its own body uses rather than copying a default body's
requirements; inferred callback requirements cannot replace stronger admission
bounds. The [numeric reductions](spec/builtins.md#iteration-protocols)
require the source’s `Iterable::iter` and its cursor’s `Iterator::next` without
assuming a particular storage representation.

`define_trait_default` accepts a complete `MethodDefinition` or a
`DefaultDefinition` with explicit helper type arguments and proof facts. Runtime's
[shared default lowerer](../crates/kagari-runtime/src/native/builder/default_lowering.rs)
supplies the private Native helper's binders and associated-output substitution;
the trait method is Script and its complete ordinary call expression is retained in
`ModuleDecl.script_bodies`. There is no executable default-application recipe or
special HIR forwarding-call table. Do not author a second helper lowerer.
`TraitOverride::requires`, `produces` and `documentation` attach
implementation-specific facts/prose without redefining the trait signature.
That structured Script-helper route does not change authored `native fn` defaults:
those remain Native even when preparation uses a private template. Omitting a
method inherits its default; a signature-compatible explicit implementation wins
with its own body, and with its own binding if it is Native. The real impl/member binders are substituted before
existing proofs run.

[Trait impl ownership](../crates/kagari-types/src/ownership.rs) is package-based.
A package can implement its own trait. For a foreign trait, scan the receiver then
the trait arguments: there must be a local input type, with no uncovered impl
parameter before the first local type. Overlap, bounds, visibility and signatures
are checked separately. This applies to `From` and `TryFrom`, not inherent impls.
A Host source or destination is not disqualifying; a conversion returning a Host
value must still return a genuine handle.

A factory's `SealedPreparation::declaration()` names its exact binding target,
including lowered ordered requirements and concrete result. For trait defaults
that target is the sealed private template, while adapter preparation still uses
the authored method signature. Pair template-owned
`SelectedCall::from_declaration` tokens with
`NativeBinding::declared(sealed.declaration(), callback)` so their provenance is
retained. Do not borrow tokens from a different member or discover templates by
name/impl occurrence. Reusing a Rust algorithm does not merge binding identities:
each declaration retains its own checked target.

## Exports, documentation and storage

`export_path` supports forward canonical exports; sealing checks target existence,
namespace/category and duplicates through the ordinary export validator. A path
being interned does not establish a provider. `dependency` records an actual
module-level requirement, including empty providers; it rejects self-dependencies
and sealing rejects absent owners. Do not add dependencies merely because a
facade shares a name with another module. The optional standard prelude is
[authored source](../library/std/std/prelude.kgr), not a
Runtime assembly recipe.

Attach prose at the declaration owner: fluent `documentation`, module
`documentation`, or `document(local_id, markdown)` for local types/members.
Trait implementation docs inherit actual member docs unless explicitly overridden.
Aliases preserve canonical identity and documentation. Runtime prose does not
replace the docs on authored source declarations.

A String or range constructor record (`define_constructor`) must match its canonical
owner, name and declared shape. It cannot confer builtin identity or native storage
on another declaration. For
`TypeDefKind::NativeStorage`, `bind_storage` must match the local layout and generic
parameters exactly. Payload tracing, scoped host borrowing and runtime ownership
remain mandatory; assembly is not a route to unrestricted Rust references.

Advanced payload implementations supply
`NativePayload::charge(&self) -> NativeResult<HeapCharge>`, not `units()`.
Use `HeapCharge` from `kagari_runtime::resource`: logical units exclude the heap
identity, and retained bytes cover exclusively owned indirect backing, such as a
byte vector's capacity. Do not add the payload's shallow Rust size: preparation
adds the erased Box size exactly once. Do not charge referenced GC objects, shared
metadata or external host resources. Label capacity-based estimates and excluded
unobservable allocations; these numbers are GC pressure, not exact allocator/RSS
measurements or quotas.

Preparation samples the side-effect-free, non-reentrant callback once. The runtime
records the result, updates it through checked storage mutations and releases it
without calling the provider during sweep or take. A provider must not change
installed units or resize attributed backing through interior mutability. Prefer
the fixed-data or managed storage capabilities when they fit; a custom payload
charge does not grant arbitrary editing. See the
[host accounting contract](spec/host-interop.md#native-payload-accounting) and
[runtime coverage](spec/runtime.md#gc-heap).

## Registering Host fields

Declare each field with its Kagari type, visibility, and `val` or `var` access.
For a local Host type, `ModuleBuilder::define_host_field(owner, "hp")` identifies
one declared field; `bind_host_field(&field, binding)` supplies its callbacks.
For checked-source registration, pass the same exact field identity and binding
in `HostRegistrations::fields`. `HostFieldBinding::new(getter)` provides a getter;
for a `var` field use `.with_setter(prepare)` to return a `PreparedHostFieldWrite`.
Installation rejects missing, surplus, duplicate, foreign, and schema-mismatched
bindings. A source-free program must resolve each demanded field to its exact
installed schema and binding before execution.

A setter holds a unique loan and prepares only the new value; it does not call
the getter. For a nested Rust-owned update or an atomic increment, register an
ordinary Host method rather than exposing an interior reference. A getter that
returns another independently registered Host handle can be followed by an
ordinary access to that handle's fields. See the
[Host field contract](spec/host-interop.md#host-field-registration).

## Analysis and declaration presentation

Source checking and declaration export use authored `.kgr`, not Runtime
registration records. The compiler checks provider documents in the selected
source closure. The editor checks exported copies under its own
`PackageEnvironment`, alongside project and bundled core/alloc documents. Both
supply HIR a complete snapshot and retain the matching AST and source ranges;
neither gets callback or binding authority from text. A `std` re-export preserves the
original declaration and documentation. Under the split, only `library/core` supplies
modules in `kagari-core` and `kagari-alloc`; author extensions in your own package.

An external Host handle is declared as `pub host struct Player;` or, for example,
`pub host struct Player { pub var hp: i32 }`. These forms describe the handle
category, not its storage or borrow policy. `pub native struct Player;` instead
declares a managed native type, even if a Rust adapter takes a loan. A source-only
editor can check `player.hp` against the field-bearing declaration; executable
admission still needs a matching schema, even for a fieldless Host type. Supply
it through `HostRegistrations`; field operations additionally need the matching
path. Opaque receiver loans belong to
registered bindings, not to HIR method selection.

Keep complete Script bodies and defaults in the provider documents. Genuine Native
defaults remain `native fn` declarations. Structured Runtime registration can retain
a canonical `ScriptExpr` for independent authentication of a claimed inherited
body; it does not replace the authored body. Likewise, an independently installed
trait pin is checked by Runtime, not passed to the compiler as an extra dependency.
See [checked executable contracts](spec/standard-declarations.md#checked-executable-contracts)
and [Host trait contracts](spec/host-interop.md#interaction-with-traits).

Package aliases select canonical package owners in each importing package's scope.
An alias does not open private declarations or, by itself, make trait impls
participate. Replay needs the complete frozen source snapshot (including bundled
documents and effective package scopes) and the original query settings.

To publish a complete authored `&[ModuleDecl]` where the project's editor will
find it, call `kagari::declaration_export::export_project_declarations(&modules, manifest_path)`.
Pass the path to `Kagari.toml`, not its parent directory. The exporter checks
syntax and layout, then copies the exact text; it does not rewrite import names,
resolve dependencies or prepare bindings.

The exporter and the language server resolve the same directory relative to the
manifest: top-level `declarations_dir`, or `target/kagari/declarations` if the key
is absent. A missing or invalid manifest is an error, not a request for the
default. Export does not resolve the project graph or read project sources. Use
`export_declarations(&modules, output_dir)` when you want to choose a directory
without a manifest. In either case, use a dedicated directory and a single writer:
export replaces the complete set with only the batch you pass, and a write error
does not roll back. Installing stdlib does not export it. If the editor needs stdlib
and your API, combine the chosen authored standard declarations, including the
official `std::prelude`, with your business declarations in one call. A second call
with just business declarations would remove the standard exports. The editor
[selects the prelude by published module identity](spec/packages.md#editor-declaration-exports),
not by a flag or by finding an unrelated `prelude.kgr`.

**Export from `build.rs`.** The Host owns the trigger; engine construction and
script compilation do not export files. Make the source-enabled SDK and your shared
declarations crate available to the Host's build script as build dependencies.
For a `Kagari.toml` next to the Host crate's `Cargo.toml`, the build script can use
this pattern (`host_api::declarations` represents your shared function returning
`Vec<kagari::declaration_export::ModuleDecl>`):

```rust
use kagari::declaration_export::export_project_declarations;
use std::{env, error::Error, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let crate_dir = env::var_os("CARGO_MANIFEST_DIR").ok_or("missing CARGO_MANIFEST_DIR")?;
    let manifest = PathBuf::from(crate_dir).join("Kagari.toml");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let modules = host_api::declarations()?;
    export_project_declarations(&modules, manifest)?;
    Ok(())
}
```

Adjust the join if the Kagari project lives elsewhere; `CARGO_MANIFEST_DIR` names
this Cargo package, not necessarily the workspace root. Once you emit rerun
directives, Cargo no longer scans the whole package for input changes. Emit
`rerun-if-changed` for each additional file the script reads to produce declarations
and `rerun-if-env-changed` for external environment variables that affect them.
Cargo tracks the build script and its Rust build dependencies separately. Track
inputs, not the exported tree: an unchanged `cargo build` need not run the script
or recreate deleted output. Use an explicit export task for on-demand regeneration.

The [SDK example](../crates/kagari/examples/export_declarations.rs) takes an export
mode followed by an optional manifest path (default: `Kagari.toml` in the working
directory). `initial` exports `acme-game::api::number`; `verify-no-export` takes no
path and compiles and runs against the same authored declaration without exporting. With
`game = { package = "acme-game", host = "acme-game" }` in the project manifest,
the editor resolves `game::api::number()` and navigates to `acme-game/api.kgr`.
If the exported `shop` document uses `items::api::Token` from `inventory`, configure
`[declaration_imports."shop"]` with `items = "inventory"` for the editor. The
exporter takes no alias table, and neither the directory name nor the target
package grants the alias. Editors with dynamic watched-file registration pick up
the first export and later rebuilds automatically; otherwise request
`kagari/refreshDeclarations`. See [editor configuration](spec/packages.md#editor-declaration-exports)
and the [export contract](spec/standard-declarations.md#engine-source-presentation).

### Private core Native bindings

`core::ops` and `core::result` own the private declarations for range endpoint
projection and `Result` error-origin transfer. There is no second registered
owner or duplicate HIR signature source. For example, HIR checks
`range_bound(self, false)` by the ordinary private declaration, and the compiler
records its applied signature and dependency. The same verified contract is used
when loading a compiled artifact without source.

The existing private `FoundationNative` path is unchanged by the split. The loader
selects the Runtime-owned binding by canonical declaration identity,
not by a function spelling in a script call or a product-supplied intrinsic flag.
It compares the declaration to the fixed implementation contract. Portable
verification checks exact call slots, declaring-module authorization and the
reporting `Result` shape for origin transfer. Normal Native registration cannot
replace these entries. The Rust implementations use protected value/scoped type
views, and the Native boundary owns result publication.

## The standard bundle and runtime boundaries

Engine and Runtime constructors start with the [built-in core/alloc bindings](spec/standard-declarations.md#core-image-and-bindings)
and no optional Native providers. A source-enabled builder exposes verified core
declarations before optional installation. To add collections and extended math,
enable the SDK's `stdlib` feature:

```rust
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let mut builder = kagari::engine::KagariEngine::builder()?;
builder.install_standard_library(None, &Default::default())?;
let engine = builder.build()?;
let mut runtime = engine.runtime(Default::default());
# Ok(())
# }
```

Supply `Some(kagari_stdlib::io::bindings(write))` only if the host offers output.
For a manifest-free batch that adds its own providers, use
`install_standard_and_providers`. Their names still require package edges.
A frontend-free host that wants std uses `kagari_stdlib::portable::installation`
with the separate std provider image and matching Rust callbacks. Neither library
image uses the application artifact as declaration authority. For example, trim
is an inherent `alloc::string::String` method and needs no optional installation;
`x.sin()` needs std and `FloatMath` in scope via `std::prelude` or an explicit
`use std::math::FloatMath;`. Missing or mismatched bindings fail admission.

For independent structured Runtime modules, use
`DeclarationCatalog::default().with_builtin_core(&cancel)` from
[`kagari_runtime::native::catalog`](../crates/kagari-runtime/src/native/catalog.rs).
It adds verified core/alloc contracts without stdlib, without supplying source and
without installing anything on a Runtime. For checked source installation, enrich
only the authoring/configuration view; pass just the batch's own catalog to
`NativeInstallation::prepare_checked_source`, which adds the built-ins itself and
rejects any batch that claims core or alloc module ownership, even with a verified
origin. Signatures and prose live in authored
documents; Rust adapters do not redeclare them.

Native callbacks capture immutable symbolic handles from the supplied sealed
catalog, not global lookup services or runtime-local roots/layouts. Per-runtime
loading/invocation still validates handles, generations, codecs, declared access,
selected-call proofs and concrete results. Shared registration is not a shared
script heap. Ordinary script/native callback calls select current implementations
through checked installation routes; created closures/Futures and admitted
computations retain exact bodies. Registration preserves frozen declarations, local
static-initializer bindings, executable verification and retained demands; unknown
native reentry does not impose a global body freeze. Callback roots, scoped borrows,
reentry and cancellation checks still apply. See [publication contracts](spec/module-activation.md).

Structured assembly methods take no caller cancellation token. Authored provider
installation accepts a token for cooperative checks, but factory Rust work is not
automatically preempted. At execution time cancellation remains
cooperative: long callback loops must use `NativeCall::poll()` and keep existing
native helpers' polling, rooting and cleanup behavior. Cancellation/traps retain
completed script and host effects; neither registration nor cancellation promises
rollback of those effects. See [execution](spec/execution.md) for execution policy.

### Registering operations in a bundled module

A module registers operations and storage together in `NativeModule`. The
[Std installer](../crates/kagari-stdlib/src/source.rs) assigns the module
identity. The independently checked declaration remains authoritative for
both source preparation and portable linking.

- [Math](../crates/kagari-stdlib/src/math.rs) registers
  `m.function("gcd", integer::gcd)` and `m.method(header, "lerp", lerp_f64)`.
  Scalar parameters and the return encoding follow the Rust signature.
  External providers can use `HostPackage::bind_scalar` with a sealed declaration.
- [Vec](../crates/kagari-stdlib/src/collections/vec/sort.rs) uses
  `GenericAdapter::plain` with explicit element and callback relationships.
  `cx.callback_arg(1)?` resolves the comparator once. Each call checks the
  arguments and returns a scoped `Ordering`. Only the actual comparator
  reenters script.
- [JSON](../crates/kagari-stdlib/src/json.rs) uses
  `GenericAdapter::configured` to capture installation byte limits.
  `with_nominals` lists the nested carriers the provider needs. Linking
  checks their reachability from the exact signature. For example, parsing
  reaches `JsonValue` through `Result` while writing receives it directly.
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
