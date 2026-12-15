# Cranelift JIT & Unified Native Backend Architecture (`J01`–`J06`)

**Status:** architecture rebased onto the Compact split-bank runtime on
2026-12-10 and reconciled against crate dependency gates, outer execution
eligibility, shared Runtime admission, successor preparation, panic/unwind
containment, and AOT mount protocol requirements. `J01`–`J05` are implemented
and accepted locally on Windows x86_64; see the progress ledger for CI limits.
This plan replaces the retired Oct 2026 `MIR + Value` draft. The [roadmap](implementation-roadmap.md#cranelift-synchronous-execution)
owns queue placement and is synchronized with this scope; this document owns
architecture, the four-entry call/admission contract, ABI/GC/reload/publish
invariants, phase order (`J01`–`J07`), and acceptance criteria.

On 2026-12-11 the user authorized **J07: synchronous JIT in scheduled execution**
after IP14's real-browser Stop/Reset validation. The bounded change reuses current
native entries, preserves interpreter-only async resumes and observed drives,
and does not add AOT scheduling, native suspension or a new calling convention.

## 1. Locked Architectural Decisions

Four foundational decisions govern `J01`–`J06` and reconcile the previously
deferred [native execution API boundary review](implementation-roadmap.md#deferred-native-execution-api-boundary-review):

1. **Preserve strict crate dependency boundaries (zero gate relaxation):**
   - Existing feature gates
     ([scripts/check_features.py:133-159](../scripts/check_features.py#L133-L159))
     forbid `kagari-runtime → kagari-codegen*` and
     `kagari-codegen* → kagari-bytecode / kagari-runtime`. Do **not** relax pure
     Runtime, AOT-loader, or codegen gates to build JIT.
   - `kagari-exec` owns the shared ABI/projection/product contracts (`JitImage`,
     `NativeCodeOwner`, and projected scalar bodies). `kagari-codegen` owns the
     `unsafe CompactJitCompiler` contract. `kagari-bytecode` projects verified Compact bodies into `kagari-exec`
     descriptors/sinks without adding any `codegen → bytecode` edge.
   - `kagari` (SDK) wires JIT preparation under a dedicated source-free **`jit`
     feature** (distinct from `source` and `native` which currently pulls
     `kagari-compiler`). Validate **three separate dependency graphs** (normal
     + build): pure interpreter (`--no-default-features`), AOT-loader-only
     (`--no-default-features --features aot-load`), and source-free JIT
     (`--no-default-features --features jit`, forbidding `kagari-compiler`,
     `kagari-mir`, `kagari-sema`, `kagari-source`).
   - Keep the existing scalar AOT ABI untouched until `J06`, then replace it as
     one coherent mount-protocol cutover.
2. **Outer backend eligibility remains separate from scheduling policy:**
   - [IP14 await-only driving](interpreter-performance-plan.md#ip14--await-only-driving-in-progress)
     removes transfer budgets and `drive_bounded`. J07 extends eligibility without
     changing suspension:
     - Unobserved top-level synchronous host entries (`Runtime::call`,
       `run_entry`) may use JIT;
     - An unobserved `drive_ready()` of a JIT installation may enter eligible
       synchronous bodies. Async resumes and resumed mid-body PCs stay interpreted;
     - `drive_observed(observer)` withholds native capability for the entire
       drive, including private branches. AOT installations retain their prior
       interpreter-only scheduling; the browser has no JIT backend;
     - Synchronous Host/Native reentry **inherits the outer execution's
       backend eligibility** (and still never suspends).
   - **JIT synchronous frames never suspend** (zero OSR/deoptimization).
     Scheduled execution parks only on unfinished awaits; loops, ordinary calls
     and ready awaits continue without slicing or automatic CPU fairness.
     Playground Stop/Reset terminate and replace the Worker; they do not rely
     on VM quanta. IP14 adds neither `yield_now` nor `SharedArrayBuffer`
     cancellation. J07 separately admits synchronous JIT calls in the scheduler.
3. **Reuse Runtime admission & poll first; defer unmeasured fast paths:**
   - `J01` reuses Runtime's existing shared admission (`reserve_chain`) and
     `poll` directly rather than inventing a second limit ledger, a combined
     `poll_flag`, generated-code inline admission, or unverified 8-register
     `CallConv::Fast` assumptions before measuring.
   - Maintain a verifiable machine-stack safety boundary (distinct from
     language-level `Limits.bytes` / `StackOverflow`; never fake language-level
     `StackOverflow` with a guard-page probe or hardware trap).
   - Defer combined `poll_flag`, generated-code inline admission, and
     register-layout micro-optimizations until post-`J03` measurements prove
     their value.
4. **Separate three binding/publish contracts & cover both update entrypoints:**
   - **Body-pinned `CodeLease` bindings:** module string constants
     (`LoadString`/`LoadStringWide`) and `CallHelper` targets follow the
     executing body's exact `CodeLease` (so a retained `v1` body reads `v1`
     literals and calls `v1` helpers).
   - **Active-installation dispatch:** ordinary `CallDirect` selects the
     currently adopted image's implementation (so a retained `v1` body's
     ordinary calls invoke `v2`).
   - **Common successor preparation & `native-required` entry scope:** hook JIT
     compilation into the shared successor preparation path used by **both**
     `prepare_update` and `prepare_update_with`, distinguishing three outcomes:
     1. *Unsupported body:* `native-required` applies **only to the explicitly
        requested entry**, never as a whole-image coverage gate (an unrelated
        `async` or unsupported body in the same candidate image must not block
        a supported scalar entry!). Under hybrid policy, unsupported bodies are
        marked interpreter-only (`None`); if the **explicitly requested entry**
        itself is unsupported under `native-required`, reject before any script
        effects (never silent fallback). Under J07, unobserved JIT scheduling and
        its synchronous reentry can use eligible entries; observed/AOT scheduling
        remains interpreted.
     2. *Compiler error or cancellation:* abort preparation, do **not** publish,
        leave active image untouched;
     3. *Stale publish:* discard candidate `StagedProgram` and its `JitImage`,
        leave active image untouched.
   - **Single JIT path / legacy exit schedule:** migrate `kg run --jit` onto the
     unified `Engine` JIT entry once `J03` supports multi-function entries.
     Migrate the other SDK `program::native::link_entry` consumers (benchmarks,
     examples and tests) in the same phase and delete that JIT entry point.
     Retain only the Runtime's single-entry native mount for scalar AOT until `J06`.
   - `CompactJitCompiler` / compiled product constructors explicitly inherit the
     existing **`unsafe` backend trust contract**: `BackendConfiguration`
     fingerprints verify configuration compatibility, never that raw function
     pointers obey the declared ABI or no-unwind invariant.

## 2. Crate Ownership & Dependency Graph

```mermaid
flowchart TD
    Base["kagari-base / kagari-types"]
    Exec["kagari-exec (JitAbi, ProjectedBody sink, NativeCodeOwner, JitImage)"]
    Bytecode["kagari-bytecode (VerifiedCompactProgram -> Exec projection)"]
    Codegen["kagari-codegen (unsafe CompactJitCompiler trait)"]
    Cranelift["kagari-codegen-cranelift (Exec projection -> CLIF, JITModule / ObjectModule)"]
    Runtime["kagari-runtime (Interpreter, GcHeap, CodeLease, JIT driver & helpers)"]
    SDK["kagari (SDK: optional source-free `jit` feature wires projection + Cranelift into Engine)"]

    Base --> Exec
    Base --> Bytecode
    Exec --> Bytecode
    Exec --> Codegen
    Codegen --> Cranelift
    Exec --> Runtime
    Bytecode --> Runtime
    Runtime --> SDK
    Bytecode --> SDK
    Cranelift -. "jit feature only" .-> SDK
```

| Crate | Owned responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari-exec` | `#[repr(C)]` `JitVmCtx`, `HelperTable`, `NativeCodeOwner`, `JitImage` / per-body metadata, verified projection sink/IR, `HeapLayoutContract` (when needed) | Cranelift types, private GC internals, `kagari-bytecode` |
| `kagari-bytecode` | Independent verification of Compact bytecode and projecting verified bodies into `kagari-exec` descriptors/sinks | `kagari-codegen*`, `kagari-compiler`, `kagari-mir` |
| `kagari-codegen` | `unsafe trait CompactJitCompiler` consuming `kagari-exec` projections and producing `JitImage` / object products | `kagari-bytecode`, `kagari-runtime`, source frontends |
| `kagari-codegen-cranelift` | `Exec projection → CLIF` translator, `JITModule` / `ObjectModule` emission, `CodeMemory` (`Arc<dyn NativeCodeOwner>`) | `kagari-bytecode`, `kagari-runtime`, `kagari-compiler`, `kagari-sema`, `kagari-mir`, private GC offsets |
| `kagari-runtime` | `CodeLease::jit: Option<JitImage>`, shared successor preparation hook, `allow_jit` eligibility, `Execution::run_jit`, `HelperTable`, internal `JIT ↔ Interp` return mode | `kagari-codegen*`, `cranelift-*`, `kagari-compiler` |
| `kagari` / `kagari-cli` | Optional source-free `jit` feature wiring `kagari-bytecode` projection + `CraneliftBackend` into `Engine` behind stable public handles; AOT bundle packaging/loading (`J06`) | Pulling `kagari-compiler`/`kagari-mir` into source-free `jit` or `aot-load` |

## 3. Unified Four-Entry Call, Admission, Return & Failure Contract

Every call crossing or staying inside JIT shares **one single admission and
semantics contract** with the interpreter:

| Entry route | Image / Lease selection & `allow_jit` | Poll & Shared Physical Admission | Return transport | Frame identity, Cleanup & Recoverability |
| --- | --- | --- | --- | --- |
| **1. Host entry** (`Runtime::call`, `run_entry`) | Active adopted image on this actor (`self.adopt()` before entry); sets `allow_jit = true` when unobserved | Poll at entry; shared Runtime admission (`reserve_chain` covering both banks, frames, retained leases, committed `Limits.bytes`) **plus** explicit machine-stack safety bound | `Return*` polls **before** reading/publishing result; host exit runs `check_parkable` and creates public `Value::Ref` root only when crossing out to Rust host | Frame records `(lease_id, body_index, word_pc)`; failure/cancel pops entry suffix, releases roots, preserves exact `Location` & `FaultOrigin` |
| **2. Ordinary script call** (`CallDirect`) | Active adopted image's current target for `stable_slot` (even when caller is a retained older `CodeLease`!); inherits `allow_jit` | **Caller polls at call PC first**, then invokes shared Runtime admission (exact overlapping dual-bank ends + frame & lease counts, even for scalar leaf functions) + machine-stack bound before committing callee frame | `Return*` polls **before** reading/publishing result; returns via **internal call-return mode** directly into caller's protected destination (NO host-exit `check_parkable`, NO public `RootSlab` root—scalars via `(status, i64)`, references via protected slots!) | Frame records `(target_lease_id, body_index, word_pc)`; caller frame keeps call PC; admission failure commits zero partial frame; fault pops callee suffix |
| **3. Exact-lease helper call** (`CallHelper`) | **Caller's own exact `CodeLease`** (never active installation's `dispatch`!); inherits `allow_jit` | Same poll-then-admit order via shared Runtime admission; resolves helper `BodyIndex` in caller's `CodeLease::jit` (or interpreter on that exact `CodeLease`) | Same internal call-return mode (no host-exit escape check) | Frame records `(caller_lease_id, helper_body_index, word_pc)` so a retained `v1` body calling its `v1` helper executes `v1` |
| **4. Synchronous Host/Native reentry** | **Preserves outer adopted image** (never adopts mid-call); **inherits outer `allow_jit`** (so scheduler-driven reentry stays on interpreter!) | Checks outer remaining limits + machine-stack headroom; opens isolated nested frame suffix without touching outer frames, roots, or Host loans | Returns cleanly across reentry boundary; outer caller reloads any cached `Scratch.refs` pointer on return | **Three rules:** (a) *Cleanup:* clean only nested suffix & inner roots/borrows; (b) *Terminal faults:* `Cancelled`, `StackOverflow`, `AllocationFailure`, etc. override a Native provider returning `Ok(...)` (outer result slot unpublished); (c) *Panics:* `catch_unwind` inside every `extern "C"` helper → return panic status → `resume_unwind` only after returning to Rust (see [`Invocation::helper`](../crates/kagari-runtime/src/vm/jit.rs#L274-L290)) |

## 4. Core Data Structures, Execution Eligibility & Reload Compilation

### 4.1 `CodeLease`, `JitImage`, and Shared Successor Preparation

- **Who owns JIT preparation:** `Engine` and `SharedProgram` store an optional
  type-erased preparation hook (installed by `kagari` under the `jit` feature,
  keeping `kagari-runtime` free of `kagari-codegen*`).
- **Initial link & both update entrypoints (`prepare_update` & `prepare_update_with`):**
  - Both update entrypoints flow through the same successor preparation helper.
  - After validating the candidate against the exact committed `base` snapshot
    and computing `wire_to_stable`, the preparation hook projects verified
    bodies to `kagari-exec` and compiles one immutable `JitImage` (one
    `JITModule`) owned directly by the candidate's shared `CodeLease`
    **before** `publish`.
  - Unsupported bodies record `None` in the table. Under native-required policy
    reject only when the normal artifact entry is absent or unsupported (§1).
    Compile errors, cancellation observed during preparation, or
    stale `publish` drop the candidate `StagedProgram` + `JitImage` without
    touching the committed active image.
- **Per-actor, per-exact-body eligibility (including Debugger `D04`):**
  - Never mutate shared `CodeLease` dispatch tables to disable JIT for one
    actor or one breakpoint. Native eligibility is checked per actor and per
    exact `(lease_id, body_index)` (covering retained older bodies cleanly), and
    v1 never implies mid-function JIT→Interpreter deoptimization.

### 4.2 `JitVmCtx` & Conservative v1 ABI

This section describes the original J01–J03 rollout. For the current
allocation-only GC, optional cancellation and direct Return PC handoff, see the
[JIT ABI contract](spec/jit.md#runtime-abi-and-safepoints).

`JitVmCtx` lives on the stack of `Execution::run_jit` (single-actor,
non-`Sync`). Shared Runtime ingress owns `J01` admission and the entry poll.
The context carries one poll hook in `J01`; expand the helper contract when
later phases add actual call and effect helpers:

- **Entry & call arguments (`J01`):** do not assume Win64 `CallConv::Fast`
  places eight arguments in registers. The `J01` host C ABI passes
  `(vmctx, args_ptr, out_ptr)` and returns `status: i32` with the scalar
  result written only on success. Later reference results must travel via
  protected GC-rooted slots, not the scalar ABI.
- **Executable machine-stack admission rule (distinct from `Limits.bytes`):**
  - Reuse the underlying `stacker::remaining_stack` probe and
    `Fault::NativeStackOverflow`, not the Rust reentry predicate that accepts
    unknown bounds.
  - In `J01` (bounded call-free native frames), **before** entering generated
    code, verify remaining machine stack headroom covers the compiled frame
    plus helper safety margin; if headroom is below margin or cannot be proven,
    reject immediately with `Fault::NativeStackOverflow` leaving zero residual
    frames or published results (never substitute Windows `probestack_strategy
    = inline` page probing for this admission check!).
  - In `J03` (native-to-native calls), extend admission to track cumulative
    machine-stack consumption across nested JIT frames.
- **Safepoints (`J01`–`J03`):** share the Runtime entry poll and poll at
  projected `Poll` and `Return*` (before publishing the return value). Preserve
  back-edge and call polls when those operations enter the projection.
  Inline single-byte `poll_flag` and generated-code inline admission remain
  explicit post-`J03` measured optimizations, not `J01` prerequisites.
- **Panic containment:** every `extern "C"` helper wraps potentially panicking
  Host/GC/Native calls in `catch_unwind`. The shared Runtime
  [`Invocation::helper`](../crates/kagari-runtime/src/vm/jit.rs#L274-L290) stores
  the panic payload on the invocation and returns a failure status. Runtime
  calls `resume_unwind` only after control returns to Rust.

## 5. Phased Implementation Plan (`J01`–`J06`)

Execute strictly in order. Every phase runs interpreter-vs-JIT differential tests
(exact values, `Fault` kind, exact single `Location` on `ExecutionError`,
`FaultOrigin`, completed effects, and root cleanup), explicit test assertions
proving **which frames actually executed as JIT**, and all four local quality
gates.

### J01 — Minimal Vertical Loop: Dependency Wiring, Shared Admission & Parameterized Scalar Entry

Keep `J01` deliberately narrow—no calling fast paths, no cross-backend
reference handoff, no multi-body AOT:

- Define `JitVmCtx`, `HelperTable`, `JitImage`, and `kagari-exec` verified
  projection contracts; keep `kagari-runtime` free of `kagari-codegen*` and
  `kagari-codegen*` free of `kagari-bytecode`.
- Add source-free `jit` feature in `kagari` SDK wiring `kagari-bytecode`
  projection + `CraneliftBackend` into `Engine` (initial link + shared
  successor preparation for **both** `prepare_update` and
  `prepare_update_with`), keeping stable public handles and leaving old scalar
  AOT untouched until `J06`.
- Implement outer backend eligibility (inherited by synchronous reentry,
  independent of scheduling policy), shared Runtime admission (`reserve_chain`)
  and `poll` reuse, explicit machine-stack safety bound + Windows
  `probestack_strategy = inline`, `catch_unwind` panic-containment trampoline,
  and straight-line parameterized scalar lowering (`Unit`, `Bool`, `i32`,
  `i64`, `f64`).
- **Exit:**
  - All three dependency-graph checks pass (`pure interpreter`,
    `aot-load-only`, and `source-free jit` with zero `kagari-compiler`/
    `kagari-mir`);
  - Parameterized scalar entries execute natively on Windows x86_64 and via a
    new lightweight **macOS ARM64 ABI smoke CI job** added in `J01` (full
    platform matrix stays in `J06`), asserting actual JIT execution;
  - **`native-required` entry scope:** verify with the same entry that (a) an
    unrelated unsupported body in the same image still allows the scalar entry
    to run natively, and (b) an unsupported requested entry is rejected before
    any script effects;
  - **Executable machine-stack rejection:** verify insufficient/unprovable
    headroom returns `Fault::NativeStackOverflow` with zero residual frames or
    results (independent of Windows inline page probing);
  - **"Cancel at `ReturnScalar` delivers no result to caller"**, single-frame
    capacity limit parity, and atomic compile-error/stale-publish handling
    across both `prepare_update` and `prepare_update_with` pass;
  - **`allow_jit` inheritance without `J05` marshaling:** route via
    **interpreted outer `CallNative` → Rust provider → reenters the same
    JIT-eligible scalar callback**, once from a synchronous Host entry (`JIT`)
    and once from a scheduler-driven task (`Interpreter`), asserting actual backend
    on both.

### J02 — Complete Scalar Operations & Control Flow

Bytecode owns reachable block discovery and projects exact scalar operations and
word PCs from the verifier seal. Exec owns the source-independent CFG and the
in-process trap/poll ABI. Use the locked Cranelift frontend 0.137.1
[`FunctionBuilder` variables and sealing](https://docs.rs/cranelift-frontend/0.137.1/cranelift_frontend/struct.FunctionBuilder.html)
for slot merges. The argument-loading prologue is distinct from block zero so
back edges cannot reload ingress arguments. Compact verification proves reachable
slot initialization; the CLIF builder does not re-verify it.
[`Switch`](https://docs.rs/cranelift-frontend/0.137.1/cranelift_frontend/struct.Switch.html)
lowers contiguous ranges to jump tables and other keys to branch searches, using
the complete Compact carrier before guarded table-index narrowing. No second MIR
or scalar layout model is needed.

- Lower full Compact CFG (`Jump`, `JumpBack`, `JumpIf*`, `JumpIfLtI32*`,
  `ForLoopI32`/`ForLoopI64`, `Switch` via Cranelift `br_table` / sparse branch).
- Lower all scalar widths (`i8`..`i64`, `u8`..`u64`, `f32`, `f64`, `bool`):
  - Width- and sign-exact overflow checks (`u8` `127+1 = 128` succeeds, `255+1`
    traps; signed `sadd_overflow`/`ssub_overflow`/`smul_overflow`);
  - Guarded `div`/`rem` (`rhs == 0` and signed `MIN / -1` checked before
    hardware `sdiv`/`srem`; defer constant-divisor multiply-shift strength
    reduction to post-`J03` measured optimizations);
  - Exact Kagari conversions (wrapping/truncating narrowing, saturating
    float→int, `NaN → 0`); range-check the full independent shift count before
    reducing it. For floating remainder, use a leaf Rust helper through
    `JitVmCtx`: CLIF has no matching operation and expansion through division
    and truncation changes large quotients and signed zero.
  - Fused `ForLoop` committing step before polling back-edge, preserving
    distinct step PC vs. `FaultOrigin::ForLoopBackEdge`.
- **Exit:** enter hot scalar loop bodies directly (or via call-free loop
  fixtures—since `arithmetic.kgr` and `branches.kgr` call hot functions from
  `main`, their full-stack `main → hot` coverage moves to `J03`) asserting
  actual JIT execution, exact conversion values, narrow unsigned/signed
  overflow, `/0` & `MIN / -1`, `ForLoop` `FaultOrigin`, and loop cancellation.

### J03 — Scalar Direct Calls, Exact `CallHelper`, Mixed `JIT ↔ Interp` & Reload

- Emit `CallDirect` (active adopted installation), `CallHelper` (caller's exact
  `CodeLease`), and reload-safe self-tail enforcing all `can_reuse_tail` rules,
  using **shared Runtime admission semantics** (exact overlapping dual-bank
  outgoing windows + frames + leases; admission failure leaves zero
  half-committed frame) plus cumulative machine-stack consumption checks across
  native-to-native calls.
- Migrate `kg run --jit`, benchmark and example callers to the unified `Engine`
  JIT path and delete the old SDK `program::native::link_entry`. Keep the Runtime
  single-entry AOT mount until `J06`.
- **Exit:** full-stack `arithmetic`, `branches`, `calls`, `fibonacci`,
  `tail_recursion`, `helper`, `concrete_generic`, `call_multi_arg_scalar` run
  natively (asserting JIT on caller and callee); **tight overlapping outgoing
  window call succeeds right at `Limits.bytes`**, over-limit fails cleanly
  without committing a partial frame, and cumulative native recursion hits
  `Fault::NativeStackOverflow` cleanly; scalar `JIT → Interp → JIT` passes;
  **same public handle runs `v1` JIT → publish `v2` runs `v2` JIT → rejected
  update keeps running `v2` JIT** (asserting actual JIT each time); `kagari-web`
  and `drive_ready` lifecycle, cancellation and failure-delivery tests remain green
  under the IP14 await-only contract (no automatic CPU-fairness requirement).

### J04 — Internal Reference Return, Rooted Ref Windows, Literals & Heap Helpers

- Add an explicit **internal return boundary** in the interpreter
  ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs)): skip host-exit
  `check_parkable` when returning from `Interp → JIT` while keeping the
  returned `GcSlot` continuously rooted in a protected slot (never passing
  references in `(status, i64)`).
- Implement exact `callee_ref_base + ref_frame_slots` windows, overlap-window
  clearing/restoration on entry/return/trap, real `Scratch.refs.len()` sync
  before `poll_heap`, and provenance-safe `LoadString`/`LoadStringWide` reading
  from the executing body's exact `CodeLease` module literal table (never
  lowering `GcSlot` to integer `iconst`).
- Define explicit scalar input marshaling/materialization for helpers such as
  `ArrayRepeat` ([arrays.rs:195-214](../crates/kagari-runtime/src/vm/arrays.rs#L195-L214))
  that currently read from `Scratch.scalars`.
- Wire allocating, Host-checked and aggregate/array/enum/cell operations
  through existing runtime helpers. In P1 both `Ok` and `Err` use ordinary
  `MakeEnum`; no Result-specific opcode, Native transfer or origin lane is
  needed. Preserve exact fault PCs independently of enum payloads. Introduce
  `HeapLayoutContract` inline fast paths only if post-`J04` measurements prove
  the need.
- Validate forced GC at every helper safepoint, alias mutation, Host-storage
  rejection, and strict-provenance Miri on runtime root/helper boundaries.
- **Exit:** `struct_field_*`, `array_i32_rw`, `array_ref_rw`,
  `array_ref_rw_host`, `enum_match`, `string_eq_same_ref`,
  `string_eq_different_length`, `string_eq_equal_length`, `option_chain`,
  `result_chain`, `call_multi_arg_ref`, and **scoped Host reference return across
  `JIT → Interp → JIT`** pass with asserted JIT execution. The [P1 propagation
  witness](../crates/kagari/tests/compact_jit/reference_calls.rs) checks the outer
  `Err` payload and native entries for `main`, `produce`, `Try::branch` and
  `FromResidual::from_residual`. The Core `?` intrinsic is planned for P2.
  The unchanged `byte_state` benchmark originally emitted two Native reads in
  its hot loop.
  Since [builtin subscript lowering](stdlib-expansion-plan.md#collection-execution-work),
  J05 checks scalar array reads and writes there and retains a separate
  `native_call` check for Native staging.

### J05 — Closures, Interfaces, Native Marshaling, Statics, Panic & Host Reentry

- Implement JIT-to-Native staging (marshaling scalar args into `Scratch` call
  windows for `CallNative`, rooting returned references across callback GC,
  restoring caller windows on failure) and helper-owned `LoadStatic`/
  `StoreStatic` (preserving `Cell::ReadyRef`'s heap static-root bank
  [vm/statics.rs:35](../crates/kagari-runtime/src/vm/statics.rs#L35)).
- Wire `MakeClosure`, `CallClosure`, `MakeInterface`, `UpcastInterface`,
  `CallInterface`, and `HostGetField*`/`HostSetField*` through shared runtime
  helpers. Existing reflective Host entry uses the same checked boundaries;
  this phase does not add script reflection.
- Enforce panic containment (`catch_unwind` → status → Rust `resume_unwind`,
  allowing host catch-and-reuse of the actor) and terminal reentry fault
  precedence.
- Expose actor-local entry exclusions keyed by exact `(image_id, body_index)`.
  This neither mutates shared images nor requires the interactive debugger
  `D04` or mid-frame JIT inspection.
- **Exit:** `byte_state`, `string_constants`, `string_calls`, `string_concat`,
  `string_eq_equal_distinct`, `closure_*`, `capture_cell`, `interface`,
  `interface_poly`, `native`, `host_callback` pass with asserted JIT execution;
  **retained `v1` closure reads `v1` literal + calls `v1` `CallHelper` + calls
  ordinary `v2` `CallDirect` that traps** (verifying both dispatch routes,
  exact failing `Location` on `ExecutionError`, and `v1` literal identity);
  **reentry cancellation ignored by provider returning `Ok`** asserts script
  still fails cancelled with outer result slot unpublished; **Host provider
  panic** unwinds cleanly back to Rust without crossing `extern "C"` and
  preserves actor cleanup/reuse.

### J06 — Multi-Body Windows AOT Mount Protocol, 47-Workload Harness & CI Gates

- **AOT mount protocol cutover (Windows x86_64 MSVC):** replace the single-entry
  scalar AOT producer/manifest/loader (including the Runtime's single-entry
  `Engine::link_native_entry`) with a
  bounded per-body table, complete `.kbc` binding, DLL code lease, explicit
  native-required vs. fallback policy, and atomic mount—reusing the same
  `Exec projection → CLIF` translator via `ObjectModule`. Cover Windows
  `/NOENTRY` + `/NODEFAULTLIB` large-frame stack probing and libcall linking.
  Non-Windows AOT dynamic loaders (`.dylib`/`.so`) remain explicit post-`J06`
  work.
- **Mandatory compiler-free AOT acceptance:** launch a standalone process built
  without `kagari-compiler` or `kagari-codegen*`, load the multi-body AOT
  bundle, execute cross-body calls **observing actual backend execution (not a
  hardcoded Native label) to prove both caller and callee bodies ran from the
  loaded DLL**, and test a negative bundle whose `.kbc` digest is valid while
  callee metadata is corrupted (proving per-body verification, not early hash
  rejection).
- **47-workload 3-way benchmark & CI acceptance:** update
  `benchmarks/` so `uv run python scripts/bench.py run matched --all-native`
  reports 3-way **Interpreter vs. JIT vs. AOT** across all **47 matched
  workloads** (`7 original + 11 forms + 29 micros`), tagging each row
  explicitly as **full-native / mixed / explicitly
  unsupported** (without requiring every row to be 100% native or rewriting
  stdlib native providers) and separating preparation time, code memory, and
  steady-state execution time in [performance-baseline.md](performance-baseline.md).
- **Full platform CI matrix:** expand the `J01` macOS ARM64 smoke job to the
  complete macOS ARM64 + Windows x86_64 + Linux differential JIT + ABI matrix,
  then update [spec/jit.md](spec/jit.md), [spec/codegen-backend.md](spec/codegen-backend.md),
  and [spec/aot.md](spec/aot.md).

### J07 — Synchronous JIT in scheduled execution (in progress)

**Scope:** after adoption, an unobserved drive of a JIT installation lends its
existing `ActorNative` to scheduled tasks and structured branches. Existing
fresh-frame, async-body, entry-PC, exclusion, root and lease checks still select
the backend. Observed drives withhold that capability for their entire duration,
including private branches and synchronous Host/Native reentry. Bytecode and AOT
installations retain their prior scheduler behavior.

**Required correction:** native poll must record its actual PC on successful
returns as well as failures. A scheduler result can be cancelled after the return
poll but before publication; its `ReturnSite` must identify the actual Return,
not a stale call/entry PC. Keep the existing panic/status boundary and fault origin.

**Finite validation:** strengthen existing source-free actual-Cranelift entry,
async reload/GC, observer/reentry, small-stack recursion and post-return
cancellation tests. Verify native entry counts, precise values and locations,
cleanup/reuse and AOT fallback. Run focused tests, structure, formatting, dependency
boundaries and workspace all-target Clippy; full backend/platform matrices remain
CI-only. This is capability coverage, not a promised performance improvement.

**Local acceptance (2026-12-11):** implementation and selected checks pass. No
JIT suspension, OSR, `yield_now`, new ABI, optimization-level change or general
permission matrix is part of J07. Full backend/platform matrices remain CI-only.

- `cargo test -p kagari-runtime --lib jit --no-fail-fast`: 12 cases initially
  passed; the new branch shim's expected unoptimized projection was corrected
  to include its entry poll/copy, and its focused rerun passed. The AOT fallback
  and exact old-code cases remained unchanged and passed.
- `cargo test -p kagari-runtime --lib vm::driver::tests --no-fail-fast`: 13 passed,
  including native-success cancellation before publication at the exact Return PC.
- `cargo test -p kagari-runtime --lib vm::tests::async_execution --no-fail-fast`:
  26 passed, retaining real Await, roots and reload semantics.
- Actual Cranelift: `cargo test -p kagari --features jit,stdlib --test compact_jit
  jit_host_reentry --no-fail-fast` and the `--features jit` / `native_recursion`
  selection each passed. They cover synchronous scheduler entry, observed reentry
  exclusion, stack exhaustion, cancellation and actor reuse.
- `cargo test -p kagari --features jit --test async_facade scheduling:: --no-fail-fast`:
  four cases initially passed; the retained static fixture exposed differing
  initial/export and update optimization settings. Reusing the initial lowering
  configuration fixed that test, whose focused rerun passed. The same five-case
  selection without `jit` also passed. Initializer validation was not weakened.
- `uv run --locked python scripts/check_features.py --jit-only` passed the
  standalone source-free consumer, including queued entry native counts and a
  returned root. `--boundaries-only` passed the separate dependency checks.
- Workspace all-target Clippy, Rust formatting, structure checks and diff checks
  passed without adding exceptions. Changed `.kgr` fixtures were formatted with
  `kg fmt --newline lf`. No throughput improvement is claimed.

IP14's Chrome Worker and UI acceptance is recorded in the
[interpreter plan](interpreter-performance-plan.md#ip14--await-only-driving-in-progress).
After the J07 source changes, `node site/scripts/wasm-products.mjs` refreshed both
WASM modes; the `wasm-infinite-stop-reset-recovery` Worker case passed again.
The refreshed `npm run build` and `playground-browser.mjs --samples 1` passed all
nine UI/provenance checks. These use Chrome 158.0.8127.108 on Windows x64 and do
not enable browser JIT or establish a timing improvement. Generated products and
reports remain under ignored directories.

The separate whole-site check has existing host-guide metadata/source-link failures;
J07 does not repair or waive them.

## 6. Explicit Non-Goals for v1 (Measured Follow-Ups)

- **Inline combined `poll_flag`, generated-code inline admission, constant-
  divisor multiply-shift strength reduction, `HeapLayoutContract` inline heap
  accesses & wide register-passing tuning:** evaluate only after `J03`/`J04`
  measurements prove their overhead is material.
- **Tiered hotness-based / background JIT compilation & non-Windows AOT loaders.**
- **Native suspension and OSR deoptimization:** J07 admits only synchronous JIT
  frames during unobserved JIT scheduling. Async resumes, observed drives and AOT
  scheduling still interpret; no native stack survives an Await.
- **Cross-function inlining, speculative devirtualization & enum/Option/Result unboxing**
  ([enum-layout-design.md](enum-layout-design.md)).

## 7. Validation & Quality Gates

Every implementation checkpoint (`J01`–`J06`) runs focused affected tests plus:

```text
uv run --locked scripts/check_structure.py
uv run --locked python scripts/check_features.py --boundaries-only
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

- **Three dependency graphs (`J01`+):** pure interpreter, AOT-loader-only, and
  source-free `jit` (normal + build).
- **Miri gate (`J04`+):** strict-provenance Miri on runtime-side `JitVmCtx` /
  `Scratch.refs` / helper-table boundary tests (outside JIT machine-code calls).

## 8. Progress Ledger

- [x] Reconcile `J01`–`J06` with crate boundary gates (`kagari-exec` projection,
      SDK source-free `jit` feature), inherited `allow_jit` eligibility,
      conservative shared-admission `J01`, dual update entrypoints
      (`prepare_update`/`prepare_update_with`), panic containment, internal
      reference return boundary, multi-body Windows AOT mount protocol, and
      47-workload 3-way harness.
- [x] `J01` implementation and Windows x86_64 local acceptance. Verified
      parameterized scalar execution (including exact overflow PCs and signed
      zero), return cancellation, logical and machine-stack rejection, same
      callback through synchronous and scheduler-driven Native reentry, and
      link plus both update preparation routes (failed/cancelled/stale
      candidates leave the active image untouched). The tests check actual
      backend entry and candidate code-owner cleanup.
- [x] `J01` local gates: structure, format, workspace all-target Clippy,
      JIT-feature Clippy, diff check, all three SDK dependency graphs, and
      source-free `scripts/check_features.py --jit-only`. Sampled existing
      Runtime Native reentry and AOT mount tests, plus
      `scripts/check_aot.py` end-to-end DLL deployment, passed.
- [ ] `J01` macOS ARM64 ABI smoke CI is wired but has not run here. Complete
      workspace/feature/platform coverage remains CI. The pre-existing SDK
      Windows AOT unit target (`cargo test -p kagari --features aot-build --lib
      aot::compact::tests`) cannot resolve `crate::aot::tests` from
      `aot/compact/tests/deployment.rs`; it is outside the JIT cutover and was
      not changed. The standalone Windows deployment proof above is independent.
- [x] `J02` implementation and Windows x86_64 local acceptance. Five projection
      tests, four actual Cranelift ABI/CFG tests, six Runtime JIT tests, and six
      SDK tests passed. SDK tests compare exact values, trap kind/message and
      word PCs against the interpreter and observe native entry. For `ForLoop`,
      the backend trace distinguishes the taken-edge poll from step overflow;
      Runtime verifies distinct source spans and clean fault exits. Benchmark
      smoke checks enter the existing `arithmetic` and `branches` hot bodies
      directly with exact checksums; no benchmark timing claim is made. Sampled
      legacy native descriptor tests and interpreter fused-loop behavior passed.
- [x] `J02` local gates: structure, Rust and fixture formatting, workspace and
      JIT-feature Clippy, diff check, all three SDK dependency graphs, and the
      independent source-free `scripts/check_features.py --jit-only` consumer.
      The existing macOS ARM64 SDK smoke runs the scalar/CFG cases in CI; it
      was not run locally. Full workspace and platform acceptance remains CI.
- [x] `J03` implementation and Windows x86_64 local acceptance. Generated calls
      stage canonical scalar arguments in the native frame and pass a Compact
      word PC; Runtime resolves active `CallDirect` or exact-lease `CallHelper`
      and owns both stack checks and frame commit. Verified self-tail reuse
      restarts block zero with the parallel argument snapshot. Projection,
      Cranelift, Runtime and SDK tests cover call-window rejection, leaf faults
      through `JIT → interpreter → JIT`, denied reuse of an old self-tail site,
      and an unchanged typed handle across publication and stale rejection.
      Actual recursion on a 512 KiB thread hits the machine-stack limit and
      leaves the actor reusable. All eight exit workloads assert exact values
      and native-frame counts: `arithmetic`, `branches`, `calls`, `fibonacci`,
      `helper`, `concrete_generic`, `tail_recursion`, and `call_multi_arg_scalar`.
- [x] `J03` migration and local gates. `kg run --jit`, original Lua benchmark
      and `architecture_baseline` use the unified SDK; the duplicate production
      single-entry JIT compiler is removed. CLI toolchain tests passed with and
      without `jit`; both original Release checksum modes passed (not timing
      evidence). The source-free consumer observes two native frames in a
      stripped artifact. Legacy scalar ABI and compiler-free Windows DLL
      deployment passed independently. Sampled scheduler fairness and
      `drive_ready` failure delivery, plus Web library tests with and without
      source, passed. Structure, Rust/fixture formatting, workspace all-target
      and JIT-feature Clippy, dependency boundaries and diff checks passed.
- [ ] `J03` macOS ARM64 native smoke and full CI matrices remain unrun locally.
      The pre-existing Windows SDK AOT unit-target issue noted under `J01` was
      not addressed; the independent `check_aot.py` deployment passed.
- [x] `J04` Windows x86_64 local acceptance. Reference-bearing bodies keep
      both outgoing banks in Runtime; heap effects use exact word PCs and a
      native-stack packet of up to two scalar inputs and one scalar output
      in this historical run. [JV02](spec/jit.md#runtime-abi-and-safepoints)
      replaces packets with scoped access to admitted Runtime banks. The shared call
      handoff restores overlapping windows and copies a reference into the
      caller's live destination before dropping the callee bank. The escape
      check is applied to external returns from either backend, not internal
      calls. Literals resolve against the executing lease. Tests verify forced
      GC with a nonfirst ref argument, scalar repeat count marshaling, alias
      mutation, leaf trap PCs and reuse, scoped Host returns and storage
      rejection. The historical J04 tests also checked the original `Err`
      constructor location. P1 removed `MakeResultErr`, `MakeErrResidual` and
      `ForwardErrOrigin` along with automatic capture. The Win64 Miri
      witness invokes the real Rust helper thunk, not machine code. All
      in-scope micro workloads assert exact results and JIT entries; an
      independent source-free consumer observes a native array-returning call.
      Projection, backend, Runtime and SDK JIT tests, sampled Host/Result,
      scheduler and CLI regressions, dependency boundaries, compiler-free
      Windows AOT deployment, and local quality gates passed. `byte_state`
      remains a `J05` gate.
- [x] `J04` scalar guard versus `1485130e1`. Release (workspace defaults),
      Rust 1.100.0/MSVC, i9-12900K, Windows 11; reused build cache, default Cargo
      parallelism. Run the original runner directly with JIT enabled on each
      retained executable in seven alternating process pairs, reversing route
      order on odd pairs. Each route has three warmups and 11 samples; compute
      ratios from paired process medians, excluding preparation. Candidate /
      baseline medians [min, max]: `entry` 1.018 [0.998, 1.073], `arithmetic`
      0.997 [0.980, 1.004], `branches` 0.989 [0.977, 1.001], `calls` 1.002
      [0.953, 1.023], `fibonacci` 0.988 [0.960, 1.024]. All checksums passed.
      The existing short-call deficit is not addressed here. Preparation is
      noisy and separate; no speedup claim for the scalar guard or managed
      code. Source-free Windows validated locally; macOS ARM64 and the full
      platform/feature matrix remain CI.
- [x] `J05` Windows x86_64 local acceptance. Scalar Native calls copy just the
      admitted outgoing snapshot, without changing scalar self-tail staging.
      Closure ingress loads the verified scalar capture prefix and user
      parameters; references remain in the Runtime banks. Dynamic script calls
      use shared stack admission, and a cold static commits its initializer
      before retrying only the original access. Tests exercise cold and warm
      statics, GC, sticky poison, exact v1 literal identity and helper
      selection (the HashValue helper interprets), a failing v2 ordinary call,
      cancellation swallowed by a Host provider, and panic cleanup with actor
      and loan reuse. `set_jit_exclusions` affects only the named actor and
      exact image/body; it does not retain images or introduce deoptimization.
      The named workloads, including unchanged `byte_state` and
      `string_concat`, assert measured JIT frame entries and checksums.
- [x] `J05` local gates. Focused projection, Cranelift, Runtime and SDK tests,
      sampled interpreter/CLI regressions, source-free JIT and compiler-free
      Windows DLL deployment, dependency boundaries, and local quality
      gates passed. Strict-provenance Miri passed the JIT root-helper and
      dual-bank Native reentry witnesses. The additional source-driven
      scoped callback unwind test passed normally but did not complete under
      Windows Miri: isolation rejects `GetCurrentDirectoryW`, and a retry
      without isolation timed out. Native code, macOS ARM64 and the full
      feature/platform matrix are not validated by local Miri.
- [x] `J05` scalar guard versus `564a643bb`, same Release machine and seven
      alternating process-pair method as `J04`; all checksums passed. The
      first integrated binary had `calls` +6.5% and `fibonacci` +5.9%. Moving
      dynamic dispatch out of the direct script path left JIT execution ratios
      (candidate/baseline median [min, max]) `entry` 0.991 [0.969, 1.098],
      `arithmetic` 0.877 [0.875, 0.892], `branches` 0.995 [0.965, 1.028],
      `calls` 1.034 [0.989, 1.623], and `fibonacci` 1.043 [0.991, 1.089].
      The largest `calls` outlier also affected interpretation. Residual
      short-call and eager preparation costs are not solved: verified link
      plus JIT preparation was about 1.31–1.43× on these cases. Do not infer
      heap/Native route speedups or attribute the arithmetic delta to an
      isolated optimization. Wider performance work remains separate from
      `J06`'s correctness and measurement cutover.
- [x] `J06` replaces the single-entry mount and retired result/status-tag ABI.
      Windows x64 SSE2 AOT emits a sparse body table through `ObjectModule`
      using the JIT translator and Runtime ingress. The independent verifier
      checks exact body owner, entry PC and eligibility before the DLL opens.
      SDK tests pass valid-digest callee corruption against an inert image to
      distinguish metadata rejection from OS loading, and check failed and
      cancelled publication cleanup. Runtime tests cover required-entry policy,
      bytecode fallback on update, exact retained closure execution and old
      image-owner release, and scheduler frame observation across slices.
- [x] `J06` Windows deployment and benchmark acceptance. `check_aot.py` passed
      with `lld-link` 16.0.4: the compiler-free process returned `42` with two
      observed AOT frames and zero interpreter/JIT frames, using the wide-call
      and floating-remainder witness. The CLI rejected the implicit directory
      route, and overflow matched the interpreter's word PC and source span.
      The Release checksum and seven-process timing runs passed for all 47
      matched workloads; each native route was 46 full-native and one mixed.
      [Measured coverage, preparation and throughput](performance-baseline.md#j06-compact-interpreter-jit-and-windows-aot)
      are recorded separately. No J05 speedup or cold-start parity is claimed.
- [x] `J06` Windows focused projection, object, Runtime, SDK and CLI tests,
      three dependency-graph checks, the standalone JIT consumer, fixture
      formatting, benchmark tooling, and all four local quality gates passed.
      Strict-provenance Miri passed the rooted-reference and dual-bank reentry
      witnesses on the Rust side; it did not execute generated machine code.
- [ ] Remote CI: Linux x64, macOS ARM64 and Windows x64 JIT ABI/differential
      and source-free consumer jobs are configured. Windows also runs AOT
      object/bundle/reload and independent deployment checks plus the 47-route
      checksum run. Remote execution and the workspace-wide test matrix have
      not been validated locally.
