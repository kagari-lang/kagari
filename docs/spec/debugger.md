# Kagari Debugger Specification

This document defines Kagari debugger support.
The target user experience is close to debugging Kotlin in IntelliJ IDEA: source breakpoints, stepping, stack frames, variable inspection, watch expressions, and stable behavior across hot reload.

Debugger support is a host/tooling capability.
It is not an ordinary script API and it must not bypass runtime security, installed interface contracts, declared Host field and method access, or hot reload validation.

Implementation status: this document also retains target capabilities that are
not yet implemented. Current `DebugSession` records rooted snapshots and supports
binding-name watches; it does not wait interactively at a breakpoint. The
[queued interactive debugger design](../debugger-design.md) records the confirmed
synchronous host-thread pause model, remaining gaps and proposed implementation
scope. Its recording does not activate those features or establish DAP support.

## Design Goals

- support IDE-grade source debugging for scripts
- preserve interpreter semantics while debugging
- keep debugger control outside ordinary script code
- allow IntelliJ/DAP-style adapters without coupling the VM to one IDE protocol
- support breakpoints, stepping, call stacks, variable inspection, watch expressions, and trap breakpoints
- remain compatible with hot reload and module epochs
- provide a conservative JIT policy that falls back to the interpreter when needed

## Non-Goals

The debugger does not provide:

- script-visible debugger APIs
- unrestricted reflection or mutation
- native machine-code debugging as the baseline requirement
- arbitrary pause points inside every bytecode instruction
- debugger access to host-owned data that host policy does not expose
- time-travel debugging
- deterministic replay
- multi-threaded script debugging inside one isolate

## Core Architecture

The debugger layer is organized around:

```text
DebugController
  owns sessions, breakpoint registries, pause state, and event routing

DebugSession
  attaches to one runtime isolate or host-managed execution group

BreakpointRegistry
  stores source breakpoints and resolved breakpoint locations

SourceMap
  maps source spans to bytecode offsets and safe debug points

FrameInspector
  reads stack frames, locals, parameters, captured values, and receiver values

ValueInspector
  formats and expands script values, interface values, arrays, enums, and Host handles

ExpressionEvaluator
  evaluates watch expressions under debugger policy

DebugEventSink
  sends pause, resume, trap, step, and breakpoint events to tooling adapters
```

IDE-specific protocols such as DAP or IntelliJ plugin APIs live outside the core runtime.
They adapt tool requests into this debugger control surface.

## Debug Sessions

Runtime owns DebugSession as its boxed execution observer. The VM exposes short
Ref/RefMut guards into that state, without a second shared owner. It moves with
the runtime and needs Send, not Sync. Root observer activation is inherited by
synchronous host reentry; an executor does not hold a mutable debugger borrow
across a host call. Breakpoint locations belong to exact executable versions,
not the current contents of a display URI. Nested instruction and trap events
inspect the complete session-owned stack. Suspended callers report the active call
instruction, while the executing frame advances to its next program point only
when it resumes. Snapshot values keep their explicit GC roots after frame cleanup.
Native code follows the debug-metadata fallback policy. Lexical visibility and
stable frame identity across snapshots remain debugger requirements; snapshot
rooting alone does not establish them.

Owned async roots have distinct generational `ExecutionId` values. The identity
survives drive calls and unfinished awaits; synchronous reentry shares its root's
identity. `DebugPause.execution` identifies the observed root. Its stack contains
only that execution's frames, never other parked roots. Step-into, step-over and
step-out requests follow the most recent snapshot's execution; another root may
hit its own breakpoint without consuming that request. A request before any
snapshot binds to the first observed root. Manual pause remains isolate-wide.

The host may remove or replace the observer between drive calls. The current
`drive_observed(observer)` reports pre-instruction points without a transfer
budget; matching a `Step` is observational and does not pause the drive. Arbitrary
loop positions are not resumable suspension points. Parked roots
forget the old attachment, and each activates the replacement and resolves its
retained root executable on its next drive. Completion notices only mark readiness; they
neither enter the debugger nor execute script. The current observer records
snapshots synchronously and does not block the host driver waiting for a debugger
command. An interactive transport/pause scheduler is outside the async integration.

Frame inspection reports the exact admitted body, while an ordinary inner call
from an old resumed frame may enter current code. `frame_source_target` accepts only
a frame from the active safe observation view and copies diagnostic provenance;
`function_source` then reads that exact observation rather than current disk text.
Source retention is independent of optional stepping/local metadata. See
[exact source inspection](embedding-api.md#exact-source-inspection). Publication
cannot occur from the synchronous observer or a paused callback loop.

A debug session is created by the host.

The session records:

- runtime isolate id
- host debugger configuration
- visible module set
- host object inspection policy
- watch/evaluate policy
- JIT policy while debugging
- event sink

Only one active controller may control pause/resume state for a given isolate at a time unless the host defines a coordination layer.

## Breakpoints

Source breakpoints are specified in source coordinates:

```text
SourceBreakpoint {
  source_uri: SourceUri,
  line: u32,
  column: optional u32,
  condition: optional DebugExpression,
  hit_count: optional HitCountRule,
  temporary: bool
}
```

Breakpoints resolve to module-epoch-specific execution locations:

```text
ResolvedBreakpoint {
  breakpoint_id: BreakpointId,
  module_id: ModuleId,
  epoch: ModuleEpoch,
  function_id: FunctionId,
  instruction_offset: InstructionOffset,
  source_span: SourceSpan,
  debug_point: DebugPointId
}
```

If a source breakpoint cannot be resolved for the current epoch, it remains pending.
Pending breakpoints are retried when modules load or reload.

## Supported Breakpoint Types

The baseline debugger supports:

- line breakpoints
- conditional breakpoints
- hit-count breakpoints
- temporary breakpoints
- trap breakpoints
- host call failure breakpoints
- rejected access breakpoints

Data breakpoints and watchpoint-style field mutation breakpoints are not baseline requirements.

## Safe Debug Points

The VM pauses only at safe debug points.

Safe debug points include:

- statement boundaries
- line boundaries selected by source maps
- function entry
- function return
- call boundaries
- branch targets
- loop headers
- trap points
- host call entry and exit
- runtime helper boundaries marked as debuggable

The debugger must not require arbitrary pause at every VM instruction.
This keeps interpreter, GC, host borrow, and JIT support tractable.

Points and observer events refer to the final verified executable, not historical
MIR transport instructions. Compiler selection may combine a checked scalar
computation with its successful binding commit or a control-only comparison with
its branch. It must retain distinct required statement/call/loop binding states;
redundant records may share a final boundary only when those states agree. Runtime
preparation remains one-to-one with final bytecode and cannot silently fuse its
boundaries. Recompilation need not preserve internal PCs, observer event ordinals
or slice/drive counts. No extra phase engine replays deleted micro-steps.

`None` and `Debug` preserve statement stops and inspectable local homes.
`Release` preserves fault, call, backtrace and cancellation origins, but may
omit dead pure statements, redundant copies and forward jumps. Source builds
at this level emit no local watches. Parameters, captures and local bindings
are unavailable by name in running and parked frames, even when execution
still needs the value. Steps can still observe surviving points, and reflection
and reload identities are unchanged. Attaching a debugger or retaining source
text does not change the optimization policy. CLI run/export and the standard
artifact options default to `Release`. Request `Debug` for local inspection.

Source provenance does not prove that a source path was taken. For example, in
`if flag { y + 7 } else { y }` inside a loop, Release may prepare `7` before the
loop guard. That preparation belongs to the preheader, not the first arm: it
must not fire the arm's breakpoint or expose its bindings. Checked overflow
still reports the addition's origin, and only when the first arm executes.

## Stepping

The baseline step operations are:

- continue
- pause
- stop
- step into
- step over
- step out
- run to cursor

Stepping is defined over safe debug points and source spans.

`step over` runs through nested calls until the current frame reaches a later safe debug point or exits.
`step into` enters the next debuggable script function when possible.
`step out` runs until the current frame returns to its caller.
`run to cursor` installs a temporary source breakpoint and continues.

Host calls are stepped as opaque calls unless the host exposes a debugger integration for that API.
Registered native interface methods are opaque callable frames. Stepping continues
to the next debuggable script callback or caller safe point. Stack/error snapshots
identify their native import target and implementation generation, with no invented
source span or script local bindings.

## Call Stack Inspection

The debugger exposes script call frames.

Each frame includes:

- frame id
- module id
- module epoch
- function id
- function name
- source span
- current final executable instruction offset
- parameter bindings
- local bindings
- captured bindings
- receiver value, when present

Frame ids are debugger-session values and must not be script-visible.
A suspended caller keeps its executing call/await location rather than reporting
its next-execution PC. Native-generated code separately retains its exact semantic
origin ID and maps it to the final PC; see [error locations](error-reporting.md#bounds-versions-and-source-positions).

## Variable Inspection

Variables are resolved through debug metadata:

- local names
- parameter names
- live ranges
- source binding identities and logical `Slot` mappings
- captured environment slots
- source spans

`LocalLiveRange::binding` identifies the source binding independently of
`LocalLiveRange::slot`, its unified execution home. `DebugBinding::local` currently
contains that `Slot`; the field name does not denote a separate local storage bank.
Parameter homes come from `FunctionMetadata::parameter_slots`, never a prefix
assumption or a debug `is_parameter` flag. Full semantic execution facts remain
separate from debug names and copied representation layouts.

MIR computes program liveness and heap roots from execution uses, not lexical
visibility. At each instruction and terminator, an inspectable binding must be
in scope and definitely initialized. Resolve shadowing **before** checking
availability: an unavailable inner variable never reveals an outer namesake.
This also applies to parameters and captures.

Compact maps bindings to physical bank locations over half-open PC ranges.
Each body uses its own admitted [watch records](bytecode/encoding.md#optional-sections),
including in independently supplied bytecode and across reloads. An empty list
leaves source positions usable. Never read a slot after its binding's lifetime
or infer a value from residual bytes.

At suspension, Compact verification derives program and additional watch
demand separately, without source text.
`Debug` and `None` can retain references solely for inspection, including a
hidden outer binding needed again after an inner scope ends. An omitted watch
adds no retention. These facts do not replace running-frame GC roots.

Nonoverlapping scalar lifetimes may reuse storage. Public `ExecutionFrame::read_slot` and
`write_slot` reject access outside a reused logical lifetime, and `jump_to` cannot
manufacture a later binding from an earlier alias's initialized bytes. A completed
definition is readable at its defining PC once the owning operation publishes
success, before successor-PC preparation. Failed operations do not publish it.
See [public frame restrictions](execution.md#public-frame-access).

The debugger may show a value as unavailable when:

- the variable is out of live range
- the value has been optimized away by an allowed execution tier
- the value is ephemeral and cannot be inspected safely
- host policy hides the value
- the module epoch metadata is unavailable

## Static inspection

Runtime diagnostic snapshots can distinguish Uninitialized, Initializing, Ready
and Failed cells without running an initializer. Inspection, expansion and watches
must not force a cold static or retry a Failed one. Ready-only runtime reads/writes
likewise do not execute initialization; ownership, access and candidate-session
restrictions remain in force. A raw Value obtained for inspection must be rooted
if retained across collection. See [cell ownership](runtime.md#persistent-static-cells)
and [retained failure diagnostics](failure-semantics.md#static-initialization-failures).

This runtime snapshot contract does not add a static-name watch evaluator, a new
static-scope UI or a force/reset command. A source static read is effectful, not
an ordinary pure watch read merely because its result is discarded.

Lazy initializer execution uses ordinary script frames and observers. Its frame
and source metadata belong to the fixed recipe's generation, which may be older
than the accessing frame after reload. Inspection must not relabel that frame with
the latest epoch. The caller remains at the accessing instruction until the
initializer completes. Debugger observation is not permission to park an owned
async execution while an initializer is active.

## Value Inspection

The value inspector supports:

- primitive values
- `()`
- strings
- arrays
- tuples
- structs
- enums and active variants
- trait/interface values
- closures as opaque values with optional metadata
- host handles as opaque values unless host policy exposes metadata

Value expansion must respect reflection and installed interface contracts.
Debugger inspection must not become an unrestricted reflection backdoor.
Displaying a Host handle or its declared metadata does not invoke a getter or
permit reading Rust storage. Host callbacks are not implicit watch operations.

## Watch Expressions

Watch expressions are evaluated in a selected frame.

The baseline watch evaluator is read-only.
It supports:

- local and parameter reads
- field reads allowed by language and host policy
- index reads
- pure builtin operations
- pure method calls only when explicitly marked safe for debug evaluation

The evaluator rejects:

- assignment, including Host field writes
- host calls outside supported debug evaluation
- allocation-heavy operations beyond resource limits
- suspension
- operations requiring unavailable frame-scoped host borrows

## Evaluate Expression

Evaluate Expression is an optional host tooling feature.

When enabled, it uses the same evaluator as watch expressions but may allow a larger expression subset according to host policy.
Side-effecting evaluation is disabled by default.
If an embedding enables side effects, they must run through ordinary installed interfaces, Host field and method contracts, cancellation and execution storage limits.

## Trap and Exception Breakpoints

The debugger can pause on:

- script traps
- runtime type errors
- bytecode verification failures during load
- rejected interface access
- resource limit failures
- host call failures
- reload validation failures

Engine invariant violations are reported according to embedding policy.
They are not ordinary script exceptions.

## Hot Reload

Debugger state is epoch-aware.

Rules:

- existing frames keep their original module epoch and source map
- fresh root calls may select the latest published epoch; nested calls, retained
  executable values and static initializer recipes keep their selected generation
- source breakpoints are re-resolved after reload
- unresolved breakpoints remain pending
- removed or unmappable breakpoints are reported as unbound
- old source maps remain reachable while old frames need them
- watch expressions compile against the selected frame's epoch

Reload failure must not corrupt debugger state.

## JIT Interaction

The baseline debugger is interpreter-first.

When a debug session attaches, the runtime may:

- disable JIT for debugged modules
- fall back to interpreter for functions with active breakpoints
- continue running non-debugged modules through JIT
- allow JIT execution only at declared safe debug points

JIT code may participate in debugging only when it provides:

- line tables
- source span mapping
- stack maps
- live value location metadata
- safe debug point traps or callbacks
- fallback to interpreter when debug metadata is insufficient

The current Cranelift subset has no execution-observer callbacks. An attached
observer forces pre-entry interpreter fallback even when descriptor flags claim
complete debug metadata. Native debugger participation requires actual callbacks,
not flags alone. Arbitrary native instruction debugging is outside the baseline.

## Host Tooling Boundary

The host chooses whether to attach a debugger. Breakpoints, stepping and inspection
use ordinary runtime validation without a separate permission matrix. Inspecting
host values respects declared metadata, member visibility and valid lifetimes.
Expression evaluation retains its supported read-only semantics; this change does
not add side-effecting evaluation or native observer support.

## Debug Metadata Requirements

Bytecode and artifacts must preserve enough metadata for:

- source span mapping
- line breakpoint resolution
- safe debug point mapping
- local and parameter names
- live ranges
- frame layouts
- captured variable layouts
- function names and module names
- module epoch identity
- value formatting metadata

Debug metadata may be stripped only when the module is not intended to be debugged.
If debug metadata is stripped, breakpoints and variable inspection are unavailable for that artifact.
Local live ranges use instruction offsets with an inclusive start and exclusive
end, with an explicit logical `slot` and source `binding` identity. A source
binding starts after its initializing commit (a `Move` or selected direct producer);
parameters start at function entry. IR records lexical scope identity at each
instruction and terminator. Bytecode lowering emits disjoint ranges when control-flow emission
leaves and reenters a scope. The verifier checks scope ownership and range bounds;
the debugger queries these program points rather than inferring visibility from
source spans. Compiler selection rewrites these ranges and debug points to final
PCs; optional debug records do not choose the actual failure origin. Mandatory
`origins` and `instruction_origins` survive stripping and independently select that
origin when several MIR points map to one instruction.

## Debug Adapter Boundary

The runtime exposes a debugger control surface.
IDE protocols are adapters.

An IntelliJ plugin or DAP adapter owns:

- IDE protocol messages
- source file presentation
- breakpoint UI state
- variable tree rendering
- watch expression UI
- user-facing session lifecycle

The adapter must not define language semantics.

The current VM exposes this boundary as `DebugProtocolAdapter`.
Adapters send `DebugAdapterRequest` values such as `Attach`, `SetBreakpoint`, `Continue`, `Pause`, stepping requests, `RunToCursor`, `EvaluateWatch`, and `FlushEvents`.
They receive `DebugAdapterResponse` values for request results and `DebugAdapterEvent` values for attachment, breakpoint, continue, pause-request, breakpoint-resolution, and pause notifications.
Tool-specific transports, message ids, and DAP or IDE object models remain outside the VM.

## Acceptance Criteria

Debugger support is complete when:

- a host can attach a debug session to a runtime isolate
- source breakpoints resolve to safe debug points
- continue, pause, stop, step into, step over, step out, and run to cursor work in the interpreter
- call stacks expose module epoch, function, source span, and frame identity
- locals, parameters, captured bindings, `self`, arrays, structs, enums, and interface values can be inspected according to policy
- Host handles respect declared metadata and installed access contracts
- read-only watch expressions work in selected frames
- trap and host failure breakpoints pause execution
- hot reload re-resolves breakpoints and preserves old-frame source maps
- debug sessions can force interpreter fallback when JIT metadata is insufficient


## Adapter boundary

Kagari exposes debugger control through the Runtime debugger protocol boundary, not through script-visible APIs.
IDE integrations, DAP servers, and host tools should translate their own protocol messages into `DebugAdapterRequest` values and forward emitted `DebugAdapterEvent` values back to the tool.

### Session Flow

1. Create a Runtime and attach a DebugSession.
2. Create a `DebugProtocolAdapter` with an event sink.
3. Send `DebugAdapterRequest::Attach`.
4. Send breakpoint, stepping, pause, continue, run-to-cursor, or watch-evaluation requests.
5. Execute the module through that Runtime.
6. Call `FlushEvents` or `flush_events` after execution steps to deliver resolved breakpoint and pause events to the host tool.

The adapter boundary owns protocol translation only.
Runtime semantics remain in the parser, checker, bytecode verifier, VM, runtime security checks, and debug session hooks.

### Supported Requests

- `Attach`
- `SetBreakpoint`
- `Continue`
- `Pause`
- `StepInto`
- `StepOver`
- `StepOut`
- `RunToCursor`
- `EvaluateWatch`
- `FlushEvents`

### Events

Adapters receive:

- session attachment
- breakpoint creation
- breakpoint resolution to safe debug points
- continue and pause requests
- pause events with inspected frames

Pause events carry debugger frame ids, module ids, module epochs, function ids, source spans, instruction offsets, and visible bindings.
Watch evaluation uses those debugger frame ids and remains subject to declared visibility and valid runtime handles.

### Policy

The host chooses whether to attach a debugger. No runtime permission bits are required.
Host-owned values are inspectable only when the runtime debug visibility policy exposes them.
JIT execution may fall back to the interpreter when active debug sessions require metadata that the compiled artifact cannot provide.

### Adapter Responsibilities

An IDE or DAP adapter is responsible for:

- converting IDE protocol requests into Kagari debug adapter requests
- mapping Kagari events back to IDE protocol events
- presenting source files and variable trees
- preserving user breakpoint UI state
- owning transport, message ids, and client-specific lifecycle

The adapter must not add script-visible debugger functions or reinterpret Kagari execution behavior.
