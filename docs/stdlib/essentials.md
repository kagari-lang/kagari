# Application foundations

**Implemented foundations.** [API index and notation](../standard-library-inventory.md#application-api-index)
· [Schedule](../implementation-roadmap.md#implementation-order)
· [Service ownership](../stdlib-expansion-plan.md#application-standard-library)

## Before 04

The [build and installation contract](../stdlib-expansion-plan.md#migration-and-official-binary)
separates the six-group profile from independently selected services.
The four changes below share that boundary. Identifier formatting and
failure primitives stay in Core. Logging requires a sink.

### Collection results

| Public operation | Previous concrete / interface result | Current common result |
| --- | --- | --- |
| Vec and MutableList `push(value)`, `insert(index, value)` | Self / unit | `()` |
| VecDeque `push_front(value)`, `push_back(value)` | Self / no list interface | `()` |
| HashMap and MutableMap `insert(key, value)` | Self / unit | `Option<V>` with the replaced value |
| HashSet and MutableSet `insert(value)` | Self / unit | `bool`, true only on first insertion |
| `clear()` on all four | Self on map/set, unit otherwise | `()` |

```text
Before   val items = Vec::new().push(1).push(2)
Target   val items: Vec<i32> = Vec::new()
         items.push(1)
         items.push(2)

Target   prices.insert("tea", 3)   → None
         prices.insert("tea", 5)   → Some(3)
         prices.get("tea")         → Some(5)
```

Keep alias identity, original equivalent keys, guard release, mutation
commit points and cursor invalidation rules. The existing
[table probe](../../library/std/std/collections/hash.kgr) already identifies
an occupied row. Use that row for replacement and report the outcome once.
The table constructs the replacement result before committing the write.
A discarded result uses the same single search. The
[collection contract](../spec/collection-access.md#concrete-std-surface)
covers receiver identity, cursor invalidation and callback behavior.
[Literal construction](../spec/collection-access.md#construction) has its own
unit-returning append and put operations.

### Failures and extraction

```text
core::panic
  panic(message: String) -> !
  todo() -> !                     unreachable() -> !
  assert(condition: bool) -> ()
  assert_eq<T: PartialEq>(left: T, right: T) -> ()
  assert_ne<T: PartialEq>(left: T, right: T) -> ()
  assert_with(condition: bool, message: fn() -> String) -> ()
  assert_eq_with<T: PartialEq>(left: T, right: T, message: fn() -> String) -> ()
  assert_ne_with<T: PartialEq>(left: T, right: T, message: fn() -> String) -> ()
Option<T>     unwrap() -> T                 expect(message: String) -> T
Result<T,E>   unwrap() -> T                 expect(message: String) -> T
              unwrap_err() -> E             expect_err(message: String) -> E
```

The three failure adapters share one diverging runtime path with a typed
reason, bounded message and requesting call site. See the
[failure contract](../spec/failure-semantics.md#explicit-script-failures)
and [SDK mapping](../spec/embedding-api.md#build-features-and-installation).
A trap stops this execution, preserves prior writes and
runs normal cleanup. `?` continues to propagate business values only.
Assertions stay enabled in release. Compare once, with left then right
evaluated once. No Debug bound or implicit payload formatting is required.
Expect arguments are eager.

Follow the failure-only evaluation of custom messages in
[Rust 1.100.1 assertions](https://doc.rust-lang.org/std/macro.assert.html).
Kagari uses ordinary typed callbacks in Core. The callback argument is
evaluated eagerly, including capture creation. Only a failed check calls its
body, once. The two comparison helpers pass their predicate to `assert_with`.
It forwards the returned string to the existing assertion adapter. A trap
during comparison or message construction propagates unchanged. The plain
assertions retain their direct checks without creating a callback.

The standard prelude exposes all seven functions. Core-only programs use explicit imports. Leave discovery, filters,
async test policy and `kg test` with [script testing](../script-testing-design.md).

### Interpolation format specifiers

Keep identifier-only capture. A literal such as
`"ID={id:04X}, name={name:-<12}, price={price:.2}"` uses checked Core
formatting even in a host without Std. Retain `{name}` and `{name:?}`.
Borrow the static subset of [Rust 1.100 formatting](https://doc.rust-lang.org/1.100.0/std/fmt/index.html)
including fill and alignment (`<`, `^`, `>`), explicit sign, alternate
prefix, sign-aware zero padding, width, decimal precision, integer bases
(`b`, `o`, `x`, `X`) and scientific notation (`e`, `E`). Width counts Unicode
scalars. Center puts odd spare padding on the right. Cover negative extrema,
negative zero, nonfinite values and multibyte fill.

[Syntax and compatibility](../spec/syntax.md#interpolated-strings) are
checked before execution. The parser reads the suffix once. HIR lowers it
to a Core call with constant layout arguments. The import inventory and
resolver share package-root lookup for that callee. Only the captured
identifier uses lexical lookup. Sema checks the normal function bounds.
For `{id:04X}`, `Radix` supplies the bits, the formatter emits hexadecimal
digits and the string builder reserves the checked size of the final text.
VM, JIT and source-free programs consume the same calls. No format parser
runs at execution time. Expressions, dynamic format strings, dynamic
widths and general Formatter implementations remain outside this surface.

### Structured logs

`std-log` exposes [`std::log`](../../library/std/std/log.kgr) and
[`kagari::log::Sink`](../spec/embedding-api.md#build-features-and-installation).

```text
std::log
  Level = Trace | Debug | Info | Warn | Error
  enabled(level: Level, target: String) -> bool
  write(level: Level, target: String, message: String, fields: [Field])
      -> Result<(), LogError>
  info(message: String) -> Result<(), LogError>     and trace, debug, warn, error
  Field { key: String, value: Value }
  Value = Text(String) | Int(i64) | Uint(u64) | Float(f64) | Flag(bool)
  LogError = Rejected
```

Short forms use target `app` and no fields. Filtering succeeds without
delivery. Arguments are eager, so guard expensive construction with
`enabled`. The sink owns redaction, buffering, timestamps and rotation.
Logging confers no stream, file or clock handle.

## Follow-ups outside the gate

* **Conversions and imports.** Evaluate `From<[T]>` for Vec and HashSet
  using the same bulk construction implementation. Migrate the inherent
  spelling only after checking contextual inference, explicit qualification
  and generic bounds. Keep HashMap, HashSet and extensions explicitly
  imported until collision and minimal-installation tests justify a change.
* **Assertions and fixtures.** Add `assert_approx_eq(left: f64, right: f64,
  abs: f64, rel: f64)` with finite nonnegative tolerances, exact same-sign
  infinity equality and NaN always unequal. Route failures through the
  same reporting owner. Provide captured output and deterministic providers
  when the runner lands.
* **Host usability.** Provide a readable diagnostic summary with file,
  location and message while preserving structured records. Show a
  background worker preparing reload against a cloned SharedProgram.
  Never hold a frame-loop lock during compilation.
