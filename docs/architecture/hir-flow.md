# HIR and Sema, one handoff at a time

This walkthrough follows authored source through HIR lowering and module
namespaces, then through Sema checking and the compiler handoff. Start with the
[input routes](#1-how-a-compiled-project-gets-a-packageenvironment) or jump to the point where a
piece of data is produced:

1. [PackageEnvironment from a compiled project](#1-how-a-compiled-project-gets-a-packageenvironment)
2. [PackageEnvironment from the editor's contextual projection](#2-how-the-editor-projects-a-packageenvironment)
3. [Authored sources become LoweredModule](#3-how-inputs-become-loweredmodule)
4. [Effective package scopes and prelude selection](#4-how-hir-prepares-import-inputs)
5. [Namespace tables, import solving and graph edges](#5-how-use-becomes-a-module-graph)
6. [Declaration identities and navigation sites](#6-how-declarations-get-identities-and-sites)
7. [Type signatures, aggregate contracts and impl checking](#7-how-signatures-and-aggregate-contracts-are-built)
8. [Constants and the body environment](#8-how-body-prerequisites-are-prepared)
9. [Lexical bindings, expression types and selected operations](#9-how-bodies-produce-checked-facts)
10. [Snapshots for tools and admission for the compiler](#10-how-results-reach-tools-and-the-compiler)
11. [The separate Native declaration export route](#11-how-native-declaration-export-fits)

The running example is a source package **app** with a source dependency called **rules** and a
Host API called **game**. `rules` exports `Point` and `height(p: Point) -> i32`; `height` reads
`p.y`. The Host API has `game::api::number() -> i32`. The app imports `rules::{Point, height}`
and can call `height(p) + game::api::number()`. The labels `app_id`, `rules_id` and `game_id`
below stand for actual canonical package IDs. The words a programmer writes (`rules`, `game`)
need not equal those IDs.

## 1. How a compiled project gets a PackageEnvironment

```mermaid
flowchart TD
    Manifest["Kagari.toml: package, root, dependency aliases and source locators"] --> Project["kagari-package: load workspace and resolve exact package selections"]
    Project --> Closure["Pick a root and its dependency closure in ResolvedGraph"]
    Closure --> Discover["ModuleDiscovery loads root files and follows external mod declarations"]
    Discover --> Inputs["ProgramInputs: selected packages, ModuleTree and direct dependency edges"]
    Inputs --> Scopes["For each selected package: PackageId → PackageScope"]
    Inputs --> Files["For each physical module: CapturedSource with text and ModuleIdentity"]
    Scopes --> Validate["PackageEnvironment::new validates the closed package map"]
    Files --> Capture["SourceDatabase::replace_captured"]
    Validate --> Capture
    Capture --> Sdk["SDK validates provider captures; supplies explicitly installed std sources"]
    Sdk --> Assemble["kagari-source: merge library documents and selected package lookup defaults"]
    Assemble --> Snapshot["Complete SourceSnapshot: all file revisions plus one PackageEnvironment"]
    Snapshot --> Query["Sema analysis using HIR lowering and imports"]
```

- **The package loader**, not HIR or Sema, reads manifests, resolves `path` or a supplied Host *source
  package*, selects versions and discovers out-of-line modules (`mod combat;`). See
  [project loading](../../crates/kagari-package/src/project.rs),
  [module loading](../../crates/kagari-package/src/modules.rs) and the
  [package contract](../spec/packages.md#package-identity). A Host *source package* is supplied
  source text, not a Rust registration.
- **`ProgramInputs::source_snapshot()`** in [snapshot.rs](../../crates/kagari-package/src/snapshot.rs)
  lowers the already selected package graph into two independent pieces of input. For each
  package, it uses `selection.family.package_id()` as the map key, turns each dependency alias
  into its target's canonical `PackageId`, and records `PackageSelection::fingerprint()` in
  `PackageScope.selection_fingerprint`. For each physical module, it records the package ID and logical path
  in `CapturedSource.module`, keeps the original display origin, and supplies the exact text.
  Module discovery descends into inline declarations to locate external children and
  counts inline paths for limits and duplicate checks. It retains only physical
  bindings; Sema discovers inline module views from the containing text.
- **`PackageEnvironment`** in [kagari-source](../../crates/kagari-source/src/package.rs) is
  `PackageId → PackageScope { dependency_aliases, prelude, selection_fingerprint }`.
  In the package loader's snapshot, app can have `rules → rules_id`, no prelude and
  `selection_fingerprint: Some(…)`. The optional prelude is a canonical `ModuleIdentity`,
  independent of aliases and package acquisition.
  `rules` is the left-hand key in `[dependencies]` in app's `Kagari.toml` (e.g.
  `rules = { package = "combat-rules", path = "../combat-rules" }`); `rules_id` is the
  resolved package's canonical ID, not `"combat-rules"` or the path. The environment does
  **not** store `Point`, individual module imports, or the version solver. Its constructor checks
  alias and prelude identities, bounds, target package presence and alias cycles.
  `SourceDatabase::replace_captured` publishes the files and this validated map together.
  [`analyze_package`](../../crates/kagari/src/engine/source.rs) selects the root module and
  checks installed authored providers against the capture. It does not add or replace strict
  project provider documents. An explicit SDK stdlib installation supplies its authored sources.
  The shared `kagari-source` assembler adds the bundled core/alloc documents and
  produces the effective package scopes, including the standard imports when selected. The
  assembled snapshot, not the raw project capture, is the analysis input. A standalone file without
  stdlib or other package bindings can start with the empty environment before assembly.

A package selection is not a `ModuleIdentity`: a package root uses `path = []`, while its child
`combat` uses `path = ["combat"]` with the same package ID. The [packed identity](hir.md#module-and-definition-identity)
counts path bytes independently of package spelling and source validation. Nor does a dependency entry mean
that a particular name was resolved: HIR namespace lookup checks whether `rules::Point`
actually exists and is visible. Rust implementations are separate from these inputs.

## 2. How the editor projects a PackageEnvironment

```mermaid
flowchart TD
    Config["Kagari.toml plus local workspace selections"] --> Local["LocalGraph: physical file owners and exact dependency edges"]
    Tree["Declaration directory: paths encode package and module identity"] --> Captured["Capture disk bases; keep open editor overlays"]
    Local --> Group["analyze_files: group requests by owning selection and find its closure"]
    Group --> Files["Choose local module bindings for this closure"]
    Group --> Scopes["project_packages: local PackageScopes with selection fingerprints"]
    Captured --> Exports["effective_exports: packages present in the live document store"]
    Exports --> Scopes
    Config --> Scopes
    Scopes --> Validate["PackageEnvironment::from_projection"]
    Files --> Project["SourceSnapshot::project_modules: bind files and package scopes together"]
    Captured --> Project
    Validate --> Project
    Profile["Sibling profile or editor defaults"] --> Prelude["Select embedded Std modules and prelude"]
    Project --> Assemble["Shared library assembler adds Core, Alloc, selected Std and effective scopes"]
    Prelude --> Assemble
    Assemble --> Query["SemanticDb::snapshot opens a ProjectView for this context"]
```

[Editor acquisition](../../crates/kagari-analyzer/src/workspace/disk_project.rs) uses the package
loader's **local selections**, but does not install a whole `ProgramInputs` capture. It has a live
physical document store. `LocalGraph` remembers which selections can own a file and which modules
belong to them. `DiskProject::project_inputs` gives the relevant files their canonical owners for
*this* query; two contexts can share the same physical `FileId`, text and revision without sharing
the resolution of `rules::Point`. Each context has its own `SemanticDb`.

`project_packages` produces **package scopes**, not one scope per module:

- A selected local package gets its `PackageSelection::fingerprint()` and alias edges to its
  selected local dependencies. Its manifest's Host aliases are included only when their exact
  target package IDs are present in the effective exports.
- An exported package gets no selection fingerprint. Its aliases come from the optional project
  `[declaration_imports."<package>"]` table, restricted to available exports and selected Std.
  The exporter does not supply this table.
- `PackageEnvironment::from_projection` validates the lookup scopes without requiring physical
  roots or rejecting reciprocal alias edges. It is not a second strict resolver. The library
  assembler emits one effective environment with the complete snapshot.
- The editor captures the custom declaration tree and optional Std profile
  together. The profile selects immutable library files, including a prelude
  matching the enabled groups. See [editor declaration exports](../spec/packages.md#editor-declaration-exports).

Example: `game` in the app's `[dependencies]` can map to `game_id`. The exported path
`game_id/api.kgr` supplies the identity `(game_id, ["api"])`; it does not by itself give the
app a `game` alias. A refresh replaces the captured disk bases. If an exported file is still
open after its base is removed, its effective overlay can still supply that module until close. The editor loads no registrant,
callback or persisted semantic index. A standalone workspace with no manifest
has no project declaration directory to scan.

## 3. How inputs become LoweredModule

```mermaid
flowchart TD
    Snap["Complete SourceSnapshot: bundled, project, provider or editor-export text"] --> Parse["Get exact physical parses under the applicable limits"]
    Parse --> Logical["Discover inline children; bind ModuleLocation and parser diagnostics"]
    Logical --> Ast["Get exact lowerings: headers, per-owner bodies and source maps"]
    Ast --> Join["PreparedSource per logical FileId: ParsedModule plus LoweredModule"]
```

| Part | What goes in and out |
| --- | --- |
| [Sema source preparation](../../crates/kagari-sema/src/db/source_preparation.rs) | Gets a shared `Arc<Parse>` per supplied document and each logical module's `ModuleLocation` in that exact parse. An inline child has a synthetic `FileId` keyed by parent/name and retains the physical origin and byte range. This step discovers `mod inside { … }`; it does not open a file for `mod outside;`. |
| [HIR `lower_module_controlled`](../../crates/kagari-hir/src/lower.rs) | Logical AST → `LoweredModule`. A call links its callee and argument nodes, an annotation links to type syntax, and `HirNodes::body_root` selects a function's block independently of its header. Even declaration-only requests lower bodies; there is no type inference or lexical binding here. See [storage and IDs](hir.md#storage-and-ids). |
| [`SemanticDb::snapshot`](../../crates/kagari-sema/src/db.rs) | Uses the supplied documents and scopes; it does not assemble core inputs. Its [Tier 1 cache](hir.md#query-work-reuse-and-publication) can share a parse and lowering only with a matching exact source view. Competing source units are not resolved by last-writer-wins. |

The [core resource table](../../library/core/src/lib.rs) publishes a `LibrarySource`
with one entry for each canonical owner, `kagari-core` and `kagari-alloc`. Each package contains
`ModuleSource` entries with a logical path, source URI and embedded authored text. For `ops`,
the URI is `kagari-core:///core/ops.kgr` and the identity is `(kagari-core, ["ops"])`. The shared
assembler captures this text alongside other source. Only `library/core` supplies
modules for those two packages. HIR lowers the assembled documents through the
ordinary path; the shared [verified core image](../spec/standard-declarations.md#core-image-and-bindings)
supplies compiler admission evidence, not a source-analysis input.

For [SDK authored providers](../../crates/kagari/src/engine/source_providers.rs), installation
runs the ordinary signature query on captured `.kgr` before matching Native targets and preparing
Rust adapters. The manifest-free route captures authored `kagari::declaration_export::ModuleDecl`
documents with a supplied `PackageEnvironment`; the strict route uses `ProgramInputs`. On a later
request, the provider documents still enter as source, not scoped registration records. Only the
manifest-free batch can supply missing selected custom provider documents to a non-strict
snapshot. Installing custom providers adds no aliases to the caller's graph; the optional stdlib
uses the assembly route in [step 1](#1-how-a-compiled-project-gets-a-packageenvironment).
Binding evidence goes to admission, not source preparation.


## 4. How HIR prepares import inputs

```mermaid
flowchart TD
    Inputs["Prepared logical modules and the snapshot's effective PackageEnvironment"] --> Index["ModuleGraph indexes exact source units"]
    Index --> Ready["Namespace seeding and import solving"]
```

Before HIR, the packaged core-source inventory supplies `core → kagari-core` and
`alloc → kagari-alloc`, rejecting conflicting aliases. Neither bundled package
provides or receives an implicit prelude. For ordinary importers, the standard
import policy supplies the `std` alias and the offered `(kagari-std, ["prelude"])` to selected
project and loose importer scopes. Providers do not inherit these defaults. Standard documents come from an
explicit SDK installation or the editor's embedded inventory. The completed snapshot
already contains these decisions. `ModuleGraph` retains its one `PackageEnvironment`
in the [namespace catalog](../../crates/kagari-hir/src/imports/catalog.rs). Every
module, including inline and bundled modules, uses its owning package's scope;
there is no HIR projection or separate library alias table.

For app, `rules`, `game`, `core` and `alloc` are all package lookup roots. They are not entries
copied into each module's `NameTable`: an alias lets HIR look up `rules::Point`, but does not
resolve `Point` ahead of time or make an unused package's impls participate. Likewise,
`core::fmt` can write `use alloc::string::String;` using its package's `alloc` alias without
introducing a bare `String` into sibling modules.

The [import solver](../../crates/kagari-hir/src/imports/resolve.rs) resolves a scope's optional
prelude to exactly one accessible source module. Missing, ambiguous or inaccessible targets
are reported rather than replaced by a fallback. The solver observes that module's namespace,
including late re-exports, adds a dependency on the prelude module and contributes its public
type and value names as weak private bindings. Local declarations, explicit imports and globs
retain precedence. The solver neither synthesizes a `use` directive nor implicitly re-exports
the names. Core-only analysis has no implicit prelude.

## 5. How use becomes a module graph

```mermaid
flowchart TD
    Ready["Indexed source units and prepared import inputs"] --> Seed["Seed module and member tables and package prefixes"]
    Seed --> Slots["Reserve unresolved import slots"]
    Slots --> Queue["Queue source units for import resolution"]
    Queue --> Walk["Resolve each use path and namespace from this importer"]
    Walk --> Draft["Update outcomes and observations; enqueue observers of changes"]
    Draft --> More{"More queued units?"}
    More -->|"yes"| Queue
    More -->|"no"| Settle{"Pending directives remain?"}
    Settle -->|"yes: close pending group and re-evaluate"| Queue
    Settle -->|"no: verify no pending barriers"| Solved["Final namespace tables and solved import facts"]
    Solved --> Edges["Add qualified reference, async owner and package membership edges"]
    Edges --> Graph["Publish ModuleGraph: NamespaceCatalog and exact SourceUnit facts"]
```

1. [Graph construction](../../crates/kagari-hir/src/imports/builder.rs) continues from the
   indexed modules in step 4. `SourceUnit` distinguishes a file/revision/lowering, even when
   two inputs claim the same logical module. `NamespaceCatalog` maps `NamespaceId → NamespaceTable`:
   a logical lookup container with an owner, a shared `NameTable` and glob policy. A rootless
   export such as `game_id/api.kgr` can get a namespace prefix without a physical root:
   `InstalledPrefix` is a historical name for that namespace, not evidence of installed Rust.
   A prefix, module or member container is not an entire written path.
2. For `use rules::{Point, height};`, the leaves are already structured in `Module.headers.imports`.
   Lookup starts in app's context, uses `rules → rules_id`, and walks members through their
   namespaces, checking access at each component. It records targets and provenance in
   `ModuleImportFacts`; its solved `scope` shares the module's `NameTable` with the
   namespace catalog. Type and value namespace outcomes can differ. A private `height` is not
   usable merely because the table contains it. An alias does not copy a declaration.
3. [The import solver](../../crates/kagari-hir/src/imports/solver.rs) keeps **draft** slots while
   imports depend on one another. If A imports from B, and B's public glob later contributes the
   name, only relevant observing units need reevaluation. A pending stronger import can block a
   weaker selection; an empty queue is not enough to treat pending work as missing. The solver
   closes pending groups and reevaluates, or returns an explicit error on cancellation, exhausted
   work or nonconvergence. Pending barriers are not published in the final graph.
4. Written imports (including `use extension as _;`), resolved qualified references and the
   selected prelude establish participation. The graph does not add blanket edges to core.
   For `async fn`, async blocks and async closures, [participation](../../crates/kagari-hir/src/imports/participation.rs)
   inspects lowered HIR and links the exact authored `core::future` module when its unique
   source unit is present: `async { 1 }` introduces the canonical `Future` type without a name
   lookup, a synthetic import or an edge via a package prefix. Package membership edges still
   make the rest of a participating package reachable. Later stages use the graph for reachable
   contracts and [program validation](../spec/packages.md#checking-and-host-entries).
   Import-solver *observation* edges only schedule another lookup while building the graph.
   For a concrete waiting glob, follow [an alias through a public glob](hir.md#an-alias-through-a-public-glob).

## 6. How declarations get identities and sites

```mermaid
flowchart TD
    Unit["Exact LoweredModule and ParsedModule"] --> Names["collect_declarations shares the solved module NameTable"]
    Graph["ModuleGraph.imports_for this SourceUnit"] --> Names
    Names --> Conflicts["Check declaration conflicts and attribute names"]
    Conflicts --> Collect["Declarations::collect_named: targets, binders and source sites"]
    Collect --> Lang["Validate builtin constructors; collect language-item assignments"]
    Lang --> File["ModuleView: exact syntax, lowering, declarations and diagnostics"]
    File --> Snapshot["ProjectView: logical modules plus graph"]

```

Sema's [`declare_analysis`](../../crates/kagari-sema/src/db/declarations.rs) uses HIR's
[`imports::collect_declarations`](../../crates/kagari-hir/src/imports/collect.rs)
and builds Sema [`Declarations`](../../crates/kagari-sema/src/declarations.rs). Think of it as **indexing and
checking names already stored by lowering**, not constructing another copy of `Point`. A
local arena ID such as `StructId` finds the record in its lowering. A `DefinitionId` is
its canonical name. The declaration inventory establishes membership; a `Declaration`
attaches its exact source region to the name. Generic binders have an owner and position. Parameter and local binding records
for selected bodies are attached later by `with_bindings`; the declaration stage can already
check block-local *function declarations* because lowering has indexed those in the module.

For example, for `rules::height` the rule of thumb is:

```text
rules lowering: FunctionId h → header with params and a Script tag
                BodyOwner::Function(h) → body_root → executable block
canonical name: DefinitionId H → the function's owning module and declaration path
navigation:     Declarations[Definition(H)] → its declaration and source site
caller imports: NameTable["height", value namespace] → exact target in rules
caller binding: ResolvedName::Definition(H) → imported function signature
```

The graph's table answers “what can I look up here?”; declaration records answer “which name
and definition site does this declared item have?” Equal names across requests do not transfer
source facts. A bare `FunctionId` from an old lowering may select a different
record in a fresh one; it must only be used with its matching module. See
[ID families and ownership](hir.md#storage-and-ids).

## 7. How signatures and aggregate contracts are built

```mermaid
flowchart TD
    Decls["ProjectView declarations and resolved import targets"] --> TypeIndex["WorkspaceTypeSurfaces → ImportedTypes per module"]
    TypeIndex --> First["Check aliases, bounds and associated member declarations"]
    First --> Types["Resolve field and variant types, static types and callable signatures"]
    Types --> Ids["Register impl member identities from resolved headers"]
    Ids --> Local["ModuleSignatures: local contracts and signature type table"]
    Local --> All["CatalogBuilder freezes a shared AggregateCatalog"]
    All --> Projection["CatalogView selects the reachable contracts for one pass"]
    Projection --> Finish["Validate aggregate-dependent rules: applications, impls and overlaps"]
    Finish --> Sig["Retained signature facts: per-module signatures and shared catalog"]
```

`ModuleView::signatures(cancel)` requests the project's [shared signature preparation](../../crates/kagari-sema/src/db/signatures.rs)
from the declarations already in the view.
A private draft refines aliases and inherited type surfaces against the declaration owners.
Only the [complete `WorkspaceTypeSurfaces`](../../crates/kagari-sema/src/typed_imports/types.rs)
projects those contracts into each module's `ImportedTypes`. It does not choose a type
from a raw string alone.
When app writes `p: Point`, the preceding import can identify the struct; the
[signature checker](../../crates/kagari-sema/src/typeck/check.rs) resolves the `TypeRefId` into a
semantic [`Ty`](../../crates/kagari-types/src/ty.rs), with the right generic
environment. `TypeRefId` is a source-syntax handle; `Ty` is a shared structural
type expression, not a runtime type identity. The checker also resolves `Point.y`'s
declared `i32`, `height`'s `Point → i32`, callable and owner bounds, alias targets
and associated items. It does not infer `height`'s result from its body.

[Unchecked HIR](../../crates/kagari-hir/src/hir/ty.rs) represents written type syntax.
Checking resolves that syntax to scoped declaration and associated member IDs and checks
access, arity, bounds and member ownership. The resolved kind is part of the identity:
ordinary Native types use `DefinitionKind::NativeType`, and Host types use
`DefinitionKind::HostType`.

The catalog needs signatures from *all prepared modules* before completing checks that refer to
foreign contracts. For example, comparing `impl Trait for Point` to a trait owner requires the
trait's checked member signatures as well as the impl header. The second step uses reachable
aggregates to check rules including type applications, impl conformance and overlaps. This is
not a second name-lookup graph. [AggregateCatalog](../../crates/kagari-sema/src/aggregates.rs)
answers questions such as `struct_id → checked struct fields` and
`field_id → (owner_id, slot)`, where the slot is a position in the owning signature, not a
memory offset. Authored Native declarations supply their source signatures here;
independently prepared Native contracts join at executable admission. Catalog entries
can still contain recovery types.

For `Point: Draw`, the pass-scoped view probes `Draw`'s `Point` receiver bucket
and its wildcard bucket in definition order; it does not inspect an unrelated
`Serialize` impl. Membership in either bucket is not a proof: package reachability,
header matching, bounds, and associated outputs still determine applicability.
For receiver-only member discovery, use the same arena through the receiver
buckets across traits, preserving definition order and wildcard candidates.
An overlapping header in a different provider is compared only if some view
reaches both providers. See [catalog ownership and reuse](hir.md#query-work-reuse-and-publication).

## 8. How body prerequisites are prepared

```mermaid
flowchart TD
    Sig["Project signature facts"] --> Index["Index callable and static contracts from prepared modules"]
    Index --> Owners["Select constant owners for requested modules and visible suppliers"]
    Owners --> Env["Prepare visible aggregates and normalized BodySignatures for each owner"]
    Env --> ConstNames["Resolve initializer names in their declaring module"]
    ConstNames --> ConstCheck["Reuse eligible constant facts or check once per owner"]
    ConstCheck --> Checked["CheckedConstants: types, scalar values, body facts and diagnostics"]
    Checked --> Imported["Project valid values into each retained consumer environment"]
```

[Body-environment preparation](../../crates/kagari-sema/src/db/signatures/body_environment.rs)
serves whole-module batches and selected-body queries. It uses the shared signatures of all
supplied modules, but needs constants only from each selected module, the owners of constant
declarations reachable through its namespace, and those of visible inherent constants. On a
miss it checks a required owner's constants once in `BodySelection::Constants` mode, including
unused constants, local dependencies and cycles under the existing budgets and cancellation.
For example, if app sees a constant from rules, two aliases share the same checked scalar;
an unrelated supplied module's constants are not evaluated by that selected request. A batch
checking all modules prepares every supplied owner. `ImportedConstants` validates the exact
source unit and projects only matching checked scalars from owners without constant errors.
It does not re-run an initializer or schedule cross-module evaluation. [Static and constant ownership](hir.md#static-declaration-and-initializer-ownership)
explains the different execution rules: a runtime `static` initializer is not a compile-time
constant, though its type and body still need checking. `signatures()` alone ends before this work.

## 9. How bodies produce checked facts

```mermaid
flowchart TD
    Ready["Prepared signatures, BodyEnvironment and selected body roots"] --> Lexical["BodyResolver: parameters, blocks, locals and value paths"]
    Lexical --> Bindings["ResolvedNames and Declarations::with_bindings"]
    Bindings --> State["check_bodies_controlled: seed TypeCheckState and check static initializers"]
    State --> Reuse{"Validated result for this owner?"}
    Reuse -->|Yes| Rebind["Rebind to current names and source maps"]
    Reuse -->|No| Trial["Check one root with immediate context and private facts"]
    Trial -->|Later context required| Solve["Discard trial and solve from entry"]
    Solve --> Select["Record member targets, calls, coercions, pattern and protocol facts"]
    Trial -->|Complete| Select
    Rebind --> Finish
    Select --> Finish["Finalize types, diagnostics and positive completion evidence"]
    Finish --> Facts["ModuleFacts: per-body results and matching signature facts"]
```

- [`BodyResolver`](../../crates/kagari-sema/src/resolver/resolve.rs) uses the declaration
  `NameTable` alongside lexical scopes. The `p` in `height` is the parameter of `height`, not
  the identically spelled parameter in its caller. The name-use node and the binding are two
  different records: a use can point to a binding, which gives navigation back to its declaration.
  Selected local functions also need scope from their lexical ancestors; resolving that context
  does not type-check all those bodies.
- [`check_bodies_controlled`](../../crates/kagari-sema/src/typeck/check.rs) takes already-resolved
  names and signature facts, checks required static initializers and selected functions, and
  records **new** decisions that cannot come from lexical name lookup alone. For `p.y`, receiver
  typing determines `Point`; the checker selects the accessible field of that type and records the
  field's `DefinitionId` and the result `i32`. For `height(p)` it checks the argument and records
  the chosen call target and applied signature. Operator/iteration checks can use intrinsic or
  trait contracts. The borrowing [`SemaQueries`](../../crates/kagari-sema/src/typeck/queries.rs)
  boundary reads contracts and candidate lists from the prepared view, including structural
  receivers such as `i32`; the checker still owns lexical eligibility, bounds, selection,
  [search budgets and replay](hir.md#trait-search-budget-and-replay). For example,
  proving `T: Family` does not identify a concrete impl for `T`. A body-cache
  hit is a different operation from replaying a proof within one checker.
  Cancellation aborts either route; it never triggers inference fallback.
  In an embedded Script body, exact qualified member references and explicit call type arguments
  are checked here with the other body uses, not by `signatures()`.
- [`ModuleFacts`](../../crates/kagari-sema/src/semantic/body.rs) exposes constant facts and
  [`BodyCheckResult`](../../crates/kagari-sema/src/typeck/table.rs) records. Qualified
  `TypeTable` and lexical reads select the lowering, body owner and relative slot; a stored
  receiver slot is qualified with the queried body and a local call target maps to its current
  declaration slot. [Signature and body diagnostic anchors](../../crates/kagari-sema/src/typeck/diagnostics.rs)
  project through the matching source maps. Multiple facts can coexist at one slot (e.g. a call
  and a protocol receiver). Recovery facts can remain, but absent facts are not positive evidence
  of completion, and the inference workspace is not retained.

## 10. How results reach tools and the compiler

```mermaid
flowchart TD
    Decl["snapshot: exact graph and declaration sites"] --> Tool["Analyzer reads matching facts and builds its own query indexes"]
    Decl --> Sig["signatures: stop before body prerequisites"]
    Sig --> Tool
    Sig --> Bodies["Shared body-checking machinery"]
    Bodies --> Func["body: BodyView for one owner plus prerequisites"]
    Bodies --> Full["analyze or analyze_modules: check requested logical modules"]
    Func --> Tool
    Full --> Tool
    Decl --> Reach["check_program: select modules reachable from the root"]
    Reach --> Valid["Check reachable bodies as needed; reject errors and collect exports"]
    Valid --> Views["CheckedSourceModule checks matching source and body evidence"]
    Views --> Admit["Compiler CheckedCompilation validates executable evidence and provenance"]
    Admit --> Mir["Lower concrete demands and freeze unoptimized MIR"]
    Mir --> Verified["Verify, optimize and recheck transformed MIR"]
    Verified --> Compact["Emit Compact for independent verification"]
```

| Boundary | What it means |
| --- | --- |
| [Project and module views](../../crates/kagari-sema/src/db/views.rs) | The project owns the exact inputs and declaration records. Deeper queries can leave recoverable facts plus diagnostics for source errors. Cancellation instead returns an error; it does not publish an unfinished stage. A retained view does not transfer its source-bound semantic facts to a new view. |
| [Analyzer and lint](hir.md#editor-query-views-and-indexes) | They use semantic results for navigation/types and derive their own tool-specific views. Sema does not prebuild UI hit-testing, protocol buffers or workspace overlays. |
| [`ProjectView::check_program`](../../crates/kagari-sema/src/program.rs) | Selects the root's **reachable** module set, checks missing analysis on the same view and prepares exports and checked declaration facts. Physical parser diagnostics are checked once per origin/revision. No new parse is needed, and unrelated supplied bodies need not be checked. |
| [`CheckedSourceModule`](../../crates/kagari-sema/src/compile_input/program.rs) | Sema borrows the checked closure's declaration environments, verifies source identities, scoped references, signatures and body completion, and retains the exact original lowering and checked facts. |
| [`CheckedCompilation`](../../crates/kagari-compiler/src/source/admission.rs) | Matches callback-free provider evidence to those source views and validates reload provenance. It borrows the original lowering rather than looking up `height` again from text. Rust entries still belong to execution/linking. |

The [HIR guide](hir.md#query-work-reuse-and-publication) details request retention and
cancellation. For `check_program_with_jobs`, [prepared file checks](../../crates/kagari-sema/src/db/views/schedule.rs)
may finish in any order. The owner joins and checks cancellation before publishing
module results; program diagnostics still follow logical reachability order.
The [compiler walkthrough](compiler.md#demand-and-freeze) follows the resulting
calls through concrete discovery and independent verification. The compiler's [source provenance index](../../crates/kagari-compiler/src/source/provenance.rs)
borrows the admitted view for exact authored-source packaging and SDK update
locations. The compiler's [initializer evidence collector](../../crates/kagari-compiler/src/source/provenance/update.rs)
collects reload comparison evidence during admission. Neither repeats source type checking.

## 11. How Native declaration export fits

```mermaid
flowchart TD
    Docs["Authored ModuleDecl: canonical owner and exact .kgr text"] --> Verify["SDK parses for syntax and validates the destination tree"]
    Verify --> Disk["Publish the exact bytes in the declaration directory"]
    Disk --> Later["Editor projects the files and analyzes them as ordinary source"]
```

The [SDK exporter](../../crates/kagari/src/declaration_export.rs) takes `&[ModuleDecl]` of
source documents, not structured records or a project analysis result. It publishes only that
whole batch. To publish stdlib and business declarations, combine the chosen documents in one
call; stdlib installation does not trigger export. The exporter does not render or resolve
declarations. The editor query uses the project scopes and export discovery from
[step 2](#2-how-the-editor-projects-a-packageenvironment), not a serialized HIR graph or a scope
table from export. The compiler does not read the export tree.
