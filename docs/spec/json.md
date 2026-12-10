# `std::json`

The optional Std bundle provides a bounded JSON DOM and explicit conversion
protocols. Import them from `std::json`; they are not in the prelude. The
[authored implementation](../../library/std/std/json.kgr) uses ordinary Kagari
values, collections and text operations. It needs no Host capability, reflection,
Serde registration or Runtime JSON support.

## Values and access

```text
JsonValue = Null | Bool(bool) | Int(i64) | Uint(u64) | Float(f64)
          | String(String) | Array(Vec<JsonValue>) | Object(HashMap<String, JsonValue>)
```

`is_null()` tests the `Null` tag. `as_bool()`, `as_str()`, `as_array()` and
`as_object()` return `Option` for their corresponding tags; arrays and objects
return aliases to their backing collections, not snapshots. `as_i64()` and
`as_u64()` accept either integer tag when its value fits their return type.
`as_f64()` accepts only `Float`; it never rounds an integer. `get(key: String)`
and `get_index(index: u64)` return `Option<JsonValue>` for object keys and
zero-based array indices. On the wrong receiver or a missing entry they return
`None`, distinct from `Some(JsonValue::Null)`.

## Parsing and formatting

```text
parse(text: String) -> Result<JsonValue, JsonError>
parse_with_limits(text: String, max_depth: u64, max_bytes: u64) -> Result<JsonValue, JsonError>
stringify(value: JsonValue) -> Result<String, JsonError>
stringify_pretty(value: JsonValue, indent: u64) -> Result<String, JsonError>
```

Parsing accepts exactly one value and surrounding JSON whitespace (space, tab,
LF or CR), following the grammar of [RFC 8259](https://www.rfc-editor.org/rfc/rfc8259).
No comments, trailing commas, unescaped U+0000–U+001F in strings or leading
BOM are accepted. Input `String` is already UTF-8; a surrogate pair in two `\uXXXX`
escapes decodes to one scalar, and any unpaired surrogate is rejected. Keys
compare as decoded strings without normalization: `"a"` and `"\u0061"` are
one key, and the last member wins.

- Tokens without a decimal point or exponent become `Int` when they fit `i64`
  (including `-0`). Larger nonnegative values become `Uint` when they fit `u64`.
  Integral tokens outside those bounds return `NumberRange`, never `Float`.
- Tokens with a decimal point or exponent become `Float`, rounded to `f64`.
  Signed zero and finite underflow to zero are accepted; a nonfinite conversion
  returns `NumberRange`. A numeric token longer than **1024 bytes** returns
  `NumberRange` before reaching the native scalar parser.
- Formatting sorts each object's keys lexicographically by their UTF-8 bytes.
  It escapes quotes, backslashes and U+0000–U+001F, preserving other UTF-8 scalars.
  `stringify_pretty` adds LF and the given **0–16 spaces** per level, plus a
  space after each colon. Empty containers stay on one line; neither function
  appends a final newline. This is not a canonical JSON encoding.
- Formatting rejects NaN or infinity with `NonFiniteNumber`. A finite float
  retains a decimal or exponent marker, so `Float(1.0)` and floating negative
  zero remain floats when parsed again. Small `Uint` values normalize to `Int`
  on a text round trip because JSON does not encode integer signedness.
- A shared array or object is serialized at each occurrence. A back-edge to
  an active ancestor returns `Cycle`; completed siblings are not ancestors.

## Limits and errors

The default input limit and the output limit are each **1 MiB**, inclusive.
`parse_with_limits` uses the supplied input byte limit; both parsing entry
points cap container depth at **128** (or less if requested). An outermost array
or object has depth one, and a scalar is allowed even at limit zero. Formatting
has the same 128-container-depth cap and counts actual emitted bytes, including
UTF-8, escaping, indentation and each expansion of a shared child.

`JsonError` exposes `kind: JsonErrorKind` and `location: Option<JsonLocation>`.
`Syntax`, `NumberRange` and parser `DepthLimit` errors have a zero-based byte
offset and one-based line and UTF-8 byte column. CRLF counts as one line ending;
lone CR and LF also start new lines. Input rejected by the upfront byte limit,
formatting errors and user-authored conversions do not have a source location.
`JsonError::new(kind)` creates an unlocated error. Limit violations, including
invalid indentation, return `SizeLimit`, `DepthLimit` or `InvalidIndent` as
applicable. Actor heap and stack quotas may fail independently; Runtime failures
and cooperative cancellation are not catchable JSON errors.

## Explicit conversions

```text
trait ToJson { fn to_json(self) -> JsonValue; }
trait FromJson { fn from_json(value: JsonValue) -> Result<Self, JsonError>; }
```

Implement these traits in Kagari to choose the fields, variants and policies
for a type. `FromJson` can report `TypeMismatch`, `MissingField` or `NumberRange`,
for example. `ToJson` only produces a DOM; formatting still validates the graph
and values. Neither automatic conversions, `derive`, direct typed streaming nor
host reflection is part of this module.
