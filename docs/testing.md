# Test preparation and execution

[AGENTS.md](../AGENTS.md#verification-and-tooling) owns validation scope. Select
affected contract tests locally; CI owns complete workspace tests and exhaustive
feature/backend validation. Full-workspace Clippy runs locally for implementation
acceptance: `cargo clippy --workspace --all-targets -- -D warnings`.
This page defines source ownership, fixture formats, justified integration targets
and reusable test setup. The repository-wide contract/fixture organization
migration is complete; Git history owns its phase ledger and command logs.
The deferred [directory-readability follow-up](test-preparation-plan.md#directory-readability-follow-up-tp10-tp13)
will consolidate mixed source/test files under subsystem-local test directories
without changing semantic or harness ownership. It is recorded, not implemented.
That follow-up and the independent remaining performance measurement work belong
to the existing [preparation plan](test-preparation-plan.md), not parallel queues.

## Match the test to its semantic owner

Parser tests should not construct an SDK engine. Typing tests should use HIR;
runtime ownership and installation tests should exercise runtime boundaries.
SDK conformance tests retain the full checked source/artifact/backend path when
that path establishes the contract. Do not remove source-free, actual-native,
GC, cancellation or publication/call-selection coverage to reduce execution time.

## Classify the contract before choosing a format

A case has three separate dimensions: its primary semantic owner, its execution
requirements (such as source, decoded artifact, actual-native, platform or process),
and its expression form. File-driven input is a format, not a new semantic owner.
Classify individual cases; one Rust file may contain ordinary return checks and
stateful cleanup scenarios.

| Primary contract | Suitable expression form | Assertions that remain explicit |
| --- | --- | --- |
| Lexing, parsing and recovery | Source files with diagnostic or selected-tree expectations | Token bytes, ranges, partial tree and recovery behavior |
| Static semantics and diagnostics | Source plus structured diagnostics; Rust scenarios for surviving facts | Eligibility, neighbor facts and inference/identity isolation |
| Ordinary language execution | `.kgr` input with typed result expectations | Existing routes, runtime settings and result/root cleanup |
| Text and presentation | Input/expected golden files | Options, exact bytes, ordering, idempotence and error behavior |
| Pure algorithms and numeric boundaries | Rust tables or narrowly parameterized cases | Independent reference values, bit patterns, allowed sets and traps |
| Lowering, IR, bytecode and artifact admission | Constructed inputs and focused Rust assertions | Typed operands, effects, forged-input rejection and source-free validation |
| Multimodule and package acquisition | Fixture trees plus Rust graph/filesystem scenarios | Locks, fingerprints, namespaces and retained snapshots |
| Analysis across input changes and declaration membership | Explicit Rust scenarios | Current-input facts, owner identity and old-snapshot isolation |
| GC, roots, handles and resources | Explicit Rust scenarios; external source where useful | Foreign/stale rejection, accounting and release order |
| Host borrowing, conversion and reentry | Explicit Rust and compile-fail scenarios | Scoped access, alias rules, unwinding and synchronous reentry |
| Async, cancellation, statics and reload | Explicit Rust scenarios; external source where useful | Poll/drop/wake order, publication, version choice and cleanup |
| Products, processes and deployment | Existing dedicated process/platform runners | Real binaries, feature isolation, actual-native and source-free execution |

Prefer four forms: source plus typed expectations, stable text goldens, structured
Rust tables, and explicit Rust scenarios. Complete fixed Kagari programs should
normally live in crate-owned `.kgr` fixtures, not large Rust strings or `format!`
templates. Rust retains setup, operations and assertions, including specialized
AST/HIR checks; needing custom assertions does not require embedding the program.
Keep inline inputs for concrete reasons: byte/escape-sensitive witnesses, generated
scales, or compact fragments whose relationship to a Rust assertion/table is the
contract. Do not introduce a fixture template language just to share declarations.
Moving source out of Rust does not justify reducing a lifecycle test to its final
return value, or treating interpreter fallback as proof of native execution.

Fixtures stay under the owning crate; keep Rust orchestration in ordinary test
modules. Use explicit named registration and `include_str!` for fixed text inputs
when sufficient. Keep logical source filenames and byte-sensitive inputs stable.
Do not normalize whitespace, spans, float bits, effect order or identity distinctions
that the case is intended to test. Review golden changes as assertions, not output
to accept automatically; do not snapshot entire private `Debug` representations.
The repository-root [`.gitattributes`](../.gitattributes) pins ordinary Kagari
sources with `*.kgr text eol=lf`, including fixtures, examples and benchmarks.
Do not repeat that rule in each fixture directory. Keep local attributes only for
other formats or narrowly justified exceptions. A fixture that intentionally
requires raw CRLF/mixed bytes may use an exact-path `-text` override; ordinary
inputs do not need one.
Ordinary fixture loading must not silently trim or normalize text. Source-only
fixtures stay outside rejection-only UI discovery: successful analysis, selected
call targets, typed facts and ownership assertions remain at their Rust owner.

Use [`rstest`](https://docs.rs/rstest/0.28.0/rstest/) with descriptive
`#[case::name(...)]` inputs when independent cases share orchestration and
assertions but need explicit metadata. For a directory with one execution contract,
prefer `#[files(...)]`: each matched file becomes an independently scheduled test,
not one runtime directory loop. Keep unique stateful scenarios as ordinary
`#[test]` functions. Parameterization belongs to the existing library harness;
adding cases does not require a custom registration macro or integration target.
`rstest` is a workspace-managed dev dependency of the selected test owners, with
its default `async-timeout` and `crate-name` features disabled. Do not add it to
production dependencies or build a second registration DSL around it.

Inline setup/assertion logic into its parameterized test when no other caller
needs it. Keep helpers that have actual consumers or an independent responsibility,
such as the shared SDK execution runner; a new name is not itself a reason for
another forwarding function. Framework adoption does not inherently reduce
compilation/execution cost. Avoid uncontrolled operation/type/backend Cartesian
products and one serial test that walks an entire fixture directory. A custom
discovery harness needs a concrete justification for departing from ordinary
ownership rules.

### Compiler UI diagnostic tests

Here UI means user-facing compiler diagnostics, not graphical interfaces. The
source/expectation separation follows [rustc UI tests](https://rustc-dev-guide.rust-lang.org/tests/ui.html)
(reference review: 2026-10-24), without adopting compiletest's directive system.
Parser and HIR suites run in their existing library harnesses; CLI presentation
runs through the existing real-process target. Recovery trees, stronger typed
errors, healthy-neighbor facts and codegen eligibility remain explicit assertions;
a matching golden cannot replace them. No new test binary, source directive DSL,
production serialization API or test renderer is required.

#### Parser/HIR expectations

Each owner keeps homogeneous groups under `tests/fixtures/ui/<family>/`.
One independently discovered `<case>.kgr` pairs with the same-stem
`<case>.diagnostics.json`; the expectation is not discovered by a second glob.
Owner inventory checks reject missing, malformed or orphaned expectations and
unexpected files. Logical source names stay independent of physical fixture paths.
Parser delimiter fixtures check their count, severity and typed diagnostic kind
on the same parse used for the full JSON comparison. Their owner requires an
explicit typed expectation for each discovered parser UI fixture; do not silently
skip a typed assertion when adding or renaming an input.

The JSON root is an **ordered array** of full producer records:

| Object | Required fields |
| --- | --- |
| Diagnostic | `code` (string), `severity` (`error` or `warning`), `primary` (span object or explicit `null`), `message` (string), `labels` (ordered label array), `notes` and `helps` (ordered string arrays), `suggestions` (ordered alternatives) |
| Span | `path` (logical source name), `start`, `end` (nonnegative zero-based, end-exclusive UTF-8 byte offsets) |
| Label | `span` (span object), `style` (`primary` or `secondary`), `message` (string, possibly empty) |
| Suggestion | `message`, `applicability` (`machine_applicable`, `maybe_incorrect`, `has_placeholders` or `unspecified`), `edits` (nonempty ordered array) |
| Edit | `span` (span object), `replacement` (string) |

All fields are required, including nullable `primary` and empty arrays. Unknown or
duplicate fields, wrong/null types, positional arrays in place of objects, trailing
JSON and invalid UTF-8/source ranges fail. An empty root array means no diagnostics,
not a missing expectation. Do not sort, deduplicate, trim, discard warnings or
compare just the first matching code. Positive owners must separately establish
their successful result; an operational failure cannot become an expected diagnostic.

The [shared test-only schema](../crates/kagari-source/tests/support/diagnostics.rs)
belongs to the diagnostic/source owner and is shared narrowly by syntax and HIR.
Owners supply real `DiagnosticRecord` values; message generation, resolution and
line indexing remain production responsibilities. Validate every present raw span,
file identity, revision and captured-source membership **before** adaptation can
turn invalid ranges into anonymous locations. Projection to logical paths must
reject lost/stale/foreign/ambiguous locations, not normalize them into matching
`null` spans. Offsets are bytes, not display columns or UTF-16 units.

#### CLI streams and normalization

CLI sources pair with explicit mode-specific `.stdout`, `.stderr` and `.exit`
expectations, including empty stderr for failing JSON reports. Tests run
the actual `kg` binary. Compare human streams byte-for-byte. JSON mode validates
one complete object per line, with all public fields, ordered diagnostics/labels,
terminal summary and process status. Independently tally emitted records by
final severity and code. Check build products after diagnostics, including
the order of dependency paths. Compare the collected JSON set with unlimited
short output when exercising a human display limit.
Object key order is not a field-value contract, while separate serialization tests
may deliberately assert exact bytes. Top-level and nested positional substitutes,
unknown/duplicate/missing fields and malformed summaries fail.

Normalization is deny-by-default. The existing lint family maps only its known
owned physical-root location path to `$FIXTURE/script.kgr`: recognized human
location-line path slices, or JSON primary/label `location.path` fields. It rejects
neighboring/unreviewed paths. Never globally replace backslashes, messages, notes,
excerpts, whitespace, CRLF, offsets, source revisions or record/label order. Source
revision 1 is an explicit observed fixture assertion, not scrubbed process identity.
Other presentation/identity scenarios retain their direct source-bound assertions.

#### Compare, review, verify

Normal test/CI runs only read tracked expectations. For an intentional diagnostic
change, select affected cases, inspect received outputs (temporary artifacts under
`target/test-organization/ui/`), and update only reviewed expectations. No automatic
bless mode is provided. Rerun normal comparison afterward; generation alone is not
acceptance. Pair/admission tests and deliberate message/span/count/order/status
mismatches must detect broken expectations independently of the language producer.
Keep Unicode/CRLF coordinate coverage at its existing owner rather than normalizing
it away. Use selected nonempty filters; full UI and feature matrices remain CI-owned.

### Existing file-backed patterns

Use the existing owners as templates, not a new universal runner:

- [Formatter layout cases](../crates/kagari-format/src/tests.rs) use named `rstest`
  cases for input/expected pairs with explicit width/idempotence settings. The
  parameterized test compares exact output and second-format/narrow-width results
  directly, without a custom registrar or single-caller assertion helper. Data
  lives under `kagari-format/tests/fixtures/layout`. Full grammar inventory uses
  ignored directory discovery and remains CI-owned; local checks select a small
  representative set rather than executing the whole ignored group.
- [Parser error cases](../crates/kagari-syntax/src/tests/parser/errors.rs) retain
  typed delimiter kind/count/severity and separate partial-tree recovery checks.
  [Parser UI cases](../crates/kagari-syntax/src/tests/parser/ui.rs) discover paired
  `.kgr`/`.diagnostics.json` files under `kagari-syntax/tests/fixtures/ui/parser`.
  The real producer supplies all messages and labels. The
  [source-owned test schema](../crates/kagari-source/tests/support/diagnostics.rs)
  rejects malformed fields and validates captured identities/revisions and UTF-8
  ranges before projecting IDs to logical paths. Missing/orphan pairs fail the
  owner inventory; normal comparisons never update expectations.
- [CLI UI cases](../crates/kagari-cli/tests/ui.rs) run six explicit human/JSON
  modes through the actual `kg` process. Source revisions and coordinates, complete
  records/summary, exact streams and status are asserted. Only reviewed location
  path fields map the owned temp root to `$FIXTURE`; arbitrary message/excerpt text
  and CRLF are not rewritten. The existing toolchain target owns bounded pipe
  capture, process deadlines, kill/wait cleanup and exclusive temporary directories.
- [Semantic UI cases](../crates/kagari-sema/src/tests/ui.rs) group bare, installed-standard
  and local-function diagnostics without inferring policy from source comments.
  They bind final records to captured sources before projection. Stronger typed
  payloads, healthy-neighbor facts, query identity and codegen rejection remain
  explicit in their semantic owners; matching a golden does not replace them.
- SDK [language witnesses](../crates/kagari/tests/compact_composition/language.rs)
  select fixtures under `kagari/tests/fixtures/language`, export and decode a
  stripped artifact, link it and check the entry result in a fresh actor.
  [Reload cases](../crates/kagari/src/engine/tests/generic_reload.rs) keep the
  captured-source and stripped-artifact paths explicit and assert state before
  and after rejected and compatible updates.
  The remaining types/dispatch, collections/iteration, operators, Result/Try and
  string owners follow the same representation rule, not one universal execution
  policy. Rejection, linking, forged-contract and callback-lifecycle scenarios keep
  their explicit assertions in focused modules. Singleton and lifecycle tests need
  not be parameterized. Independent programs remain independent named cases; a common
  final result does not make them duplicate coverage.
- SDK host/async source data lives under `kagari/tests/fixtures/embedding` while
  installed typed paths, factories, iteration, error origins and scheduling keep
  explicit Rust scenarios. Shared async support selects its final intended product
  after fresh provider installation; it does not load a discarded synthetic program
  before source preparation. The synthetic source-free constructor remains a
  separate public-consumer proof, not an interchangeable source route.
- VM source data under `kagari-runtime/tests/fixtures` keeps its original execution,
  GC, native-boundary and owned-drive Rust observations. Standard runtime setup has
  one owner, but reflection's unverified loader remains distinct from verified
  module admission. Stdlib runtime-boundary support shares compilation only across
  compatible identity/options consumers, not mutable runtimes or codec contexts.
- Compiler compile-success programs use named fixture cases under
  `kagari-compiler/tests/fixtures/language_foundation`; typed lowering/emission and
  forged admission remain separate Rust owners. Compiler adoption uses existing
  test support rather than a second identity-collection implementation.
- Bytecode disassembly goldens under `kagari-bytecode/tests/fixtures/disassembly`
  contain stable body/descriptor fragments only. Dynamic header/fingerprint facts,
  declaration membership, independent decoding and writer-error behavior stay explicit.
- The [source-free numeric sample](../crates/kagari/tests/artifact_features/numeric.rs)
  consumes the artifact produced by `scripts/check_features.py --numeric-only`.
  It exercises execution and reclamation without a source frontend. Keep exact
  width, bit-pattern and error checks at their semantic owners.

Ordinary source fixtures use normal Kagari formatting: four-space indentation,
LF layout and one final newline, without copied Rust-string outer indentation or
incidental leading/trailing blank lines. Use the existing formatter, which verifies
non-whitespace tokens and typed grammar shape and preserves literal/comment spelling; do not
use global whitespace replacement that could change raw strings or continuations.
Exact extraction-byte checks establish migration equivalence, not a permanent
requirement to retain accidental Rust literal layout.

Preserve authored bytes where they are the contract: formatter input/output goldens,
dedicated whitespace/CRLF/literal line-rule cases, diagnostic byte/display ranges,
malformed recovery inputs, and canonical artifact sources. Keep their Rust assertions
and paired expectations intact rather than updating goldens to hide a layout change.
A file merely having CRLF or no final newline is not itself a reason to exempt it.
The repository-wide LF rule keeps ordinary Kagari checkout layout stable. Remove inherited
trailing-whitespace exceptions when normal formatting makes them unnecessary.

Keep logical source names and evaluation order unchanged. When reload tests construct
a new version by replacing source text, update checked matches alongside formatting
and assert each intended match count; a missing replacement must not silently turn
reload into the original program. Always read fixture contents as authored: formatting
is a reviewed repository edit, not normalization in a runtime loader or test driver.

### Directory-discovered syntax examples

`syntax_examples::source_examples` discovers `examples/syntax/*.kgr` at test
compilation through `rstest`. Ordinary files in that directory are admitted to the
same contract: standard installation, default GC settings, `i32` result `42`, and
source plus encoded-artifact interpreter routes. Adding an ordinary example needs
no Rust registration row. This is not permission to execute arbitrary repository
`.kgr` files under that contract.

Five existing files remain explicitly excluded, not silently skipped on failure:

| File | Different contract / existing owner |
| --- | --- |
| `async.kgr` | Cold async declarations without a synchronous `main`; async execution has its own owners. |
| `byte-literals.kgr` | Returns `1`, not `42`; formatter tests retain literal-byte and layout checks. |
| `char-literals.kgr` | Returns unit, not `i32`; character semantics and formatter tests have their own assertions. |
| `grammar-witnesses.kgr` | Parser/formatter grammar witness with unresolved external declarations, not a standalone executable. |
| `try-protocols.kgr` | Returns `42`, but the Try owner requires forced GC, encoded-only transport, reload retirement and heap cleanup; `try_protocols::ordinary_execution` selects this canonical input directly. |

The four separately selected root examples and two extracted programs stay explicit
in `additional_source_examples`: the repository root example directory has mixed
host/async/error contracts, and the grouped-glob case intentionally uses only the
artifact interpreter route. Do not relocate/copy public examples merely to make a
glob work, infer policy from source text, or gradually replace every case row with
an exclusion. New different-contract examples need an explicit owner and reviewed
admission decision; homogeneous test-only fixture directories should instead group
by contract.

The discovered test receives a physical path, reads its UTF-8 text without
normalization and retains the logical name `examples/syntax/<filename>` for source
origins. Missing files fail with the physical path. Existing scripts are not
rewritten and result-release/root cleanup remains in the shared execution runner.

The SDK build script watches the external syntax and language-fixture directories
when the source feature and each directory are present, including source-only
builds. File additions/removals therefore rerun macro discovery; do not rely on
`include_str!` content tracking to notice new files.
The missing-directory guard keeps standalone consumers from requiring the workspace
example tree. This hook adds no source-analysis or framework production dependency.

The separate [script testing proposal](script-testing-design.md) does not provide
an implemented `kg test` runner and is not a prerequisite for these patterns.

## Native ecosystem and product boundaries

Use Node's native named tests, Python `unittest`/`subTest`, Tree-sitter corpus and
existing browser/editor runners rather than translating them into Rust cases.
A complete incremental edit history remains one scenario. Direct-browser fixed
sources live under `site/scripts/fixtures/wasm-browser`; the existing runner keeps
mode/result/effect metadata and fails missing data without normalizing its bytes.

Native binding, WASI grammar, TextMate/Oniguruma, actual editor hosts, FakeWorker,
actual Worker, direct WASM and browser UI prove different boundaries. Refresh a
stale ignored native binding from committed sources before diagnosing grammar
semantics; metadata or a native query alone is not actual-host acceptance. Zed's
host probe exit 2 is explicitly incomplete. Keep fixture producers, product hashes,
source-free graphs, source-deleted AOT and benchmark timing/allocator windows at
their existing owners. Static extraction/provenance checks do not pass an unrun
browser/product/feature matrix or establish a speedup.

## Default placement and integration exceptions

Put ordinary tests beside their semantic owner under `src/`, using `#[cfg(test)]`
and ordinary modules. Split larger suites by contract; keep library roots for
declarations. Several crates, filesystem access or a backend do not by themselves
require a separate integration executable. Cargo schedules test executables
sequentially; the harness schedules cases within one executable concurrently.
Compilation parallelism (`-j`) does not remove those execution barriers.

The workspace keeps nine integration targets for concrete boundaries:

| Package / target | Reason |
| --- | --- |
| `kagari-cli` / `toolchain` | Executes the actual `kg` binary to verify stdout/stderr, JSON, exit status, project side effects and direct SDK agreement. |
| `kagari` / `artifact_features` | Standalone consumer checks ordinary public visibility and source-free feature/dependency isolation. |
| `kagari` / `async_execution` | Standalone native-wait/owned-execution consumer, including builds without source/native features. Source scenarios live in the runtime unit tree. |
| `kagari` / `async_facade` | External consumer of public typed async calls, direct await and externally driven execution; keeps public API visibility and lifecycle checks outside the library harness. |
| `kagari-analyzer` / `stdio` | Launches the actual analyzer process to verify framed stdio messages, synchronization, bounded transport and shutdown. |
| `kagari-stdlib` / `native_schema` | External derive, `native_data!` and Serde expansion against ordinary runtime visibility. Manual rollback cases live beside schema registration. |
| `kagari-stdlib` / `allocation_contracts` | A single custom global allocator with thread-local measurement windows for the existing native/interface allocation assertions. |
| `kagari-runtime` / `core_calls` | Provider-independent whole-call measurement with an explicitly authored application Native module and a separate allocator process. |

Runtime's unit/test/example graph excludes kagari-stdlib. Standard-library-dependent
fixtures and consumer scenarios live in kagari-stdlib and use public Runtime APIs;
no provider implementation is injected into Runtime's test crate. The stdlib schema
consumer enables Runtime serde only through dev dependencies, without adding a
standard-library product feature. Raw Runtime unit fixtures use recipient-local
identity preparation; detached/source-free consumers keep the independent scope.

Lifetime/compile-fail doctests, standalone AOT deployment and executable examples
retain their separate purposes. The feature script uses standalone manifests;
library unit builds cannot replace proof of the production dependency graph.

For the bounded [numeric sampling example](../examples/numeric-sampling.kgr), run:

```text
uv run --locked python scripts/check_features.py --numeric-only
```

This emits a fresh disposable KBC under `target/fixtures/` with the source-enabled
producer, then builds a separate no-default-features SDK consumer. Its normal/build
dependency graph must exclude source analysis, HIR, MIR, compiler and native codegen.
The consumer runs only `artifact_features/numeric.rs`, requiring the explicit
artifact path; it checks the example result, exact sampling checksum and execution
cleanup. That file is selected by the generated standalone manifest, not added as
another workspace integration target or silently skipped when a product is absent.
The full CI feature-script invocation includes this case once; `--numeric-only`
does not run the full feature matrix. `--async-only` remains the separate async
selection, and the two focused modes cannot be combined.

Tests that combine stdlib-created runtime objects live in
`kagari-stdlib/src/tests/runtime_boundary`. A runtime unit harness and the ordinary
runtime dependency used by stdlib have distinct Rust type identities. Keep these
composition tests at the consuming layer instead of adding self aliases or
changing production dependencies to force the types together.

Shared fixtures serving actual external targets may use a narrow `#[path]`.
Declare them once per harness and import that owner. Preserve feature/platform
gates, ignored status, malformed-input checks, cleanup assertions and fixture
paths when relocating cases. Review global state and temporary paths for newly
concurrent execution. SDK standard preparation is shared, while runtimes, source
sessions and captured mutable host state remain case-local.

Select by package, library and qualified test filter, for example:

```text
cargo test -p kagari --lib -- runtime::tests::language::syntax_examples::source_examples::path_01__UP__UP_examples_syntax_array_operations_kgr
cargo test -p kagari-stdlib --test allocation_contracts -- native_allocations::
```

Do not combine these examples into a routine workspace sweep.

## Package contract owners

Select cases at the layer whose behavior changed; this table is not a local sweep.

| Contract | Existing owner |
| --- | --- |
| Manifest inheritance, source identity/path policy, declared module trees and workspace selection | `kagari-package/src/modules/input_tests.rs` and `src/workspace/tests.rs` |
| Shared locks, exact host integrity, cycles/diamonds, disjoint revisions and relocation with a portable lock | `kagari-package/src/graph/tests.rs` |
| Importer aliases, empty roots, visibility, unused bodies, implementation-only dependencies and retained scopes | `kagari-package/src/tests/analysis.rs` and the HIR import/sema signature owners |
| Canonical native contracts and provider/query-setting identity | `kagari-types` native compiler-input unit case and `kagari-sema` environment-identity unit case |
| Public export target/signature validation and malformed source-free artifacts | Compiler/bytecode export cases and runtime/VM `package_exports` unit modules |
| Exact SDK capture, affected roots, frozen dependency constants, current generic bodies and publication through decoded artifacts | `kagari/src/engine/tests/package_inputs.rs` |
| CLI discovery/selection, shared products, locked edits and standalone artifacts | `kagari-cli` project and artifact-pipeline cases |

The [workspace/host example](../examples/package-workspace/README.md) is a runnable
user workflow. It complements boundary assertions rather than duplicating another
integration suite. CI owns the exhaustive feature/backend/platform matrix;
`scripts/check_features.py` also checks source-free production dependencies.

### Incremental build and Host scenarios

Use the affected scenario to check a change across owners. Compare a
successful reused build with independent compilation of the same current
inputs. A cache hit count alone cannot detect stale source locations,
incorrect concrete demands or a lost diagnostic.

| Scenario | Independent observations |
| --- | --- |
| [Skill purchase](../crates/kagari/tests/sdk_values/game.rs) | Compile against an exported contract. Run a stripped package with installed bindings. Distinguish a completed player mutation, business rejection and asynchronous transport failure at the await site. |
| [Configuration replacement](../crates/kagari/tests/sdk_values/shared.rs) | Swap table contents under the same Rust schema. Retained projections keep their owner and new lookups see the replacement. A formula edit independently changes the source fingerprint. |
| [Provider change](../crates/kagari-cli/tests/contracts.rs) | Replace a contract after a verified hit. Compare the affected argument and code with editor analysis. The SDK game scenario changes `Player.add_gold` from `i32` to `i64`. The corrected caller runs under the new installation and rejection leaves the original installation usable. |
| [Workspace](../crates/kagari-cli/tests/toolchain.rs) | Compare serial and parallel reports. Introduce participation in an acquired dependency. Check the blocked root, independent successful sibling, counts and immutable paths. |
| [Source replay](../crates/kagari/src/engine/source/replay.rs) | Publish edits around a failed candidate. Retain its [excerpts through eviction](../crates/kagari/src/engine/source/inputs.rs). Check ordinary calls against the latest implementation while [retained invocations](../crates/kagari/tests/async_facade/typed_calls.rs) keep their selected bodies. |
| [Managed processes](../crates/kagari-cli/tests/managed.rs) | Compare exact and partial hits with forced builds. Check byte ranges after a Unicode edit, lint warnings, traps, both delivery forms, mixed-generation rejection and a new generic instance. |
| [Compiler queries](../crates/kagari/src/engine/source/driver/incremental/tests.rs) | Check actual body and MIR counts, corrupted record fallback, equal-typed parameter positions, instruction limits and complete package bytes. |

For a project replay of the SDK player change, use a single root with
[award.kgr](../crates/kagari/tests/fixtures/sdk/values/award.kgr) as the
entry. Run `kg build --host-contract game=api.contract` twice. Replace the
export with the wide contract and check E0204 over `amount` without a
manifest replacement. Use [award-wide.kgr](../crates/kagari/tests/fixtures/sdk/values/award-wide.kgr)
for the corrected build. The [benchmark](../benchmarks/README.md#incremental-builds-and-source-reload)
separates process startup, checking, delivery and live publication.

## Publication and executable-contract test owners

The [live-installation and call-selection contract](spec/module-activation.md#live-installations-and-call-selection)
distinguishes a shared installation and typed bindings from retained bodies.
Ordinary calls select current bodies; closures, cold futures and admitted work
retain selected bodies, whose ordinary inner calls still select current bodies.
Keep both observations in one lifecycle scenario rather than asserting that every
value created before publication calls old code. Preserve alias-binding identity,
failed-publication atomicity, frozen declarations, static continuity and cleanup.

[SDK reload cases](../crates/kagari/src/engine/tests/generic_reload.rs) cover
checked replacements and stripped artifacts. The [queued resume case](../crates/kagari-runtime/tests/compact_facade/reload.rs)
checks retained work and new calls across publication. [Script history](../crates/kagari-runtime/tests/compact_facade/history.rs)
exercises non-Std buffer storage, access recovery and retained edges across GC
and publication. [Guard tests](../crates/kagari-runtime/src/vm/native/guard/tests.rs)
check nested cleanup without releasing the outer scope.
Use named `rstest` rows for shared orchestration, explicit versioned fixtures for
substantial source changes, and guarded once-only replacements for small edits.
Source-inspection fixtures with exact authored-definition assertions retain their
intentional spelling; they are not ordinary formatting examples.

Public [Host interface](../crates/kagari/tests/artifact_features/host_interfaces.rs)
and [concrete Native result](../crates/kagari/tests/artifact_features/native_results.rs)
contracts use the `artifact_features` target. Keep the producer, decoded
consumer, authorized callback, wrong-carrier rejection and lifecycle assertions
together. An applied Script result does not imply an open Native declaration.
Compiler source/export cases and executable validators keep independent
structured assertions, including source-free rejection. Construct complete
fixture evidence after adding functions or modules rather than reusing an
older product's declaration inventory.

Native-schema DTO/derive/Serde coverage is a separate host-conversion contract.
It does not imply script-state snapshot/restore or migration APIs.

## Host interop contract owners

For host interop changes, select the affected owner: [Compact Host tests](../crates/kagari-runtime/tests/compact_facade/host.rs)
cover declared field access and rejection of unauthorized or mismatched slots.
The [scoped Host example](../crates/kagari/examples/scoped_host.rs) exercises
runtime-owned Native payload loans and shared identity, while [VM reentry](../crates/kagari-runtime/src/vm/tests/native/reentry.rs)
checks nested trap cleanup, rooting and unwind.
Exercise source-free verification and actual adapter calls at their respective
owners. [Scoped Host admission](../crates/kagari-runtime/src/api/tests/host.rs)
checks binding authority and isolation. The [negative lifetime fixture](../crates/kagari-runtime/src/host/tests/scope_compile_fail.rs)
is a separate compile-fail witness: check the intended lifetime error rather
than a setup or visibility failure.

Changes to an unsafe Host or Opaque loan kernel need Miri coverage that exercises
its actual pointer access. Use a supported runner, default Miri target/profile/
parallelism and no flags that disable alias validation. Do not run the VM or
workspace suite under Miri as a substitute. Broader platform and feature/backend
acceptance remains CI-owned.

## Prepare once, execute with fresh state

The [Compact composition tests](../crates/kagari/tests/compact_composition/language.rs)
reuse a `SourceSession` and a separately installed engine across compatible
inputs. Each fixture is checked independently and runs in a fresh actor. Do
not share provider configuration across cases that test authorization, source
capture or mutable callback state.

For a single source case, prepare only the routes the contract requires:

1. Compile the source once in the selected source profile.
2. Prepare each selected product once: direct for the source route; one
   encode/decode and decoded preparation for artifact routes. Artifact-only cases
   do not prepare an unused direct product.
3. Run the chosen source, artifact and artifact/JIT routes in separate runtimes.
4. Assert the result while it remains rooted in that runtime.
5. Release the scalar result and assert that the execution left no active roots.

Native compilation products retain exact executable-version evidence; runtime
installation and entry admission must still match the selected executable. An
obsolete product must not become a back door to an old ordinary call, even when
JIT is disabled. Use an independent installation when testing actual execution
of the original code alongside an updated installation. The general
language-contract runner additionally preserves actual-native requirements,
ordered host effects, mutations, traps, cancellation and reload assertions.
Do not reuse a runtime, heap, host registry, cancellation token or mutable callback
capture between independent cases. Sharing prepared registration does not clone
Rust state captured by a callback.

Not every existing SDK test's first lane is the checked-source route. Arrays,
iteration, numeric operations, operator traits, Result/Option and interpolation
also test **unencoded compiled artifacts** before their decoded artifact lanes.
Keep this distinction when choosing a runner. Some owners require more than the
standard scalar runner: Result/Option observes actual collection on every lane;
String/Try retire materialized constants before checking final heap cleanup; native
enums use a fresh installed source-unaware consumer and repeat on its loaded heap.
These are separate contracts, not setup differences to discard for uniformity.

## Expose cases to the harness

Give independent scenarios descriptive `#[test]` names or named `rstest` cases,
as in [the source and artifact reload cases](../crates/kagari/src/engine/tests/generic_reload.rs).
`rstest` produces qualified names with a group, ordinal and case description or
sanitized file path. Prefer `#[base_dir]` to keep directory prefixes from consuming
the framework's truncated file description. File ordering can change ordinals;
update affected filters rather than retaining forwarding aliases. Preserve semantic descriptions and use selected
`--list` output to confirm exact names when needed. Do not hide a growing
independent case list inside one serial test. Related
sequences such as trap-then-recovery or publish-then-resume-a-retained-body remain
one scenario. Run its routes sequentially; let Rust's test harness schedule
scenarios without a nested pool or a separate executable per scenario.

The language-contract cases are grouped by types/dispatch and evaluation, with
one shared runner. Ordinary scalar SDK routes in `default_methods`,
`standard_traits`, `instantiation`, `associated_types`, `conversion_traits`,
`collection_interfaces` and `collection_access` use this one source-owned helper.
Ordinary `syntax_examples` use two interpreter routes; the grouped-glob case
explicitly selects only the artifact interpreter route. Keep each caller's runtime
configuration, including collection thresholds; the helper does not choose policy
for a semantic owner. Specialized host, mutation, trap and root-lifetime assertions
remain with their existing runner.

## Put invariant preparation outside scenario loops

Reuse at the smallest sufficient lifetime. An artifact rejection test that varies
only an ABI field compiles its input once, then constructs and validates a separate
artifact for each field value. A cancellation-point sweep can reuse its provider
engine and prepared program when the exercised callbacks are stateless; each
attempt still creates a new runtime, observer and cancellation token. Captured
application state needs separate preparation when it is part of the scenario.

The standard documentation owner validates provider declarations once, then forks
that native-only analysis for each extracted example. Each example sees only its
own source snapshot. It retains documentation coverage, deduplication and complete
diagnostic reporting without converting checked facts back to an unused portable
representation. Runtime routes are not needed for this analysis-only contract.

Analysis forks reuse settings, not a shared identity writer or prior query facts.
Keep old snapshots only when the scenario needs to assert their exact source and
facts. Compare declaration names across requests where appropriate, but test local
node/binding ownership against the matching lowering and analysis.

## Measure the actual bottleneck

Build selected tests first:

```text
cargo test -p kagari --lib --no-run
```

Then select the intended cases, rather than running the whole library harness:

```text
cargo test -p kagari --lib -- runtime::tests::language::syntax_examples:: runtime::tests::language::default_methods::
```

These filters are a workload example, not a required local validation set. Report
compilation separately from harness execution and
process peak working set. Preserve the workspace profile, features, default
parallelism and workload; record machine/toolchain and cache state. Compare current
measurements rather than assuming the historical workspace ranking is unchanged.
When another workload competes for CPU, continue focused correctness validation
and batch performance comparisons after the optimization work. Do not repeatedly
rerun successful tests waiting for a cleaner timing sample.

If preparation still dominates, measure native installation, source checking,
artifact preparation, loading and execution separately before adding another
cache. Reuse requires an explicit owner, input identity, invalidation rule and
bounded lifetime. Do not trade validation or state isolation for a timing result.

## Frontend benchmark checks

Use the [frontend benchmark guide](frontend-benchmarks.md) for current AST/HIR
commands, measurement scopes, archived comparisons and interpretation limits.
Full timing/allocation campaigns are manual performance work, not routine local
correctness acceptance or a substitute for owner-level regression tests.

For a small representative HIR check:

```text
uv run python scripts/bench.py check frontend --group hir --workload plain --size 96
```

The runner builds both `kagari-analyzer` release drivers and checks one process per selected mode
without warmup or a performance summary. Select `generic` or `dependency_edit` only
when those mechanisms are affected. For AST correctness:

```text
uv run python scripts/bench.py check frontend --group ast
```

This skips timing batches. All three drivers are explicit `[[bench]]` targets with
`harness = false` and `test = false`; they accept Cargo's injected `--bench` argument.
Keep allocation diagnostics and full paired measurements separate,
and do not interpret correctness-only output as speed evidence. CI checks the three
size-96 HIR families in both modes and runs the AST/HIR Python tooling tests; it
does not collect timing campaigns or enforce performance budgets.

## Source-tool acceptance

Formatter syntax, comment attachment and layout tests live in `kagari-format`;
rule/level/partial-fact cases live in `kagari-lint`. `kagari-sema` owns eligibility and
snapshot isolation, package tests own recovery/completeness, and CLI tests own argument,
reporting and writeback behavior. Select affected filters locally. The
`toolchain` executable includes one representative workspace that proves formatter
idempotence, side-effect/order preservation through SDK execution, CLI/SDK checking
agreement and optional findings alongside required errors.

CI explicitly runs the formatter's ignored `complete_grammar_fixture_inventory`
matrix. Windows CI enables symbolic links and runs formatter replacement, hard-link,
read-only, symlink/junction and toolchain command tests. Production dependency guards
in `scripts/check_features.py` and `scripts/check_aot.py` prohibit source tools from
leaking into source-free deployment; the formatter graph excludes semantic/runtime
crates and the linter graph excludes executable lowering/runtime crates.
