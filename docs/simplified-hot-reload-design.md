# Simplified High-Performance Hot-Reload Design

**Status:** Proposed design (not implemented). Current implemented reload
behavior remains governed by
[module-activation.md](spec/module-activation.md#live-installations-and-call-selection)
and [architecture/runtime/reload.md](architecture/runtime/reload.md). This
document specifies a simplified, performance-first replacement contract
motivated by the
[runtime architecture review](runtime-architecture-review.md#41-language-feature-cost-vs-complexity-matrix).

---

## 1. Motivation & Design Goal

Live hot reload is a core product capability of Kagari (game-server rules,
combat formulas, quests, and live handlers). Hot reload itself is **not**
inherently slow or complex: atomically swapping a function dispatch table at an
idle actor boundary costs a single indexed load on the hot path.

The complexity and runtime tax in the current implementation (`6eb7c931d`) come
from five peripheral mechanisms layered onto reload:

1. **Untrusted-artifact update certificates**
   ([`kagari-exec/src/updates/`](../crates/kagari-exec/src/updates/admission.rs#L32-L77),
   [`kagari-bytecode/src/evidence/`](../crates/kagari-bytecode/src/evidence/canonical.rs)
   — ~9.5k LOC) and canonical re-encoding during cold startup (~42 ms on
   Core+Std `.kbc`).
2. **Instruction-level `static` initializer equivalence proofs** serialized into
   every `.kbc` artifact.
3. **Unbounded N-generation `RetainedDemands` + `DeclarationCorrespondence`
   projection**
   ([`code/demand.rs`](../crates/kagari-runtime/src/code/demand.rs#L33-L90),
   [`code/reload.rs`](../crates/kagari-runtime/src/code/reload.rs#L35-L90)),
   which forces the compiler to re-monomorphize dead generic instantiations for
   arbitrary past generations.
4. **Arbitrary-generation lease tracking across VM, GC, and JIT**
   (`Scratch::images`, `CallFrame::image`, `CallableTable` `HashMap`, per-call
   `Arc::clone(CodeLease)` in `CallHelper` and JIT).
5. **Per-struct `StructureOrigins` `HashMap`**
   ([`structure_origins.rs`](../crates/kagari-runtime/src/heap/structure_origins.rs#L15-L78)),
   which inserts into a `HashMap<GcSlot, u64>` on every struct allocation after
   the first reload (`epoch > 0`) solely for reflection generation queries.

**Goal:** Preserve Kagari's core reload ergonomics—live function updates,
preserved actor heap/static state, atomic all-or-nothing publication, and safe
execution of in-flight closures/async tasks—while cutting reload complexity by
~75% and making the interpreter, GC, and Cranelift JIT hot paths near-zero-cost.

---

## 2. Primary-Source References & Modeling Choices

This design synthesizes three proven production models rather than inventing a
custom cross-generation proof system:

| Reference | Mechanism Adopted | Key Assumption Difference in Kagari |
| :--- | :--- | :--- |
| **Erlang/OTP BEAM** (`code` module, OTP 27) | **Two-generation code model (`current` + `old`)**: at most two code generations coexist per installation; external/ordinary calls select `current`; existing closures/processes finish in `old`; loading a 3rd generation requires `old` to be drained/purged first. | Kagari is statically typed with shared-heap structs and actor-local synchronous frames, so publication happens at an idle synchronous boundary (never mid-sync-call) and checks layout fingerprints before swapping. |
| **HotSpot JVM HotSwap** (`JVMTI RedefineClasses`, JDK 21/25) | **Layout-frozen body replacement**: function/method bodies may change freely while struct/enum memory layouts and field types remain frozen; incompatible layout changes are cleanly rejected before publication. | Kagari has no runtime classloader hierarchy or interpreter deoptimization requirement for active sync frames (sync frames are idle at publication). |
| **Lua 5.4** module/function table reload | **Indirection via flat function table**: ordinary calls read the latest target from a flat table (`active_funcs[slot]` / `active_jit_fn[slot]`); closures carry their own code pointer inline with no side `HashMap`. | Kagari resolves slot indices statically at link time rather than by runtime string table lookup. |

---

## 3. Core Architecture: Flat Dispatch Table + Two-Generation Retention

### 3.1 Program Representation

Each live installation holds a compact `ActiveInstallation` with **at most two
resident code images**:

```text
ActiveInstallation
 ├─ epoch: u32                        // monotonic version counter (0, 1, 2, ...)
 ├─ current: Arc<CodeImage>           // active code, constants, layouts, JIT code
 ├─ old: Option<Arc<CodeImage>>       // previous generation, ONLY while referenced
 ├─ active_funcs: Box<[FuncSlot]>     // slot -> current interpreter BodyIndex
 ├─ active_jit:   Box<[*const u8]>    // slot -> current JIT entry ptr (or interp stub)
 └─ layout_registry: LayoutTable      // canonical nominal name -> frozen LayoutFingerprint
```

- **Interpreter ordinary call (`CallDirect`):** reads
  `active_funcs[slot]` (1 array index, zero locks, zero `Arc` clones).
- **JIT ordinary call (`CallDirect`):** emits a single indirect call through
  `vmctx.active_jit[slot]` (`call [r_table + slot*8]`). If a target body is not
  JIT-compiled, its slot points to a tiny interpreter-entry trampoline—so
  callers never branch on backend eligibility!
- **Private / helper call (`CallHelper`):** stays inside the caller's own
  `CodeImage` (`current` or `old`). In JIT, a helper call within the same image
  is a direct PC-relative `call rel32` with zero table indirection.
- **Closure object header:** stores `(body_id: u32, gen_bit: u8)` (or a direct
  `code_ptr` + `gen_bit` pointing to `current` vs. `old`) **inline inside the
  closure object**—completely eliminating `CallableTable` (`HashMap`) and
  per-call `Vec<Ty>` signature comparisons.

### 3.2 Atomic Publication Boundary (Preserved)

Publication still happens **only at an actor/host idle synchronous boundary**
(no active synchronous frames, no active Host callback or reentry):

1. Build and validate the candidate `CodeImage` off-line (leaving `current`
   untouched on any failure or cancellation).
2. Verify compatibility against `current` (§4).
3. Check the two-generation retention rule if `old` is still occupied (§5.2).
4. Atomically swap `old = Some(current)`, `current = candidate`, replace
   `active_funcs` / `active_jit`, and increment `epoch`.
5. Each actor checks `actor.epoch != shared.epoch.load(Acquire)` once on outer
   entry (a single atomic load instead of locking a `Mutex` on every call!) and
   refreshes its local snapshot pointers only when `epoch` actually changed.

---

## 4. Exact Compatibility Rules (Allowed vs. Rejected)

All compatibility checks run once at publication time using **canonical
qualified names and deterministic structural fingerprints**—no
`DeclarationCorrespondence` ID projection and no serialized `UpdateEvidence`
certificates.

| Category | Allowed on Hot Reload | Rejected on Hot Reload (Candidate Discarded) |
| :--- | :--- | :--- |
| **Function & method bodies** | Arbitrary body rewrites, local variable changes, new private helpers, new calls to existing/new functions, control-flow changes. | Changing an existing exported or slot-bound function's parameter types, return type, or `async`ness. |
| **Adding new items** | Adding new functions, methods, structs, enums, traits, `impl` blocks, or `static` variables (allocated new slots at the tail of `active_funcs` / `statics`). | — |
| **Removing items** | Removing private helpers not exposed in `active_funcs`. | Removing an exported function or a slot still referenced by `old` code (unless `old` is empty/drained). |
| **Struct & enum layouts** | Adding/modifying inherent methods on an existing type; changing non-layout comments/formatting. | Adding, removing, reordering, or changing the type of any field or enum variant on an existing nominal type (checked by `LayoutFingerprint`). |
| **`static` variables** | Keeping existing `static` declarations with the same qualified name and type. **Existing runtime values are preserved; initializers are NOT re-run and NOT bytecode-compared.** New `static`s initialize lazily on first read. | Changing a `static`'s type, mutability contract, or deleting a live `static`. |
| **Traits & interfaces** | Changing method bodies inside `impl Trait for Type`; adding new trait impls for new types. | Changing trait method signatures/slot order, or removing a trait impl that an existing interface value in `old` could dispatch through. |
| **Generics** | Changing the body of a generic function/method; adding new instantiations. Existing concrete instantiations present in `current` are matched by canonical key `(def_path, [arg_types])`. | Removing a generic instantiation still referenced by an active `active_funcs` slot. **No reverse `RetainedDemands` compilation loop** to resurrect dead instantiations from 3+ generations ago. |
| **Open-generic native storage (`Vec`, `HashMap`, etc.)** | Preserves existing `storage_tag` by canonical instantiated type key `(native_decl_path, [arg_types])`. | Changing a native type's lane schema or Rust payload contract. |

> **Why no `static` bytecode comparison?**
> Checking that a developer did not alter a `static` initializer expression
> required serializing canonicalized instruction streams into every `.kbc`
> (`canonical.rs` + `initializers.rs`). Under the simplified contract, the rule
> is clear and standard: **reload preserves live `static` values and never
> re-executes already-initialized `static` initializers.** Developers who want
> resettable configuration use an ordinary function or an explicit reset hook.

---

## 5. Lifecycle of Live State, Closures, Async Tasks & Two-Generation Bound

### 5.1 What Happens to In-Flight Computations

- **Heap data (structs, enums, arrays, strings, `Vec`, `HashMap`):** untouched
  in place. Because layouts are frozen, `current` code reads and writes all
  pre-existing objects directly with zero migration and zero `StructureOrigins`
  tracking.
- **Host `Function` handles & ordinary script calls:** point to stable slot
  indices in `active_funcs` / `active_jit`. The very next call executes
  `current`.
- **Closures & parked async `Future`s created before the reload:**
  - Retain their exact selected body inside `old` (generation `N`).
  - When resumed or invoked, they execute their `old` body safely—and any
    **ordinary call** (`CallDirect`) they make goes through `active_funcs` /
    `active_jit`, selecting `current` (`N+1`)!
  - Their own private helpers (`CallHelper`) and string/constant literals stay
    pinned to `old` (`N`).
  - Closures/Futures created *after* the reload belong to `current` (`N+1`).

### 5.2 The Two-Generation Rule (Publishing Generation `N+2`)

With at most two generations (`old` = `N`, `current` = `N+1`), what happens
when the host publishes generation `N+2`?

1. **Fast case (99% of game-server reloads):** Before publishing `N+2`, the
   runtime checks whether `old` (`N`) is still referenced by any live closure,
   parked async task, or retained host root (tracked via a cheap per-generation
   live count or one GC sweep if non-zero). If **zero** references remain to
   `old`, `old` is dropped immediately and `N+2` publishes cleanly (`old`
   becomes `N+1`, `current` becomes `N+2`).
2. **Active-`old` case (a long-lived closure or parked task from `N` is still
   alive when publishing `N+2`):** The host chooses an explicit policy at
   `publish(candidate, policy)`:
   - **`ReloadPolicy::RejectIfOldActive` (default safe policy):** Returns
     `Err(ReloadError::OldGenerationStillActive { active_tasks, active_closures })`
     without touching `current`. The host can log a warning, drain/finish the
     old task, and retry—never silently leaking unbounded generations of
     `CodeImage` + JIT machine code!
   - **`ReloadPolicy::CancelOldTasks`:** Cancels any parked async tasks pinned
     to `old`, runs one collection pass to verify no `old` closures remain, and
     publishes if clean (or returns `OldGenerationStillActive` if a non-task
     `old` closure is still stored in a `static` or heap object).

> **Why this is dramatically better than unbounded N-generation retention:**
> - **Bounded memory:** At most 2 copies of bytecode + JIT machine code ever
>   exist per installation (no silent leak from a closure stashed in a `static`
>   from 20 reloads ago).
> - **O(1) generation tagging:** A closure or parked frame only needs a 1-bit
>   generation selector (`current` vs. `old`, or a small `u32` epoch checked
>   against `{current.epoch, old.epoch}`), removing `Scratch::images: Vec<Arc<CodeLease>>`.
> - **Zero cross-generation projection:** Compatibility is always a direct
>   1-step comparison between `current` and `candidate` using stable canonical
>   names and layout hashes.

---

## 6. Concrete Before / After Scenarios

### Scenario 1: Hot-Reloading a Combat Formula Under Cranelift JIT

```text
fn calc_damage(atk: i32, def: i32) -> i32 {
    // v1: atk - def
    // v2: (atk * 2) - def
}
fn tick_combat(n: i32) -> i32 {
    var sum = 0
    for i in 0..n { sum += calc_damage(i, 10) }
    sum
}
```

| Aspect | Current Model (`6eb7c931d`) | Simplified Design |
| :--- | :--- | :--- |
| Call dispatch in JIT | `call_indirect(native_call)` → `catch_unwind` → `Arc::clone(CodeLease)` → OS `remaining_stack()` × 2 → `drive_until_boundary` → callee | Single native `call [vmctx.active_jit + slot*8]` (direct machine call, ~3–5 cycles) |
| Publishing `v2` | Re-runs `DeclarationCorrespondence`, `RetainedDemands` coverage, `UpdateEvidence` validation, compiles candidate | Verifies `calc_damage` signature hash matches, compiles `v2` body, atomically swaps `active_jit[slot]` |
| Observable result | Next `calc_damage` call uses `v2` | Identical: next `calc_damage` call uses `v2` |

### Scenario 2: Allocating 100,000 `struct`s After One Reload

```text
struct Hit { target: i32, amount: i32 }
```

| Aspect | Current Model (`6eb7c931d`) | Simplified Design |
| :--- | :--- | :--- |
| Before first reload (`epoch == 0`) | 1 page-slot allocation (~fast) | 1 page-slot allocation |
| After any reload (`epoch > 0`) | Page-slot allocation **+ `HashMap<GcSlot, u64>` insert on every struct + full `HashMap::retain` on every GC sweep** (`StructureOrigins`) | Identical to `epoch == 0`: **zero `HashMap` insert, zero extra GC sweep work** |
| Preserved guarantee | Layout safety across reload | Identical: layouts are frozen at publication, so every live `Hit` has the exact same layout regardless of epoch |

### Scenario 3: Calling a Captured Closure 1,000,000 Times Across a Reload

```text
val f = |x: i32| -> i32 { calc_damage(x, bonus) }
```

| Aspect | Current Model (`6eb7c931d`) | Simplified Design |
| :--- | :--- | :--- |
| Creating `f` | Allocates closure object + inserts `(GcSlot, (Arc<CodeLease>, BodyIndex))` into `CallableTable` `HashMap` | Writes `(body_id / code_ptr, gen_epoch)` inline in closure header; zero `HashMap` |
| Invoking `f(x)` | `CallableTable` `HashMap` lookup + lineage check + **full structural `Vec<Ty>` signature comparison** + `copy_within` arg shift | Reads inline `code_ptr` / `body_id` directly; zero `HashMap`, zero `Ty` comparison |
| After reloading `calc_damage` to `v2` | `f`'s body stays on `v1`, its inner call to `calc_damage` selects `v2` | Identical: `f`'s body runs from `old`, its inner `CallDirect` selects `v2` via `active_funcs`/`active_jit` |

### Scenario 4: Live `static` Counter + Parked Async Task Across Reload

```text
static mut HITS: i32 = 0
async fn handle_quest() -> i32 {
    await_event().await
    HITS += 1
    calc_reward(HITS)
}
```

- **Publish `v2`** (changes `calc_reward` body; `HITS` stays `i32`):
  - `HITS` keeps its live runtime count (initializer is not re-run or
    bytecode-compared).
  - The parked `handle_quest` task stays pinned to `old` (`v1`); when
    `await_event()` resolves, it increments `HITS` and calls `calc_reward`
    through `active_funcs`, getting the **`v2`** reward formula.
- **Publish `v3`** while that `v1` `handle_quest` task is *still* parked:
  - Default `RejectIfOldActive` returns `Err(OldGenerationStillActive)` so the
    host knows a `v1` task is still holding `old`; once `handle_quest` finishes
    (or under `CancelOldTasks`), `v3` publishes immediately and frees `v1`.

---

## 7. Artifact Verification & Dual-Entry Trust Model

### 7.1 Separating Memory-Safety Verification from Reload Certificates

Static, unboxed, exact-GC runtimes (JVM, .NET CLR, WebAssembly) differ from
dynamically tagged runtimes (Lua, Python, Erlang): because Kagari stores raw
`u64` scalars alongside raw `NonNull<ObjHeader>` pointers (`GcSlot`), executing
unverified or corrupted bytecode without runtime type checks would risk
undefined behavior (e.g., tracing an uninitialized `GcSlot` or treating an
integer as a heap pointer).

Kagari's current `.kbc` loading mixes two completely different checks:

1. **Memory & type safety verification**
   ([`kagari-bytecode/src/verify/`](../crates/kagari-bytecode/src/verify/)):
   valid opcodes, jump targets, slot bounds, scalar vs. ref bank separation,
   definite ref initialization before safepoints, and field/call signature
   agreement. **This is what enables the runtime and JIT to run unchecked fast
   paths safely.**
2. **Reload anti-tamper certificates & canonical re-encoding**
   ([`kagari-bytecode/src/evidence/`](../crates/kagari-bytecode/src/evidence/canonical.rs)):
   proving that a `.kbc` artifact did not forge its `UpdateEvidence` inventory
   or alter `static` initializer bytecode. **This is unnecessary for ordinary
   deployment and drives ~42 ms of `.kbc` cold-startup overhead.**

### 7.2 Dual-Entry Loading (Modeled After Wasmtime)

Following Wasmtime's separation between validated loading (`Module::new`) and
pre-verified deserialization (`unsafe fn Module::deserialize`), Kagari exposes
two explicit loading boundaries after retiring `UpdateEvidence`:

| Entry Point | Verification Performed | Intended Consumer |
| :--- | :--- | :--- |
| **Safe default:** `Program::load_bytes(bytes)` | Lightweight linear memory/type-safety verifier (`verify/` only; no `UpdateEvidence` certificate or canonical re-encoding). Guarantees corrupted or mismatched `.kbc` bytes return `Err` and never cause Rust UB. | External `.kbc` files, user plugins, CLI `kg run`, development hot reloads. |
| **Trusted fast path:** `unsafe fn Program::load_trusted_bytes(bytes)` (and embedded `core.kbc` / `std.kbc`) | Header magic/format version check only; skips bytecode verification under an explicit Rust `unsafe` precondition that bytes were produced by a matching trusted build. | Binary-embedded `core.kbc`/`std.kbc` and host-signed production server bundles needing minimal cold startup. |

In both paths, once a `Program` is admitted, the interpreter and Cranelift JIT
**fully trust** its verified layouts, slot bounds, and signatures—eliminating
redundant runtime re-checks on the hot path.

---

## 8. Code & Startup Impact (What Retires vs. What Stays)

| Component | Disposition | Estimated Impact |
| :--- | :--- | :--- |
| `kagari-exec/src/updates/` (~5.3k LOC) | **Retire** (replace with ~300 LOC canonical name/layout/signature compatibility checker) | -5,000 LOC |
| `kagari-bytecode/src/evidence/` (~4.3k LOC) | **Retire** (drop `UpdateEvidence` wire certificate & canonical re-encoding) | -4,300 LOC + major `.kbc` cold-start speedup |
| `kagari-exec/.../correspondence/` (~0.6k LOC) | **Retire** (no pair-specific ID projection) | -600 LOC |
| `kagari-runtime/src/code/demand*` & `reload.rs` projection | **Simplify** to 1-step `current` vs. `candidate` table check | -700 LOC |
| `kagari-runtime/src/heap/structure_origins.rs` | **Retire** | Eliminates post-reload per-struct `HashMap` insert & GC sweep |
| `kagari-runtime/src/heap/callables.rs` `HashMap` | **Replace** with inline closure header metadata | Eliminates per-closure-call `HashMap` lookup |
| `Scratch::images: Vec<Arc<CodeLease>>` & `CallFrame::image` | **Simplify** to 2-generation (`current` / `old`) reference | Simplifies interpreter, parking, and JIT frame ABI |
| `kagari-bytecode/src/verify/` (~5.5k LOC) | **Keep** for safe `load_bytes`; bypass on `unsafe load_trusted_bytes` and embedded Core/Std | Preserves Rust host memory safety while unlocking fast startup and unchecked runtime execution |
| `active_funcs[slot]` atomic publication (`SharedProgram`) | **Keep & extend** with `active_jit[slot]` + atomic `epoch` fast-check (no per-entry `Mutex`) | Core hot-reload hot path stays ~1 instruction |

---

## 9. Open Decisions Before Adopting This Contract

Before scheduling implementation, two product choices should be explicitly
confirmed:

1. **Old-generation policy on a 2nd consecutive reload (`N → N+1 → N+2`):**
   Keep `RejectIfOldActive` as the default (with opt-in `CancelOldTasks`), or
   allow a bounded configurable ring (e.g., `MAX_GENERATIONS = 2` default,
   optionally raiseable to `K` for hosts that stash long-lived closures in
   `static`s)?
2. **Reflection per-instance generation metadata:**
   Is `structure_generation(slot)` required by any real consumer? Removing it
   eliminates `StructureOrigins` completely; if a future tooling consumer ever
   needs it, it should be opt-in or derived from page metadata rather than a
   per-struct `HashMap`.
