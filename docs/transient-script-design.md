# Transient Script Execution for Live-Ops and Targeted Actor Repair (`TS01`–`TS05`)

**Status:** queued design written on 2026-12-18; implementation not yet started.
The [roadmap](implementation-roadmap.md#transient-live-ops-scripts) owns activation.
Phase 1 (`TS01`–`TS04`, Option A) delivers source-compiled and precompiled
**Transient Overlay KBC** execution against live `SharedProgram` installations
without waiting on incremental compilation. Phase 2 (`TS05`, Option B) adds a
`.kmeta` compiler symbol source once incremental build / `kg compile` metadata lands,
with zero changes to the runtime overlay contract.

## 1. Motivation and Operational Context

Long-lived game servers keep mutable per-player and per-zone state inside
isolated Kagari `Runtime` actors sharing one `SharedProgram`. During live
operations, engineers routinely need to inspect or repair live in-memory state
on **one specific player** (or a targeted batch of affected players):

- Inspect a player's live struct fields, inventory, quest flags, or actor-local
  `static` tables without restarting the process or kicking the player offline.
- Repair corrupted player state after a bug (for example, unsticking a quest,
  granting a missing item, and calling an internal recalculation helper) even
  after a hot reload has already fixed the root cause for future players.
- Run either a quick ad-hoc `.kgr` script for 1–2 players or a precompiled
  overlay bytecode artifact fanned out efficiently across hundreds of players
  and multiple server processes.

### Why existing mechanisms do not cover this

| Dimension | Hot Reload ([reload.md](architecture/runtime/reload.md)) | Interactive REPL ([repl-design.md](repl-design.md)) | Transient Script (this design) |
| --- | --- | --- | --- |
| **Scope** | Advances the global `SharedProgram` publication epoch for all actors | Single dedicated developer session with accumulated cells | **Targeted:** executes only on explicitly selected `Runtime` actors; zero impact on other actors |
| **Lifetime** | Persistent replacement; retains cumulative demands and triggers JIT | Persistent session history and mutable top-level bindings | **Ephemeral:** run once (or across a target batch) and drop with zero leftover module or JIT state |
| **Entry point** | Replaces existing function bodies | Interactive top-level expressions | Supplies a temporary typed entry function that receives live `Root` / Host inputs and calls live business code |
| **Production fit** | Planned releases and permanent logic fixes | Local / dev console | Live-ops inspection and emergency data repair on source-free `.kapp` servers |

## 2. Deployment Model and Staged Convergence (Option A -> Option B)

A core architectural invariant of Kagari is that **runtime execution never
diverges between source-started and artifact-started servers**
([AGENTS.md](../AGENTS.md)). Every transient script—whether authored inline on
an intranet server or precompiled for a production server—flows through **one**
verified **Transient Overlay KBC** format at runtime.

| Server Startup Mode | Ad-hoc `.kgr` Source Workflow | Precompiled Overlay Bytecode Workflow |
| --- | --- | --- |
| **Intranet / Dev (source-backed)** | Server compiles `.kgr` against its `SourceSession` into Overlay KBC, links into `SharedProgram`, and runs (`prepare_transient`) | Ops/CI compiles `.kgr` into `.kpatch` bytes and sends bytes; server verifies, links, and runs (`link_transient_bytes`) |
| **Production (source-free `.kapp`)** | **Phase 1 (Option A):** GM/ops console or CLI accepts `.kgr` text, compiles it against the matching revision's source into a few KiB of Overlay KBC bytes, and pushes bytes to the target game server. **Phase 2 (Option B):** compiler accepts `.kmeta` instead of full source, enabling source-free GM tools (or opt-in compiler-enabled servers) without any `.kapp -> Sema` reverse bridge. | Ops/CI builds `.kpatch` once (auditable, signable) and fans out the same bytes across 1..N production servers and 1..M player actors |

### Why Option A avoids a throwaway `.kapp -> Sema` bridge

A stripped `.kapp` ([artifacts.md](spec/artifacts.md)) stores concrete runtime
layouts, statics, and monomorphized functions, not un-monomorphized generic
bodies or full module re-export scopes. Reverse-projecting a partial symbol
table out of `.kapp` would create a one-off, incomplete bridge that cannot
monomorphize new generic instantiations and would be discarded once incremental
builds introduce `.kmeta`.

Instead:

1. **Phase 1 (Option A, `TS01`–`TS04`):** Production `.kapp` servers stay
   compiler-free and only verify, link, and execute **Transient Overlay KBC**
   bytes. Compilation reuses the existing `SemanticDb` against the matching
   source revision (in-process on source-backed intranet servers, or in the
   GM/ops service / `kg patch build` CLI for production `.kapp` servers).
2. **Phase 2 (Option B, `TS05`):** When incremental compilation and `kg compile`
   produce `.kmeta` artifacts
   ([toolchain-and-frontend-architecture-review.md](toolchain-and-frontend-architecture-review.md)),
   the transient compiler gains a `.kmeta` symbol-provider input. The overlay
   wire format, Verifier, linker, and `Runtime` execution path require **zero
   changes**.

## 3. Architecture and Crate Ownership

```mermaid
flowchart TD
    Source["Transient .kgr snippet<br/>(optional bypass_visibility)"]
    BaseSrc["Phase 1: Base SourceSnapshot / SemanticDb<br/>(Intranet server or GM/CI node)"]
    BaseMeta["Phase 2 (deferred): Base .kmeta<br/>(From incremental build / kg compile)"]
    Compiler["kagari-compiler + kagari-sema<br/>Type-check, enforce transient rules,<br/>monomorphize new generic uses -> Overlay KBC"]
    Wire["Transient Overlay KBC (.kpatch bytes)<br/>Existing Compact v2 opcodes + base contract"]
    Verify["kagari-bytecode<br/>Independent VerifiedTransientOverlay"]
    Link["kagari-runtime<br/>SharedProgram::link_transient_bytes<br/>-> Arc&lt;TransientScript&gt; (TransientLease)"]
    Actor["kagari-runtime (Target Player Runtime)<br/>call_transient / call_transient_async<br/>VM interpreter for overlay -> live JIT for business calls"]

    Source --> Compiler
    BaseSrc --> Compiler
    BaseMeta -.-> Compiler
    Compiler --> Wire
    Wire --> Verify
    Verify --> Link
    Link --> Actor
```

| Crate | Owned Responsibility | Explicitly Forbidden |
| --- | --- | --- |
| `kagari-sema` | Opt-in `bypass_visibility` mode on checking a transient root file against base declarations; reject disallowed transient declarations (`static`, global `impl Trait`, escaping new nominal types) | Runtime execution or bytecode emission |
| `kagari-compiler` | Lower transient module + newly requested generic instantiations into a `TransientOverlay` referencing base `DefinitionId` / `ConcreteFunctionIdentity` / layout contracts | Mutating the base `SharedProgram` or emitting full program copies |
| `kagari-bytecode` | Wire encoding/decoding (`KPAT` / `ArtifactKind::TransientOverlay`) and independent `VerifiedTransientOverlay` verification over the existing Compact v2 ISA | Adding new VM opcodes or depending on source text |
| `kagari-runtime` | Lock-free-publication `TransientLease` linking against `ProgramImage`, cross-image VM dispatch (`frame.image != 0`), reload-compatibility validation, escaping transient-closure guard, cancellation & `RuntimeLimits` enforcement | Bumping `SharedProgram` publication epoch, triggering JIT compilation for transient bodies, or introducing a second VM loop |
| `kagari` (SDK) | `TransientOptions`, `TransientScript`, `TransientFunc<A, R>`, `TransientAsyncFunc<A, R>`, `SharedProgram` / `SourceSession` / `Runtime` entrypoints | Bypassing Verifier or duplicating `CallParameters`/`CallResult` codecs |
| `kagari-cli` | `kg patch build` offline compiler command producing `.kpatch` artifacts for GM/ops pipelines | Hosting runtime execution state |

## 4. Language Rules and Structural Boundaries

### Concrete Example

```kagari
// patch.kgr — compiled with bypass_visibility = true against the game project
use game::player::{Player, recalc_internal};
use game::quest::QuestState;

pub fn fix_player(player: Player, target_quest: i32) -> String {
    if player.internal_quest_flags == target_quest && player.quest_state == QuestState::Stuck {
        player.quest_state = QuestState::Active;
        player.inventory.add_item(1001, 1);
        recalc_internal(player);
        "repaired quest and granted item 1001"
    } else {
        "no change"
    }
}
```

### Allowed Capabilities

1. **Full static type safety:** Every field access, method call, enum match,
   checked arithmetic operation, and Host/Native call is checked by
   `kagari-sema` before any player actor is touched.
2. **Host-authorized visibility bypass (`bypass_visibility: bool`, default `false`):**
   - When `false`, the transient module obeys normal module visibility and can
     access only `pub` declarations and fields.
   - When `true`, `kagari-sema` suppresses visibility errors on items, struct
     fields, methods, and module-private `static` variables owned by the base
     program. All type, mutability (`val` vs `var`), ownership, and Host-access
     rules remain strictly enforced.
   - Because visibility is purely a compile-time check, `bypass_visibility`
     incurs **zero runtime cost** and requires no reflection or runtime
     metadata expansion.
3. **Local computation & new generic instantiations:**
   - Transient scripts may declare local helper functions, local closures (for
     example, `player.inventory.items.for_each(|item| ...)`), and local helper
     `struct`/`enum` types used internally during the call.
   - If the transient script calls a base/std generic function with a type
     combination never instantiated in the base `.kapp` (for example,
     `get_first<i32>`), Phase 1 monomorphizes that concrete body directly into
     the overlay's local function table so source-free servers execute it
     without missing symbols.
4. **Synchronous and asynchronous execution:**
   - Transient entry functions may be ordinary `fn` (sync) or `async fn`
     (invoked via `call_transient_async`, supporting Rust RPC / DB awaits on
     the player's existing actor scheduler).

### Enforced Structural Restrictions (Compile-Time and Verifier)

To guarantee zero persistent heap/module pollution and instant reclamation:

1. **No `static` declarations:** A transient module cannot declare `static`
   items (actor-local static cell tables are never resized or extended). It
   *may* read and mutate existing base-program `static` cells.
2. **No global `impl Trait`:** A transient module cannot add trait
   implementations for base types or extend global interface vtables.
3. **No escaping transient nominal types:** Entry function parameter and return
   types must be base-program types, builtin/std types, or registered Host/DTO
   types—never a `struct`/`enum` declared inside the transient script. Local
   transient structs/enums cannot be stored into base-program fields, arrays,
   maps, or `static` cells (enforced statically because base containers only
   accept base/std types, and base `dyn Trait` boxing rejects local transient
   types since rule 2 forbids implementing base traits).
4. **No escaping transient closures or Futures:** Local closures and Futures
   created by the transient script may execute freely during the call (for
   example, passed to `for_each`, `filter`, or awaited locally), but **cannot
   be stored into persistent base-program heap objects, `static` cells, or
   detached spawned tasks** (`spawn`). This guarantees that the `TransientLease`
   becomes unreferenced and is freed as soon as `call_transient` completes.

### Explicit Non-Goals

- **No compile-time `ReadOnly` effect/purity system:** Transitive read-only
  enforcement across arbitrary business functions, interfaces, closures, and
  Host callbacks adds disproportionate compiler complexity for an ops tool.
  Read-only inspection discipline is handled by code review, audit logging, and
  host-side operational policy.
- **No JIT compilation of transient bodies:** Transient code runs once or a few
  times and stays in the Compact VM interpreter so it never pollutes executable
  JIT mappings or triggers background compiler work. Calls from transient code
  into business functions still enter already-JIT-compiled business code.

## 5. Transient Overlay KBC Format and Independent Verification

The overlay reuses the **exact existing Compact v2 instruction set**
([bytecode.md](spec/bytecode.md)) with zero new opcodes, wrapped in a dedicated
artifact envelope (`ArtifactKind::TransientOverlay`, magic `KPAT`).

### Overlay Payload Structure

```text
TransientOverlay (KPAT)
├── header: format_version, overflow_policy, flags
├── base_requirements:
│   ├── modules: Vec<ModuleIdentity>
│   ├── external_functions: Vec<ExternalFunctionReq>
│   │     (ConcreteFunctionIdentity + exact param/return ValueType/Ty signature)
│   ├── external_types: Vec<ExternalLayoutReq>
│   │     (NominalTy + exact StructLayout / EnumLayout field & variant fingerprint)
│   ├── external_statics: Vec<ExternalStaticReq>
│   │     (DefinitionId + exact Ty + mutability)
│   ├── external_vtables: Vec<InterfaceTableApplication>
│   └── external_native_host: Vec<NativeImport> + Vec<HostFieldRef>
├── local_definitions:
│   ├── local_types: Vec<StructLayout / EnumLayout>   (non-escaping only)
│   ├── local_functions: Vec<CompactFunction>         (entries + helpers + new generic instances)
│   ├── local_constants: Vec<TypedConstant>
│   └── entry_exports: Vec<TransientEntry>            (name -> local FunctionRef + signature)
└── optional_debug: Option<SourceManifest>            (for readable stack traces/fault spans)
```

### Independent Verification (`kagari-bytecode`)

`VerifiedTransientOverlay::decode_and_verify(bytes, &cancel)` runs independently
of source text and before touching any `SharedProgram`:

1. Enforces bounded artifact size (`MAX_TRANSIENT_BYTES`) and decode limits.
2. Checks all structural restrictions (zero `statics`, zero global trait impls,
   no local types in `entry_exports` signatures, no `Spawn` of transient
   closures/Futures).
3. Verifies every local `CompactFunction` using the existing Compact v2
   verifier (bank typing, operand bounds, CFG, frame layouts, checked access
   tables) against the combined external-requirement + local-definition tables.

## 6. Runtime Linking, Execution, and Safety Contracts (`kagari-runtime`)

### Linking (`SharedProgram::link_transient_bytes`)

1. Captures the current committed `Arc<ProgramImage>` from `SharedProgram`
   without taking the publication write lock and **without** incrementing the
   publication epoch.
2. Validates `overlay.overflow_policy == image.overflow_policy`.
3. Resolves and checks every base requirement against `image`:
   - `external_functions` -> active `FunctionRef` dispatch slot (signature must
     match exactly; runtime dispatch still selects the *current* body on call).
   - `external_types` -> exact `StructLayout` / `EnumLayout` match (field count,
     field bank offsets, variant ordinals and payload layouts must match byte
     for byte).
   - `external_statics` -> exact actor-local static cell slot index and type.
   - `external_vtables`, `native_imports`, `host_fields` -> resolved to live
     `ProgramImage` indices and installed provider bindings.
4. Builds an immutable `TransientLease` (`Arc<CodeLease>` variant or companion
   lease carrying the relocated overlay `PreparedFunc`s and a
   `base_contract_digest` over all resolved layouts/signatures).
5. **No JIT planning or compilation** is scheduled for `TransientLease`.

### Execution on a Target `Runtime` Actor

1. **Stale-base check at entry:** Before pushing the outer frame, `Runtime`
   ensures its actor has adopted the latest `SharedProgram` epoch (normal outer
   entry check). If the actor's adopted `ProgramImage` epoch differs from the
   epoch at link time:
   - If the intervening hot reload only changed function **bodies** (all
     resolved layout/signature/static contracts still match), execution
     proceeds and ordinary calls inside the transient script select the
     **latest** business function bodies.
   - If any referenced layout, static slot, or signature changed or was
     removed, entry fails immediately before executing any instruction with
     `RuntimeErrorKind::StaleTransientScript`.
2. **Cross-image VM execution:**
   - The overlay entry frame enters with `frame.image != 0` referencing
     `TransientLease` (reusing the existing retained-image frame path in
     [call.rs](../crates/kagari-runtime/src/vm/call.rs) and
     [dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs)).
   - Overlay bodies always run in the Compact VM interpreter.
   - Ordinary calls (`CallDirect`, `CallInterface`, `CallClosure` to base
     closures) target `image == 0` and select the active `ProgramImage`'s
     current implementation—entering business JIT code whenever eligible.
3. **GC & canonical frames:**
   - Overlay frames allocate canonical A+ scalar and reference banks in the
     actor's `Scratch`, identical to normal VM frames. If a business call
     triggers GC while an overlay frame is on the stack, all live overlay roots
     and arguments are traced accurately.
4. **Escaping transient-closure guard:**
   - Any closure or cold Future allocated from a `TransientLease` body carries
     a 1-bit `TRANSIENT_LEASE` flag in its closure/Future header.
   - When an actor has active transient closures (`actor.transient_closures > 0`,
     zero overhead on normal execution when `0`—analogous to
     `no_host_handles()`), storing a `TRANSIENT_LEASE` object into a base
     struct field, array/buffer element, static cell, or `spawn` fails cleanly
     with `Fault::EscapingTransientCallable`.
   - Returning a transient closure from the transient entry is already rejected
     statically by the entry signature rules.
   - Once the transient invocation returns, unwinds, or cancels, no persistent
     heap object holds a reference to `TransientLease`.
5. **Cancellation and resource bounds:**
   - Every transient invocation accepts a `&CancellationToken` (enforced at
     ingress, awaits, and—when built with `cancellation`—loops and calls) and
     supports per-call `RuntimeLimits` tightening (lower stack/allocation caps
     for untrusted or emergency ops scripts without lowering the actor's normal
     limits).

## 7. Host SDK and CLI API (`kagari`, `kagari-cli`)

### Rust SDK Surface

```rust
/// Compilation options for transient live-ops scripts.
#[derive(Clone, Debug, Default)]
pub struct TransientOptions {
    /// Allow reading/mutating private fields, functions, and statics of base modules.
    pub bypass_visibility: bool,
    /// Omit source text / debug ranges from the emitted overlay artifact.
    pub strip_debug: bool,
}

impl TransientOptions {
    /// Convenience preset for internal live-ops inspection and repair.
    pub fn live_ops() -> Self {
        Self {
            bypass_visibility: true,
            strip_debug: false,
        }
    }
}

// --- Compilation (requires `source` feature; dev server or GM/ops tool) ---
impl SourceSession {
    pub fn compile_transient_bytes(
        &self,
        source: &str,
        options: TransientOptions,
        cancel: &CancellationToken,
    ) -> CompileResult<Vec<u8>>;
}

impl SharedProgram {
    #[cfg(feature = "source")]
    pub fn compile_transient_bytes(
        &self,
        source: &str,
        options: TransientOptions,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>>;

    /// Always available, including source-free `.kapp` production servers.
    pub fn link_transient_bytes(
        &self,
        bytes: &[u8],
        cancel: &CancellationToken,
    ) -> Result<TransientScript>;

    /// Convenience wrapper (`compile_transient_bytes` + `link_transient_bytes`).
    #[cfg(feature = "source")]
    pub fn prepare_transient(
        &self,
        source: &str,
        options: TransientOptions,
        cancel: &CancellationToken,
    ) -> Result<TransientScript>;
}

// --- Binding and Execution (reuses existing CallParameters / CallResult / Root codecs) ---
impl TransientScript {
    pub fn bind<A: CallParameters, R: CallResult>(
        &self,
        entry: &str,
    ) -> Result<TransientFunc<A, R>>;

    pub fn bind_async<A: CallParameters, R: CallResult>(
        &self,
        entry: &str,
    ) -> Result<TransientAsyncFunc<A, R>>;

    pub fn bind_scoped<T: Any + Send, A: CallParameters, R: CallResult>(
        &self,
        entry: &str,
    ) -> Result<TransientScopedFunc<T, A, R>>;
}

impl Runtime {
    pub fn call_transient_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        func: &TransientFunc<A, R>,
        args: A,
        cancel: &CancellationToken,
    ) -> Result<R>;

    pub fn call_transient_with_limits<A: CallParameters, R: CallResult>(
        &mut self,
        func: &TransientFunc<A, R>,
        args: A,
        limits: RuntimeLimits,
        cancel: &CancellationToken,
    ) -> Result<R>;

    pub async fn call_transient_async_with_cancel<A: CallParameters, R: CallResult>(
        &mut self,
        func: &TransientAsyncFunc<A, R>,
        args: A,
        cancel: &CancellationToken,
    ) -> Result<R>;
}
```

### Offline CLI Workflow (`kagari-cli`)

For production `.kapp` game servers without a compiler:

```sh
# Compile a live-ops repair script against the deployed project revision
kg patch build --project path/to/game/kagari.toml --bypass-visibility patch.kgr -o patch.kpatch

# Inspect external dependencies, referenced layouts, and entries before approval
kg inspect patch.kpatch
```

The resulting `patch.kpatch` artifact can be signed by the host's ops pipeline
(compatible with host-owned sealing hooks in
[bytecode-protection-design.md](bytecode-protection-design.md)), audited, pushed
over RPC to one or more production game servers, and executed via
`SharedProgram::link_transient_bytes` + `Runtime::call_transient_with_cancel`.

## 8. Staged Implementation Plan and Acceptance Criteria

| Phase | Scope | Primary Crates | Exit Criteria |
| --- | --- | --- | --- |
| **TS01** | Transient compilation against `SemanticDb`, `bypass_visibility` flag, structural restrictions (`static`, global `impl Trait`, escaping local nominal types), local monomorphization of newly requested generic uses | `kagari-sema`, `kagari-compiler` | UI diagnostics cover visibility on/off, rejected `static`/global `impl`/escaping local types, and new generic instantiation |
| **TS02** | `KPAT` (`TransientOverlay`) wire codec and independent `VerifiedTransientOverlay` verification over Compact v2 | `kagari-bytecode` | Source-free decode/verify roundtrip; malformed/forged overlays (wrong types, static decls, escaping entry types) rejected cleanly |
| **TS03** | `TransientLease` linking against `ProgramImage`, cross-image VM execution, reload body-update continuity vs layout-mismatch rejection, escaping transient-closure guard, GC tracing & cancellation/limits | `kagari-runtime` | Zero epoch bump, zero JIT compilation of overlay, business callees hit JIT, GC during overlay call preserves roots, escaping closure trapped, timeout cancels infinite loop (`cancellation` on) |
| **TS04** | SDK (`TransientScript`, `TransientFunc`, sync/async/scoped calls, `prepare_transient`) and CLI `kg patch build` + `kg inspect` | `kagari`, `kagari-cli` | End-to-end game-server integration test: `.kapp` source-free server links & executes offline-compiled `.kpatch` on targeted player actor (read/mutate private fields, call business logic, await async host RPC, fan-out across actors, clean drop) |
| **TS05** *(deferred)* | Option B: plug incremental-build `.kmeta` artifact into `compile_transient_bytes` as an alternative symbol provider | `kagari-sema`, `kagari-compiler`, `kagari-cli` | Offline GM compilation and opt-in host compilation from `.kmeta` produce byte-compatible `KPAT` overlays accepted by unchanged TS02–TS04 runtime |

### Focused Verification Matrix (TS01–TS04)

- **Source & source-free parity:** Identical `.kpatch` bytes produced from
  `SourceSession` run on both a source-started server and a
  `--no-default-features` `.kapp` server.
- **Hot reload interaction:**
  1. Link `.kpatch` at epoch $N$ -> hot-reload body-only change to epoch $N+1$
     -> `call_transient` succeeds and invokes epoch $N+1$'s updated business body.
  2. Link `.kpatch` at epoch $N$ -> incompatible reload altering a referenced
     field layout -> `call_transient` returns `StaleTransientScript` without
     executing any instruction or mutating actor state.
- **GC & Host boundary safety:** Forced GC inside a business function called by
  a transient script preserves all transient `Root` arguments and locals;
  attempting to store a transient closure or scoped Host handle into a player
  object traps cleanly and leaves the player object unmodified.
- **Cancellation & limits:** Infinite loop in a transient script terminates
  with `Fault::Cancelled` under `cancellation` feature; excessive recursion or
  allocation traps with per-call `RuntimeLimits` without poisoning the actor for
  subsequent normal game ticks.
