# Native declarations and library modules

A Script definition has a Kagari body. A Native declaration describes an external
implementation; its signature does not grant permission to call Rust. Execution
requires a matching binding, supplied by Runtime for core/alloc or explicitly
installed for optional and application providers. Neither route infers a Kagari
API from a Rust signature or needs a separate binary declaration format.

See the [core/alloc/std review](../review.md#core-alloc-and-std-library-boundary)
for the split's rationale and validation status.

The compiler checks project, bundled and captured provider source. The editor
checks the same Kagari surface using project, bundled and exported documents. Both
supply HIR a complete `SourceSnapshot` with one effective `PackageEnvironment`
assembled outside HIR. Neither analysis installs implementations;
Runtime checks executable requirements against its own bindings and storage descriptors.
[Architecture](../architecture.md#unified-library-registration) defines the owners.
The [native registration guide](../native-registration.md) explains the authoring
lifecycle, Local/Send preparation and a complete multi-owner fluent example.

## Ownership and installation

Normal source analysis includes the [packaged modules](../../library/core/)
without installing anything. `library/core` alone defines `kagari-core` and
`kagari-alloc`, including language traits, `Option`/`Result`, ranges, scalar
operations, array protocols and task APIs. Their Script bodies compile through
the ordinary pipeline. `alloc::string` owns `String`, its `Default` impl and
inherent methods such as `trim`. Array literals construct builtin fixed-length
arrays independently of library declarations. `library/std` supplies only
`kagari-std`: checked facades, collection interfaces, `std::math::FloatMath`, the
prelude and separately selected `std::io`.
Concrete Vec/HashMap/HashSet providers are not currently supplied by the bundle;
their restoration belongs to the separate NC collection work. References below
to collection algorithms/storage describe retained interfaces and execution
constraints, not an available default concrete collection provider.
HIR checks the canonical source declarations against the compiler's language-role requirements. Installation remains independent of syntax/HIR.
Each declaration has one canonical core/alloc/std owner; checked `std` re-exports
retain its definition identity. Native modules carry public alias targets.
Sealing checks those targets against the supplied catalog: an authored owner
is verified declaration evidence, not an installed module.
Authored export aliases use `(NameNamespace, spelling)` keys, allowing Type and
Value aliases with the same spelling. Validation checks category agreement with
the canonical target and rejects duplicates within one category. The supported
portable aliases remain traits, registered types and enum variants. Canonical
definition identities and native symbol uniqueness are independent of spelling.
The [namespace and prelude inventory](builtins.md#namespaces-and-prelude) defines
public paths and default name visibility.

Map/Set interfaces do not prescribe storage or traversal order. They do not imply
an installed HashMap/HashSet implementation. NC concrete collection restoration
is deferred; LinkedHashMap/LinkedHashSet and other additional containers are not
part of the current bundle either.

Runtime starts with its built-in core/alloc bindings and no optional providers.
Core/alloc Native calls need no caller-installed stdlib. A source-enabled engine
builder exposes verified core contracts in `declarations()` before optional
installation. To request stdlib, enable the SDK's `stdlib` feature and call
`builder.install_standard_library(output, cancel)`. The [authored std sources](../../library/std/)
enter ordinary analysis; separate registration seals the matching Rust adapters.
A frontend-free host can use `kagari_stdlib::portable::installation` to prepare the
optional std installation from its verified std provider image independently of
the application artifact. The SDK `stdlib` feature implies `source`; a frontend-free
host that needs std depends on `kagari-stdlib` directly. `None` omits `std::io` on
both routes; `Some(kagari_stdlib::io::bindings(write))` supplies a host sink.

Explicit Runtime-only module registration installs only the completed
`NativeModule` values supplied by the caller. `install`/`install_all` are atomic, and the SDK's `build`
consumes the builder. `builder.declarations()` provides an execution-authoring
catalog, not a source input. A module carries portable contracts and separate Rust
entries/storage descriptors. Duplicate owners, missing dependencies, conflicting
bindings and mismatched contracts reject. To author independent Runtime modules
without a frontend or stdlib, use
`DeclarationCatalog::default().with_builtin_core(&cancel)`. It adds verified
core/alloc declaration contracts without supplying source or modifying a Runtime.
For checked source providers that enriched view is for configuration only; the
installation takes the batch's own catalog and adds the built-ins independently.
A verified origin does not authorize an outside batch to claim ownership of any
core or alloc module. Optional std evidence comes from its separate verified provider image.

`ModuleBuilder::from_declaration` uses structured `ModuleDecl` records from
`kagari_types` with the explicitly supplied providers. `declared_function(name)` selects a free function;
`declared_method(implementation, name)` selects a member using its position in that
declaration's implementation list. Both return the same binding token for `bind`.
Missing implementation/member selections reject immediately, and `finish` rejects
missing callbacks. The declaration remains the signature and identity authority.

Package names selected by the import environment resolve to their unique physical
root module when present. Packages supplied only through child modules use an implicit
namespace prefix; supplied children populate a unique parent's namespace only where
no explicit declaration already owns that name. The importing package's
[scope](../../crates/kagari-source/src/package.rs) supplies aliases independently
of HIR nodes; package IDs alone create no aliases. All routes retain ordinary
member visibility, ambiguity and selected-exposure checks; a dependency is not
private-path access.

[`core::future::Future<T>`](../../library/core/core/future.kgr) is the canonical
single-drive native storage type, with one invariant output parameter. Core
source owns the declaration and Runtime owns its storage binding. Basic `async`
and `.await` require no optional standard library. The optional `std::future`
facade and its prelude re-export the same declaration; without them, import
`core::future::Future` if spelling the type explicitly. There is no public
constructor or trait-based await protocol. Typed
`bind` with `Async<A>` selects this checked storage role;
ordinary invocation captures values and first await submits the operation. Source
async callables construct the same Future role with private script resume state;
both producers support encoded wait/resume.
`ModuleBuilder::bind_storage` binds a separately authored local type declaration
to its Rust storage descriptor, validating exact declaration/layout agreement and
rejecting duplicate or foreign bindings. Compiler declarations contain no Rust
factory, payload or completion endpoint.

The authored `core::iter::Iterator` trait owns the fixed-signature cursor
defaults. The blanket `core::iter::IteratorExt` trait supplies generic
combinators, including mapping, paired traversal and typed reductions.

These interface declarations do not restore a concrete collection constructor.
For example, a scalar-only program needs no stdlib to use a core integer policy:

```kagari
fn main() -> i32 {
    val value = 40i32;
    value.wrapping_add(2)
}
```

The iterator combinators do not depend on the deferred List edit algorithms.
`IteratorExt::map<U>` accepts `fn(Self::Item) -> U` and returns
`core::iter::MapIterator<Self::Item, U>`. Filter, take, filter_map, skip,
enumerate, zip and chain return element-only adapters in the same module; the full signatures and consumption rules are in
[builtins](builtins.md#iteration-protocols). `Iterable::iter` returns the ordinary
`Iterator<Item = Self::Item>` interface: a collection or generic iterable calls
`iter().map(f)`, while a cursor uses `map(f)` directly. A concrete cursor needs
an explicit `Iterable` impl to be used directly as an iterable. Core's identity
impl on the applied `Iterator` interface preserves the current cursor progress.
`collect`, `sum` and `product` pass that interface to the selected destination's
`FromIterator`, `Sum` or `Product` implementation. Native numeric reductions
select both the source's `iter` and `next` on its returned interface; source-free
verification checks both callbacks. `fold` consumes one cursor in source order
and returns its initial accumulator on empty input. Concrete collection cursors
remain responsible for rejecting stale reads after structural writes.

String and the numeric scalars also supply finite inherent methods; see the
[String surface](builtins.md#primitive-operations-and-formatting) and
[numeric inventory](builtins.md#numeric-scalar-methods). Predecessor APIs
outside the accepted surface, including parse conveniences, enum combinators,
snapshots, windows, grouping and set algebra, remain withdrawn. They are not
compatibility requirements. New libraries may implement such APIs through ordinary
registrations.

### Core image and bindings

[`crates/kagari-core-image/core.kbc`](../../crates/kagari-core-image/core.kbc) and
[`crates/kagari-core-image/core.map`](../../crates/kagari-core-image/core.map)
are paired build products of the same checked `library/core` source. The compiler
checks authored declarations against callback-free evidence from the verified
image. Runtime uses that same image, checks the selector map's image fingerprint,
and matches Rust adapters to exact canonical Native declaration identities. A
bundled adapter's Host policy and ordered callable requirements must equal the
image's declarations before any adapter factory runs.
Storage descriptors are checked against the image's declarations. Missing, extra,
duplicate or mismatched owners, targets or bindings reject before publication.
Neither a name match nor application-provided bytes can authorize a built-in entry.
The [registration guide](../native-registration.md#regenerate-the-bundled-images)
owns the regeneration and freshness-check workflow.

Bootstrap and application linking use normal declaration, storage, callable and
access validation; the image does not grant a bypass. Runtime does not depend on
`.kgr` source, HIR, the compiler or stdlib to consume it. The existing private
`FoundationNative` mechanism for range endpoint and Result-origin helpers is
unchanged; ordinary core/alloc bindings do not become private intrinsics.

### Numeric declaration boundary

Canonical `core::num` owns integer-policy and width-matched float utility
declarations. Optional `std::math::FloatMath` owns the extended-math contract,
implemented for `f32` and `f64` and available through the selected std prelude or
an explicit import. Each concrete receiver has its own checked method target,
including exact argument and result types; static `f32::from_bits(u32)` and
`f64::from_bits(u64)` are ordinary associated functions, not receiver methods or
numeric casts. The [numeric inventory](builtins.md#numeric-scalar-methods) owns
signatures and [value semantics](value-semantics.md#floating-point-utilities-and-math)
owns exceptional values, power guards and precision.

Authored scalar declarations feed checked Native imports. The verified core image
supplies executable core contracts; the corresponding std contracts and adapters
are optional. Both use ordinary checked Native calls, not names recognized
specially by compiler or VM loops. Integer
checked results use the pinned standard `Option<T>`; overflowing results use
`(T, bool)` with the normal managed-result/root handoff. Float scalar codecs retain
the declared width and exact bit transport; this does not guarantee arithmetic NaN
payloads. Invalid float clamp bounds produce `ScriptTrap` after normal argument
admission, not a host panic; malformed native signatures/carriers still fail the
usual validation boundary.

No parallel free-function math namespace, compatibility aliases, associated-constant
authoring path or native-call const evaluator is introduced. Existing constants,
scalar const evaluation and backend admission remain unchanged; calling a registered
numeric method is not evidence of JIT/native execution.

## Explicit registration

With [authored source providers](embedding-api.md#authored-source-providers),
`.kgr` owns the signatures and Rust associates adapters with `NativeTarget`
selectors, without module-builder handles. The SDK validates a complete provider
batch and prepares one `NativeInstallation`. That builder cannot also install
structured modules.

The structured APIs produce checked `NativeModule` values for Runtime installation
only; they cannot supply declarations for source compilation.
`ModuleBuilder` uses already available explicit providers; module-owned assembly
collects same-batch contracts before preparing implementations. No route infers a
Kagari declaration from a Rust callback.

### Module-owned assembly

`ModuleDefinition` contains one canonical owner and one consumed recipe.
`ModuleSetBuilder` retains the explicitly supplied provider catalog;
its owner-scoped `ModuleDraft` records complete declarations, docs, exports,
storage and deferred bindings. `finish()` runs recipes and seals semantic facts
without invoking adapter factories. Duplicate/external owners, unfulfilled forward
references, invalid owners/categories/binders, unsupported exports and missing
binding/storage coverage reject rather than producing weaker declaration-only data.

`MethodDecl` and `FunctionDecl` use fluent `configure`, `produces`, documentation
and implementation terminals. `configure` uses the ordinary `FunctionBuilder`;
`produces` requires a checked concrete implementation of the declared interface
result. Generic inherent groups, trait defaults and implementation overrides reuse
runtime's shared semantic lowerers. Override facts retain requirement slot order
and are substituted under actual implementation/member binders.

`DeclarationSnapshot` independently retains immutable declarations and the sealed
catalog, with no pending factories. `ModuleAssembly::into_modules()` consumes
preparation once, returning all modules or an error without installation. Factories
receive `SealedPreparation` for their exact target and catalog. Preparation failure
drops completed candidates and unexecuted factories, not retained snapshots, and
does not undo external Rust side effects. Ordinary assembly does not catch panics.

Local implementation terminals impose no additional `Send` bound. Explicit
`implementation_send` / `implementation_with_send` terminals allow
`try_into_send()` to move sealed pending work without invoking it. Configuration
remains local; final callbacks retain their existing thread-safety requirements.
See [the guide](../native-registration.md#local-versus-transferable-pending-work) for
transfer, reentry and failure boundaries, and its
[runtime boundaries](../native-registration.md#the-standard-bundle-and-runtime-boundaries)
for cooperative cancellation and generation-pinned handles.

### Immediate module builders

`ModuleBuilder` owns a module's declarations. `FunctionBuilder` introduces fresh
Kagari generic parameters, parameter/result types, bounds and selected callable
requirements. `TypeBuilder` declares a nominal native type and its storage.
`implement` introduces scoped implementation parameters; `inherent_impl` and
`trait_impl` declare the appropriate method groups. Native implementations
reference complete checked trait contracts instead of redeclaring them.
Generic and associated bounds contain ordinary applied trait records, including
their exact identities, arguments and associated outputs; there is no separate
builtin-constraint variant. Bound normalization preserves complete applications
and canonical identity order, and declaration/loading checks still enforce trait
kind, arity, member ownership and binder scope. Source operators use the same
[operation-specific bounds](traits.md#operation-specific-bounds).

A bound is not a callable dependency. For example, a hash key requires Eq + Hash,
while a selected equality callback names PartialEq::eq. Native declarations keep
both the admission requirement and the exact concrete executable dependency.
Runtime invokes the checked application without trait lookup.

Collection interfaces use ordinary methods and parent traits. There is no
storage-access marker on trait declarations. Installed implementations can supply
protocols for nominal interface values under the [package orphan rule](traits.md#coherence-guidance).
The standard library explicitly implements bounded
Debug for its six collection interfaces, without PartialEq, Eq or Hash.
`Interface::debug_preview` supplies bounded formatting. Content helpers compare
through selected element/key protocols; boxing never forwards a hidden receiver's
equality. These operations grant no storage layout or writable methods. Concrete host
Map/Set access descriptors remain checked at their independent storage boundary.

`ModuleBuilder::define_enum` authors an ordinary managed nominal enum rather than
an opaque Rust storage object. Its `EnumBuilder` declares type parameters and unit
or tuple-payload variants, exposes `self_type()` for recursive payloads, and
validates the completed declaration before publishing it into the module's
authoring providers. `finish()` returns the same `TypeRef` handle used by generic
implementation builders; `apply` produces `Ty::Enum` for an enum declaration.
`TypeRef::variant` returns an owner-qualified `VariantRef`, not a raw discriminant.
Enum and variant documentation use `documentation` and `variant_documentation`.
Module completion checks the referenced enum providers and generic applications;
installation rejects absent or conflicting dependencies atomically.
These are executable nominal enum contracts. Only authored enum declarations
are lowered to HIR.
Native functions obtain scoped applied types through
`NativeCall::result_type_argument` or `argument_type_argument`.
`allocate_enum(&applied, &variant, fields)` checks the installed nominal owner,
variant membership, substituted payload types and live heap handles before
allocation. `enum_argument_is` and `enum_argument_field` inspect rooted arguments
through those same pinned layouts; wrong variants and payload indices fail.
Enum codecs use managed Values while the declared native signature retains the
exact nominal type. Root newly allocated Values before further allocation or
synchronous reentry. Generic native enum templates travel in checked executable
layouts, so artifact-only hosts use these APIs without source analysis.

For example, a scalar application entry can be declared and bound as follows:

```rust
use kagari_runtime::native::{
    binding::NativeResult,
    builder::ModuleBuilder,
    context::NativeCall,
    declarations::FunctionDecl,
    module::NativeModule,
    types::Type,
};

fn module(providers: &kagari_runtime::native::catalog::DeclarationCatalog) -> NativeResult<NativeModule> {
    let mut module = ModuleBuilder::new("demo::numbers", providers)?;
    let maximum = module.define_function(FunctionDecl::new("maximum"))?;
    module.function(&maximum, |function| {
        function.parameter("left", Type::i32())?;
        function.parameter("right", Type::i32())?;
        function.returns(Type::i32())?;
        Ok(())
    })?;
    module.bind(maximum, |_cx: &mut NativeCall<'_>, left: i32, right: i32| -> NativeResult<i32> {
        Ok(left.max(right))
    })?;
    module.finish()
}
```

`bind` accepts an explicit raw/primitive binding, a flat call-context entry or
an owned typed callback. Adapter selection retains the authored Kagari signature;
all forms use its binding validator and contextual entries check each concrete
application before conversion effects. Rust definitions never infer Kagari
traits, impls or generic constraints.

Registration checks ownership, generic scope, complete trait method coverage,
substituted signatures and storage compatibility before publishing a module.
Unbound functions, foreign declaration handles and incompatible Rust conversions
are rejected. The application fixture at
[native provider](../../crates/kagari/tests/support/native_provider.rs) demonstrates a generic
factory and a non-sequence object with an inherent method and retained callback.

Documentation registration preserves complete Markdown, blank paragraphs and
fenced examples. `ModuleBuilder::documentation`, `TraitBuilder::documentation`
and `TypeBuilder::documentation` set their overviews. `FunctionDecl::documentation`
and `MethodDecl::documentation` attach item/member documentation.
`TraitBuilder::associated_type_documentation` checks the declared member name.
Trait implementations inherit the provider's method docs across module boundaries;
`MethodsBuilder::documentation(name, text)` overrides a particular implementation.
Finished `ModuleDecl` records retain module and member documentation independently
of executable signatures and contract matching.

## Declaration analysis inputs

Each logical module is backed by authored text: project and captured provider
source for compilation, project and exported `.kgr` for editing, and bundled
core/alloc for both. With optional stdlib, analysis uses its authored provider
documents too. One `PackageEnvironment` accompanies the request and selects
importer-package bindings; it is not a metadata sidecar in the export tree.
Competing source owners are not merged, and ordinary request documents cannot
replace bundled owners.

Every lowered module retains its source and every file-level analysis exposes its
matching logical AST. The module source map retains declaration ranges and optional
written name-token ranges; collected declarations carry a `FileSpan` in the owning
physical revision, including virtual bundled documents. Inline modules retain the
physical parse and offsets. Recovered nodes need not have a written name token. Executable evidence is supplied separately at admission, never
as a replacement for source declarations. Portable Native references to exact
types still require reachable, accessible declarations of the right kind and arity.

### Explicit Native syntax and fields

The [ordinary grammar](syntax.md#native-declarations) and static rules govern
authored Native and Host declarations. Source declares the interface, not an
installed Rust implementation. This example supplies declarations, not
executable bindings:

```kagari
pub native struct Counter<T> {
    pub var value: T,
    pub val child: Child,
}

pub native struct Child;

pub native fn echo<T>(value: T) -> T;

trait Read {
    fn read(self) -> i32;
    fn answer(self) -> i32 {
        42
    }
}

impl Counter<i32> {
    pub native fn new(value: i32) -> Counter<i32>;
}

impl Read for Counter<i32> {
    native fn read(self) -> i32;
}
```

`native fn` ends in `;`, never a Script block. This applies to free functions,
instance methods (`self`) and associated functions (no `self`); generics, bounds
and ordinary impl/trait rules still apply. `native struct Name;` declares a
fieldless managed native type, while `native struct Name { ... }` declares its
fields. Both are nominal types, not aliases. `host struct Name;` declares an
external Host handle, and `host struct Name { ... }` can declare its fields.
Both kinds reuse ordinary field attributes, visibility and `var`/`val`. The
parser accepts the same header clauses for both, but declaration analysis rejects
type parameters on Host declarations. The Host category persists through imports,
signatures and field results without changing runtime behavior or installation
requirements.

Builtin `String` and Range constructors also use `DefinitionKind::NativeType`, but
have reserved canonical identities. Their portable forms are
`Ty::Builtin(BuiltinType::String)` and `Ty::Range`, respectively. A raw
`Ty::NativeObject` that names any of these reserved identities is invalid.

Function implementation kinds are **Required**, **Script** and **Native**.
`Read.read` is Required; `Read.answer` is a complete Script default; the impl's
`read` is Native. Script definitions, including embedded library source, retain
all fields, bodies and defaults: do not replace them with signatures, empty bodies
or synthetic implementations. Default authoring can use ordinary Script methods
calling private Native helpers, not executable default recipes. Helper references are module-qualified so same-named parameters do
not capture them. An authored `native fn` trait default remains Native; it is
not rewritten into a Script forwarding method. Runtime may prepare its Rust
adapter against a private template, but the checked member and executable
contract retain the authored default's identity. An impl that omits the method
inherits that binding. An explicit Native override has its own binding and takes
precedence; an explicit Script override needs no Native binding.

For independent executable authentication, a Runtime-only trait impl can record an
ordinary Script member with
`with_script_method`. At seal time its builder describes the expression; it is
not a Rust callback at execution. For `<D as From<S>>::from(self)`, `trait_call`
names the qualified static member, type receiver `D` and applied trait `From<S>`;
`parameter(0)` supplies the value `self`. Impl binders `S` and `D` belong to the
impl, not the method. The Runtime expression is a contract, not a source input.

Native and Script fields share ownership, type, visibility and writeability
checking. For `counter: Counter<i32>`, `counter.value = 1` type-checks, while
`counter.value = false` does not. `val child` forbids rebinding that slot; reading
it returns an ordinary Child object handle.
It does not freeze the referent: if `Child` declares `var hp: i32`, then
`counter.child.hp = 1` writes `hp`, not `child`. If `hp` is `val`, the write is
invalid regardless of the prefix. Scalar reads copy the scalar value.

Authored Host fields yield checked field IDs and result types on expressions
and assignment targets. These facts
do not depend on a registered path. Executable lowering must match the root and
ordered field IDs to a unique registered path with the checked types and enough
access. A type-correct write can therefore fail lowering. At execution, a
readonly view still cannot authorize a write through it.

The standard library does not provide script reference wrapper constructors.
User declarations named `Ref` or `RefMut` follow ordinary type application rules
and receive no special borrowing, projection or conversion behavior.

### Source-visible declarations and executable evidence

Authored source supplies nominal identities, field types and `val`/`var`, trait
and impl signatures, bounds, associated outputs and complete Script bodies.
Export preserves the text, including re-exports; the importing environment still
determines which accessible declarations those paths resolve to.

[Provider projection](../../crates/kagari-sema/src/compile_input/provider.rs)
rejects `:` bounds on the Host declaration itself and any checked bounds from
its `where` clause. For example, even if `host struct Player: Marker;` passes
declaration analysis, it cannot be projected into a provider record.

A document containing `pub host struct Player;` is enough to type-check a
client. It is not a schema: executable admission reports `MissingHostSchema` if
there is no checked schema for that owner, even if `Player` has no fields and the
program makes no Host calls. Install the matching schema through `HostRegistrations`
for the authored provider. The schema must agree with the checked field order, types,
visibility and mutability; field operations still require matching paths.
Source-free loading checks the program's requirements against the installation,
not the exported text.

A managed native type declared as `native struct Task<T>;` instead requires
matching Native storage evidence. `bind_storage` associates its checked
declaration with a Runtime storage descriptor. `TaskScope` remains a host-created capability with managed
Native storage, not a Host object schema. Source checking neither allocates a
scope nor grants authority to do so.

Rust storage, Host schemas and paths, receiver loans, call policies, the ordered
operations invoked by a Native body and its concrete interface result are not
annotations on an editor document. Registered callable requirements name the
receiver, applied trait, member and method arguments; slot order and duplicates
matter. A generic bound alone does not select such an operation. `bind_contract`
adds those facts to the checked signature, and Runtime validates them before
preparing the binding. The contract must agree with declarations, binders, bounds
and associated outputs, including obligations on `Self`.
An editor sees the callable’s declared Kagari signature, not a proof about the
unavailable Rust body. [Executable contracts](#checked-executable-contracts)
are validated independently.

String and range constructors require the exact canonical definition and a public,
unbounded, fieldless Native declaration with the required arity. Another declaration
owner cannot acquire this interpretation.
[Reserved language roles](../../crates/kagari-sema/src/language/items.rs) require their
canonical owners and independent visibility/binder/parent/member-shape checks,
uniqueness and completeness, not an origin-granted foundation privilege. The canonical
`TryFrom` relationship selects the declared forward member, its associated `Error`
and the canonical `Result` constructor. A validated custom conversion designation
is not an orphan exemption and does not redirect ordinary trait calls or change
their result type.

One [`PackageEnvironment`](../../crates/kagari-source/src/package.rs) carries
importer-package aliases and any selected prelude module in the complete
`SourceSnapshot`. Inline and separate physical modules use their owning package's
scope. The solver publishes `ModuleImportFacts.scope` as the settled module name
table. Public names from an accessible selected prelude enter the implicit tier.
Replay uses the frozen complete snapshot, including bundled, project and provider
source and its effective scopes, with the original analysis settings.

## Engine source presentation

With the SDK `source` feature, pass authored `&[ModuleDecl]` to
`kagari::declaration_export::export_project_declarations(&modules, manifest_path)`.
[`declaration_export::ModuleDecl`](../../crates/kagari/src/declaration_export.rs)
pairs a canonical `ModuleIdentity` with exact source text; `from_source` validates
the owner and does not parse the text. The manifest selects only the export
directory; no project graph, project sources, engine or callbacks are needed. A
missing or invalid manifest fails export. Use `export_declarations(&modules, output_dir)`
for an explicit directory without a manifest. Both return
`Result<(), DeclarationExportError>` and publish only the documents in the supplied
batch. For editor support for stdlib and a business API, supply the chosen authored
standard declarations (including the official prelude) and the business declarations
in the same batch. Installing stdlib does not publish or append its declarations;
engine construction and compilation do not publish anything either. The [runnable SDK example](../../crates/kagari/examples/export_declarations.rs) exports
`acme-game::api::number` in `initial` mode and compiles and runs against the same
authored declaration without exporting in `verify-no-export` mode. Export modes take an
optional manifest path after the mode, defaulting to `Kagari.toml` in the working
directory. `verify-no-export` takes no path.
For example, from the Kagari repository:

```sh
cargo run -p kagari --example export_declarations -- initial examples/package-workspace/gameplay/Kagari.toml
cargo run -p kagari --example export_declarations -- verify-no-export
```

The exporter parses the complete batch and validates owners and layout before
writing the original UTF-8 bytes, including comments and line endings. It does
not render structured records, rewrite aliases, resolve dependencies, type-check
signatures or validate executable bindings. The editor uses
[project-configured import scopes](packages.md#editor-declaration-exports); syntax
success at export does not establish that a project's imports will resolve.
Supply the original authored provider text when publishing a declaration tree.

### Declaration tree filesystem contract

Use a dedicated directory. Project export and the editor both default to
`target/kagari/declarations` relative to `Kagari.toml`; the project's
[settings](packages.md#editor-declaration-exports) can override it with `declarations_dir`.
The shared [`kagari_source::declaration_tree`](../../crates/kagari-source/src/declaration_tree.rs)
protocol encodes the logical owner in the relative path:

| Logical owner | Relative file |
| --- | --- |
| Package `acme-game`, root module | `acme-game.kgr` |
| Package `acme-game`, module `api` | `acme-game/api.kgr` |
| Package `acme-game`, module `api::player` | `acme-game/api/player.kgr` |
| Package `acme/game%api`, module `player` | `acme%2fgame%25api/player.kgr` |

Strip the final `.kgr` suffix and decode the path components: the first is the
nonempty opaque package ID, and the rest must be Kagari identifiers. For example,
`acme-game/api-v2.kgr` is invalid because of `api-v2`, not `acme-game`. Explicit
bindings, captured modules and export paths use the same logical segment check;
a standalone source filename need not be an identifier. `/` and `%` inside an ID
are data, not separators or caller-supplied escapes. Components use lowercase
ASCII letters, digits, `-`, `_` and lowercase percent escapes for other UTF-8
bytes; Windows device names also escape the first byte. The reader rejects
noncanonical paths, links and files other than regular UTF-8 `.kgr` documents.
No root stub, `mod` declaration, index, or scope sidecar is required to discover a
child export. This is not ordinary [package source discovery](module-loading.md#source-discovery-and-imports).

Give the writer exclusive write access to a **dedicated** destination and its path.
The writer checks the proposed paths and walks the entire existing tree before
removing anything. A noncanonical entry, link/reparse point, non-declaration file
or empty non-root directory rejects the rebuild. Canonically named user `.kgr`
files are indistinguishable from exports: never point this at a source directory.
The writer removes inspected files and then empty directories, recreates the root
and writes the new files there. Omitted owners disappear; an empty batch leaves
an empty root. No sibling staging, backup, lock, completion marker or rollback.
Preflight rejection leaves files alone; an I/O failure during rebuild can leave
an absent or partial tree. Readers can observe intermediate contents.

The editor captures the tree as disk bases at startup and on
[rescan](packages.md#editor-declaration-exports). It combines those documents with
project source and packaged core/alloc into the analysis snapshot. Only the exact
published official prelude identity `(kagari-std, ["prelude"])` selects the editor prelude;
no metadata sidecar is needed. Navigation uses the parsed range at the real file
URI. The tree is a tooling copy, not an executable input, and cannot attach source
evidence to an executable.

Artifact-only and native-only consumers can use a prepared `NativeInstallation`
without a source frontend, exported KGR or a declaration binary. Structured
registration also remains available without the frontend. User-program KBC/MIR
artifacts and linked verification remain independent execution features.

## Checked executable contracts

HIR checks only authored source. Required/Script/Native remain distinct; Native
has one checked semantic kind without an installed-entry selector. HIR retains
caller-visible call facts. Ordered Rust callable requirements and extra result
constraints arrive as independently checked executable evidence. Method selection
uses the declared Kagari `self`; the compiler obtains any receiver-loan requirement
from the selected member's checked executable contract, not from HIR method lookup. The [compiler handoff](../../crates/kagari-sema/src/compile_input/program.rs)
requires complete checked facts, matching executable evidence and supported
operations, not a Runtime registry. Linking still requires the actual matching
installed implementations; their absence is not a different type-checking result.

Executable lowering carries provider-qualified native imports with concrete
types, signatures, bounds and selected callable dependencies. Portable validation
proves those facts against the executable dependency closure. Artifact loading checks the installed entry
against the complete carried declaration; matching names alone are insufficient.
For a path-backed Native call this includes the operation kind and exact path,
not just its parameter and result types. The caller requires that path and its
schema closure, including types reached through index and virtual segments.
Those segments do not declare fields or indexing syntax. See the
[Host field and path operation rules](host-interop.md#kagari-side-semantics).

An ordinary generic bound states applicability. A selected callable requirement
additionally states that the Rust body invokes a particular trait member. Linking
resolves that member once for the concrete native application. `cx.selected(&declared_call)`
borrows the prepared callable; invocation does not repeat source lookup or trait
resolution. Implicit language operations and explicit script implementations
retain distinct checked targets.

Ordinary default materialization substitutes trait, receiver, method and
associated-output arguments through normal instance planning. Interface tables retain
`method_origins` linking an impl-owned placement to its canonical authored member.
[Contract verification](../../crates/kagari-exec/src/exec_types/verify.rs) checks
the placement and origin as evidence that the method is inherited rather than explicitly implemented.
[Materialization verification](../../crates/kagari-exec/src/exec_types/materialization.rs)
checks placed Script identities against portable source/body records already checked
against instructions by [bytecode verification](../../crates/kagari-bytecode/src/program.rs).
These records do not require physical source text or a complete authored-source manifest,
but internal consistency does not authenticate the installed library's semantics:
a product can change its body and carried evidence together.

[Runtime Script authentication](../../crates/kagari-runtime/src/native/registry/scripts.rs)
independently retains the installed canonical ScriptExpr and function contract, and
compares them with the actual bytecode call/value trace: selected callees, call order,
argument flow, applied types/signatures and returned value. Trait/receiver/method
binders and associated projections/families are applied through the checked impl's
outputs before comparison. A body claiming to inherit an installed Script default
is rejected if its canonical expression is absent or the body does not match. An
explicit, signature-compatible override is a distinct impl member, not a claim of inheritance.
Portable origins, a matching Script signature or an
artifact-supplied digest cannot authorize a replacement; parsed source alone is not
that independent canonical authority. This check covers the current expression grammar,
rejects unsupported trace effects and requires neither HIR nor source parsing.
Native materializations instead preserve the applied declaration, ordered operations,
result and access contract for independent matching to the installed implementation.
These are ordinary callable/body contracts, not a serialized default recipe.

In contrast, the canonical `Into` and `TryInto` blanket impls are compiled
from [core source](../../library/core/core/convert.kgr), not authenticated against an
installed Script template. The ordinary executable proof must establish the
forward bound; `TryInto` takes its `Error` from the selected `TryFrom` impl.
A Script forward call needs no provider. A native one still requires its checked binding.

Runtime bindings and Rust storage factories are local installation data, not
serialized function pointers. Missing, duplicate/conflicting, foreign-context or
mismatched implementations reject at composition/linking; static declarations do not
bypass those checks. Artifacts retain portable identities and contracts.
Executable loading works without HIR, source parsing or generated declaration text.
Named callable bindings select current implementations across reload without an
obsolete executable lease. Created closures/Futures and admitted computations retain
exact bodies; ordinary calls inside them still use current implementations.

## Calls, roots and storage

Ordinary native functions and their script callbacks execute synchronously.
`NativeCall` exposes checked arguments, selected calls, allocation and execution
checks. `CallableHandle` borrows a callback during its invocation. A payload that
retains a callback uses `StoredCallable` and traces it. Returned script heap values
must be rooted before further allocation or reentry; callback argument packs do
not create a script tuple merely to carry Rust arguments.

Scoped sequence views borrow rooted existing storage. Primitive layouts use
contiguous typed buffers, including empty sequences whose layout is determined by
the declared element type. Heap-reference elements use traced Values. Bulk slice
access does not copy the entire sequence or allocate a per-call scratch buffer.
Mutable access respects native borrow/callback guards and storage revisions. These
sequence codecs and edit leases accept registered nominal sequence storage, never
builtin arrays. Fixed arrays share internal buffer kernels only after separate
family and element-contract validation.

`SequenceEdit` leases the actual sequence buffer for synchronous mutation. The
lease excludes receiver-slot access through other aliases and restores storage on
success, failure or unwind. Primitive edits do not clone the buffer. Traced values
keep explicit roots while sorting may move elements into Rust scratch space.
Sort, reverse, retain and dedup preserve completed effects; no rollback guarantee
or atomic bulk replacement is required. Receiver identity, generation, callback
protection and storage revisions remain checked.

`NativePayload` selects a storage registration. The underlying GC provider, not
the declaration, must trace every retained script value and stored callable. See
[payload accounting](host-interop.md#native-payload-accounting). `NativeStorage`
registers the payload layout and either a checked factory or an explicitly
constructed payload. New opaque types use the generic Opaque handle;
they do not require new compiler, ABI, verifier or VM type variants.

## Sorting and lazy iteration

Primitive infallible ordering sorts the compact Rust slice directly. Script Ord,
supplied comparators and key selectors run synchronously while editing the actual
buffer. Sorting is stable; key selectors run during comparisons without a caching
prepass. A failed comparison prevents further user comparisons. Rust may finish
internal bookkeeping; all original elements survive, but their order can change.
Length-changing algorithms preserve completed removals. Custom set/remove failures
can leave earlier writes or removals. Comparison counts are unspecified.

Core adapters store cursors, callbacks and progress in ordinary Script objects
and closures. Zip and chain retain both cursors. Construction performs no
`next` or callback calls. Aliases share progress; map consumes its input before
invoking the mapper, even if the mapper traps or advances the same cursor.
There is no adapter-wide reentry guard. Normal cancellation, call depth and
concrete source checks apply. Base collection cursors still validate revisions
on reads; early termination needs no iteration lease. The generic execution loop does
not identify an adapter by its library name.

Numeric `TryFrom` pairs are ordinary registered implementations with declared
`Error` outputs. Scalar numeric code computes conversion outcomes; it does not
choose a library enum or error declaration.

Option, Result, Ordering, Bound, ParseError, TryFromIntError and ControlFlow are
ordinary enum records owned by their core-library modules. The never type `!`
used in residuals and lossless conversions is built in, not a registered enum. Standard Rust bodies
construct and inspect them through checked declaration handles and pinned nominal
layouts. No semantic type, fixed runtime tag or dedicated instruction inventories
these families. Iterator and comparison contracts retain only the checked symbolic
member bindings they consume. Library authoring handles are cached; layouts and
type arguments remain scoped to the executing generation.

`reports_failure` is derived from the checked public `core::result::Result<T, E>`
with ordered variants `Ok(T), Err(E)`. Only its `Err` variant captures a diagnostic
origin. Registered declarations and executable layouts must carry the matching bit;
a same-shaped enum from another module cannot opt in. Equality, hashing and payload access ignore it.

Try and FromResidual are authored core traits; their standard implementations live
in the library alongside the carrier declarations. A native carrier uses
`ModuleBuilder::implement`, `trait_impl`, `associated_type` and `bind`, just
like other trait implementations. `NativeCall::type_parameter` retains the
selected result's executable scope when constructing its nested residual.
Result's Script FromResidual impl calls the checked `F: From<E>` method. Static
bound methods can be selected or forwarded through the same validated witness
path as receiver methods; no execution-time trait search is added.

Result branch copies origin into its residual, and FromResidual copies it into
the returned failure after conversion. The [authored bodies](../../library/core/core/result.kgr)
request that transfer explicitly; constructing an unrelated new `Err` does not.
The compiler's generic `?` path selects calls and ControlFlow variant operations
for the operand's checked carrier, not a hardcoded Option/Result branch.

## Tooling

Exported `.kgr` supports navigation, completion, signatures and documentation.
The editor parses it as ordinary source under its own import scopes. The export
is not an independently installable library or a second signature authority;
compilation uses its captured authored documents, not the export tree. Both compiler and editor check complete Script defaults
and their helper calls. No helper selector, HIR IDs or hidden contract
accompanies the exported text.
Authored core declarations and members own their source ranges and documentation,
including when reached through an installed `std` re-export. They need no generated view. Runtime registration metadata does not supply
editor syntax or physical locations. Analyzer query views over a declaration snapshot provide
`documentation` and `module_documentation`; full-snapshot views provide
`documentation_at` and `module_documentation_at`. Editor navigation resolves parsed
ranges from the captured exported file. The physical path is not a Rust
implementation location and grants no native authority. `MapIterator.next`
navigates to its ordinary Script implementation in `core::iter`.

For [authored core API docs](../../library/core/), use the trait or type as the
place to explain when to choose it, what its caller observes, and which choices
belong to the implementer. Keep a member's hover useful on its own: for example,
`IteratorExt::zip` says which cursor advances when only one side has an item. It
need not repeat the trait tutorial. Show the implementation and a caller with an
observable result when the signature alone cannot explain the operation. Core
examples should include their own imports and run without stdlib unless they
explicitly build on a preceding example or name an optional provider.

The [publication tests](../../crates/kagari/src/engine/tests/registration_sources.rs)
exercise physical navigation on authored documents and importer-scoped capture.
The [authored provider tests](../../crates/kagari/src/engine/tests/authored_providers.rs)
cover strict capture, default selection and [source-free loading](artifacts.md).
