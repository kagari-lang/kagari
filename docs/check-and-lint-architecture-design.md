# Check & Lint Architecture Design Plan (v2 — Red-Team Hardened)

> [!NOTE]
> **Status:** Red-team-hardened standalone design plan (deferred). Kagari
> already separates mandatory semantic checking (`kagari-sema`) from optional
> linting (`kagari-lint`, with `LintEvidence::replay(&Policy)` shared by CLI
> and LSP). This v2 revision incorporates all soundness, HIR-fingerprint,
> incremental-cache, LSP-scaling, `Kagari.tools.toml`, rule-accuracy, and
> `--fix` safety fixes from the 2-way red-team audit against `main`.

---

## 1. Current State & Structural Gaps

Audit of [kagari-lint](../crates/kagari-lint/src/lib.rs),
[registry.rs](../crates/kagari-lint/src/registry.rs),
[policy.rs](../crates/kagari-lint/src/policy.rs),
[checking.rs](../crates/kagari-cli/src/checking.rs),
[tool_config.rs](../crates/kagari-cli/src/tool_config.rs), and
[kagari-analyzer](../crates/kagari-analyzer/src/main_loop/publication.rs#L443):

| Area | What Works Today | Architectural Gap |
| --- | --- | --- |
| **Core boundary** | Mandatory errors live in `kagari-sema`; `kagari-lint` replays policy on `LintEvidence` without re-running Sema. | `kg check` emits **zero** warnings; meanwhile `kg lint` currently opts **out** of `PackageBatch` and `--incremental` `Target::check` ([checking.rs:209](../crates/kagari-cli/src/checking.rs#L209)). |
| **Rule catalog** | 7 flat rules in [rules.rs](../crates/kagari-lint/src/rules.rs). | No rule groups, no pass separation, missing high-signal Kagari rules (`unused_must_use`, `unused_import`, `dead_code`, `unreachable_code`, `unreachable_pattern`). |
| **Suppression syntax & HIR cache** | `#[tool::allow("unused_parameter")]` on declarations. | Awkward `tool::` prefix + string quotes; rejects `Field`/`Variant` ([policy.rs:89](../crates/kagari-lint/src/policy.rs#L89)); lacks `#[expect(...)]`; **and** [fingerprint.rs:60-61, 79, 321](../crates/kagari-hir/src/hir/item/fingerprint.rs#L60-L61) hashes lint attributes, poisoning `SemanticCache` and triggering hot-reload recompilation on comment-like lint edits! |
| **Config & LSP parity** | CLI loads `Kagari.tools.toml` (`[lint]` flat keys). | LSP (`kagari-analyzer`) defines a separate `ProjectFile` that discards `[lint]` via `_lint: Option<IgnoredAny>` ([formatting.rs:25-30](../crates/kagari-analyzer/src/handlers/formatting.rs#L25-L30)), hardcodes `&Policy::default()` ([publication.rs:444](../crates/kagari-analyzer/src/main_loop/publication.rs#L444)), and never republishes diagnostics when `Kagari.tools.toml` changes. |
| **Auto-fixes (`Fix`)** | `code_actions.rs:149` inserts `#[tool::allow(...)]` suppression only. | No structured `Fix` / `Applicability` in `kagari-lint::Finding`, no `kg lint --fix`, and no SARIF output. |

---

## 2. Unified Product Model: `kg check` vs `kg lint`

Both commands preserve streaming memory and `--incremental` caching:

| Command | Role | Active Rule Set | Config & CLI Interaction |
| --- | --- | --- | --- |
| **`kg check`** | **Fast daily compiler & high-signal bug check** (`cargo check` + `go vet`) | 1. Mandatory errors (never suppressible)<br>2. **Core warning groups:** `correctness` + `unused` (excluding whole-package body passes when `--syntax-only` is set; `--syntax-only` remains strictly parser-only!) | Loads `Kagari.tools.toml` on projects (not standalone files, per [toolchain-tools.md:438](spec/toolchain-tools.md#L438)), applying config/attributes **only** to rules in `correctness` + `unused` so `[lint.groups] style = "warn"` never leaks style noise into `kg check`. Validates attribute IDs against the **full** registry so `#[allow(non_snake_case)]` never fails as `KG_LINT_POLICY`. Supports `--no-warnings` and `-D warnings`. |
| **`kg lint`** | **Full static analysis & CI quality gate** (`cargo clippy` / `ruff check`) | All mandatory errors + **all configured rule groups** (`correctness`, `unused`, `suspicious`, `style`, `reload`, opt-in `perf`) | Full `-A`/`-W`/`-D <rule-or-group>`, `-D warnings`, `--fix`, `--unsafe-fixes`, `--dry-run`, `--message-format=sarif`, `--list-rules`. |

- **LSP (`kagari-analyzer`)** loads the exact same workspace `Kagari.tools.toml`
  `LintConfig` (shared from `kagari-lint::policy`), republishes diagnostics on
  watched `Kagari.tools.toml` edits, runs fast file-local passes interactively on
  every edit, and runs whole-package passes only in background check-on-save
  (§5).
- **Direct SDK compilation (`Engine::compile`)** preserves mandatory checking
  only and remains unaffected by lint policy or `KG_LINT_POLICY`.

---

## 3. First-Class Attributes, `#[expect(...)]`, HIR Fingerprints & `Kagari.tools.toml`

### 3.1 Built-In Attributes (Directly Replacing `#[tool::allow/warn/deny("...")]`)

Because Kagari is unpublished ([AGENTS.md](../AGENTS.md#early-development-policy)),
**replace `#[tool::allow/warn/deny("rule")]` directly** with first-class
built-in attributes using bare path arguments (already parsed by HIR as
`AttributeValue::Path` alongside named `reason = "..."`, verified in
[attributes.rs:141-202](../crates/kagari-syntax/src/parser/grammar/attributes.rs#L141-L202)):

```text
#[allow(unused_parameter)]
#[allow(style)]
#[expect(unused_binding, reason = "placeholder until phase 2")]
#[deny(unused_must_use)]
#[warn(perf)]
```

- **Sema registration:** Add `"allow"`, `"warn"`, `"deny"`, `"expect"` to
  `SOURCE_ATTRIBUTES` ([language.rs:11](../crates/kagari-sema/src/language.rs#L11),
  checked in [attributes.rs:41](../crates/kagari-sema/src/language/attributes.rs#L41)).
  Reserve `#[tool::...]` strictly for opaque third-party tool metadata.
- **Argument validation (`policy.rs`):** Require `>= 1` positional bare path
  rule/group IDs; allow at most one trailing named `reason = "<string>"`; reject
  `#[allow(reason = "only")]`, duplicate or non-trailing `reason`, non-string
  `reason`, and unknown named keys as `KG_LINT_POLICY`.
- **Supported targets:** Lift [policy.rs:89](../crates/kagari-lint/src/policy.rs#L89)
  to accept `AttributeTarget::Field(_)` and `AttributeTarget::Variant(_)` (HIR
  `attribute_target_span` and `attributes::policy_site` already support both!).
- **Explicit syntax scope (current grammar boundaries):**
  - Kagari syntax currently supports **outer attributes on declarations/members
    only** — no inner `#![...]` module attributes ([syntax.md:410-411](spec/syntax.md#L410-L411)),
    no statement/expression attributes, and no enum variant `PayloadField`
    attributes ([ast/access/item.rs:31-47](../crates/kagari-syntax/src/ast/access/item.rs#L31-L47)).
  - Root modules (`src/lib.kgr`, `src/main.kgr`) use `Kagari.tools.toml`
    (`[[lint.overrides]]`) for module-wide policy; inner `#![...]` attributes
    and statement attributes are tracked as explicit syntax follow-ups if needed
    for standalone scripts or finer `#[expect]` granularity.

### 3.2 Sound `#[expect(...)]` Design Inside Snapshot-Free `LintEvidence`

To eliminate all 5 red-team false-positive traps (`kg check` subset skipping
`style`, broken-body recovery, LSP `lint_files` skipping `PackagePass` or
external `mod child;`, CLI overrides, and group expectations):

1. **`LintEvidence` stores `expectations: Vec<ExpectationRecord>`** alongside
   `findings: Vec<Finding>` (preserving snapshot-free `LintEvidence::replay(&Policy)`):
   - Each `ExpectationRecord` records: attribute `span`, normalized relative
     path, target rules/groups, the exact bitset **`executed_eligible_rules`**
     (which targeted rules actually ran on an eligible, non-broken target in
     this capture!), and matching finding indices.
2. **Exact fulfillment rules during `replay(&Policy)`:**
   - **Never fire `unfulfilled_expectation` if `executed_eligible_rules` is
     empty** (automatically immune to `kg check` skipping `style`, broken
     bodies skipping `BodyPass`, LSP `lint_files` skipping `PackagePass`, and
     `#[expect(...)] mod child;` when `child` wasn't in `lint_files`!).
   - **Group semantics (Rust RFC 2383):** `#[expect(group)]` is fulfilled if
     **any** rule in `group` fires a finding in scope.
   - **Precedence interaction:** Lower-precedence `Kagari.tools.toml` `allow`
     does **not** suppress `#[expect(...)]`; higher-precedence CLI `-A`/`-W`/`-D`
     for that rule/group **does** override and suppress the expectation check.
     `#[allow(unfulfilled_expectation)]` is permitted to silence
     `unfulfilled_expectation`.

### 3.3 Surgical Fix for HIR Fingerprint & Hot-Reload Cache Poisoning (CL1 Prereq)

Currently [fingerprint.rs:60-61, 79, 321](../crates/kagari-hir/src/hir/item/fingerprint.rs#L60-L61)
and [fingerprint/attribute.rs:44-71](../crates/kagari-hir/src/hir/item/fingerprint/attribute.rs#L44-L71)
hash **all** attributes into `items_fingerprint()`, `same_type_headers()`
(`self.headers.attributes.is_empty()`!), and `body_content_hash()` — meaning a
single `#[allow(...)]` evicts the entire workspace `SemanticCache` and triggers
unnecessary hot-reload patch recompilation!

- **Fix (~20 LOC):** Exclude pure lint/tool attributes (`allow`, `warn`, `deny`,
  `expect`, `tool::*`) from `items_fingerprint()`, `same_type_headers()`
  (checking only semantically significant attributes such as `derive`, `lang`,
  or unknown attributes), and `body_content_hash()`.
- **Decoupled lint invalidation:** Key lint policy/attribute replay on the raw
  module revision (never on `items_fingerprint()`), so adding `#[allow(...)]`
  replays lint instantaneously with **zero** Sema or bytecode invalidation!

### 3.4 Shared `LintConfig` in `kagari-lint` for `Kagari.tools.toml`

- Define ONE canonical `LintConfig` (`#[serde(deny_unknown_fields, default)]`)
  inside `kagari-lint::policy` used by **both** `kagari-cli`
  ([tool_config.rs](../crates/kagari-cli/src/tool_config.rs)) and
  `kagari-analyzer` (replacing `_lint: Option<IgnoredAny>` in
  [formatting.rs:25-30](../crates/kagari-analyzer/src/handlers/formatting.rs#L25-L30),
  replacing hardcoded `&Policy::default()` in `publication.rs:444` and
  `code_actions.rs:259`, and updating `watched_paths()` in
  [discovery.rs:627-654](../crates/kagari-analyzer/src/main_loop/discovery.rs#L627-L654)
  to republish diagnostics on `Kagari.tools.toml` edits).
- **`[[lint.overrides]]` path matching:** Always matched against the
  **workspace-root-relative path normalized to `/`** (stored per finding inside
  `LintEvidence`), using a small segment-aware `**`/`*` matcher inside
  `kagari-lint` (zero new `globset` dependency!).

```toml
# Kagari.tools.toml (at workspace root)
[lint.groups]
correctness = "warn"
unused = "warn"
suspicious = "warn"
style = "warn"
reload = "warn"
perf = "allow"

[lint.rules]
unused_must_use = "deny"

[[lint.overrides]]
paths = ["tests/**", "benchmarks/**", "**/tests/**"]
groups = { style = "allow", unused = "allow" }
```

**Precedence order (outer → inner, last explicit wins):**
1. Registry default (group default → rule default);
2. `Kagari.tools.toml` `[lint.groups]` → `[lint.rules]` → matching
   `[[lint.overrides]]` (in declaration order);
3. Source attributes (`#[allow/warn/deny/expect(...)]`) outer → inner;
4. CLI `-A`/`-W`/`-D` flags (group or rule, in order);
5. `-D warnings` promotes remaining `warn` findings without un-suppressing
   `allow` or fulfilled `expect`.

---

## 4. Rule Taxonomy (Hardened Against Real Kagari Semantics)

| Group | In `kg check`? | Default | Hardened Rules & Mandatory Semantic Contracts |
| --- | :---: | :---: | --- |
| **`correctness`** | **Yes** | `warn` | • **`unused_must_use`**: fires on bare `StmtKind::Expr` discarding **`Result<T, E>`** or **`core::future::Future<T>`** ONLY by default (intentional discard is `val _ = expr;`). *Dropped non-existent `TaskHandle<T>` (`core::task::Task<T>` drop explicitly does not cancel, and `spawn` already returns `Result`). `Option<T>` is opt-in/off by default to avoid `HashMap::insert`/`Vec::pop` false-positive storms.*<br>• **`derived_hash_with_manual_eq`** *(existing — signature-level, file-local via `AggregateCatalog`)*;<br>• **`self_assignment`**: `x = x`;<br>• **`unfulfilled_expectation`**: `#[expect(...)]` on executed, eligible targets (§3.2).<br>*(Deferred: `nan_comparison` — `f32::NAN` / `f64::NAN` constants do not exist in `core::num` yet; add only when constants land or restrict to literal `0.0 / 0.0`.)* |
| **`unused`** | **Yes** | `warn` | • **`unused_binding`** *(existing)*;<br>• **`unused_parameter`** *(existing)*;<br>• **`unnecessary_var`** *(existing — **fix predicate** in CL2/CL3 to aggregate `writes == 0 && !captured && initialized` across ALL bindings of `var (a, b) = ...`!)*;<br>• **`unused_import`**: **prerequisite — record `DirectiveId` provenance in `kagari-sema`** across names, types, variants, AND `CallTarget::TraitMethod` (`method_traits`); MUST exempt `pub use` re-exports AND package-participation imports (`use pkg as _;` / sole resolved import activating a dependency's trait impls!);<br>• **`dead_code`** *(batch/save-only PackagePass)*: package-private items with zero references; MUST exempt `pub`, root `fn main`, `pub use` re-export targets in private modules, `#[derive(...)]`-read fields/variants, trait impls, `native`/`host` declarations, and side-effecting `static` initializers (with clear note in `kg explain` against blindly deleting live-reloaded private items);<br>• **`unused_mut_field`**: excludes `host`/`native` structs and `pub` fields (reflectable); checks module-private `var` fields file-locally and `pub(crate)` fields in batch `PackagePass`. |
| **`suspicious`** | No | `warn` | • **`unreachable_code`** & **`unreachable_pattern`**: consume read-only queries exposed from Sema's **existing** [completion.rs](../crates/kagari-sema/src/typeck/completion.rs) and [exhaustiveness.rs](../crates/kagari-sema/src/typeck/body/joins/exhaustiveness.rs) (zero duplicated CFG/pattern solvers; `unreachable_code` exempts local `fn`/`static` declarations per [syntax.md:1076](spec/syntax.md#L1076));<br>• **`eq_op`**: identical side-effect-free operands (`a == a`, `a - a`, `a && a`);<br>• **`shadowed_loop_var`**;<br>• **`float_equality`**: direct `==`/`!=` on `f32`/`f64`. |
| **`style`** | No | `warn` | • **`non_snake_case`**, **`non_upper_camel_case`**, **`non_upper_case_globals`** *(existing)*;<br>• **`redundant_return`**: strict tail-position `return expr;` only;<br>• **`collapsible_if`**: nested `if a { if b { ... } }` without `else`. |
| **`reload`** | No | `warn` | • **`host_handle_closure_capture`**: closure capturing a concrete or transitive `TyKind::Host(_)` type (checked directly via Sema's `AggregateCatalog` with zero `kagari-exec` dependency), warning about scoped-host handle retention traps. |
| **`perf`** | No | `allow` | • **`single_byte_string_slice`**: `s.slice(i, i + 1)` inside loops (suggests `byte_at` for ASCII scans);<br>• **`alloc_in_loop`**: loop-invariant constant-shape collection/array allocations.<br>*(Deferred: `oversized_value_struct` — actual `GroupLayout::Product` limit in [transport.rs:195-218](../crates/kagari-exec/src/layout/transport.rs#L195-L218) is `1..=3` direct scalars and `0` roots, and `kagari-lint` does not depend on `kagari-exec`; activate only via a shared transport query rather than duplicating constants in `kagari-lint`.)* |

---

## 5. Three-Pass Architecture, Streaming `kg check` & 10M-LOC LSP Scaling

```text
crates/kagari-lint/src/
  lib.rs          -- `lint_check(...)`, `lint_all(...)`, `lint_files(...)`, `LintEvidence`
  registry.rs     -- `LintId`, `LintGroup`, `PassKind`, `Rule` (shared by `--list-rules` & `kg explain`)
  policy.rs       -- `LintConfig`, `Policy`, `Level`, `ExpectationRecord`, path glob matcher
  fix.rs          -- `Fix`, `TextEdit`, `Applicability`, disjoint multi-edit applier
  passes/
    syntax.rs     -- Pass 1 (per-file AST, parallel, runs on recovered syntax)
    body.rs       -- Pass 2 (per-file checked HIR/Sema: `unused_must_use`, `unused_binding`,
                     `unused_import`, module-private `unused_mut_field`, `derived_hash_with_manual_eq`,
                     `unreachable_*` via Sema queries)
    package.rs    -- Pass 3 (batch/save-only whole-package union of compact `ModuleRefSummary`s:
                     `dead_code`, `pub(crate)` `unused_mut_field`)
```

### Preserving `kg check --incremental` & O(1) LSP Keystrokes

1. **Interactive LSP (`lint_files` / `code_actions`) is strictly O(1) per edited
   file:** Runs ONLY `SyntaxPass` and `BodyPass` (including `unused_import`,
   module-private `unused_mut_field`, and signature-only
   `derived_hash_with_manual_eq`). **Never** runs whole-package body scanning
   (`dead_code`) on keystrokes or code-action requests! `PackagePass` runs only
   in CLI batch commands and LSP background check-on-save.
2. **Preserve `kg check`'s `PackageBatch`, `Target::check` disk cache, and
   streaming memory:**
   - Do **not** route `kg check` through `analyze_package` (which disables
     `PackageBatch` and retains every `AnalyzedModule` `TypeTable` in RAM).
   - Instead, inside streaming `ProjectView::check_unopened`
     ([views.rs:384-415](../crates/kagari-sema/src/db/views.rs#L384-L415)),
     compute and emit a tiny per-module **`LintModuleSummary`** (raw findings +
     `expectations` + compact `referenced_defs: Vec<DefinitionId>` for
     `dead_code`), drop the `AnalyzedModule` immediately, and persist
     `LintModuleSummary` alongside cached body verdicts in `Target`.
   - `PackagePass` then unions compact `referenced_defs` across the package in
     O(exports + refs) — staying 100% accurate on **body-only edits** without
     retaining a single `TypeTable`!

---

## 6. Hardened Auto-Fix (`Fix`) & `Applicability::Safe` Preconditions

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applicability { Safe, Unsafe, Placeholder }
```

Every `Safe` fix MUST satisfy strict compile-and-semantics-preserving proofs;
any case failing a precondition downgrades to `Unsafe` or `Placeholder`:

1. **`unused_binding` / `unused_parameter` (`_`-prefix):**
   - For struct/variant pattern shorthand (`val Point { x, y } = p;`), rewrite to
     **`x: _x`** (never `_x`, which fails field lookup!).
   - Mark `Safe` **only** after verifying (a) `_<name>` does not collide with
     any binding in the same pattern or parameter list, AND (b) `_<name>` is not
     referenced anywhere in the binding's lexical scope (preventing silent
     shadowing). Otherwise mark `Unsafe`.
2. **`unnecessary_var` (`var -> val`):**
   - Fire and mark `Safe` **only** when **every** binding introduced by the
     `StmtKind::Binding` (`var (a, b) = ...`) has `writes == 0 && !captured &&
     initialized`.
3. **`unused_import` deletion:**
   - Delete only when `DirectiveId` provenance proves zero value/type/variant/
     trait-method uses AND not `pub use` AND not a package-participation import.
   - When removing the last entry inside `use a::{x};`, **prune the empty group
     and delete the entire `UseDecl`** (never leaving `use a::{};`, which parses
     as `use a;`!). Clean trailing commas cleanly.
4. **`redundant_return` (`return expr;` → `expr`):**
   - Fire **only** in strict function/closure tail position (verified on CFG/HIR
     tail, never inside `if cond { return a; } b`).
   - Strip BOTH `return` and any terminating `;` in `{ return expr; }`, and
     rewrite bare `return` in match arms (`0 => return,`) to `()`.
5. **Preserve LSP suppression action (`code_actions.rs:149`):**
   - Keep `unused_suppression` (generalized to any lint rule!) and update its
     inserted attribute from `#[tool::allow("...")]` to **`#[allow(...)]`** in
     **CL1**; in CL4, surface `Fix` suggestions *alongside* the suppression
     QuickFix instead of deleting the suppression action.
6. **CLI `--fix` writeback:** Apply disjoint edits up to 3 fixpoint passes on
   workspace-owned files only (refusing dirty worktrees unless `--allow-dirty`,
   supporting `--dry-run`). Document running `kg fmt` after `kg lint --fix`
   (or canonicalizing single-item `use` braces in the fix emitter).

---

## 7. Phased Rollout Plan (`CL1`–`CL5`)

| Phase | Scope | Acceptance Gate |
| --- | --- | --- |
| **CL1 (Attributes, HIR Fingerprint Fix, Shared `LintConfig` & LSP Parity)** | Replace `#[tool::allow/warn/deny("...")]` with `#[allow/warn/deny/expect(...)]` across `kagari-sema`, `kagari-lint`, `kagari-analyzer` completion (`context.rs`, `context/attribute.rs`, `attributes.rs`), `code_actions.rs:149`, `explain.rs`, [spec/syntax.md](spec/syntax.md), and [spec/toolchain-tools.md](spec/toolchain-tools.md); allow `Field`/`Variant` targets; exclude lint/tool attributes from HIR `items_fingerprint()` / `same_type_headers()` / `body_content_hash()`; add `LintGroup`, `ExpectationRecord`, shared `LintConfig` (`Kagari.tools.toml` `[lint.groups]`/`[lint.rules]`/`[[lint.overrides]]`), and wire live `Kagari.tools.toml` loading + diagnostic republication into `kagari-analyzer`. | • Adding `#[allow(...)]` on a `pub fn` or local `fn` triggers **0** `SemanticCache` evictions and **0** hot-reload patch recompilations;<br>• `#[expect]` verified immune to subset skipping, broken-body recovery, external `mod child;` in `lint_files`, and CLI `-A` overrides;<br>• LSP respects `Kagari.tools.toml` and republishes diagnostics live on edit;<br>• `Field`/`Variant` suppression and `kg explain <group>` pass. |
| **CL2 (Streaming `kg check` Core Warnings & 3-Pass Split)** | Split `rules.rs` into `passes/{syntax,body,package}.rs`; fix `unnecessary_var` multi-binding pattern aggregation; project compact `LintModuleSummary` inside streaming `check_unopened` and cache in `Target`; enable `correctness` + `unused` in `kg check` (with `--no-warnings`, `-D warnings`, and strict `--syntax-only` separation); update affected `toolchain.rs` CLI fixtures. | • `kg check --incremental` retains `PackageBatch` + `Target::check` cache hits and streaming peak memory;<br>• `kg check` reports `correctness` + `unused` without leaking `style` from `Kagari.tools.toml`, while validating all attribute IDs against the full registry. |
| **CL3 (High-Value Rules Wave 1 + Sema Provenance)** | Record `DirectiveId` provenance in `kagari-sema` (incl. `CallTarget::TraitMethod`); expose read-only queries from `typeck/completion.rs` and `exhaustiveness.rs`; implement `unused_must_use` (`Result` + `Future`), `unused_import`, `dead_code` (batch/save `PackagePass` with all §4 exemptions), `unused_mut_field`, `unreachable_code`, `unreachable_pattern`, `self_assignment`, `eq_op`. | • Positive, negative, trait-import, `use pkg as _`, `pub use`, `#[derive]`, broken-sibling-body, and multi-module `.kgr` fixtures pass;<br>• Zero false positives across `library/core`, `library/std`, and `benchmarks/suites/awfy/`;<br>• LSP keystroke latency stays O(1) per file (`PackagePass` never runs in `lint_files`). |
| **CL4 (Unified `Fix`, `kg lint --fix` & LSP QuickFix Integration)** | Add `Fix` / `Applicability` to `Finding` & `DiagnosticRecord`; attach hardened §6 `Safe` fixes (`unused_import` with empty-group pruning, `unnecessary_var`, `unused_binding`/`unused_parameter` with shorthand & collision proofs, `redundant_return`); add `kg lint --fix` / `--unsafe-fixes` / `--dry-run`; keep `#[allow(...)]` suppression QuickFix alongside `Fix` actions in LSP. | • Adversarial `--fix` fixtures (`val Point { x, y } = p`, `val (x, _x) = p`, `var (a, b) = (1, 2); a = 3;`, `use a::{x};`, `{ return x; }`, `if c { return a; } b`) all preserve compilation and semantics;<br>• `kg lint --fix && kg fmt && kg check` round-trips cleanly. |
| **CL5 (Kagari `reload`/`perf` Rules & SARIF Output)** | Implement `host_handle_closure_capture` (via Sema `AggregateCatalog` `TyKind::Host` reachability), `single_byte_string_slice`, `alloc_in_loop`, and `--message-format=sarif` (SARIF 2.1.0). | • SARIF 2.1.0 schema tests pass in `kagari-cli`;<br>• Opt-in `perf` rules stay silent by default and catch real AWFY/Host-closure patterns without false positives. |
