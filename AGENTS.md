# Agent Instructions

Kagari is a statically typed, GC-backed scripting language in Rust, prioritizing
host embedding, explicit execution semantics, tooling and hot reload. These rules
apply repository-wide.

## Early Development Policy

Kagari is unpublished. Prefer working implementation and clear architecture over
release/compatibility workflows unless released consumers or the user require them.
This overrides older plans' routine version bumps, artifact regeneration and
exhaustive checkpoint validation; correctness and assertions are not negotiable.

- Replace obsolete APIs/models directly. Do not retain hypothetical compatibility:
  old callers/readers, aliases, forwarding crates, duplicate entrypoints or semantics.
- Keep format/runtime ABI identifiers; bump only for publication, an explicit
  compatibility commitment or a user request.
- Artifacts/caches are disposable. Invalidate affected products when contracts/layouts
  change; batch fixture regeneration while preserving source-free/behavioral coverage.
- Keep scope finite and tied to concrete requirements; avoid unrelated migrations
  or continually expanding checklists.

## Authority and Task Context

- User instructions and authorized scope override repository defaults.
- [Goals](docs/project_goal.md) define direction, [architecture](docs/architecture.md)
  defines ownership, [roadmap](docs/implementation-roadmap.md) sets priorities,
  and `docs/spec/` defines behavior.
- At task start or direction changes, read relevant docs and implementation/tests;
  otherwise reuse context. Resume from the roadmap/plan and Git history. Before
  editing, inspect Git status/diffs and preserve unrelated work.
- For bugs, reuse a failure or focused reproduction when practical. Documentation
  and mechanical edits need no failing test.

## Engineering Priorities

Order: correctness/observable semantics, testability, host boundary safety, reload
correctness, maintainability, measured performance. Keep changes cohesive and
reviewable with explicit ownership.

### Architecture and Simplification

- Review responsibilities, data flow, ownership/lifetimes, invariants and execution
  paths before proposing or implementing features/optimizations. Replace unsuitable
  models coherently; remove superseded workarounds and temporary bridges.
- Start with the smallest model that preserves the observable contract. Give each
  fact one authoritative representation; delete unnecessary work before adding a
  layer, cache or policy. Caches and specialized paths need an owner, validity
  contract and concrete/measured justification.
- **Reuse established facts by default.** Consume checked results while inputs,
  assumptions and lifetimes hold. Validate independent inputs at their trust
  boundary, recheck transformed outputs and preserve dynamic checks where
  authority, liveness, generation or resource use can change. Keep independent
  test oracles; debug assertions cannot replace release correctness/safety checks.
- For major architecture/performance decisions, consult mature runtimes with a
  matching execution model (e.g., Rust for compiler lowering, OpenJDK for managed
  runtime/GC) and justify custom designs concisely. Scale research to the decision;
  routine fixes need no study.
- **Large project scalability:** treat large projects as ordinary workloads. Never
  make arbitrary whole-program counts a condition of validity or turn a benchmark
  size into a ceiling. Separate many independent items from runaway expansion of
  one input; bound unavoidable work at its owner, keep work proportional to
  affected dependencies and release scratch after last use. Follow
  [large-project acceptance](docs/plans/native-execution.md#large-project-acceptance).
- Keep checked arithmetic, representation bounds, safe allocation, cancellation,
  Host authority and GC invariants. Optional work may fall back before entry;
  required checks must fail explicitly.
- When explaining problems or design changes, show causality with a small concrete
  scenario comparing old/new behavior and preserved guarantees.

### Code Structure and Imports

- Split by crate/module responsibility. Keep facades/`lib.rs` for entrypoints and
  orchestration; keep feature policy out of generic loops and mixed concerns out
  of `common`.
- Rust limit: **1200 effective LOC** (excluding blank/comment-only lines, including
  tests/tracked generated source). Split oversized files at meaningful boundaries;
  bounded exceptions require documented evidence in `scripts/structure-exceptions.toml`.
- Use `foo.rs` with children in `foo/`, never `foo/mod.rs` (including tests/helpers).
  For helpers directly under `tests/`, set `autotests = false` and declare `[[test]]`
  targets. No handwritten `include!` (generated code only); use `#[path]` only for
  justified test/cross-target sharing.
- Separate adjacent definitions (functions/methods, trait signatures, types/traits/
  impls, inline modules, extern blocks, tests) with a blank line before attached
  comments/attributes. Compact import/mod/type-alias/const groups may be contiguous.
- Use explicit module-scope imports grouped with nested braces; avoid long use-site
  paths. **No production globs** (test-only scopes only) and **no repeated
  `super::super::`** in production (import from the owner via `crate::`; one
  `super::` for a direct parent). Do not add forwarding modules, broad re-exports
  or widened visibility to shorten paths.
- Every `pub use` (including restricted/test-only declarations) requires an exact
  `reexport-whitelist` entry in `scripts/structure-exceptions.toml`.
- Write comments, API docs and repository docs in English; converse in the user's
  language. Keep Rustdoc concise (summary, ownership/IDs, errors, compiling Rust
  examples or `text` sketches for Kagari).
- Before each implementation checkpoint, manually review changed imports, macro
  tokens, ownership and visibility (the [structure checker](docs/structure-checks.md)
  does not expand macros or resolve names), then run `scripts/check_structure.py`
  (plus `--self-test` when modifying it).

### Replacement and Migration

- Preserve ABI/schema, declared-access, bounds and handle validation. Update
  consumers/examples/tests without weakening meaningful coverage.
- Resolve integration errors through the intended architecture: no fake success,
  disabled validation, unchecked input or production `todo!()` stubs.
- Disclose any carried intermediate build/test failures in commit bodies; final
  acceptance requires carried errors resolved and required checks passing in their
  designated local/CI scope.

## Documentation Rules

**Docs describe current state, never a chronological journal.** Git commits and
Git history own completed phase logs, superseded attempts, command transcripts
and raw benchmark dumps. Link to the authoritative owner rather than copying text.

### Routing Table

| Content | Sole owner | Do not |
| --- | --- | --- |
| Shipped language, runtime, artifact & API contracts | `docs/spec/*.md` | Leave shipped specs inside `docs/plans/` or duplicate them |
| Current internal ownership, layouts & invariants | `docs/architecture.md`, `docs/architecture/*.md` | Add multi-hundred-line walkthroughs duplicating existing guides |
| User-facing guides & tutorials | `site/src/content/docs/` (update EN & ZH together) | Add ad-hoc guides at `docs/` root |
| Active multi-phase plans | `docs/plans/<topic>.md` (register in `docs/plans/README.md` & roadmap) | Create `docs/*-plan.md`, `docs/*-design.md`, or plans for 1–2 day tasks |
| Unstarted / deferred design proposals | `docs/plans/proposals/<topic>.md` | Mix proposals into `docs/plans/` root |
| Open review findings & minimal counterexamples | `docs/review/<subsystem>.md` (cross-layer in `docs/review.md`) | Create `*-audit/` directories or ad-hoc `*-review.md` files |
| Decision-relevant benchmark results & negative controls | `docs/performance/<topic>.md` (procedures in `benchmarks/`) | Commit raw JSON dumps or per-commit benchmark diaries |
| Priority order, blockers & open CI/gate index | `docs/implementation-roadmap.md` (1–2 line pointers per item) | Copy full reproducers, tables or review paragraphs into the roadmap |

### Writing, Updating and Retiring Plans

- **Threshold:** create a plan only for multi-phase work with persistent acceptance
  gates. Small features, refactors and bugfixes need no plan file.
- **Keep plans compact (target ≤300 lines) with four sections:** (1) Status &
  Links, (2) Goal & Non-Goals, (3) Key Decisions & Invariants, (4) Remaining Steps
  & Acceptance.
- **Edit in place, never append logs:** do not add `## Phase N Log`, dated update
  sections or trial histories. Put phase progress, test-selection rationale and
  command outputs in commit messages or chat replies.
- **Promote as you land:** when behavior lands, move its contract to `docs/spec/`
  or `docs/architecture/` and delete the corresponding section from the plan so
  active plans shrink toward zero.
- **Mid-flight changes & insertions:** rewrite changed decisions in place (at most
  1–2 lines noting a rejected alternative and its commit hash if re-trying it is a
  trap). Insert direct prerequisites into the ordered steps; route unrelated
  discoveries to `docs/review/` or `docs/plans/proposals/` instead of growing the
  active plan.
- **Delete on completion:** once implementation is complete, move any surviving
  open gate (≤2 lines each) to `docs/implementation-roadmap.md` or `docs/review.md`,
  then `git rm` the plan. Never keep a retired plan merely waiting on routine CI.

### Writing Review Findings

- Fix immediately actionable bugs/nits directly instead of documenting them.
- For deferred findings, append a compact entry (**≤10 lines**) to the owning
  `docs/review/<subsystem>.md` or `docs/review.md` with three elements:
  (1) affected owner/assumption, (2) minimal reproducer or counterexample,
  (3) closing criterion. Delete the entry once resolved (no `[DONE]` tombstones).
- Preserve test-input documents (`docs/kagari.ebnf`, `docs/syntax-*.tsv`,
  `docs/spec/bytecode/conformance.md`) when editing structure, and run
  `uv run --locked scripts/check_docs.py` on doc changes.

## Kagari Semantic Boundaries

- Preserve specified typing, generics/traits, checked numerics, shared objects and
  `Result`/`Option` propagation.
- Rust host state stays outside the script heap behind installed interfaces/typed
  paths; never expose unrestricted Rust references or bypass scoped borrow checks.
- Preserve left-to-right once-only evaluation, mutation commits, trap order and
  completed effects. Readonly views do not prevent mutation through another alias.
- Keep ownership/generation checks, explicit roots and cleanup on traps,
  cancellation, depth exhaustion and synchronous host reentry.
- Follow [reload call selection](docs/spec/module-activation.md#live-installations-and-call-selection):
  ordinary calls select current implementations; created closures/Futures and
  admitted frames/queued invocations retain selected bodies/providers and type
  environments while their ordinary inner calls select current code.
- Preserve cooperative cancellation under the [execution contract](docs/spec/execution.md).
  Executable contracts cannot depend on source analysis; backends consume checked
  facts, not re-resolved syntax/types.

## Compact Bytecode Changes

- Follow the [Compact boundary](docs/architecture.md#compact-verification-boundary)
  and [bytecode specification](docs/spec/bytecode.md). Specify record, instruction,
  encoding or rejection changes in the owning spec clause and examples before
  implementing them; cite a spec rule and concrete safety invariant for every
  verifier rejection.
- Derive redundant facts from the final program by default. Never replay Sema
  proofs, require compilation history, trust producer hints or embed backend
  caches/registers in the portable contract. Keep independent source-free
  generation/rewriting oracles at checkpoints.

## Verification and Tooling

- Follow [testing.md](docs/testing.md#classify-the-contract-before-choosing-a-format):
  inspect existing coverage before adding tests; strengthen existing cases over
  adding duplicates; put complete fixed Kagari programs in `.kgr` fixtures under
  the owning crate's `tests/fixtures/` (formatted with `kg fmt`, preserving raw
  bytes only for deliberate trivia/recovery/diagnostic contracts); assert specific
  values, error kinds, state transitions and cleanup at the intended layer.
- Locally run a focused affected contract set plus directly impacted regressions
  (using package/target/name filters and `--no-fail-fast` for multiple targets).
  Full-workspace tests (`cargo test --workspace`) and exhaustive feature/backend/
  platform matrices are **CI-only**, even for final acceptance. Workspace Clippy
  is required locally at implementation checkpoints.
- Report actual local results, known failures and pending CI separately; unrun
  checks are not passed. Documentation-only changes need `check_docs.py` and
  `git diff --check`, not Rust builds or Clippy unless requested.
- Use workspace Cargo profiles, default `target`/parallelism and `uv run python`.
  Keep temporary logs/measurements under ignored `target/`. Performance reports
  must include toolchain, machine, profile, features, parallelism, cache state and
  workload, separating compile/load from warm execution.

Local implementation acceptance (also CI):

```text
uv run --locked scripts/check_structure.py
uv run --locked scripts/check_docs.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

## Commits

- Commit only when requested. Exclude unrelated work; never amend/rewrite user
  commits without permission.
- Use Conventional Commits with imperative subjects preferably under 72 chars
  (`feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore`,
  optional scope; `!` for breaking API/format changes; include active-plan phase
  trailers and any disclosed carried failures in commit bodies).
