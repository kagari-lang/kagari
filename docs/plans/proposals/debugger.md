# Interactive Debugger Architecture (`D01`–`D04`)

## Status and links

- **Status:** Converged Codex-audited proposal (**`D01`–`D02`** ready for
  two-phase implementation; **`D03`** Tier 2 expression compiler and **`D04`**
  mixed native JIT coexistence explicitly deferred).
- **Authoritative current contracts:**
  [Runtime observation and watches](../../spec/debugger.md),
  [Execution](../../spec/execution.md),
  [Bytecode encoding](../../spec/bytecode/encoding.md),
  [Artifacts](../../spec/artifacts.md),
  [Error reporting](../../spec/error-reporting.md),
  [Host interop](../../spec/host-interop.md),
  [Module activation](../../spec/module-activation.md),
  [Embedding API](../../spec/embedding-api.md),
  [Architecture](../../architecture.md).
- **Related plans:** [Roadmap](../../implementation-roadmap.md#other-queued-designs),
  [GC, heap and collections](gc-heap-and-collections.md),
  [REPL](repl.md), [Reflection](reflection.md).

## Goal and non-goals

Deliver a Java JDWP / IntelliJ-grade interactive debugger for Kagari (local
`stdio` launch, opt-in loopback TCP attach, breakpoints, conditional
breakpoints, hit counts, logpoints, trap stops, stepping across synchronous
Host reentry, async task stacks, private Script inspection, verified variable
editing, and hot-reload source fidelity) while preserving Kagari's single-actor
ownership (`Runtime: Send`, not `Sync`), zero-overhead disabled execution,
precise GC, Host borrow safety and zero-trust Compact boundaries.

### Non-goals

- Do **not** let the DAP transport thread borrow `Vm`, `GcHeap`, `HostAccess`,
  `Scratch` or raw `GcSlot`s, or call `std::process::exit` on an embedding host.
- Do **not** maintain two handwritten opcode interpreters, mutate shared
  `CodeLease` / `JitImage` dispatch tables across actors, or promise
  mid-function JIT-to-interpreter deoptimization.
- Do **not** invoke arbitrary Script code (`reenter_export`, `.to_entries()`,
  custom iterators, `Debug` formatters), cold static initializers, or
  unauthorized Host getters during debugger inspection or Tier 1 evaluation.
- Do **not** let descriptive `DebugLocal.mutable` metadata alone authorize
  arbitrary frame writes, silently mutate temporary copies of flattened
  `value struct` locals, or enable `execution-cancellation` globally in default
  CLI builds.
- Do **not** bundle Tier 2 dynamic expression compilation (`D03`) or per-actor
  mixed JIT coexistence (`D04`) into `D01`–`D02`.

## Key decisions and invariants

### 1. Acyclic crate graph (`kagari-dap`) and feature gates

Introduce a standalone `crates/kagari-dap` adapter crate shared by both the
SDK (`EngineBuilder::with_debug_server`) and CLI (`kg dap` / `kg debug`),
avoiding a circular SDK -> CLI dependency. DAP uses its own `Content-Length`
framed request/response/event schema (not JSON-RPC) with integer wire IDs
mapped inside `kagari-dap`.

```mermaid
flowchart TD
    IDE["IDE / DAP Client"]
    DAP["kagari-dap<br/>DAP framing, stdio & TCP, wire ID maps"]
    SDK["kagari SDK<br/>EngineBuilder, Debuggable policy, source catalog"]
    CLI["kagari-cli<br/>kg dap / kg debug, output isolation"]
    EP["Runtime DebugEndpoint<br/>Bounded commands/events + wakeup"]
    VM["Actor-local Vm::DebugController"]
    FAST["Fast dispatch / normal JIT & ARM64"]
    DBG["Instrumented interpreter + StopLoop"]

    IDE <--> DAP
    SDK -. "feature: debug-server" .-> DAP
    CLI --> DAP
    CLI --> SDK
    SDK --> EP
    CLI --> EP
    DAP <--> EP
    EP <--> VM
    VM --> FAST
    VM --> DBG
```

- **Feature graph** (verified in `scripts/check_features.py`):
  `kagari-runtime/debugger`, `kagari/debugger = ["kagari-runtime/debugger"]`,
  `kagari/debug-server = ["debugger", "dep:kagari-dap"]` (non-Wasm targets).
  `kagari-dap` depends only on `kagari-runtime` (`features = ["debugger"]`)
  plus `serde`/`serde_json` — never `kagari`, `kagari-cli`, `kagari-compiler`
  or `kagari-stdlib`. Keep minimal SDK, Web and Runtime-all-features builds
  free of DAP and compiler dependencies.
- **stdio & TCP boundaries:** `kg dap` reserves `stdout` exclusively for DAP
  framing (routing Script output to DAP `output` events via Std output
  bindings, never reading Script stdin from the DAP stream). Embedded TCP
  attach is disabled by default, loopback-bound by default, enforces bounded
  queues/payloads, and binds **one selected actor per DAP session** so
  `all_threads_stopped: true` is exact.

### 2. Actor-level `DebugController` and three operating states

- **Own at `Vm`, preserve `drive_observed`:** attach optional `DebugController`
  to [`Vm`](../../../crates/kagari-runtime/src/vm.rs) so every `Execution` path
  is covered uniformly — typed/dynamic sync `call`, `run_entry`, scoped Host
  invocations, Host/Script/Join async tasks, endpoint result conversions,
  synchronous Host reentry (`vm/reentry.rs`) and cold static initializers
  (`vm/statics.rs`) — while keeping `Runtime::drive_observed` intact as an
  independent lightweight observer API.
- **Borrow-safe in-place pause (`StopLoop`):** pause synchronously on the
  executing host thread without unwinding Rust frames, releasing outer Host
  borrow reservations, or parking/yielding. Static initializers may pause
  synchronously (never park; distinguish resumed caller static-access PCs from
  new dynamic visits; keep static cells read-only: Uninitialized /
  Initializing / Ready / Failed). Wake the stop wait from commands, effective
  `Execution::cancel` / Watchdog tokens, disconnect, or endpoint shutdown
  without timeout polling.
- **Single-source specialized dispatch (`interpret<const INSTRUMENTED: bool>`):**
  compile one authoritative opcode loop into a clean fast path and an
  instrumented path, leaving ARM64 [`segment.s`](../../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
  unchanged for fast dispatch and bypassed when instrumented. Distinguish three
  actor operating states:
  1. **Disabled:** existing fast interpreter, ARM64 segment and normal JIT/AOT;
     zero breakpoint/pause checks inside the loop.
  2. **Listening** (explicit host opt-in for live attach): debugger-aware
     interpreted execution so an already-running zero-poll loop can respond to
     asynchronous `Pause` and late attach.
  3. **Attached:** instrumented interpreter with sparse per-exact-body
     `(image_id, body_index)` `BreakpointIndex`, full `RootSite::All`
     publication, pending-control checks and dynamic occurrence tracking (so
     `Continue` runs the stopped instruction once while the next loop iteration
     or recursive call still hits).
- **Trap breakpoints:** pause before `Reentry` cleanup, `fail_initializers` or
  scheduler result retirement when a valid published frame exists; continuing
  propagates the original `Fault` without retrying committed effects.

### 3. Three distinct value contracts: read, edit and retain

Separate three operations that carry different safety invariants:

| Operation | Authority & lifetime | Required checks |
| --- | --- | --- |
| **Borrowed live inspection** | Stop-scoped `InspectHandle` (live frame binding, registered `Root`, parked coordinate, flattened read-only snapshot, scoped Host path, detached scalar); invalidated on resume/detach/cancel | Verified internal layouts (`StructFieldLayout` / `EnumVariantLayout` already carry private Script field names and variant names — no new reflection section needed; host-authorized read-only private Script access); `SlotType::Cell` preserved as a prepared debugger descriptor; live scoped `Host` handles resolved per request via checked `HostAccess` without parking (`<unavailable: borrowed>` on exclusive conflict); **explicit host authorization** required before invoking any Host field getter (never run automatically on hover/conditions/logpoints). |
| **Editable live storage (`setVariable`)** | Verified editable home + `DebugLocal.mutable` as an additional restriction (never trusting descriptive F6 `mutable` alone); top active frame first | Preserve binding writeability and `readonly` view permissions; reuse existing `heap.rs` / `heap/arrays.rs` / `vm/closures.rs` commit paths, write barriers, `reject_host_storage` (struct/array/static) and `check_parkable(..., false)` (ref Cells); invalidate affected child handles on ref replacement. **Read-only in D01:** flattened `value struct` locals, tuples, enums, Host fields/handles, parked frames, static cells and trap frames. |
| **Retainable values (`WatchValue` / `ParkedChain`)** | Escaping owned roots / suspended continuations | Keep `check_parkable(..., true)` intact; never store scoped Host handles in escaping roots. |

- **Critical D02 GC invariant (parked inspection during a live stop):**
  never call `Vm::watch_parked` unchanged while another task is paused in live
  banks (it polls GC with `&[]`). Route parked inspection through the **active
  `Execution`** so any materialization poll traces both running and parked
  roots.
- **Metadata & embedded images:** compiler [`compact_emit/debug.rs`](../../../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs)
  already resolves lexical shadowing winners. Propagate `LocalKind` and
  `mutable` from Sema `BindingFacts` through MIR into F6 `Watch` records
  (`kind:b mutable:flag depth:u`, updating `encoding.md` first). All eight
  checked-in Core/Std `.kbc` images contain **0 Watch records**, so extending
  Watch entries requires no routine embedded-image regeneration.
- **Collections:** paginate intrinsic arrays with bounded response/root/handle
  budgets. Show raw verified fields for Script structs; defer logical
  `Std::Vec`/`HashMap`/`HashSet` pretty-printers until a non-executing provider
  contract exists (avoiding Topic 2 storage coupling).

### 4. Phase 7 admission, source catalog, async threads and hot reload

- **Admission & optimization:** `kg debug`, `kg dap` and
  `EngineBuilder::with_debug_server` select `ArtifactInput::debuggable()` by
  default **and** select `OptLevel::Debug` for debugger source launches
  (preserving arithmetic overflow policy; `OptLevel::Release` emits no watches).
  Keep executable and diagnostic cache identities separate.
- **Lazy origins & source catalog:** add an explicit cancellable debugger
  origin-resolution API over both eager and Phase 7 `Origins::Lazy` symbols
  (keeping `DebugPoint::site()` lightweight). F6 stores byte spans, not line
  tables, and `admit()` currently discards source tails — retain a validated
  debugger source catalog in SDK/CLI without treating artifact URIs as host
  filesystem permissions. Source-free `.kbc` supports instruction stepping,
  traps and available locals.
- **Async threads & stepping:** derive DAP threads from checked actor + sync
  execution ID + scheduler `TaskId` (covering active, Waiting/`ParkedChain`,
  Cold, Endpoint, Pair; retiring on terminal). Track `StepInto`/`StepOver`/
  `StepOut` via debugger-only activation IDs (preserving 24-byte `CallFrame`)
  across recursion, Host reentry and `await`.
- **Hot reload:** publication may occur on another host thread while paused;
  **adoption never occurs inside `StopLoop`**. Re-resolve logical source
  breakpoints on adoption and retained-body entry; serve exact retired sources
  via session-scoped `sourceReference` without pinning full obsolete code
  images. Preserve eager/Debuggable metadata on patches without upgrading
  previously prepared `Execution`-only frames in place.

### 5. Tier 1 and deferred Tier 2 evaluation

- **Tier 1 in `D01`–`D02` (compiler-independent):** parse a restricted
  expression AST on breakpoint install and evaluate locally on the paused
  thread (identifiers, checked `.field`/`[index]`/`.len()`, primitive literals,
  short-circuit booleans, body-policy scalar arithmetic, comparisons,
  conditional breakpoints, hit counts, logpoint interpolation). Never invoke
  Script operators/methods, cold statics or ordinary Host getters; evaluate in
  deterministic order (`match -> hit count -> hit condition -> condition ->
  logpoint or stop`) and stop with a diagnostic on condition errors by default.
- **Deferred `D03` (Tier 2 full expression compiler):** shares `SnippetCompiler`
  with [REPL](repl.md) above Runtime; deferred until lexical/generic recovery,
  read-only side-effect enforcement (a Watchdog alone cannot roll back
  mutations or Host effects), nested debugger suppression and fault isolation
  are designed together.
- **Deferred `D04` (per-actor exact-body JIT coexistence):** builds on existing
  `BodyId` exclusion hooks (`vm/jit.rs`) once Topic 2 GC and Topic 3 JIT settle;
  `D01`–`D02` run debugger-enabled actors in the instrumented interpreter.

## Remaining steps and acceptance

Implement **`D01` -> `D02`** in reviewable commits, updating owning specs
(`spec/debugger.md`, `spec/bytecode/encoding.md`, `spec/embedding-api.md`)
before changing behavior. Keep `D03` and `D04` deferred.

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **D01.1 · Metadata & origins** | Sema `BindingFacts` -> MIR -> F6 Watch (`kind`, `mutable`, `depth`); preserve `SlotType::Cell` prepared descriptors; verified editable-home authority; cancellable eager+lazy exact-origin lookup; diagnostic vs executable cache keys. | Source-free round trips, malformed diagnostics, lexical shadowing, Cell preparation, deferred origins (without restoring Watch on `Execution`), and independent patch metadata tests pass. |
| **D01.2 · Actor control & dual dispatch** | `Vm::DebugController` across all 10 execution paths (preserving `drive_observed`); `interpret<const INSTRUMENTED: bool>` keeping fast x64/ARM64 clean; `Disabled`/`Listening`/`Attached`; borrow-safe `StopLoop`, cancellation/Watchdog wakeup, reentry & static-init pause. | Reentry, static-init pause/cancel, loop revisit vs static-access resume, disconnect with full output queue, and two-actor isolation tests pass; measure feature-off vs actor-disabled x64 code shape & ARM64 fast segment. |
| **D01.3 · Inspection & editing** | Stop-scoped `InspectHandle`; private Script field inspection via `StructFieldLayout` (explicit policy); Cell & supported enum decoding; live non-retaining scoped Host inspection with explicit getter authorization; read-only flattened `value struct`s; verified v1 `setVariable` + write barriers; pagination & root budgets. | Scoped Host readable vs exclusive-loan `<unavailable: borrowed>`, revoked Host proxy, forged mutable Watch rejection, flattened value edit rejection, old->young write-barrier survival and stale-handle rejection pass. |
| **D01.4 · Stepping, traps & Tier 1** | Activation-aware `StepInto`/`StepOver`/`StepOut` (24 B `CallFrame` intact); pre-unwind trap breakpoints; Tier 1 evaluator, conditional breakpoints, hit counts, logpoints and `RunToCursor`. | Recursive `StepOver`, reentry step, unrelated-branch breakpoint isolation, condition-error stop, and zero Runtime dependency on DAP/compiler/Std pass. |
| **D02.1 · `kagari-dap` crate** | Standalone DAP crate (`Content-Length` framing, capabilities, integer wire ID maps, stdio & loopback TCP transports, request/queue budgets, shutdown/detach). | In-memory protocol transcript tests and `check_features.py` isolation (minimal SDK, `debugger`, `debug-server`, Web, Runtime) pass. |
| **D02.2 · SDK & CLI integration** | Optional `kagari/{debugger,debug-server}`, `EngineBuilder::with_debug_server`, default `Debuggable` + `OptLevel::Debug` launch policy, validated source catalog, `kg dap` / `kg debug` with isolated stdio output. | Launch & loopback TCP attach tests pass; artifact URIs never read arbitrary host paths; `Execution`-only vs `Debuggable` vs `Release` capabilities verified. |
| **D02.3 · Async threads & reload** | Active + parked task threads (`TaskId`/sync ID), step preservation across `await`, **active-`Execution` parked inspection** (forced-GC safe), reload breakpoint re-resolution without mid-stop adoption, session `sourceReference` catalog. | Forced GC while inspecting parked aggregate from a live stop, await resume without repeated operand effects, and live reload while stopped pass. |
| **D02.4 · Editor & acceptance** | VS Code `package.json` launch/attach wiring, loopback TCP & source-free smoke tests, 8-configuration performance matrix, plus local `check_structure.py`, `check_docs.py`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`. | All mandatory adversarial scenarios and performance gates below pass; promote shipped contracts to `spec/debugger.md` and `architecture.md`. |

### Mandatory adversarial scenarios and performance gates

Use deterministic channels, barriers and execution handshakes for concurrency
tests (real loopback sockets only for transport integration):

- **Execution & lifecycle:** pause inside Host reentry (outer continuation
  untouched until Continue); pause inside cold static initializer (cell stays
  `Initializing`, no park, single commit) and cancel while paused there; loop
  PC revisit stops again while resumed static-access PC does not double-hit;
  disconnect with saturated output queue still wakes and detaches; two actors
  sharing code keep independent debugger policies; reload while stopped keeps
  active frame on its selected revision until adoption.
- **Inspection, Host & GC:** scoped Host readable under no conflicting loan vs
  `<unavailable: borrowed>` under exclusive loan (never invoking callback under
  conflict); revoked durable Host proxy reported unavailable; forged mutable
  Watch cannot authorize unsupported writes; flattened `value struct` edit
  rejected with unchanged program value; old-object ref write preserves young
  child via existing write barrier; forced GC while inspecting a parked
  aggregate from a live stop preserves both running and parked roots.
- **Stepping, admission & source:** await resume never repeats operand effects;
  recursive `StepOver` returns to originating activation; unrelated branch
  breakpoint does not consume selected task's step; `Execution`-only Debug
  artifact resolves lazy origins with unavailable watches; `Debuggable` Release
  artifact fabricates no locals; absent/changed source never substitutes
  mismatched disk text.
- **Performance matrix (8 configurations measured separately):** (1) debugger
  feature disabled, (2) feature compiled in with actor disabled (inspect x64
  code shape and verify ARM64 fast segment retained), (3) Listening, (4)
  Attached with 0 breakpoints, (5) sparse breakpoints, (6) active stepping, (7)
  conditions & logpoints, (8) inspection & large-array pagination.
