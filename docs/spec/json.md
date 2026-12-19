# `std::json`

The optional Std bundle provides a JSON DOM and explicit conversion protocols.
Import them from `std::json`; they are not in the prelude. The
[authored module](../../library/std/std/json.kgr) builds and traverses the DOM in Script
using ordinary `Vec` and `HashMap` operations. Formatting tracks identity on
the active path: revisiting an ancestor is a cycle, but sharing a child across
siblings is allowed. The [closed Native operations](../../crates/kagari-stdlib/src/json.rs)
use [`serde_json`](https://docs.rs/serde_json/) for parsing and formatting.
They exchange a private managed text tape with Script, not a Rust view of
collection storage. No Host capability, reflection, user schema registration
or Runtime JSON support is required.

## Values and access

```text
JsonValue = Null | Bool(bool) | Int(i64) | Uint(u64) | Float(f64)
          | String(String) | Array(Vec<JsonValue>) | Object(HashMap<String, JsonValue>)
```

`is_null()` tests the `Null` tag. `as_bool()`, `as_str()`, `as_array()` and
`as_object()` return `Option` for their corresponding tags; arrays and objects
return aliases to their backing collections, not snapshots. `as_i64()` and
`as_u64()` accept either integer tag when its value fits their return type.
`as_f64()` accepts only `Float`. For schemas that accept any JSON number,
`to_f64_lossy() -> Option<f64>` preserves `Float`, converts `Int` and `Uint`
with `as f64`, and returns `None` for other tags, including numeric strings.
Large integers can round. For example, 9007199254740993 becomes 9007199254740992.0.

`get(key: String)` and `get_index(index: u64)` return `Option<JsonValue>` for object keys and
zero-based array indices. On the wrong receiver or a missing entry they return
`None`, distinct from `Some(JsonValue::Null)`.

## Parsing and formatting

```text
parse(text: String) -> Result<JsonValue, JsonError>
parse_with_limits(text: String, max_depth: u64, max_bytes: u64) -> Result<JsonValue, JsonError>
stringify(value: JsonValue) -> Result<String, JsonError>
stringify_pretty(value: JsonValue, indent: u64) -> Result<String, JsonError>
```

The bundled implementation uses Serde's default JSON parser, `Value` and
formatters; it does not enable arbitrary precision or insertion-order preservation.
Serde reads exactly one value, handles Unicode escapes, and keeps the last value
for each decoded key when building an object. Kagari does not separately validate
members discarded by that map or impose a number-token length limit. Cargo features
are unified when embedding; the behavior here describes the workspace's bundled
Serde configuration.

- Serde numbers map to `Int` if `Number::as_i64` succeeds, then `Uint` if
  `Number::as_u64` succeeds, otherwise `Float`. In particular, `u64::MAX` is
  exact, a larger integer can become a rounded `Float`, and bare `-0` can be
  a floating negative zero. Serde's number errors are ordinary parse errors.
- Formatting uses the default `serde_json::Map` order and Serde's escapes and
  number formatting. `stringify_pretty` selects Serde's pretty formatter with
  **0–16 spaces** per level. Neither entry point adds a trailing newline or
  promises a canonical encoding. A manually constructed NaN or infinity is
  serialized as `null` through Serde's float-to-`Value` conversion.
- A shared array or object is serialized at each occurrence. A back-edge to
  an active ancestor returns `Cycle`; completed siblings are not ancestors.

## Limits and errors

By default Std imposes no JSON input or output byte limit. The host can set
independent, inclusive UTF-8 byte ceilings through
[`portable::InstallationOptions`](../../crates/kagari-stdlib/src/portable.rs).
The policy belongs to that Std installation, not to the compiled artifact or
process. A script can lower the input ceiling for a single call with
`parse_with_limits`, but cannot raise the host ceiling. The output ceiling
counts the actual serialized bytes, including escapes, indentation, and every
occurrence of a shared child.

```rust
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{compact::Engine, error::RuntimeError};
use kagari_stdlib::portable::{InstallationOptions, JsonLimits, installation};

fn standard_engine(cancel: &CancellationToken) -> Result<Engine, RuntimeError> {
    let providers = installation(
        InstallationOptions {
            json: JsonLimits {
                max_input_bytes: Some(256 * 1024),
                max_output_bytes: None, // No JSON output byte ceiling.
            },
            ..InstallationOptions::default()
        },
        cancel,
    )?;
    Ok(providers.into_engine())
}
```

`parse_with_limits` can also limit the depth of the retained DOM after Serde
parses. Its outermost array or object has depth one; a scalar is allowed at
depth zero. Serde's own recursion limit still applies before this check.
Serialization caps graph traversal at 128 nested containers.

`JsonError` exposes `kind: JsonErrorKind` and `location: Option<JsonLocation>`.
Serde deserialization errors (including number overflow and Serde's own recursion
limit) are `Syntax`; their location uses Serde's line and column and a derived
zero-based byte offset. The offset is diagnostic, not an exact token span.
Kagari's `SizeLimit`, `DepthLimit`, `InvalidIndent`, `Cycle`, and explicit
conversion errors have no source location unless a caller supplies one.
`JsonError::new(kind)` constructs an unlocated error.

Native codec calls are synchronous and do not yield to other tasks midway
through a call. A finite parse or serialization may complete before a request
is observed; [execution cancellation](execution.md#opt-in-execution-cancellation)
guarantees no polling interval inside the codec. Use byte ceilings and depth
limits to constrain inputs and outputs. Actor heap and stack quotas can fail
independently of the JSON limits. Temporary Rust Serde values and buffered bytes are not charged to
the Actor's managed heap. An input ceiling limits the source bytes; an output
ceiling limits the serialized bytes and bounds staging by a lower bound on the
output size. Neither is an exact Rust memory quota. All managed outputs use Runtime's checked quota and root interfaces.
Serialization visits each object's stored key and value together, without a
separate key snapshot. Only a backing collection already on the active path
forms a cycle. Runtime failures and cooperative cancellation are not JSON errors.

## Explicit conversions

```text
trait ToJson { fn to_json(self) -> JsonValue; }
trait FromJson { fn from_json(value: JsonValue) -> Result<Self, JsonError>; }
```

Implement these traits in Kagari to choose the fields, variants and policies
for a type. `FromJson` can report `TypeMismatch`, `MissingField` or `NumberRange`,
for example. `ToJson` only produces a DOM; formatting still checks graph and
resource limits. Neither automatic conversions, `derive`, direct typed streaming nor
host reflection is part of this module.
