# HIR analysis, one handoff at a time

This walkthrough follows the analysis pipeline. The [roadmap](../implementation-roadmap.md#native-model-replacement)
tracks the status of the structured identity changes. Start with the
[input routes](#1-how-a-compiled-project-gets-a-packageenvironment) or jump to the point where a
piece of data is produced:

1. [PackageEnvironment from a compiled project](#1-how-a-compiled-project-gets-a-packageenvironment)
2. [PackageEnvironment from the editor's contextual projection](#2-how-the-editor-projects-a-packageenvironment)
3. [Sources and legacy structured records become LoweredModule](#3-how-inputs-become-loweredmodule)
4. [Ordinary import inputs and the compatibility branch](#4-how-hir-prepares-import-inputs)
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
    Capture --> Snapshot["SourceSnapshot: file revisions plus PackageEnvironment"]
    Snapshot --> Sdk["SDK analyze_package validates any installed provider capture, then calls HIR"]
```

- **The package loader**, not HIR, reads manifests, resolves `path` or a supplied Host *source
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
  It skips inline entries here: HIR will discover them from their containing text.
- **`PackageEnvironment`** in [kagari-source](../../crates/kagari-source/src/package.rs) is
  `PackageId → PackageScope { dependency_aliases, selection_fingerprint }`. For app it can contain
  `app_id → { dependency_aliases: { rules: rules_id }, selection_fingerprint: Some(…) }`.
  `rules` is the left-hand key in `[dependencies]` in app's `Kagari.toml` (e.g.
  `rules = { package = "combat-rules", path = "../combat-rules" }`); `rules_id` is the
  resolved package's canonical ID, not `"combat-rules"` or the path. The environment does
  **not** store `Point`, individual module imports, or the version solver. Its constructor checks alias
  validity, bounded size, target presence and package cycles. `SourceDatabase::replace_captured`
  publishes the files and this validated map together. [`analyze_package`](../../crates/kagari/src/engine/source.rs)
  selects the root module and analyzes that capture. For authored Native providers the SDK first
  checks matching selected scopes, physical module membership and bytes; it does not add or replace
  strict package documents. A standalone file with no package edges can use the empty environment.

A package selection is not a `ModuleIdentity`: a package root uses `path = []`, while its child
`combat` uses `path = ["combat"]` with the same package ID. Nor does a dependency entry mean
that a particular name was resolved: only HIR can check whether `rules::Point` actually exists
and is visible. Rust implementations are separate from these inputs. Legacy structured declarations
and their compatibility scopes are a separate route ([step 4](#4-how-hir-prepares-import-inputs)).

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
    Project --> Query["AnalysisDatabase::snapshot for this context"]
```

[Editor acquisition](../../crates/kagari-analyzer/src/workspace/disk_project.rs) uses the package
loader's **local selections**, but does not install a whole `ProgramInputs` capture. It has a live
physical document store. `LocalGraph` remembers which selections can own a file and which modules
belong to them. `DiskProject::project_inputs` gives the relevant files their canonical owners for
*this* query; two contexts can share the same physical `FileId`, text and revision without sharing
the resolution of `rules::Point`. Each context has its own analysis database.

`project_packages` produces **package scopes**, not one scope per module:

- A selected local package gets its `PackageSelection::fingerprint()` and alias edges to its
  selected local dependencies. Its manifest's Host aliases are included only when their exact
  target package IDs are present in the effective exports.
- An exported package gets no selection fingerprint. Its aliases come from the optional project
  `[declaration_imports."<package>"]` table, restricted to targets present in the exports.
  The exporter does not supply this table.
- `PackageEnvironment::from_projection` validates alias names, bounds and target presence; a
  lookup projection can have rootless packages and reciprocal alias edges. It is not a second
  strict resolver. The workspace passes this environment with the projected files, with no core
  pre-query and no `set_import_environment`. HIR adds bundled import inputs in
  [step 4](#4-how-hir-prepares-import-inputs).

Example: `game` in the app's `[dependencies]` can map to `game_id`. The exported path
`game_id/api.kgr` supplies the identity `(game_id, ["api"])`; it does not by itself give the
app a `game` alias. A refresh replaces the captured disk bases. If an exported file is still
open after its base is removed, its effective overlay can still supply that module until close.
No registrant, callback, or semantic index is loaded by the editor. A standalone workspace with
no manifest does not perform this configuration step.

## 3. How inputs become LoweredModule

```mermaid
flowchart TD
    Core["core_source: shared packaged SourceFile inputs"] --> Parse["Parse physical documents under their applicable limits"]
    Snap["SourceSnapshot: user, authored provider or editor-export text"] --> Parse
    Parse --> Logical["Discover inline children; bind ModuleLocation and parser diagnostics"]
    Logical --> Ast["lower_module_controlled: allocate declarations, body nodes and source origins"]
    Ast --> Legacy{"Structured registrations or explicit module overrides?"}
    Legacy -->|"yes"| Paths["Compatibility only: prepare LibraryPaths"]
    Paths --> Attach["If records exist: adopt, validate and attach structured HIR to the bundled lowerings"]
    Attach --> Owner["Check competing library owners; combine prepared source units"]
    Legacy -->|"no"| Owner
    Owner --> Join["PreparedSource per logical FileId: ParsedModule plus LoweredModule"]
```

| Part | What goes in and out |
| --- | --- |
| [`prepare_syntax`](../../crates/kagari-hir/src/analysis/source_preparation.rs) | `SourceFile` → shared `Arc<Parse>` plus each logical module's `ModuleLocation` in that exact parse. An inline child has a synthetic `FileId` keyed by parent/name and retains the physical origin and byte range. HIR discovers `mod inside { … }`; it does not open a file for `mod outside;`. |
| [`lower_module_controlled`](../../crates/kagari-hir/src/lower.rs) | Logical AST → `LoweredModule`. A call stores callee/argument nodes, an annotation stores a `TypeRefId`, and a function stores a body root. This is true even for a declaration-only request. There is no type inference or lexical binding here. |
| Compatibility only: [registration adoption](../../crates/kagari-hir/src/native/adoption.rs) and [`NativeFiles`](../../crates/kagari-hir/src/native/api/preparation.rs) | Scoped records carry no callbacks. Adoption remaps identities; local validation checks portable `Ty` forms against identity tags. This preparation does not run `SourceHeaders` or key reuse on source headers. `attach` lowers fresh HIR with `ParsedModule::structured()` and no source token locations. Typeck checks the actual targets in [step 7](#7-how-signatures-and-aggregate-contracts-are-built) and [step 9](#9-how-bodies-produce-checked-facts). |
| [`AnalysisDatabase::declarations`](../../crates/kagari-hir/src/analysis/declarations.rs) | The source and structured results meet here. A registered module cannot replace bundled core, and a project document cannot replace a library owner. Multiple project units claiming the same logical identity reach the solver as an ambiguity, not a last-writer-wins overwrite. |

The [core resource table](../../library/core/src/lib.rs) embeds authored `.kgr` text in the
Rust build. [`core_source`](../../crates/kagari-hir/src/analysis/core_source.rs) validates unique
resource names and URIs, then constructs shared `SourceFile`s directly, without an editable source
database. For `ops`, the document URI is `kagari-core:///ops.kgr`, while the module identity is
`(kagari-core, ["ops"])`. Resource lookup uses the logical identity, not the URI or table order.
Each analysis still parses and lowers the bundled text under core's parse defaults; the
process-wide sharing is of source, not checked facts.

For [SDK authored providers](../../crates/kagari/src/engine/source_providers.rs), installation
runs the ordinary signature query on captured `.kgr` before matching Native targets and preparing
Rust adapters. The manifest-free route captures authored `kagari::declaration_export::ModuleDecl`
documents with a supplied `PackageEnvironment`; the strict route uses `ProgramInputs`. On a later
request, the provider documents still enter as source, not scoped registration records. Only the
manifest-free batch can supply missing selected documents to a non-strict snapshot. Installation
adds no aliases to the caller's graph. Binding evidence goes to admission, not source preparation.

On the **legacy structured SDK route**, [engine preparation](../../crates/kagari/src/engine/declarations.rs)
uses `to_declaration()` and `set_native_modules`. `install_packages` also supplies the registered
packages' alias maps. The SDK can check the closed subset before user source exists and restore
deferred registrations and scopes for the real request. The SDK builder cannot mix that route with
an authored provider batch. The editor submits export documents, never registrations.

## 4. How HIR prepares import inputs

```mermaid
flowchart TD
    Inputs["Prepared logical modules and the snapshot's PackageEnvironment"] --> Route{"Compatibility inputs present?"}
    Route -->|"no"| Index["Index module handles and exact source units in NamespaceCatalog"]
    Index --> Bundle["Seed shared bundled aliases and module edges"]
    Route -->|"yes"| Legacy["Using LibraryPaths: complete and validate per-module scopes"]
    Legacy --> LegacyIndex["Index modules; install effective ImportEnvironment"]
    Bundle --> Ready["Common namespace seeding and import solving"]
    LegacyIndex --> Ready
```

**Ordinary source route.** `ModuleGraph::build_with_limits` retains the snapshot's
`PackageEnvironment` once in the [namespace catalog](../../crates/kagari-hir/src/imports/catalog.rs).
Lookup reads the importing module's package scope there; it does not expand packages into
`ModuleScope`s or construct `LibraryPaths`. The same path serves compiled project source, authored
SDK providers and editor documents. A separate [bundled import seed](../../crates/kagari-hir/src/imports/catalog/bundled.rs)
provides implicit bundle aliases such as `core` and module dependency edges. Ordinary importers
share the bundle inputs; a bundled module uses its resource's declared edges, also used by its
inline children. A conflicting binding for a visible bundled alias is rejected. The bundle seed
is not a prelude selection or a mutation of the package snapshot.

For app, `rules → rules_id` and `game → game_id` come from app's package scope, while `core` and
its edges come from the bundle. These aliases are implicit lookup roots, not names copied into
every module's `NameTable`. A binding lets HIR try the lookup; it does not pre-resolve `Point` in
`rules::Point`. Making an optional package available does not make its impls participate.
For example, `use extension as _;` can include the provider without adding a local name.
See [participation](../../crates/kagari-hir/src/imports/participation.rs) and
[package checking](../spec/packages.md#checking-and-host-entries).

**Compatibility only.** With structured registrations or explicit per-module overrides,
[`legacy_import_scopes`](../../crates/kagari-hir/src/analysis/environment.rs) completes an
[`ImportEnvironment`](../../crates/kagari-hir/src/imports/environment.rs) before
`ModuleGraph::build_with_environment` installs it in the catalog. This keeps the old per-module
alias, explicit dependency and prelude inputs available to structured callers and rendering;
it is not a step in ordinary source or editor analysis.

- An explicit `ModuleScope` replaces the entire default for its `ModuleIdentity`. An inline
  child with no override can inherit its parent's scope in the same physical document; a
  separately supplied file does not inherit by logical path prefix.
- Otherwise, normalization combines package bindings with producer defaults. Structured
  declarations contribute actual referenced/declared dependencies and selected spellings from
  `LibraryPaths`; bundled resources contribute their known edges. A selected legacy prelude
  contributes only accessible implicit names. The completed scopes validate aliases and owners
  before the common solver runs.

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
    Solved --> Edges["Add reference participation and package membership edges"]
    Edges --> Graph["Publish ModuleGraph: NamespaceCatalog and exact SourceUnit facts"]
```

1. [Graph construction](../../crates/kagari-hir/src/imports/builder.rs) continues from the
   indexed modules in step 4. `SourceUnit` distinguishes a file/revision/lowering, even when
   two inputs claim the same logical module. `NamespaceCatalog` maps `NamespaceId → NamespaceTable`:
   a logical lookup container with an owner, a shared `NameTable` and glob policy. A rootless
   export such as `game_id/api.kgr` can get a namespace prefix without a physical root:
   `InstalledPrefix` is a historical name for that namespace, not evidence of installed Rust.
   A prefix, module or member container is not an entire written path.
2. For `use rules::{Point, height};`, the leaves are already structured in `Module.imports`.
   Lookup starts in app's context, uses `rules → rules_id`, and walks members through their
   namespaces, checking access at each component. It records targets and provenance in
   `ModuleImportFacts`; type and value namespace outcomes can differ. A private `height` is not
   usable merely because the table contains it. An alias does not copy a declaration.
3. [The import solver](../../crates/kagari-hir/src/imports/solver.rs) keeps **draft** slots while
   imports depend on one another. If A imports from B, and B's public glob later contributes the
   name, only relevant observing units need reevaluation. A pending stronger import can block a
   weaker selection; an empty queue is not enough to treat pending work as missing. The solver
   closes pending groups and reevaluates, or returns an explicit error on cancellation, exhausted
   work or nonconvergence. Pending barriers are not published in the final graph.
4. The graph adds reference participation and package membership to selected import/explicit
   edges. Later code uses those edges for reachable contracts and program validation. Import-solver
   *observation* edges are different: they only schedule another lookup while building the graph.
   For a concrete waiting glob, follow [an alias through a public glob](hir.md#an-alias-through-a-public-glob).

## 6. How declarations get identities and sites

```mermaid
flowchart TD
    Unit["Exact LoweredModule and ParsedModule"] --> Names["collect_declarations shares the solved module NameTable"]
    Graph["ModuleGraph.imports_for this SourceUnit"] --> Names
    Names --> Conflicts["Check declaration conflicts and attribute names"]
    Conflicts --> Collect["Declarations::collect_named: targets, binders and source sites"]
    Collect --> Lang["Validate builtin constructors; collect language-item assignments"]
    Lang --> File["FileDeclarations: ParsedModule, DeclaredAnalysis and diagnostics"]
    File --> Snapshot["DeclarationSnapshot: files plus graph"]
    Snapshot --> Legacy["If structured records were supplied: validate registered exports"]
```

[`declare_analysis`](../../crates/kagari-hir/src/lib.rs) works with
[`resolver::collect_declarations`](../../crates/kagari-hir/src/resolver/collect.rs) and
[`Declarations`](../../crates/kagari-hir/src/declarations.rs). Think of it as **indexing and
checking names already stored by lowering**, not constructing another copy of `Point`. A
local arena ID such as `StructId` finds the record in its lowering. A `DefinitionId` names the
semantic definition in a scoped table. A `Declaration` can attach a source region to that
identity. Generic binders have an owner and position. Parameter and local binding records
for selected bodies are attached later by `with_bindings`; the declaration stage can already
check block-local *function declarations* because lowering has indexed those in the module.

For example, for `rules::height` the rule of thumb is:

```text
rules lowering: FunctionId h → a function record with params and a Script body root
scoped identity: DefinitionId H → the function's canonical owning module and name
navigation:     Declarations[Definition(H)] → its declaration and optional source site
caller imports: NameTable["height", value namespace] → the resolved target in rules
```

The graph's table answers “what can I look up here?”; declaration records answer “which identity
and definition site does this declared item have?” The published metadata retains the definition
prefix that owns its references. An old `FunctionId` cannot index a fresh module lowering. See
[ID families and ownership](hir.md#storage-and-ids).

## 7. How signatures and aggregate contracts are built

```mermaid
flowchart TD
    Decls["DeclarationSnapshot and resolved import targets"] --> TypeIndex["TypeCatalog → ImportedTypes per module"]
    TypeIndex --> First["Check aliases, bounds and associated member declarations"]
    First --> Types["Resolve field and variant types, static types and callable signatures"]
    Types --> Ids["Register impl member identities from resolved headers"]
    Ids --> Local["ModuleSignatures: local contracts and signature type table"]
    Local --> All["AggregateCatalog::add_module for all prepared modules"]
    All --> Projection["AggregateCatalog::for_module projects reachable contracts"]
    Projection --> Finish["Validate aggregate-dependent rules: applications, impls and overlaps"]
    Finish --> Sig["SignatureSnapshot: FileSignatures plus shared catalog and declarations"]
```

[`signatures`](../../crates/kagari-hir/src/analysis/signatures.rs) calls `declarations` first.
[`TypeCatalog`](../../crates/kagari-hir/src/imports/types.rs) builds a projection from declaration
owners into each module's `ImportedTypes`; it does not choose a type from a raw string alone.
When app writes `p: Point`, the preceding import can identify the struct; the
[signature checker](../../crates/kagari-hir/src/typeck/check.rs) resolves the `TypeRefId` into a
semantic `TypeId`, with the right generic environment. It also resolves `Point.y`'s declared
`i32`, `height`'s `Point → i32`, callable and owner bounds, alias targets and associated items.
It does not infer `height`'s result from its body.

[Unchecked HIR](../../crates/kagari-hir/src/hir/ty.rs) keeps exact declaration and associated
member IDs, not a separate `expected_kind`. The kind is part of the declaration's identity:
ordinary Native types use `DefinitionKind::NativeType`, and Host types use
`DefinitionKind::HostType`. Common typeck resolves the exact target in the current program and
checks access, arity, bounds and exact member ownership. For example, a well-formed registered
`Ty::Struct` referring to `Token` passes local input validation even if the current source has
replaced that struct with `native host type Token;`. The new declaration has a different identity
at the same path. The missing exact target yields a recoverable signature diagnostic, not an
adoption error.

The catalog needs signatures from *all prepared modules* before completing checks that refer to
foreign contracts. For example, comparing `impl Trait for Point` to a trait owner requires the
trait's checked member signatures as well as the impl header. The second step uses reachable
aggregates to check rules including type applications, impl conformance and overlaps. This is
not a second name-lookup graph. [AggregateCatalog](../../crates/kagari-hir/src/aggregates.rs)
answers questions such as `struct_id → checked struct fields` and
`field_id → (owner_id, slot)`, where the slot is a position in the owning signature, not a
memory offset. For legacy structured inputs, [Native contract checking](../../crates/kagari-hir/src/typeck/native_contracts.rs)
uses attached callable requirements and concrete results, not another scan of `ModuleDecl`
signatures. Authored declarations supply their source signatures here; independently prepared
Native contracts join at executable admission. Catalog entries can still contain recovery types.

## 8. How body prerequisites are prepared

```mermaid
flowchart TD
    Sig["SignatureSnapshot"] --> Index["Index callable and static contracts from prepared modules"]
    Index --> Env["Build per-module BodyEnvironment with visible aggregates and BodySignatures"]
    Env --> ConstNames["Resolve initializer names and attach bindings"]
    ConstNames --> ConstCheck["Type-check and evaluate constants in their declaring module"]
    ConstCheck --> Checked["CheckedConstants: types, scalar values, facts and diagnostics"]
    Checked --> Imported["Project once into each consumer's ImportedConstants"]
    Imported --> Ready["BodyEnvironment ready for the chosen body query"]
```

[`SignatureSnapshot::body_environments`](../../crates/kagari-hir/src/analysis/signatures.rs)
prepares this for both full and selected-body requests. It builds `ImportedFunctions` and
`ImportedStatics` by resolved targets and normalizes local `BodySignatures` against the relevant
aggregate contracts. It then calls body checking in `BodySelection::Constants` mode to collect
`CheckedConstants` before projecting imported constant values. A consumer refers to the
producer's checked value, not a second evaluation of its text; not every source expression is
allowed as a constant initializer. [Static and constant ownership](hir.md#static-declaration-and-initializer-ownership)
explains the different execution rules: a runtime `static` initializer is not a compile-time
constant, though its type and body still need checking. `signatures()` alone ends before this work.

## 9. How bodies produce checked facts

```mermaid
flowchart TD
    Ready["Prepared signatures, BodyEnvironment and selected body roots"] --> Lexical["resolve_bodies: parameters, blocks, locals and value paths"]
    Lexical --> Bindings["ResolvedNames and Declarations::with_bindings"]
    Bindings --> State["check_bodies_controlled: seed TypeCheckState and check static initializers"]
    State --> Infer["Check selected functions with parameter, generic and return context"]
    Infer --> Select["Record member targets, calls, coercions, pattern and protocol facts"]
    Select --> Finish["Finalize types, diagnostics and positive completion evidence"]
    Finish --> Facts["ModuleFacts and TypeTable for this lowering"]
```

- [`resolve_bodies`](../../crates/kagari-hir/src/resolver/collect.rs) uses the declaration
  `NameTable` alongside lexical scopes. The `p` in `height` is the parameter of `height`, not
  the identically spelled parameter in its caller. The name-use node and the binding are two
  different records: a use can point to a binding, which gives navigation back to its declaration.
  Selected local functions also need scope from their lexical ancestors; resolving that context
  does not type-check all those bodies.
- [`check_bodies_controlled`](../../crates/kagari-hir/src/typeck/check.rs) takes already-resolved
  names and signature facts, checks required static initializers and selected functions, and
  records **new** decisions that cannot come from lexical name lookup alone. For `p.y`, receiver
  typing determines `Point`; the checker selects the accessible field of that type and records the
  field's `DefinitionId` and the result `i32`. For `height(p)` it checks the argument and records
  the chosen call target and applied signature. Operator/iteration checks can use intrinsic or
  trait contracts. **The type table is not just expression → type**: see `expr_fields`, `calls`,
  `iterations`, and the other facts in [table.rs](../../crates/kagari-hir/src/typeck/table.rs).
  In an embedded Script body, exact qualified member references and explicit call type arguments
  are checked here with the other body uses, not by `signatures()`.
- [`ModuleFacts`](../../crates/kagari-hir/src/semantic/body.rs) keeps the final table, constant
  facts and positive completion evidence for checked bodies/initializers. Temporary holes and
  inference state do not become facts. For an unvisited or invalid construct, absence of a
  recorded target is not evidence that a check succeeded.

## 10. How results reach tools and the compiler

```mermaid
flowchart TD
    Decl["declarations: stop after graph and declaration sites"] --> Tool["Analyzer reads matching stage facts and builds its own query indexes"]
    Sig["signatures: stop before body prerequisites"] --> Tool
    Bodies["Shared body-checking machinery"] --> Func["body: FunctionAnalysis for one Script owner plus prerequisites"]
    Bodies --> Full["snapshot: FileAnalysis for every supplied logical module"]
    Func --> Tool
    Full --> Tool
    Full --> Reach["check_program: traverse from requested root in ModuleGraph"]
    Reach --> Valid["Reject errors in closure; collect checked modules, providers and exports"]
    Valid --> Admit["CheckedCompilation admits bodies and validates executable evidence"]
    Admit --> Mir["Compiler elaborates admitted operations and emits MIR"]
```

| Boundary | What it means |
| --- | --- |
| [Request result](../../crates/kagari-hir/src/analysis.rs) | A source typing error can leave recoverable facts plus diagnostics. Cancellation is different: it returns an error, not a completed partial snapshot. The retained result owns the corresponding sources, signature results and identity scope. A new query does not reuse an old source parse or arena just because the old result is still held. |
| [Analyzer and lint](hir.md#editor-query-views-and-indexes) | They use semantic results for navigation/types and derive their own tool-specific views. HIR does not prebuild UI hit-testing, protocol buffers or workspace overlays. |
| [`check_program`](../../crates/kagari-hir/src/program.rs) | Picks the root's **reachable** module set, checks its import/parse/semantic errors and prepares exports and relevant registrations. Physical parser diagnostics are checked once per origin/revision. This selects from a full analysis; it is not another parse or type-check and need not admit an unrelated supplied module. |
| [`CheckedCompilation`](../../crates/kagari-hir/src/compile_input/program.rs) | Checks body roots, signatures, identities, executable evidence and source provenance. For authored providers the SDK supplies callback-free evidence to `from_program_with_provider_evidence`. The compiler receives an admitted view keyed to the original lowering, not another lookup of `height` from text. Rust entries still belong to the execution/linking boundary. |

The [HIR guide](hir.md#query-work-reuse-and-publication) details request retention and
cancellation. [`source_inspection`](../../crates/kagari-hir/src/source_inspection.rs) and
[`update_source`](../../crates/kagari-hir/src/update_source.rs) provide authored-source and
initializer provenance for packaging and updates, not a second type checker.

## 11. How Native declaration export fits

```mermaid
flowchart TD
    Docs["Authored ModuleDecl: canonical owner and exact .kgr text"] --> Verify["SDK parses for syntax and validates the destination tree"]
    Verify --> Disk["Publish the exact bytes in the declaration directory"]
    Disk --> Later["Editor projects the files and analyzes them as ordinary source"]
```

The [SDK exporter](../../crates/kagari/src/declaration_export.rs) takes `&[ModuleDecl]` of
source documents, not structured records or a project analysis result. It does not render or
resolve declarations. The editor query uses the project scopes from
[step 2](#2-how-the-editor-projects-a-packageenvironment), not a serialized HIR graph or a scope
table from export. The compiler does not read the export tree on either route.

**Compatibility only:** The [HIR renderer](../../crates/kagari-hir/src/native/render.rs) can
still adapt legacy `DeclarationPackage` records into text. Standalone assembly validates
applications against supplied owner records; an independent preview can use headers from supplied
documents. Rendering from an existing project snapshot instead uses the solved scope to check
signatures and written Script type operands without checking calls. These are text-producing
APIs, not analysis stages or the disk export signature. A caller publishing rendered text must
explicitly wrap it with its canonical owner as a source `ModuleDecl`.
