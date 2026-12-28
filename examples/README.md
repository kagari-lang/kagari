# Kagari Examples

Run a standalone program from the repository root with
`cargo run -p kagari-cli -- run <path>`. Start with
[expressions.kgr](syntax/expressions.kgr). For provider-free generic
iteration see the [Script collection](../crates/kagari/tests/fixtures/embedding/installation/bag.kgr)
and its [consumer](../crates/kagari/tests/fixtures/embedding/installation/bag-consumer.kgr).

Many examples deliberately return `42` from `fn main() -> i32`. Running
them with `kg run` gives process status 42 without printing the number.
A shell or CI job will treat this as a nonzero exit. Use `kg check` if you
only need to check the source, or test for the expected status explicitly.
See [entry and exit status](../docs/spec/packages.md#cli-entry-and-exit-status).

Each syntax example has one row in the [contract inventory](../crates/kagari/tests/fixtures/language/contracts.txt).
The [testing guide](../docs/testing.md#executable-language-inventory) describes
the scalar, asynchronous, grammar and other contracts. Use the first command
for the scalar syntax family and the second to verify all registered inputs.

```sh
cargo test -p kagari --features stdlib,jit --test compact_composition -- language::scalar_contracts::case_24_syntax --exact
uv run python scripts/check_language_coverage.py --execute
```

Source tools can inspect an example without executing it:

```sh
cargo run -p kagari-cli -- fmt examples/syntax/string-interpolation.kgr --check
cargo run -p kagari-cli -- check examples/syntax/string-interpolation.kgr
cargo run -p kagari-cli -- lint examples/syntax/string-interpolation.kgr
```

Formatting check may report layout differences; lint warnings are optional and do
not mean a language error. See [tool configuration and rules](../docs/spec/toolchain-tools.md).
The formatter's full grammar matrix consumes the syntax fixtures without rewriting
them and runs in CI.

The [error-stack example](error-stack.kgr) intentionally returns Err: running
`cargo run -p kagari-cli -- run examples/error-stack.kgr` reports
`Result::Err: configuration: settings are missing` and exits with status 1.
This is a returned error, not a runtime trap. See [the reporting contract](../docs/spec/error-reporting.md).

| Executable feature | Small example or existing showcase | Expected result |
| --- | --- | --- |
| Fixed-width bitwise operations and compound assignment | [bitwise.kgr](syntax/bitwise.kgr) | `42` |
| Explicit casts and built-in numeric From/TryFrom | [numeric-conversions.kgr](syntax/numeric-conversions.kgr) | `42` |
| 6502 address arithmetic, stack/zero-page wrap, branches and ADC/SBC flags | [6502-numeric.kgr](6502-numeric.kgr) | `42` |
| Script Vec3/rays, analytic sphere hits/misses, normalization and local fixed-seed SplitMix64 sampling (64 samples) | [numeric-sampling.kgr](numeric-sampling.kgr) | `42`; public `sampling_checksum()` returns `0x396d503bb05c761a` |
| Standard `PartialEq/Eq/Hash`, `Debug/Display`, generic bounds and structural/identity keys | [standard-traits.kgr](syntax/standard-traits.kgr) | `42` |
| Custom/native iterators, associated Item and generic for loops | [iterators.kgr](syntax/iterators.kgr) | `42` |
| Explicit and fallible conversion protocols, reverse calls through core blanket impls | [conversions.kgr](syntax/conversions.kgr) | `42` |
| `Ordering`, `PartialOrd`/`Ord`, custom and generic comparisons | [ordering.kgr](syntax/ordering.kgr) | `42` |
| `Add`/`Sub`/`Mul`/`Div`/`Rem`, `Neg`/`Not`, different operand and result types | [operators.kgr](syntax/operators.kgr) | `42` |
| Read-only `Index`, generic access and shared returned objects | [index.kgr](syntax/index.kgr) | `42` |
| `Option`/`Result` constructors, propagation, lazy combinations, flattening and transposition | [result-option.kgr](syntax/result-option.kgr) | `42` |
| `val`, `var`, `while`, `loop`, `if`, `continue`, `break` and loop values | [control-flow.kgr](syntax/control-flow.kgr) | `42` |
| Block expressions, independent block statements, and block `match` arms | [blocks.kgr](syntax/blocks.kgr) | `42` |
| Array initialization, bulk copying, prepared sorting/filtering, lazy chunks and immediate range removal | [array-operations.kgr](syntax/array-operations.kgr) | `42` |
| Lazy bounded integer ranges, once-only endpoints and integer limits | [ranges.kgr](syntax/ranges.kgr) | `42` |
| `for` over Map entries and Set elements | [for-collections.kgr](syntax/for-collections.kgr) | `42` |
| Lazy adapters, short-circuit terminals, FromIterator, collect, partition and group_by | [collection-pipelines.kgr](syntax/collection-pipelines.kgr) | `42` |
| Nested iteration, aggregation, ordered extrema and fallible collection | [iterator-extensions.kgr](syntax/iterator-extensions.kgr) | `42` |
| Immutable Point snapshots, whole replacement in an array and Vec, and shared Marker identity | [value-struct.kgr](syntax/value-struct.kgr) | `42` |
| Struct fields, shorthand initialization, inherent methods, enum payloads, tuples, arrays and assignment targets | [data-model.kgr](syntax/data-model.kgr) | `42` |
| Arithmetic (including `%`), comparison, unary and short-circuit logical operators | [expressions.kgr](syntax/expressions.kgr) | `42` |
| Identifier-only String interpolation, static formats, Debug, literal braces and ordered intermediate strings | [string-interpolation.kgr](syntax/string-interpolation.kgr) | `42` |
| Numeric bases and separators, exponents, cooked/raw multiline strings, continuations and nested block comments | [literals-and-comments.kgr](syntax/literals-and-comments.kgr) | `42` |
| Unicode scalar characters, escapes, constants and character patterns | [char-literals.kgr](syntax/char-literals.kgr) | `()` |
| Byte characters and cooked/raw multiline byte arrays | [byte-literals.kgr](syntax/byte-literals.kgr) | `1` |
| Literal, wildcard, binding, nested tuple, struct and enum `match` patterns | [match.kgr](syntax/match.kgr) | `42` |
| Guarded `match` arms and pattern-bound guard names | [match-guards.kgr](syntax/match-guards.kgr) | `42` |
| `if val` and `while val` binding conditions | [binding-conditions.kgr](syntax/binding-conditions.kgr) | `42` |
| Tool metadata attributes on items, fields and methods | [attributes.kgr](syntax/attributes.kgr) | `42` |
| `\|` alternatives, shared bindings, inclusive and exclusive range patterns, constant bounds | [pattern-alternatives.kgr](syntax/pattern-alternatives.kgr) | `42` |
| Result error conversion through From with preserved diagnostic origins | [error-conversion.kgr](syntax/error-conversion.kgr) | `42` |
| Body inference, local placeholders, explicit call type arguments and numeric suffixes | [type-inference.kgr](syntax/type-inference.kgr) | `42` |
| Generic function `where` bound and trait call | [where-bounds.kgr](syntax/where-bounds.kgr) | `42` |
| Lexical closures, mutable captures, nested closures, function types and higher-order calls | [closures.kgr](syntax/closures.kgr) | `42` |
| Aliased module import | [import-alias.kgr](syntax/import-alias.kgr) | `42` |
| Inline module body and wildcard import | [inline-modules.kgr](syntax/inline-modules.kgr) | `42` |
| Private field with parent-visible module, function and method | [visibility.kgr](syntax/visibility.kgr) | `42` |
| Concrete interface value and dynamic method dispatch | [interface-dispatch.kgr](interface-dispatch.kgr) | `42` |
| Associated types, equality bindings, projection bounds and static/dynamic calls | [associated-types.kgr](syntax/associated-types.kgr) | `42` |
| Type-parameterized associated types, input/output bounds, inheritance and qualified projections | [generic-associated-types.kgr](syntax/generic-associated-types.kgr) | `42` |
| Scalar associated constants, defaults, overrides and qualified static access | [associated-constants.kgr](syntax/associated-constants.kgr) | `42` |
| Generic impls converted to concrete dynamic interfaces and table reuse | [generic-interfaces.kgr](syntax/generic-interfaces.kgr) | `42` |
| Supertraits, inherited projections, diamond deduplication and interface upcasting | [trait-inheritance.kgr](syntax/trait-inheritance.kgr) | `42` |
| Default method fallback, override precedence, generic impls and static/dynamic calls | [default-methods.kgr](syntax/default-methods.kgr) | `42` |
| Generic trait method | [generic-trait-methods.kgr](generic-trait-methods.kgr) | `42` |
| Functions, `const`, generics, structs, enums, arrays, tuples, fields, indexes, assignment and core standard modules | [standard-library.kgr](standard-library.kgr) | `(3, true, 2, true, 2, true, 12)` |

The [imported-traits](imported-traits/) files show public declarations, grouped
imports and cross-module trait implementations. The [compiler test](../crates/kagari-compiler/src/tests/source_programs.rs)
loads the generic example as separate modules. [host-trait-bound.kgr](host-trait-bound.kgr)
needs a host-supplied `demo::make` and the matching trait implementations.
These are not standalone CLI programs.

[host-interfaces.kgr](host-interfaces.kgr) demonstrates associated outputs on a
Host handle, qualified projections and static/dynamic interface calls returning
`42`. Run `cargo run -p kagari --example host_interfaces --features stdlib`: it installs `demo::Counter`
with its schema and bindings, compiles without invoking the callbacks, then executes
the decoded artifact with a registered Host root. The script imports `Counter`;
redeclaring it as `host struct Counter;` would not supply that schema. The
[host interface tests](../crates/kagari/tests/artifact_features/host_interfaces.rs)
exercise dispatch, permissions and rejection of invalid schemas.

Run these Rust examples from the repository root. The SDK defaults enable
`source` and `native`, not `derive`, `serde`, `stdlib` or `cancellation`.
The last example uses source tooling rather than a runtime installation:

| Boundary | Command | Result |
| --- | --- | --- |
| Runtime-owned Opaque methods, checked Rust read/edit loans and shared identity | `cargo run -p kagari --example scoped_host --features stdlib` | Script heals to hp=70; after a Rust edit, script inspects hp=71 through an alias |
| DTO derive with a retained Opaque field | `cargo run -p kagari --example value_interop --features derive` | `Applied(Response { amount: 40 })` |
| Optional schema-backed Serde | `cargo run -p kagari --example serde_interop --no-default-features --features source,derive,serde` | `Applied(7, 20)` and `Rejected("negative damage")` |
| Registered callback through stripped bytecode | `cargo run -p kagari --example typed_native` | `Some(("hello", "雪,"))` and `None` |
| Checked source attributes for a route table | `cargo run -p kagari-reflect --example routes` | Prints generated `route_info` source without executing handlers |

The [embedding guide](../docs/spec/embedding-api.md#typed-native-registration)
describes supported schemas and payload capabilities. The
[host interop contract](../docs/spec/host-interop.md) defines scope/loan and explicit
Kagari trait registration; Rust methods/traits are never exposed by DTO registration.

The examples cover executable forms; parser-only recovery cases remain in the
syntax crate tests. The [grammar-witnesses.kgr](syntax/grammar-witnesses.kgr)
file combines grammar branches for the syntax audit and is not a standalone
executable program.
The [syntax coverage audit](../docs/syntax-coverage.md) compares these witnesses
with EBNF rules and records forms that are still missing or unverified.

- `syntax/callables.kgr`: unified `Fn` bounds, contextual closure inference, and stateful callable objects used as callbacks.

## Packages and workspaces

The [package workspace](package-workspace/README.md) contains two source packages,
explicit workspace dependency inheritance, an external child module and multiple
public host entries. Its README gives CLI check/build/run commands and a Rust host
that invokes several exports from the same jointly compiled Program.

To deliver the same workspace as bytecode, run this Rust example from the
repository root with the SDK's `source` feature. The default member is
`gameplay`. Its separate package needs the matching `combat-rules` input.
The application includes both packages and needs no additional files.

```rust
use kagari::{ArtifactInput, Engine, Executable};

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let manifest = "examples/package-workspace/Kagari.toml";
    let packages = engine.export_package(manifest)?;
    let dependencies: Vec<_> = packages[1..].iter().map(|p| p.bytes.as_slice()).collect();
    let input = ArtifactInput::bytes(&packages[0].bytes).with_dependencies(&dependencies);
    let program = engine.load(input)?;
    let damage = program.bind::<(i32,), i32>("damage")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(damage, (21,))?, 42);

    let app = engine.export_app(manifest)?;
    let application = engine.load_bytes(&app)?;
    let damage = application.bind::<(i32,), i32>("damage")?;
    let mut actor = application.actor();
    assert_eq!(actor.call(damage, (21,))?, 42);
    Ok(())
}
```

These are two independent installations, not a hot reload. Only the producer
needs source support. A separate host can load a saved
application with `engine.load_file("gameplay.kapp")?`. Execution starts when
the host calls a bound function or runs the entry. See the
[SDK artifact API](../docs/spec/embedding-api.md#artifact-api) for file inputs,
required providers and cancellation.

## Persistent state across hot reload

Run the [persistent_static host](../crates/kagari/examples/persistent_static.rs):

```sh
cargo run -p kagari --example persistent_static --no-default-features --features source,stdlib
```

The example increments a `static var` counter, mutates an object stored in
`static val`, retains a callback, then changes `version()` from 10 to 20
without editing any initializer. After reload the counter advances from 2 to 3.
The retained closure and an ordinary call both call the new `version()` and
return 23. `READY` keeps its initialized value (10); the first read of `LATE`
runs the original recipe, which calls the new helper and returns 20.

`const` remains a compile-time value. `static` is explicitly typed, lazy runtime
storage local to an installation; `val` prevents rebinding, not object mutation.
Compatible reload shares cells but never retargets old code. Initializers cannot
start async work, recursive initialization fails permanently, and compatible
reload cannot delete/rename a static or change its storage contract. This is not
disk persistence or automatic snapshot/state migration. See the
[module guide](../docs/spec/modules.md#persistent-module-statics) and
[activation rules](../docs/spec/module-activation.md).

## Host-driven async tasks

Run the deterministic [async_tasks host](../crates/kagari/examples/async_tasks/main.rs):

```text
cargo run -p kagari --example async_tasks --no-default-features --features source
```

Its [script](../crates/kagari/examples/async_tasks/script.kgr) uses a synchronous
handler to pass a cold Future to `scope.spawn(work())`. The handler returns
before I/O starts. `drive_ready()` drains ready work, not a time slice. Each
iteration awaits an RPC and a database request. While the task waits the host
can call `ping`; a one-shot wake requests another drive without running script.
The host reads `Job.total` (300) with `reflect_get_field`. Closing a second
task's scope and driving cleanup retires its wait; a late reply is rejected.
The demo needs no network, timed sleeps, Actor framework or Tokio executor.

This script needs custom native providers. Export a package and let the
source-free host install those providers before loading it.

```text
cargo run -p kagari --example async_tasks --no-default-features --features source -- target/fixtures/async_tasks.kbc
uv run python scripts/check_features.py --async-only
```

The first command only writes the package. The second regenerates its own
fixtures and checks the source-free async consumer and its dependency graph.
The complete feature/backend matrix remains a GitHub CI responsibility.
