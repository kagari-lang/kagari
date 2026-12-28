# Kagari Documentation

Start with [project goals](project_goal.md), [architecture](architecture.md) and
[the pending roadmap](implementation-roadmap.md). Specifications describe current
behavior; queued designs do not imply implemented APIs.

The [language guide](../site/README.md) provides the bilingual (English / 简体中文)
Kagari Book (30 canonical pages, 60 localized routes, including a local browser Playground) and
local preview/build instructions. It is separate from the normative specifications
below; the public Pages site has not been activated by this work.

## Language and execution specifications

| Area | Documents |
| --- | --- |
| Source and types | [Syntax](spec/syntax.md), [traits](spec/traits.md), [builtins](spec/builtins.md), [value semantics](spec/value-semantics.md) |
| Numeric library | [Scalar method inventory](spec/builtins.md#numeric-scalar-methods), [integer policies](spec/value-semantics.md#explicit-integer-arithmetic), [float edge cases and precision](spec/value-semantics.md#floating-point-utilities-and-math) |
| Collections and native modules | [Collection interfaces/storage](spec/collection-access.md), [native declarations](spec/standard-declarations.md) |
| Failure and execution | [Failure semantics](spec/failure-semantics.md), [execution](spec/execution.md), [runtime](spec/runtime.md), [security/access](spec/security.md), [error reporting](spec/error-reporting.md) |
| Host integration | [Rust SDK, selectable Std, DTO conversion and reload](spec/embedding-api.md), [unified registration, Opaque and checked Host access](spec/host-interop.md) |
| Modules and reload | [Packages/workspaces](spec/packages.md), [Modules](spec/modules.md), [loading](spec/module-loading.md), [activation](spec/module-activation.md) |
| Executable products | [Compact bytecode specification](spec/bytecode.md), [packages and applications](spec/artifacts.md), [backend contract](spec/codegen-backend.md), [JIT](spec/jit.md), [AOT deployment](spec/aot.md) |
| Tooling | [Formatter, checker, linter and KBC disassembler](spec/toolchain-tools.md), [Debugger and adapter](spec/debugger.md), [reflection](spec/reflection.md), [language conformance](spec/language-conformance.md) |

## Implementation references

- [Standard library API inventory](standard-library-inventory.md): signature-first
  catalog by type and capability, separating implemented APIs from proposed gaps,
  requested Index/BTree collections and optional/host services. This is a standalone
  scope catalog, not an implementation schedule.
- [HIR reading guide](architecture/hir.md), [syntax architecture](architecture/syntax.md),
  [grammar](kagari.ebnf) and [syntax coverage audit](syntax-coverage.md).
- [Runtime ownership and host object API](runtime-ownership-and-host-api-design.md),
  [async execution contracts](async-execution-design.md) and
  [host task scopes](host-task-scope-design.md).
- [Runtime execution map](architecture/runtime.md) and
  [Runtime reading guide](architecture/runtime-reading-guide.md): current physical ownership,
  data structures, value roots, suspension and cleanup, plus a 3-stage onboarding path
  and worked memory/stack walkthrough; complete
  [bytecode Call](architecture/runtime/calls.md) and
  [hot reload](architecture/runtime/reload.md) diagrams expose locks and repeated work.
- [Runnable examples](../examples/README.md), [structure checks](structure-checks.md)
  and [engineering rules](../AGENTS.md).
- [Native module authoring](native-registration.md): checked declarations,
  provider registration, scoped callbacks and storage.
- [Generic interface construction](spec/traits.md#current-interface-conversion-boundary)
  and its [proof/execution owners](architecture.md#interface-dispatch).
- [Test preparation, contract classification and execution](testing.md), including
  [compiler UI diagnostics](testing.md#compiler-ui-diagnostic-tests),
  [file-backed fixtures, golden pairs and bounded numeric cases](testing.md#existing-file-backed-patterns),
  and native ecosystem/product boundaries. Contract/fixture organization is complete;
  the [directory-readability follow-up](test-preparation-plan.md#directory-readability-follow-up-tp10-tp13)
  is recorded for later implementation. Remaining CI/manual and performance
  acceptance stays in the roadmap.
- [Editor tooling and installation](../editors/README.md): standalone Zed/VS Code
  syntax adapters and the separate [stdio analyzer foundation](architecture.md#language-server-foundation).
- [Formatter architecture](architecture/syntax.md#formatting) and the
  [formatting contract](spec/toolchain-tools.md#formatting-guarantees-and-writeback)
  describe typed layout, grammar-specific commas and verified range recovery.
- [Performance measurements](performance-baseline.md), including the completed
  [typed AST acceptance](performance-baseline.md#strongly-typed-ast-replacement-macos-2026-11-05),
  [runtime storage evaluation](performance-baseline.md#runtime-storage-2026-10-16) and
  [object overhead evaluation](performance-baseline.md#object-storage-overhead-2026-10-18), and
  [Kagari/Lua benchmark instructions](../benchmarks/README.md).
- [Consolidated architecture review and simplification ledger](architecture-review-consolidated.md):
  single entrypoint at `08d26683d` indexing all historical reviews, deduplicating
  open findings across interpreter/runtime, JIT/codegen, middle-end/bytecode,
  frontend/Sema/LSP, and host/reload/GC, documenting 10M LOC cold-compile memory
  and latency root causes, recording 82-case torture boundary limits, and ordering
  Phase A–D simplification slices.
- [Cross-layer audit after hot reload](architecture-audit/README.md) covers
  current priorities, reproduced limits, superseded findings and twelve
  chapters with flow and ownership diagrams. The [roadmap](implementation-roadmap.md#cross-layer-audit-follow-ups)
  owns the remaining work.
- [Repository and architecture review](review.md): unresolved findings and native
  expansion requirements, with historical measurements linked at their owner.
- [Runtime, GC, JIT & host boundary review](runtime-architecture-review.md):
  two-pass architectural review (performance-first pass at `6eb7c931d`; second
  pass at `68c48f666` adding root causes, a repeated-validation map and
  over-defense findings) covering the interpreter, Cranelift JIT/AOT FFI
  boundary, GC/heap layouts, stdlib/host interop tiers, language-feature cost
  trade-offs and a convergence roadmap with representation-layer
  prerequisites.
- [Toolchain, frontend, LSP & bytecode loading review](toolchain-and-frontend-architecture-review.md):
  read-only architectural review at `e6f933387` covering `.kbc`/`.kapp` size
  and loading latency (platform image dissection & 12-pass load breakdown),
  incremental builds and `kg compile` (`sessions.bin`, `LibraryUnit`, cache order),
  compiler frontend bottlenecks (`kagari-hir`/`kagari-sema`/`elaborate`),
  `kagari-analyzer` LSP reactivity (100k–300k LOC keystroke trace), and a
  prioritized P0/P1 remediation roadmap.
- [Ecosystem, safety, concurrency, ergonomics & platform review](ecosystem-and-quality-architecture-review.md):
  read-only architectural review at `e6f933387` covering `unsafe` soundness and
  Miri/fuzzer/CI blind spots, async and multi-actor scalability (1,000 tasks /
  1,000 actors), workspace build coupling and test bloat (458K LOC), language
  and standard library ergonomics, browser WASM and cross-platform parity, and
  tooling/observability alignment with `NA00`–`NA09`.

## Active and queued work

Start with the [implementation order](implementation-roadmap.md#implementation-order).
It gives the next step and the sequence across projects. The links below
are organized by topic. Phase names in individual designs identify local
work and acceptance criteria.

- [HIR acceptance and follow-ups](implementation-roadmap.md#hir-storage-and-attribute-refactor):
  HR00–HR08 implementation is complete on owned ID-linked tables; required acceptance remains
  open. The [HIR guide](architecture/hir.md#editor-query-views-and-indexes) owns analyzer query
  views, demand-built indexes and the compiler/lint boundary. The arena/reference migration
  is withdrawn. [New analysis requests](architecture/hir.md#query-work-reuse-and-publication)
  prepare source and check the requested stages afresh; retained immutable results remain queryable.
- [Native frontend boundary contracts](native-model-design.md#9-frontend-and-linking-boundary-remediation):
  phases 1–3 are implemented. Structured and parsed declarations use common binding-free HIR and
  checking; ordinary Script bodies replace dedicated default recipes, and Native implementations
  are matched at linking. The [roadmap](implementation-roadmap.md#native-model-replacement) tracks
  remaining failures and CI acceptance separately from deferred provider/prebuild/publication work.
  9G removes script reference wrappers without replacing them; checked direct Host access and Opaque
  loans remain. New field execution and reflection are not implied.

- [Compact Runtime architecture](architecture/runtime.md), [call walkthrough](architecture/runtime/calls.md)
  and [publication](architecture/runtime/reload.md) describe the single linked program
  and actor execution model. [Runtime follow-ups](implementation-roadmap.md#compact-runtime-follow-ups)
  track remaining capability and CI work.

- [Value layout and allocation](implementation-roadmap.md#value-layout-and-allocation)
  cover existing enums and tuples in steps 24–26. The [layout design](value-layout-design.md#delivery-sequence)
  records the direct payload and call controls. The [VL5 measurements](value-layout-design.md#vl5-explicit-value-structs)
  cover immutable records, real collections and application workloads.

- [Actor heap and GC](spec/runtime.md#gc-heap) owns the current heap and traced
  storage contract. [Collector characterization](implementation-roadmap.md#gc-library-redesign)
  owns remaining performance work and distinguishes the historical collector.

- [Async Runtime CI acceptance](implementation-roadmap.md#async-blocks-structured-concurrency-and-runtime-api):
  async blocks, structured pair composition and the typed Runtime facade are
  implemented with focused local acceptance. Current contracts are in the
  [embedding guide](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits),
  [async execution](async-execution-design.md) and [task scopes](host-task-scope-design.md).
  Complete workspace/feature/backend/platform acceptance remains pending CI.

- [Compilation latency follow-up](implementation-roadmap.md#fast-compilation-and-eager-startup):
  the source-preparation implementation is closed with the 500 ms compile/load
  goal explicitly unmet. Further frontend preparation work is deferred; the
  [measurements](performance-baseline.md#direct-source-preparation-2026-10-21)
  retain the evidence and limits. Full incremental compilation stays separate.
- [Compilation cancellation polling](implementation-roadmap.md#compilation-cancellation-polling):
  coarse syntax checkpoints and a unified parser entrypoint are implemented and
  locally validated. Architecture owns the contracts; measurements retain noise
  and response limitations. Complete workspace/backend validation remains CI-only.
- [Program-owned generic instance scheduling](implementation-roadmap.md#program-owned-generic-instance-worklist):
  R7-01 through R7-04 are implemented and locally accepted. Retained module state
  and delta extraction replace whole-module regeneration, preserving shared bodies
  and update coverage. [Measurements](performance-baseline.md#program-owned-instance-scheduling-2026-10-26)
  record eliminated repeated work and timing/memory limits; complete CI is pending.
- [Bounded analysis and MIR compaction acceptance](implementation-roadmap.md#bounded-analysis-and-mir-compaction):
  R16-R18 implementation and selected local acceptance are complete. Full CI remains
  pending; [measurements](performance-baseline.md#bounded-analysis-and-mir-compaction-2026-10-21)
  retain scale improvements, tiny-input setup regressions and current SDK timings.
  This does not close the separate CS/BO/IP latency gaps.
- [Runtime storage, parking and version identity acceptance](implementation-roadmap.md#runtime-storage-parking-and-version-identity):
  RL01-RL03 are implemented and locally accepted; full CI remains pending.
  Measurements support scalar-only coloring, one-transition graph proofs and
  payload-independent version identity. Installation authority remains distinct from
  declaration names; R13 type-only code retention requires separately scoped work.
- [Interpreter remediation checklist](interpreter-remediation-checklist.md):
  the `be1b772cb` evidence for the pure interpreter's gap to Lua and items
  IE01–IE18 for dispatch, the call/frame protocol, codegen and runtime
  re-checks. Its first step (IE01, IE12, IE04, IE03) was implemented on
  2026-12-09; the other items wait on decisions D2–D5 or on their owners.
  Adopted items move to their plan owners and the file is removed.
- [Interpreter performance](interpreter-performance-plan.md) owns
  the [IP20 VM data production findings](interpreter-performance-plan.md#ip20-vm-data-production)
  behind the BX03.2 hold.
  IP08-IP12 cover attribution, internal calls, instruction/operand decisions
  and bounded collection transactions. IP09/IP10 changes passed scoped local
  gates; IP11 candidates were rejected by their performance gates. IP12
  execution/setup/size gates passed; lifecycle collection timing acceptance
  remains outstanding. IP13 implements the checklist's dispatch and call items;
  its first checkpoint measured `calls` 0.43 and `fibonacci` 0.46 of
  `be1b772cb`, with decisions D2–D5 open. IP01-IP07 completed local
  acceptance; preserve their call/window foundations. The roadmap owns activation,
  pending CI and the unmet pure-interpreter Lua-parity objective.
- [Bytecode optimization](bytecode-optimization-plan.md): independently prioritized
  BO01-BO04 cover unified typed slots, direct destinations, predicate branches and
  constant operands. Implementation and phase commits are authorized; BO01 baseline
  and BO02/BO03 implementation are complete; BO04 remains blocked by four lifecycle
  timing gates after its bounded diagnosis/repair. Its acceptance does not
  require the older IP12 lifecycle gate to pass first.
- [Bytecode size and loading performance](bytecode-size-and-loading-plan.md)
  covers package and platform metadata, first and repeated loads, and binary
  reload costs. BL06 leaves small-input loading latency open.
- [Cranelift synchronous execution](cranelift-expansion-plan.md) owns the
  existing opt-in JIT (J01–J05), Windows AOT (J06), synchronous JIT entries
  in scheduled execution (J07) and their native coverage requirements.
- [Native compilation and managed execution](jit-v2-architecture-design.md)
  records the compiler review, proof ownership, ABI, GC and reload experiments. [Historical JIT controls](jit-v2-architecture-design.md#jv07-final-evidence)
  retain their original scope.
- The [JIT execution cost model](native-execution-architecture-design.md#jit-execution-cost-model)
  defines when work can disappear. The [workload plan](native-runtime-workloads-plan.md#jit-performance-priorities)
  prioritizes findings from the [boundary review](jit-boundary-and-publication-tables-design.md)
  and [inlining and ABI review](jit-inlining-escape-and-call-abi-design.md).
- [JIT ABI, universal inlining, and hybrid moving nursery architecture redesign](jit-and-nursery-architecture-redesign.md):
  two-way red-team-hardened (v2) master architecture redesign (`RS-A1`–`RS-A3`,
  `RS-B1`–`RS-B4`, `RS-C0`–`RS-C4`) synthesized from the 4-way AWFY autopsy
  (`9f9559c18`), detailing the three structural walls, five immediate low-level
  leaks, producer-managed Cranelift 0.139 `UserStackMap` + exit-trampoline
  FP-chain native ABI, hardened Fast Native Leaf + BX01 `m.method`, universal
  inlining (with dual-entry reload preservation) + post-inline SSA/`AliasRegionData`
  pipeline, moving-root migration (`RS-C0`), lazy adaptive moving TLAB
  Eden/Survivor nursery (interlocked with incremental Major Mark/Remark) +
  8-consumer compact struct packing, exact per-primitive instruction/GC cost
  proofs, and legacy workaround deletion ledger.
- [Runtime and GC diagnostics and observability plan](runtime-observability-design.md):
  red-team-hardened standalone plan (`OB1`–`OB4`) adding zero-hot-path-cost
  `Runtime::gc_stats()`, `Runtime::set_gc_observer()` and CLI `--gc-trace` /
  `--gc-summary` (with CLI pause histograms), on-demand
  `Runtime::heap_profile(&mut self)`, and non-overlapping
  `Runtime::actor_diagnostics()`.
- [Generational and incremental GC implementation red-team review](gc-implementation-redteam-review.md):
  4-way source-level audit of the landed collector (`d104d5099..932662f43`,
  0 CRITICAL, 6 HIGH, 9 MEDIUM, 3 LOW), recording the `vm::jit::reserve`
  borrow-provenance fix (`H1`), `gc-stress` ceiling gap (`H2`),
  `literal_collection_due` threshold (`H3`), pacing/sweep cliffs (`H4`–`H6`),
  and verified-clean invariants for follow-up remediation.
- [Check and lint architecture design](check-and-lint-architecture-design.md):
  red-team-hardened standalone plan (`CL1`–`CL5`) unifying streaming
  `kg check` (`correctness`/`unused`) and `kg lint` (6 rule groups), replacing
  `#[tool::allow("...")]` with first-class `#[allow/warn/deny/expect(...)]`
  (excluded from HIR semantic fingerprints), sharing `LintConfig` for
  `Kagari.tools.toml` across CLI and LSP, splitting lint into a 3-pass pipeline
  (`syntax`/`body`/batch `package`), and adding hardened `Fix` / `kg lint --fix`
  and SARIF output.
- [Compile-time reflection](reflection-architecture-design.md#compile-time-reflection)
  proposes a frontend-only Rust SDK for declaration metadata, on-demand
  semantic queries and external generation before normal compilation.
- The deferred [runtime metadata proposal](reflection-architecture-design.md#1-architectural-position--plane-split)
  covers optional `.kbc` metadata, hot reload, Host export enumeration,
  `EnumRoot`, `Runtime::inspect_snapshot` and script `core::reflect::{TypeId, type_name}`.
  RF1–RF3 coordinate with the [downcast plan](interface-downcast-plan.md).

- [LLVM AOT design](llvm-aot-design.md) proposes offline Static and
  Reloadable builds with the managed Runtime, trusted deployment and
  compiler-free hosts. LA00–LA09 own LLVM implementation and acceptance.
  [Script overflow settings](spec/toolchain-tools.md#script-integer-overflow) are shared across backends.
- [Unified native execution architecture](native-execution-architecture-design.md)
  defines the [final native model](native-execution-architecture-design.md#final-architecture)
  and staged migration NA00–NA09. [NA05](native-execution-architecture-design.md#na05-execution-order)
  remains open through [interpreter acceptance](implementation-roadmap.md#execution-performance-and-integration).
  [NA06](native-execution-architecture-design.md#na06-llvm-integration)
  checks existing LLVM consumers of shared contracts. NA07 covers
  synchronous JIT performance, NA08 delivers shared continuations and
  compiled JIT entry and resume, and NA09 requires
  [interpreter and JIT acceptance](native-execution-architecture-design.md#closing-the-plan).
- [Numeric library CI acceptance](implementation-roadmap.md#numeric-standard-library):
  integer policies and bounded f32/f64 utilities/math are installed; the lasting
  contracts are indexed above. Full workspace and feature/backend/platform acceptance
  remains pending CI. The [seeded RNG](spec/builtins.md#deterministic-random-streams)
  belongs to Std rather than this numeric delivery.
- [Application standard library](stdlib-expansion-plan.md#application-standard-library)
  and [draft API index](standard-library-inventory.md#application-api-index)
  cover business rules, files, time, formats, networking, persistence and
  official packages. See the [combined implementation order](implementation-roadmap.md#implementation-order)
  for their placement around the 04–06 baseline.
- [Script collections and concrete Native bindings](implementation-roadmap.md#script-collections-and-concrete-native-bindings):
  **implemented; [performance regressions](performance-baseline.md#sc06-script-collections-windows-x64) remain.** The four
  [Std collections](spec/collection-access.md) use Script over typed GC storage.
  [NC06](implementation-roadmap.md#native-collections-final-acceptance) records
  the earlier Native implementation. The
  [Std expansion plan](stdlib-expansion-plan.md) owns new APIs and benchmark evidence.
- [Explicitly typed collection literals](spec/collection-access.md#construction)
  support empty, element, entry and repeat forms. See the
  [construction measurements](performance-baseline.md#typed-collection-literals-on-windows-x64).
- [Interface type tests and downcast](interface-downcast-plan.md): DC01-DC04 are
  not started; recover concrete values through checked identity and lifetime
  contracts without introducing Any.

- [Documentation website follow-ups](implementation-roadmap.md#language-documentation-website):
  CI/live Pages acceptance, upstream dependency patching and separately scoped
  translations. Build and content maintenance belong in the [site guide](../site/README.md).
- [Browser WASM follow-ups](implementation-roadmap.md#browser-wasm-execution):
  complete CI/platform and live Pages acceptance. Compilation/preparation latency
  remains with the compilation latency follow-up above; release product recipes
  are implemented. Permanent engine reuse and delivery-size optimization remain
  separately scoped. Current source/source-free adapter and Worker contracts belong in
  the [browser guide](../crates/kagari-web/README.md); measured Playground costs and
  exact-product builds belong in the [site guide](../site/README.md).
- [Host API and update follow-ups](implementation-roadmap.md#host-api-and-update-execution):
  installed Program/live Module relative binding is implemented; the
  [embedding contract](spec/embedding-api.md#installed-programs-and-public-paths)
  owns the API and finite generic/layout limits. Remaining preparation/tooling and
  repair linking have separate existing owners.
- [Editor follow-ups](implementation-roadmap.md#toolchain-distribution-and-modes)
  cover remaining edits, host limitations, broader CI and platform acceptance,
  and separately authorized old-repository administration. See the
  [language server architecture](architecture.md#language-server-foundation),
  [editing decisions](lsp-architecture-design.md#2-editing-decisions) and
  [release measurements](performance-baseline.md#interactive-editing-and-shared-diagnostics-on-windows).
- [KBC disassembly CI follow-up](implementation-roadmap.md#kbc-disassembly): the
  [offline command and selection contract](spec/toolchain-tools.md#kbc-disassembly)
  is implemented; full workspace and feature/backend/platform acceptance remains
  pending CI.


- [Script testing](spec/toolchain-tools.md#script-testing) supports private `#[test]`
  functions, root-only test selection, [SDK suites](spec/embedding-api.md#script-test-suites)
  and serial `kg test`. Use [`check --tests` and `lint --tests`](spec/toolchain-tools.md#checking-both-variants)
  to check both variants. See the [implementation sequence](script-testing-design.md#implementation-gates-and-acceptance)
  for current progress, tooling and parallel execution gates.
- [Toolchain distribution and remaining modes](implementation-roadmap.md#toolchain-distribution-and-modes):
  SDK/CLI distribution and the separate REPL proposal; source packages are
  specified above.
- [Compatible reload](spec/module-activation.md#live-installations-and-call-selection)
  preserves existing instances, lazy cells and admitted computations.
  Ordinary calls use the version adopted by the current outer activation.
  [Source edits](spec/embedding-api.md#source-updates) and
  [independent patches](spec/bytecode/patches.md) share
  [publication and retirement](architecture/runtime/reload.md).
  See the [tiered JIT](spec/jit.md#optional-background-compilation),
  [startup and reload measurements](performance-baseline.md#incremental-reload-and-tiered-startup)
  and [remaining costs](implementation-roadmap.md#host-api-and-update-execution).
  [Function-local statics](spec/modules.md#function-local-statics) share
  actor-local cells and initialization rules. Hosts must preserve key
  semantics across changes to hashing or equality.
- [Interactive debugger](debugger-design.md): synchronous waiting on the executing
  host thread, Launch + TCP Attach DAP service, two-tier expression evaluation,
  async tasks as threads and per-function JIT coexistence; not implemented.
- [Interactive REPL](repl-design.md): persistent incremental `kg repl` and
  embeddable host console sharing `SnippetCompiler` with debugger Tier 2
  evaluation; not implemented.
- [Client-side bytecode protection and obfuscation](bytecode-protection-design.md):
  deferred design for host-supplied SDK `ArtifactOpener`/`ArtifactSealer` hooks
  (zero built-in crypto), debug/origin anonymization with offline Symbol Maps,
  reload-safe deterministic symbol renaming, and opt-in MIR obfuscation; not
  implemented.
- [Transient live-ops scripts](transient-script-design.md): queued design
  (`TS01`–`TS05`) for targeted, ephemeral actor data inspection and repair on
  live `SharedProgram` installations via one unified Compact v2 Overlay KBC
  (`KPAT`), opt-in `bypass_visibility`, zero global epoch bump or JIT
  pollution, and deferred `.kmeta` compiler input (`TS05`); not implemented.
- [Continuous verification and automated testing](continuous-verification-design.md)
  covers `CV01`–`CV06`. [Acceptance remains open](continuous-verification-design.md#6-phase-acceptance)
  after local, Linux Docker and local Gitea checks. See
  [fuzz/README.md](../fuzz/README.md) for replay, Miri, Docker soak
  and opt-in reporting commands.
- [C ABI and cross-language FFI](c-abi-and-ffi-design.md): queued design
  (`FFI01`–`FFI06`) for `crates/kagari-capi` (`cdylib` + `staticlib` +
  `cbindgen` `kagari.h`) strictly above the public Rust SDK, opaque handles,
  `KagariVal`/`KagariRoot`/bulk-bytes transport, `CHostObject` callbacks,
  explicit `KagariCompleter` async interop, and priority bindings for C/C++,
  C# (.NET/Unity), Go, and Java (JDK 22+ FFM); not implemented.
- [Host bulk data exchange](host-bulk-data-exchange-design.md) records the
  [fixed numeric array API](spec/embedding-api.md#fixed-numeric-array-loans)
  and [UI replay](host-bulk-data-exchange-design.md#ui-baseline).
  The [BX03 record proposal](host-bulk-data-exchange-design.md#bx03-layout-checked-records)
  remains on hold after the [producer measurements](../benchmarks/README.md#ui-record-production)
  and [IP20](interpreter-performance-plan.md#ip20-vm-data-production).
  External buffers, JIT optimization and C bindings remain separate proposals.
- [Host package compilation](spec/embedding-api.md#package-compilation-cache)
  covers opt-in disk reuse with `Engine::compile_package` and
  [source polling](spec/embedding-api.md#source-updates). For a host built
  without the compiler, see [watching a package](spec/toolchain-tools.md#watching-a-package).
- [Unified native codegen optimization & backend builder abstraction](unified-codegen-abstraction-design.md):
  queued design (`CG01`–`CG05`) consolidating effect/guard-driven native passes
  (`EffectDesc`, `GuardFact`, `PassPipeline`, physical LICM, minimal GC root
  placement, cold outlining) and a structured `BackendBuilder` trait protocol
  in `kagari-codegen` so `kagari-codegen-cranelift`, future `kagari-codegen-llvm`,
  and a fast text-IR `MockBuilder` become thin mechanical translators; not
  implemented.
- [Host integration follow-ups](implementation-roadmap.md#host-integration-follow-ups)
  cover actor data, callback lifetimes and owned resources. See the
  [embedding API](spec/embedding-api.md) for current behavior and
  [Host interop measurements](../benchmarks/README.md#host-interop) for costs.
- [Compiler diagnostics](spec/error-reporting.md#source-tool-diagnostics)
  cover stable codes, source revisions and recovery. See [CLI output](spec/toolchain-tools.md#output-contracts)
  for progress, error limits, products and deterministic JSON reports.
- [Managed builds](spec/toolchain-tools.md#managed-build-products),
  [worker limits](spec/toolchain-tools.md#project-check-workers) and
  [exact build reuse](spec/toolchain-tools.md#exact-build-reuse) cover project
  commands. The [explicit root compiler](spec/toolchain-tools.md#explicit-root-compiler)
  accepts library units and Host contracts. See [local compiler sessions](architecture.md#local-compiler-sessions)
  for checked body and MIR reuse, [integration scenarios](testing.md#incremental-build-and-host-scenarios)
  for testing and [build measurements](../benchmarks/README.md#incremental-builds-and-source-reload)
  for costs.
- [Compiler, MIR & bytecode modernization plan](compiler-mir-modernization-plan.md):
  CM00–CM05 implemented: observation policy, context-aware lowering, pruned SSA,
  bounded memory forwarding, physical layout, typed slot reuse and dense interpreter
  PCs. CM06 measured the integrated interpreter; Lua parity and regression
  investigation remain open.

## Documentation lifecycle

Keep current contracts, reading guides, actionable open findings and bounded
active/queued plans. When implementation completes, move lasting contracts to
their architecture/specification owner and unresolved work to the roadmap or
review, then remove the execution plan. Pending CI alone does not justify retaining
a completed phase ledger. Keep only measurements needed for current decisions,
with their environment, workload and limits.

Git history owns completed plans, command transcripts and superseded measurements.
Use `git log --all -- docs/<name>` to locate their revisions. Do not create an
in-tree archive or depend on another developer's ignored logs and probe files.
