# Application foundations

**Implemented foundations.** [API index and notation](../../standard-library-inventory.md#application-api-index)
· [Schedule](../../implementation-roadmap.md#implementation-order)
· [Service ownership](../stdlib.md#application-standard-library)

## Before 04

The [build and installation contract](../stdlib.md#migration-and-official-binary)
separates the six-group profile from independently selected services.
Use the installed contracts rather than migration examples:

- [Collection results](../../spec/collection-access.md#shared-interface-surface)
  distinguish replacement from insertion. [Literal construction](../../spec/collection-access.md#construction)
  has separate unit-returning operations.
- [Failures and extraction](../../spec/failure-semantics.md#explicit-script-failures)
  work outside tests. See [test selection](../../spec/syntax.md#test-selection),
  [`kg test`](../../spec/toolchain-tools.md#script-testing) and [Host-provided suites](../../spec/embedding-api.md#script-test-suites).
- [Structured logs](../../spec/builtins.md#structured-logs) require an installed
  sink, independent of the output group.

### Interpolation format specifiers

Use the [static suffix rules](../../spec/syntax.md#interpolated-strings) and
[executable example](../../../examples/syntax/string-interpolation.kgr). The
Core-only contract does not require a log provider or a dynamic formatter.

## Follow-ups outside the gate

* **Conversions and imports.** Evaluate `From<[T]>` for Vec and HashSet
  using the same bulk construction implementation. Migrate the inherent
  spelling only after checking contextual inference, explicit qualification
  and generic bounds. Keep HashMap, HashSet and extensions explicitly
  imported until collision and minimal-installation tests justify a change.
* **Assertions and fixtures.** Add `assert_approx_eq(left: f64, right: f64,
  abs: f64, rel: f64)` with finite nonnegative tolerances, exact same-sign
  infinity equality and NaN always unequal. Route failures through the
  same reporting owner. Reuse the runner’s captured output. Add deterministic
  fixture providers with the corresponding services.
* **Host usability.** Provide a readable diagnostic summary with file,
  location and message while preserving structured records. Show a
  background worker preparing reload against a cloned SDK `Program`.
  Never hold a frame-loop lock during compilation.
