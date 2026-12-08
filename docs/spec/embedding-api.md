# Kagari Embedding API Specification

Engine construction uses Runtime's built-in core/alloc bindings and starts with no
optional Native providers. `builder`, `new` and `default` do not install stdlib. For source compilation, hosts
select an [authored provider batch](#authored-source-providers). Structured
`NativeModule` installation remains available for execution, not source input.
With the `stdlib` feature, `builder.install_standard_library(output, cancel)`
checks and installs the bundled standard sources. Pass `None` to omit `std::io`,
or pass `Some(kagari_stdlib::io::bindings(write))` with a real sink. A frontend-free
host can use `kagari_stdlib::portable::installation` to prepare the same providers
from the separate verified std image. A program that uses only core/alloc needs
neither step, even if it calls Native bindings. With the `source` feature,
`builder.declarations()` exposes verified core contracts, not Rust callbacks.
See [core image and bindings](standard-declarations.md#core-image-and-bindings).

This document defines the Rust-facing embedding contracts and implemented SDK APIs.
Lower-level driver capabilities belong to the same canonical Runtime; the SDK
facade adds preparation/composition without wrapping execution.
The SDK package and Rust import are `kagari`, located at `crates/kagari`.
Its independent `source` and `native` features retain their existing contracts.

## Source packages

With the source feature enabled, `kagari-package::project::ProjectInputs::load`
acquires a workspace or standalone package from a filesystem/virtual provider.
`KagariEngine::compile_package` consumes one immutable `ProgramInputs` closure
through the normal checked-program pipeline. `CheckedModule::package_inputs` and
`package_fingerprint` retain the inputs actually checked; manually supplied source
snapshots have no package acquisition provenance.

`engine::packages::PackageBuildSet` reports selected roots affected by source,
selection, alias, provider or query-setting changes. Hosts compile those candidates
and explicitly publish through existing load/reload APIs; removal from the selection
does not unload anything. See [packages](packages.md) for identity, locking and
publication rules, and the [runnable host](../../crates/kagari/examples/package_workspace.rs)
for several calls into one package Program. Artifact-only SDK configurations have
no package acquisition or source-analysis dependency.

## Direct source preparation

`KagariEngine::compile` checks source and returns SDK `Compilation`; `prepare`
accepts an already checked module or captured package and returns the same
preparation owner. `Compilation::program()` exposes the canonical Runtime Program;
`into_program()` discards preparation inputs. `compile_to_program` is the explicit
executable-only convenience and does not retain compiler inputs. One private lowering owner pairs
verified MIR with bytecode emitted from that exact MIR. The bytecode seal retains
verified declarations, exports and suspension facts. Preparation does not construct a
KBC envelope, encode/decode MIR or repeat unchanged bytecode graph verification.
Dropping the source engine does not invalidate the program; independent runtimes
still perform their own host binding and generation checks before execution.

`PreparationOptions` enables bounded MIR simplification by default. With native
support compiled in, `retain_native_input` explicitly preserves the paired MIR for
native preparation in Compilation; it defaults to false even if Cargo unifies the
native feature. Program itself never owns MIR or source-analysis inputs.
This does not remove required MIR verification. `compile_to_artifact` and
`emit_artifact` export bytecode and metadata from the exact seal, never MIR.
Editable/imported artifacts remain untrusted and independently validated. Lowering
options carry caller cancellation through source checking and preparation admission.

SDK compilation checks a complete `SourceSnapshot`: captured authored documents,
bundled core/alloc, and one effective `PackageEnvironment` assembled before HIR
analysis. It does not read the editor export tree. Source preparation
records a manifest and retains immutable compilation inputs. Artifacts do not
carry the source package by default. `ArtifactOptions::retain_source = true`
requires the complete compiler-captured manifest; a product without it cannot
acquire it by publishing navigation documents. Whole-file updates use retained
compilation inputs, not the artifact's diagnostic attachments.

[Declaration inputs](standard-declarations.md#declaration-analysis-inputs) are
binding-free. An authored Native callable needs independent executable evidence at
compiler admission; the compiler does not consume Rust callbacks. Runtime loading
independently rejects missing demanded implementations, conflicting bindings and
contract mismatches. Installed trait pins are not compiler inputs, including for
standalone preparation, artifact emission and detached updates; Runtime validates
them against the executable closure before publication. See
[Host trait contracts](host-interop.md#interaction-with-traits).

[AnalysisInputs](../../crates/kagari-sema/src/analysis/inputs.rs) retains the source
root and query limits for independent replay. The frozen `SourceSnapshot` retains
all authored inputs, including bundled library documents, and the effective
`PackageEnvironment`. Replay does not rebuild the source or reselect a prelude.
Import scopes do not bypass visibility, bounds, coherence or language-shape checks.

Script defaults retain ordinary bodies and calls to declared helpers. Source-free
origins and instruction-checked body records establish internal materialization
provenance, not semantic authentication. [Runtime Script authentication](../../crates/kagari-runtime/src/native/registry/scripts.rs)
compares actual bytecode call/value traces against the independently installed canonical
ScriptExpr and function contract, applying binders and normalizing associated outputs
through the checked impl. A signature-compatible explicit override is legal; a
body claiming to inherit an installed Script default must match that canonical
expression. Portable metadata, signatures or digests cannot replace it. See
[checked contracts](standard-declarations.md#checked-executable-contracts).

Source options propagate cancellation through checking, lowering and bytecode
admission. `Program::from_artifact` propagates its caller token through
resource checks, identity adoption and executable graph validation; interruption
returns `ProgramPreparationError::Cancelled` without a prepared program.
Loading still validates the receiving runtime's installed bindings before publication.

## Authored source providers

With the `source` feature, [`KagariEngineBuilder`](../../crates/kagari/src/engine/source_providers.rs)
provides two ways to acquire source before preparing Rust bindings:

| Method | Source and import scopes |
| --- | --- |
| `install_source_providers(declarations, packages, bindings, host, cancel)` | The authored `&[ModuleDecl]` plus an explicit `PackageEnvironment`, with a scope for every document's package including dependency leaves. Uses no manifest. |
| `install_package_providers(inputs, bindings, host, cancel)` | A complete `&ProgramInputs` closure, with exact package selections, importer-local aliases and captured physical documents. Uses no declaration export. |

Both consume a `Vec<NativeBindings<'_>>` and separate `HostRegistrations`; use
`HostRegistrations::default()` when no Host schemas or field bindings are needed.
Otherwise supply `HostRegistrations { types, fields }`: exact checked Host schemas
in `types` and `(HostFieldRef, HostFieldBinding)` entries in `fields`. Each bound
field requires a getter and a prepared setter exactly when mutable. See
[Host field registration](host-interop.md#host-field-registration). Each Native
binding set borrows a `kagari::declaration_export::ModuleDecl` matching the
selected physical module owner and exact text. A matching signature alone is
insufficient. [`NativeTarget`](../../crates/kagari/src/engine/source_bindings.rs)
selects a local free function, a trait's Native default, or an explicitly Native
impl member by the written impl header and member name. The checked declaration
supplies the signature; no declaration-builder handles are needed. `bind` records
an adapter. `bind_contract` defers configuration of additional Host facts and
preparation of its `PendingBinding` until the checked signature is available.
The full batch's contracts are validated before any pending factory runs.
Every local Native callable needs one binding; an inherited Native default uses
the trait's binding, not an additional registration. `bind_storage(name, storage)`
provides a Runtime descriptor for a local managed `native struct`. It cannot bind a
Host declaration or a built-in constructor. Compilation requires matching sealed
storage evidence; the descriptor and its tracing remain Runtime-owned.

Callers select providers through their own package graph, not a global name
created by installation. For a manifest-free `compile_snapshot`, the SDK can add
missing selected documents only from a batch installed by `install_source_providers`.
Strict `compile_package` never injects or replaces a project-selected source.
The standard bundle convenience API supplies authored library sources and
selects defaults for client packages, separately from preparing Rust execution
bindings. Use `prepare_session_snapshot` for a session's editable sources or
`prepare_snapshot` for explicitly chosen client packages. The SDK's `declarations`,
`analyze` and `compile_snapshot` use the supplied scopes without selecting standard
defaults; signature and body queries use the resulting project's captured scopes.
A caller can also supply the source and selected prelude without Rust implementations. Neither
route publishes editor files. Use
`install_standard_and_providers` to seal a manifest-free batch with the standard
library. Other providers use their own authored scopes, including explicit imports
or any explicitly selected prelude, not the client's implicit defaults. Provider
matching compares original scopes and exact physical membership and bytes before
applying library defaults. See
[package capture rules](packages.md#authored-native-provider-captures).

The builder accepts one authored provider batch, or execution-only `NativeModule`
values via `install` or `install_all`, not both. The latter
APIs do not contribute documents, aliases or trait hints to source checking.
See the [registration guide](../native-registration.md#choose-the-authoring-boundary)
for source and Runtime-only examples.

[`KagariEngine::native_installation()`](../../crates/kagari/src/engine.rs) returns
`&NativeInstallation`, exposing the sealed runtime contracts and Rust bindings. An owned clone can outlive the engine, and
`installation.runtime(config)` creates a separate runtime without a source session
or repeated adapter preparation. Clones share callbacks and captured Rust state,
not heaps or loaded modules; program loading still checks the receiving installation.

## Declaration export

With the `source` feature, [`kagari::declaration_export`](../../crates/kagari/src/declaration_export.rs)
offers two destinations for the same authored `modules: &[ModuleDecl]`. The
`ModuleDecl` here is a canonical `ModuleIdentity` and the exact document text
provided to `ModuleDecl::from_source`, not a structured `kagari_types` record.

- `export_project_declarations(&modules, manifest_path)` reads `Kagari.toml` and
  resolves the directory exactly as the language server does. A missing or invalid
  manifest is an error; no project graph or project source is needed.
- `export_declarations(&modules, output_dir)` uses the supplied directory without
  consulting a manifest. Both functions return `Result<(), DeclarationExportError>`.

The exporter syntax-checks the complete batch and validates owners and tree layout
before rebuilding the dedicated directory with the original bytes. It takes no
engine, callbacks or dependency table and performs no name resolution, type checking
or executable validation. The Host chooses when and what to export. Each call
replaces the directory with only the supplied batch: combine the chosen standard
and business declarations in one call if the editor needs both. No declarations
are added automatically by the exporter, engine construction, installation or
compilation. See the
[runnable SDK example](../../crates/kagari/examples/export_declarations.rs) and the
[declaration export contract](standard-declarations.md#engine-source-presentation).

The editor loads only the project's dedicated declaration directory. Its default
is `target/kagari/declarations` relative to `Kagari.toml`; `declarations_dir` can
select a different directory. Clients with dynamic watched-file registration refresh automatically;
`kagari/refreshDeclarations` is the manual fallback. [Editor project configuration](packages.md#editor-declaration-exports)
describes importer scopes and rescan behavior.

## Source snapshots

`kagari-hir` lowers source to HIR and resolves module namespaces. `kagari-sema`
checks declarations and bodies. The separate `kagari-analyzer` library supplies
position-based editor queries; compiler/SDK production targets do not depend on it.
Import `kagari_analyzer::AnalyzerQueries` to open `project.queries()` on a `ProjectView`.
For example, `project.queries().definition_at(file, offset, cancel)` routes the cursor
and checks the relevant logical module as needed. Opening the adapter alone does not
check more source. See [query views and indexes](../architecture/hir.md#editor-query-views-and-indexes).

A new `ProjectView` uses the supplied source snapshot and captured settings. Sema
can reuse parses and lowerings only for exact source views, and can reuse detached
semantic facts only when the relevant inputs match. A retained view keeps its exact
source locations and environment after edits. See the
[HIR query contract](../architecture/hir.md#query-work-reuse-and-publication).

An engine owns a source database and a Sema `SemanticDb`. `load_source` reads
disk text, `set_source` supplies host text or an editor overlay, and
`close_overlay` exposes the latest base text again. Relative file paths resolve
against the database's captured absolute root. File URIs and local paths share
identity; virtual source URIs retain their scheme.

Use `engine.bind_module(source_name, ModuleIdentity::new(package, path)?)` to bind a
logical module before compilation. A second source cannot claim the same module.
Rebinding creates a new revision even when text is unchanged. Subsequent analysis
of the new source snapshot uses the new binding. Without an explicit binding,
the normalized source name identifies an unnamed root in its own `source-file:`
package family. `SourceSnapshot::module` resolves the binding to its effective
source, including an overlay.

HIR analysis accepts source input so facts retain file/revision/module ownership.
`CheckedModule::module_identity()` reports that identity; neither compile nor
artifact options can replace it. Bytecode, artifact header and loader identity
must agree. Runtime load names remain labels for the current runtime module store.

`source_snapshot` captures immutable physical inputs. `declarations(source, cancel)`
opens a `ProjectView` with eagerly prepared syntax, lowering, imports and named
declarations. `analyze(source, cancel)` returns the same view type after checking
all logical modules; source errors can leave recoverable facts and diagnostics.
`compile_snapshot` selects a file and requires checked facts for its reachable
dependency closure before code generation.
`CheckedModule::program()` exposes that immutable CheckedProgram and its root;
the former single-root `analyzed()` accessor is removed. Dependency-body errors
retain dependency-owned locations, even for unused imports. Cancellation is distinct
from source diagnostics: a cancelled stage returns an error, not unfinished facts.
Program IR verifies declaration-to-module/function bindings without executing script code. Artifact emission includes the
complete program. Loading preflights every member's bytecode and host bindings
before publication or resource accounting. Binding validation covers every member before an entry function runs.
`compile_source` supplies base text through this same database, so an active
overlay still takes precedence. Installed declarations are analysis inputs: a new
request checks against the current declarations, while retained analysis keeps its
original environment.

`ProjectView::module(file)` returns a `ModuleView` for the exact logical file.
It exposes module names, named declarations and parse/declaration diagnostics
without further checking. `module.signatures(cancel)` and
`module.signature_diagnostics(cancel)` deepen the same view through signatures.
Neither depth resolves body names, collects local bindings, checks bodies or
evaluates constants. These results are not code-generation inputs.
`project.queries().signature_definition_at(module, byte_offset, cancel)` follows
checked signature type names and declaration sites, including imported source and
shared external types.
In `game::api::Player`, only the `Player` token selects the type declaration;
`game`, `api` and `::` do not select `Player`. This follows the path syntax for
both ordinary native objects and external Host types, including through aliases.
A definition query returns the declaration, not a Host schema or Rust adapter.
Signature queries do not offer body-reference navigation before body analysis.
Full `analyze` and compilation enforce the same language semantics.

`analyze_source(source, cancel)` and `analyze_package(inputs, cancel)` retain a
`SourceAnalysis` under the engine's installed declarations. Its `snapshot()`
returns `&ProjectView`, initially at declaration depth, and `root()` identifies
its entry file. `check(cancel)` uses `ProjectView::check_program`, checking any
remaining reachable modules on that view before returning `CheckedModule`.
`compile_source`, `compile_package` and `compile_snapshot` use that
same gate. Package analysis still requires complete `ProgramInputs`; acquisition
recovery cannot introduce partial executable inputs. Retained handles keep their
old facts across later edits. Lint policy is supplied to the separate linter,
never to the SDK analysis environment.

Optional semantic consumers use [HIR-owned eligibility and lint-owned usage projections](../architecture/hir.md#optional-source-tool-facts).
The linter can report an unused binding in a healthy function alongside a required
error in another function; neither partial facts nor diagnostic truncation can
make the whole program check successfully. Source diagnostics use
`kagari_source::presentation::DiagnosticRecord`, independent of SDK/runtime types.

Signature queries build the shared aggregate catalog after declaration signatures
are available, then validate applied struct/enum bounds in parameters, returns,
fields and payloads. Imported templates and facades use the same contracts as body
checking. Signature facts and diagnostics refer to that request's declarations
and source locations. The project retains shared signature facts for deeper
queries; local bindings never appear in declaration-only results.

`module.body(&definition, cancel)` returns `Result<Option<BodyView>, AnalysisError>`.
An absent, foreign or bodyless definition produces `None`. Analyzer operations such
as `project.queries().body_type_at(&body, byte_offset)` read the selected body's
facts. Raw local handles require the matching lowering and owner.

For a function, the selected query prepares constant prerequisites and checks the
function and its module's runtime static initializers, without checking unrelated
ordinary function bodies. Body and prerequisite diagnostics belong to `BodyView`;
parse, declaration and signature diagnostics are available through `ModuleView`.
For diagnostics by physical file, including its inline modules, use
`project.diagnostics(file, cancel)` or the `diagnostics_for(files, cancel)` batch.
Neither selected-body facts nor diagnostics authorize compilation; the checked
program requires valid facts for the complete reachable dependency closure.

Embedding diagnostic ranges contain file identity, document revision and byte
range. Hosts must reject stale ranges before applying editor actions. UTF-8 and
UTF-16 editor coordinates are checked conversions through the source line index.

`FileQueries::definition_at(byte_offset)` follows resolved expression or assignment
names to a canonical declaration. `Declaration.origin` carries an exact
`Source(FileSpan)` from the retained revision. Documentation comes from the matching
syntax; a builtin without a declaration or an unresolved name has no invented
navigation destination. `FileQueries::visible_bindings(byte_offset)`
returns typed declarations from an analyzer-derived `ScopeIndex` over structure and canonical
bindings, including match arm bindings and declaration-order shadowing. Neither query
executes script or host code.
Unresolved names have no navigation target; other functions remain queryable.
Resolved trait method calls also navigate to their checked method declaration,
including when argument checking reports an error. Field reads and assignment
targets navigate through the checked field identity, even when the assignment is
rejected as read-only or the field's type annotation is invalid. Field declarations
have module/type-owned identities; Native interface fields and Script struct fields share the
field vocabulary. Their names survive slot reordering while
their source locations remain revision-specific. Type references in signatures,
field/const/local annotations and impl headers also provide type and definition
queries. If a tuple or generic argument is unknown, later arguments still have
their own facts and navigation targets. Builtin types have types but no source
declaration target. User trait bounds and `where` targets also navigate through
checked facts. Import-prefix navigation uses `SnapshotQueries::source_targets_at`, preserving
Type/Value categories and origins; `source_target_at` returns only a unique category/target.

`TypeTable::call_resolution` owns each recognized call's target, optional receiver,
and inferred type arguments in declaration parameter order. Arguments can refer
to enclosing generic parameters while a template is being analyzed.
IR generation consumes this semantic fact. A user
binding with a helper's spelling is resolved as that binding; it does not acquire
the helper's behavior. An unresolved or invalid call
still prevents code generation. A checked method identity is not an executable dispatch slot; linking must
verify the applied implementation table and its targets.

`TypeTable::field_type`, `expr_field`, `place_field` and `struct_init` provide the
checked field facts. A HIR field slot is qualified by its `FieldOwner` (Script struct or Native
type) within
the analysis; tools use the corresponding `Declarations::field` identity when
retaining a target across revisions. Initializer fields retain source order and
unknown fields remain explicit holes in an erroneous analysis. Field ABI generation
uses checked types. Executable field layout/linking remains a separate boundary;
the current bytecode field table still carries owner and field names. Native interface-field
analysis does not supply new Runtime access adapters; unsupported executable routes reject.

`TypeTable::type_ref` returns `ResolvedTypeRef`: a checked type plus an optional
`ResolvedTypeTarget` and selected exact-definition exposure route. The target is semantic evidence for declaration/binder selection,
not an editor index; alias checking, generic/Self constraints and reload evidence retain it.
Generic parameter declarations are identified by owner and parameter position;
renaming a parameter preserves this identity. Inherited parameters keep their
trait/impl owner, and method parameters have their method owner. An implicit impl
receiver uses the impl header's context even when a method shadows a generic name.
Semantic Struct/Enum/Trait `TypeId` values carry canonical `DefinitionId` names;
membership, access and applied-type validity use the matching checked declarations.
Generic `TypeId` equality and hashing use owner and parameter position;
the retained parameter name is diagnostic metadata. Implicit Self has its own
trait-owned type identity, distinct from an ordinary parameter named Self.
Impl ABI types and interface validation
consume type-reference facts instead of reinterpreting HIR type syntax.

A `LoweredModule` retains its authored source. Declaration, signature and full-file
analysis expose the matching logical `ModuleSyntax` directly, including for inline
modules sharing a physical parse. Recovery can still omit individual syntax
children. Executable layouts and binding contracts are separate from navigation facts.

Script generic functions are templates, including public source-package functions. Calls infer their parameters structurally
from argument types and check declared bounds. Missing arguments produce
`KG_TYPE_CANNOT_INFER_GENERIC_ARGUMENT`. Public source visibility allows dependent
packages to specialize a template; it does not create a host-callable generic entry.
Expose non-generic script wrappers for host entry points. Public inherent methods and static associated functions may retain
generic templates, including across source modules. Host member binding infers
impl arguments from the applied receiver, takes method arguments explicitly, and
requires a checked concrete instance or closed shared-call witness in the installed
product. Binding does not compile new instances or search for new trait proofs.
Compiler source lowering starts from the currently callable
non-generic functions, enqueues called instances, and deduplicates by declaration
identity plus concrete arguments. MIR InstanceId is separate from HIR FunctionId.
Signatures, locals, temporaries and direct calls use the selected instance.
Static trait calls on a concrete type use checked implementation targets;
reachable generic impl methods specialize by receiver arguments. Local applied
trait impl headers and bounds retain their arguments in checked ABI tables.
Concrete interface tables execute through the runtime/VM frame driver.

`lower_to_mir(checked, options)` returns an immutable `VerifiedMirModule` after
checking MIR structure, operations, definite initialization and sealed point analyses. Bytecode generation
requires this handle; editing its `into_unverified()` result requires `verify_mir`
again. The verification and linked-program boundaries are defined in
[bytecode.md](bytecode.md#verified-mir-boundary).

Authored provider bindings are checked against captured source signatures.
Alternatively, execution-only `ModuleBuilder` and `NativeModule` install explicit
portable declarations and Rust bindings atomically, without making them source
inputs. Source-free loading verifies the required contracts and installed schemas
before executing script. See [Host registration](host-interop.md#type-registration)
and the [public source-trait binding example](../../crates/kagari/examples/host_interfaces.rs).

`FileQueries::field_at(offset)` returns the checked field identity for source and
shared external fields in reads and assignment paths. Only the field name selects
that identity; the receiver and `.` return `None`, including for a rejected write
path. Look up the name in the matching snapshot's owning declarations to recover
the field's source location.
This query does not select a runtime binding or invoke a callback.

`FileQueries::definition_at(offset)` applies the same name-only rule to checked
source field reads, writes and method calls. A receiver position resolves its own
binding; the `.` has no declaration target.

`FileQueries::source_function_at` likewise limits a dotted callee to
its function name. A nested receiver call keeps its own declaration target.
Qualified path expressions also navigate only on their final name: in
`api::run()`, `run` can resolve to the imported function, while `api` and `::`
do not resolve to that function. This applies to cross-file definition queries
and enum-variant references. For `Event::Ready`, `Event` resolves to the enum
declaration and `Ready` to the variant; `::` has no target. Reference-name
ranges are derived on demand by analyzer `SourceSites` from the exact retained CST
and matching whole-node HIR spans, including write-place members. Queries do not infer
them by scanning source text or
subtracting a name length from the whole expression range. Trailing trivia and
non-ASCII comments therefore cannot move a target.

Struct initializer type names and field labels use the same retained-syntax site rule.
The semantic table records each checked field identity in source order; a
known label remains navigable when another initializer field or value is
invalid. Unknown labels have no declaration target, and code generation still
rejects the invalid initializer.

Type references retain their full span for `type_at`, while declaration
queries select only the terminal CST name. For `lib::Box<T>`,
`Box` has the checked type target; `lib`, `::`, `<` and `>` do not inherit it.
Nested type arguments keep their own targets. This also applies to trait bounds,
where targets and explicit constructor type arguments.

Available source declaration locations point to the identifier token. The
module's declaration source map retains that token range separately from the
complete item extent used by diagnostics and lowering.
The same token-boundary rule applies to local bindings and named members, so
leading or trailing trivia does not become part of a declaration target.
`FileQueries::definition_at` also resolves a declaration's own identifier,
including named items, parameters, generic parameters and local bindings.
Only explicitly recorded declaration sites participate; a synthetic module
initializer or incomplete name cannot turn its wider source span into a target.
`SnapshotQueries::declared_member_at` applies this rule to fields and enum variants
before body analysis; missing member names retain recovery facts but have no
declaration-site target.

`lower_to_mir(checked, options)` takes `MirLoweringOptions`; embedding exposes the
same controls through `ArtifactOptions::lowering`. Defaults allow 1024 generic
instances, 8192 nodes per type expansion, depth 64 and 1,000,000 generated
instructions including terminators. Type expansion checks limits while copying,
so recursive growth fails before constructing an unbounded replacement. The
options also carry a cancellation token. Limit failures produce
`KG_COMPILE_LIMIT_EXCEEDED` with the originating source revision, and cancellation
returns `EmbeddingError::Cancelled`. An unresolved type at code generation gives
`KG_COMPILE_UNRESOLVED_TYPE`. These failures leave checked analysis reusable.
Parser depth, const-evaluation and full semantic diagnostic-output limits are
available through `KagariEngine` setters. These are logical compile-time budgets;
whole-process memory and wall-clock quotas are outside this checkpoint.

`TypeTable::constraint` returns a resolved nominal trait application, with the
same representation for standard-library and user traits. Declaration identity,
ordered type arguments and associated-output bindings are retained. Bounds are
resolved once in their declaring context; inherited copies share their reference
and diagnostic. Invalid `where` targets report `KG_TYPE_INVALID_BOUND_TARGET`;
[static bounds](traits.md#static-trait-bounds) define supported targets. Impl bounds apply
to methods, while a method's own bounds do not affect sibling methods. Shadowing
an inherited parameter gives the method parameter its own identity and constraints;
the implicit receiver can still contain and use the outer parameter's identity.
Type checking and bound ABI metadata consume these facts.
Static trait constraints do not require interface-value permission.
Unknown bounds retain precise reference diagnostics and do not remove nearby
navigation targets. Applied trait bounds lower through checked specialization or
shared callable requirements, preserving their arguments, associated outputs and
supplying generations. Loading verifies portable proofs and executable witnesses
without source analysis.

Declaration identity consists of the logical module plus typed owner/name path
segments. A same-kind, same-name occurrence distinguishes duplicate declarations;
unnamed impl owners use source-order occurrences. This is declaration identity,
not an edit-tracking guarantee for renames or reordered duplicate/unnamed items.
Parameters and locals additionally carry their owning body and an analysis instance
identity. They must not be retained as bare arena indices across analyses.

Public HIR expression, block, statement, place, pattern, local, parameter and type
reference IDs carry an opaque `LoweringId`, a `HirOwner` and an owner-relative
index. Their bare-index constructors are not public. Obtain them from the owning
lowering; two bodies can both have an expression at index zero. A retained lowering
keeps its identity. A new request has a distinct lowering identity even for
identical source text and revision. Existing `arena` accessors refer to that
identity, not an allocator. Semantic table lookups do not resolve foreign IDs.
Low-level node and span access checks the lowering before selecting the owner's
storage and indexing it. Source ranges come from the exact retained lowering,
not from a structurally equal body in another revision.

`HirOwner` distinguishes declaration type syntax from a function, constant or
static-initializer `BodyOwner`. Lowering assigns the owner even for missing and
synthetic nodes; it is not inferred from spans. An impl receiver can reference a
declaration-owned type while its parameter and expressions belong to the method's
body. Name resolution still rejects cross-body value bindings. Lowering IDs do
not identify declarations or enter executable artifacts. Analysis-scoped binding
handles also carry their own body and analysis identity. See
[HIR storage and IDs](../architecture/hir.md#storage-and-ids).

`FieldId` and `VariantId` contain their lowering arena, owning declaration
(Script struct or Native type for fields; enum for variants), and
declaration-order slot, exposed through `arena()`, `owner()` and `slot()`. They
cannot be constructed from public integers. Member lookup rejects foreign IDs;
checked field types use the request's current arena. A variant's nominal
declaration path contains its enum owner and a `Variant` name/occurrence segment,
so reordering uniquely named variants changes slots without changing declaration
identity. Source maps retain exact member-name ranges. Analyzer's
`SnapshotQueries::declared_member_at` selects those sites
without analyzing bodies; `FileQueries::definition_at` returns the same declaration there.
Duplicate variant names retain separate identities and report
`KG_RESOLVE_DUPLICATE_VARIANT` at the repeated name; erroneous declarations remain
queryable, but cannot pass the checked-codegen boundary.

Enum variants retain an ordered list of declaration-owned payload type references.
Signature checking visits every payload annotation, preserving Error facts for
unknown/missing types and usable facts for later members.
`SnapshotQueries::signature_type_at` queries those annotations before body analysis. Full analysis retains their type
declaration targets for navigation. The shared aggregate catalog includes nominal
enum/variant signatures and payload types for reachable source dependencies. Body
checking uses these current payload contracts, and public enum ABI metadata
consumes the same checked types.

For qualified enum constructors, name resolution retains the resolved owner and
member name; imported owners refer to the same checked import/type bindings used
by signatures. `TypeTable::enum_constructor` records nominal enum/variant identities
for both the callee and construction expression. Unit variants can be referenced
as `Event::Empty`; calling a unit variant with parentheses is rejected. Payload variants check argument
count and types; argument errors retain the target and enum result type. Unknown
variants retain their known enum owner and report a diagnostic. Arguments are
still checked when the member is absent. Navigation on the qualified callee uses
the retained variant declaration, including across source facades; unrelated
unresolved arguments do not navigate to the enclosing constructor. These facts
are available in independent function queries as well as full analysis.

IR consumes these facts to emit generic enum operations with nominal layouts;
linking encodes module-local enum and variant slots. Source, standard and registered
native enums share checked generic instantiation, ordered tuple fields and pinned
layouts. Unsupported enum operations use the existing JIT fallback before entry.
`ExecutableModule::enum_variant` returns a verified `EnumVariantRef` retaining its
generation. Registered native bodies use scoped type arguments and
`NativeCall::allocate_enum`; host construction uses
`Runtime::make_enum_member(owner, applied_type, member, fields)`. Both validate
identity, installed generation, substituted payload types and live nested handles.
A same-named user enum has its own nominal identity and cannot become a core type.

`TypeTable::propagation` records checked Try.branch and FromResidual.from_residual
calls, signatures, the enclosing return type and actual ControlFlow member IDs.
Lowering consumes those facts and evaluates the operand once. Generic bounded
projections are normalized after substitution. Standard
Option/Result/ControlFlow propagation is implemented by authored core Script
bodies and needs no stdlib registration.

`ProjectView::declaration(id)` finds a named declaration or generic binder from
that view without checking signatures or bodies. It does not look up lexical
bindings; use the matching body or analyzed module's declarations for those.
Local binding identities belong to the analysis, not to a file revision. The original
snapshot remains usable after edits. See the runnable
[`source_queries` example](../../crates/kagari/examples/source_queries.rs).

## Design Goals

- expose a small, stable host API for compiling, loading, running, and reloading scripts
- keep host state ownership explicit
- keep host registrations typed with explicit effects
- make hot reload and module epochs visible to the embedding layer
- keep interpreter and JIT selection behind runtime policy
- return structured diagnostics and runtime errors

## Core Host Objects

The embedding API is organized around these concepts:

```text
KagariEngine
  owns compiler services, runtime configuration, and shared registries

Runtime
  owns loaded modules, heaps, host registries, security state, and execution policy

DebugController
  owns debugger sessions, breakpoint registries, pause state, and debugger events

HostRegistry
  owns registered Host types, functions, interfaces, field bindings and metadata

ModuleLoader
  resolves source modules, bytecode artifacts, package roots, and imports

Program
  shares immutable verified code/layouts and replacement history

Compilation
  explicitly retains SDK source inputs and optional MIR for one canonical Program

InstalledProgram / Module
  identify a live installation and one of its logical modules

ExecutableModule
  owns one exact executable version for admitted execution or advanced use

ExecutionContext
  carries cancellation, fixed logical time,
  a random seed, and tracing hooks
```

The actual Rust API may split these objects across crates, but the same ownership boundaries must be preserved.

## Installed programs and public paths

Runtime `Program`, also exposed by the SDK facade, is an immutable `Send + Sync`
executable product. SDK Compilation owns optional preparation inputs separately.
`Runtime::load_program` returns an `InstalledProgram`; loading the same product
again creates independent state and authority even with the same display label.
`InstalledProgram::root()` constructs its root identity `Module`.
`Runtime::module(&Module, path)` navigates from the supplied logical namespace in
one latest publication. Handles own no mutable current pointer or executable lease.
Aliases retain canonical namespace identity; a namespace need not have a physical
executable slot. Retained handles need no reacquisition after compatible reload.

The SDK surface is:

```text
Runtime::load_program(&mut self, &Program, LoadOptions) -> Result<InstalledProgram, RuntimeError>
Compilation::prepare_update(&self, Update) -> CompileResult<Compilation>
Runtime::replace_program(&mut self, &InstalledProgram, &Program, ReloadOptions) -> Result<(), ReloadValidationError>
InstalledProgram::root(&self) -> Module
Runtime::module(&self, &Module, path: &str) -> Result<Module, RuntimeError>
Runtime::bind_type(&self, &Module, path: &str, arguments: &[TypeArgument]) -> Result<ObjectType, RuntimeError>
```

`bind_function` and `bind_async_function` also bind relative to a supplied `Module`; neither
falls back to the installation root. Whole-program `execute`, `execute_prepared` and
native entry execution instead take `InstalledProgram` and explicitly select its current
root. Detached native compilation takes the explicit SDK `Compilation`. `ProgramEntry::Main` retains its separate private-root-entry capability.
There is no implicit InstalledProgram-to-Module conversion or legacy `LoadedModule` alias.
`LoadOptions.program_name` and `ReloadOptions.program_name` are diagnostic labels,
not compiled or installation identities; reload changes the label only on success.
Detached `Compilation::prepare_update` produces preparation for an immutable
candidate; publish its `program()` and retain the candidate Compilation explicitly. Mutable
`Runtime::replace_program` publishes it into the same installation and returns unit
success, not replacement handles. See [source updates](#source-updates).

Paths contain 1..64 nonempty ASCII identifier segments separated by `::`. The
whole syntax is validated before graph traversal. Empty paths/components,
leading/trailing separators, `crate`/`self`/`super`, filesystem paths and generic
expressions are not accepted. `root()` is the explicit zero-segment operation.
One bounded checked public-graph traversal serves module, function and type lookup;
it follows aliases/cycles without flattening them or searching implicit packages.
Type/module names share a namespace; a same-spelling function does not shadow them.

A public leaf does not grant access to its private containing module. For example,
`pub use internal::User as Player` permits binding `Player`, not navigating
`internal` or accessing private fields. Binding does not execute script, initialize
statics, invoke host handlers or compile a missing specialization. Function binding
resolves the path once to installation + canonical declaration + checked application/
signature. [Call selection](module-activation.md#live-installations-and-call-selection)
owns invocation and retained-computation semantics; changing an alias affects fresh
lookup, not the declaration of a retained binding.

For a complete runnable example, see
[host_objects](../../crates/kagari/examples/host_objects.rs): it navigates a
namespace-only facade, binds relative functions/types, retains an object and reuses
its handles after compatible publication. Simplified pseudocode:

```text
program = runtime.load_program(prepared, options)
users = runtime.module(program.root(), "api::users")
score = runtime.bind_function(users, "score")
player_type = runtime.bind_type(users, "Avatar", &[])
runtime.replace_program(program, replacement, options)
runtime.bind_function(users, "selected")  // fresh lookup in the latest namespace
runtime.call(score, ())              // original declaration's current implementation
```

### Public object types and binding errors

SDK `object_type` accepts no explicit type arguments. It binds public nongeneric
script structs, renamed exports and supported closed transparent aliases to script
structs, including closed generic applications with verified layouts. Core
`bind_type(&Module, path, &[TypeArgument])` also supports generic struct declarations
with exact explicit arity and existing checked layout/template evidence. The
advanced `bind_type_declaration` route remains installation-scoped and does not
expose private namespaces. No route parses strings such as `Cell<i32>` or asks the
runtime to synthesize missing applications.

Closed aliases accept no additional host arguments. Open aliases, including
`type Erased<T> = User`, are unsupported for host application even with arguments.
Enum, trait, scalar, native/opaque and other non-script-struct targets never become
`ObjectType` handles. [Public type exports](artifacts.md#public-type-exports) owns
the source-free schema, declaration/binder proof and compiler-owned layout demand;
valid unsupported exports still compile. Supported export-only closed layouts need
no constructor/body use to become bindable.

Binding first admits the runtime/installation and borrow scope, then resolves
syntax, public visibility/kind, argument contract and executable evidence. Private
and absent names are indistinguishable. Failures have no script effects:

| Condition | Core error kind / diagnostic |
| --- | --- |
| Malformed or overlong path | `TypedPathValidation`: `invalid public path` |
| Missing/private name | `TypedPathValidation`: `public path not found` |
| Public name of another requested kind | `TypedPathValidation`: `public path has wrong target kind` |
| Non-object type | `TypedPathValidation`: `type is not a script object` |
| Open alias | `TypedPathValidation`: `open generic alias is not supported for host binding` |
| Wrong arity or arguments on a closed alias | `TypedPathValidation`: `type argument count mismatch` |
| Generic declaration without executable application | `ModuleValidation`: `missing executable function application` or `missing executable struct application` |
| Foreign runtime, unknown installation or closed handle | `StaleHandle`, never same-name fallback |
| Impossible verified target or invariant failure | `EngineFault`, never missing-path fallback |

SDK mapping preserves `TypedPathValidation`, maps `StaleHandle` to
`StaleModuleOrHostRoot` and module verification failures to `BytecodeVerification`.
Artifact forgery rejects during verification through the existing contract/export
validation family. Publication admission/errors remain owned by
[module activation](module-activation.md#publication-boundary).

## Compile and Load Flow

The host-visible pipeline is:

```text
compile source -> checked module -> bytecode artifact -> load module epoch -> execute entry
```

The embedding API must expose operations equivalent to:

```text
compile_source(source, compile_options) -> CompileResult<CheckedModule>
emit_artifact(checked_module, artifact_options) -> CompileResult<BytecodeArtifact>
compile_to_artifact(source, artifact_options) -> CompileResult<BytecodeArtifact>
prepare_artifact(artifact, compatibility, cancellation) -> Program
load_program(program, load_options) -> Result<InstalledProgram, RuntimeError>
execute(installed, entry, args, execution_context) -> Result<ExecutionReport, RuntimeError>
compilation.prepare_update(update_batch) -> CompileResult<Compilation>
base.prepare_replacement(candidate, cancellation) -> Result<Program, ReloadValidationError>
replace_program(installed, prepared_candidate, reload_options) -> Result<(), ReloadValidationError>
```

Convenience functions may combine these operations for CLI use, but the underlying phases remain separate.

The current Rust facade uses `KagariEngine` for compile and artifact emission and
`Runtime` for load, execute, reload and optional backend execution. Authored
provider contracts and bindings can be sealed through `KagariEngineBuilder`.
Artifact-only hosts can install the matching Runtime providers independently.
Live roots and scoped host access belong to Runtime.
`Runtime::replace_program` stages and validates the candidate before publishing,
following [module-activation.md](module-activation.md). Validation errors retain their
reload codes.
Reload preserves existing module identities, public ABI and required Host contracts.
[Public namespace continuity](module-activation.md#public-namespace-continuity)
defines compatible paths, canonical namespace identities, alias retargeting and the
separate root-entry contract. Export mismatches report
`KG_RELOAD_PUBLIC_EXPORT_MISMATCH` after the existing module checks. Compatible
additions still require frozen contracts, retained demands and local static-initializer
comparison, not merely ABI signature equality.

At the runtime layer, `stage_reload_verified_program` (used by the SDK),
`stage_reload_program` and `stage_reload_artifact` return an owned
`StagedReload`. A driver may enter `begin_candidate_initialization` to explicitly
evaluate candidate functions, then calls `publish_staged_reload` after that session.
Dropping the candidate discards its instances and module retention. Ordinary VM reload
does not execute candidate functions.
Candidate sessions inherit cancellation, apply host-effect restrictions,
and restore a suspended ordinary root when they end. Drivers must finish every nested
candidate execution scope before dropping the candidate session.
The candidate session borrows its staged owner. Ordinary execution rejects staged
module handles, and publication requires candidate execution to have ended.

`Runtime::execute` runs through the interpreter.
`Program::from_artifact` consumes a `BytecodeArtifact`, checks its resource limits,
and verifies the linked executable closure before runtime loading. Decoded
declaration names do not by themselves provide membership or execution evidence.
`Compilation::from_artifact` provides the same verified bytecode without source
compilation context or native input, even when `native` is enabled. For JIT,
prepare source with `retain_native_input: true`. Detached
`NativeCompiler::prepare(&Compilation, entry, backend, cancellation)` uses a
trusted host-supplied `CodegenBackend` and returns immutable `NativeCode`.
Without retained MIR it can only select checked interpreter fallback. The
preparation owner caches at most 4096 exact revision/function/configuration/
runtime-ABI/helper-ABI decisions; keys retain no source, MIR or code.
`NativeCode::install(&self, &mut Runtime, &InstalledProgram)`
independently checks the exact recipient revision and local authority/policy, then
returns its `PreparedNativeEntry`. Several recipients can share finalized pages
after compiler/backend drop, with independent eligibility and provider captures.
`execute_prepared` consumes this local decision without compiling. Only pre-entry
unsupported/policy decisions fall back; compiler errors and failures after native
entry remain errors. No codegen/MIR dependency is added to Runtime. See
[artifacts](artifacts.md#sdk-feature-boundary) for the SDK feature boundaries.

For [AOT](aot.md#build-and-load-interfaces), `AotBuild::compile` consumes one
source-backed `Compilation` with the paired verified MIR and bytecode. An artifact,
a caller-assembled pair, or a compilation without retained native input is not
an AOT build input.

Each call applies that call's ExecutionContext cancellation and execution
policy to an owned execution session, without replacing runtime defaults.
The entry and interpreter/JIT fallback share this session. Its
fixed time and random seed are passed to host callbacks; nested execution shares
the root's random stream. Host callbacks must supply any other external results.
The `CancellationToken` is cooperative and shared by context clones; once cancelled,
use a fresh token for a new root call. Execution cancellation reports
`KG_RUNTIME_CANCELLED`, separate from analysis cancellation and script traps.
Completed host effects survive cancellation.

With `ExecutionContext::tracing_enabled`, a successful `ExecutionReport` contains
the root code fingerprint, deterministic inputs and ordered host-call trace.
`ExecutionSession::trace` also permits inspection while a lower-level session is
active, including after a host error. Trace capture is bounded and marks omitted
data; it does not automatically replay host results.

Lower-level Runtime drivers start a session from explicit ExecutionOptions.
Hosts can select explicit ExecutionOptions with
`kagari_runtime::Runtime::begin_execution` and keep the returned ExecutionSession
alive while driving execution. Nested scopes inherit
the installation authority, cancellation, VM-byte account and Native-stack
guards. Exact admitted bodies are retained separately from current ordinary-call selection.
Dropping the final scope releases the session; dropping an outer handle early does
not reset a still-active nested scope. ExecutionSession::counters reports root-call
lifecycle occupancy peaks; Runtime counters track live occupancy and
runtime peaks. Synchronous script
reentry is available through HostCallContext and kagari_runtime::execution::reentry::reenter, using
an exact `ExecutableModule` and checked `FunctionRef` for the admitted entry. Its returned
RootedValue remains alive across collection; a protected view is not an escaping root.
See [host-interop.md](host-interop.md) for scope and error rules. The `host_reentry`
example demonstrates this boundary: `cargo run -p kagari --example host_reentry`.
It also installs an ExecutionObserver on an explicit root scope to observe both
the suspended outer frame and the nested frame in the session-owned stack.
The example keeps scratch values with HostCallContext::retain_temporaries and checks
that ExecutionSession::host_scope_count returns to zero before ending the root.
The `scoped_execution` embedding example demonstrates independent execution sessions and
cancellation: `cargo run -p kagari --example scoped_execution`.

Execution reports contain an owning RootedValue result. Moving `report.return_value`
into host state or cloning it preserves retention across subsequent execution and
collection. Inline scalars have `as_i32` and corresponding typed getters. Import
managed roots into a checked ConversionContext/HostScope for a protected ValueView,
or decode them through the installed type context; no raw heap accessor exists.
RootedValue clones share retention; last Drop requests release for collector service.
Shared callbacks require Send + Sync; a captured owning root retains its
script object until the registration releases it.
The rooted_values runtime example demonstrates retention and collection pause reporting.

`execute_typed` accepts an outer Rust argument tuple and returns owned Rust data or
an owning handle. It uses the installed entry's closed semantic signature; missing
generic execution evidence is rejected without source analysis. Argument and return
type mismatches fail before entry, while a data-dependent return conversion failure
preserves completed script effects. Conversion and execution share the active
session's cancellation and exact admitted entry. The explicit named-entry policy matches
`execute`.

### Scoped external host entry

`kagari_runtime::Runtime::with_host_scope` reserves the mutable runtime and supplies an invariant
`HostScope`. Use `scope.import` to admit a rooted value, such as a registered Host
root handle. The scope protects call-local values; it does not lend
arbitrary Rust storage as a script argument.

Inside that scope, Runtime::execute_scoped(scope, loaded, entry, values,
execution) delegates to the VM's existing checked scoped entry. ExecutionContext is
required: cancellation, deterministic inputs, host-call recording and the observer
apply to this root session. JitPolicy::Disabled explicitly selects the interpreter;
other policies reject before callback effects. The same API is available without
source or native features and reads only the installed source-free checked product.

A returned ValueView names protected execution storage until scope exit. Decode
owned DTO/scalar data or explicitly call scope.retain within the scope when a heap
result must outlive it. Backend invocation publishes through its linear ResultPlace
before retiring callee scratch; a successful publication proof is consumed by the
scope before argument cleanup. Temporary transport creates no owning Host root.
Results that fail Host retention checks cannot escape. Scope exit
releases temporary protection on success, failure and supported Rust unwind;
it does not revoke independently retained Host roots. See the
[manual Host adapter tests](../../crates/kagari-stdlib/src/tests/execution/native_boundary/native_boundary_conversion/host_adapter.rs)
for scoped calls with registered roots.

## Typed native registration

The adapters below also serve [authored source providers](#authored-source-providers).
For execution-only registration, `ModuleBuilder::define_function` authors a
`FunctionDecl` with explicit parameter names, types, result and Markdown docs. `bind` attaches a
raw/primitive binding, a flat call-context entry or an owned typed callback such as
`|cx: &mut NativeContext<'_>, (text,): (String,)| -> NativeResult<Vec<String>>`.
Instance callbacks may pass an owning receiver separately from the argument tuple.
Rust and Kagari traits remain independent; callback types do not register impls.
All adapters retain the authored signature and use checked installation and
per-application conversions. A concrete interface result is configured explicitly
with `FunctionBuilder::produces` so the compiler supplies the selected adapter.

Existing cold Future producers use the same `bind` with the `Async<A>` inference
marker and an explicit `Future<R>` declaration. Their callback accepts owned
arguments plus `Completion<R>`; argument conversion and submission still occur on
first await. The callback's tuple and completion types must be annotated. Borrowed
host loans cannot be retained in a producer.

The common KagariType/IntoKagari/FromKagari adapters support scalars, owned String,
transparent Box<T>, ordinary installed Option/Result and tuples of arity 0-12. The outer tuple is
the argument list: `()` means no arguments and `((a, b),)` means one tuple argument.
Owned conversion copies data, bounds recursion/work and rejects unrepresentable
cycles; identity-preserving adapters retain the original object instead. Input
and output capabilities are independent, and no borrowed input reference escapes.
NativeResult is the runtime-failure channel; a nested business Result remains data.
NativeCall reads protected ArgumentValues and stages one result in its pending
completion record. Scalar setters keep edge-free payloads inline; managed results
use the execution source. Raw scoped callbacks use set_result or encode_result;
encoding commits into a protected pending cell before temporary conversion storage retires. Native invocation
cannot retry a callback in the same admitted context after failure. The existing
post-call cancellation check precedes caller publication through ResultPlace, and
cleanup retires the completion and this call's source suffix on all exits. A nested
temporary view shares the same completion and cannot stage a second result.
Heap services
are scoped mutable Runtime operations; NativeCall exposes no collector accessor.
Conversion does not implicitly install nominal providers or ignore type origins.
Portable `Ty::Array` carries its element schema; `Type::array` authors that
signature and `NativeCall::allocate_array` allocates checked fixed storage. Native
values retain ordinary explicit declaration identities and type arguments. Runtime
has no automatic Rust Vec conversion, collection-specific retained handle or nominal
collection allocator. Libraries must author their own wrappers/explicit adapters;
an empty value never bypasses type, scope or owner checks. Rust Box is ownership
indirection only and adds no script layout or recursive graph node.

`ModuleBuilder::register_type::<T>()` stages a finite schema graph transactionally.
`kagari_derive::KagariValue` supplies ordinary named structs and unit/tuple enums,
using the existing scoped object/variant converters. It supports nongeneric owned
fields with registered conversions; tuples/packed structs, unions and record enum
variants require an explicitly authored adapter. Registering a data schema adds
no Rust methods or Kagari trait impls. Opaque fields retain object identity instead
of copying their Rust payload; see the [DTO/Opaque consumer](../../crates/kagari/examples/value_interop.rs).

The optional runtime/SDK `serde` feature exposes `native::serde::Serde<T>` and
`KagariSchema`. Use `kagari_derive::KagariSchema` for a static serialization schema,
then register `Serde<T>` explicitly. The wrapper is absent from script signatures;
outbound requires `Serialize`, inbound requires `DeserializeOwned`, independently.
The adapter invokes Serde directly against checked declarations, with normal
execution-local storage, complete immediate-child snapshots, cycle/depth/work/string
limits and cancellation. Streaming tuple/variant encoders and visitors own a local
suffix: errors, unread payloads and supported unwind retire that suffix; success
promotes only the finished aggregate. Finalization does not reserve the completed
children's conversion work again. It does not build JSON, byte buffers or a dynamic
value tree. String formatting through `collect_str` is charged before buffer growth
and publishes through the same scoped String provider.

Automatic Serde schemas support the same primitives, owned String, transparent Box, tuples,
Option/Result, named structs and unit/newtype/tuple enum variants. Symmetric short
`rename`/`rename_all`, unconditional `skip` and `default` are supported. Names must
remain script identifiers. Skipped fields have no script member; ordinary script
structs still contain every declared field, so `default` does not admit incomplete
GC objects. Flattening, conditional omission, asymmetric names, changed tagging,
custom serializer attributes, borrowed/remote schemas and generic Opaque-ID encoding
are rejected. Serde sequences/maps need a library-owned adapter; no automatic
Vec schema is installed. A manual schema must match its actual serializer and passes the same
value validation; no schema grants a Rust reference to GC storage or a field projector.
Run the [Serde consumer](../../crates/kagari/examples/serde_interop.rs) with
`cargo run -p kagari --example serde_interop --no-default-features --features stdlib,serde`.

An explicitly declared interface result can differ from the callback's concrete
Rust result. Compilation selects its existing result adapter before execution;
invocation validates the concrete value and applies that adapter without trait
lookup. NativeContext::collect polls cancellation around each iterator step and
checks Vec capacity growth. Individual blocking iterator steps are not preempted.
See the [typed_native example](../../crates/kagari/examples/typed_native.rs)
for registration and a host entry with owned arguments and results.

An Opaque instance method can bind a short checked `&T` or `&mut T` receiver loan
using `LoanContext`. GC struct values remain owned DTO data and cannot become Rust
references. See the [Opaque consumer](../../crates/kagari/examples/scoped_host.rs)
and the [payload loan contract](host-interop.md#registered-payload-loans).

## Retained objects and prepared calls

`Object`, `Opaque<T>`, `Interface` and `Function<A, R>` retain the values needed by the host. Clones
preserve identity and share retention; dropping the last handle permits collection.
`ScriptValue` forwards an exact declared generic value without erasing its type.
Ordinary field reads and callback results need no manual root operation.

Backend VM execution (`execute`, `execute_typed`, `start`, `execute_prepared`),
SDK `execute`/`execute_prepared` and `NativeCompiler::prepare` accept `ProgramEntry` from
`kagari_runtime::module::entry`. A string converts to `ProgramEntry::Export` and
selects only a checked public path. Use `ProgramEntry::Main` to explicitly invoke
the root's separately verified zero-argument script entry, including a private
`main`; the CLI does this for both interpreter and prepared native execution.
A string `"main"` has no special visibility privilege. Re-exported paths use the
target module for conversion, native compilation/cache keys and installed-code
matching. Missing entries fail before script execution, and implementation display
names do not participate in selection. Ordinary typed paths can accept arguments;
the explicit root entry remains zero-argument.

`kagari_runtime::Runtime::bind_function`, also exposed through the exact SDK Runtime facade,
resolves verified public paths relative to the supplied `Module`, including
re-exports into dependencies, and returns a typed `Function`. Async binding uses
the same [public-path contract](#installed-programs-and-public-paths), with no root
fallback. Private declarations and private `main` are absent from ordinary lookup.
Public generic declarations are discoverable for source updates without executable
applications; declaration discovery alone grants no typed call authority. Binding
requires an existing executable target and never specializes a template at runtime.
A concrete public script wrapper can supply an ordinary typed entry.
Explicit public declaration/application binding remains available for installed
native entries and other existing checked executable evidence. Both binding routes
validate the complete Rust signature. Named bindings retain a checked live route,
not an obsolete executable lease; invocation selects and admits the exact current target.

`Function<A, R>::prepare_call` produces a `PreparedHostCall<A, R>` with private
mapping evidence and one retained executable selection. Calls accept the bound
`A` and return the bound `R`; changing that Rust mapping requires a new checked
binding. Fixed mapping checks occur at binding, while each call still validates
Runtime ownership, execution policy and actual values and executes its converters.
Explicit prepared calls retain their selected body across publication; ordinary
calls on Function continue to select current implementations.

`Runtime::retain_module` requires mutable Runtime access and an explicit
`RetentionOrigin`: current publication, an admitted execution body, or an existing
`ProgramLease`. Foreign, expired and mismatched origins reject; a code descriptor
alone cannot resurrect retired state. Lease clones share their actual revision
root, can be released without borrowing Runtime and become inert after shutdown.

Prepare `Field<T>` and `Method<A, R>` once from the installed applied type, then
reuse them. Native and script inherent members share declaration/name binding;
method tuples exclude the receiver. Associated functions return `Function`.
Generic binding consumes installed executable evidence and retains each supplied
type's lexical scope; it does not infer new implementations at runtime. Interface
and selected calls retain their checked implementation identity and evidence,
including inherited, default and static members, while ordinary calls use its current
body. Handles reject foreign runtimes and incompatible applications or layouts.
Created closures/Futures and admitted frames/queues retain exact bodies; their ordinary
inner calls are current. Retaining a named function value does not pin old code.

`Runtime::with_context(owner, execution, |cx| ...)` opens SDK host access
with cancellation, execution phase and backend policy. Field reads/writes and
method/closure calls share that scope; native callbacks receive it automatically.
No metadata or payload borrow spans script reentry. See the executable
[host_objects example](../../crates/kagari/examples/host_objects.rs).

`Opaque<T>::edit` is available only for storage registered with fixed,
reference-free NativeData. `native_data!` verifies every declared field. Traced
payloads use ManagedStorage field tokens, complete builders and checked per-field
writes; `edit_data` lends only the fixed data portion. Registered traversal handles
new fields without changing the collector. Mutable references cannot escape a
payload callback, and conflicting reentry fails before execution.

Collection-specific retain/dedup/edit adapters have been withdrawn. Their future
library providers must reuse checked roots, loans, cancellation and explicit commit
semantics; opaque payload access does not grant an unrestricted resizable edit API.

Preauthored native catalogs can use `NativeBinding::declared` and
`SelectedCall::from_declaration`; ordinary registration uses `bind` and
FunctionBuilder::requires. Both consume the same validated declaration, scope and
selected-operation machinery. Independently retained host callbacks use `Function`.
NativeCall and borrowed native views use call-owned source protection. Advanced
providers allocate StoredCallable through CallableHandle::store with NativeInit
and store the returned scoped Gc in a traced edge. NativeCall::callable_payload
publishes the selected stored child before releasing its payload loan and invoking
it. A StoredCallable is not a clonable detached handle or an independent Host root.
Runtime::alloc_struct and Runtime::alloc_enum take genuine RootedValue fields and
return independent Host ownership. They validate source ownership, storability,
layout provenance and semantic field types before constructing the result. Plain
nominal data retains immutable layouts rather than mutable executable revisions;
retaining an old layout does not require keeping its old body alive. Interpreter
aggregate instructions publish directly into frame slots and create no Host root.

NativeCall::range_bound projects an admitted range using the supplied lexical
range/result TypeArguments. It validates range shape, integer domain and declared
Bound member, then publishes the completed value into the invoking Native source.
Standard range bindings reuse their prepared signature through this operation.

Generic script fields in a reviewed concrete GcObject use NativeInit::value and
StoredValue::initialize; the provider must scan them and never detach or clone
stored edges. NativeCall::value_payload reads a selected field under its GC brand
and publishes a managed result into the invoking call's source before the loan
ends. Scalar results stay inline. These low-level APIs retain GcObject's unsafe
initialization, tracing, mutation and destruction obligations.

## Host Registry API

The host registry supports explicit registration of:

- host types
- host functions
- host constructors or factories, when allowed
- host-backed roots
- exact Host field bindings checked against their owner schema
- trait/interface implementations for host values
- declared reflection metadata exposed to tooling

Registration must produce stable metadata identities used by type checking, bytecode validation, direct Host field access, hot reload, and optional JIT compilation.

## Type and Function Registration

Host function registration records:

- script-visible name
- parameter types
- return type
- passing style for each parameter
- whether the call may allocate, trap, call host services, mutate host state, or suspend

Host type registration records:

- stable type identity
- script-visible name
- ownership model
- exposed fields and methods
- field readability, mutability and visibility
- reflection exposure policy
- reload and layout fingerprint

Open Rust generics are not registered directly.
The host registers concrete instantiations or a separate factory model defined by host interop policy.

## Execution Context

Every host-initiated execution uses an execution context.

The context carries:

- root cancellation
- deterministic inputs and optional host-call recording
- JIT enablement policy
- tracing or audit hooks
- panic and engine-bug reporting policy

The execution context is not script-visible as an ordinary value.
It is an embedding boundary object used by runtime checks and host calls.

## Error and Diagnostic Model

The embedding API returns structured results.

Compile-time failures return diagnostics with:

- severity
- diagnostic code
- source span
- message
- optional notes and labels

Runtime failures return classified errors:

- script trap
- type or bytecode verification failure
- execution-phase violation
- resource limit exceeded
- host call failure (including access through a retired or foreign Host root)
- typed public lookup path validation failure
- stale module handle
- reload validation failure
- engine invariant violation

Current public error values expose stable code strings through `EmbeddingError::code()`.
Frontend diagnostics, bytecode verification failures, artifact validation failures, runtime errors, and reload validation failures all map to `KG_*`-style codes.

Engine invariant violations may panic in debug builds, but production APIs still expose a controlled error boundary where practical.

## Hot Reload API

Reload is explicit.

The host supplies an immutable `Program` candidate prepared against the exact base
of an existing `InstalledProgram`. `replace_program` returns `Result<(), ReloadValidationError>`;
the same live handles observe the new publication. The SDK retains the candidate's
exact verified identity during staging and publication.
The runtime validates:

- public ABI fingerprints
- type identities and layouts
- interface tables
- host registrations
- exact Host field bindings checked against their owner schema
- bytecode verifier metadata

Publication requires a serialized host-top-level boundary with no active synchronous
script, driver, callback or reentry scope; parked executions may remain. The
[activation contract](module-activation.md) also requires frozen declarations,
retained executable demands and unchanged direct static initializers with preserved
checked bindings. Hash/Eq bodies and ordinary initializer helpers may change.
If validation succeeds, code, dispatch and source association advance atomically.
If it fails, the existing publication and static state remain unchanged. See
[compatible declaration changes](module-activation.md#compatible-declaration-changes)
for allowed additions and frozen contracts. This API has no state snapshot, migration
or Actor state-replacement mode; general Serde conversion remains independent.

## Source updates

With the SDK `source` feature, `kagari::update::Update` builds a detached batch;
`Compilation::prepare_update(Update) -> CompileResult<Compilation>` checks and prepares it
without borrowing Runtime. `Runtime::replace_program` publishes separately.
The builder does not compile or publish. Its operations are:

- `replace_function(target, definition)`: one complete authored definition, not a
  body fragment. `target` is a checked public path or an product-owned `SourceEditTarget` from the exact base Program.
  The replacement stays in its original owner/import context and cannot rename the
  target or change a frozen callable contract. A locator can address private
  functions, methods and named locals without granting permission to call them.
- `replace_file(name, text)`: replace a captured physical document, preserving its
  module mapping. Names normalize against the captured source root without IO.
- `add_file(module, name, text)`: add a document with an explicit `ModuleIdentity`
  in an already captured package, allowing a new module in the candidate closure.
- `with_cancellation(token)`: choose a submission cancellation token.

For an existing `installed` handle and its explicit `compilation` preparation
owner, with a replaceable public `answer` declaration:

```text
use kagari::update::Update;

let mut update = Update::new();
update.replace_function("answer", "pub fn answer() -> i32 { 42 }");
let candidate = compilation.prepare_update(update)?;
runtime.replace_program(&installed, candidate.program(), Default::default())?;
compilation = candidate; // retain the new revision's explicit preparation inputs
```

This illustrates submission; admission still checks frozen declarations, local
static initializers, executable validity and retained demands. The standard
foundation does not impose a global `Unknown` body freeze. Hash/Eq bodies and
ordinary helpers called by static initializers are eligible for normal body updates;
their callers' user-level semantic obligations remain the application's responsibility.
Retained compiler-generated tuple protocol applications are matched by
[structural key](../architecture.md#executable-identity), not by compilation
order. Source preparation can materialize a required bridge through the checked
planner; a retained key is not evidence that the candidate supplies it.

One batch is atomic and limited to 1,024 edits and 64 MiB of replacement UTF-8.
Empty batches, duplicate targets (including aliases), overlapping edits, invalid
mappings and incomplete definitions reject. Submission rechecks one complete detached
candidate with retained demands; it performs no filesystem discovery, dependency
acquisition, deletion, initializer execution or host callback. Unchanged captured
inputs retain their identities, and engine/editor source sessions are not mutated.
The complete resulting physical documents and aggregate retained text are also
preflighted against the 64 MiB source limit before allocation/replay, counting
unchanged inputs, replacements and additions. Checked UTF-8 ranges/overlap and
arithmetic are independent of edit order; copying observes cancellation. A fresh
submission token is used unless explicitly supplied, not a stale preparation token.

A small edit can still require complete candidate preparation; the API makes no
constant-time patch or minimal-rebuild promise. Source batches compile in process
for interpreter/optional JIT execution, not AOT patch delivery. Native preparation
remains explicit, with exact-product validation and pre-entry fallback under the
[JIT contract](jit.md); no hidden backend callback is retained in Runtime.

Source preparation retains immutable inputs in SDK Compilation: physical
bytes/origins, package/module mappings, declaration environment, selected root,
acquisition provenance, compiler identity and preparation settings. They carry no
installed Rust captures or mutable source database. `source_declarations` returns
checked edit targets with exact executable revision identity; targets from another
revision reject. Identity tokens retain no code or compilation inputs. Runtime
source observations remain diagnostic, not portable edit authority. Whole-document
replacements and additions use retained compilation inputs without needing a
packaged copy of the source text. Function-splice edits and `source_declarations`
require exact authored locations:
missing manifests report `SourcePackage(MissingManifest)`, while an existing manifest whose text
was stripped reports `SourceNotRetained`. These are typed `EmbeddingError` variants, distinct from
`MissingCompilationContext` when no immutable compilation inputs exist.

A candidate Program carries bounded cumulative demands and a weak exact-base
association, not a strong predecessor chain. `Runtime::program(&InstalledProgram)`
obtains the current canonical executable, without SDK state or source/MIR inputs.
Source updates and native compilation use explicit Compilation, never a recovered
publication capsule. An artifact Compilation has no source-compilation inputs and
reports `MissingCompilationContext` for updates, even with diagnostic source text.
An explicitly retained preparation for an old revision cannot authorize publication
against a different current Program. Failed compilation/publication preserves the
current program and the caller's retained preparation.

## Exact source inspection

Runtime inspection works without source analysis. The SDK forwards to the core
`kagari_runtime::source` owner:

| API | Selection and retention |
| --- | --- |
| `source_snapshot(&InstalledProgram)` | Captures one current `ProgramSourceSnapshot`, including its publication and optional verified source package |
| `snapshot.declarations()` / `snapshot.function(&declaration)` | Opaque authored locators and definitions from that snapshot; stable locators can resolve in a later publication of the same installation |
| `function_source(&FunctionSourceTarget)` | Selects a live route now, or reads a copied exact observation without selecting newer code |
| `value_source_target(&RootedValue)` | Captures the observed callable/Future body without polling or claiming it |
| `frame_source_target(&ExecutionFrame)` | Captures the exact body from the active session's safe frame view; copied public fields are not frame authority |

Callable/member `source_target` APIs derive checked current routes from ordinary
named handles, including bound interface implementations; an exact closure handle
instead supplies its retained observation. These APIs do not repeat public-name
or trait implementation lookup. An unbound interface member has a declaration but no
observed implementation body and reports `NoObservedBody`. A value observation is an
exact snapshot of what was observed, not a new live binding.

`SourceQuery::Available` provides the complete authored definition, display URI,
UTF-8 byte range, fingerprint, exact `publication`, `last_source_change`, and known
executable/application provenance. Publication identity and last text change are
separate: unchanged text can be present in a newer executable publication. Generated
closure/resume/adaptor bodies associate with their authored owner, not fabricated
standalone source. Native/intrinsic origins never masquerade as script text;
`SourceQuery::Unavailable` preserves known identity/provenance and a reason such as
`NativeOrigin`, `MissingPackage` or `NoObservedBody`.

Snapshots and exact observation tokens retain immutable diagnostic metadata only:
no executable lease, GC root, private-call authority or filesystem text fallback.
Hosts can retain old source after the old computation/code is gone. Runtime queries
still validate runtime identity/liveness. Equal display URIs in distinct logical
modules do not collapse module/declaration identities. Source retention is independent
of optional local/debug metadata and retained MIR; see
[artifact source packages](artifacts.md#retained-source-packages). Current-source
inspection captures selection at query time, not proof that a later call ran that
body. Multi-frame tasks use their available safe frame observations rather than a
fabricated single function; a consumed/composed Future may have no observed body.
Runtime keeps no automatic unbounded source history. Hosts retaining historical
snapshots own their count/byte budget, independently of executable lifetime.

## Artifact API

The embedding API supports source execution and precompiled bytecode artifacts.

Artifact loading must:

- validate artifact header and format version
- validate target ABI and runtime-helper ABI versions
- validate module id and dependency fingerprints
- reject artifacts produced for incompatible language or runtime versions
- preserve debug metadata when available

The artifact format is specified in [artifacts.md](artifacts.md).
`BytecodeArtifact` aliases the unverified `KbcArtifact` record. Use
`artifact.to_bytes()` to encode and `BytecodeArtifact::from_bytes(bytes)` to decode.
The codec owns the file-local identity dictionary; callers do not supply or retain
an in-memory identity table. Preparation still validates compatibility and
executable semantics, and loading checks the recipient's installed bindings.

## JIT Control

The host controls JIT policy through runtime or execution options.

Allowed policies include:

- disabled
- enabled for eligible functions
- compile on load
- compile on first call
- compile after threshold

JIT policy must not change script-visible behavior.
When JIT is disabled or valid input is unsupported, the interpreter remains the
execution path. The SDK requires explicit detached `NativeCompiler::prepare`, local
`NativeCode::install` and `execute_prepared`; compile-on-load, first-call and
threshold scheduling are future choices. Ordinary `execute` requires
`JitPolicy::Disabled`.

Native products must match exact body/version/configuration/ABI, not merely a stable
callable identity. Wrong-version installation rejects without changing publication
or previous native eligibility. Preparation failure cannot mutate code, statics or
source; it does not undo an already successful source publication. Old finalized
pages are reclaimed when their actual owners disappear, independently of current
entry eligibility. No native continuation, optimizing inlining or deoptimization
support is implied by these APIs.

## Debugger API

The embedding API exposes debugger control through host-created debug sessions.

Debugger operations include:

- attach session
- detach session
- set and clear breakpoints
- pause and continue
- step into, step over, and step out
- inspect call stack
- inspect frame variables
- inspect values according to host policy
- evaluate read-only watch expressions
- receive debugger events

The debugger API is not script-visible.
The host may attach a debugger; inspection validates handles and declared member access.

Debug sessions use the model defined in [debugger.md](debugger.md).
The VM [debugger adapter boundary](debugger.md#adapter-boundary) exposes request, response, event, and event-sink types for IDE or DAP integrations.

## Threading and Isolates

A single Kagari runtime isolate is single-threaded from the script perspective.
Hosts may run multiple isolates on different Rust threads. Canonical `Runtime`
is Send and not Sync. A host can move a quiescent runtime, or own
it across message-receive awaits in a Send task; synchronous calls and scoped
borrows finish before transfer. Native payloads/observers require Send, while
shared registrations require Send + Sync. Thread-affine services stay outside the
runtime and use host message/ID boundaries.

Immutable Program and finalized NativeCode are `Send + Sync` and can be prepared
on a worker, then distributed to independent Runtime owners. Source engine/query
state and the mutable NativeCompiler remain preparation services with exclusive
access. Runtime owns current publication and local eligibility; installation handles
carry identity, while live queries require the supplying Runtime. This does not
permit concurrent execution against one mutable heap.

Host APIs must not expose one mutable script heap concurrently to multiple script threads.
Cross-isolate value sharing requires explicit serialization, host handles, or embedding-defined transfer rules.

## Acceptance Criteria

The embedding API is complete when:

- host applications can compile, load, execute, and reload modules through stable entry points
- source checking uses authored declarations; executable admission and linking check provider contracts
- execution contexts preserve cancellation, VM-byte limits and Native-stack guards
- errors and diagnostics are structured
- bytecode artifacts and source modules can be loaded through the same module identity model
- JIT can be enabled or disabled without changing semantics

Assignment recovery analyzes index expressions even when an earlier receiver or
projection cannot be resolved. For example, `missing[make().value] = 1` retains the
index member's type and declaration target. Independent errors in that index still
produce diagnostics (once); the unresolved assignment continues to reject codegen.
Nested indexes use the same rule, and correct neighboring functions remain queryable.
The source_queries example demonstrates navigation through such a broken target.

`type_at` also queries HIR assignment positions and chooses the narrowest available
range alongside expression and annotation facts. A rejected write to a parameter,
`val` binding/field or an element of a read-only tuple retains its known type.
That type still supplies contextual arguments for the RHS (for example an omitted
generic constructor argument). Write rejection remains a diagnostic and prevents
code generation; recovery never grants mutation permission.

`member_receiver_type` queries both field-read expressions and field-write places,
selecting the narrowest matching HIR range. Nested writes, unknown field names and
incomplete trailing-dot targets retain a known receiver where analysis recovered
one. Full-file and per-function query views share this implementation. Repeating
an editor query against the same result reads the same facts; querying a fresh
result after an edit uses the new positions without changing the earlier result.

## Typed async calls, scheduling and native waits

`kagari::runtime::Runtime` is an exact facade export of `kagari_runtime::Runtime`,
not a wrapper. Construct it directly with `Runtime::new(RuntimeConfig)` or compose
registered providers using `KagariEngine::runtime(context: ExecutionContext)`. `default_context()` exposes its
chosen default; per-operation overrides do not replace it. Bind once with
`bind_function::<A, R>(&module, name)` or `bind_async_function::<A, R>(&module, name)`.
The latter returns `kagari_runtime::native::function_handle::asynchronous::AsyncFunction<A, R>`:
a checked callable and the retained lexical output scope of exactly one `Future<R>`
layer. Named bindings select current implementations at invocation admission;
created Futures and admitted queues retain the selected factory/body and output scope.
Callable binding takes `&self` and requires
`A: KagariArguments + 'static, R: KagariType + 'static`; binding checks type mappings,
whereas invocation requires value conversions. All binding operations return `Result<_, RuntimeError>`.

- `call(&self, &Function<A, R>, A) -> Result<R, RuntimeError>` uses the default context.
- `call_async(&mut self, &AsyncFunction<A, R>, A) -> Result<Call<'_, R>, RuntimeError>`
  admits a cold invocation and returns an exclusive borrowing, driving Future.
- `submit_async(&mut self, &AsyncFunction<A, R>, A) -> Result<PendingCall<R>, RuntimeError>`
  admits the same invocation but returns a nonborrowing, result-only Future.
- Each call has a `_with_context` variant with a final `&ExecutionContext` parameter.

Synchronous invocation requires `A: IntoKagariArguments, R: FromKagari`.

`Call` and `PendingCall` live in `kagari_runtime::execution::call` and yield `Result<R, RuntimeError>`.
Async outputs require `FromKagari + Send + 'static`, not Sync. Arguments require
`IntoKagariArguments`, without a new Send bound: conversion/rooting happens at
admission, under the invocation's original context, without executing its factory.
Completion conversion uses the retained output type scope in that same session;
publication follows local cleanup. A completed result survives runtime teardown,
but retained objects still require their live owning runtime for access.

Awaiting `Call` drives the common bounded scheduler without a second pump. The Call
holds an exclusive runtime borrow: `.await` consumes it, but a manually polled Call
still holds that borrow after Ready until released. Dropping an unfinished
Call synchronously retires that invocation and structured descendants, without a
subsequent poll or a remote IO acknowledgement. Dropping/cancelling `PendingCall`
requests cancellation; `PendingCall::cancel(&self)` and `is_finished(&self)` expose
control/observation without driving. The application must keep driving Runtime for
cleanup, or close/drop it. Runtime teardown resolves unfinished tickets. Cancellation
does not propagate back into a shared host context token. Cleanup faults quarantine the runtime.

`Runtime::poll(&mut self, &mut Context<'_>) -> Poll<Result<(), RuntimeError>>` drives one shared
bounded turn across invocations, structured branches and managed scope Tasks.
An open idle runtime returns Pending; `close() -> Result<(), RuntimeError>` is idempotent and
synchronously stops admission and cleans up without executing script bodies. A clean
closed runtime polls Ready(Ok(())). A fatal error drains remaining work before
terminal failure. Register a reliable coalescing host Waker and
poll on notification, not a per-Task loop. A temporary Call route preserves and then
restores the external driver's route on completion/drop, notifying remaining work.
Host adapters must explicitly handle disconnection; Waker cannot report dropped
messages. Wakes never execute script, including completion from another thread.

`Runtime::task_scope(&mut self)` opens an actor-owned `TaskScope`. Pass
`scope.handle(&mut runtime)?` through a typed call as a `TaskScopeRoot`.
`TaskScope::spawn` on the host and `scope.spawn(Future)` in script admit an
already evaluated Future without executing its body. Shared scheduling
retires terminal admission slots, and retained script Task handles cache the
result for multiple awaits. `TaskScope::close(&mut runtime)` retires active
tasks. Dropping the scope requests cancellation, which the actor acknowledges
while driving or shutting down. Keeping a capability or dropping a script
Task leaves the scope owner's lifetime independent.

`Runtime::take_task_event(&mut self) -> Option<TaskEvent>` drains bounded
managed script Task diagnostics from `kagari_runtime::compact`.
`TaskEvent::Failed` carries detached task and scope identities, callable and
spawn origin when available, and the original failure. A trailing
`TaskEvent::Suppressed { count }` reports overflow after buffered failures.
An already awaited failure is reported once. A Task that returns a business
`Err` completes successfully and produces no failure event. Event retention
does not consume admission capacity.

For retained objects and interfaces, binding uses `&self`; access/invocation uses
`&mut self`:

| Binding | Access or invocation |
| --- | --- |
| `bind_type(&module, name, &[])` | Resolve a public nongeneric `ObjectType`; retained Objects also supply applied generic descriptors |
| `bind_field::<T>(&ObjectType, name)` | `get(&object, &field)` / `set(&object, &field, value)` |
| `bind_method::<A, R>(&impl InherentType, name)` | `call_method(&object, &method, arguments)` |
| `bind_associated_function::<A, R>(&impl InherentType, name)` | `call(&function, arguments)` |
| `bind_async_method::<A, R>(&impl InherentType, name)` | `call_async_method` / `submit_async_method` with object, method and arguments |
| `bind_async_associated_function::<A, R>(&impl InherentType, name)` | `call_async` / `submit_async` with function and arguments |
| `interface.member(&runtime, name)` then `bind_interface_method::<A, R>(&member)` | `call_interface_method(&interface, &method, arguments)` |
| `interface.member(&runtime, name)` then `bind_async_interface_method::<A, R>(&member)` | `call_async_interface_method` / `submit_async_interface_method` with interface, method and arguments |

Callable/member binding uses the same A/R bounds as function binding; field binding
requires `T: KagariType + 'static`. Field get requires `FromKagari`, set requires
`IntoKagari`. Method invocation uses the same synchronous/async conversion bounds
as free calls. Interface binding requires an existing script-provided `Interface`,
not an arbitrary Object. Every access/invocation operation above has a
`_with_context` variant with final `&ExecutionContext`, preserving cancellation,
deterministic inputs, recording, observers and backend-policy checks. There is no
arbitrary Object-to-trait cast or implicit specialization. Concrete
member instantiations must already have checked executable evidence in the program.
The [host_objects example](../../crates/kagari/examples/host_objects.rs) executes
binding, object round trips, direct await, submission and exact admitted computation
retention across reload.

Typed interpreter calls/accessors, async admission and scope creation require
`JitPolicy::Disabled`; native execution retains its explicit preparation and
`execute_prepared` path. Native preparation rejects resume bodies before compilation. Synchronous execution/reentry never drives a suspendable
body, even when its operation could complete immediately. Native producers registered
using `Async<A>` remain cold until await, receive owned inputs/completion endpoints,
and convert completion data on the driver. Native calls remain cooperative and may
overrun a slice.

Backend and custom drivers use the same Runtime directly.
`ExecutionContext::interpreter_options()` validates interpreter policy and preserves
inputs. `Runtime::{start, start_future, drive, drive_task}`, owned execution reports
and retirement primitives live under `kagari_runtime::execution`. Explicit
`execute_module`/`execute_prepared_module` entrypoints accept checked modules for
candidate initialization and backend work; they retain declared access and owner
validation. `create_dispatched_task_scope` accepts a custom driver, whereas
`create_task_scope` uses Runtime's managed scheduler. A low-level OwnedExecution
drop requests retirement rather than promising Call's synchronous cleanup contract.

The [async_tasks example](../../crates/kagari/examples/async_tasks/main.rs) uses typed
scope admission and a coalesced host event loop with two native providers. Its decoded
artifact also executes without SDK source/native features.
