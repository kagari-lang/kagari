# Language conformance entry

Use [value semantics](value-semantics.md), [failure semantics](failure-semantics.md),
[modules](modules.md) and [activation](module-activation.md) to decide expected
behavior. The [testing guide](../testing.md#executable-language-inventory)
owns fixture registration, route accounting and CI execution. A registered
input is not a passing test. No single harness runs every contract on every
backend and load path.

## Where to check a behavior

| Observation | Current owner and limits |
| --- | --- |
| Syntax and rejection | [Grammar coverage](../syntax-coverage.md) checks parse witnesses. [Sema UI tests](../../crates/kagari-sema/src/tests/ui/) check invalid inputs before code generation. |
| Values and numeric policy | [Scalar families](../../crates/kagari/tests/compact_composition/language.rs) check the original product in the VM and independently loaded stripped products in the VM and, when enabled on a supported target, JIT. Scalar JIT checks require compiled entry and reject mixed execution. [SDK overflow tests](../../crates/kagari/tests/sdk.rs) check the producer's arithmetic policy across loading and replay. |
| Evaluation and failure | [Evaluation cases](../../crates/kagari/tests/compact_composition/evaluation.rs) check stripped execution, ordered output, result or fault, and selected committed writes. Enable `cancellation` for cancellation cases; without it those paths are skipped. |
| Cursors and callbacks | [Entry values](../../crates/kagari/tests/compact_composition/entry_values.rs) check collection changes during callbacks, fault propagation and actor reuse. [Std list failures](../../crates/kagari-stdlib/src/tests/execution/library_collections/list_failures.rs) distinguish `set` and reserve from a committed push followed by a stale read. |
| Dependencies | [Imports](../../crates/kagari-sema/src/tests/imports.rs) check diamond order and cyclic reachability. [Linked packages](../../crates/kagari/tests/compact_composition/packages.rs) check dependency selection and rejection of a primitive override. Reachability is not evidence of runtime effects. |
| Publication | [SDK replay](../../crates/kagari/tests/sdk.rs) rejects a stale publication with `Error::UpdateConflict`. [Queued resume](../../crates/kagari-runtime/tests/compact_facade/reload.rs) distinguishes a retained computation (1,046), a new one (2,046) and a detached actor. [Source reload](../../crates/kagari/tests/compact_composition.rs) checks an old async body calling a current target. |

For example, the [compound assignment](../../crates/kagari/tests/fixtures/language/language_contract/evaluation/assignment-evaluates-target-first.kgr)
prints `root`, `index`, `rhs` in order and returns 22. The plain assignment
prints the same sequence but returns 42. Removing the target during the RHS
instead yields `HostCallFailure` for a collection index out of bounds. In the
initializer trap and cancellation cases, calling `committed` on the same
actor must still return 42. That observation is stronger than checking an
error alone, but it is not a heap write trace.

```sh
cargo test -p kagari --features stdlib,jit,cancellation --test compact_composition -- language::evaluation::evaluation_order language::evaluation::failed_compound_shift
```

## Evidence still to reconcile

Do not infer the following combined lifecycle guarantees from the narrower
checks above. Match each to an independent assertion or add a focused case
at its owner before claiming coverage:

- **Host and heap effects:** a rejected output attempt versus a committed
  append, including argument order and absence of later calls. For a trap,
  rejection or cancellation during a compound RHS, check the surviving root
  set after frame cleanup, collect, then inspect the rooted array. A cancelled
  initializer and a bad shift do not cover every cancellation point. Final
  contents alone do not establish a general heap mutation trace.
- **Iteration:** extend the push and replacement evidence to insert, pop, remove
  and clear where needed. Check Host effects between the edit and stale
  `next`, then retained contents after collection, not just the error kind.
- **Loading and publication:** verify no load-time effects on a diamond and a
  cycle, release of stale candidate resources, and rejection of an obsolete
  exact native product without replay. Separate these from current-call
  selection through retained bodies and from checking a decoded value.

## Checked overflow: required native evidence

**Open acceptance requirement.** For each of addition, subtraction,
multiplication, signed negation and intermediate overflow, require a recorded
native invocation of the failing computation on **both** source/JIT and
independently serialized, decoded and verified artifact/JIT routes. Use fresh
actors and compare the first failing operation and structured overflow error
with the corresponding interpreter runs under [checked arithmetic](value-semantics.md#explicit-integer-arithmetic).
For example, given runtime `x = i32::MAX`, `(x + 1) - 1` must fail at the
addition even though the mathematical final result fits.

On each route, verify that the failure crosses the native ABI without losing
its category. Once native execution starts, a failure must never trigger a
second execution through interpreter fallback. Check entry counts and
once-only effects, not just the final error. Enabling JIT, compiling a body
or selecting fallback before entry does not satisfy this requirement.

The [Cranelift immediate tests](../../crates/kagari-codegen-cranelift/src/jit/compact/tests.rs)
check fault positions for compiled add, subtract and multiply. The [generated
scalar checks](../../crates/kagari/tests/compact_composition/generated/scalar.rs)
compare decoded and rewritten programs with a wider arithmetic model and
observe JIT entry. Neither establishes the full two-route matrix. Matching
per-case native entry and no-replay assertions on both routes remains pending.
