# Frontend and identity acceptance

**Keep this plan until full acceptance.** FA01–FA06 implementation and scoped
local acceptance are complete. Full workspace and exhaustive feature, backend
and platform acceptance remain pending CI. Retiring the plan also requires
reconciling the baseline failures below against the affected tests. A missing
old test name, a filter selecting zero tests or a passing adjacent route is not
a disposition. No additional implementation is authorized here.

## What must survive the migration

| Boundary | Acceptance witness |
| --- | --- |
| FA01 · [Identity values](../architecture/hir.md#module-and-definition-identity) | Construct equivalent paths independently, distinguish different segment boundaries, and round-trip portable references. Resolve a reference only in its own product. A declaration name does not establish membership in the supplying generation. |
| FA02 · [Compiler admission](../architecture/compiler.md#demand-and-freeze) | Recompile the same immutable checked input. Check real declaration membership, exact lexical parents and generated roles, supplier-specific bridges and nested async/initializer entries through source and independently loaded bytecode. Retain closures across replacement. |
| FA03 · Crate boundaries | `kagari-base` owns identity, `kagari-types` semantic types, `kagari-exec` executable contracts. Check the source-free dependency graph and mixed producer/consumer, including provider registration, without pulling HIR, Sema or Analyzer into executable admission. |
| FA04 · [Per-body storage](../architecture/hir.md#storage-and-ids) | Exercise two owners with the same local slot, wrong lowering, header versus body type syntax, static initializers, exact name and import sites, and retained old views. Local indices are not cross-edit keys. |
| FA05 · [Checking](../architecture/hir.md#query-work-reuse-and-publication) | Preserve simultaneous substitution, projection, recovery flags and expansion limits on shared `Ty` values. Check semantic and executable consumers independently; no solver replay in a loader. |
| FA06 · [Fallible views](../architecture/hir-flow.md#10-how-results-reach-tools-and-the-compiler) | Compare selected and complete checks, stale source-unit rejection despite shared lowering, invalid source versus cancellation, cold versus reused facts, edits and cache eviction. Diagnostics-only recovery cannot produce compiler input. |

The [incremental model](incremental-compilation.md) owns further reuse,
including negative reads and validation after repair. The [HIR review](../architecture-audit/hir.md)
owns unconfirmed findings. Do not reopen a separate disk-cache implementation
or change executable identifiers for this acceptance work.

## Local acceptance

The previous checks sampled declaration and import ownership, reachable impl
conflicts, exact executable keys and malformed references, source-free Native
and Host imports, nested calls, retained views, tools, library images and
mixed SDK installation. They did not run the full matrix. The following is a
map of **historical failures to current obligations**, not a claim that the old
commands still run or that current HEAD fails. Baselines identify controls,
not permission to weaken an assertion.

### SDK and executable failures

- **FA02, also on `51df0d282`**, SDK library with `stdlib`:
  `complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline`
  disagreed on the incompatible result update's error category. Exercise an
  allowed addition and an incompatible result separately; check the specific
  rejection, surviving state and next edit against the last committed base.
  [Patch tests](../../crates/kagari/src/program/reload/patch.rs) cover state and
  rejected publication, not by themselves that category or the former batch API.
  `async_failure_provenance_contract` lacked task/prelude bindings during
  snapshot setup. Supply those inputs and reach the producer failure; compare
  the [current async diagnostics](../../crates/kagari/src/engine/tests/async_diagnostics.rs)
  with and without source attachment. Neither old selector exists at `5404d15d1`.
- **FA03, also on `d435be4a6`**: Runtime
  `declared_native_enum_signatures_reject_missing_provider_contracts` expected
  a type-application error but failed first on missing nominal identity. At
  provider admission distinguish missing identity from a valid identity with
  a bad application. Verify which diagnostic is owed at each layer.
- **FA05, also on `9f79426a5`**, SDK source modules with `stdlib`: restore the
  semantic distinctions behind `dependency_generic_implementation_overlap_respects_trait_arguments`
  (missing root conflict) and `dependency_generic_implementation_checks_specialized_bounds`
  (valid specialization rejected). Check reachable conflicting versus disjoint
  applications and successful specialization through a dependency, not just
  header matching. `source_and_encoded_programs_execute_transitive_calls_and_shared_struct_layouts`
  expected `kagari-core` membership: check actual supplier demands and shared
  layouts on both routes, not ambient prelude membership. For
  `wildcard_import_follows_a_public_standard_module_alias`, verify resolution
  through the public glob; `pkg::facade::cmp` formerly produced `E0101`.
- **FA06, also on `52500e4c0`**: broader probes reported 65 SDK library
  failures **including** the four above, 12 Stdlib `library_collections`
  failures and a Compiler Native enum provider diagnostic mismatch. Reconcile
  these suites by contract and selected feature set in CI, including moved or
  consolidated cases. Do not count the four twice or assume the Compiler and
  Runtime failures share a cause.
- **SE04, also on `2faa82413`**: SDK `stdlib` callable-trait coverage accepted
  a changed witness in case 3 of `forged_constraint_operations_are_rejected_before_execution`.
  Identify the current executable requirement and vary the actual target or
  witness on an otherwise admissible source-free input. Require rejection before
  execution for invalid evidence; do not restore source inference in the loader.
  The direct-checking parity cases cannot close this question.

### Module identity acceptance

The former three package failures have different dispositions:

1. `trait_members_require_the_retained_scope_and_exact_parent` hit the orphan
   rule before its intended check. The [current record and parent test](../../crates/kagari-exec/src/declarations/verify/scoped_tests.rs)
   uses `pkg::traits` and `pkg::provider` in **one package**. Verify that the
   valid control reaches the member test and wrong parents fail there; preserve
   separate source orphan-rule coverage. The old retained-scope API is gone.
2. `unused_trait_headers_must_be_coherent_across_the_linked_inventory` expected
   rejection of unused overlap. [Current executable tests](../../crates/kagari-exec/src/exec_types/named/verify/tests.rs)
   distinguish unused headers from actual applications. Do not reinstate the
   old blanket rejection. [Sema](../../crates/kagari-sema/src/db/signatures/tests.rs)
   still diagnoses overlapping implementations reachable together, with both
   defining ranges. Check those distinct oracles, including split suppliers.
3. `ordinary_rules::case_2_async_block_capture` failed import checking before
   lint. FA01 supplied authored Core; the [lint case](../../crates/kagari-lint/src/tests.rs)
   uses `with_core_future`. Require the unused-binding count (one) and no
   unused parameter or unnecessary `var`, not merely successful imports.

For each surviving gap record the selected current test and feature route,
expected outcome and actual CI disposition. If a contract changed, identify
its replacement oracle instead of resurrecting obsolete setup. A failure at
an earlier phase cannot validate a later one.
