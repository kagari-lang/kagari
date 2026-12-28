# Test preparation follow-ups

[Testing](../testing.md) owns fixture placement, current harnesses and route
checks. This plan retains deferred work and known coverage losses. A mapped
owner is not proof of equivalent assertions or current CI acceptance.

## Frontend source-fixture follow-up

- Select remaining complete fixed trait and inference programs at Sema,
  not the former HIR typechecking paths. Select diagnostic-heavy parser
  and standard-library cases where the existing UI schema fits. Keep
  positive typed checks separate from rejection-only HIR UI admission.
- For longer multi-module and revision tests, first map module identities,
  logical filenames, authored spans, provider setup and edit order. Move
  only fixed inputs. Keep AST/HIR facts, capture and dispatch observations,
  cancellation and retained snapshots in Rust. No fixture DSL.
- Use [the format rules](../testing.md#classify-the-contract-before-choosing-a-format).
  Compare exact bytes for trivia, malformed and diagnostic inputs. Format
  ordinary fixtures with `kg fmt` and verify with `kg fmt --check`. Check
  named case discovery, fixture pairs and the specific typed/negative
  assertions. Do not regenerate expectations to explain changed offsets.

## Directory readability follow-up (TP10-TP13)

**Implementation explicitly deferred.** Consolidate mixed test groups at
the smallest semantic owner, not all tests in a crate. The purpose is to
make implementation directories readable, not reduce harness or case counts.

| Checkpoint | Recheck before moving |
| --- | --- |
| TP10 · Frontend pilot | Re-inventory HIR imports and lowering. Analysis and typechecking have moved to Sema; do not recreate a HIR analysis directory. A clear existing `tests.rs` needs no move. |
| TP11 · Runtime | Inspect `api/program/reflection_tests.rs`, `code/native/patch_tests.rs` and `native/bundled/task_tests.rs` at their respective privacy boundaries. Use current VM, heap and task owners, not former assembly or scheduler paths. |
| TP12 · Executable and smaller groups | Review `kagari-exec/src/exec_types` and `declarations/verify` for former contract and declaration tests. Recheck Bytecode archive/verification, compiler `source/lower/abi`, package `modules/input_tests.rs`, Types identity and Source edit/assembly groups. `kagari-base` owns shared foundations. Do not move private children to unrelated siblings. |
| TP13 · Readability and handoff | Inspect substantial inline sections and remaining mixed groups, including analyzer code actions. Keep compact local modules where extraction adds navigation. Reconcile changed links, filters and [placement rules](../testing.md#default-placement-and-integration-exceptions). |

For each selected group, map old and new qualified names and relative
fixture paths before editing. Prefer `#[cfg(test)] mod tests;` and ordinary
children under `tests/`. Keep feature and platform conditions, ignored and
panic attributes, helpers, global allocators, temporary-file isolation and
private access. No visibility changes, forwarding modules, layout-only
`#[path]`, handwritten `include!` or new integration executables.

Compare discovery with the same target and features, including generated
and ignored rows. Reject missing, duplicate or empty selections. Then run
representative affected assertions: identity/diagnostics, registration and
cleanup, malformed admission or filesystem behavior as applicable. Each
batch must build. Apply [checkpoint checks](../../AGENTS.md#verification-and-tooling);
workspace tests and full matrices remain CI-only.

## Contract-test pruning (TP14)

### Retained samples and relinquished combinations

Treat the following as limits on inference, not a request to restore a
historical matrix. Add a witness only for a distinct uncovered contract.

| Owner | Sampling boundary |
| --- | --- |
| Compiler, ABI and wire | Const fingerprints and float bits do not cover every fixture × obsolete version. Representative invalid wire and ABI inputs replace exhaustive historical versions and matching-old requirements. Keep independent typed-operand and source-free rejection oracles. |
| CLI and formatter | Unrelated illegal options are not repeated at all three positions. Formatter rejection samples do not exercise every malformed character, interpolation or byte spelling; literal EOL checks omit the already-matching forced modes. Width-specific duplicate rows are not independent coverage. |
| SDK and analyzer | A representative malformed interpolation is not the full member, index, call, whitespace, brace and prefix matrix. Multiline edits sample delimiter damage, non-BMP insertion and restore; debug spacing, member holes, incomplete holes, byte escapes and hash mismatch are not all repeated on both EOLs. |
| Grammar and editors | Node rejection is not a native recovery-tree golden. Fourteen byte cases lost separate CLI corpus rows. TextMate operands can inherit earlier document state rather than start with a fresh stack. An analyzer lifecycle case does not prove every character escape. |
| Ownership and tools | The shared snapshot sample at 16 cycles does not cover both 1 and 128. CSV field mapping and integer grammar are checked separately, not in full product. Independent Pages conditions omit many simultaneous failures. Command recording is not source-spelling coverage. |
| Products | Direct Wasm sampled `usize` and `1isize`, not also `isize` and `1usize`. Native parsing, FakeWorker and host-independent metadata cannot replace actual product execution. |

### Unmatched lifecycle checks

The [language inventory](../testing.md#executable-language-inventory) replaces
neither an event log nor post-collection inspection. Check the current
owner before claiming coverage of all of these together:

- Record a rejected Host append without committing it, then cancel during
  an assignment RHS after an earlier write. Check exact calls, no pending
  store, no replay, frame/depth and observer-root cleanup, collection and
  retained array contents on fresh actors. A readback of `committed()`
  proves a selected effect, not the whole lifecycle. Keep the loop-triggered
  cancellation case separate from callback cancellation and overflow.
- Recheck the former Runtime-only standard-provider combinations at public
  Std/SDK boundaries: retained generic closure `Fn` constraints, Option in
  captured tuples and closures, sequence and mixed mutable captures, and
  repeat arrays under `PartialEq`. Six private scenarios were withdrawn;
  provider-independent provenance tests do not establish all six today.
- Check prior source-module, registration rejection, default-method and
  async cases by behavior using [the owner map](../testing.md#executable-language-inventory),
  not by resurrecting removed test targets. A stripped route within a
  source-enabled harness is not dependency isolation.

## Slow-test preparation follow-up

**Deferred measurement, not a speedup claim.** Reconstruct a matched pilot
for current scalar families, source sessions and installed providers. Keep
compiler, features, cache state, worker count, selected cases and machine
load comparable. Alternate fresh processes after warm builds. Report wall
and process-tree CPU, peak working set, allocation requests and retained
bytes after releasing each session and finally the engine. Compare repeated
names, 60 × 32 distinct names and fresh-engine controls; hold and drop
snapshots separately. A growing name set is not a leak without last-owner
and same-name controls. Earlier unmatched CPU loads invalidate a timing
comparison. [Frontend benchmarks](../frontend-benchmarks.md) measure a different
scope.

Separate compilation, installation, per-test mutable setup, execution and
teardown. Sample the current SDK, Sema, Runtime and compiler harnesses;
include exited CLI children without double-counting nested harness elapsed
time. A serial tail and allocator waits can coexist. Neither low parent CPU
nor a large test count justifies another pool or deleting assertions.

Before adding reuse, count candidate proof preparation, normalization,
verification and late table destruction on the same immutable input. The
prior three-pair SDK sample improved median wall by only 3.1% and CPU by
0.7%, with one slower pair and free-path waits still visible. It cannot
attribute those waits to catalog construction. Re-establish the actual
producer and last consumer; compare retained demands, cancellation, invalid
candidates and independent artifacts before sharing any fact.
