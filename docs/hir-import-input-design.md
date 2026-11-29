# HIR import input design

**Authored path implemented; legacy cutover pending.** SDK compilation and the editor
can consume the same Kagari source through ordinary HIR. The SDK prepares Native
bindings once and passes callback-free evidence to each compilation. The older
structured path remains in use by stdlib, CLI/web and offline authoring. Defer the
structured authoring builder, type fragments and builder-generated binding handles.
The snippets describe contracts; see the linked implementations for public signatures.

```text
Acquire provider sources → check provider signatures → prepare Host installation once
Acquire project sources  → check program → admit and compile against its contracts
Program + actual Runtime installation → verify imports and link → execute by slot
```

## Source input

```rust,ignore
pub struct ModuleDecl {
    identity: ModuleIdentity,
    text: String,
}

impl ModuleDecl {
    pub fn from_source(
        identity: ModuleIdentity,
        text: impl Into<String>,
    ) -> Result<Self, DeclarationError>;
}


let shop_api = ModuleIdentity {
    package: PackageId("shop".into()),
    path: vec!["api".into()],
};
let declaration = ModuleDecl::from_source(shop_api, include_str!("api.kgr"))?;
// A Rust string literal can be supplied instead of include_str!.
```

`ModuleDecl` is immutable and has no definition table, implementation bindings or
separate type representation. A type such as `items::api::Envelope<i32>` is ordinary
Kagari source. The importing package supplies the `items` binding; ordinary analysis
checks the selected type, visibility, arity and bounds.

## Acquire one analysis input

```rust,ignore
struct SourceSnapshot {
    revision: Revision,
    files: Arc<BTreeMap<FileId, Arc<SourceFile>>>,
    packages: Arc<PackageEnvironment>, // one projected map of named edges
}
```

- **Manifest compilation (`kagari-package`).** `KagariEngineBuilder::install_package_providers`
  takes already captured `ProgramInputs`. Resolve host keys, versions, lock entries
  and declared roots using the existing `HostPackage`/`ProgramInputs` route with
  in-memory files. The selected package supplies the canonical owner; a Host key or an
  export filename is not a package selection. SDK maps a bound `ModuleDecl` to its
  source in that capture; mismatched text or conflicting owners reject rather than
  installing a second module. A manifest-free SDK caller supplies its module documents
  and named package edges explicitly to `KagariEngineBuilder::install_source_providers`.
- **Editor (`kagari-analyzer`).** Project effective documents and dependency edges
  together for each exact selected closure. The same physical `FileId` and overlay may
  be shared by two members using different versions; their package maps are not shared.
  Project configuration supplies dependency names, including `[declaration_imports]`
  for exported importers. Omit an edge to an absent export; its use then reports an
  unresolved name without rejecting the capture. Use the effective overlay, not just
  the presence of the disk base, when determining availability.
- **Shared lookup (`kagari-hir`).** `PackageEnvironment` is a bounded map of direct
  alias-to-selected-package edges. Validate names and endpoints in the projection.
  Root-source, version, lock and acquisition-cycle checks belong to strict acquisition,
  not this lookup map. An editor projection may have rootless namespaces or reciprocal
  import edges. It must not need synthetic sources or a second scope table.

Export takes only module text and canonical identities. It checks syntax and the tree
layout, not dependency resolution or executability; it does not emit a manifest or
load a type-only catalog. Editor and SDK analysis are equivalent **with equivalent module
identities and effective named edges**, not merely with equal source bytes.

## Bind Native implementations

For example, `api.kgr` can contain:

```kagari
pub native fn number() -> i32;

pub trait Read {
    native fn read(self) -> i32;
}

pub struct Packet {}

impl Read for Packet {
    native fn read(self) -> i32;
}
```

The binding registration borrows that exact declaration. The target identifies a local
implementation, **not** a signature, callback pointer or `DefinitionId`.

```rust,ignore
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NativeTarget<'a> {
    Function { name: &'a str },
    TraitDefault { trait_name: &'a str, method: &'a str },
    ImplMethod { header: &'a str, method: &'a str },
}

pub struct NativeBindings<'a> {
    declaration: &'a ModuleDecl,
    // Owned selectors and deferred adapter preparation, private to the SDK.
}

impl<'a> NativeBindings<'a> {
    pub fn new(declaration: &'a ModuleDecl) -> Self;

    pub fn bind<M, R>(
        &mut self,
        target: NativeTarget<'_>,
        adapter: impl NativeAdapter<M, R> + 'static,
    ) -> Result<(), BindingError>;

    pub fn bind_contract(
        &mut self,
        target: NativeTarget<'_>,
        configure: impl FnOnce(
            &DefinitionMetadata<FnDecl>,
            &DeclarationCatalog,
        ) -> NativeResult<DefinitionMetadata<NativeCallableContract>> + 'static,
        preparation: PendingBinding,
    ) -> Result<(), BindingError>;
}

let mut bindings = NativeBindings::new(&declaration);
bindings.bind(
    NativeTarget::Function { name: "number" },
    |_: &mut NativeContext<'_>, (): ()| Ok(42_i32),
)?;
bindings.bind(
    NativeTarget::TraitDefault { trait_name: "Read", method: "read" },
    read_default_adapter,
)?;
bindings.bind(
    NativeTarget::ImplMethod { header: "impl Read for Packet", method: "read" },
    packet_read_adapter,
)?;
```

- `Function` names a local top-level function, not an import or re-export.
- `TraitDefault` binds `trait Read { native fn read(...); }` once. An impl that
  inherits it uses that binding. An ordinary required `fn read(...);` or a Script
  default cannot be bound.
- `ImplMethod` binds an explicit override or inherent method. The header identifies
  the written `impl` item, including its generics and bounds. Match the complete header
  token sequence from ordinary syntax, ignoring trivia. Do not match by method name alone,
  source order, inferred types or a second resolver. Reject missing/ambiguous targets.

`bind` records a pending adapter, not a second declaration. Consume it when preparing the
Host installation, not on each script compilation. Reject duplicate registrations, including
two selectors that reach the same checked definition.

### Prepare the Host installation once

```rust,ignore
// Inputs the Native implementation needs beyond its checked Kagari signature.
pub struct NativeCallableContract {
    pub host_policy: Option<HostCallPolicy>,
    pub receiver_access: Option<ReferenceAccess>,
    pub path_operation: Option<NativePathOperation>,
    pub callable_requirements: Vec<NativeCallableRequirement>,
    pub concrete_result: Option<Ty>,
}

// SDK-only association created during source capture.
struct CapturedModuleDecl<'a> {
    declaration: &'a ModuleDecl,
    file: FileId,
    revision: Revision,
}

// Host schemas and path adapters are independent of authored signatures.
pub struct HostRegistrations {
    pub types: Vec<DefinitionMetadata<TypeDeclaration>>,
    pub paths: Vec<(DefinitionMetadata<HostPathDeclaration>, HostPathAdapter)>,
}
```

The [SDK installer](../crates/kagari/src/engine/source_providers.rs) owns capture and
matching; [Runtime preparation](../crates/kagari-runtime/src/native/installation/source.rs)
owns sealing and the executable registry.

1. Check the selected provider closure with ordinary HIR, without compiling a user script.
   Match each pending target through its captured source revision and checked declaration.
   The checked declaration owns the Kagari signature, binders, receiver and bounds; the
   SDK does not supply another signature.
2. Supply Host storage schemas and path registrations independently of source. For an
   advanced callable, let registration configure `NativeCallableContract` against the
   checked declaration and its scoped catalog through `bind_contract`'s configurator,
   **before** running `PendingBinding`'s adapter factory. Validate
   field/access contracts, callable requirements and concrete result there. Then pass the
   sealed facts to the adapter factory, as in [`SealedPreparation`](../crates/kagari-runtime/src/native/assembly/authoring.rs#L20).
   Preserve slot order, duplicates and owner-scoped tokens. A plain adapter need not supply
   call requirements. Move [existing Native contract checks](../crates/kagari-hir/src/typeck/native_contracts.rs)
   here or to executable admission according to whether they need a concrete application.
3. The SDK/Engine owns the resulting immutable `NativeInstallation` and reuses it across
   scripts and runtimes. It pins the checked provider closure and shares its contracts and
   callbacks, not script heaps or execution state. Changing provider definitions, relevant
   dependency selections or callback captures requires preparing another installation. Do
   not cache installations implicitly in HIR or rebuild them for each script. References
   to ordinary `.kgr` types are allowed in the provider's declared dependencies; an
   installation cannot be sealed against a type only available in a future caller's graph.

### Compile and link against the installation

```rust,ignore
pub struct ExecutableModule {
    pub identity: ModuleIdentity,
    pub native_declarations: Vec<NativeDeclaration>,
    pub host_schemas: Vec<TypeDeclaration>,
    pub host_paths: Vec<HostPathDeclaration>,
}

impl<'a> CheckedCompilation<'a> {
    pub fn from_program_with_provider_evidence(
        program: &'a CheckedProgram,
        evidence: &[(ModuleHandle, &DefinitionMetadata<ExecutableModule>)],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError>;
}

// Existing Runtime API: links verified imports to installed implementations.
impl Runtime {
    pub fn load_program(
        &mut self,
        program: &Program,
        options: LoadOptions,
    ) -> Result<InstalledProgram, RuntimeError>;
}
```

`ExecutableModule` carries checked Native declarations and Host schemas, paths and
policies, never Rust callbacks. The SDK shares the installation's records and borrows
only the checked program's owners at admission. These facts live in `kagari-types`;
HIR admission does not depend on Runtime. This is not a second registry or an analysis
input. A source Host type without a matching schema, or a source Native callable without
executable evidence, is rejected at [admission](../crates/kagari-hir/src/compile_input/program.rs). The compiler checks the program's selected
owners against those contracts and prepares concrete call witnesses and result adapters.
It emits program requirements, not another installation.

[Load](../crates/kagari-runtime/src/loading.rs#L84) independently verifies the program against
the actual installed providers. A source-free consumer supplies the prepared installation
separately; the artifact cannot authorize an adapter and Runtime does not run HIR.
Calls still use [`NativeImportId`](../crates/kagari-runtime/src/module/records.rs#L96).
No artifact format or dispatch change. The editor stops at source analysis.

## Shared export and analysis

```rust,ignore
// Keep the export entrypoints; neither takes a package dependency table.
pub fn export_declarations(
    modules: &[ModuleDecl],
    output_dir: impl AsRef<Path>,
) -> Result<(), DeclarationExportError>;

pub fn export_project_declarations(
    modules: &[ModuleDecl],
    manifest_path: impl AsRef<Path>,
) -> Result<(), DeclarationExportError>;

struct LoweredModule {
    source: Arc<SourceFile>,
    module: Module,
}

fn declarations(
    &mut self,
    source: SourceSnapshot,
    cancel: &CancellationToken,
) -> Result<DeclarationSnapshot, AnalysisError> {
    let modules = self.lower_sources_and_core(&source, cancel)?;
    let graph = ModuleGraph::build(
        modules.lowered(),
        source.packages(),
        &self.definitions,
        cancel,
        self.solver_limits(),
    )?;
    self.finish_declarations(modules, graph, cancel)
}
```

1. SDK captures `ModuleDecl.text` as in-memory source. Export writes the same bytes to
   disk; LSP reads them. Compilation does not read the export directory.
2. Each entrypoint projects one `SourceSnapshot` for its selected context.
3. Lower each module with the [ordinary parser and lowerer](../crates/kagari-hir/src/lower.rs)
   without package lookup. The graph then resolves written names and re-exports using
   the package graph. Keep the solved `ModuleImportFacts.scope`, implicit built-in rules
   shared by all routes, and actual-use participation (`use extension as _;`).

### Module graph construction

Keep [`ModuleGraph::build`](../crates/kagari-hir/src/imports/builder.rs) as orchestration.
The helper names below describe ownership, not new public types or mandatory wrappers.

```rust,ignore
let units = index_modules(modules, definitions, cancel)?;
let catalog = seed_namespaces(&units, definitions.snapshot(), packages, cancel)?;
let solved = solve_imports(&units, catalog, cancel, limits)?;
finish_graph(&units, solved, cancel)
```

1. **Index modules.** Allocate or reuse module identities, group lowered units by owner,
   and keep duplicate authored units distinguishable for diagnostics. Output: ordered
   module/source units. No imports or dependency aliases are resolved here.
2. **Seed namespaces.** Index local declarations and package/module prefixes. A rootless
   package has a namespace, not a fake source file. Retain the single package graph for
   lookup; do not expand its bindings into per-module maps. Output: an initial name catalog.
3. **Solve imports.** For a written package prefix, read the importing package's named edge
   directly. Run the [existing import solver](../crates/kagari-hir/src/imports/solver.rs)
   for `use` and `pub use`, including globs, visibility, conflicts and implicit language
   bindings. An import can depend on another module's re-export, so let the worklist settle
   those bindings here. Output: the solved catalog and each module's names and diagnostics.
4. **Finish the graph.** Derive participation edges from solved imports and the existing
   qualified-reference scan using read-only catalog lookup. This is module/package reachability
   under current rules, not complete lexical resolution, concrete impl selection or a record of
   calls that execute at runtime. It must finish before type checking, which consumes these
   edges. No name-table changes or second solver pass. Output: the immutable module graph.

For example, seed `inventory::api::Token` before resolving `shop`'s
`pub use items::api::Token as Item;`. The solver follows `shop`'s `items` edge and publishes
`Item`; a downstream import of `Item` waits for that binding in the same worklist. Only after
imports settle do these uses contribute to participation. A package listed in the manifest
but not referenced is available by name, not automatically active for impl lookup.

**Cutover check:** no caller-supplied module overrides, path spelling, registration-specific
branches, or binding preparation in the graph builder. Preserve cancellation/solver limits
and source diagnostics; do not publish a partial graph on failure. If a phase uses package
bindings, it reads the one graph instead of building another representation of them.

## Cutover and verification

The authored SDK and independent editor paths bypass the legacy preparation entirely.
The export example compiles and executes `number` from the same in-memory `.kgr`
without exporting. The cross-process editor test covers exact bytes, real-file
navigation, watched replacement/deletion with an unsaved caller, pre-write rejection,
and rootless discovery. SDK tests cover strict `HostPackage` byte/selection matching,
source-free provider rejection, one installation shared by two scripts, trait defaults
and overrides, an inherent method, a real Host path and generic callback/result evidence.

Remaining cutover:

- Migrate the structured frontend consumers before removing HIR's `native_modules`, `native_packages`, `native_files`, `LibraryPaths`, the
  separate structured lowerer, and module-level `ImportEnvironment` overrides. Do not
  move `import_scopes()` or its alias copies elsewhere. Migrate prelude/participation
  behavior before removing old inputs. Keep namespace-sensitive exports equivalent;
  ordinary `pub use` must not silently widen the API.
- Start with production consumers: optional stdlib (including Native storage and
  prelude declarations), then CLI/web and offline authoring. Do not replace structured
  lowering with request-time rendering or require export files for compilation. Mixed
  structured and authored SDK batches are not supported during this checkpoint.
- The current provider projection rejects impl associated-constant initializers and
  generic associated type implementations explicitly. Authored binding targets are local
  to a physical module; an inline Native owner needs a physical document to bind it in
  this API. Resolve actual migration uses before expanding the authoring API.
- Move remaining durable contracts to their architecture/spec owners and remove this
  plan after the legacy consumers and checks are complete.

Local checks sample SDK binding/capture, HIR imports and admission, compiler emission,
Runtime source-free loading, source/declaration trees, and the editor's exact projected
selections. The cross-process [export test](../scripts/test_declaration_export.py),
structure check, workspace formatting, all-targets Clippy, and diff check pass. Keep
full-workspace testing and exhaustive backend/platform runs in CI.

Broader `cargo test -p kagari --lib engine:: --no-fail-fast` and
`cargo test -p kagari-runtime native --no-fail-fast` also reached existing failures
reproduced on `32a08c729`. The SDK pin fixture expects a provider module not selected by
its script; the duplicate inline/physical module fixture expects the wrong diagnostic.
Runtime has five orphan-rule failures: the Native documentation fixture, both Native
interface fixtures, and both `protected_native_applications_reuse_environment_and_release_their_old_graphs`
cases. These are carried fixture/contract issues, not passing acceptance; leave them to
the owners of installation participation, source diagnostics and implementation ownership.

Ownership reference: [rustc `--extern`](https://doc.rust-lang.org/rustc/command-line-arguments.html#--extern-specify-where-an-external-library-is-located) and
[rust-analyzer crate edges](https://rust-analyzer.github.io/book/non_cargo_based_projects.html)
provide names on package edges, not per-module overrides.
