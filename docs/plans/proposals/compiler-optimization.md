# Unified compiler optimization architecture

## Status and links

Design proposal only, based on `main @ 16f48867e` after the reload/JIT ownership split.
[Architecture](../../architecture.md), [execution](../../spec/execution.md),
[JIT](../../spec/jit.md), [Compact bytecode](../../spec/bytecode.md),
[module activation](../../spec/module-activation.md) and
[codegen backend](../../spec/codegen-backend.md) own shipped contracts.
Coordinate with [native execution](../native-execution.md),
[value layout](../value-layout.md), [reload follow-ups](reload-followups.md),
[shared codegen](shared-codegen.md), [native call ABI](native-call-abi.md),
[GC, heap and collections](gc-heap-and-collections.md) and
[JIT and nursery research](jit-and-nursery.md).

## Goal and non-goals

Replace the current six overlapping optimization layers with **two orthogonal
optimization domains** separated by **one zero-optimization verification boundary**:

1. **Static / interpreter domain (`kagari-mir` + `compact_emit` + VM engine):**
   reload-immune optimizations (fixed-target static inlining, local SSA passes,
   register coloring, superinstruction fusion and low-overhead VM dispatch).
2. **Zero-optimization portable boundary (`kagari-bytecode`):**
   memory and type safety verification only, with zero SROA, zero loop
   reverse-engineering and zero JIT SSA lifting.
3. **Dynamic / JIT and AOT domain (`kagari-codegen` + `cranelift` / `llvm`):**
   a single in-place mutable SSA optimizer consuming verified Compact plus the
   frozen `ProgramImage`, emitting exact `Dependency` keys into `JitSnapshot`.

**Non-goals:** Do not trim language expressiveness (keep GATs, associated
types/constants and blanket impls), weaken source-free `.kbc` safety, weaken
hot-reload or trap/effect ordering, invent a third IR beside MIR and `kagari-codegen`
SSA, or couple this pipeline to one GC implementation.

## Key decisions and invariants

### 1. Collapse six fragmented layers into two domains

Today optimization work is split across (1) `kagari-mir/passes`, (2) `compact_emit`,
(3) `kagari-bytecode/verify/{groups,frame,iteration}` (~3k LOC of SROA and loop
recovery inside the verifier), (4) `runtime/code/compiled.rs`, (5) a two-pass
`kagari-codegen/compact/graph` (`expand` -> `memory`) plus ad-hoc workarounds
(`prefix.rs`, `sink.rs`, `Graph::edit` whole-body cloning), and (6) Cranelift
`OptLevel::None` with dropped `Area` alias metadata and ~850 LOC of unshared
`managed/` lowering.

```text
Source -> kagari-mir (Domain A1: fixed static inline + local SSA + int Range loops)
       -> compact_emit (Domain A2: coloring + fusion + FrameMap bitsets)
       -> kagari-bytecode (0-opt linear verifier + 3-section Exec/Reload/Debug .kbc)
            |--> VM engine (flat call table, single-word Direct/Immediate, no body.values)
            +--> kagari-codegen (Domain B: Lift -> Inliner -> SSA Loop -> Emit/Memory)
                   +--> Cranelift (Area AliasRegion + Speed) / LLVM (!tbaa)
```

| Crate | Authoritative responsibility | Removed / moved out |
| --- | --- | --- |
| `kagari-mir` | Fixed-target static inlining, local SSA passes, built-in integer `Range` lowering | No replaceable-slot inlining; shrink `UpdateEvidence` from `Vec<CanonicalInstruction>` to digest-only static checks |
| `kagari-compiler` | Lowering, specialization, slot coloring, bytecode fusion, `FrameMap` emission | Drop `CheckedModule` after MIR emit; remove triple cold verification |
| `kagari-bytecode` | 3-section `.kbc` codec, single-pass `O(N)` verifier, module/patch contracts | Delete `verify/{groups,frame,iteration}` (~3k LOC); move `native/` (5.8k LOC) |
| `kagari-exec` | Minimal shared ABI, layouts, identities and contracts | Move `src/jit.rs` (1.8k LOC JIT IR) into `kagari-codegen` |
| `kagari-runtime` | VM execution, GC, Host/Native boundaries, `ProgramImage`, `JitSnapshot` | Retire `body.values` dual frame, `tier/retained.rs` (136 LOC), `arm64/segment.s` |
| `kagari-codegen` | Sole JIT/AOT middle-end: lift, inline, SSA passes, guards, shared `Emit`/`Memory` | Keep machine regalloc/isel in backends |
| `cranelift` / `llvm` | Target codegen, alias propagation, shadow slot emission, backend optimization | No per-backend semantic lowering; no optional JIT `general` dual compile |

### 2. Domain A: interpreter and static optimization (reload-immune)

**A1. Fixed-target MIR static inlining.**
Ordinary replaceable slots are never inlined into `.kbc`, preserving hot reload
and async `ParkedFrame` resume safety (see [reload follow-ups](reload-followups.md)).
Before local [MIR passes](../../../crates/kagari-mir/src/passes.rs), add a bounded
static inliner strictly for reload-immune callees:

1. Non-escaping local closures and synthetic compiler wrappers (`ProtocolHelper` /
   `BridgeWrapper`), which share the caller's lexical `Unit` and have no ordinary slot.
2. Small leaf helpers in fixed installation infrastructure (`Core` / `Alloc` / `Std`,
   e.g. `Option::unwrap_or`, `Option::is_some`, `Result::is_ok`, `Vec::len`, `min`/`max`).
   When a fixed generic helper invokes a user callback, inline only the outer loop and
   keep the user call on its ordinary slot.
3. Optional intra-package small helpers only under an explicit `--no-reload` build.

*Causality:* For `val v = opt.unwrap_or(0)`, old MIR emits a full `CallDirect`
blocking constant folding and local promotion in pure VM/WASM builds; fixed MIR
inlining collapses it into one tag test before `promotion`, `cse` and `fusion`,
without introducing any runtime invalidation table.

**A2. Front-loaded integer `Range` loops and leaner MIR.**
Lower `for` loops over standard `core::ops::Range<Int>` / `RangeInclusive<Int>`
directly to counted integer loops in MIR (preserving once-only bound evaluation,
overflow policy and taken backedge polls), delivering counted loops uniformly to
VM, JIT and LLVM AOT (today [`code/compiled.rs`](../../../crates/kagari-runtime/src/code/compiled.rs)
only enables them for JIT) while deleting
[`verify/iteration.rs`](../../../crates/kagari-bytecode/src/verify/iteration.rs)
(592 LOC) and [`code/fixed/ranges.rs`](../../../crates/kagari-runtime/src/code/fixed/ranges.rs)
(284 LOC). Switch [`mir/verify/analysis.rs`](../../../crates/kagari-mir/src/verify/analysis.rs)
to block-entry/exit liveness (replacing per-instruction `PointAnalysis`), skip
redundant pre-opt `analysis::build` before [`mir/passes.rs`](../../../crates/kagari-mir/src/passes.rs)
(which discards it via `into_unverified()` and re-verifies after optimizing),
and replace the four `BTreeMap<usize, _>` slot tables in
[`MirFunction`](../../../crates/kagari-mir/src/function.rs) (`semantic`/`carriers`)
with dense `Vec<SlotType>`.

**A3. Proof-carrying `FrameMap` and three-section `.kbc`.**
Because `CompactFunction` already fixes static slot types per bank (`refs` / `scalars`),
attach a compact `FrameMap` (one `init_bitmap` per block entry, ~8 B for `<=64` locals;
one `live_refs_bitmap` per `Await`). External `.kbc` verification becomes a single
linear `O(N)` bitwise check while remaining zero-trust. Split `.kbc` into **Exec**
(hot), **Reload** (loaded only for live installations) and **Debug** (lazy on
backtrace/debugger). Pre-validate compiled-in Core/Alloc/Std images at Rust build time.

**A4. Interpreter microarchitecture and single-word value rule (Decision A).**
- Materialize a flat `Box<[*const PreparedFunc]>` call table on `ProgramImage` commit
  alongside `BindingPages` ([`code/slots.rs`](../../../crates/kagari-runtime/src/code/slots.rs)),
  eliminating `rpds::VectorSync` traversal and [`Unit::body`](../../../crates/kagari-runtime/src/code/units.rs)
  binary search on `CallDirect` / `Return*`.
- Monomorphize `interpret_fast::<const WRAPPING: bool>` in
  [`vm/dispatch.rs`](../../../crates/kagari-runtime/src/vm/dispatch.rs), delete the
  double check on `SetStructFieldScalar` in
  [`vm/aggregate.rs`](../../../crates/kagari-runtime/src/vm/aggregate.rs), and lease
  string literal tables once per frame/adoption instead of per-`LoadString` `HashMap`
  lookup ([`heap/strings.rs`](../../../crates/kagari-runtime/src/heap/strings.rs)).
- **Selected unboxing policy (Route A):** Keep single-word direct/immediate carriers
  in the interpreter (`Option<i32>`, `Option<Ref>`, and add `BuiltinType::String` to
  [`EnumStorage::Direct`](../../../crates/kagari-bytecode/src/verify/layout.rs)).
  Retire cross-function [`verify/groups/`](../../../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  and [`verify/frame.rs`](../../../crates/kagari-bytecode/src/verify/frame.rs) once JIT
  SROA reaches parity, removing `body.access(pc)` per-instruction overhead and
  cross-revision `needs_transfer` conversion. *(Fallback alternative if no-JIT WASM
  multi-word `value struct` workloads later prove bottlenecked: explicit multi-slot
  scalar expansion during MIR -> Compact emission instead of verifier-side recovery.)*

### 3. Domain B: unified JIT and AOT middle-end (`kagari-codegen`)

**B1. Finish the `reload-and-jit` cleanup (Decision C).**
Now that `JitSnapshot` resolves by `BodyId` and falls back to the VM before entry:
- **Drop optional JIT `general` dual compilation** in
  [`compact.rs`](../../../crates/kagari-codegen-cranelift/src/jit/compact.rs):
  emit one optimized entry per root. Cache miss, invalidation, observation or tight
  remaining stack falls back to the VM before effects; keep `require_jit_entry` and
  AOT explicit.
- Collapse [`CachedEntry`](../../../crates/kagari-runtime/src/compact/jit/tier/index.rs)
  (`recovery`/`rebound`) and delete the remaining 136 LOC of
  [`tier/retained.rs`](../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs).
- **Preserve linked closure-dispatch evidence (per `16f48867e`):** keep a revision-level
  closure-candidate catalog when moving `bytecode/src/native/` into `kagari-codegen`
  so `CallClosure` prediction never degrades to isolated per-function projection.
  Replace per-job whole-graph `JitBody` cloning and `relocate`/`rebind` in
  [`tier/selection.rs`](../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs)
  with stable `BodyId` / `FunctionRef` lookup against the frozen `ProgramImage`.

**B2. In-place mutable `OptFunc` replacing `Graph::edit` cloning.**
Replace [`Graph::edit`](../../../crates/kagari-codegen/src/compact/graph.rs)'s full
`body.clone()` + full re-analysis with an in-place mutable `OptFunc { root: BodyId,
body: SsaBody, scopes: ScopeTree, deps: DependencySet, dom, loops, guards }` using
lazy dirty flags. Gate [`origins::verify`](../../../crates/kagari-codegen/src/compact/graph/check.rs)
to `cfg(any(debug_assertions, test))`, and remove the duplicate `Analysis::live_roots`
`BTreeMap` in favor of shared liveness on the final Kagari graph.
Each backend validates [surviving safepoints](shared-codegen.md#shared-calls-and-safepoints)
after its own transformations.

**B3. Five-stage standard SSA pipeline.**
1. **Lift & intrinsics:** lift Compact into `OptFunc` using the linked closure catalog
   and `ProgramImage` intrinsics (`Math`, `String`, `Buffer`, checked integers), tagging
   immutable `val` fields (`FieldMutability::Val`).
2. **Bounded inliner:** where the backend satisfies [Block 1's recovery requirements](native-call-abi.md)
   for the expanded body and all residual transfers, lift the
   [`inline.rs`](../../../crates/kagari-codegen/src/compact/graph/inline.rs) bans on
   residual `NativeEffect::Runtime` ops and banked recursive self-inlining (measure depth against
   code growth, compilation work and stack pressure), extend `select()` through `Op::Field { shape: Prefix }`, record every
   consumed `Binding(slot)` / `Receivers(view)` in `func.deps`, carry per-scope
   `struct_epoch` in `ScopeTree` (restoring fast allocation hooks for retained v1
   closures inlining v2 callees), and delete `inline/prefix.rs` + `escape/sink.rs`.
3. **Post-inline SSA cleanup loop (up to 2 rounds):**
   - `SimplifyCFG + ConstFold`: fold dead branches directly in CFG instead of side-table
     `Guards::branches` workarounds.
   - `EscapeAnalysis + SROA` (**Decision B**): scalar-replace non-escaping `struct`,
     `value struct`, `Tuple`, `Option`/`Result` and closures. Derive a static type
     property `may_contain_host(ty)` in Sema/Compact so ordinary script types without
     `Host` handles or erased interfaces set `requires_host_check = false` (replacing
     unconditional `true` on `MakeClosure` in
     [`managed.rs`](../../../crates/kagari-bytecode/src/native/jit/managed.rs) and
     eliminating the actor-wide `no_host_handles` cliff). Extend
     [`GroupLayout`](../../../crates/kagari-exec/src/layout/transport.rs) to admit
     `Bool` and `Ref | Ref` enums across surviving calls.
   - `GVN / CSE + Load/Store Forwarding`: handle both scalars and `Transfer::ReadRoot`
     (fixing [`graph/memory.rs`](../../../crates/kagari-codegen/src/compact/graph/memory.rs)),
     add cross-merge Phi forwarding and local DSE, and keep `FieldMutability::Val` live
     across non-aliasing writes and pure calls.
   - `Guards`: run existing [`guards/`](../../../crates/kagari-codegen/src/compact/guards.rs)
     interval/BCE/overflow/div/tag proofs on the simplified CFG.
   - `LICM + DCE`: extend [`memory/loops.rs`](../../../crates/kagari-codegen/src/compact/graph/memory/loops.rs)
     from header-only scalar loads to full loop-body dominated invariant loads
     (array lengths, `val` fields, `ReadRoot`, `cancel_flag`).
4. **Unified physical lowering ([`Emit`](../../../crates/kagari-codegen/src/compact/physical.rs) /
   [`Memory`](../../../crates/kagari-codegen/src/compact/physical/memory.rs)):**
   extend existing traits (`fabs`, `sqrt`, `rotl`/`rotr`, `ctz`, `call_leaf`, `mem_move`,
   `load_readonly`) to absorb Cranelift's ~850 LOC
   [`lower/managed/`](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
   without introducing a third IR (superseding the `BackendBuilder` rewrite in
   [shared codegen](shared-codegen.md)). Route `ArrayRepeatScalar` off `Recovery::Always`
   ([`physical/access.rs`](../../../crates/kagari-codegen/src/compact/physical/access.rs))
   and route [`NativeCtx::build_string`](../../../crates/kagari-runtime/src/vm/native.rs)
   through page-backed `GcHeap::build_string`.
5. **Pure machine backends:** map all five `Area` classes to Cranelift `AliasRegion` +
   `readonly` in [`lower/payload.rs`](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/payload.rs)
   (matching LLVM `!tbaa`), adopt uniform `OptLevel::Speed` (or L0/L1 tiers) instead of
   conditional `egraph_pass` under `OptLevel::None`
   ([`lower.rs`](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)),
   and jump inlined traps to one shared cold `trap_stub` per body.

**GC decoupling.** Share allocation, barrier and root handoff semantics.
Use [precise shadow slots](native-call-abi.md#3-runtime-transitions-and-root-ownership). A [moving collector](gc-heap-and-collections.md)
also requires valid reference updates and reconstruction of derived addresses
on every resuming path.

## Remaining steps and acceptance

| Phase | Scope | Deletions / moves | Acceptance gate |
| --- | --- | --- | --- |
| **P1 · Cleanup & boundary alignment** | Drop optional JIT `general` compile, simplify `CachedEntry`; VM flat call table, `interpret_fast::<WRAPPING>`, frame `lease_literals`, delete `SetStructFieldScalar` double check; restore Cranelift `Area` aliasing, debug-gate `origins::verify`, page-backed `NativeCtx::build_string`, `Option<String>` direct, division-free `slot_bit`; move `bytecode/native` + `exec/jit.rs` into `kagari-codegen` (keeping linked closure catalog) and hoist `managed/` onto `Emit`/`Memory`. | Delete optional `general`, `tier/retained.rs` (136 LOC), double field check, `slot_bit` division; move 7.6k LOC. | AWFY + VM-vs-Lua controls improve; warm closure-dispatch handler stays flat (`16f48867e` control); JIT compile time drops; Cranelift/LLVM parity; Clippy + structure checks pass. |
| **P2 · Mutable SSA & post-inline loop** | Replace `Graph::edit` cloning with `OptFunc` + `OptPass`; add `SimplifyCFG/ConstFold`, `GVN/LoadForwarding` (incl. `ReadRoot` + Phi), loop-body `LICM`; implement static `may_contain_host(ty)` for closure escape + extend `GroupLayout` (`Bool`, `Ref\|Ref`). | Delete `Analysis::live_roots` duplicate, `Guards::branches` workaround, unconditional `MakeClosure.requires_host_check`. | Bounce / Queens / CD / NBody measured gains; zero regressions on 4 perturbation cliff controls (cold branch, cross-module move, unrelated reload, target reload). |
| **P3 · Recovery and bounded inlining** | Apply [Block 1](native-call-abi.md) to residual calls and inlined exits with per-scope `struct_epoch`. Measure recursive expansion, `Escape + SROA`, `ArrayRepeatScalar` fast path and cold traps independently. | Retire superseded inline and escape paths only after parity. Block 1 owns pending publication removal. | Hold inlining fixed for publication comparisons. Check GC stress, nested Host reentry, retained closures, explicit physical captures and logical trap origins. |
| **P4 · MIR static inline & verifier slimming** | Add MIR fixed-target static inliner + front-loaded integer `Range` loops; add `FrameMap` bitsets + 3-section `.kbc` + build-time platform image validation; block-only MIR liveness + dense `Vec<SlotType>` + drop `CheckedModule` after MIR emit; retire `verify/{groups,frame,iteration}` and `arm64/segment.s`. | Net removal of ~4k+ LOC of verifier-embedded optimization and dual frame ABIs; eliminate 3x cold verify and 6-generation RAM overlap. | Cold startup/load latency and 10M peak RSS drop; pure VM/WASM small-call benchmarks improve; 1,000+ mutated `.kbc` fuzz cases pass with 0 crashes and 100% VM/JIT parity. |

**Mandatory cliff-regression controls (every JIT phase):** verify hot-loop native
coverage and throughput remain stable under (1) adding an untaken complex cold branch,
(2) moving a hot callee across modules, (3) reloading an unrelated module (cache hit
preserved), and (4) reloading an inlined callee (exact invalidation, VM fallback, then
recompiled warm recovery).
