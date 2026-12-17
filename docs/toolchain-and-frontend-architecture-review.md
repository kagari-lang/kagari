# Toolchain, Frontend, LSP & Bytecode Loading Architecture Review

> **Status:** Read-only architectural review (companion to
> [runtime-architecture-review.md](runtime-architecture-review.md) and
> [native-execution-architecture-design.md](native-execution-architecture-design.md)).
> **Baseline:** `e6f933387` (workspace clean; measurements sourced from
> [performance-baseline.md](performance-baseline.md),
> [bytecode-size-and-loading-plan.md](bytecode-size-and-loading-plan.md),
> [benchmarks/README.md](../benchmarks/README.md), and direct inspection of the
> 7 tracked platform `.kbc` images at `e6f933387`).
> **Scope:** Bytecode size & loading (`kagari-bytecode`, `kagari-exec`,
> `kagari-runtime/src/code`), incremental builds & packaging (`kagari-cli`,
> `kagari-package`, `kagari/src/engine/source`), compiler frontend
> (`kagari-syntax`, `kagari-hir`, `kagari-sema`, `kagari-compiler/src/source`),
> and LSP reactivity (`kagari-analyzer`).

## 1. Executive Summary: One Shared Systemic Root Cause

Across all four audited non-execution subsystems, the core building blocks are
already fast and well-factored: lexing/parsing (`0.45 ms` on `branch512`),
structural HIR lowering (`0.25 ms`), actual bytecode instruction verification
(`1.67 ms` across 213 functions), Compact emission (`0.39 ms`), and live reload
publication (`0.002 ms`).

Yet end-to-end developer latency and artifact sizes lag mainstream static
toolchains (`rustc`/`rust-analyzer`, Go `go/types`/`gopls`/`cmd/go`, Wasm,
Android DEX) by **5×–20×** because of **one recurring meta-pattern** (the exact
same pattern found earlier in the Runtime/JIT):

1. **Trusted built-in libraries, upstream packages, and cached artifacts are
   repeatedly treated as untrusted raw inputs and re-processed from scratch.**
   - A no-op exact-hit `kg build` takes **417 ms** because it eagerly decodes
     and verifies 7 bundled Core/Std `.kbc` images (**347 ms = 83%**) *before*
     checking the cache key.
   - Compiling a 6-function script takes **253 ms** cold (**173 ms** warm
     resident reload) because `SourceSession` injects and re-typechecks all
     **52 bundled Core/Alloc/Std `.kgr` files (~291 KB)** on every cold compile
     and rebuilds workspace declaration/signature structures across them on
     every edit.
   - Loading `Full` (47.6 KiB, 213 functions) takes **92 ms**, of which actual
     bytecode verification is only **1.67 ms (1.8%)**; **98.2%** is repeated
     metadata decoding, discarded fingerprinting (`13.7 ms`), O(M²) trait proof
     re-searching (`30.5 ms`), a **second** `ProofCatalog` rebuilt during
     runtime linking (`18.4 ms`), and `CanonicalInstruction` AST materialization
     (`14.2 ms`).
2. **Narrow/local caches sit on top of uncached O(N²) full-workspace skeletons.**
   - `kagari-analyzer` maintains a 3-tier `SemanticDb` cache, yet runs
     **full-root disk workspace rediscovery on every `didChange` keystroke**
     (**241–405 ms** at 100k–300k LOC), races on an unlocked `OnceLock` in
     `prepare_signatures()`, and routes `hover`/`completion`/`goto_definition`
     through whole-module `module.analyze()` instead of per-body queries.
   - `sessions.bin` disk partial reuse (~1,500+ LOC) only persists toy
     arithmetic/literal bodies and 0-statement scalar MIR returns, making
     replay **slower than an empty cache** (`303 ms` vs `281 ms`).
3. **Wire metadata duplication and multi-pass frontend traversal compound cost.**
   - Across the 7 tracked platform `.kbc` images (**334.5 KiB**), actual
     bytecode words are only **20.2 KiB (3.62% of uncompressed bytes)**;
     Core's `SourceManifest` and `RetainedEvidence` are duplicated **7 times**,
     64-bit random declaration fingerprints are ULEB128-encoded (expanding 8 B
     → 9.52 B of incompressible entropy), and per-function `DefTable`s exceed
     bytecode words in size.
   - `BodyChecker::solve_root` re-traverses entire function bodies up to 128
     times with rollback instead of a single-pass constraint queue, and
     `elaborate::CheckedBody` is re-materialized once per monomorphized generic
     instance.

---

## 2. Bytecode Artifact Size, Wire Format, Verification & Loading

### 2.1 Binary Dissection of the 7 Platform `.kbc` Images (`e6f933387`)

Direct inspection of `crates/kagari-core-image/core.kbc` and the 6 images under
`crates/kagari-stdlib/image/` (`collections`, `debug`, `io`, `json`, `math`,
`random`):

| Metric | Measured Bytes | Share | Root Cause |
| --- | ---: | ---: | --- |
| Total compressed file size (7 images) | **334,541 B** | 100% | `io.kbc` is **27,939 B** for **4 B** (1 instruction) of bytecode; `math.kbc` is **35,017 B** for **4 B**. |
| Compressed manifests | **228,140 B** | **68.2% of file** | Compresses poorly (75.3% ratio vs 41.3% for pools) due to ULEB128-encoded 64-bit random hashes and 7× duplication of Core's manifest. |
| Uncompressed `SourceManifest` | **134,104 B** | 44.2% of manifests | Carried even in stripped source-free products; 824 `DeclarationRecord`s in `core.kbc` expand 8 B `u64` hashes to **9.52 B avg** via ULEB128 (`kagari-exec/src/source/wire.rs:104-110`). |
| Uncompressed `RetainedEvidence` + rows | **99,181 B** | 32.7% of manifests | Reload bookkeeping embedded in every delivery, including immutable `.kapp` and platform `KSYS` images. |
| Uncompressed K0 `ModuleContract` records | **147,997 B** | 57.7% of pools | Full compiler-level trait/named/origin tables stored for load-time re-proving. |
| Per-record local `PortableDefinitionTable`s | **55,123 B** | 21.5% of pools | Per-function `DefTable`s alone (**26,733 B**) exceed all bytecode words (**20,244 B**). |
| **Actual bytecode words (5,061 × 4 B)** | **20,244 B** | **3.62% of total uncomp.** | Compact word encoding itself is already dense. |

### 2.2 End-to-End Load Latency Breakdown (`Full`, 47.6 KiB, 23 mods / 213 fns)

Measured on dev O1 (`docs/performance-baseline.md:441-568`): First Load
**92.9 ms**, Repeat Load **91.6 ms**, Reload Stage **108.6 ms** (Reader
**73.50 ms** + Runtime Link **18.40 ms**):

| Stage | Owner | Measured Time | Share | Structural Issue |
| --- | --- | ---: | ---: | --- |
| Wire decode + 2× LZ4 + 2× BLAKE3 + relocation | [wire/archive/directory.rs](../crates/kagari-bytecode/src/wire/archive/directory.rs), [link.rs](../crates/kagari-bytecode/src/wire/archive/link.rs) | **12.34 ms** | 13.4% | Deserializes all ~235 borrowed platform records from scratch on every load; re-encodes every `PortableDefinitionTable` solely to verify canonicality (`link.rs:232,245,267,281`); per-item BLAKE3 + `HashMap` built even for sequential root pools (`directory.rs:136`). |
| Catalog admission + O(M²) trait proof search | [catalog.rs](../crates/kagari-bytecode/src/catalog.rs), [proofs/search.rs](../crates/kagari-exec/src/exec_types/proofs/search.rs) | **30.50 ms** | **33.2%** | For each of M=23 modules, `proofs.view(scope)` re-runs `validate_linked` and `overrides_valid` over the entire transitive closure (proving the same Core/Std natives/impls up to 23×); `explicit_applications` linearly scans all impls without a trait index (`proofs/search.rs:335`). |
| **Actual bytecode verification** | [verify.rs](../crates/kagari-bytecode/src/verify.rs) | **1.67 ms** | **1.8%** | Already fast (CFG, types, liveness, layouts, origins). |
| `UpdateEvidence` canonical extraction + BLAKE3 #3 + semantic re-proving | [evidence.rs](../crates/kagari-bytecode/src/evidence.rs), [canonical.rs](../crates/kagari-bytecode/src/evidence/canonical.rs), [semantic.rs](../crates/kagari-exec/src/updates/admission/semantic.rs) | **14.19 ms** | 15.4% | Materializes heap `Vec<CanonicalInstruction>` for all 213 functions, builds another `DefTable` to BLAKE3-hash, and re-proves `NativeImport::matches_declaration` already proven in `catalog`. |
| **Eager `wire::fingerprint` (discarded!)** | [artifact.rs](../crates/kagari-bytecode/src/artifact.rs), [engine/input.rs](../crates/kagari/src/engine/input.rs) | **13.67 ms** | 14.9% | Re-serializes the entire graph + restored `UpdateEvidence` into FNV-1a (93% encoding/DefTable), then `ArtifactInput::verify` immediately discards it via `artifact.into_parts().0`! |
| Runtime `StagedProgram::link_against` | [code.rs](../crates/kagari-runtime/src/code.rs), [coverage.rs](../crates/kagari-runtime/src/code/demand/coverage.rs) | **18.40 ms** | 20.0% | Even on initial non-reloaded `Engine::load()` (`previous == None`), clones all contracts, runs `DeclarationCorrespondence`, and **rebuilds a 2nd full `ProofCatalog`** (`coverage.rs:165`). |

### 2.3 Why Small-Input Loading (`Core`, 633 B, 2 fns) Remains Slow (~303–423 µs)

Even with 0 borrowed platform records, tiny packages pay fixed archive and
pipeline overhead: 2 separate LZ4 unpack allocations, 2-level BLAKE3 +
`HashMap` allocation in `Directory::parse`, 5 separate `DefTable` decode +
re-encode passes, discarded `wire::fingerprint` + `evidence` extraction (~100 µs
combined), and initial `ReloadFacts`/`ProofCatalog` setup (~40 µs).

### 2.4 Mainstream Comparison (Wasm / Android DEX / Lua / Dart)
- **Wasm** validates bytecode in a single linear pass during decode with no
  load-time trait prover and skips custom debug sections completely.
- **Android DEX** shares a single string/type/proto pool per file (not per
  function) and avoids re-encoding tables to verify canonicality.
- **Dart / JVM** do not embed pre-optimization canonical ASTs or duplicated
  platform debug manifests in stripped production artifacts.

---

## 3. Incremental Compilation, Managed Builds & `kgc`

### 3.1 Measured Reality vs. Expected Behavior (`benchmarks/README.md:568-701`)

On a 4-package diamond workspace (5–6 user functions, i9-12900K, dev O1):

| Scenario | Measured Wall Time | Dominant Cost |
| --- | ---: | --- |
| `kg build` empty target | **862 ms** | 301 ms provider prep + 407 ms SDK build |
| `kg build` **unchanged exact hit** | **417 ms** | **347 ms (83%)** building `SourceSession::standard` *before* checking the cache! + 25 ms re-verifying cached `.kapp` |
| `kg build` 1-line body edit | **794 ms** (`--no-incremental`: 808 ms) | Essentially zero wall-time gain from `sessions.bin` |
| Resident `SourceSession` body edit → live reload | **~173 ms** (`15.8` analyze + `138.6` check + `18.7` prepare + `0.002` publish) | Rebuilding declarations/signatures/aggregates across 52 Core+Std modules |
| In-memory `sessions.bin` body-edit replay | **303 ms** vs **281 ms** empty | **Net negative** — serialization + canonical re-check costs more than it saves |

### 3.2 Five Structural Flaws (vs. Cargo + `rustc` and Go `GOCACHE`)

1. **Cache lookup happens *after* 347 ms of provider verification (`project.rs:126-165`, `standalone.rs:235-264`).**
   Cargo and `cmd/go` evaluate fingerprints/action IDs *before* starting
   compiler initialization. Computing a build-time provider digest from embedded
   bytes lets exact hits skip `SourceSession::standard` completely (**417 ms →
   <40 ms**).
2. **Whole-executable hashing on every CLI command (`project/toolchain.rs:29-73`).**
   `Toolchain::capture` reads and BLAKE3-hashes the entire multi-megabyte `kg` /
   `kgc` binary from disk on every invocation instead of embedding a
   compile-time `BUILD_ID` (like Go's `go tool compile -V=full`).
3. **`sessions.bin` partial disk reuse is over-engineered and ultra-narrow.**
   - [typeck/table/persistent.rs](../crates/kagari-sema/src/typeck/table/persistent.rs)
     (L106–291) only persists diagnostic-free user bodies containing *only*
     `Literal`, builtin/param `Name`, direct non-method `Call`, `BinaryOp::Add`,
     `FormatPart`, and `InterpolatedString` — any `if`, `while`, `match`, field
     access, method call, subtraction/multiplication, or struct disables
     persistence completely.
   - [lower/function/reuse.rs](../crates/kagari-compiler/src/source/lower/function/reuse.rs)
     (L109–190) only persists MIR for 0-statement, 1-instruction scalar tail
     returns (`LoadConst`, `LoadParameter`, or 0-arg `Call` — not even `x + 1`).
   - Core/Alloc/Std bodies are excluded from `sessions.bin`, so it optimizes
     microseconds on toy user functions while hundreds of milliseconds burn on
     Std.
4. **`kgc`'s `LibraryUnit` (`.kmeta`/`.kimpl`) is detached packaging, NOT separate compilation.**
   [units/syntax.rs](../crates/kagari/src/engine/source/units/syntax.rs)
   (L160–225) decodes `unit.kimpl` back into virtual `.kgr` source text,
   re-parses and re-encodes it to prove canonicality, and
   [units.rs](../crates/kagari/src/engine/source/units.rs) (L331–376)
   **re-typechecks every upstream library unit from scratch** on every
   downstream build.
5. **Fragmented pipelines and duplicated workspace work.**
   `kg build`, `kgc`, `kg run`/`check`/`lint`, and SDK `SourceSession` maintain
   separate cache paths (`project/store.rs` vs `standalone/cache.rs` vs none).
   `ProjectDiscovery::load` ([kagari-package/src/project.rs](../crates/kagari-package/src/project.rs#L84-L91))
   re-reads shared dependencies once per selected root, and `kg build --workspace`
   builds roots serially without sharing compiled dependency artifacts across
   roots.

### 3.3 Field Evidence: Live Hot-Reload Turnaround Latency

Testing `SharedProgram::reload_package()` on a real 8-module (~1,100 LOC) 60 Hz
game package (Windows 11 x64 Release, `rustc 1.100.0`, default features +
`stdlib` + `jit`) confirmed two distinct hot-reload behaviors:

- **Frame pacing (already solved by `SharedProgram`):** When `SharedProgram` is
  cloned onto a dedicated background thread, actors run completely lock-free at
  60 FPS with **0 dropped frames** during reload, switching atomically on
  publication.
- **Edit-to-effect turnaround latency (real compiler/JIT bottleneck):** Even a
  1-line numeric constant edit in a single leaf module (`rules.kgr`) required
  **~400–650 ms** on the VM engine and **~700–1,100 ms** on the Cranelift JIT
  engine (cold compile: **~686 ms VM / ~1,189–1,409 ms JIT**).
  - *Root cause 1 (Frontend/middle-end):* `reload_package()`
    ([reload.rs](../crates/kagari/src/program/reload.rs#L150-L210)) re-runs
    whole-package checking, lowering, and bytecode verification across all 8
    modules instead of incrementally re-checking only the modified module and
    its affected dependents.
  - *Root cause 2 (Eager full-package Cranelift JIT):* Publication eagerly
    re-JITs every eligible function in the package (~300–500 ms extra on this
    small package, scaling linearly with project size), even when unchanged
    modules (`physics.kgr`, `table.kgr`, etc.) produce identical Compact
    bytecode.
  - *Remediation direction:* Pair module-level incremental compilation (`P0-1` /
    `P1-8`) with **content-hashed JIT code reuse** (reuse already-compiled
    Cranelift machine code for functions whose canonical bytecode + ABI contract
    hash is unchanged across revisions) and/or **lazy/tiered background JIT**
    (publish changed functions immediately to the interpreter in milliseconds,
    then promote hot bodies to Cranelift asynchronously).

---

## 4. Compiler Frontend (`syntax` / `hir` / `sema` / `compiler/source`)

### 4.1 Production vs. Test Size (`e6f933387`)

| Crate / Area | Total LOC | Prod LOC | Test LOC | Notes |
| --- | ---: | ---: | ---: | --- |
| `kagari-syntax` | 18,605 | 12,286 | 6,319 | Fast (`0.45 ms` parse on `branch512`). |
| `kagari-hir` | 17,551 | 14,241 | 2,621 | Fast lowering (`0.25 ms`); `imports/` (4,032L) holds key O(N²) hotspots. |
| `kagari-sema` | **69,596** | **40,917** | 28,679 | `typeck/` alone is 22,060 prod LOC; ~10k prod LOC is multi-tier cache/rebind/persistence tax. |
| `kagari-compiler/src/source` | 24,158 | 19,041 | 5,117 | `lower/` 11,662L, `elaborate/` 1,781L (4th IR). |

### 4.2 Six Structural Frontend Bottlenecks (vs. `rustc` & `go/types`)

1. **Full source re-checking of 52 Core/Alloc/Std `.kgr` files (~291 KB) + Package-Hub SCC blowup.**
   `finish_graph` ([kagari-hir/src/imports/builder.rs](../crates/kagari-hir/src/imports/builder.rs#L189-L196))
   links every module in a package bidirectionally to a package hub, turning all
   17 Core+Alloc modules and all 35 Std modules into two giant SCCs. Importing
   `std::math::gcd` pulls in `std::json`, `std::collections`, and `std::random`,
   jumping check latency from **51 ms (`Core`) → 178 ms (`Math`) → 382 ms (`Full`)**.
   Both `rustc` (`.rmeta`) and Go (`.a` export data) load pre-checked stdlib
   interfaces without ever re-typechecking stdlib bodies.
2. **Multi-pass whole-body rollback in `BodyChecker::solve_root`.**
   [typeck/body/direct.rs](../crates/kagari-sema/src/typeck/body/direct.rs) and
   [typeck/body/solving.rs](../crates/kagari-sema/src/typeck/body/solving.rs#L339-L401)
   first attempt `try_direct` (aborting on any inference variable), then loop up
   to **128 full-body AST re-traversals** (rolling back `TypeTable` and
   diagnostics every round), followed by a `Final` pass — plus an unindexed
   linear impl scan in `constrain_declared_bound` (`solving.rs:240-250`).
   Replacing this with a single-pass `FnCtxt` + deferred obligation queue +
   linear writeback (like `rustc`) yields a 3×–6× body-checking speedup and
   removes `CheckingMode::{Direct, Solving, Final}` rollback complexity.
3. **Three quadratic passes in imports & signatures:**
   - `reexport_allowed` ([kagari-hir/src/imports/resolve.rs](../crates/kagari-hir/src/imports/resolve.rs#L516-L544))
     scans **every namespace and entry in the workspace catalog** for every
     named `use` on every fixed-point iteration — even for `Visibility::Private`
     imports!
   - `TypeSurfaceData::bindings` ([kagari-sema/src/typed_imports/types.rs](../crates/kagari-sema/src/typed_imports/types.rs#L149-L210))
     clones the entire workspace `self.aliases` map and walks
     `reachable_sources` for every module even on a `PureSignatures` cache hit.
   - `function_type_context` ([kagari-sema/src/typeck/check.rs](../crates/kagari-sema/src/typeck/check.rs#L956-L985))
     linearly scans all module `impls` and `traits` for every function (O(F × M)
     on `core::num.kgr`), while `check.rs:250` eagerly formats `display_type`
     strings on the happy path.
4. **Redundant 4th IR (`elaborate::CheckedBody`) rebuilt per monomorphized instance.**
   [lower/function.rs](../crates/kagari-compiler/src/source/lower/function.rs#L306)
   re-runs `elaborate::Builder` (constructing `Vec<CheckedExpr>` + 6 `HashMap`s)
   for every concrete instantiation of a generic function even though
   `CheckedBody` is pre-substitution and identical across instantiations.
5. **Uninterned `Ty` allocations & per-body `TraitSolver` cache discard.**
   [kagari-types/src/ty.rs](../crates/kagari-types/src/ty.rs) allocates fresh
   `Arc<TyData>` + `Vec<Ty>` + `BTreeMap` without an interner, and
   [typeck/trait_solver.rs](../crates/kagari-sema/src/typeck/trait_solver.rs)
   throws away `proofs`/`selections`/`projections` caches after every single
   function body.
6. **Serial intra-package execution.**
   [db/views/schedule.rs](../crates/kagari-sema/src/db/views/schedule.rs#L37-L54)
   disables parallelism for single-package projects and linear dependency chains
   (`core → alloc → std → app`), even though once signatures and constants are
   frozen every module's body checking is independent.

---

## 5. LSP (`kagari-analyzer`) Architecture & Reactivity

### 5.1 Codebase Composition (`e6f933387`)
`crates/kagari-analyzer/` is **41,845 non-bench `.rs` lines**, of which
**53.0% (22,160 LOC) is tests** (led by `src/query_tests/` at 11,668 LOC) and
**47.0% (19,685 LOC) is production** (10,496 lib + 9,189 LSP binary). Crucially,
`kagari-analyzer` maintains clean semantic ownership — it does **not** duplicate
type inference or trait solving from `kagari-sema`.

### 5.2 Why 100k–300k LOC Latency Is 298–987 ms (Worked Keystroke Trace)

On a single body-edit keystroke (`textDocument/didChange`) at 100k / 300k LOC
([performance-baseline.md](performance-baseline.md)):

1. **Text overlay update:** **0.08–0.17 ms** (fast).
2. **Full-root disk workspace rediscovery (`main_loop/sync.rs:141-146` →
   `workspace/discovery.rs:79-185`):** Unconditionally re-reads `Kagari.toml`,
   re-reads and re-parses **every `.kgr` file in the workspace** for `mod`
   edges, re-scans host declaration directories, and re-reads disk bases for
   open overlays. **Cost: 241.3 ms (100k) / 404.6 ms (300k) — ~70–85% of total
   keystroke latency!**
3. **`Coordinator` + `prepare_signatures()` thundering herd:**
   - Rebuilds the whole `ModuleGraph` and runs `declare_analysis` across all
     modules.
   - `ProjectData::signature_facts()` ([kagari-sema/src/db/views.rs](../crates/kagari-sema/src/db/views.rs#L84-L109))
     uses an unlocked `OnceLock`: interactive Lane 1 workers and Lane 2
     diagnostics simultaneously enter O(M²) `prepare_signatures()` (`TypeSurfaceData::bindings`),
     duplicating work and discarding the loser's result (confirmed by 2,390+
     stack samples).
4. **Whole-module checking on single-cursor queries:**
   - Even though `kagari-sema` exposes single-body `ModuleView::body()`,
     `completion`, `hover`, `goto_definition`, and `signature_help` all invoke
     `FileQueries::new` → **whole-module `module.analyze()`** (`ide/completion.rs:84`,
     `ide/hover.rs:57`, `snapshot.rs:76`).
   - `SourceSites::build()` is never cached (rebuilt up to **3× per `hover`**).
   - `completionItem/resolve` ([handlers/completion.rs](../crates/kagari-analyzer/src/handlers/completion.rs#L140-L197))
     **re-runs the entire `agreed_completion` + `auto_imports` pipeline from
     scratch** just to verify a stateless hash stamp and fetch docstrings.
5. **Diagnostic & cancellation gaps:**
   - Parse diagnostics wait behind full discovery + `Coordinator` +
     `signature_facts` + whole-module analysis (**362–957 ms** p95 instead of
     **<5 ms** from single-file CST parse).
   - `didChange` does not cancel an in-flight `Coordinator` build until
     discovery commits, nor already-dispatched interactive requests;
     `methods.rs:55` and `file.rs:66,121,231` construct fresh
     `CancellationToken::default()`, dropping request cancellation.
   - Temporarily unbalanced `{` inside a single function trips
     `has_header_errors` (`error_boundaries.rs:159-196`), invalidating Tier 2/3
     caches workspace-wide; `foo::|` path completion returns `Ok(None)`
     (`ide/completion/cursor.rs:82`).
6. **Internal redundancies (~2–3k LOC):** Two parallel workspace loaders
   (`DiskProject`/`LocalGraph` vs `workspace/discovery.rs`), duplicated call
   signature projection (`calls.rs` vs `ide/signature/semantic.rs`), test-only
   `staged.rs`, and repeated multi-context agreement loops across handlers.

---

## 6. Prioritized Remediation Roadmap (Ranked by ROI)

| Priority | Action | Subsystems Improved | Measured Baseline → Projected Target |
| :---: | --- | --- | --- |
| **P0-1** | **Pre-checked immutable Core/Alloc/Std semantic baseline (`.rmeta` / `LazyLock`) + break package-hub SCCs** | Frontend, CLI, Hot Reload, LSP | Cold `Core`/`Full` check: **51–382 ms → <10–20 ms**; resident reload: **173 ms → ~15 ms** |
| **P0-2** | **Check exact build cache *before* `SourceSession::standard` + compile-time `BUILD_ID` (stop hashing `kg` binary)** | `kg build`, `kgc` | Unchanged `kg build`: **417 ms → <40 ms** (~10×) |
| **P0-3** | **LSP incremental `didChange` (skip disk discovery unless `mod` edges or manifests change) + <5 ms syntax-diagnostic fast path** | `kagari-analyzer` | Cuts **241–405 ms** off every keystroke; syntax squiggles **362–957 ms → <5 ms** |
| **P0-4** | **Fix 3 frontend O(N²) passes (`reexport_allowed`, lazy `TypeSurfaceData`, indexed `function_type_context`) + single-flight lock on `signature_facts()` + reuse `Arc<SignatureFacts>` across body edits** | Frontend, Hot Reload, LSP | Eliminates Lane 1/2 thundering herd; **5×–10×** faster warm checks & LSP queries |
| **P0-5** | **Bytecode loading 4-step cleanup:** lazy `wire::fingerprint` (−13.7 ms), trait-indexed + non-O(M²) `ProofCatalog` (−25 ms), defer runtime `ReloadFacts`/2nd `ProofCatalog` (−15 ms), streaming `evidence` hash + cached decoded platform records | `.kbc`/`.kapp` load, CLI startup | `Full` load: **92 ms → ~10–20 ms** (5×–9×); `Core` load: **423 µs → ~100 µs** |
| **P1-6** | **Bytecode size slimming:** stop duplicating Core `SourceManifest`/`RetainedEvidence` across 7 `KSYS` images, fixed-width/optional source fingerprints, DEX-style shared package `DefTable` | `.kbc`, `.kapp`, platform images | 7 platform images: **334 KiB → ~100–130 KiB**; `io.kbc`: **28 KiB → ~1–2 KiB** |
| **P1-7** | **Single-pass `FnCtxt` + obligation queue (retire 128-round `solve_root`), cache `CheckedBody` per `BodyKey` (or fold into direct MIR lowering), intern `Ty`, unlock module-level body parallelism** | Frontend compile throughput, `kagari-sema` LOC | Complex body checking **3×–6×** faster; simplifies `typeck/body/` |
| **P1-8** | **Route LSP `hover`/`completion`/`goto_definition` to per-body `ModuleView::body()` + cached `SourceSites` + fix `completionItem/resolve` recomputation; replace toy `sessions.bin` & CST-rechecking `LibraryUnit` with true per-package `.rmeta` + interface-hash early cutoff; add content-hashed JIT code reuse / lazy tiered JIT on `SharedProgram::reload_package()`** | LSP reactivity, real incremental builds, live hot-reload latency | 100k–300k LOC LSP interactive p95 **<30 ms**; genuine separate compilation; 1-line JIT hot-reload turnaround **~700–1,100 ms → <50 ms** |

---

## 7. Explicit Boundaries & Verification Notes

- This review is read-only static analysis plus direct inspection of tracked
  measurements and `.kbc` binaries at `e6f933387`; no code was modified and no
  new benchmarks were executed.
- All proposed latency and size cuts preserve Kagari's source-free `.kbc` trust
  boundary, compatible hot-reload contracts, and deterministic diagnostics —
  untrusted external `.kbc` artifacts remain fully verified on load, while
  redundant re-proving, discarded work, and repeated processing of compiled-in
  Core/Std inputs are eliminated.
