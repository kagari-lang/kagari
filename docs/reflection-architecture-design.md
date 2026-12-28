# Compile-time reflection and runtime metadata

> [!NOTE]
> **Design for review.** [Compile-time reflection](#compile-time-reflection)
> covers the frontend Rust SDK. The [runtime proposal](#1-architectural-position--plane-split)
> remains deferred. Its RF1–RF3 phases have separate acceptance criteria.
> [Reflection semantics](spec/reflection.md) and the
> [downcast plan](interface-downcast-plan.md) retain their existing scope.

---

## Compile-time reflection

**Proposed scope.** The primary consumer is a Rust framework running a
separate generation step. Kagari supplies a read-only view of declarations
and their meaning in a selected source snapshot. Metadata is the information
attached to a declaration. Reflection is the way tools find that declaration,
read the metadata and ask what its types mean. An unannotated type is just
as discoverable as an annotated one.

A generator can produce Kagari source, Rust bindings, documentation or a
schema. Each consumer interprets its own attributes. The SDK does not run
generators. The [attribute proposal](#attribute-namespaces) broadens which
paths the frontend accepts within the existing grammar. It introduces no
custom derive, compiler plugin, build hook, CLI command or serialized
interchange format. A future CLI could consume the same Rust API.

### Two independent operations

```text
Framework build step
  authored inputs + selected dependencies + provider declarations
    -> frontend snapshot -> declaration queries -> optional signature queries
    -> framework emits ordinary files

Normal Kagari build
  authored inputs + generated files + same dependency and provider selections
    -> ordinary package acquisition and full checking -> compilation
```

The first operation can run in a frontend-only Rust process. It requires no
MIR lowering, executable specialization, bytecode, linking, VM, JIT or AOT.
The second can start in a new process with no reflection session. No
reflection result grants permission to skip a check. Generated files obey
the same visibility, coherence, diagnostic and reload rules as authored
files. Stripping optional metadata from a built artifact cannot affect
either source operation.

For example, consider a module using two attribute namespaces.

```text
use std::collections::HashMap as Dict;

type Records<T> = Dict<i64, T>;

#[codec::schema("container")]
pub struct Container<T> {
    #[codec::rename("items")]
    #[editor::hidden]
    val data: Records<T>,
}

mod generated;
```

A documentation generator reads the spelling `Records<T>`, the private field
and its rename attribute. A binding generator also asks which type that
spelling denotes. With the selected Std declarations it finds the definition
of `HashMap` applied to `i64` and the **binder of Container's T**. Changing the
import can change that answer without editing the field. A generator that
needs field access can emit a child module in the same package, where
[ordinary visibility](spec/modules.md) permits access. Generating the same
access in an unrelated module must fail the normal check.

### Rust SDK and ownership

Use one view over existing frontend facts. A standalone client prepares a
source snapshot through [package acquisition](spec/packages.md) and the
selected provider declarations. An embedded client can borrow an existing
[`ProjectView`](../crates/kagari-sema/src/db/views.rs) and avoid loading or
parsing the project again. Both paths must give the same answers for the same
inputs. The public entry point must be usable without linking the execution
stack. Decide the crate location from this dependency boundary.

| Owner | Source of truth |
| --- | --- |
| Package and source layers | Selected package instances, aliases, dependency closure, normal or test selection, overlays, physical files and revisions |
| Syntax and HIR | Ordered declarations, written type syntax, inline modules, generic binders, [attributes](../crates/kagari-hir/src/hir/attribute.rs) and source sites |
| Sema | Namespaces, import and export bindings, checked signatures, aggregate contracts, trait and implementation selection |
| Reflection SDK | Typed read-only access to those facts, explicit query depth, origins and diagnostics |
| Framework | Selection of inputs and outputs, attribute policy, escaping, generation, file updates and rebuild scheduling |

Use the [semantic database](../crates/kagari-sema/src/db.rs) directly at the
frontend boundary. Reuse the [source session's](../crates/kagari/src/engine/source.rs)
parse handoff from package discovery to `SemanticDb::configure_batch`.
Standalone callers can create a project view without constructing an engine.
Keep one module traversal and borrow its declarations. A second owned
declaration tree for export would duplicate the frontend's facts and
require separate source maps. If a required fact
is private to Sema, expose a focused query at its owner. Keep HIR arenas,
mutable database internals and executable IDs out of the public contract.

This Rust sketch illustrates the two query depths on one snapshot.

```text
let declarations = Declarations::for_package(&project, &package, cancel)?;
let signatures = declarations.signatures(cancel)?;

for record in declarations.structs() {
    for field in record.fields() {
        let written = field.ty();
        let resolved = signatures.resolve(written, cancel)?;
        generator.field(record, field.attributes(), written, resolved)?;
    }
}
```

A consumer that only lists declarations omits the signature request.
The SDK's `declarations.signatures(cancel)?` in this sketch requests checked facts.
The underlying `ModuleView::signatures()` can succeed with recovered
facts. Gate the checked view on Sema's [shared signature validity](../crates/kagari-sema/src/db/signatures.rs)
(`declarations_eligible`) and surface `signature_diagnostics` for affected
modules on failure. Avoid the full project diagnostics path here because
it can request constants and body analysis.

Handles borrow the immutable view. Queries accepting a handle must enforce
its snapshot and owner, including across two simultaneously live projects.
A tool needing an owned result copies its chosen data before dropping the
snapshot. No global registry or separate reflection cache is required.

### Query depth and completeness

1. **Declarations.** Read module membership, syntax, attached attributes,
   visibility and written signatures from the captured sources. Parse each
   physical document once per capture, including inline modules. Existing
   parsing and HIR lowering may visit bodies. Listing does not request
   signature checking, body type checking, constant evaluation or execution.
   Unresolved references are preserved as syntax. A call to a helper that
   will be generated later can remain unresolved in a body.
2. **Semantic queries.** Request the existing name and signature facts,
   including `names()`, `signature_declarations()`, `signatures()` and
   `aggregates()` where appropriate. Sema can prepare a shared signature
   environment on the first request. Laziness applies at the boundary
   between declaration and signature work, with no per-field cost promise.
   Report ambiguous, inaccessible, incomplete and invalid references with
   source diagnostics. Never infer identity from a display name.
3. **Applied types.** Given an explicit type application, ask Sema for
   substitution and bound checking in its declared environment. For
   `Container<Point>` the member type refers to the selected `Point`
   declaration. Preserve open parameters and unresolved projections in
   generic contexts. Return a deferred answer with its obligations if
   they depend on a caller. Reject invalid applications. This query does
   not enumerate all potential instantiations or emit executable code.

The first two levels are required. Applied-type queries extend the same
semantic view. No query implicitly deepens into checking an expression,
evaluating an initializer or inspecting runtime values. If existing Sema
cannot answer a request at signature depth, report that limitation
explicitly until the owning query exists.

### Declaration coverage

| Surface | Required information |
| --- | --- |
| Packages and modules | Package instance, logical path, physical origin, inline ownership, imports, namespaces, aliases, re-exports and visibility |
| Structs and value structs | Unit or field form, declaration order, field names, types, visibility and `val` or `var` |
| Enums | Variant order, names, positional payloads and named labels with corresponding types |
| Aliases and type expressions | Written spelling and nested syntax, alias target, resolved definition and applied arguments, including arrays, tuples, callable types and associated projections |
| Functions and methods | Owner, receiver, parameter names and types, return type, async flag, generic scope, required or provided implementation |
| Traits | Supertraits, associated types and constants, bounds, required members and defaults |
| Implementations | Inherent or trait head, receiver, trait arguments, constraints, associated definitions, methods and origin of built-in derives |
| Generic declarations | Ordered binders, owner identity, inline bounds, where predicates and substitutions |
| Constants and statics | Names, declared types where present, mutability where applicable and initializer source locations |
| Host and Native declarations | Declared interfaces from selected providers, including signatures and exposed members, with no installed callbacks, storage or object layout |

List written items in source order within a module. Enumerate modules in a
deterministic package and logical path order. Keep source declarations,
re-export paths and synthesized implementations distinguishable. An alias
must not duplicate its target in a definition walk. Module-level reflection
excludes local declarations inside executable bodies.

A trait query distinguishes listing candidate impls from proving an
obligation under specified bounds. Use Sema's coherence and selection rules.
Distinguish a proven implementation, a bound supplied by the caller, an
unsatisfied obligation, an open obligation and an error. Do not select the
first matching name. Traverse recursive signatures by references to
definitions and arguments, without recursively expanding the entire graph.
First expose declared implementations, bounds and applications already
present in checked signatures. General proof and caller-supplied application
queries belong to a later slice and must use the existing Sema solver.

### Attribute namespaces

The [attribute grammar](spec/syntax.md#module-structure) and
[classifier](../crates/kagari-sema/src/language/attributes.rs) accept open
qualified paths. Built-in names include `meta`. The examples use the
current lint policy. The [lint migration](check-and-lint-architecture-design.md)
owns its later spelling change.

| Name form | Owner | Behavior |
| --- | --- | --- |
| One segment, e.g. `derive`, `test`, `allow` | Kagari and its official tools | Reserve these names. Diagnose unknown or unsupported names through the existing frontend rules. Each owner validates its own arguments and targets. |
| Two or more segments, e.g. `codec::rename`, `editor::panel::hidden` | The tool identified by the first segment | Preserve the complete path and payload without registering a plugin, importing a package or executing a callback. The consumer interprets the remaining segments. |

```text
#[derive(Debug)]
#[codec::schema("point")]
pub struct Point {
    #[codec::rename("horizontal")]
    #[validate::range(min = 0, max = 100)]
    pub var x: i32,

    #[codec::skip]
    #[editor::skip]
    pub var y: i32,
}

#[tool::allow(unused_parameter)]
#[rpc::handler(id = 7, auth = true)]
pub fn ping(sequence: i32) -> i32 {
    1
}
```

The two `skip` attributes are independent. A consumer selects an exact
namespace segment, then matches the remaining path. A `use` alias cannot
rename a namespace. A qualified `rpc::allow` cannot suppress a lint and
`codec::derive` cannot request a built-in implementation. Qualified paths
do not expand macros, establish dependencies, grant privileges, change
layouts or implicitly publish metadata in bytecode.

The parser still rejects malformed input and enforces the existing outer
attribute sites and value grammar. For example, `#[codec::rename(make())]`
is invalid syntax. The frontend accepts a well-formed `#[codec::renmae("x")]`.
The codec tool can diagnose the unknown operation at its source location.
A misspelled namespace can go unnoticed if no consumer claims it. A framework
that needs strict checking can validate the namespaces in its own inputs.
No global registry is required.

Frameworks can use qualified paths directly and need no `#[meta(...)]`
wrapper. Do not reinterpret existing `meta` entries as paths or automatically
export tool attributes. The deferred RF1 proposal below owns any future
runtime export role for `meta`. Removing or repurposing that built-in would
require updating RF1 and its consumers together.

The [Rust Reference on tool attributes](https://doc.rust-lang.org/reference/attributes.html#tool-attributes)
also delegates interpretation to the tool named by the first path segment.
Rust recognizes a tool prelude. Kagari uses open namespaces so a separate
Rust generator can consume source without installing anything in the compiler.

### Coordination with lint and tooling

The lint owner controls the transition from `tool::allow`, `tool::warn` and
`tool::deny` to the single-segment `allow`, `warn`, `deny` and `expect`.
Preserve the active lint policy until its migration lands. Afterwards, an
opaque qualified path alone supplies no lint policy. Do not provide a second
set of lint aliases or dispatch by the last path segment.

Use the same path classification for declaration checking, [transparent
aliases](../crates/kagari-sema/src/typeck/aliases.rs), attribute completion
and change detection. Review any check specific to the `tool::` prefix
against the merged lint implementation. Keep official attributes that
affect compilation in the corresponding semantic dependencies. A tool-only
edit must refresh reflection data and any consumer that reads it, even when
semantic products can be reused. If generation changes ordinary source,
the normal build observes that change.

Before accepting CT1, verify that two tools can annotate one field, an
unknown bare name still fails, a qualified attribute works on a type alias,
and a qualified lint lookalike has no effect on an official rule. Check
that editing only a tool argument updates the reflected value and source
range without changing an unrelated derived implementation.

### Metadata and diagnostics

Follow the [attribute grammar](spec/syntax.md#module-structure) and existing
target rules. Retain the attribute path, bare versus assigned versus
argument form, argument order, optional names, nested lists, path spelling,
literal tokens and source ranges. Preserve repeated keys and attributes.
Offer exact path and namespace filtering over the same ordered entries.
Expose the owning declaration or member and the full attribute site so a
framework can diagnose its own keys. Do not evaluate strings as code or
impose the runtime export format's key policy.

The view covers declarations and attributes retained under the selected
configuration. [HIR lowering](../crates/kagari-hir/src/lower/attribute.rs)
omits `cfg` once selection has consumed it. Match normalized path segments
and use the source site for exact spelling. Inspecting discarded branches
would require a syntax query outside this view.

All source locations refer to the matching physical revision and half-open
UTF-8 byte ranges. Include private declarations in explicitly selected
source inputs. Reachable dependencies supply resolution context. Returning
their full declaration inventories requires explicit selection and available
source. A declaration-only provider exposes only its supplied surface.

Use the frontend's diagnostics and cancellation token. A generator requires
complete discovery and valid syntax for its selected inputs. Signature
failures block requests for checked facts, while a declaration-only client
can still inspect valid syntax. Recovered editor facts must remain marked
incomplete. No cancelled or failed query publishes a successful partial
answer. A framework reports its own validation errors against the same
source sites and publishes outputs only after its required queries succeed.

### Reading attributes from Rust

A caller reads the attributes of a declaration in the selected snapshot.
The SDK supports raw inspection and typed reads. An optional Serde adapter
could consume the same view.

For `#[rpc::handler(id = 7, auth = true)]` on a free function, a framework
that permits at most one handler per function can use the following pattern.

```text
for function in declarations.functions() {
    let Some(attr) = function.attributes().one("rpc::handler")? else {
        continue;
    };
    let id = attr.require::<u32>("id")?;
    let auth = attr.require::<bool>("auth")?;
    let timeout = attr.get::<u64>("timeout")?.unwrap_or(3000);
    generator.handler(function, id, auth, timeout)?;
}
```

The framework requires an explicit authentication choice and defaults only
the timeout. An unknown `autth` cannot silently disable authentication.
For strict validation, the framework first visits all `rpc` entries on the
selected declarations and members. It checks operation names, allowed
targets and argument keys, then checks uniqueness of IDs across functions.
An exact match alone would miss `rpc::handlr`. These checks need no
signature lookup.

#### Finding occurrences

All supported owners expose one borrowed `attributes()` view. Put the lookup
operations on that view so fields, functions and associated members share the
same rules. The variant grammar accepts a name and a payload without attributes.

| Operation on the view | Result |
| --- | --- |
| Iterate | All retained occurrences in written order, including target and site |
| `one(path)?` | Zero or one exact match. On a second match report both sites |
| `named(path)` | Every occurrence of the exact path, including duplicates |
| `in_namespace(name)` | Qualified paths whose first segment matches exactly |

Match normalized segments, so `rpc` never selects `rpc2`. For a presence test
use `attrs.named(path).next().is_some()`. For repeatable handlers, iterate
`function.attributes().named("rpc::handler")` within the function walk.
The same composition works for types and fields. No per-kind project
shortcuts or dedicated path index are needed. Reuse the ordered
[`attribute_sites()` and item ranges](../crates/kagari-hir/src/hir/item/source_map.rs)
so each lookup visits only the owner's occurrences. Avoid copying the
module's attributes into a second tree or scanning them for each field.

#### Reading values

Keep a borrowed view of the [HIR attribute form](../crates/kagari-hir/src/hir/attribute.rs).
Distinguish a bare marker, an assigned value, and an argument list including
an empty one. Preserve positional and named entries, repeated keys, nested
lists, literal tokens and path syntax. An assigned value is available through
the raw form. It does not become positional argument zero.

- `attr.get::<T>("id")?` returns `None` only for an absent key in an argument
  list. `require::<T>` reports the missing key at the attribute. Both reject
  duplicated requested keys, malformed values and lossy conversions.
- `attr.positional::<T>(0)?` reads the first unnamed entry, counting only
  unnamed entries. A missing position is an error. Reading arguments from
  a marker or assigned form reports a form mismatch.
- Begin with booleans, fixed-width Kagari integers and plain strings. Reuse
  the [literal decoders](../crates/kagari-source/src/literal.rs). Check
  unsuffixed integers against the requested type. An explicit suffix must
  match that type and the value must fit. For `u32`, accept `7` and `7u32`,
  reject `"7"`, `7u64` and `4294967296`. Reject `256u8` even when the host
  could hold its magnitude. No interpolation or expression evaluation.
  Reading one key leaves validation of unrequested arguments to the caller.
- In `request = protocol::Ping`, the value is a path. No string conversion
  or name lookup happens during argument decoding. A future consumer can
  request a separate Sema lookup with the declaring scope and an explicit
  type or value namespace. Never resolve the attribute's own name this way.

Use the owning attribute and [argument sites](../crates/kagari-hir/src/hir/item/source_map.rs)
for diagnostics. Anchor a bad argument at that argument, a duplicate at
the second occurrence with the first as a related site, and a missing
argument at the attribute. HIR currently records outer argument spans.
For nested errors use the enclosing recorded site unless a narrower span is
available from the matching syntax. Do not invent subranges from printed text.

#### Optional Serde adapter

A framework with several named options can define its own Rust schema.

```text
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Handler {
    id: u32,
    auth: bool,
    #[serde(default)]
    timeout: Option<u64>,
}

let config: Handler = attr.deserialize()?;
let timeout = config.timeout.unwrap_or(3000);
```

Defer this adapter until a consumer needs schema-based decoding. Keep it
behind an optional Rust feature. It requires no HIR serialization derives.
Supply named arguments
as [Serde map entries](https://serde.rs/impl-deserializer.html) using the
same checked scalar reads and sites. A misspelled `autth` can then produce
an error at that argument through
[`deny_unknown_fields`](https://serde.rs/container-attrs.html#serdedeny_unknown_fields).
Missing fields and errors without a current entry use the attribute site.
Reject duplicate keys before a map can overwrite them. Restrict this adapter
to named scalar arguments initially. Use raw reads for paths, mixed forms and
nested lists. No JSON round trip, public wire schema or additional attribute
tree is required. When added, compare adapter and typed reads for the same
integer bounds, duplicate keys, missing defaults and diagnostic sites.

### First generation and subsequent builds

The framework owns the output list. The SDK accepts ordinary source
snapshots, including virtual inputs. It needs no generated-file flag.

1. Before module discovery the framework supplies empty virtual text at
   each output path it owns, such as `generated.kgr` for the root example.
   Mask stale outputs at those same paths on every generation pass. Never
   overwrite physical files to prepare this view. Preserve normal path,
   alias, dependency and module discovery checks. An unrelated missing
   module or two competing child paths remain errors.
2. Request only the facts needed for generation. An empty child satisfies
   discovery but supplies no symbols. If the input declares
   `val data: generated::Row`, a declaration query can read that spelling.
   Even if another module needs `Row` in a signature, the shared signature
   environment can be invalid for the whole generation pass. Use declaration
   queries where spelling suffices. If checked types are essential, put the
   shared contract in authored source or supply an earlier generation stage.
   Report an unresolved cycle without retrying to a fixed point or using
   stale output as type evidence.
3. The framework validates and stages the new outputs, checks that its
   generation inputs are still current and publishes a consistent set.
   Keep unchanged bytes untouched and remove only obsolete files owned by
   that generator. A failed run must not trigger a build of stale results.
4. Capture the actual sources including the generated modules for the
   normal build. Drop the generation overlay. Missing output, inaccessible
   fields, conflicting impls and invalid bodies fail at their ordinary
   owners. A running installation receives changes only through the
   existing [activation contract](spec/module-activation.md).

### Reuse and invalidation

Follow the [incremental compilation model](incremental-compilation-model.md).
Within one view, reuse the existing declaration and signature queries.
Across revisions, rebind logical identities through the frontend. Never use
a byte offset, unqualified name, HIR slot or runtime ID as a durable key.
Old snapshots retain only their own observations. Release them when the
request ends.

Initially walk the selected declarations on each generation request and
compare generated bytes before writing. A previous empty result must not
hide the first handler added to an existing function or a new module.
Likewise, removing the last match must clear obsolete output. If a framework
later skips generation, account for the full selection and its membership,
attribute edits, member order, resolved dependencies, provider selection
and generator configuration and version. A semantic fingerprint that omits
tool attributes cannot on its own validate a generator result. A body-only
edit can move source locations without changing a schema. Refresh diagnostic
sites independently of output equality. Do not add a second project-wide
index or persistent cache without a measured need.

### Design reference

Rust 1.92.0's rust-analyzer separates a mutable
[`AnalysisHost`](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/ide/src/lib.rs#L154-L179)
from a queryable snapshot. Its host cancels outstanding snapshots on edits.
Kagari already has immutable project views and explicit cancellation. Reuse
their lifetime rules and keep generation in the framework. This avoids
adding expansion order, compiler plugin loading or generation-specific
invalidation to the language.

### Delivery and acceptance

**In progress.** Deliver CT1 and CT2 in one pass.
The steps below are ordered checkpoints within that pass. Each step uses
the preceding contracts. Run focused tests as each boundary becomes usable.
CT3 and RF1–RF3 have separate entry criteria.

**CT1a checkpoint.** `kagari-reflect` selects one package from an existing
`ProjectView` through `Declarations::for_package`. Standalone tools prepare
that view with `SemanticDb`. The selection holds only ordered module borrows.
The CLI prototype, serialization and generator-owned file policy are absent
from the shipped dependency graph. The normal/build graph contains only
Base, Source, Syntax, Types, HIR and Sema within Kagari. The focused inline
selection test passed with cold signatures, no body checks and cancellation.
The structure, workspace format, Clippy and diff checks passed locally.
Full workspace tests and platform coverage remain with CI.

**CT1b checkpoint.** HIR splits a qualified name once at the first
`::`. Sema and transparent aliases accept it. Lint and completion keep
their existing exact policy names. Six focused Sema, lint and analyzer
regressions passed, covering bare and qualified names, alias targets, two
namespaces on a field and a metadata edit that preserves the derive and
executable delta. CT1d checks the new decoded value at the consumer.
Fixture formatting and the four local repository checks passed.

**CT1c checkpoint.** `Module::declarations` and `Module::imports` borrow
ordered HIR headers. Import leaves have separate sites under a single
annotated `use`. Method binders and predicates are local to the method.
Use `owner()` for inherited generics. A receiver has no written type.
Written types use the existing lowering's ranges, which omit redundant
outer grouping and use an empty range for an implicit callable result.
The existing package loader owns discovery and missing-sibling errors.
Disk and virtual clients can both transfer discovery parses to the frontend.
No second index, automatic generation or semantic preparation was added.

The first targeted HIR run exposed a parser recovery regression. A dangling
`::` before `]` hid preceding attributes from the item dispatcher. Lookahead
and recovery now retain the malformed attribute and its neighbors while
diagnosing the separator. The original nine-fact assertion passes unchanged.
Five SDK tests, two HIR and four syntax tests passed, including malformed
input, physical locations, typed reads, configuration and snapshot reuse.
Fixture formatting, structure, workspace format, Clippy and diff checks
passed locally. The full matrix remains with CI.

**CT1d checkpoint.** The [external client](../crates/kagari-cli/tests/reflection.rs)
owns its empty child input, output path and unchanged-write decision.
It reuses its source and semantic databases while each generated program
runs in a fresh process. Clean, repeated and stale cases returned 11.
Adding a field weight returned 32, changing only its argument returned
46 and removing the last annotation returned 11. The same private field
access in a sibling reported E0101 on `x.points`. The SDK is a CLI test
dependency only. The focused toolchain test, both fixture format checks
and the four local repository checks passed.

**CT2a checkpoint.** `Declarations::signatures` checks Sema's shared
eligibility once and borrows per-module diagnostics on failure. The
frontend compares the actual immutable project behind each handle. Two
snapshots may share an unchanged lowering but resolve imports differently.
`Signatures::resolve` only returns recorded, resolved signature facts.
For example an unknown constant annotation can have a recovery type whose
diagnostic belongs to later constant checking. This query returns
`Unavailable` at the annotation and leaves that later check intact.
Three focused SDK tests and Sema's independent signature cancellation test
passed, including retry, cold bodies, snapshot clones, foreign handles and
an invalid sibling. Both fixtures and all local repository checks passed.

**CT2b checkpoint.** The checked view exposes definitions, namespace
lookup, alias templates, binders, bounds, callable contracts, scoped
implementation origins and selected methods. `applied_fields` substitutes
one layer of a recorded application and shares closed field types.
Changing the imported `Count` from a u8 alias to a u16 alias without
editing the annotated field changed the generated program's result from
46 to 81. Separate SDK checks distinguish two re-exported nominal targets.

The shadowing test exposed E0229 for a method returning `self` as `Self`.
An inner `T` could overwrite the receiver's outer `T` when Sema resolved
the impl head again. Sema now uses the header's own scope on first demand
and shares the checked type for `Self` and associated projections. The
previous failure and the SDK identity check both pass. Seven focused
Sema regressions, the SDK tests including four application cases, the CLI
generator, two direct source checks and the repository checks passed.
General solver queries and caller-created applications remain outside CT2.

#### CT1 — Source declarations and generation

1. **CT1a. Establish the frontend boundary.** Inspect the current workspace
   and the lint implementation available at execution time. Replace the
   experimental owned declaration export with the borrowed Rust SDK.
   Remove the prototype `kg reflect` command, JSON-only plumbing, HIR
   serialization derives and generator-specific file handling with their
   last consumers. Keep unrelated edits. Check that a standalone Rust
   consumer's normal dependencies exclude MIR, compiler, bytecode, runtime
   and backends. No existing build or lint command should require the SDK.
2. **CT1b. Classify attributes consistently.** Implement the
   [namespace rules](#attribute-namespaces) at the frontend owner, including
   alias checks. Update syntax documentation and affected tooling together.
   Use the lint policy actually present on the branch. Keep its migration
   separate. Test a bare typo, a qualified lint lookalike, two namespaces on
   one field and a qualified attribute on a type alias. Confirm metadata-only
   changes reach readers without changing an unrelated derive.
3. **CT1c. Expose declarations and attribute reads.** Reuse the same
   [read-only views](#rust-sdk-and-ownership) for supplied snapshots and
   embedded projects. Cover the [declaration inventory](#declaration-coverage)
   at written depth. Exercise disk and virtual inputs, inline and external
   modules, selected test inputs, private fields, incomplete syntax, missing
   siblings and cancellation. Verify that signature preparation stays cold.
   Check [typed reads](#reading-attributes-from-rust) for repeated annotations,
   duplicate keys, missing versus invalid values, mixed positional and named
   entries, integer suffixes, overflow and diagnostic ranges after multibyte
   text.
4. **CT1d. Prove the generation loop.** Use an external Rust example or test
   that emits an ordinary child module from selected fields. Start with no
   output, then stale output. Add the first annotation, change only an
   argument and remove the last match. Assert the generated behavior in a
   fresh compile and run, including an unchanged repeat. Move a private
   field read outside its permitted module tree and check the actual access
   diagnostic. Keep the generator and its output policy outside the SDK.

#### CT2 — Semantic queries and integration

5. **CT2a. Open the checked signature view on demand.** Consult Sema's
   shared validity and diagnostics. Show that an invalid body permits valid
   signatures while a missing generated type in another module's signature
   blocks the checked view. Retain declaration access in the latter case.
   Check cancellation followed by retry and rejection of foreign handles.
6. **CT2b. Resolve types and members.** Expose canonical definitions,
   re-exports, alias expansion, binders, applied types already present in
   signatures, declared bounds, methods and explicit or derived impls.
   Rebind an import without editing the field text and check the new
   definition. Exercise same-named binders, alias cycles and recursive
   declarations. Extend the CT1d example to consume a resolved field type
   and confirm that a fresh build observes the changed selection.
7. **CT2c. Complete acceptance.** Publish working Rust examples and document
   the actual SDK surface and remaining limits. Review the normal dependency
   graph and the generated-source boundary again. Run the focused reflection,
   attribute, lint and editor regressions affected by the final diff plus
   the [repository checks](../AGENTS.md#validation-and-execution). Record
   outcomes, carried failures and pending CI separately. Leave full workspace
   tests and exhaustive feature and backend matrices to CI.

Reuse [signature cancellation coverage](../crates/kagari-sema/src/tests/cancellation.rs)
and [attribute lowering coverage](../crates/kagari-hir/src/tests/lower.rs).
Add cases only for new consumer behavior and plausible integration failures.

#### CT3 — Conditional extensions

Open caller-supplied generic applications and trait proofs only for a
concrete consumer with a signature-depth Sema query. Verify nested
substitutions, conditional bounds and open obligations at that point.
The [optional Serde adapter](#optional-serde-adapter) has its own consumer
requirement. Neither extension blocks CT1 or CT2.

---

## 1. Architectural Position & Plane Split

The runtime proposal separates reflection along the Host ↔ Script boundary while
preserving the **8-byte `ObjHeader`**, JIT escape analysis, `dead_code` static
analysis, and untrusted `.kbc` verification safety:

| Plane | Capabilities | Constraints |
| --- | --- | --- |
| **Host / Tooling Plane (Rust SDK & `.kbc` Section 2)** | 1. Enumerate all linked exported functions, types (`struct`, `value struct`, `enum`, opted-in `host`), and `#[meta(...)]` annotations;<br>2. Full `TypeInfo` descriptors (public fields, enum variants, portable cycle-safe `abi_fingerprint`, `#[meta]` attributes);<br>3. Pure `&self` zero-rooting `Runtime::inspect_snapshot(...)` (modeled on `vm/strings/aggregate.rs`) PLUS shallow `&mut self` lazy dynamic accessors/mutators (`StructRoot`, `EnumRoot`, existing `IndexedRoot`). | Zero cost on ordinary script execution; `#[meta]` and descriptive labels live in optional `.kbc` Section 2 (`program.reflection`) and can be stripped in release builds (`--strip-meta`) without affecting execution. |
| **Script Plane (`core::reflect` + existing `DC01–DC04` Downcast)** | 1. `core::reflect::{TypeId, type_name}` (`TypeId::of::<T>()` & `type_name::<T>()`);<br>2. Interface concrete type test & recovery (`ev.is::<T>()`, `ev.downcast::<T>()` — **owned by [interface-downcast-plan.md](interface-downcast-plan.md) `DC01–DC04`**, using verified `Ty` + collision-free linker-assigned `ConcreteTypeId(u32)`, NEVER a 64-bit hash!);<br>3. Compile-time `#[derive(Debug, PartialEq, Eq, Hash)]` for zero-overhead printing/comparison/hashing. | **No** script-visible string field lookup/mutation (`get_field("hp")` / `set_field("hp", v)`), **no** dynamic method invocation, and **no** `ObjHeader` expansion. |

### Existing Foundation Reused (Verified Against `main`)

1. **`.kbc` Section 2 (`CompactProgram.reflection: Option<Vec<sections::Item>>`):**
   Wire encode/decode and admission exist ([sections.rs:41-58](../crates/kagari-bytecode/src/program/sections.rs#L41-L58)),
   but currently emit only `Function`/`Parameter` names with empty `attributes`
   ([exports.rs:264-275](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/exports.rs#L264-L275))
   and require 6 concrete plumbing fixes for full `#[meta(...)]` + hot-reload
   support (§2.1).
2. **Host `StructRoot`, `StructField<T>`, `IndexedRoot`, `InterfaceRoot`, `Func`:**
   Already implemented in [api/program.rs:170-210](../crates/kagari-runtime/src/api/program.rs#L170-L210),
   [api/runtime/reflection.rs:169, 318-435](../crates/kagari-runtime/src/api/runtime/reflection.rs#L169),
   and [api/runtime/dynamic.rs](../crates/kagari-runtime/src/api/runtime/dynamic.rs).
3. **Existing 4-way `EnumStorage` & `EnumContract`:**
   [verify/layout.rs:32-42](../crates/kagari-bytecode/src/verify/layout.rs#L32-L42)
   already defines `EnumStorage::{Boxed, Scalar, Direct(u8), Nested { tag: u16, child: PackedEnum }}`,
   and [vm/native/enumeration.rs:163-196](../crates/kagari-runtime/src/vm/native/enumeration.rs#L163-L196)
   + [vm/strings/aggregate.rs:65-97](../crates/kagari-runtime/src/vm/strings/aggregate.rs#L65-L97)
   already decode all 4 variants cleanly.

---

## 2. Pillar 1 — `#[meta(...)]` Pipeline, Section 2 Fixes & Host Export Enumeration

### 2.1 Six Concrete Prerequisites to Make `.kbc` Section 2 + `#[meta(...)]` Sound

Auditing `kagari-hir`, `kagari-sema`, `kagari-mir`, `kagari-bytecode`, and
`kagari-runtime` uncovered 6 real pipeline gaps that **RF1** must resolve
explicitly:

1. **Plumb `#[meta(...)]` through Sema → MIR → `.unit` → `compact_emit`:**
   Today HIR `AttributeFact`s are dropped before `VerifiedMirModule`,
   `PublicItem`, and library `.unit` metadata (`crates/kagari-compiler/src/source/unit.rs`).
   Carry validated `#[meta(...)]` entries for exported declarations/members into
   `PublicItem` / `.unit` metadata so `compact_emit/metadata/exports.rs` can
   emit them into Section 2.
2. **Validate `#[meta(...)]` in Sema (prevent silent Section 2 wipeout!):**
   [admit.rs:70-79](../crates/kagari-bytecode/src/program/sections/admit.rs#L70-L79)
   rejects duplicate `Subject`s and duplicate attribute keys — and
   [verify.rs:538-540](../crates/kagari-bytecode/src/verify.rs#L538-L540)
   **silently sets `program.reflection = None` for the entire program** on any
   single violation! Sema (`language/attributes.rs:37`) must validate
   `#[meta(...)]` syntax and duplicate keys (or deterministically merge repeated
   `#[meta(...)]` blocks into canonical unique keys / structured values) before
   emission. Also intern attribute value strings in
   [wire/encode/sections.rs:146-148](../crates/kagari-bytecode/src/wire/encode/sections.rs#L146-L148)
   instead of writing raw inline blobs.
3. **Inherent methods use `Subject::Function(FunctionRef)` (NOT `Subject::Method`):**
   [admit.rs:58-63](../crates/kagari-bytecode/src/program/sections/admit.rs#L58-L63)
   restricts `Subject::Method(ty, ordinal)` strictly to `TyKind::Trait(view)`
   interface methods (emitting `Subject::Method` on a struct/enum inherent
   method silently wipes out all of Section 2!). Emit inherent `pub` methods via
   their concrete `Subject::Function(FunctionRef)` (matching `ExportTarget::Member`).
4. **Fix all 4 hot-reload Section 2 gaps:**
   - **Detect `#[meta]`-only edits in Sema:** Teach
     [sema/program/update.rs](../crates/kagari-sema/src/program/update.rs#L413-L478)
     / `declarations.rs` to record exported declarations whose `#[meta(...)]`
     changed into the patch's Section 2 delta (otherwise editing `#[meta(...)]`
     produces an empty patch and is silently ignored!).
   - **Remap ALL subjects in [patch/resolve.rs:202-209](../crates/kagari-bytecode/src/patch/resolve.rs#L202-L209):**
     Remap `Subject::Static(row)` (accounting for `part.cell_refs.len()`
     prepended by [patch/scope.rs:172-202](../crates/kagari-bytecode/src/patch/scope.rs#L172-L202)),
     `Subject::Module`, and skip/exclude stripped `Function::Reference` entries
     (which otherwise have `id.index() >= program.functions.len()` and nuke
     Section 2!).
   - **Allow installed types in patch Section 2:** Seed `patch/scope.rs::types`
     and `wire/encode/patch.rs` type tables with installed `Ty`s referenced by
     `patch.reflection`, and let `verify_patch` admit `Subject::{Type, Field,
     Variant}` against the base lineage's installed layouts.
   - **Runtime storage & partial-patch merge:** Extend
     [code/reload/descriptions.rs](../crates/kagari-runtime/src/code/reload/descriptions.rs)
     beyond function `Labels` to store and incrementally merge
     `Type`/`Field`/`Variant`/`Static`/`Module` metadata and `MetaMap`s across
     patches.
5. **Real `--strip-meta` support on BOTH `kg compile` and `kg build`:**
   Today `kg compile --strip-debug` ([standalone.rs:90-93](../crates/kagari-cli/src/standalone.rs#L90-L93))
   only omits external `SourcePackage` text, leaving Section 2 intact, and
   `kg build` has no strip flag. Add `--strip-meta` (included in
   `standalone/cache.rs` cache keys) that sets `program.reflection = None` prior
   to encoding.
6. **Private items never emitted:** Private declarations, private fields, and
   private methods are never written to Section 2.

### 2.2 Host Export Enumeration & `TypeInfo` APIs (`Program` / `SharedProgram`)

```rust
impl Program { // and SharedProgram (on committed snapshot)
    /// Enumerate all linked exported concrete function applications & #[meta].
    pub fn exported_functions(&self) -> Vec<ExportedFunctionInfo>;

    /// Enumerate all linked exported concrete types (struct, value struct, enum,
    /// and Host types permitted by HostReflectionPolicy) & #[meta].
    pub fn exported_types(&self) -> Vec<TypeInfo>;

    /// Inspect any linked exported type by exact path (handles struct, value struct, enum, host).
    pub fn type_info(&self, path: &str, arguments: &[Ty]) -> Result<TypeInfo, TypeMetadataError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TypeInfoKind {
    Struct(StructInfo),
    ValueStruct(StructInfo),
    Enum(EnumInfo),
    /// Exposed per HostReflectionPolicy:
    /// - Hidden       -> omitted from exported_types() / type_info()
    /// - TypeNameOnly -> Host(HostTypeInfo { fields: [] })
    /// - Metadata     -> Host(HostTypeInfo { fields: declared host fields })
    Host(HostTypeInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInfo {
    /// Canonical primary export path (plus any public alias paths, deduplicated with cycle detection).
    pub path: String,
    pub aliases: Vec<String>,
    pub ty: Ty,
    pub kind: TypeInfoKind,
    /// Portable, cycle-safe layout/ABI fingerprint (see rules below).
    pub abi_fingerprint: [u8; 32],
    pub meta: MetaMap,
}
```

- **Concrete linked applications only (honest Compact boundary):**
  Uninstantiated generic templates (`pub struct Box<T>`) have no Compact layout
  rows and are not returned. Instantiated generics emit one `TypeInfo` per
  linked concrete `Ty` (distinguished by `ty` arguments). Walking
  `Exports::names` (`kagari-bytecode/src/patch/exports.rs:20-35`) uses explicit
  visited-set **cycle detection** for cyclic/diamond `pub use` re-exports and
  deduplicates by canonical `Ty`.
- **`HostReflectionPolicy` (all 3 variants honored):** Queries
  `self.linked.image.host.bindings()` (`Hidden`, `TypeNameOnly`, `Metadata` in
  [declarations/host.rs:55-59](../crates/kagari-exec/src/declarations/host.rs#L55-L59)),
  never encoding Host policy into `.kbc`.
- **Portable, cycle-safe `abi_fingerprint: [u8; 32]`:** Computed via fixed-seed
  domain-separated hash over the **logical** layout graph (breaking nominal
  recursion cycles via canonical `DefinitionId` + concrete type arguments):
  - For structs: `is_value` (`struct` vs `value struct`), exact total field
    count, and for each field in declaration order: type + `mutable` +
    `visibility` + (field name **only** if `Visibility::Public`, so private
    field layout changes invalidate the fingerprint without leaking private
    field names!).
  - For enums: variant order/ordinals, variant names, `VariantShape`
    (`Positional` vs `Named(labels)`), and payload field types.
  - Independent of target pointer width (`32`/`64`) and `has_buffer` so
    fingerprints remain portable across host platforms.

---

## 3. Pillar 2 — Host Inspection (`InspectSnapshot` + `EnumRoot` + `IndexedRoot`)

To eliminate `&self` borrow conflicts, `RootSlab` pinning/OOM, and unboxed
`StoredField::Inline` GC allocations, split host inspection cleanly into **two
complementary APIs**:

### 3.1 Pure `&self`, Zero-Rooting `Runtime::inspect_snapshot` (For Panels, Debuggers & Snapshots)

Modeled directly on [vm/strings/aggregate.rs:28-144](../crates/kagari-runtime/src/vm/strings/aggregate.rs#L28-L144):

```rust
impl Runtime {
    /// Produce a bounded, cycle-safe owned inspection tree using `&self` ONLY.
    /// Mints ZERO `RootSlab` handles and triggers ZERO GC allocations
    /// (reads `StoredField::Inline` directly from `heap.scalars(receiver)`).
    pub fn inspect_snapshot(
        &self,
        target: &impl ReflectedRoot,
        cancel: &CancellationToken,
    ) -> Result<InspectSnapshot, ReflectionAccessError>;
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InspectSnapshot {
    Unit,
    Bool(bool), Char(char),
    I8(i8), I16(i16), I32(i32), I64(i64),
    U8(u8), U16(u16), U32(u32), U64(u64),
    F32(f32), F64(f64),
    String(String),
    Struct { ty: Ty, is_value: bool, fields: Vec<SnapshotField> },
    Enum { ty: Ty, variant_index: u32, variant_name: String, payload: Vec<SnapshotField> },
    Array { ty: Ty, len: usize, elements: Vec<InspectSnapshot> },
    Tuple { ty: Ty, elements: Vec<InspectSnapshot> },
    Cycle { ty: Ty },       // back-edge detected cleanly without stack overflow
    DepthLimited { ty: Ty },
    Opaque { ty: Ty },      // closures, futures, interfaces, Host handles, private types
}
```

- **Enforces `ConversionLimits` + `CancellationToken`:** Protects Host UIs from
  cyclic graphs and unbounded trees; cycle detection tracks visited heap
  `GcSlot`s in a `HashSet<GcSlot>`, explicitly skipping `slot.is_inline()`
  immediate values and `EnumStorage::Direct(tag)` payload-aliasing wrappers
  (matching [vm/dto/types.rs:236-254](../crates/kagari-runtime/src/vm/dto/types.rs#L236-L254)).
- **Exact 4-way `EnumStorage` decoding:** Reuses `AggregateContracts::enumeration`
  and decodes all 4 real variants from [verify/layout.rs:32-42](../crates/kagari-bytecode/src/verify/layout.rs#L32-L42):
  `Boxed` (heap `ObjKind::Fields`/`WithTailHeader`, with empty variants as
  inline immediates on 64-bit), `Scalar` (odd-tagged immediate), `Direct(u8)`
  (unboxed `Struct`/`Array`/`Buffer` pointer aliasing payload), and
  `Nested { tag: u16, child: PackedEnum }` (`GcSlot::nested_enum` /
  `nested_payload`).

### 3.2 Shallow `&mut self` Dynamic Handles & Checked Mutators (`EnumRoot` + Existing `IndexedRoot`)

For interactive Inspector UIs that expand one node at a time or mutate a
`pub var` field without re-snapshotting the whole object:

- **`EnumRoot` (no `generation` field!):** Unlike `StructRoot` (which reads
  `ObjHeader` `struct_epoch`), enums have **no per-object epoch header**
  (`Boxed` uses `layout_tag` for variant ordinal; `Scalar`/`Nested`/empty
  variants are immediate words; `Direct(u8)` shares the payload header).
  `EnumRoot` therefore validates **lineage + actor `RootSlab` ownership + exact
  `Ty`** (matching existing `InterfaceRoot` in
  [api/runtime/reflection.rs:150-153](../crates/kagari-runtime/src/api/runtime/reflection.rs#L150-L153)),
  and wraps `TypedRoot` (since `GcHeap::root` already accepts both heap and
  inline non-null `GcSlot`s).
- **Reuse existing untyped `IndexedRoot` (`api/runtime/reflection.rs:169`):**
  Extend `ValType` and `Value` in [api/runtime/dynamic.rs:78-94](../crates/kagari-runtime/src/api/runtime/dynamic.rs#L78-L94)
  with:
  - `ValType::Enum(Ty)` / `Value::Enum(EnumRoot)`
  - `ValType::Indexed(Ty)` / `Value::Indexed(IndexedRoot)` (covers both
    `Array` and `Tuple`, avoiding invalid non-generic `ArrayRoot`!)
  - `Value::Opaque(Ty)` (so shallow dynamic field reads can represent closures,
    futures, Host handles, interfaces, or non-exported types cleanly without
    failing the whole object read).
- **Shallow `&mut self` dynamic APIs (all taking `cancel: &CancellationToken`):**
  - `Runtime::reflect_field_dynamic(&mut self, root: &StructRoot, name: &str, cancel) -> Result<Value, ReflectionAccessError>`
  - `Runtime::reflect_set_field_dynamic(&mut self, root: &StructRoot, name: &str, value: &Value, cancel) -> Result<(), ReflectionAccessError>`
    (checks `Visibility::Public`, `mutable == true`, `!is_value`, exact `Ty`,
    actor/generation, GC write barrier, and Host-storage rejection)
  - `Runtime::reflect_enum_variant(&self, root: &EnumRoot) -> Result<(u32, &str), ReflectionAccessError>`
  - `Runtime::reflect_enum_payload_dynamic(&mut self, root: &EnumRoot, index: usize, cancel) -> Result<Value, ReflectionAccessError>`

---

## 4. Pillar 3 — Script-Side Restrained Reflection & Verified Downcast Security

### 4.1 `core::reflect::{TypeId, type_name}` (Valid Kagari Syntax & Verified Bytecode)

Using actual Kagari surface syntax (bare trait names — **no** `dyn`, `val`
field modifiers, `#[derive(PartialEq, Eq, Hash, Debug)]` — **no** `Copy`/`Clone`,
and `::<T>()` turbofish):

```kagari
// In library/core/core/reflect.kgr:
#[derive(PartialEq, Eq, Hash, Debug)]
pub value struct TypeId {
    val raw: u64, // private: user code CANNOT forge `TypeId { raw: ... }`!
}

// Script usage:
use core::reflect::{TypeId, type_name};

val id: TypeId = TypeId::of::<Player>();
val name: String = type_name::<Player>();
```

**Bytecode & Dual-Bank ABI soundness (solving `SlotBank::Ref` + private-field visibility):**
- Because `TyKind::ValueStruct` lives in `SlotBank::Ref`
  ([representation.rs:148-153](../crates/kagari-exec/src/abi/representation.rs#L148-L153))
  and `MakeStruct` forbids external callers from constructing a struct with
  private fields ([aggregates.rs:46-55](../crates/kagari-bytecode/src/verify/structure/aggregates.rs#L46-L55)),
  `TypeId::of::<T>()` CANNOT lower to `LoadConst` + `MakeStruct` at external
  call sites.
- **Clean solution (two valid options — pick Option A as default):**
  - **Option A (Recommended):** Emit a dedicated verified opcode
    `LoadTypeId(dst: TypeId, type_idx)` where `kagari-bytecode` verifies
    `dst` has exact type `core::reflect::TypeId` and `type_idx` names a valid
    closed `Ty` (excluding `!` if disallowed, or admitting all closed `Ty`s
    uniformly). At link time the runtime binds the deterministic canonical
    128-bit or 64-bit value (and `Frame` component-home lowering places `TypeId`
    directly into its single `u64` scalar register via `GroupLayout::Product`!).
  - **Option B:** Represent `TypeId` as a tiny sealed builtin/opaque scalar
    value type (`BuiltinType::TypeId` in `SlotBank::Scalar`), allowing direct
    `LoadConst` without `ValueStruct` boxing. *(Evaluate during RF3 against
    `BuiltinType` churn; Option A keeps `BuiltinType` untouched!)*
- **Deterministic cross-reload canonical hash (NOT `RandomState`!):**
  Because `TyData.hash` and `DefinitionNode.hash` use process-randomized
  `RandomState`, compute `TypeId`'s canonical hash with a fixed-seed
  domain-separated cryptographic/64-bit hash (e.g. BLAKE3 truncated or
  `u128` `[u64; 2]`) over the **complete** canonical `Ty` grammar:
  `PackageId`, `ModuleIdentity`, `DefinitionId` (including `occurrence`),
  `CompactModule::realization_of`, `Struct` vs `ValueStruct`, `NativeObject` vs
  `Host`, `NominalTy.arguments`, `NominalTy.associated_types`, `RangeKind`,
  `Function`, `BuiltinType`, and `Trait` — after resolving all type aliases!
  **Crucial invariant:** `TypeId` is a **script-facing identity key only**
  (e.g., for `HashMap<TypeId, Component>`); it is **NEVER trusted by the VM or
  JIT to guard any unsafe memory cast or unboxing!**
- **`type_name::<T>()` contract:** Explicitly documented as **best-effort
  diagnostic display text** (non-stable across refactoring; omits private module
  internals if stripped or uses canonical declaration path when present; emits a
  leased string constant only at sites where `type_name` is actually invoked).

### 4.2 Interface `is::<T>()` & `downcast::<T>()` — Delegated to `DC01–DC04` (No Parallel Queue!)

Per `AGENTS.md` (*"do not create parallel queues"*), interface type tests and
recovery (`ev.is::<T>() -> bool`, `ev.downcast::<T>() -> Option<T>`) remain
**owned by [interface-downcast-plan.md](interface-downcast-plan.md) (`DC01–DC04`)**.
This section records the **Compact/Runtime security and architecture contract**
established by Red-Team #2 so `DC01–DC04` shares zero-overhead infrastructure
with reflection cleanly:

1. **Zero sandbox escape & zero hash-collision UB (verified `Ty` + linker `ConcreteTypeId(u32)`):**
   - **Never** pass a raw `u64` `TypeId` hash into a downcast opcode.
   - Split into two verified instructions mirroring `TestEnumVariant` +
     `GetEnumPayloadScalar/Ref` ([word.rs:94-96, 314-318](../crates/kagari-bytecode/src/word.rs#L94-L96)):
     - **`InterfaceIs(dst: Bool, r_iface: Trait, type_idx)`**: Verifier proves
       `r_iface` is `TyKind::Trait(_)`, `dst` is `Bool`, and `type_idx` names a
       valid closed `Ty` (unrelated concrete types are permitted and evaluate to
       `false`!).
     - **`InterfaceUnboxScalar` / `InterfaceUnboxRef` (`dst: T, r_iface: Trait`)**:
       Verifier derives `T` directly from `dst`'s verified `SlotType::Value(T)`
       and proves `SlotBank::for_value(T)`. Runtime **dynamically rechecks**
       `applications[app_id].receiver_type == expected_concrete_id` (trapping
       with `Fault::InvalidInterface` on mismatch so forged `.kbc` calling
       `InterfaceUnbox` directly is 100% memory-safe!), then unboxes
       `InterfaceReceiver::{Scalar(u64), Ref(GcSlot)}` (with `Frame::complete_effect`
       automatically unpacking `ValueStruct`/`Tuple`/`Wide` component homes!).
   - Lower `ev.downcast::<T>()` in MIR to
     `if InterfaceIs(ev, T) { Option::Some(InterfaceUnbox(ev)) } else { Option::None }`,
     reusing 100% of `MakeEnum`, all 4 `EnumStorage` encodings, GC rooting, and
     Cranelift codegen.
2. **Zero `ObjHeader` growth & zero `Application` growth:**
   - Add an append-only, lineage-local interner
     `concrete_types: HashTrieMapSync<Ty, ConcreteTypeId(u32)>` directly to
     `InterfaceSlots` ([code/interfaces.rs:186-190](../crates/kagari-runtime/src/code/interfaces.rs#L186-L190),
     already shared across hot-reload patches!).
   - Store `receiver_type: ConcreteTypeId(u32)` on **every**
     `interfaces::Application` row (both child and supertrait `ancestors` rows,
     since `UpcastInterface` allocates a new box with the parent's
     `application_id`!). Packs beside `view: ViewId(u32)` with **0 extra bytes**.
3. **Mandatory edge cases resolved in `DC01` before implementation:**
   - **Host types (`Option<HostType>` vs `Fault::HostStorage`):** Today
     `MakeEnum` unconditionally rejects Host handles with `Fault::HostStorage`
     ([vm/host.rs:329-382](../crates/kagari-runtime/src/vm/host.rs#L329-L382))
     because `opaque_storage_reference` treats `TyKind::Enum` as opaque.
     `DC01` must either exclude `Host` targets from `downcast::<T>()` (keeping
     `is::<HostType>()` + revoked-handle liveness checks) OR explicitly extend
     `opaque_storage_reference` and `Option<HostType>` admission before
     allowing `downcast::<HostType>()`.
   - **Reboxed interfaces (`impl TraitB for TraitA`):** Explicitly specify in
     `DC01` whether `is`/`downcast` inspects only the outermost boxed receiver
     or peels nested `ObjKind::Interface` boxes, plus method-vs-intrinsic name
     collision rules and `!` (`Never`) handling.

---

## 5. Phased Rollout Plan (`RF1`–`RF3` + Linked `DC01–DC04`)

| Phase | Scope | Primary Owners | Acceptance Gate |
| --- | --- | --- | --- |
| **RF1 (`#[meta]` Section 2 Plumbing, Hot-Reload Patching, Host Export Discovery & `--strip-meta`)** | Plumb `#[meta(...)]` from HIR through Sema validation, MIR, `PublicItem`, `.unit`, and `compact_emit` into `.kbc` Section 2 (interning values, using `Subject::Function` for inherent `pub` methods); fix `sema/program/update.rs`, `patch/resolve.rs` (`Subject::Static`/`Module`/`Function::Reference`), `patch/scope.rs`, and `wire/encode/patch.rs` for installed-type & `#[meta]`-only patches; extend `code/reload/descriptions.rs`; expose `Program::exported_functions()`, `exported_types()` (cycle-safe `Exports` walk + all 3 `HostReflectionPolicy` variants + portable cycle-safe `abi_fingerprint`), `type_info()`, `MetaMap`; add `--strip-meta` to `kg compile` (incl. `standalone/cache.rs`) and `kg build`. | `kagari-sema`, `kagari-mir`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime/src/code/`, `api/program.rs`, `kagari-cli` | • Wire round-trip & hot-reload tests verify `#[meta(...)]`-only edits on functions, structs, fields, enums, variants, and inherent methods propagate cleanly without dropping Section 2;<br>• Duplicate `#[meta]` keys are caught or merged deterministically (never silently wiping Section 2);<br>• `--strip-meta` drops Section 2 with zero execution regression; private items never appear in Section 2 or `exported_*()`. |
| **RF2 (Host `EnumRoot`, `IndexedRoot` in `Value`, `&self` `InspectSnapshot` & Dynamic Mutators)** | Add `ReflectedEnum` (4 real `EnumStorage` encodings: `Boxed`, `Scalar`, `Direct(u8)`, `Nested`), `EnumRoot` (validated by lineage + `RootSlab` + `Ty`, no `generation`), `Value::{Enum, Indexed(IndexedRoot), Opaque}`, pure `&self` zero-rooting `Runtime::inspect_snapshot(&self, target, cancel)` with `ConversionLimits` + cycle detection, and `&mut self` `reflect_field_dynamic` / `reflect_set_field_dynamic` / `reflect_enum_payload_dynamic`. | `kagari-runtime/src/code/reflection.rs`, `api/runtime/reflection.rs`, `api/runtime/dynamic.rs` | • Tests cover all 4 real `EnumStorage` variants (`Boxed`, `Scalar`, `Direct`, `Nested`), `StoredField::Inline` reads under `&self` with **0** `RootSlab` growth, cyclic-graph & `Direct`-wrapper cycle tests, `value struct` read-only enforcement, private-field hiding, and `CancellationToken` checks. |
| **RF3 (Script `core::reflect::{TypeId, type_name}`)** | Add `library/core/core/reflect.kgr` (`pub value struct TypeId { val raw: u64 }`, `TypeId::of::<T>()`, `type_name::<T>()`); add verified `LoadTypeId` opcode (preventing external `TypeId` forgery while preserving `SlotBank::Ref` + `GroupLayout::Product` scalar transport); implement fixed-seed deterministic canonical `Ty` hash. | `library/core`, `kagari-sema`, `kagari-mir`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime` | • `TypeId::of::<T>()` produces identical IDs across type aliases and compatible hot-reload patches (independent process runs!), distinct IDs for `Vec<i32>` vs `Vec<f64>`, and `MakeStruct(TypeId)` from external bytecode is rejected by the verifier;<br>• `type_name::<T>()` works on `--strip-meta` artifacts without bloating unqueried types. |
| **Linked: `DC01–DC04`** | Owned by [interface-downcast-plan.md](interface-downcast-plan.md): `InterfaceIs` + dynamically rechecked `InterfaceUnboxScalar/Ref` using lineage-local `ConcreteTypeId(u32)` on `InterfaceSlots` / `Application`, resolving `Host` `Option<HostType>`, `impl TraitB for TraitA` reboxing, and method-name collisions. | See [interface-downcast-plan.md](interface-downcast-plan.md) | Forged `.kbc` calling `InterfaceUnbox` on wrong type traps with `Fault::InvalidInterface` (zero UB); works across ref, scalar, `value struct`, inline enum, supertrait upcast, and retained v1 interface boxes across hot reload. |
