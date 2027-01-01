# Compile-time reflection for Rust tools

[`kagari-reflect`](../../crates/kagari-reflect/src/lib.rs) lets a Rust tool
inspect Kagari source before a build. A generator can enumerate private
fields, read a tool attribute and ask which type an import denotes. The
tool decides what to emit and when to publish it. A separate Kagari build
checks the resulting files, including every access to private members.

```text
Selected inputs + dependencies + providers
  -> ProjectView -> Declarations -> optional Signatures
  -> framework writes ordinary source

Authored files + generated files
  -> normal package discovery, type checking and compilation
```

These are the implemented declaration (CT1) and signature (CT2) queries.
The `kagari-reflect` dependency graph ends at Sema, not at the embedding
engine. No plugin, build hook, CLI command, MIR, bytecode or running actor
is required. [Runtime access](../spec/reflection.md#access-control) has a
different authority boundary. [CT3 and Serde](../plans/proposals/reflection.md#ct3--conditional-extensions)
are conditional proposals.

## Try the examples

Run these commands from the workspace root.

```text
cargo run -p kagari-reflect --example routes
cargo test -p kagari-reflect --doc
cargo test -p kagari-cli --test toolchain reflection::
```

The [routes generator](../../crates/kagari-reflect/examples/routes/main.rs)
loads a [package](../../crates/kagari-reflect/examples/routes/routes.kgr)
and prints a Kagari function to stdout. The input declares two free functions
in different modules. The generator rejects duplicate IDs, sorts the output
by ID and emits only numbers and booleans. With the standard prelude,
`route_info(7)` yields `Some((1u64, true))`, `route_info(12)` yields
`Some((2u64, false))` and other IDs yield `None`.

The [crate example](../../crates/kagari-reflect/src/lib.rs) starts with one
in-memory source. The [toolchain tests](../../crates/kagari-cli/tests/reflection.rs)
show an embedded host and a multi-file generator that compiles and runs
the result in a new process.

## Select inputs once

- **Existing host or editor.** Borrow the immutable
  [`ProjectView`](../../crates/kagari-sema/src/db/views.rs). A host can use
  `SourceAnalysis::snapshot()` after `SourceSession::analyze_source` or
  package analysis. Preserve the session's providers. For example,
  `SourceSession::core` supplies Core and Alloc. Use
  `use core::option::Option;` to name the type without the Std prelude.
- **Standalone package.** Use [package acquisition](../spec/packages.md)
  with `FilesystemSources` or `VirtualSources`. Select a program from
  `ProjectInputs::load`, obtain its `source_snapshot` with a
  `SourceDatabase` and call `SemanticDb::snapshot`. Supply the dependencies,
  configuration and provider declarations required for the queries.
  A bare semantic database does not install the host's libraries.
- **Batch parse reuse.** Call `collect_parses()` before discovery and pass
  `take_parses()` to `SemanticDb::configure_batch` before preparing the
  snapshot. This transfers the physical parses, including inline children.
  Batch mode disables cross-revision signature caching. An editor that
  already owns a view should pass it directly.

`Declarations::for_package(&project, &package, &cancel)` takes a precise
package instance. For a captured program use
`program.root().family.package_id()`. For an embedded source use the root
module's identity. Modules are sorted by logical path. A dependency can
supply a resolved type without appearing in the selected inventory.
Select another package explicitly to walk its available sources.

The package loader owns discovery. A hand-built snapshot must already
contain its external children. Selection rejects an absent package,
ambiguous module owners, missing child files, duplicate module headers,
syntax errors in selected files and cancellation. Imports and types may
still be unresolved. Parsing and HIR lowering can visit body syntax, but
listing declarations requests neither signature nor body checks.

## Read declarations

[Declaration views](../../crates/kagari-reflect/src/declaration.rs) borrow
the original lowering. Within a module, entries retain source order.
`Declarations::items()` visits top-level items. `structs()` selects script
structs, including value and unit forms. `functions()` selects free functions.
Use `modules()` for per-module queries.

| Question | Query |
| --- | --- |
| Where was this written? | `Module::identity`, `source` and the member's `span()` locate a half-open UTF-8 byte range in the physical file revision. Inline modules share that file. |
| Which names does a grouped import introduce? | `Module::imports()` yields one group per `use`. Each group has shared attributes and `leaves()` with separate sites. |
| What kind of declaration is this? | Match `Declaration::kind()` for modules, structs, enums, host and native types, aliases, functions, traits, impls, constants and statics. Names and visibility can be absent, for example on an impl. |
| What data is present? | `fields()` includes private fields, their visibility, writeability and types. `variants()` yields each variant with its own `attributes()` and positional or named `payload()` entries. |
| What does a method inherit? | Walk `methods()` on the trait or impl. `owner()` identifies the parent. `parameters()` includes a receiver with no written type. `generics()` contains the local parameters and predicates. |
| What does a trait require? | Read `supertraits()`, `associated_types()`, `associated_consts()` and each method's implementation kind. Initializer sites allow source inspection without evaluation. |

[`WrittenType`](../../crates/kagari-reflect/src/syntax.rs) preserves a
source range and the immediate `shape()` of names, applications, projections,
tuples, arrays and functions. Argument labels distinguish `Item = T` from
positional `T`. `text()` uses the HIR range, which can omit redundant outer
parentheses. An implicit callable result can have an empty range. An
omitted return annotation on a declaration is absent. Locals in bodies
and branches removed by configuration are outside the inventory.

## Read tool attributes

The [attribute grammar](../spec/syntax.md#module-structure) reserves bare
names for Kagari and official tools. A qualified name uses its first
segment as an open tool namespace. Consumers read the complete path
directly, without registration or imports. The linter recognizes only
[bare policy attributes](../spec/toolchain-tools.md#configuration-and-precedence).
A generator can read `rpc::allow` without affecting lint levels.
A typo in an open namespace may have no consumer to diagnose it.

For a [variant annotation](../../examples/syntax/attributes.kgr), use
`variant.attributes().one("codec::rename")?`. Each variant owns its
ordered attributes through its HIR `VariantId`. The full `variant.span()`
includes the annotations, and `variant.owner()` returns the enclosing
enum. Reading these sites requires no signature or body analysis.

```text
#[rpc::handler(id = 7, auth = true)]
pub fn ping(sequence: i32) -> i32 {
    sequence
}
```

This helper accepts at most one handler per function and makes `auth`
optional.

```rust
use kagari_reflect::{attributes::AttributeError, declaration::Declaration};

fn handler(function: Declaration<'_>) -> Result<Option<(u32, bool)>, AttributeError> {
    let Some(attr) = function.attributes().one("rpc::handler")? else {
        return Ok(None);
    };
    let id = attr.require::<u32>("id")?;
    let auth = attr.get::<bool>("auth")?.unwrap_or(false);
    Ok(Some((id, auth)))
}
```

The routes example requires both keys. The consumer sets this policy.
[Attribute views](../../crates/kagari-reflect/src/attributes.rs) keep
source order and duplicate occurrences.

- `iter()` visits every retained attribute. `named("rpc::handler")` matches
  the full normalized path. `in_namespace("rpc")` matches a first segment,
  including deeper paths. `one` rejects a repeated occurrence.
- `form()` distinguishes markers, assigned values and argument lists.
  `arguments()` requires a list and exposes each name, raw value and site.
  Nested lists and paths stay structured. A value assigned with `=` is
  available through the raw form. `positional::<T>(0)` reads the first
  unnamed argument, skipping named entries.
- `get` returns `None` only for an absent key in a list. `require` reports
  that absence as an error. Both reject duplicate keys. `Argument::read`
  decodes a literal using `FromLiteral`. Built-ins cover `bool`, `String`
  and fixed-width integers through 64 bits. Integer suffixes must agree
  with the requested type and values must fit it.
- `AttributeError` carries a kind and source site, plus the first site for
  duplicates. Missing keys point to the attribute. A consumer can validate
  unknown keys and report them at the individual argument. Selection
  consumes `cfg`. Attributes occur only at supported grammar sites.

## Ask for checked signatures

Open `declarations.signatures(&cancel)?` once when meaning matters.
[Sema's shared signature check](../../crates/kagari-reflect/src/semantics.rs)
can prepare the whole signature environment on first demand. A missing
function used only inside a body can coexist with valid signatures. A
missing type in another module's signature can block the checked view.
`QueryError::Invalid` carries the source diagnostics. The original
declarations remain available.

| Query on `Signatures` | Result |
| --- | --- |
| `resolve(written, &cancel)` | The recorded type and optional target for that occurrence. For `type Count = i32;` a field spelled `Count` resolves to `i32`. |
| [`lookup`, `definition` and member identity queries](../../crates/kagari-reflect/src/semantics/names.rs) | Lookup uses the caller's module and type or value namespace. It distinguishes definitions, unit constructors, modules, missing, unresolved, ambiguous, inaccessible and non-namespace paths. `binder` identifies the generic owner and slot even when names are shadowed. |
| [`alias`, `type_bounds`, `callable`](../../crates/kagari-reflect/src/semantics/members.rs) | Expanded alias templates, declared constraints and checked call signatures, including receiver type, inherited generics and the actual call result. |
| `applied_fields` | Direct fields of a recorded struct or provider type application. For `Cell<i32>`, a field declared `T` has effective type `i32`. Open arguments stay open. Recursive fields remain references. Other type kinds yield `None`. |
| [`implementations`](../../crates/kagari-reflect/src/semantics/implementations.rs) | Checked trait impls in a module. `origin()` identifies a written impl or exact derive argument. `methods()` links trait slots to targets, including omitted defaults. Walk inherent impls through declarations. |

A recorded fact can be unavailable, for example when constant checking
defers an annotation error or a host constraint has only a written site.
`QueryError::Unavailable` identifies the site. No query checks bodies to
fill that gap. Listing implementations does not prove a caller's trait
obligation. The SDK cannot synthesize arbitrary applications, evaluate
constants, inspect running objects or grant generated code special access.

Like [rust-analyzer's `AnalysisHost` and snapshot](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/ide/src/lib.rs#L154-L179),
the input owner is distinct from the query view. Unlike automatic cancellation
on edits, Kagari permits an old view to remain live; the consumer controls
cancellation. No separate reflection cache owns another copy of the facts.

Handles refer to one immutable project. Clones of that project share the
same facts. A query rejects a handle from another snapshot even if the
file text is unchanged. Rebind after edits, copy any results the tool
needs to keep and release old views. Pass the cancellation token to queries
and poll it while consuming long iterators or emitting output.

## Generate an ordinary module

1. For a declared `mod generated;`, supply empty virtual text at the exact
   output path during discovery, including the first build. Mask stale
   output at that same path. Leave physical files and all other module
   checks intact.
2. Read only the required facts. An empty child supplies no symbols.
   If checked signatures need a generated type, put its contract in
   authored input or run an earlier generation step. Report cycles instead
   of using stale definitions.
3. Validate the generated output against the current inputs and publish
   only after success. Keep unchanged bytes untouched. Account for the
   first annotation, removal of the last match and changes to imports,
   providers and generator configuration. An executable fingerprint may
   omit tool attributes. Refresh diagnostic sites even for identical output.
4. Build with the real generated sources and the same selection. A child
   can access private fields of its ancestors under [module visibility](../spec/modules.md).
   The same read from a sibling can fail with E0101. Normal checks and
   [activation rules](../spec/module-activation.md) still apply.

Discard incomplete output on failure or cancellation. Release old query
views and generation scratch once the consumer has copied its results;
the normal build reads files, not retained handles.

The [integration example](../../crates/kagari-cli/tests/reflection.rs)
uses these steps to generate a weighted field read. Changing only the
import behind `Count` changes the integer width and the computed result.
The generated code runs without retaining the generator's snapshot.
