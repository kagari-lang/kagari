# SDK feature-boundary artifact

Ordinary file-backed language inputs live under [`language`](language), grouped
by their owning language contract (types/dispatch, collections/iteration, operators,
traits, Result/Try, strings and numerics).
Their directory-discovered cases keep route/result/GC configuration in the existing
Rust owner; boundary scenarios retain explicit assertions. The default-method
cursor input reuses `iterable-default-cursor.kgr` rather than copying it. Try
execution directly selects the canonical public example. The `language_contract`
subtree holds source data for explicit effect/trap/cancellation scenarios, not a
second runner. Numeric predicates stay generated from bounded Rust tables; only
useful fixed programs are extracted.
Host/async source data lives under [`embedding`](embedding), with fresh provider
installation, scheduling/borrow/reentry and cleanup assertions retained in Rust.
Syntax-example and stateful scenario inputs also live under
[`test-fixtures/language`](test-fixtures/language) and
[`test-fixtures/embedding`](test-fixtures/embedding). They are source data loaded
by the existing library test harness, not additional integration targets. Rust
owns expected values, route/GC configuration, traps, publication, alias checks and
resource cleanup. Ordinary inputs use normal four-space Kagari layout, LF and a
final newline, not the incidental indentation of their former Rust raw strings.
Preserve exact bytes only for dedicated line/whitespace/source-location contracts
and the canonical artifact source below. Keep logical source names unchanged; do
not normalize contents when loading them. Local attributes keep ordinary inputs
LF-only on Windows. See the [testing guide](../../../../docs/testing.md#existing-file-backed-patterns).

## Feature-boundary artifact

`target/fixtures/feature_artifact.kbc` is the disposable current-format artifact emitted from the exact
`feature_artifact.kgr` text with source name `memory://feature-artifact.kgr`.
It contains bytecode, carried declarations/dependencies and portable MIR, without
source text. The emitter checks the authored [`external` providers](feature_providers)
with the standard library. All four standalone SDK feature routes consume the same
bytes: artifact-only, `source`, `native`, and `source,native`. The reader installs
its own portable standard library and custom Native callbacks; it never builds
its own input file.

`main` remains the two-step scalar function used by both the trusted static ABI
fixture and real Cranelift compilation. Keep heap operations and calls out of this
entry: the static backend accepts only its exact constant/return contract.
`declaration_patterns` separately exercises nested generic struct/tuple bindings,
explicit rest omission and captured mutable leaves.
`default_update_values` separately exercises ordinary core scalar, array and Option
Default calls (including array/Option elements without Default), a scripted generic
Default implementation, and contextual Default in a base-only struct update.
An overriding update checks independent outer scalar slots, shared inherited array
storage, continued base usability and fresh storage from separate Default calls.
`transparent_alias_values` imports renamed reexports of closed generic struct and
enum aliases. Construction through the alias and target-typed function calls preserve
one shared mutable object, including through an enum payload; payload and empty
variants retain the target enum identity. Aliases need no source frontend at load
or execution time.
The portable execution test calls these entries and requires 42 from each,
including in builds without source support. It forces GC at allocation and checks
root/call-depth cleanup and non-quarantined runtime state after each entry.
`application_payload` exercises an external Native object retaining a closure and
an array. `required_methods` exercises String operations, array indexing, FromStr,
derived TryInto and primitive From. Source-free execution forces GC and checks
root/object/depth cleanup.
`native_enum_values` exercises nested native-authored enums and pinned payload
layouts. `native_propagation_values` exercises a registered Carrier<T>'s Try and
FromResidual callbacks with a source-defined nested payload. `standard_residual_values`
exercises Option, converted Result errors and ControlFlow breaks. Their already-checked
selected calls execute in every feature combination, including consumers with no
frontend dependency.
Native preparation explicitly falls back before entry for unsupported library calls;
the scalar entry must still execute actual native code.

`artifact_features::portable_fixture_matches_source_emission` checks canonical
bytes against current compilation without rewriting the fixture. Regenerate the
fixture after source or contract changes from the repository root:

```text
cargo run -p kagari --features stdlib --example regenerate_feature_artifact
cargo test -p kagari --features stdlib --test artifact_features portable_fixture_matches_source_emission
cargo test -p kagari --no-default-features --test artifact_features portable_artifact_executes_without_source_compilation
cargo test -p kagari --no-default-features --features native --test artifact_features native_artifact_preparation_and_execution_need_no_frontend
cargo test -p kagari --no-default-features --features native --test artifact_features real_cranelift_compiles_portable_artifact_without_source
```

The default producer also emits `target/fixtures/reverse_conversions.kbc` from the
[reverse conversion fixture](language/conversion_traits/reverse-conversions-call-the-destination-implementation.kgr)
using only the installed standard library. To isolate this contract, run:

```text
cargo test -p kagari --no-default-features --features stdlib --test artifact_features reverse_conversions::
uv run python scripts/check_features.py --conversions-only
```

The source-enabled filter compiles and decodes fresh bytes. The artifact-only
`artifact_features` target in the standalone feature consumer instead reads the
producer's file; `--conversions-only` deletes any stale product, regenerates it,
checks the dependency graph, and runs the same filter there. It checks the
selected Script call chain, rejects missing or forged blanket evidence, and
executes the exact payload/effect checks and a native scalar conversion sample.

`uv run python scripts/check_features.py --mixed-only` emits a fresh mixed fixture
and checks it in a standalone frontend-free consumer. The focused commands preserve
both native scalar-entry contracts without running the complete CI feature matrix.
Regeneration replaces the current fixture; it does not add a compatibility reader
or relax version checks. Keep canonical-byte, rejection and execution assertions.
