# Ecosystem, Safety, Concurrency, Ergonomics & Platform Architecture Review

> **Status:** Read-only architectural review (companion to
> [runtime-architecture-review.md](runtime-architecture-review.md),
> [native-execution-architecture-design.md](native-execution-architecture-design.md),
> and [toolchain-and-frontend-architecture-review.md](toolchain-and-frontend-architecture-review.md)).
> **Baseline:** `e6f933387` (workspace clean; measurements sourced from
> [performance-baseline.md](performance-baseline.md),
> [implementation-roadmap.md](implementation-roadmap.md),
> [site/README.md](../site/README.md), and direct static inspection of the
> 28-crate workspace at `e6f933387`).
> **Scope:** `unsafe` soundness & adversarial input (`kagari-runtime`,
> `kagari-codegen-cranelift`, `kagari-exec`, `kagari`, `fuzz/`), async &
> multi-actor scalability (`vm/driver*`, `vm/parking.rs`, `vm/publication.rs`,
> `heap/`), workspace build & test engineering (`Cargo.toml`, `build.rs`, CI),
> language & standard library ergonomics (`library/core`, `library/std`),
> browser WASM & cross-platform parity (`kagari-web`, `site/`, CI matrix), and
> tooling & observability (`debugger-design.md`, `kagari-format`,
> `kagari-lint`, `kagari-analyzer`).

## 1. Executive Summary

| Dimension | Posture | Core Verdict |
| --- | --- | --- |
| 1. `unsafe` Soundness & Adversarial Input | Strong foundation / CI blind spots | 15/28 crates have zero production `unsafe`, zero `mmap` of untrusted inputs, and no confirmed immediate UB; however, Miri skips `heap::storage::native` & `heap::arrays`, the `compact` fuzzer is not run in CI, and macOS ARM64 `#[unsafe(naked)]` tests never run in CI. |
| 2. Async & Multi-Actor Scalability | Hard scale walls | `MAX_ACTIVE_TASKS = 256` (max 85 concurrent `join`s), 3 O(N²) algorithms exposed on lift, 11–17 Rust allocs + full-graph Host DFS per `await`, 50–256 MiB idle heap bloat across 1,000 actors, 4 old-generation `CodeLease` leaks across reloads, and global `PagePool` / `publication` mutex bottlenecks. |
| 3. Workspace Health & Build Speed | Slowing iteration | 458K raw LOC (416K eff LOC) pays global `[profile.dev] opt-level = 1`, feature-hash thrashing from `benchmarks` / `kagari-web` (including a 917-file Blake3 `kagari/build.rs`), library-level `build.rs` fixture watching (14-crate cascade), 45 test + 37 example link units, and duplicate `syn 2` + `syn 3`. |
| 4. Language & Stdlib Ergonomics | Strong core / high daily friction | Clean `val`/`var` GC structs, unified `trait` interfaces, and `val ... else` / `?`; held back by zero methods on `Option`/`Result`, no `assert`/`panic`, no built-in `#[derive]`, `i32`-vs-`u64` cast tax, bare-ident-only interpolation in plain strings, and inconsistent collection mutator signatures/traits/prelude. |
| 5. Browser WASM & Cross-Platform Parity | Live bugs & CI gaps | Playground Worker crashes on `char` returns, double-newlines `println`, runs with `max_heap_bytes: usize::MAX`, rebuilds `BrowserSession` (~514 ms) every Run, ships unoptimized 16.3 MiB WASM, and runs zero browser/WASM execution tests in CI; macOS/Windows CI skip platform-specific runtime/storage suites. |
| 6. Tooling & Observability Ecosystem | `NA00`–`NA09` conflicts & config drift | `debugger-design.md` has 6 concrete conflicts with `NA00`–`NA09`; `kagari-runtime` exposes zero public heap/GC/CPU observability; LSP ignores `Kagari.tools.toml` for both formatting and linting; `kagari-format` lexes 4× and drops blank lines; `kagari-lint` has 6 rules and zero autofixes. |

---

## 2. `unsafe` Soundness, Memory Safety & Adversarial Input

### 2.1 Production `unsafe` Inventory (`e6f933387`)

Workspace totals (excluding comments/strings): **622** production `unsafe` sites
(`423` blocks, `153` `unsafe fn`, `7` `unsafe extern fn`, `23` `unsafe impl`,
`5` `unsafe trait`, `9` fn pointer types, `1` `unsafe extern`, `1`
`#[unsafe(naked)]`), plus **400** in tests and **83** in benches/examples/fuzz.

- **15 of 28 crates contain zero production `unsafe`:** `kagari-syntax`,
  `kagari-hir`, `kagari-sema`, `kagari-mir`, `kagari-compiler`,
  `kagari-bytecode`, `kagari-base`, `kagari-types`, `kagari-source`,
  `kagari-format`, `kagari-lint`, `kagari-package`, `kagari-analyzer`,
  `kagari-stdlib`, `kagari-web` — and `kagari-runtime/src/host/` is also 100%
  safe Rust (HRTB + non-wrapping `u32` generations + RAII loan guards).
- **Concentration:** **89%** of production `unsafe` lives inside
  `kagari-runtime/src/heap/` (**285**) and `kagari-runtime/src/vm/` (**268**),
  with the rest in `kagari-runtime/src/native/` (20), `kagari-exec/src/jit.rs`
  (14), `kagari` AOT/JIT (10), `kagari-runtime/src/api/` (8),
  `kagari-codegen-cranelift` (7), `kagari-cli` (4), `kagari-derive` (3),
  `kagari-runtime/src/{code,compact}` (2), and `kagari-codegen` (1).
- **Strong existing invariants:** Strict provenance tagging via
  `ptr::without_provenance_mut` and `ptr.map_addr`
  ([heap/storage.rs](../crates/kagari-runtime/src/heap/storage.rs#L423-L476));
  panic-safe `MarkCycle` RAII guard and quarantined drop-panic finalization
  ([heap/storage/native.rs](../crates/kagari-runtime/src/heap/storage/native.rs#L125-L156));
  all `extern "C"` JIT callbacks catch panics and re-unwind only in Rust
  ([vm/jit.rs](../crates/kagari-runtime/src/vm/jit.rs#L499)); no `mmap` of
  untrusted files anywhere; bounded pre-flight wire decoding (`MAX_FILE_BYTES =
  64 MiB`, `MAX_INSTRUCTIONS = 1_000_000`) and independent verifier budgets
  ([verify.rs](../crates/kagari-bytecode/src/verify.rs#L559-L602)); bounded
  parser/sema/monomorphizer recursion limits.

### 2.2 Concrete Verification Blind Spots & Hardening Items

1. **Miri CI filter omits high-density `unsafe` modules**
   ([ci.yml](../.github/workflows/ci.yml#L140-L148)):
   `gc-safety` (`MIRIFLAGS=-Zmiri-strict-provenance`) filters `heap::tests`,
   which does **not** match `heap::storage::native::tests` (inline
   `NativeObject<T>` layout, `SweepProbe` drop-panic quarantine, `edit_traced`),
   `heap::arrays::tests` (`ArrayLayout`, `swap_nonoverlapping`, `move_slots`),
   `vm::native::buffer::tests`, `vm::native::guard::tests`, or `vm::dto`.
   JIT helpers beyond `invoke_effect_for_test`/`invoke_poll_for_test`
   (`reserve`, `native_leaf`, `direct::finish`, `call_from_jit`) also lack a
   Miri-runnable unit harness.
2. **Bytecode fuzzer is not run in CI**
   ([fuzz/fuzz_targets/compact.rs](../fuzz/fuzz_targets/compact.rs)):
   Only `syntax.rs` runs in CI (60 s ASAN smoke). Neither `compact.rs` nor any
   HIR/Sema/MIR/monomorphizer/VM-execution/LSP-JSON-RPC fuzz target runs in CI.
3. **macOS ARM64 `#[unsafe(naked)]` interpreter tests never run in CI**
   ([vm/dispatch/arm64.rs](../crates/kagari-runtime/src/vm/dispatch/arm64.rs),
   [segment.s](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)):
   The `macos-15` `compact-jit` job skips `kagari-runtime --lib` tests.
4. **Defense-in-depth hardenings in `kagari-runtime`:**
   - Replace `mem::transmute::<u16, ArrayKind>`
     ([heap/storage/arrays.rs](../crates/kagari-runtime/src/heap/storage/arrays.rs#L133))
     with checked decoding so corrupted headers cannot trigger UB.
   - Add `if state.stopped.is_some()` entry guard to `leaf()`
     ([vm/jit.rs](../crates/kagari-runtime/src/vm/jit.rs#L639)), matching
     `helper()` and `native_poll()`.
   - Upgrade `debug_assert_eq!(later.root, root + 1)` in `leave_guard`
     ([vm/native/guard.rs](../crates/kagari-runtime/src/vm/native/guard.rs#L162))
     to `assert_eq!` so a future scoped-root ordering bug cannot silently
     corrupt `heap.scoped` in release builds.
   - Note `reentry::has_rust_stack`
     ([vm/reentry.rs](../crates/kagari-runtime/src/vm/reentry.rs#L228-L234))
     fails *open* on WASM/Miri (relying solely on `MAX_REENTRY_DEPTH = 32`),
     whereas `jit::check_stack` fails *closed*.
   - `ABI_OVERHEAD = 128`
     ([jit/compact/abi.rs](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs#L231-L244))
     is coupled to Cranelift `0.137`'s `frame_to_fp_offset` and must be
     re-verified on Cranelift upgrades.
   - `AotBundle::load`
     ([kagari/src/aot/compact.rs](../crates/kagari/src/aot/compact.rs#L42-L91))
     has a documented non-authenticating digest-to-`LoadLibraryExW` TOCTOU
     window; keep `kg run --aot` explicitly scoped to trusted inputs.
   - Add missing `// SAFETY:` comments on ~38 production `unsafe` sites
     (concentrated in [vm/aggregate.rs](../crates/kagari-runtime/src/vm/aggregate.rs)
     [16], [heap/arrays.rs](../crates/kagari-runtime/src/heap/arrays.rs) [9], and
     [vm/arrays.rs](../crates/kagari-runtime/src/vm/arrays.rs) [6]).

---

## 3. Async Execution Engine & Multi-Actor Scalability

### 3.1 Scenario A: 1,000 Suspended Async Tasks in 1 Actor

1. **Hard cap blocks the workload outright:**
   `MAX_ACTIVE_TASKS = 256`
   ([vm/driver.rs](../crates/kagari-runtime/src/vm/driver.rs#L56)) rejects task
   #257 with `AllocationFailure` / `CapacityExceeded`. Because `join`/`try_join`
   consumes **3 slots** (1 parent + 2 branches via `admit_batch::<2>()`), an
   actor supports at most **85 concurrent joins**. Fixed stack arrays
   `[0; MAX_ACTIVE_TASKS]` are hardcoded in `close_scope`
   ([vm/driver.rs](../crates/kagari-runtime/src/vm/driver.rs#L424)) and
   `check_dependency`
   ([vm/driver/script.rs](../crates/kagari-runtime/src/vm/driver/script.rs#L340)).
2. **Three O(N²) algorithms exposed as soon as the cap is lifted:**
   - `CancellationToken::subscribe`
     ([cancellation.rs](../crates/kagari-base/src/cancellation.rs#L92-L93))
     calls `subscribers.retain(|e| e.strong_count() != 0)` on **every** spawn
     (~500k atomic scans for 1,000 tasks in one `TaskScope`).
   - `TaskRuntime::close_scope` → `Ticket::retire`
     ([task/ready.rs](../crates/kagari-runtime/src/task/ready.rs#L156-L159))
     runs `queue.tasks.retain(...)` per retired task (O(N²) under the
     `ReadyQueue` mutex).
   - `TaskRuntime::check_dependency`
     ([vm/driver/script.rs](../crates/kagari-runtime/src/vm/driver/script.rs#L334-L372))
     performs linear `seen.contains()` inside its BFS loop.
3. **Heavy per-await allocation churn (~1.1–1.9 KiB, 11–17 Rust allocs/task):**
   Every suspension allocates 3 `Vec`s in `ParkedChain`
   ([vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L22-L42),
   including a dense copy of `scalars` at
   [lines 84–86](../crates/kagari-runtime/src/vm/parking.rs#L84-L86)), 1 fresh GC aggregate
   (`alloc_parked_refs`, [vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L238-L239)),
   2–3 `RootSlab` leases (with `ReleaseQueue` mutex drops on resume), and a
   `FutureWait` `HashMap` insertion — compared with ~100–400 B / 1 flat alloc
   for Tokio tasks.
4. **Unconditional full-graph Host retention DFS on every `await`:**
   Whenever a program declares *any* Host type (`self.host.is_some()`),
   `ParkedChain::capture` → `check_parkable`
   ([vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L215),
   [vm/host.rs](../crates/kagari-runtime/src/vm/host.rs#L288-L332)) allocates a
   fresh `Vec` + `HashSet` and DFS-walks the entire reachable heap graph on
   **every** `await` — even when `!access.has_issued_handles()`
   ([host/store.rs](../crates/kagari-runtime/src/host/store.rs#L227-L229)).
5. **GC root & fairness scaling:**
   Non-generational stop-the-world GC scans all `RootSlab.entries` (including
   `Free`/`Retired` holes,
   [heap/roots.rs](../crates/kagari-runtime/src/heap/roots.rs#L152-L157)) and
   traces all parked stacks on every cycle. `Vm::drive` runs FIFO to quiescence
   with no per-task work slice, so one CPU-bound task can starve peers.

### 3.2 Scenario B: 1,000 Concurrent Actors Sharing 1 `SharedProgram`

- **Fresh idle actors are lean (~0.9–1.5 MiB total for 1,000 actors):**
  `Runtime` is ~840–900 B inline; `Vm::actor` borrows `Scratch` from
  thread-local `POOL` (≤ 512 KiB/OS worker thread, not per actor,
  [vm/scratch.rs](../crates/kagari-runtime/src/vm/scratch.rs#L332-L383));
  `TaskRuntime` is `None`; `GcHeap` holds 0 pages.
- **Post-warmup idle actors trap 50–256 MiB of uncollected garbage:**
  `MIN_THRESHOLD = 256 KiB`
  ([heap.rs](../crates/kagari-runtime/src/heap.rs#L41)) with **no public
  `Runtime::collect()` or `shrink()` API** means warmed idle actors below
  256 KiB never sweep dead 4 KiB pages. Post-burst high-water buffers
  (`RootSlab`, `FutureTable`, `CallableTable`, `TaskRuntime`, `ReadyQueue`,
  `HostStore.slots`) also never shrink.
- **Four silent old-generation `CodeLease` (and JIT code) leaks across reloads:**
  1. Un-accessed `Cell::Cold(Recipe)` statics
     ([vm/statics.rs](../crates/kagari-runtime/src/vm/statics.rs#L25-L37)) pin
     their introducing `CodeLease` for the actor's entire lifetime even after
     adopting newer epochs.
  2. One idle actor stuck on epoch 0 prevents `Publication.introduced` from
     retiring *any* later static-introducing `CodeLease`
     ([vm/publication.rs](../crates/kagari-runtime/src/vm/publication.rs#L265-L274)).
  3. Dead closures/futures in actors below 256 KiB never prune
     `CallableTable` / `FutureTable`
     ([heap/callables.rs](../crates/kagari-runtime/src/heap/callables.rs#L222-L240),
     [heap/futures.rs](../crates/kagari-runtime/src/heap/futures.rs#L67-L72)).
  4. `StringLiteralPool`
     ([heap/strings.rs](../crates/kagari-runtime/src/heap/strings.rs#L139-L161))
     is append-only forever across reloads.
- **Global mutex bottlenecks under multi-actor concurrency:**
  - `PagePool` ([heap/page.rs](../crates/kagari-runtime/src/heap/page.rs#L20),
    [lines 93–116](../crates/kagari-runtime/src/heap/page.rs#L93-L116))
    is a single `Arc<Mutex<Vec<Block>>>` shared across all actors with
    `POOL_LIMIT = 7` (28 KiB total!), turning multi-threaded page alloc/sweep
    into a serialized cache miss. (Freed pages beyond 7 call
    `std::alloc::dealloc`, with no direct `madvise`/`VirtualFree`.)
  - On hot reload, `Subscription::advance`
    ([vm/publication.rs](../crates/kagari-runtime/src/vm/publication.rs#L183-L245))
    acquires the single `publication` mutex **twice per actor** (`capture` +
    `commit`), causing 2,000 serial mutex acquisitions across 1,000 actors.

---

## 4. Workspace Engineering Health, Build Coupling & Test Bloat

### 4.1 Codebase Scale & Link-Unit Footprint (`e6f933387`)

- **28 workspace crates, 1,777 `.rs` files:** **457,881 raw / 415,617 effective
  LOC** (`277,183` prod, `147,110` unit tests, `22,887` integration tests
  [**37.1% total test share**], `8,721` examples, `1,874` benches, `106`
  `build.rs`), plus **1,598 `.kgr` fixtures** (`40,731` lines) and `22,598`
  lines of `.kgr` in `library/` + `examples/` + `benchmarks/`.
- **Largest crates (total raw LOC):** `kagari-runtime` (74.4K), `kagari-sema`
  (69.6K), `kagari-compiler` (47.0K), `kagari-analyzer` (43.0K), `kagari-exec`
  (36.4K), `kagari` (33.7K), `kagari-bytecode` (30.5K), `kagari-mir` (22.1K).
- **82+ link units under `--all-targets`:** **45** separate test executables
  (`crates/kagari/tests/` alone links **7** separate full-stack binaries;
  `async_facade` is the sole consumer of `tokio` in the entire workspace) +
  **37** `[[example]]` binaries (`kagari` owns **24**, mixing user SDK examples
  with 4 microbenchmarks and 2 offline generators) + 3 benches + 4 workspace
  `build.rs` scripts + 1 native `cdylib` (`kagari-web`).
- **Inline test source bloat:** While historical migration/smoke cruft is clean
  (0 legacy smoke files), **1,475 multiline raw string literals** (≥ 4 lines,
  **20,805 lines total**) remain embedded inside Rust tests (`kagari-runtime`
  4,192 lines, `kagari-sema` 3,734, `kagari` 3,084, `kagari-compiler` 2,970).
  54 `#[path = ...]` attributes duplicate test-helper compilation across crates.

### 4.2 Top 6 Build-Latency & Coupling Bottlenecks

1. **Workspace feature-unification thrashing**
   ([Cargo.toml](../Cargo.toml#L1-L35),
   [benchmarks/Cargo.toml](../benchmarks/Cargo.toml#L20-L34),
   [kagari-web/Cargo.toml](../crates/kagari-web/Cargo.toml#L17-L19)):
   Keeping `benchmarks` (vendored C Lua 5.4 via `mlua-sys` + Cranelift +
   unconditional Windows `kagari/aot-build`) and `kagari-web` (unconditional
   `cancellation` + native `cdylib`) in default `[workspace] members` flips
   feature hashes across `exec`/`source`/`runtime`/`compiler`/`stdlib`/`kagari`
   every time developers alternate between `-p <crate>` and `--workspace`.
2. **Global `[profile.dev] opt-level = 1`**
   ([Cargo.toml](../Cargo.toml#L78-L79)):
   Runs LLVM `-O1` on all **458K LOC** of local workspace crates and tests on
   every incremental edit instead of scoping optimization to third-party deps
   (`[profile.dev.package."*"] opt-level = 1`).
3. **Library-level `build.rs` invalidation cascades:**
   - [kagari-syntax/build.rs](../crates/kagari-syntax/build.rs),
     [kagari-sema/build.rs](../crates/kagari-sema/build.rs), and
     [kagari-format/build.rs](../crates/kagari-format/build.rs) emit
     `cargo:rerun-if-changed` on `tests/fixtures/...` during *normal library
     builds* solely for `rstest #[files(...)]`, triggering cascading rebuilds
     across **14/27** and **11/27** crates whenever a UI test fixture changes.
   - [kagari/build.rs](../crates/kagari/build.rs) walks and Blake3-hashes
     **917 files across 10 crates** (including `src/` unit-test files) whenever
     `aot-load` is active (auto-enabled on Windows MSVC by `benchmarks`).
4. **Heavy bottom-of-DAG coupling & inverted `dev-dependencies`:**
   - `kagari-exec` (36.4K LOC, 13/27 rdeps, 17/100 commit churn) is the top
     rebuild choke point because JIT, updates, declarations, and contracts share
     one crate.
   - `kagari-source` (17/27 rdeps) pulls `toml` (16 transitive deps) for a
     single `toml::from_str` call
     ([project.rs](../crates/kagari-source/src/declaration_tree/filesystem/project.rs#L15)).
   - `kagari-stdlib` and `kagari` dev-depend on `kagari-analyzer` (30K LOC, 0
     normal rdeps) for only 7 files total, dragging `process-wrap` + `windows` +
     `lsp-types` into their test/clippy builds.
5. **6 duplicate major versions in `Cargo.lock`:**
   Most notably **`syn 2.0.119` & `syn 3.0.9`** (`syn 2` pulled solely by
   `rstest_macros` and `process-wrap -> windows 0.62.2 -> windows-implement/interface`),
   plus `object`, `windows-sys`, `hashbrown`, `bitflags`, and `mach2`.
6. **Monolithic & uncached CI workflows:**
   [ci.yml](../.github/workflows/ci.yml#L60-L123) runs 10+ feature-switching
   steps serially on a single runner;
   [pages.yml](../.github/workflows/pages.yml#L19-L71) triggers on every PR
   with **no Rust cache** and compiles `wasm-bindgen-cli` from source every time
   (up to 55 min timeout).

---

## 5. Language Design Ergonomics & Standard Library Coherence

### 5.1 Strong Foundations

Kagari's core surface is genuinely ergonomic for embedded game/business scripts:
`val`/`var` GC structs with per-field mutability without Rust borrow/lifetime
ceremony; unified `trait` acting as both static bound and interface value type
(no `dyn`/`Box`); expression-oriented control flow (`val ... else`, `if val`,
`while val`, exhaustive `match`, postfix `?`); and lexical closures with
per-iteration `for` capture.

### 5.2 High-Friction Language & Syntax Pain Points

1. **`i32`-default vs `u64`-indexing/length friction:**
   Unsuffixed literals default to `i32` ([spec/syntax.md](spec/syntax.md#L181-L183))
   while all lengths/indices/capacities/offsets use `u64` with no implicit
   widening, flooding real scripts (`richards.kgr`, `havlak.kgr`, `nbody.kgr`)
   with `as u64` and `0u64`/`1u64`.
2. **Plain `"..."` strings always interpolate yet allow only bare identifiers:**
   Forces `"{{"`/`"}}"` escaping in JSON/templates
   ([awfy/macro/json.kgr](../benchmarks/suites/awfy/macro/json.kgr#L137)) *and*
   throwaway locals (`val value = self.value; "Label({value})"`,
   [standard-traits.kgr](../examples/syntax/standard-traits.kgr#L9)), with no
   format specifiers (`:.2`, `:x`).
3. **Zero built-in `#[derive(...)]`:**
   Even a 3-variant enum cannot use `==` without hand-writing `impl PartialEq`,
   and every `HashMap` key struct needs three manual `impl` blocks (`PartialEq`,
   `Eq`, `Hash`).
4. **No collection/map literals + `[val; N]` bans all structs + no `from_fn`:**
   [bounce.kgr](../benchmarks/suites/awfy/micro/bounce.kgr#L63-L164) literally
   copy-pastes 100 lines of `Ball::new(random),`.
5. **Callable, indexing, and control-flow asymmetries:**
   - Local `fn` is first-class, but module `fn` and `Some`/`Ok` constructors are
     not ([local_functions.rs](../crates/kagari-sema/src/typeck/body/local_functions.rs#L16-L39)).
   - Indexed assignment `c[i] = v` is hardcoded solely to `MutableList::set`
     ([places.rs](../crates/kagari-sema/src/typeck/body/places.rs#L131-L182))
     instead of a general `IndexSet<K, V>` trait, breaking `map[k] = v` and
     `deque[i] = v`.
   - Tuple indexing uses `t[0]` instead of `t.0`; no `AddAssign` or default
     `Rhs = Self` on `Add`; no `expr is Pattern`; no default/named arguments;
     no `panic()` / `assert()` / `assert_eq()` (forcing `empty[0]` in
     [cd.kgr](../benchmarks/suites/awfy/macro/cd.kgr#L43-L44) and `1/zero` in
     [standard-traits.kgr](../examples/syntax/standard-traits.kgr#L54)).

### 5.3 Standard Library (`core` / `std`) Inconsistencies & Gaps

- **Clashing mutator return types (concrete vs interface):**
  `vec.push(x) -> Vec<T>` vs `mutable_list.push(x) -> ()`;
  `map.insert(k, v) -> HashMap<K, V>` (hiding replaced values) vs
  `mutable_map.insert(k, v) -> ()`; `HashMap::clear -> Self` vs
  `VecDeque::clear -> ()`
  ([vec.kgr](../library/std/std/collections/sequence/vec.kgr#L71-L96),
  [map.kgr](../library/std/std/collections/hash/map.kgr#L89-L100),
  [deque.kgr](../library/std/std/collections/sequence/deque.kgr#L74-L94)).
- **Asymmetric collection capabilities & prelude:**
  `Default` and `Eq` exist only on `VecDeque` (missing on `Vec`, `HashMap`,
  `HashSet`); `with_capacity` exists only on `VecDeque`; `reserve` only on
  `Vec`; `capacity()` on none; `Vec::from` / `HashSet::from` are inherent
  methods rather than `impl From<[T]>`. `std::prelude` exports `Vec` and
  `IteratorExt`, but omits `HashMap`, `HashSet`, `ListExt`, and
  `MutableListExt` ([prelude.kgr](../library/std/std/prelude.kgr)).
- **High-frequency API gaps:**
  - `Option<T>` & `Result<T, E>` have **zero inherent methods** (`is_some`,
    `map`, `and_then`, `map_err`, `unwrap_or`, `ok_or`, `ok`, `expect`).
  - No `String + String`, `String::parse<T>()`, `Iterable::join`, or `char`
    predicates (`is_ascii_digit`, `is_whitespace`, etc.).
  - No integer `MIN`/`MAX` constants (stdlib itself hardcodes
    `18446744073709551615u64` in [iter.kgr](../library/core/core/iter.kgr#L82))
    or integer `.abs()`/`.min()`/`.max()`/`.clamp()`.
  - `JsonValue` lacks `PartialEq`/`Debug`, `JsonError` lacks `Display`/`Debug`,
    and zero `ToJson`/`FromJson` impls exist for primitives, `Option`, `Vec`, or
    `HashMap` ([json.kgr](../library/std/std/json.kgr)).
  - `IteratorExt` lacks `flat_map`, `flatten`, `reduce`, `min`/`max`/
    `min_by_key`, `position`, `partition`, `rev`; `RangeFrom` is not `Iterable`.
- **Stale examples/docs drift at HEAD:**
  [examples/error-stack.kgr](../examples/error-stack.kgr#L13) calls nonexistent
  `Result::map_err` & `String::concat`;
  [examples/syntax/struct-update.kgr](../examples/syntax/struct-update.kgr#L7)
  uses nonexistent `Default` for `Vec`;
  [examples/syntax/ranges.kgr](../examples/syntax/ranges.kgr#L20) iterates
  non-`Iterable` `RangeFrom`;
  [standard-library-inventory.md](standard-library-inventory.md#L1113) lists a
  stale `TaskScope::spawn(fn() -> Future<T>)` signature vs `Future<T>` in
  [task.kgr](../library/core/core/task.kgr#L66).

### 5.4 Field Validation: Real-World Embedding & Syntax Friction

Building a standalone 8-module (~1,100 LOC) 60 Hz rigid-body pinball game with
live hot reload and dual Cranelift JIT / VM execution surfaced four concrete
host-embedding and language-ergonomics issues (all verified directly against
tracked SDK and parser owners):

1. **Asymmetric host-call vs. callback arity limits:**
   [ModuleBuilder::func](../crates/kagari/src/module.rs#L129) supports up to
   **8** parameters for script-to-Rust callbacks, whereas `CallParameters`
   ([conversion.rs](../crates/kagari-runtime/src/api/runtime/conversion.rs#L158-L161))
   only implements tuples up to **arity 4** (`(A, B, C, D)`). Binding a routine
   5-argument game entrypoint like `tick(dt, left, right, launch, nudge)` fails
   with `E0277`, forcing callers to manually bit-pack flags or split entrypoints.
   Extend `CallParameters` tuple impls to at least arity 8–12 to match or exceed
   callback registration.
2. **Diagnostic rendering is missing from the default SDK error surface:**
   `Error`'s `Display` impl ([failure.rs](../crates/kagari/src/failure.rs#L37-L38))
   formats compile/reload failures as `"source diagnostics emitted"` without any
   file, line, column, or message details, and `DiagnosticReport`
   ([presentation.rs](../crates/kagari-source/src/presentation.rs#L17-L82))
   implements neither `Display` nor a built-in plain-text renderer. Every
   embedding host must manually iterate `report.records()`, resolve `FileSpan`
   byte offsets to lines/columns, and slice source lines just to show a usable
   compile error. Provide a built-in `DiagnosticReport::render_plain()` /
   `Display` implementation and surface primary diagnostics cleanly from SDK
   errors.
3. **Statement-position `match` requires a trailing semicolon:**
   [stmt.rs](../crates/kagari-syntax/src/parser/grammar/stmt.rs#L107-L111)
   exempts `Expr::IfExpr(_)` and `Expr::BlockExpr(_)` from requiring `;` when
   used as a statement inside a block, but omits `Expr::MatchExpr(_)`, causing
   `E0058: expected ';' after statement` after any braced `match` block followed
   by another statement. Align `Expr::MatchExpr(_)` with `IfExpr`/`BlockExpr`
   so brace-terminated control-flow expressions behave consistently.
4. **Background `SharedProgram` reload guidance for frame-paced hosts:**
   `SharedProgram::reload_package()` is designed for lock-free transactional
   publication ([reload.rs](../crates/kagari/src/program/reload.rs#L1)), so
   60 Hz hosts never stall when cloning `SharedProgram` onto a background reload
   worker thread. However, calling `reload_package()` under the same mutex as
   the actor tick loop blocks frame delivery for the entire compile/JIT duration
   (see [toolchain-and-frontend-architecture-review.md](toolchain-and-frontend-architecture-review.md#33-field-evidence-live-hot-reload-turnaround-latency)).
   Host guides and SDK examples should demonstrate cloning `SharedProgram` into
   a dedicated background worker as the default real-time pattern.

---

## 6. Browser WASM (`kagari-web` + `site/`) & Cross-Platform Parity

### 6.1 Concrete Bugs & Bottlenecks in `kagari-web` + Playground

1. **Fatal Worker crash on `char` return:**
   [session/result.rs](../crates/kagari-web/src/session/result.rs#L22-L24) emits
   `{"tag":"opaque","kind":"char"}`, but
   [protocol.js](../site/src/playground/protocol.js#L66) omits `'char'` from its
   allowlist (while retaining obsolete `'map'`, `'set'`, `'cell'`,
   `'host_path_view'`).
2. **Double newline on `println`:**
   [output.rs](../crates/kagari-web/src/output.rs#L23-L42) keeps `\n` inside
   messages and [ui.js](../site/src/playground/ui.js#L133) appends another `\n`.
3. **Unbounded GC heap in browser:**
   [session.rs](../crates/kagari-web/src/session.rs#L187) uses
   `RuntimeLimits::default()` (`max_heap_bytes: usize::MAX`), allowing any
   allocating loop to OOM-crash 32-bit WASM linear memory instead of trapping
   cleanly.
4. **Per-run `BrowserSession` reconstruction (~514 ms wasted per click):**
   [worker.js](../site/src/playground/worker.js#L69) destroys and rebuilds
   `new BrowserSession()` on every Run even though `Session::compile()` already
   isolates source sessions (`self.source.new_session()`).
5. **Unoptimized 16.3 MiB WASM download & non-preemptible Worker `drive()`:**
   Source WASM is **16.31 MiB raw / 3.91 MiB gzip / 2.63 MiB Brotli** (embeds
   335 KiB `.kbc` + 291 KiB `.kgr` + full compiler) built with plain
   `--release` (no `opt-level = "s"/"z"`, no LTO, no `panic = "abort"`, no
   `strip`, no `wasm-opt`). Post transfer-slicing removal, `drive()` runs to
   quiescence without yielding, so `print` buffers never stream during loops and
   Stop/Reset hard-kill the Worker (`worker.terminate()`).
6. **Stale docs/unverified products:**
   [kagari-web/README.md](../crates/kagari-web/README.md#L6) still references
   removed `web-time 1.1.0`, and browser test scripts were not re-run after
   transfer-slicing removal ([site/README.md](../site/README.md#L161-L165)).

### 6.2 Cross-Platform Divergences & CI Matrix Gaps

- **Platform execution gaps:**
  - Hand-written AArch64 assembly interpreter (`arm64/segment.s`) is compiled
    **only on macOS ARM64** (not Linux/Windows ARM64).
  - 32-bit WASM disables 64-bit inline/direct enums (`EnumStorage::Boxed` for
    all enums) and disables `stacker` (`has_rust_stack() == true`).
  - AOT build & load are strictly **`x86_64-pc-windows-msvc` only**
    ([aot.rs](../crates/kagari/src/aot.rs#L61-L80)).
  - `std::math` ([math.rs](../crates/kagari-stdlib/src/math.rs#L9-L134))
    delegates to host libm (ULP differences across glibc/Apple/UCRT/WASM).
- **CI matrix blind spots** ([ci.yml](../.github/workflows/ci.yml#L229-L348),
  [pages.yml](../.github/workflows/pages.yml#L18-L72)):
  - **Browser / WASM:** Zero browser execution tests (`wasm-browser.mjs`,
    `wasm-worker.mjs`, `playground-browser.mjs`) and zero
    `kagari-web --no-default-features` unit tests run in CI.
  - **macOS-15:** Runs only 3 narrow JIT targets — **0 `kagari-runtime` tests
    (skipping macOS-exclusive `vm::dispatch::arm64::tests`)**, 0 `kagari-cli`,
    0 `kagari-stdlib`, 0 `kagari-analyzer`.
  - **Windows:** Skips `kagari-cli::storage` lock/reparse tests,
    `kagari-source`/`kagari-package` Windows path tests, and `kagari-stdlib`.

---

## 7. Tooling & Observability Ecosystem

### 7.1 Six Concrete Conflicts Between `debugger-design.md` and `NA00`–`NA09`

Before starting `D01`–`D04`, [debugger-design.md](debugger-design.md) must be
rebased onto
[native-execution-architecture-design.md](native-execution-architecture-design.md):

1. **Direct register calls & inlining vs stale `dispatch_table` / exclusion gates:**
   [debugger-design.md](debugger-design.md#L41-L42) still references mutating
   `dispatch_table`, and under `NA02`–`NA05` direct calls/inlining bypass
   `try_run_native()` and `ActorNative.exclusions`, so keeping caller `A` native
   while breakpointing callee `B` silently skips breakpoints.
2. **Mixed-stack walking:**
   `DebugPoint` ([vm/debug.rs](../crates/kagari-runtime/src/vm/debug.rs#L88-L110))
   and `capture_backtrace`
   ([vm/backtrace.rs](../crates/kagari-runtime/src/vm/backtrace.rs#L77-L97))
   walk `Scratch.frames` exclusively, which will lose native and inlined frames
   under `NA02`–`NA03` (requires a unified `StackWalker` over `Scratch.frames` +
   `NA03` PC Side-Table and read-only native frame views).
3. **Async continuation layout:**
   DAP Threads/inspection assumes `ParkedChain`'s `Scratch`-bank layout
   ([vm/parking.rs](../crates/kagari-runtime/src/vm/parking.rs#L22-L42)),
   conflicting with `NA08` compiled async state machines.
4. **AOT unaddressed:**
   `set_jit_exclusions` ([vm/jit.rs](../crates/kagari-runtime/src/vm/jit.rs#L151))
   ignores AOT entries, and `debugger-design.md` defines no contract for
   `AotFallback` / `AotRequired` / LLVM AOT.
5. **Bump-cursor safepoint settlement:**
   `StopState` rooting and Tier 2 `SnippetCompiler` evaluation must enter only
   after `NA04` per-class bump-cursor reservations are committed/released.
6. **`EXECUTION_CANCELLATION` default-off:**
   Watchdogs (500 ms Tier 2 watch timeout, `Ctrl+C`, `kg test` per-case timeout)
   silently fail to interrupt script loops in default builds unless `kg` enables
   `cancellation` or injects a debug-loop poll.

### 7.2 Production Observability Gaps (and Clean `NA03`/`NA04` Fit)

- **Zero public runtime telemetry:** `Runtime` exposes no `heap_stats()` /
  `GcStats`, no CPU sampling profiler or OS profiler symbol map
  (`perf-<pid>.map` / JITDump), no allocation profiler, and no lifecycle event
  hook (GC pause, reload adoption/lease retirement, tiered JIT batch publish).
  `KAGARI_JIT_METRICS`
  ([jit_metrics.rs](../crates/kagari-runtime/src/jit_metrics.rs)) is dev-only
  (`#[cfg(feature = "jit-dump")]`) and only activates on outer JIT frames.
- **Clean NA integration:** `NA03`'s immutable PC Side-Table + per-`FuncId` PC
  ranges directly enable external symbol maps and inline-aware safepoint CPU
  sampling; `NA04`'s bump-cursor refill slow path directly enables zero-fast-path-cost
  refill-boundary allocation profiling (OpenJDK JFR / Go `MemProfileRate` model).
- **Sequencing:** `kg test` ([script-testing-design.md](script-testing-design.md))
  is decoupled from `NA00`–`NA09` ABI churn and can ship first; `kg repl`
  ([repl-design.md](repl-design.md)) and `D01`–`D04` should follow `NA03` so
  mixed stacks and `CodeLease` retention accounting are designed once.

### 7.3 `kagari-format` & `kagari-lint` Quality & LSP Drift

Both crates are cleanly structured and well within the 1,200 effective LOC rule
(`kagari-format`: 1,638 raw / 1,528 eff LOC; `kagari-lint`: 1,351 raw / 1,250
eff LOC), with strict lossless format verification and two-phase lint policy
replay. Key defects to address:

1. **LSP ignores `Kagari.tools.toml` for both formatting and linting:**
   [handlers/formatting.rs](../crates/kagari-analyzer/src/handlers/formatting.rs#L45-L50),
   [main_loop/publication.rs](../crates/kagari-analyzer/src/main_loop/publication.rs#L308-L309),
   and [handlers/code_actions.rs](../crates/kagari-analyzer/src/handlers/code_actions.rs#L262-L263)
   hardcode default formatting width / `Policy::default()`, causing IDE actions
   to disagree with `kg fmt` and `kg lint`.
2. **`kagari-format` hot-path & layout bugs:**
   - `verify_preservation`
     ([kagari-format/src/lib.rs](../crates/kagari-format/src/lib.rs#L183-L246))
     lexes **4×**, parses **2×**, and clones every token text into owned
     `String`s.
   - `flat_width` ([layout.rs](../crates/kagari-format/src/layout.rs#L150-L176))
     is unmemoized, line indentation allocates `" ".repeat(...)` per line
     ([layout.rs](../crates/kagari-format/src/layout.rs#L103)), and `syntax.rs`
     clones whole `Doc` subtrees.
   - Binary-op RHS multi-line indentation bug
     ([syntax.rs](../crates/kagari-format/src/syntax.rs#L417-L419));
     destroys intentional blank lines inside blocks
     ([syntax.rs](../crates/kagari-format/src/syntax.rs#L355-L357));
     inline `/* ... */` comments after `(`, `[`, `{` are forced onto new lines
     ([comments.rs](../crates/kagari-format/src/comments.rs#L52-L58)).
3. **`kagari-lint` scalability & coverage gaps:**
   - Only 6 rules (missing `unused_must_use` for `Result`/`Future`,
     `unused_imports`, `dead_code`, `unreachable_code`); **zero autofix
     `Suggestion`s** ([policy.rs](../crates/kagari-lint/src/policy.rs#L208));
     no `LintPass` trait, rule groups, or `#[tool::expect]`.
   - Eager `syntax.descendants()` `Vec` allocation
     ([rules.rs](../crates/kagari-lint/src/rules.rs#L38)), linear `Vec` scans,
     and unconditional full semantic analysis even for `Stage::Syntax` rules
     ([rules.rs](../crates/kagari-lint/src/rules.rs#L19)).

---

## 8. Prioritized Remediation Roadmap (Ranked by ROI)

| Priority | Area | Concrete Action | Expected Impact |
| :---: | --- | --- | --- |
| **P0-1** | Build speed | Narrow `opt-level = 1` to `[profile.dev.package."*"]`; decouple `benchmarks` / `kagari-web` from default workspace feature unification (gate Windows `aot-build`); replace library-level `syntax`/`sema`/`format` `build.rs` fixture watchers with runtime directory loops; consolidate `crates/kagari/tests/` and move microbenchmark examples out of `crates/kagari/examples/` | Major daily & AI incremental compile speedup; eliminates 14-crate fixture rebuild cascades and 917-file `kagari/build.rs` thrashing |
| **P0-2** | Live bugs & config drift | Fix Playground `protocol.js` (`'char'`), `ui.js` double `\n`, `kagari-web` bounded `max_heap_bytes`, and `worker.js` `BrowserSession` reuse (~514 ms/run saved); wire `Kagari.tools.toml` into `kagari-analyzer` formatting & lint | Eliminates fatal Worker crash, OOM, output bug, and IDE-vs-CLI disagreement |
| **P0-3** | Safety & CI blind spots | Expand Miri `gc-safety` filter (`heap::storage::native`, `heap::arrays`, `vm::native::buffer`, `vm::native::guard`); add `compact` fuzzer, `macos-15` `vm::dispatch::arm64` tests, Windows `storage`/`stdlib` tests, and headless WASM/browser smoke tests to CI; harden `ArrayKind` decode, `leaf()`, and `guard.rs` `assert_eq!`; add Rust/WASM caching to `pages.yml` | Closes the highest-risk `unsafe` and cross-platform regression blind spots; slashes `pages.yml` PR wait |
| **P1-4** | Async & multi-actor scale | Lift `MAX_ACTIVE_TASKS = 256` and eliminate the 3 O(N²) loops (`CancellationToken::subscribe`, `Ticket::retire`, `check_dependency`); short-circuit `check_parkable` when `!access.has_issued_handles()`; add `Runtime::collect()`/`shrink()`, shard/size `PagePool`, reduce `publication` lock contention, and fix the 4 old-generation `CodeLease` leaks (`Cell::Cold`, dormant actor epoch, uncollected closures, `StringLiteralPool`) | Unlocks 1,000+ concurrent tasks/actor and 1,000+ shared-program actors without idle memory bloat or hot-reload leaks |
| **P1-5** | Language, SDK & stdlib UX | Ship `Option`/`Result` combinators + `panic`/`assert`/`assert_eq`, `String + String`/`parse`/`char` predicates, primitive `MIN`/`MAX` + int utilities, unified collection mutator returns/`Default`/`Eq`/`with_capacity`/`From`/`prelude`, `Json` trait impls; **fix field-tested SDK/syntax friction** (`CallParameters` tuple arity 4 → 8–12, built-in `DiagnosticReport` `Display`/`render_plain` + readable `kagari::Error` output, omit statement `;` after `Expr::MatchExpr(_)`, and document async background `SharedProgram` reload); then tackle built-in `#[derive]`, `IndexSet`, first-class module functions, expression interpolation, and `i32`-vs-`u64` indexing ergonomics | Cuts everyday script & host-embedding boilerplate dramatically and aligns SDK/language UX before publication |
| **P1-6** | Tooling, WASM size & NA alignment | Rebase `debugger-design.md` onto `NA00`–`NA09` before `D01`; expose `Runtime::heap_stats()` + `NA03`/`NA04` profiler/event hooks; add `[profile.wasm-release]` + `wasm-opt` for `kagari-web`; fix `kagari-format` 4× lexing/layout bugs and upgrade `kagari-lint` with `LintPass` + autofix + `unused_must_use` | Prevents post-NA debugger rework, adds production observability, and trims the 16.3 MiB WASM bundle |

---

## 9. Explicit Boundaries & Verification Notes

- This review is read-only static analysis plus direct inspection of tracked
  measurements, specs, workflows, and sources at `e6f933387`; no production
  code was modified and no new builds, tests, or benchmarks were executed.
- All findings preserve Kagari's early-development policy (direct architectural
  replacement without legacy compatibility shims), source-free `.kbc`
  verification boundary, and compatible hot-reload guarantees.
