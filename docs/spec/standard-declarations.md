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
lifecycle, with concrete typed examples.

## Ownership and installation

Normal source analysis includes the [packaged modules](../../library/core/)
without installing anything. `library/core` alone defines `kagari-core` and
`kagari-alloc`, including language traits, `Option`/`Result`, ranges, scalar
operations, array protocols and task APIs. Their Script bodies compile through
the ordinary pipeline. `alloc::string` owns `String`, text methods, lazy
String cursors and `StringBuilder`; these work in the Core-only installation.
The immutable String representation and closed text operations belong to the
foundation. Script owns traversal state and the private `[u8]` in StringBuilder.
Array literals construct builtin fixed-length arrays independently of Std.
[Std](../../library/std/) owns the prelude, collection interfaces, concrete
Script collections and cursors, math, random streams, JSON, debugging and
separately selected text output. [Structured logging](builtins.md#structured-logs),
[durations](builtins.md#durations), [byte codecs](builtins.md#in-memory-byte-codecs)
and [digests](builtins.md#byte-digests) are independent groups outside the
six-group `stdlib` profile.

CLI source analysis keeps the full authorized declaration set. When running
source, a project or an artifact, select runtime providers from the entire
verified executable closure, including Native and storage contracts even
without a surviving call or an active publication. External artifacts require
independent verification before selection. Install only authorized groups
and their authorized dependencies. This does not narrow the SDK's explicit
installation or its authority for subsequent publication.
The collections use private fields and the same
[backing storage](builtins.md#backing-storage-and-guards) as other Script code.

Sema checks the canonical source declarations against the compiler's
language-role requirements. Installation remains independent of syntax/HIR.
Each declaration has one canonical core/alloc/std owner; checked `std` re-exports
retain its definition identity. An authored owner supplies
declaration evidence, not an installed module.
Authored export aliases use `(NameNamespace, spelling)` keys, allowing Type and
Value aliases with the same spelling. Validation checks category agreement with
the canonical target and rejects duplicates within one category. The supported
portable aliases remain traits, registered types and enum variants. Canonical
definition identities and native symbol uniqueness are independent of spelling.
The [namespace and prelude inventory](builtins.md#namespaces-and-prelude) defines
public paths and default name visibility.

Map/Set interfaces do not prescribe storage or traversal order, and a custom
implementation need not use a hash table. See [collection access](collection-access.md).

`SourceSession::core` and `SourceSession::standard` select authored documents
and package scopes. Runtime installation is separate: `CompactProviders::core`
selects Core/Alloc and [portable Std installation](../../crates/kagari-stdlib/src/portable.rs)
selects the standard bundle and its options, including the optional output sink.
A source-free host can link verified bytecode against those providers without
loading declaration text. An application cannot replace a bundled owner.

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
constructor or trait-based await protocol. A created Future retains its selected
body or producer. Its storage role does not authorize an application to create
new language types or replace the task driver.

For example, a scalar-only program needs no stdlib to use a core integer policy:

```text
fn main() -> i32 {
    val value = 40i32;
    value.wrapping_add(2)
}
```

The authored `core::iter::Iterator` trait owns `next` and fixed-signature
consumers such as `find`. The blanket `core::iter::IteratorExt` trait supplies
the adapters and generic reductions. Its `map<U>` accepts
`fn(Self::Item) -> U` and returns `core::iter::MapIterator<Self, U>`.
The adapters retain the source cursor type. Zip and Chain also
retain the second source's `Iter`. See [iteration](builtins.md#iteration-protocols)
for signatures and pull order.

`Iterable::iter` returns `Self::Iter`, whose `Iterator::Item` equals `Self::Item`.
A collection or generic iterable calls `iter().map(f)`. A cursor uses
`map(f)` directly. A cursor needs an explicit `Iterable` implementation
to serve as a loop source. Core's identity implementation on the applied
`Iterator` interface preserves progress. For `collect`, `sum` and `product`,
Core supplies a private iterable whose conversion always yields the
original cursor. The [numeric implementations](../../library/core/core/num.kgr)
obtain it once, accumulate in order and stop at the first `None`.
`fold` returns its initial accumulator on empty input.
Concrete cursors own stale-read checks.

### Language-owned contracts

The following roles require exact canonical owners, declaration shapes and
applied types. Neither a familiar spelling nor placement in a bundled package
is sufficient. They are not available for provider registration or replacement.

- `core::future::Future<T>`, `core::task::Task<T>` and `TaskScope` have reserved
  storage. `spawn`, `cancel`, `join` and `try_join` use the checked task contracts.
- `[T]` has builtin construction and checked access. [Core](../../library/core/core/array.kgr)
  declares the foundation `from_fn`, `fill`, `copy`, `copy_from`, `copy_within`,
  `len` and `Index<u64>::index` operations. `is_empty`,
  `Iterable`, the cursor and ordered `PartialEq` have Script bodies.
- `alloc::buffer::Buffer<T>` is fixed-capacity backing storage. Its opaque ABI
  classification does not permit ordinary generic opaque storage. `Guard` is a
  separate Script object with VM-managed synchronous access scopes, not a
  generic receiver loan. See [Runtime ownership](../architecture/runtime.md#arrays-buffers-and-guards).

### Range declaration bindings

[Range syntax](syntax.md#range-expressions) binds the six exact type
identities in `kagari-core::ops` (source `core::ops`). Check each required
declaration at binding, independently of visible names or Std installation.
It must be a public Script value struct with the
[specified fields](builtins.md#range-values-and-bounds).
Require one unrestricted parameter except on `RangeFull`, which has none.
Check the complete ordered field identities, visibility, `val` and exact
parameter type. No extra fields or constraints are permitted.

For example, `pub value struct Range<T> { pub val start: T, pub val end: T }`
meets the shape. Reject a missing owner, a re-export in place of the defining
declaration, an ordinary or Native struct, `T: Ord`, swapped declarations,
a private `end`, a `var` field, a fixed `i32` field or an extra flag. An
unrelated user `Range` is neither a substitute nor a binding error.

Sema checks every `for` against the declared `Iterable` and `Iterator`
contracts, including the associated item and cursor types. After concrete
substitution the exact bounded declarations with fixed-width builtin integer
endpoints select [integer traversal](builtins.md#range-values-and-bounds).
A generic parameter instantiated with `Range<i32>` qualifies. An interface
value holding that same range retains its interface contract.

`RangeBounds` implementations construct `Bound<T>` in Script. Explicit
iteration uses the declared methods. No helper name grants import authority.
Independent executables need no Core source to verify their instructions.

### Core image and bindings

Embedded Core, Alloc and Std documents, including selected prelude variants,
use LF for each physical CRLF pair. Materialize this text before parsing,
computing byte offsets or fingerprinting. Keep all other bytes, including
lone CR, escape sequences and the presence or absence of a final newline.
Editor views, image generation and source installation use that same text.
Source anchors still require exact URI, length and fingerprint matches.
Project files and Host declarations retain their original text.

[`crates/kagari-image-data/image/core.kbc`](../../crates/kagari-image-data/image/core.kbc) and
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
`.kgr` source, HIR, the compiler or stdlib to consume it.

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

Signed integer `abs` uses a Script body so negation follows the installed
overflow policy. The other integer utilities use checked Native imports. The verified core image
supplies executable core contracts; the corresponding std contracts and adapters
are optional. Both use ordinary checked Native calls, not names recognized
specially by compiler or VM loops. Integer
checked results use the pinned standard `Option<T>`; overflowing results use
`(T, bool)` with the normal managed-result/root handoff. Float scalar codecs retain
the declared width and exact bit transport; this does not guarantee arithmetic NaN
payloads. Invalid integer or float clamp bounds produce `ScriptTrap` after normal argument
admission, not a host panic; malformed native signatures/carriers still fail the
usual validation boundary.

Core integer powers use the same checked method targets as the other integer
policies. Std's `gcd` and `lcm` are ordinary native free functions, not aliases
for those methods. `std::math::f32` and `std::math::f64` use ordinary scalar
module constants, not native associated constants. Scalar const evaluation and
backend admission are unchanged; calling a registered numeric method is not
evidence of JIT/native execution.

## Explicit registration

### Closed provider declarations

An ordinary Native declaration must be closed **at its definition**, even if
it is unused or all callers supply the same types. Check the storage type,
enclosing impl and trait application, receiver, method, fields, parameters,
result, nested callbacks and obligations. After resolving aliases, `Self` and
associated projections, every type must be concrete. A binder on the provider
or its impl is invalid even when absent from the signature. A Native trait
default always has open `Self`, even for a static member.

For example, a Native method on `Box<i32>` can be closed, but a method in
`impl<T> Box<T>` cannot be Native. A Script `Box<T>`, generic Script method or
Script trait default can call a closed Native helper. `Option<Player>` and
`fn(i32) -> bool` are closed types, not automatic SDK codecs or permissions.
An exact binding cannot override a template or make an open declaration valid.
Only [language-owned contracts](#language-owned-contracts) reserve generic
operations and storage.

[Source eligibility](../../crates/kagari-sema/src/language/native.rs) and
[executable validation](../../crates/kagari-exec/src/declarations/native.rs)
apply independently. Structured records and source-free artifacts cannot
introduce an open provider, redirect a reserved binding or replace its signature.
A closed declaration still needs matching access, storage and carrier evidence.

### Module-owned assembly

For [authored providers](embedding-api.md#authored-source-providers), give
`SourceSession::with_providers` the captured documents and callback-free
`ExecutableModule` records. For execution, authorize the selected records with
`HostPackage::install` or extend a provider set with `install_with_providers`.
The configuration closure binds exact declaration IDs. Missing, duplicate,
foreign or mismatched implementations reject before publication. Bundled
`NativeModule` selectors likewise require independent image evidence.

| Declared operation | Installation |
| --- | --- |
| Scalar or exact typed function | `bind_native` with a scalar function or `typed::<N>()` for a `NativeFn` |
| Opaque managed payload | `bind_native_storage::<T>` for the authorized concrete owner |
| Shared or mutable payload receiver | `bind_native_loan::<N>` for a `NativeLoanFn` |
| External Host call | `bind_host_native::<N>` for a `HostFn` and matching Host policy |

See [typed examples](../native-registration.md#closed-declarations-and-typed-calls)
and [Host field registration](host-interop.md#host-field-registration). Rust
helpers can be generic internally; each exposed operation has its own exact
checked contract.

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

```text
pub native struct Counter {
    pub var value: i32,
    pub val child: Child,
}

pub native struct Child;

pub native fn echo(value: i32) -> i32;

trait Read {
    fn read(self) -> i32;
    fn answer(self) -> i32 {
        42
    }
}

impl Counter {
    pub native fn new(value: i32) -> Counter;
}

impl Read for Counter {
    native fn read(self) -> i32;
}
```

`native fn` ends in `;`, never a Script block. This applies to free functions,
instance methods (`self`) and associated functions (no `self`); the [closed declaration rule](#closed-provider-declarations)
and ordinary impl/trait checks apply. `native struct Name;` declares a
fieldless managed native type, while `native struct Name { ... }` declares its
fields. Both are nominal types, not aliases. `host struct Name;` declares an
external Host handle, and `host struct Name { ... }` can declare its fields.
Both kinds reuse ordinary field attributes, visibility and `var`/`val`. The
parser accepts the same header clauses for both, but declaration analysis rejects
type parameters on Host and ordinary Native declarations. The Host category persists through imports,
signatures and field results without changing runtime behavior or installation
requirements.

Builtin `String` uses `DefinitionKind::NativeType` with a reserved canonical
identity. Its portable form is `TyKind::Builtin(BuiltinType::String)`.
A raw `TyKind::NativeObject` naming that identity is invalid.

Function implementation kinds are **Required**, **Script** and **Native**.
`Read.read` is Required; `Read.answer` is a complete Script default; the impl's
`read` is Native. Script definitions, including embedded library source, retain
all fields, bodies and defaults: do not replace them with signatures, empty bodies
or synthetic implementations. A Script default may call private Native helpers.
An explicit Native implementation needs its own closed binding; an explicit
Script implementation needs no binding for the member itself.

Native and Script fields share ownership, type, visibility and writeability
checking. For `counter: Counter`, `counter.value = 1` type-checks, while
`counter.value = false` does not. `val child` forbids rebinding that slot; reading
it returns an ordinary Child object handle.
It does not freeze the referent: if `Child` declares `var hp: i32`, then
`counter.child.hp = 1` writes `hp`, not `child`. If `hp` is `val`, the write is
invalid regardless of the prefix. Scalar reads copy the scalar value.

Authored Host fields yield checked field IDs and result types on expressions
and assignment targets without depending on a Rust callback. Executable lowering
requires the exact field binding, checked owner schema, type and access. A
source-checked write can therefore fail executable admission or lowering. At
execution, a readonly Host handle still cannot authorize a write.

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
program makes no Host calls. The schema must agree with field order, types,
visibility and mutability. Bind the exact Rust type and field adapters separately.
A managed `native struct Counter;` instead needs Native storage evidence.
`TaskScope` is a host-created capability with reserved managed storage, not a
Host object schema. Source checking neither allocates nor authorizes a scope.

Receiver loans, Host policies, ordered callable requirements and concrete
interface results are executable evidence, not editor annotations. A trait
bound alone does not select a Rust callback. [Executable contracts](#checked-executable-contracts)
are checked independently of exported text.

String requires the exact canonical definition and a public, fieldless Native
declaration with no type parameters or bounds. Another declaration owner cannot
acquire this interpretation.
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
batch. The editor supplies its own [standard sources](packages.md#editor-declaration-exports).
Use the raw exporter for custom declarations alone. The Engine exporter
also records its actual module selection in a sibling profile. Ordinary
engine construction and compilation do not publish anything. The [runnable SDK example](../../crates/kagari/examples/export_declarations.rs) exports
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
an empty root. Preflight rejection leaves the original documents intact.
An I/O failure during rebuilding can leave an absent or partial tree.
The Engine exporter writes a complete generated profile by renaming a
temporary sibling after preflight and before replacing any document. It
refuses to overwrite a user-owned profile. The reader compares the profile
across the scan and checks the expected batch digest. There is no rollback.
Raw exports have no batch digest.

The editor captures custom disk bases at startup and on
[rescan](packages.md#editor-declaration-exports). It combines them with
project inputs and selected embedded libraries. Host navigation uses real
disk locations. Built-in navigation materializes a read-only copy on demand.
Neither copy supplies executable evidence.

## Checked executable contracts

Sema checks authored source. Required/Script/Native remain distinct; Native
has one checked semantic kind without an installed-entry selector. Sema retains
caller-visible call facts. Ordered Rust callable requirements and extra result
constraints arrive as independently checked executable evidence. Method selection
uses the declared Kagari `self`; the compiler obtains any receiver-loan requirement
from the selected member's checked executable contract, not from source method lookup. The [compiler handoff](../../crates/kagari-sema/src/compile_input/program.rs)
requires complete checked facts, matching executable evidence and supported
operations, not a Runtime registry. Linking still requires the actual matching
installed implementations; their absence is not a different type-checking result.

Executable lowering carries provider-qualified native imports with concrete
types, signatures, bounds and selected callable dependencies. Portable validation
proves those facts against the executable dependency closure. Artifact loading checks the installed entry
against the complete carried declaration; matching names alone are insufficient.
Host methods use these ordinary Native call contracts. Direct Host field
instructions instead require the exact declared field and its owner schema. See
[Host field and method access](host-interop.md#kagari-side-semantics).

Ordinary Script defaults use checked instance planning. Interface tables retain
`method_origins` linking inherited placements to authored members. The
[executable checks](../../crates/kagari-exec/src/exec_types/verify.rs) and
[materialization checks](../../crates/kagari-exec/src/exec_types/materialization.rs)
distinguish inherited bodies from explicit members. Native calls retain their
exact application and selected dependencies, not a recipe for instantiating a
provider. Artifacts do not supply their own installation authority.

The canonical `Into` and `TryInto` blanket impls are compiled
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

Ordinary Native calls are synchronous. `NativeCtx` supplies checked operations
on call-scoped arguments. A `NativeRef` does not retain the object by itself.
Protect managed results across allocation and reentry; release payload loans
before either. The actor validates owner, generation and access on use.
Retained managed edges require tracing. See [scoped values](../architecture/runtime.md#scoped-native-values)
and [payload accounting](host-interop.md#native-payload-accounting).

## Sorting and lazy iteration

Vec sorting, compaction and hash probes run in Script. A guard protects the
logical owner across callbacks without lending a Rust slice. Stable sorting
and compaction preserve the multiset on callback failure; completed reorders
and callback effects remain visible. See [algorithm guarantees](collection-access.md#foundation-algorithms).

Core adapters store cursors, callbacks and progress in ordinary Script objects
and closures. Zip and chain retain both cursors. Construction performs no
`next` or callback calls. Aliases share progress; map consumes its input before
invoking the mapper, even if the mapper traps or advances the same cursor.
There is no adapter-wide reentry guard. Normal cancellation, stack checks and
concrete source checks apply. Base collection cursors still validate revisions
on reads; early termination needs no iteration lease. The generic execution loop does
not identify an adapter by its library name.

Numeric conversions and propagation use the declared Core enum identities.
A Script `Err(e)` is data, not a Native fault or a hidden diagnostic. Script
`Try` and `FromResidual` implementations keep their ordinary trait semantics;
see [propagation](builtins.md#propagation-protocols).

## Tooling

Exported `.kgr` supports navigation, completion, signatures and documentation.
The editor parses it as ordinary source under its own import scopes. The export
is not an independently installable library or a second signature authority;
compilation uses its captured authored documents, not the export tree. Both compiler and editor check complete Script defaults
and their helper calls. Authored library documents contain no helper selector
or HIR IDs. For generated custom Host documents, the editor can verify a
[declaration digest](packages.md#editor-declaration-exports) in a source comment.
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
