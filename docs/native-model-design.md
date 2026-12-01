# Native model: frontend boundary remediation and deferred direction

**Current boundary:** authored SDK providers and editor exports enter ordinary HIR as
`.kgr` text with a package projection. Executable admission and Runtime verify
contracts separately. Structured lowering, preview and rendering are gone;
Runtime-only structured registration remains an execution-side API. See the
[HIR input and import architecture](architecture/hir.md#analysis-flow-from-source-to-checked-facts).

The [implemented boundary contracts](#9-frontend-and-linking-boundary-remediation) record ownership,
compiler/linking obligations and independent source-free validation, not a completed checklist
ledger. The [roadmap](implementation-roadmap.md#native-model-replacement) owns validation outcomes,
remaining failures and follow-up sequencing; earlier NM implementation history remains in Git.

[HIR architecture](architecture/hir.md), [Native declarations](spec/standard-declarations.md),
[syntax](spec/syntax.md#native-declarations), [embedding](spec/embedding-api.md) and
[native authoring](native-registration.md) own the lasting implemented contracts. The
[core-model inventory](#core-model-inputs-and-derived-analysis) preserves the Rust ownership
sketches and derivation rules below, without introducing another catalog or authoring API.
Sections 4–6 distinguish proposed provider and build products from current SDK publication.
The [Ref/RefMut removal](#g-remove-script-reference-views) removes the built-in declarations and
scoped-view feature without placeholders. Independent Host paths and Opaque loans remain.
Any replacement type declarations and Runtime invocation remain separate design work; the former
phases 4–5 are not activated.

## 1. Inputs and ownership

```text
authored SDK and editor: provider .kgr -----+
packaged core and user source -------------+-> ordinary parse/lower -> common checking
```

Syntax owns one recoverable grammar. HIR owns declaration/type/member identities, resolution,
checking and origin attribution. Analyzer owns position/navigation/documentation queries over
those facts. Rust callbacks, storage adapters, live state and installation authority remain at
the existing registration/Runtime boundary. There is no Runtime-to-HIR dependency, new facade
crate, arena, universal node identity or authoring DSL.

With equivalent package edges and module identities, the authored SDK and editor
routes check the same signatures, defaults and access. Execution needs separately
prepared Host and Native evidence; exporting or checking text does not install it.

Required trait members, Script blocks and Native declarations remain distinct. A Native function
means that its implementation is external, not that an implementation is already bound. HIR neither
holds Native entry selectors nor checks binding completeness. Linking consumes checked declaration
identities/contracts plus external implementations and validates missing, duplicate or mismatched
bindings. Default methods use ordinary Script definitions/calls or genuine Native declarations;
there is no dedicated default recipe or forwarding-call table. Runtime's real NativeBinding
objects remain implementation-side installation data, not HIR declaration state.

### Library source input ownership

**Proposed, not implemented.** This replaces the library input assembly in
[`kagari-package::library`](../crates/kagari-package/src/library.rs), not the authored
source boundary. That module currently combines three jobs: constructing reusable
core/alloc documents, defining default imports, and applying those defaults. In the
SDK, std defaults are applied both when sealing providers and when preparing scripts;
provider matching then compares already-projected scopes. LSP calculates another
importer set. Moving the file to core would leave these jobs entangled and make core
responsible for std. Neither the project resolver, the foundation library nor the
source database should decide whether std is selected.

#### Owners and dependency direction

| Owner | What belongs there | What does not |
| --- | --- | --- |
| `kagari-package` | Manifest, exact package selection, locks, module discovery and the unaugmented project capture (`ProgramInputs`). | Concrete library IDs, bundled source resources, library import defaults. |
| `kagari-core-source` (`library/core`) | Canonical core/alloc package and public alias metadata, their authored files, and a reusable in-process document inventory. | Optional std, export discovery, provider matching, parsing or Runtime. |
| `kagari-std-source` (new `library/std`) | All authored sources supplied by the optional standard library, including supplements to core/alloc, the offered prelude and the optional I/O module. Owns the official import policy, not its activation. | An Engine, publication or disk reads, Rust callbacks and storage. |
| `kagari-source` | The common library source descriptor, plus validation and composition of physical documents and package lookup defaults into a `SourceSnapshot`. | Concrete library names, acquisition, package-selection policy or Native installation. |
| SDK / analyzer | Acquire the documents and choose which defaults to supply. SDK owns authoring/evidence matching; analyzer owns editor publication and overlays. | Reimplementing scope merging or maintaining their own copies of the library import rules. |
| `kagari-compiler` / HIR | The compiler's core bootstrap explicitly supplies foundation inputs. HIR consumes the completed snapshot and applies ordinary resolution and role checks. | Compiler bootstrap does not load a project. HIR does not find, load or select libraries. |

`kagari-package` and both source-resource crates can depend on `kagari-source`, not the
reverse. `kagari-std-source` may depend on `kagari-core-source`, never the reverse.
SDK source, independent analyzer, and compiler bootstrap take direct source-side
dependencies only where needed. In particular, compiler bootstrap no longer depends
on `kagari-package`, and analyzer production does not depend on `kagari-stdlib` or
Runtime to recognize the prelude.

Move the production authored `.kgr` inventory currently supplied by
[`kagari-stdlib::source`](../crates/kagari-stdlib/src/source.rs) to `library/std`,
including the task and I/O declarations now beside Rust code. Move the text
unchanged; the Rust adapters, portable image and test fixtures stay where they are.
Keep I/O a separately selected source contribution, represented by the same type
as the standard inventory, not an automatically installed module. A module such
as `core::num` keeps canonical owner `kagari-core` but stays in `library/std`: it
is supplied by the optional library, not by the always-present foundation.

Gate the Rust crate's authored binding path on an opt-in `authored-source`
feature. It consumes the source inventory and attaches adapters by canonical
module identity; it does not maintain a second list of `.kgr` files. SDK std
installation, export and image authoring use the same authored inventory. SDK
`source` without its `stdlib` feature and portable installation do not activate
that authored feature or depend normally on `kagari-std-source`.

#### Data and lifetime

Use one public descriptor in `kagari-source::library_source` for core, std and
future authored library inventories. Each library source crate supplies values
of this type; there is no `StandardSources` or per-library prelude accessor.
The descriptor records *what one library supplies*, not every module in a
canonical package and not what a caller has selected:

```text
LibrarySource {
    packages: &'static [PackageSource],
}

PackageSource {
    id: &'static str,                     // canonical package ID
    alias: Option<&'static str>,          // alias furnished by this contribution
    ordinary_modules: &'static [ModuleSource],
    offered_prelude: Option<ModuleSource>,
}

ModuleSource {
    path: &'static [&'static str],        // relative to the enclosing package
    uri: &'static str,                     // tooling origin, not module identity
    text: &'static str,
}
```

Both `ordinary_modules` and `offered_prelude` contain the same kind of module
record. Put `prelude.kgr` only in `offered_prelude`, not also in
`ordinary_modules`. The common `LibrarySource::modules()` iterator yields both
fields, paired with their package owners, so SDK capture and export do not need
special handling to include the file. A consumer that needs to know what a
library offers reads `PackageSource.offered_prelude` or uses a common
`LibrarySource::offered_preludes()` iterator. The canonical module identity comes
from `PackageSource.id` and `ModuleSource.path`; it is not a second path constant.

| Inventory | Canonical package records | Alias and prelude |
| --- | --- | --- |
| `library/core` | `kagari-core` and `kagari-alloc` with their bundled documents | `core` and `alloc`; no offered preludes |
| `library/std` | `std` with facades; `kagari-core` and `kagari-alloc` with supplemental modules | The `std` record offers alias `std` and module `["prelude"]`; supplements supply neither |
| Optional I/O | `std` with the module `["io"]` | Neither an alias nor an offered prelude; supplied only with explicit I/O selection |

A future library uses the same fields, whether or not it offers a prelude.
Offering one never turns it on. For SDK, installation is what permits the std
profile; for LSP, only actual publication of the offered identity does. Then
frontend composition writes the selected `ModuleIdentity` to the relevant
`PackageScope.prelude` slots. HIR sees that selection, not a `LibrarySource`,
and LSP uses the published document's text rather than the descriptor's text.
The existing limit is one selected prelude per importer; different selected
preludes for the same importer conflict, not silently merge.

A private one-time cache in the core source crate materializes `Arc<SourceFile>`
from its descriptor. Reuse the existing stable `FileId`, revision, URI and line index
across snapshots in the same process. Normalize and check resource URIs, module
identities and duplicate owners when creating the inventory. A snapshot retains
its own `Arc`s, so later edits and analyses do not change old locations. This
replaces the current `FOUNDATION` static at its new owner; it is a document
cache, not a parse cache, source of package-selection evidence or public allocator.
The compiler bootstrap picks the existing `(kagari-core, ["cmp"])` document from
its completed snapshot. SDK replay keeps the shared documents and identifies
bundled files by their inventory `FileId`, not just by package name or URI. Other
modules in a foundation package are not the same immutable documents. Keep the
SDK's separate restrictions on edits and reserved bundled provider owners.

Keep the existing `SourceSnapshot`, `PackageEnvironment` and `PackageScope`.
There is no HIR field or input mode for any library. The common resource descriptor
expresses offerings; composition applies concrete aliases and prelude selections
to package scopes. Do not fix the merge API around an exclusion list while the
[recipient policy](#open-which-packages-receive-a-default-prelude) remains open.
There is no `StandardImports` enum, library/registry trait, or dependency on
either library source crate in the generic merge.

#### Open: which packages receive a default prelude?

**Current behavior, not a new contract.** Once the front end enables the standard
profile, [`with_standard_imports`](../crates/kagari-package/src/library.rs#L120)
applies both `std → std` and the implicit `std::prelude` to its candidate importers
except `kagari-core`, `kagari-alloc` and `std`. The rule was already in HIR at
`028c1a4eb` (`receives_std_prelude`): the prelude's own package and the foundation
it re-exports must not import it back. `20f941ac6` moved the filter outside HIR.
It only skips the defaults; it does not remove a caller's explicit binding.

For example, [`std::prelude`](../crates/kagari-stdlib/declarations/std/prelude.kgr#L40)
re-exports `core::option::Option`. A package that selects the prelude gets a
[dependency on its module](../crates/kagari-hir/src/imports/resolve.rs#L452).
Selecting it for the application gives `app → std::prelude → core::option`.
Applying the same default to every package would also make `core::option`
depend back on `std::prelude` and make the prelude depend on itself. The concern
is unintended lookup and participation edges, not a claim that every cycle is
rejected. An authored `use std::prelude::*;` is a separate, ordinary import.

**Question for this checkpoint.** A library offering a prelude and a package
selecting it are separate facts. Consider selecting recipient scopes positively
rather than selecting all packages in the snapshot and filtering known names.
Decide which application, local dependency, loose-file, authored provider and
editor export scopes should receive the default, and whether the default `std`
alias should have the same recipients. In particular, preserving the application
experience does not by itself settle what should happen to dependency or export
scopes that currently receive the default. Do not infer selection from document
presence or put the denylist in the shared library descriptor or HIR. This note
does not change the implementation.

#### Assembly algorithm

1. Start with the captured package scopes, retaining explicit aliases, preludes and
   selection fingerprints. Add the supplied physical documents using the existing
   snapshot collision rules: an addition must not replace a module or reuse an
   existing `FileId`. Preserve the identities and revisions of all input documents.
2. Compute the available scopes once: packages in the raw scopes plus owners of
   the final physical documents. Give a document's owner an empty scope when it
   had none, even if there is no physical package root. Scope availability does
   not select a prelude. Do not invent a package scope merely because a default
   names it; a target must already be captured in the scopes or represented by a
   supplied document.
3. Apply aliases and prelude additions to their selected recipient scopes.
   Identical bindings agree. Different targets for the same alias or different
   preludes for the same importer are errors, regardless of order. `None` does
   not replace anything. Enforce the scope and edge budgets while constructing
   the projection, not only after materializing it; reuse source-layer validation
   and diagnostics rather than duplicate them in library policy. The final
   `PackageEnvironment::from_projection` permits lookup cycles and does not rerun
   acquisition-cycle checks. HIR still resolves the actual prelude and names from
   the supplied modules; assembly does not parse or add `ModuleGraph` edges.
4. Return one snapshot with the documents and verified lookup projection together.
   Bounded assembly is cancellable and does not modify the caller's database or
   publish a partial result on error. Defaults are not retained as a second
   lookup table and cannot overwrite an acquisition fingerprint.

For example, in the [authored `fmt.kgr`](../library/core/fmt.kgr),
`use alloc::string::String;` first resolves `alloc` in the core package's scope,
then finds `(kagari-alloc, ["string"])` among the bundled documents. Supplying
only the documents would leave the first step unresolved; supplying only the
alias would leave the module absent. The alias does not import `String` by
itself or grant access to private declarations. This example works without std.

#### Entry paths and retained evidence

- **Core bootstrap:** create an empty raw snapshot, add the core document inventory
  and core defaults, and analyze the result using the actual `cmp` document as
  the root. No project, optional std or export directory enters that path.
- **SDK provider sealing:** capture the original scopes and exact documents, with
  empty reserved scopes for installed std's bundled packages where required for
  the capture. Reject a caller's incompatible scope or overlapping owner in
  that reserved set. Store raw scopes and exact physical inventory in
  `SourceProviders`. Replace its bare bundled-owner set with an optional installed
  bundle record containing the reserved owners and the selected concrete defaults.
  Add library defaults only to the snapshot used to check declarations and derive
  executable evidence. The checked projection does not become the evidence for
  later package selection, and the SDK's library-neutral capture path needs no
  dependency on std policy.
- **SDK script compilation:** acquire the caller's raw snapshot. Match custom
  installed providers against its original selections, direct edges, preludes,
  exact physical membership and bytes. Traverse the selected providers' raw
  dependency closure, not default lookup edges. Strict `ProgramInputs` never
  receives missing custom provider source from the installation; the existing
  manifest-free route may attach selected provider documents where allowed.
  If an official std bundle is installed, validate any caller-supplied reserved
  scopes and matching documents before attaching the missing bundled documents.
  Its canonical prelude must be supplied by that inventory. Pass core documents,
  any approved provider additions, and the selected library defaults to the
  generic operation once. The SDK never reads the editor export tree. For a
  project selecting `rules → rules_id`, installing std adds defaults after the
  match; it cannot make a changed `rules_id` scope or provider byte pass.
- **LSP:** keep [contextual disk/overlay projection](../crates/kagari-analyzer/src/workspace/disk_project.rs)
  and importer-owned export aliases. Select the std defaults only when the
  canonical prelude is actually published and not owned by the project. The
  published file's effective overlay text may be used while its base exists;
  a retained overlay with no published base is not a selection. Supply the
  projected editor documents, the bundled core documents and the selected
  defaults to the same operation. Never substitute the embedded prelude text
  for an absent or edited published document.
- **SDK replay and edits:** retain the complete assembled snapshot and selected
  provider evidence. Recheck edited bytes against that retained selection and
  reuse its effective scopes; do not reacquire packages or apply defaults again.
  Compiler admission and Runtime installation still validate independent checked
  evidence. A prelude or an alias confers neither installation authority nor
  blanket implementation participation.

Keep deterministic input fingerprints: foundation includes canonical module
identities, source bytes and default aliases; selected std includes its defaults
and exact source via the SDK provider capture. The SDK additionally hashes raw
selection evidence and retains the compiler/environment identity. Fingerprints
exclude tooling paths, `FileId`s and callbacks; they never replace verification.
Invalidate affected disposable products if the input key changes. No format or
Runtime ABI version change is needed.

#### Migration and verification

Remove `kagari-package::library`, the separate std/foundation projection helpers
and the SDK and LSP caller-side default projections in this change; no forwarding
module or compatibility route. Keep only the SDK's distinct reserved-owner and
provider-evidence checks. Verify normal Cargo dependency graphs for package
acquisition, core bootstrap, the independent editor and the source-free SDK;
add the new source target to the negative feature-boundary checks in
[`check_features.py`](../scripts/check_features.py). Sample a core-only bootstrap
and its authored navigation, a strict project with std plus a custom provider
(matching capture, wrong scope, wrong bytes), and publication/removal of a prelude
with an open LSP overlay. At the source-layer owner, verify that the merge
preserves raw fingerprints and rejects conflicting aliases/preludes, absent
targets and duplicate document owners. Keep the existing independent executable
admission and source-free installation samples. Update the current-flow diagrams
after implementation. Use the same inventory traversals for installation and
export, checking that both see the single offered prelude module and only see
I/O on explicit selection. Type-slot seeding, editor module-tree refresh, and
HIR preparation remain separate checkpoints.

Reference: [rust-analyzer in Rust 1.90.0, `project-model/src/workspace.rs`](https://github.com/rust-lang/rust/blob/1.90.0/src/tools/rust-analyzer/crates/project-model/src/workspace.rs)
keeps `CargoWorkspace` and `Sysroot` separate in `ProjectWorkspace` and combines
their inputs in `to_crate_graph`. Borrow the acquisition/analysis-input split,
not Rust's sysroot discovery, default dependency precedence or Cargo graph rules.
Kagari embeds the foundation, selects std at the frontend and keeps Native
installation out of that graph.

## 2. Entry into HIR

### Reservation, references and checking

Authored HIR retains written references; ordinary resolution and checking select the declaration
and enforce category, arity, bounds, dependencies and access. Admission maps portable provider
references into that checked scope and checks the accessible namespace. A public re-export can
expose a public declaration inside a private module without exposing its defining path. Interning
a `DefinitionId` is not proof of a declaration, application, trait bound or implementation.

A new public session/reservation/body-builder framework remains a possible future authoring design,
not part of this implementation. Any such framework must reserve actual owners before filling
references, reject foreign/unfinished slots, retain binder ownership and publish no authority on
failure or cancellation. Current checked-library import uses explicit scope remapping.

### Source declarations and ordinary defaults

`native fn`, `native type` and `native host type` parse in the same grammar as ordinary
definitions. Only the last form declares a Host handle; it can declare fields but not
type parameters. `host` remains a name elsewhere. No spelling creates an executable binding. All input representations use common static rules;
implementation availability is not a declaration-authoring permission or an LSP-versus-execution
type system. Library inputs retain complete Script definitions/default bodies, including
Rust-embedded source; authoring location does not change implementation kind. Missing dependencies
are errors, not a reason to fabricate stripped traits or fake defaults.

The editor needs only source documents, their module identities and effective import
scopes. It checks fields, receiver and result types without Rust passing policies.
The compiler also validates registration requirements and concrete results, then
projects Host execution contracts at admission. Neither input route can fabricate
a runtime binding. Common checks derive reserved language roles, String/Range
constructors and the failure origin of `Result::Err` from owner and shape.

A possible future Script-body authoring API may retain actual block source and its exact range,
parsed under the owning signature and binder environment. It must preserve cancellation/limits,
source-view identity and body ownership; generated wrapper functions and string substitutions are
not a replacement for a real fragment entrypoint. That generalized API remains deferred.
Authored source retains complete Script blocks. Default methods can call private Native helpers
using ordinary module-qualified references to avoid parameter capture. Runtime-only registration
retains its own [ScriptExpr](../crates/kagari-types/src/declaration/script.rs) expression records;
these are not lowered by HIR.

### Origins, not mandatory generated text

HIR nodes retain ranges in the authored source, including recovery anchors. Inline modules
retain their logical AST and physical source offsets. Runtime-only registration can retain
scoped declaration attribution without source locations. Source-free loading remains valid;
debug capture omits unavailable positions rather than inventing implementation spans.

SDK preparation checks authored source independently of editor export. The exporter copies
the supplied text, not a rendered signature or a provider image. Those files are not
installation authority. Future build data must encode portable library/member attribution
and remap identities, not persist process-local handles.

### Library APIs versus compiler intrinsics

Output is an explicitly installed library. Private core Native helpers link
against [checked authored declarations](native-registration.md#private-core-native-bindings)
rather than frontend name exceptions. The former script reflection helpers are
removed; [script reflection](spec/reflection.md#optional-script-reflection) is a
separate design, not an extension of name lookup.

## 3. Declaration records

Functions, Native types, fields and impls use ordinary owned HIR tables and checked IDs. Native
fields share Field records with Script structs; FieldOwner names the actual struct or Native type.
There is no parallel registration-owned semantic signature catalog. Written Native signatures
carry no executable evidence. Admission checks ordered operation requirements, concrete results
and Host policy against the checked owners. The [language/type owner](../crates/kagari-hir/src/language/types.rs) interprets canonical
String and range constructors independently of storage representation or
Native methods on those types. Common identity, arity and shape checks apply; physical storage
and Rust adapters remain outside HIR.

### Core-model inputs and derived analysis

The implemented core is the complete binding-free declaration and body model together with its
explicit semantic environment and origins. All retained semantic results derive from these inputs
under common language rules. "Core" names ownership categories below, not a new `CoreHirModel`
container, parallel catalog, crate or authoring framework. Section 9 records the implemented
producer/consumer boundaries; concrete reference access/runtime design remains undecided.

#### Authoritative inputs to retain

The Rust declarations below are ownership sketches of the existing records, not standalone
compilable examples or new public APIs. Imports and visibility are omitted. Declaration collections
retain their existing records; selected-field projections of derived structures below are
explicitly marked and do not authorize dropping unshown semantic facts. These sketches describe
the implemented model; the Ref/RefMut removal boundary is described separately below.

**Module and node storage.** [Module](../crates/kagari-hir/src/hir/item.rs) owns `Module.nodes`,
the shared [HirNodes](../crates/kagari-hir/src/hir/nodes.rs) store.
[LoweredModule](../crates/kagari-hir/src/lower.rs) retains only the source and its module.

```rust,ignore
struct LoweredModule {
    source: Arc<SourceFile>, // Authored text, identity and revision.
    module: Module,
}

struct Module {
    attributes: Vec<AttributeFact>,
    uses: Vec<UseDecl>,
    items: Vec<Item>, // Top-level declaration order.
    functions: Vec<Function>,
    consts: Vec<ConstItem>,
    statics: Vec<StaticItem>,
    modules: Vec<ModuleDecl>,
    imports: Vec<Import>,
    structs: Vec<Struct>,
    native_types: Vec<NativeTypeDeclaration>,
    type_aliases: Vec<TypeAlias>,
    enums: Vec<Enum>,
    traits: Vec<TraitDef>,
    impls: Vec<Impl>,
    nodes: HirNodes,
    generic_params: Vec<GenericParam>, // Binder records indexed by GenericParamId.
}

struct HirNodes {
    arena: LoweringId,
    blocks: Vec<(HirOwner, BlockData)>,
    stmts: Vec<(HirOwner, StmtData)>,
    exprs: Vec<(HirOwner, ExprData)>,
    places: Vec<(HirOwner, PlaceData)>,
    patterns: Vec<(HirOwner, PatternData)>,
    types: Vec<(HirOwner, TypeData)>, // Declared type references, not inferred types.
    locals: Vec<(HirOwner, Local)>,
}
```

HirNodes is module-wide storage for declaration type references and all function/constant/static
body nodes, not one callable's implementation body. Owner-qualified vectors and lowering identity
are preserved; this introduces neither per-function allocation nor an arena allocator.
A Script function still selects its root with BlockId. BodyOwner, BodyRoot and CheckedBodyInput
continue to name actual semantic body owners, roots and checked views; do not rename them merely
to match the storage container.

The nodes retain child/evaluation order, real Script/default bodies and written references.
They contain no dedicated default recipes, forwarding substitutes, executable instructions
or live Runtime values.

**Callable declarations and static requirements.** Reuse the
[function records](../crates/kagari-hir/src/hir/item/function.rs). Native denotes external
implementation, never installed implementation.

```rust,ignore
struct Function {
    id: FunctionId,
    kind: FunctionKind,
    is_async: bool,
    visibility: Visibility,
    name: String,
    generic_params: Vec<GenericParamId>,
    bounds: Vec<TraitBound>,
    params: Vec<Param>,
    return_type: Option<TypeRefId>,
    implementation: FunctionImplementation,
}

enum FunctionImplementation {
    Required,
    Script(BlockId),
    Native(NativeContract),
}

struct NativeContract {
    host_policy: Option<HostCallPolicy>,
    // Ordered slots; repeated requirements stay distinct.
    callable_requirements: Vec<NativeCallableRequirement>,
    concrete_result: Option<Ty>,
}
```

There is no Native entry selector, provider identity, callback, codec or ABI adapter in these
records. The receiver’s Rust loan mode is not a HIR method-selection input.
Written Native declarations lower with empty evidence. Independent operation and result
contracts are checked at [admission](#b-remove-duplicate-registration-contracts-from-the-compiler-handoff).

**Type and member declarations.** Ordinary and Native fields share
[Field](../crates/kagari-hir/src/hir/item/adt.rs); no physical representation is attached.

```rust,ignore
struct NativeTypeDeclaration {
    id: NativeTypeId,
    is_host: bool, // Host handle, not a storage adapter.
    visibility: Visibility,
    name: String,
    generic_params: Vec<GenericParamId>,
    bounds: Vec<TraitBound>,
    trait_bounds: Vec<TraitRef>,
    fields: Vec<Field>,
}

struct Field {
    id: FieldId, // Includes the actual struct/Native declaration owner.
    visibility: Visibility,
    writeability: Writeability,
    name: String,
    ty: TypeRefId,
}

// Failure origin is derived later, after resolving the owner and payload types.
struct Variant {
    id: VariantId,
    name: String,
    payload: Vec<TypeRefId>,
}
```

Struct/enum/trait/impl records retain binder IDs, inline members and ordinary default links.
Authored binder records live in `Module.generic_params`. HIR checks field type,
visibility and `val`/`var`. The Host marker preserves handle identity in source;
it grants neither a Script constructor nor a loan. [Executable admission](../crates/kagari-hir/src/compile_input/program/source_registration.rs)
matches independent Host schemas, path evidence and callable policies to checked owners.

**Identity and origins.** Retain the existing DefinitionContext/DefinitionTable, declaration-to-
definition correspondence, module ownership, lowering-local IDs and explicit scope import/remapping.
A table entry alone proves no declaration or language obligation. There is no registration-only
HIR identity scope, global name lookup authority or universal node ID. HIR records carry a
[NodeOrigin](../crates/kagari-hir/src/hir/origin.rs) in the retained source, including recovery
anchors where needed.

Declared static contracts are essential inputs, not facts inferred from opaque Rust bodies. For
example, an ordered operation requirement or a Host access restriction cannot be reconstructed
from a function's parameter/result types alone. Their checked forms are derived; their declarations
must have an actual input owner. A semantic environment must include the necessary dependencies;
missing declarations remain errors rather than being obtained from a live Runtime.

`LoweredModule` retains the structural module and its authored source, not a registration
attachment bag.
`Module.native_types` contains both ordinary Native and Host handle declarations.
Constructor interpretation and physical representation have separate owners;
[9D](#d-remove-nativetypekind-as-the-mixed-hir-type-model) records their separate owners.

#### Reuse the existing package, module and namespace models

No additional "common module metadata" catalog is required. Reuse the existing
[package environment](../crates/kagari-source/src/package.rs):

```rust,ignore
struct PackageEnvironment {
    scopes: BTreeMap<PackageId, PackageScope>,
}

struct PackageScope {
    dependency_aliases: BTreeMap<String, PackageId>,
    prelude: Option<ModuleIdentity>,
    selection_fingerprint: Option<PackageSelectionFingerprint>,
}
```

Each [`SourceSnapshot`](../crates/kagari-source/src/source_database.rs) pairs the request's
documents with one `PackageEnvironment`; there are no per-module overrides. The
[import builder](../crates/kagari-hir/src/imports/builder.rs) consumes ordinary
lowered modules and the effective package environment. Library documents and
default imports enter the snapshot before HIR; see the pending
[library source input ownership](#library-source-input-ownership) split. An alias
makes a path available; reachability never grants private member access.
[AnalysisInputs](../crates/kagari-hir/src/analysis/inputs.rs) retains analysis settings;
replay also requires the frozen complete snapshot, including all library documents
and effective package scopes. `ModuleGraph`, `NamespaceCatalog`
and [`ModuleImportFacts`](../crates/kagari-hir/src/imports.rs) derive the graph, bindings and
reachability from actual declarations and these inputs, not a live implementation registry.

Package aliases resolve to existing package/module identities. Prelude contributions use the
existing `BindingOrigin::Prelude` and `NameEntry.implicit`; package bindings use
`BindingOrigin::Package`. Preserve strong/glob/implicit precedence, ambiguity and access checks.
Implicit bindings are not fabricated authored imports, duplicate member catalogs or input-origin
permissions. Explicit input dependencies and dependencies observed during resolution both reach
the existing graph; inspecting `use` leaves alone cannot recover the complete input closure.
[9E](#e-remove-loweredmodule-side-maps-by-assigning-actual-semantic-owners) records the common
package/module/import owners.

#### Derived structures and their limits

These are derived records or selected-field projections of existing records, not additional core
input owners. Unshown member, protocol, pattern, constraint and provenance facts remain required.

**Resolution output.** Existing declaration indexes, ModuleGraph, NamespaceCatalog, NameTable and
resolved local/import/exposure facts derive scope lookup and reachability. In particular:

```rust,ignore
struct ModuleImportFacts {
    directives: Vec<ImportDirective>,
    scope: Arc<NameTable>,
    diagnostics: Vec<Diagnostic>,
    dependencies: Vec<ModuleHandle>, // Resolved closure, not new dependency declarations.
}

struct NameEntry {
    strong: Vec<BindingCandidate>,
    globs: Vec<BindingCandidate>,
    implicit: Vec<BindingCandidate>,
}
```

These indexes add no privileged declarations. Each request derives them from its current inputs.

**Checked declarations.** BodySignatures/TypedFunction and AggregateCatalog resolve declared types,
binders, bounds, fields, trait/impl relationships, language roles and static Native contracts.
The following excerpt is in the semantic-signature owner, separate from structural Function above:

```rust,ignore
// Selected-field projection; parameter/binder identities and static contracts remain required.
struct TypedFunction {
    id: FunctionId,
    name: String,
    implementation: FunctionImplementation,
    generic_params: Vec<GenericParameterType>,
    bounds: HashMap<TypeId, Vec<NominalType>>,
    params: TypedParameterBuffer,
    return_type: TypeId,
}

// One checked Native kind, without an installed implementation selector.
enum FunctionImplementation {
    Required,
    Script,
    Native(NativeContract),
}
```

Raw declarations and checked output are different stages, not competing checked catalogs.
Admission checks independent Native requirements against these checked signatures, as in 9B.
Logical field/variant/member slots are not byte offsets.

**Checked bodies.** [TypeTable](../crates/kagari-hir/src/typeck/table.rs) and
[ModuleFacts](../crates/kagari-hir/src/semantic/body.rs) retain semantic results:

```rust,ignore
// Selected-field projection; existing coercion/protocol/pattern/constraint facts also remain.
struct TypeTable {
    type_refs: HashMap<TypeRefId, ResolvedTypeRef>,
    field_types: HashMap<FieldId, TypeId>,
    exprs: HashMap<ExprId, TypeId>,
    locals: HashMap<LocalId, TypeId>,
    places: HashMap<PlaceId, TypeId>,
    calls: HashMap<ExprId, ResolvedCall>,
    expr_fields: HashMap<ExprId, DefinitionId>,
    place_fields: HashMap<PlaceId, DefinitionId>,
    // Ordinary call facts; no dedicated default-call or implementation binding map.
}

struct ResolvedCall {
    target: CallTarget, // Declaration/member identity or semantic operation category.
    receiver: Option<ExprId>, // Evaluated once before explicit arguments.
    type_arguments: Vec<TypeId>,
    signature: Option<AppliedCallSignature>,
}

// Selected-field projection of checked body facts.
struct ModuleFacts {
    signatures: Arc<BodySignatures>,
    consts: HashMap<ConstId, TypeId>,
    const_values: HashMap<ConstId, ScalarValue>,
    type_table: TypeTable,
    valid_bodies: HashSet<FunctionId>,
    valid_static_initializers: HashSet<StaticId>,
}
```

Open generic binders/projections may be valid results; inference holes are temporary. No callback
address, linked entry, physical layout or ABI recipe belongs in these facts.

**Completion and compiler views.** Diagnostics and positive completion derive from checking;
CheckedCompilation/CheckedModule/CheckedBodyInput admit matching facts and dependency closures.

```rust,ignore
// Selected-field projection of the existing checked view, not another owned catalog.
struct CheckedModule<'a> {
    handle: ModuleHandle,
    lowered: &'a LoweredModule,
    environment: CheckedEnvironment<'a>,
    bodies: HashMap<BodyOwner, CheckedBodyInput<'a>>,
    provider: ProviderEvidence, // Admitted executable evidence for this owner.
}
```

Recovered/selected-body facts alone do not authorize compilation. Views check input ownership and
completion, not implementation availability or installed adapters. Retained snapshots and
analyzer/lint projections preserve or read these results in their original semantic environment,
identity scope, source revision, analysis scope and settings. Provider-only changes grant no static
authority. Editor indexes remain analyzer-owned.

The word "derived" does not require rerunning analysis for every consumer, storing every fact twice,
or discarding provenance. Share immutable results and their matching owners. Resolved call/member
facts remain compiler inputs so the backend does not repeat source name resolution or type checking.
Logical field/variant/member slots remain semantic positions, not byte offsets. Recognized compiler
intrinsics can retain their semantic operation category without carrying a runtime helper address.

Not every remaining Rust structure is a retained checking result. Inference variables, worklists,
recursion guards and local solver assumptions are temporary checking workspace; cancellation,
limits and snapshot ownership support analysis. Source revisions and optional origins are
retained input/provenance, not inferred from TypeTable. None of these creates another semantic
source of truth. Physical layouts, ABI/result adapters, actual Rust implementations, final links,
live services and Runtime generations belong outside this model and are supplied/validated later.

#### Derivation invariant and operation example

For the `answer()` example in [section 9](#boundary-and-operation-example), the core contains the
Native declaration, its declared signature, the call structure, identity context and complete
semantic environment. Resolution/checking derives the selected declaration and `() -> i32` call
contract without an implementation set. Supplying or removing a Rust implementation changes
linking's outcome, not those facts. The editor and compiler share the same static rules
when given equivalent documents, owners and package edges.

Every retained semantic field must therefore identify its authoritative core input and the rule
that derives it. A view must identify the result and validity context it reads. Facts needed
to preserve a guarantee have an actual core owner, rather than an unreviewed side map or removal
under the label "derived". This is the ownership criterion for the implemented A–E boundaries,
not authorization for another HIR storage, query-engine, provider or build-product redesign.

### Native argument semantics and Rust adaptation

An ordinary object parameter carries the existing object identity, not an implicit clone, Rust
reference or ownership transfer. Protected Object/Opaque handles preserve identity. Supported Rust
DTO/Serde extraction is binding conversion: no automatic writeback, alias-graph preservation or
hidden ownership transfer is promised. A mandatory observable snapshot needs its own explicit API.
Independent executable evidence can carry `HostCallPolicy`; a client call does not need a
passing policy to type-check. Initializer/effect evidence, Rust codecs and scoped borrow validation
stay at their execution owners. HIR has no parallel
passing-mode array, serialization flag or internal Rust-loan model.

### Native operation requirements

Ordered NativeCallableRequirement slots retain receiver, applied trait, actual trait-member identity
and method-owned arguments; repeated slots remain distinct. Signatures come from the member owner,
not a copied parameter/result schema. The shared checker verifies recursive type categories/arity,
scoped binders, owning-trait and associated-output bounds, method obligations and concrete interface
results. Owner-qualified Self obligations must be proved, not deferred like an unapplied declaration.
Rust bodies remain opaque; declared operation evidence is not Runtime name lookup.

### Native fields

Declared fields specify types, visibility and var/val, not Rust offsets or unrestricted references.
Reading an ordinary managed object field has an ordinary object-handle type. Val prevents slot
replacement, not mutation through another permitted alias.
Frontend field support does not implement new Runtime access adapters; unsupported executable
Native-field routes reject explicitly. Existing Host paths keep their own checked access semantics.

### Enum failure-origin metadata

HIR derives the `reports_failure` bit on the checked signature, not the authored variant.
Checking resolves the public canonical `Result<T, E>`, its ordered `Ok(T)` and `Err(E)`
members and their binder identities. Only that `Err` is marked.
Registered records and portable layouts retain the bit; verification rejects inconsistent
bits even for private or imported layouts without a local public declaration.

Runtime construction reads the verified bit. A fresh `Err` captures its bounded stack;
forwarding preserves the original trace. See [origin ownership and propagation](spec/error-reporting.md#origin-ownership-and-propagation).

### Ref / RefMut: removal boundary

The standard library no longer declares or exports `Ref<T>` or `RefMut<T>`, and the script
scoped-view behavior is gone. Neither spelling is reserved: a user-declared type with either name
follows ordinary generic rules and does not acquire borrow semantics. `Player.stats: Stats` and
other declarations of the former target types remain unchanged. See
[9G](#g-remove-script-reference-views) for the removed and preserved contracts.

## 4. Checked libraries and Rust providers

**Deferred whole-stack sketch:** not implemented or required by the current HIR scope. A future
registration/preparation redesign should directly produce a usable library; binary encoding is
an optional persistence/build integration choice, not a mandatory render/parse/register cycle.

```text
CheckedLibrary { contracts: Arc<LibraryContracts>, bodies: CheckedBodies }

LibraryContracts {
    definitions: DefinitionTable,
    modules: CheckedModuleMetadata,
    declarations: CheckedDeclarations,
    host_paths: HostPathContracts,
    body_contracts: BodyContracts,
}

NativeProvider {
    contracts: Arc<LibraryContracts>,
    functions: Map<DefinitionId, RustFunctionBinding>,
    types: Map<DefinitionId, RustTypeBinding>,
    paths: Map<HostPathId, RustPathBinding>,
}

RustTypeBinding {
    rust_type: RustTypeId,
    provider: GcProviderBinding,
    access: TypeAccessAdapter,
}
```

LibraryContracts owns checked declarations/relationships and body identities/entry requirements,
not HIR, code, callbacks or whole Programs. CheckedBodies owns frontend body facts separately.
A function's own DefinitionId is its binding identity; generated keys identify its ordinary
encoded definition-table entry, not another Native entry namespace. NativeImportId may still
index an executable import table. Runtime imports/remaps identities before accepting binding keys.

RustTypeBinding supplies a declared NativeManaged implementation, not automatic exposure of a
Rust type. GcProviderBinding uses the existing layout/scan/accounting/drop protocol, not another
heap or duplicate hook registry. Runtime drives roots, loans and mutation publication. Compiled
binding setup creates actual Rust TypeIds/codecs/GC adapters in the process and injects live
services; none are serialized. Only suitably immutable bindings share across recipients.

Admission rejects undeclared/duplicate/wrong-context bindings, missing demanded implementations
and incompatible required declaration/type/trait-reference/path metadata, including metadata unused
by a Native call. An origin marker, fingerprint or serialized checked flag grants no authority.

## 5. Calls, generics and reload

**Deferred execution design:** preserve current call/generic/reload behavior in this HIR change;
no new fixed-link preparation, application cache or provider lifecycle is required here.

| Case | Compilation | Recipient preparation |
| --- | --- | --- |
| Closed call | Check application, choose operations/results and demand closure; specialize where appropriate | Prepare identities, codecs, access and final links before publication |
| Shared entry, known closed environment | Emit shared code plus checked type/operation/construction arguments | Prepare the closed mapping before publication |
| Environment supplied later | Prebuild shared code and environment requirements | Authenticate/map supplied evidence at application admission, before entry; no HIR, trait solver or Rust codegen |
| Repeated admitted environment | No new compilation | Reuse valid prepared facts; retain actual-value/protection checks |

Reuse existing shared MIR semantics: ValueType::Generic describes tagged transport, while
SemanticSlots, binder/bound contracts, operation and construction evidence determine its type
and legality. A physical Generic tag alone is neither a template nor proof. Source-free Runtime
always receives executable shared entries, not a promise to lower a compiler template later.

```text
LinkedNativeCall { binding, signature, mapping, operations, result_adapter }
```

Final links belong to recipient publication/application records. Extend fixed-link preparation
for known closed shared/Native applications rather than only warming an evictable cache.
Keep dynamically supplied applications in existing bounded Runtime caches: exact linked member,
import, full generational environment, selected provider/operation dependencies and protection.
Current descriptor indexes use a 128-entry FIFO bound; do not introduce a global name/type cache.
Eviction/retirement can require preparation again; cached descriptors do not keep active managed
applications alive or grant authority. Retain actual environment/body/provider edges and roots.

NativeCall is a temporary exclusive Runtime activation over protected operands and pending results.
End physical loans before GC/reentry; all exits retire the admitted suffix. Actual values,
generations, loans, roots, cancellation and result publication remain checked. Ordinary calls use
current implementations; closures/Futures/admitted frames retain selected bodies/providers, and
their ordinary inner calls still use current links. Refresh target-dependent mappings on reload.

## 6. Preparation and standard-library scale

**Deferred binary products:** binary formats versus generated Rust tables, producer ownership
and startup-cost work need a separate design. The [implemented source export](#host-build-exports-independent-editor-reads)
is independent: the Host chooses its build trigger, and the editor consumes ordinary files.

### Private product and compiler/bootstrap boundary

```text
LibraryBuildProduct {
    semantic_key,       // model + explicit config + authored inputs + dependency semantic keys
    target_requirements, // portable applicability constraints, not HOST-selected layouts
    contracts: LibraryContracts,
    executable_code: SharedBytecodeLibrary,
    compiler_templates: MirLibrary,
}

MirLibrary {
    definition_scope, contracts_identity,
    modules: existing_typed_MIR_records,
    typed_imports, body_owners_and_default_applications,
    source_availability,
}
```

These are sections owned by contract/bytecode/MIR, not one large record forced into contract.
Compiler assembles them. Reuse existing MIR instructions, SemanticSlots and scoped types with
library import metadata; do not invent a second body IR. Runtime reads contracts/executable code;
application tooling reads templates. No HIR handles, callback pointers, Rust TypeIds, physical GC
hooks or live Runtime environments are encoded.

The library producer checks every owned Script/default body, even unused ones, and lowers it
under canonical Self/trait/method binders. External dependencies remain typed imports and bound
operations remain evidence slots. Include owned closure/resume bodies, but do not enumerate
impl-inherited defaults or recursively specialize imported bodies just to export one library.
Body/default-application metadata records ownership and relationships, not an all-impl closure.
Executable imports resolve to existing shared executable entries with checked applications. Only
application compilation may create specializations from MIR templates. A source-free link with
missing executable coverage fails; it never invokes the producer or compiler. The existing
program demand scheduler closes actual application executable requirements.

Verify local bodies against explicit import contracts, then verify the complete selected executable
graph after relocation. Factor shared verification, never weaken complete-program checks or emit
placeholder bodies. Symbolic default export and import-aware verification are required compiler
work, not claims that today's program compiler can already emit this product unchanged.

### Build integration shared by stdlib and business libraries

```text
library build.rs -> compiler[source] -> HIR / MIR / bytecode / contract
                 -> dependency canonical build-data sections

library target code -> runtime / contract / bytecode + target dependencies
```

The producer has no production dependency on stdlib or the crate it is building. Owned .kgr/
structured inputs are readable by build.rs without calling that target crate's modules() or
binding constructors. Producer outputs private data and declaration-key glue to OUT_DIR; target
code embeds matching data and compiles adapter setup. No new producer crate or recursive Cargo.

Do not consume a build-dependency's HOST-selected embedded product as if it described TARGET.
Start with one explicit canonical semantic configuration; libraries needing variants expose a
finite explicit configuration set independently of HOST feature selection. The proposed accessor is:

```text
dependency.canonical_data(configuration)
    -> embedded bytes + frontend-free identity/requirement descriptors
```

It returns already-produced canonical contracts/MIR/bytecode, independent of the accessor's
HOST-selected features; it performs no checking, MIR production or binding construction.
The actual TARGET-selected semantic key is exported separately. HOST build-dependencies may
include the frontend; the deployed TARGET normal dependency graph must not.
Consumer build.rs
selects dependency configurations and validates requirements against TARGET/CARGO_CFG_TARGET_*;
relevant features map to explicit semantic inputs, not hidden host cfg! decisions.

Generated target integration checks actual target dependency semantic keys against the selected
keys. Mismatch fails the build; do not guess dependency features, search OUT_DIR paths, or silently
substitute HOST semantics. Physical layouts, Rust code/hooks and native/AOT objects stay target-
local. Target-specific machine code is not part of these canonical data sections.

Cargo tracks author files/configuration and producer dependencies. Compare HOST/TARGET selections
using semantic keys, not entire product envelopes. Semantic target differences require an explicit
semantic configuration. Validate portable target requirements separately; target-specific prepared
code/artifacts carry their actual target/configuration identity. Write outputs only when contents
change. Reuse unchanged builds, invalidate/rebuild stale private data. No public binary compatibility,
legacy reader or migration layer; users neither manage the encoding nor deploy an intermediate
file. Embedded data survives in its matching executable. Existing KBC/ABI contracts remain separate.

### Native API discovery for tooling

The SDK publishes authored editor input byte-for-byte, not as the proposed
private library binaries. Complete Script defaults remain bodies. Publishing
`native host type Player` does not change its `===` or protocol rules, or install
an adapter.

#### Host build exports, independent editor reads

Generated `.kgr` is a build output for another process. The
[SDK exporter](../crates/kagari/src/declaration_export.rs) and the
[stdio server](../crates/kagari-analyzer/src/server.rs) share the disk contract, not
memory or registration records. See the [SDK guide](native-registration.md#analysis-and-declaration-presentation).

```text
Host-chosen trigger → SDK: ModuleDecl text + manifest or explicit directory → rebuild .kgr tree → exit
Editor later: project sources + exported sources + project import settings → ordinary HIR
```

**Host owns the trigger and the declarations.** Keep one declaration of the script API. For
example, the exporter needs the declaration of `Player.hp: i32`; only the application needs the
adapter that reads `hp` from a live player. To export during ordinary `cargo build`, the Host
can put its declarations in a shared crate used by the application as a normal dependency and by
its [`build.rs`](https://doc.rust-lang.org/cargo/reference/build-scripts.html) as a build dependency.
That crate layout is a Host choice, not a Kagari requirement. A Cargo workspace task or a Python
script invoking a small Rust exporter can call the same SDK entrypoint. A build script runs before
the target is compiled: export success means the declarations were published, not that the Host
binary linked. A Host that wants post-build publication can schedule the exporter after linking.

**The importer supplies its name.** Both export entrypoints accept `&[ModuleDecl]`.
Each document has a canonical owner and authored text. If `shop` uses
`items::api::Token`, the selected package scope binds `items` to the appropriate
package, and HIR checks the actual declaration and access. The exporter checks
syntax and paths, not type identities or dependency selection. There is no type-only
catalog, fallback alias or generated import table.

**Disk contract: the path is the module identity.** No `index.toml`, manifest of generated files or
per-importer `scopes` file. The editor defaults to `target/kagari/declarations/` relative to the
project manifest; `declarations_dir` overrides it. `export_project_declarations` uses the same
manifest-to-directory resolution without loading project sources or resolving a package graph.
A missing or invalid manifest fails before publication. Hosts that supply a directory directly
use `export_declarations` instead. Each call publishes only the supplied whole batch. To expose
stdlib and a business API together, combine the chosen authored declarations in one call.
Installing stdlib does not export anything. For example, with canonical package ID `acme-game`:

```text
target/kagari/declarations/
├── acme-game.kgr              # package root, module path [] (only if exported)
└── acme-game/
    ├── api.kgr                # ["api"]
    └── api/
        └── player.kgr         # ["api", "player"]
```

Remove the final `.kgr` suffix; the first relative component is the canonical `PackageId`, the
remaining components must be valid module identifiers. `api-v2` cannot be a module segment,
and the reserved contextual type `Self` cannot name a declaration. These rules do not require a
standalone filename to be an identifier. The writer applies the inverse path rule. Both use the same
reversible, filesystem-safe component encoding: a `/` or `%` inside an opaque package ID is data,
not a separator or an escape supplied by the caller. Reject noncanonical paths, filesystem name
collisions and paths escaping the export root. No root stub or `mod` declarations are required to
discover child exports. This convention is for generated documents, not a change to ordinary
[source package discovery](spec/packages.md#manifests).

**Editor loading.** Scan at startup and capture exported sources using their real paths
for navigation. Opening and editing use the ordinary editor overlay, not a disk-text
comparison. If an editor opens a new file before discovery, the scan binds its canonical
module without replacing the buffer or changing its `FileId`. A missing directory
supplies no exports. Decoded paths establish ownership, not visibility or ordinary package
aliases. Editor standard import selection uses the exact published `(std, ["prelude"])`
identity, without a flag or sidecar; unrelated `prelude.kgr` files stay ordinary modules.
The project supplies its import scopes, and shared library assembly completes the snapshot
before HIR resolves written names across user, core/alloc and exported modules together.
`[dependencies]` binds project aliases; an optional `[declaration_imports."<package>"]`
table supplies aliases specifically for a generated importer package. Adding a user
caller through a project's existing alias does not require exporting the Host again.
Independent workspace members can bind the same alias to different exact local package selections;
queries follow the caller's edge. A shared source file has one physical overlay, but each owning
selection analyzes it with its own dependency closure and canonical module identities. One member's
declared closure still cannot select two versions of one family. A dependency name alone does not activate impls: a resolved reference such as
`use extension as _;` includes the provider for method lookup and overlap checking without
introducing a local name. See [package checking](spec/packages.md#checking-and-host-entries).

**Direct rebuild, not a transaction.** The Host supplies a dedicated directory and exclusive
write access. The writer validates the batch, paths and existing entries first, removes only
inspected files and empty directories, then recreates the root and writes in place. It does not
touch a staging or backup sibling or take a lock. There is no ownership marker: canonical `.kgr`
files in that directory are disposable. An I/O error after removal may leave partial output.

**Refresh means eventual convergence, not an atomic generation.** The workspace's watched
rescan accepts transient absence (even of a configured directory) or a partial tree. If the official prelude is absent, new requests continue without it. A later scan after
writes settle restores the selection without a completion marker. A rejected scan leaves the
previous inputs intact. Rescans update only the export-owned base; an open buffer remains the
active source even if that base disappears, but cannot keep a retired prelude selected. Closing
reveals the latest disk base or removes the source if its export was retired. Import
bindings follow the effective sources, and retained snapshots keep their own bytes and scopes.
The [stdio watcher](../crates/kagari-analyzer/src/watch.rs)
registers for the exact first missing parent, then the export root and its descendants once the
parents exist. Each acknowledged registration triggers a rescan; only then can the old watch
retire. Clients with dynamic registration refresh automatically; others can request
`kagari/refreshDeclarations`.

The [process acceptance](../scripts/test_declaration_export.py) exercises a Host's
`game::api::number` declaration with an exporter that exits before a separate
analyzer starts. Its client advertises watch support, waits for registration and sends file events for directory
removal/recreation. It checks navigation and diagnostics for an edited export, revealing
its new disk base on close, and fresh-reader behavior after a batch rejected before writing. Separately, live **Zed 1.30.2 on Windows** picked up the first export
under an ignored `target` and refreshed after the export directory was deleted and recreated,
without manual refresh. This result is specific to that client and platform.

### Proposed: declaration error ownership

**Status: needs rebasing; not implemented.** This proposal was written for the retired
structured frontend. The assembly, preview and rendering references below describe the old
boundary, not APIs to restore. Review the proposal against the surviving boundaries before
considering implementation.

A caller should be able to distinguish a bad
registration, an inconsistent selection of providers, an unspellable reference, cancellation and
an I/O failure without reading English text. This concerns the declaration paths through Types,
HIR, Runtime registration and the SDK. It does not change the language, package selection, ABI,
export layout or ordinary script diagnostics.

At the time of the proposal, [`DeclarationError(pub String)`](../crates/kagari-types/src/declaration/module.rs)
served all of those crates. A failure from HIR became `Debug` text during old engine
construction and `Display` text during [source analysis](../crates/kagari/src/engine/source.rs).
Changing the derive on the string wrapper would not preserve the structured cause.

#### Types to define and keep

Assign an error to the operation that can establish the failure. The following are proposed Rust
names and payloads. The variant examples specify meaningful distinctions, not one variant per
existing sentence.

| Owner / decision | Returned by | What it owns or wraps |
| --- | --- | --- |
| **Types: replace** the tuple struct with `declaration::error::DeclarationError` | `ModuleDecl` validation and identity collection, catalog selection | Facts about the supplied records: e.g. invalid declaration name, missing Script body, or incompatible impl contract. Keep names as data, not as messages. Wrap the existing identity, validation and type-transform errors where those checks supply the cause. |
| **HIR: add `DeclarationAssemblyError`** | Structured provider adoption and preview validation (retired) | A batch or selection is required to see the failure: duplicate module providers or `SelectedSignature { module, source: TypeTransformError }` for preview. Wrap `DeclarationError` for invalid input records; do not reclassify them as selection mismatches. |
| **HIR: extend `AnalysisError`** | Analysis input preparation, importer setup, attachment of structured records to HIR | Replace the `NativeApi(DeclarationError)` catch-all with typed causes: assembly, direct record validation, source acquisition and HIR-specific failures such as competing source/registered owners or conflicting package bindings. Keep existing identity/import/invalid-range cases. No separate preparation-wide error is needed just to relay them. |
| **HIR: add `DeclarationRenderError` while callers remain** | Preview and snapshot renderers (retired) | Failure to express a reference or re-export: e.g. `MissingDependencyName { target: PackageId }`, ambiguous bindings or a namespace collision with the conflicting name and namespace. Retain scoped identity/record errors if rendering discovers them. Preview can relay provider validation failure. |
| **Runtime: add `DefaultLoweringError`** | [`lower_default`](../crates/kagari-runtime/src/native/builder/default_lowering.rs) | Wrong template kind, duplicate receiver/parameter lift or unsupported lift argument; wrap scoped identity and `TypeTransformError` for substitution, normalization and limits. Do not return a HIR error or call these failures invalid module declarations. |
| **SDK: extend `EmbeddingError`; leave authored export separate** | Engine construction and analysis; project/directory export | Add a source-feature-gated `EmbeddingError::Analysis(AnalysisError)` for non-cancelled query failures on both engine routes. Keep `DeclarationExportError::{Project, Syntax, Directory}`: the exporter checks the manifest, authored syntax and output tree, not selected signatures or spellings. |

**Reuse leaf errors.** `DefinitionTableError`, `DefinitionMappingError`, `ModuleIdentityError`,
`SourceDatabaseError`, `TypeTransformError` and `DeclarationValidationError` stay with their
owners; implement `Display`/`Error` and expose nested causes there where necessary. If a validator
only knows `Invalid` or `LimitExceeded`, propagate that fact. For example, the current application
validator does not always return the offending type. Assembly knows the importing module; it
must not invent an expected kind or attach a bare analysis-local ID to identify the culprit.
Do not add a workspace-wide error, `Other(String)`, or a crate wrapper for a pure pass-through.

#### Where errors change meaning

Consider `shop::get() -> items::Token`, where `items` names the `inventory` package:

- If request and inferred bindings disagree on what `items` names, HIR input preparation
  reports a conflicting package binding before solving imports.
- Supply a structured signature inconsistent with the selected `inventory` type: preview validation
  reports `SelectedSignature` for `shop`. If the target type is valid but inaccessible to the
  snapshot's importer, snapshot rendering reports that it cannot spell the reference. Neither
  failure comes from SDK export, which publishes authored bytes without resolving `items`.
- Deny a write to `shop/api.kgr`: the SDK returns `Directory`, retaining the operation, physical
  path and underlying I/O error. No changes to publication or rollback behavior follow from this design.

Use the standard Rust [`Error::source`](https://doc.rust-lang.org/std/error/trait.Error.html#method.source)
chain. Use `#[from]` for an unambiguous conversion without extra context, `#[source]` when the
caller adds a module or operation, and a manual `From`/match when the category must change.
Give each field to the layer that knows it; do not require a caller to walk `source()` and
downcast just to distinguish public export stages.

- **Cancellation is control flow.** Normalize `Cancelled` from mapping, validation, transforms
  and source capture at the cancellable boundary: HIR queries return `AnalysisError::Cancelled`,
  the SDK returns `EmbeddingError::Cancelled`, and Runtime reports cancellation rather than a
  metadata conflict. Keep non-cancellation causes intact. The standalone SDK exporter still has
  no public cancellation token.
- **Registration is not execution.** At the existing Runtime registration boundary, preserve
  declaration and default-lowering causes as concrete `ErrorReason` payloads instead of passing
  them through the text-only `conflict` helper. For non-cancelled failures currently classified
  as `MetadataConflict`, retain that kind and code. Keep `RuntimeError`'s clone/equality, source
  chain and retained-size accounting; do not replace its reason with `Box<dyn Error>`.
- **Diagnostics are not infrastructure errors.** Script checking still produces diagnostics
  with codes and source ranges. If engine construction rejects diagnostics in registered Script
  bodies, carry those records and their origin rather than printing a debug list. Preserve the
  existing outer SDK code where that boundary promises it (`KG_SOURCE_INPUT` for non-cancelled
  declaration input failures); do not turn user script errors into registration variants.

#### Migration and acceptance

1. Replace the Types error at its owner. Split checks that currently merge different reasons;
   preserve existing checks, order of rejection and scoped identity validation. Do not leave
   string constructors or forwarding aliases for downstream callers.
2. Migrate HIR assembly/analysis/render and Runtime default lowering at their own boundaries,
   including consumers that currently stringify the result. Use one HIR-to-SDK mapping for
   engine construction and analysis. This changes Rust error APIs,
   not artifact versions. Do not expand the migration to unrelated compiler or execution errors.
3. Strengthen existing tests at the layer with the evidence: match the conflicting alias;
   distinguish selection from missing spelling; check that the same HIR cause reaches
   both engine routes. Exercise cancellation and a non-cancelled lowering failure, including
   the public kind/source at registration. Keep one process-level assertion that a user can
   identify the offending module/path; do not use `Debug` equality or English substring checks
   as substitutes for typed assertions in Rust. Verify the source-disabled SDK still builds.

### Production versus installation

In the proposed private-product design (not the current publication API):

| Stage | Work |
| --- | --- |
| Host/library build | Check fixed inputs, export typed templates/shared code, compile Rust adapters |
| Business script compile | Finalize actual source dependencies, check calls/applications, select operations and demanded products |
| Detached preparation | Validate/share immutable products without recipient authority |
| Install/publication | Inject live services, import identities, match Provider, prepare necessary mappings and atomically link |
| Invocation | Execute prepared adapters with actual-value and execution checks |

Runtime never reparses/rechecks fixed library declarations. Installing a large library is not
promised O(1): decoding/verification, recipient identities and final links remain necessary.
Demand closure includes layouts, interface slots, callbacks, result adapters and retained
computations; arbitrary Rust callbacks do not imply no dependencies. Share immutable data where
valid, not Runtime authority. Some dynamic environments still need first-admission preparation.

## 7. Replacement boundaries and acceptance

Phases 1–3 implemented the binding-free frontend/compiler handoff, ordinary default bodies and
separate Runtime implementation/authentication boundary described below. The authored-only
cutover replaces the structured input without implying new Runtime field adapters, provider
products, binary formats, GC adapters or startup improvements. Reflection/output behavior, roots,
cancellation and current-versus-retained reload selection retain their existing owners.

Exact source packaging, installed implementation agreement, semantic authentication
and malformed-input rejection are separate obligations. The [roadmap](implementation-roadmap.md#native-model-replacement)
owns follow-up sequencing; this document does not record test counts or claim
performance or backend/platform acceptance.

## 8. Review decisions and limits

Implemented decisions are unified Native syntax, ordinary HIR ownership, access-checked
exposures, authored source origins and common static analysis without binding state.
Review repairs preserve module-qualified helper selection under parameter shadowing, explicit
package-alias precedence, canonical constructor identity and shape checks, and
conversion rejection for extra obligations unsupported by intrinsic derivation. These are common
semantic rules, not input-origin privileges. Source-free materialization provenance and independent
Runtime authentication are distinct contracts, detailed in 9F; neither is inferred from a passing
signature check or an artifact-supplied digest.

Remaining directions require separate authorization: registration/provider products, reusable
preparation and generic/link caches, binary versus generated-code prebuild representation,
producer/bootstrap and HOST/TARGET configuration, standalone MIR/shared libraries, and any
replacement for the script reference views.
Reference representation, access API and lifetime policy remain undecided. Existing
preparation/workflow is active, not an obsolete compatibility reader. The roadmap owns the removal
checkpoint; it does not schedule a replacement reference feature.

## 9. Frontend and linking boundary remediation

A–F describe the ownership established by phases 1–3 as it stands after the authored-only
cutover. Their headings remain stable link anchors, not pending work or a completed checklist
ledger. G records the reference feature removal; sections 4–6 discuss deferred provider/build designs.

### Boundary and operation example

```text
provider, bundled and user .kgr -> parse/lower -> common semantic checking
                                                            |
                                                   checked declaration/call facts
                                                            |
callback-free provider evidence -----------------------> admission
                                                            |
external Native implementations -----------------------> linking
                                                                 |
                                                   executable publication
```

For `pub native fn answer() -> i32;`, ordinary checking accepts `val value: i32 = answer();`
without looking up a Rust entry. The checked signature remains Native. Compilation needs matching
callback-free evidence at admission; Runtime linking independently rejects missing, duplicate or
incompatible implementations. Supplying a matching binding does not change HIR or recheck types
under a registration privilege.

This is not authorization to weaken executable verification or admit unsupported Native field
operations. Backend capability checks and linking checks still apply at their proper boundaries.
No new provider/prebuild product, Runtime-to-HIR edge or public registration DSL is required.

### A. Remove registration-dependent HIR state and rules

**Implemented ownership.** [LoweredModule](../crates/kagari-hir/src/lower.rs) retains source
and module. [HirNodes](../crates/kagari-hir/src/hir/nodes.rs) stores module-wide nodes
with their origins and preserves semantic body identities and owner/lowering checks. HIR has no
installed Native entry selector or registered/external permission bit.

[Checked signatures](../crates/kagari-hir/src/semantic/signatures.rs) distinguish Required, Script
and Native(NativeContract), without a bound/unbound semantic split. Common declaration, body,
application and bound checking needs no implementation registry. Coherence and conversion
eligibility use the [package orphan rule](../crates/kagari-types/src/declaration/ownership.rs).
A local trait suffices. For a foreign trait, scan the receiver then trait arguments:
require a local input type and no uncovered impl parameter before it. `From`/`TryFrom`
follow this rule, including for Host types. A Host result must still be a genuine handle.
Overlap, access, bounds and signature agreement are separate; inherent impls have their own rule.
[Compiler admission](../crates/kagari-hir/src/compile_input/program.rs) requires a checked complete
dependency closure, positive body evidence and supported executable operations. A
source-declared Host owner without independent schema evidence fails with `MissingHostSchema`,
even when fieldless and unused. [Lint](../crates/kagari-lint/src/lib.rs) uses the root package's
analysis scope rather than registration status.

### B. Remove duplicate registration contracts from the compiler handoff

**Implemented ownership.** The authored signature determines ordinary call selection.
[CheckedModule](../crates/kagari-hir/src/compile_input/program.rs) exposes checked environments
and body views. Its [provider admission](../crates/kagari-hir/src/compile_input/program/source_registration.rs)
maps evidence into the checked identity scope and verifies schemas, storage, paths, callable
signatures, ordered operation requirements and concrete results. Receiver policies are executable
evidence, not inputs to script method selection.

[Compiler ABI projection](../crates/kagari-compiler/src/source/lower/abi.rs) derives executable
Native declarations from these checked facts. Applied signatures, bounds, Host policy, ordered
operations, effects and result adapters retain independent executable validation. Implementation
selectors and Rust adapters remain composition/linking inputs. Expected source-trait agreement
does not require copying expected traits into HIR. The [compiler](../crates/kagari-compiler/src/source/program/trait_requirements.rs)
derives portable trait requirements from checked owners. Runtime independently checks
[installation trait requirements](../crates/kagari-runtime/src/native/registry/dependencies.rs)
and [matches installed implementations](../crates/kagari-runtime/src/native/registry/matching.rs).

### C. Replace NativeDefault recipes with ordinary definitions and calls

**Implemented ownership.** Authored defaults are ordinary Script blocks and may call a private
Native helper by its written path. Module-qualified references prevent same-named parameters from
capturing those calls. Runtime-only [default authoring](../crates/kagari-runtime/src/native/builder/default_lowering.rs)
can supply an ordinary Script expression and a separately declared private Native helper.
[`ModuleDecl.script_bodies`](../crates/kagari-types/src/declaration/module.rs) retains those
expressions for executable registration and authentication, not as an input to HIR.

Resolution, [ordinary call facts](../crates/kagari-hir/src/typeck/table.rs), checked body views and
[generic instance planning](../crates/kagari-compiler/src/source/lower/instances/calls.rs) carry
defaults through compilation. Trait, receiver, method and associated-output substitutions remain
checked; Required members stay Required and genuine Native defaults stay Native declarations.
Dedicated default applications, forwarding-call tables and portable default recipes are removed.
Unpublished affected products are disposable: no compatibility reader or routine format/ABI bump
is introduced. Source-free materialization and semantic authentication have the distinct owners in 9F.

### D. Remove NativeTypeKind as the mixed HIR type model

**Implemented ownership.** [Language constructor identities](../crates/kagari-types/src/declaration/native.rs)
and [HIR type interpretation](../crates/kagari-hir/src/language/types.rs) select String and Range semantics independently of Native storage classification.
[Common declaration checking](../crates/kagari-hir/src/language/types.rs) checks visibility,
arity, fields, bounds and Host conflicts at the canonical definition. Actual declarations establish constructor ownership; a table entry
or same-named user type alone is insufficient. Impl ownership derives from these checked owners
and ordinary nominal identities, never registered/external source privileges.

[NativeTypeDeclaration](../crates/kagari-hir/src/hir/item/adt.rs) owns identity, binders, bounds,
fields and the `is_host` category. Physical layouts and Rust
storage/access adapters belong to executable representation and installation. Unsupported Native
field execution still rejects. [9G](#g-remove-script-reference-views) removes the script wrapper
route; it does not select replacement access semantics.

### E. Remove LoweredModule side maps by assigning actual semantic owners

**Implemented ownership.** Static facts now belong to the common inputs and actual declarations:

| Fact | Owner and contract |
| --- | --- |
| Dependency edges, aliases and preludes | One [`PackageEnvironment`](../crates/kagari-source/src/package.rs) per source snapshot; the [import graph builder](../crates/kagari-hir/src/imports/builder.rs) looks up the effective importing package's scope. An accessible selected prelude supplies private, low-priority bindings from its public exports. |
| Resolved edges and exposure | ModuleGraph/ModuleImportFacts and the [namespace catalog](../crates/kagari-hir/src/imports/catalog.rs); explicit and observed dependencies retain reachability without granting private access. |
| Re-exports and failure origin | The solver checks written `pub use` leaves in both namespaces. The checked canonical `Result::Err` signature supplies `reports_failure`. |
| Conversions and defaults | The checked forward conversion signature identifies the relationship. Omission inherits a default; a matching explicit impl wins, and a mismatched signature rejects. |
| Host and Native calls | The declared receiver, parameters and result govern client calls; registered operation slots, concrete results and Host policy are not editor inputs. |
| Language roles and constructors | Canonical declaration ownership plus [independent role/shape checks](../crates/kagari-hir/src/language/items/shapes.rs); no foundation flag, attribute allowlist or registration privilege. |

Conversion relationships must name actual accessible targets; extra supertraits/bounds unsupported
by intrinsic derivation reject. [Immutable analysis settings](../crates/kagari-hir/src/analysis/inputs.rs)
are separate from the complete source snapshot. The HIR environment fingerprint covers query
settings; the snapshot carries the documents and effective package environment for the request.

### F. Adapt producers and consumers across the pipeline

**Implemented pipeline.** [SDK provider preparation](../crates/kagari/src/engine/source_providers.rs)
checks authored documents and prepares the installation separately from later analysis. Standard
library source consumers also use authored documents; frontend-free consumers use a verified
provider image. [SDK export](../crates/kagari/src/declaration_export.rs) publishes authored text
without rendering or installing bindings. Analyzer and lint read checked facts and their origins,
not installed entries.

The compiler consumes [checked environments and bodies](../crates/kagari-hir/src/compile_input/program.rs),
projects [executable ABI contracts](../crates/kagari-compiler/src/source/lower/abi.rs) and plans
ordinary generic/default calls without rereading a registration catalog or re-resolving source.
Generic substitution, associated outputs, ordered effects, demand closure, unsupported-capability
rejection and Native imports remain explicit. The static `concrete_result` constraint preserves
the `C: I` proof and applied interface selection through
[compiler result planning](../crates/kagari-compiler/src/source/lower/instances/results.rs),
[portable adapter validation](../crates/kagari-contract/src/native_import/result.rs) and
[Runtime result checks](../crates/kagari-runtime/src/native/result.rs); invocation does not run a
trait solver to recover missing evidence.

**Source-free provenance is not semantic authentication.** Portable interface `method_origins`
associate an impl-owned placement with its canonical authored trait member.
[Contract verification](../crates/kagari-contract/src/types/verify.rs) checks those relationships,
applied signatures/bounds, placement and implementation identity.
[Materialization verification](../crates/kagari-contract/src/types/materialization.rs) ties placed
Script identities to portable source/body records already checked against instructions by
[bytecode program verification](../crates/kagari-bytecode/src/program.rs). These checks establish
internal consistency and materialization provenance; they do not authenticate installed library
semantics. An attacker can change a product's body, origin and digest together. A Script-kind or
signature match, coherent origins or a self-consistent instruction certificate is not an
independent authority for an inherited installed body.

[Runtime Script authentication](../crates/kagari-runtime/src/native/registry/scripts.rs) retains
the installed module's canonical ScriptExpr and function contract independently of the product.
It reads an actual bytecode call/value trace and compares callee identities, argument flow,
ordered calls, type applications, signatures and returned value with that installed expression.
Trait/receiver/method binders are applied before comparison; associated projections and families
are normalized through the checked applied impl's outputs, with unrelated projections left
symbolic and invalid/cyclic transforms rejected. Authentication does not parse source, invoke HIR,
trust compiler assertions about expected instructions, or rerun trait selection. Unsupported
instructions/effects reject rather than being skipped. A product claiming an inherited installed Script body must match its canonical
expression. An explicit impl selects its own method instead. Ordinary authored traits
without an installed owner do not require registration. This authenticator covers the current ScriptExpr grammar,
not arbitrary future block-source semantics. Portable source/body evidence requires no physical
source file or complete authored-source manifest.

[Native linking](../crates/kagari-runtime/src/native/registry.rs) independently matches installed
entries and [ordinary Native materializations](../crates/kagari-runtime/src/native/registry/matching.rs).
Runtime's actual NativeBinding objects, storage/access adapters, value checks, roots, loans,
result publication, reentry/trap cleanup and generation ownership remain valid execution-side
mechanisms. Missing demanded implementations, duplicates, wrong-context bindings and signature,
policy, ordered-operation or result mismatches remain errors. Cancellation and ordinary-current
versus retained-body reload selection are unchanged. Runtime depends on neither HIR nor a compiler
to manufacture absent executable products.

These adaptations introduce no compatibility reader, routine ABI/format bump, provider/prebuild
product or new reference operation. Wider Native backend/platform
support remains deferred; executable validation and the roadmap's known failures are not waived.

### G. Remove script reference views

**Implemented boundary.** Script can no longer receive an external Rust `Player` through the
former `RefMut<Player>` wrapper and call its projected `heal` method. The
[SDK example](../crates/kagari/examples/scoped_host.rs) instead uses a nominal `Player` backed by
runtime-owned Opaque storage. There is no replacement type, placeholder, alias, or compatibility route.

The removal spans these layers as one checkpoint; no runnable carrier remains without its source
or executable safety rules.

1. **Standard library and HIR.** The foundation, prelude and declaration exports no longer supply
   the built-in declarations or re-exports. HIR no longer supplies their special constructor
   checks, field and method projection, implicit narrowing or carrier-specific
   escape/suspension rules. Ordinary generics and other language constructors remain;
   Host handle lifetimes and loans have separate execution checks.
2. **Compiler, verification, Runtime and SDK.** The dedicated reference type, transport, lowering,
   verifier rules and Rust-to-script lending entrypoints are removed. Independent executable
   validation must not admit the removed carrier or reinterpret it as another type in an artifact.
   `HostScope` and `execute_scoped` remain for routes such as
   [manual Host adapters](../crates/kagari-stdlib/src/tests/execution/native_boundary/native_boundary_conversion/host_adapter.rs).
   `Opaque<T>`, Host paths and checked short Rust loans retain their ownership, aliasing, reload and
   cleanup guarantees. `receiver_access` still describes binding/access checks, not wrapper lookup.
3. **Consumers and acceptance.** Examples and specs use the retained APIs. Discard affected
   unpublished artifacts/caches; no compatibility reader or routine ABI bump.
   Check the standard names are absent and same-named user types act like ordinary types. Retain focused source-free and actual Host/Opaque call regressions,
   preserving distinct loan and cleanup assertions. Checks using the retired wire encoding were
   temporary migration probes, not maintained historical fixtures. Run the repository's local
   structure, fmt, workspace all-target Clippy and diff gates; full workspace tests and exhaustive
   matrices remain CI-only.

**Deferred, not part of removal:** whether types such as `Player` should later supply their own view
and methods, how declarations are generated or named, and how Runtime binds those calls and checks
handle lifetime/access. No public generic wrapper, per-type view, implicit conversion, or change
to `Player`'s fields is required now.

#### Rust receiver loans and script method selection

`player.heal(10)` is selected by the declared receiver and Kagari signature, not by
whether Rust uses a direct payload loan or asks a context to edit the receiver.
Registration and linking must agree on the installed storage and binding contract.
Runtime checks the actual handle, loan conflicts and lifetime when granting access;
a method signature grants neither an unrestricted reference nor a loan across `await`.

### Sequencing, acceptance and remaining limits

Phases 1–3 close the binding-dependent frontend/default/classification replacement described by
A–F. 9G removes the script reference views in a separate checkpoint. Sections 4–6 retain deferred
provider/build/prebuild designs. The removal does not activate a replacement reference feature.

The lasting acceptance invariants are:

- The [core-model inventory](#core-model-inputs-and-derived-analysis) owns retained static inputs
  and derived facts' validity contexts. No parallel checked catalog or cache grants authority.
- Equivalent authored documents, module identities and package edges use common declaration/body
  checking, bounds, default selection, field policy and diagnostics. Definition IDs belong to
  their own analysis scopes.
- Malformed applications, wrong roles, stale/foreign handles, private exposure bypasses, coherence
  violations and unmet obligations reject through common rules and independent semantic oracles.
- Compilation consumes supported complete checked facts and required provider evidence
  without a live implementation registry.
  Linking validates installed implementations and claimed inherited Script bodies independently of the
  product's internally coherent provenance, including applied associated projections.
- Ordinary defaults and generic/associated operations retain their Host/GC, roots/loans, actual
  returned-value, cancellation and reload guarantees. Runtime still enforces actual
  Host handle ownership, access and lifetime; unsupported capabilities reject.

The [roadmap](implementation-roadmap.md#native-model-replacement) owns follow-up work.
A design invariant is not validation evidence. Full-workspace tests and exhaustive
backend/platform matrices remain CI-only.

## References

Mechanisms inspected in local Rust commit **5f4effd579500175af844241eb179e756190f1e7**:

- [ForeignItemKind / TraitFn](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_hir/src/hir.rs): explicit bodyless foreign signatures and ordinary required/provided trait bodies; no machine callbacks in HIR.
- [Definition construction](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_ast_lowering/src/lib.rs): record node/definition correspondence during lowering, not rendered-text joins.
- [MIR export](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_metadata/src/rmeta/encoder.rs): should_encode_mir/encode_mir export reusable generic compiler data separately from code generation.
- [Mono collection](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_monomorphize/src/collector.rs): instance collection is a distinct concern; do not eagerly enumerate generic defaults.

Borrow those mechanisms, not Rust's arena lifetimes, pointer ABI, object-safety limits or source
span conventions. Kagari needs shared generic interfaces, managed roots, exact source projections
and reload selection. Build semantic configurations are an explicit Kagari Cargo-integration rule,
not a claim that rustc's metadata format solves HOST/TARGET selection for us.
Execution safety remains with [Native calls](architecture/runtime/calls.md#native-call-prepared-slots-and-mutable-services),
[reload](architecture/runtime/reload.md), [Rust storage](../crates/kagari-runtime/src/native/storage.rs)
and the [GC provider protocol](../crates/kagari-gc/src/object.rs). No performance benefit is proven.
