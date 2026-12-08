# Post-RE02 Tightening and Verification Patch (`15b7ce93f`)

- **Status**: Implemented; see [post-RE02 implementation and validation](backend-implementation-plan.md#post-re02-remediation).
- **Baseline commit**: `15b7ce93f` (`feat(runtime): Add Compact async and Host fields`).
- **Role**: Small, self-contained closure patch before starting `RE03` (§8 in [backend-implementation-plan.md](backend-implementation-plan.md)).
- **Policy**: Fix only the confirmed bug, scope-cancellation/authority alignment, missing `RE02` acceptance regressions, and guaranteed-win cleanups below. Do **not** start `RE03` (public SDK cutover, `kernel/native/`, Host vtables, `core.kbc`/`standard.kbc` refresh, or public `scope.spawn`).

---

## 1. Required Fixes

### 1.1 Fix Verifier False Rejection on Dead-Code-Eliminated Host Field Access

- **Location**: [crates/kagari-bytecode/src/compact/evidence/inventory.rs](../crates/kagari-bytecode/src/compact/evidence/inventory.rs) (lines 396–402), paired with [crates/kagari-bytecode/src/compact/evidence/canonical.rs](../crates/kagari-bytecode/src/compact/evidence/canonical.rs) (lines 194–212).
- **Problem**: `canonical.rs` maps `HostGetField*`/`HostSetField*` to `CallRequirement::Unknown(UnknownReason::NativeReentry)`. When MIR optimization (`OptLevel::Release`) eliminates the only Host field access in a module without `core::fmt::Display` (e.g., `if false { actor.hp; }`), `module.host_fields` is **empty** (populated only when surviving instructions are emitted) and `actual` has `has_native_reentry == false`. `inventory.rs:396-402` then unconditionally calls `display_member(graph, owner)?`, falsely rejecting a valid compiled program.
- **Fix**: Accept a preserved `Unknown(NativeReentry)` demand without surviving `actual` reentry instructions when **either** `display_member(graph, owner)` succeeds **or** the importer module carries a checked external Host schema (`module.external_types`) with a field visible and readable to `owner`. Do **not** retain dead executable `host_fields` descriptors and do **not** claim module-level schema presence authenticates the original dead body.
- **Regressions**:
  - Positive: Host-using module with **no reachable `Display`**, **no surviving Host instructions**, and **`module.host_fields.is_empty()`**, where the historical `Unknown(NativeReentry)` demand remains in `UpdateEvidence`, passing wire encode/decode → `VerifiedCompactProgram::new`.
  - Negative: module with neither reachable `Display` nor an eligible checked Host schema still rejects a fabricated `Unknown(NativeReentry)` demand.

---

### 1.2 Unify `TaskScope` Authority (`Arc`/`Weak`), Cross-Thread Drop Cancellation & Active-Slice Propagation

- **Location**: [crates/kagari-runtime/src/kernel/vm/driver.rs](../crates/kagari-runtime/src/kernel/vm/driver.rs) (lines 6, 47, 65, 224–227, 245, 251, 486, 567–573).
- **Problem**: `TaskRuntime.scope_authority` currently uses `std::rc::{Rc, Weak}` (violating the zero-`Rc` kernel rule), making `TaskScope` `!Send`. Meanwhile `TaskRuntime::admit` subscribes `scope.closed` only to wake `ticket`, and `Task::run` binds `Execution.cancel` solely to `&self.handle.0.token`. Moving `TaskScope` to `Arc<()>` / `Weak<()>` enables cross-thread `TaskScope::drop` cancellation requests (while explicit `close_task_scope` remains actor-only), which makes mid-slice scope drop reachable—so active-slice cancellation propagation must land together with the `Arc` migration. *(Note: removing `Rc` satisfies the zero-`Rc` rule; it does **not** make `Vm: Send`, since `GcHeap` and `Scratch` still contain `NonNull`-bearing `GcSlot`s. Narrow `std::cell::Cell` usage in `vm/scratch.rs` and `host/store.rs` is documented as an explicit non-`RefCell` exception in [backend-implementation-plan.md](backend-implementation-plan.md).)*
- **Fix**:
  1. Replace `rc::Rc<()>` / `rc::Weak<()>` with `sync::Arc<()>` / `sync::Weak<()>` on `TaskRuntime.scope_authority` and `TaskScope.actor`, defining the contract explicitly: cross-thread `Drop` of `TaskScope` requests cancellation; explicit `close_task_scope` remains actor-local.
  2. Forward `scope.closed` cancellation to `TaskHandle::cancel()` via a lightweight `Wake` adapter holding `Weak<TaskControl>` (never pinning a finished task).
  3. Preserve exact ordering against terminal success publication: `TaskHandle::cancel()` and `TaskHandle::publish()` serialize under `TaskControl.publication`. If terminal success has already been published, scope cancellation is a no-op; if not yet published, `handle.0.token.cancel()` fires (immediately observable by `Execution::poll()` mid-slice and waking `ticket`), and a concurrent `publish(Ok(_))` observing the cancelled token under the same lock commits `Err(Fault::Cancelled)`.
- **Regressions**: Using **bounded** static-initializer loops and deterministic cancellation triggers (never unbounded loops that could hang on failure), test: (a) `TaskHandle::cancel()` during a non-yielding static initializer, (b) cross-thread `TaskScope` drop / scope cancellation during a non-yielding static initializer, and (c) subsequent sibling task access observing `Fault::StaticFailed` (not `Fault::StaticCycle`) while a completed task's already-published `Ok` outcome is unaffected by a later scope drop.

---

## 2. Missing `RE02` Acceptance Regressions

### 2.1 Falsify Chain-Wide `max(bank_ends) > top_ends` Resume Reservation

- **Location**: [crates/kagari-runtime/src/kernel/vm/tests/async_execution.rs](../crates/kagari-runtime/src/kernel/vm/tests/async_execution.rs).
- **Gap**: In `bounded_sync_subchain_keeps_its_loop_index_and_can_finish_beside_a_spinner`, `counted` has larger `bank_ends` than `subchain`, so `max_ends == top_ends`. In addition, taking only a single `Loan` does not isolate a TLS pool that holds up to 8 entries.
- **Regression**:
  - Construct a caller whose outgoing window makes `max_ends[bank] > top_ends[bank]` on at least one physical bank (explicitly assert `max_ends[bank] > top_ends[bank]` in the test), call a narrower callee that yields/awaits, resume with an empty `Scratch` or explicitly drain the TLS pool after parking, return into the wide caller, and verify `CallHandoff::restore` and subsequent caller work succeed.
  - During verification, temporarily change `ParkedChain::restore` to reserve `self.top_ends` instead of `self.max_ends`, confirm this test fails, then restore `self.max_ends`.

---

### 2.2 Semantic Contract Tests for Host Storage & Computation Retention (No Mechanical Matrix)

- **Location**: [crates/kagari-runtime/src/kernel/vm/tests/host.rs](../crates/kagari-runtime/src/kernel/vm/tests/host.rs).
- **Contract A (Ordinary script storage -> `Fault::HostStorage`)**:
  - Cover the shared `allocate_tail` construction path with a representative case (e.g., `MakeStruct` or `MakeArrayRef`), plus in-place write (`SetStructFieldRef` / `ArraySetRef`), `ArrayRepeatRef`, `StoreStaticRef`, and `finish_static` (static initializer return). Verify `Fault::HostStorage` and confirm existing storage contents / completed effects remain intact (or `StaticFailed` on initializer failure).
- **Contract B (Computation retention)**:
  - Add one real end-to-end test proving a **durable same-registry Host root** survives across suspension (`ParkedChain` / cold `Future` / closure).
  - Add one real test proving **transitive rejection** through a mutable alias (`Cell` / closure) or active operation borrow guard (`HostFault::BorrowConflict`).
  - Test each rule at the layer that actually owns it; do **not** weaken upstream admission checks to manufacture VM inputs.
- *(Note: `MakeInterface` Host-root retention checks are deferred to `RE03` when `TyKind::Host` vtables become admissible, avoiding premature object-graph traversal on struct-only `MakeInterface` calls; `scope_compile_fail.rs` remains a private fixture until `RE03` promotes `scope_host` to a public API with a live `compile_fail` doctest.)*

---

## 3. Targeted Guaranteed-Win Cleanups

1. **Skip unnecessary `Loan::take` on dedicated VMs in `Vm::run_scoped_host`** ([vm/host.rs](../crates/kagari-runtime/src/kernel/vm/host.rs), lines 79–87): call `Loan::take` only in the `else` branch, matching `Vm::run_current` (`vm.rs:299-308`).
2. **Remove unreachable dead branch in `ParkedChain::capture`** ([vm/parking.rs](../crates/kagari-runtime/src/kernel/vm/parking.rs), lines 100–102): `check_parkable(..., false)` always returns `Err(...)` on rejection (never `Ok(false)`), so call `if !edges.is_empty() { execution.check_parkable(&edges, false)?; }`.
3. **Split `driver.rs` unit tests out** ([vm/driver.rs](../crates/kagari-runtime/src/kernel/vm/driver.rs), currently 1,062 raw LOC) into `vm/tests/driver.rs` (or `vm/driver/tests.rs`) for LOC headroom ahead of `RE03`.
4. **Drop redundant `Option` wrapper on `park_liveness` and empty `watched` allocations** ([verify.rs](../crates/kagari-bytecode/src/compact/verify.rs), line 125; [verify/liveness.rs](../crates/kagari-bytecode/src/compact/verify/liveness.rs), lines 152–159): store `Vec<Box<[ParkLiveness]>>` directly and leave `watched` empty when `watches.is_empty()`.

*(Explicitly omitted: no defensive `retire()` on unreachable sync `Execution::run`, no extra `PhantomData` on `HostAccess`, and no duplicate sync-only refusal list in `compact_emit`—remaining sync-only opcodes in `is_async` are owned by `RE03`.)*

---

## Verification Gate

Run focused tests for affected crates (`kagari-bytecode`, `kagari-compiler`, `kagari-runtime` kernel tests), directed **Miri** on `kernel::task`, `kernel::heap`, `kernel::host`, and `kernel::vm::scratch`, plus the mandatory local acceptance commands from [AGENTS.md](../AGENTS.md):

```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```
