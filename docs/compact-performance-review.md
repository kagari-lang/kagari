# Compact Runtime Architecture, Interpreter & CLI Startup Review (`1465b8773`)

**Status:** Post-`RE04` benchmark review (`1465b8773` baseline); P0.1–P0.3
implemented. [Phase 1](#94-phase-1-experiment-ledger) is complete locally:
A4a, A2a and A2b retained, A4b rejected by measurement. The
[Phase 2 warm-runtime experiments](#95-phase-2-experiment-ledger) retain A3a
only; A1 remains design-only. Start with the [attribution handoff](#8-benchmark-attribution-handoff),
then use §6 for baseline profiles, §7 for paired changes and differential controls,
and §9 for implementation gates and the new measurement results.
**Scope:**
1. **Measured baselines (§1–§3):** Pure interpreter hot execution and CLI cold
   startup against PUC Lua 5.4.9 (JIT disabled on both runtimes).
2. **Static runtime audit (§4):** Code-level architectural and data-structure
   candidates across `heap`, `host`, `code`, `native`, `api`, `vm`, and `task`.
   These are **unmeasured static candidates**—not bottlenecks proven by the Lua
   hot-loop suite—and each requires a dedicated microbenchmark before
   prioritization.
3. **Unbundled execution sequence (§5):** Contract-preserving, single-variable
   checkpoints with matching measurement harnesses.

Sections 1–5 describe the original baseline review. Sections 6–8 separate
confirmed measurements, before/after results, and hypotheses that still require
controlled experiments.

---

## 1. Measured Baseline (`1465b8773`, Apple M1 Max, Release, No JIT)

Benchmark methodology: [benchmarks/lua-comparison/README.md](../benchmarks/lua-comparison/README.md)
comparing Kagari (`1465b8773`, release profile, JIT off) against repository-pinned
[PUC Lua 5.4.9](https://www.lua.org/source/5.4/lua.h.html). All 26 hot-execution
workloads passed checksum verification (7 independent processes × 3 warmups ×
11 timed runs; timing starts after compilation, verification, and linking).
CLI startup ran 24 fresh processes per path with a warm filesystem cache,
verifying output `42` (measured by a separate CLI process-launch benchmark, not
the Lua hot-execution harness).

### Hot Execution Summary

| Workload | Kagari | Lua 5.4.9 | Kagari / Lua | Primary Candidate Area |
| :--- | ---: | ---: | ---: | :--- |
| Minimal host entry (`entry`, via `run_entry`) | 88 ns | 30 ns | **2.90×** | `run_entry` entry/exit path (§3.4) |
| Integer arithmetic loop (`arithmetic`) | 707 µs | 388 µs | **1.82×** | Instruction fetch, bounds checks, poll slow-path split (§3.3) |
| Branch loop (`branches`) | 1,476 µs | 815 µs | **1.81×** | Instruction fetch, bounds checks, poll slow-path split (§3.3) |
| Script function calls in loop (`calls`) | 805 µs | 228 µs | **3.53×** | Call/return capacity, continuation & bank work (§3.2) |
| Recursive `fibonacci(20)` | 1,942 µs | 356 µs | **5.45×** | Call/return capacity, continuation & bank work (§3.2) |
| Same Rust callback (`host_callback`) | 184 µs | 175 µs | **1.05×** | Whole callback workload, not the isolated transition |
| 256-slot byte state (`byte_state`) | 1,372 µs | 116 µs | **11.82×** | Whole-workload gap: fixed-width array access + narrow/bitwise numeric ops (§3.1) |

### CLI Cold Startup Summary (`return 42`)

| Launch Mode | Kagari | Lua 5.4.9 | Kagari / Lua | Primary Candidate Area |
| :--- | ---: | ---: | ---: | :--- |
| From source (`kg run file.kgr`) | 186.67 ms | 3.77 ms | **49.54×** | Core+Std verified twice (`load_standard` + runtime install), canonical re-encode, frontend (§3.5) |
| From precompiled `.kbc` (`kg run file.kbc`) | 66.42 ms | 3.71 ms | **17.92×** | Eager decode/verify/canonical re-encode of 756 KB embedded Core+Std images (§3.5) |

---

## 2. Architectural Assessment

**The evidence does not justify a wholesale Compact runtime rewrite.**
The `host_callback` result (`1.05×` vs. Lua 5.4.9) applies only to the whole
callback workload on this machine. It does not establish bare transition parity
or validate the costs of all dual-bank, Native, or Host-capability paths.

Hot/cold boundary choices, repeated per-operation work, and startup duplication
are candidates to measure separately. A matched workload ratio does not isolate
any of them or quantify the cost of different language semantics. Every
optimization must preserve Kagari's observable semantics:
- **Exact cancellation checkpoints and async budget accounting** must remain
  unchanged; cancellation reads in [cancellation.rs](../crates/kagari-base/src/cancellation.rs#L55-L61)
  already use `Ordering::Relaxed` (not `Acquire`).
- **Exact call-site provenance** must remain intact for `ReturnTo::Static(_)`
  retry, debugging, and async parking.
- **Full independent verification** of untrusted `.kbc` inputs and link-time
  authorization of all external requirements (`native_imports`, Native storage,
  and Host fields) must remain intact.

---

## 3. Measured Bottleneck Diagnostics (Pinned to `1465b8773`)

### 3.1 `byte_state` (`11.82×`): Whole-Workload Gap Across Array Dispatch & Narrow/Bitwise Ops

**Evidence & Caveat:**
- `11.82×` is the **whole-workload** ratio between Kagari's fixed-width `u8`
  array implementation and Lua's table implementation in
  [source_forms.kgr](../benchmarks/lua-comparison/workloads/source_forms.kgr#L164-L176)
  (5,000 iterations mixing array reads/writes, `u8`/`u32`/`u64`/`i32` casts,
  and bitwise ops). Representation and bounds/overflow checks differ between
  the two runtimes, so `11.82×` cannot be attributed to array dispatch or
  numeric dispatch alone until instructions are counted and the two paths are
  measured independently.
- **Array access path:** [vm/dispatch/effects.rs](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L18-L54)
  marks `dispatch_effect` as `#[inline(never)]`, updates `self.advance(frame.word_pc())`
  on entry, and routes `ArrayGetScalar` / `ArraySetScalar` through
  [vm/arrays.rs](../crates/kagari-runtime/src/vm/arrays.rs#L231-L278) →
  [vm/aggregate.rs](../crates/kagari-runtime/src/vm/aggregate.rs#L422-L438) →
  `heap.scalars` / `heap.set_scalar`.
- **Numeric path:** [vm/dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L89-L118)
  specializes only `i32`/`i64` arithmetic; `u8`/`u32`/bitwise/cast ops emit
  2-word extended `NumericBinary` / `NumericConvert` instructions →
  `body.numeric_site(ext.bits())` → [vm/numeric.rs](../crates/kagari-runtime/src/vm/numeric.rs#L11-L33)
  secondary enum dispatch.

**Why `dispatch_effect` stays `#[inline(never)]`:**
- Keeping `#[inline(never)]` on `dispatch_effect` is appropriate for cold,
  allocating, or reentrant opcodes (`Make*`, `ArrayRepeat*`, `Await`,
  `String*`, `FormatBuiltin`, `HashValue`, `LoadStatic*`/`StoreStatic*`,
  `Host*`, `CallClosure`, `CallInterface`, `CallNative`).
- By contrast, pure non-allocating load/store ops (`ArrayGetScalar`,
  `ArraySetScalar`, `ArrayGetRef`, `GetStructField*`, `SetStructFieldScalar`,
  `GetTupleField*`, `EnumTag`, `TestEnumVariant`, `ReadCell*`,
  `WriteCellScalar`, `IdentityEq`/`IdentityNotEq`) are candidates to hoist out
  of `dispatch_effect` with `#[cold]` fault handlers.
- **Semantic guard:** Reference-storing instructions (`ArraySetRef`,
  `SetStructFieldRef`, `WriteCellRef`) must continue enforcing their existing
  Host storage / retention checks (see §4.2).

**Diagnostic-First Remediation (Split for Attribution):**
1. First dump and count the actual Compact instruction stream emitted for
   `byte_state` (and inspect release assembly for `drive_from` spill impact).
2. **CP-A1 (Scalar array load/store fast path first):** Start the first patch
   strictly with scalar array access (`ArrayGetScalar` / `ArraySetScalar`)
   hoisted out of `dispatch_effect`; measure paired `--source-forms` on
   `byte_state` (watching `field` and `capture_cell` for regressions), and only
   extend to struct fields and cells after confirming a win.
3. **CP-A2 (Narrow/bitwise numeric specialization):** Separately specialize hot
   bitwise ops and zero-trap integer width conversions (`u8`/`u32`/`u64`/`i32`);
   use paired `--source-forms` on `byte_state` for acceptance, and run
   `--numeric-matrix` unpaired for diagnostics and correctness verification
   only ([scripts/benchmark_lua.py:125-130](../scripts/benchmark_lua.py#L125-L130)
   forbids pairing or freezing `--numeric-matrix`).

---

### 3.2 Script Calls (`3.53×`) & Recursive `fibonacci(20)` (`5.45×`)

**Evidence:**
Every `CallDirect` + `ReturnScalar` pair in
[vm/dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L175-L207),
[vm/call.rs](../crates/kagari-runtime/src/vm/call.rs#L68-L179), and
[vm/scratch.rs](../crates/kagari-runtime/src/vm/scratch.rs#L66-L122) executes
several recurring steps (21,891 times in `fibonacci(20)`):

1. **Full `stack_bytes` / `reserve_chain` work on every call
   (`call.rs:223` → `scratch.rs:88-122`):** Recomputes `stack_bytes` and four
   `grow()` checks even when all four `Vec` capacities already cover the call.
   *Constraint:* A fast capacity guard **must** cover all invariants enforced
   by `reserve_chain`: `refs`, `scalars`, `frames`, and `images` capacities,
   `limits.frames`, `u32::MAX` index bounds, and the committed `limits.bytes`
   budget.
2. **Re-decoding the caller's `CallDirect` on every return (`call.rs:177`):**
   `return_to_caller` calls `self.body(caller).instruction(caller.word_pc()).next_pc`
   to recover the continuation PC.
   *Constraint:* **`caller.pc` must NOT be overwritten with `next_pc` before
   entering the callee.** `ReturnTo::Static(_)` ([call.rs:163-166](../crates/kagari-runtime/src/vm/call.rs#L163-L166))
   relies on `caller.pc` staying at the original static instruction for retry,
   and debugging/parking inspect the call-site PC.
3. **Self-recursive tail-call table lookup (`call.rs:113-122`):**
   `can_reuse_tail` already short-circuits on current-epoch match, observer
   absence, and `target == caller.body` before calling
   `body.is_self_tail_call(caller.pc)`. Thus ordinary `main -> helper` calls do
   **not** probe `tail_calls`; only self-recursive calls such as `fib -> fib`
   reach the binary search.
4. **Bank clearing & scalar zero-fill (`call.rs:275-277`, `304-314`):**
   *Constraint:* Even when a callee has zero ref slots, the **caller's
   outgoing ref window** may still need clearing on return; and
   `ParkedFrame::snapshot` ([vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L162-L164))
   copies the entire scalar frame slice, so uninitialized scalar words are
   forbidden without changing the parking/bank representation.
5. **Cancellation poll on `Return*` (`dispatch.rs:192, 207`):**
   *Constraint:* **Do NOT delete the cancellation check on `Return*`.** A scalar
   Native callback can set cancellation and return normally, after which the
   script immediately executes `return`; removing the return poll would turn a
   cancelled execution into a normal success.

**Contract-Preserving Remediation (Split into Independent Items):**
1. **CP-C1 (Full-invariant capacity fast path only):**
   Add a fast capacity guard that preserves `refs`/`scalars`/`frames`/`images`
   capacities, `limits.frames`, `u32::MAX` bounds, and committed `limits.bytes`
   budget (leaving all `poll` changes to `CP-D2`).
2. **CP-C2a (Pre-resolved continuation PC on successful return):**
   Keep `caller.pc` at the call site; recover the continuation PC on successful
   `ReturnTo::Caller` without running full `InstructionWords::at`.
3. **CP-C2b (Link-time self-tail bit, measured separately):**
   Fold `is_self_tail_call` into a link-time bit/flag on `CallDirect` while
   retaining the runtime epoch, self-target, and observer guards in
   `can_reuse_tail`.
4. **CP-C3 (Separate follow-up — bank representation & zero-fill reduction):**
   Only pursue scalar zero-fill / ref-window elision in a dedicated design step
   that proves safety for caller outgoing ref windows and `ParkedFrame` scalar
   snapshots.

---

### 3.3 Arithmetic & Branch Loops (`1.81×–1.82×`)

**Evidence:**
In [vm/dispatch.rs](../crates/kagari-runtime/src/vm/dispatch.rs#L53-L168) and
[word/read.rs](../crates/kagari-bytecode/src/word/read.rs#L195-L229):

1. **Variable-length `InstructionWords::at` decode on every instruction
   (`dispatch.rs:58`):** Executes slice bounds checks, `Wide` prefix check,
   `Opcode::read_tag` (`Result` unwrap), chained-`Wide` check, extension word
   branch, and lane merging on every instruction.
2. **Per-back-edge `poll_heap` (`dispatch.rs:124, 156`, [vm.rs](../crates/kagari-runtime/src/vm.rs#L870-L885)):**
   Runs `cancel.check()` (already a single `Ordering::Relaxed` load in
   [cancellation.rs:56](../crates/kagari-base/src/cancellation.rs#L56)),
   followed by `heap.collection_due_for(0)` (4 branches/comparisons) and
   `yield_after_transfer(budget)`.
3. **Slice indexing through `&mut self` (`dispatch.rs:74-106`):** Whether LLVM
   already hoists `words`/`scalars` pointers or spills registers across calls
   must be **verified in release assembly** before introducing any raw pointers.

**Contract-Preserving Remediation (Evidence-Gated):**
1. **CP-D1 (Measure `Wide` rate + fast single-word fetch):** First count actual
   `Wide` frequency across workloads and inspect release assembly. Handle
   `Opcode::Wide` as a normal match arm in `drive_from` so ordinary 1-word
   instructions decode directly from a single `u32` without `InstructionWords::at`.
2. **CP-D2 (Split `Relaxed` cancel check & equivalent heap fast-predicate from cold GC slow path):**
   **Do NOT coarsen cancellation checks, alter exact async budget accounting,
   or skip GC checks merely because a loop does not allocate.** Heap pressure
   may already exist before entering a loop, and `collection_due_for(0)`
   ([heap.rs:632-635](../crates/kagari-runtime/src/heap.rs#L632-L635)) also
   enforces `self.quarantined`. Keep exact per-safepoint cancellation, exact
   `budget` tracking, and an **equivalent** fast heap-state predicate (covering
   both pending GC pressure and `quarantined`), hoisting only the cold
   collection/fault handling out of the hot path.
3. **CP-D3 (Assembly-gated pointer/slice layout):** Only consider hoisting base
   pointers or changing slice access if release disassembly after `CP-D1`/`CP-D2`
   actually shows missed hoisting or redundant bounds checks; any `unsafe`
   fast path requires strict-provenance Miri.

---

### 3.4 Minimal Host Entry (`88 ns` vs. `30 ns` = `2.90×`)

**Evidence & Attribution Correction:**
- In [benchmarks/lua-comparison/src/main.rs](../benchmarks/lua-comparison/src/main.rs#L347-L349),
  the `88 ns` `entry` benchmark measures **`Runtime::run_entry`**
  ([api/runtime/entry.rs:41](../crates/kagari-runtime/src/api/runtime/entry.rs#L41) →
  [vm.rs:427](../crates/kagari-runtime/src/vm.rs#L427)), **not** `TypedFunc` →
  `run_named` ([vm.rs:403](../crates/kagari-runtime/src/vm.rs#L403)).
- Both paths should be measured separately; `run_entry` latency must not be
  used to justify `TypedFunc` caching changes.

**Proposed Remediation:**
- **CP-E1 (`run_entry` path):** Profile `Runtime::run_entry` (`entry.rs:41` →
  `vm.rs:427` → `enter_body` at `vm.rs:670`) directly—targeting redundant
  entry/exit `scratch.clear()` and repeated capacity/cancel checks while
  preserving watchdog expiry, pre-entry cancellation, and `Execution::drop`
  cleanup.
- **CP-E2 (`TypedFunc::call` / `run_named` path):** Add a separate benchmark
  covering `TypedFunc::call` before evaluating `BodyIndex`/validation
  slimming on `run_named`.

---

### 3.5 CLI Cold Startup (`66.42 ms` Precompiled / `186.67 ms` Source)

**Evidence & Attribution Correction:**
Bundled provider images embedded via `include_bytes!` total **755,491 bytes
(~756 KB)**:
- `crates/kagari-core-image/core.kbc`: **353,948 bytes**
- `crates/kagari-stdlib/image/standard.kbc`: **401,543 bytes**

Actual startup paths at `1465b8773`:
1. **Precompiled path (`kg run file.kbc`, `66.42 ms`):**
   [kagari-cli/src/compact.rs](../crates/kagari-cli/src/compact.rs#L100-L109) →
   [kagari-stdlib/src/portable.rs](../crates/kagari-stdlib/src/portable.rs#L54-L85) →
   [installation/compact.rs](../crates/kagari-runtime/src/native/bundled/installation/compact.rs#L35-L107)
   calls `CompactArtifact::from_bytes` ([artifact.rs:124-138](../crates/kagari-bytecode/src/artifact.rs#L124-L138))
   on both `core.kbc` and `standard.kbc`. Inside `from_bytes`:
   - `wire::decode` + `VerifiedCompactProgram::new` (full independent
     verification);
   - **Full canonical re-encode comparison:** `if executable != wire::encode(program.program(), cancel)?`
     ([artifact.rs:131](../crates/kagari-bytecode/src/artifact.rs#L131));
   - `u64` consistency `fingerprint(executable, cancel)` ([artifact.rs:157](../crates/kagari-bytecode/src/artifact.rs#L157)
     — a 64-bit consistency fingerprint, **not** BLAKE3).
   Then it parses both `.map` files, runs `verify_foundation`, builds
   `requirement_catalog` twice, and installs all Core + Std providers before
   linking the user `.kbc`.
2. **Source path (`kg run file.kgr`, `186.67 ms`):**
   [source/exports.rs:67](../crates/kagari/src/engine/source/exports.rs#L67) calls
   `SourceProviders::load_standard` ([source_providers/compact.rs:34](../crates/kagari/src/engine/source_providers/compact.rs#L34)),
   which decodes, verifies, and canonically re-encodes **both** `core.kbc` and
   `standard.kbc` during source compilation; then runtime execution calls
   `runtime_engine()`, decoding, verifying, and canonically re-encoding **both**
   images a second time (4 full image passes in one process).
3. **Link-time demand contract:** Empty `native_imports` does **not** alone
   prove zero external installation—linking also binds Native managed storage
   and Host fields. Likewise, `previous == None` does **not** make
   `PublicationDemands::check` ([code/demand.rs:86-120](../crates/kagari-runtime/src/code/demand.rs#L86-L120))
   redundant, because instruction-level binding checks and evidence-level
   demand checks are distinct contracts, and fallible validation must not be
   moved into the currently infallible `Program::into_shared()`.

**Diagnostic-First Remediation (Measured by a Dedicated CLI Stage Timer):**
1. **CP-B0 (Stage breakdown & dual baseline instrumentation):** Include **both**
   a zero-provider baseline (`return 42`) and a real Std-provider baseline
   (e.g., calling a Std provider such as `std::io::println`) in both `.kbc` and
   `.kgr` forms so demand-driven installation cannot hide cost transfers.
   Record uninstrumented end-to-end process time separately from instrumented
   stage breakdowns: (a) decode, (b) verification, (c) canonical `wire::encode`
   comparison, (d) provider binding installation, (e) application link, and for
   `.kgr` split (f) frontend check vs. MIR lowering vs. bytecode emission. Also
   inspect `return42.kbc` size to check whether unreachable modules are
   serialized into tiny user artifacts.
2. **CP-B1 (Share verified bundled images across source & runtime):**
   Eliminate the duplicate 2× Core+Std pass in `kg run file.kgr` by sharing
   already-verified image/provider data between `SourceProviders::load_standard`
   and `runtime_engine()`, keeping map fingerprints, owner checks, binding
   authorization, and initial link checks intact.
3. **CP-B2a (Link-defined demand installation, measured independently):**
   Have the **link layer** define the exact predicate for when a verified user
   artifact requires zero Core/Std provider installation (checking
   `native_imports`, Native storage requirements, and Host fields together),
   measuring both the zero-provider and Std-provider `.kbc` baselines.
4. **CP-B2b (Embedded provider canonical-check evaluation, measured independently):**
   Separately evaluate whether trusted `include_bytes!` provider images need
   runtime canonical `wire::encode` comparison on every CLI launch (always
   preserving full `from_bytes` canonical checking on untrusted user `.kbc`
   files).

---

## 4. Full-Runtime Static Architectural & Data-Structure Audit (Candidates Requiring Dedicated Microbenchmarks)

The items below come from static code inspection of `heap/`, `host/`, `code/`,
`native/`, `api/`, `vm/`, and `task/` at `1465b8773`. Unlike §3, **they are not
proven dominant bottlenecks in the Lua hot-loop suite**; each area needs its
own targeted microbenchmark (multi-actor, Host, GC, async, link/reload) before
committing to implementation complexity.

### Solid Foundations to Preserve

- **Hot/cold generational separation:** `ProgramImage` and `CodeLease` stay
  decoupled from `LineageReloadState`, preventing executing actors and retained
  frames from pinning the full reload graph.
- **Compact core layouts:** 8-byte `ObjHeader` (with `GC_IMMORTAL`),
  size-asserted 24-byte `CallFrame`, bitwise `occupied &= marked` + `popcnt`
  page sweeping, 24-byte `Copy` `TypedFunc`/`AsyncFunc` handles, and zero-alloc
  4-argument `Parameters::Encoded`.
- **Soundness invariants:** `MarkCycle` RAII rollback, panic-safe
  `RetiredNative` finalizer draining, dense `HostStore` with non-wrapping
  generation retirement, lifetime-branded `ScopedHost<'scope>`, and zero-alloc
  unarmed `ExecutionCancel`.

---

### 4.1 GC & Heap (`heap/`)

1. **Dynamic strings bypass the page allocator:**
   - **Location:** [heap/storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L490-L543),
     [heap.rs](../crates/kagari-runtime/src/heap.rs#L426-L442).
   - `StringBuilder::new_with_poll` unconditionally calls `Block::new`
     (`std::alloc::alloc`), stamps `GC_LARGE`, and pushes to
     `GcHeap::individual: Vec<Block>`—even for tiny strings (unlike
     `RepeatBuilder`, which fast-paths small arrays into `Classes`).
   - **Candidate fix:** Route small strings (`<= 504` payload bytes) through
     `Classes` pages; keep `individual` for large strings.
2. **Dynamic division in `PageHeader::slot_bit` on every GC mark / weak probe:**
   - **Location:** [heap/page.rs](../crates/kagari-runtime/src/heap/page.rs#L24-L74).
   - `(addr_offset - DATA_OFFSET) / usize::from(self.slot_size)` divides by a
     runtime stride (including `48`), while `PageHeader` has 60 bytes of unused
     alignment padding (`68B` padded to `128B`).
   - **Candidate fix:** Store `class: u8` or precomputed `(mul, shift)`
     reciprocal constants inside the existing padding for zero memory overhead.
3. **Post-reload `StructureOrigins` `HashMap` fallback:**
   - **Location:** [heap/structure_origins.rs](../crates/kagari-runtime/src/heap/structure_origins.rs#L15-L78),
     [heap.rs](../crates/kagari-runtime/src/heap.rs#L109-L114).
   - At `epoch == 0`, struct allocations skip `StructureOrigins`; once
     `epoch >= 1`, every struct allocation inserts `(GcSlot, epoch)` into a
     `HashMap` pruned on every GC. Structs currently leave `ObjHeader.layout_tag`
     unused (`0`), so `epoch <= 65534` can be stored inline with `StructureOrigins`
     as overflow only.
4. **`RootSlab` overhead, `PagePool` lock granularity, and unboxed cold tables:**
   - **Location:** [heap/roots.rs](../crates/kagari-runtime/src/heap/roots.rs#L56-L158),
     [heap/page.rs](../crates/kagari-runtime/src/heap/page.rs#L91-L116),
     [heap.rs](../crates/kagari-runtime/src/heap.rs#L109-L114),
     [heap.rs](../crates/kagari-runtime/src/heap.rs#L194-L210).
   - `heap.root()` allocates an `Arc<Lease>` and acquires `ReleaseQueue`'s
     mutex twice on creation and once on `Drop`; single-threaded internal paths
     (`NativeCtx`, async parking) currently reuse this external-root mechanism.
   - `Class::sweep` locks the global `PagePool` once per freed page (7-page /
     28 KB cap); `GcHeap` embeds three unboxed `HashMap`s and allocates a fresh
     `gray: Vec<GcPtr>` per GC; `alloc_host_handle` calls `self.poll()` with
     `upcoming_bytes = 0` instead of `48`.

---

### 4.2 Host Interop & Capability Retention Checks (`host/`, `vm/host.rs`)

1. **Double-boxed commit closures on Host field writes:**
   - **Location:** [host/binding.rs](../crates/kagari-runtime/src/host/binding.rs#L225-L290),
     [host/store.rs](../crates/kagari-runtime/src/host/store.rs#L365-L395).
   - `HostFieldBinding::with_setter` erases commit into `Box<dyn FnOnce(&mut T)>`,
     and `erase` wraps it in a second `Box<dyn FnOnce(&mut Payload)>` for
     payload type erasure; `HostAccess::set_field` ([host/store.rs:391-393](../crates/kagari-runtime/src/host/store.rs#L391-L393))
     then invokes `prepare`, checks `cancel.check()`, and invokes `commit`.
   - **Candidate fix:** Pass `&CancellationToken` into a single erased setter
     (or specialize plain `#[derive(HostType)]` setters) to remove both heap
     allocations while preserving exact pre-commit semantics. **Mandatory
     acceptance:** verify `prepare` failure, cancellation before commit, and
     borrow conflicts all leave the target unmodified.
2. **Separate `check_parkable` vs. `reject_host_storage` fast paths (NO generic `MAY_CONTAIN_HOST` bit):**
   - **Location:** [vm/host.rs](../crates/kagari-runtime/src/vm/host.rs#L264-L354),
     [host/store.rs](../crates/kagari-runtime/src/host/store.rs#L254-L263).
   - **Critical semantic distinctions:**
     - `check_parkable` walks the **full reachable reference graph** (closures,
       cells, interfaces, aggregates) and calls `HostAccess::check_retention`,
       which **always** enforces `store.check_authority(handle)` first—so
       `scoped.is_none() && active_borrows == 0` alone does **not** justify
       skipping retention authority checks.
     - `reject_host_storage` (used by ordinary struct/array/static writes)
       traverses **only immutable tuples**, not full object graphs; ordinary
       struct/array writes do not run full-graph DFS.
     - A generic monotonic `MAY_CONTAIN_HOST` bit on `ObjHeader` is **unsound**:
       a closure can capture a mutable `Cell` when empty, and a durable Host can
       later be written into that `Cell` through another alias without updating
       the closure's header bit.
   - **Candidate fix:** Measure `check_parkable` and `reject_host_storage`
     separately; restrict fast-skip strictly to values **explicitly proven to
     be neither a Host proxy nor capable of holding reference edges** (do **not**
     equate "no inline ref tail" with "no edges and no Host": Host proxies
     themselves require authority/retention checks, and Native objects can
     expose custom traced edges). Avoid fresh SipHash `RandomState` allocation
     when a graph walk is needed (e.g., reusable scratch worklist /
     `FxHashSet`).
3. **Per-instruction `Arc<CodeLease>::clone()` and structural `Ty` checks on Host access:**
   - **Location:** [vm/host.rs](../crates/kagari-runtime/src/vm/host.rs#L173-L226),
     [code/host.rs](../crates/kagari-runtime/src/code/host.rs#L129-L135),
     [host/store.rs](../crates/kagari-runtime/src/host/store.rs#L217-L235),
     [host/store.rs](../crates/kagari-runtime/src/host/store.rs#L435-L443).
   - `host_field` clones `Arc<CodeLease>` on every `HostGetField*` /
     `HostSetField*`; `HostFields` lives per body rather than once per
     `CodeLease` (**versioning constraint:** if hoisted off per-body
     `PreparedFunc`, `HostFields` must remain indexed through the executing
     frame's `CodeLease`, never the actor's current `ProgramImage`);
     `check_binding` / `validate_ingress` can try `Arc::ptr_eq` on `HostSchema`
     before structural `Ty` equality; `HostLoans` can use `SmallVec` (already in
     workspace `Cargo.toml`).

---

### 4.3 Native Boundary, Strings, Closures, Interfaces & Reload (`vm/`, `native/`)

1. **`SharedProgram` global `Mutex<Publication>` + `Arc<ProgramImage>` clone on every actor entry:**
   - **Location:** [vm.rs](../crates/kagari-runtime/src/vm.rs#L466-L473),
     [vm/publication.rs](../crates/kagari-runtime/src/vm/publication.rs#L162-L192).
   - Every outer entry on a `SharedProgram` actor acquires `Mutex<Publication>`
     and clones/drops `Arc<ProgramImage>` even with zero reloads.
   - **Candidate fix:** Store a `published_epoch: AtomicU64` on `SharedProgram`
     and short-circuit `Subscription::advance` when `published.load(Acquire) ==
     self.epoch` (no `ArcSwap` needed—each actor already caches its `active`
     image and cold reloads still need `Mutex` for `subscribers`/`introduced`).
2. **External `Root` churn + `T::ty()` reconstruction + `ManagedStorage` `HashMap` lookup in `NativeCtx`:**
   - **Location:** [vm/native.rs](../crates/kagari-runtime/src/vm/native.rs#L369-L380),
     [vm/native.rs](../crates/kagari-runtime/src/vm/native.rs#L480-L496),
     [vm/native.rs](../crates/kagari-runtime/src/vm/native.rs#L741-L755).
   - `StorageUse` resolves the `u16` tag at link time but discards it; runtime
     `borrow` / `borrow_mut` mints/drops an external `Root`, rebuilds `T::ty()`,
     and probes `ManagedStorage`. `materialize_native_ref` also mints/drops a
     temporary external `Root`. `reduce` / `equal_arrays` / `collection_equality`
     call `Reentry::new` (`stacker::remaining_stack()`), mint `Root`, and clone
     `Ty` per element.
   - **Candidate fix:** Retain link-time `u16` storage tags on prepared native
     calls, borrow directly from rooted `scratch.refs`, return refs without
     temporary `RootSlab` entries, and hoist stack-headroom checks outside
     per-element loops.
3. **Structural `Ty` equality on every `CallClosure` & supertrait binary search on `CallInterface`:**
   - **Location:** [vm/closures.rs](../crates/kagari-runtime/src/vm/closures.rs#L59-L90),
     [vm/interfaces.rs](../crates/kagari-runtime/src/vm/interfaces.rs#L117-L160),
     [code/interfaces.rs](../crates/kagari-runtime/src/code/interfaces.rs#L87-L127).
   - **Candidate fix:** Intern lineage-local `SignatureId(u32)` at link time
     for `O(1)` closure signature verification (deleting sparse `closure_types`);
     flatten inherited supertrait slots and pre-resolve script targets directly
     to `BodyIndex` in per-image `InterfaceTables`.
4. **String operations (`vm/strings.rs`, `vm/text.rs`):**
   - `display_string` ([vm/strings.rs:18-32](../crates/kagari-runtime/src/vm/strings.rs#L18-L32))
     copies immutable heap strings instead of aliasing after checking
     `len <= MAX_DISPLAY_BYTES`.
   - `string_equal` ([vm/strings.rs:89-95](../crates/kagari-runtime/src/vm/strings.rs#L89-L95),
     [vm/text.rs:65-86](../crates/kagari-runtime/src/vm/text.rs#L65-L86)) lacks
     both `left == right` pointer equality and upfront `left.len() == right.len()`
     short-circuits before chunked byte comparison.
   - **ISA-coupled candidate (`StrConcatN`):**
     [vm/strings.rs:97-113](../crates/kagari-runtime/src/vm/strings.rs#L97-L113)
     allocates a temporary GC array for `StrConcatN` because the bytecode
     contract ([word.rs:45,118](../crates/kagari-bytecode/src/word.rs#L45-L118))
     and verifier ([verify/structure/arrays.rs:133](../crates/kagari-bytecode/src/verify/structure/arrays.rs#L133))
     explicitly treat that temporary array operand as initialized. Removing it
     **cannot be done in the VM alone**—it requires coordinated emitter,
     verifier, and VM updates with explicit GC rooting of fragments during
     concatenation.

---

### 4.4 Async Parking, Scheduler & Task Primitives (`vm/driver.rs`, `vm/parking.rs`, `task/`)

1. **Per-slice parking/rehydration cost (`MAX_TRANSFERS_PER_SLICE = 32`):**
   - **Location:** [vm/driver.rs](../crates/kagari-runtime/src/vm/driver.rs#L56),
     [vm/driver.rs](../crates/kagari-runtime/src/vm/driver.rs#L650-L685),
     [vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L18-L90).
   - Each yield runs `ParkedChain::capture` (3 `Vec` allocations, full scalar
     copy, `check_parkable`, `alloc_parked_refs`, 1–2 external `Root`s),
     removes/reinserts `Task` in `HashMap<TaskId, Task>`, and acquires/returns
     a TLS `Loan`.
   - **Candidate fix:** Root parked chains via an actor-internal GC root list
     instead of `RootSlab`, and reuse one `Loan` across consecutive slices in
     `Vm::drive`. (Any slice-budget adjustment must be evaluated separately
     against fairness acceptance tests.)
2. **`ReadyQueue` / `Ticket` locking vs. retirement cleanup (MUST stay decoupled):**
   - **Location:** [task/ready.rs](../crates/kagari-runtime/src/task/ready.rs#L15-L71),
     [task/ready.rs](../crates/kagari-runtime/src/task/ready.rs#L141-L157).
   - `Ticket` holds an inner `Mutex<State>` already manipulated under
     `ReadyQueue`'s `Mutex<Queue>` (nested double lock).
   - **Critical invariant on `retire`:** `admit_batch` ([task/ready.rs:56](../crates/kagari-runtime/src/task/ready.rs#L56))
     computes `let additional = active - queue.tasks.len();`, relying on
     `queue.tasks.len() <= active` so wake and requeue never allocate.
     **Leaving tombstones in `queue.tasks` while decrementing `queue.active`
     breaks this invariant (risking subtraction underflow and allocation on
     wake/requeue).**
   - **Candidate fix:** Decouple (a) collapsing the nested `Ticket` mutex into
     `ReadyQueue`'s single lock (preserving current `retire` removal) from (b)
     any future lazy-retirement design, which must first prove a new queue
     capacity bound and validate bulk `scope close`.
3. **`FutureWait` single-waiter representation & `in_static_initializer` scan:**
   - **Location:** [task.rs](../crates/kagari-runtime/src/task.rs#L31-L55),
     [vm.rs](../crates/kagari-runtime/src/vm.rs#L789-L796),
     [vm/statics.rs](../crates/kagari-runtime/src/vm/statics.rs#L30-L50).
   - Candidate fixes: `None | One(Waiter) | Many(...)` inside `FutureWait`,
     single `get_mut` probe in `await_value`, `O(1)` static-initializer depth
     counter on `Scratch`, and moving `Cold(Recipe)` out of hot `StaticCells`.

---

### 4.5 Code Image Layout, Reload Data & Public API Facade (`code/`, `api/`, `crates/kagari/`)

1. **Hot/cold layout split on `CodeLease` & `PreparedFunc` (preserving versioned execution layouts):**
   - **Location:** [code.rs](../crates/kagari-runtime/src/code.rs#L270-L279),
     [code.rs](../crates/kagari-runtime/src/code.rs#L859-L890),
     [vm/native/enumeration.rs:182-183](../crates/kagari-runtime/src/vm/native/enumeration.rs#L182-L183),
     [vm/dto/serde.rs:212-213](../crates/kagari-runtime/src/vm/dto/serde.rs#L212-L213),
     [vm/dto/types.rs:143-144](../crates/kagari-runtime/src/vm/dto/types.rs#L143-L144).
   - **Ownership constraint:** `CodeLease::aggregates` is **not** reload-only
     metadata—runtime Native enumeration and DTO serialization/deserialization
     read variant layouts from the specific `CodeLease` version. Only pure
     reload-comparison data may move to `LineageReloadState`; execution layouts
     must remain versioned with their `CodeLease`.
   - `PreparedFunc` (~26 inline fields, ~450–500+ bytes per body) interleaves
     hot dispatch pointers with cold debug/reflection/signature fields
     (`signature`, `origins`, `debug_locals`, `debug_local_types`, `parks`) and
     un-deduplicated `aggregate_sites`; splitting cold sidecar slices improves
     cache density without changing ownership.
2. **Reload-path lookup/normalization cleanup & pure history trimming:**
   - **Location:** [code/reload.rs](../crates/kagari-runtime/src/code/reload.rs#L41-L75),
     [code/reload.rs](../crates/kagari-runtime/src/code/reload.rs#L270-L290),
     [code/reload.rs](../crates/kagari-runtime/src/code/reload.rs#L513-L535).
   - Index `ReloadFacts::module_contract` and `NativeSlots::retained_member`
     (currently linear scans), avoid `O(M²)` `interface_preserved`, and
     deduplicate repeated contract normalizations. Any trimming of pure
     reload-history structures for detached `Program`s must be evaluated
     separately without weakening initial `PublicationDemands::check` or making
     `Program::into_shared()` fallible.
3. **Minor API wrapper overhead & stale probes:**
   - `sealed::ValueType::read(&Value)` ([api/value.rs:50-62](../crates/kagari-runtime/src/api/value.rs#L50-L62))
     clones `Ty` and `Root` even when callers own `Value` and drop it
     immediately; consuming `Value` avoids the clone.
   - Receiver-bearing calls (`call_method`, `call_native_method`,
     `run_scoped_host`, `run_reflected_interface`) can prepend 1 receiver into
     a stack/small buffer (`SmallVec`) instead of heap-allocating `Vec<Argument>`.
   - Clean up stale `RE03` transition probes `CompactProviders::run_units` and
     `run_task_scope_i32` ([native/bundled.rs:361-398](../crates/kagari-runtime/src/native/bundled.rs#L361-L398))
     and deduplicate verbatim methods shared by `Program` and `SharedProgram`.

---

## 5. Unbundled Optimization Sequence & Verification Gates

Each checkpoint below isolates **one mechanism** with its **own matching
measurement harness** so gains and regressions are cleanly attributed:

### Track A — Measured Interpreter & Entry Workloads (`scripts/benchmark_lua.py` against `1465b8773`)

| Priority | Checkpoint | Scope (Single Mechanism) | Measurement Harness & Watched Metrics | Mandatory Safety / Correctness Gates |
| :---: | :--- | :--- | :--- | :--- |
| **P0** | **CP-A1: Scalar array load/store fast path** | Count `byte_state` instructions first; hoist `ArrayGetScalar`/`ArraySetScalar` out of `dispatch_effect` first (expand to struct fields/cells only after confirming a win) | Paired `--source-forms` (`byte_state`; watch `field` / `capture_cell` for regressions) | Exact trap origins (`Location::frame`), array OOB, Host storage checks untouched on ref writes, Miri on direct tail helpers |
| **P0** | **CP-A2: Narrow/bitwise numeric specialization** | Specialize hot bitwise & zero-trap `u8`/`u32`/`u64`/`i32` casts in `drive_from` | Paired `--source-forms` (`byte_state`); unpaired `--numeric-matrix` for diagnostics/validation only | Exact checked overflow/shift/conversion traps matching interpreter oracle |
| **P1** | **CP-C1: Full-invariant call capacity fast path** | Single capacity guard covering `refs`/`scalars`/`frames`/`images` capacities, `limits.frames`, `u32::MAX` bounds & committed `limits.bytes` (no `poll` changes) | Paired original suite: `calls`, `fibonacci(20)` | Stack overflow (`limits.bytes`/`limits.frames`), exact `images` retention overflow, Miri on `vm::scratch` |
| **P1** | **CP-C2a: Pre-resolved continuation PC on return** | Keep `caller.pc` at call site; resolve continuation on `ReturnTo::Caller` without full `InstructionWords::at` | Paired original suite: `calls`, `fibonacci(20)` | `ReturnTo::Static(_)` retry on original PC, debugger step/watch location, async parking |
| **P1** | **CP-C2b: Link-time self-tail bit** | Fold `is_self_tail_call` into a link-time bit on `CallDirect`, keeping runtime epoch/self-target/observer guards in `can_reuse_tail` | Paired original suite: `fibonacci(20)` | Reload `CodeLease` boundary, debugger observer attached, self-tail elision equivalence |
| **P1** | **CP-D1: Fast single-word fetch** | Measure `Wide` rate & release asm first; handle `Opcode::Wide` as match arm for direct 1-word `u32` decode | Paired original suite: `arithmetic`, `branches`, all hot loops | `Wide` (>255 registers) regressions, exact fault `pc` & `ForLoopBackEdge` origins |
| **P1** | **CP-D2: Split `Relaxed` cancel + equivalent heap check from cold GC slow path** | Keep exact cancellation points (including `Return*` and every back-edge), exact async budget, and equivalent pending-GC + `quarantined` fast predicate; hoist only cold GC slow path | Paired original suite: `arithmetic`, `branches`, `calls`, `fibonacci(20)` | Native-callback cancel followed by immediate script `return` still reports cancellation; pre-existing GC pressure & `quarantined` trap on pure-scalar loop; async budget fairness unchanged |
| **P2** | **CP-E1 / E2: Entry slimming (`run_entry` & `TypedFunc::call` separately)** | Slim `Runtime::run_entry` first; add separate `TypedFunc::call` benchmark before touching `run_named` | Paired original suite (`entry` = `run_entry`) + new `TypedFunc::call` bench | Watchdog expiry, pre-entry cancellation, reload lineage checks, `Execution::drop` cleanup |
| **Deferred** | **CP-C3 / CP-D3: Bank zero-fill & assembly-gated pointer hoisting** | Separate design after `CP-C1..D2` disassembly: caller ref-window + `ParkedFrame` scalar invariants; raw pointers only if release asm proves missed hoisting | Paired original/forms suites + release disassembly | Strict-provenance Miri, GC root scanning (zero stale ref slots), `ParkedFrame::snapshot` initialized-memory contract |

### Track B — CLI Process Startup (Dedicated CLI Stage-Timing Harness — NOT `benchmark_lua.py`)

| Priority | Checkpoint | Scope | Measurement Harness | Mandatory Safety / Correctness Gates |
| :---: | :--- | :--- | :--- | :--- |
| **P0** | **CP-B0: Stage breakdown & dual baseline** | Record uninstrumented total time vs. instrumented stage breakdown (decode, verify, canonical `wire::encode`, provider install, app link; `.kgr` split into frontend check / MIR lowering / bytecode emit) for **both** zero-provider (`return 42`) and real Std-provider `.kbc`/`.kgr`; check `return42.kbc` size | Dedicated 24-process CLI startup harness (both baselines, `.kbc` & `.kgr`) | Read-only measurement baseline |
| **P0** | **CP-B1: Deduplicate Core+Std across source & runtime** | Share already-verified Core+Std images between `SourceProviders::load_standard` and `runtime_engine()` | CLI startup harness (`.kgr` zero-provider & Std-provider) | Map fingerprints, owner checks, binding authorization, and initial `PublicationDemands::check` preserved |
| **P1** | **CP-B2a: Link-defined demand installation** | Link layer defines zero-external-install predicate (`native_imports` + Native storage + Host fields) | CLI startup harness (`.kbc` zero-provider & Std-provider) | Untrusted user `.kbc` fully verified; missing-binding rejections & `portable` tamper tests stay green |
| **P1** | **CP-B2b: Trusted-image canonical re-encode evaluation** | Independently evaluate skipping redundant canonical `wire::encode` on trusted `include_bytes!` provider images | CLI startup harness (`.kbc` & `.kgr`, both baselines) | Untrusted user `.kbc` keeps full `from_bytes` canonical check; build/CI image generation tests verify canonical provider bytes |

### Track C — Runtime Subsystem Investigation Backlog (One Item at a Time; Dedicated Microbenchmarks Required First)

| Checkpoint | Scope (Investigation Items — Do Not Bundle as One Patch) | Required Microbenchmark | Mandatory Safety / Correctness Gates |
| :--- | :--- | :--- | :--- |
| **CP-F1: `SharedProgram` `AtomicU64` epoch** | Lock-free steady-state `Subscription::advance` (`published_epoch.load(Acquire) == self.epoch`) | Multi-actor concurrent `SharedProgram` entry bench | Reload adoption visibility across actors, `Introduction` retirement outside publication lock |
| **CP-F2: Zero-alloc Host setters & safe leaf skip** | Single erased Host setter (preserving `set_field` pre-commit cancel check); leaf-only skip strictly excluding Host proxies & Native objects with custom traced edges (no generic `MAY_CONTAIN_HOST` bit); if hoisting `HostFields`, index via frame's `CodeLease` (not actor's current `ProgramImage`) | Dedicated Host get/set + closure/struct-allocation bench | Prepare failure, cancel, and borrow conflict never commit; cell-alias Host retention, Native custom-trace & cross-store `check_authority` tests stay green; retained historical frames resolve their own `CodeLease` fields |
| **CP-G1: Heap page strings, division-free mark & inline struct epochs** | Small strings in `Classes`, reciprocal `slot_bit` in `PageHeader` padding, inline `epoch <= 65534` in `ObjHeader.layout_tag`, `display_string`/`string_equal` fast paths (split per sub-item when implementing) | Dedicated GC mark/sweep, string-churn & post-reload struct bench | Strict-provenance Miri on `heap::page`/`heap::storage`; >1 and >65534 reload epoch tests; `MAX_DISPLAY_BYTES` & chunked cancel bounds |
| **CP-G2 (ISA change): `StrConcatN` temporary array removal** | Coordinated emitter + verifier + VM update removing `StrConcatN`'s temporary GC array with explicit fragment GC rooting | Dedicated multi-part string-concat bench | Bytecode verifier negative/positive tests, GC triggered mid-concatenation, exact origin preservation |
| **CP-H1: Link-time Native tags, `SignatureId` closures & flattened interfaces** | Retain link-time `u16` storage tag in `NativeCtx`; `SignatureId(u32)` on `CallClosure`; flatten supertrait slots to `BodyIndex` in `InterfaceTables`; split only cold non-execution metadata off `CodeLease`/`PreparedFunc` (keep execution layouts on `CodeLease`) | Dedicated Native-loan, closure-call, interface-dispatch & memory-footprint benches | Managed-storage safety under GC/reentry, Native enum & DTO layout reads across retained `CodeLease` versions, reload preservation |
| **CP-I1: `ReadyQueue` single lock & internal parked roots** | Merge `Ticket`'s inner `Mutex` into `ReadyQueue`'s lock (**keeping existing `retire` removal so `tasks.len() <= active` holds**); actor-internal GC roots for `ParkedChain`; `FutureWait` single-waiter representation | Dedicated async spawn/wake/yield & bulk `scope close` bench | No `admit_batch` underflow, non-allocating wake/requeue invariant, Miri on `task` & parked roots, fairness & cancellation-vs-completion races |

**Local quality gate at every checkpoint:**
`uv run --locked scripts/check_structure.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`,
targeted Miri for any `unsafe` or concurrency/GC changes, and paired runs on
the checkpoint's designated benchmark harness.

## 6. Windows Follow-Up: Instruction Counts, Samples, and Cold Startup

Measured `1465b8773` on Windows 11 (build 26300), Core i9-12900K (24 logical CPUs),
Rust 1.100.0/MSVC, LLVM 23.1.5, and vendored PUC Lua 5.4.9. Workspace Release
(`opt-level=3`), default Cargo target/parallelism, no build-flag overrides, no
JIT execution. Run these suites sequentially with `uv run python
scripts/benchmark_lua.py`: `--interpreter-only --runs 7`, `--source-forms --runs
7`, and `--numeric-matrix --runs 7`. Each uses three warmups and eleven timed
samples per process; every workload checksum passed. Build and setup time are
excluded. The numeric matrix uses different loop shapes and remains diagnostic.

| Workload | Kagari | Lua | Kagari / Lua |
| --- | ---: | ---: | ---: |
| `entry` | 98 ns | 37 ns | 2.63× |
| `arithmetic` | 540.1 µs | 365.6 µs | 1.48× |
| `branches` | 1119.2 µs | 667.7 µs | 1.68× |
| `calls` | 693.6 µs | 211.5 µs | 3.28× |
| `fibonacci(20)` | 1538.3 µs | 297.5 µs | 5.17× |
| `byte_state` | 1228.6 µs | 130.8 µs | 9.39× |
| `capture_cell` | 639.5 µs | 127.9 µs | 5.00× |
| `string_constants` | 369.2 µs | 79.7 µs | 4.63× |
| `string_calls` | 728.5 µs | 137.3 µs | 5.31× |
| `host_callback` | 218.2 µs | 180.7 µs | 1.21× |

Sampled using `scripts/profile_lua_comparison.py` after timing, counting opcodes
in a separate checked run. The Windows sampler could not validate most symbols
online. Offline attribution accepted a PDB candidate only when its start and
sample address matched the same unwind extent from `llvm-objdump --unwind-info`
on the **sampled executable**. These are leaf samples, not inclusive CPU costs;
unresolved samples are retained in the denominator.

- **`byte_state`:** `kg inspect` confirms both indexed reads call the exact
  bundled `[u8]` `Index` provider. The checked loop executes 10,000 `CallNative`,
  no `ArrayGetScalar`, 5,000 `ArraySetScalar`, 40,000 `NumericConvert`, and
  30,000 `NumericBinary`. About 20% of 4,230 samples landed in the generic
  numeric conversion/evaluation helpers; 26% remained unresolved. A local
  source-copy ablation moved only the scalar array arms out of `dispatch_effect`,
  still calling `array_access`. Seven paired `--source-forms` runs passed the
  default regression checker; the `byte_state` candidate/base ratio was 0.965
  (pair range 0.934–1.012). This is not a stable win or an explanation of the
  whole gap. Prioritize the proven built-in read route and numeric lowering over
  broad cold-dispatch cleanup; user-defined `Index` is not that built-in.
- **Calls and closures:** In `calls` and `fibonacci`, reservation, entry, restore,
  capacity math, and `memset` account for about 20–21% of leaf samples combined.
  `capture_cell` traces 5,000 `CallClosure` and 15,000 cell accesses; the sampled
  `GcHeap::callable` and hash helpers expose a separate closure-target lookup
  cost. In contrast, `arithmetic` executes about 150,000 Compact instructions
  versus 250,000 Lua hook events, yet is slower; roughly 91% of its leaf samples
  are in `drive_from`. The samples do not isolate decode, polling, or checked
  arithmetic within that loop.
- **Strings:** `string_constants` uses 5,000 `LoadString` of linked literals and
  5,000 `CallNative` to `alloc::string::len`, not 5,000 string allocations. Lua
  uses a VM length operation. `string_calls` adds 5,000 direct calls and
  reference returns. This points to prepared primitive dispatch and reference
  call handoff independently of small-string allocation.

For cold startup, build `cargo build --release --locked -p kagari-cli`, then
`kg build` a scalar `fn main() -> i32 { 42 }` and a variant that calls
`std::io::println("42")` before returning `42`. Launch the uninstrumented
`kg run` in fresh processes (24 retained samples per case, after two warmup
rounds; warm filesystem cache, shuffled case order, build excluded). The scalar
case exits 0 with empty stdout; the Std case exits 0 and prints `42` plus a
newline. Median times were **84.75 / 217.66 ms** (`.kbc` / `.kgr`) for scalar
and **85.02 / 219.16 ms** for Std. No standalone Lua CLI was measured here.

A separate process probe timed the corresponding SDK calls (24 samples per
case) and checked the scalar result. For the scalar artifact: user artifact
verification/load **23.77 ms**, bundled installation **42.29 ms**, link
**4.21 ms**, actor/entry **0.02 ms**. For scalar source: source bootstrap
**44.24 ms**, analysis/check **63.61 ms**, combined source-to-verified-product
preparation **43.87 ms**, bundled installation **42.30 ms**. These are phase
medians from a different executable, not a summation of process timings. A
separate embedded-image probe measured Core + Std contributions of about
**7.05 ms** decode, **27.77 ms** verification, and **5.85 ms** canonical
re-encode. More importantly, `kg inspect --list-functions` reports **37 modules,
one body and three instruction words** even in the **401,703-byte** stripped
scalar artifact. Inventory projection is therefore a separate startup target,
not a substitute for verifying the resulting user artifact and admitting its
provider and reload evidence. Check ownership and actual demand closure before
removing any declaration table.

## 7. Prioritized Follow-Up After the Windows Measurements

This order supersedes the exploratory priority labels in §5. Checkpoints remain
independent: compare paired measurements against `1465b8773` (or against the
preceding accepted candidate when isolating a mechanism). Set the primary
retention criterion before timing; a passing regression gate is not a speedup.

| Priority | Checkpoint | Scope and acceptance |
| --- | --- | --- |
| P0.1 | Reuse verified bundled images | Independently verify each fixed embedded Core/Std image once per process. Source still checks its authored anchors; every installation still checks map fingerprint, exact owner cohorts, and adapter authorization. Measure a scalar program and a real Std caller. |
| P0.2 | Direct installed scalar array read | Use the exact linked bundled `Index` adapter and proven scalar carrier, not spelling or the presence of an `Index` call. Measure `byte_state`; preserve evaluation order, bounds faults and their PC, cancellation, outgoing roots, and authored `Index` dispatch. |
| P0.3 | Direct installed `String.len()` | Admit the exact bundled length adapter independently. Measure `string_constants`, with `string_calls` as a control; preserve UTF-8 byte length, exact signature and call boundaries. |
| P0.4 | Bound executable inventory | Separate source visibility from executable proof dependencies and publication members. Measure both fixture sizes and source-free admission; preserve declared reflection and historical demands. Do not prune solely on surviving instructions. |
| P1 | Numeric operation selection | Specialize measured casts and bitwise operations one group at a time. Keep exact checked numeric semantics; use paired source forms and the unpaired numeric diagnostics. |
| P1 | Ordinary calls and short decode | Measure full-invariant capacity fast path, successful-return continuation, self-tail proof, safe short decode, and equivalent GC slow-path split separately. Keep the call-site PC, exact poll points and transfer budget. |
| P1 | Demand-driven installation; closure/interface dispatch | Define provider demand at link time; keep external artifact verification unchanged and measure embedded canonical comparison separately. Measure removal of hot closure lookup/signature work without changing retained frames or current-method dispatch. |
| P2 | Reload, Host, Native, heap, async and entry costs | Treat §4 as separate measured work: steady-state adoption; type/code retention (R13); derived setter and leaf scans; managed Native roots/tags; individual GC/string candidates; parking, wake and retirement; `run_entry` versus typed binding. No cross-subsystem bundling. |
| Deferred | Broad representation or execution changes | No GC/VM rewrite, less frequent cancellation, raw bank pointers, generalized JIT, or a new wire format as prerequisites. Revisit bank initialization or prepared representation only with measured evidence and separate contracts. |

### P0 check-in

- **P0.1 implemented.** Each official image owner publishes one independently
  verified `CompactArtifact` per process. A cancelled attempt is not cached;
  source-anchor checks and fresh registry authorization still use that seal
  separately. The staged installer decodes both supplied byte inputs rather than
  using the embedded cache. The VM and program link proofs did not change.
  Same Windows/profile setup as §6, 24 fresh-process pairs per case, alternating
  executable order after two warmup rounds, warm filesystem cache and both
  stdout contracts checked. CLI source median was 219.41 → 176.97 ms for scalar
  (paired ratio 0.805, range 0.778–0.830), and 222.33 → 176.83 ms for Std
  (0.800, range 0.782–0.816). `.kbc` pair ranges crossed 1.0 for both cases;
  no stable startup improvement is claimed there. The final timing binary
  also includes P0.2/P0.3, which neither fixture invokes.
- **P0.2 implemented.** A scalar result from the admitted bundled scalar array
  `Index` adapter bypasses general Native context and result materialization.
  The source, wire `CallNative`, exact provider requirement, pre/post checks and
  outgoing-bank restoration stay unchanged. The application may still use an
  authored `Index`, and reference-returning arrays keep the ordinary route.
  Seven `--source-forms` pairs against the frozen baseline gave a `byte_state`
  candidate/base ratio of 0.916 (0.876–0.929); all VM regression gates passed.
- **P0.3 implemented.** The installed String length adapter has its exact
  checked signature and an explicit scalar route. The alternate Native calling
  routes still use the same installed adapter; the result is UTF-8 byte length.
  Against the P0.2 executable, seven pairs of the final code gave 0.829
  (0.811–0.858) for `string_constants` and 0.927 (0.900–0.975) for `string_calls`;
  all VM regression gates passed. The first length experiment also improved
  the median (0.837), but one pair regressed (full range 0.803–1.114).
- **P0.4 investigated; not implemented.** the scalar checked root imports the Std prelude, whose
  closure contains 36 library modules. Compiler scheduling emits every checked
  module; existing publication facts then freeze that emitted inventory.
  `ModuleContract` records alone account for 263,824 bytes. An existing-format
  scalar projection measured 2,119 bytes and ran source-free, but an unchanged
  successor using that projection fails the default lineage with
  `MissingModule(kagari-alloc::string)`. The reverse transition adds trait
  implementations on existing primitives. The export tree is unchanged; the
  scalar's retained demand names only `main`. A separate dead-call witness
  still needs its retained demand and exact Native binding after optimization.
  Do not ship pruning under the current publication contract. The required
  policy decision is whether exact sealed provider dependencies may be validated
  without becoming application publication members. A deployment-only artifact
  policy is a separate alternative, not a default replacement.

Focused Core image, Std, Runtime core calls, SDK engine and source-free
operator, CLI I/O, and Web tests passed, as did the four local quality gates,
fixture formatting and bundled image `--check`. No wire or image regeneration
was required. The strict-provenance Miri run of the Core source-free integration
case first needed `-Zmiri-disable-isolation` for Windows `GetCurrentDirectoryW`;
with that flag it timed out at 160 seconds without a completed test result.
The full workspace test matrix remains CI scope.

### Post-P0 Runtime Snapshot: Internal Costs vs. PUC Lua

Repeated the original interpreter and source-form suites with seven processes
per suite on the §6 Windows machine and toolchain. The candidate is `1465b8773`
with P0.1–P0.3 applied. Workspace Release, JIT off, same warmup/sample protocol.
All checksums passed. These are current cross-runtime comparisons, not another
paired before/after acceptance run for P0.

| Workload | Kagari | Lua | Kagari / Lua |
| --- | ---: | ---: | ---: |
| `entry` (`run_entry`, per invocation) | 98.2 ns | 39.7 ns | 2.47× |
| `arithmetic` | 532.8 µs | 363.1 µs | 1.47× |
| `branches` | 1123.3 µs | 688.0 µs | 1.63× |
| `calls` | 680.3 µs | 212.6 µs | 3.20× |
| `fibonacci` | 1508.3 µs | 295.8 µs | 5.10× |
| `direct` | 90.0 µs | 56.1 µs | 1.60× |
| `helper` | 351.7 µs | 115.8 µs | 3.04× |
| `concrete_generic` | 340.4 µs | 106.9 µs | 3.18× |
| `interface` | 453.6 µs | 122.4 µs | 3.71× |
| `capture_cell` | 644.6 µs | 127.6 µs | 5.05× |
| `field` | 239.1 µs | 99.2 µs | 2.41× |
| `byte_state` | 1084.3 µs | 131.0 µs | 8.28× |
| `native` (Lua script helper, not a Rust callback) | 223.2 µs | 115.5 µs | 1.93× |
| `host_callback` (same Rust helper) | 223.9 µs | 159.7 µs | 1.40× |
| `string_constants` | 310.7 µs | 81.6 µs | 3.81× |
| `string_calls` | 674.3 µs | 138.2 µs | 4.88× |

Reproduce the original and source-form tables with `uv run python
scripts/benchmark_lua.py --interpreter-only --runs 7` and `uv run python
scripts/benchmark_lua.py --source-forms --runs 7`, respectively. The separate
`--shared-generic-migration fixed --runs 7` lane measured 434.9 µs versus 114.2 µs
(3.81×). It uses a fixed-signature interface, not the retired shared-generic
mechanism, and is not a strict before/after comparison.

Separate checked counters and Windows leaf profiling used the same method as
§6. On `byte_state`, numeric helpers accounted for 23.5% of samples, 47.7%
landed in `drive_from`, and 25.1% remained unresolved. The emitted 40,000 casts
and 30,000 generic numeric operations are unchanged; the 10,000 wire
`CallNative` events now use the scalar array adapter. On `fibonacci`, frame
reservation, entry, restore, capacity math and `memset` accounted for about 22%
of samples. On `capture_cell`, `GcHeap::callable` alone accounted for 7.3%, with
additional samples in target hashing and frame management. On `arithmetic`,
90.6% landed in `drive_from`; the sample does not separate decode, arithmetic,
slot addressing or polling. CLI data remains the separate P0.1 measurement;
no Lua process startup or post-P0 CLI phase breakdown is claimed.

### Differential Costs: Numeric, Arrays, and the Call Ladder

Added the [matched cost suite](../benchmarks/lua-comparison/README.md#differential-cost-breakdown).
Measured with `uv run python scripts/benchmark_lua.py --cost-breakdown
--cost-counts --runs 7` on the §6 Windows machine/toolchain, same Release profile,
default parallelism and warm execution protocol. JIT off, external setup and
opcode observation excluded from samples. All workloads passed the independent
checks. Each delta is the median of seven within-process differences per 5,000
units, not a subtraction of global medians.

| Case (5,000 iterations) | Kagari time (µs) | Lua time (µs) | Compact opcodes | Lua hook events |
| --- | ---: | ---: | ---: | ---: |
| Numeric control | 161.9 | 60.8 | 55,013 | 35,005 |
| Narrow/widen | 242.8 | 70.1 | 65,013 | 40,005 |
| Shift/XOR | 280.8 | 78.1 | 70,013 | 45,005 |
| Array control | 344.2 | 60.0 | 55,011 | 40,005 |
| Array read | 447.5 | 70.1 | 75,013 | 45,006 |
| Array write/read | 486.5 | 79.9 | 80,013 | 50,006 |
| Call inline | 90.0 | 56.6 | 25,012 | 40,006 |
| Named script call | 336.1 | 108.0 | 50,012 | 65,007 |
| Closure call | 527.0 | 109.5 | 55,014 | 65,007 |
| Host callback | 222.1 | 147.5 | 25,012 | 45,007 |
| Inline String value | 308.4 | 78.5 | 80,010 | 52,505 |
| Reference identity call | 662.5 | 126.3 | 110,010 | 72,506 |

| Contrast (per unit) | Kagari increment (ns) | Lua increment (ns) | Extra Kagari time (ns; process range) |
| --- | ---: | ---: | ---: |
| Narrow/widen round trip over numeric control (Lua byte mask) | 16.40 | 1.88 | 14.74 (13.30–16.12) |
| Shift/XOR pair over numeric control | 23.94 | 3.44 | 20.40 (19.04–20.90) |
| Indexed read over index arithmetic | 20.24 | 1.86 | 18.32 (17.32–19.34) |
| Write/read pair over index arithmetic | 28.04 | 3.94 | 24.30 (22.22–25.90) |
| Write/read over read-only (different read values) | 7.64 | 1.94 | 5.66 (4.00–6.98) |
| Named script call over inline recurrence | 49.36 | 10.42 | 38.94 (37.94–40.04) |
| Closure call over inline recurrence | 87.78 | 10.58 | 77.02 (76.34–96.86) |
| Closure call over named script call | 38.60 | 0.00 | 38.80 (36.86–56.82) |
| Host callback and moved computation over inline recurrence | 26.42 | 18.22 | 7.74 (5.82–13.44) |
| Script identity call over inline String value | 70.18 | 9.52 | 60.50 (58.48–62.02) |

The last column takes the median of paired per-process differences between
engines. It need not equal the difference of the two displayed medians. The
range is descriptive, not a confidence interval, and rows sharing a control are
not independent. Counts come from separate observed executions and include a
small Compact wrapper. Neither engine's count measures equal units of CPU work.

Separate opcode observations found 10,000 `NumericConvert` in the cast case
and 10,000 `NumericBinary` in the shift/XOR case. The array control already
executes 30,001 generic numeric operations, so the completed array loop's ratio
is not a read latency; its read variant adds 5,000 each of `MoveToOutRef`,
`MoveToOutScalar` and wire `CallNative`. The closure case actually executes
5,000 `CallClosure`. The named call adds roughly 49 ns per iteration on Kagari,
and the closure route adds about 39 ns on top of that (the Lua closure-minus-named
process range was −0.30 to +0.42 ns). Reference transfer adds a larger delta than
scalar named calls in these different workload families. The Host contrast does
not isolate FFI overhead because the recurrence moves into Rust.

These observations strengthen the case for separately measuring ordinary frame
capacity, closure admission and reference handoff, and for specializing hot
numeric operations. See §8 for separate system-allocation observations and the
limits of the startup, bank and polling attribution.

## 8. Benchmark Attribution Handoff

This is a reading guide to the measured **Compact interpreter and CLI**, not a
language ranking. The current Windows data uses `1465b8773` plus the P0.1–P0.3
worktree changes, the §6 machine/toolchain, default workspace Release settings
and vendored PUC Lua 5.4.9 without JIT. The hot suites use seven serial processes,
three warmups and eleven timed samples per process, with independent result
checks. Compilation, provider installation and linking are outside execution
samples. CLI process data uses the separate 24-process protocol in §6–§7.
Neither a source-form ratio nor a leaf stack sample is an isolated cost share.

### What the interpreter actually spends work on

| Family | Evidence and attribution | What would separate the remaining costs |
| --- | --- | --- |
| **Generic numeric execution** | The array **no-access control** alone is 344.2 vs. 60.0 µs, with 30,001 `NumericBinary` in Kagari. Its absolute gap is about three quarters of the read workload's gap (comparison of complete medians, not an exclusive CPU share). Separately, narrow/widen adds 10,000 `NumericConvert`; shift/XOR adds 10,000 `NumericBinary` and 5,000 `LoadConst`. On real `byte_state`, numeric leaf helpers account for 23.5% of 4,218 samples (§7). [The linked scalar escape](../crates/kagari-runtime/src/vm/numeric.rs#L11-L32) adds a second operation dispatch even though operand types are statically known. | Specialize casts and bitwise ops separately in the same compiled workloads and inspect emitted words, checksums and trap origins. Count conversions and compare shifts separately from constant loading; do not extrapolate the isolated deltas to every `byte_state` operation. |
| **Scalar array read vs. store** | P0.2's paired 8.4% median improvement proves a cost in the general Native read route. The read adds a reference move, two outgoing moves and wire `CallNative` per iteration; [the installed scalar leaf](../crates/kagari-runtime/src/vm/native.rs#L586-L668) still does handoff, bounds checking, pre/post checks and restoration. The added-write contrast (+7.64 ns Kagari) is smaller than the read contrast (+20.24 ns), but changes read values. Moving only scalar array arms out of `dispatch_effect` did not give a stable baseline win (§6). | Compare an exact link-prepared array opcode/leaf path against the existing leaf, only if post-numeric timings justify it. Distinguish outgoing-bank preparation/restoration from the access itself; preserve authored `Index`, trap location, and cancellation. |
| **Named script calls and recursion** | For the same recurrence, named calls add 49.36 ns/iteration vs. 10.42 ns on Lua and add 5,000 each of `CallDirect`, `MoveToOutScalar`, `MoveScalar`, `Poll` and `ReturnScalar`. The helper and concrete generic forms are similarly costly; the generic row does not show a distinct per-call generic penalty. Frame reservation/entry/restore, capacity math and `memset` together account for about 22% of `fibonacci` leaf samples (§7). [Reservation](../crates/kagari-runtime/src/vm/scratch.rs#L66-L121) still computes capacity and byte bounds on warm calls that do not allocate. | First A/B the full-invariant capacity fast path, then successful-return continuation separately. Count actual growth and bank bytes touched without timing instrumentation. Preserve committed limits, exact leases, caller's call-site PC and poll points. |
| **Closure, Cell and interface** | The closure contrast adds 38.60 ns over a named Kagari call, vs. no resolved Lua increment. There is one `MakeClosure` for the run, 5,000 closure calls and about one extra `MoveRef` per iteration—not 5,000 closure allocations. [`call_closure`](../crates/kagari-runtime/src/vm/closures.rs#L59-L132) looks up the callable, checks target/signature and handles any captures before shared frame entry. The heavier `capture_cell` adds mutation: 5,000 closure calls, 15,000 cell accesses and 7.3% leaf samples just in `GcHeap::callable`. `interface`, fixed-signature migration and `field` report distinct whole workloads, not a decomposition of that closure route. | Time warm closure admission after isolating ordinary frame cost; compare empty vs. nonempty captures and add an exact interface/field control before ranking their internal overhead. Keep retained code and current dispatch semantics. |
| **String primitives and reference handoff** | The string workloads read linked literals, not freshly allocated strings per iteration. P0.3 measures a 17.1% `string_constants` gain and 7.3% `string_calls` gain vs. P0.2. The paired reference fixture adds about 70.18 ns to Kagari and 9.52 ns to Lua with the same literal/length work in both variants. It adds 5,000 `CallDirect`, `Poll`, `MoveToOutRef`, `ReturnRef`, and 10,000 `MoveRef`. It does not separate a ref handoff from call/return proper. | Split reference argument and return from ordinary scalar-frame cost; count physical reference-window cleanup and GC-root changes. Do not infer a gain from smaller String allocations for these literal workloads. |
| **Basic scalar loop and embedding** | `arithmetic` is 1.47× even with about 150k Compact opcodes vs. 250k Lua instruction hooks; 90.6% of Kagari leaf samples are in `drive_from`. This establishes a hot-loop issue, not a percentage for decode, bounds checks, checked arithmetic or polling. Fixed `run_entry` costs about 59 ns more than the Lua entry call; `TypedFunc::call` was not measured in isolation. The same Rust callback is closer than script calls, but the Host contrast moves computation out of the VM and does not exercise scoped Host handles or field access. | Separate short fetch and equivalent GC-predicate changes, inspecting release code and `Wide` rate. Measure bare typed entry, callback, and Host capability paths separately only if their workloads matter. |

**Allocation check (untimed):** The separate Release `diagnostics` build on the
same machine reports successful current-thread allocation/reallocation requests
through the benchmark's Rust allocator using
`cargo run --release --locked -p kagari-lua-benchmark --features diagnostics --
--diagnostics` (append `--source-forms` for that suite). One checked diagnostic
process per suite, first execution and fourth execution after two intervening
warmups. `entry`, `arithmetic`, `branches`, `calls`, and `fibonacci` reported
2/4/4/6/12 cold requests and zero warm requests. All 11 source forms reported
zero warm requests except `capture_cell` (one, 216 bytes requested) and
`byte_state` (one, 2,056 bytes requested). The source forms share one Runtime,
so a first execution in that suite is not a cold actor or cold buffer pool.
These counts distinguish warmed system allocation from CPU work for the sampled
runs only. GC objects can be allocated on existing pages; zero system requests
do not imply zero managed allocations, zero bank writes, or no GC service.

### Numeric breadth and task lifecycle

`uv run python scripts/benchmark_lua.py --numeric-matrix --runs 7` checks the
20,000-iteration matrix on this candidate. Integer rows include shifts/bitwise
work; float rows do not. Kagari uses `while`, Lua uses numeric `for`, and Lua's
numeric domains do not reproduce Kagari's exact checked types. This is a
breadth control, not a strict parity or specialization acceptance suite.

| Numeric type | Kagari (µs) | Lua (µs) | Kagari / Lua |
| --- | ---: | ---: | ---: |
| `i8` | 2124.8 | 342.2 | 6.21× |
| `i16` | 2128.6 | 340.1 | 6.26× |
| `i32` | 1498.9 | 340.8 | 4.40× |
| `i64` | 1973.1 | 340.9 | 5.79× |
| `u8` | 2063.4 | 342.8 | 6.02× |
| `u16` | 2065.0 | 339.4 | 6.08× |
| `u32` | 2056.0 | 339.8 | 6.05× |
| `u64` | 2094.0 | 339.5 | 6.17× |
| `f32` | 1066.7 | 276.8 | 3.85× |
| `f64` | 1015.4 | 274.9 | 3.69× |

`i32` is the fastest integer row within Kagari but still lags in this mix.
Neither the float/int comparison nor the i32 gap identifies how many cycles
are spent on dispatch, division, shifts, conversion or loop control.

`uv run python scripts/benchmark_lua.py --execution-controls --runs 7` is
**Kagari-only**. It admits tasks, drives them to park, then separately completes
or cancels and retires them serially. Times in the table are whole-population
medians including harness-side result/status assertions inside the measured
phases; there is no Lua route and no claim about independent wake latency.

| Parked population / order | Admit, complete/cancel (µs) | Retire, complete/cancel (µs) |
| --- | ---: | ---: |
| 1 / tail | 1.9 / 1.8 | 1.0 / 0.8 |
| 32 / tail | 49.5 / 49.8 | 28.3 / 22.8 |
| 256 / forward | 407.6 / 411.1 | 229.0 / 184.7 |
| 256 / random | 399.0 / 402.4 | 227.6 / 182.3 |

These cases do not show a large order penalty at 256 tasks. They do not isolate
locks, allocation, GC, concurrent scope cancellation or asymptotic scheduler
cost. The [RE04 heap, idle-actor and package measurements](performance-baseline.md#compact-runtime-retirement-on-macos-2026-12-09)
are separate macOS observations: about 3.63 ms allocation and 1.04 ms collection
for the chain stress test; 36,126,720 B RSS increase for 50,000 idle actors on one
shared program (about 723 B/actor, not the footprint of a running actor).
The [Compact sharing/reload probes](../benchmarks/lua-comparison/README.md#compact-image-sharing-and-reload)
measure different ownership boundaries. None of these are Lua performance data;
this campaign does not compare growing heaps, Std `Vec`/`Map`, Host capabilities,
reload or Cranelift JIT/AOT with Lua. The archived collection fixtures still
require the withdrawn providers.

The same RE04 macOS report provides historical architecture context: versus the
older `2faa82413` interpreter, warm calls and Fibonacci took 0.259× and 0.117×
as long, but arithmetic and branches took 1.165× and 1.083×. The matched RE03
to RE04 pairs are near unchanged. The Compact cutover can therefore have improved
calls substantially and still have gaps to Lua; these are different comparisons.

### Where cold startup time goes

- **Before P0:** In the baseline SDK probes, the median scalar `.kbc` user
  artifact admission took 23.77 ms, bundled installation 42.29 ms, link 4.21 ms,
  and actor/entry 0.02 ms. For `.kgr`, 44.24 ms source bootstrap, 63.61 ms analysis
  and 43.87 ms combined product preparation precede runtime installation. The
  separate embedded-image probe spends about 27.77 ms in independent verification,
  7.05 ms in decode and 5.85 ms in canonical encode across both images. These stage
  medians are not additive and are not a split of the current CLI timings.
- **What changed:** The paired fresh-process source run dropped about 42–46 ms
  (scalar 219.41 → 176.97 ms; Std 222.33 → 176.83 ms). `.kbc` shifted from
  87.89 → 86.45 ms and 88.20 → 86.39 ms, but both paired ranges cross parity.
  Source used to verify both bundled images twice; bytecode-only startup did
  not. Grouping the post-P0 original SDK trace by actual execution order, the
  first `engine_init` per process has a 46.06 ms median (44.15–49.61); later
  initializations have a 3.13 ms median (3.03–4.35). The suite alternates which
  workload goes first. These are separate SDK setups reusing process-warm
  embedded seals, not fresh CLI or a verification bypass.
- **What remains expensive:** In those SDK runs `source_to_artifact` is
  116.37–118.50 ms (check, export and serialize; not a parser timer), re-reading
  user bytes via `artifact_prepare` 21.93–23.15 ms, `program_link` 3.87–4.08 ms,
  and `runtime_init` 0.6–2.9 µs. The harness deliberately measures both export
  and a source-free round trip; do not add the rows and call it CLI latency.
  `Lua::new` (72–131 µs) and `source_to_chunk` (13–18 µs rounded) cover a
  different set of guarantees. There is no Windows Lua CLI launch measurement.
  For comparison within Kagari's frontend only, the earlier [checked-program
  handoff](performance-baseline.md#main-versus-se04-checked-program-handoff-windows-2026-12-06)
  excludes provider setup and stops before compiler admission. It cannot explain
  the composite `source_to_artifact` timer.
- **Why the empty-looking program is large:** The scalar artifact contains one
  body/three words, but 401,703 bytes and 37 modules; `ModuleContract` records
  alone are 263,824 bytes (~66%). Current scheduling emits the checked prelude
  closure; current publication freezes that inventory. The separately verified
  2,119-byte projection proves that source-free *execution* of this case needs
  much less. It fails unchanged-successor admission (§7), so it does not prove a
  deployable pruning optimization or a startup speedup. Decide whether sealed
  provider proofs can be retained without making their modules application
  publication members before changing inventory. Preserve reflection, exact
  provider admission and retained demands even after DCE.

### What to challenge in the next review

1. **Do not equate static typing with cheap interpretation.** Static facts buy
   specialization only if the emitter/preparer turns them into less runtime
   work. The immediate evidence is typed numeric escapes still doing second
   dispatch, and known sealed array/string calls still following a call-shaped
   instruction. Compare matched changes in instruction work and elapsed time;
   neither fewer Compact words nor fewer events alone proves improvement.
2. **For time after linking, test two independent levers first:** narrow numeric
   specialization (casts and shift/bitwise separately) and ordinary call
   capacity checks. Then isolate closure admission, reference handoff and
   short-decode vs. GC polling. Allocator requests cannot explain the sampled
   warmed script-call gap, and a leaf sample inside `drive_from` cannot assign
   costs to those substeps. Use separate counters for capacity misses, banks
   initialized/cleared, and actual collections; pair uninstrumented timing.
3. **For time before execution, re-measure post-P0 CLI phases** for both scalar
   and Std callers in `.kgr` and `.kbc`: source bootstrap/check, MIR/emit,
   artifact verification/canonical encoding, provider installation and link.
   Do this before attributing the next millisecond to any verifier pass. Keep
   the provider/publication decision separate from runtime dispatch work.

The durable evidence is in the tables and commands above. Local report IDs
(optional raw-data lookup under `target/lua-comparison/`): `20261209T022303Z`
(original), `20261209T022331Z-forms`, `20261209T023120Z-cost`,
`20261209T023754Z-numeric`, `20261209T023828Z-controls`, and
`20261209T023905Z-forms-migration-fixed`. Do not treat the one-process check or
freeze/pair smoke as a performance claim.

---

## 9. Post-P0 Architectural Adjustment Plan & P0.4 Policy Decision

The post-P0 Windows data in §6–§8 establishes two decisive facts:
1. **Warm hot-execution gaps are CPU/dispatch/ISA costs, not system allocator
   costs.** The untimed diagnostics build (§8) recorded **zero warm system
   allocations** on `entry`, `arithmetic`, `branches`, `calls`, `fibonacci`,
   and 9 of 11 source forms. Do not prioritize broad heap/GC rewrites ahead of
   the architectural levers below.
2. **Five concrete design mismatches** explain both the remaining interpreter
   gaps (`1.47×`–`8.28×` vs. PUC Lua 5.4.9) and cold CLI startup (`~85 ms`
   `.kbc` / `~177 ms` `.kgr`).

### 9.1 P0.4 Design Direction (Refining in Parallel — Do Not Block Hot-Path Work)

**Root cause confirmed in §7–§8:**
The current publication contract conflates three distinct concepts into one
module list: (a) source prelude visibility (`36` Core/Std modules), (b)
host-installed sealed provider cohorts, and (c) application-authored publication
members. As a result, a 3-word `fn main() -> i32 { 42 }` artifact serializes
`37` modules and `401,703` bytes (`263,824` bytes of `ModuleContract` records
alone, `~66%`), forcing `23.77 ms` of user-artifact admission and bloating
`source_to_artifact` (`116–118 ms`). Naively pruning those `36` modules breaks
[ReloadPlan::check](../crates/kagari-runtime/src/code/reload.rs#L270-L315) with
`MissingModule(kagari-alloc::string)` and triggers `IncompatibleDeclaration` on
reverse transitions that re-introduce primitive trait implementations.

**Required design split before A1a implementation (Route A — preserving
standalone verification):**
1. **Separate (a) in-artifact execution & proof closure from (b) lineage
   publication members & historical coverage:**
   - **In-artifact closure:** An application `CompactProgram` / `.kbc` must
     include all application-authored modules **plus every executable script
     body it calls** (including Core script bodies such as `Iterator::count`
     and their owning module contracts required by the verifier) and the
     minimal proof closure of referenced declarations, `RetainedDemands`
     (including DCE-retained demands), exports, and declared application
     reflection. Because every referenced declaration and executable body stays
     verifiable inside the artifact,
     [VerifiedCompactProgram::new](../crates/kagari-bytecode/src/verify/structure.rs#L56-L81),
     `kg inspect`, AOT, and artifact-only Wasm stay **100% self-contained**.
   - **Exact official-cohort identity (never package-name exemptions):** Only a
     provider cohort whose seal/digest **exactly matches** the host-installed
     official Core/Std cohort may be treated as a sealed provider dependency—
     never exempt modules merely by package name. Provider dependency evidence
     must **not** automatically become a public reflection entry point for the
     application.
2. **Historical coverage continuity across reloads (v1 = exact Native only;
   script targets still required on candidate):**
   - Relaxing `ReloadPlan::check` alone is **insufficient**: old closures
     executing ordinary Native calls resolve against the **current image's**
     installed native slots, and `CoverageFacts::project` builds coverage from
     candidate modules' admitted imports.
   - **Explicit boundary for Core script bodies (e.g., `Iterator::count`):**
     If an old closure from A calls a Core *script* specialization that C no
     longer references, `Walker::direct` still requires a current executable
     target, and the official Native cohort cannot substitute for an executable
     script body. **First-version policy for A1a:** rebuild/carry exact
     historical **Native** coverage only from the host's matching official
     cohort; standalone candidates missing a retained historical **script**
     target remain rejected under existing rules (do **not** introduce a
     provider script-body mounting mechanism in v1).
   - Reload-capable `Engine`s (`SharedProgram` / `with_stdlib()`) must retain
     their full installed provider capability across generations; never disable
     Std installation on a reloadable `Engine` based on an earlier generation.
3. **Mandatory P0.4 acceptance witnesses (before shipping A1a):**
   - **3-generation A → B → C update** where candidate C genuinely **lacks an
     old Native import** (proving old closures from A/B still execute correctly
     under C—a 2-generation source reload alone can pass merely because
     `prepare_update` re-emits the old import);
   - **Core executable script body witnesses:** (a) calling `Iterator::count`
     verifying source-free admission, execution, and reload when present; and
     (b) negative witness confirming a standalone candidate missing a retained
     historical Core script target is rejected;
   - Bidirectional scalar ↔ Std reload tests (source & `.kbc`) plus DCE
     retained-demand witness;
   - Standalone `VerifiedCompactProgram::new` / `kg inspect`, reflection
     scoping (provider dependency evidence does not leak into app reflection),
     tampered-cohort rejection, and negative reload tests (true application
     `MissingModule` and application-authored primitive trait-impl additions
     still rejected).

---

### 9.2 Execution-Ready Sequence (Strict Single-Variable Steps)

**Phase 1 was authorized and evaluated in §9.4; keep A1 paused until its §9.1
design is signed off.** Before running any checkpoint, record its **primary metric**,
**minimum retention gain**, and **guard workloads** upfront (the default `1.05`
regression gate only checks that nothing regressed past threshold—it does not
prove a speedup). When using `--cost-breakdown` net increments over control to
decide retention, compute per-pair
`(candidate case − candidate control) − (baseline case − baseline control)`
first and then aggregate—never subtract two global medians.

#### Ready Now (Phase 1 — Immediate Experiments)

| Order | Checkpoint | Isolated Scope | Pre-Declared Metrics & Gates |
| :---: | :--- | :--- | :--- |
| **0a** | **Freeze Post-P0 Baseline (3 Suite Reports)** | Before the first production edit, freeze the current post-P0 binary (`1465b8773` + P0.1–P0.3) and save **all three** per-suite reports (`original`, `forms`, and `cost`) so paired runner suite/input validation passes across every Phase 1 step. | Read-only baseline freeze (`original`, `forms`, `cost`). |
| **0b** | **CLI Stage Breakdown Probe (Parallel — Does Not Block A4a)** | Separate diagnostic task: add a reproducible probe splitting frontend check / MIR lowering / bytecode emit / decode / verify / canonical encode / install / link (replacing §6's combined `source_prepare`) alongside uninstrumented total CLI times for both scalar and Std `.kgr`/`.kbc`. | Read-only diagnostic baseline; runs in parallel without blocking A4a/A2a. |
| **1** | **A4a: Full-invariant call capacity fast path** | Single capacity guard in [vm/scratch.rs](../crates/kagari-runtime/src/vm/scratch.rs#L66-L122) covering `refs`/`scalars`/`frames`/`images` capacities, `limits.frames`, `u32::MAX` bounds & committed `limits.bytes` (no `poll` or bank-clear changes). | **Primary:** paired `calls`, `fibonacci` (`original`). **Guards:** `entry`, `arithmetic`, `branches`; stack/frame/lease overflow tests & Miri on `vm::scratch`. |
| **2** | **A2a: Hot integer conversion pairs (narrowed)** | Specialize the exact hot integer cast pairs (`i32`→`u8`, `u8`→`i32`, `u8`↔`u32`, `i32`→`u32`, `u32`→`u64`) with explicit sign-extension, truncation, and bit-representation semantics matching [cost_breakdown.kgr:25-36](../benchmarks/lua-comparison/workloads/cost_breakdown.kgr#L25-L36) (`i32`→`u8`→`i32`) and `byte_state`. | **Primary:** paired `--source-forms` (`byte_state`) & paired `--cost-breakdown` per-pair net delta (`Narrow/widen` over `Numeric control`). **Guards:** other `--source-forms` rows, unpaired `--numeric-matrix` oracle checks, exact trap origins. |
| **3** | **A4b: Successful-return continuation PC (24-byte `CallFrame`)** | **Keep 24-byte `CallFrame` unchanged** and keep `caller.pc` at the call site. Skip only unnecessary full-operand decoding inside `return_to_caller`, reusing existing framing (handling `Wide` / extension words and both `CallDirect` and script `Future` `Await` returns; self-tail bit stays separate). | **Primary:** paired `calls`, `fibonacci` (`original`). **Guards:** `Wide` calls, script `Future` `Await` returns, `ReturnTo::Static(_)` retry on original PC, debugger step/watch location, async parking. |
| **4** | **A2b: Shift / XOR specialization (narrowed & type-matched)** | Specialize shift/XOR operations only—do **not** bundle general `u32`/`u64`/`f64` ALU expansion. Align primary vs. guard metrics strictly to the types actually modified: e.g., if optimizing `u8` shift/XOR + `u32` `&` for `byte_state`, treat [cost_breakdown.kgr:38-48](../benchmarks/lua-comparison/workloads/cost_breakdown.kgr#L38-L48) (`i32` shift/XOR) as a **guard** metric (not expected to speed up); if specializing `i32` shift/XOR, measure its per-pair net delta over `Numeric control` as primary. | **Primary:** paired `--source-forms` (`byte_state`) or `--cost-breakdown` per-pair net delta matching exact specialized types. **Guards:** non-targeted type controls, shift-overflow traps, unpaired `--numeric-matrix` oracle checks. |

#### Phase 2 — Next Isolated Steps (After Phase 1 Data)

| Checkpoint | Isolated Scope | Contract Constraints & Verification |
| :--- | :--- | :--- |
| **A3a: Zero-clone current-epoch closure lookup** | `Callable::Named` is already inline ([callables.rs:28-39](../crates/kagari-runtime/src/heap/callables.rs#L28-L39)). First borrow from `CallableTable` in [call_closure](../crates/kagari-runtime/src/vm/closures.rs#L74-L119) and clone `Arc<CodeLease>` **only** when a retained historical frame genuinely needs to own it—no GC `LeasePool` yet. | Paired `--cost-breakdown` (`Closure call`) and `--source-forms` (`capture_cell`); retained-epoch closure & reload tests. |
| **A3b: Lineage-wide `SignatureId(u32)`** | Separately measure replacing recursive `Ty` equality in `call_closure` with a **cross-epoch lineage-interned `SignatureId`** (explicitly enforcing cross-epoch identity so two images can never assign the same ID to different signatures). Only consider a GC-swept `LeasePool` later if remaining `CallableTable` lookup cost is still significant after A3a + A3b. | Cross-epoch closure call & mismatch rejection tests; paired `--cost-breakdown` (`Closure call`) & `capture_cell`. |
| **A5a: `drive_loop<const OBSERVED: bool>`** | Compile out `if let Some(debug)` and test hooks from the non-observed hot loop without changing opcode fetch or arithmetic arms. | Paired `arithmetic`, `branches`; debugger step/watch parity. |
| **A5b: Short 1-word fetch (unbundled)** | Measure fast 1-word `u32` fetch first (keeping **one** opcode-framing source of truth with `Opcode::Wide` as a cold arm)—do **not** bundle splitting `arithmetic()` arms into the same patch. Inspect release assembly rather than treating `drive_from` leaf samples as CPI proof. | Paired `arithmetic`, `branches`; `Wide` (>255 registers) regressions, exact fault `pc` & `ForLoopBackEdge` origins. |
| **A5c: Equivalent GC/quarantine fast predicate** | Combine pending-GC pressure and `self.quarantined` into one equivalent fast check alongside the `Relaxed` cancel load, hoisting only the cold `poll_heap` slow path. | Paired `arithmetic`, `branches`, `calls`; pre-existing GC pressure & `quarantined` trap inside non-allocating loops; exact async budget. |
| **A1a: P0.4 split (once §9.1 design is complete)** | Implement §9.1 split strictly separated from provider installation skipping (`A1b`) and canonical re-encode changes (`A1c`). | §9.1 A → B → C witness, Core script body (`Iterator::count`), bidirectional reload, standalone `kg inspect`, CLI stage timing. |
| **A1b: One-shot CLI link-defined install demand** | Link layer derives installation needs from existing admission rules—explicitly including **fieldless Host schemas** ([code/host.rs:54](../crates/kagari-runtime/src/code/host.rs#L54) checks `module.external_types`), `native_imports`, Native storage, and Host fields. Distinguish "can skip Std" from "needs zero external installation". Limit initially to one-shot CLI; keep full installation on reloadable `Engine`s. | Mandatory 3-way witness: (1) fieldless Host parameter, (2) DCE-retained Native demand, (3) true zero-dependency `.kbc`; plus real Std caller CLI baseline. |
| **A1c: Embedded canonical re-encode (independent)** | Independently measure skipping redundant canonical `wire::encode` on trusted `include_bytes!` provider images; untrusted user `.kbc` keeps full canonical checks. | Dedicated CLI startup harness (scalar & Std baselines); CI image-generation canonical tests. |

#### Deferred — Requires Separate Design / Evidence Before Implementation

1. **A2c / A2d (Wire replacement for sealed `[T]` read & `String::len`):**
   - `CallNative` canonical evidence records exact bindings; the P0.2/P0.3
     fast paths fire only after adapter admission and preserve pre/post checks.
     Plain `ArrayGetRef` does **not** share the reference-Native post-publish
     `poll()` boundary, and "receiver is `[T]`" cannot replace "call hits exact
     official binding".
   - **Next step if post-numeric timings justify it:** Keep wire `CallNative`
     and verified evidence first, and experiment post-link on admitted exact
     scalar leaves (do **not** bundle `ArrayGetRef`). Any wire-level change
     later must specify binding, retained-demand, trap-origin, and poll
     equivalence across the source-free loader, Wasm, and native subset.
2. **A4c (Entry `Opcode::Poll`) & A4d (Ref outgoing-window clearing):**
   - **Keep entry `Opcode::Poll` in this round:** `CallDirect` can poll in the
     caller, enter the callee, and yield immediately; `Phase::Runnable` resume
     ([vm/driver.rs:859](../crates/kagari-runtime/src/vm/driver.rs#L859)) checks
     cancellation without an equivalent heap poll, so the call poll and callee
     entry `Poll` can execute in different slices. In addition, the emitter
     anchors initial debug watches at entry `Poll` and native lowering consumes
     it.
   - **Keep full outgoing ref-window clearing in this round:**
     `ReservedCall::enter` reuses the caller's outgoing ref window for the
     callee's ref bank, so even a 1-arg call can leave callee-written refs in
     higher slots of that window; `poll()` scans the full physical ref bank
     ([vm/call.rs:276](../crates/kagari-runtime/src/vm/call.rs#L276)). Clearing
     only passed-arg slots would retain stale returned refs as GC roots.
   - **Allowed independent sub-item:** MIR/emitter coalescing of redundant
     `MoveScalar`/`MoveRef` may be tested independently. Any future narrowing
     of ref-window clearing requires first measuring actual cleared bytes, then
     proving exact physical overlap across non-zero arg bases, zero-ref args,
     and parked/resumed frames.
3. **Track C (§4 runtime subsystem candidates):**
   - Remains deferred behind dedicated microbenchmarks (`SharedProgram`
     `AtomicU64` epoch, Host zero-alloc setters & safe leaf skip,
     `CodeLease`-indexed `HostFields`, small page strings, reciprocal
     `slot_bit`, inline struct epochs, `NativeCtx` link-time tags, `ReadyQueue`
     single lock).

---

### 9.3 Local Acceptance Gate at Every Checkpoint

`uv run --locked scripts/check_structure.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`,
targeted Miri for any `unsafe` / GC / concurrency change, and paired timing
against the frozen post-P0 baseline (or preceding accepted candidate) on the
step's pre-declared primary metric and guard workloads.

### 9.4 Phase 1 Experiment Ledger

Before testing candidates, freeze separate `original`, `forms`, and `cost`
reports with `scripts/benchmark_lua.py --freeze-baseline`, using the corresponding
suite flags and separate executable paths (`phase1-p0.exe`, `phase1-p0-forms.exe`,
`phase1-p0-cost.exe` under `target/perf`). The first attempt to share one filename
was rejected: separate Windows builds on this worktree did not have identical
binary hashes. The three validated snapshots precede all Phase 1 production edits.

Use seven alternating pairs per primary suite. Retain a call change only if
both `calls` and `fibonacci` improve by at least 2% in the paired median, with
at least five pairs favoring the candidate on each workload. Retain a numeric
change only if its type-matched primary workload clears the same 2% / five-pair
threshold. For `A2a`, also require a median reduction of at least 2 ns per round
trip in the paired control-subtracted delta. For `A2b`, target the `u8` shift/XOR
in `byte_state` first and use the `i32` differential as a guard, not a gain claim.
Require the default 1.05 guard ceiling for the paired suite in all cases.

#### Isolated experiment results

All timing runs used the §6 Windows i9-12900K/MSVC/Rust 1.100.0 setup, workspace
Release defaults, normal Cargo parallelism, reused build products, and warmed
PUC Lua 5.4.9 without JIT. Three warmups and eleven timed samples ran in each of
seven alternating fresh-process pairs; all independent checksums passed. The
ratios below are median candidate/baseline ratios **within a pair**, not ratios
of the displayed aggregate medians.

| Step | Comparator and main evidence | Decision |
| --- | --- | --- |
| A4a | Against post-P0: `calls` **0.9728** (0.9491–1.0194, 6/7 faster), `fibonacci` **0.9672** (0.9496–0.9868, 7/7). `branches` **1.0211**, within the guard, but slower in all seven pairs. | Retain the [capacity-fit branch](../crates/kagari-runtime/src/vm/scratch.rs): bank ends, frame/lease limits and committed bytes are still checked; growth takes the same cold admission path. |
| A2a, first attempt | Against A4a: dedicated VM cast variants gave `byte_state` **0.8451** and a **−11.70 ns** paired round-trip delta. `direct` **1.0696**, `field` **1.0569**, array control **1.0569** and inline call control **1.0911** failed their guards. | Discard. The data does not isolate why unrelated paths regressed. |
| A2a, retained | Against A4a: `byte_state` **0.9372** (7/7 faster), cast case **0.9234** (7/7), and paired round-trip delta **−3.42 ns** (−5.58 to −2.74). All guards passed. | Retain the [six exact-pair conversion cases](../crates/kagari-exec/src/numeric_exec/payload.rs), with the same source-domain rejection and low-bit/sign rules; no new wire opcodes or dispatch arms. |
| A4b | Against A4a+A2a: `calls` **0.9986** (4/7 faster), `fibonacci` **1.0112** (1/7), `arithmetic` **1.0384** (0/7). Shared Wide/extension framing and async regressions passed; re-reading only the framing at return did not improve the target workloads. | Discard. Keep the 24-byte frame, call-site PC and existing continuation decode. |
| A2b, first attempt | Against A4a+A2a: specializing in the general scalar evaluator gave `byte_state` **0.9827** (0.9677–1.0024, 5/7 faster), short of the predeclared 2% gain. | Discard. |
| A2b, retained | Against A4a+A2a: exact link-selected `u8 ^ u8` and `u8 >> u32` gave `byte_state` **0.8837** (0.8674–0.8947, 7/7). All forms/cost guards passed, including the `i32` case that was not specialized. | Retain non-wire [evaluation kinds](../crates/kagari-bytecode/src/word/numeric.rs) and [runtime kernels](../crates/kagari-runtime/src/vm/numeric.rs); no change to the `u32` mask, other widths, admission, shift fault origin, or serialized ISA. |

#### Final combined snapshot

Run `uv run python scripts/benchmark_lua.py --baseline-executable <frozen>` and
repeat with `--source-forms` and `--cost-breakdown --cost-counts` using the
corresponding frozen post-P0 report and executable. Validate each paired JSON
with `scripts/check_benchmark.py`; for A2a's net delta, match `processes` rows
by `pair`/`variant` and use the difference of each pair's control-subtracted
`median_ns` values divided by 5,000. The three final paired suites passed
all 28 VM median guard rows and every output check. `--cost-counts` runs after
timing; this is not instrumented throughput.

| Workload | Post-P0 Kagari (µs) | Phase 1 Kagari (µs) | Paired ratio | Phase 1 Lua (µs) | Phase 1 Kagari/Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| `arithmetic` | 530.4 | 500.4 | 0.9445 | 365.6 | 1.37× |
| `branches` | 1124.2 | 1100.8 | 0.9822 | 668.6 | 1.65× |
| `calls` | 677.5 | 653.2 | 0.9555 | 219.9 | 2.97× |
| `fibonacci` | 1510.2 | 1449.1 | 0.9566 | 294.6 | 4.92× |
| `byte_state` | 1052.3 | 881.5 | 0.8299 | 128.9 | 6.84× |
| `capture_cell` | 656.5 | 631.8 | 0.9606 | 128.7 | 4.91× |
| `interface` | 445.8 | 463.5 | 1.0497 | 119.8 | 3.87× |
| `string_calls` | 674.1 | 622.2 | 0.9197 | 136.6 | 4.55× |
| `string_constants` | 314.5 | 312.1 | 1.0032 | 81.6 | 3.82× |
| Named-call ladder case | 340.0 | 320.5 | 0.9409 | 113.1 | 2.83× |
| Reference-call ladder case | 664.2 | 623.7 | 0.9360 | 131.1 | 4.76× |

The `interface` guard is only narrowly inside the 1.05 median limit (range
0.9993–1.0597); repeat it before attributing any future change in that path.
Minimal `entry` is 98 ns versus 37 ns, with a paired ratio of 1.0145. The
final aggregate cast net delta against post-P0 is only **−0.30 ns per round
trip** (paired median), not the isolated −3.42 ns A2a result: the combination
also changed control and case execution times. Do not add checkpoint gains or
claim that the full isolated cast delta carries over. Final numeric observation
still records 10,000 wire `NumericConvert` in the cast contrast and 10,000 wire
`NumericBinary` in the unchanged `i32` shift/XOR contrast. The change is how
selected typed operations execute, not an opcode-count reduction. The separate
`--numeric-matrix --runs 7` passed all ten domain checks, with `u8` at
1709.2 µs vs 338.1 µs (5.06×); this unpaired matrix is diagnostic only.

#### Post-P0 CLI stage probe (step 0b)

Measured the actual CLI routes on the **post-P0 baseline**, separately from
Phase 1 throughput. Build `cargo build --release --locked -p kagari-cli` before
adding timers and save that binary. Build a second copy with temporary
`Instant` timers around the boundaries below; no production timing hooks remain.
Use `kg build <FILE.kgr> -o <FILE.kbc>` for the two stripped artifacts, and
`kg run <path>` for each source/artifact path with JIT off:

- Scalar: `fn main() -> i32 { 42 }`. Std: additionally import
  `std::io::println` and call `println("42")` before returning `42`. Check
  successful status and respectively empty stdout or `42` plus newline.
- In [`compact.rs`](../crates/kagari-cli/src/compact.rs), time `source_session`,
  source/file reads, `analyze_source(...).check(...)`, `runtime_engine` and
  `link` separately. In [`source::prepare` / `emit_verified`](../crates/kagari/src/engine/source/exports.rs#L159),
  time `compilation_input`, `lower_mir`, `emit_with_level`, and
  `VerifiedCompactProgram::new` separately. In
  [`CompactArtifact::from_bytes`](../crates/kagari-bytecode/src/artifact.rs#L124),
  use separate intervals for framing plus `wire::decode`, independent verification,
  and `wire::encode`; assign successive artifact timings to Core then Std for a
  source run, or application then Core then Std for a bytecode run. Fingerprinting
  is not part of the three inner intervals. Verify the expected order and count.
- For each binary run two discarded rounds and 24 retained fresh processes per
  case on a warm filesystem cache, shuffle case order per round, and time total
  process wall time only with the uninstrumented binary. Restore original files
  after building the probe. Do not add nested timings or phase medians to infer
  total process time; the instrumented run includes diagnostic output.

| Stage (median ms) | Scalar `.kgr` | Std `.kgr` | Scalar `.kbc` | Std `.kbc` |
| --- | ---: | ---: | ---: | ---: |
| Uninstrumented process total | 179.70 | 179.50 | 86.84 | 87.35 |
| Source bootstrap (includes Core/Std checks) | 44.58 | 44.32 | — | — |
| Frontend analysis/check | 64.11 | 64.58 | — | — |
| Checked input admission | 1.96 | 1.97 | — | — |
| MIR lowering and its verification | 25.68 | 25.72 | — | — |
| Compact emission | 1.53 | 1.57 | — | — |
| Independent check of emitted Compact | 15.79 | 15.70 | — | — |
| App envelope + decode | — | — | 3.71 | 3.76 |
| App independent verification | — | — | 16.91 | 16.92 |
| App canonical encoding | — | — | 3.08 | 3.19 |
| Provider install (includes first Core/Std checks on `.kbc`) | 1.58 | 1.54 | 42.32 | 42.75 |
| App link | 3.92 | 3.84 | 4.32 | 4.37 |

The source route does not serialize/re-read the application artifact. The new
split locates its cost in front-end checking, provider bootstrap, MIR and
independent verification, not instruction emission (~1.5 ms). Core/Std first
verification sits under source bootstrap or under bytecode provider installation,
not both. On scalar `.kbc`, the Core/Std verification medians are 11.42/16.16 ms,
decode 3.16/3.39 ms and canonical encode 2.69/2.95 ms inside the 42.32 ms install.
Those measurements inform A1's order but do not authorize an admission shortcut.
No Windows Lua CLI startup comparison was run.

Local raw report IDs (optional lookup): final `20261209T035234Z-paired`,
`20261209T035309Z-forms-paired`, `20261209T035335Z-cost-paired`, and
`20261209T035403Z-numeric`; the CLI probe summary is under `target/perf/phase1-cli`.
Focused Runtime scratch and compiled numeric execution (None/Release), executable
numeric-kernel tests, `vm::scratch` Miri (five passed), fixture format, structure,
workspace Clippy, bundled-image consistency and diff checks passed. The discarded
A4b candidate also passed the bytecode word suite and 28 async/parking/debugger
cases. No image regeneration, wire schema change or full workspace test run;
workspace tests remain CI scope.

### 9.5 Phase 2 Experiment Ledger

Start from `346af97b5`. A repeat against post-P0 reproduced the `interface`
slowdown: **1.0526** paired median (0.9956–1.0743), above 1.05. `byte_state`
remained faster at **0.8444**. This is a carried regression relative to post-P0,
not a new Phase 2 effect or a known cause. Use independently frozen `original`,
`forms` and `cost` reports for attribution; keep post-P0 as a cumulative check.

Before A3a timing: use the matched closure workload and `capture_cell` as the
primary routes. Require a paired median ratio at most 0.98 with five of seven
pairs faster on each, and at least 2 ns improvement on the closure-versus-named
paired difference per iteration. Require all forms and cost median guards to
stay within 1.05. For A5 dispatch trials, use the same ratio and pair-count target
on `arithmetic` and `branches`; keep the other original rows and `interface`
as guards. A1 remains design-only.

| Step | Paired results | Decision |
| --- | --- | --- |
| **A3a**, vs. `346af97b5` | `cost_call_closure` **0.8948** (0.8569–0.9402), `capture_cell` **0.9410** (0.9214–0.9565), both 7/7 faster. Median paired closure-minus-named increment fell **9.96 ns/call** (−16.36 to −6.76). All forms/cost VM median guards passed. | Retain. [Callable lookup](../crates/kagari-runtime/src/heap/callables.rs) borrows the generated target's lease. The current image already owns its code; [`call_closure`](../crates/kagari-runtime/src/vm/closures.rs) acquires an owned lease only for an older image before committing its frame. Borrowing ends before execution can collect or reenter. Named values select current slots as before. The test-only reentry path still acquires an owned target before allowing a callback to collect. |
| **A3b**, vs. A3a | Tested exact signature classes scoped to one `CodeLease`, with the existing structural equality across epochs rather than adding a persistent lineage catalog. `cost_call_closure` **1.0059**, `capture_cell` **1.0288**, paired closure-minus-named delta **−2.06 ns** with range crossing zero. `byte_state` **1.0780**, `direct` **1.0568**, and two array guard rows exceeded 1.05. | Discard. Existing `Ty` equality already tries pointer identity and a cached structural hash before descending. Do not introduce lineage-wide signature interning or a GC `LeasePool` without a new type-shaped workload isolating remaining signature/lookup cost. |
| **A5a**, vs. A3a | Debugger specialization with two compiler-instantiated dispatch loops: `arithmetic` **1.0843**, `branches` **0.9776**, `calls` **1.1472**, `fibonacci` **1.1078**. Multiple forms also crossed 1.05. Async/debugger/parking behavior passed. | Discard. Removing the source-level observer branch did not pay for the changed compiled loop; no hardware-counter attribution was collected. |
| **A5b**, vs. A3a | Moving full `Wide` framing into a cold helper gave `arithmetic` **2.5696**, `branches` **2.6425**, `calls` **1.6917**. A smaller retry moved only chained-`Wide` rejection off the ordinary path: **1.0633**, **0.9814**, **0.9952**, respectively. Word framing and Runtime control tests passed in both trials. | Discard both. On the sampled release executables, the cold-helper variant materialized lane data on the stack and loaded it again on the ordinary path; the baseline kept the ordinary primary word in registers. This was inspected in the `Execution::drive_from` disassembly using matching MSVC PDB public symbol RVAs (`llvm-pdbutil dump -publics`, `llvm-objdump -h -d`). It is evidence of changed code generation, not a measured share of elapsed cycles. |
| **A5c**, vs. A3a | No-allocation poll specialized to `quarantined || live_bytes >= next_threshold`, preserving the cancel check and moving collection off the hot path. `arithmetic` **1.0892**, `branches` **1.0046**, `calls` **1.0115**. Heap quarantine and runtime control regressions passed. | Discard. Keep all existing poll, GC pressure and budget behavior. No cached flag or new GC state remains. |

The removed ownership traffic is concrete: `alloc::sync::Arc::clone` in the
measured Rust 1.100.0 toolchain (`0ef1bc386`) does a relaxed atomic strong-count
increment. Borrowing uses the already-live table owner during admission instead
of manufacturing another owning handle. This does not assign a CPU-time share
to the increment/decrement pair.

All comparisons used the §6 Windows toolchain and the same JIT-off Release,
process pairing, warmups, sample count, and independent checksum protocol as
Phase 1. For A3a the net value is the within-pair difference of `(closure − named)
/ 5000`, not a subtraction of suite medians. The retained tree also passed all
five original VM median guards against `346af97b5` (ratio 0.9848–1.0153).

The final forms comparison against **post-P0** put `interface` back within its
ceiling: **1.0148** (0.9857–1.0326), versus **1.0526** on entry to Phase 2.
`byte_state` is **0.8232**, `capture_cell` **0.9122**, and `string_calls` **0.9247**
against that same older baseline. All eleven cumulative forms median guards
passed. A3a does not change vtable dispatch; do not attribute the observed
interface recovery to removal of a closure `Arc` clone or call the earlier
regression disproved. Continue watching the guard.

The final diff is only A3a, a source-free heap regression and this ledger.
The regression checks that a rooted callable still returns the exact borrowed
lease after a sweep and that removing its root releases the lease; it passed
`cargo +nightly miri test -p kagari-runtime --lib
 a_borrowed_callable_lookup_preserves_the_lease_until_sweep` on Windows. The
source-based `vm::tests::closures` Miri run failed during source setup with
isolation enabled and timed out after 190 s with `-Zmiri-disable-isolation`;
that broader run is not a pass. All seven regular `--lib closure` tests passed,
including exact old-body retention and current inner calls after reload. The
structure, format, workspace Clippy and diff gates passed on the retained tree.

Local raw report IDs (optional lookup): interface recheck `20261209T040344Z-forms-paired`;
A3a `20261209T040637Z-forms-paired` and `20261209T040706Z-cost-paired`;
A3b `20261209T041736Z-forms-paired` and `20261209T041805Z-cost-paired`;
A5 trials `20261209T040926Z-paired`, `20261209T041004Z-forms-paired`,
`20261209T041148Z-paired`, `20261209T041322Z-paired`, and
`20261209T041449Z-paired`; final checks `20261209T042341Z-forms-paired` and
`20261209T042409Z-paired`.

**Remaining:** A1a/A1b/A1c are unimplemented. Startup policy still needs design
sign-off: split exact provider proof/installation authority from publication
membership, with explicit retained script-target coverage. No verifier bypass,
provider installation change, wire/ABI change, or image refresh was attempted.

### 9.6 Current Branch versus Main: Matched Warm Execution

Compared local `main` (`43d55706a7091a5057b386de1a33aaffa089c31c`) with
`be1b772cb` on the §6 Windows machine/toolchain. This is a cumulative comparison
of runtime routes, not attribution to one checkpoint. Build each revision
with `cargo build --release --locked -p kagari-lua-benchmark --bin
kagari-lua-benchmark` from its own source tree, using the workspace Release
profile, default parallelism and target, and warm execution after setup. The
revisions use their respective lockfiles; `mlua`, `mlua-sys` and `lua-src`
package versions and checksums match, and neither engine uses JIT.

Use the common `entry`, `arithmetic`, `branches`, `calls`, and `fibonacci`
workloads. Their tracked sources, parameters, and Rust reference functions
match. The archived main `.kgr` fixtures differed only in checkout line endings;
copy the current fixture bytes into the temporary archive before building to
match all ten embedded files byte-for-byte. There is no semantic overlay.
For each workload, run `kagari-lua-benchmark --interpreter-only --workload=<name>`
in seven serial fresh-process pairs, alternating revision order and balancing
`--reverse` identically within each pair. Each process runs three warmups and
11 timed samples. Verify size, batch, sample IDs and result checksums across
all rows. Compare process medians per invocation (divide by batch size), then
take the median and range of the seven branch/main ratios. Setup and compilation
are excluded; the public entry/return route is included and differs by revision.

| Workload | Main Kagari | Current Kagari | Paired branch/main (range) | Faster pairs | Kagari/Lua, main → current |
| --- | ---: | ---: | ---: | ---: | ---: |
| `entry` | 1,822.4 ns | 96.1 ns | 0.0527 (0.0507–0.0535) | 7/7 | 49.79× → 2.63× |
| `arithmetic` | 524.2 µs | 502.1 µs | 0.9622 (0.9419–1.0084) | 6/7 | 1.43× → 1.53× |
| `branches` | 923.8 µs | 1,106.4 µs | 1.1958 (1.1502–1.2267) | 0/7 | 1.38× → 1.65× |
| `calls` | 2,872.8 µs | 653.5 µs | 0.2287 (0.2238–0.2336) | 7/7 | 13.69× → 3.47× |
| `fibonacci` | 15,581.9 µs | 1,454.2 µs | 0.0937 (0.0911–0.0969) | 7/7 | 52.20× → 5.29× |

The main comparison clearly favors current entry and calls, and reproducibly
regresses the branch loop. The arithmetic gain is small and its pair range
crosses parity. Lua controls are not perfectly stable between binaries
(e.g. arithmetic **366.1 → 328.6 µs**); use paired Kagari timings to judge
branch progress, and the same-run Lua ratios to show the remaining gap.
The historical macOS cutover comparison in §8 used a different baseline and
already found a slower branch loop; the Windows result does not identify a
specific regression commit or the cause. `byte_state`, closure and other
source forms, and cold startup are not part of this main comparison. The
[earlier frontend comparison](performance-baseline.md#main-versus-se04-checked-program-handoff-windows-2026-12-06)
stops before compilation and is a separate measurement.
