# Interactive Debugger Architecture (`D01`–`D04`)

**Queued proposal, D01–D04.** The [current API](../../spec/debugger.md) observes
an interpreted drive and reads running or await-parked bindings. It cannot
stop a drive, edit variables or speak DAP. The commands, wire service,
controller, metadata extensions and JIT policy below are targets. The
[roadmap](../../implementation-roadmap.md#other-queued-designs) owns activation.

## 1. Goals & Target Experience (Java JDWP / IntelliJ Parity)

Target developer experience: debugging Kagari in VS Code, Zed, Neovim or
IntelliJ (via standard DAP) should feel like debugging Java/Kotlin in IntelliJ
IDEA—including **live remote attach**, **instant object tree inspection**,
**full-language expression evaluation**, **coroutines/async task stacks**,
**hot reload without losing source fidelity**, and **near-zero overhead on
non-breakpoint code**.

### Requirements for an interactive debugger

1. **Synchronous host-thread pause (preserving Rust call chains):**
   - At a safe debug point, the VM pauses *inside* the current synchronous call
     chain on the executing host thread, preserving the Rust stack, outer Host
     borrow scopes, GC roots and pinned `CodeLease` generations.
   - Example: `Host: begin_skill → Script: compute_damage → breakpoint →
     Host: apply_damage`. Pausing does not unwind the stack, replay earlier
     effects, or allow `apply_damage` to run before `Continue`.
   - Pausing stops only the executing actor's host thread, never the whole
     process; other actors/host threads continue normally.
2. **Launch & Java-style Remote Attach (explicit opt-in):**
   - **Launch mode (`kg debug` / `kg dap` over `stdio`):** IDE launches a script
     directly.
   - **Attach mode (`Engine::with_debug_server("127.0.0.1:5005")`):** explicitly
     enabled by the embedding host (disabled by default for security). IDEs can
     attach to a live game engine or server over TCP, set breakpoints, inspect
     live state, hot reload, and detach cleanly without restarting the host.
3. **Unattached cost and per-function JIT coexistence (D04):**
   - Measure unattached overhead against the same eligible baseline.
   - Allow eligible bodies without breakpoints to stay native when no
     other stop condition requires interpretation. Decide at actor entry
     selection, never by mutating a shared dispatch table (see [Section 5](#5-hot-reload-async-tasks--jit-coexistence)).
   - Inside the interpreter, a per-`BodyIndex` breakpoint table/bitset ensures
     the debug controller is entered only on a matching breakpoint PC, active
     step, trap breakpoint, or explicit pause flag—not on every opcode.
4. **Never bypass runtime safety:**
   - Inspection, `setVariable`, and expression evaluation strictly enforce
     Kagari typing, declared Host field/method access, scoped borrow rules,
     non-escaping Host storage isolation, and Watchdog cancellation.

## 2. Architecture & Crate Ownership

Protocol transport is strictly decoupled from VM control (mirroring Java's
`JVMTI ↔ JDWP ↔ IDE` separation and Kagari's LSP architecture):

```mermaid
flowchart TD
    IDE["IDE (VS Code / Zed / Neovim / IntelliJ DAP)"]
    Transport["DAP Transport Thread (stdio / TCP :5005)<br/>JSON-RPC, DAP IDs, source mapping"]
    Queues["Bounded Command / Event Channels + AtomicBool pause_flag"]
    Controller["Runtime DebugController (executing host thread)<br/>BreakpointIndex, StepState, StopState, stop-scoped roots"]
    VM["Compact VM / Cranelift dispatch_table<br/>GcHeap, Scratch, CodeLease, ParkedChain"]
    Eval["Tier 2 Expression Compiler (optional, kagari-compiler)<br/>Lexical-env compile -> ephemeral 1-fn CompactProgram"]

    IDE <--> Transport
    Transport <--> Queues
    Queues <--> Controller
    Controller <--> VM
    Controller -. "when compiler available" .-> Eval
```

| Owner | Responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari-bytecode` / `kagari-compiler` | Emit lexical-scope-ordered `DebugLocal` metadata (slot, bank, PC range, lexical depth, mutability) and verified statement/trap `Origin` tables | DAP types, transport sockets |
| `kagari-runtime` | `DebugController`, per-body `BreakpointIndex`, synchronous stop/wait loop, stop-scoped `InspectHandle` root table, `setVariable`, Tier 1 zero-compiler evaluator, `ParkedChain` task enumeration, `dispatch_table` JIT de-selection | DAP JSON-RPC, TCP/stdio I/O, `kagari-compiler` dependency |
| `kagari` (SDK) | Host-facing opt-in `DebugEndpoint` / `Engine::with_debug_server(...)`, Tier 2 full-expression compiler hook (binding paused frame lexical types to `kagari-compiler`), exact `SourcePackage` retrieval | Exposing raw GC slots or `Vm` borrows to transport threads |
| `kagari-cli` (or thin `kagari-dap` module) | DAP protocol adapter (`stdio` and `tcp`), `kg dap` / `kg debug` entrypoints, keeping script stdout/stderr strictly separate from stdio DAP framing | Defining VM stepping or GC rules |
| `editors/vscode` | Register `debuggers` contribution in `package.json` pointing to `kg dap` (launch + attach configs) | Heavy custom debugger logic in JS |

**Strict thread boundary:** the transport thread **never** borrows `Vm`,
`GcHeap`, or script values. `Actor` / `Runtime` stays `Send` (not `Sync`). Every
inspection response carries detached display data and opaque stop-scoped IDs.

## 3. Core Data Structures & Metadata Upgrades

### 3.1 Existing Foundation vs. Required Upgrades

Current [vm/debug.rs](../../../crates/kagari-runtime/src/vm/debug.rs) provides
`DebugPoint`, `DebugSite`, `Location`, `Step` and `watch(depth, name)`
inside a synchronous callback. D01 would address four gaps:

1. **Lexical shadowing & full local enumeration:**
   - Current [binding()](../../../crates/kagari-runtime/src/vm/debug.rs)
     declines simultaneous matches in distinct homes and cannot list all live locals
     in a frame.
   - **Upgrade:** extend `DebugLocal` with `scope_depth: u16`,
     `kind: LocalKind` (`Param | Local | Capture | Receiver`), and
     `mutable: bool`. `DebugPoint::locals(depth)` enumerates all live bindings
     at `frame.pc`, choosing the deepest active lexical scope when shadowing
     occurs (matching Java's `LocalVariableTable`).
2. **Fast per-body breakpoint table (`BreakpointIndex`):**
   - Each controller maintains a compact per-image, per-`BodyIndex` breakpoint
     structure (`has_breakpoints: bool` + sorted/hashed `pc -> BreakpointEntry`
     entries with optional `condition`, `hit_count`, `log_message`, `temporary`).
   - Source breakpoints are resolved per `(image_id, epoch, body_index, pc)`;
     unresolved breakpoints stay `Pending` and re-resolve automatically on new
     image publication.
3. **Stop-scoped inspection table (`StopState` & `InspectHandle`):**
   - Every stop allocates a monotonic `stop_id: u64`.
   - Expanding a complex value allocates an opaque
     `VariablesReference = (stop_id, handle_id)` backed by a stop-scoped
     `Vec<Root>` inside `StopState`:
     - `Struct` / `Tuple` / `Enum`: expand only through checked access.
       General variant and payload inspection depends on [RF2](reflection.md#rf2--owned-inspection-versus-live-access)
       or equivalent reviewed support. Missing descriptions stay unavailable.
     - `Array` / `Vec` / `HashMap` / `HashSet`: **indexed/paginated slices**
       (`start`, `count`, e.g., 100 items per page). Require bounded work
       and declared collection access, not private representation reads.
     - `Cell`: transparently displays the inner value (with type/mutability
       metadata) instead of an opaque internal cell wrapper.
     - `Interface`: show the declared trait. Concrete type and field
       inspection needs separate visibility and receiver evidence.
     - `Host` handle: expands **only** declared readable Host fields through the
       existing checked Host access path (respecting active borrow scopes;
       inaccessible/conflicting fields report `"<unavailable: borrowed>"`
       instead of deadlocking or panicking).
   - Exiting the stop (`Continue`, `Step`, `Detach`, `Cancel`, `Disconnect`)
     increments `stop_id` and drops the stop-scoped root vector immediately;
     stale IDE requests carrying an old `stop_id` fail cleanly without touching
     runtime state.
4. **Trap / exception breakpoint state:**
   - When `Fault` occurs (overflow, bounds or Host failure, not a returned
     `Err`) and trap breakpoints are enabled, `Execution` pauses **before
     unwinding the frame stack**, exposing the exact failing frame, `Location`,
     and locals. Continuing then propagates the original `Fault` normally (never
     retrying the failed instruction).

## 4. Stop, Inspect, Mutate (`setVariable`), Evaluate & Resume

### 4.1 Borrow-Safe Stop Loop

Never block inside a borrowed observer closure that holds frame/heap guards:

```text
reach safe debug point (breakpoint PC hit | active Step | pause_flag | trap)
  -> exit short dispatch borrows cleanly
  -> create StopState { stop_id, roots: Vec::new() }
  -> emit DebugEvent::Stopped { stop_id, reason, thread_id, all_threads_stopped: true }
  -> loop waiting on (command_rx, cancel_token, disconnect_flag):
       - StackTrace / Threads (active task + parked ParkedChain tasks)
       - Scopes / Variables (paginated lazy expansion via StopState handles)
       - SetVariable (checked mutation of mutable locals / struct / array / cell)
       - Evaluate (Tier 1 fast path or Tier 2 full Kagari compiler)
       - SetBreakpoints / SetExceptionBreakpoints (replace per-source set live)
       - Continue / StepInto / StepOver / StepOut / RunToCursor -> break(Resume)
       - Terminate / Cancel / Disconnect -> break(CancelOrDetach)
  -> drop StopState (invalidates handles & releases all stop-scoped GC roots)
  -> resume exact program point (consuming this occurrence without double-exec)
     OR propagate Fault::Cancelled / original Fault cleanly
```

### 4.2 Checked Variable Mutation (`setVariable`)

Supports Java-style live value editing while paused, with strict soundness:
- Allowed on: mutable locals (`var`), mutable captured `Cell` payloads, mutable
  struct fields and scalar/ref array elements reachable from the paused frame.
- Rejected on: immutable `val` bindings, non-writable/borrowed Host fields, type
  mismatches, or values that violate Host-storage isolation rules.
- Writes go through the exact same checked runtime commit paths as ordinary
  execution (preserving `reject_host_storage`, numeric range checks, and GC
  rooting).

### 4.3 Conditional Breakpoints, Logpoints & Two-Tier Expression Evaluation

- **Conditional breakpoints & logpoints:** evaluated **locally on the paused VM
  thread** before emitting `Stopped` to the IDE. False conditions resume
  immediately with zero IDE round-trip; logpoints format and emit an `Output`
  event without pausing.
- **Tier 1 — Built-in zero-compiler evaluator (works on source-free `.kbc`):**
  - Parses identifier lookup (lexical scope priority), chained `.field`,
    `[index]`, `.len()`, unary/binary scalar ops (`+`, `-`, `*`, `/`, `%`,
    `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`), and literals.
  - Target sub-10 µs and no allocation for scalar expressions; measure both.
    Require read-only operations without compiler dependencies. Do not call
    arbitrary getters, overloaded operators or cold static initializers.
- **Tier 2 — Full Kagari Expression Evaluator (IntelliJ-grade, when `kagari-compiler` is available):**
  - Shares the `SnippetCompiler` core in `kagari` (SDK) with the
    [interactive REPL](repl.md#34-reuse-by-debugger-tier-2-expression-evaluator),
    eliminating duplicated expression-synthesis logic.
  - Captures the paused frame's **exact lexical environment** (visible locals,
    captures, receiver, module imports and type parameters of that `CodeLease`).
  - Compiles the expression on the fly into an ephemeral 1-function
    `CompactProgram` taking captured paused-frame values as parameters, verifies
    and links it against the selected frame's retained environment, and
    executes it inside a
    **nested synchronous `Execution` frame** with:
    - an effective cooperative timeout. Do not offer unbounded evaluation
      without [execution cancellation](../../spec/execution.md#opt-in-execution-cancellation).
      A timer cannot preempt a blocking Host callback;
    - **Watch / Hover / Conditional Breakpoint policy:** defaults to read-only /
      side-effect-guarded mode (host-configurable; rejects mutating Host calls
      unless explicitly allowed);
    - **Debug Console (`repl`) policy:** allows full Kagari expressions,
      function/method calls, generics, and deliberate mutations under the
      actor's normal Host/borrow/GC rules.
  - Because evaluation runs in a nested frame on the paused thread, outer Rust
    host borrows remain protected and any trap in the evaluated expression is
    reported cleanly as an evaluation error without killing the debugged frame.

### 4.4 Disconnect, Cancellation & Lifecycle Rules

| Event | Behavior |
| --- | --- |
| **Explicit Detach** | Clear all breakpoints, drop `StopState`, remove actor-local entry overrides, resume execution cleanly. |
| **Unexpected TCP/stdio Disconnect** | Default for standalone CLI (`kg debug`): cancel via `Fault::Cancelled`. Default for embedded host Attach (`DebugServer`): **detach-and-continue** (configurable to cancel) so closing an IDE never crashes a live game server. |
| **DAP Terminate / Stop** | Signal cooperative cancellation (`Fault::Cancelled`); never `std::process::exit` an embedding host. |
| **Watchdog / Host Cancellation while Paused** | Wake the wait immediately, drop `StopState`, and unwind cleanly through `Fault::Cancelled`. |
| **No Hot Reload Inside Pause Loop** | Publication remains serialized at host top-level boundaries; pending reloads wait until the paused synchronous call chain finishes, then automatically re-resolve breakpoints on adoption. |

## 5. Hot Reload, Async Tasks & JIT Coexistence

### 5.1 Async Tasks as DAP Threads (IntelliJ Coroutines UX)

- Every live `TaskHandle` in the actor's scheduler exposes a stable numeric
  `thread_id` to DAP.
- When any task stops at a breakpoint/step:
  - The active task appears with its full live `Scratch.frames` call stack;
  - All other **parked `async` tasks** appear as inspectable DAP threads backed
    by their `ParkedChain` frames (showing exact `Await` source spans and live
    captured/local bindings!).
- Stepping (`stepInto`/`stepOver`/`stepOut`) stays strictly bound to the
  selected task's `ExecutionId`; another task hitting its own breakpoint pauses
  independently without consuming the first task's step request.

### 5.2 Hot Reload While Debugging (Stronger Than JVM HotSwap)

- When a new epoch is published between drives:
  - Pending and active source breakpoints re-resolve against the new
    `CodeLease` and emit DAP `breakpoint` changed events (updating verified line
    numbers immediately).
  - Any older retained frame still on the stack (or parked in a `Future`)
    uses its **exact retained source**, if available (DAP `sourceReference`
    when different from disk). Report unavailable source rather than
    substituting current bytes for a stripped or older frame.
  - Ordinary calls inside an old retained frame step seamlessly into the new
    epoch's code, matching
    [reload call selection](../../spec/module-activation.md#live-installations-and-call-selection).

### 5.3 Per-Actor, Per-Exact-Body JIT Coexistence (`D04`)

D04 would extend [JIT selection](../../spec/jit.md)
without mutating shared `CodeLease` dispatch tables across actors:

- **Eligibility is per-actor and per-exact-body `(lease_id, body_index)`:**
  - Shared `CodeLease` / `JitImage` state stays strictly immutable—never clear
    entries in a shared dispatch table (which would affect sibling actors and
    still miss retained older `v1` bodies).
  - When an actor has an active debugger session, calls to any `(lease_id,
    body_index)` carrying an active breakpoint—or when stepping/pausing is
    active—route to the interpreter at entry, while unattached actors and
    non-breakpoint bodies may continue running natively.
  - v1 does **not** promise mid-function JIT→Interpreter deoptimization;
    an already-entered native body needs a proven handoff at a supported
    boundary. A cancellation poll alone is not a debugger stop.

## 6. Fast Automated Testing Strategy (No Flaky UI Driving)

Mirrors the LSP testing pyramid—every protocol and concurrency edge case runs
deterministically in Rust in milliseconds:

1. **Layer 1 — In-memory DAP channel suite (`cargo test`):**
   - Drives the full DAP server over in-memory pipes/channels (zero sockets,
     zero `sleep`).
   - Deterministic handshake coverage: `launch` → `setBreakpoints` (replace
     semantics, pending/verified) → `stopped` → verify later script effects and
     outer Rust continuation have NOT run → `threads` (active + parked async
     tasks) → `stackTrace` → `scopes` → `variables` (shadowing, `Cell`,
     paginated arrays, Interface static+dynamic types, Host borrow conflicts) →
     `setVariable` → conditional breakpoint & logpoint → Tier 1 & Tier 2
     `evaluate` (read-only watch + side-effecting console + Watchdog timeout) →
     `stepInto`/`stepOver`/`stepOut` across recursion & Host reentry →
     `continue` (exact once-only effect) → trap breakpoint → cancel/disconnect
     races.
2. **Layer 2 — Loopback TCP Attach (`127.0.0.1:0`) suite:**
   - Spawns a real host thread driving an actor with `DebugServer`, attaches a
     TCP DAP client, sets breakpoints dynamically on a live loop, triggers hot
     reload across epochs, inspects retained-source `sourceReference`, detaches
     and verifies the host keeps running cleanly.
3. **Layer 3 — Thin IDE wiring smoke check:**
   - Verifies [editors/vscode/package.json](../../../editors/vscode/package.json)
     `debuggers` manifest and launches `kg dap` over stdio/TCP cleanly.

## 7. Phased Implementation Plan (`D01`–`D04`)

| Phase | Scope | Exit criteria |
| --- | --- | --- |
| **D01 — Interactive Kernel & Metadata** | Upgrade `DebugLocal` (lexical depth, `LocalKind`, `mutable`), frame local enumeration, per-body `BreakpointIndex`, borrow-safe synchronous `DebugController` pause loop, stop-scoped `InspectHandle` lazy/paginated expansion, `setVariable`, Trap breakpoints, Tier 1 zero-compiler evaluator | Full in-memory interactive pause/inspect/mutate/step/cancel/reentry/GC-root tests pass; zero `kagari-compiler` or DAP deps in `kagari-runtime` |
| **D02 — DAP Service (stdio + TCP Attach) & Async Threads** | Protocol-decoupled DAP server (`stdio` + `127.0.0.1:port` TCP), `kg dap` / `kg debug`, `Engine::with_debug_server`, parked `ParkedChain` async tasks mapped to DAP `Threads`, hot-reload breakpoint re-resolution + `SourcePackage` `sourceReference`, VS Code `package.json` wiring | Layer 1 + Layer 2 TCP attach/reload/disconnect tests pass; real VS Code launch & TCP attach verified |
| **D03 — Conditional Breakpoints, Logpoints & Tier 2 Expression Compiler** | VM-local conditional breakpoints / hit counts / logpoints; Tier 2 lexical-environment Kagari expression compiler running in nested Watchdog-guarded `Execution` frame (read-only Watch vs. full Console policy) | Full Kagari expressions (methods, generics, structs, closures) evaluate accurately at breakpoints; infinite-loop watch terminates cleanly via Watchdog without harming paused frame |
| **D04 — Per-Actor, Per-Exact-Body Cranelift JIT Coexistence** | Wire `DebugController` to the runtime's per-actor, per-exact-body `(lease_id, body_index)` native eligibility hook (keeping shared `CodeLease`/`JitImage` tables immutable), distinguishing next-entry interpreter redirection from limited pause/location visibility for an already-entered JIT frame (no mid-function deopt in v1) | Attached sessions run non-breakpoint bodies natively and redirect next entry of breakpoint/retained bodies into the interpreter without mutating shared images; detach restores full JIT eligibility |

### Validation Gates (Every Phase)

```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

Plus targeted crate tests (`kagari-runtime`, `kagari-compiler`, `kagari`,
`kagari-cli`), forced-GC stop-root tests, and strict-provenance Miri on runtime
debug-root/borrow boundary tests where `unsafe` is touched.

## 8. Reference Implementations

- **Java JPDA / JVMTI / JDWP:** protocol-VM separation, remote TCP attach,
  stop-scoped `ObjectReference` lazy inspection, `LocalVariableTable` lexical
  shadowing, on-demand per-method JIT de-selection.
- **IntelliJ IDEA / Kotlin Coroutines Debugger:** lexical-environment expression
  compilation for Watch/Evaluate, inspecting parked async continuations as
  first-class threads, exact retained-source presentation.
- **DAP Specification:** standard IDE wire protocol (`stdio` + `tcp`) targeting
  VS Code, Zed, Neovim and IntelliJ without per-IDE VM coupling.

After implementation, lasting contracts move into [spec/debugger.md](../../spec/debugger.md)
and [architecture.md](../../architecture.md), and this design document is retired.
