# Runtime observation and watches

The [Runtime API](../../crates/kagari-runtime/src/api/runtime/debug.rs)
can observe a drive and inspect a task parked at an await. Neither operation
creates a debugger stop. Interactive control is a separate, opt-in API.

## Actor control

`Runtime::listen_debugger()` (Runtime feature `debugger`) selects one idle
actor and returns a `DebugEndpoint`. Disabled actors keep normal JIT/AOT and
fast interpreter dispatch. Only construction or an exclusive top-level idle
boundary with no active frames can enable listening. Listening disables JIT,
AOT entry and the ARM64 fast segment on this actor, including reentry and
private branches. Attach and detach can then change control state during a
call without changing dispatch. Detach resumes into Listening. Closing the
endpoint releases a stop; never switch an active stack to native execution.

The endpoint exchanges bounded owned messages only. Pause stops before a
verified instruction. Breakpoints are keyed by image, body and executable
word PC. Continue admits that occurrence once: recursion and the next loop
visit are new occurrences, completing the same static access is not. A stop
blocks the actor's executing thread in place with all live banks published,
including during a synchronous Host loan or static initialization. It never
parks, unwinds, drives other tasks or adopts new code. Other threads may
publish. Commands, effective cancellation, watchdog, detach and endpoint
closure wake the wait without polling or depending on event queue capacity.
Invalidate the client's stop and report continuation if the attached actor
remains live. A disconnected client cannot resume or inspect an old stop.

Effective cancellation while stopped by `Runtime::listen_debugger()` unwinds
immediately at the current verified instruction boundary, before the stopped
instruction executes. Unlike `drive_observed`, this need not be a call or a
backward transfer. Runtime preserves memory safety and GC integrity, releases
Host borrows and `Guard` acquisitions on unwind, and leaves the actor safe to
reuse. Completed effects are not rolled back. The ordinary
[modification guarantees](failure-semantics.md#modification-guarantees) do not
make multi-field Script invariants transactional at such a stop: a pure Script
collection or user struct may expose only the stores completed so far.

Select `Debuggable` before loading an artifact for local inspection using
`ArtifactInput::debuggable()`. Ordinary artifact `Execution` retains checked
trap coordinates on demand but not Watch-only values. Observation cannot
upgrade an already prepared body: projection and suspension may have discarded
those values. Re-admit the original input for inspection. Tooling admission
also checks all local information before preparation.

## Observing a drive

`Runtime::drive_observed(&mut observer)` drives ready work to completion or
waiting under the ordinary [execution contract](execution.md). The callback
receives a borrowed [DebugPoint](../../crates/kagari-runtime/src/vm/debug.rs)
before an executable instruction. It returns `()`, not a decision to pause,
resume, skip or retry. The host chooses the observer on each drive. A callback
must not retain borrowed frame storage or reenter the borrowed actor.
Observation uses the interpreter for the drive, but only roots held by the
host report points. Private branches can run during the same drive without
invoking the observer. Native metadata alone does not supply callbacks. See [JIT control](embedding-api.md#jit-control).

- Borrow a `DebugTarget` with `Task::debug_target()` or
  `EntryTask::debug_target()`. `point.is_for(target)` distinguishes roots,
  even if two tasks execute the same body. A target cannot resume or cancel work.
- `frame_count()` and `site(depth)` describe the observed stack, innermost
  first at depth zero. Older frames still identify the call or await. The
  borrowed `DebugSite` carries image ID, epoch, function, body index, word PC
  and optional origin. Pair the body index with its image. `opcode()` reports
  the primary Compact operation before link-time specialization.
- `resolve_origin(depth, cancel)` requests the exact word PC's origin, including
  deferred `Execution` mappings. Cancellation is distinct from a missing origin
  and permits retry. The lightweight `site()` never triggers lazy decoding.
  Origin resolution does not recover watches or change admission.
- Use `location(depth)` for an owned location. Inspect the **selected body**,
  not the current disk file or a lookup by name in the newest image. An older
  frame can call a newer implementation: [call selection](module-activation.md#live-installations-and-call-selection)
  applies to ordinary inner calls as well as new root calls.

## Stepping

`Step::new(target, mode)` belongs to the caller. Feed subsequent points to
`step.observe(point)`. `Into` matches the next point for that root, `Over`
its first point with at most the recorded frame count, and `Out` its first
point with fewer frames. Only the first match returns `true`. Observations
of other roots do not consume it. A step can survive a wait between drives;
it neither guarantees another point nor stops execution on a match.

### Interactive stepping and traps

Interactive Into selects the next dynamic instruction on the selected
execution. Over skips descendants until the originating activation or its
caller runs; Out requires return to an ancestor. Recursion and synchronous
Host reentry create distinct activations. Await preserves identity across
drives. Another task can hit a breakpoint without consuming this step.
Run-to-cursor selects a temporary exact instruction on the chosen execution.
Continue consumes only the current occurrence. Run-to-cursor executes all
intervening effects; it is not DAP `goto` (changing the instruction pointer).
A return with no successor does not manufacture a stop.

When enabled, trap stops expose a published failing frame before reentry,
initializer or task cleanup. The stop is read-only. Continuing propagates
the original fault, without retrying an instruction or undoing effects.
Cancellation must release a stop, never trigger a second trap wait.

## Tier 1 evaluation

Parse restricted expressions before installing conditions and log templates.
Resolve initialized names, verified fields and intrinsic indexes in the
selected frame. Support primitive literals, intrinsic length, comparisons,
short-circuit booleans and scalar arithmetic under the selected body's
integer policy. Bound input, nesting, evaluation work and output. Reject
assignment, arbitrary calls, overloaded operators, static initialization,
Host getters and user formatting. Missing values and invalid operations are
errors, not false. Neither evaluation nor interpolation can modify a binding.

For each dynamic site match, increment its hit count, apply the hit filter,
then evaluate its boolean condition. A matching logpoint emits bounded
output instead of stopping. Replacing an unrelated source's breakpoint set
must not reset these counters. A condition or interpolation error stops with
a diagnostic. Log traffic must not prevent stop delivery or detach.

## Safe Debug Points

Observation refers to the final verified executable, not historical MIR
instructions. Compiler selection may combine a checked scalar computation
with its successful binding commit or a control-only comparison with its
branch. Preserve distinct required statement, call and loop binding states;
records may share a boundary only when those states agree. Runtime preparation
cannot silently fuse final boundaries. Recompilation need not preserve PCs,
observer ordinals or drive counts. Do not replay deleted micro-steps.

`None` and `Debug` preserve statement boundaries and inspectable local homes.
`Release` preserves fault, call, backtrace and cancellation origins but may
omit dead pure statements, redundant copies and forward jumps. Release source
builds emit no local watches: parameters, captures and locals are unavailable
by name in running and parked frames even if execution needs their values.
Retaining source or observing a drive does not undo optimization. Request
`Debug` for local inspection; stepping still sees surviving Release points.

Provenance does not prove that a path ran. For `if flag { y + 7 } else { y }`
in a loop, Release may prepare `7` before the loop guard. That preparation
belongs to the preheader. It cannot expose first-arm bindings. Checked
overflow still reports the addition's origin only when that arm executes.

## Variable inspection

Use `point.watch(depth, name)` during observation. Between drives, use
`runtime.parked_location(target, depth)` and `runtime.watch_parked(target,
depth, name)` for a real [parked chain](../../crates/kagari-runtime/src/vm/driver.rs).
For example, record a location, reach an unfinished await, inspect its
saved binding and drive again after wake. The parked location is unavailable
once the chain is gone. Foreign or inactive targets cannot expose another
actor's values. See the [facade scenario](../../crates/kagari-runtime/tests/compact_facade/inspection.rs).

A watch is a binding name, not an expression. Missing frames, unavailable
locals and uninitialized homes produce an unavailable
`WatchValue` (`ty()` is `None`); capture can also return an execution error.
`scalar<T>()` requires the exact type. `string_root()` and `indexed_root()`
can retain supported managed values independently. A root keeps an actor
lease, **not** a deep copy of mutable contents. Use the owning actor's
[checked access](reflection.md#access-control); a watch grants no access to
private fields or Rust storage. Capturing a proxy or an opaque graph does
not inspect Host authority or prolong a loan. Direct Host extraction through
a watch requires [transfer authority](host-interop.md#external-host-access-and-scope)
at extraction, even if the watch was captured before revocation.

MIR execution liveness is separate from lexical visibility. Only initialized,
in-scope bindings can be inspected. Shadowing must not reveal an outer value
when the inner one is unavailable. At runtime use only the body's admitted
[watch records](bytecode/encoding.md#optional-sections) at the current
half-open PC interval, including after reload and without source. Simultaneous
matches in different bank/slot homes are ambiguous, not a lexical ordering.
Never recover a binding from residual bytes in reused storage. Kind, declared
mutability and lexical depth are descriptive. Only an independent trusted
binding-to-home assignment for this exact verified body can establish editable
storage. A source compiler can supply this for dedicated, initialized mutable
homes. Independent artifact admission and edits carry no such authority.
A Cell home describes the cell and its payload type, not a value reference.
Never reinterpret a cell pointer as its contents.

At suspension verification derives execution and additional watch demand
separately. Debug and unoptimized code can retain references solely for
inspection, including an outer binding needed again after shadowing ends.
Omitted watches add no retention. This does not replace running-frame roots.

## Stopped frames and edits

A client addresses the exact stop, not an actor-global current frame. Inspect
only initialized admitted bindings, with depth zero the innermost frame.
Return owned summaries and opaque `InspectHandle`s. Resume, cancellation,
detach and closure invalidate the stop. Recheck every request, including
child access and replacement through aliases. Bound request and response
sizes, live handles and retained roots; page intrinsic arrays. A page never
requires traversing or materializing the entire collection. Advertise scope
sizes, reject oversized requests rather than silently truncating them and
permit reclamation of inspection handles without resuming execution. Expired
wire IDs cannot refer to new values. Reference replacement identifies its
source independently of child count and reports the committed value.

Use verified layouts and active enum tags, not Script methods, formatting,
iterators or reflection aliases. Reading private Script fields requires host
opt-in and never authorizes writing them. Read Cell payloads, not references
to the Cell object. Inspect live Host paths without retention and only with
fresh ownership, generation and loan checks. A conflicting exclusive loan
reports `<unavailable: borrowed>` without entering the getter. Host getters
require explicit host permission and an explicit inspection request. No
inspection extends a scoped loan, triggers static initialization or runs Script.

`setVariable` requires an authorized top-frame home, a mutable binding, an
exact supported value and live writable access through every path component.
Validate conversion, ownership, bounds and declared write permissions before
commit. Apply normal managed write barriers and invalidate affected handles.
Flattened value structs, tuples, enums, Host values and fields, static cells,
parked frames and fault stops are read-only. A rejected change leaves storage
unchanged. Observation alone never grants Host access.

## Static inspection

Observation must not initialize a cold [static](runtime.md#persistent-static-cells),
retry a failed one or treat a source static read as pure. Initializer frames
belong to the selected recipe's generation, which can precede the caller's.
The caller remains at the access until initialization completes. Inspection
does not permit parking an active initializer. There is no static-name watch,
force/reset command or static-scope UI. A future inspector must distinguish
uninitialized, initializing, ready and failed states without running code.

## Threads and parked inspection

One DAP session represents one actor. At a stop enumerate the active execution
as well as scheduler-owned tasks, including cold, waiting, endpoint and pair
states. A synchronous execution has a distinct identity; a scheduled task
keeps its identity and pending step across await. Exclude retired tasks and
reject foreign or stale coordinates. Waiting stacks expose saved frames and
read-only bindings. Other inactive states need not have a stack. Resume or
step only the active execution. Never repeat an await operand to inspect it.

During a live stop the executing actor services parked reads. Any allocation
must trace the published running banks **and** the registered parked chains.
Reacquire parked storage after collection. The between-drive empty-bank path
cannot be used. Inaccessible bindings remain unavailable.

## Publication and source references

A new publication cannot replace a stopped frame or change its breakpoints.
Adopt only at the ordinary outer boundary. Resolve logical source breakpoints
against exact adopted and retained bodies before their next relevant visit.
Keep word-PC breakpoints specific to their original image. An old closure or
waiting task can still execute a retired body and call adopted code inside it.

Use a session-local positive `sourceReference` for a captured revision rather
than substituting current disk text. Resolve `source` only from verified
snapshots, including retired sources, without retaining executable images.
Keep the selected revision's source available during a stop even under
publication pressure. Retired history may evict unused snapshots; never
advertise missing text as available. Reject unknown references. No source
match means no invented line or local.

## Adapter boundary

Tools own presentation and transport. A location is not a continuation;
an observed watch grants no permission to mutate a frame. Never transfer VM
borrows, Host access, scratch storage or raw heap slots across the endpoint.

`kagari-dap` serves one actor per session. DAP messages are UTF-8 JSON framed
by `Content-Length` in bytes and a blank CRLF line, not JSON-RPC. Negotiate
capabilities during initialize. Launch and attach use host-supplied targets;
no request authorizes an arbitrary file read. Use positive session-local
integer IDs, invalidate stop-local references on resume or replacement, and
reject stale or unknown IDs. A stopped event covers the entire actor, not
other actors in the installation. Unsupported requests fail explicitly.

Bound headers, payloads, outstanding messages and wire tables. A saturated
output queue must not strand a paused actor. EOF, framing errors, disconnect
and server shutdown release the session without exiting the process. TCP is
opt-in and restricted to loopback. Stdio dedicates both streams to DAP;
script output is an output event, not raw protocol bytes.
