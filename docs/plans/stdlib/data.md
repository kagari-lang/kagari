# Data formats and text

**Draft for review.** [API index and notation](../../standard-library-inventory.md#application-api-index)
· [Current JSON contract](../../spec/json.md)
· [Consumption by HTTP and SQL](services.md)

A configuration reload reads a bounded input, decodes it into fresh
settings, validates business rules and only then proposes a replacement.
Return a field path for a bad value. Retain the prior settings on a parse,
schema or publication failure. Decoding alone never publishes code or state.

## Shared conversion model

```mermaid
flowchart LR
    A["Script data and explicit implementations"] --> B["Serialize"]
    B --> C["Encoder operations"]
    C --> D["JSON, TOML, CSV row or binary writer"]
    E["Format reader"] --> F["Decoder operations"]
    F --> G["Deserialize"]
    G --> H["Fresh typed value"]
```

```text
std::codec
  trait Serialize { serialize(self, out: Encoder) -> Result<(), EncodeError> }
  trait Deserialize { deserialize(input: Decoder) -> Result<Self, DecodeError> }
  Encoder { null(), boolean(bool), signed(i64), unsigned(u64), float(f64),
            text(String), bytes([u8]), begin_array(), begin_record(),
            field(String), end() -> Result<(), EncodeError> }
  Decoder { kind() -> Kind, read_i64() -> Result<i64, DecodeError>
            read_text() -> Result<String, DecodeError>
            next_field() -> Result<Option<String>, DecodeError>
            next_item() -> Result<bool, DecodeError>
            skip_value() -> Result<(), DecodeError> }
  DecodeError { kind, path: [Field(String) | Index(u64)], offset: Option<u64> }
```

This is a proposed protocol shape. Pair every scalar write with a typed
read. Maintain a cursor over one value, explicit nesting and a finished
state. Reject use outside the active conversion, a second root, invalid
event order and incomplete containers. State belongs to the adapter,
with no escaping Rust borrow. Prove a Script implementation and one
stripped consumer before freezing dispatch or adding code generation.

* Start with bool, fixed-width numbers, String, Option, arrays, Vec and
  string-keyed maps. Require explicit field and enum mappings. No hidden
  access to private fields or dynamic schema lookup. Never serialize
  execution state, callbacks or live handles.
* Missing fields, explicit null and empty text differ. A record decides
  required fields and defaults. Present null maps to None for an optional
  field. Reject duplicate fields in the proposed typed record decoder.
  Preserve the current untyped JSON parser's own duplicate-key policy.
  A typed path needing duplicate evidence must see tokens before map
  construction. Reject overflow and unsupported data instead of narrowing.
* Reuse the [JSON limits and cycle policy](../../spec/json.md). Track the
  active path, allow repeated acyclic references and unwind scratch on
  failure. CSV rows use a restricted flat model. TOML has no null. A
  format that cannot represent an event returns UnsupportedType.
* Keep the shipped JSON value API. First implement a typed round trip and
  compare it with existing explicit conversions. If accepted, migrate
  `ToJson` and `FromJson` consumers to one conversion owner and remove
  superseded traits in one checkpoint. Do not introduce parallel blanket
  implementations. Rust SDK record conversion and script codecs have
  different inputs and stay independent. Derive is a separate language choice.

## Text formats

| Module | Proposed surface | Contract |
| --- | --- | --- |
| `std::json` | `decode<T: Deserialize>(String) -> Result<T, DecodeError>`, `encode<T: Serialize>(T) -> Result<String, EncodeError>` | Keep `parse`, `parse_with_limits`, `stringify` and `stringify_pretty`. Add error Display/Debug. Require a cycle and numeric equivalence decision before recursive JsonValue equality. |
| `std::csv` | `Reader::new(input, dialect)`, `headers()`, `next_row() -> Result<Option<[String]>, CsvError>`, `decode_row<T>()`, `Writer::new(output, dialect)`, `write_row([String])`, `finish()` | Support quoted delimiters, embedded newlines and escaped quotes. Report record and field numbers. A header is optional. No implicit type guessing. Finish reports flush failures. |
| `std::toml` | `parse(text) -> Result<Table, TomlError>`, `stringify(table)`, `decode<T>(text)`, `encode<T>(value)` | Support nested tables, arrays and typed date/time values. Preserve local versus offset times. Reject conflicts and unsupported values. No comment-preserving edit promise. |
| `std::ini` | `parse(text) -> Result<Document, IniError>`, `get(section, key) -> Option<String>`, `sections()`, `set(section, key, text)`, `stringify()` | Case-sensitive names, textual values and explicit duplicate errors. No command execution, include search or environment substitution. |

Accept Strings or in-memory cursors without an OS install. Optional stream
constructors use the [IO contracts](io.md#byte-streams-and-terminals).
At a chunk boundary retain only the unfinished token or row and parser
state. Conversions that need random access must document their whole-input
memory cost. Report malformed UTF-8 rather than replacing it silently.

## Bytes, codecs and matching

Use [in-memory byte codecs](../../spec/builtins.md#in-memory-byte-codecs)
for owned buffers, binary numbers, hex and Base64. A future stream reader
must report consumed bytes separately from its error.

```text
std::regex     Regex::compile(pattern: String) -> Result<Regex, RegexError>
  Regex { is_match(text) -> bool, find(text) -> Option<Match>
          find_all(text) -> Iterator<Match>, captures(text) -> Option<Captures>
          replace_all(text, literal: String) -> Result<String, RegexError>
          split(text) -> Iterator<String> }
  Match { start() -> u64, end() -> u64, text() -> String }
  Captures.get(index: u64) -> Option<Match>
```


* Compile a bounded regex once. First support regular patterns without
  backreferences or lookaround. Return UTF-8 byte offsets on scalar
  boundaries. Advance by one scalar after an empty match and emit at
  most one terminal empty match. Keep literal replacement distinct from
  capture expansion. No process-global pattern cache.
