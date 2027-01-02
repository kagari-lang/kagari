# First-principles Host interop, capability safety and async boundaries

## Status and links

Converged Topic 4 design proposal (aligned with [13 · Host & SDK](architecture/host-and-sdk.md)
and [10 · Async & Scheduling](architecture/async-and-scheduling.md)).
[Architecture](../../architecture.md), [host interop](../../spec/host-interop.md),
[embedding API](../../spec/embedding-api.md) and
[execution](../../spec/execution.md) own shipped contracts.
Coordinate with [native call ABI](native-call-abi.md),
[GC, heap and collections](gc-heap-and-collections.md),
[compiler optimization](compiler-optimization.md),
[host data interop](../../spec/host-interop.md#bulk-exchange-scope) and
[runtime review](../../review/runtime.md#scheduler-costs-c25).

## Goal and non-goals

Make Rust <-> Kagari embedding **correct under cancellation, panics and
initializers**, **fast** for both bulk data exchange and mixed Host/Script
actors, and **cleanly extensible** without duplicating authority or weakening
runtime safety:

1. **P0 correctness first:** address six items independently of Topics 1-3.
   **Reproduced runtime defects** include notification panics stranding 63/64 waiters and bypassing 255/256
   scope members (P0.2), running Script self-cancellation followed by a stalled
   wait (P0.3), and a late `+37` write after owned `Drive::drop` (P0.4).
   **Source-confirmed risks** include a cloned-token post-park hang (P0.3),
   `Drive::schedule` arming order (P0.4), raw `CancellationToken` cancellation
   crossing terminal publication (P0.5) and unguarded async construction in
   static initializers (P0.6). P0.7 corrects test oracle coordinates.
2. **High-ROI Host performance & SDK extensibility (P1b/P1c):** keep BX01
   fixed numeric array loans as the primary bulk bridge, add layout-independent
   Sema compile-time diagnostics for concrete direct/tuple-exposed `Host`
   values in ordinary Script storage (preserving generic definitions and
   runtime `HostStorage` traps for generic instantiations / source-free
   products), eliminate the actor-wide `no_host_handles` cliff via two distinct
   verified-Compact proofs (ordinary-storage safety + transitive
   `DefinitelyHostFree`), consolidate duplicate record `Route` wiring,
   and add built-in `Iterable`/`Iterator` views for
   `SharedList`/`SharedMap`/`SharedSet`.
3. **Lock-free sync roots & all-GC-entrypoint continuation roots:** route
   strictly lexical synchronous temp roots to `GcHeap::scoped`, and replace
   `ParkedChain`'s synthetic `_refs` heap bag with an Actor/Heap-owned
   Continuation Root Registry visible to every GC entrypoint.
4. **Post-Topic-1 sealed Host leaf (optional P3):** only after Topic 1's
   verified semantic transition contract and recovery path remove
   `direct::publish` on general calls (whether via `UserStackMap` or a winning
   shadow-root fallback), evaluate a narrow Runtime-linked leaf adapter for
   pure scalar/borrowed-slice/single-durable-receiver Host calls.

**Non-goals:** Do not expose unrestricted Rust references to Script, expose
private `Projection`/`Element`/`ViewPayload` internals, bypass `HostStore`
authority/generation/borrow/`readonly` checks, add an implicit `?Storable`
generic trait bound, teach Sema about `EnumStorage::Direct` vs `Boxed` or
introduce Host-capable direct enum carriers, inject `ExecutableModule` into
Sema, add third-party container dependencies to Kagari, add script-side
multithreading, or expand `MAX_ACTIVE_TASKS = 256`.

## Key decisions and invariants

### 1. P0 correctness fixes (ship before any Host or async optimization)

Details and acceptance cases live in [13 · Host & SDK](architecture/host-and-sdk.md)
and [10 · Async & Scheduling](architecture/async-and-scheduling.md). All six
items are independent of Topics 1-3, grouped by verified defect class:

- **P0.2 Panic-isolated notification & final waker drop *(reproduced runtime defect; external propagation pending Owner decision)*:** move `discard_panic`
  from `kagari-runtime` into `kagari-base` and isolate `wake_by_ref` and the
  **final release** of `WakeRegistration` / `Waker` (whoever holds the last
  drop) in **separate** unwind boundaries across `ReadyQueue`,
  `FutureWait::signal`, `Vm::set_task_waker`, and
  `CancellationToken::{cancel,subscribe}`. Internal runtime delivery and owned
  teardown paths can land first; the public policy for whether external Rust
  subscriber panics are suppressed or reported to callers remains pending
  Owner approval and must be documented in Base Rustdoc and
  [`docs/spec/embedding-api.md`](../../spec/embedding-api.md) before shipping.
  Fixes 63/64 stranded waiters and 255/256 scope bypasses.
- **P0.3 Durable ticket cancellation route.** With automatic checks off, a
  [running Script task that cancelled itself](../../performance/architecture/lifecycle.md#1-a-cancelled-script-task-can-remain-parked-until-its-producer-replies)
  stayed parked until its producer replied (reproduced runtime defect).
  Recheck `Task::cancel_token()` before `Ticket::park()`. Cancellation through
  a cloned `NativeCtx::cancel()` token after park can escape that check
  (source-confirmed hang risk). In `admit_with`, `admit_script` and `admit_join`,
  give each `Task` a strong `CancellationSubscription` to its original owner
  token holding `Weak<Ticket>`.
- **P0.4 Owned teardown and arming.** A panicking final hint destructor let
  [owned `Drive::drop`](../../performance/architecture/lifecycle.md#3-dropping-an-owned-async-call-can-lose-cancellation)
  skip cancellation, allowing a late `+37` write (reproduced runtime defect).
  For `call_async` and `call_async_with_cancel`, detach the hint under lock,
  unlock, request owned cancellation, then safely dispose of the hint.
  Separately, [`Drive::schedule`](../../../crates/kagari-runtime/src/api/runtime/driving.rs#L99-L119)
  sets `self.armed` before cloning the waker. A clone panic could cause Drop
  to clear another hint (source-confirmed ordering risk). Clone before arming.
- **P0.5 Raw-token terminal publication arbitration *(source-confirmed race risk)*:** in
  `TaskHandle::publish_at` and `JoinControl::publish`, arbitrate success
  candidates under the publication mutex against **both**
  `publication.cancel_requested` and a final sample of the original
  `CancellationToken` (preserving [10's race semantics](architecture/async-and-scheduling.md#4-order-cancellation-by-the-decision-it-can-still-affect)).
- **P0.6 Static initializer async construction gate *(source-confirmed contract gap)*:** guard
  `Execution::make_future`, `NativeCtx::try_pending`, `Pair` construction, and
  async callback adapter snapshot conversion against active static initializers
  before any conversion or endpoint effects.
- **P0.7 Test oracle correction *(test oracle coordinate defect)*:** in
  [`initializer_cancellation_policy_preserves_terminal_arbitration`](../../../crates/kagari-runtime/src/vm/driver/tests.rs),
  derive the expected selected body (`lease.body.local`), image and PC
  independently per `vm.rs` for both assertions rather than hardcoding
  dispatch/local ordinals.

### 2. High-ROI Host data path, capability isolation and SDK extensibility

- **Bulk exchange (BX01 primary, BX03 retired):** keep shipped BX01 zero-copy
  fixed numeric array loans (`&[T]`/`&mut [T]`) as the primary bulk bridge.
  [BX03](../../spec/host-interop.md#bulk-exchange-scope) is retired (`docs/performance/records.md`
  showed VM +15,003 objects / 1.16x regression from record production).
- **Concrete `Host` storage diagnostics in Sema (layout-independent sweet spot):**
  add a semantic predicate for directly exposed or tuple-nested concrete `Host`
  types and reject them at compile time in ordinary Script storage sites
  (`struct`/`value struct` fields, `enum` payloads, `static` declarations, and
  concrete non-empty array literals or `[host; n]` repeats including `n = 0`,
  matching runtime pre-count validation in `vm/arrays.rs`) across
  `kagari-sema/src/typeck/{check/fields.rs,check/statics.rs,body.rs}`. Keep
  generic definitions (`fn wrap<T>(x: T) -> [T]`), function signatures,
  `Option<Host>` / `Result<Host, E>` as type annotations (note
  `kagari-bytecode/src/verify/layout.rs` already excludes Host from
  `EnumStorage::Direct` — never assume `Option<Host>` is Direct), temporary
  tuples `(Host, i32)`, and empty `val empty: [Host] = []` valid. Do **not**
  add monomorphization-time storage errors or `?Storable`; keep runtime
  `HostStorage` traps (preserving completed operand effects and failure order)
  for generic instantiations and source-free Compact products.
- **Eliminate the global `no_host_handles` cliff with two distinct proofs:**
  `vm/host.rs` enforces two different invariants that must stay separate:
  1. **Proof A · Ordinary storage safety:** extend and reuse
     `opaque_storage_reference` and `opaque_inputs` (closures, interfaces,
     arrays and structs are already opaque for ordinary storage; add
     recursively safe tuples where verified layout justifies it) to gate VM
     reference stores (`SetStructFieldRef`, `ArraySetRef`, updating AArch64
     `arm64/segment.s` and selecting link-time dispatch variants to keep
     `PreparedInstruction` at 12 bytes), `DirectRef`/`NestedEnum` construction,
     and JIT `ArrayRepeatRef` (`lower/allocation.rs`), falling back to
     `!site.storage_safe && !execution.no_host_handles()`.
  2. **Proof B · Transitive `DefinitelyHostFree`:** derive a separate
     conservative transitive proof via backward propagation over verified
     applied layout graphs (supporting recursive Host-free structs/enums) plus
     exact verified closure capture prefixes (`verify/closures.rs`), bound to
     applied layouts and exact selected generated bodies across hot reload
     (never cached solely by declaration name or function ordinal; treating
     `Host`, open `Interface`, `Cell`, `Future`, unknown closures, opaque
     Native payloads and mutable aliases conservatively). Use Proof B to clear
     `MakeClosure`'s unconditional `requires_host_check` (unlocking closure
     SROA/sinking) and in `Execution::check_parkable` — splitting parked GC
     roots from Host-retention walks so Host-free edges are **never** dropped
     from GC roots, while adding an early `no_host_handles()` shortcut when
     no live or post-revocation residual Host proxies can exist (preserving
     boundary cancellation and watch-only edge checks).
- **Explicit `HostFn` inline-loan trial:** SDK `m.method` already uses stack
  `Reservation` (zero `HostLoans` `Vec`). Trial `0 -> none, 1 -> inline, N ->
  fallible Vec` strictly on explicit `HostFn`, keyed on `plan.loans`, keeping
  it only on a paired release win.
- **Pragmatic carrier & provider hygiene:** retain internal
  `IntoCallback<Mode, Shape>` coherence markers; reuse
  [`vm/conversion/element.rs`](../../../crates/kagari-runtime/src/vm/conversion/element.rs)'s
  existing `Resolve`/`Encode`/`Decode<Route>` to unify `Owned`/`Record`
  conversion and `Box<T>` parity (do not add `impl Aggregate for Box<T>`, which
  hits Rust `E0119` against the blanket `RecordDefinition` impl). Keep
  [`kagari/src/module/source.rs`](../../../crates/kagari/src/module/source.rs)
  to preserve HIR/Sema layering (`check_features.py`), reusing
  `RegisteredSource.snapshot` if measured hot.
- **Shared collection iteration (P1b and P1c):** preserve the
  [custom source contracts](../../spec/embedding-api.md#custom-snapshot-collections).
  - **P1b · List iteration & protocol plumbing:** upgrade `is_index: bool` to
    `enum ImplKind { Inherent, Index, Iterable, Iterator }` across Runtime
    `projection.rs`, SDK `views.rs`/`resolve.rs`/`module.rs`/`source.rs`,
    `fingerprint.rs` and `contract/{decode,validation}.rs`, deriving `Item`/
    `Iter` from checked signatures. Assign collection ordinals first, then
    parent-relative cursor names (`SharedList0` -> `SharedListIter0`, etc.).
    Generate `Iterable` on the collection, `Iterator` on the cursor, **and**
    identity `Iterable` on the cursor (so both `for x in list` and
    `for x in list.iter()` work). Cursor `next(self)` uses a dedicated mutable
    `encoded_callback` (`NativeCtx::borrow_mut`, advancing once and releasing
    the loan before collecting conversion; remove `Clone` from common
    `ViewPayload` for mutable cursors). `SharedListIter` keeps O(1)
    `(SharedList<T>, u64)` state.
  - **P1c · Keyed map/set iteration & projected pair encoder:** never eagerly
    allocate `Vec<(Shared<K>, Shared<V>)>` per cursor, and reject O(n^2)
    per-item `nth()` restarts from the beginning. Prefer resumable on-demand
    cursors by container capability: indexed maps (`IndexMap`-like) use O(1)
    `get_index`; ordered maps/sets (`BTreeMap`/`BTreeSet`) retain the previous
    key for O(log n) exclusive-range continuation; for unordered hash storage
    (`HashMap`/`HashSet`), prefer ordered/indexed sources for deterministic
    on-demand traversal — if the Owner selects a **keys-only** budgeted sorted
    index instead (with checked byte math, `try_reserve_exact`, cancellation
    checkpoints and explicit external-memory budgeting), **amend
    [`docs/spec/builtins.md`](../../spec/builtins.md) (L1114-1118) first**
    before implementing any non-on-demand hash exception. Add an internal
    projected-pair encoder for `Option<(K, V)>` sharing **one**
    `ConversionLimits` budget across `K` and `V` while keeping `K` rooted
    during `V` encoding.
- **C25 scheduler hygiene (post-P0):** keep deferred until P0 correctness
  gates pass (matching [10 · Async & Scheduling](architecture/async-and-scheduling.md#remaining-steps-and-acceptance)),
  then amortize `CancellationToken::subscribe` dead-entry cleanup and batch
  `ReadyQueue` filtering while preserving `MAX_ACTIVE_TASKS = 256`.

### 3. Lock-free sync temp roots and all-GC-entrypoint continuation roots

- **Strictly lexical sync temp roots -> `GcHeap::scoped`:** route strictly
  nested synchronous temporary roots (such as `Vm::run_selected_host` scoped
  proxy protection and lexically bounded record visitors) onto `GcHeap::scoped`
  **only** when all scoped entries exit before any outer-frame `leave_guard`
  (respecting `guard.rs` adjacency/truncation invariants). Never leak scoped
  indices into owned `Vec<ConversionValue>` or across non-nested guard exits. Retain
  `RootSlab` for cross-thread droppable Rust handles (`HostRoot`, `NativeRoot`,
  `TypedRoot`), merging drain and reserve under one lock where measured helpful.
- **Actor/Heap Continuation Root Registry (not task-map-only tracing):**
  scanning `TaskRuntime.tasks` alone misses five real GC windows: Capture
  (`poll_tail`), post-capture local `SliceOutcome` before map insertion, Resume
  after `tasks.remove(&id)` during `resume_await`, `Vm::watch_parked` (which
  passes `&[]`), and `Dispatch::drop` unwinds. Introduce an Actor/Heap-owned
  Continuation Root Registry covering `Capturing -> Registered -> Parked ->
  Resuming -> Committed -> Retired` that every GC entrypoint (`poll_heap`,
  `watch_parked`, Minor/Full collection, `verify.rs`) traces directly. **Hard
  gate before removing `ParkedChain`'s `_refs` bag:** define an explicit
  forced-GC injection point inside each of the 5 windows (natural runs do not
  reliably trigger GC in every window), prove transfer/cancellation/failure
  rollback/retirement release and registration-capacity accounting, and compare
  Minor scan volume, pause latency and peak memory across 256 wide chains so
  the registry never becomes an unbounded duplicate copy; retain `_refs` (and
  `_awaited`) if any gate fails.

### 4. Optional post-Topic-1 sealed Host leaf

Only after [Topic 1](native-call-abi.md) eliminates `direct::publish` on
general calls, re-measure residual Host call overhead. If hot Host calls remain
a measured bottleneck, trial a **sealed Runtime-linked leaf adapter** attached
to `PreparedNativeCall` — starting with pure `Scalar/()`, `&str`, and read-only
BX01 slices, then single durable Host receiver + scalar args/return. `HostStore`
remains the sole authority for registry, actor, slot, generation, schema,
`readonly` and borrow state; fault, cancellation and panic paths must preserve
once-only no-replay semantics.

### 5. First-class composable script callbacks (follow-up to plugin ergonomics)

Initial retained script callbacks (`CallbackRoot<A, R>`) intentionally admit
only direct parameters of synchronous free functions (`TypeUse::SyncFreeParameter`
in `kagari/src/module/resolve.rs`) so declaration contracts match implemented
adapters and recursive Host-policy checks. When real plugin workloads need
richer shapes, expand in two ordered steps:

1. **Priority 1 — Synchronous Host/Native methods accepting `CallbackRoot<A, R>`:**
   allow object-oriented registration APIs (`button.on_click(|| ...)`,
   `buffer.on_change(|buf| ...)`) on `Method` / `HostMethod` adapters while
   keeping receiver borrows released before reentry, preserving `check_parkable`
   retention checks, and enforcing conservative Host effects.
2. **Priority 2 — First-class bidirectional composable `CallbackRoot<A, R>` carrier:**
   promote `CallbackRoot<A, R>` into the general bidirectional value/container
   conversion pipeline (alongside `ArrayRoot` and `HostRoot`) so
   `Option<CallbackRoot<...>>`, `Vec<CallbackRoot<...>>`, returning an existing
   `CallbackRoot` to script, and nested callback parameters work uniformly
   without top-level parameter special cases. Preserve recursive
   `requires_host_policy` inspection across containers/results, `check_parkable`,
   GC rooting, and actor ownership (`StaleHandle`).

**Explicitly excluded:** direct script callback execution from detached
`async_func` / `pending_func` threads (route progress/events back to the owning
actor thread and invoke `Runtime::call_callback`), and synthesizing Kagari
function values from arbitrary Rust closures (separate design if ever needed).

### 6. Rejected directions and mature runtime precedents

- **Rejected:** flat raw-pointer `HostSlotMeta` table and universal
  signature-derived Tier F; blanket `impl<C: SharedMapSource> Projection/Element`
  and `impl Aggregate for Box<T>` (`rustc` `E0207`/`E0119`); eager per-cursor
  `Vec<(Shared<K>, Shared<V>)>` allocation; deleting `module/source.rs` to
  inject `ExecutableModule` into Sema; implicit `?Storable` generic bounds,
  monomorphization-time storage errors, or assuming `Option<Host>` uses Direct
  storage; task-map-only `ParkedChain` GC tracing; restarting BX03 without new
  evidence.
- **Precedents:** Wasmtime (`Linker` / `IntoFunc` / linear `Memory` loans),
  mlua (`AnyUserData` dynamic borrow closures), Tokio (`Task` Running/Notified/
  Idle state machine), .NET (`CancellationTokenSource.Cancel(false)` isolation),
  bytemuck (`Pod` / `unsafe` trust-boundary traits).

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **P0 · Correctness** | Ship P0.2-P0.7 with separate regressions for each P0.3 and P0.4 branch. Internal delivery and owned teardown land immediately while external subscriber panic propagation waits on Owner decision + Base Rustdoc / `embedding-api.md`. | All [10](architecture/async-and-scheduling.md#remaining-steps-and-acceptance) & [13](architecture/host-and-sdk.md#remaining-steps-and-acceptance) P0 gates pass on VM & JIT, stripped builds, including first-subscriber panic + final-`Waker`-holder drop panic -> remaining subscribers notified and cleanup runs exactly once; post-park cancellation via a cloned token wakes and drains without a producer reply or continuation write, and a waker clone panic escapes the poll without claiming or clearing a prior hint. |
| **P1 · Perf & SDK (`P1b -> P1c`)** | Layout-independent Sema concrete `Host` storage diagnostics; Proof A ordinary-storage reuse across VM stores (x64 + AArch64, 12-byte instruction), `DirectRef`/`NestedEnum` & JIT `ArrayRepeatRef`; Proof B transitive `DefinitelyHostFree` for `MakeClosure` SROA & split GC-root/retention `check_parkable` (with safe `no_host_handles()` shortcut); record `Route` consolidation & `Box<T>` parity; **P1b** `ImplKind` + `SharedList` `Iterable`/`Iterator`; **P1c** on-demand `SharedMap`/`SharedSet` traversal (no O(n^2) `nth`; amend `docs/spec/builtins.md` L1114-1118 first if budgeted hash-key index is chosen) + projected-pair encoder; explicit `HostFn` 1-loan inline trial; post-P0 C25 cleanup. | Direct concrete invalid Host storage rejected in Sema while generic instantiations and source-free products keep `vm/tests/host.rs` effect-before-trap parity; Host issuance no longer disables proven VM stores/JIT repeat/pure-closure SROA while unknown captures/mutable aliases still DFS and all parked GC roots survive; coherence/compile-fail, pointer-identity/cross-thread retention, direct & `.iter()`/`.keys()`/`.values()` & alias-progress loops, `Option<(String, Shared<Skill>)>` combined-budget/GC/failed-output conversion, deterministic contract/stripped-Core round-trips, and 100k-entry early-break/cancel/OOM tests pass; `check_features.py` green. |
| **P2 · Root hygiene** | Strictly lexical sync temp roots on `GcHeap::scoped`; Actor/Heap Continuation Root Registry across all GC entrypoints with hard gate before removing `_refs` (keeping `_awaited` initially). | Zero temporary-root bookkeeping `Mutex` locks on eligible sync Host calls; explicit forced-GC injection passes in all 5 continuation windows (`poll_tail`, `SliceOutcome`, `resume_await`, `watch_parked`, `Dispatch::drop`) covering transfer/cancel/rollback/retirement/capacity accounting + 256-wide-chain Minor scan/pause/peak parity (retain `_refs` if unproved). |
| **P3 · Sealed leaf** | (Gated on Topic 1's verified semantic transition contract & recovery — `UserStackMap` or winning shadow-root fallback — plus fresh profile) Narrow Runtime-linked sealed Host leaf on `PreparedNativeCall` for scalar / `&str` / read-only BX01 / single durable Host receiver. | Measured end-to-end win on Host-heavy workloads with full `HostStore` authority, `readonly`, alias, revocation, panic and no-replay parity against general `HostFn`/SDK paths. |
| **P4 · Composable callbacks** | (Deferred until real plugin demand) **Priority 1:** synchronous Host/Native methods accepting `CallbackRoot<A, R>`. **Priority 2:** first-class bidirectional composable `CallbackRoot<A, R>` carrier (`Option`, `Vec`, return-to-script, nested callbacks). | Method receiver + callback borrow/reentry/GC-stress parity; container/return recursive `requires_host_policy`, `check_parkable`, `StaleHandle` cross-actor rejection, source-free `.kbc` delivery, and detached `async_func`/`pending_func` rejection preserved. |
