# Deferred complexity simplification candidates

## Status and links

- **Status:** Unstarted, deferred candidate backlog recorded for later triage.
  No item below is authorized for implementation without explicit selection.
- **Related plans and proposals:**
  [Architecture overview](architecture-overview.md),
  [Compiler optimization](compiler-optimization.md),
  [Compact bytecode slimming](compact-bytecode-slimming.md),
  [Frontend, Sema and LSP](frontend-sema-lsp.md),
  [10M-LOC build scale](ten-million-loc-build-scale.md),
  [GC, heap and collections](gc-heap-and-collections.md),
  [Reload follow-ups](reload-followups.md),
  [Implementation roadmap](../../implementation-roadmap.md).

## Goal and non-goals

Catalog high-LOC, cross-crate "post-hoc reconstruction" and specialized fast-path
detours where a modest, pragmatic compromise could remove substantial
maintenance burden without sacrificing Kagari's core product features.

### Non-goals

- Do **not** cut static typing, generics/traits, closures, `value struct`s,
  `async`/`await`, hot reload, JIT, Cranelift/LLVM AOT, Host FFI, precise GC,
  LSP, or zero-trust Compact safety verification.
- Do **not** bundle these candidates into unrelated active work; select,
  audit, and verify each candidate independently.

## Key decisions and invariants

All line counts below are effective production LOC (excluding blank and
`//`-only lines) observed at `d1e2d7db0`. Each candidate states its original
motivation, why it became a detour, the proposed compromise, and the honest
trade-off.

### Tier 1 · High-ROI cuts with minimal real-world trade-offs

1. **Scalar-only leaf-edit `.kbc` patch bypass and full-source LZ4 snapshots (~1,475 LOC)**
   - **Files:**
     [`source/reuse.rs`](../../../crates/kagari-compiler/src/source/reuse.rs),
     [`source/reuse/inputs.rs`](../../../crates/kagari-compiler/src/source/reuse/inputs.rs),
     [`store/verdict.rs`](../../../crates/kagari-cli/src/project/store/verdict.rs),
     [`verify/rebuild.rs`](../../../crates/kagari-bytecode/src/verify/rebuild.rs),
     plus `Previous`/`Projection` glue in
     [`driver/incremental.rs`](../../../crates/kagari/src/engine/source/driver/incremental.rs).
   - **Detour:** LZ4-compresses every raw source file and performs binary
     constant-pool/span surgery on prior `.kbc` files for cold CLI rebuilds, but
     `independent()` only qualifies non-generic, non-async functions whose
     signatures and every body expression are `TyKind::Builtin` with zero calls,
     zero `for`/`match`/`if let`, and no typed local bindings. Real edits rarely
     qualify and fall back to full emission.
   - **Compromise:** Keep exact-input hash hits and live hot-reload `emit_patch`;
     delete the cold CLI scalar-leaf `.kbc` splicer and LZ4 verdict snapshots.
   - **Trade-off:** Cold CLI edits to pure-scalar leaf functions fall back to
     ordinary incremental compilation.

2. **Speculative partial-prefix inlining and guarded sinking (`Op::Probe`, `Op::FrameFits`, ~1,300–1,500 LOC)**
   - **Files:**
     [`inline/prefix.rs`](../../../crates/kagari-codegen/src/compact/graph/inline/prefix.rs),
     [`escape/sink.rs`](../../../crates/kagari-codegen/src/compact/graph/escape/sink.rs),
     plus coupled handling across `inline.rs`, `splice.rs`, `escape.rs`,
     `check/origins.rs`, `guards.rs::resolve_admission`, `kagari-exec/src/jit.rs`,
     and `kagari-codegen-cranelift`.
   - **Detour:** Slices pure CFG prefixes out of un-inlinable recursive or
     `Runtime`-effect callees, inserts `Op::FrameFits` / `Op::Probe`, and
     fabricates unallocated stack-buffer struct views in Cranelift to skip heap
     allocation on early-reject paths. `kagari-codegen-llvm` does not implement
     either IR instruction.
   - **Compromise:** Keep normal full inlining and ordinary non-escaping scalar
     replacement; rely on `value struct` or caller-side guards for zero-alloc
     early exits. Delete `prefix.rs`, `escape/sink.rs`, `Op::Probe`,
     `Op::FrameFits`, and `WorkingSet::fragments`.
   - **Trade-off:** Heap structs/closures constructed right before a recursive
     or un-inlinable callee that exits early on a pure check allocate on the
     rejected path.

3. **macOS-ARM64-only handwritten assembly interpreter fast-path (~900 prod + 446 test LOC)**
   - **Files:**
     [`arm64/segment.s`](../../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s),
     [`dispatch/arm64.rs`](../../../crates/kagari-runtime/src/vm/dispatch/arm64.rs),
     [`dispatch/keys.rs`](../../../crates/kagari-runtime/src/vm/dispatch/keys.rs),
     [`arm64/tests.rs`](../../../crates/kagari-runtime/src/vm/dispatch/arm64/tests.rs),
     plus layout locks in `heap/storage.rs` and `code/control.rs`.
   - **Detour:** Duplicates GC write barriers, card-table indexing, packed-enum
     codecs, and UTF-16 surrogate-gap math (`Array<Option<char>>`) in raw
     AArch64 assembly exclusively for `target_os = "macos", target_arch = "aarch64"`
     pure-interpreter mode, locking `#[repr(C)]` offsets across GC and dispatch.
   - **Compromise:** Use the portable Rust interpreter in `vm/dispatch.rs` for
     cold/debug execution and rely on JIT/AOT for hot throughput.
   - **Trade-off:** Pure-interpreter throughput on macOS Apple Silicon regresses
     (~1.5x–3x on tight loops); zero effect on JIT, AOT, or other platforms.

4. **Dual `static` initializer canonicalization engines (~1,992 LOC; ~1,500+ removable)**
   - **Files:**
     [`source/provenance/update.rs`](../../../crates/kagari-compiler/src/source/provenance/update.rs)
     (and children `facts.rs`, `library.rs`, `order.rs`) plus
     [`mir/program/updates/canonical.rs`](../../../crates/kagari-mir/src/program/updates/canonical.rs)
     (and children `instruction.rs`, `frame.rs`, `operands.rs`).
   - **Detour:** Maintains both a source token re-lexer with 20 `FactKind`
     records and a custom `CanonicalInstruction` (`0x4d495201`) serializer to
     prove unchanged `static` initializers across comment/whitespace edits and
     helper body changes.
   - **Compromise:** Consolidate on a single structural HIR/unoptimized-MIR
     fingerprint and rely on the standard MIR verifier instead of
     `EditableEvidence::listings`.
   - **Trade-off:** Redundant source-only parentheses (e.g., `((f()))` vs `f()`)
     may register as an initializer change.

5. **`BodyChecker` speculative `Direct` trial and `LegacyNonInfer` mode (~600–700 LOC + 89 mode branches)**
   - **Files:**
     [`typeck/body/direct.rs`](../../../crates/kagari-sema/src/typeck/body/direct.rs),
     `direct/tests.rs`, `solving.rs`, `body.rs`, and 19 files in
     `crates/kagari-sema/src/typeck/body/`.
   - **Detour:** `CheckingMode::Direct` aborts and discards work on the first
     inference trigger (including any unsuffixed integer literal like
     `let x = 1;`), making ordinary bodies traverse 3+ times;
     `LegacyNonInfer` survives only because `const` initializers do not route
     through `solve_initializer`.
   - **Compromise:** Route `const` initializers through `solve_initializer` and
     delete `Direct` and `LegacyNonInfer` (with single-pass bidirectional
     inference as an optional later follow-up).
   - **Trade-off:** Strictly annotated inference-free bodies run 2 passes
     instead of 1 until single-pass inference lands; ordinary bodies with
     inferred locals avoid wasted trial passes.

6. **Nested/packed-enum bit-packing and `DISCARD_EMPTY` dispatch flags (~500–800 LOC)**
   - **Files:**
     [`verify/layout.rs`](../../../crates/kagari-bytecode/src/verify/layout.rs),
     [`code/aggregate.rs`](../../../crates/kagari-runtime/src/code/aggregate.rs),
     [`code/control.rs`](../../../crates/kagari-runtime/src/code/control.rs),
     `heap/storage/arrays.rs`, and `vm/{arrays,aggregate}.rs`.
   - **Detour:** Extends beyond high-value immediate enums and single-ref niches
     into `EnumStorage::Nested`, UTF-16 surrogate-gap dense enum-array codecs,
     `StorageSite`, and `1 << 31` bit-flag overloading across 8 modules.
   - **Compromise:** Keep 64-bit `GcSlot::inline_enum` and `Direct` ref niches;
     drop `Nested`, dense `PackedEnum` array codecs, and `DISCARD_EMPTY`.
   - **Trade-off:** `Option<Option<SmallEnum>>` boxes the outer enum;
     `Array<Option<SmallEnum>>` stores 8-byte slots instead of 1–4-byte ordinals.

### Tier 2 · Larger structural cuts requiring explicit product trade-offs

7. **Dual post-hoc value-type flattening engines (~4,317 prod + 1,194 test LOC)**
   - **Files:** VM engine
     [`verify/frame.rs`](../../../crates/kagari-bytecode/src/verify/frame.rs) +
     [`vm/frame.rs`](../../../crates/kagari-runtime/src/vm/frame.rs) (and children
     `value.rs`, `boundary.rs`) (~1,450 LOC); JIT/native engine
     [`verify/groups.rs`](../../../crates/kagari-bytecode/src/verify/groups.rs)
     (and children `analysis.rs`, `assign.rs`, `captures.rs`, `windows.rs`) +
     `native/jit/groups.rs` + `code/compiled/product.rs` + `vm/aggregate/*`
     (~2,900 LOC).
   - **Detour:** Compact disguises `value struct`s as boxed `body.refs`, forcing
     two separate post-link flattening engines (union-find/slot-shifting for JIT
     and side-table pack/unpack for the VM interpreter).
   - **Compromise:**
     - *Incremental cut (~1,450 LOC):* Delete the VM-only flattening engine
       (`verify/frame.rs`, `vm/frame/*`, `Dispatch::Component*`); keep JIT/AOT
       unboxed. Trade-off: higher GC allocation in pure-interpreter mode on
       multi-word `value struct` temporaries.
     - *Deep cut (~2,500–3,200 LOC):* Lower flat scalar value groups explicitly
       from MIR into Compact bytecode and delete `verify/groups/*`. Trade-off:
       Compact wire/verifier contract change.

8. **Tiered JIT stale-code re-optimization (`rebound`, `detached`, 4-state retry split, ~1,000–1,400 prod + ~1,500 test LOC)**
   - **Files:**
     [`tier.rs`](../../../crates/kagari-runtime/src/compact/jit/tier.rs),
     [`tier/index.rs`](../../../crates/kagari-runtime/src/compact/jit/tier/index.rs),
     [`tier/selection.rs`](../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs),
     [`tier/retained.rs`](../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs).
   - **Detour:** Compiles a third machine-code variant (`rebound`) and allows
     `detached` retired functions to keep scheduling new background compiles so
     pre-reload retained closures with hot loops can re-inline post-reload
     callees.
   - **Compromise:** Preserve exact reload semantics, but only compile new
     inlined JIT entries for currently adopted bodies; retained closures keep
     their existing `general` machine code (indirectly calling current targets)
     or fall back to the interpreter.
   - **Trade-off:** A long-running closure created before a reload pays ordinary
     indirect call overhead when invoking newly reloaded callees.

9. **Post-MIR bytecode peephole fusion (`compact_emit/fusion/*`, ~1,200–1,700 LOC)**
   - **Files:**
     [`compact_emit/fusion.rs`](../../../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs)
     (and `loops.rs`, `branches.rs`, `literals.rs`, `strings.rs`) plus
     `ScalarTerminator::ForLoop` / `PollSite::ForLoopBackEdge` plumbing across
     `kagari-bytecode`, `kagari-exec`, `kagari-codegen`, Cranelift, and LLVM.
   - **Detour:** Pattern-matches lowered MIR back into `ForLoop*`, `SwitchI32`,
     and `ConcatStrings` superinstructions (which JIT/LLVM then lower back to
     ordinary arithmetic and branches).
   - **Compromise:** Emit `ConcatStrings` directly during lowering; optionally
     retire `ForLoop*` fusion if pure-interpreter loop slowdown (~20–40%) is
     acceptable (warm JIT/AOT impact is near zero).

10. **Cross-process per-body `KQRY\x01` cache (~2,800–3,200 LOC) & `wire/archive` platform record-borrowing (~1,000–1,400 LOC)**
    - **Files:**
      [`db/persistence.rs`](../../../crates/kagari-sema/src/db/persistence.rs),
      [`table/persistent.rs`](../../../crates/kagari-sema/src/typeck/table/persistent.rs),
      [`typeck/queries.rs`](../../../crates/kagari-sema/src/typeck/queries.rs),
      [`check/body_memo.rs`](../../../crates/kagari-sema/src/typeck/check/body_memo.rs),
      [`store/sessions.rs`](../../../crates/kagari-cli/src/project/store/sessions.rs),
      and [`wire/archive/*`](../../../crates/kagari-bytecode/src/wire/archive.rs).
    - **Trade-off:** Directly coupled to 10M-LOC cold single-package CLI rebuild
      latency and uncompressed `.kbc` footprint; revisit only if package-level
      caching / resident daemons and flat compressed `.kbc` replace those
      requirements.

## Remaining steps and acceptance

No implementation is scheduled yet. Before activating any candidate above:

1. Confirm the explicit trade-off and check for overlap with active Topics 3–7.
2. Run a focused code audit to verify current callers, benchmarks, and spec
   contracts (following the pattern used for direct integer `Range` lowering).
3. Update owning specs before deleting behavior, run focused contract/regression
   tests, and pass all standard local repository gates (`check_structure.py`,
   `check_docs.py`, `check_features.py`, `cargo fmt`, workspace Clippy, and
   `git diff --check`).
