# Check and lint: deferred CL1–CL5 design

## Current boundary

[Project checking](../../spec/toolchain-tools.md#project-checking) reports mandatory
errors; `kg lint` also applies [optional policy](../../spec/toolchain-tools.md#configuration-and-precedence).
Both can check Normal and Test separately. `kg test` does not run optional
lints. `kg build --watch` is a [build and patch workflow](../../spec/toolchain-tools.md#watching-a-package),
not `check --watch`, `lint --watch` or a daemon. A persistent service is
[deferred](../../implementation-roadmap.md#toolchain-distribution-and-modes).

The [registry](../../../crates/kagari-lint/src/registry.rs) owns current rules.
[Lint evidence](../../../crates/kagari-lint/src/lib.rs) can replay policy without a
new semantic check. CLI project configuration is not automatic LSP parity:
[open diagnostics](../../../crates/kagari-analyzer/src/main_loop/publication.rs)
use default policy. The [editor suppression action](../../../crates/kagari-analyzer/src/ide/code_actions.rs)
uses `#[tool::allow("unused_parameter")]`-style syntax. Only exact
`tool::allow`, `tool::warn` and `tool::deny` paths are lint controls.
An IDE repair is not a batch `--fix` implementation.

**Everything below is proposed.** No new syntax, rule defaults, CLI flags,
cache guarantees or scheduling changes are authorized by this document.

## CL1 — Policy, attributes and invalidation

Consider replacing those three paths with bare `#[allow(...)]`, `warn`,
`deny` and `expect` together across syntax, Sema, lint, completion, fixes,
`kg explain`, specifications and fixtures. Require one or more positional
rule/group paths and at most one trailing `reason = "..."`. Reject unknown
IDs, named keys, duplicates and missing targets as `KG_LINT_POLICY`. Keep
opaque qualified attributes distinct. Consider fields and variants, not
payload fields, statements, expressions or inner attributes. Use project
configuration for root policy; finer standalone control remains open.

Share a strict `Kagari.tools.toml` reader with Analyzer. Test live edits,
removal, malformed input and republication. Proposed precedence, lowest to
highest: defaults, `[lint.groups]`, `[lint.rules]`, ordered path overrides
(`[[lint.overrides]]`), source attributes, command-line overrides. Define
segment-aware `*` and `**` on normalized workspace-relative paths. Apply
source policy from outer to inner and CLI overrides in argument order.
Finally `-D warnings` promotes only remaining warnings, not allowed or
fulfilled findings. Check same-level conflicts and group expansion.

Keep `expect` replayable without retaining a snapshot. Record its span,
relative path, scope, targeted rules, **executed and eligible** subset and
matching finding indices. A group is satisfied by any in-scope match. No
eligible execution means no unfulfilled warning: test a skipped style rule,
a broken body, an unopened `mod child;` and a package pass skipped on edit.
A lower config `allow` cannot erase the expectation. Higher CLI `-A`, `-W`
or `-D` overrides it. Permit suppression of `unfulfilled_expectation`.

Measure invalidation at [HIR fingerprints](../../../crates/kagari-hir/src/hir/item/fingerprint.rs),
header equality, body reuse and patch selection before changing any key.
An edit confined to lint policy on a public or local function should require
no semantic eviction or code regeneration. Refresh lint evidence, tool
attributes and source sites on the actual revision. Do not discard `derive`,
`lang`, unknown semantic attributes or metadata needed by another consumer.

## CL2 — Streaming checks

Consider `correctness` and `unused` warnings in `kg check`, with optional
`--no-warnings` and `-D warnings`. Validate IDs against the full registry
without enabling `style` through project configuration. Keep syntax-only
strictly parser-only, standalone inputs independent of project config and
SDK compilation independent of optional warnings. `kg lint` would use all
configured groups.

Separate syntax, checked-body and package passes. Run file-local passes on
eligible inputs, not a package walk per keystroke or code-action request.
Use background save checks and CLI batches for whole-package facts. In the
streaming check path, collect compact findings, expectation eligibility and
referenced identities before dropping body tables. Include summaries in
incremental hints only with sufficient validity evidence. Test body-only
edits, changed dependencies, policy replay, separate Test inputs, cold/warm
agreement, peak retained memory and interactive latency. Preserve cancellation,
deterministic diagnostics and reuse; do not assume constant-time analysis.

## CL3 — Candidate rules and evidence

- `unused_must_use`: discarded `Result` and `Future`, not an explicit
  `val _ = expr;`. Keep `Option` opt-in; `insert` and `pop` are common
  counterexamples. Do not infer cancellation from dropping a task handle.
- `unused_import`: require resolved directive provenance for values, types,
  variants and trait calls. Preserve re-exports and participation-only imports,
  including `use pkg as _;` or the sole route enabling a dependency impl.
- `dead_code`: package references, excluding public and re-exported items,
  root entry, derived reads, trait impls, Native/Host declarations and effectful
  static initialization. Warn about reload before suggesting removal.
  `unused_mut_field` needs every possible writer, including descendants or
  package peers; exclude public and Host/Native fields.
- `unreachable_code` and `unreachable_pattern`: reuse Sema control-flow and
  coverage facts, not another solver. Exempt local function and static
  declarations from executable reachability. Require effect-free operands
  for `self_assignment` and `eq_op`. Evaluate `shadowed_loop_var`,
  `float_equality`, tail-only `redundant_return` and `collapsible_if` without
  `else` separately. Defer `nan_comparison` until a sound witness exists.

Exercise valid and malformed siblings, derives, trait imports, multi-module
cases, Core, Std and AWFY. A missing analysis result is not proof of no use.

## CL4 — Fixes and writeback

Separate safe, unsafe and placeholder edits. Only proven safe groups may
apply by default. Preserve editor suppression as a separate explicit choice.

| Candidate | Required counterexample or proof |
| --- | --- |
| Prefix unused name | Change shorthand `Point { x }` to `Point { x: _x }`. Reject `val (x, _x)` and capture of a later `_x` read. Check constructor patterns too. |
| `var` to `val` | Every binding must be initialized, uncaptured and unwritten. `var (a,b) = pair; a = 3;` cannot change. |
| Delete import | Require CL3 evidence. Prune the entire last-entry `use a::{x};`, never leave `use a::{};`. Preserve commas, comments and participation. |
| Remove `return` | Verify actual callable tail. Remove its terminator too. A bare arm return may need `()`. Refuse `if c { return a; } b`. |

Proposed `kg lint --fix` needs disjoint, current edits on workspace-owned
files only. Define dirty-tree refusal, `--allow-dirty`, `--dry-run` and
explicit `--unsafe-fixes`. Bound fixpoint iteration (proposal: three passes),
recheck changed sources and compare behavior after formatting. Do not infer
semantic preservation from a clean build alone.

## CL5 — Reload, performance and interchange

Use Sema's aggregate facts for direct and transitive `host_handle_closure_capture`;
do not import the executable stack. Keep `single_byte_string_slice` and
`alloc_in_loop` opt-in. Test UTF-8 versus ASCII and actual loop-invariant
allocation shape. An `oversized_value_struct` rule would need a shared
transport query, not copied backend constants. Require false-positive controls
on real workloads and schema tests for proposed SARIF 2.1.0 output.
