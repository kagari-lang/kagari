# Pre-RE02 Remediation and Hardening Plan (`RE00`–`RE01`)

- **Baseline commit**: `abccb395e` (`feat(runtime): Add the verified compact kernel`), auditing `d8962fdd1..abccb395e` (`RE00` → `MC01` → `MC02` → `MC03` → `RE01`).
- **Role**: Single mandatory entry gate registered in [backend-implementation-plan.md](backend-implementation-plan.md#entry-gate-pre-re02-remediation) before starting `RE02`. The five workstreams below are internal implementation checkpoints, not separate approval gates.
- **Policy**: Follow the Early Development Policy in [AGENTS.md](../AGENTS.md). Replace flawed unpublished KBC2/kernel data structures and internal APIs directly—do **not** retain compatibility shims or aliases.

## Scope and Explicit Deferrals

This gate is strictly scoped to:
1. Confirmed correctness bugs across `RE00`–`RE01`.
2. Architectural and ownership boundaries that `RE02` (`kernel/task/` async `Future` parking, bounded scheduling, debugger observation, `kernel/host/`) will directly build on.
3. High-leverage dead-code and hygiene cleanups with low risk.

**Explicitly Deferred (NOT part of the Pre-RE02 mandatory gate):**
- **Three lineage-wide runtime type/signature interners** (`SignatureId` / `InterfaceCallId` / `TypeId` with candidate staging & atomic publication): premature complexity; pairwise `DeclarationCorrespondence` stays at link time.
- **Changing `LoadString` to allocate on `GcHeap`**: currently `LoadString` is an infallible, non-allocating, non-polling slot load ([vm.rs](../crates/kagari-runtime/src/kernel/vm.rs), lines 467–469). Reclaiming `StringLiteralPool` requires an explicit benchmarked design comparing actor-local cached materialization vs epoch-reclaimable leased chunks—do **not** silently alter `LoadString` execution/safepoint semantics here.
- **Deleting `actual_instructions` from wire `BodyRecord`s**: decouple executable tables from `UpdateEvidence` now (§2.4), and defer wire evidence shrinking to a dedicated slice with an explicit replacement proof for static recipe equality.
- **Removing encode-time readback for shared owner records and `PortableDefinitionTable`** ([wire/io.rs](../crates/kagari-bytecode/src/compact/wire/io.rs), lines 183–202): compact-owned signature, aggregate layout, and source manifest write-side bounds are checked directly on write, while shared `kagari-exec`/`kagari-base` owner records and `PortableDefinitionTable` retain safe readback verification as non-blocking technical debt owned by `RE04` (§9 in [backend-implementation-plan.md](backend-implementation-plan.md)) when wire codecs are consolidated.
- **Heap micro-optimizations & `RE03` prep**: `PageHeader` cache-line/division tuning, small-page runtime `String` allocation, `mark_stack` reuse, `ErrorSource.uri` `Arc<str>` sharing, `VM run_loop` dispatch hoisting, `RE03` multi-root-slice host reentry, and `Cranelift` `compact.rs` overflow/cancel parity (`compact.rs` is `#[cfg(test)]`-only until Cranelift cutover).
- **Broader MIR optimizer rewrites** (`cfg.rs` / `licm.rs` / `cse.rs` redesign) and **legacy v1 / `legacy_bridge` deletion** (owned by `RE04`).
- **Empty marker traits and shared default methods in KBC2**: [catalog/interfaces.rs](../crates/kagari-bytecode/src/compact/catalog/interfaces.rs) (lines 98–120) intentionally excludes them in the current compact subset; fix the vtable key without expanding the supported interface domain.
- **Replacing the overlapping outgoing call window** with fixed windows or non-overlapping frames: centralize the handoff boundary first; re-evaluate only if `RE02` park/resume proves it cannot converge cleanly.

---

## Execution Checkpoints

1. **Checkpoint 1**: Compiler & front-end correctness (`kagari-sema`, `kagari-exec`, `kagari-mir`, `kagari-compiler`)
2. **Checkpoint 2**: Compact ISA decoupling, emitter fixes & independent verifier (`kagari-bytecode`, `compact_emit`)
3. **Checkpoint 3**: Compact heap low-risk safety & threshold hygiene (`kernel/heap`)
4. **Checkpoint 4**: `CodeLease` / `ProgramImage` / `LineageReloadState` split & coherent reload linking (`kernel/code`)
5. **Checkpoint 5**: VM cancellation, bounded `Scratch` pool, `Publication` lock protocol & `RE02` handoff (`kernel/vm`)

---

## Checkpoint 1: Compiler Pipeline Correctness and Cleanup (`RE00`–`MC02`)

### 1.1 Preserve Historical Native Witnesses with Explicit Importer Provenance (`P1`)

**Root cause:**
- [demands.rs](../crates/kagari-exec/src/updates/demands.rs) (`Walker::call_inner`, lines 459–478) looks up natives by `(&import.instance, Some(&import.binding))`, ignoring `callables` and `result_adapter` ([native_import.rs](../crates/kagari-exec/src/native_import.rs), lines 37–48).
  - Currently `CallRequirement::Native` carries only `NativeImport`, and `NativeClosure` has no importer identity.
  - When lookup is empty, `Walker::call_inner` emits `Request::Native(import.instance.clone())`, flattened into `DemandRequests.functions` ([requests.rs](../crates/kagari-exec/src/updates/demands/requests.rs), line 105) and routed to `instance.module()` ([update_requests.rs](../crates/kagari-compiler/src/source/program/update_requests.rs), lines 223–229)—the native's defining module rather than the importing module. That synthesizes protocol adapters under the wrong owner ([instances.rs](../crates/kagari-compiler/src/source/lower/instances.rs), lines 390–424) or fails with `MissingBinding` if the native supplier is external/precompiled.
  - When another module already imports the same `NativeApplication` with a different witness, `natives` is non-empty, so `Walker::call_inner` never emits a request and immediately fails with `UpdateError::InvalidEvidence`.
- [demand_planning.rs](../crates/kagari-compiler/src/source/program/demand_planning.rs) (lines 54–75), [mir/function.rs](../crates/kagari-mir/src/function.rs) (`MirModule::native_applications`, lines 209–223), [program/updates.rs](../crates/kagari-mir/src/program/updates.rs) (lines 194–202), and [program/construction.rs](../crates/kagari-mir/src/program/construction.rs) (lines 115–124) do not deduplicate identical `NativeImport`s across call sites, producing $O(K^2)$ lookups and budget work for $K$ call sites.

**Required changes:**
1. **Bind importer provenance at the evidence owner**:
   - Record the importing module identity where `CallRequirement::Native` is owned (from the checked calling body's owning module / import placement—never inferred from the native's defining supplier and never assuming a generated adapter is present to reverse-engineer the importer).
   - Propagate `(importer_module, NativeImport)` through `NativeClosure`, historical `DeclarationCorrespondence` normalization, and deduplication.
2. **Separate exact witness lookup from same-application enumeration** in `kagari-exec/src/updates/demands/`.
3. **Add a dedicated witness-bearing request** carrying `(importer_module, NativeImport)` in its own `DemandRequests` collection (never flattened into `DemandRequests.functions`).
4. In `Walker::call_inner`, check for an exact `(importer_module, NativeImport)` match; if absent—**even when another importer already carries the same `NativeApplication`**—emit the witness request rather than short-circuiting with `InvalidEvidence`. Keep final `NativeImport` equality strict; do **not** restore the `MC01` outer candidate rebuild loop.
5. In `RequestQueue` (`update_requests.rs`), route historical native witness requests to the recorded **importer** source module so generated protocol adapters land in the exact owning module and external/precompiled native providers remain supported.
6. Deduplicate by exact `(importer_module, NativeImport)` in `DemandSummaries::expand`, `MirModule::native_applications()`, `program/updates.rs`, and `program/construction.rs`.

**Tests:**
- Reload compatibility tests where a boxed `Iterator` `Sum`/`Product` call is deleted from v2 with: (a) zero remaining callers of that native, (b) another module still calling the same native application with a different witness, and (c) an external/precompiled native provider.
- Scaling test with 1,500 calls to the same native in one module asserting linear work/budget growth (not $O(K^2)$).

---

### 1.2 Align `RE00` Closed-Projection Object Safety Across Construction and Call Admission (`P2`)

**Root cause:**
- [typeck/interfaces.rs](../crates/kagari-sema/src/typeck/interfaces.rs) (lines 129–175) accepts a concrete dynamic interface `Service<Int>` whose method signature or bounds contain a closed projection `<Int as Other>::Out` (no erased `Self`).
- [call_contracts/interface.rs](../crates/kagari-exec/src/call_contracts/interface.rs) (lines 254–279, 403–429) invokes `dynamic_interface_valid(&[], &self.interface, ...)` **before** applying normalizations, and [construction/evidence.rs](../crates/kagari-exec/src/call_contracts/construction/evidence.rs) (line 163) calls the same `dynamic_interface_valid` across the entire trait closure, bounds, and **all** methods. Merely moving `self.normalizations` ahead inside `InterfaceCallContract::check` is insufficient because construction admission and uncalled methods must also validate closure consistently.
- [body/operators.rs](../crates/kagari-sema/src/typeck/body/operators.rs) (lines 283–299) invokes `traits::intrinsic_applies`, discards the resolved output, and re-runs `iteration_outputs`/`intrinsic_output`; [language/semantics.rs](../crates/kagari-sema/src/language/semantics.rs) (lines 334, 451) creates fresh `CancellationToken::default()`.

**Required changes:**
1. Resolve closed projections in `dynamic_interface_valid` using the linked `ProofCatalog` in the proper visibility scope across **both** construction admission (`construction/evidence.rs:163`) and call admission (`call_contracts/interface.rs:254-279`), normalizing trait/method signatures and bounds before checking closure while continuing to reject unnormalized/open projections and non-object-safe uncalled methods.
2. Refactor `select_operator` / `intrinsic_applies` to run trait selection once and return the selected application plus associated output (`Item` / operator output), threading the caller's `&CancellationToken` throughout `language/semantics.rs`.

**Tests (general object-safety contract layer — do NOT expand KBC2 interface scope):**
- Sema + general `kagari-exec` construction and call admission (`construction/evidence.rs` & `call_contracts/interface.rs`) accepting a concrete dynamic interface `Service<Int>` with a closed associated-type projection. *(Keep KBC2 `interface_calls` testing in §2.4 restricted to the currently supported closed local traits per [catalog/interfaces.rs](../crates/kagari-bytecode/src/compact/catalog/interfaces.rs), lines 61–106.)*
- Negative test where an **uncalled** method on the same trait still violates object safety and is rejected at both construction and call admission.

---

### 1.3 Close `MC02` Exact-Type Verification Gaps, Delete Dead `promotion.rs` and Preserve Breakpoints (`P1`/`P2`)

**Root cause:**
- [verify/operation.rs](../crates/kagari-mir/src/verify/operation.rs) (lines 145–631) checks only erased `ValueType` for `Convert`, `Numeric`, `LoadConst` (missing narrow-integer value-range checks), `CallTarget::Function` return `dst`, `SourceFunction`/`InterfaceMethod`/`Native`/`Closure` calls, `MakeStruct`/`ReadAggregateField`/`WriteAggregateField`, `MakeEnum`/`TestEnumVariant`/`ReadEnumPayload`, `MakeArray`/`RepeatArray`, `MakeTuple`, `MakeInterface`/`UpcastInterface`, `Unary`/`Binary`, and checks neither `ValueType` nor `MirTy` on `ReadAggregateIndex`/`WriteAggregateIndex` destinations/values.
- `crates/kagari-mir/src/passes/promotion.rs` (583 LOC + 464 LOC tests, retired in Checkpoint 1) always returned immediately at line 37 (`function.locals.len() == function.debug.locals.len()`) on real lowered source ([source/lower/state.rs](../crates/kagari-compiler/src/source/lower/state.rs), lines 409–434).
- [passes/copies.rs](../crates/kagari-mir/src/passes/copies.rs) (lines 144–188, active even in `OptLevel::Debug`), [passes/memory.rs](../crates/kagari-mir/src/passes/memory.rs) (lines 47–79), [passes/memory/constructors.rs](../crates/kagari-mir/src/passes/memory/constructors.rs) (lines 89–91), and [passes/constants.rs](../crates/kagari-mir/src/passes/constants.rs) (lines 301–313) + [passes/dead.rs](../crates/kagari-mir/src/passes/dead.rs) (lines 250–273) can drop reachable statement `instruction_spans` when eliminating redundant/folded instructions.

**Required changes:**
1. **Delete `passes/promotion.rs` and its tests** and remove its invocation in `source/lower/state.rs:245`. Retain direct-SSA, named-home, cell-home, and cross-`await` behavioral tests.
2. **Tighten `verify/operation.rs`** so all instructions above validate exact `MirTy` (plus narrow constant bounds for `i8`/`i16`/`u8`/`u16`/`u32`) before minting `VerifiedMirProgram`: require exact `MirTy::Value(Ty)` for numeric operations, conversions, literals, and ordinary value operands, while continuing to accept matching `MirTy::Cell(Ty)` at positions permitted to pass cells (`CallTarget::Function` parameters, `MakeClosure`/`MakeFuture` captures), preserving `Cell<T>` vs `T` separation for `RE02` park inputs.
3. **Preserve reachable statement observation points** across `copies.rs`, `memory.rs`, `constructors.rs`, `constants.rs`, and `dead.rs` (retain or explicitly re-anchor reachable statement observation points rather than forcing redundant runtime loads to execute). Do **not** expand scope into rewriting `cfg.rs`/`licm.rs`/`cse.rs`.

---

### 1.4 Clean Up Redundant Verification Plumbing, Coverage Traps and Cancellation Tokens

**Root cause:**
- `Release` builds run `verify_mir` up to 4 times per module when DCE edits occur (`update_records.rs:40` discards `FunctionAnalysis` via `into_unverified()`, `passes.rs:94, 102`, `program.rs:191`; `passes.rs` already skips the extra pass when no edits occur).
- `candidate::check_retained` ([source/program.rs](../crates/kagari-compiler/src/source/program.rs), line 153) exports current `publication_demands` and verifies `current ∪ retained`; it must **not** be skipped when `retained` is empty, though empty-history merging/normalization work can be fast-pathed.
- [mir/program.rs](../crates/kagari-mir/src/program.rs) (lines 103–111) `VerifiedMirProgram::update_coverage()` returns `Coverage { ..., natives: &[] }`, forcing callers to manually populate `natives`.
- Legacy reload entrypoints ([reload.rs](../crates/kagari-runtime/src/reload.rs), lines 122–187; [reload/updates.rs](../crates/kagari-runtime/src/reload/updates.rs), lines 93–103, 123–142) drop `CancellationToken`.

**Required changes:**
1. Hand off the post-optimization module seal cleanly into program linking (preserving the shared whole-program budget—never silently turning it into per-module budgets and never reusing pre-edit `FunctionAnalysis`), and give `dead.rs` only the narrow structural check it requires.
2. Keep current `publication_demands` coverage verification active on fresh builds (`candidate::check_retained`), fast-pathing only the empty-history union/import work.
3. Fix `VerifiedMirProgram::update_coverage()` so it never returns a half-initialized `natives: &[]` slice.
4. Consolidate the 3 overlapping `lower_program_*` entrypoints in `kagari-compiler/src/source/program.rs` into `lower_program_with_demands`.
5. Forward the caller's `&CancellationToken` to `prepare_records` / `updates::validate_bytecode` / `updates::prepare` in `kagari-runtime/src/reload/` (plumbing only; no legacy refactor).

---

## Checkpoint 2: Compact ISA Decoupling, Emitter Fixes and Independent Verifier (`MC03`)

### 2.1 Fix `ForLoop` Fusion Saturated Use Count (`P1`)

**Root cause:** [compact_emit/fusion.rs](../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs) (lines 97–102) clamps temp uses with `*count = (*count + 1).min(2);`, while [fusion/loops.rs](../crates/kagari-compiler/src/bytecode/compact_emit/fusion/loops.rs) (lines 176–185) tests `uses[sum.temp.index()] != 2` to prove `sum` has no external uses before deleting its defining `Add`. A 3rd use of `sum` saturates at `2` and triggers wrong fusion.

**Required changes:**
1. Change `fusion.rs:101` to `*count = count.saturating_add(1);` (verify no other fusion depends on clamping at 2).
2. Add deterministic MIR/source regressions asserting: (a) 2-use induction still fuses to `ForLoop*`, and (b) 3-use induction does **not** fuse, passes KBC2 verification, and produces the exact runtime value.

---

### 2.2 Unify `JumpBack` Zero-Offset and Back-Edge Polling Semantics (`P1`)

**Root cause:** Empty `loop {}` hits a 3-way split:
- [compact_emit/assembly.rs](../crates/kagari-compiler/src/bytecode/compact_emit/assembly.rs) (line 354): `offset <= 0` picks `JumpBack`.
- [verify/structure.rs](../crates/kagari-bytecode/src/compact/verify/structure.rs) (lines 451–458): rejects `offset == 0`.
- [kernel/vm.rs](../crates/kagari-runtime/src/kernel/vm.rs) (lines 560–566): polls only when `offset < 0`.

**Required changes:**
1. Codify one ISA rule in `kagari-bytecode::compact::word`:
   - `Jump` / `JumpLong`: strictly forward (`offset > 0`), non-polling.
   - `JumpBack` / `JumpBackLong`: non-positive (`offset <= 0`, admitting `0` for `loop {}`), **always** a taken back-edge poll & `RE02` scheduling event (governed by opcode, never offset sign).
2. Update `verify/structure.rs:451-458` to require `if back { offset <= 0 } else { offset > 0 }`.
3. Split `JumpBack | JumpBackLong` into its own arm in `kernel/vm.rs:560-566` that unconditionally runs `self.poll()?` before jumping.
4. Add an end-to-end `loop {}` test that cancels **after** passing the function entry poll (so cancellation is proven to fire on the zero-offset `JumpBack` back-edge, not at entry).

---

### 2.3 Align Declaring-Body Local Function Direct Calls (`P1`)

**Root cause:** `fn outer() { fn inner() {} inner() }` lowers to `CallTarget::Function` -> `Opcode::CallDirect`, which [verify/product.rs](../crates/kagari-bytecode/src/compact/verify/product.rs) (line 100) and [evidence/canonical.rs](../crates/kagari-bytecode/src/compact/evidence/canonical.rs) (line 666) reject because `Product::callee` only receives module `owner: usize` and checks `id.depth() == 1`. Meanwhile [evidence/inventory.rs](../crates/kagari-bytecode/src/compact/evidence/inventory.rs) (lines 370–384) already validates `local_callable_owner` against the **declaring caller body** (not module-wide visibility).

**Required changes:**
1. Pass the caller's `&ConcreteFunctionIdentity` into the shared `callee` admission rule used by both `Product::callee` and `evidence/canonical.rs`.
2. Admit `CallDirect` to a non-capturing local function **only when the caller is its declaring body** (`local_callable_owner` match). Explicitly keep scope to declaring-body direct calls (do **not** broaden to sibling functions or local recursion in this slice).
3. Add two tests: (a) positive declaring-body call (`fn outer() { fn inner(x: i32) -> i32 { x + 1 } inner(41) }`), and (b) negative crafted KBC2 test where a *different* function in the same module targets `inner` via `CallDirect` and is rejected by the verifier.

---

### 2.4 Decouple Executable `CompactProgram` from `UpdateEvidence` and Tighten ISA Schema

**Root cause:**
- `CallInterface` directly indexes `program.update_evidence.bodies[i].requirement.calls` ([catalog/interfaces.rs](../crates/kagari-bytecode/src/compact/catalog/interfaces.rs), lines 34–36; [verify.rs](../crates/kagari-bytecode/src/compact/verify.rs), lines 295–300), coupling executable verification/linking to `UpdateEvidence` and making `evidence/canonical.rs` read `InterfaceCallContract` out of `UpdateEvidence` to verify `UpdateEvidence`.
- `Origin::Source.file` ([compact/program.rs](../crates/kagari-bytecode/src/compact/program.rs), lines 205–209) indexes `update_evidence.source_manifest`.
- `Switch` admits `F32`/`F64` while `PreparedSwitch` matches raw `u64` bits.
- `MakeArray` / `ArrayRepeat` omit element bank from the opcode, forcing `PreparedFunc::array_banks` sized to `body.refs.len()`.

**Required changes:**
1. **Promote executable tables onto `CompactProgram` / `CompactFunction`**:
   - Add `pub source_documents: Vec<SourceDocumentAnchor>` (or `source_manifest`) directly on `CompactProgram` so `Origin::Source.file` does not depend on `update_evidence`.
   - Add `pub interface_calls: Vec<InterfaceCallContract>` directly on `CompactFunction` (or `CompactModule`); make `CallInterface`'s 14-bit contract operand index that executable table. `evidence/canonical.rs` then extracts `CallRequirement::Interface` from the executable table and independently checks it against `UpdateEvidence`.
   - *(Keep `BodyRecord.actual_instructions` untouched in this slice; wire evidence shrinking is deferred until a dedicated replacement proof for static recipes is designed.)*
2. **Restrict `Switch` to discrete scalar types**: reject `BuiltinType::F32` and `BuiltinType::F64` (alongside `String`) in `wire/bounds.rs:244-250` and `verify/structure.rs:185-191, 807-836`.
3. **Make array construction opcodes bank-explicit**: split `MakeArray` → `MakeArrayScalar` / `MakeArrayRef` and `ArrayRepeat` → `ArrayRepeatScalar` / `ArrayRepeatRef`, deleting `PreparedFunc::array_banks` and `VerifiedCompactProgram::array_element_type`.
4. **Centralize ISA constants and origin helpers in `kagari-bytecode::compact::word`**:
   - Export `MAX_INDEX24`, `MAX_INTERFACE_CONTRACT`, `MAX_BANK`, width/jump-promotion predicates, and `InstructionWords::for_loop_back_edge_origin_pc()`.
   - Align `compact_emit/metadata.rs:333` constant cap with `MAX_TABLE_RECORDS`.
   - Reject `DebugLocal` watch ranges overlapping non-executable `Capture*` prefixes (`pc < entry_pc`) in `verify/origins.rs:163-164`.

---

### 2.5 Fix Real Quadratic Catalog Scanning, Verifier Redundancy, DCE Edge Case & Consuming API

**Required changes:**
1. **Eliminate real quadratic scanning in `catalog.rs:38-57`**:
   - `ProgramProofs::view` ([resources.rs](../crates/kagari-exec/src/exec_types/proofs/resources.rs), lines 48–71) currently scans all program-wide records per module, making the $O(M \times \text{total\_items})$ cost real—not just a budget-accounting bug.
   - Index/partition `ProgramProofs` records by owning module first so `view(scope)` only traverses modules in `scope` (scaling with $\sum_m |\text{scope}(m)|$), **then** align `catalog.rs`'s work charge to match the actual scoped work.
   - Add a 120-module test asserting **scope-bounded work scaling** (not merely that it avoids `VerifyError::Limit`).
2. **Fix `evidence/inventory.rs` DCE handling without weakening authorization**:
   - Allow preserved `CallRequirement::Unknown(NativeReentry)` when `DisplayString` was DCE'd after pre-opt capture.
   - For DCE'd `CallRequirement::Construction`, distinguish *historical demand* from *executable permission*: validate that the preserved `Construction` still matches a checked application in the linked catalog without requiring a surviving `MakeInterface` instruction in the optimized body.
   - Add an `OptLevel::Release` test for `if false { s.display() }` and dead `MakeInterface`.
3. **Eliminate double `Graph` + `ProgramProofs` build**: pass `&Graph` and the root `ProofCatalog` from `catalog::verify_product` into `evidence::verify_evidence` inside `VerifiedCompactProgram::new` (`verify.rs:115-131`).
4. **Drop `Flow` forward states before `liveness::derive`**: extract only the CFG/reachability summary needed by `liveness` and `tail` before allocating `liveness` tables (`verify/structure.rs:121-135`), and split `verify/structure.rs` (1,165 raw LOC) into focused submodules (`control.rs`, `aggregates.rs`, `ops.rs`).
5. **Add `VerifiedCompactProgram::into_parts(self)`** for zero-clone kernel linking, plus `owner_module(FunctionRef)` and indexed `interface_vtable`.
6. **Write-side wire bounds (`wire/io.rs:183-202`)**: enforce write-side bounds directly on compact-owned signatures, aggregate layouts, and source manifests; retain readback for shared `kagari-exec`/`kagari-base` owner records and `PortableDefinitionTable` as non-blocking technical debt deferred to `RE04` when shared wire codecs are consolidated.

---

## Checkpoint 3: Compact Heap Low-Risk Safety & Threshold Hygiene (`kernel/heap`)

*(High-risk or purely performance-oriented heap refactors—`PageHeader` cache-line/division tuning, small-page runtime strings, `mark_stack` reuse, `RE03` multi-slice reentry—are intentionally excluded from this gate.)*

**Required changes:**
1. **Fix `wasm32` `SMALL_REPEAT` cutoff** ([heap/repeat.rs](../crates/kagari-runtime/src/kernel/heap/repeat.rs), lines 6–7): compute per-carrier cutoff from `size_of::<GcSlot>()` vs `size_of::<u64>()`.
2. **Account for upcoming large allocation size in rooted pre-allocation polls**: add `GcHeap::collection_due_for(&self, upcoming_bytes: usize) -> bool` (`self.live_bytes.saturating_add(upcoming_bytes) >= self.next_threshold`) and call it before allocating large `ArrayRepeat` and `StringPartsJoin` buffers (soft GC trigger only; never a hard quota).
3. **Avoid private `Arc<Mutex<Vec<Block>>>` when no shared `PagePool` is injected**: change `GcHeap::allocate`/`sweep` ([heap.rs](../crates/kagari-runtime/src/kernel/heap.rs), lines 294, 499–502) to take `Option<&PagePool>` and use direct `Block::new`/drop when `None`.
4. **Remove test-only `alloc_immortal` and `alloc_aligned`** (`heap.rs:252-267`):
   - Test immortal marking through real `ImmutableString` literals; guard `GcPtr::set_scalar` against `GC_IMMORTAL`.
   - Simplify `TailHeader` ([storage.rs](../crates/kagari-runtime/src/kernel/heap/storage.rs), lines 94–97) by removing unused `scalar_align_log2`.
5. **Fix `GcPtr::mark` aliasing hygiene** (`storage.rs:176-188`): take `&ObjHeader` first and form `&mut ObjHeader` only inside the `GC_LARGE` branch.
6. **Tighten visibility**: narrow unnecessary `pub(crate)` items in `kernel/heap.rs` to `pub(super)` / `pub(in crate::kernel)` (or `#[cfg(test)]`).

---

## Checkpoint 4: Code Leases, Addressing Separation and Coherent Reload Linking (`kernel/code`)

### 4.1 Split `ProgramImage` into Three Owners with Explicit Addressing Domains

**Root cause:**
- [ProgramImage](../crates/kagari-runtime/src/kernel/code.rs) (lines 166–184) bundles current dispatch, reload-only metadata (including a full `UpdateEvidence` clone inside `StaticEvidence`), and old body leases into one `Arc`.
- `PreparedFunc::link` (`code.rs:521-527`) relocates ordinary calls and `MakeClosure` into the same lineage-stable `FunctionRef` space, causing removed generated closures to leak permanent `None` holes in `active_funcs` (`code.rs:267, 415-442`) and conflating current dispatch with exact-epoch body leases.

**Required changes:**
1. **Pick one unambiguous lease granularity (epoch-level `CodeLease`) and split into 3 owners with atomic publication**:
   - **`CodeLease` (`Arc<CodeLease>`)** — retained by `Callable::Generated`, `Cell::Cold(Recipe)`, `Scratch::images`, `Publication::introduced`, and future `RE02` `Future`s:
     - Owns ONLY immutable execution data for that epoch: `image_id`, `lineage_id`, `epoch`, `bodies: Box<[PreparedFunc]>` (containing the epoch's named bodies, local closures, and static initializers), `constants`, and `documents`.
     - Owns **zero** reload/linking metadata (`ReloadFacts`, `FunctionSlots`, `slot_introductions`, `AggregateContracts`, `StaticReloadEvidence`, `UpdateEvidence`).
   - **`ProgramImage` (`Arc<ProgramImage>`)** — active execution view held by `Vm` and `SharedProgram`:
     - Owns `code: Arc<CodeLease>`, `literals: StringLiteralPool` (preserving lineage inheritance of prior literals so strings stored in statics/heap objects survive after old `CodeLease`s drop; keep `LoadString` non-allocating in this slice), `active_funcs: Box<[Option<ActiveSlot>]>` (lineage-stable slots for **named/entry/method** targets ONLY—never generated closures—where each `ActiveSlot` carries `{ body: BodyIndex, introduced_in: u64 }` so `bind_named` / `resolve_named` validate slot introduction identity directly on `ProgramImage`, including for `Vm::dedicated` with no coordinator), `interfaces: InterfaceTables`, `statics: Box<[StaticBinding]>`, `entry: Option<FunctionRef>`.
     - Cold name-to-slot lookup (`FunctionSlots`) stays off `CodeLease` (held on the cold binding/reload side, not on hot execution leases).
   - **`LineageReloadState`** — held **only** by `SharedProgram` / reload coordinator (never leased to closures, cold statics, frames, or actors):
     - Owns `ReloadFacts`, `FunctionSlots`, `AggregateContracts`, `StaticSlots`, and `StaticReloadEvidence` (initializer-only subset, never full non-static `UpdateEvidence`).
   - **Staged candidate & atomic commit**: `prepare` builds a staged candidate `(base_image_id, Arc<ProgramImage>, LineageReloadState)` outside the lock; `publish` verifies `base_image_id == current.image_id()` under `SharedProgram`'s lock and commits both `ProgramImage` and `LineageReloadState` together atomically. Failed or stale candidates advance neither half. Keep the existing regression proving a losing sibling candidate's `NamedEntry` cannot invoke the winner's new slot.
2. **Explicitly separate the 3 addressing domains** (never overload one untyped `FunctionRef`):
   - **Current dispatch** (`CallDirect`, named function values `Callable::Named`, interface method targets, `NamedEntry`): lineage-stable `FunctionRef` resolved via `self.image.active_funcs`.
   - **Exact-epoch generated closures** (`MakeClosure` for generated bodies, `Callable::Generated`): image-local `BodyIndex` resolved strictly inside the executing/captured `Arc<CodeLease>` (never enters `active_funcs`, zero `None`-hole slot leaks).
   - **Exact-epoch static initializers** (`Cell::Cold(Recipe)` and `Publication::introduced`): `(Arc<CodeLease>, BodyIndex)` resolved strictly inside the introducing `CodeLease`. Each `Introduction` in `Publication` explicitly stores `{ first_slot: usize, lease: Arc<CodeLease>, initializers: Box<[BodyIndex]> }` so skipping actors (`A → C`) have the exact slot-to-body mapping without querying `CodeLease` for static descriptors.
3. **Slim `PreparedFunc` & decouple `CallableTable` from `ProgramImage`**:
   - Store `Callable::Named(FunctionRef)` inline in the closure object's scalar payload (zero side-table lookup on named function values).
   - Have `CallableTable` hold `Arc<CodeLease>` (not `ProgramImage`).
   - Replace `PreparedFunc::tail_calls: Box<[bool]>` with sorted `Box<[u32]>` of `call_pc`s.
   - Consume `VerifiedCompactProgram::into_parts()` inside `link_against` to eliminate whole-program deep clones.

---

### 4.2 Unify `DeclarationCorrespondence`, Fix Link Order, Diagnostics, VTable Keys and Static Limits

**Root cause:**
- `ReloadFacts::scope` (`code/reload.rs:65-124`) and `StaticEvidence::new` (`code/statics.rs:116-158`) build two separate `DeclarationCorrespondence` scopes and re-clone impl headers; `StaticEvidence::new` runs full `import_verified_evidence` even when `previous.is_none()` and immediately drops the result.
- `SlotPlan::new` (`code.rs:427`), `StaticTable::link` (`code/statics.rs:55-58`), `InterfaceTables::link` (`code/interfaces.rs:104`), and `AggregateContracts::check_reload` (`code/aggregate.rs:118`) compare raw un-normalized `DefinitionId` / `Signature` / `Ty`.
- `plan.check` runs last (`code.rs:281-283`), masking `MissingModule`/`AmbiguousLocal`; `reload.rs:206, 220, 318, 324` leaks synthetic correspondence `DefinitionId`s in `LinkError`; `reload.rs:389-393` omits `poll(cancel)`.
- `InterfaceTables` keys vtables by `methods[0].target` (`code/interfaces.rs:52, 100-120`); `StaticTable` allows `1 << 30` slots (`statics.rs:64-67`) while `LoadStatic*` encodes `u16` (`code.rs:543-545`).

**Required changes:**
1. Build **one** pairwise `DeclarationCorrespondence` scope per reload transition (`ReloadPlan::new`) and share it across:
   - `ReloadPlan::check` — run **immediately after `ReloadPlan::new`** (before linking statics, interfaces, aggregates, or bodies).
   - `SlotPlan::new` — compare normalized signatures.
   - `StaticTable::link` — match normalized `DefinitionId`/`StaticContract`, enforce `u16::MAX as usize + 1` (65,536) static slot limit matching `LoadStatic*`, and skip `StaticReloadEvidence` comparison when `previous.is_none()`.
   - `InterfaceTables::link` — key vtables by normalized `(trait_type, for_type)` instead of `methods[0].target` (keeping existing compact verifier exclusion of empty/default methods unchanged); handle `TypeTransformError::Cancelled` explicitly in `InterfaceModule::call`.
   - `AggregateContracts::check_reload` — compare normalized `(declaration, arguments)` and layouts; remove the unreachable duplicate `InconsistentAggregateLayout` check.
2. Preserve **original** `DefinitionId`s when constructing `LinkError` in `code/reload.rs`, and add `poll(cancel)?` inside `interface_preserved`.
3. Define the compact publish history boundary explicitly: document both the `LineageReloadState` ↔ runtime `RetainedDemands` / `kagari_exec::updates::DemandEnvelope` handoff contract and the exact set of obligations enforced vs rejected in this slice—compact publish verifies module/declaration/export correspondence, named function signatures, aggregate layouts, static contracts & initializer recipes, and admitted sync-script interface tables, while rejecting unsupported historical obligations (general Native/Host/async targets) before execution rather than treating stable slot continuity as a complete coverage proof.

---

## Checkpoint 5: VM Cancellation, Bounded `Scratch` Pool, Lock Protocol and `RE02` Handoff (`kernel/vm`)

### 5.1 Clarify `admit_static` Cancellation Commit Point

**Context:** Per [failure-semantics.md](spec/failure-semantics.md#static-initialization-failures) (lines 75–81), failure *before* the transition to `Initializing` leaves the cell `Cold`, while cancellation *after* that transition **must** leave the cell `Failed`. The current second `self.poll()` at [vm/statics.rs](../crates/kagari-runtime/src/kernel/vm/statics.rs) (line 181) is therefore not a spec violation, just a redundant post-commit poll.

**Required changes:**
1. Remove the redundant post-commit `self.poll()` at `statics.rs:181`; if checking cancellation right before commit, run a single lightweight `self.cancel.check()` *after* `scratch.reserve(...)` and *before* mutating `Cell::Initializing` / pushing the frame.
2. Test both boundaries explicitly: (a) cancellation observed before the `Initializing` commit leaves the cell `Cold` and runnable later; (b) cancellation after `Initializing` (during initializer execution) leaves the cell `Failed`.

---

### 5.2 Bound TLS `Scratch` Pool (`Cell`-Based, No Hot-Path Rebalancing Yet)

**Root cause:** [vm/scratch.rs](../crates/kagari-runtime/src/kernel/vm/scratch.rs) (lines 63–72, 128–169) uses an unbounded `UnsafeCell<Vec<Scratch>>` TLS pool and never evicts oversized buffers.

**Required changes (bounded caching only—defer runtime bank rebalancing):**
1. Replace `UnsafeCell<Vec<Scratch>>` with `Cell<Vec<Scratch>>` (zero `unsafe`).
2. Bound `POOL` in `Loan::drop`:
   - Cap cached entries per thread (e.g., `MAX_POOL_ENTRIES = 8`).
   - Drop (do not return to `POOL`) any `Scratch` whose committed capacity exceeds a bounded reuse ceiling (e.g., 64 KiB total).
   - For `Vm::dedicated`, reset `Scratch::default()` between top-level runs when a prior run inflated committed capacity beyond the reuse ceiling (matching `fits_entry` discipline).
3. Preserve [security.md](spec/security.md) (lines 28–38) committed-capacity accounting: keep `StackOverflow` (budget exceeded) distinct from `AllocationFailure` (real OOM); do **not** misclassify allocator rounding as OOM and do **not** introduce runtime shrinking on live stacks. Explicitly accept that a cached `Scratch` *below* the reuse ceiling retains its committed capacity toward `limits.bytes`; defer on-demand live-stack bank rebalancing to a follow-up only if `RE02` scheduling workloads show a need.
4. Add targeted tests for: (a) TLS pool entry cap and oversized-scratch eviction (plus `Vm::dedicated` reset), (b) committed-capacity `StackOverflow` vs `AllocationFailure` distinction intact, and (c) Miri on `kernel::vm::scratch`.

---

### 5.3 Clean `Publication` Lock Protocol (`vm/publication.rs`)

**Root cause:** [vm/publication.rs](../crates/kagari-runtime/src/kernel/vm/publication.rs) (lines 108–169) runs actor-local `cells.prepare`/`cells.append` while holding `SharedProgram`'s mutex, drops retired `Arc<ProgramImage>`s inside `Publication::depart`'s lock, and mixes `.expect(...)` with `unwrap_or_else(|e| e.into_inner())`.

**Required changes:**
1. Keep `SharedProgram`'s mutex limited to consistency checks and atomic state transitions:
   - Collect retired `Arc<CodeLease>`s from `Publication::depart` into a local `Vec` and drop them **after** releasing the lock (matching `publish`, lines 76–77).
   - Move actor-local `StaticCells::prepare` / batch assembly out of the lock via a **single-snapshot adoption protocol** split into **fallible reserve** and **infallible commit** (no unbounded retry loop under continuous publishing):
     1. Lock #1: snapshot `(target_image: Arc<ProgramImage>, target_epoch, target_static_count, Vec<Arc<Introduction>> for epoch in (self.epoch, target_epoch])` — cloning only `Arc` handles under the lock, never deep-copying initializer slices — without advancing `self.epoch` (keeping all needed `Introduction` leases pinned while the actor prepares).
     2. Outside lock (fallible reserve only): reserve capacity for `StaticCells` and `GcHeap::static_roots` up to `target_static_count` without extending visible cell/root lengths yet. On failure, spare capacity may remain, but no new cells, no new visible roots, no `self.epoch` change, and no `self.active` change are committed.
     3. Lock #2 + infallible commit: advance `self.epoch` to `target_epoch` (a committed epoch in this lineage), increment `subscribers[target_epoch]`, call `depart(old_epoch)` to collect retired `Introduction`s, release the lock, then perform the infallible length extension / `Cell::Cold` installation and switch `self.active = target_image`, and drop retired `CodeLease`s outside the lock. Any newer epoch published concurrently during step 2 is adopted cleanly on the next entry, guaranteeing termination without starvation.
   - Do **not** assume `BTreeMap::entry` is fallible; standardize mutex poison handling across `SharedProgram` and `Subscription`.

---

### 5.4 Clean `ForLoop` Back-Edge Fault Reporting, `Vm` Ergonomics and Call-Window Handoff

**Required changes:**
1. **Remove `BACK_EDGE_FAULT` bit-stealing on `CallFrame.pc`** (`vm.rs:594, 772`): report back-edge poll faults via an explicit error-path marker (`FaultOrigin::Instruction` vs `FaultOrigin::ForLoopBackEdge`) so `frame.pc` is always a clean word PC and `RE02` debugger inspection never sees a masked/mismatched PC.
2. **Check cancellation before `adopt()`** in `Vm::run_named` (`vm.rs:213`).
3. **Clean `Vm` entry API**: add `Argument::Unit` matching `Value::Unit` (`vm.rs:162-171`), and expose read-only `ty()` / `root()` accessors on `TypedRoot` (retaining heap-ownership validation).
4. **Centralize the single call-window handoff contract** in `vm/call.rs` (one explicit handoff structure covering caller window clearing, prefix installation, bank reservation, and return restoration) so `RE02` park/resume and `RE03` native/host calls share the exact same bank layout and commit boundary without sharing verifier logic.

---

## Verification and Acceptance Gate

### Focused Regressions Required
1. **Checkpoint 1**:
   - Historical `NativeImport` witness preservation (zero callers, alternate-importer same application, external provider) + 1,500-call linear work-scaling test.
   - Concrete dynamic interface with closed projection (Sema + general `kagari-exec` construction/call admission, NOT KBC2): positive construction + call tests + uncalled non-object-safe method negative test.
   - Exact-type MIR verifier rejections (`i8`/`i32` in `Numeric`/`Convert`/`LoadConst`, wrong call return / aggregate field / array index `MirTy`), breakpoint preservation across `Debug`/`Release`, and legacy reload token forwarding.
   - Calls through a child interface keep the same dispatch path and prove the
     exact applied parent in linked MIR, including Host and collection callers.
     Nested tuple copy-back keeps aliases unchanged and rejects an in-place
     update of an SSA tuple temporary.
2. **Checkpoint 2**:
   - `ForLoop` fusion: 2-use fuses, 3-use does not fuse and computes exact result.
   - `loop {}` end-to-end compile → verify → cancel **after** entry poll (proving zero-offset `JumpBack` back-edge poll).
   - Declaring-body local `CallDirect` positive test + same-module non-declarer negative rejection test.
   - Float `Switch` rejection, `DebugLocal` `Capture*` prefix rejection, 120-module catalog test asserting scope-bounded work scaling, and `OptLevel::Release` DCE-removed `DisplayString` / `MakeInterface` evidence tests.
3. **Checkpoint 3**:
   - Miri on `kernel::heap` (after `GcPtr::mark` aliasing fix, `TailHeader` simplification, `Option<&PagePool>`, and `SMALL_REPEAT` fix) + pre-allocation soft GC trigger test for large `ArrayRepeat`/`StringPartsJoin`.
4. **Checkpoint 4**:
   - `CodeLease` isolation: with an epoch-0 closure or cold static alive, verify `LineageReloadState` (and all epoch-0 reload/linking metadata) is detached and not pinned; verify an epoch-0 string literal stored in a static/heap object remains readable across GC after epoch-0 `CodeLease` drops; repeated closure removals never leak `active_funcs` slots; losing sibling candidate's `NamedEntry` cannot invoke the winner's new slot.
   - Reload with shifted declaration `occurrence`s across `SlotPlan`, `StaticTable`, `InterfaceTables`, and `AggregateContracts`; missing-module / ambiguous-local errors reported without being masked and with original (non-synthetic) `DefinitionId`s.
5. **Checkpoint 5**:
   - `admit_static`: cancel before `Initializing` commit → stays `Cold`; cancel after commit → becomes `Failed`.
   - `Scratch`: TLS pool entry cap & oversized-scratch eviction (plus `Vm::dedicated` reset), committed-capacity `StackOverflow` vs `AllocationFailure` intact, and Miri on `kernel::vm::scratch`.
   - `Publication`: retain existing `A → C` (`B` recipe, `C` helper, `B` reclamation) regression, plus concurrent-publish test proving single-snapshot adoption (adopting captured epoch while a newer epoch publishes, then adopting the newer epoch on next entry; failed prepare leaves `cells`/`epoch`/`active` unchanged; retired `CodeLease`s dropped outside lock).

### Required Local Acceptance Commands

Per [AGENTS.md](../AGENTS.md):

```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

Plus focused `cargo test` runs for affected packages (`kagari-sema`, `kagari-exec`, `kagari-mir`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime`) and Miri on `kagari-runtime`'s `kernel::heap` and `kernel::vm::scratch` tests. Full-workspace `cargo test --workspace --no-fail-fast` remains CI-only.

### Exit Criteria to Enter `RE02`
- All non-deferred Checkpoint 1–5 items above implemented and covered by focused
  regressions.
- `CompactProgram` owns the executable source manifest, and each `CompactFunction`
  owns its `interface_calls`, independently of `UpdateEvidence`.
- `ProgramImage` split into `CodeLease` (zero reload metadata) / `ProgramImage` (generated closures outside lineage-stable `active_funcs`, explicit addressing domains) / `LineageReloadState`.
- All local quality commands pass with no new diagnostics, and the selected
  strict-provenance Miri cases pass. The Miri runner's notice about ignored
  optimization levels is not a code warning.

## Implementation and Validation Status

- **Checkpoint 1:** Historical Native requests retain the importer and exact
  witness; current and historical coverage still pass through the final seal.
  The repeated-import regression checks work against a budget for 1,500 calls.
  Closed projections are checked by the linked general construction/call contracts,
  without broadening KBC2. Concrete MIR now checks exact ordinary operands and
  allowed cell carriers across linked calls and constructions. The compiler uses
  one lowering entry point, keeps reachable standalone expression observations,
  and passes final module seals to linking. Pre- and post-optimization verification
  have separate shared whole-program budgets; DCE derives only block reachability.
  Legacy publication forwards the caller's token into retained-record admission.
- **Checkpoint 2:** KBC2 executable contracts and source anchors have their own
  tables. Fusion, zero-offset back edges, declaring-body calls, exact bank
  admission, and preserved evidence have focused regressions. The 120-module
  proof test observed 241 record visits / 480 work units for isolated scopes
  and the root, and 477 / 834 after adding 118 dependencies on one provider.
  The unpublished record layouts changed without bumping the ISA identifier;
  discard and rebuild previously produced compact artifacts. The tracked Core and
  Standard images are not KBC2 and their generator check passed unchanged.
- **Checkpoints 3–5:** Rooted allocation pacing includes pending buffers and
  the heap retains no implicit private page pool. Exact bodies and source facts
  are leased without retaining reload metadata. Named slots remain lineage
  dispatch entries; generated bodies and static recipes are epoch-local.
  Adoption reserves before committing one captured publication, bounds idle TLS
  scratch, and retains literal lineage independently of old code leases.

**Deferred to RE04 (§2.5, write-side bounds):** Signatures, struct/enum layouts,
and the executable source manifest enforce their nested bounds on write.
`compact::wire::io::Output` retains readback for shared owner records and the
portable definition table until those codecs enforce equivalent writer bounds.

**Local validation:** The structure, formatting, workspace Clippy and whitespace
checks passed. The runtime kernel/reload selection passed 79 tests; strict
provenance Miri passed 15 heap, scratch and escaped-literal tests. `wasm32` with
`web` and test code compiled; no Wasm tests were executed. The selected Exec,
Sema, compact bytecode and compact Cranelift tests passed. All 64 MIR unit tests
and the compiler unit selection passed after excluding three cases independently
reproduced on a clean `abccb395e`: both scalar transport placement cases and
`range_construction_rejects_forged_shapes_and_endpoints` (unresolved `end_bound`).
Their assertions remain unchanged. This initial selection did not run the full
workspace or start `RE02`.

**Workspace-test follow-up:** An explicitly requested workspace run and a
comparison with `abccb395e` exposed 15 new failures in the general MIR path.
Linked MIR checks boxed receivers against scoped applied ancestry; other call
arguments and results remain exact. Lowering reconstructs a tuple into a new SSA
value before committing the write, also fixing the earlier optimized aliasing
failure. The checkpoint does not expand the compact interface subset.
Affected language-contract and async tests now prepare explicit Std snapshots;
production analysis still honors caller-owned package scopes. The source-free
fixture is generated separately, as in CI. The focused MIR, compiler, Runtime,
and Std selections passed (11 tests), including all affected interface routes.
The `kagari` facade rerun with `stdlib` passed all 32 artifact tests and 555 of
561 library tests, up from 488. The six remaining facade failures reproduced on
`abccb395e`. The existing compiler placement, range, and unsigned-shift failures,
along with other baseline Runtime and Std failures, are separate from these MIR
fixes. All four local quality checks and the bundled image check passed. The
workspace was not rerun after these fixes. `RE02` has not started.
