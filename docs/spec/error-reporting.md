# Returned errors and execution diagnostics

`Result<T, E>` is a value, not an exception. This contract separates the
payload a function returns, an execution failure, and an explicitly requested
snapshot of the current script stack.

## Origin ownership and propagation

On an execution-only image, the first trap or backtrace requesting source
materializes the [checked map](bytecode/encoding.md#optional-sections) for
that exact image, not its latest replacement. Share the complete result
safely across threads, including permanent absence due to malformed content.
Cancellation must not publish a partial or negative result; later requests
can retry. Neither missing origins nor interrupted lookup replaces the
original fault, its logical PC or completed effects.

Neither variant of [Core Result](../../library/core/core/result.kgr) carries
an implicit construction site or backtrace. This holds for script, Native,
host conversion and async results. There is no hidden state to transfer on
assignment, return, pattern matching, storage, conversion or reconstruction.
`Option::None` has no implicit diagnostics either.

For example, `read()?` calls `read` once. On the [standard Result path](builtins.md#propagation-protocols),
`Err(e)` is returned unchanged for an identical carrier or rebuilt at the
target type. Only a change of error type calls `From`, once on `Err` and never
on `Ok`. A trap in `From` is an execution failure at the conversion, not a
returned `Err`. A backtrace captured inside that conversion has no `branch`
or `from_residual` frame from `?`, and `read` has already returned. To keep
context from inside `read`, capture it there.

## Explicit script backtraces

With Std installed, import [`std::debug::Backtrace`](../../library/std/std/debug.kgr)
explicitly. `Backtrace::capture()` snapshots the active script stack. The
caller can return the snapshot on its own or store it in an error payload.

```text
use std::debug::Backtrace;

fn remember() -> Backtrace {
    Backtrace::capture()
}

fn main() -> String {
    val saved = remember();
    saved.as_str()
}
```

The text still shows `remember` after it returns. `saved.as_str() -> String`,
`Display` (`"{saved}"`) and `Debug` (`"{saved:?}"`) read the same saved text.
None captures again. Capturing after handling `Err(e)` shows the handler's
current stack, not the callers that produced `e`.

The private Native function renders the [bounded physical snapshot](#bounds-versions-and-source-positions)
once, including the script capture wrapper when present. Frames show the
function and word PC, plus the source URI and byte range when available.
Self-tail elision and omitted outer frames are marked separately. Text is
limited to 64 KiB including a truncation marker when needed. It is diagnostic
text, not a stable serialization format.

Only the immutable managed `String` is stored in the script object. The Native
snapshot is dropped before control returns to script. Keeping a `Backtrace`
does not retain locals, symbol maps or executable images. Capture and allocation
failures follow normal execution failure rules, not `Result` propagation.

## Runtime and host boundaries

`Runtime::run_entry` succeeds when the entry returns a value, including `Err`.
`Runtime::entry_failure(&value)` recognizes only an outer `Err` of the canonical
Core declaration. It returns `Some(EntryFailure)` with the original typed
`payload`, not a formatted preview. A heap-backed payload receives its own
root in the originating actor and can outlive the enclosing value. Inspection
checks ownership and layout and does not run script code. `Ok(Err(e))`,
`None`, user variants named `Err` and custom carriers are not entry failures.
See [entry results](embedding-api.md#entry-results).

Traps, cancellation and resource termination are execution failures. Hosts can
inspect `ExecutionError::kind()`, `code()` and, when available, `location()`.
A location is not a complete physical backtrace. Synchronous reentry, sticky
termination, cleanup and completed effects follow the
[failure contract](failure-semantics.md).

A Native callback can call `NativeCtx::capture_backtrace()` explicitly. It
returns an `ErrorTrace` or a `NativeFault` if capture fails. It observes the
active physical script frames at that instant, including suspended callers on
the same stack. It does not synthesize Rust frames, walk unrelated tasks or
attach anything to a Result. A direct host invocation without script frames
returns an empty snapshot.

## Reporting

The [CLI entry contract](packages.md#cli-entry-and-exit-status) maps a
direct `i32` return to the process status without emitting a diagnostic,
including when the script returns 1 or 2.

The CLI reports a returned outer Core `Err` as `Result::Err: <payload>` on
stderr and exits with status 1. It prints no constructor location. Strings
are previewed up to 4096 UTF-8 bytes at a character boundary with an ellipsis
on truncation. Unit and scalars are rendered directly; other references use
an opaque type description. Reporting does not invoke user formatting code.
Handled errors and nested values do not trigger this report. Embedded hosts
choose their own presentation policy.

An execution failure instead reports the runtime code and error, plus the
available function, word PC and source byte range. Neither report requires
access to the original source files.

## Bounds, versions and source positions

An explicit snapshot keeps at most 128 innermost physical script frames,
innermost first. `omitted_frames()` counts additional physical frames.
[Scalar self-tail replacement](execution.md#scalar-self-tail-replacement)
can already have retired callers. A surviving frame's `tail_calls_elided()`
records that loss separately; it is not a count. A CLI trap location marks
it as `[self-tail callers elided]`.

Each frame refers to the selected image ID, epoch, concrete function and
word PC. Source lookup uses that version's verified origin map and document
metadata, never current disk contents or a replacement body. A source anchor
contains a URI limited to 4096 UTF-8 bytes, a fingerprint and a half-open byte
span. Synthetic or unavailable locations have no invented source. A suspended
caller identifies its call or await point, not the successor. Keep executable
origin selection distinct from an error payload: the actual failing operation
owns its location, not a removed instruction sharing that PC. See
[executable origins](bytecode.md#executable-origins-and-final-pcs) and
[AOT validation](aot.md#bundle-and-trust-contract).

`ErrorTrace::frames()` resolves the captured symbols on first inspection and
reuses that result. Formatting the snapshot for debugging can also resolve it.
The snapshot can retain immutable symbol maps and document metadata after
reload, but no local values, script roots or executable image leases. This is
host diagnostic memory, not script heap storage. It does not keep a payload
alive. See [diagnostic ownership](../architecture/runtime.md#constructor-diagnostics).

## Async terminal reporting

A task returning `Err(e)` completes with a value. An operation such as
`try_join` may react to that value and close a sibling without turning it into
an execution fault. Task publication, observation and cleanup follow the
[async contracts](../architecture/async.md#executable-contracts).

For an execution failure crossing a script task dependency, `source_task()`
identifies the original failed task within its actor. `source_cancellation()`
reports the original cancellation cause when recorded. Publication adds a
`Spawn` boundary with the task number and optional admission site. An observer
adds `Await` for its wait site to its own copy; this does not mutate the
cached failure or other observers' boundaries. A dependent task publishing
the failure adds its own `Spawn`.

`ExecutionError::async_boundaries()` exposes up to 32 causal boundaries from
the original producer outward. Truncation or allocation failure can shorten
the retained prefix; `omitted_async_boundaries()` counts omissions. These
locations are independent of explicitly captured physical frames and do not
retain script objects or execution leases.

## Source-tool diagnostics

`kagari-source::presentation::DiagnosticRecord` owns the severity, stable code,
optional slug, message, optional revision-qualified `FileSpan`, styled labels,
notes, help and suggested edits. The primary label shares the diagnostic span.
A secondary label may refer to another file. An empty label message requests
an underline alone. The renderer validates identity, revision, bounds and UTF-8
positions against retained source text. Unavailable locations stay explicit.

With `kagari-source/presentation`, `DiagnosticReport` implements `Display`.
It formats records in producer order, without ANSI styling, using 100 columns
for excerpts. It consults only captured revisions, never the filesystem or a
newer snapshot. The CLI and SDK share Unicode cell layout, underlines, fix
previews and control and bidirectional character escaping. An unavailable edit
suppresses its entire grouped preview, not just the missing piece.

For example, when `buy("42")` expects an `i32`, E0204 points to `"42"` and
identifies the selected parameter. The checker retains the selected definition
and parameter ordinal. The current snapshot supplies the location even after
an edit above the declaration. A generated Host declaration gets a signature
note instead of a location. A plain decimal string in range can offer `42` as
a `MaybeIncorrect` edit on an editable caller. The user decides whether to use
it. Each suggestion is an independent alternative whose edits belong together.
Validate all affected documents and revisions again before applying one.

For assignments and returns, the rejected value is primary. The target or
return annotation supplies a secondary location when known. A branch
conflict points back to a contributing value. Duplicate declarations and
imports can point back to the first binding. Replaying a checked body
projects both local sites from that body's current source map. A field
in another module is looked up by its selected definition.

A spelling suggestion requires a visible, unambiguous candidate and exact
agreement with the current token. It is always `MaybeIncorrect`. An incomplete
enum match can offer a final wildcard arm with `HasPlaceholders` when the
insertion point is known. The user must supply the arm expression. Generated
or read-only documents receive no executable edits.

The [editor projection](../architecture/lsp.md#compiler-evidence-and-document-versions)
retains secondary locations and uses each document's UTF-16 coordinates.
Compiler quick fixes require versioned edits for every affected document.
A missing version, an incomplete template or disagreement between owning
projects leaves the advice visible without an executable fix.

Each language diagnostic selects a registered rule from its typed cause.
The [registry](../../crates/kagari-source/src/error_codes.rs) supplies the
short code, slug, category and title. For example, a function argument of
the wrong type has code `E0204` and slug `argument-type-mismatch`. Tools
use the registered category directly. The digits do not encode a policy.
A Rust Host registration error stays with the SDK. A forbidden assignment
in the script is a language error. A conflict on a live Host loan remains
an execution error. Lints keep their rule names when promoted to errors.
Only compiler rules supply a slug.

The [source-tool output contract](toolchain-tools.md#output-contracts) defines human
and JSON positions, ordering, envelopes and summaries. Source-tool JSON uses
zero-based UTF-8 byte columns; Compact runtime locations expose byte spans.
Lint severity/suppression applies only to optional findings. Required language and
input diagnostics never enter that policy.

`kagari_lint::lint` and `lint_files` collect `LintEvidence` for the selected
snapshot. Each optional finding retains the effective source override, if
present. `replay(&policy, &cancel)` applies external configuration, explicit
overrides and warning promotion to that same evidence. For example, a CLI
override can reveal a suppressed finding without rerunning analysis.
Invalid source policy remains an error on every replay. Recapture on changes
to the selection, source revisions or analysis inputs.

## Diagnostic recovery and collection

Type checking suppresses conclusions that depend on a failed fact. For
`fn take(value: (i32, i32)) {}`, `take((missing, 2))` reports the missing
name. In `take((missing, true))`, the second element independently conflicts
with `i32`. Both diagnostics survive. A single conflicting member of an
equal-length tuple receives the primary underline. The whole-argument label
keeps the known structure, displaying recovery holes as `_`. Several conflicts
retain the enclosing tuple range. Two unresolved names produce separate
errors. In `missing.foo().bar()`, the unresolved receiver alone cannot
justify further missing-method errors. Retain neighboring types, resolutions
and completion facts without admitting erroneous code for execution.

Semantic analysis keeps up to 1,000 semantic diagnostics by default. On
overflow it appends a limit notice, then attaches parser diagnostics.
Parser and semantic collection limits mark the notice with
`DiagnosticRecord.truncated`. Other limits such as nesting depth can share
the same error code without setting the flag. The notice establishes that
more findings may exist, with no estimate of their number. The
[CLI display limit](toolchain-tools.md#output-contracts) is independent.

Replayed reports require the same checked inputs, diagnostic schema and
validated source identity for every referenced document. Reproject related
labels and edit ranges against the captured revisions, including a changed
callee even if the caller text did not change. Recompute evidence if any
required mapping is missing, stale or ambiguous. Never persist process-local
file IDs, rendered text or live analysis objects. Retain or recompute lint
inputs before policy and apply the current policy once per relevant context.
