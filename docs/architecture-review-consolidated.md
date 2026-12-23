# Consolidated Architecture Review & Simplification Ledger

> **Baseline:** `main @ 08d26683d` (~290k production LOC across 30 crates)
> **Status:** Single read-only review entrypoint consolidating all open architectural,
> clarity, scalability, boundary-limit, and performance findings across Kagari's
> historical reviews and the 5-wave source audit at `08d26683d`.
> **Scope note:** Entries record verified code-level findings and proposed
> simplification slices; they do not activate implementation work. Active scheduling
> remains owned by [implementation-roadmap.md](implementation-roadmap.md).

---

## 1. Review Document Map (Single Entrypoint)

Historical reviews remain tracked to preserve existing deep-dive evidence and
anchor links from design plans and the roadmap. Start here for the current
deduplicated picture; follow the links below only when you need historical
measurements or chapter-level detail.

| Document | Baseline | Scope & Unique Ownership | Role |
| --- | --- | --- | --- |
| **This document** (`architecture-review-consolidated.md`) | `08d26683d` | End-to-end 5-wave subtraction-first audit, 10M LOC cold-compile memory/latency root cause, 82-case torture boundary limits, and Phase A–D simplification sequence | **Primary entrypoint** |
| [architecture-audit/middle-backend-red-team.md](architecture-audit/middle-backend-red-team.md) | `a81914771` | Middle-end & back-end red-team audit across 7 crates (`compiler`, `mir`, `exec`, `bytecode`, `codegen*`, `runtime`) | Detailed middle/back-end evidence |
| [architecture-audit/README.md](architecture-audit/README.md) (`a01`–`a12`, `cross-layer`, `evidence`, `ni01-ni06`) | `2a9b5244a` | 12-chapter post-hot-reload cross-layer audit, flow/ownership diagrams, and reproduced verifier storage limits | Chapter-level cross-layer reference |
| [runtime-architecture-review.md](runtime-architecture-review.md) | `6eb7c931d`–`d93f69a0f` | 6-pass runtime/GC/JIT/Host/Std performance review, Apple ARM64 interpreter convergence, and repeated-validation map | Historical runtime deep dive |
| [toolchain-and-frontend-architecture-review.md](toolchain-and-frontend-architecture-review.md) | `e6f933387` | `.kbc`/`.kapp` loading latency dissection, `kgc` incremental builds, frontend bottlenecks, and 100k–300k LOC LSP keystroke trace | Detailed toolchain/LSP timings |
| [ecosystem-and-quality-architecture-review.md](ecosystem-and-quality-architecture-review.md) | `e6f933387` | Production `unsafe` inventory (622 sites), async/multi-actor scale walls, workspace build coupling, WASM/platform parity, tooling/observability | Ecosystem, safety & platform reference |
| [review.md](review.md) | `5b57c9a8`–`b71e0cdd` | Legacy repository & architecture review queue (`SA*`, `R13`, native expansion gates, temporary scripts, map callback representation) | Historical queue (`SA*`/`R*` anchors) |
| [hir-model-review.md](hir-model-review.md) & [compact-performance-review.md](compact-performance-review.md) | Pre-`2a9b5244a` | Focused historical reviews of HIR data model and Compact runtime performance | Archived topical evidence |

---

## 2. Core Architecture Spine (`08d26683d`)

Kagari's core pipeline architecture is sound: strongly typed frontend → explicit
SSA MIR → closed, source-free portable bytecode (`KBC2`) → split `refs`/`scalars`
runtime banks → tiered Cranelift/LLVM native execution.

```mermaid
flowchart LR
    S["SourceSnapshot (.kgr)"] --> P["Parse / ParsedFile (kagari-syntax)"]
    P --> H["LoweredModule / HirNodes (kagari-hir)"]
    H --> DB["SemanticDb / ProjectView + AggregateCatalog + TypeTable (kagari-sema)"]
    DB --> MIR["CheckedBody -> MirModule / VerifiedMirProgram (kagari-compiler + kagari-mir)"]
    MIR --> KBC["CompactProgram / KBC2 Wire (kagari-bytecode)"]
    KBC --> VER["VerifiedCompactProgram (source-free trust boundary)"]
    VER --> VM["ProgramImage -> Vm / Execution + Dual-Bank Scratch + GcHeap (kagari-runtime)"]
    VER --> JIT["JitBody -> Graph -> Schedule -> Emit/Memory -> Cranelift/LLVM (kagari-codegen*)"]
    JIT --> VM
```

### Authoritative Core Types Across Boundaries

| Stage | Primary Crate(s) | Core Types |
| --- | --- | --- |
| Frontend & Syntax | `kagari-syntax`, `kagari-hir` | `ParsedFile`, `LoweredModule`, `HirNodes`, `ModuleGraph`, `NamespaceCatalog` |
| Semantic Analysis & LSP | `kagari-sema`, `kagari-analyzer` | `SemanticDb`, `ProjectView`, `Declarations`, `AggregateCatalog`, `BodyChecker`, `TypeTable`, `CheckedProgram`, `SnapshotQueries` |
| Middle-End & Bytecode | `kagari-compiler`, `kagari-mir`, `kagari-bytecode`, `kagari-exec` | `CheckedBody`, `ModuleContract`, `MirModule`/`MirFunction`, `VerifiedMirProgram`, `CompactProgram`, `VerifiedCompactProgram`, `JitBody` |
| JIT & Codegen | `kagari-codegen`, `kagari-codegen-cranelift`, `kagari-codegen-llvm` | `Graph`, `Analysis`, `Guards`, `Schedule`, `Emit`/`Memory`, `BodyLowering`, `Tiered`/`Snapshot`/`Bindings` |
| Runtime, Host & GC | `kagari`, `kagari-runtime` | `Engine`, `ProgramImage`, `CodeLease`, `SharedProgram`, `Vm`, `Execution`, `Scratch`/`CallFrame`, `HostStore`, `GcHeap`/`ObjHeader`/`RootSlab`, `TaskRuntime` |

### Systemic Root Cause Across Layers

Across all five waves, complexity and latency come from four recurring patterns
rather than defects in the core spine:

1. **Hot-path lookup and re-validation of upstream-proved invariants** (persistent
   radix-tree calls, repeated header/domain/bounds checks, per-op hash lookups).
2. **Parallel shadow representations, caches, and trait towers** (5 Sema
   cache/persistence systems, 6 Rust↔Script carrier towers, 4 MIR slot-type maps,
   4 HIR/Sema declaration maps, 2 AOT backends + a divergent codegen design doc).
3. **Expensive analyses computed and discarded (or unconsumed in production)**
   (pre-opt MIR verification dropped via `into_unverified()`, `PointAnalysis`
   interior snapshots with zero production consumers, `Analysis::live_roots` ignored
   by both JIT backends, release-mode `check/origins.rs` self-verification).
4. **Whole-program lifetime pile-up and narrow-ROI patch stacks** (6 overlapping
   full-program representations live simultaneously during cold compile, a 923-LOC
   macOS-ARM64-only naked asm loop, and deferred multi-frame JIT reconstruction).

---

## 3. Consolidated Open Findings Ledger

Tags: **`NEW`** = first identified in the 5-wave audit / 82-case torture campaign
at `08d26683d`; **`CARRIED`** = previously noted in an earlier review doc and
still open in code at `08d26683d`.

### 3.1 Interpreter Hot Path & Runtime Core

| ID | Status | Finding & Location | Current Cost / Tangling | Target Simplification |
| --- | --- | --- | --- | --- |
| **C1** | `NEW` | **Radix-tree + `Unit::body` lookup on every `CallDirect` and `Return*`** ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L479-L526), [call.rs](../crates/kagari-runtime/src/vm/call.rs#L169-L227), [lease.rs](../crates/kagari-runtime/src/code/lease.rs#L65-L72), [slots.rs](../crates/kagari-runtime/src/code/slots.rs#L115-L126)) | Every call and return traverses `rpds::VectorSync<Vec<ActiveSlot>>` + `Unit::body` (with binary search) even though `ProgramImage` is immutable during the drive; `Return` re-resolves the caller body that was just active; shared actors also bounce `Box<Scratch>` through TLS `Loan::take` per call ([vm.rs](../crates/kagari-runtime/src/vm.rs#L424), [scratch.rs](../crates/kagari-runtime/src/vm/scratch.rs#L372-L415)). | Materialize a flat `Box<[*const PreparedFunc]>` on `Dispatch` at link/commit time; cache caller body pointer/index in `CallFrame`; retain reusable `Box<Scratch>` on `Vm::actor`; fast-path scalar-only calls (`ref_extent == 0`). Expected **3–5× faster** call/return (~100+ cycles → ~15–25). |
| **C2** | `NEW` | **Per-instruction re-validation & double-check on `SetStructFieldScalar`** ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L197-L357), [aggregate.rs](../crates/kagari-runtime/src/vm/aggregate.rs#L694-L740), [arrays.rs](../crates/kagari-runtime/src/vm/arrays.rs#L688-L735), [integer.rs](../crates/kagari-exec/src/numeric_exec/payload/integer.rs#L27-L46)) | Every ALU op pays `position(suffix)` + `debug` check + `split_first` + `body.access(pc)` + 3 bounds checks + runtime `OverflowPolicy` branch + `completion` check. `SetStructFieldScalar` calls `heap.fields(...)` to validate header/bounds, discards the result, and calls `heap.set_scalar(...)` which re-validates a second time. `ArrayGet/SetScalar` runs a 14-way `ArrayKind` switch + `admits` (`Scalar::decode`) and `NumericBinary` runs `integer::validate` on verifier-proved registers. | Split `interpret_fast::<const WRAPPING: bool>` with pointer PC, verified unchecked register indexing (`debug_assert!`), and component-op tagging directly in `Dispatch`. Delete `SetStructFieldScalar` double-check; move `admits`/`integer::validate` to untrusted host/reflection ingress; specialize verified field/array ops at link time. Expected **2–4× faster** portable interpreter. |
| **C3** | `NEW` | **`LoadString` executes a `HashMap` SipHash lookup on every execution + 16B tagged `LinkedConstant`** ([dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L299-L307), [constants.rs](../crates/kagari-runtime/src/code/constants.rs#L24-L28), [strings.rs](../crates/kagari-runtime/src/heap/strings.rs#L175-L184)) | Every `LoadString` calls `body.lease_literals(self.heap)?` -> `HashMap::contains_key` even inside tight loops; `LoadConst` reads 16B tagged `LinkedConstant` enums. | Lease literal tables once per frame/image adoption; split `Constants` into flat `scalars: Box<[u64]>` and `strings: Box<[GcSlot]>`. |
| **C4** | `CARRIED` | **923-LOC macOS-ARM64-only naked asm interpreter & duplicate unboxed-value codecs** ([arm64.rs](../crates/kagari-runtime/src/vm/dispatch/arm64.rs), [segment.s](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s), [frame/value.rs](../crates/kagari-runtime/src/vm/frame/value.rs), [aggregate/value.rs](../crates/kagari-runtime/src/vm/aggregate/value.rs)) | Duplicates ~45 opcodes, packed-enum ranking, and UTF-8 surrogate math only on macOS ARM64; dead on x86_64/Linux; bails to Rust on every loop backedge when cancellation is armed or `body.values.is_some()`. Two parallel value-unboxing codecs (`frame::value::Value` vs `aggregate::value::Components`). | Unify the two component codecs; retire `arm64/segment.s` once C1–C3 close the portable gap (and evaluate 8B power-of-2 `PreparedInstruction` for `<256`-reg bodies). |
| **C5** | `CARRIED` | **GC mark-loop integer division + per-alloc `ObjectLayout` recomputation** ([page.rs](../crates/kagari-runtime/src/heap/page.rs#L70-L78), [heap.rs](../crates/kagari-runtime/src/heap.rs#L956-L1028), [storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L193-L247)) | `PageHeader::slot_bit` executes hardware `data / stride` (including non-power-of-2 `48`) on every marked object despite 60 unused padding bytes in `PageHeader`; `MarkCycle` allocates a fresh `gray: Vec` per GC; interpreter `MakeStruct`/`MakeEnum`/`MakeTuple` recomputes `ObjectLayout` and scans `SLOT_SIZES` instead of reusing `native_layout`. | Store precomputed `(mul, shift)` in `PageHeader` padding; persist reusable `gray` stack on `GcHeap`; precompute `(class, header_bits)` in `AggregateSite::Construct`. Expected **~20–35% faster** GC mark & **1.5–2× faster** interpreter allocs. |

### 3.2 JIT, Codegen & Backend Abstraction

| ID | Status | Finding & Location | Current Cost / Tangling | Target Simplification |
| --- | --- | --- | --- | --- |
| **C6** | `NEW` | **Half-shared lowering & design-doc drift** ([unified-codegen-abstraction-design.md](unified-codegen-abstraction-design.md), [physical.rs](../crates/kagari-codegen/src/compact/physical.rs#L64), [cranelift/managed/](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/), [llvm/function.rs](../crates/kagari-codegen-llvm/src/function.rs#L249)) | `unified-codegen-abstraction-design.md` proposes a brand-new `BackendBuilder` + `OptContext` + `PassPipeline` treating LLVM as future work, ignoring that `kagari-codegen::physical::{Emit, Memory}` and `kagari-codegen-llvm` (2,556 LOC) already exist. Meanwhile ~850 LOC of numeric/text/bulk/alloc semantics sit handwritten in raw CLIF inside Cranelift and are rejected by LLVM. | Do **not** build a 3rd IR; minimally extend `Emit`/`Memory` (`fabs`, `sqrt`, `rotl/rotr`, `ctz`, `call_leaf`, `mem_move`) and move Cranelift's `managed/{numeric,text,bulk}` + `text_equal` into `kagari-codegen::compact::physical`. Reconcile `unified-codegen-abstraction-design.md`. |
| **C7** | `CARRIED` | **Dead `Analysis::live_roots` + release-mode 975-LOC `check/origins.rs` + 2×–3× eager CLIF compilation** ([graph/flow.rs](../crates/kagari-codegen/src/compact/graph/flow.rs#L254-L386), [graph/check/origins.rs](../crates/kagari-codegen/src/compact/graph/check/origins.rs), [cranelift/jit/compact.rs](../crates/kagari-codegen-cranelift/src/jit/compact.rs#L94-L128)) | `Analysis::live_roots` computes a full backward `BTreeSet<u32>` fixed-point on every body & edit, yet neither Cranelift nor LLVM reads it; `Graph::edit` clones the entire `JitBody` and runs 975 LOC of origin self-checks in release builds; Cranelift eagerly compiles both `current` (`Core` + `adapter`) and `general` fallback serially on 1 worker thread. | Remove eager `Analysis::live_roots` (compute locally only in `escape.rs`/`recoverable`); gate `check/origins.rs` to `cfg(any(debug_assertions, test))`; batch edits per pass; defer/lazy-compile `general` fallback. Expected **~40–50% lower** JIT compile latency and text-cache pressure. |
| **C8** | `CARRIED` | **Uncached callback signatures (12 sites), unconditional `refresh_jit_banks`, and per-call `JitVmCtx` rebuild** ([cranelift/abi.rs](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs#L155-L165), [vm/jit.rs](../crates/kagari-runtime/src/vm/jit.rs#L237-L450), [vm/jit.rs](../crates/kagari-runtime/src/vm/jit.rs#L733-L774)) | `abi::import_callback` imports duplicate CLIF `Signature`s at 12 sites; every `invoke_machine_entry` rebuilds ~20 `JitVmCtx` fields; every `Invocation::helper` unconditionally refreshes all 8 `JitBanks` pointers; loop backedge polls emit sequentially-consistent `atomic_load(I8)`. | Cache callback `SigRef`s by enum key on `BodyLowering`; pre-populate invariant `JitVmCtx` fields on `ActorNative`; refresh `JitBanks` only when `pending != 0` or scratch/GC epoch changed; evaluate relaxed/plain `notrap` cancel load. |
| **C9** | `CARRIED` | **Deferred pending-frame chains (`FrameExposure::DuringCall`) + narrow-ROI patch stacks (`prefix.rs`, `tier/retained.rs`, dual Win64 AOT)** ([vm/jit/direct.rs](../crates/kagari-runtime/src/vm/jit/direct.rs#L37-L254), [inline/prefix.rs](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs), [tier/retained.rs](../crates/kagari-runtime/src/compact/jit/tier/retained.rs), [cranelift/object.rs](../crates/kagari-codegen-cranelift/src/object.rs)) | 1,000+ LOC of deferred frame materialization leaks across 6 modules with overlapping backward `copy_from`; `prefix.rs` (441 LOC) and `tier/retained.rs` (362 LOC) retain `JitBody` projections and weak-handle expiry state for narrow edge cases; Cranelift `object.rs` and `kagari-codegen-llvm` duplicate Windows x64 AOT glue. | Keep clean `FrameExposure::Never` leaf DAGs; benchmark & encapsulate or retire `DuringCall` lazy chains, `prefix.rs`, and `retained.rs`; unify AOT adapter/tail/column emission or pick one authoritative AOT path. |

#### Systematic JIT Engineering Guardrails (Preventing Performance Cliffs)

Benchmark-driven hand-written IR diffing is a useful diagnostic microscope, not
an architecture strategy: optimizing for individual microbenchmarks created
whole-function eligibility cliffs (adding one unsupported cold branch kicks the
entire function back to the interpreter) and hot-reload cliffs (hard-wired
`current` assumptions collapsing back to `general`/interpreter and triggering
`tier/retained.rs` patchwork). Future JIT work should obey four guardrails:

1. **Instruction-level fallback, never whole-function rejection:** Every
   synchronous function should remain JIT-eligible; rare or complex operations
   in cold blocks emit a single `call runtime_helper(vmctx, pc, ...)` instead
   of disqualifying surrounding hot loops.
2. **Orthogonal, locally-scoped optimization layers:**
   - **L0 (Baseline):** Single-source `Emit`/`Memory` semantics, compact helper
     table, and delegating generic backend optimization (`OptLevel::Speed` /
     tiered opt levels) to Cranelift/LLVM instead of disabling optimization
     globally (`OptLevel::None`) and hand-folding in lowering.
   - **L1 (Loop/block-local proofs):** BCE, LICM (headers, lengths, cancel
     pointer), GVN/CSE — scoped so cold branches never invalidate hot loops.
   - **L2 (Reload-native dispatch):** Prefer an atomically updated indirect call
     table / inline cache over dual `current`+`general` compilation and
     `tier/retained.rs` re-specialization.
   - **L3 (Guarded inlining & SROA):** Inline only closed same-unit leaves or
     hot targets protected by a single cheap epoch/version guard with a clean
     slow path.
3. **Perturbation / cliff regression tests:** Accept JIT changes only when hot
   loops preserve JIT coverage and stay within a bounded regression threshold
   under four perturbations: (a) adding an untaken complex cold branch,
   (b) moving the callee cross-module, (c) reloading an unrelated module, and
   (d) reloading the target callee.
4. **Complexity budget:** Require measurable end-to-end wins on realistic
   workloads (e.g., >= 5–10% on physics/emulator/game-tick suites) to justify
   multi-module state machines or unsafe machinery; otherwise retire them.

### 3.3 Middle-End, MIR, Bytecode & `kagari-exec`

| ID | Status | Finding & Location | Current Cost / Tangling | Target Simplification |
| --- | --- | --- | --- | --- |
| **C10** | `CARRIED` | **`O(N²)` per-instruction `PointAnalysis` retention with ~0 production consumers** ([analysis.rs](../crates/kagari-mir/src/verify/analysis.rs#L256-L312), [compact_emit/liveness.rs](../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs#L86-L97), [suspension.rs](../crates/kagari-mir/src/verify/suspension.rs#L53-L70)) | Saves dense `SlotSet` + `Arc<heap>` + `Arc<debug_available>` at every MIR instruction (causing `locals_4096` to hit the 64 MiB cap and `long_jump_15k` to take 4.09s). Production audit proves `roots`/`safepoint`/`logical_offset` have **zero production callers** and `compact_emit` only reads block entry (`instruction(0)`) and terminator! | Retain only block entry/exit `SlotSet`s; inline `Await` capability check into the backward sweep; move `tuple_field` to a sparse side-table; emit `debug_available` only in non-Release builds via scope-transition runs. |
| **C11** | `NEW` | **Double full MIR verification around optimization — Pass 1 discards all derived work** ([mir/program.rs](../crates/kagari-mir/src/program.rs#L356-L390), [passes.rs](../crates/kagari-mir/src/passes.rs#L106-L116)) | `link_program` runs full `verify_with_declarations` (including `layout::verify` + `O(N²)` `FunctionAnalysis`), then `OptimizationInput::new` calls `module.into_unverified()` immediately dropping `analyses` and the `DefinitionId` set without reading them, then `run_all` re-runs the entire verification including unchanged module tables. | Run module-level `layout::verify` once; skip `analysis::build` during pre-opt verification and compute liveness once post-opt. Cuts MIR verification time roughly in half. |
| **C12** | `CARRIED` | **4-way shadow slot typing (`BTreeMap` for dense `0..N` indices) & virtual temp `u16` coupling** ([mir/function.rs](../crates/kagari-mir/src/function.rs#L57-L88), [exec/slots.rs](../crates/kagari-exec/src/slots.rs#L17), [mir/verify/types.rs](../crates/kagari-mir/src/verify/types.rs#L12-L65)) | Every MIR slot's type is stored 4 ways: `Vec<Mir*>` (`ValueType`), `SemanticSlots` (`BTreeMap<usize, Ty>`), `MirCarriers` (`BTreeMap<usize, MirCarrier>`), and `MirValue.ty`. `SemanticSlots` has 1 consumer; `FunctionTypeFacts` has 1 impl. Also MIR virtual `temps` are prematurely capped at `u16::MAX` (`65,535`, failing `long_jump_40k` with only 4 user vars) instead of bounding physical slots post-regalloc. | Store `SlotType` directly in dense `MirLocal`/`MirTemp` `Vec`s; delete `SemanticSlots`, `FunctionTypeFacts`, `MirCarriers`, and `MirValue.ty`; decouple MIR virtual `TempId` (`u32`) from post-regalloc physical bank limit (`u16::MAX`). |
| **C13** | `CARRIED` | **Dead postcard `*Record::decode` layer (~1.4k LOC), `kagari-exec` kitchen-sink tangling (23.3k LOC), and misplaced JIT projection in `kagari-bytecode` (4.4k LOC)** ([exec_types/wire/](../crates/kagari-exec/src/exec_types/wire/), [exec/jit.rs](../crates/kagari-exec/src/jit.rs) [1,870 lines], [bytecode/native/](../crates/kagari-bytecode/src/native/), [instances.rs](../crates/kagari-compiler/src/source/lower/instances.rs) [1,248 lines]) | `ModuleContractRecord`/`PublicItemRecord`/`NamedDeclarationRecord`/`StaticContractRecord`/`TraitDefRecord` have zero production `.decode()` callers (only `.encode()` to feed `blake3`). `kagari-exec` mixes 5 unrelated layers; `kagari-bytecode` carries 4.4k LOC of JIT SSA construction; `jit.rs` and `instances.rs` exceed the 1,200-LOC rule; `compact_emit` deep-clones layouts instead of consuming `VerifiedMirProgram` by value. | Delete dead postcard decode layer and hash directly into `blake3`; extract `kagari-exec::jit` + `kagari-bytecode::native` into the codegen/JIT-IR layer; split `jit.rs` and `instances.rs`; consume `VerifiedMirProgram` by value in `compact_emit`. |
| **C14** | `NEW` | **Fragmented resource limits across 9+ files & `layout.rs` swallowing `Limit` into `InvalidPublicAbi`** ([mir/verify/layout.rs](../crates/kagari-mir/src/verify/layout.rs#L103-L109), [decode_limits.rs](../crates/kagari-exec/src/decode_limits.rs#L10-L12), [wire/types.rs](../crates/kagari-bytecode/src/wire/types.rs#L122), [updates/admission.rs](../crates/kagari-exec/src/updates/admission.rs#L126)) | `params_4094` compiles, `params_4095` fails late at Link (`[F7] type work`), and `params_5000` (even private `fn`) reports `InvalidPublicAbi` because `layout.rs:107` maps `LayoutValidationError::Limit` via `_ => Error::InvalidPublicAbi`. `MAX_NESTED = 4_096` is duplicated and overloaded across postcard sequences and KBC2 type DAGs. | Preserve `Error::Limit` at `layout.rs:107`; centralize authoritative limits per trust boundary and enforce explicit Sema diagnostics (see §5). |

### 3.4 Frontend, Sema, Incremental Caching & LSP

| ID | Status | Finding & Location | Current Cost / Tangling | Target Simplification |
| --- | --- | --- | --- | --- |
| **C15** | `NEW` | **Unmemoized `O(N²)` `completion::expr_can_complete` inside `BodyChecker`** ([typeck/body.rs](../crates/kagari-sema/src/typeck/body.rs#L297), [body.rs:385](../crates/kagari-sema/src/typeck/body.rs#L385), [completion.rs](../crates/kagari-sema/src/typeck/completion.rs#L110-L155)) | For every expression and block node, Sema allocates a fresh `HashMap` + boxed `dyn Iterator` work-stack and walks the entire subtree — even though a memoized `CompletionCache` already exists in the same file and `BodyChecker` already traverses bottom-up! | Propagate `can_complete: bool` directly bottom-up in `BodyChecker` (or reuse one body-scoped `CompletionCache`). |
| **C16** | `CARRIED` | **5 overlapping Sema incremental/cache/persistence mechanisms (~9.3k eff LOC = 20.3% of `kagari-sema`)** ([semantic_cache.rs](../crates/kagari-sema/src/db/semantic_cache.rs), [edits/candidates.rs](../crates/kagari-sema/src/db/edits/candidates.rs), [persistence.rs](../crates/kagari-sema/src/db/persistence.rs), [persistent.rs](../crates/kagari-sema/src/typeck/table/persistent.rs#L64-L92), [supplier.rs](../crates/kagari-sema/src/db/supplier.rs), [update.rs](../crates/kagari-sema/src/program/update.rs)) | Every body runs through 3 sequential cache/restore branches (`prior.function` -> `memo.get` -> `DiskBody::restore`); `edits/candidates.rs` slices raw source text around `impl` byte spans to guess edits; `KQRY\x01` only supports non-async free functions yet re-encodes and deep-compares on every save and load. | Retire the source-slicing heuristic and narrow `KQRY\x01` codec; unify `BodyMemo`, `PriorBodies`, and `CheckedSupplier` onto one snapshot-independent body-fact cache (~5–8k LOC reduction). |
| **C17** | `NEW` | **LSP vs compiler cache divergence + `1 + N` double parsing on every edit** ([coordinator.rs](../crates/kagari-analyzer/src/coordinator.rs#L45-L49), [disk_project.rs](../crates/kagari-analyzer/src/workspace/disk_project.rs#L32), [lexical_index/summary.rs](../crates/kagari-analyzer/src/lexical_index/summary.rs#L26-L30), [sites.rs](../crates/kagari-analyzer/src/sites.rs), [scope.rs](../crates/kagari-analyzer/src/scope.rs)) | Compiler disables `SemanticCache` (`configure_batch`); LSP allocates isolated `SemanticDb`s per `ContextKey` and per `PackageSelection` without sharing `SourceCache`/`SemanticReuse`; `LexicalIndex::update` calls `kagari_syntax::parser::parse` directly; `sites.rs`/`scope.rs`/`navigation.rs` (~1k LOC) rebuild AST-to-HIR spans, scopes, and path provenance on demand. | Share one `SourceCache` + `SemanticReuse` pool across all analyzer contexts and feed `LexicalIndex` from shared parses; route `DiskProject` edits through `snapshot_edit`; retain lightweight sub-token spans in `BodySourceMap`. |
| **C18** | `CARRIED` | **`BodyChecker` 4-mode architecture + whole-body fixpoint re-traversal** ([typeck/body.rs](../crates/kagari-sema/src/typeck/body.rs#L163-L168), [direct.rs](../crates/kagari-sema/src/typeck/body/direct.rs#L10-L96), [solving.rs](../crates/kagari-sema/src/typeck/body/solving.rs#L321-L373)) | Maintains 4 checking modes (`LegacyNonInfer`, `Direct`, `Solving`, `Final`); speculatively runs `try_direct`, discards it on any inference var, then `solve_root` clones `BodyCheckResult` and re-traverses the entire function body from scratch every iteration + one final pass. | Collapse to a single bidirectional constraint-generation pass + deferred obligation solver + single table-substitution pass. |
| **C19** | `NEW` | **Hardcoded `MAX_INFERENCE_DEPTH = 32` + 10 copy-pasted `ImplementationSearchLimits` + 4-layer declaration shadow copies + double `visit_body_definition_ids`** ([body.rs:364](../crates/kagari-sema/src/typeck/body.rs#L364-L373), [declarations.rs](../crates/kagari-sema/src/declarations.rs#L146-L184), [compile_input/program.rs](../crates/kagari-sema/src/compile_input/program.rs#L163-L440), [admission.rs](../crates/kagari-compiler/src/source/admission.rs#L90-L128)) | Flat chains of 33 additions or `else if` pass parser (128), HIR, and resolver, then die in Sema at hardcoded depth 32; `AuthoredDeclarations` full-clones `SourceDeclarations` into a 4-layer map chain (`SourceDeclarations` -> `AuthoredDeclarations` -> `ImportedTypes` -> `AggregateCatalog` -> `SignatureFacts`); in-process `CheckedSourceModule` and `CheckedModule::admit` both re-walk all `DefinitionId`s. | Align expression inference depth with parser depth (and make flat binary/postfix chains iterative); centralize `ImplementationSearchLimits`; delete `AuthoredDeclarations` clone; demote duplicate in-process `DefinitionId` walks to debug/test invariants. |

### 3.5 SDK Facade, Host/Native Boundary, Hot Reload & GC Evolution

| ID | Status | Finding & Location | Current Cost / Tangling | Target Simplification |
| --- | --- | --- | --- | --- |
| **C20** | `CARRIED` | **6 parallel Rust↔Script carrier & dispatch towers + synthetic `.kgr` text round-trip** ([api/value.rs](../crates/kagari-runtime/src/api/value.rs#L155-L169), [conversion.rs](../crates/kagari-runtime/src/api/runtime/conversion.rs#L51-L103), [callback.rs](../crates/kagari-runtime/src/native/binding/callback.rs#L45-L270), [dto/types.rs](../crates/kagari-runtime/src/vm/dto/types.rs#L34-L92), [module/source.rs](../crates/kagari/src/module/source.rs#L34-L250), [module/contract.rs](../crates/kagari/src/module/contract.rs)) | 6 overlapping carrier trait stacks (`NativeInvoker` 12 variants, `callback` 11 marker enums) fracture DTO support across `bind_*` APIs. Registering a provider validates names/signatures 3×, then renders typed `ProviderSpec` into synthetic `.kgr` text to re-parse through `kagari-syntax` → HIR → Sema (plus custom `KHST\x01` binary codec solely to re-render `.kgr` across sessions). | Unify `Parameters`/`ValueType` into `CallParameters`/`CallResult`, collapse `Codec`/`Encode`/`Decode` into `Resolve`/`Read`/`Write`, and feed `ExecutableModule` typed declarations directly into Sema to eliminate `module/source.rs` text round-trips. |
| **C21** | `CARRIED` | **Per-root 3× `Mutex` locking + `Arc<Lease>` allocation + inline-struct boxing on sync boundaries** ([heap/roots.rs](../crates/kagari-runtime/src/heap/roots.rs#L21-L155), [vm/host.rs](../crates/kagari-runtime/src/vm/host.rs#L106), [vm/dto.rs](../crates/kagari-runtime/src/vm/dto.rs#L290-L308)) | `RootSlab::insert` locks `Mutex` twice (`drain_releases` + `try_reserve`), allocates `Arc<Lease>`, and locks `Mutex` a 3rd time on drop — running on every `scope_host` call and every child of `dto_snapshot` (which also heap-boxes `StoredField::Inline` value structs just to root them). | Root call-scoped handles (`scope_host`, `Prepared::Owned`, `dto_snapshot`) directly in `GcHeap::scoped` (zero locks, zero `Arc`, no inline boxing); merge `drain_releases` + `try_reserve` under one lock. |
| **C22** | `CARRIED` | **SDK crate bloat (90% non-facade code) + duplicated `Program`/`SharedProgram` + `EmbeddingError`/`Error` overlap** ([crates/kagari/src/](../crates/kagari/src/), [program.rs](../crates/kagari/src/program.rs#L124-L250), [failure.rs](../crates/kagari/src/failure.rs#L113-L143)) | Of `crates/kagari/src/`'s 13,620 non-test LOC, 12,260 LOC (90%) is an incremental compiler driver, bundled-image codegen, and `KHST\x01` codec. Binding/reflection methods are duplicated across `Program` and `SharedProgram`. | Extract `kagari-driver` so `crates/kagari` shrinks to a ~1.5k LOC thin facade; unify `Program`/`SharedProgram` read/bind via one internal `with_staged` helper; merge `EmbeddingError` into `Error`. |
| **C23** | `CARRIED` | **Hard blockers to generational / compacting GC** ([heap.rs](../crates/kagari-runtime/src/heap.rs#L109-L119), [storage/native.rs](../crates/kagari-runtime/src/heap/storage/native.rs#L31-L72), [heap.rs:596](../crates/kagari-runtime/src/heap.rs#L596-L604)) | Three raw-address-keyed `HashMap<GcSlot, _>` weak side-tables (`StructureOrigins`, `CallableTable::untagged`, `FutureTable`); read-only `&NativeEdge` tracing cannot update forwarded pointers; inline `Drop`-bearing `NativeObject<T>` lives inside regular size-class pages; no single write-barrier choke point; `FutureTable` and `CallableTable` pruned inline even on pure sync heaps. | Replace address-keyed weak tables with dense slab IDs inside object payloads (and wrap in `Option<Box<...>>`); change `NativeEdges::trace` to `&mut NativeEdge`; segregate `Drop`-bearing `NativeObject<T>` into a pinned arena; introduce one unified `GcHeap::write_barrier` hook. |

### 3.6 Ecosystem, Safety, Async/Multi-Actor & Platform Parity (Carried Summary)

Tracked in full in [ecosystem-and-quality-architecture-review.md](ecosystem-and-quality-architecture-review.md) and [toolchain-and-frontend-architecture-review.md](toolchain-and-frontend-architecture-review.md):

- **C24 (`CARRIED`, Loading & Cold Start):** `kg build` decodes/verifies 7 bundled Core/Std `.kbc` images (~347 ms) before checking cache keys; cold script compilation re-typechecks 52 bundled `.kgr` files (~291 KB); `Full` load spends 98.2% of time on metadata/proof/canonical-instruction rebuilds vs 1.8% on actual bytecode verification.
- **C25 (`CARRIED`, Async & Multi-Actor Scale):** `MAX_ACTIVE_TASKS = 256`, 3 `O(N²)` scheduler paths, 11–17 Rust allocs + full-graph Host DFS per `await`, global `PagePool`/`publication` mutex contention, and 4 old-generation `CodeLease` leaks across reloads (`R13` in [review.md](review.md#r13--type-and-layout-provenance-retains-retired-code)).
- **C26 (`CARRIED`, `unsafe` & CI Coverage):** 622 production `unsafe` sites (89% in `heap/` + `vm/`); Miri skips `heap::storage::native` & `heap::arrays`, `compact` fuzzer is not run in CI, and macOS ARM64 naked asm + browser WASM execution have zero CI coverage.
- **C27 (`CARRIED`, Build & Tooling):** `[profile.dev] opt-level = 1` + feature-hash thrashing + `build.rs` fixture watching slow workspace iteration; Playground WASM ships unoptimized 16.3 MiB and has live `char`/`println`/unbounded-heap gaps; `debugger-design.md` has 6 conflicts with `NA00`–`NA09`.

---

## 4. 10M LOC Cold Compilation: Peak Memory & Latency Root Cause

Tracing [crates/kagari/src/engine/source/driver.rs](../crates/kagari/src/engine/source/driver.rs#L274-L368) explains why cold compilation of a 10M LOC (~400 MB source) project exhibits high peak RSS and slow wall-clock time.

### 4.1 Peak Memory: The "6-Generation Pile-Up"

`Driver::prepare` / `Driver::export` passes `checked: &CheckedModule` **by borrow** into `Lowered<'a>`, holding `compilation: CheckedCompilation<'a>` alive all the way through `emit_with_jobs(&mir, ...)` (`driver.rs:358`) and `VerifiedCompactProgram::with_jobs` (`driver.rs:367`). Even though [compiler/src/source/program.rs](../crates/kagari-compiler/src/source/program.rs#L93-L95) notes *"The caller may release checked inputs before building update evidence and verifying the executable"*, `Driver` never releases `CheckedModule`.

At peak (`driver.rs:358`), **six full-program generations of all 10M LOC sit in RAM simultaneously**:

1. `SourceSnapshot` (~400 MB raw `.kgr` text + `LineIndex`es inside `ProjectData::sources`)
2. `ParsedFile` + `LoweredModule`/`HirNodes` + `SourceDeclarations` (never dropped after Sema)
3. `CheckedProgram` + `AggregateCatalog` + `SignatureFacts` + 26 side-tables per body + 4 shadow declaration maps
4. `VerifiedMirProgram` (including millions of `BTreeMap` nodes in `SemanticSlots`/`MirCarriers` + per-instruction `PointAnalysis` bitsets — C10, C12)
5. `CompactProgram` (cloned from `&mir`; `drop(mir)` only runs at `driver.rs:365` after `CompactProgram` is complete)
6. `VerifiedCompactProgram` (`Vec<DecodedInstruction>` + `VerifiedFlow` + `Groups` + `LocalRoots`) + KBC2 serialization/LZ4 buffer — still while generations 1–3 remain pinned by `&CheckedModule`

### 4.2 Cold-Compile Latency Multipliers

1. **Triple verification of the same 10M LOC** in one cold build: pre-opt MIR verify (discarded immediately by `into_unverified()`, C11) → post-opt MIR verify → full source-free `VerifiedCompactProgram` re-decode/verify on freshly compiler-emitted bytecode.
2. **Sema `O(N²)` unmemoized `completion` walks** (C15) + `BodyChecker::solve_root` whole-body cloning retries (C18) + duplicate `visit_body_definition_ids` (C19).
3. **MIR `O(N²)` per-instruction bitsets** (C10) + `BTreeMap` lookups on every pass/instruction (C12).
4. **Serial whole-program tail (Amdahl bottleneck):** monomorphization worklist (`scheduler.rs`), cross-module MIR linking (`mir/program.rs`), `compact_emit::Links::new` metadata cloning, and global KBC2 type DAG + archive serialization/LZ4 (`wire/`).
5. **Monolithic closed-world build instead of streaming per-package emission:** unlike `rustc`/`go`/`clang`, which emit one package's compact binary + tiny interface header and immediately drop its source/AST/HIR/MIR, cold app builds retain the whole workspace graph.

### 4.3 Two-Tier Remediation

- **Tier 1 (Immediate, same compilation model — cuts peak RSS ~50–70% and cold compile time ~2–3×):**
  Drop `CheckedModule` immediately after `prepare_mir` (when `retain_source == false`); consume `VerifiedMirProgram` by value per module in `compact_emit`; apply C10 (`PointAnalysis` block-only), C11 (no wasted pre-opt `analysis::build`), C12 (dense `Vec<SlotType>`), and C15 (memoized/bottom-up `completion`).
- **Tier 2 (Structural — scales peak RSS to $O(\text{single package} \times \text{workers})$):**
  Topological per-package streaming compilation (`incremental-compilation-model.md` / `LibraryUnit`): compile each package to `Package.kbc` + compact export header, immediately release its source/AST/HIR/Sema/MIR, and parallelize per-package encoding/compression.

---

## 5. Adversarial Boundary Verification & Recommended Explicit Limits (`08d26683d`)

The subprocess-isolated 82-case torture suite ([fuzz/examples/torture/](../fuzz/examples/torture/main.rs)) verified **`safe=82, crashes=0, timeouts=0, mismatches=0`** across VM, Eager JIT, and Tiered JIT:
- **Hardened paths confirmed safe:** 1,000 mutated `.kbc` binaries (810 rejected, 190 admitted, 100% VM/JIT parity); x86 `IDIV` traps (`i64::MIN / -1`, `i64::MIN % -1`, even with `overflow_checks = false`); `NaN`/`±1e300` to `i64` saturating casts; 120,000-node linked-list GC mark stack; 64 live refs across 30+ forced GCs in Cranelift JIT; 2 MiB micro-heap matrix churn; empty `while true {}` JIT watchdog cancellation; 6 consecutive traps + recovery on one actor across VM/Eager/Tiered; 1,024-local (>8 KiB/frame) recursive `NativeStackOverflow`; $V_0 \to V_{30}$ exponential `value struct` bomb; type-alias/trait/generic monomorphization bombs; 8 MiB string / 1 MiB 4-byte UTF-8 / 50k open braces.

### Measured Ceilings vs Recommended Explicit Limits

| Dimension | Current Measured Behavior (`08d26683d`) | Mainstream Reference | Recommended Explicit Contract |
| --- | --- | --- | --- |
| **Function parameters** | `4,094` passes VM+JIT; `4,095` fails late at Link (`[F7] type work`); `5,000` (even private) fails MIR with wrong `InvalidPublicAbi` (C14) | JVM `255`, Lua `200`, Wasm `1,000`, Rust `65,535` | **Explicit Sema cap `255` (or `512`)** with clear source diagnostic; fix `layout.rs:107` swallowing `Limit` |
| **Function locals / physical slots** | Bank limit is `65,535` (`u16::MAX`), but `locals_4096` hits 64 MiB MIR `PointAnalysis` cap (C10) | JVM `65,535`, Lua `200`, V8 Ignition `~65,535` | **Keep physical bank cap `65,535`**; fix C10 so `4,096`–`16,384` locals compile linearly |
| **Function body MIR temporaries** | `long_jump_40k` (4 user vars) fails MIR at `temporaries = 65,535` (C12) | JVM 64 KiB bytecode, Wasm 128 KiB–1 MiB | **Decouple MIR virtual `TempId` (`u32`)** from post-regalloc physical bank cap (`65,535`) |
| **`struct` / `value struct` fields & `enum` variants** | `4,096` passes VM+JIT; `4,097` fails MIR `private type records (4096)` | JVM `65,535`, Wasm `10,000` | **Keep `4,096`**, move check to Sema for clear source diagnostics; keep heap-backing for large `value struct`s |
| **Tuple arity** | `256` passes; `4,097` fails `definition reference limit exceeded` | Rust traits up to 12 | **Explicit Sema cap `255` (or `64`)** aligned with parameter cap |
| **Nesting / AST tree depth / inference depth** | Parser `max_nesting = 64`, `max_tree_depth = 128` (140 flat `+` fails); Sema `MAX_INFERENCE_DEPTH = 32` (33 flat `+` fails, C19) | Python `100–200`, Rust `128` | Keep `max_nesting = 64–128`; raise `max_tree_depth` to `512` (or iterative flat chains) and align Sema `MAX_INFERENCE_DEPTH` |
| **Single `.kgr` source file size** | No hard line-count cap; bounded by `MAX_SOURCE_DOCUMENT_BYTES = u32::MAX - 1` (~4 GiB) or host `ModuleLimits::max_file_bytes` | — | **Keep as-is** (representation-bounded, no arbitrary line ceiling) |
| **Type/trait/generic expansion budgets** | Alias depth `64`, instantiated type nodes `8,192`, trait assumptions `4,096` | Rust `recursion_limit = 128` | **Keep as-is** (cleanly stops all tested bombs in `<150 ms`) |

---

## 6. Phased Simplification & Performance Execution Sequence (Queued)

Each slice is self-contained, independently benchmarkable against `benchmarks/` and
`fuzz/examples/torture/`, and avoids big-bang rewrites.

### Phase A — Pure Subtraction & High-ROI Quick Wins (Lowest Risk, Minimal API Churn)
- **A1 (Interpreter & GC Core Speed — C1, C2, C3, C5):** Flat `Box<[*const PreparedFunc]>` call table, caller pointer in `CallFrame`, reusable `Box<Scratch>` on `Vm::actor`, `interpret_fast::<const WRAPPING: bool>`, split `Constants` + frame-entry `lease_literals`, delete `SetStructFieldScalar` double-check, division-free `PageHeader::slot_bit` + reusable GC gray stack.
- **A2 (Cold-Compile Memory & MIR Speed — C10, C11, C14, §4.3 Tier 1):** Drop `CheckedModule` after `prepare_mir`; block-only `PointAnalysis` + inline `Await` check; skip wasted pre-opt `analysis::build` & duplicate `layout::verify`; fix `layout.rs:107` + explicit Sema param/tuple limits.
- **A3 (Frontend & LSP Quick Wins — C15, C17, C19):** Bottom-up / memoized `completion` in `BodyChecker`; align `MAX_INFERENCE_DEPTH` & centralize `ImplementationSearchLimits`; share `SourceCache`/`SemanticReuse` across LSP contexts and feed `LexicalIndex` from shared parses.
- **A4 (JIT Compile-Time & FFI Slimming — C7, C8):** Remove eager `Analysis::live_roots`; debug-gate `check/origins.rs`; cache callback `SigRef`s; pre-populate invariant `JitVmCtx` fields; conditional `refresh_jit_banks`; lazy `general` fallback.

### Phase B — Single Source of Truth Convergence (~8k–12k Net LOC Removal)
- **B1 (MIR & `kagari-exec` Cleanup — C12, C13):** Dense `Vec<SlotType>` on `MirFunction` (delete `SemanticSlots`, `FunctionTypeFacts`, `MirCarriers`, `MirValue.ty`); decouple virtual `TempId` from physical `u16` slots; delete ~1.4k LOC dead postcard `*Record::decode` layer and hash directly into `blake3`.
- **B2 (Unified Codegen Primitives — C6):** Extend existing `kagari-codegen::physical::{Emit, Memory}` to absorb Cranelift's ~850 LOC `managed/{numeric,text,bulk}` + `text_equal`; wire LLVM to the same primitives; reconcile `docs/unified-codegen-abstraction-design.md`.
- **B3 (Host Carrier & Temporary-Root Convergence — C20, C21):** Route `scope_host`/DTO temporary roots through `GcHeap::scoped` (zero mutex, zero `Arc`, no inline-struct boxing); merge `Parameters`/`ValueType` into `CallParameters`/`CallResult` and `Codec` into `Resolve`/`Read`/`Write`.

### Phase C — Structural Simplification & Retiring Patch Stacks
- **C1 (Sema Consolidation — C16, C18, C19):** Collapse `BodyChecker` to 1 bidirectional pass; unify the 5 Sema incremental/cache paths into 1 contract (retire `edits/candidates.rs` source slicing & narrow `KQRY\x01` codec); delete `AuthoredDeclarations` full clone & redundant in-process `visit_body_definition_ids`.
- **C2 (Crate Boundaries & Synthetic-Source Removal — C13, C20, C22):** Extract `kagari-driver` so `crates/kagari` is a ~1.5k LOC thin facade; move 7.2k LOC of JIT IR/SSA projection out of `kagari-exec`/`kagari-bytecode` into the codegen boundary; inject `ExecutableModule` declarations directly into Sema (delete `module/source.rs` text round-trip); split >1,200-LOC `jit.rs` and `instances.rs`.
- **C3 (Evidence-Gated Patch Retirement — C4, C9):** Benchmark and retire or encapsulate `arm64/segment.s` (923 LOC), `tier/retained.rs` (362 LOC), `prefix.rs` (441 LOC), and `FrameExposure::DuringCall` deferred frame chains.

### Phase D — Foundation for Next-Gen GC & Streaming 10M LOC Builds
- **D1 (Relocation-Ready GC — C23):** Replace raw-address weak side-tables (`StructureOrigins`, `CallableTable::untagged`, `FutureTable`) with dense slab handles; switch `NativeEdges::trace` to `&mut NativeEdge`; segregate `Drop`-bearing `NativeObject<T>` in a pinned arena; add one unified `GcHeap::write_barrier` hook.
- **D2 (Streaming Per-Package Compilation — §4.3 Tier 2):** Align with [incremental-compilation-model.md](incremental-compilation-model.md) to emit per-package `.kbc` + compact export headers and release frontend/MIR memory per package during cold builds.
