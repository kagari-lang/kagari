# Compiler diagnostics, error codes and build progress

> **Status** — DX01 through DX03 passed focused local acceptance. DX04 is active.
> The [roadmap](implementation-roadmap.md#interop-diagnostics-and-incremental-builds)
> coordinates the interop and incremental build phases.
> Examples show the target behavior. The current contracts live in
> [error reporting](spec/error-reporting.md#source-tool-diagnostics),
> [toolchain output](spec/toolchain-tools.md#output-contracts) and
> [compiler UI testing](testing.md#compiler-ui-diagnostic-tests).

## 1. What a diagnostic must explain

A player damage call passes a string where the selected function expects an
integer. A developer should be able to locate the argument, see which declaration
imposed the constraint and decide whether a suggested replacement is appropriate.
An editor and an embedded game console need the same evidence as the terminal.

The [argument checker](../crates/kagari-sema/src/typeck/body/calls.rs)
retains the selected parameter identity. The [projection](../crates/kagari-sema/src/db/diagnostics.rs)
binds its declaration in the current snapshot. The [CLI renderer](../crates/kagari-cli/src/report.rs)
uses detached records and retained text for both the caller and callee.

### Target output

```text
error[E0204]: argument `amount` has the wrong type
  --> src/battle.kgr:18:21
   |
18 |     apply_damage(p, "100");
   |                     ^^^^^ expected `i32`, found `String`
   |
note: parameter declared here
  --> src/combat.kgr:4:37
   |
 4 | pub fn apply_damage(target: Player, amount: i32) {
   |                                     -----------
   |
help: if you meant the integer 100, remove the quotes
   |
18 |     apply_damage(p, 100);
   |                     ~~~

check: 0 succeeded, 1 failed, 0 incomplete
For more information, try `kg explain E0204`.
```

The example assumes both files are available and the literal fits the expected
type. The replacement is `MaybeIncorrect`. For `"hello"`, omit the replacement.
For a registered Native function without source, show the checked module and
signature as a note. Never invent a file location.

### Writing rules

- Name the failed operation in a short title. Put expected and actual values
  at the offending range. Use secondary labels to show where a requirement
  arose. Avoid repeating the title in the label or the final summary.
- Use source spellings when unambiguous. Show substituted generic arguments,
  alias expansion or the relevant trait bound when that explains a conflict.
  Keep debug dumps, arena IDs and internal recovery markers out of advice.
- A note explains a constraint. Help describes a next action. A suggestion
  specifies concrete edits supported by the available evidence. Omit speculative
  fixes. An explanation teaches the general rule independently of this occurrence.
- Report a Host lifetime violation at compile time only when checked facts
  establish it. Dynamic loan conflicts and execution failures retain the
  [Runtime error contract](spec/error-reporting.md).

## 2. Diagnostic ownership

```text
Parser / HIR / Sema / lowering
    typed cause + local ranges + resolved declaration origins
                         |
             bind to captured sources
                         |
        DiagnosticRecord + retained source snapshot
            /             |             \
     CLI reports      LSP adapters     Rust SDK
```

Follow the existing [source-tool boundaries](architecture.md#source-tools).

| Owner | Responsibility |
| --- | --- |
| Compiler producer | Select the typed cause and capture the precise supporting evidence while semantic facts are available. |
| Analysis and SDK conversion | Project local ranges through source maps, resolve related origins and detach records before releasing the analysis. |
| `kagari-source` | Define codes, presentation data, retained text, revision-qualified locations and position conversions. |
| `kagari-lint` | Own rule identity, levels, suppression and final lint severity. |
| CLI, analyzer and embedding host | Render, publish or inspect detached data. The analyzer may separately query live project facts for IDE actions. |

The diagnosis belongs to the producer. A consumer never re-resolves a name or
parses the message to recover a type, declaration or edit. Compiler control
flow continues to use typed errors.

### Design references

- [rustc 1.89.0 diagnostics](https://raw.githubusercontent.com/rust-lang/rust/1.89.0/compiler/rustc_errors/src/diagnostic.rs)
  associate multipart edits with applicability and check for overlap.
  [rustc JSON](https://doc.rust-lang.org/rustc/json.html) exposes suggestion
  confidence to tools. Kagari binds every edit to the retained authored revision
  and keeps project-index actions in the analyzer.
- [Cargo 0.90.0 progress](https://raw.githubusercontent.com/rust-lang/cargo/0.90.0/src/cargo/util/progress.rs)
  throttles terminal updates. Kagari separates workspace events from compiler
  events so embedded compilation needs no terminal. The [Cargo output protocol](https://doc.rust-lang.org/cargo/reference/external-tools.html)
  also illustrates why a launched program's output needs a separate policy.
  Kagari reserves strict NDJSON for commands that own the entire stream.

## 3. Contracts

### 3.1 Diagnostic identity and explanations

The [compiler registry](../crates/kagari-source/src/error_codes.rs)
owns the language mappings. The typed cause selects its entry before message
formatting. There are no lookup aliases or parallel language registries.

| Finding | Identity | Policy owner |
| --- | --- | --- |
| Required compiler error | `E0204`, slug `argument-type-mismatch` | Language compiler |
| Intrinsic compiler warning | `Wxxxx` reserved for future compiler-defined warnings | Language compiler |
| Optional lint | `unused_binding`, `unused_parameter`, etc. | [Lint registry](../crates/kagari-lint/src/registry.rs) |
| Operational, package or configuration failure | Existing owner code such as `KG_INPUT` or `KG_LINT_POLICY` | Reporting tool or package layer |
| Execution failure | Existing `RuntimeErrorKind` and trace | Runtime |

A denied lint retains its rule name and becomes an error. An allowed finding
is suppressed. Required language and input diagnostics never pass through
lint policy. Do not create a second warning for an existing lint.

#### Failure classification

Keep the [SDK error variants](../crates/kagari/src/failure.rs) and the
[interop error boundary](spec/embedding-api.md#error-boundaries)
intact. Classify failures where they arise. Only static language checks of
Host and Native contracts use the E04xx allocation.

| Situation | Owner and reporting path |
| --- | --- |
| Duplicate Rust registration, wrong declared target or missing required spawner | SDK configuration or installation error |
| Unknown method, argument mismatch or forbidden script write | Compiler diagnostic for the specific lookup, type or access rule |
| Missing explicit Host contract, malformed unit or incompatible build settings | Input, build or link error naming the affected input and expected contract |
| Installed provider fails to satisfy verified imports | Link or installation error identifying the missing binding |
| Revoked handle, dynamic loan conflict or failed conversion | Execution error with the operation and stage |
| Transport failure or contained worker panic | `HostCallFailure` at the await site |
| Business rejection such as insufficient funds | Ordinary script `Result::Err` |
| Invalid source in a reload candidate | Source report leased to that candidate |
| Incompatible update or stale publication base | Typed update failure, with the running installation unchanged |
| Cancellation | Preserve cancellation through the initiating API and reporting path |

#### Code allocation

Allocate short codes once and never reuse them. Initial ranges guide allocation
only. Consumers use the explicit category, never a numeric range test.

| Initial allocation | Category | Illustrative code |
| --- | --- | --- |
| E0001–E0099 | Lexing and syntax | E0012 expected expression |
| E0100–E0199 | Names, modules, imports and visibility | E0101 unknown name |
| E0200–E0299 | Types, generics, traits and interfaces | E0204 argument type mismatch |
| E0300–E0399 | Control flow, patterns and async | E0301 non-exhaustive match |
| E0400–E0499 | Statically checked Host and Native contracts | E0405 compound assignment to Host field |
| E0500–E0599 | Lowering and compiler limits | E0503 compile limit exceeded |

The registry in `kagari-source/src/error_codes.rs` owns `ErrorCode`, `ErrorCategory`
and `ErrorSpec`. An exhaustive `DiagnosticKind::spec()` with no fallback
returns the registered code, stable slug, category, title and explanation key.
Generate lookup and enumeration from the same entries. Validate uniqueness,
the anchored format `^[EW][0-9]{4}$`, lowercase hyphenated slugs and absence
of collisions with rule names. Keep category tables in child modules as needed.

Put long explanations in `error_codes/explanations/E0204.md` and equivalent
files. Include the rule, a failing example and its correction. For a limit or
a multi-file error, document the required setup. The CLI and optional SDK help
feature embed these files with `include_str!`. A compiler-free host need not
link the handbook. The website can enumerate the same registered entries.

The [explanation command](../crates/kagari-cli/src/explain.rs) serves both
registries. `kg lint --list-rules` lists lint names.

```text
kg explain E0204
kg explain argument-type-mismatch
kg explain unused_binding
```

Accept lowercase code prefixes. Use exact slugs and lint names. Unknown
queries return a usage error with a bounded nearest-match hint when useful.
Help requires no project, Engine or compilation. The CLI prints a final
explain hint only for a reported code with an available explanation.

### 3.2 Producing and retaining evidence

#### Source locations

For E0204, pass the selected parameter origin from the checked call signature
into the mismatch producer alongside the argument expression. For duplicate
declarations use both definition sites. For branch mismatches use the branch
that established the expected type. Preserve the exact declaration, impl or
generic application chosen during checking. Names alone cannot distinguish
two imported methods with the same spelling.

Keep local syntax errors cheap. Only producers with related evidence need
additional locations. At the [analysis handoff](../crates/kagari/src/engine/source/analysis.rs),
bind each location through its own captured file using the
[source projection rules](../crates/kagari-source/src/source.rs#L226).
Inline modules, copied provider text and authored files may have different
origins. Never interpret a callee offset in the caller's file.

An [external unit or Host contract](incremental-build-and-target-layout-design.md#host-inputs)
may supply a validated signature without source. For `player.add_gold("100")`,
mark the caller's argument and name the resolved `game::Player::add_gold`,
its parameter when known and its expected type. Use a note if no declaration
location can be validated. Never invent a file or offer edits to a generated
or readonly dependency. Keep valid caller edits available. Refresh display
evidence if an imported signature's presentation changes independently of
its semantic fingerprint.

Preserve the current detached record and extend it as follows.

| Field | Meaning |
| --- | --- |
| `severity`, `code`, `slug`, `message` | Final severity, owner code, optional compiler slug and concise title. |
| `span` | Optional canonical primary `FileSpan` used for sorting, navigation and the diagnostic location. |
| `labels` | Ordered `DiagnosticLabel { span, style, message }` with `LabelStyle::Primary` or `LabelStyle::Secondary`. Allow an empty message for an underline. |
| `notes`, `helps` | Ordered explanations and actions. |
| `suggestions` | Alternative `Suggestion { message, edits, applicability }` groups. Each group contains at least one `TextEdit { span: FileSpan, replacement: String }`. |

When present, the primary label must agree with `span`. Render that location
once. If a valid primary span has no label, draw an unlabeled primary marker.
Never use the string `"primary"` as a style discriminator. Spanless operational
diagnostics remain valid. Validate file identity, revision, ordered byte bounds
and UTF-8 boundaries before excerpting. An unavailable location becomes null
with an explanatory note. Preserve other valid locations.

#### SDK snapshots and failed reloads

Expose a read-only diagnostic report on source compilation, checking and
reload failures, accessible through the [SDK error surface](../crates/kagari/src/failure.rs).
`error.diagnostics()` returns `Option<&DiagnosticReport>`.
`report.records()` exposes an ordered slice of `DiagnosticRecord` values.
`report.excerpt(span)` checks the revision and range before returning text
borrowed from the report. Use it for primary spans, labels and edits. The
optional explanation catalog accepts the same codes as `kg explain`.
Preserve typed stage and cancellation errors even when no report is available.

The report leases the immutable candidate sources needed by its records,
including cross-file origins. It owns no HIR, Sema database, VM or live
session. Share retained text across records and release it with the last report
owner. If candidate v2 fails while v1 is running, a console can still render
v2 after the session is dropped and v3 is published. Never reopen a path or
substitute v1 or v3 text. Missing text degrades to an unavailable location.

#### Suggestions and editor actions

| Applicability | Consumer behavior |
| --- | --- |
| `MachineApplicable` | Eligible for automated application only after validation. |
| `MaybeIncorrect` | Show a candidate and require user choice. |
| `HasPlaceholders` | Present a template requiring completion. Exclude it from unattended fixes. |
| `Unspecified` | Offer advice without assuming a safe edit. |

Each suggestion is one alternative. Apply all its edits together or none.
Validate every target against the current editable authored document,
revision, source range and UTF-8 boundaries. Reject overlapping replacements
and ambiguous same-position insertions. Revalidate at resolution or application.
If the client cannot protect every affected version, withhold the executable
edit and retain the help text. Never apply edits to stale or generated text.

First-wave producers cover argument, assignment, return and branch mismatches,
duplicate declarations, misspelled names, types and fields, and missing match
arms. Bound typo search to visible candidates and cap work. Poll cancellation
during expensive searches. Use `MaybeIncorrect` for spelling alternatives and
`HasPlaceholders` for incomplete match arms. Omit unreliable candidates.

The [analyzer projection](../crates/kagari-analyzer/src/language/diagnostics.rs)
uses the same detached record for typed diagnostics and lints. It publishes
secondary locations as related information and combines compiler suggestions
with existing
[IDE plans](../crates/kagari-analyzer/src/ide/code_actions.rs) for imports,
trait members, lint suppression and import organization. Keep live index
queries local to the IDE. Preserve [request admission and stale action checks](../crates/kagari-analyzer/src/handlers/code_actions.rs),
including agreement across project contexts. Deduplicate identical edits and
use each target document's position encoding for multi-file plans.

### 3.3 CLI rendering and output

#### Positions and excerpts

| Boundary | Coordinates |
| --- | --- |
| Compiler and retained edits | End-exclusive UTF-8 byte ranges in a specific file revision |
| JSON | Zero-based lines and UTF-8 byte columns, plus byte offsets |
| Human and short location headers | One-based lines and UTF-8 byte columns, preserving current header behavior |
| Human underlines and gutters | Terminal display cells computed from the displayed source |
| LSP | Convert through the document's negotiated position encoding, including UTF-16 |

Use the retained [line index](../crates/kagari-source/src/line_index.rs) to
obtain line boundaries. Add a checked range accessor there if needed. Avoid
repeated `lines().nth(...)` scans. Compute marker columns from the same escaped
and expanded line used for rendering. Expand tabs at four-cell stops. Handle
wide text, combining marks and emoji without splitting display clusters.
Escape terminal controls in excerpts, labels, messages and paths. Keep original
byte coordinates even when a control character expands to several cells.

- Use `^` for a primary underline and `-` for secondary ranges. Draw at least
  one cell for insertions, empty lines and EOF. Treat CRLF as one line break.
  An exclusive end at the next line's start does not underline that line.
- Group labels by authored file and revision. Merge windows separated by at
  most three lines. Give overlapping labels separate marker rows in stable
  order. Start another file with its own location and gutter.
- Connect multiline spans with a vertical gutter. Above six lines show the
  first two and last two with an elision. Preserve labeled interior lines.
  Crop long lines around relevant ranges, with ellipses and adjusted markers.
  Use separate windows for distant labels. Fall back to locations and messages
  when a narrow terminal cannot fit a readable excerpt.
- Show a replacement preview under `help` with changed cells marked. Describe
  multipart edits as one group. Keep the same information without color.
  Human output may use red errors, yellow warnings, blue secondary marks,
  cyan help and green insertions.

#### Streams and ordering

The [report](../crates/kagari-cli/src/report.rs) sorts at finish and returns
a status-only error after writing a failed check or lint report. The
[command entrypoint](../crates/kagari-cli/src/lib.rs) presents compilation
failures through the same renderer. Usage, configuration and write failures
remain visible. [Build output](../crates/kagari-cli/src/report/product.rs)
uses published products for both text and machine reports.

| Mode | Contract |
| --- | --- |
| Interactive human | Live progress on stderr. Flush diagnostics in stable selected-root order, sorting within a completed root. Buffer later roots until preceding roots finish. |
| Redirected or CI human | Static, globally sorted diagnostics and summary on stderr. Omit volatile timings, live counters and terminal controls by default. |
| `--message-format short` | Globally sorted single lines on stderr, e.g. `src/battle.kgr:18:21: error[E0204]: argument ...`. Escape line breaks in text and include root context where needed. |
| `--message-format json` | Strict NDJSON on stdout for check, lint and build. No ANSI, dynamic progress or timings. End with exactly one summary on a writable stream. |

Keep the [existing global sort key](spec/toolchain-tools.md#output-contracts)
of normalized display path, byte offset, final severity, code, root context
and message. Resolve ties by stable producer order within the root. Parallel
completion and cache arrival order must never choose the first displayed
errors. Keep distinct diagnostics for distinct root contexts. A request-wide
failure has its own context.

Preserve the JSON diagnostic envelope, nullable locations, ordered labels and
notes. Add nullable `slug`, label `style`, `helps` and `suggestions`. Encode
each edit with a validated location and replacement. Omit a whole invalid
suggestion with a note. Never serialize process-local IDs. Emit empty lists
consistently. Keep `succeeded`, `failed` and `incomplete` as root counts for
check, lint and project build. A standalone source is one root. Add separate
diagnostic counts by final severity and code, plus an explicit truncation flag.
The terminal summary's `exit_code` matches the process result.

In JSON builds, follow the sorted diagnostics with one `artifact` record per
available verified product in stable root and path order. Include root
context, kind, path and ordered dependency paths. For managed builds, use
the immutable paths from one [committed generation](incremental-build-and-target-layout-design.md#one-commit-per-selected-root),
including on a validated cache hit. Suppress prose product lines.
Reject JSON on `kg run` in this proposal. Clear the build display before handing
control to the program and preserve its stdout, stderr and exit behavior.
Keep argument errors before report creation on the existing usage path.
Formatting and disassembly retain their separate command contracts.

#### Build outcomes

Track compilation, publication and requested file writes separately. A
`UnitOutcome` describes work done by the build unit. The root summary covers
the entire request for that root. Installation is a later decision by the host.

| Result for a selected root | Artifact and summary |
| --- | --- |
| Built or fresh, required products and outputs available | Report the verified set and count one success |
| Compilation or publication failed before commit | Count a failure and omit the old generation |
| Committed or reused generation, requested export failed | Report the available immutable set and a separate output error naming the failed destination. Count one failed root and return a nonzero status |
| A required unit failed before the root could run | Count the root as incomplete and identify the blocking failure |

Never advertise a failed destination. An explicit single-file write without a
managed generation has no product to report if that write fails. Retrying a
failed export may reuse a still-valid generation. Do not emit a second unit
outcome or count the root twice.

#### Terminal policy

Color and cursor motion have separate switches. The CLI owns all terminal
operations. Default to `--color auto` and `--progress auto`.

| Conditions | Color | Live progress |
| --- | --- | --- |
| Capable interactive stderr | Auto enabled | Auto enabled for human output at width ≥ 40 |
| Nonempty `NO_COLOR` or `--color never` | Off | May use uncolored redraws |
| `--progress never` or `--quiet` / `-q` | Unchanged | Off |
| Redirected stderr | Off by default | Off |
| CI | Off by default | Off by default |
| Short | Follows color setting | Off |
| JSON | Always off | Always off |

Explicit color settings override environment defaults. `--color always` may
style redirected human or short diagnostics. In auto mode a nonempty
`NO_COLOR` takes priority over `CLICOLOR_FORCE`. A force setting can request
color on a pipe. `--progress always` can override CI suppression on a capable
human TTY. It cannot override quiet mode, a pipe, unsuitable width or missing
cursor support. Detect terminal capabilities on Windows and Unix. Fall back
to static output when uncertain. Quiet suppresses routine status, never errors
or required machine records.

Use one locked `TerminalShell` for build-related stderr. Truncate status text
to fit one line without wrapping. Throttle ordinary redraws to at most once
per 50 ms. When a diagnostic batch is ready, erase the visible line
(`\r\x1b[2K` on a capable terminal), write the complete newline-terminated
batch, redraw if work remains and flush before releasing the lock. Clear
the line before a final summary, cancellation, handled interrupt or return
on error. Propagate output failures. Test color escapes independently of
cursor controls.

### 3.4 Progress ownership and incremental reuse

Coordinate with the [incremental build proposal](incremental-build-and-target-layout-design.md).
The existing CLI can observe selected roots before an independent unit driver
exists. DX does not require a new scheduler or cache.

| Observer | Producer and scope | Events |
| --- | --- | --- |
| `BuildObserver` | `kg` workspace orchestration | Request start, selection and resolution, unit start, cache decision, unit outcome, request finish |
| `CompileObserver` | Single-unit driver and SDK source entrypoints | Parsing, HIR lowering, type checking, MIR optimization, bytecode emission and linking, with optional completed and total work |

Keep workspace selection, dependency skips and cache policy out of individual
compiler queries. Use a request-local unit key tied to the exact selected
root or planned unit. Package names alone are ambiguous. Associate stage
events with the key when aggregating. No workspace events are required from
standalone `kgc` or an embedded source session. Place the single-unit contract
at the driver boundary. Avoid a dependency from `kagari-base` on source
diagnostic types.

An optional borrowed observer may receive events from concurrent workers.
Serialize display in the CLI and avoid callbacks under compiler or cache
locks. Disabled observation skips event formatting and timing. Events must
not force analysis, enumerate unused bodies or influence cache identity.
Count final diagnostics once in the report after policy and replay. A
progress notification cannot add a diagnostic.

Track one terminal `UnitOutcome` per planned build unit. Use `Built`, `Fresh`,
`Failed`, `Skipped` or `Cancelled`. Partial reuse is a cache decision within
a unit. Count it once when the unit finishes. Before unit planning is
available show the current operation without a percentage. With a known plan,
count finished units over planned units and show active names. Within an
individual unit report only known work.

```text
   Building [============>       ] 12/20  game-battle, game-network
   Checking game-battle (type checking, 42 modules checked)
```

#### Diagnostic replay

Both a fully reused unit and a reused checked body must preserve applicable
diagnostics. Capture compiler evidence and optional lint findings **before**
[policy application](../crates/kagari-lint/src/policy.rs#L164). An allowed
finding can disappear from the final `DiagnosticRecord` list. Retain or
recompute the lint scope, suppression and rule inputs needed by the current
request. If the evidence is incomplete, rerun the owning analysis. Only
commands that run lints apply lint policy.

Store producer evidence with stable source identities, input
fingerprints and origin information for every referenced document. Do not
persist raw process-local `FileId` values, terminal text or live semantic
objects. Reconstruct locations against the current capture only after
validating the source mapping, content and diagnostic schema. A changed
callee can invalidate a related label even when the caller text is unchanged.
Recompute affected evidence on missing, ambiguous, stale or incompatible
inputs. A cached edit must pass the same checks as a newly produced one.

Route replay through the normal analysis handoff and apply the current lint
policy once. Preserve the appropriate root context for each use. Compare
cold and warm reports for the same captured inputs, including related labels,
suggestions and final counts. Color, progress, formatting and CLI display
limits never alter compilation identity. The semantic diagnostic limit stays
part of the [analysis inputs](../crates/kagari-sema/src/analysis/inputs.rs).

### 3.5 Recovery and error limits

#### Suppress only dependent failures

Kagari already represents inference variables, unknowns and errors separately.
[Ty comparison](../crates/kagari-sema/src/types.rs#L343) treats recovery holes
as compatible while comparing known structure recursively. Preserve that
distinction. Suppress a conclusion only when its evidence depends on a
failed fact. Keep checking independent operands, arguments and branches.
Do not discard useful types, resolutions or completion information for
neighboring expressions. Recovery never grants code generation eligibility.

For `fn take(value: (i32, i32)) {}`, preserve the existing
[partial tuple regression](../crates/kagari-sema/src/analysis/tests/generic_type/recovery.rs#L10).

| Input | Expected evidence |
| --- | --- |
| `take((missing, 2))` | One unresolved name. The second element matches. |
| `take((missing, true))` | One unresolved name and an independent argument mismatch on the boolean element. |
| `take((missing, other_missing))` | Two independent unresolved names. |
| `missing.foo().bar()` | One unresolved receiver. No missing-method claims derived solely from that failure. |

Keep the narrowest supported primary range. Avoid global deduplication by
message or line. Two sites with identical text can be independent failures.

#### Collection and display limits

The [semantic database](../crates/kagari-sema/src/db.rs#L38) defaults to
1,000 semantic diagnostics. The [analysis policy](../crates/kagari-sema/src/db/full.rs#L92)
truncates that list, appends `CompileLimitExceeded` and then appends parser
diagnostics. This bounds retained semantic results per analysis. It gives
no exact count of discarded findings. Carry truncation explicitly from
the producer, independently of the human wording of the limit diagnostic.

`--error-limit N` is a display budget across the invocation for human and
short modes. Default to 30. Zero shows every collected error. Apply it after
policy and deterministic ordering. Denied lints count as errors. Warnings
do not consume this budget. Keep cancellation, operational failure and
compiler truncation notices visible outside the budget. Count each report
record once. JSON always includes the entire collected set. Reject an explicit
display limit with JSON to keep that contract clear.

With 72 collected errors and 5 warnings, the summary for a limit of 30 could read as follows.

```text
42 more errors omitted (use --error-limit 0 to show all collected errors)
Errors by code: E0204 (38), E0101 (21), E0301 (13)
72 errors, 5 warnings
check: 0 succeeded, 1 failed, 0 incomplete
For more information, try `kg explain E0204`.
```

If semantic collection was truncated, label the counts as collected findings
and state that more may exist. Never infer a total from the display limit.
Changing only display settings leaves success, exit status and compiler
eligibility unchanged.

#### Workspace failures

- [Check and lint](../crates/kagari-cli/src/checking.rs#L192) already use
  recoverable discovery. Continue complete independent roots, count incomplete
  captures separately and retain their syntax and acquisition diagnostics.
  Lint uses the same analysis and applies optional policy only where authorized.
- [Project build](../crates/kagari-cli/src/project.rs#L39) currently loads all
  selected inputs strictly and returns on the first compile failure. Retain
  [strict acquisition and lock publication](spec/packages.md). After complete
  capture, continue independent selected roots on a root-local compile failure.
  Report successful published products even if another root fails. Never
  advertise an old output as the failed root's product.
- Today each selected root compiles with its dependency closure. Once the
  incremental driver admits independent units, propagate failures along
  [required edges for that root](incremental-build-and-target-layout-design.md#dependency-graphs).
  An acquired dependency's unrelated body error cannot block a root that
  does not reference it. Continue independent work. Associate each skipped
  dependent with its blocking failure. Count affected selected roots as
  incomplete if their own compilation could not run. Unit progress totals
  and root summaries have separate denominators.
- Preserve request-wide manifest and resolution failure, lock rules and
  cancellation. Stop further admission on cancellation. Do not start a
  program after its compilation fails. Keep the [documented exit codes](spec/toolchain-tools.md#commands-and-selection)
  and distinguish reported diagnostics from argument errors.

## 4. Implementation plan

Keep the current specifications and user guide accurate until each phase
lands. Update the relevant contracts, examples and consumers in the same
implementation checkpoint. Invalidate affected disposable caches. Follow
the [existing UI test workflow](testing.md#compiler-ui-diagnostic-tests)
for reviewed fixture changes. Preserve source identity and structured
assertions independently of rendered snapshots.

### DX01 — Registry and explanation lookup

**Implemented and checked locally.** The 123 earlier mappings included
seven keyword variants with no parser producer and an unused reference
error. Retire those variants and leave their numbers unassigned. Enum body
recovery now has its own rule. Seven recovery sites now select the actual
construct at the offending token. For example, `struct A }` reports the
missing opening brace of a struct, with the same lossless source and span.

The resulting 116 rules share one exhaustive mapping, short codes, exact
slugs and an opt-in handbook. The CLI enables it. The SDK also builds with
only `diagnostic-help` enabled. The [source diagnostic contract](spec/error-reporting.md#source-tool-diagnostics)
and [tool output](spec/toolchain-tools.md#output-contracts) define the
identities and nullable slug. No persistent compiler products exist at this
stage. The registry does not affect runtime codes or executable layouts.

Local checks exercised short codes and slugs, lint identity under promotion,
CLI process and JSON fixtures, analyzer queries and LSP publication, SDK
reports, NI01 registration and field access, and a runtime trap. The
new CLI checked 110 pairs of examples from the handbook. Failing syntax
examples used syntax-only checking, other errors used full checking and
corrected examples passed full checking. The nesting example used 1,200
pairs of parentheses. Import tests cover the four module setups and the
Core provider test covers the language-role example. E0502 illustrates
an internal lowering request, which cannot be submitted as source.
Structure, formatting, workspace Clippy and whitespace checks passed.
Full workspace tests and feature and platform matrices remain CI work.

- Add the registry and exhaustive mapping. Migrate compiler producers,
  SDK, CLI, analyzer, examples and diagnostic expectations together. Add
  nullable JSON slugs. Replace the lint-only explanation option with
  `kg explain` and update help and shell-facing usage.
- Verify unique code and slug lookup, complete mapping and explanation
  coverage. Exercise failing and corrected examples with the expected cause.
  Check code, slug, lint and unknown queries without a project. Verify lint
  promotion leaves the rule identity intact and runtime codes are unchanged.
  Use NI01 registration and script access failures to verify that only the
  static violation receives a compiler code.

### DX02 — Evidence, SDK reports and consumers

**Passed focused local acceptance.** [Constant checking](../crates/kagari-sema/src/typeck/check/constants.rs)
now skips the storage claim for an unknown, erroneous or inferred type head.
The checker still visits the initializer. The E0211 example
`const SIZE: Count = 8;` now returns only E0211 with exit status 1. Replacing
`8` with `SIZE` preserves the independent cycle diagnostic. Typed and UI tests
cover both cycles and actual heap-backed types, alongside composite recovery.
Structure, formatting, workspace Clippy and whitespace checks passed.

[SDK reports](spec/embedding-api.md#error-and-diagnostic-model) now retain
candidate revisions independently of the session. This implements the
snapshot boundary in step 2 before extending the record in step 1. Previously
a consumer could look up a rejected edit in the active session, or lose the
source entirely. Each report shares the indexed text of referenced physical
files after projection, without retaining copy edges or the analysis graph.
Package replay preserves parser findings on syntax-only failures and gives
typed acquisition failures priority. CLI and Web use the retained sources.
The lowering scheduler now distinguishes a default body's source from the
module assembling the implementation. Requests with no source site produce
spanless limit diagnostics. This does not change executable debug metadata.

Focused SDK tests kept a running result of `32` after an invalid two-file
update, then observed `34` after a valid edit. They read the rejected text
and two independent package syntax errors after shutdown. Source, compiler,
CLI and Web tests covered last-reader release, invalid ranges, default body
and retained request limits, workspace paths and UTF-16 positions. Minimal
SDK and AOT CLI checks passed. Splitting the program limit tests by ownership
resolved the structure check's size finding. Both moved tests and all four
local gates passed. The workspace test suite and platform matrix remain CI-only.

The detached record now carries [typed labels and edit groups](spec/error-reporting.md#source-tool-diagnostics).
A report retains physical sources reached only by edits as well. The CLI
preserves alternatives, rejects an unavailable group as a unit and uses
label styles for primary deduplication. Strict producer and CLI fixtures
check the [extended schema](testing.md#parserhir-expectations).

E0204 stores the selected definition and original parameter ordinal. A
callee can move while the caller's body stays cached. Storing a callee span
in that cache would then show stale text. The [projection](../crates/kagari-sema/src/db/diagnostics.rs)
rebinds against the current declaration inventory without rechecking the
callee. A generated NI01 method such as `game::combat::Player::spend`
contributes a signature note and keeps the caller location. SDK registration
identifies generated modules independently of the display path. Authored
native declarations still have sites. Only a proven plain decimal spelling
within the selected integer type's range offers a caller-side replacement,
subject to current document ownership and text validation.

Local tests checked warm and cold parameter projection after moving a
callee, equal display names across two packages, NI01 Host evidence,
bounded integer edits, edit-only source lifetimes and conflicting changes.
The parser and semantic UI cases, affected type-checking regressions and
CLI wire, process and rendering samples passed after correcting the
interpolation witness to include the standard Display implementation.
Structure, formatting, workspace Clippy and whitespace checks passed.
Full workspace tests and platform coverage remain with CI.

The remaining first-wave conflicts carry [typed evidence](spec/error-reporting.md#source-tool-diagnostics).
For example, `fn f() -> i32 { true }` identifies `true` and links it to
`i32`. A return inside a closure uses the closure's own contract. A divergent
branch cannot establish the type for a later branch. Declaration conflicts
preserve both binding sites where available, including named variant fields.
A module identity conflict with no authored binding has no synthetic range.
The body cache validates both anchors before replay. Field evidence uses the
current declaration inventory. Record and enum member checks now live in
[fields](../crates/kagari-sema/src/typeck/check/fields.rs) to keep the
signature driver within the structural limit.

The [spelling search](../crates/kagari-sema/src/spelling.rs) considers at
most 256 names of up to 64 bytes per occurrence. It skips short queries,
checks cancellation, and discards ties and partial searches. Only a matching
editable token receives an edit. For missing enum cases the checker offers
a final wildcard template when it can prove a safe insertion in a bounded
suffix. Tests complete the template and recheck guarded and partial matches.

[Lint capture](../crates/kagari-lint/src/lib.rs) retains suppressed findings
and the effective source override without retaining the analysis graph.
Replaying a policy after dropping the view preserves the finding's rule
and revision. Check and lint totals reflect final severities separately
from root outcomes. This is in-memory evidence for one selection. Persistent
replay belongs to the incremental plan.

Focused HIR and semantic tests exercised binding order, branch and closure
conflicts, warm diagnostic projection, the semantic UI suite and bounded
spelling with editable and read-only documents. Lint tests checked policy
changes after dropping analysis, source inheritance and cancellation. CLI
process and strict wire cases checked allow, warn and deny totals alongside
SDK reload and analyzer publication and action regressions. Structure,
formatting, workspace Clippy and whitespace checks passed after replacing
a redundant clone in a test. Full workspace and platform coverage stay in CI.

The [text renderer](../crates/kagari-cli/src/report/human.rs) now groups
ranges by physical file and revision. It reads indexed lines and maps byte
offsets to escaped grapheme clusters with `unicode-segmentation` 1.14 and
`unicode-width` 0.2.3. Display cells approximate terminal rendering. Actual
fonts can differ. `terminal_size` 0.4.4 probes stderr. If no width is available,
use 100 columns. Windows auto color only observes the existing console
mode. The [output contract](spec/toolchain-tools.md#output-contracts) covers
the new short format, color precedence and status-only exit. Compilation
failures during build and run use the same rendering path. Product reporting,
progress and build JSON remain in DX03.

Local renderer and process tests exercised the same display path on distinct
files, overlapping and folded ranges, UTF-8 columns, CJK, tabs, combining
marks, emoji, control text, CRLF, EOF, narrow output, stale origins, grouped
edit previews and color through pipes. Project discovery, source-free runs,
trap locations and formatting were sampled after separating check from
build dispatch. Source index and semantic UI tests passed. Manual runs of
`kg check` verified the integer replacement preview and conflicting color
environment variables. Structure, formatting, workspace Clippy and
whitespace checks passed after simplifying terminal probe imports. Live
terminals, other platforms and the full workspace suite remain CI scope.

[Editor publication and fixes](lsp-architecture-design.md#compiler-evidence-and-document-versions)
now share the checked record. For example, moving a callee declaration can
invalidate an offered fix even when the argument text stays identical. Resolve
rebuilds the candidates from the current views, compares related locations
and client versions, and returns one versioned edit group. Contexts must
agree before deduplication. Placeholder templates remain readable help.
The main loop captures graph references and open versions. Workers check
editability for the actual targets, avoiding a full file scan per request.

Focused Windows tests covered 21 analyzer cases including open and closed
diagnostics, lint, context disagreement, UTF-16 multi-file edits, stale
versions, templates, import actions and rename. The protocol fixture uses
independent function bodies because an erroneous match arm suppresses the
coverage check on that match. All four local gates passed after importing
`mem` at module scope. The Unix verified-external test and the full
workspace and platform suites remain with CI. Audit
errors containing unresolved types such as `Vec<<error>>` in the existing
`vec_push_arity` fixture during DX04 recovery.

1. Extend the detached record and bind primary, related and edit locations at
   the producer handoff. Implement the first-wave cases in §3.2.
2. Retain candidate snapshots in SDK reports. Test a failed reload after
   dropping the session and publishing a later revision. Check the running
   program and the failed candidate independently.
3. Implement human, short and JSON renderers, color settings and the
   status-only exit path. Check cross-file labels, overlapping spans,
   CJK and tabs, combining marks, CRLF, EOF, narrow displays, controls,
   invalid origins and the original JSON byte positions.
4. Integrate analyzer publication and quick fixes. Verify alternatives,
   stale secondary files, conflicting edits, multi-context disagreement,
   placeholder handling and preservation of existing index-based actions.
5. Test a source-free declaration using NI01 evidence. Preserve the caller
   span and the expected signature without a fabricated callee location.
   Replay the same lint evidence under allow, warn and deny. Verify omission,
   one warning and one error respectively, including the final counts.

### DX03 — Observers and terminal integration

The [driver](spec/embedding-api.md#explicit-source-requests) observes actual
parse and HIR cache misses after the semantic session releases its borrow.
[CLI progress](../crates/kagari-cli/src/progress.rs) assigns selection
indices within one request. A same-name pair finishing in either order
retains separate stages and outcomes. Real root execution is still serial.
The [shell](../crates/kagari-cli/src/report/terminal/shell.rs) serializes
status, diagnostics, erase and cleanup. Root errors and products use the
[output contract](spec/toolchain-tools.md#output-contracts).

Local checks sampled SDK reuse, callback cancellation and unchanged bytes,
CLI option conflicts, terminal policy with a fake clock, pending and failed
writes, mixed projects, ordered dependencies, strict JSON, a failed export
after a simulated commit and source-free program output. Windows also ran
the explicit AOT bundle test with `lld-link`. The process test
caught the empty workspace-relative key for a root manifest. All project
reports now use the unique manifest name. A standalone short diagnostic
again matches run without a redundant filename. Structure, formatting,
workspace Clippy and diff checks passed. CI retains the full platform and
feature matrix. IB02 owns real generation export failures, IB03 cache hits
and IB05 worker and dependency scheduling.

- Connect the two observer scopes to available root and single-unit operations.
  Use one terminal controller for check, lint, build and the compilation part
  of run. Add structured build products and isolate program streams.
- With a fake terminal and clock, verify throttling, erase/write/redraw,
  independent color and cursor settings, resizing, quiet mode, cancellation,
  failure and cleanup. Use process tests for pipes, strict JSON, artifact paths,
  one summary and exit status. Vary worker completion order. Exercise cached
  replay when the corresponding [incremental phases](incremental-build-and-target-layout-design.md)
  land. Test [build outcomes](#build-outcomes) with a controlled writer in
  DX03, then exercise real post-commit export failure and retry in IB02.

### DX04 — Recovery, display limits and independent builds

- Audit existing recovery against §3.5, preserving independent conflicts
  and useful partial facts. Add display limits, code counts, truncation
  reporting and independent root builds. Keep the existing check/lint
  discovery behavior.
- Verify the tuple cases and unknown receiver chain, limits zero and 30,
  compiler truncation with a small configured limit, denied lints, and
  unchanged full JSON results. Exercise one failing root beside a successful
  root, incomplete acquisition with no lock publication, request cancellation
  and truthful product reporting. Gate dependency skip tests on actual
  independent-unit scheduling.

## 5. Non-goals

- A full-screen TUI, terminal dependencies in Sema or Runtime, or a new
  scheduler owned by diagnostics.
- Automatic source rewriting, an additional lint policy, or speculative
  fixes inferred from rendered strings.
- Replacing runtime traps, trace capture or source-free execution contracts.
  Diagnostic snapshots carry no executable authority.
