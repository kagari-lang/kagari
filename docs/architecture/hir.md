# Reading HIR Data and Semantic Analysis

`kagari-hir` owns structural HIR, AST lowering, exact source declaration addresses
and module import scopes. `kagari-sema` uses those inputs for recoverable lexical
resolution, signatures, type checking, snapshots and checked source views.
`kagari-analyzer` owns protocol-neutral editor queries; `kagari-lint` owns optional
lint projections. The
[architecture overview](../architecture.md#compilation-pipeline) describes the
compiler handoff. Detailed contracts and source-to-field diagrams live beside
the code; [engineering rules](../../AGENTS.md#documentation-maintenance) define
the documentation conventions.

## Choose an entry point

| Reader's question | Start here |
| --- | --- |
| Where do analysis inputs and intermediate tables come from? | [Detailed analysis walkthrough](hir-flow.md): acquisition, scope construction, import solving, checking and handoff. |
| What do HIR and Sema do from input to compiler handoff? | [Analysis flow](#analysis-flow-from-source-to-checked-facts), then follow one call across the stages. |
| What survives a different source allocation? | [Module and definition identity](#module-and-definition-identity), distinct from ownership of source positions. |
| Where do node IDs find their data? | [Storage and IDs](#storage-and-ids), then the matching `Module` or `HirNodes` collection. |
| Where is the field record for `point.y`? | [AggregateCatalog](../../crates/kagari-sema/src/aggregates.rs) traces lookup from a receiver type and field name, then from a resolved field ID. |
| How does a source expression acquire a type and a selected call? | [One function through the tables](#one-function-through-the-tables), then `ModuleFacts` and its per-body results. |
| What does a new analysis request compute, and what can a retained result answer? | [Analysis requests and retained results](#query-work-reuse-and-publication), then [editor query views and indexes](#editor-query-views-and-indexes). |
| What does the compiler receive? | [Checked handoff](#checked-handoff-and-registered-inputs), then the runnable `CheckedSourceModule` rustdoc example. |
| Why do definition references need visitors? | [Storage and IDs](#storage-and-ids): validation of scoped references and explicit import of reusable facts are different capabilities. |

Build the navigable API guide with
`cargo doc -p kagari-hir -p kagari-sema -p kagari-analyzer --no-deps --document-private-items`;
start at `target/doc/kagari_hir/index.html` for lowering or
`target/doc/kagari_sema/index.html` for semantic analysis.
The source links below point to each contract's owner. The [benchmark guide](../frontend-benchmarks.md#checking-route-controls)
keeps workloads, measurement boundaries and limitations separate from API guarantees.

## Analysis flow: from source to checked facts

This is the short map. The [detailed flow diagrams](hir-flow.md) follow each handoff,
including how the SDK and editor assemble a complete `SourceSnapshot` with one
effective `PackageEnvironment` before handing it to Sema, which calls HIR lowering
and import solving.

**Lowering records what was written. Resolution finds what a name refers to. Type
checking decides whether the selected declaration can be used that way.** These
are different jobs. For example, lowering `height(p)` records a call with a name
and one argument; it does not yet know which `height` the name means or whether
`p` has the required type.

### From input to declaration identities

```mermaid
flowchart TD
    Source["Complete SourceSnapshot: all authored .kgr and one PackageEnvironment"] --> Parse["Parse physical documents; discover inline modules"]
    Parse --> Lower["Lower each logical AST view; retain source ranges"]
    Lower --> Seed["Index source units and seed namespaces with the supplied scopes"]
    Seed --> Solve["Resolve imports, re-exports and selected preludes; finish dependency edges"]
    Solve --> Graph["ModuleGraph with NamespaceCatalog and per-source import facts"]
    Graph --> Declare["Collect named declaration IDs, sites and language items"]
    Declare --> Decls["ProjectView: exact modules, graph and declaration facts"]
```

1. **Prepare the input modules.** [Source preparation](../../crates/kagari-sema/src/db/source_preparation.rs)
   obtains a parse and [lowering](../../crates/kagari-hir/src/lower.rs) for each
   logical module. One physical file can contain several inline modules: they share
   a parse but have separate module identities and node tables. The editor and
   authored SDK providers both use this source path.
2. **Build the shared namespace graph before checking types.** [Import graph construction](../../crates/kagari-hir/src/imports/builder.rs)
   indexes the prepared modules using the snapshot's one effective `PackageEnvironment`.
   The shared assembler has already supplied library aliases and any selected prelude
   before analysis starts; the graph reads them from the importing package's scope.
   The solver follows written `use` directives and observes the selected prelude in the
   same worklist as interdependent re-exports and globs. Its `ModuleImportFacts.scope`
   is the solved `NameTable` shared with the catalog, not another scope supplied by the
   caller. The solver records dependency edges but does not yet know the return type
   of a function.
3. **Attach identities and navigation sites.** [Declaration preparation](../../crates/kagari-sema/src/db/declarations.rs)
   builds the records that `ProjectView::module` exposes as a `ModuleView`: exact
   syntax and lowering, module-level names and `Declarations`. A definition ID
   identifies the declaration; its source site identifies where to navigate. This
   indexes the lowered declarations without copying each struct or function. Lowering
   has already built body nodes, but this query does not resolve the local names
   inside them or infer their types.

### From declarations to bodies and consumers

```mermaid
flowchart TD
    Decls["ProjectView after declaration preparation"] --> Types["TypeCatalog: project imported type targets into each module"]
    Types --> Signatures["Check declared types, signatures, generic bounds and impl headers"]
    Signatures --> Aggregates["Build AggregateCatalog; check reachable trait and impl contracts"]
    Aggregates --> Ready["Lazy signatures: per-module facts plus shared aggregate contracts"]
    Ready --> Env["Prepare visible contracts and normalized BodySignatures"]
    Env --> Constants["Check required constant owners once; project checked values"]
    Constants --> Local["Resolve names in selected bodies; attach parameter and local bindings"]
    Local --> Check["Check expressions, statements and patterns; record selected operations"]
    Check --> Selected["ModuleView::body: BodyView for the requested owner"]
    Check --> Full["analyze or analyze_modules: whole-module facts"]
    Selected --> Editor["Analyzer: navigation, types and diagnostics"]
    Full --> Editor
    Check --> Program["check_program: check and require a valid reachable closure"]
    Program --> Views["CheckedSourceModule: validate source ownership and body evidence"]
    Views --> Admit["CheckedCompilation: match executable evidence and reload provenance"]
    Admit --> Compiler["kagari-compiler: elaborate and lower to MIR"]
```

4. **Check contracts before checking callers.** [Signature preparation](../../crates/kagari-sema/src/db/signatures.rs)
   projects imported type targets and checks declarations against them. For example,
   a written `Point` type reference becomes the semantic type of the one resolved
   struct. The [AggregateCatalog](../../crates/kagari-sema/src/aggregates.rs) collects
   checked fields, variants, traits and implementations across modules and projects
   reachable contracts for each consumer. It is not the `NamespaceCatalog`: the
   namespace graph resolves paths; the aggregate catalog describes the selected
   types and their members. An invalid written signature produces a recoverable
   signature diagnostic. Neither stage checks ordinary function bodies.
5. **Prepare prerequisites, then analyze body uses.** `body_environments` projects
   visible callables, statics and aggregates. It checks constants once per required
   owner before projecting imported values. The resolver binds `p` to its local
   declaration. `typeck` uses receiver and argument types to select fields, calls
   and other operations. [ModuleFacts](../../crates/kagari-sema/src/semantic/body.rs)
   exposes [per-body results](../../crates/kagari-sema/src/typeck/table.rs) through
   qualified handles. `analyze_modules` batches whole-module checks for the given
   logical file IDs. [The selected-body query](../../crates/kagari-sema/src/db/body.rs)
   can check one function and its constant and runtime-static prerequisites without
   checking unrelated function bodies.
6. **Use the facts at the correct boundary.** The editor can read recoverable facts
   even when source diagnostics exist. [Program checking](../../crates/kagari-sema/src/program.rs)
   instead rejects errors in the dependency closure reachable from a chosen root.
   [Checked source views](../../crates/kagari-sema/src/compile_input/program.rs)
   check matching body roots, signatures, ownership and scoped references. Compiler
   admission matches independent executable provider and reload provenance evidence.
   Elaboration consumes the selected operations without inferring source types
   again; actual bindings are an execution/linking concern.

`SemanticDb::snapshot` stops after step 3. Queries on that `ProjectView` deepen it on
demand: `ModuleView::signatures` stops after step 4; `body`, `analyze` and project
diagnostics continue through step 5 as needed. They are synchronous, fallible calls,
not background jobs. See [reuse and publication](#query-work-reuse-and-publication)
for what is shared or retained. [Declaration export](hir-flow.md#11-how-native-declaration-export-fits)
publishes authored `.kgr` for the editor independently of analysis.

### Follow one field read and call across modules

In this two-file example, the project supplies `geometry.kgr` as the caller's child module:

```kagari
// geometry.kgr
pub struct Point { pub val y: i32 }
pub fn height(p: Point) -> i32 { p.y }
```

```kagari
// lib.kgr
mod geometry;

use self::geometry::{Point, height};
fn score(p: Point) -> i32 { height(p) }
```

| Question | Where it is answered |
| --- | --- |
| Where is the modifier in `pub value struct Point`? | The syntax node holds the contextual token in `value_keyword`. HIR records `Struct.is_value` in the header and exposes the original site via `Module::value_modifier_span`. |
| What was written in `p.y`? | Lowering stores a field-access node with a receiver expression and the written name `y`. It does not scan all structs for a field named `y`. |
| Which `height` is visible in `score`? | The import graph resolves the `use` leaf to `geometry::height`. The declaration stage retains its identity and source site. Renaming the local import would not change the target's identity. |
| What does that function accept and return? | Signature checking gives `height` the contract `Point -> i32` without using `height`'s body to discover the answer. |
| What do the two `p` uses mean? | Each resolves to its own function's parameter, even though the spellings are identical. Body checking uses that parameter's type. |
| Which field and call actually get used? | With receiver type `Point`, body checking selects `Point.y` and records its field `DefinitionId` and the expression type `i32`. In `score` it records the call target for `height(p)` and checks the argument against the signature. |
| Why not query the graph again in the compiler? | A call or field expression is now paired with the checked target in the same lowering. The compiler needs that target and its evidence, not another interpretation of the original spelling. |

The stage boundaries are clear in the data, but the reading path in Rust is not
all in one place: Sema scheduling lives under `db`; HIR `imports` solves
namespaces, while Sema `resolver` and `typeck` check uses inside those namespaces.
Read the query entry points first, then follow the named handoffs above.
The [analysis-flow review](../architecture-audit/hir.md#analysis-flow-and-naming-review)
tracks the naming and ownership questions separately from the current pipeline.

## Module responsibilities

| Owner | Input and output |
| --- | --- |
| HIR `hir`, `lower` | Span-free headers and compact executable bodies paired with source maps; no type inference. |
| HIR `imports` | Module graph, solved namespace tables, exact source declaration addresses and canonical names. |
| Sema `declarations`, `resolver`, `typed_imports` | Semantic declaration views, lexical bindings and typed projections of import targets. |
| Sema `aggregates`, `semantic`, `typeck` | Signature and aggregate contracts; temporary inference/checking produces per-body types, selected operations and positive completion evidence. |
| `kagari-types` | Shared `Ty`/`TyKind`, substitutions and semantic declaration headers. |
| Sema `language`, `builtin` | Recognize and check language protocol declarations, and supply intrinsic capabilities such as scalar arithmetic. |
| Sema `db`, `program` | Exact project views, staged analysis, bounded reuse, diagnostics, cancellation and checked dependency closures. |
| Analyzer library | Demand-built position/navigation indexes, calls, documentation and completion over matching semantic results. |
| Lint | Usage summaries and attribute-policy scopes over semantic identities and positive eligibility. |
| Sema `compile_input` | Verifies and borrows matching declaration environments and checked source body facts for the compiler. |
| Compiler `source::admission` | Matches executable provider records to checked declarations and validates provenance. |
| Compiler `source::provenance` | Exact authored-source locations for packaging and initializer comparison evidence for reload. |
| Compiler `source::elaborate` | Expands an admitted source body into temporary semantic operations. |
| Compiler `source::lower::instances` | Applies generic arguments and selects implementation/ABI recipes. |
| Compiler `source::lower` emission | Evaluates operands and commits effects in order, building MIR from those operations and recipes. |

Sema publishes semantic results without preparing editor scope histories, reference-token
sites or path-hit collections. Compiler, SDK, HIR and Sema production targets do not depend on
analyzer. The analyzer library owns cursor selection, calls, documentation and completion
presentation; its binary owns protocol/document lifecycle. Lint owns private usage and
attribute-policy projections, with no analyzer dependency. See
[query views](#editor-query-views-and-indexes) for the concrete structures.

Private tests live under their owning module's `tests/` or `tests.rs`, using
ordinary Rust modules. Public semantic cases remain in the crate's `tests/`
tree. Production directories no longer mix in flat sibling `*_tests.rs` files;
this organization preserves access to private contracts without widening APIs.

## Module and definition identity

[Base identity values](../../crates/kagari-base/src/identity.rs) travel between
source, checked facts and executable declarations. They are neither interned
addresses nor authorization. `PackageId` shares an opaque `Arc<str>`; an alias
such as `rules` resolves to that package in the importing scope. A standalone
source uses a root whose package encodes the source name, not a path parsed
from the URI.

`ModuleIdentity` shares immutable data through `Arc`. It stores the package,
concatenated UTF-8 segments and their exclusive byte ends. For `['ab','c']`
and `['a','bc']` the text is `abc` but the ends are `[2,3]` and `[1,3]`.
They are distinct even for prefix comparison. A root has no ends. Segments
are borrowed slices; navigation constructs values without modifying parents.
Path-only predicates ignore the package; `is_within` checks it too. Equality
compares values, with pointer equality as a shortcut and a process-local
hash for fast rejection. Ordering compares package then lexical segments.
Never persist that hash or use it as a fingerprint or ordering key.

| Boundary | Check |
| --- | --- |
| Packing in `new`, `child` and `join` | The sum of segment bytes fits `u16` **inclusive**: 65,535 bytes, excluding package and separators. A multibyte character consumes its UTF-8 length. Check before append; no truncation or splitting characters. This is not a segment-count or grammar check. |
| `validate_source` | At most **64 segments**, nonempty package and identifier segments. A path of 65 one-byte identifiers can be constructed but fails source validation. |
| [Serde](../../crates/kagari-base/src/identity/codec.rs) | `PackageId` is a string newtype. `ModuleIdentity` is a struct with `package` then `path` (a sequence of strings), not packed memory. Enforce 64 segments on write **and** read, checking actual elements even without a reliable length hint. Enforce the packed byte bound while reading. Accept valid UTF-8 byte visits and the newtype wrapper, not malformed UTF-8. A wire value still needs source validation when used as source. |
| [Definition](../../crates/kagari-base/src/identity/definition.rs) | `DefinitionId::root` checks module path count. Child identity extends a parent by kind, name and occurrence, with its own depth bound. The module path and declaration chain are not one shared counter. A [portable reference](../../crates/kagari-base/src/identity/wire.rs) only addresses its own dictionary. |

The [identity tests](../../crates/kagari-base/src/identity/tests.rs) distinguish
binary bytes, JSON maps, wrapper visits and the two independent limits. If an
inline child cannot be represented, strict analysis fails. Diagnostic recovery
can report the child's name range and continue on other files, not issue a
partial checked project. Package discovery must report the provider origin
and offending spelling rather than a relative lookup key. Lint needs a child
identity for recognized policies, not for every unrelated attribute.

## Storage and IDs

Start with [LoweredModule](../../crates/kagari-hir/src/lower.rs),
[Module and ModuleItems](../../crates/kagari-hir/src/hir/item.rs),
[HirNodes](../../crates/kagari-hir/src/hir/nodes.rs) and
[the ID families](../../crates/kagari-hir/src/hir/ids.rs).

```text
LoweredModule
+-- source: Arc<SourceFile> -> source text, identity and revision
`-- module: Module
    +-- headers: ModuleItems -> ordered items, per-kind headers, binders, attributes, uses/imports
    +-- item_sources: ModuleSourceMap -> item/member/binder sites, use trees/leaves, etc.
    `-- nodes: HirNodes -> one LoweringId and the node directory
        +-- declaration type syntax -> compact type rows, name/path pool and separate spans
        +-- function / const / static owner slots
        |   `-- present entry: Arc<Body> + Arc<BodySourceMap>
        `-- named-local links -> enclosing BodyOwner + body-local ordinal to FunctionId
```

A frozen [`Body`](../../crates/kagari-hir/src/hir/nodes/storage.rs) holds a
span-free root and node payloads in boxed slices and compact pools. Stored child
links are typed 4-byte slots; lists such as call arguments and block statements
use 8-byte `IdRange`s into flat pools. Each body and the declaration type arena have their
own [name and path storage](../../crates/kagari-hir/src/hir/path.rs): symbols and
ordered segment lists are interpreted only within their owner. Body paths do not
refer to another body's names or store a joined `::` string. Header names and
flattened `use` leaves are separate records, not part of a body pool.

`HirNodes::body_root(owner)` is the sole lookup for an executable root: a block
for a function or an expression for a const/static initializer. The header's
implementation kind is not a root. `Module::function_body`, `const_initializer`
and `static_initializer` delegate to that lookup. Named local functions have
separate body entries; their enclosing statement resolves a local ordinal
through the directory's link table. Closures remain nodes inside their enclosing
body.

`Module::expr(id)` returns an allocation-free `ExprView` with borrowed payloads
and qualified child IDs; `Module::expr_span(id)` gets the matching byte range
from the [BodySourceMap](../../crates/kagari-hir/src/hir/nodes/sources.rs).
Lookup checks the lowering, selects the owner and bounds-checks the category
slot. A checked body view restricts access further to the admitted owner.
[ModuleSourceMap](../../crates/kagari-hir/src/hir/item/source_map.rs) likewise
keeps declaration and finer source sites off the headers. These maps include
recovery ranges where applicable and belong to the exact retained lowering;
payload equality does not make source maps or qualified IDs interchangeable.

| Handle | Lookup and validity |
| --- | --- |
| `FunctionId`, `ConstId`, `StaticId`, other plain declaration IDs | Index the matching collection in the same module; no arena is carried. |
| `ExprId`, `StmtId`, `BlockId`, `PlaceId`, `PatternId`, `TypeRefId` | Qualified handles carry `LoweringId`, `HirOwner` and a category-relative slot within that owner. Type references can be declaration- or body-owned. |
| `ParamId` | Carries lowering/owner and a position in `Function.params`; `Module::parameter` checks the function and stored identity. `Module::parameter_site` returns the source ranges. |
| `LocalId` | Carries lowering/owner and a body-relative name slot; pattern leaves and closure parameters can link to it. |
| `GenericParamId` | Indexes an authored binder in `Module.headers` via `ModuleItems::generic_parameter`. Inherited method lists reuse the enclosing declaration's IDs. |
| `FieldId`, `VariantId`, `TraitMethodId` | Carry lowering, enclosing declaration owner and member slot. Look up the owner's nested field, variant or method vector. |
| `UseId` | Selects one authored declaration in `Module.headers.uses`, including recovery with no import leaves. Its range selects leaves in `Module.headers.imports`. |
| `AttributeTarget` | Item/member/use identity in the matching module. Methods name a `FunctionId`; inline associated members name a trait/impl plus category-list position. It is not a cross-lowering identity. |
| `SourceDeclRef` | Exact catalog and lowering address for graph membership, navigation and admission. Do not index the importing module with it. |
| `ModuleIdentity` | Exact logical module name; the retained graph or namespace catalog determines whether that module is present and visible. |
| `DefinitionId` | Canonical declaration name. The matching declarations and namespace determine existence and access; the name does not index a lowering. |
| `BindingId` | An analysis identity, the body's `DefinitionId` and a resolved local slot. An equal body name in another analysis does not make a binding interchangeable. |

For `fn a() { 1 } fn b() { 2 }`, each expression can occupy slot zero in a
separate body; the qualified `ExprId`s are distinct. Function parameters likewise
have positions relative to their function; a `Param` stores its ID, name and type
reference. Resolver bindings and checked signatures impose `val`, which prevents
rebinding the parameter, not mutation through the object it refers to.
For `pub const LIMIT: i32 = 10;`, `Module::constant(c)` returns the header;
`Module::item_site(Item::Const(c))` returns the full extent and the optional exact
`LIMIT` token range.

Retaining one lowering preserves its `LoweringId`. A new project view can share
that lowering on an exact Tier 1 hit; identical source text alone does not qualify.
Existing `arena` fields/accessors name this identity, not a bump allocator.
`SourceUnit` records the exact file key, revision, lowering and owning catalog. `NamespaceCatalog` associates a retained
source key with its logical module. Even when the file, revision and lowering
match, a source key from an independently built catalog is foreign. An admitted
`BodyKey` also identifies the analysis that produced the body's facts. Analyzer
derives reference-token/path sites from the exact retained syntax and HIR spans.

Source declarations, semantic types, signatures and checked-call facts use the same
[declaration names](../architecture.md#definition-identity-ownership) as executable
contracts. They do not carry a separate identity table or need ID conversion.
Resolution uses the request's declarations and namespace catalog. Foreign source
references use canonical `DefinitionId`s, not the exporting module's positional
slots. Exact source provenance is distinct: graph and checked views validate the
complete `SourceUnit` before navigating to or indexing the supplying declaration.

For `fn read(p: Player) { val saved = p; }`, a fresh analysis can produce an equal
name for `read` while giving `saved` a different analysis-owned binding. A
selected-body query takes `&DefinitionId` and looks for an available body
in the new view's declarations. An equal name can select that new body, but
cannot transfer the old binding, source address or checked facts.

### Structural fingerprints

[`Module::items_fingerprint` and `Module::body_content_hash`](../../crates/kagari-hir/src/hir/item/fingerprint.rs)
compute BLAKE3 digests on demand. The item fingerprint covers ordered module headers,
declaration type syntax, imports and header attributes, not child module contents,
local functions or executable bodies. A default's presence is a header fact; its
contents are not. The body fingerprint covers the selected root and stored body
structure, including recovery nodes and named local functions' headers, attributes
and bodies. It returns `None` when that owner has no body. The selected owner's
own header, spans, lowering identity, module-wide slot numbers and resolved bindings
are not body inputs. Paths and names contribute their spellings, not symbol numbers
or pool offsets; body-local edges and order still matter.

For example, inserting trivia before `fn a() { 1 }` moves its source sites but
leaves both digests unchanged. Changing `1` to `2` changes the body digest, not the
header digest. Neither match transfers IDs, source maps or checked facts to a new
view. These fingerprints describe lowered syntax. They are inputs to conservative
semantic cache keys, not complete keys, persisted identities or proof of a hit.

## Hash collection policy

[HIR collection aliases](../../crates/kagari-hir/src/collections.rs) own the hasher choice for
HIR's and Sema's `HashMap` and `HashSet`, including name/type keys and semantic indexes.
They currently use `rustc-hash` 2.1.3's Fx aliases; no feature or per-engine switch is introduced.
Public HIR and Sema collection types use the same aliases. Future hasher selection belongs at this owner,
not in scattered semantic modules. This is not a new collection implementation: FxHashMap/FxHashSet
are standard hash collections with a different BuildHasher. Existing ordered maps/sets stay ordered.

This choice explicitly assumes trusted compilation inputs and is not HashDoS-resistant. A future
untrusted-input design must cover source names, recursive type keys, declaration-name maps and
independent artifact/tooling entrypoints; changing only an engine flag cannot harden existing maps.
Other crates keep their own current hash policy. Key scope/generation checks, equality, cancellation
and work limits remain unchanged, but do not establish adversarial collision resistance.

Iteration stays unspecified. Semantic selection, diagnostic order and portable fingerprints or
serialized slot ordering must use their actual order owners, not Fx's default seed. Rust's
[Fx collection owner](https://github.com/rust-lang/rust/blob/1.91.0/compiler/rustc_data_structures/src/fx.rs)
similarly distinguishes fast hashing from stable/insertion ordering; the
[rustc-hash documentation](https://docs.rs/rustc-hash/2.1.3/rustc_hash/) states its non-cryptographic
compiler threat assumption. Kagari retains owner-checked local IDs and explicit canonical ordering; no speedup
is claimed without a workload measurement.

## Static declaration and initializer ownership

[StaticItem](../../crates/kagari-hir/src/hir/item/storage.rs) belongs to
`Module.headers.statics`; `Item::Static(StaticId)` links it from the ordered item list.
It is not a ConstItem or a source Function record. For example:

```text
pub static var count: i32 = seed();

module.headers.statics[s.index()] = StaticItem {
    id: s, visibility: Public, name: "count", writeability: Var, ty: Some(t)
}
module.headers.items contains Item::Static(s)
module.type_ref(t).kind = Named(["i32"]); owner(t) = HirOwner::Declaration
e = module.static_initializer(s); owner(e) = HirOwner::Body(BodyOwner::Static(s))
module.expr(e).kind = Call { callee: seed_expr, args: [], type_args: None }
module.item_site(Item::Static(s)).full -> declaration extent
module.static_initializer_span(s) -> full authored initializer
```

The IDs above are symbolic, lowering-local handles. Lowering allocates the static
header and lowers the initializer in its own body. The annotation remains in
shared declaration type syntax. Missing annotations remain `None` and
missing initializers become `ExprKind::Missing` for recovery; neither is a valid
checked static. The accepted declaration requires a closed, durably storable type.
Unlike ConstItem, StaticItem has no associated trait/impl owner: statics are
module-only.

Resolution uses `ResolvedName::Static(s)` for the local slot and
`ResolvedName::Definition(id)` for a foreign static. Imported aliases share the
supplier's `DefinitionId` and retain exact source provenance separately. Signature
facts carry the declared type in `ModuleSignatures.statics`; the body environment
normalizes it into `BodySignatures`. The
[static checker](../../crates/kagari-sema/src/typeck/check/statics.rs) checks the
initializer with ordinary expression inference and the declared result context,
not const evaluation. It publishes expression/call facts and completion evidence,
not a `const_values` entry or an initialized runtime cell. A closure that reads a
static resolves the declaration; it does not capture a local copy of that cell's
current value. Capturing a local previously read from the static is different.

The [source compiler](../../crates/kagari-compiler/src/source/lower/statics.rs)
consumes those facts to emit the semantic storage contract and a hidden synchronous
zero-argument initializer function with the declared result type. That executable
Function identity is distinct from the source static's identity; no synthetic
ConstDef substitutes for it. Imported operands bind to the supplier descriptor,
not another allocation. HIR owns the source body, Sema checks it, and the runtime owns
[lazy cells, fixed recipes and generation bindings](../spec/module-activation.md).
Neither analysis nor import resolution executes an initializer.

## Named local function ownership

For `fn outer() { fn inner() {} }`, `Module.headers.functions` stores both
records, while `Module.headers.items` contains only outer. The enclosing
statement view decodes to `StmtKind::Function(inner)`. `FunctionKind::Local { block }`
identifies the declaring block; its owner identifies the enclosing body, which may
be a function or static initializer. Inner's body has its own
`BodyOwner::Function(inner)`. Methods use the same function table;
closures remain expressions. Traversing an outer statement does not traverse the
local function body as part of outer's return, capture or control-flow analysis.

Lowering reserves each function slot before descending into children,
then fills that exact private `Option<Function>` slot. It reserves block rows before
statements too. Only complete function records enter the published module. For
outer/inner, allocation order is outer then inner even though inner completes first.
Semantic definitions are nested under the enclosing named callable, with per-name
source-order occurrences distinguishing identical spellings in separate blocks.
These are compilation identities, not public or edit-stable paths. The function
IDs address the reserved headers; their sites are available via `Module::item_site`.

Resolution predeclares block functions, then freezes declaration-time `ActiveScope`
frames temporarily within the resolver. A selected local body resolves its ancestor chain
without type-checking ancestors or unrelated bodies. Crossing a named function owner excludes enclosing
value bindings; signatures use only the local's own generic context. Completion
and navigation use the same lexical ownership. Named locals are present in the
lowering even when their bodies have not been checked.

A named Script function value records ordinary checked specialization/application facts.
`identity::<i32>` decodes to `Name { path: Applied { application, member: None } }`.
The application type node retains the positional arguments; checking prepares
these types the same way as explicit call type arguments. The function name is
resolved as a callable, not looked up as a type.
An imported free function stays in its defining module. MIR
`MakeSourceFunction` carries the canonical declaration and concrete arguments.
The linker checks dependency reachability and the destination function type
against that instance. Update planning retains the same demand as a direct
call. Compact emission uses the existing zero-capture `MakeClosure` with a
named target, so a saved value follows the current implementation on reload.

Imported trait default bodies retain authored source/binder ownership while executable
identities belong to the receiving module. The receiving planner maps each authored
local declaration to one placement for its lifetime, so recursive value references
reuse the same identity. Runtime values retain existing GC and generation pinning.

The block-wide static-name and independent-generic mechanisms follow the
[Rust Reference scope model](https://doc.rust-lang.org/reference/names/scopes.html);
separate parent links and body records follow the ownership principle documented
by [rustc HIR](https://rustc-dev-guide.rust-lang.org/hir.html). Kagari retains its own
checked execution, GC and reload model. Language behavior is specified in
[blocks and statements](../spec/syntax.md#blocks-and-statements).

## Mapping source syntax to model fields

Read a model's source fragment together with its expanded payload. For example,
`type Item;` names a member but leaves its assigned type absent; `type Item = i32;`
supplies a type-syntax link. A stored ID is an allocated reference, not part of the
written program. Examples use symbolic IDs, show empty buffers and `None` values,
and label recovery, synthetic nodes and unpopulated models explicitly. Contextual
fragments still need suitable declarations and typing; HIR allocation is not proof
of accepted language semantics.

For example, `m::run` decodes to `Name { path: Plain(["m", "run"]) }`, while
`Pair<i32>::make` decodes to `Name { path: Applied { application: t, member: Some("make") } }`.
`t` is the body-local type reference for `Pair<i32>`. In contrast, a call such as
`run::<i32>(x)` exposes the explicit arguments on `Call.type_args`; a written empty
argument list `::<>` is distinct from an absent list in the lowered shape.

The complete mappings are beside their owners:

| Source question | Model and field examples |
| --- | --- |
| Which declarations does a file contribute, and where are their payloads? | [Module / ModuleItems / Item](../../crates/kagari-hir/src/hir/item.rs): source order, per-kind headers and imports, separate from executable bodies. |
| Which function fields come from `pub`, `async`, generics, parameters, `where`, result and body? | [Function / Param / FunctionKind](../../crates/kagari-hir/src/hir/item/function.rs): full signature expansion, omitted annotations/bodies and method links. |
| How do field/variant declarations differ from constructor values and patterns? | [Struct / Field / Enum / Variant / NativeTypeDeclaration](../../crates/kagari-hir/src/hir/item/adt.rs): complete declaration payloads, owner/member slots and native-provider surfaces. |
| What do trait/impl headers, associated items and generic bounds store? | [TraitDef / Impl / associated members / bounds](../../crates/kagari-hir/src/hir/item/behavior.rs): required versus defined members, member input versus output constraints and function/constant links. |
| Where do constant/static initializers, child module bodies and flattened use leaves go? | [Constants and statics](../../crates/kagari-hir/src/hir/item/storage.rs) and [modules/imports](../../crates/kagari-hir/src/hir/item/module.rs): distinct body owners, compile-time versus runtime declarations, header-only children, alias/glob and leaf/root source ranges. |
| Is the final expression also a statement, and how is `+=` represented? | [BlockView / StmtView](../../crates/kagari-hir/src/hir/stmt.rs): statement iteration, tail absence and place/pattern links. Loops and jumps use [ExprKind](../../crates/kagari-hir/src/hir/expr.rs) in both positions. |
| How does `object.run(41)` differ from calling a named function or closure? | [ExprView / ExprKind](../../crates/kagari-hir/src/hir/expr.rs): Call-to-Field links, structured paths versus call type arguments, and borrowed child lists. |
| Which parts of `items[next_index()].count` are places and which are expressions? | [PlaceView / PlaceKind](../../crates/kagari-hir/src/hir/place.rs): root and projection expansion, once-only target structure and later validation. |
| Which names bind in a pattern, and what does shorthand synthesize? | [PatternView / PatternKind](../../crates/kagari-hir/src/hir/pattern.rs): all pattern forms, nested IDs and provisional bindings. |
| How do generic arguments, associated equalities and projections occupy type fields? | [TypeView / TypeKind](../../crates/kagari-hir/src/hir/ty.rs): every type form, callable normalization, grouping and invalid argument-order retention. |
| Are literals, operators or `val`/`var` already runtime facts? | [Literals](../../crates/kagari-hir/src/hir/expr/literal.rs), [operators](../../crates/kagari-hir/src/hir/expr/ops.rs) and [writeability](../../crates/kagari-hir/src/hir/writeability.rs): spelling/category/policy versus later checked behavior. |
| Who allocates IDs, and can their numerical values change? | [IDs](../../crates/kagari-hir/src/hir/ids.rs) and [HirNodes](../../crates/kagari-hir/src/hir/nodes.rs): full ID fields, row lookup, validity and fresh-lowering boundaries. |

For a concrete associated-member comparison:

```text
trait Reader {
    const LIMIT: i32 = 10;
    type Item;
    fn read(self) -> Self::Item;
}
struct Number { val value: i32 }
impl Reader for Number {
    type Item = i32;
    fn read(self) -> Self::Item { self.value }
}
```

| Fragment | Inline record | Referenced storage |
| --- | --- | --- |
| Trait's `const LIMIT: i32 = 10;` | `AssociatedConst { name: "LIMIT", name_ref: n, ty: t, initializer: Some(c) }` | n is a synthetic name-site type node; t is i32 syntax; c selects a ConstItem header; `module.const_initializer(c)` finds the expression for `10`. |
| Trait's `type Item;` | `AssociatedType { name: "Item", name_ref: n_item, ty: None, generic_params: [], parameter_bounds: [], bounds: [] }` | n_item is a synthetic name-site node; absence of ty requires an implementation definition. |
| Impl's `type Item = i32;` | Same member fields, with a distinct name_ref and `ty: Some(t_impl)` | t_impl selects i32 type syntax, not the trait member's name node. |
| Trait's `fn read(self) -> Self::Item;` | `TraitMethod { has_default: false, id: m, name: "read", function: f_trait }` | f_trait selects Function with kind TraitMethod, a self parameter, result syntax and no body. |
| Impl's method body | `ImplMethod { name: "read", function: f_impl }` | f_impl selects a header with kind ImplMethod; `module.function_body(f_impl)` finds the block whose tail is a Field expression for `self.value`. |

The omitted impl constant uses the checked trait default; it does not create an
extra impl AssociatedConst record. The expanded impl/trait header, generic family
and where-clause examples in behavior.rs explain the remaining fields. An
associated type's optional assigned syntax does not enable trait type defaults:
current checking rejects them. Methods belong to trait/impl collections and link
to `Module.headers.functions` through `FunctionId`. Receiver presence comes from
function parameters; `self` uses ordinary value semantics without a separate
receiver-category tag. ADT `impls` vectors remain unpopulated; use `Module.headers.impls`
and checked lookup facts to find associated implementations.

## One function through the tables

```text
fn add(x: i32) -> i32 {
    val y = x + 1;
    y
}
```

Read [item lowering](../../crates/kagari-hir/src/lower/item.rs), then
[statement lowering](../../crates/kagari-hir/src/lower/stmt.rs) and
[expression lowering](../../crates/kagari-hir/src/lower/expr.rs).
The diagrams below abbreviate complete IDs; positions are illustrative.

```text
module.headers.functions[f.index()].params = [Param { id: p, name: "x", ty: t }]
module.headers.functions[f.index()].implementation = Script
b = module.function_body(f).unwrap()
module.block(b).statements() yields s
module.block(b).tail_expr() = Some(result)
module.stmt(s).kind = Binding { pattern: binding, initializer: sum, ... }
module.pattern(binding).kind = Name { local: l }
module.nodes.local(l).name = "y"
module.expr(sum).kind = Binary { lhs: x, op: Add, rhs: one }
module.expr(x).kind = Name { path: Plain(["x"]) }
module.expr(one).kind = Literal(Number, "1")  // literal record abbreviated
module.expr(result).kind = Name { path: Plain(["y"]) }
```

`Function.implementation` distinguishes `Required`, `Script` and `Native`.
The script block comes from the body directory, not the header tag. A written `native fn` needs no executable evidence to
declare its signature. HIR does not carry a Rust callback or select a method by
its adapter’s receiver loan. `TypedFunction` remains
a separate checked signature with the same Required/Script/Native distinction;
Native means externally implemented, not already bound. Script defaults retain real
blocks and ordinary checked calls, including calls to declared Native helpers.

The node views qualify body-local category slots under
`HirOwner::Body(BodyOwner::Function(f))`. Source ranges come from the paired map.
`p` addresses a function parameter, `t` is a declaration-owned type reference,
and `l` addresses a local name in `f`'s body. The tail expression is separate from
the statement list. Parentheses disappear
as wrappers; constructor shorthand and interpolation can create HIR nodes that
are not in one-to-one correspondence with AST nodes.

```text
qualified HIR handle   read from this analysis or lowering
x                   -> names.expr_resolution(x) -> Some(ResolvedName::Param(p))
result              -> names.expr_resolution(result) -> Some(ResolvedName::Local(l))
sum                 -> table.expr_type(sum) -> Some(Ty::builtin(BuiltinType::I32))
l                   -> table.local_type(l) -> Some(Ty::builtin(BuiltinType::I32))
t                   -> table.type_ref(t) -> declaration type-reference fact
sum                 -> module.expr_span(sum) -> first-to-last written token bytes for the addition
```

[ResolvedNames](../../crates/kagari-sema/src/resolver/resolved.rs) reads lexical
facts. The [TypeTable](../../crates/kagari-sema/src/typeck/table.rs) read surface
routes to `SignatureFacts` or to the `BodyCheckResult` for the qualified owner.
A `TypeRefId` addresses written syntax; the resulting
[`Ty`](../../crates/kagari-types/src/ty.rs) is an immutable, shared `Arc` handle to
a structural `TyKind`, not a node index or a runtime type ID. Dense body type
slots distinguish no fact (`None`) from recovery (`Some(Ty::error())`); separate
operation facts can coexist, such as a call and its protocol receiver or an
indexed read and the corresponding setter.

The runnable examples on [HIR `lower_module`](../../crates/kagari-hir/src/lower.rs)
and [Sema `analyze_source`](../../crates/kagari-sema/src/lib.rs) cover storage,
source ranges and the checked arithmetic type. Declaration metadata lives in
[Declarations](../../crates/kagari-sema/src/declarations.rs); body checking builds
on [ModuleSignatures](../../crates/kagari-sema/src/typeck.rs). Missing facts can
mean an inapplicable operation, a stage not requested or source recovery; each
table's accessor contract explains which applies.

Type checking owns a private
[TypeCheckState](../../crates/kagari-sema/src/typeck/state.rs) while resolving syntax.
It keeps annotation holes and the active type-resolution stack beside the fact
table. For `val items: Vec<_> = Vec::new()`, the written `_` temporarily names an
inference variable; it is not a retained signature fact. Publishing the fact
records does not retain those temporary collections. The body checker separately owns its solver and
control-flow stacks. Extracting facts does not grant compilation eligibility:
diagnostics, cancellation and the checked boundary still govern publication.

Declaration checking retains written-type contracts in `ModuleSignatures`. Once
the visible aggregate environment is complete, body preparation normalizes their
parameter, return and static types into
[BodySignatures](../../crates/kagari-sema/src/semantic/signatures.rs). The environment,
constant preparation and selected/full body results share that immutable owner
through `Arc`; the function lookup index stores positions in its declaration-order
sequence rather than duplicate records. These are distinct stages, not independent
sources of truth for the same normalized contract. Local function/parameter/static
IDs still require the matching lowering; sharing does not make IDs portable across
source revisions. Signature recovery may retain error types and grants no executable
qualification.

[ModuleFacts](../../crates/kagari-sema/src/semantic/body.rs) publishes shared
signatures, constant results and per-body facts through read-only accessors.
A qualified read checks the lowering, selects the body owner and looks up the
category-relative slot. Relative links are qualified again on read: a saved call
receiver slot becomes an `ExprId` in that body; a local call's stored
`DefinitionId` maps to the matching signature's `FunctionId`. Lexical facts
similarly project parameter and local slots plus declaration and namespace names
through the [matching catalog](../../crates/kagari-sema/src/resolver/resolved/body.rs).
“Current snapshot” means the one being queried, including a retained old snapshot,
not the latest editor revision. Passing old handles to new facts does not rebase
anything.

[Diagnostic anchors](../../crates/kagari-sema/src/typeck/diagnostics.rs) project
against the same lowering. Signature `ItemAnchor`s can identify a field, variant
or other exact declaration site through the module source map; `BodyAnchor`s name
relative node slots, the root or the owner header. Relative offsets preserve
token precision. The body payload and its projections are distinct, but the full
result is not portable: positional signature tables, typed parameters, catalog
records with `SourceDeclRef` and navigation sites all belong to their snapshot.
Even equal structural fingerprints are not evidence for reusing these records.
[BodyView](../../crates/kagari-sema/src/db/body.rs) pairs the exact lowering
with immutable selected-body facts: the owner's identity and root, bindings,
diagnostics and checked result. `eligibility()` uses positive body evidence and
the project's shared-input validity, independently of diagnostic display truncation.
An absent, foreign or bodyless definition returns no selected result; recovery returns facts
with unavailable completion evidence, and cancellation returns an error before
publication. A complete selected function is not proof that its entire dependency
closure is executable.

Cancellation has three owners. Analysis checks the request at stage boundaries
and before returning a result; signature/body stages propagate cancellation;
long algorithms retain their own internal checkpoints. The private body checker
shares one counter across ordinary statement/expression visits, polling every 64
visits, and retains an observed stop flag. Solver cancellation also sets that flag.
`finish` rejects stopped work before any recovery placeholder can escape as a
returned fact. Trait candidate and depth limits remain independent of polling.
Body inference retries on durable bindings and unions. Constant validation
and evaluation share an optional per-file Host step limit and a depth
limit of 64 by default. Both cache keys distinguish an absent step limit
from an explicit value, including zero. Explicit implementation search charges each visible
candidate probed in the relevant trait/receiver buckets before matching, not unrelated
buckets. Intrinsic, projection and depth budgets still apply.

Declaration identity forwarding polls at the ID leaf instead of repeating the
same read in both enclosing records and their branch. Mapping still validates
every target and rejects duplicate keys; the shared identity API is unchanged.
Deterministic cancellation tests interrupt ordinary visits, solver constraints,
trait candidates, constant evaluation and full/selected result publication. They
check that retained results remain readable and bound ordinary node visits after
cancellation. This is a progress bound, not a wall-clock latency guarantee;
destruction and a concurrent request after the final check still follow
cooperative cancellation semantics.

[compile_input](../../crates/kagari-sema/src/compile_input.rs) owns the
Sema side of the handoff. `CheckedSourceModule` checks and borrows each module's
source environment and body directory from the already checked closure. `CheckedEnvironment`
exposes declaration contracts, not the imported function, static or constant tables.
For a resolved binding, `static_declaration` returns the static's identity and
`constant_value` returns the evaluated scalar. `CheckedBodyInput` ties source nodes, selected
facts and spans to a `BodyKey { analysis, file, revision, arena, owner, closure }`. A nested callable
retains its allocation owner while its closure/async expression selects a distinct
root. Foreign-owner/arena node
lookups return `None`; a missing source body never implies a native implementation.
Admission also requires positive function/static completion evidence, evaluated
constants, matched signature parameters and origins in the admitted lowering.

[Declaration projections](../../crates/kagari-sema/src/compile_input/declarations.rs)
retain header order, visibility, source extents and implementation kind without a
body arena. The aggregate catalog remains the owner of field, variant, trait and
associated-member types. Alias templates stay in the declaration environment;
local constants expose their checked type and evaluated scalar together. Empty
inherent impls retain receiver/binder/bound facts independently of method bodies.
Native static requirements remain on the checked callable contract. Script defaults
use ordinary admitted body roots and call facts; there is no parallel registration
catalog or dedicated default-call table in `CheckedModule`. Implementation entries
and Rust adapters belong to composition/linking, not this handoff.

Loops and jumps have one expression representation. In `loop { break 42 }`
the block tail is a `Break` with a value operand. Adding a semicolon wraps that
same expression in `StmtKind::Expr`. Both forms transfer control to the loop
exit. The checker records candidate values on the innermost lexical loop and
joins only the sites reached by the block's completion walk. For example, the
`break` in `loop { continue; break 42; }` contributes no type and the loop
diverges. A `while` or `for` target accepts only a bare break. MIR uses the
consumer's demand to decide whether to pass a value on a loop exit edge.
Discarding the result still evaluates the operand and preserves its effects.

Elaboration also queries [normal completion](../../crates/kagari-sema/src/compile_input/body/flow.rs)
through the checker's existing work-stack algorithm. For `(loop {})?`, only the
operand executes, so no propagation contract is required. Match continuation uses
the same owner: a refutable pattern may fail; an irrefutable pattern continues only
through a guard that can complete normally and return false. For
`match x { _ if { return 7; } => 1, _ => grow(x) }`, the guard exits the function,
so neither arm value executes and `grow(x)` creates no concrete instance. Source
checking still diagnoses both values independently. The checked-body query validates
the match owner and arm index; elaboration retains only reachable arms, and MIR
consumes that sequence without independently deciding arm reachability. The
short-lived memo is tied to one immutable body; it does not publish solver state.
Expanded operations retain explicit evaluated prefixes, selected calls/conversions
and structured branches, rather than a flat execution schedule.

The source compiler accepts only this admitted complete closure. Its
[elaborator](../../crates/kagari-compiler/src/source/elaborate.rs) expands one
reachable function, initializer or closure into an owned, temporary `CheckedBody`.
The [instance planner](../../crates/kagari-compiler/src/source/lower/instances.rs)
substitutes binders and selects method, native/default and interface-construction
recipes using the bounded Sema catalog queries. The
[MIR builder](../../crates/kagari-compiler/src/source/lower/state.rs) consumes these
operations and recipes; it has no `AnalyzedModule`, `TypeTable` or source resolver.
Generated adapters and async factories have no authored operation tree. Factories
prepare only signatures, parameters and captures; their resume bodies expand the
authored operations when compiled. Each tree is dropped
with its function builder, while admitted source/environment borrows remain valid
for the complete compilation.

```mermaid
flowchart LR
    Snapshot[CheckedProgram] --> Source[CheckedSourceModule]
    Source --> Admission[CheckedCompilation]
    Admission --> Headers[Declarations and provenance]
    Admission --> Body[CheckedBodyInput]
    Body --> Expand[Temporary CheckedBody]
    Expand --> Plan[Instance recipes]
    Plan --> Emit[MIR instructions and control flow]
    Headers --> Plan
    Emit --> Verify[VerifiedMirProgram]
    Verify --> Backend[Bytecode or native backend]
```

For `items[index()] += rhs()`, expansion distinguishes a writable aggregate,
a checked setter and a host path. MIR prepares the selected receiver and index
once, evaluates the RHS, then commits through that prepared target. A terminating
index/RHS retains only the completed prefix and never commits. Host/read-only
projections retain their earlier read/getter position; writable aggregate bounds
checks retain their existing commit position. Planning selects callable evidence
but never evaluates a script operand.

`MethodApplication` retains the receiver, interface, method identity and local type
arguments. Its `MethodPlan` distinguishes a direct/shared/native/dynamic call,
primitive operation, callable-tuple unpacking or structural protocol composition.
Callable syntax such as `f(a, b)` retains flat source operands even though the
selected `Fn::call` declaration receives one argument tuple. Elaboration validates
the authored arity from the applied callable interface; MIR emission packs that
tuple after evaluating each operand once. A script default call retains its
impl-owned member identity while the instance planner selects the checked body
from the declaring trait module. Builtin Debug/Display use their runtime primitive
only after normal explicit/native/dynamic method selection. A result instantiated
to Never terminates the emitted block, including a symbolic generic result.

`InterfacePlan` separates constructing a selected implementation table from adapting
its exact associated outputs to the checked view. Construction requirements retain
the declared constraints; source/target value views fill omitted associated outputs
such as Iterable's bounded iterator before an upcast. Neither recipe owns analysis
state or performs a second type check.

Admission also captures authored owners and static-only provenance once using the
closure's shared source budget. `CheckedModule::provenance` exposes that evidence;
the compiler validates it against its declaration inventory. Exact source packaging
uses the admitted physical sources, including inline/UTF-8/CRLF coordinates. The
compiler constructs generated names without mutating the checked source closure.

### Pattern-based declarations

Every ordinary `Binding` owns one `PatternId`, declaration-wide writeability, an
optional whole-value annotation and its initializer; simple names have no separate
statement-level representation. Pattern leaves own local identities. For example,
`var (x, Point { y, .. }) = make_pair();` links a tuple pattern to a name leaf and
a struct pattern, whose field child owns the other local. Rest is a boolean on the
struct pattern, not a field or binding.

Resolution visits the initializer and any failure block before publishing
leaves. A name leaf's `LocalId` is provisional: every pattern uses the same
pre-binding Value lookup, and selected constructors introduce no locals. The
shared checker records nominal field identities and leaf types, checks access and
completeness recursively, and requires conservative declaration irrefutability.
The whole annotation contextualizes the initializer rather than converting leaves.
Usage/navigation consume those same leaf identities; `HirNodes::try_for_each_pattern_binding`
visits canonical declaration leaves, with the first alternative representing an
Or pattern's consistent binding set.

Compiler lowering consumes checked facts through the shared pattern extractor.
Declarations have no failure continuation; refutable constructs require a real
match/condition/iteration failure edge, not an added declaration trap. Extraction
stages values in pattern source order, skips ignored projections, and selects the
successful alternative's values before allocating captured-variable cells. All
leaf stores precede debug-local publication. Captures, lexical scope exit and GC
roots retain their existing owners; backends neither re-resolve fields nor infer
leaf types. See [declaration semantics](../spec/syntax.md#blocks-and-statements).

### Missing path segments and fields

In `pair(n::, x)` the path owns the separator and a missing terminal at
the comma. The call still owns the comma and both slots. Syntax
[`segments()`](../../crates/kagari-syntax/src/ast/access/misc.rs) enumerates
only written names. Use `terminal()` to distinguish `n` from `n::`. HIR
lookup sees `["n", ""]` for the latter. In `E<T>::` the applied path keeps
the type arguments and an empty member. `E<T>` alone has no member.
The empty name cannot bind a local or supply an editable source range.

A colon starts an explicit field operand. In `Point { x: }` the missing
operand keeps the parser's insertion point as an `ExprKind::Missing` or
`PatternKind::Missing`, depending on the enclosing grammar. Only `Point { x }`
uses shorthand. A missing pattern contributes no binding and proves no
coverage. Its body fingerprint differs from a wildcard's. A missing label
in `Point { : a, y: b }` leaves the later `y` intact. Resolved pattern field
IDs enumerate successful selections in source order. Consumers must match
them to their labels and require a complete mapping for coverage.

### Range expression facts

For [range expressions](../spec/syntax.md#range-expressions), preserve
operand IDs, spans and the operator independently of the eventual type.
`a..` has no end. `a..=` has a required but missing end; `..=` has that same
hole and no start. Preserve the intended inclusive form and any known operand
for diagnostics and completion, not a recovered `RangeFull` application. Do
not publish executable construction facts for malformed syntax. Range patterns,
pattern rest and struct updates do not produce these facts.

The [declaration binding](../spec/standard-declarations.md#range-declaration-bindings)
selects the exact Core owner without a written path. Record the implicit
reference and checked field dependencies so edits invalidate affected uses
across packages. Hover and projected-field completion use the selected
nominal application, including through aliases and Std re-exports. Lowering
consumes the checked field identities, conversions and operands in source
order with their original spans; it does not synthesize written field labels
or repeat lookup. See [range construction](../architecture.md#range-construction-and-iteration).

### Struct update facts

For `Player { health: value, ..base }`, StructInit retains explicit fields in source
order and `base: Some(base_expr)`. The dedicated AST update-base node distinguishes
no marker from a marker with a missing operand; recovery retains the latter as a
missing HIR expression. Resolver, completion and constant validation visit the base
after explicit fields. The base is not a synthetic FieldInit or a range.

ResolvedStructInit.fields remains aligned with written labels, including recovery
holes; base_fields separately stores omitted checked definition IDs in declaration
order. Navigation must not pair omitted members with explicit source spans. Both
lists name checked members; the base expression's local facts still belong to the
matching body and snapshot. Constructor inference includes the base before
finalizing type arguments and checks all-field visibility and normalized nominal
identity. Compiler lowering evaluates explicit operands and the base, reads only
those checked omitted fields and emits the existing complete MakeStruct contract.
No backend resolves source fields or introduces a special update/default operation.

## Structured import paths and source sites

[Import](../../crates/kagari-hir/src/hir/item/module.rs) and
[ImportDirective](../../crates/kagari-hir/src/imports.rs) share one immutable
`ImportPath` per written leaf. Inside module `pkg::app`, `path.segments()`
returns the following borrowed names.

```text
use super::api::{sum as add, ops::*};

module.headers.imports[0]: segments = ["super", "api", "sum"], Named { alias: Some("add") }
module.headers.imports[1]: segments = ["super", "api", "ops"], Glob
```

[Item lowering](../../crates/kagari-hir/src/lower/item.rs) allocates the written
`super::api` node once. Both leaves refer back to that node. A path
retains only its own names and ancestors, so a surviving directive cannot
keep a syntax tree or its siblings alive. Equality and fingerprinting use
the flattened spellings across edits. Each leaf becomes
one directive identified by its `SourceUnit` and import slot. The alias is not a
path segment: `local_name()` selects it, otherwise the named terminal; a glob has
no local name and excludes `*` from its path. Glob expansion contributes bindings,
not additional HIR leaves or directives.

Keep three representations distinct:

- **Written:** HIR leaves and directives retain `super`, `self`, `crate` and package
  aliases exactly as written. Resolution does not overwrite these segments.
- **Normalized lookup input:** the
  [catalog](../../crates/kagari-hir/src/imports/catalog.rs) selects candidate packages
  and components relative to the importing module. Here `super::api::sum` selects
  package `pkg` with components `["api", "sum"]`. Components can name members, not
  only physical modules. `crate` starts at the package root, `self` at the current
  module, and repeated leading `super` ascends parents; root underflow fails lookup.
  Dependency and installed/native aliases follow the catalog's package-selection
  rules; ambiguity and physical module collisions are not resolved arbitrarily.
- **Resolved:** `ResolvedTarget`, `NamespaceId` and `SourceDeclRef` identify exact
  catalog destinations; binding origins independently retain how they were reached.
  The catalog projects declarations to semantic `DefinitionId`s for foreign use.
  An `api` re-export can target a declaration in `math`, not the written facade. See
  [the alias/glob example](#an-alias-through-a-public-glob).

Analyzer's [SourceSites](../../crates/kagari-analyzer/src/sites.rs) derives
`imports: Vec<Vec<(usize, Span)>>` from the retained `UseTree` syntax, aligned with
flattened import slots. HIR does not retain this reference-token index:

| Site | Exclusive prefix end | Prefix selected from that leaf | Physical span |
| --- | --- | --- | --- |
| Both leaves' `super` | 1 | `segments[..1]` = `["super"]` | Original `super` token |
| Both leaves' `api` | 2 | `segments[..2]` = `["super", "api"]` | Original shared `api` token |
| Named leaf's `sum` | 3 | `segments[..3]` = `["super", "api", "sum"]` | Original `sum` token, excluding `as add` |
| Glob leaf's `ops` | 3 | `segments[..3]` = `["super", "api", "ops"]` | Original `ops` token, excluding `::*` |

Every derived end is nonzero and bounded by the leaf's **written** segment count,
never the normalized component count. Each span covers only that physical segment,
not the whole prefix. Shared group ancestors repeat per leaf; aliases and stars
add no site. `Module::imports_with_sites` pairs each raw leaf with `ImportSite`.
Its `leaf` includes alias syntax (`sum as add`); `root` covers the outer
`super::api::{sum as add, ops::*}` tree, excluding `use` and `;`.
Ranges remain source byte offsets, including UTF-8/CRLF and inline-module routing.

[Import resolution](../../crates/kagari-hir/src/imports/resolve.rs) still visits written
prefixes to record semantic namespace observations, including failed/pending lookups.
Those observations drive watchers and convergence; they are not navigation hits.
After settlement, analyzer [navigation](../../crates/kagari-analyzer/src/navigation.rs)
uses the shared catalog lookup and checks terminal agreement with the selected directive.
Intermediate navigation uses Type; a named terminal retains eligible Type/Value results,
while a glob selects Type. Generated native imports retain their category restrictions.
`SnapshotQueries::source_targets_at` preserves categories and origins at the most specific
site; `source_target_at` does not choose between dual-category hits. Definition
navigation can return a single site if both hits identify the same declaration.

A [unit-like Script struct](../spec/syntax.md#unit-like-script-structs) has one
`SourceDeclRef` and two roles: `Source(Struct)` in Type and `UnitConstructor`
in Value. A semicolon changes the source header fingerprint, not the live
layout contract. Track lookup hits and misses per namespace; a Value-only
route is not evidence of Type visibility. In `Tag::<T>` the name belongs to
Value and only `T` contributes a Type lookup. The checked expression uses
ordinary `StructInit` facts. A selected unit pattern has an empty field list,
not an enum variant or local. Static initializer commitments retain the
selected declaration even when matching emits no operations.

Completion preserves an existing argument suffix. It can insert a bare unit
constructor in operands and refutable contexts. In ordinary declarations and
`for`, use a proven explicit path instead. When field shorthand would select
a constructor, offer an explicit projection such as `Token: _`.
Imports and renames must account for both
introducing and uncovering a constructor: in `match x { Token => Token }`,
changing a binding to a pattern can replace the original object with a fresh
one. Qualify an import or withhold an unsafe edit. Withhold qualifier edits
on grouped or glob imports when their full binding changes cannot be proved.

Recovery retains only available syntax: no root tree means no leaf, and recovered
empty leaves can have no sites. An empty unaliased path has `local_name() == None`;
a usable explicit alias still takes precedence. Missing aliases, trailing separators
and empty groups retain their parser/lowering diagnostics and recovered structure,
not fabricated segments or unchecked terminal assumptions.

Import normalization, traversal and syntactic dependency-prefix matching consume
segments directly. Joined text belongs only at diagnostic payloads or necessary
existing text lookup boundaries; text callers adapt to the shared traversal rather
than defining another resolver. Syntactic facade dependencies remain distinct from
canonical target/provenance edges and failed/pending lookup observations. Retained
snapshots keep their matching records, origins and immutable catalogs; new requests
resolve imports from their current inputs. See
[analysis requests and retained results](#query-work-reuse-and-publication).

The segment separation follows Rust HIR's
[Path](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_hir/hir/struct.Path.html)
and [PathSegment](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_hir/hir/struct.PathSegment.html)
model (rolling nightly API documentation consulted on 2026-10-19). Kagari instead
owns its snapshot resolution facts and uses owner-local name pools for node syntax,
not a global interner or Rust arena lifetimes. This comparison establishes no speedup.

## Reusing import decisions after an edit

A package reload still discovers all files and validates the current package
environment. [Document sharing](../../crates/kagari/src/engine/source/inputs.rs)
selects only whole authored files with the same logical owner, physical
display path and text. The new capture decides membership. Changing directories
may therefore preserve the package family while changing file identities and
diagnostic locations. Provider assembly and admission still use the new inputs.

[SourceReuse](../../crates/kagari-sema/src/db.rs) holds a weak reference to the
last catalog. The [builder](../../crates/kagari-hir/src/imports/builder.rs)
indexes the current source set and reconstructs package prefixes.
[Projection](../../crates/kagari-hir/src/imports/project.rs) requires a live
catalog with clean import results, the same package bindings, and the same
unique logical modules. Changed membership and explicit solver limits
use a full solve. Reused data holds no chain of previous catalogs.

The [declaration inventory](../../crates/kagari-hir/src/imports/declared.rs)
checks installed implementation permutations before projection. A method
import stores the source unit and function slot. In an unchanged lowering
these still identify the same method when its impl occurrence changes.
Each catalog resolves that address through its own inventory. The only
definition IDs retained by import facts identify traits, whose owners are
independent of impl numbering. Changing whether a module has any
derive requests requires reconsidering Core participation. A resolved Core
binding or qualified path (including through a prelude or re-export) in the
foreign source set proves the ordinary graph already reaches Core. Reuse
the imports across this change when the other lookup inputs still hold.
Only add a hub dependency if neither a direct Core dependency nor such a
reference establishes participation. An indirect dependency with no local
evidence may still require a fresh installation when a first request
changes the installed graph.

### Which addresses changed?

A source unit identifies a file, revision and lowering arena within a
catalog lineage. Changing a function next to `enum Mode { Ready, Done }`
replaces that unit. A relay importing `Mode::Ready` needs the variant
ID in the **new** arena even if its name and slot are unchanged.
The relay's own declarations still occupy the same slots. A client
importing an unrelated function from the relay can keep its old binding.

The builder adopts unchanged units before seeding declarations, so child
module handles already point to the right lowerings. It compares changed
declarations by spelling, category, slot, visibility and canonical trait
identity. After proving a lookup is reusable, it translates the affected
targets, origins, directive results, support edges and foreign references.
Changed files supply current source ranges. In a retained file only rows
containing replaced handles need new candidates. The name table shares
the remaining rows by spelling. The original snapshot is immutable.

The unit alone cannot authenticate a previous scope. Catalog lookups use
the exact published name table for that unit. An old table with a stale
alias is rejected even when the relay's own source is unchanged. A unit
from an independent build or a replaced lowering is also invalid.

### Which answers could change?

During import resolution the catalog records consulted module members,
including misses and checks of ancestor access. Globs, associated tables
and prelude expansion observe an entire logical owner. Qualified references
and the implicit Future type record separate reads when graph participation
is computed after resolution. The fixed-point solver still tracks its own
transient observations while answers are pending.

For example, adding `api::Token` as a value can change a named import
that previously found only a type. A glob of `api` can also gain that
value. An explicit import of `api::stable` is independent if its slot
and visibility still match. The first edge uses the changed spellings.
A changed import list or associated namespace invalidates the owner's
entire surface. Beyond an affected import, aliases and re-exports can
rename or hide results. Follow all its readers, including cycles, before
running the solver. A qualified call in a function body ends propagation.
Package membership hubs carry no evidence of a lookup.

Only affected modules enter the ordinary solver, starting from current
declarations against the other modules' settled scopes. This permits
withdrawals as well as additions. The pass still inspects graph metadata
and the solver indexes original declarations for re-export visibility.
Import reuse cannot authorize a typed body, admit an update or publish
a program.

## An alias through a public glob

Bind these source units using `SourceDatabase::bind_module` with package
`PackageId::new("pkg")` and paths `["math"]`, `["api"]` and `["app"]`, then supply their
text using `SourceDatabase::set`. Filenames alone do not establish this layout.
The runnable example on `ProjectView::check_program` in
[program.rs](../../crates/kagari-sema/src/program.rs) includes this setup.

```text
// math
pub fn sum(x: i32) -> i32 { x + 1 }
// api
pub use pkg::math::*;
// app
use pkg::api::sum as add;
fn main() -> i32 { add(41) }
```

[Item lowering](../../crates/kagari-hir/src/lower/item.rs) flattens each real `use`
leaf. The [import builder](../../crates/kagari-hir/src/imports/builder.rs) turns
these leaves into directives and binding candidates. The following is a lookup
outline; arrows to `S` denote equal canonical targets, not extra owned functions:

```text
S = SourceDeclRef { unit: math's SourceUnit, item: Function(sum_id) }

math NameTable["sum"][Value].strong -> Declaration(S), target Source(S), public
api  directive              -> Glob, resolved Namespace(math)
api  NameTable["sum"][Value].globs  -> GlobImport(api_directive), target Source(S), public
app  directive              -> Named { Type: Absent, Value: Resolved(Source(S)) }
app  NameTable["add"][Value].strong -> NamedImport(app_directive), target Source(S)
```

Each candidate also retains its owner, visibility and source site. Provenance says
which declaration/import introduced it; the target says where the declaration
actually lives. A glob's directive targets a namespace, while its contributed
bindings target eligible members. Public re-exports become candidates with public
visibility in that module's table; the catalog filters access for each importer.
Public members derive from these namespace candidates, including glob expansion.
Authored Native modules follow the same source import rules. Their public
aliases come from the checked namespace candidates. Ordinary source use
leaves resolve both categories.

[NameTable](../../crates/kagari-hir/src/imports/scope.rs) selects the first nonempty
tier: strong, glob, then implicit. Conflicting strong entries are ambiguous;
equal-target glob candidates can coexist with their origins preserved. These are
precedence tiers independently inside each Type/Value slot. Path prefixes select
Type and terminal lookups explicitly select their use-site category. Navigation
retains that category; a dual import has two `source_targets_at` results and no
arbitrary `source_target_at` winner. See
[import records](../../crates/kagari-hir/src/imports.rs) for the concrete fields.

The [solver](../../crates/kagari-hir/src/imports/solver.rs) seeds declarations once
and replaces one module's contributions at a time. For the lifetime of a
solve, [ImportSeed](../../crates/kagari-hir/src/imports/resolve.rs)
groups original strong item and module declarations by resolved target.
It borrows the immutable seed catalog. Revising a draft scope changes import
contributions only. A new solve builds its own index, and published graphs
keep neither the index nor any cached visibility decisions.

For example, a module can bind a package-visible function as `alias`.
Both a named import of `alias` and a glob that encounters it check the
original function's scope against the requesting module and requested
visibility. A package-wide glob can include it, while a public glob must
omit it. Any matching declaration may authorize the scope. A target with
no declaration, such as an installed prefix, adds no restriction to the
ordinary path access checks. Import bindings never authorize a wider scope.

Namespace observations include
missing/pending lookups and glob membership; reverse watchers schedule affected
modules independently of linking dependencies. Draft named slots reserve their
category. While a `use api::*` may still contribute a name, the solver keeps a
temporary barrier in its draft state. If lookup has no strong candidate and the
glob could supply that name, lookup stays pending rather than reporting it
missing or selecting a glob or implicit candidate. Published `NameTable`s contain
only settled bindings and outcomes, including errors. Readers do not consult
these temporary barriers.

At quiescence it closes the union of pending dependencies, releases justified
reservations and resumes propagation. Finite acyclic derivations prevent aliases
from proving themselves through cyclic forwarding; equal-target origins remain
available for navigation. Publication requires a drained queue and no pending
candidate or directive. Exact bounded state history detects repetition; a separate
input-sized work bound reports exhaustion. These are distinct from cancellation
and ordinary unresolved source diagnostics. A failed draft does not become a
returned graph; old snapshots retain their immutable catalogs.

Draft candidates retain the full LookupOutcome, so ambiguity and access failures
cannot become absence. Each selected candidate carries a finite derivation of
real `(DirectiveId, NameNamespace)` keys; lookup excludes a derivation containing
its own directive/category. Type and Value are distinct here: a Value lookup may
legitimately use a Type alias from the same import. Prefix/glob proofs compose;
equal-target origins remain available, with the shortest valid derivation retained.
Proofs are solver evidence, not definition identity. Binding provenance
and physical locations are separate: one identifies the directive or lookup route,
the other identifies written tokens when available. A zero-width source recovery
site is still a real range.

The work limit counts module evaluations and produced binding contributions,
derived from input modules, use leaves and seeded spellings. An eight-entry
history compares exact facts, observations, queue and closed keys rather than
trusting hash equality. Cancellation, exhaustion and non-convergence preserve
bounded physical import sites without returning a successful graph.

At the call site, lexical resolution checks local bindings before module names:

```text
module.expr(callee).kind = Name { path: Plain(["add"]) }
names.expr_resolution(callee)         -> Some(binding)
definition                            = math::sum's DefinitionId
binding                               = ResolvedName::Definition(definition)
imported_functions.target(&definition) -> canonical signature + exact source provenance
module.expr(call).kind = Call { callee, args: [arg_41], type_args: None }
table.call_resolution(call)       -> ResolvedCall
  target = CallTarget::SourceFunction(definition identity for math::sum)
  signature = applied parameter/result types; type_arguments = []
table.expr_type(call)             -> semantic i32
```

The resolver projects `S` through the exact catalog to the definition identity.
Inserting a different function before `sum` can move the address, but not the
semantic reference. The `FunctionId` in `S` is meaningful only in math's matching
lowering. The checked program's `source_function(&S)` verifies the complete source unit, finds math's
checked module, then selects its typed function. The example asserts this lookup.

For `use pkg::math as m; m::nested::value()`, the resolver selects `m`, obtains its
namespace with `NamespaceCatalog::namespace_of`, and follows each suffix with
`lookup_member`. This requires a visible `nested` module containing `value`;
entering it does not create another import directive. See
[namespace lookup](../../crates/kagari-hir/src/imports/catalog.rs) and
[body resolution](../../crates/kagari-sema/src/resolver/resolve.rs).

## Editor query views and indexes

Import `kagari_analyzer::AnalyzerQueries` and call `.queries()` on a `ProjectView`.
This opens `SnapshotQueries` without checking more source or building an index.
Each editor operation chooses its semantic depth:

| Operation on `SnapshotQueries` | Semantic input and work |
| --- | --- |
| `analysis_at`, `declared_member_at`, documentation reads by identity | Route physical positions to logical modules or read declaration and syntax facts without checking bodies. |
| `signature_definition_at`, `signature_type_at` | Take a `ModuleView` and a token; prepare signatures on demand but do not check bodies. |
| `body_type_at`, `body_member_receiver_type` | Read a supplied `BodyView` in its selected body's lexical extent. |
| `module(file, cancel)` | Checks one logical module as needed and opens `FileQueries` for types, definitions, bindings, calls and completion. |
| `definition_at(file, offset, cancel)` | Routes through the matching logical module and resolves cross-file targets when applicable. |

A query constructs the projections it needs. `SnapshotQueries` can retain
per-logical-file navigation indexes for the adapter's lifetime, not across project
views. Never reuse an index with another lowering, analysis snapshot or source revision.

```text
Sema ResolvedNames
+-- bindings: HashMap<ResolvedName, Binding>
|   `-- Binding { name, resolved, owner: BodyOwner, writeability }
+-- body name facts -> relative expression/place slots and captures
`-- qualified reads -> selected identities in the matching lowering and catalog

Analyzer projections over matching source + HIR + facts
+-- ScopeIndex -> structural scopes; entries borrow canonical Binding records
+-- DeclarationSiteIndex -> analysis-coordinate ranges + canonical declarations
+-- SourceSites -> CST reference/member/type/import token sites
`-- NavigationIndex -> current module facts + Vec<(Span, LookupHit)>
```

The [binding directory](../../crates/kagari-sema/src/resolver/resolved.rs) includes unused
and shadowed binders. `binding` reads by identity; `bindings` enumerates without promising
order. Compiler/declaration/lint consumers use it without cursor lookup. Resolver
[`ActiveScope`](../../crates/kagari-sema/src/resolver/resolve.rs) holds only the current
name-to-identity map and owner; its stack and named-local declaration-time copies are
work state discarded after resolution, not published editor history.

For `val x = 1; val x = x + 1; x`, resolution selects the first `x` inside the second
initializer and the second at the tail. Both declarations remain in the directory.
Analyzer's [ScopeIndex](../../crates/kagari-analyzer/src/scope.rs) derives visibility starts
and shadow order from structure and these identities; it does not resolve names again.
Parent declaration prefixes are frozen for nested scopes/local functions, and crossing a
named function excludes enclosing value bindings. The
[declaration-site index](../../crates/kagari-analyzer/src/declarations.rs) selects in analysis
coordinates, separately from a declaration's copied/native physical location.

[SourceSites](../../crates/kagari-analyzer/src/sites.rs) recovers reference-token boundaries
from the exact retained syntax and whole-node HIR spans, preserving UTF-8/CRLF and inline
coordinates. [NavigationIndex](../../crates/kagari-analyzer/src/navigation.rs) derives type,
expression and import prefixes from the settled semantic facts. Shared catalog lookups
must agree with selected targets; a lexical shadow cannot acquire module provenance merely
because the spelling matches. Type/Value categories and equal-target glob origins survive.
Cancellation returns no partially built navigation index.

HIR retains source maps and import observations; Sema retains semantic diagnostic
and declaration evidence. Neither constructs editor lookup/path-hit vectors or
joined-prefix indexes.
`ResolvedTypeRef { ty, target: Option<ResolvedTypeTarget> }` remains semantic: aliases,
generic/Self constraints and reload evidence need the selected declaration/binder independently
of the resulting type. Moving cursor lookup does not remove that relation.

Receiver/interface eligibility is shared through Sema
[`typeck::members`](../../crates/kagari-sema/src/typeck/members.rs). Analyzer owns
`VisibleBinding` and `CompletionCandidate` presentation, ordering and deduplication; checking
retains its full argument/bound validation. Signature help and written documentation live in
analyzer [calls](../../crates/kagari-analyzer/src/calls.rs) and
[documentation](../../crates/kagari-analyzer/src/documentation.rs), not compiler call facts.
The library does not imply new LSP capabilities, hover composition or references/rename support.

This boundary follows [rust-analyzer's architecture at Rust 5f4effd57950](https://github.com/rust-lang/rust/blob/5f4effd57950/src/tools/rust-analyzer/docs/book/src/contributing/architecture.md):
semantic facade, offset/presentation services and LSP transport have separate owners.
Kagari does not adopt Salsa, arena lifetimes or that IDE-only frontend's execution assumptions;
it also owns checked compiler/reload admission. No speedup is claimed.

## Query work, reuse and publication

[`SemanticDb`](../../crates/kagari-sema/src/db.rs) owns analysis settings,
inline-file ID bookkeeping and bounded reuse. Library and package assembly remains
outside the database. It accepts a complete `SourceSnapshot` and exposes the public
`ProjectView`, `ModuleView`, `BodyView` and `DiagnosticView` facade; declaration,
signature and body preparation remain internal. This replaces `AnalysisDatabase`,
the separate Sema stage-result types and their analyzer adapters; there are no
compatibility aliases.

| API | Work and result |
| --- | --- |
| `SemanticDb::snapshot(sources, cancel)` | Prepares exact parses and lowerings, solves imports, and collects named declarations. Returns an owned `ProjectView` without checking signatures, constants or bodies. |
| `ProjectView::module(file)` | Borrows a `ModuleView` by logical `FileId`; syntax, lowering, declarations and declaration diagnostics are already available. |
| `ModuleView::signatures(cancel)` | Prepares shared signatures and aggregate validation on demand. `signature_declarations` and `signature_diagnostics` read the same stage. |
| `ModuleView::body(&definition, cancel)` | Checks a selected function, constant or static and its prerequisites; returns an optional lowering-qualified `BodyView`. |
| `ModuleView::analyze(cancel)` / `ProjectView::analyze_modules(files, cancel)` | Check one logical module or batch several, retaining completed recoverable module facts in the same view. |
| `ProjectView::diagnostics(file, cancel)` / `diagnostics_for(files, cancel)` | Check the logical modules belonging to the requested physical origins and return projected diagnostics. The batch `DiagnosticView` owns diagnostics, not semantic or executable evidence. |
| `SemanticDb::recover_diagnostics(sources, cancel)` | Reports physical diagnostics even when an inline module identity cannot be represented. It returns a `DiagnosticView`, not a project with a partial set of module views. |
| `ProjectView::check_program(root, cancel)` | Checks reachable modules as needed, rejects invalid source and returns a checked source closure, not executable code. |

The view owns its captured settings, physical sources, derived logical modules and
matching declarations. The shared signature result and completed whole-module
results are retained in that view. A selected-body query prepares its own result;
functions may need lexical ancestor scopes and runtime static initializers, but not
unrelated ordinary function checks. Batches share constant prerequisites across their
selected modules. See [constant preparation](hir-flow.md#8-how-body-prerequisites-are-prepared).

Signature preparation freezes declaration contracts and candidate indexes in one
workspace [aggregate catalog](../../crates/kagari-sema/src/aggregates.rs). A retained
module carries a visibility specification, not a reachability row. One cancellable
`CatalogView` acquires the row for a checking pass and reuses it across its lookups.
Modules in the same strongly connected component share a row; sorted and dense
rows share a 1 MiB cache budget per catalog. Active and oversized uncached rows
are pass-owned, not part of that cache budget. Declaration-only queries do not
build this graph index. Canonical inherent methods are borrowed from the catalog,
not copied into each importer. Trait bucket scans poll cancellation before
filtering visibility; hidden candidates do not consume proof checks. Whole-module
and selected-body facts share the prepared module declarations but have distinct
analysis-owned binding identities.

### Trait search budget and replay

A lookup in the [frozen index](../../crates/kagari-sema/src/aggregates/candidates.rs)
starts with a trait and a conservative receiver head plus wildcard candidates.
An unknown head needs the whole trait bucket. A known first trait input can
narrow explicit applications: scan the shorter ordered list including its
wildcards, merge in declaration order, poll cancellation, apply visibility
and exclude only provably disjoint remaining heads. A missing argument,
projection, dynamic value subject to canonicalization, binder or unresolved
input is not evidence of disjointness. Inference without a known input must
retain the wider lookup. Raw declaration scans still poll but are not proofs.

[Search accounting](../../crates/kagari-sema/src/aggregates/implementations.rs)
charges **each surviving candidate before matching**, even an arity or nested
argument mismatch. With zero checks an empty unrelated bucket can return zero;
one surviving candidate exhausts that allowance. A disjoint first input can
save the charge; two different inner types sharing both outer heads cannot.
Intrinsic proofs, projection rewrites and recursion keep their own charges
within the root. Ordinary body limits are 4,096 checks and depth 64, not caps
on declarations. Check expansion before growing substitutions: repeatedly
mapping `T` to `(T,T)` can exceed type size before depth. Neither cancellation
nor exhaustion means no solution. [Overlap](../../crates/kagari-sema/src/aggregates/implementations/overlap.rs)
asks which headers could conflict, not which goal succeeds today. Preserve
reachability, original order and both defining spans for each affected root.

A body checker owns its [trait-query memo](../../crates/kagari-sema/src/typeck/trait_solver.rs)
for one catalog view and one shared snapshot of its caller assumptions. A bound
such as `T: Family<Item = i32>` can prove membership and reduce the associated
projection without selecting an impl. Concrete selection returns an impl ID and
substitution; output instantiation consumes the same remaining search budget.
Header-only normalization is not bound verification. Its traversal reports
recovery separately from the resulting type: a subsequent rewrite can hide a
child's recovery error, but the root is still ineligible for memoization. Only
explicit roots consult the memo. Replay checks cancellation and depth and debits
the cold query's checks; neither the memo nor its assumption snapshot is published
with checked facts. Lexical extension-trait discovery is separate.

The [root search](../../crates/kagari-sema/src/aggregates/implementations/search.rs)
keeps active obligations private. Proof, concrete selection and projection
have separate keys and outcomes. The empty environment and a nonempty shared
`BoundScope` are distinct; a different nonempty snapshot runs cold. Header-only
normalization ignores caller bounds and has a distinct mode. A type with no
projection takes the direct path after the cancellation check. Unresolved
keys, cycles, independent unaccounted searches, recovery, ambiguity, deferred
projections and transient errors cannot establish reusable answers. Stable
negative answers such as an unsatisfied goal are not transient errors.

On a hit, check cancellation, remaining checks and minimum available depth
**before** returning the answer. Debit the recorded checks even though no
candidate is revisited. Depth may be required without descending. Replaying
selection can leave too little budget for associated output instantiation;
that failure is not a cached selection failure. See the [cold search](../../crates/kagari-sema/src/aggregates/implementations/tests/search.rs)
and [replay controls](../../crates/kagari-sema/src/typeck/trait_solver/tests.rs).
This borrows the required-depth witness from [rustc's search graph](https://github.com/rust-lang/rust/tree/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_type_ir/src/search_graph),
not its nested reuse or cycle policy.

### Inference and retry

Body-local [inference slots](../../crates/kagari-sema/src/typeck/inference.rs)
retain stable expression-role and type-hole IDs across solving rounds. Aliased
variables share an unbound representative or an occurs-checked solution.
Equality constraints retain independent compatible bindings after a mismatch;
projections can compare equal after substitution but are not injective. The
[callee binder matcher](../../crates/kagari-sema/src/typeck/generic_match.rs)
infers declared type arguments, not these temporary variables. For example, [LIFO equality](../../crates/kagari-sema/src/typeck/inference/equate.rs)
compares `(?U, ?T, ?T)` with `(bool, i32, i64)` from the right. It retains
`?T = i64` and still binds `?U = bool` despite the middle conflict. `Unknown`
and `Error` do not impose constraints. Neither rank nor path compression
chooses the merged numeric kind or divergence default. Only links and bindings
advance the inference revision, not allocation of a role or compression.
Expression roles use `usize`, not an eight-bit argument position. Annotation
holes use `TypeRefId`. [Resolution](../../crates/kagari-sema/src/typeck/inference/resolve.rs)
reuses inference-free children without mutating the table. At a fixed point
[the solver](../../crates/kagari-sema/src/typeck/body/solving.rs) tries numeric
(`i32` or `f64`), propagation residual and finally `never` defaults in that
order, retrying on progress. Each round restores the body checkpoint and
truncates tentative diagnostics. The final checked pass owns diagnostics and
prevents unresolved variables from entering checked facts.

A function or runtime static initializer with immediate type context can finish
in one [direct checking traversal](../../crates/kagari-sema/src/typeck/body/direct.rs).
The trial shares checked signatures but owns scratch facts for one body and a
private diagnostic buffer. An explicitly typed literal can record its scalar in
that traversal; an untyped local whose initializer depends on a later use requests
inference at the initializer. A generic struct update or a call with callable or
associated-type bounds also retries before checking its operands if type arguments
are still missing. The base or a later argument can then supply the context for
an earlier operand, such as the target of an interface conversion. On retry the
checker discards scratch facts, diagnostics and mutable environment entries, then
starts the solver from the original entry state. Cancellation takes precedence
over retry. A successful trial
only commits to the caller's checking state; the caller still checks return or
initializer compatibility, anchors diagnostics, records validity and publishes
its result. Neither trial state nor its trait memo is reused across a retry.
Constant evaluation does not use the trial. In `val step = 1; total_i64 + step`,
context reaches the literal only from a later use. Merely editing the final
inferred argument list can leave an earlier interface conversion missing.
The [later-context fixture](../../crates/kagari-sema/tests/fixtures/typeck/direct-later-context.kgr)
distinguishes that failure from an annotation already sufficient at entry.
Compare a fresh forced-solver run on checked facts, validity and ordered
diagnostics, including a cap of one. Lexical conflicts belong to the root,
not to both trial and retry. A completed call uses one finalized
`AppliedCallSignature` for argument checks and fact recording.

### Cross-view reuse

**Reuse is narrower than retention.** An old view keeps its exact HIR, source maps
and coordinates after an edit or cache eviction. A new view always prepares its own
graph and declaration sites. Bounded caches can avoid some work without carrying source-bound semantic
results across views:

- **Tier 1 – exact source and lowering.** The [source cache](../../crates/kagari-sema/src/db/source_cache.rs)
  requires the same retained `Arc<SourceFile>` allocation and parser limits. This
  preserves logical ownership, origin, extent and copied-source mappings along with
  the text. Within that parse, lowering reuse also requires the logical `FileId`
  and exact `ModuleLocation`. Equal bytes, file ID or revision alone are not enough.
- **Tier 2 – detached signatures and constant facts.** The [semantic cache](../../crates/kagari-sema/src/db/semantic_cache.rs)
  uses a conservative workspace key covering module identities, item structure,
  import participation, package scopes and relevant settings. Parse or declaration
  diagnostics bypass this key. Signature reuse restores type surfaces and supported
  free-function parameter/return facts against current declarations; catalogs and
  aggregate validation still run for the new view. Constant reuse also requires a matching owner's
  ordered initializer fingerprints and evaluation limits. Imports can use checked
  scalar facts without materializing the provider's body tables; a local query
  recomputes a diagnostic-bearing constant owner rather than replaying its diagnostics.
- **Tier 3 – detached function checking.** The [body memo](../../crates/kagari-sema/src/typeck/check/body_memo.rs)
  keys by definition, effective body structure (including the enclosing function for
  named locals), workspace and required constant-owner keys. It does not reuse the
  resolver or module-completion evidence, and does not cache runtime static
  initializer checks. Replayed facts bind to current owners and relative slots.
  Diagnostic-bearing entries require matching owner bytes and
  relative anchor geometry; unanchored diagnostics prevent reuse. A uniform shift
  can preserve those checks, whereas a trivia edit inside the owner can force a miss.

Source update checking has an additional, request-local comparison with
the installed program. Adding an ordinary free script function changes
the value namespace. It need not change a sibling's type signatures.
[Compare non-function headers and imports](../../crates/kagari-hir/src/hir/item/fingerprint.rs)
for edited modules, retaining methods, native declarations, traits and
implementations. Attributes on an edited module disable this narrower
comparison. Recompute the [workspace comparison](../../crates/kagari-sema/src/db/semantic_cache.rs)
with the old item digest only for those proven equivalent type inputs.
The package scopes, settings, implementation occurrences and participation
must still match. Only the full current key can address a cache.

The installed signatures then apply to exact, unchanged lowering arenas.
Edited owners still resolve their declarations. The [update checker](../../crates/kagari-sema/src/program/update.rs)
skips local binding comparison for the exact same published scope.
Public namespace entries can reuse that proof too, except that a closed
alias depends on normalization in its defining module. The checker still
follows qualified and constant users across unchanged scopes and rejects
changes to installed contracts. For example, a newly
added function shadowing a glob can change the result type of a call
in an untouched module. The caller's declared return type can be shared
while its body must be checked again.

For example, editing only `height`'s arithmetic can miss Tier 1 for that document
but leave the signature inputs unchanged. Other function facts can be reused when
all their keys and current bindings still match. Changing a signature or package
scope can invalidate reuse broadly; this is not a per-definition dependency graph.
Replay from scratch uses the complete frozen source and analysis settings, not a
new library assembly or a persisted cache. The [benchmarks](../frontend-benchmarks.md#hir-workloads-and-query-routes)
measure routes, not guarantees of cache hits or speedups.

Source errors can leave recoverable facts and diagnostics. Cancellation propagates
as an error, including on fallible paths that hit the cache. Checks before publication
prevent an interrupted stage from exposing unfinished facts. Completed prerequisites
or cache entries published earlier may remain reusable; cancellation is not a rollback
of earlier completed work.

Internal traversal can still return temporary values while stopping. In
[block lowering](../../crates/kagari-hir/src/lower/stmt.rs), cancellation stops the
statement loop; the optional tail is lowered afterward, the partial block is
finalized and the enclosing block restored. `lower_module_controlled` returns
structural HIR, so its analysis caller must check the shared token before accepting
it. In [closure inference](../../crates/kagari-sema/src/typeck/body/closures.rs), a
completion-query error sets the checker's sticky stop flag; its temporary `false`
is not evidence that the script diverges. Return, async and loop contexts are
restored before leaving the closure, and `BodyChecker::finish` rejects the stopped
checker's facts. For `val f = || { return 1; }; 2`, the closure's return belongs to
its own context and `2` remains the enclosing block's tail; cancelling analysis
must not publish a partial type for `f` as though divergence had been proved.

[Source preparation](../../crates/kagari-sema/src/db/source_preparation.rs)
shares one physical parse per supplied document with its logical modules, discovers
those modules and assigns parser diagnostics. On a lowering miss it lowers the module
from a `ModuleLocation` paired with the exact parse that owns it. Authored providers and editor-exported declarations follow this same path.
Inline children, including bundled ones, use their owning package's scope like
any other module.

The database retains `inline_ids`, keyed by parent `FileId` and inline module
name, so rediscovery can preserve a synthetic file ID without reusing an arena.
Returned snapshots retain their own declarations and checked facts. The analysis
environment fingerprint covers query settings. The complete request
snapshot carries the physical source capture, including bundled documents, and
the effective package scopes with aliases, prelude selections and selection
fingerprints.

[`SourceFile`](../../crates/kagari-source/src/source.rs) distinguishes `SourceExtent::Whole`
from `Inline { origin, range }`. For a whole source, `origin_id()` returns its own `FileId`.
An inline source keeps a synthetic `FileId` and the physical origin and byte range, even
when nested. Inline modules share physical text, line indexing and the request's
physical parse; their module and lowering identities remain distinct. Lowering
uses the discovered module views without finding the child again by byte range
or reparsing its text. Position queries retain original UTF-8/CRLF offsets.

`ModuleView::syntax` returns `ModuleSyntax` directly: the matching root-or-inline AST view of the retained physical
parse. Individual syntax children can still be absent during recovery.
[ModuleSyntax](../../crates/kagari-syntax/src/ast/module.rs) item/descendant traversal
includes child headers and excludes child bodies.
Attributes, documentation and lint use that boundary.
An independently supplied inline source must match a body extent in its retained
text. Analysis rejects inconsistent extents with `InvalidSourceRange`; the
low-level `lower_module` convenience documents this caller invariant.

Physical parser limits apply once, including recovery. Missing closing braces do
not discard the final token; unparsed error-node suffixes are not reparsed as child
items. Logical diagnostic projections preserve each original occurrence once.
Ambiguous missing-end errors and parser limits stay with the physical owner.
Complete physical diagnostics remain shared executable-validation evidence:
`ProjectView::check_program` rejects invalid source even when the visible
error belongs to another logical module. Program checks collect physical errors
once per origin/revision and retain each module's semantic errors.

A syntax locator belongs to its exact retained parse, not merely a file revision
or a byte range. Sharing that parse among inline views does not weaken source-unit
or declaration membership checks. Imported type inputs also carry the current unit's
refined trait surfaces, so local alias and supertrait resolution use the same
preparation as foreign imports. Navigation uses the matching declaration sites.

## Native declaration inputs and origins

Native and Script declarations share the owned HIR tables, ordinary member links,
resolution and checking. Every source-analysis module comes from authored text:
project files, SDK provider captures or editor exports, and bundled core/alloc.
Runtime registration records are not HIR inputs.

### Callable and type ownership

[FunctionImplementation](../../crates/kagari-hir/src/hir/item/function.rs) has three
tags: `Required`, `Script` and `Native`. A written `native fn` lowers without
executable evidence; a required trait member is not a Native stub. Native free
functions, receiver methods and associated functions use ordinary function
records: parameters, binders, bounds and result syntax stay on
the declaration. Sema checks that [ordinary Native declarations](../spec/standard-declarations.md#closed-provider-declarations)
are closed, including enclosing impls and obligations. Checking a client call
needs no binding. Additional Rust callable
facts such as ordered operation requirements, receiver access and a concrete result
are independently checked against the authored signature at executable admission.
A hidden concrete result does not change the declared interface result.
Constructing `Result::Err` creates an ordinary enum value, not a failure trace.

Unchecked HIR represents written paths and type syntax. Checking resolves them to
canonical declaration and associated member names, preserving the selected access route.
Compiler lowering consumes those facts instead of re-resolving the spelling.
Separately, a portable Native requirement naming an exact type must use a checked
local or accessible import exposure to that identity. A public `api::Public`
re-export can expose `api::hidden::Secret`; keeping a hidden declaration for
checking does not by itself authorize a portable reference to it.

[NativeTypeDeclaration](../../crates/kagari-hir/src/hir/item/adt.rs) owns nominal
interface fields with ordinary `FieldId`, visibility, type and `Var`/`Val` writeability.
Field reads preserve the declared value type: a scalar remains a scalar, while an
ordinary managed object field yields an object handle.
These frontend facts supply no Rust offsets or field adapters. Unsupported Native
field execution remains rejected by executable lowering/admission; existing checked
Host path routes remain distinct. Declaring a field does not enable a new Runtime route.

Builtin interpretation belongs to the [language/type owner](../../crates/kagari-sema/src/language/types.rs),
not a registration or storage classification. `String` uses
`DefinitionKind::NativeType` with a reserved canonical identity. Portable inputs use
`TyKind::Builtin(BuiltinType::String)`, not a raw `TyKind::NativeObject` naming
that identity. [Common declaration preparation](../../crates/kagari-sema/src/db/declarations.rs)
checks constructor visibility, arity, fields, bounds and Host-category conflicts.
The identity tags do not change Runtime Host behavior.

`host struct Player;` declares an external Host handle, distinct from an ordinary
opaque `native struct Player;`. Both lower to `NativeTypeDeclaration`; the Host
modifier selects `DefinitionKind::HostType` rather than `DefinitionKind::NativeType`.
The parser accepts a generic parameter list on either form, but Sema rejects it on
a Host declaration even when the type is unused. Neither form has a Script struct
constructor. For two `Player` handles, `a === b` and an explicit `PartialEq` impl
are rejected.

`native fn bounce(p: Player) -> Player;` needs no Rust passing policy to type-check.
[Compiler executable admission](../../crates/kagari-compiler/src/source/admission.rs) reports
`MissingHostSchema` for a reachable Host declaration without matching schema
evidence, even with no fields or calls. An authored SDK provider supplies separate
schemas and paths through `HostRegistrations`; a Native callable involving a Host
also needs the appropriate passing policy. Neither the marker nor the signature
allows a Rust loan across `await`.

### Editor documents and import scopes

The [SDK disk exporter](../../crates/kagari/src/declaration_export.rs) takes
`&[ModuleDecl]` of authored text and canonical owners. It validates syntax and
publishes the bytes without rendering or resolving references. The editor resolves
the written imports in its own request; no resolution sidecar is published.

[`kagari_source::declaration_tree`](../../crates/kagari-source/src/declaration_tree.rs)
recovers each logical owner from its path and captures the file by its normalized
physical path. Open and discovered copies of the same path share a file record;
discovery updates its disk base and module binding without replacing an open overlay.
Even with unchanged bytes, a corrected binding invalidates analysis. The
[project settings](../spec/packages.md#editor-declaration-exports) supply ordinary
aliases for available exports. The editor mounts the embedded prelude for a nonempty
[Std selection](../spec/packages.md#editor-declaration-exports). An exported
file named `prelude.kgr` has no effect on this selection. Navigation to exported text uses its actual file URI
and parsed range. Neither the editor nor its documents need Runtime bindings.

For disk projects, `EditorWorkspace::analyze_files` groups physical files by owning
`PackageSelection`. Each group analyzes a `SourceSnapshot` projection with canonical
module identities and the selected closure's `PackageEnvironment`, including
applicable export aliases. Two groups may read the same `FileId`, revision and
overlay while resolving imports differently. Equal declaration names do not transfer
resolution facts. [Contextual navigation](../spec/packages.md#graph-resolution-and-locking)
compares physical target spans.

The [shared library assembly](hir-flow.md#3-how-inputs-become-loweredmodule)
places packaged core and alloc documents inside the snapshot rather than having
`SemanticDb` select or inject them. Supplemental documents cannot replace bundled module
identities. Source owns declarations, fields, bounds and complete Script bodies;
Sema still checks canonical language-role identities and shapes.

Standard import selection is outside HIR. The SDK selects standard imports when
stdlib is explicitly installed, as in CLI and Web. Editor selection comes from
the published declaration tree. Both routes supply the same
[scope contract](hir-flow.md#4-how-hir-prepares-import-inputs):
`PackageScope.prelude` names the exact module independently of aliases. The solver
adds an edge to an accessible selected prelude and exposes its public type and
value names as weak private bindings, without adding a written import or re-export.

Package aliases, including `core` and `alloc`, make paths available but add no
blanket participation. Written imports, resolved qualified references and the
selected prelude contribute to reachable contracts for program and impl checking.
[Lowered async functions, blocks and closures](../../crates/kagari-hir/src/imports/participation.rs)
add a direct edge to the exact `core::future` owner when uniquely present. This
keeps the authored `Future` reachable without inserting a name or an artificial
import. Package membership still makes a participating package's modules reachable;
reachability does not grant access to private members.

The [orphan rule](../../crates/kagari-types/src/ownership.rs) uses the
impl package, not the defining module. Owning the trait suffices.
For a foreign trait, scan the receiver then trait arguments: require a local input
type with no uncovered impl parameter before the first local type. Bounds,
signatures, overlap and visibility remain independent checks. This rule includes
`From`/`TryFrom` for Host types; it is not the rule for inherent impls.

To reproduce the request, restore its [AnalysisInputs](../../crates/kagari-sema/src/analysis/inputs.rs)
(source root and query limits) **and** supply its complete frozen source snapshot,
including the bundled documents and effective package environment.
These inputs permit analysis without an execution registry; successful client
checking does not prove that an executable Host path or binding exists.

### Origins and the same call in the SDK and editor

For example, consider the same `api::answer()` call against a hypothetical
`pub native fn answer() -> i32;`:

| Input path | Work and observable source metadata |
| --- | --- |
| SDK authored provider | Parse the captured provider document and check the call under the supplied package scopes. The declaration has a source range in that capture; admission separately matches executable evidence. |
| Editor document | Parse the exported copy with project source under editor-projected package scopes. Navigation points to the real exported file at the parsed declaration's range; no executable binding is acquired. |

The same source semantics apply when module identities and effective package edges
match. A collected [Declaration](../../crates/kagari-sema/src/declarations.rs)
carries a `FileSpan` with physical file identity, revision and range. HIR source
maps instead hold byte `Span`s in the matching lowering, including recovery
anchors. `LoweredModule` retains its source; file-level syntax queries retain
the logical AST view. This does not make every
recovered node navigable, nor give builtins without authored declarations a target.

This separation follows matching Rust mechanisms, not Rust's lifetime model:
[ForeignItemKind and TraitFn](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_hir/src/hir.rs)
separate bodyless foreign signatures from required/provided trait members, and
[AST lowering](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_ast_lowering/src/lib.rs)
records definition correspondence during construction. Kagari retains its own owned
category tables, owner-checked local IDs, GC and explicit execution/binding checks.

## Checked handoff and registered inputs

[CheckedAnalysis](../../crates/kagari-sema/src/lib.rs) represents the checked
single-module boundary. [CheckedProgram](../../crates/kagari-sema/src/program.rs)
captures the root's reachable import closure from one snapshot, rejects error
diagnostics and retains each module once, including cycles/diamonds. Its order is
deterministic, not a topological execution order. The compiler's
[`CheckedCompilation`](../../crates/kagari-compiler/src/source/admission.rs) borrows
this closure through checked source views, matches independent provider evidence,
and checks initializer provenance. A checked single module alone is not a complete
compiler input. Sema does not admit executable provider records, emit code or run
runtime static initializers.
No writable identity allocator crosses the handoff.

SDK-authored Native providers supply callback-free evidence to admission separately
from source analysis. Sema checks the [packaged core modules](../../library/core/src/lib.rs)
as ordinary source; resolving `core::cmp::PartialEq` needs no stdlib installation.
To analyze a call to an optional Native method, supply its authored declaration in
the selected source closure. Loading still requires matching executable bindings.

Ordinary Script defaults follow the same body/call path as other functions:

```text
Authored Script body -> Script header + frozen Body
BodyOwner::Function(f) -> body_root -> BlockId -> expressions and checked ResolvedCall facts
CheckedBodyInput -> ordinary generic instance planning -> executable body/calls
```

Omitting an impl method inherits its default; a matching explicit implementation
wins, and a signature mismatch is rejected. The implementing type
receives no synthetic HIR function for an inherited default. Compiler materialization
applies trait, receiver, method and associated-output arguments to the selected
trait-owned body. Required members remain required. A trait default has
implicit `Self` and must be Script; an explicit closed impl member can be Native. Signature queries
expose contracts without claiming body validation. The SDK checks authored provider
signatures before preparing Rust bindings. Retained snapshots keep checked facts
and node tables together.

Interface tables retain `method_origins` linking an impl-owned placement to its
canonical authored trait member. [Contract verification](../../crates/kagari-exec/src/exec_types/verify.rs)
checks the claimed inheritance, placement and selected implementation identity; [body materialization validation](../../crates/kagari-exec/src/exec_types/materialization.rs)
checks emitted Script identities against portable source/body records already validated
against instructions by [bytecode program verification](../../crates/kagari-bytecode/src/program.rs).
These establish internal consistency and materialization provenance, not installed
library semantics: an artifact can change a body and its carried evidence together.
The records require neither a physical source file nor a complete authored-source manifest.

Script defaults follow ordinary checked body selection and materialization.
A private closed Native helper used in a default is an independent executable
import. [Native linking](../../crates/kagari-runtime/src/code/native.rs) checks
its declaration and selected implementation against the installed provider;
it does not reconstruct the Script expression or rerun trait selection.

Source lowering records the checked source manifest. Retaining the source text
in an artifact is optional; portable execution itself needs no source package.
Exact source-package construction requires that manifest; an independent executable
without one reports `SourcePackageError::MissingManifest`. Exporting editor files
later cannot supply that evidence. See [source package ownership](../architecture.md#source-package-inputs).

Ordinary interface relationships are owned by
[AggregateCatalog](../../crates/kagari-sema/src/aggregates/relationships.rs).
Inference and member lookup enumerate applicable native/script implementations and
parent applications under caller bounds. If/match inference intersects candidates
across all normally completing arms before choosing a unique most-specific result;
ambiguous intermediate pairs cannot discard a candidate needed by a later arm.

For a [conditional blanket impl](../spec/traits.md#blanket-trait-implementations),
method inference uses call arguments and the expected result to form the requested
trait application. The matcher binds the receiver and ordered trait arguments
together, proves the substituted bounds and normalizes associated outputs.
For `value.try_into()`, Sema records the selected library impl method, not a call
to `try_from`. Its authored body lowers to the ordinary qualified trait call;
impl arguments precede method arguments at materialization.

Method selection and implementation counts use the catalog's shared bounded search.
The aggregate matcher charges each visited candidate, then rejects a different
trait identity or argument arity before canonicalizing nested value types. That
canonicalization cannot change either root property. Matching headers still use
the shared precise matcher, including generic/blanket constraints, associated
outputs and ambiguity checks.

For `point.draw()`, discovering which interfaces are available starts with a
receiver and no trait name. The frozen catalog groups references to its
existing implementation arena by outer receiver constructor. Discovery
merges the exact head and wildcard bucket in definition order. A headless
receiver can match only wildcard headers because substitution preserves a
fixed outer constructor. Keep the package filter and full header check,
including the equality of the substituted receiver, as well as cancellation
and the existing selection limits. This cross-trait query still depends on
all candidate inputs. Adding an implementation can introduce a previously
unseen trait. No selected results survive outside the query.

`ImplementationSearchContext` carries the caller's generic assumptions, candidate/
depth limits and cancellation token. Searches check cancellation even when there
are no candidates, and distinguish no unique match from cancellation or exhaustion.
Application/body checking reports exhaustion as a compilation limit, while analysis
owners reject cancellation before returning completed signature, snapshot or body
results.
Lowering retains instantiated caller assumptions and propagates cancellation and
search exhaustion as distinct errors. Local method lookup in `TypeTable` maps the
catalog's selected implementation to a local function; it does not run another
recursive solver or substitute a fresh uncancellable context.

[TypeTable](../../crates/kagari-sema/src/typeck/table.rs) records interface
construction/upcast decisions and the exact applied interface/setter identity for
indexed writes. For `values[key] = next`, checking resolves `Index<K>::Output`
and the matching `IndexSet<K, Output>` application; lowering consumes that checked
selection without rediscovering members or storage capabilities. Builtin Array
positions use `u64`; other keys require the ordinary applied protocols. Registered readonly Map/Set occurrences describe
host/storage types only; trait signatures carry no collection-access field.

## Optional source-tool facts

`ModuleView::body_eligibility` and `BodyView::eligibility` report positive evidence owned by the body checker,
not a judgment based on whether a retained diagnostic happens to overlap a function.
The checker records validity on the per-body result before diagnostic truncation.
Eligibility also depends on the matching analysis environment. Parser, declaration/import and shared-signature validity is
computed before bodies and travels with each retained file analysis. An invalid
shared snapshot disables semantic optional queries conservatively; a local body
error does not invalidate another successfully checked body. This evidence never
authorizes compilation: `ProjectView::check_program` retains the strict gate.

`ModuleView::static_initializer_eligibility` supplies the corresponding completion
evidence for a static initializer. Invalid initializers cannot supply optional
semantic facts merely because their source nodes were lowered successfully.

Lint's private [usage projection](../../crates/kagari-lint/src/usage.rs) walks eligible
canonical bindings, expressions, places and resolver-owned captures, including closures
and async blocks. It enumerates the binding directory, not an editor visibility index.
Closure parameters retain their separate parameter classification. Shadowed
bindings keep distinct declaration identities;
member/index writes read the receiver without rebinding its slot, while direct and
compound assignments count slot writes. Rule consumers decide whether those facts
warrant a diagnostic. HIR does not own rule names, severity or suppressions.

Module owns [attribute facts](../../crates/kagari-hir/src/hir/attribute.rs). Lowering binds
each fact directly to its declaration/member ID and preserves source order; it does not
collect a second AST walk or recover targets by matching spans. Associated requirements
without defaults keep their member target, and grouped uses keep one authored target.
Typed target lookup follows the declaration, member or authored use record and reads its
full origin. Separate name ranges support navigation and name diagnostics.

Declaration preparation owns generic attribute-name diagnostics, including for local
declarations. For example, report `UnsupportedAttribute` for `#[reflect]` and
`UnknownAttribute` for `#[unknown]` at the authored attribute span. Carry the error
in the declaration and signature diagnostics, not the selected body's own diagnostics: an invalid
header makes bodies in that file unavailable. Full analysis must aggregate the same
error once rather than rechecking names in `analyze_parsed`. The normalized
attribute path splits at its first `::` for tool consumers. Qualified names
remain opaque to declaration checking, including on transparent aliases.
Only the exact built-in spelling can select a language role or derive.

Lint's private [attribute projection](../../crates/kagari-lint/src/attributes.rs) pairs
the typed fact with its declaration range and an optional logical child-module identity
selected directly by `ModuleId`. An attribute on
`mod child;` therefore identifies the same module as an external `child.kgr`, rather than
relying on physical range containment. Inline child contents belong to their own analysis.
The linter owns supported target kinds and argument/ID validation without rewalking AST;
ranges still delimit lexical effects. Ordinary language checking preserves tool metadata.
