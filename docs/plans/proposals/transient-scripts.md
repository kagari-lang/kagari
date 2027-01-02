# Transient scripts for targeted actor repair

**Unstarted proposal, TS01–TS05.** The [roadmap](../../implementation-roadmap.md)
owns activation. No delivery tag, verification entry, runtime limit switch, SDK
API or CLI command below is an installed contract. The
[temporary program design](../../architecture.md#temporary-scripts-on-an-actor)
is a separate proposal: independent programs with separate statics and
publication histories. Do not mix their privileges or lifetime rules.

## Positioning and lifetime

A transient script is an independently verified, **non-published execution unit**
attached to an explicitly selected, committed installation. It runs on an
existing actor against that actor's live game state and authorized services—for
example, inspecting player inventory, repairing stuck quest state and invoking
the game's `recalc_stats()` method—without restarting the server, creating a
second actor, advancing the installation `epoch`, scheduling JIT compilation for
transient code, or deploying source to production.

Unlike a [REPL](repl.md), there is no accumulated session state. Unlike
[reload](../../architecture/runtime/reload.md), a transient script never
replaces game declarations, mutates `Published`, writes to `active_funcs`,
allocates shared closure tags or adds future publication obligations to the
game.

### One-shot submission, lease-backed retirement

Rather than proving that no transient closure, Future or local value can ever
escape into the game heap via runtime escape DFS or write barriers, transient
scripts reuse Kagari's existing **`Selection` (`BodyRef`/`Arc<Unit>` +
`Arc<Descriptors>`) lease and GC reclamation model**:

- **No runtime escape DFS:** transient code may freely construct local
  closures, helpers, `struct`/`value struct`/`enum` types and `Future`s,
  including passing local closures to standard collections (`retain`,
  `sort_by`, etc.).
- **Honest retirement semantics:** transient scripts guarantee **one-shot
  submission and invocation**, not forced reclamation of every escaped effect on
  return. Dropping `TransientProgram` releases the host's entry handle; active
  frames, escaped closures, cold `Future`s, queued tasks and parked frames keep
  their exact `Selection` alive until unreachable and collected by GC.
- **No automatic rollback:** completed writes survive trap, OOM, cancellation or
  retirement, matching [failure semantics](../../spec/failure-semantics.md). Use
  dry-run queries or explicit game transactions for atomic repair.
- **Host governance:** authorization, signing, audit logging and limiting which
  game APIs accept long-lived callbacks or tasks remain the host's
  responsibility. Existing Host proxy, scoped-borrow and callback-retention
  checks remain unchanged.

## Static and verification contracts

Both Sema and the source-free bytecode verifier enforce these independent
contracts:

1. **No new `static` cells or initializer recipes:** transient scripts may read
   and write existing `pub static` cells according to declared mutability, never
   extend `StaticCells`.
2. **No `impl` declarations:** transient scripts cannot declare inherent or
   trait implementations on game or local types.
3. **No new dynamic interface applications or views:** as an independent
   verification rule (not merely a consequence of forbidding `impl`), the
   delivered artifact cannot require any uninstalled `InterfaceTables` view,
   definition or application (for example, boxing `Vec<LocalRow>` into a new
   `MutableList<LocalRow>` fails verification). Calls against already-installed
   interface views and applications remain allowed.
4. **No visibility bypass:** `bypass_visibility` is explicitly rejected.
   Transient scripts respect declared `Visibility::Public`, `val`/`var`,
   `readonly` and Host access contracts. Unexposed state is inspected via game
   query methods or explicit debugging APIs, not by bypassing
   [declared access](../../spec/security.md#language-and-interface-contracts) or
   [runtime reflection](../../spec/reflection.md).
5. **No game mutations:** transient scripts cannot replace game bodies, exports,
   providers or installed dependency edges.
6. **Closed host-facing entry signatures:** every transient entry's parameter
   and return types must recursively resolve to built-ins, Host types,
   registered Records or already-installed public game types (checked through
   arrays, tuples, generic arguments, `Option`/`Result`, function types,
   `Future`/`Task` outputs, interface associated types and Record fields). Local
   nominal types stay internal to transient code and do not enter public
   reflection directories or Record/Serde schemas.

### Tiered generic and collection support

- **Core tier (TS01–TS04):** transient code can call any already-installed
  concrete game or Std generic application (e.g. `Vec<u64>`, `Vec<Item>`,
  `HashMap<u64, i64>`) alongside local types, arrays (`[LocalRow]`), tuples,
  closures and helpers. Missing fixed generic instantiations are rejected.
- **Fixed-template specialization extension:** statically instantiated private
  Std specializations over local types (e.g. `Vec<LocalRow>`, `for row in rows`,
  `rows.sort_by(...)`, `HashMap<u64, LocalRow>`, without creating new dynamic
  interface applications) require **independent installation-side fixed-template
  authorization** covering the entire transitive closure (e.g. `HashTable`,
  `HashRow`, `Buffer<HashRow<...>>`, `Option<...>` and private helpers). An
  untrusted transient artifact claiming to belong to `std` never grants Std
  module privileges on its own.

## Runtime ownership and execution

Each linked `TransientProgram` owns:

- A unique `image_id` (`NEXT_IMAGE_ID`), inherited target `lineage_id`, and the
  committed `link_epoch` of the base revision at link time.
- A **per-link local declaration identity domain** so two transient links
  declaring same-named `LocalRow` structs with different fields remain strictly
  distinct across `DefinitionId`, `Ty`, layouts, signatures and debug metadata.
- Immutable transient `Arc<Unit>` code DAGs and an extended `Arc<Descriptors>`
  (building persistently on the base installation's `AggregateContracts` and
  `StorageLayouts`).

### Key runtime invariants

1. **Pure-metadata `Descriptors` and code-owned Native calls:** `Descriptors`
   must remain free of executable owners (consistent with
   [R13](../../review.md#r13--type-and-layout-provenance-retains-retired-code)).
   Transient Native bindings live on the code side in a shared immutable
   `Arc<LocalNativeCalls>` referenced by transient `PreparedFunc` bodies—never
   appended to the game's `NativeDispatch` or `retained_members`. Native call
   lookup selects its table by **call-site origin**: transient bodies'
   `CallNative` reads `LocalNativeCalls`, while game bodies, installed
   `InterfaceTarget::Native`, reflection handles and generated-code slots keep
   reading `Revision::native_call`.
2. **Scoped layout resolution:** every frame-local or native Product/aggregate
   layout index must resolve in the `Descriptors` environment that produced it
   (`resolved(frame).descriptors` or the bound native environment), never by
   falling back to the game's current `ProgramImage` descriptors (which can
   assign the same Product index to an unrelated type after a reload). Ordinary
   GC objects do not carry `Arc<Descriptors>`; standalone host/Watch/reflection
   handles that could outlive code leases must either reject transient-layout
   exports or retain pure metadata explicitly without pinning executable units.
3. **Separate game vs transient call targets:**
   - Calls to installed game functions bind to lineage-stable `FunctionRef`
     slots and resolve through the actor's adopted `active_funcs` (following
     compatible game reloads per
     [call selection](../../spec/module-activation.md#live-installations-and-call-selection)).
   - Transient-to-transient calls (recursion, mutual recursion, local function
     values) use verified exact local targets (reusing `CallHelper` for
     same-module private helpers, zero-capture exact closures for local function
     values, and explicit `KTRN` local-call verification where cross-module
     static specialization applies). Taking a function value of a game function
     lacking `named_callable` ABI emits a transient forwarding closure rather
     than expanding game publication obligations.
4. **Interpreter-only transient bodies:** transient bodies stay
   `BodyAddress::Vm` with `closure_tag = 0` (per-object callable lease) and are
   excluded from Cranelift JIT, LLVM AOT and Wasm compilation/dispatch queues.
   Installed game callees invoked from transient frames continue following their
   normal VM/JIT/AOT policy.
5. **String literal reclamation:** transient outer entry checks
   `heap.literal_collection_due()` so repeated transient runs with distinct
   string literals on a long-lived actor without game reloads still reclaim
   retired literal leases.

## Deployment, linking and guardrails

### Delivery format (`KBCE` / `KTRN`) and read-only `Directory`

Transient artifacts use a dedicated delivery tag (`KTRN`, distinct from `KAPP`,
`KPKG`, `KLIB`, `KSYS` and incremental `Patch`) inside the existing `KBCE`
envelope and ISA 2 word grammar:

- Carries overflow policy, optional `base_predecessor`, explicit external
  requirements (module/callable/type/layout/static/folded-constant/interface/
  Native/Host identities—never live slots or pointers), local declarations and
  layouts, local bodies, typed entry directory and optional Debug/Source tools
  (section `03` forbidden).
- Ordinary application, package and patch loaders reject `KTRN`; the transient
  loader rejects non-`KTRN` inputs.
- Verification reuses the installation's `patch::Directory` through a dedicated
  read-only `VerifiedTransient` entry point—producing no patch `Extension`, no
  writable game owners and no directory mutations. Production `.kapp` servers
  require no source or compiler, only a retained link directory (installations
  without one fail explicitly with `MissingLinkDirectory`).

### Matching, authority and deployment matrix

- **Link matching modes:** `Requirements` (default: verifies all external
  requirements, including folded constants) and `ExactAtLink` (additionally
  requires `base_predecessor` equality at link time). Both remain usable across
  subsequent compatible game reloads after linking.
- **Explicit `TransientAuthority`:** passed by the host at link time to select
  which already-installed (including `dormant`) providers and fixed-template
  authorizations the transient unit may bind. `TransientAuthority` never
  registers new services, mutates the game dependency graph, bypasses
  visibility or trusts declarations embedded in `KTRN`. `Buffer<T>` and
  `Task` natives still require active `ManagedStorage` and `task_storage` facts
  on the installation.
- **Per-call admission:** every invocation validates `actor.lineage ==
  transient.lineage`, `actor.adopted_epoch >= transient.link_epoch` (protecting
  older `fixed_actor` instances and pending Future epoch checks), entry
  signature, argument/Root actor ownership and Host borrow state. One linked
  `TransientProgram` can be reused across batches of compatible actors.
- **Execution-mode matrix:** supported on Interpreter, JIT and Reloadable AOT
  (`AllowFallback` with a link directory). Initial scope rejects Static AOT,
  AOT `RequireEntry` and directory-free installations.

### Guardrails: cancellation and synchronous `TransientLimits`

- **Cooperative cancellation:** transient entries take an explicit
  `CancellationToken` under
  [opt-in cancellation](../../spec/execution.md#opt-in-execution-cancellation).
  Tokens cannot preempt blocking Rust native callbacks or guarantee hard
  wall-time deadlines.
- **Synchronous `TransientLimits` (tighten-only, outer entry only):**
  - `max_stack_bytes`: preserves committed `Scratch` capacity accounting;
    computed before selecting `Scratch` so oversized idle `dedicated` scratch
    resets cleanly.
  - `max_additional_heap_bytes`: scoped production helper on `GcHeap` computing
    `effective_max = current_max.min(occupied_at_entry.saturating_add(headroom))`
    before any allocation or native activation, bounding **peak live occupancy
    headroom** (space freed by GC stays reusable, not cumulative allocation) and
    restoring `current_max` via RAII on return, trap, cancellation and unwind.
  - Synchronous Host reentry inherits the active transient limits without
    resetting scratch or heap baselines; terminal faults remain sticky.
- **Async scope:** async entries and independently spawned tasks (as well as
  escaped closures invoked later by the game) use the actor's `RuntimeLimits`
  and their own `CancellationToken` rather than throttling the whole actor's
  shared heap while parked.

## Stages and acceptance

### TS01. Source checking and local identity

Check transient modules against a source-backed game contract. Enforce no
`static`, no `impl`, no private access, recursive entry-type closure, local
declaration identity isolation and local call lowering. Validate synchronous and
async entries (including Host/Record inputs and closures passed to installed
collections).

### TS02. Portable `KBCE/KTRN` format and read-only verification

Define `KTRN` framing, external requirement records (including folded constants)
and local call verification rules. Implement `Directory`-backed read-only
`VerifiedTransient` admission and `TransientAuthority` checks without source.
Cover malformed framing, forged requirements, attempted `impl`/new interface
applications, unauthorized dormant providers, missing `Buffer`/`Task` storage
and escaping entry signatures.

### TS03. Runtime linking, execution and lifecycle

Split into two verifiable checkpoints:

- **TS03-A (Synchronous core):** route local layout queries through
  `resolved(frame).descriptors`, attach code-owned `Arc<LocalNativeCalls>` by
  call-site origin, link `TransientProgram` with zero `epoch`/JIT mutation and
  verify local recursion, same-name `LocalRow` isolation, Product-index
  collision across reloads and overlapping Native slot ordinals.
- **TS03-B (Escapes, async, reload and limits):** verify `closure_tag = 0`
  fallback when passed to JIT-compiled game code, `CallbackRoot` survival across
  GC and reload, cold/parked `Future` resumption across reload, parameterized
  async entry admission, `fixed_actor` epoch rejection, `literal_collection_due`
  reclamation, synchronous `TransientLimits` (oversized idle `Scratch`, GC
  headroom reuse, reentry propagation, unwind restoration) and
  [R13](../../review.md#r13--type-and-layout-provenance-retains-retired-code)
  1/16/128-cycle retirement checks confirming `Weak<Unit>` release without
  metadata holders reopening execution.

### TS04. SDK, offline workflow and fixed-template extension

Expose compile/export, offline requirement inspection,
`Program::link_transient_bytes`, `Requirements`/`ExactAtLink`,
`TransientAuthority`, batch multi-actor execution and cross-actor Root
rejection. Verify identical `KTRN` bytes across source-started and
compiler-free `.kapp` servers (plus optional [Host-owned
protection](bytecode-protection.md)). Add installation-backed fixed-template
authorization for first-use Std specializations (`Vec<LocalRow>`,
`HashMap<u64, LocalRow>`, `for`, `sort_by`) as a separately gated extension on
top of the core tier.

### TS05. Checked symbol input (`.kmeta`)

Once library-unit metadata establishes full declarations and template evidence
without upstream syntax replay, allow offline transient compilation from
[`.kmeta`](../../spec/artifacts.md#compiler-inputs) matching the deployed
`.kapp`, reusing the unchanged TS02 format and TS03 runtime path.
