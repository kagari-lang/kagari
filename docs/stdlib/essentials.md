# Application foundations

**Draft for review.** [API index and notation](../standard-library-inventory.md#application-api-index)
· [Schedule](../implementation-roadmap.md#implementation-order)
· [Service ownership](../stdlib-expansion-plan.md#application-standard-library)

## Before 04

Start with the [build and installation changes](../stdlib-expansion-plan.md#migration-and-official-binary).
Then deliver the four API changes below in order. Keep [current collection
signatures](../spec/collection-access.md#concrete-std-surface) until all
affected consumers can migrate in one change. The proposed API targets in
this chapter are the only new library APIs on the critical path to 04.
Keep identifier interpolation in Core. Select structured logging separately
from the existing six groups and explicitly install the sink.

### Collection results

| Public operation | Current concrete / interface result | Proposed common result |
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
Prepare a fallible return payload before the write. A discarded result must
not require a second search. Measure allocations on discarded versus observed
results. Preserve evaluation, failure and callback order in any optimization.

Migrate interface definitions, third-party implementation fixtures,
consumers of returned receivers, JSON building, examples, docs, benchmarks,
fuzz inputs, editor signatures and affected images. Test both aliases of
a stored object, replacement without structural edits and duplicate set
insertion. Keep the [literal plan](../collection-literals-plan.md) separate.
Its `append` and `put` deliberately discard insertion results.

### Failures and extraction

```text
core::panic
  panic(message: String) -> !
  assert(condition: bool) -> ()
  assert_eq<T: PartialEq>(left: T, right: T) -> ()
  assert_ne<T: PartialEq>(left: T, right: T) -> ()
Option<T>     unwrap() -> T                 expect(message: String) -> T
Result<T,E>   unwrap() -> T                 expect(message: String) -> T
              unwrap_err() -> E             expect_err(message: String) -> E
```

Use a single diverging failure operation with a typed reason (panic,
assertion, wrong variant) and bounded message. Report the requesting call
site through existing semantic origins. Proposal requires a
[failure contract](../spec/failure-semantics.md) and SDK mapping before
implementation. A trap stops this execution, preserves prior writes and
runs normal cleanup. `?` continues to propagate business values only.
Assertions stay enabled in release. Compare once, with left then right
evaluated once. Do not require Debug or invoke formatting callbacks to
report a failure. Expect arguments are eager. No implicit payload logging.

Expose assert helpers in the standard prelude after collision tests.
Keep explicit imports available without Std. Leave discovery, filters,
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

Parse the literal once in the frontend. Check type compatibility in Sema.
Retain ordered per-hole evaluation, even when user Display mutates state.
Pass checked formatting arguments to shared Core operations using ordinary
calls. Keep existing Display and Debug implementations. Check output growth
before allocating. Avoid a runtime format parser, dedicated opcodes,
backend-specific formatters and extra dependencies. Omit arbitrary
expressions, dynamic width and precision, user Formatter implementations,
macros and a separate formatting module. Revisit arbitrary radix conversion
only for an independent use case.

Require diagnostics on malformed and incompatible specifiers, Core-only
artifact execution and a real native hot loop with a formatted cold path.

### Structured logs

```text
std::log
  Level = Trace | Debug | Info | Warn | Error
  enabled(level: Level, target: String) -> bool
  write(level: Level, target: String, message: String, fields: [Field])
      -> Result<(), LogError>
  info(message: String) -> Result<(), LogError>     and trace, debug, warn, error
  Field { key: String, value: Text(String) | Int(i64) | Uint(u64) | Float(f64) | Flag(bool) }
```

One installed Rust sink receives an owned event with ordered fields.
The short forms use the application target and no fields. Filtering
succeeds without delivery. Arguments are still eager, so guard expensive
construction with `enabled`. Sink rejection is observable. The sink owns
redaction, buffering, timestamps and rotation. Logging confers no stream,
file or clock handle. Capture and assert the event in tests.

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
