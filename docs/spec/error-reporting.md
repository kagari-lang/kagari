# Error origins and diagnostic stacks

This is the authoritative error-reporting contract. Errors remain ordinary
`Result<T, E>` values; no `throw`, `try` or `catch` syntax is introduced.

## Origin ownership and propagation

Only the checked `Err` member of the [canonical Result type](../../library/core/core/result.kgr)
has the `reports_failure` layout bit. Neither a spelling nor an external flag grants it. A newly constructed `Result::Err(e)` captures the current source location
and synchronous script stack, innermost frame first. The metadata belongs to the
Result value, not to `e`. It records the original call stack, not a history of
later propagation. A stored error can therefore report callers that have already
returned when another caller inspects it.

| Operation | Origin behavior |
| --- | --- |
| New `Err(e)` | Capture a new origin and stack |
| `?`, ordinary return, assignment, container storage | Preserve the original metadata |

| `?` with a `From` error conversion | Convert the payload and preserve the original metadata |
| `match r { Err(e) => Err(e), ... }` | Construct a new Err and capture a new origin |
| `None`, propagation of None | No failure metadata |

| `Ok(Err(e))` | The inner Err has metadata; the outer Ok is successful |

Patterns expose only the payload. Equality, hashing and container key lookup ignore
this metadata. Tuple/enum composition does not turn nested failures into top-level
execution failures. `?` may change the payload through `From`; its preserved trace
does not acquire conversion frames. If the conversion itself traps, that trap has
its own execution stack, including the conversion call.

The heap stores optional origin beside ordinary nominal enum values. Core's
Script implementations of `branch` and `from_residual` use private checked
constructors. Each takes the original failure and the evaluated error payload,
then constructs a new Result with the same optional trace. A missing trace
stays missing. The conversion runs in script before construction. Matching
and constructing a new `Err` in user code captures a fresh origin.
Unmarked source/native enum variants capture no origin and do not become CLI
failures automatically. Reporting policy is checked against carried declarations.

## Runtime and host boundaries

Traps, cancellation and resource termination capture their script stack before
frames unwind. A synchronous host reentry shares the suspended caller stack.
Sticky termination preserves the first captured origin even when a host callback
attempts to swallow the nested failure. Cleanup and completed side effects follow
[the failure contract](failure-semantics.md).

A host-created Err during a script call records that script call site. Native Rust
frames are not synthesized. An Err constructed outside execution has an explicitly
unavailable/incomplete trace. A host forwarding a nested ordinary trap can retain
its trace using `HostError::with_trace`; constructing a new HostError from text
alone cannot preserve an origin that was discarded by the host.

## Reporting

Returning Err is successful VM execution, with an ordinary `return_value` and an
optional `ExecutionReport::failure`. `Runtime::result_failure(&value)` inspects a
returned or rooted Err; `RuntimeError::trace` and preparation-layer embedding
`EmbeddingError::error_trace` expose runtime-failure snapshots. These accessors do
not print, invoke script code, or require a third-party error library.

The CLI renders a top-level returned Err and its stack on stderr and exits with
status 1. Ok, None and internally handled Err values do not produce an error
report. Embedded hosts decide when and where to present reports.

`ResultFailure` is a detached diagnostic preview. String payloads are shown as
text; other payloads use the runtime's bounded structural/identity preview, never
arbitrary user Debug/Display code. The original typed payload remains in Result.
Try/FromResidual permit custom carriers without automatically assigning failure
reporting policy. A custom Error trait and message/cause protocol are
separate future features.

## Bounds, versions and source positions

Snapshots contain at most 128 innermost frames, an omitted-frame count and an
incomplete flag. Function names, source URIs and payload previews are limited to
4096 UTF-8 bytes each (a preview may append a truncation marker). Unavailable
frames/locations are explicit and do not replace the original failure.

Verified [scalar self-tail replacement](execution.md#scalar-self-tail-replacement)
can retire earlier callers before failure. A surviving frame's
`tail_calls_elided` flag reports that bounded loss of history; it is neither an
eliminated-frame count nor the physical `omitted_frames` truncation count.
Formatted traces mark it as `[self-tail callers elided]`. Observation before entry
keeps ordinary frames; attaching later reports existing elision and prevents
further replacement. The selected body's actual source origin remains authoritative.

Each frame copies the code fingerprint, module slot and epoch, function identity/name,
final executable `instruction_offset`, optional `semantic_origin` ID and available
source range/position. These are different coordinates, scoped to the retained
function/version: an origin ID is not a bytecode PC. Locations use
one-based lines and UTF-8 byte columns, including CRLF and non-ASCII source.
Mandatory `FunctionMetadata::origins` carries each semantic MIR emission ordinal's
final PC, span and optional line/column. For a many-to-one PC, `instruction_origins`
explicitly selects the actual interpreter instruction's origin;
`FunctionMetadata::instruction_origin(pc)` does not choose the first removed
transport alias. For example, when an outer read and `-y` share a selected PC,
negation overflow must report `-y`, not the outer read's span.

Native poll/trap offsets are semantic origin IDs. Runtime validates that ID against
`origins`, maps it to the final PC and retains the exact native origin, even if
another origin is the interpreter's selected one at that PC. Span and coordinates
come from that same origin; absent coordinates stay absent, never filled from
another alias's line table. Source-free AOT checks native origin references before
image loading using the carried bytecode metadata, without MIR or source.

Origin records and actual-origin choices survive optional debugger stripping.
Retained source URIs identify their loaded version; stripped/unavailable URI data
uses the loaded module label. Stack reports do not consult current disk contents
after hot reload. A suspended caller reports its call/await point, not its successor.

Snapshots contain no local values, GC roots or owning execution-version handles.
Keeping a report does not retain script objects or old code. Hosts retaining the
Result value itself must still use a rooted handle. Error trace data uses bounded
host diagnostic memory outside the script heap-unit accounting. Native backends
publish semantic origin IDs before execution checks; unsupported Result
operations use the existing interpreter fallback.

## Async terminal reporting

Task reports and bounded logical spawn/await provenance are implemented. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

Every admitted task reports terminal status even without an awaiter. Reports
retain execution/task/scope identity, failure class, cancellation cause, original
source task and logical spawn/await sites. Portable callable/instruction identity
is available without source. Report/result roots outlive frame cleanup only while
retained; cleanup acknowledgment is distinct from cancellation request acceptance.

Every TaskReport includes a detached SpawnOrigin: its factory's program fingerprint,
module slot, epoch and checked callable target, plus the script spawn site when
available. Direct host admission has no script spawn frame. A stripped source map
does not remove portable module/function/instruction identity.

Task execution failures retain their original stack and append causal boundaries
in ErrorTrace.async_boundaries. A Spawn boundary identifies the reported Task and
scope and its admission origin. Awaiting a failed Task adds an Await boundary for
that observer's wait site without changing the target's cached failure or sibling
observers' traces. A dependent Task then adds its own Spawn boundary. The
RuntimeError/EmbeddingError task_origin accessors continue identifying the first
failed Task and original cancellation cause. Cancellation before first drive still
has spawn provenance; adding a later waiter's stack cannot erase it.

At most 32 async boundaries are retained, nearest the original failure first.
Further boundaries increment omitted_async_boundaries and set incomplete; they do
not replace the original cause or discard its first sites. The existing 128-frame
and 4096-byte label limits remain independent. Snapshots contain no script values,
roots or version leases and remain readable after report slots and handles retire.
Successful reports carry admission provenance without becoming errors. Business
Err remains an ordinary value and follows the Result propagation rules above.

## Source-tool diagnostics

`kagari-source::presentation::DiagnosticRecord` owns detached source diagnostics:
severity, stable code, message, optional revision-qualified `FileSpan`, secondary
labels and notes. HIR and the SDK convert their errors at this boundary. The CLI
renderer only needs these records and retained source text, never an analysis
object or runtime. It validates file identity, revision, bounds and UTF-8 positions
before rendering an excerpt; unavailable locations remain explicit.

The [source-tool output contract](toolchain-tools.md#output-contracts) defines human
and JSON positions, ordering, envelopes and summaries. Source-tool JSON uses
zero-based UTF-8 byte columns; runtime trace presentation above remains one-based.
Lint severity/suppression applies only to optional findings. Required language and
input diagnostics never enter that policy.
