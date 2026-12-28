# Test preparation and execution

[AGENTS.md](../AGENTS.md#verification-and-tooling) owns validation scope. Select
affected contract tests locally; CI owns complete workspace tests and exhaustive
feature/backend validation. Full-workspace Clippy runs locally for implementation
acceptance: `cargo clippy --workspace --all-targets -- -D warnings`.
This page defines source ownership, fixture formats, justified integration targets
and reusable test setup. The repository-wide contract/fixture organization
migration is complete; Git history owns its phase ledger and command logs.
The deferred [directory-readability follow-up](plans/test-preparation.md#directory-readability-follow-up-tp10-tp13)
will consolidate mixed source/test files under subsystem-local test directories
without changing semantic or harness ownership. It is recorded, not implemented.
That follow-up and the independent remaining performance measurement work belong
to the existing [preparation plan](plans/test-preparation.md), not parallel queues.

[Fuzz targets, stable replay commands and Docker soak operations](../fuzz/README.md)
cover deterministic VM/JIT/GC-stress controls, source-free stripped
artifact checks, owner property suites (`kagari-types`, `kagari-source`,
`kagari-format`, `kagari-bytecode`), portable Runtime Miri checks
(`scripts/check_miri.py`), finding reduction/replay and opt-in Gitea reporting.
The [CV01–CV06 plan](plans/continuous-verification.md#6-phase-acceptance)
records outstanding checks. Local checkpoint rules and CI-only workspace
scope remain unchanged.

## Match the test to its semantic owner

Parser tests should not construct an SDK engine. Typing tests should use Sema;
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

### Executable language inventory

The SDK [contract inventory](../crates/kagari/tests/fixtures/language/contracts.txt)
classifies every `.kgr` under `crates/kagari/tests/fixtures/language`
and `examples/syntax`. Each row gives a contract and the path relative to
`tests/fixtures` or `examples`. Run
`uv run python scripts/check_language_coverage.py` to check for
unclassified, removed, duplicate or unknown entries. The SDK build script
watches both directories when present. Standalone builds do not need the
workspace example tree.

[CI configuration](../.github/workflows/ci.yml) selects
`uv run --locked python scripts/check_language_coverage.py --execute`.
The [checker](../scripts/check_language_coverage.py) uses `compact_composition`
and `artifact_features` with `stdlib,jit,cancellation`, plus the formatter
library. It requires successful harnesses and exactly one matching
`KAGARI-COVERED` marker per path. Only `ROUTED` contracts also owe one
`KAGARI-ROUTE` each for `vm` and `native` after stripped loading. `lines`
reports `#lf` and `#crlf` from the actual inputs; paired modules can share
one execution. Reject missing, duplicate and unexpected markers. Static
classification is not evidence that CI ran or that every input ran natively.

At `5404d15d1` the inventory contains 51 `syntax/` paths: 47 scalar inputs,
three specialized entries (async, bytes and chars) and one grammar witness.
The `syntax` scalar family is row 24 of 27, not a count of syntax files.
Recount after changes; neither count is a coverage target.

| Contract | Current owner and evidence |
| --- | --- |
| Scalar values and methods | [Language families](../crates/kagari/tests/compact_composition/language.rs) compile once per input. The original exported product runs in VM; independently decoded stripped bytes run in VM and, with `jit` off Wasm, JIT. Check 42 at the declared width or `true`, actual compiled entry and no mixed scalar execution. `calls` also checks individual targets. |
| Ordered effects and faults | [Evaluation](../crates/kagari/tests/compact_composition/evaluation.rs) runs decoded products. Check provider ABI, exact messages and selected committed writes. Without execution cancellation the cancellation rows link but skip execution and do not report coverage. A passing harness without `cancellation` cannot establish those rows. |
| Other results | [Entry values](../crates/kagari/tests/compact_composition/entry_values.rs) distinguish bytes, Unit and cold tasks; separate cases check callbacks, pressure and recovery. [Packages](../crates/kagari/tests/compact_composition/packages.rs) checks dependency selection and primitive override rejection. The [formatter](../crates/kagari-format/src/tests.rs) owns `grammar-witnesses.kgr`, not a VM. |
| Source modules and revisions | The SDK `source_modules` example is not a library test filter. Select [source snapshots](../crates/kagari/src/engine/tests/source_snapshots.rs) for module rebinding, edited versus fresh bytes, overlays and diagnostic revisions; [SDK](../crates/kagari/tests/sdk.rs) for package edits and dependency loading; [package analysis](../crates/kagari-package/src/tests/analysis.rs) for importer visibility. |
| Independent consumption | [Reverse conversions](../crates/kagari/tests/artifact_features/reverse_conversions.rs) checks decoded payloads. Use `scripts/check_features.py --conversions-only` for the separate frontend-free consumer. [Standalone JIT](../crates/kagari/tests/artifact_features/jit.rs) uses `--jit-only` with cancellation off and on, required and tiered entry checks. The feature switch is not itself a cancellation observation. |

See [language conformance](spec/language-conformance.md) for semantics and
[unmatched lifecycles](plans/test-preparation.md#unmatched-lifecycle-checks)
for the limits of this mapping. A final value cannot prove exact mutation
history, cleanup or a four-way source/artifact × VM/JIT matrix.

[Proof properties](../crates/kagari-sema/src/typeck/trait_solver/tests/properties.rs)
exercise small acyclic graphs of associated types. The oracle uses concrete
types computed from the graph. The test exchanges outputs between two
binders and checks repeated normalization, proofs and budget exhaustion.
Replay a failure with `KAGARI_PROOF_SEED=<decimal> cargo test -p kagari-sema --lib -- dependent_equations_preserve_binders_order_and_cost`.
The failure includes a smaller graph obtained by dropping or simplifying
steps. The fixed seed keeps the default CI sample reproducible.

For a new type relation, exercise one valid derivation and one unsatisfied
obligation whose outer result would otherwise look valid. Include the
written application before normalization. If portable evidence changes,
mutate the corresponding decoded contract at its admission owner. A
source rejection alone cannot exercise that boundary. For a new call
route, assert target selection separately from a successful result.

Use [`kg test`](spec/toolchain-tools.md#script-testing) for script-owned
package tests. Rust tests still own compiler facts and host lifecycle checks.

### Generated Compact checks

Run the [driver](../scripts/check_compact.py) from the repository root with
Git, Cargo and uv installed. The existing
[producer test](../crates/kagari/tests/compact_composition/generated.rs)
owns both workloads. CI also runs the fixed sample under the producer filter.

```sh
uv run python scripts/check_compact.py quick
uv run python scripts/check_compact.py soak --name v6
uv run python scripts/check_compact.py soak --name v6 --batches 2
uv run python scripts/check_compact.py quick --seed 42 --count 1
```

Quick runs seeds 0 through 7. Each group of four consecutive seeds covers
three scalar programs and one reload history. Each has at most 16 generated
steps. The runner uses the test profile with default features off and
`source,stdlib,jit-entry-counts`. It copies the executable once per launch
and starts a fresh process for each batch. Successful batches require both
a successful process exit and one matching completion record.

On the second machine, use a stable checkout of the same revision. For
uncommitted work, include the changed and new files. Soak starts at 8 and
runs 64 seeds per batch until interrupted or a batch fails. Use `--seed`
to choose a different initial seed, `--count` for 1 to 256 seeds per batch
and `--batches` for a finite number of additional batches. Stop with Ctrl-C
and repeat the command to resume. Only one writer can use a name. The
atomic checkpoint `target/compact-checks/<name>/state.json` covers
`[start, next)`. An unfinished batch repeats. Use a new name if the Git
revision, working changes, toolchain, platform or executable changes.

- The [word tests](../crates/kagari-bytecode/src/word/tests.rs) independently
  compare every possible tag with the [ISA](spec/bytecode/instructions.md)
  for assignment, name and extension width. Existing golden vectors and
  malformed cases exercise operand encodings and rejection separately.
- The [scalar model](../crates/kagari/tests/compact_composition/generated/scalar.rs)
  writes branch and arithmetic words directly. It computes results in i64
  and checks signed i32 wrapping or the first checked overflow and its
  word PC. The VM and JIT execute both a package and a relocated application.
  Inserting a copy in the true arm changes the false branch displacement
  and moves subsequent fault locations.
- The [reload model](../crates/kagari/tests/compact_composition/generated/history.rs)
  varies captures, cold Futures, mutations, rejected updates without a reload
  contract and publication across three versions. Each retained body keeps
  its marker and calls the current helper. The native entry witness covers
  each scalar entry and the synchronous version probe. Individual async
  operations can still run in the interpreter.

On failure, inspect `target/compact-checks/failure-*/`. The driver saves the
original recipe, available images, run log, executable and build identity
before attempting reduction. Keep this directory private. Its `changes.zip`
contains the tracked Git patch and untracked project inputs under crates,
scripts, docs and examples. For a reproducible assertion, the driver tries
one deletion pass with the same executable, assertion location and route.
A smaller candidate goes to `reduced.json`. Confirm the same cause and
promote distinct failures to focused owner regressions.

Run the replay command recorded in `build.json` on the current checkout.
For example, set `failure` to the directory printed by the runner, then use
`uv run python scripts/check_compact.py replay "$failure/input.json"`.
The recipe supplies the actual steps, even if seed generation changes.
A passing sample gives no exhaustive guarantee. Continue independent work
during long runs and keep all required acceptance checks.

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

Select the actual Cargo target, not the filename of a helper. These
workspace integration targets exercise distinct boundaries:

| Package / target | Reason |
| --- | --- |
| `kagari-syntax` / `typed_fields` | Public recovered grammar roles and retained source ownership. |
| `kagari` / `sdk` and `sdk_values` | Public package, cache, publication and Host-value consumers. Select `source` and the required provider or derive features. |
| `kagari` / `compact_composition` | Product assembly, independent generation, stripped execution and language contracts. `language` requires `source,stdlib`. |
| `kagari` / `compact_jit` | Actual machine entry, fallback, guards and reload on non-Wasm targets with `source,jit`; some modules also require `stdlib`. |
| `kagari-cli` / `toolchain` | Executes the actual `kg` binary to verify stdout/stderr, JSON, exit status, project side effects and direct SDK agreement. |
| `kagari` / `artifact_features` | Standalone consumer checks ordinary public visibility and source-free feature/dependency isolation. |
| `kagari` / `async_execution` | Standalone native-wait/owned-execution consumer, including builds without source/native features. Use `--async-only` for the isolated consumer, not an ordinary source build. |
| `kagari` / `async_facade` | External consumer of public typed async calls, direct await and externally driven execution; keeps public API visibility and lifecycle checks outside the library harness. |
| `kagari-analyzer` / `stdio` | Launches the actual analyzer process to verify framed stdio messages, synchronization, bounded transport and shutdown. |
| `kagari-stdlib` / `native_schema` | External derive, `native_data!` and Serde expansion against ordinary runtime visibility. Manual rollback cases live beside schema registration. |
| `kagari-stdlib` / `allocation_contracts` | A single custom global allocator with thread-local measurement windows for the existing native/interface allocation assertions. |
| `kagari-runtime` / `core_calls` | Provider-independent calls and allocator measurement; also registers `compact_facade`, `internal_calls`, `core_foundation` and `native_scope` as modules. |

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
does not run the full feature matrix. Focused `--async-only`, `--core-only`, `--standard-only`, `--native-enums-only`,
`--mixed-only`, `--conversions-only` and `--jit-only` modes are mutually
exclusive. Use the [feature driver](../scripts/check_features.py) for fixture
production, environment and graph checks. A normal `--test artifact_features`
run does not select all standalone consumers.

To exercise [watch delivery](spec/toolchain-tools.md#watching-a-package)
across the same feature boundary, copy the
[SDK graph](../crates/kagari/tests/fixtures/sdk/graph/Kagari.toml) and
its sibling sources to a scratch directory. Run `kg build --watch -o live`
there. In a separate Cargo workspace with Kagari default features off,
inspect `cargo tree -e normal,build` for compiler dependencies. Use the
[binary update API](spec/embedding-api.md#incremental-update-target)
to load `root.kbc` and the three numbered dependencies. Bind `score`
and check 42. Change `21 +` to `22 +` in `loot/src/lib.kgr`. Reject
`1.kpat` with an empty writable set, then authorize the fixture script
modules and publish it. The same actor and binding must return 43.
Reject replay of the patch and check 43 again. The CLI Host contract
test covers a failed intermediate edit and a second patch in one process
but links the compiler, so it cannot establish consumer isolation.

[Std execution](../crates/kagari-stdlib/src/tests/execution.rs) owns library
composition through public Runtime APIs. Keep standard providers outside
Runtime's unit graph. The two external Std targets require `full`.

Shared fixtures serving actual external targets may use a narrow `#[path]`.
Declare them once per harness and import that owner. Preserve feature/platform
gates, ignored status, malformed-input checks, cleanup assertions and fixture
paths when relocating cases. Review global state and temporary paths for newly
concurrent execution. SDK standard preparation is shared, while runtimes, source
sessions and captured mutable host state remain case-local.

Select by package, library and qualified test filter, for example:

```text
cargo test -p kagari --features stdlib --test compact_composition -- language::scalar_contracts::case_01_array_operations
cargo test -p kagari-stdlib --features full --test allocation_contracts -- native_allocations::warmed_scalar_and_array_read_boundaries_add_no_allocations
```

Before recording a result, append `--list` after the harness separator
with the same package, target and features, then run the selection without
`--list`. Check every expected name and a positive executed count **per
filter**; multiple filters are alternatives, so one can silently match
nothing. Require the intended assertions and route. An ignored row,
zero tests, `--no-run` or a successful build is not a pass. Do not combine
these examples into a routine workspace sweep.

## Package contract owners

Select cases at the layer whose behavior changed; this table is not a local sweep.

| Contract | Existing owner |
| --- | --- |
| Manifest inheritance, source identity/path policy, declared module trees and workspace selection | `kagari-package/src/modules/input_tests.rs` and `src/workspace/tests.rs` |
| Shared locks, exact host integrity, cycles/diamonds, disjoint revisions and relocation with a portable lock | `kagari-package/src/graph/tests.rs` |
| Importer aliases, empty roots, visibility, unused bodies, implementation-only dependencies and retained scopes | `kagari-package/src/tests/analysis.rs` and the HIR import/sema signature owners |
| Canonical native contracts and provider/query-setting identity | `kagari-types` native compiler-input unit case and `kagari-sema` environment-identity unit case |
| Public export target/signature validation and malformed source-free artifacts | Compiler/bytecode export cases and runtime/VM `package_exports` unit modules |
| SDK package edits, persistent replay, dependency loading and updates | `kagari/tests/sdk.rs` and `kagari/src/engine/tests/generic_reload.rs` |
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

The [scalar families](../crates/kagari/tests/compact_composition/language.rs)
reuse one `SourceSession` and a set of installed engines per family. Each
input is checked independently and each execution uses a fresh actor. Do
not share provider configuration across cases that test authorization, source
capture or mutable callback state.

For a single source case, prepare only the routes the contract requires:

1. Compile the source once in the selected source profile.
2. Export and encode once when required. Decode independently per route
   when load isolation is part of the contract. Do not prepare an unused
   direct product for artifact-only execution.
3. Run the selected products in separate runtimes. Check actual entries
   when the contract requires a particular execution mode.
4. Assert the result while it remains rooted in that runtime.
5. For lifecycle checks, release results and verify cleanup or actor reuse.

Native compilation products retain exact executable-version evidence; runtime
installation and entry admission must still match the selected executable. An
obsolete product must not become a back door to an old ordinary call, even when
JIT is disabled. Use an independent installation when testing actual execution
of the original code alongside an updated installation.
Heap pressure, cleanup after traps, cancellation, retained calls and host
effects have separate assertions at their respective owners. A scalar
result alone cannot establish that a collection occurred or roots were
retired. Keep mutable callback captures local to each independent case.

## Expose cases to the harness

Give independent scenarios descriptive `#[test]` names or named `rstest` cases,
as in [the source and artifact reload cases](../crates/kagari/src/engine/tests/generic_reload.rs).
`rstest` produces qualified names with a group, ordinal and case description or
sanitized file path. Prefer `#[base_dir]` to keep directory prefixes from consuming
the framework's truncated file description. File ordering can change ordinals;
update affected filters rather than retaining forwarding aliases. Preserve
semantic descriptions and use selected `--list` output to confirm exact names.
Do not hide a growing independent case list inside one serial test. Related
sequences such as trap-then-recovery or publish-then-resume-a-retained-body remain
one scenario. Run its routes sequentially; let Rust's test harness schedule
scenarios without a nested pool or a separate executable per scenario.

The [language inventory](#executable-language-inventory) groups scalar cases
by family. Keep host, mutation, trap and root-lifetime assertions with their
own configuration, including heap limits.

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
cargo test -p kagari --features stdlib,jit --test compact_composition --no-run
```

Then select the intended cases, using the same harness and features:

```text
cargo test -p kagari --features stdlib,jit --test compact_composition -- language::scalar_contracts::case_24_syntax language::scalar_contracts::case_08_default_methods
```

These filters form one sample workload, not a required local validation set.
Confirm both named cases ran. Report compilation separately from harness
execution and process peak working set. Preserve the workspace profile, features, default
parallelism and workload; record machine/toolchain and cache state. Compare current
measurements rather than assuming the historical workspace ranking is unchanged.
When another workload competes for CPU, continue focused correctness validation
and batch performance comparisons after the optimization work. Do not repeatedly
rerun successful tests waiting for a cleaner timing sample.

If preparation still dominates, measure native installation, source checking,
artifact preparation, loading and execution separately before adding another
cache. Reuse requires an explicit owner, input identity, invalidation rule and
bounded lifetime. Do not trade validation or state isolation for a timing result.

## Focused conformance and stress checks

Select one relevant example at a time. These are current owner filters,
not a record of executed checks.

```text
cargo test --locked -p kagari --lib -- module_rebinding_changes_analysis_and_artifacts_without_changing_text
cargo test --locked -p kagari --lib -- named_and_encoded_signature_limits_report_their_own_boundaries
cargo test --locked -p kagari --features stdlib,jit,cancellation --test compact_composition -- language::evaluation::evaluation_order
cargo test --locked -p kagari --features stdlib,jit,cancellation --test compact_jit -- jit_host_reentry_cannot_publish_after_cancellation_and_unwinds_to_rust
cargo test --locked -p kagari-runtime --test core_calls -- compact_facade::reload::queued_resume_keeps_its_body_but_calls_and_submissions_see_publication
```

Use [CV02 controls](plans/continuous-verification.md#reproductions-and-acceptance-criteria)
for realized GC stress and injected failures. For [Miri](../scripts/check_miri.py),
require native fixture staging and nonzero passing matches per portable
filter. Neither proves execution of emitted machine code.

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
