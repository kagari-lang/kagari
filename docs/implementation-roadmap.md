# Kagari Implementation Roadmap

This is the queue for unfinished work and open acceptance. Detailed execution
plans own their finite implementation contracts; current behavior belongs in
[architecture](architecture.md) and [specifications](README.md#language-and-execution-specifications).
Completed phases and command logs belong in Git history, not this queue.

## Implementation order

**Resume the [review before step 20](#review-follow-up-before-20).**
[IP20](interpreter-performance-plan.md#ip20-vm-data-production) found no
record-specific win that passed the VM and JIT controls. Keep the
[BX01 UI replay](host-bulk-data-exchange-design.md#ui-baseline) as the
packed control. [Further Host exchange work](#host-bulk-exchange-order)
remains conditional. Outstanding CI requirements still apply.

[W6](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc)
passed local G0–G6 acceptance ahead of W3 and W5. Validate Windows
x64 DLL execution, the full workspace and the remaining platform,
feature and backend matrix in CI. Keep the [pressure results](native-runtime-workloads-plan.md#limits-large-replacements-and-external-roots)
and [AWFY regressions](native-runtime-workloads-plan.md#awfy-and-other-execution-paths)
as controls when revisiting allocation or tracing.

The [execution cost review](native-runtime-workloads-plan.md#post-gc-integration)
on that collector covered closure reservations, dispatch, Native calls,
array construction, result flow and nested calls. Keep the remaining
[step 24 work](#value-layout-and-allocation) on escaping and erased
values, then remeasure retained storage and page demand at 25–26.
Revisit [general non-leaf expansion](jit-inlining-escape-and-call-abi-design.md#design-required-before-general-non-leaf-expansion)
only with a concrete recovery design. The [AWFY scorecard](native-execution-architecture-design.md#scorecard)
uses `--overflow-checks off` against default HotSpot. It requires ≤1.30×
overall now, ≤1.20× longer term and every case below 2× in both stages.
Use the [Windows baseline](native-runtime-workloads-plan.md#windows-awfy-and-the-redesign-decision)
for this policy. Use the [research protocol](native-runtime-workloads-plan.md#research-protocol-for-the-next-machine)
to establish local W6 costs before selecting a redesign. The earlier
1.738× Mac result is a checked control.
Follow the [individual diagnoses](native-runtime-workloads-plan.md#individual-awfy-diagnoses)
to isolate each cause before changing shared code. Retain Windows and
cross-ABI controls before accepting the full scorecard.

**Use the existing [04 measurements](performance-baseline.md#step-04-on-macos)
to proceed.** [NI07](native-execution-architecture-design.md#ni07-scalar-math) measured installed scalar leaves.
The [05 build profile](scale-audit/d-pipeline.md#step-05--windows-build-only-sample)
located a peak in input verification. [07](#compiler-correctness-and-lifetimes)
shortened that lifetime. The [06 deployment control](scale-audit/j-residency.md#06--source-free-control)
guided [08–10](#deployment-and-runtime-memory) on the same KBC.
[Shared inputs](#inputs-and-supplier-validation), [parallel work](#1315-bound-parallel-work)
and [checked reuse](#1619-reuse-work-across-processes) have focused local
evidence through 19. Full tests and platform coverage remain with CI.
[Explicit value structs](#value-struct-decision) passed local acceptance. Preserve the
unchanged scale inputs and address the [NI07 and 05–19 review findings](#review-follow-up-before-20)
before [20 · 1M integration](#scale-and-sustained-operation).
Keep interleaved library work and later JIT cliffs in their scheduled rows.
Follow the [quick measurement policy](#quick-measurements) in each step.

[NI01–NI06](native-execution-architecture-design.md#standard-library-intrinsics)
passed local acceptance. Use the [same-machine comparison](native-execution-architecture-design.md#same-machine-replay)
and [demo evidence](native-execution-architecture-design.md#external-demos-and-acceptance)
when assessing the next series. Keep [NI08–NI10](native-execution-architecture-design.md#later-intrinsic-work)
in their scheduled phases. Follow up ordinary AOT dispatch for Script
defaults in NI09.
The Mac results describe an earlier revision. They support prioritization.
Measure a current control only when the next decision needs it.

The [everyday library APIs](stdlib-expansion-plan.md#everyday-apis-before-roadmap-step-04)
landed in `64e855c21`. [Application foundations](stdlib/essentials.md) and
[local measurements](stdlib-expansion-plan.md#local-foundation-measurements)
now define the library baseline. Match toolchain, features, providers,
images and fixture inputs within each comparison. Record both revisions.
Use the [complete image check](native-registration.md#regenerate-the-bundled-images)
including `std-log` before comparing providers across machines. The previous
log image carried CRLF anchors for `panic.kgr` and `log.kgr` while the Core
image used LF. Keep application source bytes fixed for these comparisons.
Only [packaged documents](spec/standard-declarations.md#core-image-and-bindings)
normalize physical CRLF at ingestion. On Windows the mixed checkout and
isolated all-LF and all-CRLF library inputs reproduced all eight image/map
pairs. Both `kg check` and the explicit compiler accepted the same CRLF application file.
Keep the cross-platform CI checks for actual platform coverage.

The [pre-04 Compact JIT audit](native-execution-architecture-design.md#compact-jit-coverage-before-04)
closed the synchronous formatting and cold Future gaps locally. Keep the
cliff matrix and required-entry rejection controls. Reuse the
[trait-order and two-root cases](scale-audit/evidence.md) when changing
their owners.

Keep the [partial inlining regression](../crates/kagari/tests/fixtures/embedding/jit/reserved-prefix.kgr)
when changing [call admission](architecture/runtime/calls.md#same-image-machine-calls).
The scalar case reproduced the unframed credit error from `retro-gb`. Reusing
the scheduled edge passed both exits with only entry Scratch, four related
admission controls and the 24-module release smoke locally. Other targets
remain in CI.

Keep the [source-free dense switch case](../crates/kagari/tests/compact_jit/scalar_cfg.rs)
when changing inline scopes. Two callers expanding the same lookup first
reproduced the duplicate column error from `retro-nes`. With one definition
per original switch, all four inlined reads in the x64 JIT dump resolved
to the correct two table addresses. Six focused tests and the 29-module
release smoke passed locally, including VM/JIT diagnostic parity and reload.
The full backend and platform matrix remains in CI.

The [scale audit](scale-audit/README.md) informs steps 04–23. Correct
order-dependent acceptance and reduce serial work before adding workers.
Reuse measurements start in 04. Broader persistence waits for evidence
that a checked answer can be reused safely and profitably.

Read this table top to bottom. Numbered engineering steps retain their
existing references. Named rows place library work in the same schedule.
Codes such as NA05, VL3 and W5 locate designs, workloads or acceptance criteria inside a step.
For example, step 24 uses the VL3 rules for temporary values and the W5
workload to check that a rejected key avoids allocation while an accepted
key retains its identity.

| Steps | Work in default order | Decision or result |
| --- | --- | --- |
| 01–03 | [Import reuse, archive allocation and incremental updates](#incremental-build-follow-ups) | Implemented on main. Keep the measured controls. |
| **Before 04** | [Library distribution](stdlib-expansion-plan.md#cargo-features-and-distribution) and [application foundations](stdlib/essentials.md) | Implemented feature isolation, aligned mutation results, explicit failures, [static format specifiers](stdlib/essentials.md#interpolation-format-specifiers) and an installed log sink. |
| **LSP09 · before 04** | [Built-in library sources and Host exports](lsp-architecture-design.md#58-built-in-standard-library-sources--optional-host-declaration-export) | Implemented locally. The editor embeds library sources, follows optional Host profiles and opens read-only definitions. |
| **D01–D05 · before 04** | [Dependency and codec refresh](#dependency-and-codec-refresh-before-04) | Implemented locally. Semantic keys and executable formats stay stable. Rebuild auxiliary records and caches before measuring 04. |
| **NI01–NI06 · before 04** | [Standard library intrinsics](native-execution-architecture-design.md#standard-library-intrinsics) | Implemented shared installed operations, guarded expansion, checked range moves and Core defaults. Rebuild images before measurement. |
| **CV04-A–C · before 04** | [JIT work and boundary checks](continuous-verification-design.md#metamorphic-jit-checks-cv04) | Run first and warm controls, generated rewrites and structural scans. Keep the reference profile for the workload being compared. |
| 04 | [Build speed and cache reuse](#0406-measure-before-changing-ownership) | Reuse the Mac diagnosis. Collect missing timings alongside the affected changes. |
| NI07 · after 04 | [Scalar library calls](native-execution-architecture-design.md#later-intrinsic-work) | VM and JIT use selected trigonometric leaves. Offline Std retains the Runtime call. |
| 05–06 | [Compiler and deployment memory](#0406-measure-before-changing-ownership) | Measure peak overlap and retained memory on the relevant paths. Reuse compatible products. |
| After 06 | [Files and tools](stdlib/io.md) | Deliver paths, streams, mounted files, CLI input and environment. Run a directory batch without a custom Rust host. |
| After files | [Time and tasks](stdlib/time.md) | Introduce clocks, calendar operations, timers and bounded composition. Reproduce an event at a date boundary using a test clock. |
| After time | [Data formats](stdlib/data.md) | Supply common conversions, JSON, CSV, TOML, INI, binary text codecs and regex. Validate a configuration before publishing it. |
| After formats | [HTTP and SQLite](stdlib/services.md) | Deliver URL and HTTP client support, UUID and parameterized local persistence. Run the integrated import and sync examples. |
| 07 | [Semantic correctness and compiler lifetimes](#compiler-correctness-and-lifetimes) | Resolve the trait-order case and reduce unnecessary intermediate data. |
| Alongside 07–12 | [Networks and drivers](stdlib/services.md#networks-and-drivers) | Add async streams, sockets, TLS, WebSocket, HTTP serving and optional database providers. Keep compiler correctness first. |
| 08–10 | [Verification, installed data and backend preparation](#deployment-and-runtime-memory) | Reduce transient and persistent costs without losing required execution facts. |
| 11–12 | [Input acquisition and supplier validation](#inputs-and-supplier-validation) | Eliminate repeated work within a single build before parallelizing it. |
| Alongside 13–19 | [Utilities](stdlib/packages.md#utilities) | Add archive and compression tools, digests, decimal, statistics, Unicode and collection algorithms. |
| 13–15 | [Parallel compilation](#1315-bound-parallel-work) | Schedule ready work within measured memory and job budgets. |
| 16–19 | [Incremental and separate compilation](#1619-reuse-work-across-processes) | Reuse checked answers, implementations and generated products across processes and roots. |
| VL5 | [Explicit value structs](value-layout-design.md#vl5-explicit-value-structs) | Preserve the compact array and Vec layouts, snapshot rules and whole-value replacement controls. |
| Conditional | [BX03.2–BX03.5 → BX02a → BX02b](#host-bulk-exchange-order) | Require evidence for record registration, scoped external views or persistent handoff separately. |
| **Before 20** | [Review follow-up for NI07 and 05–19](#review-follow-up-before-20) | Restore Compact acceptance, fix retention and reuse regressions, then simplify lowering, scheduling and repeated checks. |
| Alongside 20–30 | [Official packages](stdlib/packages.md#official-packages) | Verify portable consumption of optional packages and tooling in fresh projects and stripped deployments. |
| 20–23 | [1M through 10M and sustained operation](#scale-and-sustained-operation) | Report build, deployment and live-update results at every viable size. |
| 24–26 · NI08 | [Temporary values, persistent storage, strings and GC](#value-layout-and-allocation) | Eliminate temporary compound results at 24, then measure escaping values and retained storage. |
| 27–30 · NI09–NI10 | [Interpreter, synchronous JIT, async JIT and integrated acceptance](#execution-performance-and-integration) | Evaluate reloadable AOT calls alongside 28. Integrate workload and reload evidence at 30. |

This is the default order of work. Hard dependencies are stated at the
owning step. A blocker found at scale returns to the owner of the cost.
For example, if live objects dominate the 1M working set, measure those
objects immediately and use that evidence in 25–26. Keep the failed
scale result open until the same workload passes.

[Independent work and open acceptance](#independent-work-and-open-acceptance)
continue under their own contracts. The sections after that index hold
topic-specific details. Their order in this file carries no priority.

### Application delivery and scale measurements

The [Std plan](stdlib-expansion-plan.md#application-standard-library)
owns dependency boundaries, proposals and acceptance. Its historical SL04a–c
labels locate the path, stream and filesystem portions of **Files and tools**.
They have no relation to the build-speed measurement in step 04.

* **Before 04**, the [library baseline](stdlib-expansion-plan.md#local-foundation-measurements)
  separates installed services from compiled features. Keep its image pairs,
  executable sizes and collection allocation sample for comparison. Leave the
  test runner, schema derivation, literal syntax, disk access and networking
  in their own steps.
* **Every library addition** ships behind its [feature boundary](stdlib-expansion-plan.md#rules-for-library-owners).
  Include supported features in the official `kg` build and run
  [distribution checks](stdlib-expansion-plan.md#distribution-acceptance).
  Measure optional dependency and image costs separately from idle and
  active service memory. Do not activate future libraries for the baseline.
* **Test tooling** can use the existing [assertion contract](spec/failure-semantics.md#explicit-script-failures).
  Follow the [source-owned tests plan](script-testing-design.md#implementation-gates-and-acceptance)
  for selection and analysis isolation. Keep the runner independent
  of the frozen benchmark and later time and service fixtures.
* **After 06**, deliver the next four rows in order. If an application case
  hits the known trait-order bug or another compiler blocker, pull its
  correctness fix forward from 07. Retain the failing case and the frozen
  baseline. Do not delay a known correctness fix for a library release.
* **From 07**, prefer the numbered work when the same owner is needed.
  Later optional packages cannot block 10M acceptance.
  An early driver can ship with an explicit local dependency. Registry
  publication remains with [package delivery](#package-acceptance-and-follow-ups).

Keep the unchanged mixed corpus for comparisons. At each application
checkpoint add a [business case](stdlib-expansion-plan.md#application-acceptance)
to a separate series. On the same candidate revision measure the old
provider selection, the expanded installation without calls, then the
application using it. Separate toolchain work, idle provider cost and live
business data. Compare one package, split source and prebuilt dependencies
where supported. Keep network and disk variability out of compiler timing.
Report unsupported routes and failed sizes. Do not splice these samples
into the original 04–06 series.

## Current baseline

The checked source-to-MIR/bytecode pipeline, source-free loading, explicit native
registration, nominal enums/propagation, runtime-owned roots, pinned reload,
typed host access and host-driven async execution are implemented. Builtin `[T]`
arrays have construction-time fixed length. The [authored language core](../library/core/)
provides 31 language protocols, thirteen ordinary traits, `Option` and `Result` without
stdlib. `Iterable` supplies `iter`; `Iterator` supplies lazy adapters and terminals.
Third-party collections can support direct `for` and `collect` with their own storage.
Native operations require a matching installed provider, not just a declaration.
The interpreter uses compact values and prepared execution/call/layout contracts.
Registration, HIR, specialization and runtime linking share canonical
`DefinitionId` names. Declaration inventories and checked dependency closures
establish membership; the binary codecs still use file-local references. Retained
source snapshots and generation-pinned execution remain separate contracts. See
[definition identity ownership](architecture.md#definition-identity-ownership).
These capabilities are foundations to reuse, not migrations to replay.

## Large project roadmap

**Goal.** Compile and deploy 10 million lines of mixed business code on
one development workstation. A small fix should remain practical while
that program is running. Compare one large package, a split source workspace
and [separately built libraries](#cross-package-build-measurements) on
the same application. Keep a single deployable application per root.
No route should require splits to bypass a compiler or loader quota.

**Architecture.** The [incremental compilation model](incremental-compilation-model.md)
defines one target across CLI, editor and live updates. The implementation
can be scheduled independently. A slower full operation preserves correctness
but cannot close the corresponding incremental performance requirement.
Use the [compiler pipeline audit and remediation](#compiler-pipeline-audit-and-remediation)
for the owner changes and exit conditions. Apply the
[parallel execution plan](#parallel-execution-across-the-pipeline)
within those changes, including cold checks and complete output.

| Obligation still requiring acceptance evidence | Evidence to retain |
| --- | --- |
| Shared semantic decisions | Same results for a cold root, resident editing and restored build state, including stale revisions, errors, repairs and cancellation |
| Bounded local changes in either package layout | Visited declarations, body readers and candidate buckets for a leaf, a signature, a new impl and a new cycle |
| Complete cross-process builds | Validated restoration, partial and stale records, changed output positions, edited dependency and fresh source-free result |
| Live updates | Pending changes across failed checks, old frames and concrete instances, failed publication and successful retry |
| Sustainable performance | Timings below, peak and retained memory, work counts, first blocker and recovery after repeated edits |

**Measure at the owner of each change.** Keep the 04 diagnosis and
capture the missing lifetime evidence in 05 and 06. Use focused samples
during development and the protocol below when claiming a target.
[01–03](#incremental-build-follow-ups) are the starting point.
[Audit findings](#cross-layer-audit-follow-ups) supply constraints for
the steps below. The existing [scale contract](native-execution-architecture-design.md#large-project-acceptance),
[execution scorecard](native-execution-architecture-design.md#scorecard)
and [reload criteria](native-execution-architecture-design.md#hot-reload-acceptance)
still apply.

### Proposed operating targets

**One engineering target per operation and size.** These are acceptance
goals for the [reference workstation](performance-baseline.md#local-stage-isolation)
(Windows x64, i9-12900K, 24 logical CPUs, 64 GiB RAM, local storage).
They do not assert measured support or set any input or resource limit.
Use the [mixed workload](performance-baseline.md#input-and-controls) with the
same source distribution, fixed seeds and one requested application root.
Test single-package and split-package layouts separately at both sizes.
For split builds change a dependency, including all affected producers in
the timing. Report prebuilt supplier scenarios separately.

| End-to-end operation | Statistic | 1M lines | 10M lines |
| --- | --- | ---: | ---: |
| Cold CLI check through complete diagnostics | Median | ≤ 10 s | ≤ 60 s |
| Cold CLI build through verified KAPP on disk | Median | ≤ 30 s | ≤ 180 s |
| Primed fresh CLI check, failing leaf and valid repair timed separately | P95 | ≤ 1 s | ≤ 3 s |
| Primed fresh CLI build after a leaf edit through verified KAPP on disk | P95 | ≤ 2 s | ≤ 5 s |
| Resident leaf edit to first correct type error | P95 | ≤ 100 ms | ≤ 200 ms |
| Resident leaf repair to confirmed clean root | P95 | ≤ 150 ms | ≤ 300 ms |
| Resident local signature edit through complete diagnostics | P95 | ≤ 500 ms | ≤ 1 s |
| Resident SDK compatible leaf edit through publication | P95 | ≤ 200 ms | ≤ 500 ms |
| Peak process-tree memory during either KAPP build | Maximum | ≤ 4 GiB | ≤ 12 GiB |

**Why these numbers.** Cold compilation budgets about 33,000 and 56,000
lines/s respectively. At 10M this requires efficient parallel work and
shared storage. The 12 GiB peak leaves about 1,288 bytes per line for
the entire build. Interaction has a different budget. Growing unrelated
code tenfold should cost little on a resident leaf edit. The two diagnostic
goals budget 250 and 500 ms for the two waits in an error/repair cycle
when each meets its threshold. Time the paired cycle too. Separate P95
values do not establish a P95 for their sum. A fresh process pays extra
for discovery, restoration and output. These are design choices to test.

**Workloads and endpoints.** Start with a valid build. Edit a small private
non-generic helper with fixed callers, changing its result while preserving
its signature, imports and package participation. For diagnostics, alternate
a wrong return type and a valid repair with different contents. For the
signature case, change a helper with two callers, keep membership stable
and check both callers. Include the reverse edit. Measure a public layout
change, blanket impl and large generic expansion separately against a clean
build of the same final input. Report fan-out and duration. Do not claim the
leaf budget for those cases or substitute a no-op for a real edit.

CLI clocks start before process launch and end at exit, including discovery,
dependency work, cache I/O and output replacement. A primed run starts with
only the prior successful revision's local products and no resident worker.
Prime before the erroneous edit for a repair test, run the failing check
and keep its actual cache state. Resident clocks start when a client submits
the file and include queueing and debounce. Check the exact revision, scope,
location and error kind. Completion requires a final answer for the root.
Time initial session creation separately. Measure live publication against
the installed base and report the first call as well. Never charge required
work to an unmeasured follow-up request.

**Evidence.** Record at least five independent cold runs per layout and
size, 20 primed process samples and 100 resident samples per timed edit
class. Use nearest-rank P95. Keep median, P95 where applicable, maximum,
failure count, workload counts and peak memory. A timeout, wrong output,
stale answer or missing completion fails the case. Verify completed products
with source removed and a known result outside the build timer. Check edit
results against a fresh analysis independently. Smaller exploratory samples
locate costs only. Never pool sizes, layouts or operations to claim a pass.

**Target history.** Earlier 10M planning figures paired 5 and 3 minutes
for cold KAPP, 30 and 15 seconds for a primed fresh KAPP, 16 and 12 GiB
for peak build memory, and 500 and 200 ms for publication. The cold and
memory targets retain the tighter figures. The new 5 s build target reflects
repeated AI edits. Publication now has a single tail-latency criterion.
The old pair did not define a percentile. Record later revisions here
with their rationale.

**Separate deployment and offline production.** Their existing 10M planning
ranges remain independent of the compiler feedback budgets.

| Measured operation at 10M | Initial goal | Preferred |
| --- | ---: | ---: |
| Clean source to published reloadable Cranelift AOT bundle, including bytecode production | ≤ 10 min | ≤ 6 min |
| Peak build memory on the full AOT path | ≤ 24 GiB | ≤ 16 GiB |
| Deployment from local artifacts through the first correct result | ≤ 10 s | ≤ 5 s |
| Deployment peak through that result | ≤ 3 GiB | ≤ 2 GiB |
| Installed program working set after warm execution and quiescence | ≤ 1.5 GiB | ≤ 1 GiB |

Track source bytes, functions, concrete instances and Compact words too.
Line count alone cannot distinguish a long expression from many small
functions. Time offline AOT compilation separately from host startup.
An incremental build starts in a new process. A resident edit keeps its
checked predecessor. Never substitute one for the other.

Select and freeze each route's worker policy before acceptance runs.
Use the same release configuration and worker policy for time and memory.
Score the ordinary client defaults. Report tuned settings and the serial
correctness control separately. Start the default dev build with empty
product and compiler caches, then measure real edits with its products.
Forced `--no-incremental` runs isolate costs and cannot prime that route.
Record the filesystem cache state separately. Measure
wall time to completion, including validation, write and publication.
For edits, also report the first call after publication. A change that
only moves work to that call does not establish an end-to-end gain.

Apply the deployment rows separately to a source-free VM and a
reloadable AOT host with fallback, on equivalent checked inputs. Use a
minimal host, one actor, fixed providers and a bounded live workload.
Count the entire process working set, including resident mapped code.
Also report private commit, live Rust allocations, GC heap, retained
generations and mapped pages separately. They overlap. Report peak
concurrent memory across the build process tree, counting shared pages
once where possible. Identify any sampling or sharing limitations.
Freeze the entry mix, live data volume, warmup and sampling window
in 06. Report median and maximum working set over that window without
forcing a working-set trim. Use the maximum for the memory goal. Recheck after repeated reloads. A short
first call alone cannot establish steady-state memory.

### Where the current measurements stop

The [Mac publication and execution results](performance-baseline.md#publication-loading-and-execution)
now reach 1M. The earlier Windows measurements below retain different
provider, workload and revision assumptions.

| Mixed workload at 494,852 lines | Observation | What remains unknown |
| --- | --- | --- |
| [Source runs at `544ef06a1`](performance-baseline.md#rebinding-and-declaration-invalidation) | VM startup 47.89 s, KAPP production 47.97 s. VM process peak 2,429.9 MiB. | The VM run includes installation and updates. KAPP production excludes the subsequent independent verification. Isolate build-only memory and time. |
| VM source stages | Candidate checking 33.10 s, lowering plus baseline 10.94 s. | Separate signature preparation, body checks, solver work, specialization and MIR passes before assuming they parallelize. |
| [Artifact host at `76167f898`](performance-baseline.md#mixed-package-aot-memory) | AOT startup 1.195 s, peak working set 435.54 MiB, 213.21 MiB after the call, 159.84 MiB live Rust heap. | Older reader and a short trace entering only 285 of 28,599 native bodies. Remeasure broader execution, later revisions and offline production. |
| [Resident updates](performance-baseline.md#rebinding-and-declaration-invalidation) | VM file edits took 76.58 ms for a leaf, 87.00 ms for a shared body and 99.30 ms for an addition. The package addition took 324.25 ms, including 220.01 ms of discovery. | Separate provider reads, declaration work and retirement from code generation. Cross-process rebuilds need their own measurements. |

These observations locate pressure points. Do not extrapolate them into
a capacity claim. The [10 million Compact words case](native-execution-architecture-design.md#large-project-acceptance)
exercises a different dimension from 10 million source lines.

### 04–06 Measure before changing ownership

| Step | Work | Decision it enables |
| --- | --- | --- |
| **04 · Build speed and reuse** | Extend the [mixed workload](../scripts/mega_scale.py) with check-only, clean KBC/KAPP, offline AOT, unchanged and edited CLI builds. Time provider setup, parsing, HIR, signatures, traits, constants, bodies, instance planning, MIR passes, verification, serialization, native generation, link and publication separately. | Rank wall time, CPU time, available independent work and worker idle time. Distinguish fixed setup from costs that grow with the program. |
| **05 · Compiler memory** | Capture live allocations and process peaks at stage boundaries and at the actual high-water mark. For the largest allocations identify producer, sharing, last reader and release. Compare check-only, offline export, editor and reloadable SDK lifetimes. | Identify required program facts, temporary scratch and data retained solely for edits or tools. Select the first lifetime change from the peak overlap. |
| **06 · Runtime memory** | Reproduce the [artifact experiment](performance-baseline.md#mixed-package-aot-memory) on current main. Compare VM and AOT on the same KBC, then tiered and eager controls. Sample after read, verification, link, first call, warm execution, reload, retirement and release. | Separate transient verifier and linker costs, installed metadata, mapped code, application state and live old revisions. Count distinct entered bodies and actual backend transfers. |

#### Quick measurements

Use this policy for routine performance work throughout the roadmap.
The [747 selected cases](performance-baseline.md#repeatability-and-scope)
establish the initial diagnosis. Keep unmeasured routes open. Neither a
fresh 04 series nor completion of the old journal gates later work.

1. Start with the specific question. Reuse a compatible sample or an
   existing deterministic control. Skip timing when it cannot change
   the decision. Keep correctness tests and independent oracles.
2. When measurement matters, use the smallest representative input and
   one affected route. Prefer a small reproducer or the 100k mixed case.
   Run once per side for a before/after comparison. Reuse the same input,
   jobs, provider set, cache state and host. Label single samples. Report
   work counts and the actual result alongside time or memory.
3. Stop when the question is answered. Add one targeted case only if
   the effect needs a larger input, the result is ambiguous or a distinct
   boundary is at risk. Keep small timing differences inconclusive. Reserve
   multi-round runs, full matrices and overnight campaigns for an explicit
   request. Report unmeasured scale and routes without extrapolating.

| Owner | First useful observation |
| --- | --- |
| 05 | Trace one build through peak live allocations and last use. Reuse that run for diagnostic stage counts. Keep timing claims separate from profiling. |
| 06 | Load a compatible source-free artifact and measure retained memory through a representative execution window. Split VM and AOT results. |
| 07–12 | Measure the affected check or stage. For Sema, start with candidate visits and body work. For supplier changes, use the shared diamond. |
| 13–15 | Compare serial and one useful parallel setting on the same graph. Count actual runnable work and idle workers. |
| 16–19 | Prime once, edit one dependency and compare the incremental result with an independent forced build. Include both roots when testing shared suppliers. |

**Cache accounting for affected builds.** Compare [exact hits and partial sessions](spec/toolchain-tools.md#exact-build-reuse)
against forced builds on the [four-package control](../benchmarks/README.md#incremental-builds-and-source-reload)
or the relevant mixed project. After an exact miss, `kg build` can recover
selected checked functions from local sessions.
`kg compile --incremental DIR` only reuses exact products today. Track hits,
unsupported records, evictions, validation, IO and avoided work by stage.
Identify which consumers force full upstream replay.

**Isolate the measurements.** The [current worker](scale-audit/d-pipeline.md)
builds, reloads and executes in one process. Keep it as a control.
Measure a build-only process through file publication and a fresh
source-free host through first result. Include disk reads and independent
verification once in the end-to-end total. Separate provider setup from
linking. Record live allocations by owner at the simultaneous peak,
including completed tasks, source snapshots, analysis rows, native
projections and output buffers. Do not add independent high-water marks.

**Adversarial controls.** Use the [trait-order case](scale-audit/evidence.md#trait-assumptions)
and [stale middle pairs](scale-audit/evidence.md#two-applications-sharing-a-diamond)
when changing the corresponding semantics. Use the [cross-layer cost model](scale-audit/architecture.md)
to separate derived counts from measured time and memory.

#### 04 evidence and remaining gaps

**Local checkpoint.** The [Mac baseline](performance-baseline.md#step-04-on-macos)
covers preflight and attribution (04-0/A), all 158 B–D cases per
size through 500k and all three cold layouts at 1M. The shorter
sampling request reduced the remaining repetitions and E/F variations.
The [reproduction commands](performance-baseline.md#reproduce-and-resume)
include a 17-case comparison and the measured selection.
`caffeinate -i uv run python scripts/scale04.py mac04 --jit`
resumes the full matrix with the same series fingerprint. The first outstanding
1M comparison in the original series is the warm split generic edit. The interrupted attempt
was excluded. Further 1M edits, resident and JIT controls, outstanding
job and factor combinations, repeated 500k comparisons and conditional
2M–10M sizing remain unmeasured. No larger capacity failure was observed
because these probes did not run. Windows x64 MSVC AOT remains a
platform prerequisite. No backend port or compiler optimization here.

**04-G local validation.** [747 selected cases](performance-baseline.md#repeatability-and-scope)
passed. The [workspace example](../examples/package-workspace/README.md)
checked and built both members. Its direct i32 entry exited 42 as
[specified](spec/packages.md#cli-entry-and-exit-status), which stops
a shell running with `set -e`. The release SDK example separately
asserted 40, 2 and 42. Six Python resource, recovery and input controls
and 17 targeted Rust tests passed after correcting the inferred-call
fixture. The selection exercises input limits and cancellation, imports,
parallel checks, trait overlap, constants, MIR analysis, specialization,
archive and package verification, incremental rebinding and source-free
libraries. Image consistency for the selected groups, fixture formatting,
structure (1,970 Rust files, zero violations), workspace formatting,
workspace all-target Clippy with warnings denied and diff checks passed.
After integrating `733eb293d`, the SDK first-use reload regression
passed with the instrumented compiler. The performance figures still
describe the earlier measured checkout. Reviewed instrumentation
ownership, imports, visibility, effective size
and test boundaries. No new structure exceptions. Full workspace tests
and exhaustive feature and platform combinations remain CI-only.

**Priorities from the [Mac measurements](performance-baseline.md#where-compilation-spends-time).**
The order below ranks risks and likely impact for this workload. It
does not change step dependencies. Keep 05–06 separate.

1. **Correctness first, then the cost of checking (07).** At 1,366
   traits the reversed order still takes one more refinement round
   and rejects a previously accepted input. Normalize ahead of the
   first comparison and retest both orders under the same expansion
   contract. The main throughput cost is elsewhere. At 500k, 31.87 of
   45.60 s went into body checks, with 13.20 million implementation
   checks. Follow [member enumeration](../crates/kagari-sema/src/typeck/members.rs)
   into [candidate matching](../crates/kagari-sema/src/aggregates/implementations.rs).
   Test use of the existing receiver and trait indexes plus borrowed
   canonical inputs before retaining new answers. Preserve evidence for
   absence, ambiguity, bounds, visibility and search budgets. The
   [overlap loop](../crates/kagari-sema/src/aggregates/implementations/overlap.rs)
   has a separate pair-growth issue. Prune provably disjoint concrete
   heads earlier, keeping wildcard cases. It took only 49 ms on the
   ordinary 500k single input.
2. **Reuse expensive bodies (16, 18).** A 500k leaf edit in a fresh
   game process took 44.65 s despite 1,313 hits. The
   [portable table](../crates/kagari-sema/src/typeck/table/persistent.rs)
   admits a narrow set of expression rows and requires rebinding.
   [Ordinary lowering](../crates/kagari-compiler/src/source/lower/function.rs)
   rebuilds each demanded instance. Increasing retention alone cannot
   capture the missing work. Rank rejected shapes by computation saved
   after decoding. Separate stable body identity from the
   [workspace header digest](../crates/kagari-sema/src/db/semantic_cache.rs)
   only where reads are complete. Reuse after validating those answers,
   rebind current origins and regenerate changed code. Compare against
   unrelated declarations, new impls and changed constants. In
   [rustc 1.85](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/dep_graph/graph.rs#L782-L807)
   promotion depends on prior dependencies being green. Kagari has
   partial read lists and external pairs. Neither supports blanket
   promotion. Preserve fallback for unsupported records. The
   [session writer](../crates/kagari-sema/src/db/persistence.rs)
   re-emitted 2,311 identical records, but encoding took less than
   1 ms. Defer a new store until net savings justify it.
3. **Remove repeated local work and migrate supplier consumers
   (11–12, 17, 19).** Reuse a coherent acquisition parse when limits,
   owners and bytes match. Group physical files by package once in
   [unit verification](../crates/kagari/src/engine/source/units.rs)
   instead of scanning all files per unit. Keep the orphan check.
   Elide a [stable export](../crates/kagari-cli/src/project/store.rs)
   only if destination identity and contents are still established.
   These local changes cannot recover 26.58 s of supplier verification
   per cold 500k game. Separate admitted interfaces from body demand
   and share one checked supplier per graph. Changing a private helper
   missed all five exact keys. Preserve eligible caller checks but
   relink both applications. A viewer-only specialization needs the
   implementation and its private dependencies, while game stays exact.
   Keep external syntax, declaration, dependency and stale-pair rejection
   until the new consumer proves equivalent admission.
4. **Expose independent work before raising jobs (13–15).** The
   original package scheduler had zero ready packages with ten jobs
   at 100k. All 315 files fell into the serial residual. The
   [prepared file queue](../crates/kagari-sema/src/db/views/schedule.rs)
   can now run independent bodies after signatures, imports and constants
   settle, including members of legally cyclic snapshots. Retain one
   concrete-demand owner and distribute independent lowering and MIR
   only after inputs settle. [Go 1.23](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go#L86-L186)
   gives longer bodies priority. Compare that ordering against measured
   scratch overlap under a shared caller budget, with stable IDs,
   deterministic diagnostics, cancellation and ordered publication.
5. **Keep load and execution checks independent (08–10).** At 1M
   verification and linking took 926 and 556 ms before a 1.62 ms
   checksum. At 500k the eager JIT linked for 80 s. Measure decoding
   scratch, installed metadata and optional projections in their own
   phases. Neither a local build hit nor a short call trace licenses
   skipping independent verification, changing roots, dropping fallback
   data or losing pinned generations. The two MIR verification passes
   straddle transformations. Compare unmodified functions before
   considering retained facts. Preserve checks of changed output.

#### Optional extended 04 protocol

Use this section and the [cross-package matrix](#cross-package-build-measurements)
only for an explicitly requested extended study. Routine work follows
[quick measurements](#quick-measurements). The existing runner, generator
and instrumentation are available. Rebuild tools for a new fingerprint
and resume only matching successful samples. Keep the macOS and Windows
series separate.

For a full study, validate the runner and stage observations (04-0/A),
then the requested build, edit and package routes (04-B–D) on a small
control before scaling. Use 04-E/F to investigate parallelism and
duplication. Record the actual scope in 04-G. Keep production decisions
and validation unchanged during measurement. Preserve seed `42`, execution
seed `1234567` and all six business archetypes.

**04-0 · Prove the runner on the actual machine.**

- Record Git revision and measured diff identity, macOS and Mac model,
  native architecture and translation status, available CPU count and
  performance/efficiency core counts where exposed, RAM, free disk, power
  source, memory pressure and swap. Record Rust host and toolchain, Cargo,
  Python, uv, features, profiles, provider selection and actual worker counts.
  Keep the machine on AC and awake for the run when possible. Use only
  process-scoped sleep prevention. No persistent system changes.
- Start with `cargo build --locked --release -p kagari-cli --bin kg`.
  Use the repository release binaries, default CLI features, dev script
  profile and explicit incremental policy for the main series. Record any
  alternate configuration as a separate series. Keep Rust builds and
  input generation outside measured windows. Verify actual CLI options.
- Use [mega_scale.py](../scripts/mega_scale.py) for deterministic mixed
  sources. Set `RUN_ID` to a fresh directory name before the smoke test.
  Extend existing tools with documented commands for one case, a batch
  and resumption. The generator currently
  replaces a case directory. Only generate in disposable, run-owned paths.
  Never regenerate over the saved baseline, a checkpoint or a user's files.

  ```sh
  uv run python scripts/mega_scale.py --generate-only --mode mixed --steps 100k \
    --out-dir "target/scale04/${RUN_ID:?set a fresh run ID}/smoke"
  ```

- Separate generation, CLI build, source-free execution, resident reload
  and optional JIT. The [example](../crates/kagari/examples/mega_scale.rs)
  now builds with stdlib alone. Keep a VM-only executable separate
  from the optional JIT control. Probe JIT with a small native-entry
  witness before timing it. Record unsupported backends explicitly. The
  [Cranelift AOT producer](../crates/kagari-codegen-cranelift/src/lib.rs)
  requires Windows x64 MSVC. Carry offline AOT timing to Windows.
- Test [child resource accounting](../scripts/hot_startup.py) on macOS.
  The former driver called `communicate()` before `wait4`, risking
  a second reap. Give one owner responsibility for draining output,
  cancellation, status and reaping. Check a known successful child with touched
  memory, a nonzero exit, output larger than a pipe and cancellation. Convert
  Darwin `ru_maxrss` from bytes. Label single-process peaks separately
  from simultaneous tree measurements. Report unavailable metrics as such.
- Smoke-test clean, warm and deliberately failed samples, then interrupt
  and resume a batch. Verify prior valid results survive, an incomplete
  sample is retried, and failed outputs cannot become the next warm cache.

**Run ownership and recovery.** Place generated inputs, products, logs and
traces under ignored `target/scale04/<run-id>/`. Save `environment.json`,
a case manifest and an initial `progress.json` before timing. Keep immutable
inputs apart from mutable work copies and cache snapshots. Restore each
paired input at the same path. Fingerprint the actual measured compiler,
generator, fixtures, options, providers and machine configuration. A changed
fingerprint starts a separate series. Keep old evidence readable.

Write one result atomically under `samples/` per attempt, including its
command, inputs, cache state, jobs, timing, counts, result oracle, status
and log paths. Rebuild `progress.json` and `summary.json` from those results
after each attempt. Distinguish pending, running, passed, failed, interrupted,
resource blocked and unsupported. Only a matching validated sample counts
as passed. On restart reconcile interrupted attempts, preserve diagnostics,
restore clean inputs and skip matching successes. Store failure details
under `failures/` and optional profiles under `traces/`. Keep the exact
resume command and current phase visible even if the session ends early.

On cancellation stop and reap only this run's workers. Diagnose stalled
cases using process state and progress evidence. A long-running sample
that is still advancing should finish. Retry transient failures after
addressing their cause. Preserve the first failing stage for
reproducible errors. Check free disk, memory pressure, swap growth and
thermal or power changes between runs and during large samples. Pause
escalation under sustained pressure, mark affected timings separately and
continue smaller independent cases. Reclaim only reproducible scratch
owned by this run. These are experiment controls, never compiler limits.

**04-A · Instrument and validate attribution.** Use one stage vocabulary
across CLI, compiler and backend boundaries. Reuse existing counters.
Keep observation off by default. Collect bounded per-worker aggregates
and merge at stage boundaries. Avoid per-node events, shared hot counters,
global locks and references that extend object lifetimes.

| Boundary | Time and work to separate |
| --- | --- |
| Startup and acquisition | Process startup, provider installation, discovery, reads, content matching, dependency resolution and bytes read |
| Syntax and HIR | Parse and lower, files, modules, declarations and name resolution |
| Sema | Signature assembly, constants, trait candidates and solves, body checks, reused and rebound bodies |
| Instances and MIR | Requested and distinct instances, planning, lowering, verification, optimization passes and analysis rebuilds |
| Products and publication | Emission, encoding, compression, verification, cache validation, reads, writes, linking and publication |
| Native and execution controls | Supported native generation, actual entries and transfers, independent load, provider setup, link and first correct call |

Record end-to-end monotonic wall time, CPU time, inclusive and self time
for nested spans, overlap, worker wait and unattributed time. Never sum
overlapping workers as elapsed time. Label estimates and unavailable
counters. Compare observation off and on with identical inputs and results.
Report overhead. Keep primary timing runs free of tracing, allocation
profiling and competing builds. Use separate diagnostic runs to explain
the timings. Capture the trait-order and stale-pair controls above on the
starting revision before changing compiler instrumentation. Preserve any
known failures as evidence and flag affected comparisons.

**04-B through 04-D · Coverage matrix.** Use the six existing business
archetypes and the seeds above. For each row attempt 100k, 250k, 500k
and 1M after the small controls. Record actual source lines separately
from manifest and generated glue. Preserve single-package results even
if a split layout fails.

| Phase | Required observations at each size |
| --- | --- |
| 04-B | Fresh `kg check`, clean `kg build` KBC and `kg build --app` KAPP. Time builds through publication. Separately verify, link and run the artifacts with sources unavailable. Keep the combined worker and supported native routes as labelled controls. |
| 04-C | Unchanged, isolated leaf, high-fanout body, added declaration and rejected edit. Compare fresh incremental CLI processes with forced builds. Separately run the resident SDK sequence and measure publication plus the next call. |
| 04-D | Compare one package, split sources and explicit library pairs. Use both roots, shared dependency, clean and prebuilt suppliers, warm delivery and each independent edit in the cross-package section. Count repeated upstream work. |

For 04-C preserve the existing ordered SDK sequence of three leaf edits,
`fanout_l0`, `additive_decl` and `invalid_rollback`. The last two patches
inherit earlier edits. Construct isolated CLI edits from the original
source and verify their actual diff. For each edit restore the same primed
cache and input, then alternate incremental and forced order in subsequent
pairs. Check both against an independent clean result for that edited
layout. A forced run with a fresh output and empty caches can supply this
oracle. For rejection check the intended diagnostic, prior valid product,
retained closure and next valid operation where applicable. Report exact
hits, partial reuse, unsupported records, evictions and remaining work.

Validate the actual `main_checksum` value and a wider entry trace. The
generated `main` returns `i64` and [kg](../crates/kagari-cli/src/args.rs)
exits zero for that type. Exit status alone cannot prove parity. Match
observable results across layouts, verify installed inputs independently
and record actual native entries or fallback. Keep compilation, startup,
execution and reload times distinct. Exclude invalid samples from speed
comparisons and retain the reason.

**04-E · Parallel opportunity.** On 100k and 500k compare the same split
graph at 1, 2, 4, 8, 16, 24 jobs up to the available CPU count, including
the machine's actual count once. Use effective settings. Today `kg build --jobs`
on project builds limits concurrent package checks per root. Record ready
packages, critical path, utilization, blocked workers and task duration.
Estimate remaining independent file, body, instance and MIR work from
dependencies. Label inferred concurrency separately from measured speedup.
Do not add workers to the compiler during this study.

**04-F · Complexity and duplication.** At 100k and 500k vary one factor
at a time using the controls above. Include file count, function size,
generic demand, trait candidates, dependency depth, fanout and root count.
Compare totals with distinct operations, candidate scans, repeated checks
and identical records emitted. Confirm suspected growth with an intermediate
size and a source-level explanation. Two timings alone cannot establish
an asymptotic bound. Run the four-package control even if larger graphs
are blocked.

Report the actual sample count. Use medians and ranges only when repeated
trials were requested. Label single observations and incomplete comparisons.
Optional 2M, 5M and 10M runs are capacity probes. Stop that route at the first
blocker. A generated input or a short checksum run cannot establish support.

**04-G · Handoff and acceptance.** Update the existing
[performance baseline](performance-baseline.md) with a separate macOS
section. Record reproducible commands, environment, revision, coverage,
stage and work tables, cache savings, cross-package replay, parallelism,
correctness, observer overhead and limitations. Include a size-by-route
status table. Keep lasting results in tracked docs even when raw logs are
local. Update this roadmap with ranked findings, code locations, evidence,
uncertainty, affected owners and recommendations for 07–19. Separate work
that can be removed, shared, cached or parallelized from required checks.

Run focused tests of changed owners and affected controls, contract checks
for the runner, and the [local implementation gates](../AGENTS.md).
Leave exhaustive matrices to CI. State actual failures and unrun checks.
The final handoff must distinguish completed work, blocked routes and
unattempted cases, identify the first blocker and next concrete action,
and include the exact resume command. Mark only measured scope complete.
Keep Windows AOT and any missing acceptance visible in this roadmap.
Claims of full 04 coverage require the applicable route matrix, validated
results and a supported Windows AOT run.

#### Cross-package build measurements

For routine work, select only the affected route and its correctness
control. The complete comparison below belongs to the optional extended
study. The [input builder](../scripts/scale04_inputs.py) partitions the
same six workloads. Combat and inventory share rules. Game and viewer
use both consumers. Vary fanout and depth separately at fixed business
size. Record actual lines, glue, files, packages, edges and instantiated
bodies. Count shared sources once.

| Build route | What to run | What the comparison measures |
| --- | --- | --- |
| Single package | Build all sources together with `kg build --app`. | Cost of one large compilation. |
| Split source workspace | Build the same logic with package dependencies through `kg build --app`. | Cost of boundaries and available package parallelism. |
| Explicit library units | Produce each `kg compile --kind lib` pair, then build downstream libraries and `kg compile --kind app` roots with [`--extern` and `--dep-unit`](spec/toolchain-tools.md#library-units) and upstream source trees unavailable. | Current reconstruction and rechecking cost. Repeat after 17–19 with the same topology and compiler options. |

Run each scenario in a fresh process with the same effective options,
providers and job budget. Report per-root and combined totals.

- **Clean build.** Time the full graph through verified KAPP output.
  Charge all library producer invocations, serialization, IO, downstream
  work and final linking to the total. Break out process startup and
  frontend and provider setup costs for `kg build` and `kg compile`.
- **Prebuilt libraries.** Start with the upstream pairs and empty local
  caches. Time each consumer, isolating pair reads, syntax reconstruction
  and upstream checks. Repeat with primed caches on identical inputs.
- **Incremental build.** Enable incremental reuse explicitly for each CLI.
  Measure an unchanged rebuild and each edit below against forced builds.
  Include regeneration of affected suppliers. Separate exact delivery
  hits from partial reuse and report the work left in each stage.

Edit a private helper in the shared supplier, a public signature with
its callers, a constant, a generic template and a trait candidate.
Include a leaf edit confined to one consumer and a new specialization
requested only by the second root. Restore the baseline between cases.
Compare each incremental result with an independent clean build of the
same layout. Across layouts compare observable results, diagnostics,
visibility and selected implementations. Package identities can differ.

Report wall time, CPU, concurrent process-tree peak, retained bytes
after each supplier, pair and cache bytes read/written, and packages,
modules, bodies and instances parsed, checked, rebound or regenerated.
Count repeat visits to a shared supplier and show which dependents
actually rebuilt. Record jobs, critical path and output sizes. Run each
application without compiler inputs and check its result. Report blocked
routes and the first failing stage. Unchanged cache hits and small
fixtures alone cannot demonstrate separate compilation at scale.

Run all three routes at 100k, 250k, 500k and 1M. Carry them into the
2M, 5M and 10M studies. Keep the [workspace example](../examples/package-workspace/Kagari.toml)
and [source-removal tests](../crates/kagari-cli/tests/libraries.rs)
as small controls. When a representative application checkout is available,
repeat clean and edited builds on its actual package graph and report it
separately from generated projects. Keep input generation outside the timer.

#### Source reload dependency correction before 04

The first-use regression in Planck-2D was caused by treating the original
executable's imports as the complete scope of every later edit. A Native
exception still rejected direct calls and types. MIR dependencies alone
also missed reverse edges from projected member exports to bindings.
[Source preparation](architecture/runtime/reload.md#preparing-a-change)
now pairs the final emission's direct edges with its candidate. Only
identities from the selected provider images can supplement the installed
directory. Sparse method tables retain the constructor declarations needed
to check receiver ownership. [P4](spec/bytecode/patches.md#authority) keeps
binary patches independent of these source selections.

The [rustc development guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
(live edition, incremental compilation) separates previous dependencies
from the current computation using stable identities. Kagari must also
preserve the running host's provider selection and authorization.

Keep the [SDK first-use case](../crates/kagari/tests/fixtures/sdk/first-use/Kagari.toml)
as a correctness control alongside the 04 workload. Literal edits in
the scale harness do not exercise a first use. Five local fresh-build
comparisons matched resident edits for Native, ordinary and Option calls,
including a previously pruned supplier. Planck-2D passed vortex and
restore. Focused tests covered rejection without publication, reuse,
independent patch authority and retained calls. The full matrix remains
with CI. Leave the measurement sequence and scope of 04 unchanged.

### Compiler correctness and lifetimes

**07 · Local results.** [Both parent orders](scale-audit/b-sema.md#step-07--semantic-checking)
now agree through the 2,049-trait rejection control. Known protocols use
indexed candidates. [Grouped imports](scale-audit/a-frontend.md#step-07-measurement)
share their spelling, including the directive. The [MIR queue](scale-audit/c-mir.md#step-07--input-verification-and-retained-slots)
releases input analysis at verification and uses sparse rows when smaller.
The [one-shot handoff](scale-audit/d-pipeline.md#step-07--one-shot-handoff)
reduced peak requests from 467.72 to 421.59 MiB on the 05 input.
Keep ordinary SDK borrowers, recursive limits, ordered verification and
the small intrinsic bridge vector. Separate probes used independent
changes on the baseline. No integrated throughput estimate follows.
Inherited-call tests moved into their own module. A combined SDK test
initially saw a stale ImportDirective in cached test artifacts (E0609).
Rebuilding the HIR and Sema test artifacts resolved it. Focused HIR,
Sema, analyzer, MIR and SDK controls passed along with structure,
formatting, workspace Clippy and diff checks. Full tests remain in CI.

For future scale checks retain conflict, cycle and recursive expansion
controls alongside [the original trait witness](scale-audit/evidence.md#trait-assumptions).
Watch large wildcard buckets, dense live rows and overlap with editor
views. Preserve the global update check and ordered diagnostics.

### Deployment and Runtime memory

Keep the [five-limit sequence](native-execution-architecture-design.md#compact-verifier-storage-after-hot-reload)
and the same source-free artifact controls when extending coverage in 20.

- **08.** [Shared dispatch and stream measurements](scale-audit/i-verifier.md#08--shared-operands-dispatch-and-canonical-streams)
  cover both fingerprint domains and remove the expanded-operand debit.
  [Suspension, forward state and Watch](scale-audit/i-verifier.md#08--forward-state-suspension-and-watch-replay)
  now use bounded work and the ordinary root solver shares the backward
  pass machinery. All four threshold pairs passed.
- **09.** [Exact span runs, sparse access sites and shared root maps](scale-audit/j-residency.md#09--installed-metadata)
  reduced the VM's installed heap by 7.02 MiB in the 06 control. Every
  key and frame access matched the original. Actor storage stays local.
- **10.** [Right-sized SSA retention](scale-audit/k-backends.md#10--native-preparation-and-fallback)
  removed 15.36 MiB of spare capacity on the 06 input. Delaying projection
  would retain at least 36.76 MiB of inputs versus 36.38 MiB projected.
  Native returns and traps still consume prepared records.

In the earlier 500k profile, decoded instructions and verified flow accounted for 164.64
and 79.03 MiB during artifact loading. After execution PC origins alone
held 37.77 MiB. [HotSpot JDK 17](https://github.com/openjdk/jdk17u/blob/master/src/hotspot/share/oops/method.hpp)
encodes bytecode index and line deltas. Kagari must recover exact source
ranges and keep distinct instruction identities. Compare the full mapping
before and after compression. A low native entry count alone cannot prove
that metadata is unused.

### Inputs and supplier validation

**11 · Share coherent input capture.** [One acquisition, independent roots](scale-audit/h-inputs.md#11--one-acquisition-independent-roots)
shares each exact selection in a stable view. Three roots now parse four
documents instead of eight. Editor additions use one atomic batch, and
single SDK edits consume the replacement allowance lazily. Keep
independent capture on mutable inputs. Uncertain event coverage still
requires full acquisition. Preserve separate diagnostics for failed edits,
ambiguous children and closed overlays.

**12 · Remove repeated supplier work.** [Owner groups and exact replay](scale-audit/g-libraries.md#12--physical-ownership-and-exact-replay)
keep the pair format, verify declared physical coverage and share
canonical parses. The four-supplier control removed 220 unrelated owner
probes and four duplicate parses. [Shared package projections](scale-audit/g-libraries.md#g3--12--package-projections-share-immutable-alias-tables)
retain 64 keys across 256 importers of 64 defaults. Explicit acquisition
budgets and graph checks remain. The [19 control](scale-audit/g-libraries.md#step-19--shared-diamond) includes external units after the 17 format change.

### 13–15 Bound parallel work

[The shared worker and module controls](scale-audit/e-parallel.md#steps-1314--module-workers)
cover 13–14. Previously the Core/Alloc cycle left 315 modules serial.
The intermediate component scheduler reduced the observed dispatch
interval from 1.467 s to 0.474 s at four jobs with identical KAPP bytes.
[Project workers](spec/toolchain-tools.md#project-check-workers) now
claim [prepared files](../crates/kagari-sema/src/db/views/schedule.rs)
directly. The caller counts against the job limit and nested batches
drain on that worker. SDK callers keep the serial default. Retain the
wider job sweep for the extended study.

[Step 15](scale-audit/e-parallel.md#step-15--ordered-work-after-instance-admission)
shares the allowance across MIR and offline code generation. Independent
functions can now run across modules. Each verification or object worker
holds at most one unpublished result. Windows serial and
four-job outputs matched including the DLL. The earlier preparation
peak remains. See [the object handoff](scale-audit/k-backends.md#step-15--offline-handoff).

[Rust's parallel compiler experiment](https://blog.rust-lang.org/2023/11/09/parallel-rustc/)
coordinates nested jobs and reports higher peak memory under concurrency.
[Go's compiler](https://go.dev/src/cmd/compile/internal/gc/compile.go)
prioritizes long functions to reduce the tail. Kagari should test that
ordering against scratch overlap. Use exploratory runs to choose a default
within the memory goal, then [score it independently](#proposed-operating-targets).
Retain explicit Host control.

### 16–19 Reuse work across processes

Use the 04 cache evidence, 07 handoff and 12 supplier controls.
Keep external admission independent of local cache ownership.
Use the [cross-package measurements](#cross-package-build-measurements)
to choose the implementation and judge its net cost.

#### Library units and reuse

**Current boundary.** A [library unit](spec/artifacts.md#compiler-inputs)
pairs `unit.kmeta` with `unit.kimpl`. The external [reader](../crates/kagari/src/engine/source/units/syntax.rs)
reconstructs syntax and [checks the supplied libraries](../crates/kagari/src/engine/source/units.rs)
against the consumer environment. Metadata alone cannot satisfy
`--extern`. The [interface digest](../crates/kagari/src/engine/source/units/wire.rs)
can stay stable across an ordinary helper edit while the complete pair
and transitive input keys change. Do not use a hash of the whole
`.kmeta` file as the interface identity.

**Ownership.** [Checked admission](spec/artifacts.md#checked-library-admission) distinguishes retained producers from external pairs.

| Product | Owner and intended use |
| --- | --- |
| `.kmeta` | The producer projects checked declarations under stable package and definition identities. Sema consumes public names and re-exports, signatures, types, traits and implementation candidates, bounds, constants, dependency edges and interface fingerprints. Keep private dependencies resolvable without exposing private names. |
| `.kimpl` | The compiler indexes relocatable checked implementations by owner. Read the bodies required for specialization, constant evaluation, inlining or code generation, including private helpers. Preserve origins and symbolic dependencies. An ordinary call can use a symbol only when the final link supplies matching code. |
| [Local sessions](architecture.md#local-compiler-sessions) | The build driver owns disposable checked bodies and any future AOT records. A missing or evicted record triggers recomputation. A required external input that is absent or invalid fails the build. |
| KBC, KAPP and AOT | The linker resolves current demands. Runtime verifies executable inputs and installed providers independently. Compiler records carry no installation or reload authority. |

**16 · Invalidation.** [Ordered answers](scale-audit/f-incremental.md#step-16--recheck-ordinary-direct-calls-independently)
now preserve eligible direct calls on unrelated declaration edits.
[Rebound body records](scale-audit/f-incremental.md#step-16--persist-ordinary-control-flow)
raised leaf-edit hits from 266 to 3,324 of 4,828 script bodies at the cost
of 8.3 MB additional reads. Trait and protocol lookups retain the wide
workspace guard. The SDK and query controls exercised changed signatures,
constants, aliases, candidates, new demands and shifted origins.

Keep live compatibility checks at publication. Retain conservative
workspace invalidation for query families without complete answers.
Further precision requires separate dependencies for missing names,
candidate sets, constants, specialization demand and inline reads.
A reused check must still rebind locations and regenerate affected code.

For example, changing the body of `rules.damage` requires new code and
a new linked product. Combat can reuse a checked ordinary call if its
observed interface still matches. A caller that inlined the formula
must regenerate that code. Inventory can retain unrelated results.
Changing a signature or trait candidate reopens affected lookups even
if the consumer source is byte-identical.

**17 · Checked interfaces and on-demand implementations.** [Producer reuse](scale-audit/g-libraries.md#step-17--checked-suppliers)
binds checked declarations and typed bodies into a fresh catalog.
The SDK shared a supplier through a middle library and a second root,
closing distinct private generic demands. External pairs still require
full admission on compilation. The wire split moves ordinary symbolic
dependencies to implementation records. Rebuild disposable pairs.

Keep [the stale-pair control](scale-audit/evidence.md#two-applications-sharing-a-diamond).
A matching digest alone cannot admit an external declaration or
authorize another provider.

**18 · Persistent records and generated code.** [Frame admission](scale-audit/f-incremental.md#step-18--ownership-and-selection)
releases owned CLI input buffers, avoids shadowed payloads and skips
excluded writes before recording reads. Keep independent generation seals
and atomic publication. The dense leaf trial gave little reason to add an index.
[Isolating scalar replay](scale-audit/f-incremental.md#isolating-scalar-replay)
showed no clear net benefit. Ordinary lowering now owns operand order,
source spans, concrete demands and full adapter parent identity.
The Windows object trial exercised linking with zero relocations.
Persistent native code and Compact fragments remain deferred pending
safe rebinding, dependency proofs and measured net savings.

**19 · Separate compilation.** [Two independent applications](scale-audit/g-libraries.md#step-19--shared-diamond)
now share checked suppliers within an acquisition. The local split
98,755-line control avoided 4,820 body checks, with a 26.8 MiB increase
in peak working set. Both KAPP files matched separate forced builds.
A private helper change produced 43 instead of 23 for both external
roots after stale middle pairs were rejected. External files still cost
full admission on misses. Each root plans concrete instances, linkage
and publication independently.

Local checks through 19 covered focused owner tests, negative inputs,
source removal, fresh versus reused products, serial versus parallel
outputs, ordered errors and cancellation. The SDK multi-root test first
used a standalone manifest, leaving no selectable siblings. Declaring
the workspace fixed the setup. The tiny probe's initial forced label
hit the cache. The corrected control requires three actual supplier
checks per root with caching disabled. Structure, formatting, workspace
Clippy and diff checks passed locally. Full workspace tests,
feature and platform matrices, the complete 04 study and scale steps
20–22 have no new acceptance claim here.

[Rust incremental queries](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
propagate changed answers. [ThinLTO](https://clang.llvm.org/docs/ThinLTO.html)
combines module summaries before backend work. Kagari also needs explicit
provider identity, source rebinding and current root demand. Keep these
inputs in the compiler boundary.

### Review follow-up before 20

**Five batches locally verified.** The [review at `345e23c87`](scale-audit/ni07-through-19.md)
records the evidence and [small reproductions](scale-audit/ni07-through-19.md#reproducing-the-controls).
Work through these five batches in order under the original phase owners.
Use [quick measurements](#quick-measurements). Record the result or the
reason for retaining a design here before starting 1M integration.

1. **Restore verification and bound retained JIT data · 08, 10, NI07.**
   **Locally verified.** The 617-word conditional
   went from a verification work limit to admission with the same 72,448
   units. Leader discovery, state transfer and predecessor analyses visit
   a shared destination once. Both ordered arms and incoming counts remain.
   The [verifier controls](../crates/kagari-bytecode/src/verify/tests/control.rs)
   cover the live window, condition type, a genuine join and Watch fallback.
   Rewritten source-free calls exercise taken and untaken arms in VM and JIT.

   [Switch projection](../crates/kagari-bytecode/src/native/jit.rs)
   keeps the checked reservation and shrinks once after emission. For 8,
   64 and 512 consecutive keys the three emitted blocks retained 3 slots
   each, down from 10, 66 and 514. At 72 B per slot the largest case
   released 36,792 B of vector capacity. With keys spaced by two, all
   514 blocks remained. Growing on emission instead peaked at 4 slots
   for the folded case but 1,024 for the unfolded case, versus 514 for
   both with preallocation. These are vector capacities only. The
   [regression](../crates/kagari-bytecode/src/evidence/tests/jit_projection/switches.rs)
   checks the selected values without requiring exact allocator rounding.

   [NI07](native-execution-architecture-design.md#ni07-scalar-math) now
   requires image output for a process address. Installed provider and
   width checks remain. Run `cargo run --locked -p kagari-bench --example intrinsics --features jit-dump -- 9`.
   On first and warm calls, VM and JIT `sinval_lib` recorded zero helpers,
   general Native calls and leaf bridges. The `powival_lib` control made
   nine general calls in both engines and nine helpers only in JIT.
   Offline Cranelift AOT made nine helper and nine general calls for
   each operation. All leaf bridge counts were zero.

   Windows x64, i9-12900K, Rust 1.100.1 MSVC, workspace test and dev
   profiles, default Cargo parallelism, warm build cache, fresh products
   and one AOT worker. Focused bytecode, Cranelift and `jit-entry-counts,stdlib`
   integration checks passed, including residual Switch edges, loops,
   roots, suspension and VL5 snapshots across calls and publication.
   No timing or RSS claim. Full workspace tests and platform coverage
   remain with CI.
2. **Share inputs and checked suppliers · 11–12, 16–19.**
   **Locally verified.** A live supplier skipped the second application's
   checking and saving. Its next process had only the application's MIR.
   [Package histories](architecture.md#local-compiler-sessions) now outlive
   the first consumer. Like the Rust query model linked there, candidates
   need current answers. Kagari additionally scopes them to selected
   dependencies, providers and settings. Each root keeps its own delivery,
   visibility, locations and instance planning.

   Repeated the two-root control with 128 ordinary rules functions
   with fresh stores, four script jobs and `KAGARI_OBSERVE`. Editing only
   viewer after game + viewer went from 129 checks and zero hits to one
   check and 128 hits, matching viewer alone. Both had 128 MIR hits.
   Reversing the selection with an exact first-root hit also gave 1/128.
   KAPP bytes matched forced builds, including after a supplier body edit.
   Changing the supplier result to Bool gave byte-identical E0229 and
   E0219 reports. Building rules itself first also preserved its records.

   The edited joint route read 5,936 → 26,132 payload bytes, plus the
   same amounts again under the writer lock. Session writes including
   headers fell from 32,122 to 12,226 B. The solo route read 26,050 →
   26,132 B and wrote 52,236 → 12,226 B. The first joint build still
   reads 20,155 B for the second root before confirming live reuse.
   Both adjacent and nonadjacent roots shared the same 4,004 B document
   directly. Acquisition parses stayed at three and four respectively.
   Adding a private package with 64 inline children left four packages
   in the supplier evidence. File-only production skipped all eight
   detachments across the four-library star and chain.

   [External admission](architecture.md#checked-packages-across-roots)
   visited 111 and 114 full module inputs in the final star and chain
   samples, down from one per reached member (264 and 270). The chain
   count depends on supplier order. Reachability visits, 473 body checks
   and four physical owner probes per shape remained. Both apps returned
   4. A stale transitive pair, an undeclared child and altered declarations
   failed independently. Focused source, package, Sema, SDK, CLI publication,
   cleanup and generic-demand checks passed. The mixed-delivery control now
   checks the current B1 package mismatch and edits the pinned specialization.

   Single diagnostic comparisons on Windows x64, i9-12900K, Rust 1.100.1
   MSVC, default Cargo jobs and features, workspace dev tools, one compiler
   worker, warm compiler builds and uncontrolled OS cache. No elapsed-time,
   total allocation or large-project claim. Full tests and platform
   coverage remain with CI.
3. **Decide which incremental work to remove · 16, 18.**
   **Locally verified.** Following [rustc's selective persistence and ordered
   validation](architecture.md#local-compiler-sessions) at `5f4effd5795`,
   keep reusable checked results with Sema. Its partial read lists still
   require conservative workspace keys outside the direct-call subset.
   The codec rules out [unsupported headers](../crates/kagari-sema/src/typeck/table/persistent.rs#L163)
   before recording. Eligible old results still get a lookup before the
   retention test. Recording runs outside the lock and insertion checks
   the current ceiling under it.

   In the [isolated comparison](scale-audit/f-incremental.md#isolating-scalar-replay)
   the package histories matched byte for byte. Reconstructing all
   4,209 nested-call recipes skipped 4,095 Builder invocations on the
   edit, saved about 1 ms in summed lowering spans and added 980,234
   written bytes. Cold lowering took 91.48 vs 53.49 ms. The ordinary
   leaf skipped 201 of 5,759 Builders. Neither warm process difference
   establishes a speedup. Removed the second lowering path, its record
   format, API, counters and CLI delivery-local history. SDK callers
   retain root-local checked bodies for owners without package scopes.
   A new seal domain invalidates old optional frames. Executable formats
   and the ordinary call, span, instance and verification paths stay intact.

   On the same release setup, replace each nested module with 128 public
   async functions returning distinct i32 literals and a synchronous
   identity `step0`. Keep the same entry edit. At one and four workers
   recorder starts fell from 1,033 to 9 cold and 1,025 to 1 after editing.
   Eight ordinary bodies still rebound. In the nested edit the ceiling
   excluded three starts at one worker and zero at four. Both workloads
   produced identical session files and KBC across worker counts. The
   leaf edit kept 3,324 hits and 1,504 checks, starting 1,071 recorders.
   All three matched forced builds and the old product at the same path.
   The shared viewer still checked one body and rebound 128 after joint,
   solo and exact-first builds. Edited KAPP bytes matched forced delivery.

   Focused Sema, SDK, compiler, evaluation order, CLI publication, trap
   location and cleanup tests passed. Structure, formatting, workspace
   Clippy and diff checks passed. Final correctness probes overlapped
   other builds and supply no timing comparison. Full tests and platform
   matrices remain with CI.
4. **Simplify scheduling and trait checks · 07, 13–15.**
   **Locally verified.** The [file queue and MIR controls](scale-audit/e-parallel.md#prepared-files-and-function-distribution)
   support removing the second package graph after signature, import
   and constant preparation. In the eight-package chain, 59 prepared
   files could start immediately, up from 18. Keep semantic dependency
   resolution, supplier failure, staged publication and ordered diagnostics.

   As in [Go 1.23](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go#L108-L186),
   admit identities before distributing functions. Kagari claims in
   module and function order so an earlier failure is already in flight.
   Share immutable layout indexes only while active. Join function passes
   before ordered module verification under the same job allowance.
   Adding one unused function in a sibling no longer reduces participation
   from four workers to two. More active functions can increase concurrent
   scratch. Keep the job limit and the serial developer trace. No elapsed
   time or process memory claim.

   [Local trait admission](scale-audit/b-sema.md#authored-implementation-pairs)
   combines [rustc 1.85's receiver and blanket grouping](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L167)
   with a first-argument index for closed receivers. The 4,097 disjoint
   tags added zero local pair comparisons, down from 8,390,656. Keep
   unknowns, projection uncertainty, shared binder checks and independent
   external admission. Zero-argument traits omit the unused input bucket.

   Serial and four-job products and supplier diagnostics matched.
   Focused checks covered cache selection, prechecked cycles, cancellation
   before publication and retry, worker panic and first error, trait
   bounds and malformed shapes, Host callbacks and update evidence.
   Structure, formatting, workspace Clippy and diff checks passed.
   Full tests, wider job sweeps and platform coverage remain with CI.
5. **Reuse final facts across layers · 05–10, 15, NI07.**
   **Locally verified.** The review identified four handoffs. Batch 1
   already covered NI07 output authority and first and warm math dispatch.

   - [HIR](scale-audit/a-frontend.md#step-07-measurement) observes Type
     members during resolution. The 64-module chain took 128 member
     lookups instead of 2,144 in the final solve. Different exclusions,
     virtual roots and earlier relative roots retain independent reads.
   - [MIR](scale-audit/c-mir.md#step-07--input-verification-and-retained-slots)
     moves final local sets into link verification. The 256-module case
     built 512 sets instead of 768 with the same incremental heap peak.
     Original checks, visibility, Host authority, global update evidence
     and unoptimized first-error order remain independent.
   - [Root maps](scale-audit/j-residency.md#09--installed-metadata)
     share by full equality as each body finishes. The 4,096-map equal
     control peaked at two maps. All-distinct offline maps add hashing
     and a temporary set without saving space. Retain the batch scope
     and independently derive different physical banks.
   - [Offline lowering](scale-audit/k-backends.md#final-poll-sites)
     dropped both poll trees. A prologue flag costs one byte per slot
     at handoff. The sparse control saved 100 KiB of peak Rust heap
     with identical COFF bytes. The public graph handoff now yields
     sparse body and flag pairs. Both backends read exact origins from
     the working body. No portable record or Runtime ABI changed.

   [LLVM 18.1.8 analysis invalidation](https://releases.llvm.org/18.1.8/docs/NewPassManager.html#implementing-analysis-invalidation)
   ties reuse to preserved IR. Kagari borrows the original analysis only
   until a splice commits, then rederives after each changed candidate.
   The [rustc type interner](https://rustc-dev-guide.rust-lang.org/ty.html)
   shares equal values within a compiler context. Kagari limits map
   sharing to a verified batch, leaving usage with its individual body.
   No persistent cache or cross-installation authority follows.

   Single diagnostic samples against `d4cba2e4f` on Windows x64,
   i9-12900K, Rust 1.100.1 MSVC, workspace test profile, default Cargo
   jobs, reused build cache and fresh inputs. Use scoped `cargo test
   --locked --lib` with one test thread and the linked controls.
   Enable Cranelift cancellation for the object probe. Heap measurements
   track requested live allocations via System and exclude compiler
   build cost. The controls establish no application speedup.

   Focused checks covered failed-prefix invalidation, ordered first
   failure, transformation budgets, VM and JIT roots across collection,
   Host reentry, reload and traps. Cranelift covered both cancellation
   settings, source-free AOT execution, guarded exports and failed
   publication. LLVM IR retained the taken-edge callback and encoded
   origin for `counted_wide`. External LLVM 22.1.8 emission was unrun.
   Structure, formatting, workspace Clippy and diff checks passed.
   Wider tests and platforms remain with CI.

### Scale and sustained operation

**Step 20 in progress.** The [Windows integration sample](performance-baseline.md#step-20-on-windows)
starts with the unchanged mixed generator and independent source-free
execution for both roots. Keep the [10M targets](#proposed-operating-targets)
separate from measured 1M results. Check [individual function and declaration
limits](#large-functions-and-declaration-limits) independently.

**Eager JIT startup investigation.** Separate image planning, entry selection,
Kagari lowering, optional CLIF optimization, machine compilation, adapters
and publication. Time current and general versions independently. A direct
private call can rely on the current installation. An old closure can still
need the general entry after replacement. Keep that distinction even when
a cheaper policy wins on startup alone.

The pinned [Cranelift 0.137.5 context](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/context.rs#L55-L97)
owns reusable register allocator storage. [Module reset](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/module/src/module.rs#L864-L877)
also restores the calling convention. Compare per-definition allocation
with a single scratch context per serial image. The [pass sequence](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/context.rs#L131-L199)
can run the same diagnostic verifier at entry and again during optimization.
[Wasmtime's verifier option](https://docs.wasmtime.dev/api/wasmtime/struct.Config.html#method.cranelift_debug_verifier)
defaults off. Kagari generates its own CLIF and sometimes runs a separate
e-graph. Measure keeping a mandatory check on the resulting IR before
definition, including adapters. Preserve Compact admission, Host authority,
frame bounds, roots, cancellation and installation selection. No new
scheduler or code cache is planned.

**Decision.** The [isolated KAPP and SDK measurements](performance-baseline.md#eager-jit-startup-attribution)
put most definition time in Cranelift. On 71,529 functions the backend
spent 57.72 s in verifier self time and 42.80 s allocating registers.
The release host now [checks CLIF at definition](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
for each current, general, core and adapter function. A backend with
per-pass diagnostics already checks the same IR on entry. This removes
production reliance on repeated internal debug passes. The trade-off is
less localization of bugs inside Cranelift in release JIT builds. Debug
builds and offline objects retain per-pass diagnostics. A malformed
entry lacking its required status must fail before producing machine code.
[Image construction](../crates/kagari-codegen-cranelift/src/jit/compact.rs)
owns one reusable context and drops it before finalization. The call plan
borrows the exact matching bodies. Each definition records its own origin
and bounds before the scratch is cleared. A failed compile drops the image.

Link time fell from 196.45 to 143.86 s on the same source-free KAPP.
The repeated small SDK control fell from 1.563 to 1.267 s. The fast
allocator and general-only entry controls degraded warm execution. Keep
both native entry variants and backtracking allocation. Independent images
can use more cores, but parallelizing one serial module introduces shared
symbol and memory ownership work outside this cut. For large deployments
retain [tiered execution](spec/jit.md) and [offline production](spec/aot.md).
Neither is an implicit fallback from eager JIT.

Three focused reviews covered scratch isolation and lifetime, verification
and AOT, and measurement integrity. No evidence of cross-body or cross-image
state survival was found. Remove one redundant loop analysis because
[the pinned e-graph pass](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/context.rs#L361-L385)
unconditionally recomputes it. This also affects the shared AOT lowering.
Separate independent-image results from same-input code comparisons.
The first 5k series had slower post-edit broad calls, motivating a second
alternating series. The [measurements](performance-baseline.md#eager-jit-startup-attribution)
also record individual slower operations, working set and differences in
transfer counts after the 1M declaration addition. No claim of uniform
execution parity or large-image tail latency follows from these samples.

Local coverage includes 13 release codegen cases, three debug controls,
and 21 release SDK cases for actual JIT, retained calls, tiered adoption,
cancellation, reentry, async suspension and static grants. The malformed
status test initially failed in debug because the module error display
collapsed the verifier detail. Preserving the underlying diagnostic fixed
the case in both profiles. The workload controls and this negative test
exercise different boundaries. No change to source-free admission, the
JIT ABI or the published program selection rules. Structure, formatting,
workspace all-targets Clippy with warnings denied and diff checks passed.
Full tests and platform matrices remain with CI. No carried build failure.

The first Cranelift AOT build reached 71,509 functions. LLD 16.0.4
[rejected more than 65,535 exports](https://github.com/llvm/llvm-project/blob/llvmorg-16.0.4/lld/COFF/DriverUtils.cpp#L650-L665).
[PE named exports](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format#export-ordinal-table)
index the address table with 16-bit ordinals. Cranelift now emits one
[sparse directory](spec/aot.md#bundle-and-trust-contract) with
[Cranelift 0.137.5 data relocations](https://docs.rs/cranelift-module/0.137.5/cranelift_module/struct.DataDescription.html#method.write_function_addr).
The publisher pairs function IDs with the exact specialization decision.
The loader checks each slot and keeps the DLL alive. This removes
per-body export aliases and the second Core index scan. Stack evidence,
roots, installed Core selection, both digests and manifest widths are
unchanged. The native build fingerprint invalidates old DLLs. Static
LLVM still reconciles named exports against its own machine evidence
and retains the ordinal limit. The new DLL linked all 71,509 entries
from identical KBC. Both measured calls ran without interpreter frames.

Three cold layouts passed at 5k and 1M. Single-package leaf edits matched
forced builds byte for byte on both roots. An independent KBC, actual
eager JIT and the separate AOT producer and compiler-free host reproduced
the game results. The [measurements and commands](performance-baseline.md#step-20-on-windows)
show three costs to isolate before increasing size.

- A fresh game edit took 49.448 s even with primed inputs. The persistent
  session reused its entire 4,096-body generation, yet 44,192 function
  checks and 71,499 lowerings remained in the replay. Measure avoided
  work by body cost and which downstream facts survive. Preserve exact
  delivery checks and the existing byte and record bounds.
- Eager JIT spent 173.811 s in definition inside a 196.426 s link.
  Separate current and general versions in the next diagnostic run.
  Both have real call-selection obligations.
- Warm reloadable AOT took about twice the VM time with instrumentation
  disabled. Compare canonical call and frame transfer costs against
  generated body work under the same reload rules. The publication
  change alone supplies no timing comparison against the failed DLL.

The [1M cross-package controls](performance-baseline.md#cross-package-incremental-checks-at-1m)
passed on the split workspace and explicit library routes. Both roots
matched forced builds byte for byte on seven edits per route. Explicit
supplier pairs also matched. Both routes preserved the previous application
hashes and behavior after rejecting invalid input. Only viewer rebuilt
on the viewer-only generic demand. Check the actual type argument since
the total instance count did not change. Parallel groups shared the
machine. Compare work counts and outputs, not small timing differences.

Exact hits avoided checking and lowering. With only upstream pairs
ready, each consumer still reconstructed 2,433 supplier files and
checked 48,288 functions. A shared private edit missed all five explicit
products. Even when the source route recovered more than 4,000 body
checks, each affected application still lowered 71,499 functions.
[Investigate reuse after a miss](#cross-package-reuse-after-an-exact-miss).
Keep independent supplier admission and authorization. Do not infer
cache validity from file length or from the presence of a prebuilt pair.

The [resident checks](performance-baseline.md#five-cumulative-updates-at-1m)
matched independent fresh results after each of five cumulative updates.
An incompatible sixth edit preserved the predecessor and both calls.
Restoring the shared salt succeeded. The closure retained its captured
value and called the current implementation. Since adding an unused
helper cannot affect either checksum, the
[worker](../crates/kagari/examples/mega_scale.rs) now checks publication
advancement, calls the new helper and keeps its binding through rejection
and recovery. This adds a direct oracle without changing the workload.

With supplied files the isolated VM published in 198–238 ms. The disk
route reacquired the full package on each request. Keep these separate
under the [host input contract](spec/embedding-api.md#hot-reload-api).
The first JIT checksum after the shared salt changed took 12.8 and
11.8 ms in two loaded runs, with 222 JIT entries instead of 51. Both
stayed native. Separate adoption and rebind work from subsequent calls
before attributing this cost. The five-update VM working set grew about
133 MiB with the closure live. The sample cannot establish a leak.

Keep the full input-factor matrix, retained frames and Futures, native
retirement, GC and sustained memory attribution open. Do not extrapolate
to 2M or change the provisional 10M goals from these samples.

Local controls covered the sparse object, deterministic publication,
cancellation, failed staging, independent bundle verification, a
shortened manifest against the unchanged DLL, Core cohort selection
and CLI source-free execution with LLD. The Windows driver tests
passed with the POSIX wait control skipped. Structure, formatting,
workspace Clippy and diff checks passed. External static LLVM 22.1.8
was unrun. Wider platform and feature coverage stays with CI.

| Step | Required evidence |
| --- | --- |
| **20 · 1M integration** | Compare clean and edited outputs on [all three build routes](#cross-package-build-measurements). Repeat the full source, independent KBC, KAPP, actual VM and JIT, AOT, first call, sustained work and retained-update checks. Preserve [NA09's integration criteria](native-execution-architecture-design.md#delivery-and-acceptance-across-decoupled-checkpoints). |
| **21 · 2M and 5M sizing** | Increase one dimension at a time. Carry all three build routes forward. At the first failure report owner, stage, representation or allocation, work, peak and retained bytes. Repair and retest that boundary before claiming a larger successful route. |
| **22 · 10M demonstration** | Build actual mixed sources and exercise the resulting artifacts. Publish the target table with measured values for each build route and execution mode, including misses, blocked and unrun cells. Distinguish a successful build from meeting the resource goals. |
| **23 · Sustained operation** | At each viable size run repeated edits with fixed live game state, then vary actor count, coverage and heap independently. Hold and release old frames, closures and Futures. Record a memory time series across GC, rollback, retirement and teardown. Explain retained growth after owners disappear. |

**Steps 21–22 sizing probe.** The [Windows split game](performance-baseline.md#windows-split-build-through-10m-lines)
built and ran on the VM at 1.98M, 5.05M and 10.12M lines. At the
largest size one cold check took 47.74 s and a forced build took
141.81 s with a 38.02 GiB peak working set. A private dependency edit
took 143.18 s with a primed CLI. The old complete source comparison record
could not fit in the optional 16 MiB frame even at 5.05M. Preserve exact
comparison and a safe miss while investigating smaller records in the
existing reuse path. Profile checked inputs overlapping MIR preparation
before changing lifetimes. VM verification and linking alone exceeded
the 10 s deployment target. These are independent costs. All other
layouts, execution modes, repeated samples and sustained updates at
these sizes remain open.

**10M fresh CLI cache experiment.** [The controlled budget runs](performance-baseline.md#isolating-cli-cache-limits-at-10m)
separate a missing whole-root record from the cost of a valid reuse hit.
The split edit fell from 143.18 s to 19.20 s by relaxing frame and read
budgets alone. Restoring just the query read budget reproduced a diagnostic
miss. Expanding body storage saved time on the first complete check and
added overhead to subsequent local checks. That probe left the production
budgets unchanged. The experimental values are unsuitable defaults.

Keep the existing [input comparison](../crates/kagari-compiler/src/source/reuse/inputs.rs),
[session](../crates/kagari-sema/src/db/persistence.rs) and
[local store](../crates/kagari-cli/src/project/store/sessions.rs) owners.
Follow the [rustc incremental guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
(online edition, selective persistence and projections) in separating
proof of unchanged inputs from loading computed values. Kagari still
compares exact text and checks the current graph. A hash alone cannot
authorize reuse. No new query scheduler or parallel cache is needed.

1. **Separate evidence from optional body hints.** [The split runs](performance-baseline.md#shared-root-comparisons-at-1m-and-10m)
   exercise the [store contract](spec/toolchain-tools.md) on a build
   followed by checks and on a check-only target. The CLI sizes a root
   record from already captured file lengths. This removes the 16 MiB
   body frame and 64 MiB supplier read budget from root admission.
   Keep those budgets for optional bodies, including the 4,096 entries
   and 256 KiB local guard. The largest measured Wide body was 17,630
   bytes. Check lengths against remaining file size, current input and
   local u32 framing before allocation. Retain domain seals, trusted
   ownership, cancellation and bounded per-document decompression.
   A record that does not fit costs a miss, never a source rejection.
2. **Share the producer and migrate both consumers.** A successful
   compiler output now includes the same clean check evidence as an
   independent check. It also records which ordinary blocks can be
   replaced without changing demand. Require that property on both
   sides of every changed block and bind reuse to the ordered delivery.
   Only check can read the base without the executable. Keep one
   check overlay relative to that exact base. Damage loses at most
   the optimization. A standalone check replaces its single record.
   This deliberately gives up a second whole-root history. Both body
   generations remain. No executable format or runtime change.

   Skip supplier payloads for a projectable root candidate, even if
   projection later fails. A batch with shared suppliers still reads
   histories. The shared selection predicate covers pending and checked
   suppliers. Measure declaration-heavy edits before adding
   lazy supplier reads. The mixed ordinary/generic test still checks
   two dependency bodies before a six-body full retry. A wide edit can
   retain most of a second comparison, and reconstruction still needs
   contiguous memory. The input-relative limit bounds store reads and
   writes, not temporary check construction or total process memory.
   KAPP and KBC keep independent committed bases. A 33-byte check
   reference selects the last published base. An intervening publication
   prevents an older check from writing its comparison back. Keep the
   cancellation check after staging and before replacement. Avoid more
   storage machinery without evidence for these cases.
3. **Address remaining work at its owner.** A fresh CLI must discover
   current files, including removals and ambiguous modules. Measure that
   separately from checking. For frequent AI edits prefer the existing
   resident path where the client supplies exact revisions. For builds,
   isolate complete KAPP admission, assembly and export work. Reuse
   verified facts only while the immutable program and required invariants
   survive. Newly read artifacts still require independent admission,
   and partial results must never be published.

**Closed output rewrite.** The 1M dependency edit emitted one function
but verified all 71,509 slots twice. The second proof dominated the
assembly span. Preserve the existing independent admission for bytes
from storage. Move the consuming rewrite into the verifier and derive
invalidation from what it actually changed. Follow the preservation
rule in [LLVM's new pass manager](https://llvm.org/docs/NewPassManager.html#implementing-analysis-invalidation)
(online edition) without adopting a pass manager. Only the bytecode
owner can transfer an immutable proof. An external producer cannot
declare its own results preserved. Keep the linked directory check,
ordinary method contract and all affected body checks. Fall back to
full verification when layout inputs or entry assumptions can change.
Keep separate source-free byte comparison and forced compilation oracles.
Measure canonical fingerprint generation separately from delivery
encoding, linking and verification. A consistency key is useful to an
attachment or paired image, not required by the instruction checker.
Move the consistency key to a fallible, cancellable request on the
immutable artifact. Migrate provider and inspection callers with it.
Keep source digest and pairing checks, current program and wire limits,
all first-use and supplier rules, and independent reopening.
[The paired measurements](performance-baseline.md#closed-output-rebuild-at-1m-and-10m)
separate these operations from the actual rebuild. No private
record or cache can grant execution authority. The format is unchanged.

The measured change eliminated a second 727,607-body proof for
a 10M edit. It retained full admission from disk, the final catalog
check, 25 local checks and reopening the delivered bytes. The paired
process midpoint fell from 26.274 to 18.732 s. Full-product work still
dominates. Reading the previous image, encoding and reopening together
cost 10.92 s. Independent reopening alone takes 3.29 s, including
0.32 s for graph equality. Removing equality would recover little and
lose the proof transfer. Profile record decoding and directory closure
before considering a new storage format. Prefer the resident edit
path for repeated feedback. Cold timing is unresolved under load.

Red review identified an ambiguity in passing patch-local indices to
a closed image. Reject replacements with script or module operands
outside the supported literal relocation. A local target that happens
to be in range in the base cannot silently select another body. Keep
the compiler's independent-leaf test for source demand. Reuse the
same verifier for the resulting executable. Skip empty approval groups,
release graph scratch before compression and check cancellation during
origin remapping and after offline provider generation.

Focused coverage includes source-free replacement against fresh
verification, invalid returns, local targets, cancellation and retry,
malformed records, split deliveries, provider pairing, source mappings,
compiler change emission, SDK incremental and CLI participation,
shifted traps and overflow regressions. Selected tests passed,
including 35 library and three CLI cases after review. Structure,
format, workspace all-target Clippy with warnings denied and diff
checks passed locally. Full workspace tests and the backend and
platform matrices remain CI scope.

Local coverage for the shared comparison includes the SDK incremental
tests, Sema persistence, CLI store races and targeted toolchain tests
for participation, shifted traps and warnings, and overflow policy.
Red-team review found the mixed-output preference, a stale concurrent
writer, an unnecessary standalone copy and lost history reads for
shared batches. The managed store test interleaves check publication
and verifies independent body merges. The SDK mixed edit uses a forced
byte oracle. See the [measurements](performance-baseline.md#shared-root-comparisons-at-1m-and-10m)
for independent CLI comparisons, loaded runs and remaining storage
costs. The 13 selected tests passed, including the store and toolchain
reruns after restoring the cancellation point. Workspace Clippy with
all targets and denied warnings, the structure checker, formatting and
diff checks passed. CI owns the full workspace tests and platform matrix.

In 23 compare synchronized and staggered adoption at fixed live state.
[Idle actors, selected units and source replay](scale-audit/l-reload.md)
retain different data. Hold a queued invocation, closure, cold Future
and suspended frame across edits. Change a lexical child and an ordinary
callee separately. Verify selection, stale drafts and retry after a failed
adoption. Measure unique live bytes before and after releasing each pin,
collection, native retirement and teardown. Count shared pages once.

Use 2M and 5M in place of the earlier single 3M probe to narrow the
first failing interval between 1M and 10M. Keep larger sizing work
separate from the 1M integration gate. At every size compare the five
successful updates against fresh builds and check that rejection keeps
the installed result and state. Preserve the small-program regression
controls. Report time to first result,
background completion and warm calls separately. Large deployments
prioritize offline AOT. Keep eager JIT as a complete preparation control,
with no workload-specific fast paths. A missed goal calls for diagnosis
at the responsible stage. Never relax a safety check to hit a number.

#### Large functions and declaration limits

The [compiler and verifier](architecture.md) own logical frame and signature
bounds. The [debugger](spec/debugger.md#safe-debug-points) defines Release
inspection. Invalidate previous source products when upgrading. CLI toolchain
identity includes the compiler executable and SDK hosts supply their own
compiler identity.

**Remaining cost.** Include the 15k and 40k long branches in the
[eager JIT investigation](#scale-and-sustained-operation). In the 40k case,
the initial 65,535 temporary rejection hid a second limit of 100 million
MIR analysis work units. Updating small live sets directly removed enough
row scans to pass with unchanged budgets. Eager native definition now
dominates. The following single samples separate compilation including
installation from calls. They do not establish a portable capacity limit.

Windows x64, i9-12900K, rustc 1.100.1, Cargo release, default parallelism,
warmed binaries, fresh process per case, first VM then JIT. Build with
`cargo build --release -p kagari-syntax-fuzz --features verification --example torture`.
Use [the example](../fuzz/examples/torture/main.rs) with `--case long_jump_40k`
and a fresh `KAGARI_OBSERVE` path. Sample PeakWorkingSet64 for the whole
child. Work and retained counters sum completed analyses across builds.

* Source returned 120,000 in VM and actual JIT. VM build and call took
  679 ms and 124 us. Export took 661 ms, reloading and running the
  383,378-byte KBC took 7.98 ms. JIT build took 18.77 s including 17.70 s
  in `jit.define`, the call 83 us. Peak working set was 6.50 GB.
* An independent source-free control used 40,000 AddI64 operations, two
  forward long branches and a backedge in a 40,019-word body. In the
  `kagari` release `compact_jit` test target with `jit`, single and split
  packages both returned 120,000 on VM and native execution. Omitting the
  dependency failed. Verification and packing took 5.7 ms, reading took
  6–7 ms, VM linking under 1 ms and JIT linking 16.15–16.16 s. Calls
  including runtime creation took 115–134 us and 62–70 us respectively.
  Both processes peaked at 6.47 GB. This isolates the cost from source
  analysis. The precise cause inside native compilation is still open.
* With the same locals generator before adding KBC reload, skipping Release
  visibility and watches reduced 1,024-local MIR work from 3,769,964 to
  1,327,914 and cumulative retained bytes from 11.01 to 9.79 MB. Process
  peak changed from 35.4 to 33.6 MB. At 4,096 locals a compile-only probe
  went from rejection at 64 MiB retained per function to success, with
  process peaks of 108.7 and 99.5 MB. The final VM, actual JIT and reloaded
  KBC returned 523,776 and 8,386,560 at these sizes.

The local campaign had 78 checked outcomes and four distinct exploratory
rejections, with no failed checks. The default child timeout is now 60 s
to accommodate eager JIT installation. The focused compiler and verifier
tests covered inline spill and recovery above u16, dense exhaustion, and
dedicated slot failure. Independent KBC with 65,534 locals plus one outgoing
slot per bank passed and returned 42 on VM and actual JIT. One extra slot
in either bank failed verification. Structure, formatting, workspace and
example Clippy, and diff checks passed. No 32-bit capacity claim is made.

**Open diagnostics.** The 66,000-local probe still reports a MIR limit.
Fields and variants still expose
[private record limits](../crates/kagari-exec/src/exec_types/verify/private_types.rs).
Wide tuples can lose detail at [admission](../crates/kagari-compiler/src/source/admission.rs).
The 1M workload was unchanged. Full platform and backend matrices remain in CI.

#### Fast Debug builds and shared CLI and SDK defaults

**Proposed at `e78300bca`.** Optimize the edit, build and run cycle. Keep
`None` as the internal unoptimized differential control. Expose only the
existing dev and release profiles. Switch CLI and SDK source defaults
together after demonstrating a faster usable Debug path. Keep existing
resource limits, runtime modes, cache boundaries and bytecode formats.

**Evidence.** On the Windows host and release compiler build above, a
temporary SDK probe ran the [existing inputs](../fuzz/examples/torture/cases.rs)
through `SourceSession::core`, `compile_source`, `prepare` and VM link with
checked arithmetic, changing only `options.lowering.optimization.level`.
Use `KAGARI_OBSERVE` for stage counts. Single fresh processes showed:

* `long_jump_40k` passed the first Debug analysis (160,022 reachable
  points, 503,856 work units). The verification after MIR optimization hit
  100 million work units. None passed MIR but exhausted dedicated physical
  slots. Release linked. Reuse temporary slots even without MIR rewrites.
* `locals_4096` hit the 64 MiB retained payload limit during the **first**
  verification in both Debug and None. Release linked. Visibility currently
  uses the whole temporary plus local domain for local-only observations.
  Measure the actual live and visibility shares before attributing all of
  the cost to one. Skipping optimization alone cannot fix this failure.

Earlier interleaved single-worker preparations of the same checked input
(warm process, three warmups, nine samples per level) took medians of
70 / 95 / 96 ms for None / Debug / Release on 5,000 straight-line additions
and 31 / 45 / 29 ms on 1,024 locals. These exclude frontend, link and run.
The samples are noisy. They motivate the changes and do not predict CLI gains.

[Cargo profiles](https://doc.rust-lang.org/cargo/reference/profiles.html#default-profiles)
(online reference, December 2026) select dev by default and release via
`--release`, with separate optimization, debug and overflow settings.
Kagari keeps its own exact-typed slots and independent execution backends.
The [rustc MIR guide](https://rustc-dev-guide.rust-lang.org/mir/dataflow.html)
(rolling edition, same review) separates block fixed points from traversal
of locations. Reuse Kagari's existing traversal and retain exact point
queries for the verified revision. No second dataflow framework is needed.

1. **Skip Debug rewrites.** Record the current CLI and SDK defaults and
   explicit Debug controls for step 4 before changing code. Let
   [MIR passes](../crates/kagari-mir/src/passes.rs) own one decision about
   whether MIR is rewritten (Release only). Apply it to
   [source and editable linking](../crates/kagari-mir/src/program.rs),
   including [evidence capture](../crates/kagari-mir/src/program/updates.rs),
   batch scheduling, direct optimization and
   [patches](../crates/kagari-mir/src/program/changes.rs). Use the existing
   unchanged-body path. Keep initial verification, declaration ownership,
   static checks, initializer and reload evidence, cancellation, roots,
   suspension analysis and independent Compact checks. Reverify transformed
   Release output. Keep the actual level through lowering and
   [emission](../crates/kagari-compiler/src/bytecode/compact_emit.rs).
   Debug keeps statement stops, dedicated named homes and exact-typed
   temporary reuse. None keeps dedicated temporaries. Require one verification
   of each fresh unchanged Debug module, no optimization or post-pass recheck,
   and no reanalysis of unrelated bodies on the supported reuse path.
   Remove redundant Release flags inside Release-only passes. Move
   [copy elimination assertions](../crates/kagari-compiler/src/tests/passes.rs)
   to the responsible pass or Release while keeping Debug home and origin
   checks. Only report [MirOptimization](../crates/kagari/src/engine/source/observer.rs)
   for actual rewrites on full and [incremental builds](../crates/kagari/src/engine/source/driver/incremental.rs).
   Preserve cancellation checks and the observer-driven Release cancellation
   test. Check `long_jump_40k` through emission and execution.

2. **Shrink visibility at its owner.** In
   [point construction](../crates/kagari-mir/src/verify/analysis.rs) keep
   definite initialization, execution liveness and roots in the combined
   domain. Index parameter and visible masks by local ID only and use the
   existing `SlotSet` with zero temporaries for visibility. Charge actual
   scans and retained payloads, including shared snapshots. Keep before-store
   timing, reachability, joins and exact local queries. Test IDs across word
   boundaries with a non-aligned temporary count. If still material, measure
   parent-scope walks and [watch transitions](../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs)
   separately. For sequential scope extensions visit only changed bindings
   where initialization and shadowing permit. Keep full recomputation at
   joins or arbitrary scope changes. Only add this fast path for a measured
   blocker. If execution snapshots dominate, fix that producer instead.
   Never discard watches, raise budgets or silently retry in Release.

3. **Connect the candidate CLI and SDK together.** Use the real source
   entrypoints for step 4. Keep these changes in the candidate until it
   passes acceptance, without a temporary switch. Reuse the existing
   [Profile](../crates/kagari/src/engine/source/driver.rs) and put the only
   mapping in [ArtifactOptions::for_profile](../crates/kagari/src/engine/source/exports.rs).

   | CLI source input | Rust SDK source input | MIR and local watches | Ordinary integer overflow |
   | --- | --- | --- | --- |
   | Default or `--profile dev` | Default builder, explicit Dev or `ArtifactOptions::default()` | Debug, inspectable | Checked |
   | `--release` or `--profile release` | `with_profile(Profile::Release)` or `ArtifactOptions::release()` | Release, no local watches | Wrapping |

   * [ScriptBuild](../crates/kagari-cli/src/args.rs) already serves `kg run`,
     `kg build` and `kg compile`. Add only `with_profile` to the source-enabled
     [EngineBuilder](../crates/kagari/src/engine/builder.rs). Defer resolution
     of the optional check override until build. `--overflow-checks` and
     `with_overflow_checks` change only arithmetic in either argument order.
     Construct defaults without calling back into `ArtifactOptions::default`.
     Audit implicit None in low-level lowering and emission. Keep the
     internal oracle explicit and avoid a third user-facing profile.
   * Use the engine's selected profile and effective checks for loose files,
     packages, KBC and KAPP exports and initial [installation](../crates/kagari/src/engine/source/replay/patch.rs).
     Keep just the original profile in source [Replay](../crates/kagari/src/engine/source/replay.rs)
     alongside existing edit inputs. Each patch uses installed arithmetic
     and a fresh request token. Never infer profile from overflow. Preserve
     replay on failed publication and clear it on successful binary replacement.
     Independent sessions and drivers still consume explicit lowering options.
     Keep JIT selection, source retention and host Cargo settings independent.
     Loads honor the artifact, including AOT. No runtime profile field.
   * Separate [Core/Std generation](../crates/kagari/src/engine/bundled_image/compact.rs)
     from user defaults. Preserve checked Release for the existing image,
     run the [standard image check](../.github/workflows/ci.yml) before and
     after, and link both profiles against one image set. Pin existing
     [benchmark](../benchmarks/src/artifact.rs), torture and optimized
     transport controls to explicit Release with their original arithmetic
     where required. Exercise the real Dev default separately.

4. **Accept both defaults together.** Use existing owner tests and sample
   integration at the boundaries. Check before making the candidate the
   default in the shared tree.

   * Compare CLI and SDK default and explicit profiles. Cross Dev with
     checks off and Release with checks on. Assert actual overflow behavior
     and watch presence after loading in an oppositely configured engine
     and across two successive [source edits](../crates/kagari/tests/sdk.rs).
     Verify fresh versus reused output per profile, alternating profiles
     with identical overflow settings. Invalidate affected products via
     existing compiler identities and [reuse inputs](../crates/kagari-compiler/src/source/reuse/inputs.rs).
     Retain source-free SDK builds and rejection of source flags on artifacts.
   * Require 523,776 and 8,386,560 for 1,024 and 4,096 locals and 120,000
     for 40k additions under Debug and Release on x64. Check source and
     reloaded KBC on VM, sample actual JIT separately. Inspect early and
     late names on the wide case, including a value no longer read by code.
     Use [running and parked frames](../crates/kagari/tests/async_facade/scheduling.rs)
     to check default Debug, explicit checked Release and None. Preserve
     step and fault origins, shadowing, captures, GC and reload assertions.
     [Injected KBC watches](../crates/kagari/tests/compact_composition/enum_storage.rs)
     stay an independent checked Release control. Retain dense exhaustion
     and [physical bank](../crates/kagari-compiler/src/bytecode/compact_emit/slots/tests.rs)
     coverage. Compare with None only where dedicated slots fit.
   * Follow [quick measurements](#quick-measurements) on the existing
     mixed package and one private body edit. Match compiler build, inputs,
     providers, jobs, checked arithmetic and incremental settings. Use a
     separate warm cache per profile. Measure cold `kg build`, exact hit
     and edit rebuild, direct `kg run` to first VM entry and resident SDK
     edit through publication and next call separately. [Project run](../crates/kagari-cli/src/project.rs)
     does not reuse the build cache. Separate execution time, peak memory,
     body reuse, MIR work and Compact verification. Compare with old Debug
     where available and the previous checked Release default. Require a
     clear edit-cycle gain beyond noise and no material cold or cache-hit
     regression. If results are inconclusive or regress, locate the dominant
     stage before switching either default. Do not broaden scope to an
     unrelated frontend or JIT redesign.
   * Update CLI help, SDK Rustdoc, [toolchain](spec/toolchain-tools.md#script-integer-overflow),
     [embedding](spec/embedding-api.md#direct-source-preparation),
     [debugger](spec/debugger.md#safe-debug-points) and README in the same
     change. Record scoped local results at each step. Full matrices stay in CI.

#### Cross-package reuse after an exact miss

The [static validation measurements](performance-baseline.md#static-validation-in-a-split-build)
change the priority of the [private edit study](performance-baseline.md#what-changes-after-a-private-edit).
The first fix removes a search, with no new index. A call from
`combat` to an ordinary function in `rules` previously searched all
functions and then all modules for a matching initializer. The linker
already resolves that call by concrete identity and checks visibility
and signature. [Static validation](../crates/kagari-mir/src/verify/statics.rs)
only needs the local initializer set or the cross-module declaration
kind. Generated children have their own placement. Keep checks on the
supplier, descriptor, effects and access. Reject a direct call to a
hidden initializer even when its supplier has yet to be linked.
The previous module-only check accepted that call in the
[import control](../crates/kagari-mir/src/program/admission_tests.rs).
[The initializer rule](spec/bytecode.md#persistent-static-descriptors-and-transitions) already
applies at execution. No Compact encoding or loader changes.

[Rust 1.85 MIR validation](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_mir_transform/src/validate.rs#L1445-L1456)
likewise checks whether a call operand has a callable type locally.
Kagari has a specific hidden static entry and an independent linked
supplier contract. Local exclusion cannot grant authority to call.

**Middle and backend audit reconciliation.** The review used
`a81914771`, 67 commits before `a3acc2c19`. Separate code we can
delete from work that needs a consumer change.

- Removed the unused layout wire module, static descriptor codec and
  old inline ranking SCC pass. Its isolated test exercised only the
  retired algorithm. The [SSA expander](../crates/kagari-codegen/src/compact/graph/inline.rs)
  has no such input. Keep the static contract codec used by public
  items and independent Compact decoding. No speedup is attributed
  to deleting unreachable code. [Scalar recipe replay](scale-audit/f-incremental.md#isolating-scalar-replay)
  was already removed.
- Full [MIR evidence](../crates/kagari-mir/src/program/updates.rs)
  records canonical instructions selectively for static recipes and
  editable listings. [Admission](../crates/kagari-exec/src/updates/admission.rs)
  consumes classifications, initializers and targets. Measure whether
  the ordinary full build could retain only the calls and provenance
  needed downstream before changing editable admission. Keep trapping
  calls, observable effects, generated ownership and update selection.
- [Native entry](../crates/kagari-runtime/src/vm/jit/boundary.rs)
  already preserves matching component homes. Only unmatched inputs
  can require [packing](../crates/kagari-runtime/src/vm/frame/boundary.rs).
  Count actual conversions and allocations before redesigning frames.
  [Origin tables](../crates/kagari-runtime/src/compact/jit.rs) have a
  runtime validation consumer. Separate optional address queries from
  required origin and trap evidence before removing any tables.
  Keep [retained loop binding](native-execution-architecture-design.md#na05-hot-retained-loop-binding)
  and the [Apple interpreter path](performance-baseline.md#ie13-final-m1-max-comparison)
  pending equivalent measurements on their own workloads.
- Treat [pending native frames](../crates/kagari-runtime/src/vm/jit/direct.rs)
  and [publication locking](../crates/kagari-runtime/src/vm/publication.rs)
  as safety review items. Check site storage overlap, publication before
  collection, cancellation and lock order. The audit alone demonstrates
  neither a lost root nor a deadlock. A crate split, global mutex or
  public API merger would not by itself remove measured work.

**Sema and MIR traversal audit.** The [paired controls](performance-baseline.md#sema-and-mir-traversal-costs)
separate wide declarations from a split program with many small modules.
The same 8,000 short functions took 2.422 s as trait defaults and
0.971 s as free functions before the change. The largest removable
costs were in planning and linking. The 1M edit has a different shape.

- [HIR lowering](../crates/kagari-hir/src/lower/item.rs) knows the
  trait or impl when reserving the function. Keep its module-local
  ID in the existing kind, as for a local function's block. Signatures,
  bounds, Self references and MIR seeds consume it directly. Explicit
  type context still wins. No owner survives independently of the HIR.
  Only script methods have a block, so checking for a default after
  finding a block was redundant. Revisit tail completion for a possible
  return diagnostic only. Implicit placements preserve name and occurrence.
  Use the declaration map in reverse and the catalog's ordered slot map
  in the other direction. Compare the full placement before accepting it.
- [Parameter lowering](../crates/kagari-compiler/src/source/lower/state.rs)
  used to substitute each parameter five times. Check one concrete
  argument and derive both its physical representation and encoded
  semantic type. Keep the debug binding, type bounds and independent
  verification. Read cell ownership from the expanded body.
- Delete reconstruction of dispatch slots at scheduling barriers and
  during final linking. Its only production consumer checked two vectors
  always constructed empty. A late target supplies its own instructions.
  [Discovery](../crates/kagari-compiler/src/source/program/discovery.rs)
  now records only actual demands while extracting uses. This removes a
  second instruction walk, copied calls, per-body summaries and their
  priority map. Preserve every distinct adapter application even when
  different imports refer to one Native identity. [Linking](../crates/kagari-mir/src/program.rs)
  collects a fresh set while checking final instructions. Local checks
  still validate concrete bodies and closure/Future indices. Cross-module
  calls resolve exact closed instances. Intrinsic bridges require Script
  methods. Keep evidence depth, cancellation, bounds and provider membership.
- [ABI verification](../crates/kagari-exec/src/exec_types/verify.rs)
  uses the inherent uniqueness map for executable signatures while
  borrowing the same module. Match trait declarations and implementations
  once by name and consume each origin at most once after matching. The
  map dies after this pair. Require completeness, exact owners, signatures
  and the Script default contract. Preserve standalone named records and
  Native authorization. No wire, source language or runtime changes.

[Rust 1.85 HIR IDs](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_hir/src/hir_id.rs#L76-L79)
pair an owner with a local slot. Its [associated item collection](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/assoc.rs#L140-L157)
indexes items by symbol. Kagari already has local IDs, and executable
inputs can arrive independently of source. Use temporary borrowed
indexes at the verifier instead of sharing source names or installing
another persistent query layer.

**Remaining scope.** A warm private edit still verified 143,018
function inputs across the two MIR boundaries. The first checks the
original input before any transformation. [Suspension validation](../crates/kagari-mir/src/verify/suspension.rs)
uses await-point liveness. After any requested debug trace starts,
[OptimizationInput](../crates/kagari-mir/src/passes.rs) takes the raw
module and drops the point analyses. The passes do not read them.
The second check validates transformed code and produces final analysis.
Reuse would need an unchanged body, layout,
obligations and matching analysis, including suspension and root facts.
Keep independent rejection at admission. The fixed-core control found
a 0.309 s increase in combined verification, 0.176 s inside analysis
with identical measured work. Isolate the verifier on the same MIR
before attributing this difference to the new indexes. In Sema, the [persistent
generation](../crates/kagari-sema/src/db/persistence.rs) retained
4,096 bodies. All matched on the measured edit. It still encoded 8,750
other candidates that failed to survive deterministic selection.
A previous ceiling cannot prove a new key will lose when an old entry
can disappear. Measure the cost before changing selection. Discovery
and Sema also parse overlapping inputs with different source identities,
revision ownership and limits. Neither count justifies a new cache.
Outstanding narrower searches include associated families by impl in
[aggregate building](../crates/kagari-sema/src/aggregates/implementations.rs)
and interface-table lookup per request in the linker. The wide default
test does not stress either dimension.

**Local checks.** The 61 passing targeted tests sampled HIR ownership,
Self and shadowing, mismatch and cancellation, closed demands and
late bridges, generics, inherited origins, Native result adapters,
captured cells, async creation, update demands and independent artifacts.
Check actual Native slots and target owners directly now that the
reconstructed slot vector is gone. An explicit consumer copy does not
rescue a missing provider application. The negative origin case guards
against accepting a repeated match. Structure, formatting, workspace
Clippy with warnings denied and diff checks passed. The separate
worklist harness also passed all 21 bounded runs, including the chain
and fan-out byte-equality checks. Full workspace
tests and backend/platform combinations remain with CI.

**Reference designs for the next experiment.** Use these distinctions
inside the existing scheduler and verifier. No new persistent format
or general pass manager is proposed.

- [Rust 1.85 type checking](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/query/mod.rs#L1005-L1009)
  and [optimized MIR](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/query/mod.rs#L551-L557)
  have separate query and persistence decisions. [Red-green tracking](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  stops propagation when a recomputed result is unchanged. Rust optimizes
  [generic MIR](https://rustc-dev-guide.rust-lang.org/mir/optimizations.html).
  Kagari lowers concrete instances. Compare a full instance and its observed
  inputs before sharing. A declaration or a local function number alone
  cannot establish equivalence.
- [Swift 6.1 lookup tracking](https://github.com/swiftlang/swift/blob/swift-6.1-RELEASE/docs/DependencyAnalysis.md#L16-L49)
  records provided names and lookup dependencies within a module.
  [Kotlin/JVM snapshots](https://kotlinlang.org/docs/gradle-compilation-and-caches.html#incremental-compilation)
  distinguish class and member changes across dependencies.
  [Constants and inlined bodies](https://blog.jetbrains.com/kotlin/2020/09/the-dark-secrets-of-fast-compilation-for-kotlin/)
  illustrate caller-visible inputs. A private literal edit can preserve
  a caller's type facts while changing the application. A new applicable
  impl can change a lookup even if the old winner is untouched. Compare
  both controls against forced builds before narrowing a Sema guard.
- [LLVM 18.1.8](https://releases.llvm.org/18.1.8/docs/NewPassManager.html#implementing-analysis-invalidation)
  lets transforms preserve or invalidate individual analyses. First measure
  which input point facts Kagari actually consumes, split by suspension
  and tracing. Preserve initialization errors, analysis limits, cancellation,
  error order and final root maps. Analysis reuse cannot authorize external
  input or replace verification of changed instructions.
- [Dart 3.7 incremental compilation](https://github.com/dart-lang/sdk/blob/3.7.0/pkg/vm/lib/incremental_compiler.dart#L120-L178)
  separates pending deltas from accepted state. A failed candidate must
  not advance Kagari's installed base. Keep the [existing reload owner](architecture.md#incremental-hot-reload)
  and test a rejected change followed by a valid edit. A fresh CLI process
  cannot assume the prior runtime or scheduler still exists.

##### Compiler pipeline audit and remediation

**Scope.** Compare `94f2d5bcd` with the [target architecture](incremental-compilation-model.md)
and [operating targets](#proposed-operating-targets). This is the Step 20
implementation plan. It replaces the open choice about whether a fresh
process needs reusable output. The 2 s / 5 s requirement makes reuse a
design obligation. The storage representation still needs measurement.
The original audit preceded implementation. See the [A checkpoint](#remediation-order-and-exit-conditions) for current progress.

**Decision.** Keep the existing semantic engine, scheduler, verifier and
publication owners. Move the decision about *which owners need work*
ahead of snapshot reconstruction and lowering. A hit discovered inside a
loop over all owners still pays for the loop. Do not reduce the checking
scope to the files open in an editor.

[Measured controls and reproduction](performance-baseline.md#edit-feedback-and-full-output-at-1m)
distinguish three delays on the same split workload.

| User action | Where reuse stops | Consequence |
| --- | --- | --- |
| Edit a private helper in the resident editor | Source entries hit, but affected contexts prepare semantic snapshots before open diagnostics | Five preparations for a shared file, 901 ms median to the correct error. A root-only control still spends 369–375 ms in a single preparation |
| Run `kg check` after that error | A fresh session checks the root without the build's query frames | 48,288 function checks. Error at 18.560 s, exit at 18.571 s. Earlier printing alone cannot remove the preceding work |
| Change the helper from 11 to 19 and build a KAPP | Whole-product miss. Body hints end at Sema. Full instance planning, lowering and emission follow | 4,096 hits, 44,192 checks, 71,499 lowerings and 71,509 emitted functions. Two pinned edits averaged 48.198 s |

###### Current owners and gaps

**Source and HIR.** [Project capture](../crates/kagari-package/src/project.rs#L59)
uses [discovery parsing](../crates/kagari-package/src/modules.rs#L414) to find
module declarations. It can accept a previous clean parse. Sema's
[source cache](../crates/kagari-sema/src/db/source_cache.rs#L82) owns a
physical parse and HIR lowering against current source identities. The
[active source loop](../crates/kagari-sema/src/db/source_preparation.rs#L124)
still visits the snapshot. [Declaration preparation](../crates/kagari-sema/src/db/declarations.rs#L63)
builds the graph and module entries. The [HIR builder](../crates/kagari-hir/src/imports/builder.rs#L59)
already supports reuse from a prior catalog after indexing. A prior
[SourceReuse](../crates/kagari-sema/src/db.rs#L125) supplies that input.
Ordinary `SemanticDb::snapshot` does not pass it. Keep logical inline modules,
recovery, import provenance and physical source identity distinct. Share
a parse only when text, source binding, parse options, limits and recovery
semantics agree. Retain discovery's independent input checks.

**Editor and semantic snapshots at the audit baseline.** [Overlay projection](../crates/kagari-analyzer/src/main_loop/contexts.rs#L45)
already projects the supplied edit onto relevant contexts. The
[coordinator](../crates/kagari-analyzer/src/coordinator.rs#L87) has a builder
thread, replaces pending jobs and [retains a SemanticDb per context](../crates/kagari-analyzer/src/coordinator.rs#L228).
It invokes `db.snapshot` again. A [slot's files](../crates/kagari-analyzer/src/main_loop/contexts.rs#L144)
already contain just the open documents in that context. Transfer the set
on replacement when membership is unchanged. Preserve retirement cancellation.
The residual scans are in [Sema](../crates/kagari-sema/src/db/views.rs#L530)
and [default lint](../crates/kagari-lint/src/lib.rs#L148). Use one physical
file lookup for both, including inline modules, lint ancestry and stable order.

The [workspace check](../crates/kagari-analyzer/src/main_loop/checks.rs#L311)
enumerates physical files and [projects diagnostics](../crates/kagari-analyzer/src/check_runner.rs#L114).
Keep this explicit scope separate from [Sema's root selection](../crates/kagari-sema/src/program.rs#L287).
Only Sema can confirm the requested root, including errors without a
publishable location. Recovery, worker completion, an empty notification
or a [trace event](../crates/kagari-analyzer/src/main_loop.rs#L284) cannot
establish success.

Separately, [projecting an edit](../crates/kagari-source/src/source_database.rs#L285)
clones the file-map handle and immediately requests mutable access while
the previous map remains live. That copies the tree of references, not
the file text. Count its cost before changing snapshot ownership. Never
mutate a snapshot still in use by a worker.

**Declarations and reuse at the initial audit.** [Signature preparation](../crates/kagari-sema/src/db/views.rs)
serializes publication for a view. [Workspace identity](../crates/kagari-sema/src/db/semantic_cache.rs#L30)
orders and examines modules. [BodyReuse](../crates/kagari-sema/src/db/semantic_cache.rs#L239)
includes that key plus required owners and constant limits. An unrelated
header change can invalidate resident keys. [Body environments](../crates/kagari-sema/src/db/signatures/body_environment.rs#L95)
prepare bindings for selected modules. [Module analysis](../crates/kagari-sema/src/db/full.rs#L19)
can rebind a retained module, otherwise resolving all bodies of that module
before [function selection](../crates/kagari-sema/src/typeck/check.rs#L782).
Keep the broad guard wherever narrower proof is incomplete.

Three existing mechanisms cover different parts of the target read relation.

- [BodyMemo and DiskBody](../crates/kagari-sema/src/typeck/check/body_memo.rs#L71)
  handle enclosing-body identity, geometry, rebinding and validated disk
  recovery. Keep diagnostic projection and authored text checks. Prove
  cross-file secondary labels and fixes independently before extending reuse.
- [Portable reads](../crates/kagari-sema/src/typeck/queries.rs#L253)
  record definition, method and constant queries. [Validation](../crates/kagari-sema/src/typeck/queries.rs#L409)
  replays answers for a candidate. This is a forward check. It cannot
  enumerate every affected consumer of an added candidate. Disk eligibility
  already [excludes some bodies](../crates/kagari-sema/src/typeck/table/persistent.rs#L163).
  Failed or diagnostic-bearing results need a resident invalidation path
  even when no disk record can be saved.
- [UpdatePlan](../crates/kagari-sema/src/program/update.rs#L150)
  compares against the installed program, builds reverse module users on
  header changes and selects affected bodies. [Member and constant users](../crates/kagari-sema/src/program/update/declarations.rs#L331)
  are already indexed locally but the cross-module traversal revisits
  modules while constants propagate. [Candidate lookup](../crates/kagari-sema/src/aggregates/candidates.rs#L468)
  already uses trait and receiver heads. [Overlap checking](../crates/kagari-sema/src/aggregates/implementations/overlap.rs#L56)
  has its own matching rules. Expose the observed bucket changes to
  invalidation, including empty and open lookups. Do not create another
  trait solver or equate applicability with coherence.

**Fresh process.** [CLI checking](../crates/kagari-cli/src/checking.rs#L186)
shares analysis with optional lint, then flushes each root. Its driver uses
[one worker by default](../crates/kagari/src/engine/source/driver.rs#L203).
[Build](../crates/kagari-cli/src/project.rs#L151) supplies jobs and probes
[exact delivery](../crates/kagari-cli/src/project/store.rs#L119). After a miss,
[PackageBatch](../crates/kagari/src/engine/source/driver/incremental.rs#L122)
can share [checked suppliers](../crates/kagari-sema/src/db/supplier.rs#L374)
across roots in one invocation. It cannot restore prior-process output.
[QueryInputs](../crates/kagari/src/engine/source/driver/incremental.rs#L263)
opens a body session and encodes it after export. [Selection](../crates/kagari-sema/src/db/persistence.rs#L265)
keeps a deterministic prefix subject to 4,096 entries and 16 MiB per
layer. The measured run evicted 8,750 records. All saved candidates hit,
but coverage was only 8.5%. A larger limit alone leaves acquisition, root
enumeration and the complete backend. These optional retention bounds
must never become input validity limits.

**MIR through delivery.** [Export](../crates/kagari/src/engine/source/driver/incremental.rs#L305)
always lowers after a product miss. The [scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs#L81)
has a targeted installed path and a full path that initializes every
module. [MIR compilation](../crates/kagari-mir/src/program.rs#L198)
captures pre-pass commitments. [Linking](../crates/kagari-mir/src/program.rs#L331)
checks input MIR, runs passes, verifies final output and resolves layouts,
exports, instances and calls. The two checks have different inputs.
[Full emission](../crates/kagari-compiler/src/bytecode/compact_emit.rs#L136)
walks all functions. The [driver](../crates/kagari/src/engine/source/driver.rs#L318)
verifies the emitted program. [Delivery](../crates/kagari-cli/src/delivery.rs#L41)
encodes KAPP or the KBC set and admits those bytes on commit.
[Restoration](../crates/kagari-cli/src/project/store/snapshot.rs#L13)
admits stored bytes and rechecks the generation under the lock. Preserve
both the executable and independent byte boundaries. A prior exact hit
already took 2.831 s on a different single-package control. Test the
unavoidable output path against the budget before designing a disk format.

**Live update.** [Replay](../crates/kagari/src/engine/source/replay/patch.rs#L54)
checks the candidate against the installed root. [Changed applications](../crates/kagari-compiler/src/source/lower/changes.rs#L38)
seed installed specializations even when new source no longer refers to
them. The [runtime](../crates/kagari-runtime/src/code/patch.rs#L79) verifies
the patch and links against the directory. [Publication](../crates/kagari/src/program/reload.rs#L54)
replaces replay state after acceptance. The original front end walked
the ordered root even for one changed block. E narrows that selection.
Keep **two baselines** when sharing source analysis. A newer checked
revision cannot acknowledge work owed to the installed one.

###### Parallel execution across the pipeline

**Decision.** A–E must address both [incremental selection and parallel execution](incremental-compilation-model.md#parallel-execution).
Keep the [bounded workers](#1315-bound-parallel-work), the serial control
and the same semantic operations for both. The [1M worker sweep](performance-baseline.md#multicore-builds-at-1m)
shows why worker count is an allowance. Use measured end-to-end time, CPU
seconds and peak memory to judge changes. Busy cores alone do not qualify.
No additional global pool, package wave scheduler, hardware-specific worker
table or public setting is needed.

**Shared constraints.** Use [scoped workers](../crates/kagari-base/src/parallel.rs#L43)
for independent mutations and [ordered delivery](../crates/kagari-base/src/parallel.rs#L80)
when a consumer needs stable order. Include the caller. Respect the existing
project limit, task count, Host policy and serial fallback. When phases
do not overlap, the same allowance is available again after join.
Thread-local nesting protection cannot limit simultaneous requests on
[different Analyzer pools](../crates/kagari-analyzer/src/main_loop.rs#L194).
The main loop divides its available capacity before dispatch, counting
active callers across contexts. Keep inner checks serial until covered by
that allocation. Coalesce queued revisions and reclaim capacity only when
cancelled tasks release their scratch. Never wait for a queued child while
holding a worker or lock needed by that child.

Use dynamic claiming for uneven tasks, with the existing order as control.
Order expensive jobs first only for independent destinations with canonical
result positions and an existing cheap estimate. Measure queue wait, tail
and scratch overlap first. Ordered delivery currently waits for the next
ordinal and publishes under the queue lock. Do not reorder that input,
perform expensive merges in its callback or hold all late results behind
one slow owner. An individual giant owner stays local unless measured
skew justifies splitting independent bodies. Never allocate another full
IR, clone a catalog per worker or remove a safety check to make work fit.

**A · Overlapping editor work.** Prioritize the requested open files.
Do not parallelize all projections to hide repeated preparation.

- Keep the expected context and version through [worker completion](../crates/kagari-analyzer/src/main_loop/checks.rs#L386).
  A run ID alone survives an intervening edit. Cancel superseded targets
  individually, collect their capacity and ignore their conclusions.
  Preserve unaffected roots. Gate a late completion across an edit in
  [protocol checks](../crates/kagari-analyzer/src/tests/protocol_checks.rs#L212).
- [Module selection](../crates/kagari-sema/src/db/views.rs#L179) precedes
  signature preparation. Two callers can both see an empty cell and do
  all the work before one loses the final write. For the same view and
  analysis inputs, dispatch the open subset separately, give background
  checks the remaining modules and reuse completed results. Attach a
  later request to work in flight at the owner. Let surviving consumers
  retry cancelled work. Return the open result as soon as its subset
  completes. Keep root completion separate.
- Force save and open diagnostics to overlap on a cold module. Verify one
  actual analysis per shared module without cancellation, then cancel
  either side and check the survivor. Record peak concurrency, queue delay
  and retained snapshots across rapid edits. Compare with foreground alone.

**B/C · Diagnosis and checking.**

- C passes the project worker allowance from [check dispatch](../crates/kagari-cli/src/checking.rs)
  to the [driver](../crates/kagari/src/engine/source/driver/incremental.rs).
  Keep the [ready-file scheduler](../crates/kagari-sema/src/db/views/schedule.rs)
  after imports, constants and environments settle. Compare the actual
  check command with one worker. A build's checking interval is only a
  feasibility signal. Keep serial SDK defaults and Host control. The
  [project contract](spec/toolchain-tools.md#project-checking) owns CLI flags.
- In B/C assign source identities and discovery responsibilities once.
  Where capture and Sema can share a parse, remove duplicate work first.
  Parallelize remaining independent file parses and HIR lowering over
  immutable text. Keep file discovery, inline ID creation, shared cache
  writes and deterministic diagnostic cutoffs with their owner. Reuse the
  affected declaration region, retaining cycle and coherence decisions
  together. Parallelize distinct components only when inputs are complete.
  Include root acquisition and output admission in cold and primed controls.

**C/D · Memory before wider dispatch.** The serial forced build already
peaked at 4,532.5 MiB in the CLI alone, 436.5 MiB over the 1M goal.
[Sema](../crates/kagari-sema/src/db/views.rs#L193) prepares all selected
environments and stages all results before publication. A worker limit
cannot bound those batches. Apply the [peak attribution checks](scale-audit/e-parallel.md#falsifiable-checks-for-the-roadmap)
before expanding concurrency. Locate the process-tree peak, identify live
inputs, committed output, staged results and worker scratch at that point,
and find each last reader. Compare serial and parallel, growing unrelated
owners and skewing one job. Shorten unnecessary overlap before adding
workers. Preserve cancellation and atomic visibility.

**D · MIR lowering.** In the traced 24-worker control,
instance planning consumed 14.19 s and emission 7.92 s. Function optimization
consumed 0.27 s. Concentrate on the serial owners. Use the same queue for
new bodies and missing dependencies discovered on restored units.

1. [The scheduler](../crates/kagari-compiler/src/source/program/scheduler.rs#L213)
   alone drains activations and [new requests](../crates/kagari-compiler/src/source/program/update_requests.rs#L66)
   in compilation order. Keep declaration ordering, ABI extension and its
   requirement observations serialized. Prepare at most one pending task
   per active module. Keep ready owners in discovery even when ABI extension
   leaves no processing task. Do not scan dormant modules to construct a batch.
2. Give each worker exclusive access to that module's existing
   [lowering state](../crates/kagari-compiler/src/source/lower.rs#L219),
   its delta and borrowed checked inputs. Move out active states if needed.
   Call [process](../crates/kagari-compiler/src/source/lower/lifecycle.rs#L107)
   once, preserving local instance order, recursion ancestry, bridges and
   diagnostics. Two functions sharing a mutable [planner](../crates/kagari-compiler/src/source/lower/state.rs#L68)
   are not independent. Do not lock the planner or split it into replicas.

   Exclusive modules can still share [ancestry counters](../crates/kagari-compiler/src/source/lower/recursion.rs#L21).
   Two inherited implementations can charge the same [default method](../crates/kagari-compiler/src/source/lower/instances.rs#L713).
   With one admission left, the first thread could decide which call fails.
   Sorting errors afterwards cannot repair that choice. Keep owners with
   potentially shared ancestry in serial order, including retained pending
   work. When independence is unclear, run that batch serially. Exercise
   a fork across two modules at 1,024 and 1,025 recursive applications.
   Vary branch delays and compare acceptance, first error kind, module
   and exact span with serial execution.
3. Preserve serial first-error order across preparation and processing.
   If preparation fails at owner k, finish earlier admitted owners before
   choosing the error. Cancel and discard the candidate on interruption.
   Restore successful owners in canonical order. [Discovery](../crates/kagari-compiler/src/source/program/discovery.rs#L113)
   must register the whole new batch before routing uses. Retain its cursors,
   deduplication and fixed point. A worker never compiles a foreign target
   recursively. Confirm `Send` and `Sync` with ordinary Rust bounds, narrowing
   borrows on failure. No unsafe thread-safety declarations.
4. Next isolate [original MIR verification](../crates/kagari-mir/src/program.rs#L331)
   per module after fixing input indices. Keep the original error order and
   validate all pre-pass evidence before any transformation. Reuse
   [parallel passes and final verification](../crates/kagari-mir/src/passes/batch.rs#L20).
   Keep cross-module link decisions ordered. Count indexed requests before
   parallelizing any repeated search.

**D/E · Emit and admit.** [Global numbering](../crates/kagari-compiler/src/bytecode/compact_emit/metadata.rs#L110)
selects shared wrappers. Assign each function's canonical emitter there.
The [emitter](../crates/kagari-compiler/src/bytecode/compact_emit.rs#L146)
uses the starting slot assigned to each module. The length published by
earlier workers cannot decide ownership. Borrow frozen full-image references, move one
[ModuleTables](../crates/kagari-compiler/src/bytecode/compact_emit/metadata.rs#L645)
per job and preserve local constant, field and foreign-reference order.
Assemble by assigned positions with checked bounds. The optional patch
[Delta](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/changes.rs#L26)
contains a mutable reference map even though a full image uses no delta.
Borrow only immutable full-image inputs. Leave patch numbering at its
owner and share the lowering logic.

[Compact admission](../crates/kagari-bytecode/src/verify.rs#L365) has a
cross-body dependency. A [metadata downgrade](../crates/kagari-bytecode/src/verify/origins.rs#L18)
can clear earlier watch data. Keep this loop ordered until independent body
work can be isolated without changing watch eligibility, budget exhaustion,
first rejection or cancellation. Preserve the independent artifact reader,
source-free error behavior, exact-base checks and atomic publication.
Parallelize only disjoint encoding ranges with known checked offsets.

**E · Patch boundary.** [Replay](../crates/kagari/src/engine/source/replay/patch.rs#L54)
stays serial without an explicit Host allowance. Reuse independent lowering
only within that allowance. Preserve [patch verification](../crates/kagari-mir/src/program/changes.rs#L25)
in module order, including supplied statics, selection evidence, optimization,
reverification and binding before advancing. Full-image batches would change
the inputs and failure order. Check a patch that only changes the reader of
an installed static, and an earlier module's late failure against a later
module's early failure. A one-body patch should avoid worker startup and
never enqueue the installed directory.

**Run before accepting each cut.** Hold the compiler, input, worker count
and output fixed when comparing implementations. Repeat serial and parallel
controls in balanced order using fresh processes, and report each route
separately. Record ready jobs per round, time in serial preparation, longest
task, queue or ordered-join waits, CPU seconds, wall time, peak working set
and cancellation latency. Measure with tracing off, diagnose separately.
The [test counters](../crates/kagari-compiler/src/source/work_metrics.rs#L20)
are thread-local. Sum worker counts per request in the [worklist tests](../crates/kagari-compiler/src/tests/source_programs/worklist.rs#L127).
Force helper participation, count hits separately and compare generation
and scan counts with the number of distinct new bodies.
Reject a change that merely moves time into discovery, the next edit or
first execution. Require identical deterministic products, ordered diagnostics,
equivalent source-free runs and unchanged failure cleanup. Exercise skew,
a cycle, a late discovered bridge, shared wrapper, two simultaneous errors,
cancellation then retry, a stale base and a tiny edit. Keep
[existing worker controls](scale-audit/e-parallel.md#falsifiable-checks-for-the-roadmap).
Keep the [time and memory goals](#proposed-operating-targets) unchanged.
A miss needs a new critical-path measurement before further concurrency.

**Precedents.** [Go 1.25.5 parsing](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/noder/noder.go#L24-L68)
bounds concurrent files. [Function compilation](https://github.com/golang/go/blob/go1.25.5/src/cmd/compile/internal/gc/compile.go#L111-L193)
prioritizes large functions and excludes unsafe shared type-size computation.
Kagari's mutable local planner makes the module the natural lowering owner.
[Rust 1.85 code generation](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_codegen_ssa/src/back/write.rs#L1146-L1190)
limits queued work when a producer outruns LLVM. Keep scoped batches and
bounded unpublished results here. [LLD 19.1.7 ELF emission](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/lld/ELF/Writer.cpp#L2607-L2629)
orders dependent relocations and hands off work at assigned offsets.
Kagari must establish shared identities and local pool order before an
equivalent handoff. None of these mechanisms predicts speedup here.

###### Remediation order and exit conditions

Use the [parallel execution constraints](#parallel-execution-across-the-pipeline)
at every owner. These are dependent changes to one model. A passing timing on a reduced
scope cannot retire an obligation. Keep [the target's ownership table](incremental-compilation-model.md#ownership-and-lifetime)
as the authority. Do not start with a larger cache, more context threads,
a new daemon or a persisted copy of the entire MIR.

| Order and owner | Keep and merge | Remove or stop doing | Required evidence before retiring the old path |
| --- | --- | --- | --- |
| A. Edit feedback, Analyzer and Sema | Apply the supplied edit to the existing context and Sema. Preserve the source catalog and identify changed physical and inline owners. Schedule requested diagnostics promptly and complete the fixed root separately | Share owner lookup across lint and Sema. Avoid rebuilding unaffected contexts. For eligible ordinary edits bypass complete module enumeration, graph solving and workspace key recomputation | Versioned error and explicit clean completion, cancellation and shared-context diagnostics. Count visited entries in both the single-context and shared case |
| B. Declaration dependencies, HIR and Sema | Record reads at the existing name, binding, constant and candidate owners. Reuse the update path's user facts. Group old and new bindings before resolving cycles. Keep declarations and bodies distinct | Stop recreating reverse module users and rescanning module sets per constant hop after readers are retained. Retire the workspace-wide body guard only for proven coverage | Add an impl to an empty bucket, introduce a glob competitor or constant cycle, move a declaration and repair an error. Compare cold results and actual reader counts |
| C. Fresh checks, CLI and Sema | Let check and build use the same analysis inputs and body restoration with different requested outputs. Share validated parse inputs and checked supplier facts. Preserve root scope and lint separation | Remove redundant parse ownership where inputs coincide. Avoid collecting reusable records with no possible consumer. Replace bounded prefix churn only with measured useful retention | Cold versus primed checks on the same changed dependency, including errors, reordered IDs, missing or corrupt hints and simultaneous writers. Count candidates, restored bodies, discarded encodes and peak memory |
| D. Fresh output, compiler and linker | Feed proven reusable units to the existing scheduler. A hit supplies concrete dependencies and outgoing demands as well as code. Recompute final placements per application | Skip lowering and passes only on an exact valid unit. Never reuse old numeric assignments blindly. Discard temporary unconsumed representations | Identical deterministic output under matching flags, correct independent source-free execution, changed constant pools, new generic demand, removed demand and malformed supplier rejection |
| E. Live and sustained operation, SDK and runtime | Connect checked deltas to the installed directory. Retain extra concrete reads and obligations until successful adoption. Keep static, Host, native, GC and generation checks | Stop repeated full-root selection after change coverage is complete. Reclaim superseded analysis and scratch without retiring selected execution state | Edit `f` while `g` fails, repair only `g`, reject a stale update and retry. Check old closures, parked frames, ordinary inner calls and memory after repeated edits |

**First implementation checkpoint.** Start with the existing split helper
and root-only control. Associate preparation traces with the exact context
and input revision at submission and completion. Distinguish time queued,
source preparation, import graph, declaration finishing, signature access,
body selection and notification. Expose the completion of the requested
semantic scope through the existing driver or request owner, including a
zero-error result. A clean root needs evidence for all previously required
checks. Exercise [root participation](../crates/kagari-sema/src/program/root/tests.rs#L14)
with an erroneous `admin` outside `server`, then add and remove
`use admin as _`. Compare the root verdict with a fresh check each time.

Profile one root without concurrent edits first. The previous 150 ms
delay exceeded the entire 100 ms first-error goal. Test [immediate
dispatch](../crates/kagari-analyzer/src/cli.rs#L105) for ordinary edits
with cancellation and default lint on. Coalesce superseded
work and retain explicit debounce settings. Update the [LSP contract](lsp-architecture-design.md)
with any default change. Time default-client edit bursts through the
current version's E0229 and repairs through confirmed clean completion.
An explicit zero-delay benchmark alone cannot pass A.

Then bypass preparation for an eligible single-body change with stable
imports, package participation and externally visible facts. Reuse the
existing source and declaration owners. Rebind the new body and positions
including later diagnostics in the file. Never reuse a lowering arena
through an unrelated source ID. If ownership or header independence is
uncertain, take the existing full route and report its reason.
Exit A only if an ordinary edit checks no unrelated bodies and performs
no global header pass. Grow unrelated modules while holding the edit and
its contexts fixed. A correct fast error followed by stale clean status
fails. The tiny leaf must also pass with the feature exercised by the
ordinary client, with no fixture-specific shortcut.

**A · resident checks.** The [split measurements](performance-baseline.md#resident-edit-checkpoint-a)
cover one requested game root and a shared dependency. Default open
diagnostics dispatch immediately. Explicit delays still apply. Main
replaces pending work, promotes a requested root behind open documents,
cancels stale owners independently and holds the worker allowance until
exit. [Root requests](lsp-architecture-design.md) and workspace checks
share capacity. Queue time in traces starts at worker submission. It
excludes time waiting for admission on Main. Use the client clock for
the entire interaction.

- [Preparation](../crates/kagari-sema/src/db/views/preparation.rs)
  rechecks empty cells after claiming work and publishes a complete
  batch before waking waiters. Compare Rust 1.85.0
  [query acquisition](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/query/plumbing.rs#L288-L334)
  and [completion](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/query/plumbing.rs#L148-L177).
  Kagari has one view per projection and disjoint sets of module IDs.
  A cancelled producer releases its claim for retry. No persistent job
  graph or second worker pool is required.
- [A resident edit](../crates/kagari-sema/src/db/edits.rs) can reuse a
  validated signature environment if only one ordinary function block
  changed, the surrounding source and participation inputs agree, and
  the projection still has the same members and declaration identities.
  Leading whitespace may move positions. Rebind against current arenas.
  Use ordinary preparation for recovery, other input changes, uncertain
  signatures and unsupported local declarations. Lint and diagnostics
  select physical and inline owners through the same index.
- [Root completion](../crates/kagari-sema/src/program/root.rs) retains
  membership and sparse logical error counts for one root. Cold checking
  reduces unopened results to counts. Keeping all typed results until
  the next edit had moved their destruction onto that edit. Filling the
  resident body cache in that pass also displaced open functions.
  Coalesced edits accumulate changed members until the next verdict.
  Import or participation changes require fresh membership.
- Red review found that independent inline inputs may share a physical
  origin. Group by actual parse input, reserve supplied IDs, and debit
  errors by logical member. Test removal and reuse across revisions.
  A delayed request for a closed consumer must lose its authority on a
  dependency edit even while its worker is blocked. Check the survivor
  after either a producer or waiter cancels.

**A · resident map ownership.** The [fixed-context comparison](performance-baseline.md#resident-map-reuse)
isolates work that survived a signature cache hit. Changing a literal in
a private helper used to enumerate every physical file, rebuild the
namespace directory, then rebind every signed module. A declaration
such as an enum in the edited file could also rebuild the entire
aggregate catalog. Function checks were already local.

- [Source snapshots](../crates/kagari-source/src/source_database.rs)
  share ordered file maps. An edit carries a weak identity of the
  unchanged remainder for one file and keeps the package environment.
  Consecutive edits of that file may coalesce. A skipped change to a
  second file loses the proof. An unverified fresh snapshot takes ordinary preparation.
- [HIR](../crates/kagari-hir/src/imports/project.rs) checks the actual
  text around an ordinary block, inline extents and reference inputs.
  A digest can reject a change but cannot authorize reuse. At publication
  index the modules storing foreign lowering addresses, including aliases,
  resolution provenance and prelude bindings. A package reachability edge
  alone stores no address. Replace edited units and their real address
  readers, sharing untouched scopes and the reverse index. The old catalog
  stays valid only for its own handles. Ambiguous identities, synthetic
  prefix ancestors, derives and reordered implementations in the edit
  take ordinary preparation.
- [Sema](../crates/kagari-sema/src/db/edits.rs) keeps the original
  ordered inventory and the latest source and local signatures per changed
  file. A new view binds only requested entries to its current catalog
  and owns its checked cells. There is no parent view chain. The initial
  inventory can retain its original checked cells until the next ordinary
  preparation. Nominal, variant and candidate locations change locally.
  Candidate order, semantic identities and visibility stay fixed. A
  fallback captures prepared inputs directly without materializing unused
  rows. Cold workspace keys consume graph order and reject duplicate owners.
  Error counts and pending root members share unchanged entries.
- Compare the [rust-analyzer architecture book](https://rust-analyzer.github.io/book/contributing/architecture.html)
  section on ItemTree and Body (accessed 2026-12-23). Keep summaries
  stable across body edits. Kagari also binds exact lowering addresses
  and revisioned source locations, so sharing the old bound results
  unchanged would misdirect navigation. Use the existing
  [rpds 1.2.1](https://docs.rs/rpds/1.2.1/rpds/) thread-safe collections
  for structural sharing and [elsa 1.11.2](https://docs.rs/elsa/1.11.2/elsa/sync/struct.FrozenMap.html)
  for stable borrowed rows in a concurrently queried view. Insertion
  binds one row without recursive queries. Analysis runs outside the map
  lock. No extra scheduler, persisted representation or editor cache.
- Red review identified duplicate logical owners and unqueried views
  with existing declaration errors. Reject these before projection.
  Compare retained snapshots and clean checks for moving parameter
  labels and inherent methods, duplicate inline inputs, coalesced edits
  across files and cancellation. Preserve actual callable reuse counts.

**Local validation.** Focused Source, HIR, Sema, lint and Analyzer
library and protocol tests passed (56). Select import provenance,
source projections, semantic reuse, root verdicts, navigation and
save/consumer invalidation to exercise the changed boundaries.
The opt-in solver timing test stayed ignored. Active checks passed
for structure, formatting, workspace all-targets Clippy with warnings
denied and diff whitespace. Full workspace and platform matrices
remain CI-only.

**A · cold preparation with shared maps.** The [matched comparison](performance-baseline.md#cold-import-preparation)
isolates the cost of HIR import preparation. With one module declaring
2,048 children, every child also receives the configured prelude.
Observing the entire imported namespace already covers names that are
missing or appear later. Repeating exact-handle checks, observations
and map lookups for each spelling and each namespace amplified the cost
of persistent lookups. The reverse reader index also has a measurable
cold cost. Keep it for localized edits.

- [Catalog](../crates/kagari-hir/src/imports/catalog.rs) owns one node
  for each exact source unit. Derive its logical owner from the indexed
  declaration root. Ordered graph iteration selects representatives
  through the existing module index. Remove the parallel node tree and
  unit-owner map. Source identity, revision and lowering arena must
  still match at independent lookup boundaries.
- [Solver](../crates/kagari-hir/src/imports/solver.rs) keeps facts aligned
  with solver inputs. Publish that vector in order, reusing the same
  allocations after fixed-point history drops. No extra unit vector or
  temporary result map. Unchanged reservations never request a mutable
  path in the shared namespace tree. Reachability needs selected targets,
  so it skips constructing diagnostic provenance for those selections.
- Compare Rust 1.85.0 [glob imports](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_resolve/src/imports.rs#L1318-L1374).
  The resolver selects a module before walking its resolutions. Rust
  tracks glob importers and retains a prelude module. Kagari keeps
  explicit weak bindings and its existing fixed-point observations.
  [Bulk lookups](../crates/kagari-hir/src/imports/resolve.rs) borrow the
  already selected table and observe the full namespace once per walk.
  Keep cancellation, visibility, alias precedence, barriers, ambiguity
  and cycle filtering for each selection.
- Red review found that two occurrences of the very same lowering
  can occupy one exact key. Map sizes cannot prove unique ownership.
  Build the optional reverse address index only when each logical
  identity has one unit. Keep the index with its catalog through
  body edits. This extends its lifetime for catalog-only borrowers
  without retaining a chain of old views. Exercise duplicate occurrences
  separately from two distinct lowerings with the same module name.
- Signature validation used to enumerate every visible trait, struct,
  native type and enum once per module and discard other owners.
  [Supertraits](../crates/kagari-sema/src/typeck/supertraits.rs) and
  [applications](../crates/kagari-sema/src/typeck/applications.rs) now
  select local declarations from the existing visible module indexes.
  Proofs still use the entire visible catalog. Re-exports do not move a
  declaration to another owner. This removes four repeated scans with
  no new cache, scheduling policy or invalidation rule.

**Local evidence.** Across the change, 43 distinct focused tests passed
(12 HIR, 25 Sema, 4 Analyzer workspace and 2 protocol). One opt-in
solver measurement was ignored. The sample covers wildcard and late
prelude exports, cancellation, duplicate and stale units, source
rebinding, visibility, native storage, inherited and applied bounds,
overlay navigation and closed-consumer verdicts. The index test compares
native and trait iteration against a whole-catalog filter and checks
isolation. Follow-up review found no further blocking issue. Structure,
formatting, workspace all-targets Clippy with warnings denied and diff
whitespace passed. Full tests and platform matrices remain with CI.

**A · wide modules and saves.** The [matched runs](performance-baseline.md#wide-modules-and-save-overlap)
separate declaration work, unrelated readers and save admission. An edit
of one helper beside 2,048 child declarations used to resolve all child
paths again. A save immediately after that edit discarded the fact that
only one projected file had changed. Waiting for another worker would
not remove either cost.

- [HIR](../crates/kagari-hir/src/imports/project.rs) uses the prior
  type binding at each actual child name after the existing header and
  graph proofs. Require one strong module declaration with the same
  slot. Relocate owner, origin, target and authored site. On a collision
  discard the partial table and seed all declarations normally. Both
  paths share local items, associated namespaces and strong ordering.
  [Member names](../crates/kagari-hir/src/imports/declared.rs) now group
  definitions by owner, kind and spelling. The list position supplies
  the checked occurrence. Remove the separate occurrence map and the
  temporary child target vectors. Keep the installed impl permutation.
- [Source projection](../crates/kagari-source/src/source_database/projection.rs)
  owns both a direct overlay replacement and reconciliation after full
  discovery. The old equality walk now distinguishes one changed member
  and builds the ordinary replacement from the prior projection. No
  independent file hint travels in the Analyzer build job. Check all
  package scopes, membership, file IDs and module bindings before taking
  the short path. The semantic worker verifies the weak base against
  its last successful view even if other jobs were cancelled. Keep disk
  discovery, Host verification, stale-result rejection and save progress
  semantics. Splitting projection from the physical database keeps the
  source owner within the repository size limit.
- Compare [rust-analyzer 2025-06-02](https://github.com/rust-lang/rust-analyzer/blob/2025-06-02/crates/rust-analyzer/src/global_state.rs#L291-L377).
  It feeds VFS file changes to analysis and resets source roots for
  structural changes. Kagari can receive a newly discovered project
  with changed bindings or Host inputs even when no file was created.
  Reconcile the verified projection instead of trusting a save URI.
- [Lexical indexing](../crates/kagari-analyzer/src/lexical_index.rs)
  merges sorted, unique identifier sets from successive file summaries.
  Keep postings for common names because they store only file IDs.
  Always replace versioned outlines and refresh alias and glob evidence.
  Publication remains cancellable and revision-gated. This independent
  worker still copies index maps and scans physical membership.
- Waiting for an actual [workspace check](../crates/kagari-analyzer/src/check_runner.rs)
  uncovered a second cost hidden by fast repairs. After the game verdict
  the workspace still rebuilt and retained typed modules for every closed
  file, taking another 12 to 14 seconds in the changed package. A repair
  could supersede the run and hide that work. Use the existing Sema
  [streaming check](../crates/kagari-sema/src/db/views.rs) for closed
  batches and root verdicts. The single successful empty-result cell
  belongs to the logical module. After a completed batch, only a truly
  empty diagnostic buffer, including warnings and parse diagnostics,
  can satisfy later closed-file diagnostics without analysis. Zero root
  errors alone cannot. The cell has no typed bodies or source references.
  A verified body edit shares the cell for untouched modules and replaces
  it for the edited file and its inline modules. Ordinary preparation
  starts fresh. Never use it to skip a root obligation, provide a typed
  view, project a prior nonempty result or satisfy an open-file request.

**Review and validation.** Three independent read-only reviews checked
save and cancellation lineage, HIR ownership and collisions, and lexical
posting publication. After review, use direct child keys even for mixed
scopes, test a package change independently of file count, keep unrelated
fixtures unchanged and clarify posting replacement. No blocking issue
remains in the reviewed changes. Further review covered empty-result
invalidation and overlapping claims. The focused sample passed 40
distinct tests across the changes (1 source, 12 HIR, 21 Sema,
2 Analyzer library and 4 protocol). One opt-in solver timing test
was ignored. Coverage includes multi-file
changes, duplicate occurrences, moved module sites, lexical revisions,
declarations and root recovery, overlapping save runs, disk and manifest
refresh, dependency overlays and concurrent waiters. The coalesced
edit test compares closed and open diagnostics to a fresh project,
including a new error after a previously clean module. Structure,
formatting, workspace all-targets Clippy with warnings denied and diff
whitespace passed.
Exhaustive tests and platforms remain with CI.

**A exit · resident edits.** The [exit measurements](performance-baseline.md#resident-edit-exit-measurements)
cover versioned errors and repairs, the shared package, root-only
consumption, concurrent saves and retained source inputs. The resident
leaf controls pass the 1M latency targets on the split workload.
Earlier unrelated-growth controls and the final direct counts establish
the work boundary for an eligible, warmed edit. A root request is still
required to establish a clean root. Keep the measured costs of cold
inputs, local width and explicit disk refresh separate.

- One physical edit can change a function inside an inline module.
  For example, changing a return literal inside `mod inner` changes
  the enclosing file too. Compare the unchanged prefix and suffix once
  for the physical text. Require a corresponding executable block in
  one logical owner, matching physical inputs for the entire batch,
  stable module identities, declaration facts and reads. Rebind all
  logical owners. The [root test](../crates/kagari-sema/src/program/root/tests.rs)
  checks an inline repair with other outstanding errors against fresh
  verdicts, open diagnostics and closed diagnostics.
- A [streaming verdict](../crates/kagari-sema/src/db/views.rs)
  was disabling the body memo even for a previously edited, warmed
  file. Use the existing projected replacements to keep memo access
  for edited files. Cold unrelated files still stream without filling
  the memo. A closed waiter rechecks successful empty diagnostics
  after acquiring its claim. Only a typed result satisfies an analysis
  request. Preserve independent root admission and cancellation.
- A [source-cache slot](../crates/kagari-sema/src/db/source_cache.rs)
  now replaces the prior allocation for one ID. The ID alone proves
  nothing about reuse. Retain the allocation and compare it and the
  actual parser limits. Drop the redundant allocation key and hash.
  Alternating projections for the same ID in one database can miss.
  Outstanding views own their own immutable products.
- [rust-analyzer 2025-06-02 VFS](https://github.com/rust-lang/rust-analyzer/blob/2025-06-02/crates/vfs/src/lib.rs)
  separates changes to supplied inputs from downstream processing.
  Kagari also has to reacquire unreported disk edits on save. Reuse
  [module outlines](../crates/kagari-package/src/modules.rs) only
  from a successful default parse with identical bytes. Share the
  immutable disk input with the physical database instead of converting
  through owned strings and a second map. Reapply physical identity,
  path restrictions, input budgets, cancellation, child lookups and
  overlay precedence. Reject conflicting physical keys for the same
  logical path during capture. A scan is not an atomic filesystem
  snapshot. A graph retains its captured outlines through replacement,
  with no links to older graphs.

**Boundaries after A.** A large edited document still pays for parsing,
lowering and binding current typed results. A cold or evicted body
requires analysis. An address reader visits its own scope. Independent
lexical publication still scans membership. A save still refreshes
disk inputs and can delay feedback. A cancelled batch supplies no
partial clean evidence. Nonempty diagnostics or mixed demands may
require further checking. None of the controls establishes 10M,
all-layout, cold-build or live-runtime acceptance. B owns declaration
changes, participation and candidate dependencies. Keep full preparation
when ownership, syntax, local declarations or headers are uncertain.

**Exit review.** Three read-only reviews covered physical and inline
ownership, discovery freshness and retention, and demand-specific
claims. Hoist leading whitespace comparison out of the logical module
loop and reject a path observed under conflicting physical keys. Retain
the exact allocation check on source-cache replacement. No outstanding
blocking finding. The exit sample passed 32 library tests (2 Source,
2 Package, 2 HIR, 20 Sema and 6 Analyzer) and 4 Analyzer protocol tests.
It exercises stale and malformed input, alternate child paths,
projection and parser settings, cache eviction and snapshot survival,
coalesced edits including an inline repair, cancellation of either
side of a claim, empty-result sharing and fresh typed demand, save
preemption, consumer invalidation and overlay access. Structure,
formatting, workspace all-targets Clippy with warnings denied and
diff whitespace passed. Full workspace tests and platform matrices
remain with CI.

**B exit · declaration dependencies.** The [declaration measurements](performance-baseline.md#declaration-dependency-measurements)
separate the first diagnostic from a failing or clean root and from a
checked update against an installed program. Previously a return-type
change inside one file discarded the workspace key and revisited the
entire game. Two direct callers can now report the new type and then
clear both errors without checking the other modules.

- [HIR](../crates/kagari-hir/src/imports/project.rs) records reverse
  address, lookup and participation edges when publishing a graph with
  unambiguous owners. They answer different questions. A package can
  participate without supplying a name. A failed lookup can become a
  successful one without having had a target. Compare additions and
  withdrawals together, then close the affected imports through aliases,
  globs and cycles before solving. Keep reference-only readers terminal.
  The [update planner](../crates/kagari-sema/src/program/update.rs)
  consumes the participation index after checking the installed closure
  and dependency order. This removes two reconstructions of reverse users.
- [A direct document edit](../crates/kagari-sema/src/db/edits.rs)
  can change a non-generic script function with stable name, visibility,
  async status, lookup inputs and surrounding declarations. Rebind source
  handles including installed package prefixes. Collect consumers while
  relocating foreign bindings. Check the owner's new signatures against
  the coherent catalog. Refresh root and diagnostic evidence for every
  logical owner and every binding consumer. For body reuse, include the
  revised contracts of the owner and resolved expression and place names.
  Keep only the latest change per definition against the shared base.
  Nested captures and constant prerequisites without sufficient evidence
  lose reuse. Never export the base workspace identity as current after
  a contract change. Other edits retain the ordinary declaration path.
- [Candidate collection](../crates/kagari-sema/src/aggregates/candidates.rs)
  records a trait and receiver head on the worker's scoped view before
  selecting a winner. This includes empty and failed lookups. Unknown
  receivers read every head of their trait. A blanket change affects all
  its readers. [Trait edits](../crates/kagari-sema/src/db/edits/candidates.rs)
  still run declaration and coherence checks. For an isolated addition,
  removal or replacement compare both sets of implementation signatures,
  including both heads of a replacement. Carry only unaffected modules'
  completed evidence across this boundary. Never reuse an old typed
  module as a result for the new graph. Missing evidence, general catalog
  reads, restored bodies and uncovered associated items stay conservative.
  An old projected view supplies the evidence without binding all its rows.
- [Constant users](../crates/kagari-sema/src/program/update/declarations.rs)
  remain owned by lexical resolution. Group them by provider so local
  chains can probe existing keys. On a constant change join the imported
  postings once for the selected modules, then follow canonical identities
  until no new owners remain. Drop that scratch with the update. Reject a
  cycle through ordinary checking before admitting an update.

The [rustc incremental guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
describes checking previous dependencies before reusing a result.
[Rust 1.85 trait lookup](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs)
combines simplified receiver types with blanket candidates. Kagari uses
its existing solver, receiver classification and module evidence. There
is no persistent query graph or second applicability test. The resident
evidence belongs to one immutable view and its proven projections. Disk
query validation and live installation remain independent.

**Limits and review.** The three reviews covered callable reuse, candidate
reads and graph propagation. One witness removed an impl and the newline
ending a line comment, swallowing a following glob target. Preserve the
prefix bytes ahead of surviving code. The [root regressions](../crates/kagari-sema/src/program/root/tests.rs)
compare warm and fresh results for this case, alias and owner repairs,
previously empty buckets and changes of receiver. The [update tests](../crates/kagari-sema/src/program/update/tests.rs)
check a glob conflict, a move to another provider, shadowing and cycle
rejection followed by repair. Integrated reader selection into the
cancellable relocation walk. No open correctness finding from review.

The root visit count excludes sibling names copied in a wide installed
prefix, address relocation, and lexical resolution within a selected
module. Broad declaration changes still build headers. Full update
admission still inspects the installed closure. A fresh graph pays for
its reader index. Retain those costs in C's cold and primed controls.
This checkpoint covers the B row above. The full target model and 10M
latency goals remain separate.

B local checks passed 11 HIR and 34 Sema tests covering imports,
root verdicts, candidate selection, updates, cache behavior and
overlapping diagnostics. The explicit import-solver measurement was
ignored by its test attribute. Four Analyzer protocol controls passed
for overlay access, save preemption and dependency invalidation.
Structure, formatting, workspace all-targets Clippy with warnings denied
and diff whitespace passed. Full workspace tests and platform matrices
remain with CI.

**C exit · fresh project checks.** The [fresh process controls](performance-baseline.md#fresh-project-checks)
isolate discovery, optional body capture, parallel work, retained analysis
and delivery verification. The [session contract](architecture.md#local-compiler-sessions)
describes the ownership and lifetimes.

- [Discovery](../crates/kagari-package/src/modules.rs) can yield a successful
  physical parse once. [Sema](../crates/kagari-sema/src/db/source_preparation.rs)
  checks exact text, options and exclusive ownership before rebinding.
  Recovery, changed settings and independent source identities do not borrow
  stale diagnostics. Parallelize independent physical lowerings and assign
  inline identities in order. Do not hold speculative syntax for builds
  eligible for a delivery hit. Even releasing it immediately before
  verification left a measured peak regression. On a miss these builds
  reparse immutable captured inputs on the lowering workers.
- [Package requests](../crates/kagari/src/engine/source/driver/incremental.rs)
  use the same root snapshot, supplier matching, body restoration and
  diagnostic mapping for check and build. A later root needing this supplier
  justifies a retained check. Otherwise workers can release checked tables
  after collecting diagnostics. Skip replay capture, in-memory memo entries
  and constant detachment with no consumer. Keep declaration uniqueness,
  constant keys for disk reads, ordered errors, cancellation and the same
  [export validation](../crates/kagari-sema/src/program/exports.rs).
  Lint retains typed facts separately. There is no second evaluator.
- [Managed histories](../crates/kagari-cli/src/project/store/sessions.rs)
  have one scope per selected supplier and profile for both commands.
  Keep toolchain, provider and dependency validation. Check opts in and
  publishes successful hints only. It creates no executable or delivery
  manifest. Sample new misses by stable key rank before recording reads.
  Probe all prior candidates first. The bounded history still reaches
  4,096 hits on the split edit. Low encodability can underfill the budget.
- The [Rust parallel compiler guide](https://rustc-dev-guide.rust-lang.org/parallel-rustc.html)
  describes parallel front-end work, and [Cargo check](https://doc.rust-lang.org/cargo/commands/cargo-check.html)
  stops short of final code generation (online guides consulted alongside
  the pinned [query precedent](architecture.md#local-compiler-sessions)).
  Kagari already schedules ready modules. Reuse that worker allowance and
  its ordered collection. A checked supplier is scoped to the current
  acquisition. Persist only optional validated body records.

Three independent reviews covered the store, input ownership and exports.
Corrections preserved SDK error codes, allowed cleanup of previously claimed
output-specific histories without reading them, moved cancellation ahead of
root lookup, removed unconsumed replay capture and false HIR hits, and
counted only eligible headers for sampling. The storage test interleaves
two checks and clean with publication. A second review caught an early
return on a per-root store error. Complete that unit and report later
independent roots. A mismatched owner in a three-root workspace exercises
an incomplete root, a source error and a success together. The parallel
diagnostic oracle now uses discovery parses and two failing dependencies.

Local selection covered 91 library cases across package inputs, CLI flags,
root selection and storage, SDK supplier rebinding, Sema preparation,
scheduling, persistence, root verdicts and updates. Five toolchain cases
covered workspace diagnostics, lint scope, Host contracts, shifted body
locations and application execution. A separate two-root process control
shared one supplier, shifted a declaration, compared primed errors with a
serial clean check, repaired truncated histories and ran simultaneous
writers. Failed roots left their histories unchanged. Conflicting public
globs failed at import resolution with E0106. The same code and positions
appeared without reuse. These tests exercise cancellation and retry
behavior. Cancellation latency was not timed. All selected tests, structure,
formatting, workspace all-targets Clippy with warnings denied and diff
whitespace passed. Full workspace tests and other platforms remain with
CI. The 10M runs and statistical acceptance remain open.

**D · Fresh output and lifetime boundaries.** At entry to D, source
discovery alone exceeded the primed check budget on the split input. A fresh process still
reconstructs the selected graph and checks tens of thousands of bodies.
Reducing this requires evidence of unchanged inputs and reusable semantic
results at package boundaries. Raising the worker count or history size
does not establish that evidence. Both source acquisition and independent
delivery admission also count against the build budget. Keep them visible
beside lowering and emission. No executable reuse was added in C.

The [fresh-output measurements](performance-baseline.md#fresh-output-after-a-dependency-edit)
separate worker scheduling, cross-thread destruction and the cost of a
second representation. Follow the [same Go and LLD precedents](#parallel-execution-across-the-pipeline)
for independent jobs and deterministic placement. The
[Rust monomorphization collector](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html)
also separates reachability from codegen partitioning. Kagari additionally
charges recursive expansion in first-demand order, including inherited
methods. The [mimalloc design](https://github.com/microsoft/mimalloc#readme)
uses per-page free lists for remote frees. The single `kg` executable uses
mimalloc 0.1.52 (libmimalloc-sys 0.1.49) on all platforms. `kg compile`
and `kg build FILE` share one explicit compilation path. The default CLI
build includes [Cranelift JIT](spec/toolchain-tools.md#native-execution-options).
`kg run` defaults to the VM. Embedding hosts retain allocator control and
opt into JIT separately.

On Windows, the merged CLI and the standalone compiler produced identical
artifacts and JSON for [value-struct](../examples/syntax/value-struct.kgr)
as a single file, module tree, application and library using the same release
compiler. Local tests covered CLI parsing, formatting, explicit inputs,
host contracts, VM-only builds and execution mode selection. Full workspace
tests and platform coverage remain with CI.

**Pending allocator measurements.** Compare release `kg` with a system
allocator control on Windows, Linux and macOS. Within each platform, fix
revision, toolchain, inputs and cache state. Interleave cold project builds,
private edits, exact hits, checks and explicit `kg compile` runs. Test one
worker and default parallelism where applicable. Verify identical outputs
and report wall time, CPU time and peak resident memory. Earlier Windows
measurements showed higher peaks for checks and exact hits. Other platforms
remain unmeasured.

**Implemented boundary.** Only independent initial owners of a complete
application use scoped workers. The scheduler moves existing states, gives
each worker a local view of shared checked declarations and publishes in
compilation order. Later rounds and patch plans stay serial. An inherited
default method can consume a shared counter in two different modules.
The [fork test](../crates/kagari-compiler/src/tests/lower.rs) varies the
work split, repeats an exact key and checks the 1,024/1,025 boundary
and authored failing call. It exposed a function-wide diagnostic span in
method planning. The active operation now supplies that location and
the location for semantic type growth. Simultaneous local failures use
the earliest module even if the later expansion fails in fewer steps.

- Remove the second owner lookup on delivery, a duplicate concrete key
  clone, repeated ABI searches and an unused supplementary root list
  whose callers always passed an empty slice. Keep public roots, layout
  commitments from removed calls and installed references in their owners.
  Validation retains module-local interface lookups. Complete linking
  indexes the exact checked keys in the export walk and still checks
  owner visibility, instantiation, retained demands and operands.
- Move source-independent MIR and matching pass options across the
  [prepared boundary](../crates/kagari-compiler/src/source/program.rs). An
  output without source documents releases checked inputs before capturing
  MIR evidence and verifying the executable.
  Parallel original validation publishes in order and finishes before
  any pass. Preserve both original and transformed checks. The optimizer
  can delete invalid instructions or introduce new ones. Suspension
  requires the original liveness. A shared function mask replaces per-point
  root snapshots. Charge the mask once, retain the liveness and debug
  budgets and project roots at inspection. No serialized root, GC,
  access, cancellation or independent verifier changes.
- Release instruction, span and scope growth capacity once the block
  terminates. Size the inline field list to fit the other large MIR
  variants and preallocate wider literals. Four fields now spill.
  The focused construction control showed overlapping timings. Keep
  both upcast types after a separate trial failed to reduce peak.
- Assign canonical wrapper slots and module ranges before lowering
  Compact bodies. Local pools and foreign edges remain ordered. The
  assembler reserves the final function count and joins by module.
  Patch reference numbering stays serial. Full builds have no patch map.
  The [worklist contract](../crates/kagari-compiler/src/tests/source_programs/worklist.rs)
  requests the same bridge from two modules, adds a late generic body,
  cancels before optimization and retries. Count distinct lowered and
  scanned bodies and compare serial and parallel artifacts.

**D · Cross-build ownership.** Replaying 2,435 first-wave planner
states saved about two seconds but raised peak memory by about 1.5 GiB.
Reject the copy. The [Rust compiler development guide on incremental
compilation](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html)
(online edition, red-green algorithm) preserves the order of reads and
distinguishes validity from having a stored result. Kagari's
[discovery](../crates/kagari-compiler/src/source/program/discovery.rs)
consumes origins and [requests](../crates/kagari-compiler/src/source/program/update_requests.rs)
retain only first origins. Final calls cannot reconstruct that order.
A dead generic call can still have consumed an expansion step. Avoid
another dependency graph, scheduler, persistent IR or portable format.

Use the committed artifact as the only store of function products.
The [root session](architecture.md#local-compiler-sessions) proves the
entire demand-producing input unchanged, including evidence, captures,
substitutions, ordered requests, policy and erased commitments. Separately
rebuild independent changed roots. For example, changing a private
literal can move constants used by an unchanged caller and shift the
positions of later functions in the file. Rebuild the module's slots
and export tail, and adjust origins before complete verification.
[Equal words](performance-baseline.md#distinguishing-relocation-from-code-changes)
cannot authorize reuse. A changed demand or an inconclusive comparison
returns to full planning before any ancestry is reused. The fork test
supplies a valid prior application at 1,024, changes an independent leaf
and adds demand 1,025. Both worker counts must still reject the same call.

- Delete redundant admission of checked source by using the complete
  current baseline. Only static roots enqueue new initializers. Reuse
  the change planner, emitter and existing publication transaction.
  Retain the independent reader, recursive limits, cancellation and
  final verification. No additional portable checks or release changes.
- Review found indirect ordering layouts, ambiguous document origins,
  mismatched SDK records, diagnostics stripped by admission and late
  observer notifications. Share the direct-order rule with lowering,
  check physical identity before accepting unchanged text and bind the
  record to the artifact. Admission reports discarded debug data locally.
  Notify once before each affected stage, even across a retry. Restrict
  pool rewriting to edited owners, skip unchanged offsets and keep a
  single output record within the existing local frame budget.
- [Measured reuse](performance-baseline.md#cross-build-function-reuse)
  now skips 71,508 bodies on the split edit. The
  [general model](incremental-compilation-model.md#new-process-existing-build-products)
  still requires full planning for changed demand graphs, including a
  change to a generic body. Retained-source and checked-library builds
  also take the full path. Keep the [multi-root control](scale-audit/g-libraries.md#step-19--shared-diamond)
  separate. The 2 s target, memory envelope, statistical acceptance and
  10M remain open. The previous 1.1% forced build and check slowdown
  was a small-sample signal. Keep both controls in the paired comparison.

**D · Cross-process acquisition, admission and verification.** See the
[paired measurements](performance-baseline.md#cross-process-preparation-and-verification).
For a change from `11i64` to `19i64` inside one dependency, actual MIR
lowering took less than a millisecond. Most remaining work occurred before
lowering or while reopening the old and new programs. Follow the
[ordered worker precedents](#parallel-execution-across-the-pipeline) and
the [rustc incremental guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
(online edition). Distinguish evidence that an input is unchanged from
availability of its value. Kagari can compare a decoded export directly to
a live verified graph. A previous process supplies neither that proof nor
a complete reusable set of semantic decisions. Keep the following owners.

- The package reader opts into concurrent sibling reads. Read both file
  candidates, check representation bounds and prepare independent parses.
  Publish files, identities, diagnostics and callbacks in the original
  depth-first order. Keeping a worker occupied
  for a whole subtree left acquisition near 1.04 s. Staging all siblings
  reached 0.31 s but could retain every duplicate parse. Limit each active
  sibling batch to the effective worker count and defer syntax transfer
  until both duplicate checks pass. Serial suppliers retain their contract.
  Exact-hit candidates still release discovery syntax to bound retention.
  A miss reparses the captured bytes. Never infer source equality from time.
- Sema schedules independent module checks of complete program evidence,
  using the current request budget through the SDK. Publish admission
  only on ordered success. Partial member selection stays serial. Use
  inferred operand types for strict expression completion and borrow leaf
  types. Preserve traversal for unknown recovery, control flow and
  cancellation. No second persisted semantic representation.
- Compact closes the catalog and closure graph before independent function
  proofs. Group adjacent bodies for ordered handoff. Preserve per-body
  budgets and earliest errors. Optional diagnostic loss is monotone within
  each worker and across publication. A late rejected watch also removes
  earlier optional masks. Patch verification stays serial.
- Independent previous outputs and exact hits require complete verification.
  Reuse the verified executable without restoring optional source data.
  Fresh delivery still decodes the actual envelope and links suppliers.
  [Whole-graph equality](architecture.md#compact-verification-boundary)
  removes one duplicate proof. A different graph goes through the full
  verifier. A publication ticket consumes the checked bytes and kind.
  The comparison grants no authority to hashes or future processes.
  Retained-source builds, changed demands and library pairs keep their
  existing fallback. No wire, ABI or rejection rule changed.

Three targeted reviews covered discovery, semantic evidence and delivery.
They prompted bounded sibling batches, delayed duplicate handoff,
request-scoped jobs, recovery traversal, cancellable row comparison and
worker-local diagnostic downgrade. At this checkpoint a small edit still
opened every selected body. Reuse requires positive dependency and
environment evidence for those bodies, including failed lookups. Do not expand function history,
skip discovery or relax independent admission to meet a timing target.
The largest observed empty-target process exceeds 4 GiB by 7 MiB.
Profile coexistence of assembly inputs, output and independent decoding
before adding memory policy. Isolate file-open contention and worker
startup on unchanged inputs before changing concurrency again.

**D · Cross-process semantic results.** See the
[split measurements](performance-baseline.md#cross-process-semantic-reuse).
Of 48,288 body checks in a cold selected closure, the previous build
could restore 4,096. Opening the other 44,192 just to reproduce a clean
verdict dominated the edit even after 71,508 output functions survived.
The [rustc incremental guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
(online edition) distinguishes proving an unchanged result from loading
its value. Apply that distinction at Kagari's existing package boundary.
The package hub includes all members, even uncalled functions. Use the
same current snapshot and normal reachable-program checker. There is no
persistent dependency scheduler or increase to history or entry budgets.

- Move the exact source comparison ahead of body checking. For a build,
  the first changed dependency selects a candidate closure. Keep the
  already compared document prefix. Recheck the selected closure and
  require every difference to match the existing independent-block rule.
  The full application record still owns placement, demands and delivery.
  Bind the selected compiler input to its current catalog and original
  root. Never turn that dependency program into a complete application.
  On an inconclusive comparison or failed rewrite finish the application
  using the same immutable physical capture. Keep shared batch supplier
  handoff, retained sources, library pairs and whole-program verification
  at their owners.
- For an incremental diagnostics-only check, retain the successful root
  verdict inside its existing query frame, after reserving room for the
  selected body records. Bind the full package environment, requested
  root, ordered members and all direct participation edges. Compare the
  actual text outside paired ordinary function blocks. A change in two
  packages or a header forces ordinary root checking. A clean exact
  comparison can skip all bodies. A failing request never publishes.
  Keep the body codec for consumers needing typed facts, including
  changes outside that boundary. A build alone does not prime a check
  verdict. No compiler snapshot, HIR or live proof crosses processes.
- Keep private compressed sources under the same trust and clean boundary.
  Invalidate disposable older query payloads through the seal domain.
  The root gets first use of the existing bounded read budget. Skip an
  oversized verdict without dropping selected bodies. Independent
  source-free, observer, cancellation and ordered error contracts remain.
  The SDK now supplies the selected root identity when opening a body
  session. Remove the redundant driver session wrapper and use the
  single environment identity for both consumers.

Three independent reviews covered semantic validity, output binding and
storage. They prompted explicit root and catalog checks, unambiguous
graph framing, early budget checks, exact-hit observer handling, root
read priority and retention accounting at saturation. The SDK control
compares a valid changed supplier with independent cold output. It also
exercises identical input, a changed supplier signature invalidating its
caller, edits to two packages, damaged query bytes and a truncated
application. Compare diagnostics including code, range and excerpt.
The SDK caught over-invalidation when the loaded catalog also contained
unused platform sources. Require coverage of every acquired script owner
and keep dormant providers bound by the compiler environment. The same
two-function dependency test passes with a separate fresh session for
each request. The frame boundary test checks exact fit and one byte over
the available space while retaining an existing body record.

**D · Physical inputs and delivery.** See the
[split measurement](performance-baseline.md#physical-inputs-and-delivery).
Even a clean check still built 2,495 lowerings and a complete import graph
before it could discover that no bodies needed checking. The old image
also paid for an installation predecessor and delivery rediscovered
relocations already identified by verification.

- Keep discovery authoritative. Go 1.24.0
  [bounds concurrent package preloading and drains it before leaving the operation](https://github.com/golang/go/blob/go1.24.0/src/cmd/go/internal/load/pkg.go#L975-L1013).
  Kagari discovers inline and external declarations throughout the file,
  so it still parses the complete current text. Reuse helpers across a
  wide subtree instead of creating threads for each batch. The caller
  keeps one bounded window per wide list, serializes narrow lists and
  publishes in DFS order. Read both candidate paths. Keep byte limits,
  containment, physical identity, duplicate checks and parse diagnostics.
  Never retain all sibling parses before duplicate detection.
- Apply the [rustc distinction between proving a result and materializing it](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  (online guide) to the existing check and build witnesses. Move comparison
  ahead of HIR. An unchanged check needs no analysis graph. On an edit,
  project the current capture with the ordinary source projection and
  package scopes. Retain providers and all dependency aliases and preludes.
  Replace whole-graph ordinals with ordered physical bindings and logical
  members per document, including direct participation by identity.
  Require all differences to pass the existing block comparison in the
  checked closure. Discard stale private data through the environment
  domain. No new persistence, disk scheduler or portable format.
- Verify an old image before checking the candidate dependency. Reuse
  the slot and contract index for offline rewrites. Only live directories
  need publication identity, storage history and extension admission.
  Use the existing verified relocation candidates for delivery. Editable
  input still decodes its words. Preserve independent whole-image
  verification after assembly, supplier linking, export comparison and
  fallback verification, as well as exact-hit verification.

Three focused reviews covered discovery, semantic projection and delivery.
A panicking reader could strand a nested request behind a failed sibling.
Transfer its panic to the ordered publisher and keep the helper available.
Bound shape growth while writing each identity and edge. Check projection
identity before using the returned view. A full retry must neither replay
progress notifications nor pick up new limits from a reentrant observer.
A damaged old application exposed eight checks for six bodies. Moving old
admission before candidate type checking restored six. A declaration or
demand change can still discard a speculative projection. The complete
root owns final errors and output.

With only the publication pass removed, 20 fresh-process edits still
cost 2.035 s P95. Reconstructing the old executable fingerprint solely
to match the source record cost 101 ms. Bind the existing private record
at the point where the linked delivery is compared to the live verified
graph. Hash the length-delimited record, root and ordered companions once
per side. Reject a bad association before preparing a dependency view.
Do not issue a record for a different but independently valid graph.
Keep the executable fingerprint for its ordinary SDK consumers. Update
the CLI and benchmark users of the unpublished package product API.
Cancellation during binding must preserve the pending record. The SDK
test submits a different valid image before the matching one, requests
the record twice and verifies one successful transfer. A separate
non-block edit exercises the reentrant retry even after a damaged
delivery can be rejected earlier.

The first five cold builds peaked at 4,099.4 MiB. Sampling located the
overlap between checked source and evidence capture in both incremental
and forced compilation. Move the existing prepared boundary to the last
source read. The compiler owns the unverified inputs, pass options, worker
budget and cancellation token. MIR consumes the body associations and
captures the original evidence immediately before linking. Keep the
optimizer notification after evidence capture, including cancellation,
and retain source when attachment or inspection needs it. A further
review caught that the four-worker success case would have stopped at
preparation after the move. Verify both schedules and export once.

The split 1M CLI sample meets the latency objectives for this edit.
With 20 fresh processes per case, P95 was 1.957 s through a verified
KAPP, 0.635 s to E0229 and 0.659 s to a confirmed repair. The maximum build took
1.967 s. Five empty-target builds peaked at 4,019.1 MiB after the move.
The mean of two first edits moved from 3.322 to 1.939 s.
Only 389 of 2,495 physical lowerings ran and the compiler replaced one
of 71,509 executable functions. On the first edit the narrower workspace
lost 45 body hits. Keep conservative invalidation. The next width edit
restored 345. Checking after only a build still needs a full check.
Whole-image admission, assembly and delivery now dominate this edit.
Other layouts, 10M and sustained operation remain in the scale
scorecard. Live operation belongs to E.

**D local validation.** For discovery and delivery, 59 selected cases
passed across package discovery (13), worker ordering and cleanup (3),
Sema persistence, roots and settings (9), compiler scheduling and demands
(8), MIR evidence (5), SDK generations and observation (7), bytecode (8), CLI
integration (5) and concurrent publication (1). The ignored worklist benchmark is
separate. The smaller 24 deliveries matched forced builds. The split
1M run matched the byte, diagnostic and source-free execution controls.
Both small split profiles also rejected a truncated supplier with V-FILE.
Structure, formatting, workspace all-targets Clippy with warnings denied
and diff checks passed. Full tests and platform matrices stay with CI.

The semantic reuse checkpoint passed eight
Sema persistence and root tests, eight compiler cases for closed edits,
demands and worklists, seven SDK generation and observer tests, five
CLI project cases and competing publication. The ignored worklist
benchmark is separate. The SDK selection and the real CLI measurements
were repeated after narrowing the dormant-module guard. Full workspace
Clippy with warnings denied, structure, formatting and diff checks
passed. Full tests and platform matrices remain with CI. No carried
test failures. Check-only forced timing and first-check overhead remain
small-sample observations in the performance baseline.

The earlier cross-process run passed package discovery
(12), worker ordering and cleanup (3), Sema inference, recovery and
scheduling (20), compiler admission, worklist, demands and statics (19),
artifact and verifier controls (5), CLI project integration (5) and
competing publication (1) and SDK generation, observer and static
reload controls (9). The ignored worklist benchmark is outside
this selection. The new two-group failure control checks the function,
PC and reason against serial verification. A later invalid watch also
has to clear masks on the earlier parked body. The small project repeated
six successive edits in dev and release, as KAPP and as a root plus
three KBC suppliers. All 24 sets matched independent forced builds
byte for byte, including the fallback and return to reuse. The structure
check, formatting, workspace all-targets Clippy with warnings denied and
diff check passed. Full tests and platform coverage remain with CI.
That run did not sample either CLI P95 or 10M acceptance.

The cross-build checkpoint passed 10 selected
compiler cases (including the expanded fork, static and changed-demand
controls), one verifier watch case, nine SDK tests for generations,
observers and static reload, the competing-publication test and five
CLI toolchain tests. The ignored worklist benchmark was not selected
for timing. The scale control uses real CLI processes instead. Three
independent reviews covered proof, image assembly and storage. The
post-review controls compare a mismatched valid image, damaged image
and record, shifted origins, changed constant sharing, indirect ordering
and added or removed demand. The local structure check, formatting,
workspace all-targets Clippy with warnings denied and diff whitespace
passed. No known failing selections. Complete tests and remaining
platforms stay with CI.

The preceding parallel layout passed 87 selected compiler
cases, 34 ordered-worker, executable ABI and MIR cases, four artifact
cases and the SDK retained-graph case. These exercise original and
transformed verification, first-error ordering, canonical encoding,
suspension, erased demands, native rejection and installed references.
The independent Compact composition control, incremental driver and
observer checks and five CLI toolchain cases also passed during D.
The compiler controls now select actual foundation providers including
result and alloc, and disambiguate a same-name function by its module.
Regenerate the local mixed artifact with
`uv run python scripts/check_features.py --emit-mixed` before the
source-free tests. No carried build failures. Structure, formatting,
workspace all-targets Clippy with warnings denied and diff whitespace
passed. Full tests and other platforms remain with CI. Queue delay and
cancellation latency were not measured. The boundary tests exercise
cancellation and retry, not responsiveness.

**E · Resident publication and sustained operation.** The
[1M measurements](performance-baseline.md#resident-publication-and-sustained-edits)
isolate preparation from execution. Changing a single leaf already checked
few bodies, yet SDK replay assigned a fresh document identity, rebuilt the
source view and selected all 2,495 reachable modules for comparison.
Preserving the edit alone still left 104 ms per update in program checking.
On the same 100 supplied changes the combined cut brings median publication
from 207.3 to 37.0 ms and P95 from 217.3 to 40.3 ms.

- [SDK replay](../crates/kagari/src/engine/source/replay.rs) retains the
  winning declaration view with its checked program and admission. A
  one-document replacement goes through the existing Sema edit mechanism.
  A directory reload must still acquire the requested tree. If both
  combat and loot change and loot fails checking, fixing only loot on
  disk publishes both changes against the last winner. Failed supplied
  buffers are discarded. Stale candidates cannot acknowledge other edits.
- [Program checking](../crates/kagari-sema/src/program.rs) inherits order,
  dependency edges and file slots only for a direct body replacement
  against the exact preceding catalog, unchanged root and known, equal
  workspace. The predecessor link is weak. Capture catalog-bound member
  slots during checking and merge the changed slot once in diagnostic
  order. Unchanged lexical facts bind to current addresses using the same
  signature projection as supplier adoption. Inline siblings, local
  constant sites, signature changes, additions, multi-file edits and
  mismatched predecessors take ordinary comparison.
- The [Rust compiler guide on red-green evaluation](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation.html)
  separates input stability from output equality. Here a checked block
  projection proves stable participation. No persistent query graph is
  needed. [Java SE 21 JVMTI class redefinition](https://docs.oracle.com/en/java/javase/21/docs/specs/jvmti.html#RedefineClasses)
  distinguishes active frames from future invocations. Kagari also pins
  selected closures, queued Futures and provider leases. Ordinary inner
  calls still follow current publication. Installed concrete applications
  and obligations keep their existing owner. Patch lowering stays serial
  under the Host allowance and enters MIR verification, selection,
  optimization, reverification and binding in module order. No workers
  start for one changed body.
- The three focused reviews found a draft/writer revision collision and
  loss of supplier results on scratch release. Detached edits reserve the
  high bit and allocate checked process-wide ordinals. A database writer
  keeps consecutive low-half generations. Release local checked rows only
  on exclusive ownership with no suppliers or persistence session.
  Retain the latest projection per changed document, never a predecessor
  chain. Source capture polls cancellation. Dense member rebinding,
  source regrouping and compiler admission still visit all members.
  Removing those costs requires migrating their consumers. Keep
  independent Compact checks, static imports, authority and generation
  validation at their current boundaries.

The follow-up rotation ran 100 pairs of leaf and shared-core edits,
100 private body edits and 20 additions. Private publication P95 fell
from 210.8 to 39.8 ms. Shared-core P95 fell from 231.5 to 79.0 ms.
The median for new declarations rose from 232.6 to 237.7 ms. Declaration
fallback and retained-view cost remain open. Working set changed by less
than 1 MiB between updates 25 and 300, then rose 93 MiB with additions.
Follow the existing sustained-operation controls for attribution across
actors, different files, GC and long-lived old instances. Cold eager JIT
installation remains expensive. The traced single game spent 245.5 s
in native definitions across the run. This checkpoint neither changes
JIT policy nor certifies all Step 20 layouts or 10M scaling.

**E validation.** The focused source, Sema, SDK, MIR and compiler
runs passed (54 test executions including both async configurations).
They cover revision-bound locations, supplier constants, ordered errors,
installed static readers, concrete demands, stale publication and retry,
retained callers, reentry and parked frames across collection. Initial
async assertions attributed zero native entries to submission. Count
the synchronous cold Future factory separately from interpreted resumption
and assert that observed drives add no entries. The runtime was unchanged.
The disk error control preserves the rules dependency to reach E0229.
Focused review of the two fixes found no further blocker. Structure,
formatting, workspace all-targets Clippy with warnings denied and diff
whitespace passed. No carried build failure. Full tests and platform
matrices remain with CI. Cancellation latency and concurrent editor
queues were not timed in the serial SDK measurements.

**Existing regression owners.** Extend the closest cases rather than copying
their matrices. Use [semantic cache](../crates/kagari-sema/src/db/semantic_cache/tests.rs),
[update dependencies](../crates/kagari-sema/src/program/update/tests.rs)
and [shared editor contexts](../crates/kagari-analyzer/src/tests/protocol_contexts.rs)
for A and B. Use [batch and disk restore](../crates/kagari/src/engine/source/driver/incremental/tests.rs),
[competing publications](../crates/kagari-cli/src/project/store/tests.rs)
and [changed demands](../crates/kagari-compiler/src/source/program/changes.rs)
for C and D. Use [publication and retained callers](../crates/kagari/src/program/reload/patch.rs)
for E. Include malformed source-free products and cancellation independently.
Keep the [scale scorecard](#proposed-operating-targets) for final acceptance.
The original audit sampled two traced editor sessions and reexamined
earlier CLI evidence. A sampled the Sema root, recovery, inline input,
cancellation and overlapping schedule contracts, lint selection and
Analyzer protocol tests for open, save, shared roots, invalidation and
TCP. These exercise cross-owner publication and independent cold checks.
The workspace structure, formatting, Clippy and diff checks are local.
Full-workspace tests and platform matrices remain CI-only.

## Value layout and allocation

At 24, [NI08](native-execution-architecture-design.md#later-intrinsic-work)
applies [one result model](value-layout-design.md#one-value-across-native-and-script)
to Native and Script calls. Checked and overflowing integer results now
use the existing VM homes and installed JIT destinations. Track remaining
identity and materialization costs in the [NI08 controls](native-runtime-workloads-plan.md#ni08-value-flow-and-deletion-gates).
Feed the escaping controls into 25–26. Keep the original
benchmarks alongside the [VL5 controls](value-layout-design.md#compact-layout-and-replacement-acceptance).

The [value layout design](#general-value-layout) covers enums, tuples,
arguments, results and stored elements. Preserve direct payloads, real
calls with inlining off and the [iterator controls](native-runtime-workloads-plan.md#w2-route-b-integration).
Step 08 owns the [five verifier limits](native-execution-architecture-design.md#compact-verifier-storage-after-hot-reload)
and precedes 24. Reuse the broad execution trace and heap measurements
from 06 and 23.

| Step | Work and evidence | Existing owner |
| --- | --- | --- |
| **24 · Eliminate temporary values** | Trace private cursors, adapters, map pairs, rejected keys and collision results. Remove allocations only when identity and escape allow it. Compare real calls, surviving wrappers and dynamic dispatch separately. Keep an escaping result and an erased iterator as controls. | [P2c and VL3](value-layout-design.md#vl3-eliminate-temporary-aggregates), [W5](native-runtime-workloads-plan.md#w5-guarded-direct-arguments-2026-12-17) |
| **25 · Reduce persistent storage and string costs** | Measure arrays, Buffer, enum payloads, captures and parked values after 24. Count retained bytes including spare capacity. Separate string calls, copies and substring reuse. Preserve shared identity and exact GC roots across updates. | [P2d and VL4](value-layout-design.md#measurement-gates), [string workloads](native-execution-architecture-design.md#na05-e-string-costs) |
| **26 · Characterize allocation and GC** | Count surviving allocations, slow reservations, page reuse, sparse pages, collection pauses and destructor tails under equal live roots. Include the 512 to 520 byte transition. Use matched evidence to decide whether heap changes are warranted. | [W3](native-runtime-workloads-plan.md#w3-reduce-allocation-and-page-churn), [collector](#gc-library-redesign) |

For example, a loop can consume a temporary pair without storing it.
Step 24 can remove the pair. If the script appends that pair to an
array, 25 measures the stored representation and 26 measures the heap
under the resulting live workload. All three work with existing language constructs.

**Non-escaping mutable capture cells (steps 24 and 27–28).** Mutable variables
captured by closures or async blocks currently always lower to heap-allocated
`MakeCell` carriers in [pattern lowering](../crates/kagari-compiler/src/source/lower/expr/patterns.rs),
and JIT escape analysis in [escape.rs](../crates/kagari-codegen/src/compact/graph/escape.rs)
only scalar-replaces `Struct`, `Tuple` and `Closure` allocations. Do not add
cross-frame stack-slot pointers or stack-index captures to Compact bytecode:
source-free verification cannot rely on cross-function lifetime proofs,
async parking relocates frames across `Scratch` loans, and a hot reload can
make a previously non-escaping callee retain a closure. Instead, eliminate
non-escaping capture cells along two reload-safe paths when workload evidence
justifies it:

- **MIR (interpreter + JIT):** inline non-escaping intra-function closures and
  demote any `MakeCell` with no remaining external capture back to an ordinary
  local `Value` slot before Compact emission.
- **JIT (cross-callee, reload-safe):** after inlining both a current-installation
  callee and its non-escaping closure, extend [escape.rs](../crates/kagari-codegen/src/compact/graph/escape.rs)
  to scalar-replace non-escaping `MakeCell` / `ReadCell` / `WriteCell` chains
  into SSA registers; publishing an updated callee invalidates the compiled
  image naturally.

## Execution performance and integration

Run [shared regression checks](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance)
on affected changes throughout. Check existing [LLVM consumers](native-execution-architecture-design.md#na06-llvm-integration)
whenever shared facts, layouts, roots or call contracts change. Fix a
regression at that checkpoint. Carry the evidence into 30.

Reuse the [NI01 controls](native-execution-architecture-design.md#intrinsic-measurements)
in 27–28. Coordinate [NI09 and NI10](native-execution-architecture-design.md#later-intrinsic-work)
with the AOT owner at 28 and integrated acceptance at 30. Keep offline
build time, steady execution, retained callers and publication results separate.

| Step | Work and evidence | Existing owner |
| --- | --- | --- |
| **27 · Interpreter and shared execution** | With JIT off, isolate frame transfers, calls, collection operations, JSON, field loops and cancellation costs. Recheck retained bindings, actual work, code size and matched VM timings. Preserve required polls and report individual regressions. | [NA05](native-execution-architecture-design.md#na05-shared-optimization-and-interpreter-acceptance), [W4](native-runtime-workloads-plan.md#w4-separate-cancellation-from-collection-and-dispatch) |
| **28 · Synchronous JIT** | Isolate current and retained calls, closure and interface dispatch, and actual native coverage. Compare matched hand-written Cranelift and warmed HotSpot controls. Include sustained ticks, tiered publication and reload latency. Reuse the earlier W6 collector comparison. | [NA07 scorecard](native-execution-architecture-design.md#scorecard), [JIT stability and P0](native-runtime-workloads-plan.md#step-28-jit-performance-stability), [W6](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc) |
| **29 · Async JIT** | Deliver shared continuations and compiled entry and resume. Observe native execution through real suspension, GC, cancellation, traps and reload on stripped bytecode. Keep synchronous calls free of suspension bookkeeping. | [NA08](native-execution-architecture-design.md#async-native-lowering) |
| **30 · Integrated acceptance** | Combine interpreter and native results, recheck affected scale cases from 20–23, run the sustained server and retained-update scenarios, and require independent review and platform CI. Keep misses visible by workload and platform. | [NA09](native-execution-architecture-design.md#closing-the-plan), [reload](native-execution-architecture-design.md#hot-reload-acceptance) |

Steps 20–23 establish scale on the current execution paths. Step 30 checks
that the integrated changes preserve it. Reuse valid evidence on unchanged
paths. Keep offline AOT build time separate from warm JIT throughput.

### Emulator workloads for steps 24–28

Use Retro-NES and Retro-GB as application controls. First correct the
sustained benchmarks in both demos. The Host requests 120 frames and
divides elapsed time by 120, but `step_frames` clamps the request to 60.
This doubles reported JIT FPS and speedup. Run the same 60 completed
frames on each engine and check the final state. The 60-frame diagnostic
comparison is unaffected. Time [media transfer](#host-integration-follow-ups)
separately from emulation.

In a separate 60-frame NEON RUNNER count, the VM executed 578,316
6502 instructions, constructed 3,896 `AddrRes` results and 27,714
scanline arrays, and made 876,704 renderer calls to `Mapper.ppu_read`.
These are script operations. Measure actual allocations and GC at 24–26.
At 27–28 profile VM frame transfers, instruction dispatch, field and
array access, interface targets and JIT fallback by function. Compare
stable and changing mapper targets across reload before specializing.
The counts alone establish no percentage of execution time.

Retro-NES VM medians in ms per frame, three fresh `--smoke-vm` processes
per variant in varied order. Windows x64, i9-12900K, Rust 1.100.1, release
Thin LTO, default Cargo parallelism, source, collections, math, JSON and JIT
enabled. All runs reused one executable with the column fix in `b133f44a6`.
Each loaded scripts afresh and excluded compilation from the frame timings.

| Change to the 29-module demo | Diagnostic ROM | NEON RUNNER |
| --- | ---: | ---: |
| Original | 29.36 | 30.37 |
| Return and destructure `(i32, bool)` in the three indexed addressing modes | 31.51 | 32.67 |
| Reuse two 256-byte PPU arrays and call `fill(0u8)` at each former construction | 29.47 | 30.85 |
| Both changes | 30.13 | 31.05 |

The smoke checks and recorded frame hashes agreed. Neither change gave
a consistent improvement. The tuple trial measures today's tuple path.
Repeat with nominal values once available.

## Value struct decision

The [Script declaration](spec/syntax.md#value-structs) uses only `val`
fields. Keep [snapshots and replacement](spec/value-semantics.md#value-struct-snapshots)
consistent with the [installed layouts](architecture.md#value-struct-layout-and-execution).
The [VL5 measurements](value-layout-design.md#compact-layout-and-replacement-acceptance)
cover VM, machine execution and the actual Std Vec path.

The approved [value transfer consolidation](value-layout-design.md#value-transfer-consolidation)
connects the [paired audit](performance-baseline.md#value-transfer-audit-after-the-range-migration)
to these existing owners. Its [implementation cuts](value-layout-design.md#implementation-cuts-and-rejection-tests)
separate bounded value transfer at 24, storage and lifetime controls at
25–26, residual VM work at 27 and installed Product access and measured
handoffs at 28. No new language, portable format or public ABI is proposed.
All six cuts through [callback and enum results](value-layout-design.md#cut-6-callback-and-enum-results)
are implemented and locally sampled. The [work counts](performance-baseline.md#value-transfer-consolidation-results)
separate actual allocations from helper calls and remaining wide transfers.
These changes do not close the preceding scale work, CI or the wider
execution and performance gates.

- At 24, compare surviving nested calls and temporary structural Hash
  tuples with their expanded controls. Keep wide and mixed snapshots live
  across the same observers. At 25–26 distinguish retained storage and
  charged pages from temporary carriers.
- At 27–28, trace the two sealed Buffer calls in a Vec replacement and
  the larger NES dispatch body. [Matched 60-step runs](value-layout-design.md#emulator-controls)
  at demo revision `430d09b067e6` supersede the earlier frame-count
  assumption for these controls. Indexed value results saved 32 B each,
  with JIT elapsed time 1.27× and 1.30× the ordinary object samples.
  Separate actual spill traffic, code placement and dispatch before
  changing the shared handoff. Preserve the GB control and media hashes.

Preserve the separate [review follow-up](#review-follow-up-before-20)
and the existing 20–30 acceptance workloads. Recheck representative
VL5 cases when changing shared storage, GC and execution paths.

Ordinary `struct` keeps its shared identity. The [storage of scalar fields in ordinary structs](value-layout-design.md#vl4-compact-scalar-fields-in-ordinary-structs)
is a separate post-30 question requiring live-heap evidence.

### Deferred value transfer work

These are open items within steps 24–28, not additional implementation
phases. Reproduce the [allocation and call counts](performance-baseline.md#value-transfer-consolidation-results)
before changing placement. The six completed cuts do not close these items.

| Step | Remaining work | Evidence or check to resume with |
| --- | --- | --- |
| 24–26 | Generic `RangeFull` Array and Vec reads | The [generic consumer](performance-baseline.md#range-values-on-windows) still allocates 16 B per item. Compare it with an unobserved empty read; preserve bounds, occupancy and call effects. |
| 24–26 | Non-flat nested Array elements | Compare `TaggedPoint` with `Wrap<Point>` in the [transfer fixture](../crates/kagari/tests/fixtures/measurements/value-transfers.kgr). Three words alone do not prove matching field offsets or padding. |
| 27 | Wide values in VM frames | [VL5](../crates/kagari/tests/fixtures/measurements/value-products.kgr) `advance(1024)` allocated 2053 objects on VM versus 4 on JIT. Separate the `Particle` Array read from replacement construction. |
| 27–28 | Wide values across real calls | VL5 `storage(128)` to `storage(129)` adds two objects / 128 B on both engines. Trace Vec input and return separately with expansion off before considering a wider ABI. |
| 27–28 | Dynamic layout comparisons across reloads | Measure repeated comparisons for current and retained providers first. Preserve the selected provider and type environment; equal widths are not proof of compatibility. |

**Intentional fallbacks at 28.** Keep the [checked Buffer helper](value-layout-design.md#cut-5-installed-product-access)
for cancellation-enabled reads and unproved receiver origins. Keep
[Runtime dispatch](spec/jit.md#code-lifetime-and-reload) for indirect
interface results without a proven reply convention. Revisit only with
measured cost and a proof preserving exit polls, evaluated operands and
managed/grouped result conversion. Keep the [low-heap forwarding controls](value-layout-design.md#cut-6-callback-and-enum-results)
when changing any materialization boundary.

## Independent work and open acceptance

| Area | How it enters the schedule |
| --- | --- |
| [Range values](#range-values-and-iteration) | Value representation installed; CI and shared storage follow-up remain. |
| Compiler and loader studies | Use [syntax](#typed-ast-performance-follow-up), [Sema](#sema-catalog-and-body-checking-performance), [parallelism](parallel-compilation-design.md) and [small-input loading](bytecode-size-and-loading-plan.md#open-result-for-small-inputs) as controls in 04–15. Reproduce current costs before adopting a proposal. |
| Earlier performance gates | Keep [interpreter](#interpreter-performance-follow-up), [bytecode](#bytecode-optimization) and [collection](#collection-follow-ups) misses with their owners. Reuse relevant cases in 24–28. A new suite cannot close an older failed gate. |
| Backend and product delivery | Existing [Cranelift AOT](#cranelift-aot-deployment) participates in scale tests. [New LLVM delivery](llvm-aot-design.md#implementation-and-evidence) has independent acceptance. Keep [Host integration](#host-integration-follow-ups), [tools](#toolchain-distribution-and-modes) and [documentation](#language-documentation-website) scoped separately. |
| Verification and maintenance | Track [open CI results](#verification-and-open-ci-acceptance), [continuous verification](#continuous-verification-and-automated-testing), [test cost](#test-execution-cost) and [dependencies](#dependency-maintenance) continuously. Correctness and reload failures take priority at their owner. |
| Proposals awaiting selection | [Language reviews](#review-follow-up-order), [collections and debugger](#other-queued-designs), [live operations](#transient-live-ops-scripts), [artifact protection](#deferred-bytecode-protection-and-obfuscation) and [FFI](#c-abi-and-cross-language-bindings) retain their own decisions. No delivery order is implied by their local numbers. |

## Built-in derive: pending CI

Run the full workspace tests, feature and backend matrices, supported
platform checks and documentation site build in CI for the
[derive contract](spec/traits.md#derived-implementations). Include the
`compact-jit` and `windows-aot` jobs in the [CI workflow](../.github/workflows/ci.yml).
The [Windows sample](performance-baseline.md#built-in-derive-on-windows)
covers VM, eager JIT and a representative Cranelift AOT path. Static LLVM
and other targets remain separate. At [step 24](#value-layout-and-allocation)
include the shared Hash tuple in temporary allocation analysis. Preserve
callback order, GC safety and cancellation. Revisit long Debug literals
if observed project inputs justify the runtime join cost. Wider payload
projections require shared Compact work. The current instruction addresses
[slots 0–255](spec/bytecode/encoding.md).

## Compact module identities: pending CI

The [representation plan](module-identity-representation-design.md#local-outcome-and-remaining-acceptance)
records the migrated callers, local validation, and three outstanding package-test
failures. Full workspace and platform tests remain pending CI.

## Range values and iteration

RG1–RG5 local migration and independent review are complete. See the
[source contract](spec/syntax.md#range-expressions), [Core declarations](spec/builtins.md#range-values-and-bounds),
[architecture and Rust comparison](architecture.md#range-construction-and-iteration),
[Compact rules](spec/bytecode/instructions.md#ranges), [counted loop proof](architecture/runtime.md#private-integer-range-loops)
and [paired Windows measurements](performance-baseline.md#range-values-on-windows).
Rebuild affected artifacts, caches, patch bases and AOT products. There is no
live migration across representations, old reader or version bump. Core-only
bootstrap followed by Std including `std-log` passed the image freshness check.
The CLI cache sample selected a new key; old bytecode, mismatched library
units and stale AOT fingerprints did not load.

Local coverage sampled the boundaries most likely to change:

- **RG1–2:** specified the change before replacing the six Native types.
  Source tests distinguish inferred types from explicit conversion targets,
  including holes shared through transparent aliases, reversed operands and
  explicit literals. Review also caught missing-end recovery in `for` and
  incorrect declaration lookup inside endpoints. Tested parser, semantic
  facts and LSP responses without launching editors.
- **RG3:** removed the dedicated type, instructions, leaf and bound imports.
  Independent stripped/split products exercised legal same-type swaps and
  invalid slots and access. Host checks covered immutable exports, actor
  ownership, nested storage and capture across await. The [publication test](../crates/kagari/tests/compact_composition/stripped.rs)
  installs a first `Range<String>` and checks the predecessor after authority,
  missing layout and nominal contract failures. Web reports `value_struct`.
- **RG4:** installed selection admitted 16 opens and 8 shared pulls. Review
  removed duplicate private bound storage and strengthened [backend observations](../crates/kagari/tests/compact_composition/fixed_library.rs)
  to exclude interpreter fallback per call. Zero-budget VM and JIT returned
  500031 and 500500 for the two loop controls and 30 for the grouped call.
  Rewriting only `end_bound` changed the local score from 50 to 65; the
  installed version rejected replacement. Step, pull, escape, overflow,
  endpoint extrema and retained calls were checked separately. A timed
  signal during a billion-iteration `u64` sum interrupted both engines with
  `cancellation` enabled and the same actors then returned 10 for five items.
  Default features do not interrupt active pure computation.
- **RG5:** GC stress covered suspended managed endpoints, current calls
  after reload and synchronous reentry with a nested trap. Windows x64
  Cranelift AOT read aliased `Range<Point>` endpoints after mutation in a
  compiler-free host without source (42, two AOT entries, no VM or JIT).
  Structure, formatting and workspace Clippy passed locally.

**Remaining acceptance.** CI owns the full workspace, feature/backend and
platform matrices. A separate existing Sema failure in
`core_only_client_imports_the_authored_traits_selected_by_language_roles`
uses a fixture missing `IndexSet` from the earlier indexed-write change.
Resume the [deferred value transfer work](#deferred-value-transfer-work)
under steps 24–28, not as a Range-only optimization. Use the [paired audit](performance-baseline.md#value-transfer-audit-after-the-range-migration)
to separate spelling, storage and execution. Keep the 0/1024 updates,
128/129 growth, raw, direct and callback controls. `manual` and `sweep`
no longer need exemplar-only component frames; retain mapped staging when
comparing residual VM projection costs against scalar calls.

Retain Guard, occupancy, bounds, aliasing, GC, cancellation, reload and
observable trap order. The [layout references](value-layout-design.md#reference-mechanisms)
separate storage and call representation; they do not determine these
costs. No timing sample alone justifies changing the ABI or the language.

## Indexed replacement protocol

**IX1–IX3 implemented; full CI pending.** The former `BodyChecker::select_index_write` recognized
`kagari-std::collections::MutableList.set`, including a hard-coded `u64` key.
The checked place and [lowering](../crates/kagari-compiler/src/source/lower/place.rs)
already separate an intermediate getter from a destination with a setter.
Remove that Std dependency, not the distinction. Rust 1.101.0
[`IndexMut: Index`](https://doc.rust-lang.org/1.101.0/src/core/ops/index.rs.html#170-180)
shares the indexed output but gives the caller an exclusive `&mut` location.
Kagari permits shared aliases and reentry. Keep no borrow, element address or
probe over the RHS. Commit through an ordinary method returning unit.

```text
#[lang = "index_set"]
pub trait IndexSet<Key, Value>: Index<Key, Output = Value> {
    fn index_set(self, key: Key, value: Value);
}
```

A local `Store<K>: Index<K>` probe with `value: Self::Output` fails on
`Store<i32, Output = i32>` (E0206, inherited binding) and a dynamic child
(E0227). `Store<K, V>: Index<K, Output = V>` executed both the generic and
diamond-shaped dynamic call. V is constrained by the parent, not a second
associated type. Do not change inherited binding syntax or interface rules.
No write-only protocol, overloadable compound arithmetic or `IndexMut` loan.

- **IX1 — Core and selection.** Add the exact reserved Core role, verify
  binders, applied parent and method at the shared declaration boundary.
  Select the exact `IndexSet<K, V>` from the checked Index key and output;
  named `set` or `index_set` alone grants nothing. Replace the list bridge
  atomically with migration of MutableList, Vec and custom list providers.
  Keep the named list API. Explicit/generic array writes use a Script impl
  whose body uses intrinsic array assignment, not a callback or recursion.
  Keep tuple and direct array rules, Host restrictions and ordinary access.
- **IX2 — Additional consumers.** MutableMap inherits the matching setter;
  HashMap delegates to `insert` and discards its old value. Deque replacement
  checks the current guard and logical bounds before ring addressing, does
  not change length/order or structurally invalidate cursors. List and Map
  remain read-only. No arbitrary container setter discovery.
- **IX3 — Execution evidence.** Preserve [assignment order](spec/value-semantics.md#evaluation-and-assignment):
  root and key once, RHS once, then resolve the current location. Plain `=`
  skips the final getter and can insert a missing key. Compound reads once
  after RHS (1 changed to 10 by RHS returning 2 becomes 12), computes with
  existing numeric rules, then calls one setter. A failed read, RHS or
  arithmetic skips the setter. Completed effects survive a trap. An
  intermediate getter for `a[k].field` still captures the object before RHS
  and must not write it back. Preserve tuple reconstruction, root identity,
  current slot revalidation, checked dispatch, GC roots and current body
  selection across calls. No new opcode, portable field or ABI identifier.

Three independent design reviews agreed on the split. IX1 must append
serialized discriminants, not shift them; the setter is a source operation,
not an intrinsic operator. Check two exact binders and the applied parent,
not a method name. Select by the full application even for generic impls
not determined by the receiver. Do not pick the first of multiple key types
as literal context. Reserve intrinsic array writes for `u64`; allow custom
keys with a matching checked implementation. A tuple component update such
as `a[k][0] = rhs()` needs the enclosing getter after RHS to preserve current
siblings, even for plain `=`. All five independent MutableList providers
must migrate without losing their own guards, trapping getters or counters.

Exercise malformed role and mismatched output, denied writes, custom types
without Std collection semantics, generic and dynamic dispatch, alias and
trap order, array and list regressions, source-free linkage, selected real
native, GC and reload paths. Regenerate affected images with the existing
producer. Record local samples separately from unrun CI matrices. Review
before implementation and at migration boundaries.

**Implementation review and local acceptance.** Three independent reviewers
retested and closed their findings. During solving, only a unique matching
Index header supplies the provisional key and RHS constraints. A lone setter
cannot bias literal selection; final checking still requires both applications.
`val m = HashMap::new(); m[1] = 3;` runs without another use or annotation.
Explicit method selection waits for unresolved overloads. Array `id(custom_key)`
keeps its own type; a diverging key retains its `!` expression fact while the
unique contract supplies the request. Interface discovery includes exact
`where` assumptions on composite receivers. No lowering or VM changes.

Focused role, negative and recovery tests, lowering/ABI, analyzer inventory,
collection probes and cursor checks passed. Inferred and annotated overloads
agreed for both syntax and methods. The stripped VM/JIT samples cover generic,
dynamic, tuple and captured destinations, plus RHS, getter and arithmetic traps.
A collecting Host reentry workload observed three JIT entries and no VM/AOT
entries. After reload the parked caller returned 197 and a fresh caller 157
with the new methods. Core and Std image checks and the frontend-free Std
consumer passed. The isolated `custom-list-receiver.kgr` fragment imports a
non-standalone `test::probe` provider (E0101 outside its context); only syntax
and a separate script callback control were checked for that fragment, not its
Native provider. Other authored custom list providers ran in the focused tests.
Structure, formatting, workspace Clippy and diff checks passed. Workspace tests,
exhaustive backend and platform matrices remain CI-only.

## Source-defined language core: pending CI

Local acceptance exercised a zero-provider script collection and an independent
frontend-free `Point` consumer (`scripts/check_features.py --core-only`). Full
workspace tests and feature/backend/platform matrices remain pending CI. The
bundled collection, map-alias and documentation-example cases passed with the
restored providers at `5a492b0c7`; see [collection status](#library-owned-native-collections).
For current ownership and installation see the
[declaration input contract](spec/standard-declarations.md#ownership-and-installation).

## Strongly typed syntax CI acceptance

Fuzz oracle strengthening adds exact lexical kind/range sequences
including trivia/EOF, independently reduced budgets, physical/logical traversal
agreement and pruning, and exact narrow/wide coordinate transition replay. See the
[oracle contract](../fuzz/README.md#contracts). The
existing `invalid-range-start.kgr` seed exposed duplicated whitespace with only
the nesting budget reduced to three: an empty recovered match-arm list claimed
trivia also owned by the unparsed suffix. Empty children now contribute no lexical
coverage in `elements()`. The strengthened seed replay fails without that repair;
no duplicate seed was added for that boundary. A subsequent ASan finding reduced
to `static :i t{..,y ` exposed rejected entries retaining trailing trivia outside
their owning node's coverage. `Parser::rejected` now trims that trailing gap;
the readable `rejected-entry-trivia.kgr` seed preserves the missing-close/comment
boundary. Both the captured original and reduced input pass after the repair,
and the captured original also passes ASan replay. An earlier Windows abort had
the same duplicate-trivia symptom but produced no crash artifact, so that exact
input could not be replayed. Temporary input logging and reduction tools were
removed from the source tree.

Selected local tests pass (50): corpus replay (2), typed fields (7), parser limits
(8), struct expressions (8), match patterns (6), formatter layout fixtures (18)
and malformed-source rejection (1). They cover the changed traversal/rejected-entry
owners and direct consumers. Structure, fmt, workspace all-target Clippy and diff
checks pass. The final README 60-second ASan command completed 7,474 inputs in 61
seconds without a finding (reported 122 inputs/s, 682 MiB RSS). This is campaign
throughput, not a parser speed comparison: invalid UTF-8 is skipped, each accepted
input now runs ten parses, and compilation/checks overlapped part of execution.
Environment: Windows 11 x64 10.0.26300, i9-12900K (24 logical processors), rustc
1.101.0-nightly (1a2c4797e, 2026-10-21), cargo-fuzz 0.13.2, libfuzzer-sys 0.4.13,
MSVC 14.44.35207 ASan DLL, default release profile/build parallelism and workspace
target. One fuzz worker used a warm build, 1,903 retained generated corpus files
and 11 committed seeds, with libFuzzer seed 1845544678 and README size/time/memory
limits. Compilation is excluded from the reported 61 seconds. Complete workspace,
Linux sanitizer and platform/backend acceptance remain CI-only; bounded campaigns
do not establish exhaustive recovery correctness.

Syntax fuzz follow-up adds one shared parser/AST oracle, stable seed replay and a
bounded coverage-guided CI job. Scope is source/declaration parsing, recoverable
traversal, source ranges, lexical preservation, budgets and retained lifetimes;
HIR/type checking and formatter fuzzing remain outside this change. Local seed
replay (2 tests), typed-field contracts (7) and parser-limit contracts (6) pass;
these exercise the oracle and its directly consumed recovery/lifetime contracts.
A Windows x64 MSVC AddressSanitizer campaign with cargo-fuzz 0.13.2 and rustc
1.101.0-nightly (3e92e1a2d, 2026-11-01) completed 19,686 inputs without a finding
under the README's 60-second command. The initial DLL lookup failure was resolved
by adding the installed MSVC x64 sanitizer runtime to the process PATH; it was
not counted as a fuzz run. Structure, fmt, workspace all-target Clippy and diff
checks pass. Complete workspace/platform testing and the Linux sanitizer CI job
remain CI acceptance; a bounded campaign does not establish exhaustive coverage.

The [PR #53 fuzz run](https://github.com/kagari-lang/kagari/actions/runs/42185649506/job/127785217773)
found that error-node traversal emitted only sparse skipped-token records after
discarding a parsed static declaration in a forbidden local/member position.
The original CI input and the reduced `trait T { static val x: i32 = 0; }` both
reproduced missing tokens. Error alternatives now emit their complete resolved
lexical coverage, preserving diagnostics and rejected-node classification. The
existing static recovery contracts check exact token ranges for local/closure,
trait and impl contexts, and the reduced input is a fuzz seed. Local validation
passes static parsing (6), typed fields (7), corpus replay (2) and formatter
rejection (4), plus original-input ASan replay. A new 60-second Windows ASan
campaign completed 22,103 inputs without a finding; structure, fmt, workspace
all-target Clippy and diff checks pass. The toolchain and runner limits match
the campaign above, with the retained generated corpus and the new seed.
Linux CI must rerun on the repair; the earlier successful local campaign did not
cover this input.

The [second PR #53 fuzz run](https://github.com/kagari-lang/kagari/actions/runs/42189958639/job/127799238832)
exposed a different ordering defect: static-tail recovery used the default
`attributes` insertion slot, moving trailing garbage before the declaration.
The reduced `static val x: i32 = 0 extra;` reproduces it. Recovery now belongs
to `StaticDef.terminator`. Reviewing direct grammar recovery sites also reproduced
misordered duplicate rest markers and fields after rest in struct patterns;
those rejected suffixes now belong to `StructPattern.close`, using the existing
rejected-entry mechanism instead of admitting post-rest fields into the earlier
typed list. Both boundaries have fixed corpus coverage; existing static recovery
tests also assert the named recovery owner. Extended local campaigns then found
duplicate reads after prefix diagnostics exhausted the budget, reduced to
`pub(/<=type Item;  }` and a prefixed import group without `::`. Module/associated
type and impl keywords, and import-group opening braces, now use required slots
and checked consumption rather than unconditionally reading into the unparsed
suffix. Existing consumers compile against the corrected AST fields; accepted
source retains the same tokens. Fuzz invariants remain unchanged.
Local validation passes 41 selected tests: corpus replay (2), static parsing (6),
typed fields (7), malformed rest (1), declaration items (8), module/import parsing
(5), limits (7), formatter rejection (4) and one dependent HIR rest-pattern
contract. Both CI inputs pass ASan replay. After fixing the local findings, the
180-second Windows ASan campaign completed 62,511 inputs without a finding, using
the same toolchain/runner limits and retained corpus as above. Structure, fmt,
workspace all-target Clippy and diff checks pass. Linux CI must rerun on this
repair; bounded local fuzzing does not prove exhaustive recovery coverage.

The [third PR #53 fuzz run](https://github.com/kagari-lang/kagari/actions/runs/42193725392/job/127811679088)
found lost tokens when a parsed pattern could not become a range endpoint.
The reduced `fn f() { match p { Point { v }..3 => 0 } }` lost `Point { v }`:
conversion retained a missing start but discarded the consumed prefix. The range
now owns that prefix as unexpected coverage at its `start` slot, before the
operator, while preserving rejection and subsequent match arms. The same contract
test covers wildcard, empty tuple, grouped, tuple, alternative, tuple-struct and
struct starts, including nested recovery, with both range operators. A minimized
seed also exercises the shared oracle's modes and limits. Selected local tests
pass: match patterns (6), parser limits (7), corpus replay (2) and dependent HIR
scalar range facts (1). Structure, fmt, workspace all-target Clippy and diff checks
pass, and all three original CI inputs pass Windows ASan replay. These checks target
the changed conversion/recovery boundary and its consumer; full workspace and
Linux sanitizer acceptance require a new CI run. A 300-second Windows ASan
campaign completed 89,605 inputs without a finding, using the same toolchain,
runner limits and retained corpus as above plus the new seed. This is bounded
evidence, not exhaustive recovery acceptance.

The [push run at the same revision](https://github.com/kagari-lang/kagari/actions/runs/42197662407/job/127824856280)
found overlapping recovery coverage, although the separate pull-request fuzz run
passed. Both event runs matter; a successful random campaign does not invalidate
a failing input from another run. Abandoning an expression moved the unparsed
suffix boundary back without restoring the cursor. An enclosing rejected static
then included the discarded reads in its error site, duplicating them during
grammar traversal. Restoring the cursor in the shared abandonment operation keeps
both error sites and rejected-entry ranges disjoint from the root suffix.
The readable seed `fn f(){static val x:i32=0+||1;}` reproduces this with the oracle's
small nesting budget. Budget contracts exercise binary, cast, call and index
wrappers in retained expressions, rejected statics and rejected struct entries,
in both parse modes. The range-start regression now walks grammar elements rather
than reading lexical coverage, sharing its test helper with the budget contract.
The new budget test and seed both fail with the cursor repair removed.
Selected local tests pass: limits (8), static parsing (6), match patterns (6),
corpus replay (2), cancellation (2) and formatter rejection (4). They cover
the shared stop boundary, error ownership and a dependent rejection policy;
full workspace/platform acceptance remains in CI. All four original CI inputs
pass Windows ASan replay. A 300-second ASan campaign completed 77,201 inputs with
no finding, using the same toolchain, runner limits and retained corpus as above
plus the new seed. Structure, fmt, workspace all-target Clippy and diff checks
pass. Both push and pull-request CI runs must be checked on the repair.

The [owned typed AST](architecture/syntax.md) and all consumers are implemented.
Rowan storage, raw-tree APIs and the bounded prototype are removed. Physical parse
sharing, retained inline views, source provenance, explicit recovered roles and
checked executable admission remain implemented contracts.

[Local performance and memory acceptance](performance-baseline.md#strongly-typed-ast-replacement-macos-2026-11-05)
passes all required rows: each of the four primary parse lifecycles improves by
at least 20%, lowering/field reads meet their budgets, both-image required noise
is below 10%, and all nine allocation lifecycles meet peak/retained limits and
release to zero. The report records the field-only calibration correction applied
identically to the unchanged Rowan control and candidate, with the original
baseline retained. Focused contracts, structure, fmt, workspace all-target Clippy
and diff checks pass.

Complete CI remains pending under the [existing workflow](../.github/workflows/ci.yml):
workspace tests, complete ignored formatter and editor/syntax inventories,
standalone SDK feature/source-free consumers, JIT/AOT and Windows/platform
contracts. Browser/feature coverage also remains in its existing CI scope. Local
acceptance does not claim these matrices ran or passed. The completed TA1閳ユ彑A4 plan
and its phase ledger are retained in Git history. Incremental parsing, LSP
expansion and broader HIR/runtime redesign were outside this replacement.

Review follow-up preserves block-expression conditions and complete-list recovery
coordinates, as specified in [syntax ownership](architecture/syntax.md#grammar-fields-and-recovered-roles).
The previously failing while-condition contract now passes. Focused local coverage
selects typed fields (including continuation recovery for expressions, types,
patterns and receiver parameters), control flow, parser limits and formatter
layout fixtures: 33 tests pass. These checks cover the changed syntax boundaries
and their direct formatter consumer; exhaustive HIR, editor and backend coverage
remains in the CI scope above. Structure, formatting, workspace all-target Clippy
and diff checks pass. No performance remeasurement is claimed.

SDK follow-up reproduces and repairs all ten reported failures: nine source
location/inspection/update failures came from assigning outer trivia to HIR
semantic ranges, and the recursive-syntax query panicked on a recovered grouped
pattern with no child. HIR now uses written-token extents for source maps and
attribute targets, and lowers the missing pattern through its existing recovery
path. Replacement containment checks, runtime provenance and test assertions are
unchanged. The ten named SDK regressions and ten selected HIR lowering/ownership
tests pass; this covers source-free/native/async traces, retained source queries,
update admission and recoverable analysis without running the workspace suite.
The complete CI matrix above remains pending. Structure checking uses the
existing cached environment with the locked tree-sitter 0.25.2 and
tree-sitter-rust 0.24.2 dependencies because default uv cache access is restricted.

The [AST CI follow-up](https://github.com/kagari-lang/kagari/actions/runs/42021986432/job/127226740599)
reproduces all fourteen failing tests. Enum payload lowering now retains missing
type slots and their anchors, recovered `use a::;` does not become a glob without
a written star, and lint policy targets use the same semantic ranges as HIR
attributes. Five diagnostic fixtures, the empty import recovery range and the
lowering doctest now assert written-token extents. Fresh-analysis navigation
comparisons resolve generated native file IDs within their owning snapshots and
compare module identity, revision, range and spelling; local file identity remains
checked. Existing recovery, codegen rejection and snapshot retention assertions
remain intact. Thirty-two focused tests pass across HIR recovery/signatures/imports,
diagnostics, lint policy, syntax imports and the lowering doctest. Structure, fmt,
workspace all-target Clippy and diff checks pass. The failed run passed structure,
GC safety, editor tooling and Windows/AOT jobs; the complete formatter inventory,
async example, standalone feature consumers and CLI JIT steps in the Rust job were
skipped after the test failure. A new CI run remains required before merge; no HIR
architecture migration is included in this repair.

PR #51 review follow-up corrects trait/impl recovery ownership to the `members`
field and rejects import aliases/globs without a path and prefixed groups without
`::`. Recovery still retains written syntax and subsequent declarations; root
groups remain valid. The two affected tests reproduced the review findings before
the fix. Eighteen focused tests cover recovery traversal, import grammar, parser
limits, HIR import provenance and representative formatter contracts. Structure,
formatting, workspace all-target Clippy and diff checks pass. Complete workspace
and platform acceptance remain in CI; HIR redesign is not activated.

### Typed AST performance follow-up

The [syntax optimization plan](syntax-optimization-plan.md) records the `SY01`
decision to keep the eager trivia map, and the measured `SY02` changes to share
parser recovery scratch and inline expression paths. The `SY03` line-comment
prototype helped comment-heavy parsing but missed the ordinary-input performance
gate, so the lexer is unchanged. The `SY04` allocation and layout evidence does
not justify activating arena storage.

The [Windows diagnostic study](performance-baseline.md#current-typed-ast-diagnostics-windows-2026-11-05)
compares current typed syntax with itself. A one-entry inline list builder saved
only about 3% of parse allocation requests on generated functions, with unchanged
retained/peak bytes and no reliable timing win; the prototype was removed.
The subsequent allocation study finds substantial lexer temporaries; borrowing
identifier spellings removes 39.4% of large-input parse requests and improves its
measured parse/drop lifecycle about 20%, with unchanged retained/peak memory.
The small limits row is about 2.6% slower; the report retains this limitation and
the noisy lowering/field-read rows. Historical Rowan replacement thresholds are
not a target for these local comparisons.

[Storage diagnostics](performance-baseline.md#arena-and-typed-storage-investigation)
reject an all-allocation bump model: it retains 33.55 MB instead of 4.78 MB for
large input. Synthetic typed binary stores favor grouped allocation and compact
IDs, but do not establish a complete parser or HIR speedup. Production AST storage
is unchanged. The experimental dependencies, allocation recorder, storage models
and command have been removed; no storage migration is queued. Prioritize
eliminating temporary allocations in the existing source pipeline. Any future
storage proposal needs renewed real-path profiling and must preserve per-file
sharing, immutable cross-thread access, cleanup and foreign-owner validation.
The report retains the bounded results and Rust arena/IndexVec ownership
comparison; allocation replay must not be reported as CPU-stack attribution.

The concrete follow-up is consumer traversal: logical-module `descendants()`
eagerly materializes all nodes before lint or documentation consumers start.
Existing `visit_owned()` avoids those allocations and preserves independent
child-module scopes. Measure real lint/query workloads before migrating callers;
preserve authored order, cancellation, attributes and retained-source ownership.
The separate physical iterator's much larger cost mostly concerns tests/tools
and must not be presented as compiler speedup. The report records the Rust visitor
comparison, reproducible probe, allocation evidence and timing limitations.

## Package acceptance and follow-ups

[The package environment audit](architecture-audit/README.md#remove-the-hidden-package-ceilings-at-their-owner)
reproduced independent package and alias ceilings below the default
acquisition policy. Remove those hidden totals at the source environment
owner after covering lookup construction, incremental owner insertion and
default aliases. Keep explicit acquisition limits and graph validity checks.

The [source name resolver](../crates/kagari-source/src/source_database.rs)
can join a `/` session root and `add.kgr` as `//add.kgr` and reject that
as UNC. Correct the join without admitting UNC names. In-memory callers
can use `memory:///add.kgr` directly.

[Source packages and workspaces](spec/packages.md) define the implemented local and
immutable-host source model, one-root/multiple-export Programs, whole-workspace
locking and host-coordinated rebuild/reload. [Architecture](architecture.md#source-package-inputs)
owns the acquisition/analysis/executable boundaries. The runnable
[workspace and embedding examples](../examples/package-workspace/README.md) show
current entrypoints; package `kagari-cli` provides the `kg` executable.

The complete workspace/backend/feature/platform CI matrix remains unrun locally.
Focused Windows coverage includes junction escape/alias checks; Unix symlink
coverage and the exhaustive feature matrix remain CI responsibilities. Source-free
production dependency guards live in `scripts/check_features.py`. These are CI
acceptance items, not authorization to run a local full-workspace sweep.

GitHub CI acceptance remains pending for the Native/AOT setup and historical
contract-test repairs identified in runs 38568738772 through
[38697567439](https://github.com/kagari-lang/kagari/actions/runs/38697567439).
The current [applied-contract validation boundary](architecture.md#library-identities-and-representation-boundaries)
and [standalone AOT host contract](spec/aot.md) own the lasting behavior. Recheck
the complete CI matrix after publication of the repair commits; focused local
validation does not establish that matrix passed.

Remote registry/Git acquisition and publication, simultaneous revisions of one
family within a Program, and explicit dependency-update CLI spelling remain queued.
Independent package binaries and multiple executable targets are outside the
current source-distribution model.

[SDK package compilation](spec/embedding-api.md#package-compilation-cache),
[source updates](spec/embedding-api.md#source-updates) and
[external watch delivery](spec/toolchain-tools.md#watching-a-package)
cover PL01–PL04. The remaining performance question is whether fresh-process
warm starts on the 14-module and 29-module workloads take under 20 ms with
the VM or tiered JIT. These external workloads have no local measurement
yet. Compare disabled, cold and warm runs under the same conditions.
Separate discovery, verification, linking, compilation, retained baseline
memory, first reload and synchronous cache refresh. Measure idle watch
cost separately because it reads the selected closure on each poll.

## Cranelift AOT deployment

Dependency maintenance for PRs #41, #43, #45, #46, #48 and #49 is consolidated
in [PR #45](https://github.com/kagari-lang/kagari/pull/45). Separate upgrades mixed
Cranelift 0.136 and 0.137, producing incompatible IR/ISA/module types in both Linux
lint and Windows AOT builds; rerunning unchanged jobs cannot fix those errors.
All six workspace dependencies now select 0.137 and the lockfile resolves one
0.137.1 family. The existing Cargo dependency owner remains unchanged; Dependabot
groups `cranelift-*` using its documented
[group patterns](https://docs.github.com/en/code-security/reference/supply-chain-security/dependabot-options-reference#patterns-and-exclude-patterns-groups).
Local validation passes six actual scalar JIT/code-owner lifetime/checked-trap
cases and two Windows image deployment/cleanup cases. Workspace all-target Clippy,
structure, formatting and diff checks pass; backend source changes were unnecessary.
Full workspace/platform/backend acceptance stays in CI on the consolidated PR.
CI is currently blocked externally: on 2026-11-06, dispatching `pages.yml` for
the PR branch returned HTTP 422, `Actions has been disabled for this user`.
Push/reopen events produced no CI runs despite enabled repository settings.
Restore account-level Actions access, trigger checks on the latest PR revision,
and merge only after they pass; local results do not replace that acceptance.
This maintenance does not activate deferred native expansion phases.

[Multi-body AOT deployment](spec/aot.md) uses the shared Compact JIT lowering and
Runtime ingress on x86_64 Windows MSVC. Build hosts emit an immutable
bytecode/DLL/manifest bundle. A separate compiler-free host proved both caller
and callee execute from the DLL. The Windows deployment job and JIT platform
matrix still require remote CI execution.

Linux AOT, cross-compilation, [LLVM AOT](llvm-aot-design.md) and wider
native language coverage remain queued.
Before registry publication of an AOT-enabled Rust SDK, replace its conservative
workspace-source build fingerprint inputs with an explicit packaged build contract;
deployed host binaries already need no source checkout. Publication and that
packaging change are not activated by Windows deployment support.

## Cranelift synchronous execution

[The Cranelift expansion plan](cranelift-expansion-plan.md) owns `J01`–`J06`,
rebased onto the Compact split-bank runtime: verified Compact bodies projected
through `kagari-exec` to Cranelift CLIF under a dedicated source-free `jit` SDK
feature (preserving strict `kagari-runtime` / `kagari-codegen*` / `aot-load`
crate boundaries), native stack + shadow-frame execution behind stable public
handles (`Engine` / `LinkedProgram` / `Actor` / `TypedFunction`), shared
Runtime admission/poll reuse in `J01`, `CodeLease::JitImage` compiled on
initial link and both update entrypoints (`prepare_update` /
`prepare_update_with`), `Scratch.refs` GC root windows, scalar/control-flow/
aggregate/closure/interface/Native/Host coverage, panic containment, and `J06`
multi-body Windows x86_64 `ObjectModule` AOT mount-protocol cutover.
`J01`–`J05` provide opt-in synchronous JIT behind existing SDK handles:
scalar control flow, reload-aware calls, rooted reference operations, and
closures, interfaces and installed Native/Host effects through Runtime.
`kg run --jit` uses the same SDK path. The
[JIT plan ledger](cranelift-expansion-plan.md#8-progress-ledger) records local
acceptance and pending CI. `J06` replaces the separate single-entry ABI with
multi-body Windows AOT and adds the [47-workload comparison](performance-baseline.md#j06-compact-interpreter-jit-and-windows-aot).

JIT synchronous frames never suspend (zero OSR/deoptimization). Backend
eligibility is inherited by synchronous reentry. J07, authorized on 2026-12-11
following IP14's local browser acceptance, admits existing synchronous JIT entries
during unobserved `drive_ready()` in JIT installations. Async resumes, mid-body
restoration and whole observed drives remain interpreted; AOT scheduling and the
browser retain their prior non-JIT policy. The [existing native plan](cranelift-expansion-plan.md#j07--synchronous-jit-in-scheduled-execution-in-progress)
owns this bounded implementation and validation, without a new ABI or native
suspension.
Native acceptance requires observed per-frame native execution, separately
identified runtime helpers/mixed callees, source-free `.kbc` inputs,
GC/reentry/panic containment, cancellation, and pinned `v1 → v2` reload
evidence across macOS ARM64 (CI-gated) and Windows x86_64 (plus standalone
compiler-free Windows AOT deployment acceptance and 47-workload 3-way
comparisons in `J06`). Async state-machine compilation, Tiered/hotness
compilation, non-Windows AOT dynamic loaders, LLVM, and speculative
deoptimization remain outside `J01`–`J06`. NC remains an independent migration.

The [JIT v2 review](jit-v2-architecture-design.md#acceptance-and-working-order)
supplies the experiments and ownership analysis for the unified migration.
The [reference window](jit-v2-architecture-design.md#outgoing-capacity-and-site-admission)
and [Host retention](jit-v2-architecture-design.md#host-history-and-typed-storage-checks)
changes are in place. The [scalar discontinuity](jit-v2-architecture-design.md#scalar-staging-remains-open)
remains open after an interpreter regression. The [shared JIT and AOT design](jit-v2-architecture-design.md#shared-jit-and-aot-design)
proposes preserving ordinary call facts through planning, first for a scalar
edge and then across a collecting handoff. Keep full checked controls and local
shape tests separate. Preserve [OC09](compiler-mir-modernization-plan.md#oc09-native-projection-and-eligibility)
and the reusable historical evidence in that plan. Keep J07 and current AOT
acceptance with the existing native plan. Linux, Windows native
execution, the real Windows DLL and full CI remain separate gates.

[Unified native execution](native-execution-architecture-design.md#migration-and-acceptance)
owns the active NA00–NA09 migration and [NA00 controls](native-execution-architecture-design.md#na00-baseline-and-attribution).
[NA06](native-execution-architecture-design.md#na06-llvm-integration)
checks existing LLVM consumers of shared SSA, proofs, layouts and Runtime
contracts. Regressions in supported paths block the affected change.
[LA00–LA09](llvm-aot-design.md#implementation-and-evidence) independently
own new LLVM lowering, optimization, async code generation, deployment,
reload, retirement and AOT performance. NA can close before LA.

[Call admission](native-execution-architecture-design.md#call-depth-and-storage)
uses actual execution storage and machine stack capacity across the
interpreter, JIT and AOT. Eliminated calls consume no extra Scratch.
[D07 shift counts](native-execution-architecture-design.md#product-decisions)
and [D14 compound assignment](native-execution-architecture-design.md#d14-compound-assignment)
landed independently. [NA05](native-execution-architecture-design.md#na05-shared-optimization-and-interpreter-acceptance)
remains open. The [implementation order](#implementation-order) schedules
the remaining work. The [native sequence](native-execution-architecture-design.md#na05-execution-order)
defines local dependencies and regression controls.
The first three P0 repairs cover tiered publication, MIR reachability
and forwarded closures. Keep their [automated controls](native-execution-architecture-design.md#na05-optimization-stability).
The VM now uses ordinary frame admission for calls. General VM inlining remains deferred.
P0–P2 set priorities within NA05. VL and W identify the corresponding
layout and workload steps.

The surviving-call, shared binding, [VL1](#general-value-layout),
integer iteration, VL2 and [inline budget](native-execution-architecture-design.md#na05-c-jit-inline-budget-allocation)
controls remain regression checks. These earlier checkpoints supply the
current baseline. Their open acceptance conditions still apply.

-  **[P0 — Shared native SSA (`P0-1` → `P0-5`, Option A+)](native-execution-architecture-design.md#na05-p0-mid-end-ssa-and-specialization-consolidation).**
   P0-1 delivered the baseline, editable checked graph, explicit polls and
   independent observation. P0-2 separated [logical values, transport and
   storage](value-layout-design.md#layout-consistency-review-2026-12-17).
   Mixed-demand body copies and interpreter group dispatch have been
   removed. The first independent review is closed. P0-3 moved range,
   alias and effect proofs onto the graph and removed the previous solvers.
   [P0-2A](value-layout-design.md#canonical-vm-frame-layout) installs one
   type-driven VM layout per application, including eligible multiword
   values. P0-4 moved inlining, escape analysis, scalar replacement
   and allocation sinking to shared SSA. It retired the interpreter
   evaluator, recursive worker and specialized field/guard entries.
   P0-5 shares representation lowering, the C entry and the private handoff.
   Calls keep the same routing with cancellation enabled. One interface
   relation and one engine compiler serve current and retained code.
   Both independent reviews are complete. See the [P0 exit controls](native-execution-architecture-design.md#p0-exit-controls)
   and the [14-case baseline](native-execution-architecture-design.md#checked-awfy-baseline-for-route-b)
   for interpreter costs, warmed handler ratios and measured JIT gaps.
-  **[P0-R — Post-consolidation performance repair](native-execution-architecture-design.md#na05-c-post-consolidation-performance-repair).**
   [R1](native-execution-architecture-design.md#p0-r1-matched-comparison)
   paired the original and P0-5 workers on identical full-size inputs.
   [R2](native-execution-architecture-design.md#p0-r2-vm-frame-transfers)
   binds VM arguments once and resumes the admitted caller directly.
   [R3](native-execution-architecture-design.md#p0-r3-shared-native-optimization)
   shares loop membership, feasible edges, checked arithmetic and
   bounded expansion across native targets. Keep A+, one internal
   handoff and all P0 deletions. [R4](native-execution-architecture-design.md#p0-r4-bounded-acceptance)
   compared local R3 with the integrated frame copies, projection offsets,
   division proofs and tag tests. All 14 VM/JIT cases took 82.79 s
   daily and 459.19 s paired with controls. Use the [bounded commands](../benchmarks/suites/awfy/README.md#daily-workflow)
   and request precision separately. R4 / R3 was 0.955 VM and 0.996 JIT.
   Keep the VM projection costs, surviving call and subscription gaps
   visible. The warmed retained handlers passed in both modes. The
   independent review closed P0-R.
-  **P2b — [Iterator Route B](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters) and W2, locally complete.**
   The R4 worker and [cursor controls](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
   are frozen. Compare rebuilt products with `--compare-producers`.
   Erased map export now preserves default method origins without assigning
   a foreign location to a generated helper. Core, Alloc, Std and
   application providers now select `Iterable::Iter`. Dynamic collection
   views use `dyn_iter` and [W2](native-runtime-workloads-plan.md#w2-route-b-integration)
   verifies the actual direct calls. Eight lazy adapters retain their
   input cursors. Reductions expose the current position through a
   private iterable. Linked verification checks projected fields and
   distinguishes existing views from fixed bound targets. Retained
   construction proofs now survive removal of the last erasure site.
   Both map pair shapes cross adoption and GC in both directions,
   including surviving VL2 calls with expansion disabled. Std operations
   on applied views now call their slot directly. Linked proofs prune
   unrelated traits before walking nested cursors. Generic fields,
   enum payloads and calls now carry `C::Iter` with the caller's
   equalities. The 14-case quick screen took 81.93 s and the paired
   screen took 499.08 s including controls. Route B / R4 was 1.016 VM
   and 1.002 JIT. Concrete chains drop all observed interface helpers.
   Generic opening of an already erased List still publishes an extra
   frame. Deep projections, distinct module growth and managed map
   results remain visible in the measurements. Independent review
   closed two gaps in unread layout application checks. Projected
   parents now share scoped proofs from lookup through reflection,
   including cold alias dependencies. Compatible static diamonds
   now select the same projections for explicit calls and loops.
   Static bounds can specify the cursor alone and use its declared
   item equality in the body. Dynamic values still require both
   bindings. Independent follow-up confirmed the fixes for two
   projected paths, generic forwarding, preserved output constraints
   and inherited proof providers in a cold export. The final release
   workers used separately verified products. No R4 investigation
   threshold was crossed.
   [P2b-R](native-execution-architecture-design.md#na05-c-p2b-r-type-proofs-and-language-coverage)
   passed local R0–R6 checks and independent review. P2b-V keeps dependent bounds
   in source analysis and checks their concrete uses in Compact. The
   [language inventory](testing.md#executable-language-inventory) checks
   283 input contracts and 520 stripped execution records in CI. Both
   interpolation programs now require native execution.
-  **[P2b-V — Compact verification](native-execution-architecture-design.md#na05-c-p2b-v-compact-verification).**
   [V0 inventory and controls](native-execution-architecture-design.md#v0-consumer-audit-and-controls)
   and the initial [V1 specification](spec/bytecode.md) completed
   [independent review](native-execution-architecture-design.md#v1-specification-review).
   **V6 passed local checks. Full workspace and platform CI remain pending.**
   [Implementation and controls](native-execution-architecture-design.md#v2-through-v6-implementation)
   cover independent editing, publication, instrumentation and dependency
   checks. V3/V5 use closed views and the single F4–F6 codec. The
   chapter 14 independent file loads. The [review repairs](native-execution-architecture-design.md#v2-through-v6-implementation)
   landed at `f31bf05df`; the interrupted publication review, the
   consumer migration checks, the repaired-tree measurements and the
   independent final review all completed in the
   [closeout record](native-execution-architecture-design.md#v2-through-v6-implementation).
   Follow-up checks cover exact async origins, installed Host schemas,
   provider anchors and closed Native selectors. Preserve the
   [published contracts](spec/module-activation.md#compatible-declaration-changes),
   installed provider authority and source-only diagnostics in P2b-S.
   Cross-installation linking remains deferred.
-  **[P2b-S — Large project scalability](native-execution-architecture-design.md#na05-resource-limits-and-large-programs).**
   [S1–S3](native-execution-architecture-design.md#p2b-s-implementation-sequence)
   passed the local [scale cases](native-execution-architecture-design.md#large-project-acceptance),
   including VM and actual JIT entry. The
   [post-implementation audit](native-execution-architecture-design.md#p2b-s-post-implementation-audit)
   has all 23 repairs implemented and locally verified. These cover Compact
   windows, MIR evidence and optimization, verifier and solver work,
   reload ownership and on-demand visibility.
   Recursive specialization and real expansion bounds remain. Windows AOT and LLVM
   execution and the full workspace matrix remain in CI scope.
-  **[Incremental hot reload and tiered JIT](architecture/runtime/reload.md).**
   H0–H7 and HR1–HR7 passed local checks. Source edits and independent
   [patches](spec/bytecode/patches.md) share one verification and publication
   path. See [measurements](performance-baseline.md#incremental-reload-and-tiered-startup)
   and [remaining costs](#host-api-and-update-execution).
   [HR7 acceptance](performance-baseline.md#hr7-paired-acceptance)
   covers implicit lookup, sparse updates, actor entry and startup.

Follow the [implementation order](#implementation-order) for remaining work.
[08](#deployment-and-runtime-memory) covers verifier storage.
[24–26](#value-layout-and-allocation) cover P2c and P2d. [27–30](#execution-performance-and-integration)
cover interpreter and JIT acceptance. Use the [P2b-S inputs](native-execution-architecture-design.md#na05-resource-limits-and-large-programs)
for JIT isolation in 28 and sustained execution and reload in 30. Keep
optional work bounded under the existing resource policy.

Use the physics demos to guide three matched workloads. H0 and H7 measured
[small rule edits](performance-baseline.md#concurrent-source-edits),
P2c isolates [temporary collision results](value-layout-design.md#vl3-eliminate-temporary-aggregates),
and NA07 measures joint dispatch separately from rendering and host entry.
The [source position rule](spec/collection-access.md) applies to all three.
For [loop bindings](spec/syntax.md#blocks-and-statements), Sema follows Rust's
[integer fallback](https://doc.rust-lang.org/reference/expressions/literal-expr.html#integer-literal-expressions)
after [collecting constraints](https://rustc-dev-guide.rust-lang.org/type-inference.html#inference-variables)
(rustc 1.100.1). Kagari uses `u64` for positions where Rust uses `usize`.
A unique implementation header supplies `Item` during inference. Final checking
still proves both iteration protocols and their item equality.

Local coverage samples control-flow parsing and formatting, integer policies
through artifact loading, loop inference and fallback, array and custom indexing,
collection mutation and VM/JIT execution. Full workspace and platform matrices
remain in CI.

**ArenaSim and RayCraft feedback.** The [function rules](spec/syntax.md#functions)
cover module and imported Script functions. An omitted result defaults to unit.
A written arrow with a missing type retains a recovery slot so its uses do
not produce spurious unit mismatches. Malformed interpolation retains the
syntax error without inventing a name. [Named function lowering](architecture/hir.md)
reuses checked specializations and Compact closure emission without an ABI
change. [JSON](spec/json.md) has an explicit lossy numeric conversion.

Local checks passed for parser and analyzer recovery, formatting, generic
function values, cross-package linking and reload, source-free JSON, VM
and JIT samples, structure, workspace Clippy and diff hygiene. Regenerating
the JSON image after formatting restored source map alignment and the
standard image check passed. Full workspace tests and backend matrices
remain in CI.

Keep the following workloads with the existing phases. Treat demo timings
as observations from one machine.

- The [13-module and eight-actor replay](performance-baseline.md#concurrent-source-edits)
  isolates shader and rules changes with retained callbacks and a rejected
  edit. Keep the observed demo totals of 527–621 and 1,035 ms separate
  from these controlled runs. The demo totals include concurrent work.
- At P2c and NA07 split the reported 9.2× BVH delta into independent changes
  to the 14-scalar helper, float min/max and a prefilled Vec with a stack
  cursor. Compare the combined case too. Keep exceptional float inputs
  (including NaN and signed zero), bounds, cancellation and identical output
  as controls. Profile recursion, tuple returns, shape matches and material
  dispatch before attributing different VM/JIT ratios to compiler defects.
- At NA07 compare direct, closure, trait and mixed behavior-tree calls. Sample
  actor-local `jit_entries()` deltas only around timed ticks, excluding warmup,
  resets and rendering. Record the counting feature and actual dispatch cost.
  The demo reports cumulative entries. Check parallel tiles against actual
  pixel data as well as ray counts.
- Use the [BX01 protocol](../benchmarks/README.md#frame-transfer) for the 2,560 locked
  15-pixel calls per 240 × 160 full Ray-Craft frame. Include the cost of
  staging its Script `Vec<i32>` or migrating to fixed arrays when comparing
  per-tile copies and scoped reads. Any later Host-owned parallel output
  needs disjoint writer loans, a completion barrier and revocation on exit
  or failure, including reentry, suspension, reload and cancellation.
- Keep [interpolation](spec/syntax.md#interpolated-strings) identifier-only.
  Revisit field chains separately with Host getter effects, ordering and
  formatting diagnostics. Raw strings and wrapping arithmetic already cover
  embedded JSON and seed overflow. Method values, associated functions and
  Native callbacks remain separate design questions.

Apply [NA05-E](native-execution-architecture-design.md#na05-e-workload-and-regression-acceptance)
at every step. Keep Compact authoritative. Classify [information loss](native-execution-architecture-design.md#compact-and-ssa-reconstruction)
before considering extra KBC metadata. Carry the JSON VM and cold-edge
field-loop regressions into the affected controls. Recheck shared
contracts with NA06. Keep [Windows evidence](native-runtime-workloads-plan.md)
separate from local results.

Earlier retained-call, performance and platform gaps remain open.
NA07 evaluates synchronous Cranelift JIT performance. NA08 delivers the
[shared continuation contract and compiled JIT entry and resume](native-execution-architecture-design.md#async-native-lowering).
NA09 verifies the [integrated interpreter and JIT](native-execution-architecture-design.md#closing-the-plan)
and requires the [JIT scorecard](native-execution-architecture-design.md#scorecard),
including ≤1.10× matched hand-CLIF and ≤1.20× warmed HotSpot across all
14 AWFY workloads with `--overflow-checks off`. Keep checked regression
coverage separate. Keep unresolved performance and coverage gaps
in this migration until accepted.

### Deferred native execution API boundary review

Pending acceptance under [cranelift-expansion-plan.md](cranelift-expansion-plan.md)
(`J01`–`J06`, which is the sole owner of JIT/AOT architecture, `Engine`
configuration, the CLI and legacy SDK JIT cutover in `J03`, and the old AOT
mount cutover in `J06`): hosts execute scripts through stable public handles
(`Engine`, `LinkedProgram`, `Actor`, `TypedFunction`) without managing
version-specific machine-code products across compatible hot updates. Acceptance
exercises the same public handle before and after successful and rejected
updates with observed native execution (not silent interpreter fallback) and
preserves source-free loading and retained-generation cleanup.

## Toolchain distribution and modes

The workspace [release profile](../Cargo.toml) enables Fat LTO for `kg`
and other release targets following a reported runtime improvement. With
[Cargo 1.100.1 profiles](https://doc.rust-lang.org/cargo/reference/profiles.html#lto),
LLVM can optimize across Rust crate boundaries at final link. Cargo applies
LTO to the profile and disallows package overrides. Bench and profiling
inherit release. Embedding workspaces control their own profiles. This
setting leaves script overflow semantics and JIT options unchanged.
For comparisons with earlier binaries, record the LTO setting and measure
link cost separately from execution. Use `CARGO_PROFILE_RELEASE_LTO=false`
to reproduce the earlier default on the same revision.

Local verification on Windows x64 MSVC with Rust 1.100.1 confirmed
`-C lto=fat` on the default-feature `kg` binary. The expression example
returned 42 from source and from its standalone bytecode with JIT off and
eager. This checks the build and CLI behavior. No runtime speedup was
measured here. Full workspace and cross-platform tests remain with CI.

[Project builds and runs](spec/toolchain-tools.md#exact-build-reuse) separate
[Cargo 0.89 freshness](https://github.com/rust-lang/cargo/blob/0.89.0/src/cargo/core/compiler/fingerprint/mod.rs)
from [profile incremental compilation](https://doc.rust-lang.org/cargo/reference/profiles.html#incremental).
The CLI matches captured content and verifies the complete managed delivery
for either profile. Only dev enables compiler sessions on a miss by default.
An explicit `--no-incremental` retains Kagari's forced rebuild behavior.
Project execution takes the verified program from compilation or admission
and links current providers after publication. It never caches runtime state.
Standalone execution keeps its direct path.

Focused Windows tests cover cross-process reuse in both directions, edited
dependencies, custom targets, missing entries, forced compilation, cleanup
and single-file isolation. For a fresh `kg new` package, trace each command
with a new `KAGARI_OBSERVE` path. After `kg build --release`, both
`kg run --release` and another build recorded one `cache.exact`, one
`delivery.verify` and no `driver.build` or `sema.body_checks`. An edit
triggered compilation and the next unchanged request hit. Eager JIT
reused the same package. Full workspace and platform coverage remain in CI.

[Package creation](spec/toolchain-tools.md#creating-a-package) follows the
[Cargo 0.89 creation flow](https://github.com/rust-lang/cargo/blob/0.89.0/src/cargo/ops/cargo_new.rs#L752-L809)
for parent membership and comment-preserving TOML edits. Kagari has its own
exclusion, nested ownership and default selection rules. The package loader
owns those rules and the package name check. The CLI previews the two proposed
manifests against existing members before publishing files. For example, a new
`apps/demo` under `members = ["apps/*"]` needs no parent write. A duplicate
package name fails before either manifest changes. Parent replacement shares
the formatter's identity, link and concurrent edit checks. Multi-file
publication still assumes a caller-controlled directory tree.

[Terminal feedback](spec/toolchain-tools.md#output-contracts) uses the
existing stderr shell. Timings cover preparation up to script entry.
The managed store counts actual deletions under its cleanup lock. Local tests
sample creation, workspace membership and rollback, run streams, human and
JSON diagnostics, formatting, progress and selective cleanup. Windows hard
link and junction cases passed. The Windows symbolic link setup in
`cargo test -p kagari-cli --bin kg writeback::tests::symbolic_file_and_directory_links_keep_their_relationship`
failed locally with OS error 1314 before the assertions. Keep that check on
a symlink-capable CI host, along with non-Windows and full workspace coverage.

The current workspace product names are:

| Role | Package / command |
| --- | --- |
| Embedding SDK | Rust package `kagari`, imported as `kagari` |
| Installable toolchain | Rust package `kagari-cli`, executable `kg` |
| Internal components | Existing responsibility-based `kagari-*` crates |

The SDK package and directory are `kagari`, imported as `kagari`; the CLI package
remains `kagari-cli` and provides only the `kg` binary. Consumers, feature checks,
examples and current documentation use these names. No forwarding SDK package or
compatibility command is retained. The [embedding specification](spec/embedding-api.md#installed-programs-and-public-paths)
owns the installed Program/live Module API independently of product naming.

Focused rename validation passed: SDK typed-call and Cranelift preparation cases,
CLI parsing/artifact execution, and the standalone source-free async consumer
(nine selected tests). These cover renamed dependency, feature and binary boundaries.
The `kg` binary also ran source with and without JIT; benchmark compilation,
production dependency guards, CLI-scoped Clippy, structure, formatting and diff
checks passed. External dependency versions are unchanged. Complete workspace,
SDK feature and backend/platform acceptance remains CI work.

Dependency-free `kagari` and `kagari-cli` reservation packages at `0.0.0-reserved`
were published on 2026-10-12 under separate authorization. The reservation SDK has
no API and its `kg` executable rejects script commands. They are not functional
releases. Before functional publication, verify component name ownership, add
registry versions alongside workspace paths and publish the required dependency
closure; omit unrelated implementation tools. Release automation, version policy
and functional publication require their own activation. No package publication
is authorized by the completed source-package implementation.

The first-release [formatter, checker and linter](spec/toolchain-tools.md)
are implemented. CLI owns arguments and IO; formatting uses lossless syntax without
dependency resolution, and check/lint share HIR analysis and strict language checks.
Required diagnostics cannot be disabled through optional-rule policy.

[CLI entry selection and exit status](spec/packages.md#cli-entry-and-exit-status)
are shared across run modes. Sema retains the reason an entry was not selected.
Only execution requires the checked entry. Standalone bytecode supplies a
verified optional entry without source history. Keep the SDK's typed result
intact and use its exact scalar accessor once at the CLI boundary. The old
`Result<(), CliError>` path lost `42` even for a direct `i32` return. Passing
the signed status to [Rust 1.100.1 process exit](https://doc.rust-lang.org/std/process/fn.exit.html)
after command cleanup preserves the platform's available bits. Constructing
a portable [ExitCode](https://doc.rust-lang.org/std/process/struct.ExitCode.html)
from `u8` inside the command would discard high bits on Windows.

Focused Windows checks covered source, project, source-free KBC and KAPP,
Eager and Tiered JIT, and a source-free Cranelift AOT bundle. A direct
`-7` survived process exit. `Ok(42)` and `42u32` exited 0. The SDK retains
the typed result. The CLI IO test previously expected eager preparation to
reject string interpolation. This fixture now runs natively at entry, so
the test compares its exact output with VM execution and keeps the missing
JIT feature rejection. Unix process behavior and broader matrices remain
for CI.

Deferred source-tool work includes on-type formatting, comment reflow, import sorting,
skip regions, check/lint stdin overlays, watch/daemon,
per-path configuration, custom rules, autofix and persistent caches. Further lint
candidates include unused
imports, dead declarations, ignored Results, unreachable code, dead stores,
expression simplification and measured performance advice. Each requires its own
semantic justification for exports, trait lookup, traps and side effects; none is
part of the current rule set.

LSP01–LSP18 passed selected local acceptance. The
[language server architecture](architecture.md#language-server-foundation)
owns the implementation contracts. The [LSP guide](lsp-architecture-design.md)
covers package selections, library sources, editing decisions and the
[acceptance sequences](lsp-architecture-design.md#editing-sequences).
See the [release measurements](performance-baseline.md#interactive-editing-and-shared-diagnostics-on-windows)
for the 300k-line workload, the rotating package control and shared files.
The [editor experience audit](#editor-experience-audit) found gaps in
those samples and records the next decisions below. The remaining
editor work adds no gate to step 04.

- **Fresh inputs.** Opening or saving during a full refresh can still
  stall a request. Measure discovery separately from preparation and
  duplicate checks in the [compiler pipeline audit](#compiler-pipeline-audit-and-remediation).
  Preserve overlay precedence, dependency invalidation and cancellation.
- **Completion and imports.** Without an established destination a
  completion can still add parentheses. A qualified re-export with no
  visible short name or direct declaration path can lack a pattern
  completion or match repair. Qualified symbol search follows written
  paths and does not expand arbitrary re-exports.
- **Edits.** Keep conservative qualification or refusal where a strong
  binding can hide a glob, a pattern could change meaning or a static
  receiver shares a name with a generic parameter. Narrow these cases
  using checked targets. [Expression editing and generic help](#expression-editing-and-generic-help)
  owns the proposed postfix, extraction and inline boundaries.
  Unused-import removal must account for re-exports, method lookup and
  package participation. Nested range formatting and damage before a
  selection require preservation guarantees from the formatter.
- **Editor integration.** Linked editing remains open. A Run lens needs
  an explicit user gesture and a verified package, entry point and working
  directory. See [module navigation](#module-definition-navigation) for
  source-backed qualifiers. Keep manifest schema support in the client.
  Launching Zed 1.33 during extension indexing can require restarting
  the language server. A signature request can precede the second edit of an
  auto-import. See the [Zed guide](../editors/zed/README.md#prerequisites)
  for recovery and the [VS Code guide](../editors/vscode/README.md#language-server-settings)
  for per-editor behavior.

Full workspace and full editor-tooling CI, clean Linux editor
installation, the complete syntax-example inventory and broader platform/editor
matrices remain open. Renaming a trait member requires coordinated edits
to methods, associated types or constants across implementations. Fixes
for associated type choices also remain open. Marketplace publication is
outside this scope. The [editor guide](../editors/README.md) owns installation
and host checks for the [platform packages](../editors/README.md#distributing-and-installing-editor-packages).
Follow [VS Code's platform-specific packaging](https://code.visualstudio.com/api/working-with-extensions/publishing-extension#platformspecific-extensions)
with `vsce` 4.0.0: match the native server to the extension host, not the UI.
For Zed 1.33, use the [installed/work split](https://zed.dev/docs/extensions/installing-extensions):
ship the analyzer in the extension's own work directory, which resolves
relative server commands. The ZIP is an offline overlay, not a gallery API.
Both builds use Cargo's locked release artifact rather than the builder's PATH.
Windows checks cover replacement of live and broken dev links, regular-directory
backup, corrupt ZIP rejection and rollback of the server on adapter failure.
In isolated Windows x64 profiles with the global analyzer removed from PATH,
VS Code 1.151.1 passed the installed VSIX suite. Zed 1.33.0 loaded the ZIP's
grammar and launched its `work/kagari/bin` executable. With only trace arguments
set, `initialize` and `semanticPreparation` succeeded and `openDiagnostics`
reached `ready` for `zed-smoke`. The trace is not a raw protocol transcript.
Both archives passed CRC checks and held the same executable without a
`VCRUNTIME140.dll` import. Remote workspaces, other platform packages and CI
remain unverified locally.

Function-keyword completion previously treated even a following declaration
as part of the signature. The existing template owner now recognizes a sibling
declaration without consuming it. In an isolated Windows Zed window, typing
`fn` before `fn other() {}` and confirming replaced only the two typed bytes
with an empty-name function skeleton. The slot and protocol tests also cover
existing signatures, trait terminators, CRLF indentation and plain clients.
A second Zed trace confirmed that typing a name and using Tab twice placed
subsequent input in the parameter list and then the indented body.
Workspace Clippy on Rust 1.101.0
is blocked by `unnecessary_lazy_evaluations` in `kagari-sema/src/program.rs:529`
(`cargo clippy --workspace --all-targets -- -D warnings`); the Sema owner
should resolve it before workspace acceptance. Both packages now
include the [shared file icons](../editors/README.md#file-icons). The flame
uses deep orange on light or unknown backgrounds and gold on dark ones.
Windows checks covered README and offline viewer theme switching, installed
VSIX assets and Zed theme indexing. Visual
checks of the selected themes in both editors remain part of host acceptance.

FMT01–FMT04 passed local acceptance. The [formatter architecture](architecture/syntax.md#formatting)
owns syntax-driven layout, final-document preservation and isolated range
recovery. The [tool specification](spec/toolchain-tools.md#formatting-guarantees-and-writeback)
owns current behavior. The complete grammar fixture inventory, broader editor
and platform coverage, and full workspace tests remain in CI.

Project formatting releases each discovery parse after deriving module
declarations. It starts per-file formatting after acquisition has accepted the
member, so this route still parses clean sources again. Any parse handoff must
preserve member-level acquisition failure before writeback and bound retention
of syntax and pending output. Evaluate it with a project-format workload.

Old analyzer repository retirement remains a separately authorized administrative
action. Its public tree at `4a05bc564dd56c5e32f68c7f0138ddc83840cec2` and public
issue/PR/release metadata were audited: only skeletons/design intent were present,
with no unique behavior to transfer. No code was copied; the old workspace declared
`MIT OR Apache-2.0` but contained no license texts. Its public wiki lookup returned
`Repository not found`. The owner must confirm preservation of inaccessible
private/deleted/wiki/project material before deletion; no remote mutation has been
performed and no build/test depends on that repository.

The [script testing plan](script-testing-design.md) has reached ST05.
ST01–ST04 implement mode-aware discovery, a checked inventory,
[in-memory SDK suites](spec/embedding-api.md#script-test-suites) and
serial [`kg test`](spec/toolchain-tools.md#script-testing). Only the
selected root enables test items. Each case gets a fresh actor on the
same linked image. ST05 adds [dual-mode check and lint](spec/toolchain-tools.md#checking-both-variants).
[ST06 measurements](script-testing-design.md#st06-execution-measurements)
support deferring parallel execution until a representative CPU-bound
suite justifies per-invocation capture and ordered buffering. `-j` still
controls compilation only. The [acceptance gates](script-testing-design.md#implementation-gates-and-acceptance)
are independent of GC and observability work.

`kg repl` remains a separate unimplemented mode, now specified in the
[interactive REPL design](repl-design.md) (`R01`–`R02`, sharing
`SnippetCompiler` with [debugger Tier 2 evaluation](debugger-design.md)).
Explicit public-function selection and argument forwarding, standalone
dependency/host declaration policy and file-versus-project discovery for the
remaining execution modes need concrete mode contracts before implementation.
Current private `main` handling remains the separate verified entry capability.

A proposed REPL keeps analysis/runtime state and explicit GC-owned bindings/results:
`val x = 10;` followed by `x + 2` displays `12`. Invalid syntax/types must not commit
input. Traps retain completed side effects; persistence is not transactional rollback.
Multiline input, expression results, declaration lifetime and reset behavior need
acceptance criteria. Rejecting duplicate declarations with `:reset` is the initial
proposal; redefinition/reload policy remains open. Reuse ordinary analysis, execution,
cancellation, roots and pinned generations, without a second interpreter or new
standalone top-level-statement rule. [Debugger tooling](debugger-design.md) owns its
separately proposed debug/DAP modes.

## KBC disassembly

The delivered [offline `kg inspect` contract](spec/toolchain-tools.md#kbc-disassembly)
provides full instruction rendering, a compact function directory and exact
name/artifact-slot selection. [Bytecode output](spec/bytecode.md#disassembly-output)
owns scoped references, word PCs, exact operands, safe rendering and
nonauthoritative debug annotations. [Artifact validation](spec/artifacts.md#offline-disassembly-validation)
and [library ownership](architecture.md#offline-bytecode-inspection) preserve bounded,
complete current-format verification without source files, runtime construction or
installed host providers. Paths show retained executable records, not reconstructed
source declarations; optional MIR remains opaque.

Full-workspace tests and the complete feature/backend/platform matrix remain
**pending CI and unrun**; delivered behavior and documentation do not establish
that acceptance. Source decompilation, CFG reconstruction, source-like output,
MIR/native browsing, raw-invalid inspection, JSON/machine-protocol output and
editor/web integration are outside the delivered scope.

## Language documentation website

The independent [Astro/Starlight language guide](../site/README.md) is implemented:
27 substantive English guide/tool pages, shared editor grammar, canonical source includes,
static-output checks and a default-disabled least-privilege Pages workflow.
Specifications remain the semantic authority; site maintenance and publication
setup belong in its README, not a second execution ledger.

Focused local acceptance passed on Windows with Node 22.21.1/npm 10.9.4 and
Chrome 155.0.8059.82: fresh 25-page/404 output, links/anchors/assets/base,
20 source includes, script contracts, and selected desktop/mobile browser coverage
for real search, themes, code/copy, nested routing, keyboard access and Playground.
Selected CLI and SDK examples/host-boundary tests passed. This is not complete
cross-browser/platform/accessibility or full Rust workspace acceptance.

Open acceptance and follow-ups:

- Run the new workflow on GitHub's Linux/Node 24 environment. Local Windows
  results do not establish CI acceptance or Linux/macOS browser discovery.
- Public settings and deployment at the proposed
  `https://kagari-lang.github.io/kagari/` remain unverified and disabled by default.
  Pushes, settings changes and activation require separate authorization. After
  authorization, follow the site README's Pages/environment/opt-in setup and
  check the live project base, nested routes, assets, search and 404 behavior.
- Track an upstream-compatible fix for
  [GHSA-rj75-hqrm-r3gf](https://github.com/advisories/GHSA-rj75-hqrm-r3gf).
  The current lock has 10 moderate package entries for that single selector-parser
  advisory; high-threshold audit passes, moderate-threshold audit does not.
  The narrowly accepted trusted build-time boundary is documented in the site
  README. Do not force incompatible overrides or treat this as a patched parser;
  re-review before dynamic CSS, remote theme/plugin or request-time inputs.
- Browser Playground/WASM ownership and remaining acceptance are described below.
  Translations, full API generation, versioned release sites, custom domains and
  analytics remain separately scoped. Source-build
  instructions remain necessary until a functional toolchain release exists.

## Browser WASM execution

The fixed-width migration and browser-hosting implementation are complete. Current
contracts belong to [architecture](architecture.md#browser-hosting), the
[browser adapter](../crates/kagari-web/README.md) and
[site guide](../site/README.md#playground-ownership-and-acceptance); completed phase
ledgers live in Git history, not a parallel plan.

Script isize/usize were removed, standard lengths/indices/counts use u64, and Rust
storage narrowing stays checked. The browser runs the existing frontend/interpreter
with default source support or an independent frontend-free `.kbc` product, not a
WASM code-generation backend. One lazy-loaded Playground route uses bounded Worker
execution and exact-product Pages builds. Selected source, source-free, Worker and
UI contracts passed in Chrome, including Unicode diagnostics, lossless integers,
ordered effects, cancellation and fresh-instance recovery. Native contract tests
remain evidence for precise root/loan and pinned-generation cleanup; labelled
browser fault wrappers are not proof of Rust panic recovery.

Remaining acceptance and explicitly deferred work:

- Run full workspace/backend/feature/platform acceptance in CI; no local full sweep
  was performed. Source-free graph and selected real execution are established,
  not every target or host-capability combination.
- Run the expanded Pages workflow on Linux/Node 24, including cold Cargo and CLI
  acquisition budgets. The nested Unix timeout/interrupt contract passed in WSL,
  but that is not cold GitHub Actions acceptance.
- Read-only live diagnosis on 2026-10-20 verified successful Run/repeat behavior,
  WASM MIME, gzip and ten-minute cache headers. First successful Runs took 25-36 s
  on the measured route, with transfer failures also observed; warm repeats made
  no requests yet took about 4 s. The served representation changed mid-probe and
  exact live revision/profile was unavailable. This is not stable-release or full
  deployment acceptance, nor authorization for pushes/settings changes.
- [Matched dev/release profiling](performance-baseline.md#browser-compilation-latency-2026-10-20)
  at 98f5c39d establishes that release alone is insufficient: minimal-program fresh
  construction/compile medians were 4.88 s dev and 3.65 s release; retained-session
  release recompilation remained 2.63 s. About 69% of one sampled compile was MIR/
  bytecode verification, with allocation-heavy type limits/trait proofs and three
  bytecode verification boundaries. Keep this separate from steady execution gates.
  Subsequent [compilation/startup work](#fast-compilation-and-eager-startup)
  implements the direct source/preparation path, efficient eager verification and
  release product recipe. Its matched results retain the unmet compile/load target
  separately from this historical diagnosis. Malformed-artifact, type-limit,
  trait-proof, source-free and lifecycle guarantees remain. Permanent engine reuse,
  artifact pruning and delivery-size work remain separate; no unbounded identity
  retention or relaxed validation is allowed.
- Other browsers/platforms, hard heap/compiler quotas, external async wake providers,
  threads/shared memory, WASI, arbitrary JS callbacks, browser live reload, i128/u128
  and a WASM code-generation backend remain outside this delivery. Existing native
  and interpreter optimization work remains separately owned.

## Fast compilation and eager startup

The implementation is locally closed as of 2026-10-21. The user accepted closure
with the 500 ms compile/load target explicitly unmet and declined an additional
optimization phase. The completed execution plan is removed; Git history retains
its phase decisions and validation ledger.

Source runs now use [direct sealed preparation](spec/embedding-api.md#direct-source-preparation),
with explicit artifact export/import and opt-in native-input retention. Shared
bounded type traversal, graph-owned proof resources and exact dependency views
reduce repeated preparation while preserving eager validation, host binding,
cancellation, debug/GC metadata and generation-pinned reload. Immediate CLI,
embedding and browser consumers use the direct route, and browser products use
release builds. [Architecture](architecture.md#compilation-pipeline) owns the
verification and evidence-lifetime boundaries.

[Matched Mac release measurements](performance-baseline.md#direct-source-preparation-2026-10-21)
reduce minimal first compile/load from 2748.8 to 708.9 ms and fresh construction
plus compile from 3554.6 to 1458.2 ms. The 1500 ms median startup target is met;
the 500 ms compile/load target remains unresolved, without changing its threshold.
Selected local correctness, source-free, real-browser/Worker and implementation
checks passed. Full workspace tests and complete feature/backend/platform matrices
remain CI-owned and unrun locally. The products were not pushed or deployed.

Deferred follow-up: source analysis and MIR lowering now dominate the sampled
remaining compile time. Review snapshot-owned signature input environments and
checked lowering facts before selecting another optimization; imported binding
construction precedes signature reuse, and native-default/ABI lowering still uses
HIR aggregate normalization. The performance record retains the sample weights,
workload growth, memory results and limits of that diagnosis. This is not proof of
an R7 specialization-round or R16 flow-scheduling cause. Subsequent bounded
analysis work below resolves R16 without reclassifying this latency goal. Further
frontend work requires a separately authorized scope. Persistent incremental
compilation, permanent engine reuse, global caches, artifact pruning and AOT
expansion remain separate.

## HIR ownership and compiler handoff

Sema separates temporary checker state, immutable declaration/body facts and
owner-checked source views. The compiler pairs those views with executable evidence
in `CheckedCompilation`, expands short-lived semantic operations, plans instantiated calls and constructs
MIR through one production path. SourceEvidence retains authored/static provenance;
unused whole-record identity conversion is removed. Private tests are grouped
under their owning modules, with source-to-data examples and navigable rustdoc.
The [HIR guide](architecture/hir.md) owns the data flow and read paths; the
[performance record](performance-baseline.md#hir-architecture-and-candidate-filtering-macos-2026-11-06)
records workload-specific timing, memory and the single candidate-filter experiment.

Focused boundary tests, HIR doctests, strict rustdoc, rendered documentation,
structure/fmt and workspace all-target Clippy are locally validated. Full workspace
and complete feature/backend/platform acceptance remain CI-only and unrun here.
FA06 separates semantic reuse from navigation refresh (see below).
Physical per-body arenas were delivered by FA04, not this migration. Union-find,
general constraint work queues and persistent query frameworks remain separate.
No runtime, GC, language or backend ownership change is implied.

Integration with main at `4a9446d7` preserves the checked compilation handoff and
completed-expression terminator coverage while adopting TP14 test pruning, shared
verified MIR, syntax recovery repairs and dependency updates. All 25 selected
Windows tests pass: statement parsing/budgets (18), compiler foundation (3), HIR
recovery/hash constraints (2), SDK interpolation diagnostics (1) and VM native
cancellation cleanup (1). This selection covers conflicting tests and representative
frontend/runtime consumers. Structure, fmt, workspace all-target Clippy and diff
checks pass; complete workspace, fuzz campaigns and feature/platform matrices remain
CI-only and are not claimed by this merge.

The readability follow-up makes consuming string scans, list/struct-tail recovery,
HIR statement cancellation and shared-method eligibility explicit without changing
language admission or recovery ownership. Source decoding now reports cancellation
at its own completion boundary, not as malformed input. Syntax/HIR rustdoc and the
owner guides clarify source-to-node mappings, partial construction, recoverable
versus checked facts and retained definition scopes. No new test cases were added;
the existing decoder cancellation scenario now also asserts the typed outer error.
All 46 selected tests pass across literal decoding, interpolation/recovery, list
ownership, callable contexts, retained cancellation snapshots and source-free
operation verification. Source/syntax/HIR doctests and strict private-item rustdoc,
guide file-link checks, structure, fmt, workspace Clippy and diff checks pass.
Complete workspace/platform matrices and fuzz campaigns remain CI-only; no
performance improvement or exhaustive documentation coverage is claimed.

### HIR storage and attribute refactor

HR00–HR08 implementation is complete; required acceptance remains open. The
[HIR architecture](architecture/hir.md) owns current structures and contracts: owned ID-linked
`Module`/`HirNodes`, function-local parameters, typed attributes, canonical binding records,
analyzer `.queries()` views and demand-built editor indexes, and private lint projections.
That migration retained module-wide node storage. [FA04](frontend-and-identity-architecture-plan.md#fa04-completion--compact-body-storage-and-scoped-local-acceptance)
later replaced it with per-body arenas, compact local slots and paired source
maps. The external-arena/direct-reference migration was withdrawn.
HC01–HC04 temporarily removed cross-request source-stage reuse; FA06 restores
bounded reuse without changing snapshot ownership.
The completed execution plan is removed; Git history retains its phase ledger.

**Local evidence:** 144 analyzer library, 19 lint and four stdio tests pass.
Focused HIR/compiler/source-free cases cover import settlement/cancellation, captures,
rebinding, stale identities, reuse and checked artifact boundaries. Dependency/compile-route
audits find no production HIR/compiler/SDK → analyzer edge or eager editor-index preparation.
This samples the affected boundaries, not the full workspace/backend/platform matrix, and
makes no speedup claim. HR08 additionally passes 52 selected identity/staged-analysis,
compiler/admission and actual-native reload tests, affected all-target checks, SDK native-only
library check, scoped Clippy, structure and changed-file formatting. A read-only review found
no actionable introduced bug in the binding, scope, navigation or member-checking boundaries;
its focused tests also pass. Strict private-item HIR/analyzer rustdoc, all four HIR
doctests, final diff and documentation-link checks pass.

**Acceptance limits:** the historical dropped-snapshot assertion, syntax formatting, placement
Clippy and Runtime documentation test-consumer blockers were repaired during the Native frontend
integration. The reuse scenario now distinguishes dropped-graph rebuilding from retained-snapshot
reuse while preserving transitive invalidation and a fresh-analysis oracle. Current required local
quality gates and directly affected regressions pass. Full workspace and exhaustive feature/backend/
platform coverage remain CI-only and pending; local acceptance is not a full CI claim.

SO00–SO03 is implemented and locally validated. Record slots now issue HIR IDs. Nodes and declaration
records carry their origins, with optional exact name and static-initializer ranges. Local and
generic records own names and binder bounds, and each trait method ID selects an owner-relative
slot. The current lowering retains the authored source and its module; records retain their
source origins. See [HIR storage and IDs](architecture/hir.md#storage-and-ids).
[HIR reverse lookup](hir-model-review.md#deferred-hir-reverse-lookup) remains deferred. The
[visibility follow-up](hir-model-review.md#hir-visibility-follow-up) records candidate API
restrictions; the origin identity fix rejects foreign IDs in source-backed records without
changing those APIs.

Structure, workspace formatting, workspace all-target Clippy and diff checks pass. Final
focused validation has 12 passing test executions covering HIR admission and reuse, structured
origin validation, analyzer name navigation, actual Native reload, closure captures and execution
of the same artifact with and without SDK source support. All four HIR doctests and strict
HIR/analyzer rustdoc pass. Full workspace and exhaustive matrices remain CI scope.

Import provenance now leaves physical sites absent for source-less declarations and re-exports.
The focused HIR import selection passes (46 passed, one measurement ignored), including both a
written import with an exact site and its resolved source-less standard-library re-export.
`cargo test -p kagari-analyzer --lib imports_provenance` reports two passes and two existing
navigation failures, also reproduced with a retained pre-change test binary. The grouped-directive
and repeated-`super` tests return hits where a prefix should have none; the grouped-directive test's
exact leaf/root ranges pass before its navigation assertion fails. Analyzer prefix navigation is
separate follow-up; those assertions were not changed by the location migration.

The compiler's `aggregate_instances_are_concrete_deduplicated_and_budgeted_with_functions` hits
`CompileLimitExceeded` at limit 4. It also fails on clean `4665f274c`. The
[generic instance worklist](#program-owned-generic-instance-worklist) owns compiler-side review.
Reproduce with
`cargo test -p kagari-compiler --lib tests::lower::aggregate_instances_are_concrete_deduplicated_and_budgeted_with_functions -- --exact`.

The SDK's `provider_callback_retains_captures_partial_output_and_heap_results` fails during
parsing with `E0008`. The fixture uses the reserved `native` keyword as an
import alias. The first diagnostic reproduces in a pre-SO00 SDK test binary. The SDK embedding
fixture owns that follow-up. Reproduce with
`cargo test -p kagari --lib provider_callback_retains_captures_partial_output_and_heap_results`.

The [immutable compiler handoff](hir-model-review.md#immutable-hir-to-compiler-handoff)
separates source declarations from typed executable identities. FA06 changes the
query entrypoints, not compiler ownership of executable admission.

[Generic substitution and trait resolution](hir-model-review.md#generic-substitution-and-trait-resolution)
records the current inference, normalization and proof paths, the rustc comparison and a proposed
shared applicability boundary. It is a design review, not an activated implementation phase.

**Historical single-run frontend (HC01–HC04):** Requests prepared source facts at
the requested depth without consulting earlier results. Inline modules still
shared a physical parse within the request and retained results stayed readable.
Focused local tests covered selected-body isolation/eligibility, imported
signature edits, inline diagnostic ownership, sidecars, cancellation, compiler
handoff, retained analyzer queries and source-free execution. Structure,
formatting, workspace all-target Clippy and diff checks passed; full workspace
and feature/backend/platform matrices remain CI-only.

[Matched measurements](performance-baseline.md#single-run-hir-frontend-macos) show no material
change to fresh HIR or minimal browser compile/load on the tested Mac. The browser candidate is
271.6 ms median, below the 500 ms target on this workload. Repeat full snapshots with a retained
old result were substantially slower. These are measurements of the single-run
implementation, not of FA06. Incremental parsing and LSP scheduling remain separate.

### FA06 semantic views and in-memory reuse

FA06 implements `SemanticDb` and the read-only `ProjectView`/`ModuleView`/`BodyView`
API. It replaces the stage wrappers and six analyzer adapters with one query
adapter, preserves declaration/signature/body query depth and diagnostic-only
recovery, and adds bounded in-memory reuse for exact source views, semantic
signatures and constant owners, and per-body facts. Retained views keep their
own source-bound facts. [`CheckedProgram::source_function`](../crates/kagari-sema/src/program.rs)
validates the full source unit before indexed function lookup. The unused
`TypeTable::implementation_method` bridge is gone; `CheckedAnalysis::to_unverified`
is internal to Sema tests. The bounded protocol search now uses the caller's
budget; broader native selection and normalization are outside the fix.

The [FA06 completion record](frontend-and-identity-architecture-plan.md#fa06-completion--fallible-views-and-bounded-semantic-reuse)
records implementation, scoped local acceptance and matched workload evidence.
Full workspace and exhaustive feature/backend/platform acceptance remain pending CI.

The [FA05 checkpoint](frontend-and-identity-architecture-plan.md#fa05-completion--unified-type-values-and-semantic-ownership)
records four pre-existing SDK source-module failures reproduced on FA04:
`dependency_generic_implementation_overlap_respects_trait_arguments` (missing
root impl diagnostic), `dependency_generic_implementation_checks_specialized_bounds`
(expected successful compilation),
`source_and_encoded_programs_execute_transitive_calls_and_shared_struct_layouts`
(expected `kagari-core` artifact membership), and
`wildcard_import_follows_a_public_standard_module_alias` (unknown `pkg::facade::cmp`).
They remain SDK source-module follow-up, not claimed fixed by FA06. The distinct
[FA02 baseline SDK regressions](frontend-and-identity-architecture-plan.md#local-acceptance)
also carry forward: `complete_package_batch_adds_modules_and_preserves_state_and_failed_baseline`
(incompatible-update error category) and `async_failure_provenance_contract`
(snapshot setup lacks task/prelude bindings).

### Sema catalog and body-checking performance

`SE01`–`SE04` are implemented and locally validated; see the
[Sema engine plan](sema-engine-redesign-plan.md#se04-local-acceptance) for the
paired evidence and CI scope. The checker uses indexed candidates, pass-scoped
visibility, scoped trait-query memoization and body-local union-find inference.
Context-typed bodies can complete in one checked traversal; bodies needing
non-local inference retry with the existing solver. The full deferred-obligation
engine is unscheduled pending real-workload evidence.

### HIR hash collection policy

HIR now uses centralized `HashMap`/`HashSet` aliases backed by `rustc-hash` 2.1.3, including
string and structural type keys, as requested. Existing ordered collections and other crates'
hash policies are unchanged. The shared `type_valid` validator accepts a caller-selected
BuildHasher, and the compiler constructs HIR GenericBounds through Default; these are boundary
adaptations, not migrations of those crates' own maps. No feature, per-engine policy or measured
performance gain is included in this checkpoint.

[The HIR policy owner](architecture/hir.md#hash-collection-policy) records trusted-input assumptions,
unspecified iteration and the matching Rust mechanism. Adversarial-input/HashDoS treatment is
explicitly deferred: it must assess source, identity interning, structural keys and source-free
verification entrypoints, rather than treating randomized Fx seeds or a Cargo feature as a security
boundary. Preserve validation/cancellation and canonical output order during future changes.

Selected local validation passes: HIR all-target checking; 40 HIR import-solver, substitution,
constraint, signature/declaration-cache, identity and compiler-admission tests (one existing explicit
measurement test remains ignored); four HIR doctests; 10 compiler source-package/source-free-visibility
tests; five SDK session/installation tests; structure, workspace formatting, workspace all-target Clippy
and diff checks. No full-workspace tests or exhaustive matrices ran. The optional blake3 build-script
warning is resolved under [dependency maintenance](#dependency-maintenance). Embedded Kagari source,
literals and comments were preserved.

The analyzer Native-facade revision-invalidation failure exposed by the hash selection is resolved
at the [Native input dependency boundary](#native-model-replacement), not by changing the hasher.
Cross-provider dependency inference no longer queries another provider's type in the requesting
module's independent identity table. Existing query/signature/documentation assertions remain;
this repair adds no registration privilege, binding check or hash-policy change.

## Compilation cancellation polling

Coarse syntax checkpoints and the unified `parse(source, options, cancel)` API
are implemented and locally validated. The
[syntax architecture](architecture/syntax.md#failure-and-resource-boundaries)
owns checkpoint placement, cleanup and exact limits; its entrypoint and AST
documentation covers options, diagnostics, recovery, retention and traversal.
The completed plan is retired. Shared token/runtime behavior is unchanged.

HIR analysis now propagates cancellation through stage results and cache comparison,
rejects interrupted work before publication, and batches ordinary statement/expression
polls while retaining internal checkpoints in long algorithms. Exact semantic
budgets remain independent of polling. The [HIR ownership guide](architecture/hir.md)
owns these contracts; shared identity/token APIs, runtime cancellation and executable
product conversion policy remain unchanged.

The [installation contract](spec/module-activation.md#retained-demand-coverage-and-bounds) supersedes
the earlier proposal to integrate the update budget into compiler lowering.
Full workspace and complete feature/backend/platform
validation remain CI-only and were not run locally.
The [performance report](performance-baseline.md#coarse-syntax-cancellation-first-version)
records matched normal-path measurements and current-version response diagnostics;
ordinary parsing is broadly unchanged with noisy adverse rows, and no universal
response-latency guarantee or end-to-end compiler speedup is claimed.

## Program-owned generic instance worklist

R7-01 through R7-04 are implemented and locally accepted. The
[architecture](architecture.md#program-owned-instance-scheduling) owns persistent
module state, delta scheduling, bridge-tail identities and candidate closure.
Whole-module regeneration and its old internal entrypoint are removed. Shared
bodies, foreign defaults, checked witnesses, dual compilation-budget accounting,
preoptimization update evidence and retained-demand verification remain intact.

[Matched bounded measurements](performance-baseline.md#program-owned-instance-scheduling-2026-10-26)
show one initialization per module and one generation per final body on tiny,
chain/fan-out and retained workloads. Instructions and encoded MIR sizes are
unchanged; timings have substantial environmental noise and whole-harness RSS is
not lowering-only memory. No universal complexity, startup-goal or runtime-speed
claim is made. Candidate assembly/proof work remains visible rather than replaced
with unchecked one-pass publication.

Five once-only scheduling/extraction tests, the deferred bridge-table layout/budget
case and selected compiler/SDK contracts passed, along with structure, formatting,
workspace all-target Clippy and diff checks. Full workspace tests and the complete
feature/backend/platform matrix remain pending CI. The completed plan is removed;
Git history owns its phase ledger. Two baseline-confirmed shared-body admission
failures are recorded in [review](review.md#shared-body-admission-follow-ups).
Artifact pruning, generated tuple-bridge update correspondence and GC remain
separate; neither those defects nor broader frontend latency work are closed here.

## Bounded analysis and MIR compaction

R16-R18 implementation and selected local acceptance are complete as of 2026-10-21.
[Architecture](architecture.md#bounded-flow-debug-availability-and-mir-deletion)
owns function-local debug availability, independent directional bytecode fixed
points and stable aligned MIR deletion. Required validation, cancellation, budget
exhaustion, debugger/GC facts and fresh seals after edits remain intact. The completed
AE01-AE03 execution plan is removed; Git retains phase decisions and validation.

[Bounded release measurements](performance-baseline.md#bounded-analysis-and-mir-compaction-2026-10-21)
record actual work reduction and native operation timing, including tiny-input setup
regressions. Current direct source and explicit artifact paths both execute the
representative input correctly; those current-only timings are not an end-to-end
before/after claim. Full workspace tests and feature/backend/platform matrices remain
pending CI; browser acceptance was not run. No push/deployment was authorized.
R19 coloring, runtime lifetime work and existing CS/BO/IP latency gaps remain
separate. Do not use these results as evidence that those performance gates passed.

## Runtime storage, parking and version identity

RL01-RL03 implementation and focused local acceptance are complete. The execution
plan is retired; Git history retains its phase ledger. Lasting ownership belongs to
[architecture](architecture.md), [execution transitions](spec/execution.md) and
[runtime version identity](spec/runtime.md). Scalar-only coloring preserves managed
locations and logical/debug liveness. Parking proves the actual retained graph once
per transition, retaining fresh post-poll checks and ready/waiting publication rules.
Private version tokens preserve exact preparation identity without retaining original
code merely for comparison; runtime authority and executable leases remain separate.

[RL01 capacity/work controls](performance-baseline.md#rl01-scalar-storage-class-allocation-2026-10-23),
[RL02 graph work and isolated timing](performance-baseline.md#rl02-transition-owned-parking-2026-10-23)
and [RL03 ownership probes](performance-baseline.md#rl03-exact-version-identity-and-bounded-retention-2026-10-23)
retain methods, results and limits. Focused contracts cover mixed decoded frames/GC,
debug/reused-frame access, pending completion/cancellation, source -> A -> B payload
release, exact-version native rejection and actual pinned native/AOT execution.
Private snapshot tests also verify backing release and the finite COW/capacity matrix.
Structure, formatting, workspace/all-target Clippy, diagnostics-feature Clippy and
diff checks passed. Full-workspace/backend/feature/platform acceptance remains CI-only;
these results do not close BO04/IP12/CS timing gaps or establish an end-to-end speedup.

R19/R14 and R13's version-marker subfinding are resolved. RL03's identity-writer
retention measurements apply to that baseline, not the current shared-name model.
Type/layout-only holders still retain retired code at 1/16/128 generations; [review](review.md) keeps that R13 follow-up for a
separately scoped ownership split. No session/domain or type/code migration is
activated. The Windows AOT check used an existing process-local MSVC linker override;
no persisted toolchain changes, push or deployment were performed.

## Persistent module static

Module-level `static val`/`static var`, lazy initialization, compatible shared state,
source-free verification and source/editor tooling are implemented. Lasting ownership
belongs to [persistent module state](architecture.md#persistent-module-state),
[declarations](spec/modules.md#persistent-module-statics), [activation](spec/module-activation.md)
and [runtime cells](spec/runtime.md#persistent-static-cells). Static continuity
preserves cells and original recipes, while ordinary helper and named callback calls
select current implementations under the [publication contract](spec/module-activation.md#live-installations-and-call-selection).
Completed phase ledgers are retained in Git history, not a second execution queue.

Focused local source/decoded tests cover full durable-value families, three-generation
publication, candidate isolation, cancellation, collecting reentry, failure poisoning
and retirement. Map/Set lookup preserves checked key relationships but selects
current callback bodies; content comparison remains caller-selected. Syntax/HIR/formatter/lint/disassembly tests,
grammar audits, Tree-sitter CLI corpus/query checks, TextMate checks, the runnable
example and required Rust quality checks passed. Full workspace/backend/feature
and platform validation remains CI-only; no performance acceptance is claimed.

Static syntax's native Node/capture tests remain blocked by pinned node-gyp 11.5.0
not recognizing the only installed Visual Studio 18.10.3 (no VS 2022 installation).
Actual WASM staging is blocked because the available Zed WASI SDK is 25.0 rather
than pinned 34.0; the version guard correctly rejected it before compilation.
Run those checks with supported toolchains, plus actual editor-host and complete
inventory acceptance, before claiming the editor matrix passed. Earlier editor-host
validation predates this syntax addition. No tool version was spoofed or upgraded.

Semantic LSP handlers and static-watch UI remain separately deferred tooling, not
implied by HIR facts or non-forcing runtime snapshots. Static persistence does not
provide disk recovery, callback rebinding or generic associated statics.
[Compatible additions](spec/module-activation.md#compatible-declaration-changes)
are implemented separately and preserve existing static cells and contracts. The
pre-existing equality receiver mismatch remains in [review](review.md#hash-lookup-equality-receiver-clarification).
RL02/RL03 must reuse the current initializer/frame/state owners rather than replaying
the replaced raw-slot model. Push and deployment remain unauthorized.

## Runtime storage redesign

RS01-RS06 are locally complete as of 2026-10-16. Receiver-independent interface
descriptions are shared, compact directory entries locate typed stores, and script
struct fields occupy a packed arena with direct scalar-bank transfers. General
Value transport, scalar frame banks, numeric buffers and full checked identities
remain in place. The implementation uses safe Rust; owner elision is deferred
because the measured node workload offers only a projected 0.49% benefit.

[Architecture](architecture.md#runtime-model) and the [runtime specification](spec/runtime.md)
own current contracts. [Matched measurements](performance-baseline.md#runtime-storage-2026-10-16)
record all frozen local memory/latency gates passing, including uncertainty near
GC thresholds. Focused tests and required local checks pass. The exhaustive
workspace and feature/backend/platform matrix remains pending CI; local results do
not establish that acceptance. Git history owns the completed execution ledger.

This completion does not activate downcast, NC migration or the proposed call-lifecycle
review. Universal 8-byte Value, new GC algorithms, state migration and native-backend
expansion were outside scope; interpreter/Lua throughput goals remain independent.

## Object storage overhead

OM01-OM05 completed local acceptance on 2026-10-18 at runtime `65bbf477`.
Native mutation revisions now belong to runtime-owned native records; the measured
common directory entry falls from 24 to 12 bytes. Interface heap identities locate
the snapshot store directly while preserving independent checked heap/metadata
identities, metadata-only roots and alias lifetimes. Value, full handles and packed
field storage are unchanged. Current contracts live in
[architecture](architecture.md#runtime-model) and [runtime](spec/runtime.md).

The [matched evaluation](performance-baseline.md#object-storage-overhead-2026-10-18)
records Point/Pair live storage down 21.49%/21.20% against OM01, and interface live
storage down a further 19.61-19.88% against OM02. All 29 OM01 timing, 26 inherited RS
and twelve additional forms gates pass, alongside memory/teardown/reuse checks,
28 focused contracts and required local quality checks. The failed first interface
prototype remains documented. These results do not establish Lua parity or the
unrun complete workspace/feature/backend/platform CI matrix; that acceptance stays
pending CI.

Per-layout groups are deferred: the optimistic sparse model adds 9.69% live bytes,
exceeding the +5% budget. Keep one packed arena. Revisit only with a concrete group
model that bounds sparse overhead without a second fallback engine; no grouping
implementation is queued automatically. The measured model does not prove all
future designs impossible.

Downcast, further collection-library work, collector changes and call-lifecycle
optimization remain separate scopes. The [downcast plan](interface-downcast-plan.md)
rechecks current storage APIs on activation. Git history owns the completed OM ledger.

## Library-owned native collections

### Script collections and concrete Native bindings

**SC00–SC06 implemented and locally exercised.** [Std](spec/collection-access.md)
implements `Vec`, `VecDeque`,
`HashMap`, `HashSet` and their cursors in Script over [Alloc buffers and guards](architecture/runtime.md#arrays-buffers-and-guards).
Script also owns JSON DOM traversal, random state and sampling, reductions,
String cursors and `StringBuilder`. [Ordinary Native declarations](native-registration.md#closed-declarations-and-typed-calls)
must be closed at definition, not just at the call site. There is no open
storage registration or per-application override. The [language-owned contracts](spec/standard-declarations.md#language-owned-contracts)
are not provider extension points. Rebuild pre-migration images, caches and
clients; switching existing live Native objects to Script layouts is not a
compatible reload. Use closed Rust leaves or ordinary Script generics instead
of generic provider registration.

The [collection modules](architecture/runtime.md#library-owned-collections)
keep public imports under `std::collections`. Private sequence and hash modules
now own the concrete definitions. Rebuild images and dependent artifacts after
the split: a re-export preserves source spelling, not the old type identity.
Local checks covered public imports, canonical method and interface targets,
image regeneration and a source-free Std consumer. [Interface formatting](spec/collection-access.md#conversion-and-dispatch)
now requires `Debug` on the elements (both keys and values for maps). Generic
callers that format views must supply those bounds. Reboxing `List<i8>` as
`Debug` requires a scalar `Debug` bridge as well as the view implementation.
Compact emission and verification now support that bridge through the
[checked helper path](spec/bytecode.md#calls-and-helpers).
Local regressions cover missing bounds, callback edits, cursor invalidation
and reboxing through an offline Std image.

Local coverage sampled open declaration rejection and closed installation,
source-free Core, independent Std and JIT consumers, the [external History](../crates/kagari-runtime/tests/compact_facade/history.rs)
collection, packed storage, Host retention, growth under quota, collision and
reload behavior, callback cleanup, parked cursors, JSON, String and RNG. The
collection and JSON selections ran with cancellation off and on. Focused Miri
used isolated storage tests; no integrated full Miri run. Full workspace tests,
AOT deployment and exhaustive feature/platform coverage remain CI-only.

**Open performance work, not a migration gate.** The [paired SC06 measurements](performance-baseline.md#sc06-script-collections-windows-x64)
show slower execution and larger images. Keep the Script ownership boundary;
no JIT improvement is assumed. Prioritize these independent controls:

1. Isolate JSON traversal, cycle checks, tape assembly and Rust re-decoding.
   Compare the same nested input and byte oracle, including failure limits.
2. Separate Script frame overhead from Buffer dispatch with fixed arrays,
   direct Buffer access, reserved Vec and Map hits. Preserve callback, reload
   and failure boundaries; no Std-only fast path.
3. Measure replacement without fresh rows while preserving admission for every
   new managed value. Compare overwrite allocation, reuse and post-GC retention.
   Quantify scanning sparse capacity before considering storage metadata.
4. Attribute image growth to retained code, specialization and metadata before
   changing preparation. Compare stripped bytes and verify/link independently.

**Historical NC01–NC05 baseline.** The earlier implementation used Native
lanes and Std providers for the four collections. At `5a492b0c7`, consumers were reconnected to the
restored APIs, the external provider exercised real node splits without private
Runtime access, and the [original `arrays` and `maps` Lua comparison](performance-baseline.md#frozen-original-collection-baseline-windows-2026-12-10)
was restored without replacing its workloads. The
[historical enum workload](../crates/kagari/tests/compact_composition/enum_storage.rs)
has a source-free Compact quota/GC witness at the original input size, not a
rerun of v1 counters.

### Native collections final acceptance

**Historical NC06 evidence on top of `5a492b0c7`, not SC acceptance.**
The following references describe the Native implementation at NC06. The
[parked `Vec<String>` cursor](https://github.com/kagari-lang/kagari/blob/5f3bd970d0bb4e11cc4f266fbaa02cfc3b5fb1f4/crates/kagari-stdlib/src/tests/execution/library_collections/async_cursor.rs)
keeps its collection and element across quota-forced GC: alias replacement is
visible on resume, while structural mutation makes the first resumed read trap.
The [retained zipper](https://github.com/kagari-lang/kagari/blob/5f3bd970d0bb4e11cc4f266fbaa02cfc3b5fb1f4/crates/kagari-stdlib/src/tests/execution/library_collections/library_mapping.rs)
keeps old closure bodies and their captured `Vec` across publication and GC,
but its ordinary inner calls use the new implementation. The hash reload case
still selects current key callbacks without rebuilding existing entries. The
[Std Host fixture](https://github.com/kagari-lang/kagari/blob/5f3bd970d0bb4e11cc4f266fbaa02cfc3b5fb1f4/crates/kagari-stdlib/src/tests/execution/library_collections/host_containment.rs)
reaches source-free linking and rejects a nested tuple Host lane with
`UnsupportedLaneType`; a separate Runtime test rejects a scoped capability
hidden behind an otherwise admitted reference at dynamic ingress.

Local checks passed: 40 Std execution/documentation cases, three external
provider cases, two SDK GC/DTO cases, independent frontend-free Std `.kbc`,
bundled image/map `--check`, fixture format, structure, workspace formatting,
workspace all-target Clippy and diff checks. On Windows, 28 Runtime cases passed
with `MIRIFLAGS=-Zmiri-strict-provenance cargo +nightly miri test --locked -p
kagari-runtime --lib --`, selecting `heap::storage::native`,
`vm::native::generic::tests`, `vm::native::generic::lanes::tests` and
`code::native::storage::tests`. Those cases check the same backing storage and
Native scope mechanisms used by Std. The additional full Std artifact test
under Miri timed out after eight minutes, after reaching test execution; it
passed natively but is not Miri evidence. Full-workspace tests and exhaustive
feature/backend/platform matrices remain CI scope. The completed plan is in Git
history; performance work is separate.

### Collection follow-ups

The [Std expansion plan](stdlib-expansion-plan.md) owns new library features and
tracks remaining content Hash and list work separately. The four concrete
collections now support conditional Eq and empty Default construction.
The [library inventory](standard-library-inventory.md) records requested
IndexMap/IndexSet/BTreeMap/BTreeSet products; the external fixed-key B-tree is
not one of them. Transparent collection serialization and Serde sequence/map
codecs are not part of the [Host/Serde delivery](#host-api-and-update-execution).

Any future shortcut must preserve [key semantics](spec/value-semantics.md#hash-containers-and-user-obligations),
current-call selection, cancellation and completed effects. Attribute costs on
current Script workloads before changing storage or dispatch. Earlier Native
lane measurements cannot establish a bottleneck in the new implementation.

**Deferred array and Buffer capacity.** Keep standard sequence positions and
lengths as `u64`. The [Buffer allocator](../crates/kagari-runtime/src/vm/native/buffer.rs)
and [GC array layout](../crates/kagari-runtime/src/heap/storage/arrays.rs) currently
limit a single backing store to `u32::MAX` elements. For example, a 4 GiB
`Vec<u8>` needs one more element than that count can represent. This follow-up
is independent of source indexing rules and has no scheduled milestone.

When revisited, keep the shared 8-byte GC header and ordinary array footprint.
Evaluate storing a full length only for oversized arrays. Compare prefix and
tail placement for allocator ownership, tracing and native element offsets.
Preserve checked host-size and layout arithmetic, heap limits and cancellation.
Review growth, VM and Host transfers, string consumers, JIT/AOT length loads
and [range proofs](../crates/kagari-codegen/src/compact/guards/interval.rs)
together. Exercise both sides of `2^32` with zero-width elements, then check
real payload addressing, reference tracing, allocation failure and ordinary
access costs before claiming larger capacity.

## Test execution cost

The user authorized [TP14 contract-test pruning](test-preparation-plan.md#contract-test-pruning-tp14)
on 2026-11-07 and subsequently requested all three audited directions. The
finite candidate set is implemented: weak/empty duplicates are removed, unique
assertions share existing scenarios, and historical/spelling/Cartesian matrices
use explicit representative samples. The plan records every relinquished
dimension and deliberately retained independent oracles/product boundaries.
Static Rust registrations decrease by 125; 154 focused Rust tests and selected
Python/Node/native-corpus checks passed, as did required local structure/format/
Clippy/diff checks. Exhaustive CI and unrun browser/WASI/editor hosts remain
pending. This is independent of the layout work below and makes no measured
speedup claim. A subsequent [slow-test preparation follow-up](test-preparation-plan.md#slow-test-preparation-follow-up)
reduces SDK interpolation rejection to one owner-propagation sample and reuses
immutable preparation across the full VM cancellation sweep. Seven focused tests
and required local checks pass; isolated execution samples are recorded with their
limits, not as full-suite or concurrent-CI performance guarantees.
[CPU-utilisation probes](test-preparation-plan.md#cpu-utilisation-investigation)
confirm intra-binary concurrency (about 20 cores sampled on 24 logical CPUs),
but expose an SDK low-parallelism teardown interval while multiple cases remain
active. Subsequent [native stacks and MIR retention](test-preparation-plan.md#native-stack-attribution-and-immutable-mir-retention)
show Windows heap waits in allocation/release across production metadata owners.
SDK publication attachments now share immutable verified MIR instead of copying
it on load. Three alternating 21-case samples show only a small median wall change
(9.279 to 8.994 s), with heap waits still present; this is not a solved-bottleneck
or whole-suite speedup claim. Existing native/reload/source-free contracts and
local checks pass. Next quantify candidate proof-catalog reconstruction after
verification and distinguish it from retained HIR metadata; do not skip admission
checks or replace allocators on the strength of these snapshots.
[Workspace scope and non-SDK samples](test-preparation-plan.md#workspace-scope-and-non-sdk-sampling)
confirm root `cargo test` selects all 26 members. Historical Linux CI attributes
90.01% of executable elapsed to SDK/HIR/VM/compiler, not to test count alone.
Thirty-one current Windows non-SDK cases pass: HIR shows a single long-case tail,
while the selected compiler/VM groups use their available case concurrency.
CLI parent CPU omits child work. These distinct mechanisms guide follow-up;
neither historical CI shares nor filtered samples establish current whole-suite
CPU utilization or current-branch full CI acceptance.

Deferred directory-readability follow-up, recorded 2026-10-28:
[TP10-TP13](test-preparation-plan.md#directory-readability-follow-up-tp10-tp13)
consolidate mixed test files under subsystem-local `tests/` directories, starting
with HIR, runtime, then contract/bytecode and selected smaller groups. Preserve
private ownership, existing clear test trees, harness boundaries and assertions;
do not widen APIs or convert unit tests into integration targets for layout.
The direction is agreed, but implementation is explicitly deferred. This does
not reopen completed contract/fixture organization or claim a performance gain.

Repository-wide test organization is implemented and reconciled across all 24
workspace members and the existing Node/Python/editor/browser/product/benchmark
families. The [testing guide](testing.md) owns semantic classification, named cases,
directory discovery, exact fixtures/goldens, strict parser/HIR/real-process CLI UI
expectations and explicit ownership/lifecycle assertions. Existing library harnesses
and eight integration targets remain; framework/parsing dependencies are dev-only.
The completed phase plan was retired; Git history owns its mappings and command logs.

Focused local behavior, exact-input/assertion preservation, discovery and deliberate
mismatch checks passed, as did required structural/format/Clippy checks. This is
not execution of every migrated case or complete CI acceptance. Full workspace,
ignored grammar, backend/feature/platform and independent artifact/AOT deployment
matrices remain CI-owned. Actual browser/Worker/UI and editor/WASI acceptance still
need their documented dependencies, fresh products and host/manual checks; native
adapter/provenance tests do not substitute for them. There is no measured speed or
memory-reduction claim. The older preparation/performance debt below is unchanged.

[The test preparation task](test-preparation-plan.md) has implemented reusable
native preparation, isolated source sessions and three SDK pilot migrations.
TP04 consolidates six more ordinary scalar SDK runners and removes invariant
preparation from ABI, cancellation and documentation loops; 19 focused tests and
the affected structural checks passed.
Final matched timing and retained-memory acceptance are deferred until after the
optimization work; concurrent CPU load does not block focused correctness work.
[A subsequent reduced-load sample](performance-baseline.md#focused-preparation-recheck-2026-10-11)
passed nine selected tests twice and confirmed cheaper runtime creation; it does
not establish whole-suite speedup or retained-memory reduction.
[The testing guide](testing.md) defines the reusable runner and case ownership. The
[test-cost audit](performance-baseline.md#workspace-test-cost-audit-2026-10-11)
is historical evidence at 35de1818; this task measures a fresh focused baseline.
Preserve fresh mutable state, source-free/backend/GC boundaries and assertions.

[TP05-TP09 source ownership](test-preparation-plan.md#in-source-test-organization-tp05-tp09)
is implemented: integration targets fell from 97 to five, with ordinary cases
under source owners and six stdlib/runtime composition suites under stdlib to
preserve Rust crate identity. Focused local checks and external consumers pass;
the complete workspace/feature/platform matrix remains CI-owned.
The [matched pilot and lifetime control](performance-baseline.md#source-owned-test-pilot-2026-10-15)
observed a 124.23 s to 82.36 s median for 43 cases, with process peak rising from
956.7 to 1425.6 MiB under imperfectly isolated load. Repeated same-name sessions
stabilize the shared identity table; distinct names remain retained. Controlled
compile/link costs, broader retained-memory behavior and the earlier preparation
comparison remain in the existing plan. No whole-suite performance acceptance
is claimed.

## Interpreter performance follow-up

[IP20](interpreter-performance-plan.md#ip20-vm-data-production) leaves wide
record temporaries and short-label byte iteration unresolved. Revisit
only with a way to isolate the shared VM path or avoid per-label Native
transitions. Historical dispatch, lifecycle and cross-platform acceptance
remain separate.

[OC01–OC10](compiler-mir-modernization-plan.md#oc01oc10-cross-function-optimization-and-abstraction-costs)
completed [local acceptance](compiler-mir-modernization-plan.md#oc10-integrated-decision)
on 2026-12-14. On M1 Max the [integrated comparison](performance-baseline.md#oc10-integrated-comparison)
measured 1.1098× Lua vs a fresh 1.0452× control, and 1.0447× paired VM speed.
Keep the bounded shared scalar expression, current-image selection,
MIR forwarding, compact point sets and direct reference enum payloads.
Physical heap usage determines admission. The 1.15× challenge remains
open. The [runtime review](runtime-architecture-review.md#16-shared-optimization-and-physical-work)
prioritizes managed JIT transitions, precise failure recovery and
compiler scaling. No commitment to change observable semantics or
add a platform-specific backend.

[IE14–IE23](compiler-mir-modernization-plan.md#ie23-integrated-decision)
completed local interpreter acceptance on M1 Max on 2026-12-14.
The [full comparison](performance-baseline.md#ie23-integrated-comparison)
measured 1.0384× Lua vs a fresh 1.0441× control and 1.0087× paired VM speed.
Keep linked scalar leaves, contiguous local reference inputs and
bounded ARM64 numeric coverage. The 1.10× challenge remains unmet.
[Remaining work](runtime-architecture-review.md#15-calls-and-abstraction-costs)
includes mixed-width regressions and other-platform measurement.
OC03–OC09 subsequently preserved access, origin and admission in a
shared summary. IE18 JIT prototypes were isolated. No new release or language contract.

The [compiler and MIR modernization plan](compiler-mir-modernization-plan.md)
owns CM00–CM06. CM00–CM05 are implemented. The [earlier CM06 evaluation](compiler-mir-modernization-plan.md#integrated-evaluation)
leaves compiler scaling open. The [IE06–IE13 study](compiler-mir-modernization-plan.md#ie06ie13-arm64-interpreter-study)
completed local ARM64 interpreter acceptance on 2026-12-14. The
[live 14-case comparison](performance-baseline.md#ie13-final-m1-max-comparison) improved
from 0.6160× to 1.0343× PUC Lua 5.4.9 on M1 Max. The result includes
a bounded macOS ARM64 interpreter segment. The [Windows x64 follow-up](performance-baseline.md#post-ie13-awfy-on-windows-x64-2026-12-14)
measured 0.9919× Lua on the portable Rust loop. Neither comparison isolates
the effect of the segment on another platform. Full test and platform
matrices remain with CI. See the [review](runtime-architecture-review.md#14-interpreter-convergence-on-apple-arm64)
for limits on generalization, numeric fallback costs and remaining
call and object representation questions.

These study labels are local to CM, separate from the historical IP13 checklist IDs below.
The earlier IP measurements below are historical controls, not CM acceptance.

The finite compact-value, execution-architecture and IP01-IP07 interpreter work
have completed local acceptance. The [current matched evaluation](performance-baseline.md#interpreter-call-lifecycle-2026-10-17)
uses runtime f070a092 against IP01 60bfaacb and passes all 61 execution/lifecycle
gates. Calls, recursion, interface and shared-generic time fall approximately
23.0%, 22.6%, 23.2% and 24.9%. Selected correctness, allocation/teardown and required
local code-quality checks pass. Complete workspace and feature/backend/platform
validation remain pending CI; local acceptance does not establish that result.

The retained architecture has explicit reusable window identities, one prepared
call/argument/return lifecycle, shared checked operand decoding and live program
lease registrations. The [architecture](architecture.md#runtime-model) owns these
contracts and the [benchmark guide](../benchmarks/README.md)
owns the fixed before/after procedure. The completed phase ledger is in Git history.
Setup and Lua times are diagnostics, with no independent calibration or report
extension. Historical failures are not reclassified as passes.

Interpreter/Lua parity remains unmet. The [Windows investigation](performance-baseline.md#interpreter-attribution-windows-2026-10-17)
at `88e87fd4` records 16 matched workloads at 2.48-41.94 times PUC Lua 5.4.9 time;
the preceding macOS evaluation is separate evidence. Acceptance still requires
<=1.0 for every unchanged matched workload on one machine, with uncertainty analysis
near parity. Entry, host adapters, unmatched native rows and JIT cannot replace that
gate. The investigation identifies excess logical transport, heavy warm call
transitions and repeated collection/result work, not measured CPU shares or a
promised speedup.

The earlier [interpreter performance plan](interpreter-performance-plan.md) owns
IP08-IP12, authorized for autonomous execution and phase commits on 2026-10-17:
freeze/attribute remaining costs, review shared call admission/return, select a
bounded instruction/operand decision, consolidate collection transactions and evaluate
the retained changes together. IP08 froze the ordinary baseline and declared scoped
gates; IP09 consolidated admission/return and IP10 retained a measured cancellation
code-generation correction. Both passed scoped local gates, not CI or Lua parity.
IP11 rejected map/Vec candidates after measured gates failed. IP12 integrated
original/forms execution gates passed, but lifecycle collection timing acceptance
remains outstanding after unrestricted and fixed-affinity runs. The
[follow-up evaluation](performance-baseline.md#interpreter-follow-up-evaluation-windows-2026-10-17)
records retained gains, failed candidates and the exact unresolved gate; Lua parity
remains unmet (2.20-41.07x in the integrated run). Within IP08-IP12, do not add more
local optimizations before diagnosing collection work/retained shape versus
measurement uncertainty. The independently prioritized bytecode migration below
has its own baseline and acceptance and does not require this gate to pass first.
The plan carries the design constraints,
versioned Lua/Rust/JVM references, applicability decisions, phase-specific gates and
the sole IP08-IP12 ledger rather than maintaining another decision list here. Keep existing prepared calls, direct
transfers and exact installed primitives; do not add workload recognition, a second
semantic path or unchecked boundaries.

On 2026-12-09 the [remediation checklist](interpreter-remediation-checklist.md)
added IP13 to the same plan for the Compact interpreter's dispatch and call
protocol. Its first checkpoint implements IE01, IE12, IE04 and IE03 and measured
`calls` 0.43 and `fibonacci` 0.46 of `be1b772cb`
([measurement](performance-baseline.md#ip13-compact-dispatch-and-call-protocol-windows-2026-12-09));
the checklist's decisions D2-D5 are open. It is independent of IP12's lifecycle
gate and does not change Lua parity, which `fibonacci` still misses.


Independent-session segmentation and abandoned-owner discovery remain deferred
outside IP08-IP12. The [earlier attribution](performance-baseline.md#conditional-decisions-and-remaining-attribution)
records non-tail retirement and owner-scan costs; that is not an explanation for
ordinary nested tail-window calls. A future lifecycle decision must preserve prompt
cleanup, suspended/reentrant roots, generation checks and bounded capacity. Existing
localized projection/publication inline hints remain supported by their recorded
assembly evidence; revisit ownership and footprint if those transfers regress,
not by spreading hints to unrelated handlers.

The separate [object storage evaluation](performance-baseline.md#object-storage-overhead-2026-10-18)
records the locally accepted OM changes; IP's measurements retain their original
storage baseline and are not rerun by that handoff. NC collection migration, enum
unboxing, a new collector and native backend expansion were outside IP scope.

Shared generic Add failed MIR lowering with
`MissingBinding("checked callable requirement")` at the measured revision. Its
[reproduction](performance-baseline.md#correctness-and-reproduction) remains an
open compiler follow-up; shared-identity benchmarks do not prove that capability.

## Bytecode optimization

The independent [bytecode optimization plan](bytecode-optimization-plan.md) owns
BO01-BO04: current baseline/design, unified typed slots and direct destinations,
predicate branches/constant operands, and integrated acceptance. On 2026-10-19 the
user explicitly requested separate ownership and priority before the earlier
interpreter work finishes. BO01 can proceed without completing IP12 or obtaining
another disposition of its collection timing gate. The user subsequently authorized
implementation and one commit per phase. BO01 froze the current baseline and
settled the executable-boundary/slot/proof design; BO02 replaced the slot contract
and passed its focused correctness/measurement gates. BO03 added general
predicate branches and prepared scalar-constant operands. BO04 remains blocked:
initial unrestricted timing failed 16/43 gates. One fixed-P-core diagnosis and a
bounded completion-publication ownership repair produced original 7/7 and forms
12/12 passes, but four of 24 lifecycle rows still exceed 1.05. The
[measurement report](performance-baseline.md#bytecode-slot-and-operand-evaluation-windows-2026-10-19)
records arithmetic/branches ratios 0.69181/0.71995, passing setup/size/retained-byte
budgets and the exact residual failures. Required local correctness/code-quality
checks pass; full CI is unrun. Do not mark the plan complete or add another tuning
phase without an explicit scope decision; earlier failed evidence remains visible.

Use a current-revision baseline and separate progress/acceptance ledger. The old
plan retains its outstanding results; BO acceptance neither closes IP12 nor requires
historical baseline reconstruction. Existing lifecycle/collection workloads remain
regression checks against BO01, not tasks to optimize collections. Cancellation
features, specialized loop instructions and numeric-kernel ABI changes remain out
of scope. Required verifier/debug/native/AOT mapping updates are part of the coherent
bytecode replacement. The independent plan can be completed and retired regardless
of whether IP12 remains open. BO phase commits use their own Plan-Phase trailers.

On 2026-10-27 the user explicitly authorized the reviewed BO05-BO08 follow-up.
BO05-BO07 implement general scalar transport removal, guarded bounded MIR rotation
and read-before-write scalar location reuse. Direct is now 11 static / 30,005
dynamic instructions with 4 physical scalars; paired execution improves 12.7%.
All 19 execution gates pass. BO08 measured/attributed remaining costs, but integrated
acceptance retains two unrestricted collection timing failures; one predeclared
affinity diagnosis failed different rows and did not close them. Full CI is unrun.
The [new report](performance-baseline.md#general-loop-placement-follow-up-windows-2026-10-27)
and existing plan retain these results separately from BO04/IP12. General call
admission, invocation allocation and native/container boundary findings are review
inputs, not automatically activated implementation phases.

The user subsequently requested the concrete
[BO09-BO12 prepared scalar execution proposal](bytecode-optimization-plan.md#prepared-scalar-execution-follow-up-bo09-bo12).
It specifies typed internal handlers, shared numeric semantics, segment-local PC
publication, migration/removal checkpoints and validation. Implementation and
per-phase commits are authorized; BO09 froze the baseline and BO10 implements
238 compact prepared variants with checked semantics and 24-byte instructions.
BO11 localizes scalar progress with passing boundary tests and release assembly.
BO12 selected local evidence is complete: seven-pair direct improves 40.2%
(180.2 -> 108.0 us, Lua 119.4 us), and the bounded native adapter repair resolves
the first integrated image's host_callback/native regressions. Final affected
original/forms/numeric gates pass; unchanged controls retain their earlier BO11
evidence. The [report](performance-baseline.md#compact-prepared-scalar-execution-windows-2026-10-27)
records pair ranges, code/storage tradeoffs and remaining polling/bank/dispatch
costs. Full CI is pending; earlier BO04/BO08/IP12 failures remain unchanged. Public
frame initialization checks and logical polling frequency stay in the contract.

The user-requested [BO13-BO16 scalar-loop execution plan](bytecode-optimization-plan.md#general-scalar-loop-follow-up-bo13-bo16)
is locally complete at production `41d613a9`. Rotation precedes copies, and numeric
constant selection retains same-origin initializer observations. Arithmetic reaches
four scalar slots and four instructions per iteration (200,007 per 50,000-iteration
entry), preserving traps, debug states and source-free correspondence. All 19 fresh
original/forms paired gates pass on the i9-12900K: arithmetic 644.7 -> 503.7 us,
paired ratio 0.77414, versus Lua 366.5 us. The
[report](performance-baseline.md#bo13-bo16-scalar-loops-windows-2026-10-27) records
remaining polling/dispatch/writeback and checked arithmetic costs. No new opcodes,
runtime check removal or collection/call-boundary tuning was needed. A further
runtime validity/dispatch decision belongs to the existing plan; it is not an
automatically activated phase. Full CI remains pending and prior BO04/BO08/IP12
failures remain independent.

The user authorized [BO17-BO19 scalar dispatch work](bytecode-optimization-plan.md#scalar-dispatch-follow-up-bo17-bo19).
BO17-BO18 establish shared scalar-bank bounds with safe slice access and preserve
inline known-domain comparison handlers. Numeric, frame, observation and slice
checks pass. A common-tail rearrangement was rejected after register-pressure
costs; two failed timing images remain recorded. The final image's assembly keeps
checked comparisons inline and reduces scalar code size. BO19 passes all 19
original/forms timing gates: arithmetic 504.9 -> 467.1 us, paired ratio 0.92315,
versus Lua 362.3 us (1.29 times). Runtime validation, polling and canonical
instruction counts remain. The [report](performance-baseline.md#bo17-bo19-scalar-dispatch-windows-2026-10-27)
records remaining costs and both rejected variants. This finite follow-up is locally
complete; full CI and earlier independent BO04/BO08/IP12 failures remain open.

## Module-owned standard-library registration

Module-owned standard-library registration is implemented across core/alloc/std.
[Architecture](architecture.md#unified-library-registration), the
[native authoring guide](native-registration.md) and
[declaration specification](spec/standard-declarations.md) own the current contracts.
The SR01-SR06 execution plan is retired; Git history retains its phase decisions,
normalization policy and validation ledger.

Remaining acceptance is the full workspace test suite and complete
feature/backend/platform CI matrix. Focused local coverage passed authoring/default
proofs, public declarations/docs/navigation, collection and async behavior, source-free
loading, GC/host/reload boundaries and existing native allocation contracts. Final
checks used fresh current build products after invalidating stale shared-target
artifacts; the stale comparison result was withdrawn. Full semantic comparison
retained every declaration field with explicit reviewed identity/metadata mappings
and 15 documentation corrections, not only inventory counts. The frozen baseline
has matching captures and pinned source fingerprints but lacks its historical
producer rlib/source manifest; this is not a hermetic historical rebuild claim.

The existing [call-boundary cost follow-up](review.md#call-boundary-cost-follow-up)
remains separately queued. Registration now uses direct associations and one-shot
preparation; it does not eliminate invocation-time value/ownership/generation checks
or establish general zero-allocation execution or speedups. Collection storage,
host facade redesign and VM/backend expansion remain independent work.

## Native model replacement

**Phases 1–3 are implemented; complete acceptance remains open.** The authorized scope was common
core-input ownership, ordinary defaults and binding-free HIR with its compiler/linking consumers.
The [Native boundary contracts](native-model-design.md#9-frontend-and-linking-boundary-remediation),
[HIR inputs/origins](architecture/hir.md#native-declaration-inputs-and-origins),
[Native declarations](spec/standard-declarations.md#declaration-analysis-inputs) and
[embedding](spec/embedding-api.md) describe the resulting owners. Completed implementation steps
are not a second pending queue.

**HIR declaration input is authored source only.** The compiler and independent editor
analyze `.kgr` with one `PackageEnvironment` per `SourceSnapshot` and share the
[HIR graph and type checker](architecture/hir.md#native-declaration-inputs-and-origins).
The [declaration contract](spec/standard-declarations.md#source-visible-declarations-and-executable-evidence)
distinguishes a visible Host handle from a managed object without granting a binding.
Executable admission checks independent provider evidence; Runtime-only registration
remains available but is not an analysis input.

**Host declaration disk export: review fixes implemented and checked locally.** The [export and editor design](native-model-design.md#host-build-exports-independent-editor-reads) specifies shared manifest-based directory resolution for SDK and LSP, alongside explicit-directory export. Compilation does not read the export directory. The SDK validates authored syntax, owner identities and output layout before rebuilding the dedicated directory directly; a write failure can leave partial output. The editor observes ordinary filesystem changes. Exported files use the ordinary editable overlay, including diagnostics. Opening and scanning the same path share a file identity; scans replace only disk bases, leaving open buffers and retained snapshots intact. Logical module segments and reserved names are checked at the common input boundaries.

The [package rules](spec/packages.md#checking-and-host-entries) distinguish dependencies available by name from the referenced package closure that contributes implementations. In a three-crate Rust 2024 comparison (rustc 1.100.0), listing the extension only in the manifest gave E0599; `use extension as _;` made the same call succeed without importing its public names. Kagari source analysis follows that rule. An authored reference uses the importing package's named dependency; ordinary resolution and type checking select the definition and enforce access. Following [Cargo metadata](https://doc.rust-lang.org/cargo/commands/cargo-metadata.html) and [rust-analyzer's crate graph](https://rust-analyzer.github.io/book/non_cargo_based_projects.html), workspace dependency names target exact selections. Independent members can navigate to different versions; Kagari still requires [one selection per family within a program](spec/packages.md#graph-resolution-and-locking).

The [cross-process acceptance](../scripts/test_declaration_export.py) checks real-file definition ranges after the exporter exits, later callers without re-export, unsaved edits during removal/recreation, fresh-reader behavior after pre-write rejection and compilation without an export tree. On Windows, Zed 1.30.2 also discovered the first export beneath an initially absent, Git-ignored target directory, including when ancestors were created in steps. Deleting and recreating the output updated diagnostics without restarting Zed or changing client settings. Local checks cover the affected contracts, structure, formatting and workspace all-targets Clippy; full workspace tests and exhaustive platform/backend combinations remain CI-only.

**Dedicated Native and Host identities.** `DefinitionKind::NativeType` and
`DefinitionKind::HostType` distinguish ordinary Native storage from Host handles.
Builtin `String` and Range retain their reserved canonical `NativeType` identities.
[Common typeck](architecture/hir.md#native-declaration-inputs-and-origins) resolves
written type and associated-member references and enforces arity, visibility and bounds.
Declaration queries can still return names after a signature error; reachable signature
errors block executable admission. Admission maps portable provider evidence into the
checked scope and validates it against the authored owners and their accessible namespace.
Export copies authored text after syntax and layout checks; it does not resolve types or
render a second declaration. Runtime still rejects type-namespace collisions independently
of exact identity; Host lifetime and access rules are unchanged. MIR and bytecode verify
exact array element type identities even without a semantic fact for the destination.

Format and runtime ABI version identifiers are unchanged. The legacy standalone core
fixture was retired with structured frontend inputs; current source-free consumers
check independently emitted products. Local regressions sampled source kind and
arity edits with an unchanged registration, exact member selection, preview and export,
Host compiler ABI, source-free loading and array operands. Structure, formatting,
workspace all-target Clippy and diff checks passed. Full workspace tests and exhaustive
platform/backend combinations remain CI-only.

The following selected failures reproduce on archived `b80c9cd8c`, before the identity
change. Reproduce with `cargo test -p <package> --lib <test>`:

- `kagari-types` / `trait_members_require_the_retained_scope_and_exact_parent` is rejected
  by the package orphan rule before reaching member validation.
- `kagari-runtime` / `case_5_trait_provenance` accepts a cleared source trait-reference
  list at bytecode verification; executable trait provenance owns this gap.
- `kagari-stdlib` / `nested_signature_types_must_be_bound_before_program_publication`
  fails on the final load with `source trait references differ from their installed module
  contracts`; installed trait-contract comparison owns this failure.
- `kagari-hir` / `bare_receiver_cannot_override_standard_formatting` receives the orphan
  diagnostic `uncovered impl parameter before the first local type` instead of the expected
  formatting-override diagnostic.
- Runtime `native::` sampling finds three additional existing orphan-rule failures:
  `canonical_member_docs_inherit_in_both_orders_without_overwriting_explicit_prose`,
  `script_interface_admission_is_installation_scoped_across_conversion_and_reload`, and
  `shared_native_interfaces_keep_nested_script_trait_provenance`. The last two also
  report `make_shared` returning `i32` instead of `Shared<i32>`.

**Needs rebasing, not implemented:** [declaration error ownership](native-model-design.md#proposed-declaration-error-ownership)
was proposed against the old structured frontend. Review it against the surviving
boundaries before considering implementation.

Broader filters reconfirmed unrelated failures on clean `cce3143b7`: the analyzer's
`inferred_foreign_fields_invalidate_through_unchanged_function_facades` (cross-snapshot
lowering IDs differ), Runtime's
`source_only_inventory_imports_without_reverification_and_honors_cancellation`
(source function query unavailable), and SDK's
`structural_agreement_does_not_authorize_an_unknown_or_wrong_native_entry`
(bytecode Host implementation validation fails before provider loading). Reproduce
with `cargo test -p kagari-analyzer --lib <test>`, `cargo test -p kagari-runtime --lib <test>`
or `cargo test -p kagari --lib <test>` respectively. Their owners are analyzer
invalidation, Runtime source inspection and executable Host validation, not disk export.

**Authored input cutover implemented and checked locally.** SDK `ModuleDecl`, editor
exports, and source-enabled CLI/Web feed the same ordinary lowering. The structured
lowerer, renderers, `LibraryPaths`, per-module overrides and SDK structured preparation
were removed. The solver's import scope remains a result. SDK compilation borrows
callback-free evidence from a reusable installation; source-disabled clients use the
verified bundled provider image independently of application bytes. Runtime registration
still provides checked execution authority. The lasting contracts are in the
[HIR architecture](architecture/hir.md) and [embedding spec](spec/embedding-api.md#authored-source-providers).
The combined library cutover places [complete snapshot assembly and standard import
selection](architecture/hir-flow.md#4-how-hir-prepares-import-inputs) outside HIR.
The [editor export contract](spec/packages.md#editor-declaration-exports) owns
profile discovery and recovery. The local results below predate this
combined cutover. Declaration builders, declaration error ownership and
signature/body redesign remain separate.

### Source-input review checkpoints

The review of `20f941ac6` covered SDK and LSP inputs through HIR namespace seeding,
before `ModuleGraph` builds dependency edges. Keep one complete `SourceSnapshot`
with one effective `PackageEnvironment` as the HIR input. All three checkpoints
and the library selection follow-ups from `a82c7afd9` are implemented and verified
locally; full workspace tests and exhaustive matrices remain CI-only.

1. **Library ownership, shared assembly and frontend selection implemented.**
   The [library source input design](native-model-design.md#library-source-input-ownership)
   owns crate placement, data, assembly, provider matching and acceptance. Core owns
   foundation documents and aliases; std's source crate owns the complete optional
   authored inventory, independently of Rust adapters. `kagari-source` validates
   composition without knowing concrete libraries and applies defaults only to the
   recipients it is given.
   Convenience source defaults are now selected at input preparation
   (`KagariEngine::prepare_snapshot`, `KagariEngine::prepare_session_snapshot` and
   `ProgramInputs::default_import_recipients`), while general analysis (`analyze`,
   `compile_snapshot`, `declarations`, `signatures`, `body`) honors the snapshot's
   explicit scopes regardless of installed bundles. Host-supplied Script packages
   receive neither the implicit `std` alias nor `std::prelude` across `analyze_package`
   or `analyze` unless explicitly selected. Editor defaults follow the
   [embedded library profile](spec/packages.md#editor-declaration-exports)
   and preserve explicit local aliases.
   At this checkpoint, the separate full-feature graph check still rejected
   HIR's `kagari-contract`/`kagari-abi` dependencies. The current
   [shared-crate boundary](architecture.md#crate-responsibility-target) keeps
   executable dependencies out of HIR.
2. **Package prefixes seed the Type slot.**
   [`add_package_prefixes`](../crates/kagari-hir/src/imports/builder.rs) now checks
   only `NameNamespace::Type`, allowing a child module prefix (such as
   `pkg::api::child::Token`) to coexist with a same-named Value declaration
   (`pub fn child()` in `pkg::api`).
3. **Editor module bindings refresh on edits.**
   [`LocalGraph`](../crates/kagari-analyzer/src/workspace/local.rs) and
   [editor operations](../crates/kagari-analyzer/src/workspace.rs) now re-discover
   only the package trees owning the edited file using effective overlay/disk text,
   without a whole-workspace rescan or replacing open overlays. Adding unsaved
   `mod child;` enables navigation to an existing open `child.kgr`, and removing it
   or closing the root overlay revokes ownership while keeping `FileId`s and retained
   snapshots valid.

**Source preparation cleanup:**

- [Package discovery](../crates/kagari-package/src/modules.rs) retains only
  physical module bindings. It still walks into `mod a { mod b; }` to locate `b`
  and counts inline paths toward the same budgets and duplicate checks. SDK and
  editor capture consume the physical bindings; Sema discovers inline views before
  HIR lowering.
- [Sema source preparation](../crates/kagari-sema/src/db/source_preparation.rs)
  emits one `PreparedSource` per logical module without an intermediate whole-snapshot
  `PreparedSyntax` batch. `ParsedModule` retains the shared physical parse, exact
  logical location and diagnostic ownership.
- The [SDK source query example](../crates/kagari/examples/source_queries.rs)
  prepares a snapshot once per edited revision before querying types and bodies.
  The bounded Host trait test explicitly selects standard defaults for the authored
  contract scope and reuses it for provider and caller checks. General snapshot
  queries still consume the supplied scopes as-is.

Validation on the FA01 baseline passed 28 focused tests: package discovery and
capture (including recovery and inline path limits), HIR preparation and prefix
precedence, editor overlay refresh and diagnostic publication, and SDK default
selection and bounded Host traits. The `source_queries` example ran successfully.
Workspace Clippy, formatting, structure and diff checks passed. Full workspace
tests and backend/platform matrices remain CI-only.

**Deferred:** Share thin syntax-level declaration traversal only where acquisition
and HIR rules agree; do not add a cross-layer parse cache. Pair each
`LoweredModule` with its `SourceUnit` at graph indexing and reuse the pair inside
that graph, keeping conflict sources distinct and local IDs scoped to their
lowering.

### Prior validation and related checkpoints

Local sampling passed CLI Task storage/cancellation, Web source and artifact routes,
independent export/LSP processes, source-free Host interface and installed-trait
contracts, then-supported Native defaults and overrides, and reload/GC boundaries. The
migrated `native_schema` target passes all 16 cases. The broader
`cargo test -p kagari-stdlib --lib --no-fail-fast -- native_boundary runtime_boundary`
reports 184 passes and 12 failures; all 12 named failures also fail on exact
`4256e3282` (56 failures in that filter). Nine depend on the absent concrete
collections. The others are `typed_reentry_traps_cancellation_and_depth_exhaustion_release_execution_state`
(expected depth error), `root_scanning_traces_only_gc_managed_boundaries` (9 vs 7
live objects), and `string_slice_preserves_wide_range_and_utf8_errors` (valid slice
representation). Their owners are reentry, GC storage accounting and string/range
admission, respectively. The two analyzer invalidation failures also reproduce on
`4256e3282` and still fail.

**Workspace migration audit (explicit local run).** The full run found a Native
result fixture still installing declarations through the execution-only route.
It now supplies authored provider source and an importer-local alias, then binds
Rust storage and callbacks separately. A private managed field can select its
owner's type parameter without duplicating the declaration; the Runtime checks
the index before installing the descriptor. The audit also corrected the authored
source-retention/reload test, the primitive-formatting witness, a stale same-package
orphan expectation, and the recursion-root and foundation-JIT fixtures that used
unavailable `Vec` despite not testing resizable storage.

Reproduce in CI order: `uv run python scripts/check_features.py --emit-mixed`, then
`cargo test --workspace --no-fail-fast`. After the fixes, 3,475 tests pass, 39 fail
across eight targets, and 58 are ignored on macOS arm64. All 34 `artifact_features`
and 16 `native_schema` tests pass, including the canonical-byte comparison and the
source-free execution routes. The source-only SDK runs all seven Native result
cases; `scripts/check_features.py --mixed-only` verifies the standalone source-free
graph and ten artifact cases. Structure, Rust and fixture formatting, workspace
all-target Clippy with `-D warnings`, and diff checks pass. No new failing test names
appeared in the rerun. The remaining failures are:

- SDK detached package-batch lowering and the two analyzer invalidation cases
  recorded in this section.
- Runtime source inspection, installed trait provenance and documentation/orphan
  fixtures, plus Types retained-scope/orphan coverage, as recorded above. The
  Contract linked-inventory coherence witness also fails on orphan ownership before
  reaching overlap validation; keep the verifier rule and repair the witness there.
- Trait-member recovery (`kagari-syntax --test typed_fields`) and fuzz seed replay
  disagree on the recovery slot and token order. The parser owns both failures.
- Stdlib: 23 collection-dependent cases were blocked at this checkpoint. The
  later [collection restoration](#library-owned-native-collections) records the
  provider and consumer scope.
  Of the six others, three are the reentry/roots/slice failures identified above.
  The two GC safepoint cases and wide-repeat conformance also fail in the archived
  `af720f54c` stdlib build, but at an earlier installed-trait check. Their current
  failures (collection not completed and `AllocationFailure` for backing capacity)
  are owned by GC test pressure and runtime conformance, not shown to be the same
  failure mechanism as that baseline.

Exhaustive feature/backend/platform acceptance remains CI scope.

**Package acquisition follows source identity.** Local package owners are derived from
canonical manifests rather than a required `namespace` setting. Locks retain portable
workspace-relative locators and exact host pins; moving a checkout retains its lock,
not its compiled local IDs. See [package identity](spec/packages.md#package-identity).
The workspace fixture lock has been regenerated; older unpublished locks and matching
compile products should be rebuilt. This does not change the executable ABI or add a
version solver. Local checks sampled package acquisition/locking, CLI/SDK use, exact
editor selection and independent export/LSP processes. The
[authored SDK regression](https://github.com/kagari-lang/kagari/blob/32a08c72911ca573247fe291416d17f761997a88/crates/kagari/src/engine/tests/package_inputs.rs)
explicitly selects its importer and checks both detached replay and independent
Runtime rejection of a mismatched trait.
The package batch rejection still failed on `32a08c729` with MIR
`MissingBinding("requested output module")` before reload validation; update lowering
owns that follow-up. Full-workspace tests remain CI-only.

The [unified declaration input review](hir-model-review.md#unified-declaration-input-review)
records two renderer findings resolved by replacement and a trailing-`where` gap fixed
in syntax. Items 4–9 retain open work; in item 6 the positional-name comparison remains
in Runtime-only registration, not in authored source checking.

**P0/P1 correctness and syntax checkpoint.** Before the renderer was removed, publication
was fixed to select visible names without capturing generic binders and to preserve trait
predicates. Ordinary struct/enum/trait headers accept trailing `where`, including composite targets. Enum matches
must cover variants and payloads without relying on a guard staying true or mutable state
staying unchanged. The [language spec](spec/syntax.md) owns named enum fields, early-exit
bindings, signed literal and positional rest patterns; [associated constants](spec/traits.md)
include inherent scalar members. Field labels survive source-free loading and participate in
interface compatibility; regenerate disposable artifacts built with the previous payload layout.

Local checks sampled publisher/client equivalence, valid and invalid header applications,
mutable guards, signed/rest pattern positions, binding failure scope, imported constants and
public payload field rename rejection. The three SDK examples (named variants, positional
patterns, binding `else`) run through source and decoded artifacts. Exhaustive workspace and
backend matrices remain CI-only. A separate baseline regression, `imported_constant_edits_invalidate_value_facts_without_retargeting_aliases`,
reproduces at `341662b37` (an expression ID is reused across independent lowerings); it was not
changed here. Cross-module references in consumer-side const initializers and the optional
remaining pattern extensions are outside this checkpoint.

Package-analysis coverage for implementation-only dependencies now uses
orphan-legal source fixtures. `extension` owns the first trait input, and
`conflict` owns the second input of an application covered by the blanket impl.
The client imports neither package's names. The test distinguishes selection,
missing implementation, and rejection of an overlap unused by the client's call.

`LoweredModule` retains the authored source and module. `Module.nodes` uses `HirNodes`,
and records carry their origins. The graph solves imports from the source and package
projection. Native signatures have one static kind without installed entries. Ordinary
Script bodies replace dedicated default recipes; compiler ABI/templates derive from checked
facts and admitted provider evidence. Runtime matches demanded closed Native
imports independently. Portable origins and instruction certificates establish
materialization consistency, not independent authentication of Script behavior.
Runtime neither reconstructs defaults nor depends on HIR or a trait solver.

[Private core Native bindings](native-registration.md#private-core-native-bindings)
include range endpoint helpers. Core `Result` and its propagation rules are
covered by [builtins](spec/builtins.md#propagation-protocols). A
[script reflection API](spec/reflection.md#optional-script-reflection) remains separate.

The linkage migration was checked locally with selected HIR/analyzer resolution,
source reuse and diagnostics, compiler/codec verification, typed and Host access,
Range/Result execution, and the SDK's converted-Result artifact with default
features disabled. The core fixture was regenerated. A broader stdlib selection
reported 187 passes and 61 failures; sampled failures still reach `InvalidImports`
or `UnknownName` for unavailable collection declarations. This does not establish
an unchanged failure set. The existing collection, enum and managed-payload
follow-ups below and the full CI matrix remain open.

**Phases 1–3 local validation (before the authored-only cutover):** structure checking,
workspace formatting, workspace all-target Clippy with `-D warnings`, fixture formatting and
diff checks passed. Selected owner-level tests passed for common
imports/alias precedence, captured/replayed environments, independent language/conversion shapes,
canonical constructors without sidecars, Host policy binders, structured/parsed equivalence,
checked admission, generic ABI/default selection, exact helper selection under parameter shadowing,
Native direct/interface/callable-requirement and associated-method execution, inherited-default forgery
rejection, portable round trips, linking, SDK Host/interfaces/results and analyzer/lint consumers.
These selections cover changed mechanisms and direct downstream consumers, not every combination.
IDE `build_project` repeatedly timed out at the MCP context server; Cargo test builds and Clippy
completed. The optional blake3 build-script warning is resolved under
[dependency maintenance](#dependency-maintenance).

**Dependency-scope repair:** Native dependency inference uses the selected provider's portable
module identity rather than looking up its type in another input's independent DefinitionTable.
For example, changing an independently authored `demo::echo` result from i32 to String previously
failed snapshot preparation with `missing registered native identity`, before semantic diagnostics
or editor invalidation could run. The dependency edge now reaches the actual String provider;
ordinary identity/shape/access checking and binding-free HIR are unchanged. The existing analyzer
regression retains old/new signatures, call results, documentation and snapshot-reuse assertions;
no duplicate test or relaxed assertion was added.

Selected repair validation passes: 11 HIR tests covering declaration-cache lifecycle/cancellation,
independent provider adoption, structured/parsed equivalence and exact-type access/arity/foreign-scope
rejection; 11 analyzer Native facade/path/offline tests; six SDK session/installation and unchanged-
environment reuse tests. Reproduce the original regression with
`cargo test -p kagari-analyzer --lib query_tests::native_facade::facade_bindings_keep_offline_host_identity_queries_and_revision_invalidation -- --exact`.
Structure, workspace formatting, workspace all-target Clippy with `-D warnings` and diff checks pass.
At that checkpoint, Ref/RefMut remained recognition-only in scope; no reference implementation or
restriction changed. The selection samples the changed dependency path and its direct consumers, not the full
workspace or backend/platform matrix. Those matrices remain CI-only. The unrelated baseline suite
below was not rerun for this repair; its owning follow-ups and previous evidence remain open.

**Known baseline failures:** the phases 1–3 run of
`cargo test -p kagari-stdlib --lib native_boundary -- --nocapture` reported **120 passed / 35 failed**. An isolated pre-change baseline at
`0cbeb0d636553a5e3505db8d90de87de1519e518` reported 117 passed / 38 failed; the current failure-name
set is a subset, with no new failing names. Three enum lifecycle/bound tests now pass. This is not
an all-green suite or proof that the other failures are harmless. Representative existing failures:

- Collection-dependent scenarios fail before execution on `UnknownName { name: "Vec::from" }`,
  `Vec::new` or `UnknownTypeAnnotation { type_name: "Vec<i32>" }`; missing collection declarations
  were the blocker at that checkpoint, before [provider restoration](#library-owned-native-collections).
  The interface-result test can be selected with
  `cargo test -p kagari-stdlib --lib interface_method_results_use_existing_native_and_inherited_adapters`.
- Enum admission still fails the expected foreign-layout rejection assertion in
  `enum_factories_preserve_nominal_identity_payloads_and_empty_unit_distinction`.
- Managed payload/accounting scenarios retain baseline value mismatches, for example
  `managed_construction_and_replacement_require_every_checked_field` reports 10 versus 7,
  and `applied_native_handles_preserve_the_supplied_nominal_layout_scope` reports 8 versus 6.
  Their enum and managed-storage/accounting test owners must diagnose these independently; no
  assertions were weakened and this migration does not claim their underlying causes are fixed.

The 35 failures remain acceptance follow-up here; temporary baseline logs are not documentation
inputs. Complete workspace tests and exhaustive feature/backend/platform, frontend-disabled SDK,
actual-editor/WASM-host and backend matrices remain CI-only and have not been rerun for this change.
Earlier NM evidence applies only to unchanged code, not to this implementation's unrun matrices.

**Deferred:** [the existing design](native-model-design.md#4-checked-libraries-and-rust-providers)
retains registration/provider products, prebuild binary versus generated-code representation,
standalone MIR/shared libraries, HOST/TARGET producer/bootstrap, preparation/link caches and
automatic discovery of published declarations. New Native field adapters, concrete reference
access/runtime design, library output/inspection and broader LSP scheduling were outside these
three phases. Unpublished affected products are disposable; no compatibility reader, routine format/ABI bump or
general provider installation redesign was added.

**9G implementation:** [Remove script Ref/RefMut views](native-model-design.md#g-remove-script-reference-views).
The two built-in names, their scoped-view behavior and SDK lending entrypoints are removed without
placeholders. Independent Host/Opaque access and checked loans remain. Any replacement, including
per-type view declarations and their Runtime invocation, remains deferred. This does not activate
the former phases 4–5.

Local 9G acceptance sampled each changed boundary: both declaration inputs and ordinary same-named
user generics; valid source-free aggregates and SDK execution; manual Host roots and paths; and
Opaque receiver access, reload, cancellation, and cleanup. Retired KBC/MIR representations were
checked during migration without retaining historical-encoding tests. The affected unpublished
fixture was regenerated from source for the source-free execution check. These regressions, the
Opaque example, and the required structure, formatting, workspace all-target Clippy, and diff gates
passed. The earlier baseline failures above
were not revalidated. Full workspace tests and exhaustive feature/backend/platform matrices remain
CI-only and were not run for 9G.

## Numeric standard library

The implemented numeric library has 17 integer-policy variants across eight types
(132 concrete bindings), 15 float-utility names and 11 extended-math names at each
of two widths (30 and 22 bindings). Runtime-backed `core::num` owns integer policies
and float utilities; optional `std::math::FloatMath` owns extended math. The numeric
checkpoint evidence below predates the split; see the [core/alloc/std review](review.md#core-alloc-and-std-library-boundary)
for current validation status. Ordinary checked operators remain unchanged.

Lasting contracts live in the [numeric API inventory](spec/builtins.md#numeric-scalar-methods),
[value semantics](spec/value-semantics.md#floating-point-utilities-and-math),
[native declaration boundary](spec/standard-declarations.md#numeric-declaration-boundary)
and [architecture](architecture.md#numeric-scalar-library-ownership). The
[library guide](../site/src/content/docs/library/overview.mdx#numeric-policies-and-sampling)
connects explicit overflow policies to script-owned sampling and numerical work.
Bit-exact transport is distinct from arithmetic NaN payloads and approximate math;
`sqrt` is correctly rounded, while extended-math precision is unspecified. Power
adapters enforce quiet/signaling-NaN unit cases and exact `i32` parity rather than
promising direct Rust agreement on every input.

Remaining acceptance is the full workspace test suite and complete
feature/backend/platform CI matrix. The Linux workspace suite and standalone feature
script schedule these numeric tests. Existing Windows/browser jobs do not yet select
the representative numeric contracts: wiring Windows and browser/WASM float acceptance
there remains an explicit follow-up, not merely a queued run. Focused local
source/source-free method and boundary coverage does not establish that matrix or
broader JIT/native execution. Native associated constants, native-call
const evaluation, public/global RNG APIs, full ray tracing and new numeric types
remain outside this delivery; existing scalar const evaluation and backend eligibility
are unchanged. Future work requires separate scope, not compatibility aliases or a
second free-function math catalog.

## Host registration and interop delivery

Unified registration, Rust DTO/Serde conversion, runtime-owned Opaque and checked
external Host roots/paths are implemented. Common NativeModule declarations, explicit bind and
atomic installation serve stdlib, application and live-host consumers. The former
host aggregate/format and parallel registration/invocation APIs are removed.
The HR01-HR03, RI00-RI05 and RF01-RF06 plans are retired; Git history retains their
phase decisions and validation ledgers.

Current contracts live in [host interop](spec/host-interop.md),
[the embedding guide](spec/embedding-api.md#typed-native-registration),
[runtime ownership](spec/runtime.md), [traits](spec/traits.md),
[artifacts](spec/artifacts.md) and [reload](spec/module-activation.md).
The [Opaque SDK example](../crates/kagari/examples/scoped_host.rs) registers shared
and mutable Opaque methods and demonstrates checked read/edit loans and alias identity. [DTO/Opaque](../crates/kagari/examples/value_interop.rs),
[optional Serde](../crates/kagari/examples/serde_interop.rs) and
[closed typed Native registration](../crates/kagari/examples/typed_native.rs)
provide the other runnable boundary cases. No implicit Rust trait exposure or GC
object reinterpretation supplies host references.

Before 9G, focused local declaration/proof/codec/installation, VM and SDK contract checks,
production lifetime compile-pass/compile-fail evidence and actual generated-field
Miri passed. The final Miri selection used nightly-2026-07-27 on
aarch64-apple-darwin with MIRIFLAGS unset and default target/profile/parallelism.
Full workspace, feature/backend/platform and broader Miri acceptance remains
CI-owned and unrun locally; focused checks are not complete CI acceptance.
That review also covered the now-removed script wrapper path. Its results do not
validate the 9G implementation.

General Rust-backed projections, borrowed returns, unrestricted payload editing
and payload extraction are not part of this delivery. Automatic derive/Serde supports the
finite subset documented in the embedding guide. [Call preparation costs](review.md#call-boundary-cost-follow-up)
remain a bounded follow-up with no speedup claim; NC and the Host API facade
remain independently queued.

## Interop, diagnostics and incremental builds

See the [embedding API](spec/embedding-api.md), [diagnostic contract](spec/error-reporting.md#source-tool-diagnostics)
and [project and explicit compilers](spec/toolchain-tools.md) for current
behavior. Keep the [cross-layer scenarios](testing.md#incremental-build-and-host-scenarios)
when changing these boundaries.

### Incremental build follow-ups

See the [large project roadmap](#large-project-roadmap) for execution
order and [operating targets](#proposed-operating-targets). The earlier
changes established three reusable boundaries.

| Completed work | Result and remaining cost |
| --- | --- |
| [01 · Import visibility](performance-baseline.md#01-paired-import-visibility-measurements) | Index original declarations once per solve. Preserve visibility over every declaring binding, including aliases, synthetic namespaces and glob imports. |
| [02 · Archive directories](performance-baseline.md#directory-allocation-and-verification) | Grow lists fallibly as items decode. Preserve forward references, malformed input, cancellation and allocation errors. See the [audit controls](#cross-layer-audit-follow-ups). |
| [03 · Snapshots and bindings](performance-baseline.md#rebinding-and-declaration-invalidation) | Share matching physical parses and exact lowering identities. Rebind only rows referencing replaced units. Separate import dependencies from qualified uses and reuse eligible signatures and exports. |

[HIR](architecture/hir.md#reusing-import-decisions-after-an-edit)
records misses, ancestor access, prelude and glob reads. Only changed
lookup inputs and affected readers re-enter the solver. A consumer's
unchanged lowering alone cannot authenticate a previous scope. Retain
full preparation for changed membership, package bindings, recovery
and explicit budgets. Validate installed impl permutations in the current
inventory before reusing import decisions. The [update checker](../crates/kagari-sema/src/program/update.rs)
still checks constant propagation, normalized aliases, method selection
and admission. Keep the independent solve and fresh update comparisons.

**Remaining work by step**

- **04, 11.** Physical reads dominate [package discovery](performance-baseline.md#discovery-controls).
  Distinguish file-set changes from content changes as in
  [rust-analyzer's VFS](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/vfs/src/lib.rs).
  Kagari cannot assume an authoritative watcher or infer equality from
  timestamps. Retain the last successful capture across failed edits.
- **05, 07, 16.** [Sharing a scope](performance-baseline.md#direct-references-and-observed-names)
  reduces relocation costs but increases fresh graph storage. Count
  remaining reference scans, partial-solve declaration indexing and
  membership-driven searches for constant and member users. Isolate
  signature assembly and admission before adding reverse indexes.
- **04, 16–19.** On the [four-package workload](../benchmarks/README.md#incremental-builds-and-source-reload)
  provider setup dominated a complete hit. Partial hits reduced work
  without a consistent latency gain. Measure the cost of revalidation
  and source reprojection before widening persistence.

### BX01 Host array borrowing

[Fixed numeric array loans](spec/embedding-api.md#fixed-numeric-array-loans)
are available on the actor and in synchronous plain callbacks. The
[local evidence](host-bulk-data-exchange-design.md#bx01-implementation-and-acceptance)
covers stripped VM and actual JIT execution, focused Miri checks,
the [frame comparison](../benchmarks/README.md#frame-transfer) and the
separate Retro-NES integration. CI still owns the full workspace, pinned
Miri run and platform, feature and backend matrices.

### Host bulk exchange order

1. **[BX01 UI integration](host-bulk-data-exchange-design.md#ui-baseline)**
   provides the packed comparison via `kagari-ui --bulk --bench`. Keep
   [Retro-NES](host-bulk-data-exchange-design.md#retro-nes-integration)
   as the scalar control.
2. **BX03.1 → [IP20](interpreter-performance-plan.md#ip20-vm-data-production).**
   The measured record producer still adds VM temporaries before any Host
   call. Neither store candidate passed the ordinary word controls.
3. **[BX03.2–BX03.5](host-bulk-data-exchange-design.md#bx03-implementation-stages)**
   stay on hold after IP20. Require a record-specific benefit or an
   accepted production cost for a concrete schema maintenance need.
4. **[BX02a](host-bulk-data-exchange-design.md#bx02a-single-activation-external-views)**
   follows if writing into synchronous Host-owned storage would remove a
   measured allocation or copy.
5. **[BX02b](host-bulk-data-exchange-design.md#bx02b-persistent-exchange)**
   follows if the producer needs to advance during a live consumer read.

This order sets priority. BX02a and BX02b remain independent of record
support and each other. Skip stages without a demonstrated need and resume
the main queue. [BX04 JIT and C](host-bulk-data-exchange-design.md#deferred-proposals)
remain separately gated.

### Host integration follow-ups

The [embedding guide](spec/embedding-api.md) covers installed providers,
checked scoped arguments and snapshots. The [boundary measurements](../benchmarks/README.md#host-interop)
compare per-object and batch updates. Full platform and backend matrices
remain with CI. Keep these extensions separate from incremental builds.

1. **Actor data and entity lookup.** A shared installation can serve several
   worlds. Keep services on the installation, world data on the actor and
   request identity and deadlines on the call. Evaluate scoped access like
   [Wasmtime Caller](https://docs.wasmtime.dev/api/wasmtime/struct.Caller.html#method.data_mut)
   with Kagari's additional loan, reentry and suspension checks. Start with
   host-issued keys containing world, slot and generation. Extend the
   [purchase scenario](../crates/kagari/tests/sdk_values/game.rs) to reject
   foreign worlds and stale keys with the same local ID. Resolve anew after
   suspension without retaining direct Host access.
2. **Callbacks and subscriptions.** Check installation, signature, actor and
   capture eligibility before rooting a callable. Reject scoped Host captures.
   Dispatch by generation, release payload loans before calls and release
   callback roots once on cancellation or owner teardown. Preserve admitted
   invocations independently. Extend the [window scenario](../crates/kagari/tests/sdk_values/ui.rs)
   to check that a named handler selects new code after reload while an existing
   closure retains its body and capture. Discard queued clicks after slot reuse.
3. **UI and owned resources.** Keep thread-affine command application on the
   owning loop and handle a closed loop explicitly. Before allowing general
   non-Copy resources, define indirect allocation accounting, retained edges,
   exclusive edits and non-reentrant teardown on the correct thread. Extend
   [asset processing](../crates/kagari/tests/sdk_values/automation.rs) with an
   image buffer, an owned snapshot for saving and idempotent close during a
   save. Check no borrow spans the wait, later edits fail and storage releases
   once, including GC fallback.

## Async blocks, structured concurrency and Runtime API

Implementation and focused local acceptance are complete. The completed AR01-AR06
plan is retired; Git history retains its phase decisions and validation ledger.
Lasting contracts belong to [async execution](async-execution-design.md),
[structured composition](spec/execution.md#structured-two-input-composition),
[host task scopes](host-task-scope-design.md) and the
[typed embedding API](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits).

The canonical Runtime supports pinned function/member bindings, object access, driving
call_async and result-only submit_async. Both use one single-threaded scheduler;
normal scope Tasks retire internally. Borrowed Call drop cleans local descendants
without another poll; ticket drop requests cancellation through runtime driving.
No public Driver, mandatory executor, compatibility Runtime alias or parallel heap
execution was added. Explicit backend-owned staging remains for tooling, low-level
contracts, not normal SDK calls. IP14 replaces the browser's sliced ordinary-main
protocol with unbudgeted driving and Worker termination for Stop/Reset.

The [core Future declaration](../library/core/core/future.kgr) now ships as authored
source; Runtime supplies storage and checks the compiled declaration before
publication. The standard facade only re-exports it. A bare SDK source-free
round trip runs nested script awaits and releases its roots. Selected frontend-free
SDK tests also pass for Native waits, wake delivery and structured composition.
`Task` and `TaskScope` still belong to the existing provider; their ownership is a
separate design question.

Focused local validation covers async syntax/capture/control flow, real wake routing,
structured IO/failure/cleanup, original Err provenance, Task dependency cycles,
public typed calls/objects/methods, pinned reload and frontend-free artifact execution.
Source-free composition checks both submitted and borrowed driving calls using real
Waker notifications; executable host examples cover independent scope work and late
completion rejection. Structure, formatting, workspace/all-target Clippy and diff
checks passed. No known selected local integration failure remains. Full workspace
and complete feature/backend/platform matrices are **pending CI**, not inferred from
these focused results; optional editor WASM/WASI-SDK validation was not run locally.

CI run [39883455884](https://github.com/kagari-lang/kagari/actions/runs/39883455884/job/120186018422)
exposed a stale editor rejection fixture for the now-supported `async {}` form.
The fixture now rejects unsupported `async move {}` instead; existing positive
async-block coverage remains. Local Tree-sitter CLI checks pass for the supported
form and all eleven rejection fixtures, all seventeen corpus cases and generated
asset consistency. The native Node test rerun is blocked by a missing Windows
addon for Node 24.15.0; passing CLI checks do not establish that suite or CI passed.

[Compiled async state machines](native-execution-architecture-design.md#async-native-lowering)
belong to NA08 with final verification in NA09. Rust async-closure registration,
dynamic/race/timeout combinators, arbitrary Object-to-trait casts and
generated host views remain separate. [Current-call publication](spec/module-activation.md#live-installations-and-call-selection)
is implemented: existing Future/closure/resume bodies retain their selected code,
while ordinary inner calls use current implementations. Installed Program/live
Module relative binding is also implemented; remaining preparation/tooling work
stays with [host/update follow-ups](#host-api-and-update-execution).

## Text literals and String traversal

TL01-TL05 implementation and focused local acceptance are complete; the execution
plan is retired. Git history retains the phase ledger. Lasting contracts belong to
[literal syntax](spec/syntax.md#literals), [character values](spec/builtins.md#character-scalar),
[explicit String traversal](spec/builtins.md#explicit-string-traversal) and
[architecture](architecture.md). Rust-style raw/multiline and byte literal spellings
retain Kagari's managed String and fresh mutable array ownership, not Rust borrowing.
Ordinary strings replace f-prefixed expression interpolation with identifier-only
holes; migrate effectful expressions using ordered intermediate bindings. Char
remains distinct from integers through source-free artifacts and typed host access.
Regenerate development artifacts affected by the changed builtin/operand schemas.

Focused evidence covers scalar/byte domains, source/artifact/JIT-fallback behavior,
ordered formatting effects/traps, literal freshness, persistent static reload,
host/Serde admission, lazy cursor GC/publication and native-wait retention. The
three character/byte/interpolation examples also pass CLI checking. Structure,
formatting, workspace/all-target Clippy, grammar products and affected local editor
checks passed. Final documentation review corrected obsolete syntax/tooling claims.
These checks do not establish full CI acceptance or wider native code generation.

Outstanding acceptance: full-workspace and exhaustive backend/feature/platform
matrices remain CI-only; native Tree-sitter Node/Zed/shared capture suites need the
missing Windows Node 24 addon or a working CI environment. Editor WASM requires
WASI SDK 34 (local SDK 25 was observed). Full browser/site and editor-host acceptance
were not rerun for this work. Run those checks in their designated environments;
CLI corpus/query success is not a substitute. No push or publication was performed.

Expression interpolation compatibility, a format API, broader Unicode APIs,
u8 range-pattern expansion, native backend expansion and unrelated migrations
remain outside this delivered scope.

## Host API and update execution

**Implemented and checked locally through HR7.** The
[publication architecture](architecture/runtime/reload.md) keeps stable
ordinary slots, exact selected code and per-actor static prefixes.
[Source edits](spec/embedding-api.md#source-updates) and independently
authorized [binary patches](spec/bytecode/patches.md) share the same
transaction. A failed draft preserves the installation and its source
replay. A binary commit clears replay. Full loads create new installations.
Hosts still own structural migrations and cross-installation coordination.
Rebuild old unpublished provider products and their maps together.

The [scale comparison](performance-baseline.md#incremental-reload-and-tiered-startup)
covers P2b-S, repeated replacement, append, background publication and
concurrent hosts. Further source work should separate reacquiring an
entire edited file and rebuilding its syntax and declaration environment
from checking individual bodies. Source startup remains separate.
The [final comparisons](performance-baseline.md#hr7-paired-acceptance)
cover short calls, startup, edits and old owners. Header changes can
still visit visible names and trait tables. Module identity and provider
admission still scale with the graph. NA07 retains broader projection
and high-fanout profiling. NA09 owns sustained
application validation. Full workspace tests, DLL deployment and
exhaustive backend, platform and feature matrices remain with CI.

Installed Program/live Module navigation, relative sync/async and object-type
binding, source-free type exports and exact executable ownership are implemented.
Their lasting owners are the [embedding API](spec/embedding-api.md#installed-programs-and-public-paths),
[public type exports](spec/artifacts.md#public-type-exports),
[namespace continuity](spec/module-activation.md#public-namespace-continuity) and
[runtime architecture](architecture.md#live-installations-and-publication).
Transparent generic alias semantics belong to [syntax](spec/syntax.md#transparent-type-aliases)
and [module names](spec/modules.md#transparent-alias-names), not a completed phase ledger.

The approved HM and UP00-UP02 implementation is complete: full Program loading,
module-relative function/type lookup, reusable live handles, compatible hot reload,
[source Update](spec/embedding-api.md#source-updates) and
[exact source inspection](spec/embedding-api.md#exact-source-inspection).
The completed HM and update plans are retired; Git owns their historical ledgers.
No carried HM/UP01/UP02 implementation errors were reported at their local handoff.

**User scope correction (2026-10-24):** remove UP03 state snapshots, `StateSchema`
and migration, UP04 `ActorState`/state replacement, and UP05's related integration
scope. These are cancelled, not deferred or prerequisites for another plan.
Existing general [Serde conversion and `KagariSchema` registration](spec/embedding-api.md#typed-native-registration)
remain; they do not provide special state-replacement support. MS remains an
independent, unstarted plan; temporary-script linking keeps its existing review owner.

**UP03/UP04 removal local validation (before the body-update adjustment below):**
at that checkpoint, the crate tree matched the pre-UP03 HM/UP02 baseline (`89845df8`). The existing Serde/object-conversion contract target passed
16 tests, source-update regressions passed 11 tests, and `host_objects` plus
`serde_interop` ran successfully. These cover the removed helpers' conversion
consumers and representative retained loading/binding/reload behavior; the full
workspace/feature/backend/platform matrix remains CI-only and unrun. Default and
Serde-enabled workspace all-target Clippy, formatting, structure (1,627 Rust files)
and diff checks passed. Documentation link/content checks found no new broken
links; two pre-existing missing targets remain unrelated. An initial SDK test link
failure referenced stale removed helper symbols; cleaning only `kagari-runtime`
build products and rerunning the selected tests resolved it without code changes.

**User-approved body-update scope adjustment (2026-10-24):** Hash/Eq bodies and
ordinary helpers support normal hot updates. Users own stable key semantics while
keys are stored; no automatic rehash or pinned old protocol execution is introduced.
Existing static declarations, types, mutability/access and recursive schemas remain
frozen. Direct initializer expressions (trivia ignored) and checked direct bindings
remain unchanged, but ordinary called helpers may change. Ready/Failed cells retain
their states; a cold cell retains its original recipe and ordinary calls select
current implementations. UP03/UP04 removal above remains in force.

The old transitive protected-root/dependency model and installation-wide `Unknown`
freeze are replaced by local static recipe comparison. Derive recipe-owned
children and invoked helpers from the final instructions. Preserve
[published contracts](architecture.md#scope-of-compatible-updates),
retained demands and Host safety.
Lookup through a host-called Script wrapper follows the same current-call,
rooting, reentry and cancellation rules as any other Script lookup.
The former default-foundation freeze is removed; the default-Engine body/source
update regression passes, including previously retained live handles.

**Source rationale:** [Rust std HashMap](https://doc.rust-lang.org/std/collections/struct.HashMap.html)
(living standard-library documentation reviewed 2026-10-24) assigns changing stored
key hash/equality to user logic errors. This supports separating key semantics from
body-update admission, not blindly importing Rust's no-UB or containment promises:
Kagari must independently retain engine memory, GC/rooting and host-borrow safety,
without guaranteeing lookup after a broken user key contract.
[Java SE 25 redefinition](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/Instrumentation.html#redefineClasses(java.lang.instrument.ClassDefinition...))
retains active method bodies, uses new bodies for new invocations and leaves static
values unchanged without rerunning initializers. Kagari applies that distinction to
its own installation/GC/cold-recipe owners, not JVM class loading or concurrency.
No performance claim follows from either source.

**Body-update adjustment ledger:**

- Implementation, specifications and the site reload page reflect this approved
  scope. The removed dependency graph has no compatibility reader or fallback freeze.
  Static-generated identities use initializer-relative non-trivia positions; MIR and
  bytecode independently check immediate lexical parents and inherited arguments even
  when optimizations remove closure/future creation instructions.
- Selected local coverage: default-Engine body/source updates; mutable Hash/Eq/helper
  bodies through script and host handles; unchanged direct initializer with changed
  helper; direct-expression/binding rejection including trivia and locally generated
  bodies; Ready/Failed/cold continuity; source-free provenance/executable forgery and
  retained-demand checks; collecting reentry/cancellation/borrow cleanup. These are
  representative affected boundaries, not a full workspace sweep. The
  `persistent_static` executable example now demonstrates unchanged Ready values,
  current helpers in cold recipes and live named handles.
- Docs-only checks: 812 local links across 22 modified documentation files passed
  path/Markdown-heading checks with no findings; the reload page passed standalone
  MDX syntax compilation. Rust std HashMap and Java SE 25 reference pages were
  fetched and reviewed. Scoped documentation `git diff --check` passed. No Cargo,
  behavioral tests or full site/product build ran for this documentation handoff.
- Local contract validation passed: `cargo test -p kagari-contract --lib updates::
  --no-fail-fast` covered 32 cases after the one invalid demand-union fixture was
  repaired and rerun. `cargo test -p kagari-runtime --test update_admission` covered
  six cases after two failures were fixed and rerun. SDK `runtime::update::tests::`
  covered 11 cases after the default-foundation case was fixed and rerun. Its failure
  was missing implicit proof-method identities in comparison correspondence, not an
  incompatible user update; original verified proof names now supply those identities.
- `cargo test -p kagari-bytecode -p kagari-mir --lib program::updates::tests::
  --no-fail-fast` passed 12 cases; bytecode `async_factory_artifact_contract` passed.
  Focused HIR source-fact and compiler static-lowering/provenance tests passed;
  `source::program::update_records::tests::static_` was rerun after independent
  generated-parent verification and passed both round-trip cases. Forged source-free
  lexical ownership now rejects even without a creation instruction.
- VM `native_boundary_hash_handles` passed nine cases and `execution::statics` passed
  15. Individual GC key-retention and source-free shared-native lifetime cases passed;
  SDK `key_callback_traps_and_reentry_release_guards_without_partial_insertion` passed.
  Both VM `interface_instruction_` cases passed after migrating their authored fixture.
  VM fixture/example constructors still naming the removed evidence fields initially
  blocked compilation; they now provide initializer inventory and body provenance.
- SDK `embedding::generic_reload` covered 14 cases: ten passed initially, and all four
  failing cases passed focused reruns. Missing native applications now produce compiler
  preparation requests while strict runtime coverage still rejects missing imports.
  The corresponding contract repair regression passed. Nested symbolic native arguments
  exposed an older top-level-only binder scan; the compiler now reconstructs the complete
  checked owner scope, including unused leading parameters. The focused
  `nested_native_application_retains_unused_leading_binder` and two foundation-lowering
  cases passed. Body-only artifact tests retain independent candidate preparation;
  the primitive-application-change fixture explicitly uses retained-demand expansion.
- `cargo run -p kagari --example persistent_static` passed. The disposable feature
  artifact was regenerated with `cargo run -p kagari --example regenerate_feature_artifact`.
  `cargo test -p kagari --test artifact_features portable_fixture_matches_source_emission`
  and `cargo test -p kagari --no-default-features --test artifact_features
  portable_artifact_executes_without_source_compilation` passed. Old development
  artifacts must be regenerated; no published-format compatibility change is claimed.
- Local acceptance passed: structure checker (1,627 Rust files, zero violations),
  `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  the same workspace Clippy command with `--features kagari/serde`, and `git diff --check`.
  Selected failures above were repaired without weakening checks. Full workspace tests,
  standalone dependency-isolated feature consumers, the complete backend/platform matrix
  and full site build remain CI-only or unrun; these results do not establish CI acceptance.

Remaining host scope stays here or with existing owners, not a replacement HM queue:

- Preparation/tooling coherence: unify text/file/artifact workflows where still
  needed, keeping tooling snapshots explicit, editor overlays out of ordinary
  compilation, multi-module diagnostics and source-free consumers intact. Direct
  preparation already avoids mandatory encode/decode; do not reimplement it.
  Immutable Send + Sync Program products and per-Runtime bindings are implemented;
  their [bounded sharing measurements](performance-baseline.md#shared-program-and-prepared-reload-acceptance-windows-2026-11-09) do not establish production capacity.

- Host generic expansion: open-alias application, broader host type reflection and
  missing executable application preparation are outside the finite
  [object-binding contract](spec/embedding-api.md#public-object-types-and-binding-errors).
  Any extension needs checked compiler-owned evidence, not a runtime type-expression
  parser or specialization fallback.
- Configuration/error/tooling cleanup: owner-scoped options and structured stage
  causes must preserve nested execution protection and distinguish backend fallback
  from invalid code/runtime failure. No generic permission matrix or new core scheduler.
- Explicit unload policy is separate from compatible reload. Handle drop implies
  neither cancellation nor state reset; business rollback and cross-Actor atomicity
  remain host responsibilities.
- [Temporary scripts and cross-installation linking](review.md#temporary-scripts-referencing-existing-installations)
  are **design only, outside P2b-V**. Follow the [actor boundary](architecture.md#temporary-scripts-on-an-actor).
  Bind an ordinary independent Program to the host-selected game using its
  versioned public contract and available concrete applications. No new
  game specialization, execution mode or wire tag. Before activation test
  shared objects and statics, rejected mismatches, mutation on failure,
  retained callbacks and suspended scripts across a game update, and
  eventual reclamation. Keep script declarations outside game history.
- [R13](review.md#r13--type-and-layout-provenance-retains-retired-code),
  [SA21 call costs](review.md#call-boundary-cost-follow-up),
  [artifact reachability](review.md#artifact-reachability-follow-up) and
  [native expansion](review.md#native-expansion-gates) keep their existing owners;
  live lookup/current calls do not complete them or establish a speedup.

## Rust embedding SDK

The SDK exposes the [stack and heap limits](architecture.md#user-facing-resource-settings)
as ordinary resource settings. P2b-S renamed the stack field to
`max_stack_bytes` and kept `max_heap_bytes`, their defaults and per-actor
overrides. The [migration and acceptance checks](native-execution-architecture-design.md#runtime-limits-api-migration)
cover the consumer and specification cutover.

The [embedding guide](spec/embedding-api.md) owns the SDK surface and
the [architecture](architecture.md) defines publication ownership. The
[SDK measurements](performance-baseline.md#rust-sdk-call-and-installation-costs)
separate call overhead from startup and artifact sizes.

## Modular bytecode and applications

The [artifact specification](spec/artifacts.md) defines linkable `.kbc` packages,
runnable `.kapp` applications and platform requirements. [Architecture](architecture.md#modular-delivery)
owns record reuse and installation. See [CLI usage](spec/toolchain-tools.md#kbc-disassembly),
[SDK usage](spec/embedding-api.md) and the
[measurements](performance-baseline.md#modular-bytecode-measurements).

The [bytecode size and loading evaluation](bytecode-size-and-loading-plan.md)
met every size ceiling. Full, Diamond and copied applications met their
load and staging targets. The [remaining small-input work](bytecode-size-and-loading-plan.md#open-result-for-small-inputs)
is to locate the SDK and Runtime contribution to the Core and Host
latency differences before changing caching or delivery policy.

## Collection construction and large functions

[Typed literals](spec/collection-access.md#construction) use ordinary calls
through four Core protocols. The [measurements](performance-baseline.md#typed-collection-literals-on-windows-x64)
separate the cost of an extra Script call from the memory cost of staging
an array. Keep explicit insertion semantics for arbitrary implementations,
including callbacks, cancellation, partial effects and replacement across
reload. There is no packed KBC column, public data handle or special Buffer
initialization path. Revisit bulk construction only with separate evidence
for the copy and a local ownership proof.

The compiler follow-up belongs to the existing analysis owners. Reproduce
10,000 pairs with identical inputs for a literal, repeated explicit calls
and a pair array. Measure retained bytes and live slots per function before
and after scalar CSE with a controlled pass comparison. Explicit calls hit
the MIR budget at re-verification. The array fails earlier. Check the native
SSA work budget separately for the 4,096-pair array. Preserve both guards.
The focused source, stripped VM/JIT, split-package, KAPP and Windows AOT
samples leave exhaustive platform and feature coverage to CI.

## Other queued designs

These are proposals, not active execution plans. Activation and exact sequencing
require a concrete task; implemented foundations are not prerequisites to replay.

| Track | Scope and dependencies |
| --- | --- |
| [Interactive debugger](debugger-design.md) | Confirmed synchronous waiting at safe debug points, preserving the executing host thread's Rust call chain. Pause control, inspection lifecycle and SDK/DAP integration are queued and unstarted; no whole-execution continuation migration or automatic process-wide freeze. Lifecycle defaults and CLI spellings remain proposals. |

## Open review and documentation work

### Progressive editing before postfix expansion

**I1–I4 implemented in the checkout; not packaged or installed.** The
[progressive editing witnesses](architecture-audit/editor-experience.md#progressive-editing-follow-up)
cover discovery, accepting an edit, incomplete calls, later constraints
and their removal. Three independent reviews and headless stdio replays
on installed and debug servers found distinct failures. Prioritize these
ordinary editing sequences before expanding postfix. Keep LSP26–LSP31
numbering and approval gates; generic help is independently scoped.

1. **I1–I2: make the path usable.** Completion owns cursor role, whether
   the suffix needs a qualifier or a generic callable, and the initial edit.
   Search legal type and value heads together; project one intention per
   checked target and edit through existing import/owner agreement. Reuse
   the same path evidence for a missing qualifier and import actions on
   applied types. Keep accessibility, joint namespace, shadowing, capture,
   package participation and implementation checks; never rebind a resolved
   head. Check aliases, a same-name function, a generic parameter, a real
   `::` continuation, existing delimiters and the next statement. No prelude
   additions, global incomplete flag or `HashMap` exception.
2. **I3: recover partial receivers and presentation.** First assert the exact
   receiver and call facts in Sema at `new`, after `get(1)` and after a later
   `insert`. Distinguish unknown owner, known nominal with holes and checked
   applicability. Use Sema's member lookup for accessible general inherent
   declarations with no known conflict; do not infer specialization, extra
   bounds, trait imports or a unique dispatch from a hole. Preserve ambiguity,
   cancellation and the [existing bound controls](../crates/kagari-analyzer/src/methods/tests.rs#L245-L298).
   Migrate method details, hover, local completions, hints and call signatures
   to preserve known components. Show a hole in a local type and a declared
   binder in its own template; never leak binder indices, hidden names or
   callee parameters into caller facts. No blanket removal of `is_unresolved`,
   new solver, persistent cache or execution-model change.
3. **I4: separate independent errors from cascades.** Reproduce projection,
   nested-key and repeated-inference reports at the Sema owner before changing
   diagnostics. Distinguish deferred selection from a proven missing member.
   Require the bool → integer → deleted callback controls, real misspellings,
   invalid keys and fresh method-local holes. No LSP error-code deduplication,
   inferred defaults, weakened bounds or code generation from partial facts.

Acceptance for each change: strengthen focused owner tests and sample a
single versioned in-memory protocol journey, not independent snapshots of
finished code. Compare initial and refreshed choices, apply actual edits
before resolve, fill slots, verify definitions and diagnostics, then edit
backwards. Keep unknown-owner, disagreement and plain-client refusals.
Require independent challenge and replay. Follow the [host budget](#reproduce-and-challenge-findings);
no GUI by default.

The [interactive contract](lsp-architecture-design.md#progressive-editing) uses
Sema's existing body call slot for either a selected operation or a display
signature. The latter retains method-local arguments without a second IDE
lookup and is never a dispatch, cache entry or expected-type proof. Independent
review caught overlapping specializations, competing traits, explicit method
arguments, independent errors and private or colliding names. Focused controls
cover these cases, rejection of a template by persistent capture, and [versioned
client edits](../crates/kagari-analyzer/src/tests/protocol_actions/completion/composition.rs).

Local selection: 62 analyzer library cases (completion, imports, fixes,
methods and presentation), 8 protocol cases (composition and signature
retriggering) and 21 Sema cases (inference, receiver selection, recovery,
body references and persistence) passed. Structure, formatting, workspace
Clippy and diff checks passed. Windows stdio replay checked the installed
baseline against a rebuilt debug server. Assertions covered discovery,
application, specialization and deletion, nested types, diagnostics and
iterator signatures. No GUI launch or CI matrix.

Follow-up: first-use `Token::ma¦` and the fix for `Token::make()` used to
miss a declared dependency. The edit itself could veto participation, and
the importer's old scope lacked the provider's methods. A checked route now
uses the canonical owner's restricted scope when needed, with caller access.
[Multi-package cases](../crates/kagari-analyzer/src/ide/completion/tests/qualifiers.rs)
apply the edits and resolve the resulting call. Independent review exposed
unresolved uses of the constructor result, closed alias bounds and scalar
constants in call position. Keep other bindings and unknown receivers
protected; this is not general speculative analysis of arbitrary chains.

For `HashMap<f32, _>`, [Sema](../crates/kagari-sema/src/typeck/body/bounds.rs)
now reports each failed bound at its source rather than again at the call,
result and local reads. Review found equal substituted types could mask
independent method and argument predicates. Track declared slots and exact
value edges; retain reports when correspondence is uncertain. No change to
constraint proofs or code generation admission.

Follow-up validation: 18 analyzer library and 2 in-memory protocol tests
covered imports, shared bindings, alias and call context, edit application
and [concrete navigation](#initial-member-completion-before-a-call). Eight
focused Sema tests covered reporting, inference and publication. Windows
stdio replay reduced the invalid key's E0225 count from eight to two and
retained `insert`, `get` and `len` on the unconstrained map. Fixture format,
structure, workspace formatting, strict workspace Clippy and diff checks
passed. No editor launch, plugin installation or exhaustive CI run.

### Everyday editing follow-ups

Four separate checkpoints precede expression rewriting. Use focused SDK and
source-free checks for library behavior, applied edits for analyzer changes,
and independent review per checkpoint. Keep editor launches out of the loop;
full suites and backend matrices remain CI-only.

- E1: [Checked placeholders](spec/failure-semantics.md#explicit-script-failures)
  reuse Core panic and Std prelude bindings. No new Native callback or ABI.
  SDK coverage passed for both messages, caller location, preserved writes
  and actor reuse. Refreshed image pairs passed freshness checks. Independent
  review found no blocker; bare prelude usage is exercised by E2.
- E2: [Trait repairs and completions](lsp-architecture-design.md#navigation-and-trait-fixes)
  now prefer `todo()` and qualify it when necessary. Nine focused analyzer
  and protocol tests passed, including re-resolving generated calls and
  retaining unrelated members when Core is unavailable. Independent review
  found no blocker. A `core` type binder conservatively blocks qualification.
- E3: [Read-only indexing](spec/collection-access.md#shared-interface-surface)
  uses the existing Index protocol. Custom Map providers now implement
  `Index<K, Output = V>`; migrated both providers and refreshed affected
  images. Stripped collection families, bundled providers, image freshness,
  assignment rejection and standalone Std contracts passed. Independent
  review prompted separate hit/miss witnesses, collision hash counts and
  exact-end plus maximum deque offsets. Those checks passed. No ABI change.
- E4: `if val`, `while val` and local `val else` share the existing
  template slots. Independent review found that an assignment RHS block
  leaked statement choices before its semicolon. Reproduced and fixed at
  the continuation owner, retaining legal `else`. Replay each prefix
  separately rather than creating ambiguous adjacent unfinished heads.
  Thirteen slot and five protocol tests passed; re-review found no blocker.
  Postfix edits remain separate.

All four checkpoints passed structure, formatting, workspace Clippy and diff
checks locally. A fresh `kg` executed a combined source witness with a trait
stub, inferred HashMap, Map and deque reads and all three binding forms.
Rebuild existing CLI installations to pick up the embedded library changes.

### Expression editing and generic help

**In source:** LSP26, the explicit arm action of LSP29 and LSP30–31.
**Blocked:** LSP27, LSP28 and the postfix part of LSP29. No editor package
refresh or host acceptance. The original
[editing proposal](lsp-architecture-design.md#9-proposed-expression-editing-and-generic-help)
compares the local rust-analyzer `7a25ec2` sources with Kagari `ec2da4203`.
Keep existing query, semantic, publication and adapter owners. No language,
runtime, ABI, extension settings or installation changes for this design.

Baseline: both Windows x64 packages installed with identical server bytes
(`b10c1f8bbe6f5160b7957344776e8f63b1bff60473171e4ac1100a0ebe6784b2`).
Bounded rootless stdio against that Zed bundle, explicit requests, UTF-16,
incremental sync, snippets, label offsets and deferred code-action edits:

- `Result<¦>` and even a valid `pair::<i32, ¦bool>(1,true)` returned no
  signature. `pair(1, ¦true)` selected value parameter 1. Only `(` and `,`
  were advertised. `¦` marks the cursor, not source text.
- `ready.i¦` and `ready.if¦` on `bool` had methods but no rewrite. Full
  keyword recovery emitted syntax errors; hover and definition still found
  the parameter. Field completion and async `.await` were positive controls.
- Selecting `a + b` or the read of `sum` in `val sum = a + b; sum * 2`
  offered no extract or inline. Adding the annotation on `val n = 42;`
  resolved to `: i32`. These are protocol observations, not UI results.

Four independent reviews challenged argument recovery, client filtering,
execution semantics and publication. The revised boundaries passed design
re-review, not implementation acceptance. Two installed-server controls:

- In `fn f(n: i32) -> i32 { { 1i32 } val x = -n; x }`, inline without
  parentheses changed operator hover from `Neg::neg` to `Sub::sub` with
  no diagnostic. `(-n)` retained negation. No runtime result was measured.
- With `enum E { A, B(i32) }`, `match x {}` in a unit function reported
  E0301 with or without `;`. The explicit missing-arm edit preserved the
  terminator, replaced E0301 with two unresolved `__todo` diagnostics and
  required user input. This is not automatic exhaustive code generation.

Review against `4be69ed0e` retains the six checkpoints. The following
[design constraints](lsp-architecture-design.md#9-proposed-expression-editing-and-generic-help)
apply before accepting the corresponding operation, not as a new framework phase:

- **26:** Compare Type and Value targets separately on the split unit import.
  Use written slots for both a missing argument and `_`, never a compacted
  substitution index. Suppress inner help without a selected declaration.
- **27–29:** Check real members and rewrites at the same eligible statement,
  including refresh beyond a complete keyword (`.for` → `.for_`). Require closed iteration
  evidence on both calls, not a Range name. `kg check` on `enum E { A, B(i32) }`
  with `fn f(x: E) { match x { } }` placed E0301 on `x`, not inside the braces.
  **Approved LSP29 scope:** [explicit arm completion](lsp-architecture-design.md#explicit-match-arm-completion)
  from either location, with checked Core `todo()` calls. In memory, apply
  `.match` once available, place the caret inside with no client diagnostic, then compare with
  the E0301 route and a handwritten empty match. Apply the versioned edit
  and verify coverage, placeholder targets and absence of new unresolved names.
  Check a guarded partial match, local `todo` shadowing, blocked qualification,
  stale resolve and owner disagreement. Keep missing field repairs unchanged.
- **30–31:** Require intrinsic selection, preserve indexed assignment order,
  and require an actual binding for inline. A local `kg run` comparison of
  the [scope example](lsp-architecture-design.md#local-refactors-must-preserve-evaluation)
  confirmed `pick(t) === t` before importing the constructor and `pick(t) !== t`
  afterwards. Both programs type-check; the changed identity is the failure.
  This is a hand-edited counterexample, not an observed action. Protocol and
  host gates remain open.

#### Postfix client gate

**LSP27 blocked.** A single-edit `.if` prototype passed the in-memory
incremental, snippet, plain, stale resolve, evaluation and `.await` controls.
Independent review caught a missing `else` operand treated as a unit tail
and a real `ifx` method losing to `.if`. Checking the physical clause and
outer destination and withholding rewrites competing with member prefixes
fixed those cases. The following blocker survived re-review. No prototype
code is enabled or required for building the server.

- Replay `fn f(ready: bool) { ready.if; }` at the end of `if`. Feed a snippet
  `if ready {\n    $0\n}` replacing `ready.if`, with `filterText: ready.if`
  and `isIncomplete: true`. Type `x` and **hold** the retrigger response.
  In [VS Code 1.151.1](https://github.com/microsoft/vscode/blob/5333c1dd678257d8b3d71cbd683e0923ad2d3d0d/src/vs/editor/contrib/suggest/browser/suggestController.ts#L573-L589)
  accepting the retained selection overwrote `ready.ifx`. The empty list
  also supplies no incomplete provider to retrigger. With competing `ifx()`,
  the original wide edit for `x.if` scored 27 against 10 for the member.
- Repeat with receiver `ifx`. [Zed 1.33.0](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/editor/src/code_context_menus.rs#L1390-L1430)
  still matches query `ifx` in `ifx.if` **after** local filtering. The
  projected replacement consumes `ifx.ifx`. Fresh server responses drop
  both rewrites, but neither refresh nor failed resolve revokes an old item.
  These are real prototype responses replayed through pinned client code
  with controlled input and timing, not observations of physical keys.

**Split-edit control.** Repeat with the same client revisions, ordinary
members from Analyzer and synthetic A/B rewrite items. A uses the wide
range above; B uses rust-analyzer's word range, short lookup and an
additional deletion through the dot. Compare the first filtered item,
then hold refresh and accept the old selection. At `.i` against `i()`
VS Code changes from `if` to `i`; Zed keeps `i`. At `.for` against
`for_each`, Zed changes from `for_each` to `for`; VS Code keeps `for`.
B stops Zed matching `ifx` inside the receiver **after** filtering but
not before. With `v.iter().for_` VS Code B deletes `v.iter().` and replaces
`for_` with the loop; likewise `ready.ifx` still loses `x`. Zed projections
assume the edits land; no split transaction or partial write was observed
in a real host. This compares shapes, not a rust-analyzer session.

**Common action gate failed in review.** Four independent reviews covered
client write timing, menu admission, operand validity and editing cost.
At one point with no diagnostics, VS Code 1.151.1 Quick Fix and unfiltered
`editor.action.codeAction` (`never`, `first`, `ifSingle`) reach the same
9.0.1 conversion: `{"diagnostics":[],"triggerKind":1}` without `only`.
This is a converter replay plus [pinned control flow](lsp-architecture-design.md#why-the-common-action-fails),
not a GUI incident. A sole valid deferred action could apply without a
picker. Zed 1.33.0 can prefetch with both fields absent. Even after resolve,
neither host establishes a same-lifetime, same-version write. Do not repeat
this experiment without a changed client signal or policy decision.

**Decision pending.** Keep LSP27, LSP28 and postfix LSP29 blocked. The
[delivery proposal](lsp-architecture-design.md#postfix-delivery-decision)
recommends retaining parity without postfix, or separately authorizing a
VS Code-only `.if` command experiment. Not approval to ship. Existing arm
and local actions keep their server checks; sending a version is not
evidence that either editor enforces it at commit. Two broader
controls also fail before this prototype: `auto_import_limit_applies_after_checked_selection_and_is_retriggerable`
assumes `fu` cannot match `RangeFull`; `invalid_write_indexes_preserve_target_context_and_projected_members`
loses `Cell<T>` context after an invalid boolean index. Track at import
ranking tests and Sema index recovery respectively, not as postfix fixes.

**Acceptance if authorized:**

1. First prove the selected route at `.if` only. A shared action would
   need new evidence that both menus are reachable and known save, batch
   and `first`/`ifSingle` paths cannot silently apply it. A dedicated
   command must be independent of those paths. Stop on unintended automatic
   application, stale overwrite, partial write or missing entry point; do
   not hide a reproduced loss behind a general client-risk disclaimer.
2. At LSP27 test a complete keyword at a point versus partial, selection,
   comment and bad recovery. Contrast `pred(1).if` with `pred(false).if`
   for `pred(i32) -> bool`, a dangling `else`, and disagreeing nested call
   targets. Hold responses while typing `ready.if` →
   `ready.ifx` and `ifx.if` → `ifx.ifx`; add `s.val` → `s.valu` and
   `v.iter().for` → `v.iter().for_` at their owners. Use an eligible
   statement, competing real members, empty and populated dot lists. Check
   ordinary acceptance and absence of rewrite items, not just fresh ranking.
3. Before publication and any resolve, reject changed text, same-text version
   advance, same-version reopen, alternate URI, dependency-only invalidation,
   owner change, tampering and cancellation. Separately delay delivery and
   dispatch across an interior insertion, a trailing character, reopen and
   focus, selection or multi-cursor changes. Record applied bytes or refusal,
   not just the version sent. For a command test model replacement, language
   switch away and back, restart and a write racing dispatch; no retry or
   fallback. Distinguish pre-dispatch cancellation from host write checks.
4. Apply plain text to original bytes and check CRLF, indentation, Unicode,
   untouched comments and terminators. Compare name targets, effect counts,
   traps and diagnostics with handwritten output. For client-side selection,
   undo and menu questions use the [host budget](#reproduce-and-challenge-findings)
   only if offline tests cannot answer them. Compare finishing a short and
   a long condition with a prefix template, including moving into the body.
   At LSP29 count replacing `_`, completing the `for_each` callback instead,
   or moving into `.match` and requesting arms separately. No speed or UX
   claim from generated text alone. Reuse transaction evidence across
   operations. No expansion without approval, independent re-review and
   the chosen client contract; a single-host probe cannot pass parity.

#### Editing checkpoints

**LSP26.** Generic lists share physical argument slots with calls, not call
inference. The IDE projects declaration binders and docs from checked targets.
Signature requests now revalidate read-only owners and negotiate UTF-16 label
ranges. Independent review reproduced a missing grouped generic callee and
false agreement on callable units with distinct physical providers. After
repair, stdio replay passed both reproducers, including unfinished delimiters,
owner removal and transition into the value list. Library and protocol checks
sample recovery, split namespaces, aliases and dependency-only edits. No
client launch or package update; exhaustive matrices remain in CI.

**LSP29 (explicit action only).** The [arm action](lsp-architecture-design.md#explicit-match-arm-completion)
uses current coverage and the trait stub's checked Core placeholder. A
nested empty match initially admitted an enclosing E0301 as well. Independent
stdio re-review confirmed that the caret now owns only the inner list, even
when both placeholder spellings are blocked. The outer diagnostic remains
selectable at its own site. In-memory tests covered application, identity,
version rejection, partial coverage, comments and a 512-variant enum. The
postfix-to-action sequence must wait for a viable trigger.

**LSP30.** Extraction requires an exact selection and a proven first operand
in a named function or method root block. In stdio, extract `price * count`
from `return price * count + fee;` between a print before the expression
and one after the call. VM and eager JIT returned 42 for `(6, 7, 0)` and
trapped on overflow for `(2147483647, 2, 1)` after only the first print,
both before and after applying the actual versioned edits. Protocol controls
reject changed URIs, epochs, owners and versions. Review caught non-ASCII
trivia before an attached comment and repeated implementation searches.
Use lexical trivia. Prove intrinsic exclusivity once per distinct receiver
and applied interface in a request; retain per-node evidence. Re-review:
Windows x64, Intel 24 logical CPUs, Rust 1.101, default dev build, features
and parallelism, warm stdio resolve median of seven for 4,180 multiplications
with 800 each of `Mul<Ti> for i32` and `Mul<i32> for Ti`: 98.34 ms before,
4.89 ms after (4.64 ms without the cross implementations). Not build time
or an editor latency claim.

**LSP31.** Inline a simple immutable local at its sole resolved read in
the next statement or tail. The LSP30 example round-tripped byte for byte
through stdio. VM and eager JIT preserved both output sequences, result and
trap. Independent review confirmed `(-n)` stays a separate expression after
a block at `n = -2147483647` and still overflows at `i32::MIN`; extra uses
in index places, captures and interpolation prevent the edit. Cross-owner
scalar disagreements and stale resolve requests were rejected. Local
checks sampled these distinct boundaries, not the full CI matrix.

| Phase | Deliverable | Required distinguishing controls |
| --- | --- | --- |
| LSP26 | Generic signature help independent of rewrites | `Result`, reordered alias, applied path → call, missing slot/close, comparison, associated binding, label-offset negotiation, stale dependency and owner disagreement. No trigger-only commit. |
| LSP27 | Blocked: original receiver selection and one `.if` gesture | [Client gate](#postfix-client-gate), partial versus keyword recovery, competing field, unrelated suffix, `.await`, literal source, CRLF and effect counter. |
| LSP28 | `.val`, `.var`, `.return` | Parenthesized operand versus binary subexpression, terminator ownership, shadow-free default, nearest callable, refusal across a later statement. |
| LSP29 | `.for`, `.match` and explicit arm completion with checked `todo()` | Direct `v.for` on `Vec<i32>` without `.iter()`, ordinary `for_each` still selectable from the dot list and after `.for`; decline open `Vec<T>`, dynamic dispatch and iterator alone; unit variant in scope; empty-arm caret and E0301 routes, hidden paths and applied owner disagreement. Check work on unrelated dot requests and a large enum. |
| LSP30 | Extract a variable, versioned selection only | Checked primitive product, overflow order and scope; reject short circuits, later arguments, captures, places and contextual inference. |
| LSP31 | Inline one local use | Extract/inline round trip plus independent precedence, joined statement boundaries, contextual float inference, duplicated effects, interpolation, altered URI, stale version, reopen and conflicting-owner cases. |

No empty framework phase. Generic help can land separately; local assists
reuse the expression site, not the postfix renderer. **Function extraction
is gated on approval of the observable call boundary**, not included in
LSP31. Multiline postfix, arbitrary templates, extraction of statement
regions and multi-use inlining are outside this proposal.

For each approved checkpoint start with an independent expected result,
apply the actual negotiated edit to original bytes, fill any stops, re-query
new and untouched identities and compare diagnostics with hand-written
source. For changes to evaluation, also run selected value, trap and effect
controls; successful type checking alone is insufficient. Keep the
[host budget](#reproduce-and-challenge-findings), cancellation, current
owner/epoch/version rejection and no partial edits. Check ordinary warm
requests for repeated analysis; record work counts before making speed
claims. Require independent adversarial review and replay of fixes before
one commit per checkpoint. No editor launch by default, no package refresh.

### Editor experience audit

The [baseline audit](architecture-audit/editor-experience.md) records the
original package observations and controls. LSP19–LSP25 implemented the
[editing invariants](lsp-architecture-design.md#8-editing-invariants-and-regression-controls)
in the checkout. Each checkpoint had independent adversarial review and
follow-up on the findings. This is not a release, host sign-off or a clean
workspace validation result. Generic signature help remains separate from
type argument insertion. See [remaining work](#toolchain-distribution-and-modes)
for larger refactors and postfix rewrites.

#### Incomplete pattern field recovery

With `Flags { ac, .. }` the field completion can preserve a constructor
collision by inserting `active: _`. Without the comma (`Flags { ac .. }`),
recovery can classify the cursor as an expression. Revisit parser recovery
and cursor classification together; do not guess a binding from spelling.

#### Module definition navigation

The installed server returned the `mod helper;` header itself and no location
for `helper` in `crate::helper::answer()`. [Definition navigation](lsp-architecture-design.md#navigation-and-trait-fixes)
now projects the checked module binding or namespace to its source. Headless
stdio replay reached `helper.kgr` from both names and the exact `answer`
range from the function. Focused tests cover live overlays, nested `mod.kgr`,
inline headers, alias navigation after file rename, and missing or ambiguous
children. No GUI or full CI matrix. This does not change path resolution
or the set of prefixes with semantic evidence.

#### Initial member completion before a call

The installed baseline returned plain `for_each` at `v.iter().¦` before
`println(...);` but `for_each($1)$0` after typing `f`. Clients could filter
that first complete list without asking again. For a standalone call with
a separated, untouched field name, the checkout no longer borrows that
name's callee role. This also treats `x.¦ /* gap */ work();` as an insertion;
adjacent names, grouped callees, nested arguments and places keep their
roles. This does not authorize wider postfix edits across a statement.

The protocol regression applies dot-trigger and `.for` edits, fills the
callback and checks both bindings. Independent review exposed adjacent
`.await` and grouped-call regressions in the first fix; both reproduced
and passed after narrowing. Headless debug stdio verified initial edits
through `for_each` with and without a following call, existing parentheses,
plain clients and disabled callable snippets. No editor or package refresh.
The follow-up [protocol test](../crates/kagari-analyzer/src/tests/protocol_actions/completion.rs)
checks the exact implementation name range and URI for `worker.build()`
rather than a hard-coded trait line. The [navigation contract](lsp-architecture-design.md#navigation-and-trait-fixes)
was already correct. Generic and dynamic dispatch, references and hierarchy
retain their existing coverage.

#### Implementation evidence

Local implementation evidence (focused checks, no GUI; exhaustive coverage
and other platforms remain CI-only). Strict workspace Clippy on Rust 1.101
is blocked by the pre-existing `unnecessary_lazy_evaluations` in
`kagari-sema/src/program.rs:529` (`inherited.map_or_else`). Track this
separately from LSP behavior; do not treat scoped checks as a strict pass.

- **LSP19 / F1:** Reproduced silent public capture and private access failure.
  Search the new spelling without editing it. Reference/index tests cover
  shared consumers, fallback, explicit qualification and target preservation.
  Independent review found over-refusal on `W<No, T>` and unnecessary analysis
  for resolved calls. After correction the bounded controls pass and the
  cold qualified-call probe demands zero of eight modules instead of eight;
  re-review found no remaining F1 blocker. Format and structure passed.
- **LSP20 / G1:** Worker-proven entry bindings and lifetime-checked edits.
  Windows controls covered parent aliases, distinct entries, replacements,
  shared roots, overlay `bool` versus disk `i32`, both rename capabilities
  and close/reopen. Independent acquisition and publication reviews exposed
  partial consumer edits, alternate module layouts, stranded children,
  failed-parent routing and Unicode over-routing. Fixed and exercised with
  focused tests, including `Mod.kgr` and first-discovery recovery. Queries
  via a non-open spelling can return `ContentModified`; uppercase `.KGR`
  moves remain unsupported. No guarantee against unreported disk races.
- **LSP21 / A1–A3, B1:** Replaced the discarded line-based draft with
  list and operand checks. Exercised malformed field diagnostics, nested
  continuations and applied `fn`, `val`, `for` edits with CRLF and both
  negotiations. Independent stdio review caught silent `return42` binding,
  swallowed `match` conditions and recovered compound `if val` heads;
  corrected and covered by focused parser, completion and protocol tests.
- **LSP22 / D1–D3, C1–C3:** Import and member selection now check the
  negotiated edit per candidate. Independent stdio review exposed named
  downstream trait effects, variant shadowing, nested alias intersection,
  empty grouped calls, extra callback constraints, factory ranking and
  recovered block keywords. Use applied edits and definition controls, not
  just label presence. The separate Sema owner has two baseline failures:
  `cargo test -p kagari-sema --lib -- local_functions:: named_function_values`
  reproduced `path_01_local_associated_function_type_arguments_kgr` (E0203
  wording) and `path_11_local_module_generic_value_kgr` (missing E0107 and
  E0205) with unchanged LSP21 Sema. No golden updates.

  Work counts, not latency: warm in-memory protocol, Windows 11 x64 MSVC,
  i9-12900K (24 logical CPUs), Rust 1.101, optimized test profile with
  debuginfo, default features and build parallelism. For 65 public functions
  plus one private control, before/after visited 66 paths, retained 65
  routes and projected 64 → 65 signatures (one qualifying overflow). With
  12 glob facades a single owner visited 846 paths, retained 65 and again
  projected 64 → 65. Two owners retained 1,690 routes for 1,692 visits
  and 130 projections. A rejected first call among 65/66 routes per owner
  refilled 64 slots with 130/132 projections, incomplete only at 66.
  Intersecting namespace tuples reached a common two-level route and
  expanded 23 tuples and 44 edges in the 20-layer alias diamond.
- **LSP23 / G2–G3:** Retain failed and raced observations separately from
  semantic inputs. Compare possible save echoes off the main loop. Two
  independent reviews exposed missing glob and junction routes, stale
  symbol admission, lost pending checks, delayed echoes after another save
  and provisional external saves. Debug and release stdio replays confirmed
  recovery, supersession without transferring requests, and preservation
  of closed E0229 diagnostics. Deterministic protocol checks also covered
  cancellation, replacement and unaffected roots. Unix process cases await CI.
- **LSP24 / E1–E3, F2–F3, H1–H3:** Focused navigation and code-action
  checks exercised concrete versus generic calls, applied Host and script
  fields, destination binders and grouped stubs. Red-team follow-up verified
  exact member selection for same-range diagnostics, including resolve.
  In-memory language-client 9.0.1 tests cover automatic and explicit
  restart plus a late `initialized` write. Recheck its internal connection
  hooks on dependency upgrades. Native fresh/incremental Tree-sitter tests
  exercised Zed queries with missing returns and damaged interpolation,
  including a URL suffix found by independent review. Generated products
  matched regeneration. No WASM, editor-host or packaging claim.
- **LSP25 / B2–B3 and type applications:** Applied declaration, import and
  nested field snippets through the protocol and checked the resulting
  targets, including `val items: Vec<Option<i32>>`. Two reviewers exposed
  empty projection paths, invalid inherited qualification, ambiguous
  applied bounds and misplaced rest-pattern candidates. Replays verified
  empty and partial projections, including preservation of the next field
  before accepting `Item` at an existing argument list. Plain clients and
  disabled callable snippets were checked independently. Physical Tab,
  undo grouping and packaged host behavior were not exercised.

#### Establish the comparison

1. Pin both source revisions, dirty files, actual executable identities,
   editor and adapter versions, settings, client capabilities and workspace.
   Distinguish the packaged analyzer, a clean checkout build and any local
   draft. Never infer which binary ran from the checkout or PATH. Compare
   like gestures on minimal valid Rust and Kagari programs, not identical
   text. Mark source inspection, executed tests and observed host behavior
   separately for **each** language.
2. Use the local [rust-analyzer revision 7a25ec2](https://github.com/rust-lang/rust-analyzer/tree/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c)
   as a read-only reference. Map its IDE providers, server capabilities,
   handlers, client commands and tests to [Kagari queries](../crates/kagari-analyzer/src/ide.rs),
   [handlers](../crates/kagari-analyzer/src/handlers.rs) and [adapters](../editors/README.md).
   Also work backwards from Kagari's advertised capabilities and user tasks:
   a missing command, an unreachable action and a wrong result differ.
   Include working equivalents, intentional differences, Rust-only features
   and Kagari-only obligations. A missing source file is not a missing feature.
3. Use the [Kagari contracts](architecture.md#language-server-foundation)
   and [editing decisions](lsp-architecture-design.md#2-editing-decisions)
   to judge correctness. Preserve Sema ownership, original source ranges,
   package-owner agreement and Host visibility. Do not import Rust lifetime,
   macro, Cargo or borrow-checker requirements. Compare mechanisms only
   where the user task transfers.

Reference points checked in source, not a claim about a running Rust editor:

- [Context](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/context.rs#L809-L823)
  uses a marker reparse alongside the original file. Kagari uses retained
  recovered syntax. Compare what happens at ambiguous boundaries before
  proposing another parse or more token lookahead.
- [Expression snippets](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/completions/expr.rs#L362-L397)
  distinguish conditions, guards, values and statements. The [generic renderer](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/render.rs#L445-L467)
  checks type position, existing arguments, snippet support, callable
  configuration and required type parameters on types and aliases. It inserts
  `Name<$0>`. Kagari uses one stop per required type parameter instead.
- [Edit tests](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/tests.rs#L234-L269)
  apply combined edits to the original text. Compare [generic controls](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/render.rs#L2772-L2819).
  Kagari must supply applicable imports before resolve. Neither a rendered
  snippet nor an applied text diff proves the editor's selection or Tab order.

#### Reproduce and challenge findings

**Default: zero editor launches, including for acceptance.** Treat the
[editing sequences](lsp-architecture-design.md#editing-sequences) as inputs
for focused tests, not a GUI checklist. Reviewers never start Zed or VS Code.
Reuse existing evidence for unchanged behavior. Stop at the lowest layer
that can distinguish success from failure:

1. At the query owner, compare the prefix, cursor role, order, replacement
   range and intended identity. For example, a bare `Vec` edit in a field
   type already establishes the missing snippet. Do not launch either host
   to reproduce every generic spelling or every following statement.
2. In the [in-memory LSP harness](../crates/kagari-analyzer/src/tests/harness.rs),
   replay incremental edits, negotiate snippet and plain clients, inspect
   stop markers and apply primary and additional edits to the original text.
   Follow with concrete input at the expected positions and re-query the
   result. This checks the server contract, not actual editor Tab behavior.
   Keep detailed cases at their owner; sample only distinct wire behavior.
3. Use focused [adapter tests](../editors/package.json) without host runners
   for grammar, configuration and client transformations. Use a bounded
   stdio process only for real process boundaries. Share a run across related
   probes with independent documents. Do not rebuild packages or rerun
   successful suites per finding, agent or patch.

**Host exception.** Only the lead may batch a small final spot check if an
important question remains that tests and existing traces cannot answer
(e.g. nested Tab navigation, default filtering or undo grouping). Name the
question first. Use only the affected host, Zed first if either suffices.
At most one isolated session per necessary editor for the entire review and
its acceptance, not per phase. Bound the run, stop on timeout or unexpected
input, and report the blocker without retries or fallback matrices. No
installation changes, global keystrokes or user sessions. Verify starting
text and caret. When needed, use [Zed's relay](../editors/tests/zed/relay.mjs)
with an operator or [VS Code host commands](../editors/tests/vscode-host/index.cjs).
Distinguish physical keys from commands and automatic from forced selection.
Mark unobserved host behavior as such; it does not block a server finding.

Seed observations on Windows (Zed 1.33.0 and VS Code 1.151.1, packaged
analyzer with the `fn` change): accepting `val` worked in an empty body
but inserted only `val` before another binding. `Op` in a field inserted
only `Option`. In VS Code, completing a field then typing `Ve`, accepting
and entering `i32` produced `Veci32`; manually writing `Vec<i32>` cleared
the unknown-type error. `fo` before `work();` gave only `for`. Treat the
unshipped next-line heuristic separately: challenge it with `if async { true }.await {}`
inside an async function, not just new sibling statements.

For each distinct mechanism, vary one factor against a passing control.
Include a no-change case. Apply edits and check the intended target and an
unrelated neighbor, not just diagnostics. Reuse the [ordering controls](lsp-architecture-design.md#ordering-controls)
for races. Record intermittent outcomes as attempts and observations, not
causes. Use the [existing workloads](frontend-benchmarks.md) for measured
latency claims; separate editor, wire and server time. No exhaustive local
matrix. Have a different reviewer try to disprove high-impact findings using
a minimized test, alternative explanation or fresh-open replay without a GUI.

### Cross-layer audit follow-ups

The [NI01–NI06 review](architecture-audit/ni01-ni06.md) led to
[guarded call and measurement fixes](native-execution-architecture-design.md#guarded-call-review-replay).
Measure repeated offline import preparation with the next offline build study. Keep fixed Script calls
and the combined retained-body DLL test in NI09. Profile repeated array
header access and UTF-8 validation before changing storage boundaries.

The [large-project review](scale-audit/README.md) and its [cross-layer
design](scale-audit/architecture.md) supply the evidence for 04–23.
Use the [reproductions](scale-audit/evidence.md) to distinguish observed
compiler outcomes from proposed causes. The project steps above own the
work and acceptance. Chapter letters only identify findings.

The [implementation order](#implementation-order) schedules work
from these [A01–A12 findings](architecture-audit/README.md). The notes
below record the evidence and conditions for changing each owner.
[01–03](#incremental-build-follow-ups) are complete. Keep the Compact
sequence in 08 before [24](#value-layout-and-allocation).

**Existing archive controls**

- **Archive directory allocation.** [02](architecture-audit/README.md#fix-directory-growth-first)
   moved function records and both nested list readers to one [fallible
   collector](../crates/kagari-bytecode/src/wire/io.rs#L181-L201). The count
   remains available for forward references. The first successful decode
   permits reservation for up to 4,096 items. Further growth follows decoded
   items. This changes neither the format nor the set of valid counts.
   [Rust 1.92.0 Vec](https://github.com/rust-lang/rust/blob/1.92.0/library/alloc/src/vec/mod.rs#L1352-L1385)
   reports capacity and allocation failures through `try_reserve`. The codec
   translates both to `Limit("allocation")`. A temporary allocator refused
   the initial request and the next growth separately. Both returned that
   error. A failing first read requested no vector storage. Mid-list
   cancellation, a truncated directory from the independent chapter 14
   fixture and the large KAPP directories exercise the other boundaries.
   [Isolated verification](performance-baseline.md#directory-allocation-and-verification)
   found 4.60 MiB of temporary spare directory capacity at 500k. Track
   this cost separately from the process peak and persistent storage.

**Correctness constraints**

- **08 · Compact and VM storage.** Follow the [five-limit plan](native-execution-architecture-design.md#compact-verifier-storage-after-hot-reload).
   Share mixed operands and Switch offsets, bound backward scratch and
   retained Await maps, then bound VM root solving and predecessor storage
   before relaxing forward admission. Index Watch changes per word.
   Recheck the four threshold pairs and isolate the masked backward limit.
   Keep optional Watch failure separate from required verification.
- **12, 19 · Package environment.** [A11.1](#package-acceptance-and-follow-ups)
   identified two whole-projection ceilings. Step 12 replaced them with
   shared ordered defaults and an iterative walk bounded by active owners.
   Explicit caller policy, alias validity and cycle checks remain.
- **07–10 · Repeated proofs and lookups.** Start with [parameter types and verified
   field coverage](architecture-audit/README.md#smaller-changes-with-a-narrow-proof).
   Then review closure signatures, URI clipping, VM entry and task resume
   at their owners. Count work removed and compare error order. Reuse ends
   when the input, placement, authority or selected image can change.

**Measurements at the owning steps**

- **05, 07 · Compiler memory.** The [source runs](performance-baseline.md#rebinding-and-declaration-invalidation)
   report whole-process peaks. Isolate build, first call and reload lifetimes
   before assigning costs. Record peak and retained bytes for source, HIR,
   Sema, MIR point facts, Compact and Native copies. Measure offline AOT
   production separately from loading its output.
   Investigate [logical roots and pre-edit lifetimes](architecture-audit/README.md#changes-that-need-evidence-or-consumer-migration)
   first. Keep physical GC and suspension roots independent. Compare single
   and split packages before committing to a package migration.
- **06, 08–10 · Execution mode and Native preparation.** Compare VM, tiered and eager
   under equal execution coverage. Separate source work, projection, backend
   compilation, background completion and actual machine entries. Measure
   unchanged graph copies and standalone guard reuse. Keep independent
   artifact verification and fallback behavior.
   Use the [artifact-only baseline](performance-baseline.md#mixed-package-aot-memory)
   to track two distinct costs on the same KBC and DLL.
   - **Load and link peak.** Trace the last consumers of decoded bodies and
     verified flow in step 08. Test shorter per-function lifetimes and
     bounded fingerprint buffers. Verify cold bodies and preserve cancellation,
     both digest domains, malformed input rejection and atomic publication.
   - **Installed program.** Measure exact PC map compression and sparse frame
     indexes first. Identify return, fault, GC, async and fallback consumers
     before deferring interpreter preparation. Vary native entry coverage,
     verify old frames and closures after reload, then measure after release.
     Track application heap growth and retained revisions separately.
- **23 · Runtime traversal.** Count Host graph visits for identical Watch aliases
   and header reads for Buffer prefixes. Test overlapping graphs with different
   borrow permissions, holes within capacity, cancellation and collection
   before sharing decisions or processing spans.

**Scale acceptance.** Follow the [staged measurements](#scale-and-sustained-operation)
and report the first blocker for every uncompleted route. A large
source count does not replace the independent Compact and Native tests.

The [old module sweeps, whole-image successor, duplicate slot indexes
and per-request tier vector](architecture-audit/README.md#superseded-findings)
are retired findings. The [explorer](../tools/architecture-viewer/README.md#project-coverage-plan)
is paused at P2 and has no bearing on implementation acceptance.

### Runtime execution model review

**Pre-SC evidence.** The following pilot, Native migration and benchmark
results describe the former provider implementation. They are historical
controls, not the current SDK or measurements of Script collections. See the
[provider guide](native-registration.md) for current registration.

The [post-IP19 Native and Std review](runtime-architecture-review.md#8-native-runtime-and-std-after-ip19)
records the pre-pilot failures and collection costs. The
[Native provider pilot](stdlib-expansion-plan.md#native-provider-pilot)
covers scalar functions, comparator calls and JSON traversal. It also
resolves the direct Native member enum layout failure. The
[joint review](runtime-architecture-review.md#9-native-api-and-collection-storage-after-the-pilot)
identified an open generic binder mismatch. The
[Native migration](stdlib-expansion-plan.md#native-api-and-storage-follow-up)
covers registration, linked calls, bound collection storage and shared
Core and Std inventories. Use the [performance controls](stdlib-expansion-plan.md#final-native-measurements)
when evaluating further execution changes. The
[collection execution review](runtime-architecture-review.md#10-collection-execution-costs-after-the-native-migration)
traces array lowering, Vec entry cost and nested hash protocols.
The [collection execution results](stdlib-expansion-plan.md#collection-execution-work)
cover builtin subscripts, linked prefix operations, probe scans and verified
scalar callbacks. The [Native provider results](stdlib-expansion-plan.md#native-provider-boundary-review)
cover the shared safe borrow for Std and external providers, consolidated
dispatch, collision scopes and the experiment with trusted field access.
The [machine-code comparison](stdlib-expansion-plan.md#native-field-reads-in-release-machine-code)
compared field access for the former Native Vec and JSON paths.
The [Map implementation](stdlib-expansion-plan.md#p0-and-p1-implementation)
uses exact protocol proofs before argument staging and a short checked
read for eligible searches. The [remaining cost profile](stdlib-expansion-plan.md#where-the-remaining-map-time-goes)
prioritizes repeated query preparation across reads and writes, then
growth and row insertion separately from overwrite. The
[Native controls](stdlib-expansion-plan.md#generic-native-argument-and-result-preparation)
isolate generic call preparation. The
[collection experiments](stdlib-expansion-plan.md#eight-collection-prototypes-and-the-lua-target)
separate storage, argument moves, result handling and loop execution.
The [managed aHash experiment](stdlib-expansion-plan.md#ahash-in-the-managed-runtime)
found a smaller gain in full scripts than in compiled storage controls.
Keep the tagged inputs and verify seed lifetime and platform support
before changing the default.
The [Script prototypes](stdlib-expansion-plan.md#script-collections-on-existing-arrays)
provide interpreter controls for the [collection migration](#script-collections-and-concrete-native-bindings).
It supersedes the [Native-first proposal](stdlib-expansion-plan.md#collection-storage-and-execution-boundaries);
direct provider operands and compiled loops are not migration prerequisites.

The [numeric execution review](interpreter-performance-plan.md#numeric-execution-review)
is independent of the collection migration. Matched loops, sampled
execution and a checked interpreter experiment isolate the cost of
general numeric evaluation even with identical instruction counts.
The [production evaluation](interpreter-performance-plan.md#typed-numeric-execution)
covers checked scalar execution, compiler simplification and all 69
interpreter controls. Cross-type widening and container work remain separate.
The [dispatch experiments](interpreter-performance-plan.md#numeric-dispatch-experiments)
beat Lua in selected matched loops but failed two ordinary execution
guards. [Bounded numeric operands](interpreter-performance-plan.md#bounded-numeric-operands)
retain the 12-byte record. [Integer immediate operands](interpreter-performance-plan.md#integer-immediate-operands)
remove consecutive literal loads and copies while retaining checked
arithmetic. Both stages pass all 69 execution guards. Measure indexed
unsigned evaluation and integer conversion before considering grouping.

[Plain Result P0–P5](interpreter-performance-plan.md#plain-result-and-standard-propagation)
removes implicit diagnostics, lowers standard `?` directly, provides explicit
Std Backtrace and packs small scalar enums in managed slots on 64-bit targets.
P4/P5 pass both pinned 29-row comparisons against P1 and P2, with the
self-tail control close to the limit against P1. P1's separate historical
array/field regressions have not been attributed. Overall acceptance remains open.

[IP19 outgoing window consumption](interpreter-performance-plan.md#ip19-outgoing-window-consumption)
removes redundant scalar clearing at construction. Whole-window validation
and GC root retirement remain in force.

[IP18 suspension at Await](interpreter-performance-plan.md#ip18-suspension-at-await)
narrows derived masks to actual await instructions and stores parked locals once
per chain.

[IP17 normal completion](interpreter-performance-plan.md#ip17-normal-completion-in-concrete-mir)
moves divergence into concrete lowering and verified MIR. Compact uses the
verified graph for slot reuse, fusion and traps. Core index installation now
covers empty arrays of Never. Both targeted measurements passed. The default
arrays control exceeded its regression limit, with a separate CPU-pinned run
inside the limit. IP17 retains the open performance gate and its follow-up.
General Compact callable adapter and associated
output vtable support remain separate from this work.

**Local implementation with open acceptance.** [IP15 allocation-driven GC and opt-in cancellation](interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
removes non-allocation GC polling and entry/Return polls, retains the unlimited
quota zero-estimate path, and makes automatic execution cancellation opt-in.
The same work owns native return-PC publication and a minimal AOT mode bit.
Core/Std products were regenerated without a version bump or compatibility bridge.
The plan records passing focused local validation and paired interpreter timing.
Exhaustive CI coverage and native timing remain separate.

**Policy follow-up, implementation pending:** [IP15 finite Native operations](interpreter-performance-plan.md#ip15-finite-native-operations)
removes cancellation-only chunking as the affected owners migrate. Keep runaway
loop and recursion coverage, not a maximum interruption latency. The collection
migration uses the same bulk operations in both feature modes.

**IP14 local scope (2026-12-11).**
[IP14 await-only driving](interpreter-performance-plan.md#ip14--await-only-driving-in-progress)
removes transfer slicing and budgeted drive APIs across Runtime, Bytecode savepoint
facts, consumers and Playground. Ordinary loops/calls no longer park to rotate
tasks (IP15 separately changes polling); genuine pending awaits retain their roots,
leases, cleanup and reload behavior. Playground Stop/Reset replace the Worker.
The implementation, selected native/Node checks and actual Chrome Worker/UI
Stop/Reset acceptance pass locally; the existing plan records the commands and
limits. The overall site content check still fails on unrelated host-guide
metadata/links. J07 separately owns synchronous scheduler JIT; explicit
`yield_now`, shared-memory cancellation, other browsers and full CI matrices remain
outside this completed local IP14 scope. No measured speedup is claimed.

Runtime/Host/GC refactor RR00-RR06 is implemented and locally accepted. Current
contracts are transferred to the [Runtime architecture](architecture/runtime.md),
[call](architecture/runtime/calls.md) and [reload](architecture/runtime/reload.md)
walkthroughs, [execution](spec/execution.md), [memory](spec/runtime.md#gc-heap),
[embedding](spec/embedding-api.md) and [GC integration](gc-implementation-design.md#runtime-integration-map).
Completed phase ledgers/design sketches belong to Git history, not another queue.

Runtime owns exclusive services and one ManagedMemory/RootDriver execution source.
Prepared bindings/codecs consume checked facts; real scalar/managed/local/queued/
pending banks and revision/static/environment/application nodes share kagari-gc.
Compact frames own linear suffix marks, with reusable cleared source backing and
uncommon control state. Script stack space defaults to 8 MiB per execution;
Native/compiled stack protection is separate. Verified synchronous scalar self-tail
calls replace the physical frame, preserve parallel moves and fall back when a
retained body's current selected target differs. NativeTake/PanicPolicy and the
old collector/raw Value/Window/mirrored root models are removed.

Selected public application-owned payload/callback/cycle/source-free tests, actual
Native/borrow/reentry/cancellation/reload/compiled boundaries and scoped Miri pass.
The [RR05 measurements](performance-baseline.md#rr05-parked-root-admission-and-collector-characterization-macos-2026-11-14)
pass all ten frozen call and 24 root lifecycle latency gates. Complete original-
root diagnostic lifetimes pass retained/event-peak bounds and zero-net teardown.
Whole Host entry and owned conversion allocations remain visible. Standalone
active/sustained GC is characterized separately, with publication regressions and
unfrozen limits explicitly reported. These results are scoped local evidence.

Remaining owners and recovery conditions:

| Work | Owner and condition |
| --- | --- |
| Library expansion and gated collection performance follow-up | [SL01–SL04](stdlib-expansion-plan.md) own String traversal/split and additional APIs; [collection follow-ups](#collection-follow-ups) keep performance experiments separate from completed acceptance. No privileged providers or reduced replacement workloads. |
| Type/layout provenance retaining retired whole code | R13 in review.md; physical graph integration does not solve it. |
| Managed/mutual/async/general tail replacement | Runtime execution follow-up here. Requires checked lowering/verification, safe argument/result/root handoff, current-target fallback, diagnostic/cancellation behavior and measured benefit. First scalar scope is complete; broader work is not activated. |
| Native public-entry review, broader compiled operations and deoptimization/continuations | Existing deferred native API review, cranelift-expansion-plan.md and review.md native expansion gates. No new optimizing tier or native tail path is activated. |
| Enum and tuple representation | [General value layout](#general-value-layout) is active. Keep the [value struct controls](#value-struct-decision). |
| Collector performance/provider ergonomics | GC library redesign below; comparative protocol stays at crates/kagari-gc/BENCHMARKS.md. |
| Complete acceptance | Verification and open CI acceptance below: full workspace no-fail-fast and exhaustive features/backends/platforms, Windows/wasm and broader Miri/fuzz/sanitizers remain pending. Local samples do not certify them. |

Standard-library detachment and TC00 test ownership remain implemented: Runtime/SDK
start empty and Runtime has no stdlib production/dev/example dependency. Ordinary
standard-provider scenarios and allocation/Serde consumers belong to kagari-stdlib.
Single-Runtime consolidation and detached immutable Program/native preparation
remain implemented. No source analysis, second execution wrapper, collector bridge
or full standard-library reconstruction is part of the completed cutover.

The 2026-11-10 explicit scalar generation task is locally accepted; the
[scalar execution guide](architecture/runtime/scalar-execution.md) owns current
catalog/generator/region responsibilities. The three consumers and their imports
are migrated together, old catalog/consumer macros are removed, and CI checks
read-only drift. Preparation and dispatch retain specialized instructions. Local
numeric, cursor, owned-drive, source-free Native and debug/reentry evidence passes;
workspace all-target Clippy passes after removing identity casts/redundant bindings
exposed by ordinary source and updating the benchmark profile import. Four generator
tests and 20 selected Rust tests cover numeric domains/traps, cursor transitions,
owned-drive/slicing, debug reentry, source-free Native execution and the physical
instruction budget; the final numeric rerun passes. Structure, fmt, generation
consistency and diff checks pass. The
[seven-pair performance comparison](performance-baseline.md#explicit-scalar-source-generation-windows-2026-11-10)
passes all seven existing regression gates, with paired median changes from -1.75%
to +1.44%. Three exact generated-region LOC exceptions have owner evidence; no
blanket exclusion is added. Full-workspace tests/exhaustive matrices remain CI-only
and unrun locally. No VM consolidation, GC integration or scalar speedup is claimed.

The subsequent named ScalarFailure refinement replaces repeated internal error
strings with unit variants, one static diagnostic mapping and thiserror Display/
Error support. Numeric helper trap reasons and the cold RuntimeError/quarantine
boundary retain their existing behavior. Four generator tests, generation
consistency, workspace Clippy and 14 focused numeric/cursor reruns pass. The
execution loop shrinks from 3951 to 2967 effective LOC and its exact exception
ceiling is reduced to 2980. The prior performance image comparison
does not include this follow-up; no additional speedup is claimed.

A deferred bytecode specialization experiment remains here for later testing: compare canonical typed bytecode with preparation
against compiler-emitted specialized bytecode, holding final hot layout/dispatch
constant. Separate compilation, shared preparation, installation, first/warm calls
and memory; test duplicate-storage elimination separately. The source-generation
measurements do not answer this question. No compiler/bytecode change is activated,
and the experiment does not block Runtime consolidation or GC/Host work.

The typed error review identified ArithmeticError-to-string erasure, Runtime
kind/message construction and overlapping VM/SDK execution wrappers; EN01/EN02
and single-Runtime consolidation replace those mechanisms. Preserve typed numeric
leaves, use one Runtime reason/context owner, and format text at diagnostic
boundaries. The bounded sequence starts with numeric helpers and consumers, then
migrates Runtime families/context and consolidates wrappers with Runtime ownership.
The first numeric checkpoint (EN01) is locally accepted: ScalarError preserves
ArithmeticError and domain/width/shift/Unicode reasons through payload execution,
constant evaluation and checked Runtime numeric adapters. Thirty focused tests,
workspace all-target Clippy, structure, fmt, generation consistency and diff checks
pass. The scalar guide records measured error/Result layouts without a speed claim.
Retain stable categories, effect order, trace origin and Host custom errors; this
change adds no execution checks and changes no failure classification. Runtime
reason/context follow-up and comparative timing remain separate from numeric
transport; full-workspace tests/exhaustive matrices remain CI-only and unrun.

EN02 Runtime reason/context ownership is locally accepted in the same error design.
RuntimeError derives kind/code from ErrorReason, formats via Display and stores
positions/trace/task origin in optional owned context. Fixed traps, cancellation,
stale/index failures and quarantine reasons are typed; retained-task accounting
includes owned diagnostic storage. Builtin admission uses the VM RuntimeError route,
removing the obsolete builtin/reflection VM variants. Forty-nine selected tests,
workspace all-target Clippy, structure, fmt, generation consistency and diff/link
checks pass; one observer-fixture omission and feature-gated Serde API consumers
were repaired without reducing coverage. Finer cold validation details and unmeasured error-specific comparative timing
remain queued; VM/SDK/crate consolidation is implemented. The Runtime map
owns current API/data/source/memory contracts. No execution speedup or full-workspace
test claim is made.

MS00-MS05 are locally accepted with per-phase commits. Immutable Program products,
detached preparation, final current/retained call bindings and Runtime-owned exclusive
publication are implemented. The [Runtime map](architecture/runtime.md),
[call walkthrough](architecture/runtime/calls.md) and [reload walkthrough](architecture/runtime/reload.md)
own current behavior. The [bounded performance record](performance-baseline.md#shared-program-and-prepared-reload-acceptance-windows-2026-11-09) passes
all frozen memory/load/current-call gates, including a repeated timing series.
Native dependency validation now filters exact identities before contract adoption
and deduplicates exact immutable catalogs within each cold validation pass.

Focused phase/final tests, source-free and actual-Cranelift two-player lifetime
coverage, structure, fmt, workspace all-target Clippy and diff/link checks pass
locally. Full-workspace tests and exhaustive feature/backend/platform matrices
remain CI-only and were not run locally. The completed plan/phase ledger is retired
to Git history; this queue owns remaining work rather than a replacement MS plan.

Detached preparation checks/lowers once; independent Send / !Sync Runtime owners
validate their own providers/state and publish at idle synchronous boundaries.
Old closures/Futures/frames/queues retain bodies/providers/environments; their ordinary
inner calls use final links directly to current implementations. Parking clears
whole-stack function views and resume refreshes every frame. New Direct calls have
no reload-specific lock, revision test, correspondence solver or old-table lookup.
Ordinary argument/frame/root/loan/interface costs remain. Shared whole versions and
inherited static/type provenance can retain many revisions; no small fixed memory
bound or per-body reclamation is implied by the measured sharing reductions.

Remaining scope has existing owners: [R13](review.md#r13--type-and-layout-provenance-retains-retired-code)
for type/layout versus executable lifetime; the [Runtime model](architecture/runtime.md)
for implemented slots/frames/Native adapters; [native API review](#deferred-native-execution-api-boundary-review)
for ordinary public handles rather than version-specific entries; and
[native expansion gates](review.md#native-expansion-gates) for supported machine-code
operations. Collector/enum layout, independent module linking, branch merging or
skipped-base preparation, optimizing tiers and native continuations/deoptimization
remain separate. Whole-old-call-graph freezing and conservative draining are not
additional reload modes.

The [declaration/instance identity review](review.md#shared-declaration-identity-and-runtime-local-instance-identity)
records the original direction. The [current identity model](architecture.md#definition-identity-ownership)
shares declaration names without sharing Runtime object, installation or host-binding
authority. [FA01](frontend-and-identity-architecture-plan.md#fa01-checkpoint--complete-cutover-and-local-acceptance)
passed local acceptance; the full test and platform/feature matrices remain in CI.
[FA02](frontend-and-identity-architecture-plan.md#fa02-completion) completed the
HIR/compiler boundary and typed executable identity cutover with local acceptance.
[FA03](frontend-and-identity-architecture-plan.md#fa03b--crate-consolidation-renames--boundary-enforcement)
completed the shared-crate split and dependency gates. [FA04](frontend-and-identity-architecture-plan.md#fa04-completion--compact-body-storage-and-scoped-local-acceptance)
completed compact per-body HIR with scoped local acceptance. [FA05a–c](frontend-and-identity-architecture-plan.md#6-phase-fa05--unified-ty-typeflags-split-semantic-tables--kagari-sema-extraction)
is implemented: shared `Ty`, per-body semantic facts and the `kagari-sema` crate.
The active plan owns [FA05's scoped checks](frontend-and-identity-architecture-plan.md#validation-fa05).
[FA06](#fa06-semantic-views-and-in-memory-reuse) completes the unified query API
and in-memory reuse. Full matrices remain CI-only.

The 2026-11-09 post-migration repair resolves the 24 reported SDK language
failures. Executable recipes retain product-local IDs; operation/associated-output
lookup and enum equality/hash compare admitted Runtime identities. Iterator
storage lookup uses the closed native declaration while derived elements keep
their lexical scope. Selected Native calls retain prepared signatures even when
their types have no script nominal origin. These contracts belong in the
[Runtime identity model](architecture/runtime.md#program-product-installation-and-publication).
The ordering fixture additionally checks set-key deduplication and lookup across
intrinsic-produced and explicitly constructed nested enums. Existing core tests
now assert shared immutable code and distinct admitted Runtime IDs, including
foreign-handle/type rejection and reload correspondence.

Local validation covers 173 affected language scenarios, 46 selected core
type/operation/identity cases, 22 generic-reload cases and three source-free
artifact cases, reusing passing evidence and rerunning repaired failures. SDK
selection uses `cargo test -p kagari --lib --` with the callable/collection/
conversion/default/iteration/list/operator/standard trait groups and the ordering
syntax fixture; core selection uses `cargo test -p kagari-runtime --lib --` with
`frame::types`, `objects::application`, `module::dispatch`, `value_semantics`,
`native::tests::native_execution` and `execution_metadata::groups`. Generic reload
uses the SDK `runtime::tests::embedding::generic_reload` filter. The source-free
run initially lacked its ignored input fixture; after
`cargo run -p kagari --example regenerate_feature_artifact`, the
`--no-default-features --test artifact_features` filters
`source_free_shared_operator_contract`, `source_free_native_enums` and
`source_free_algorithms` pass. Structure, fmt, workspace all-target Clippy,
fixture formatting and diff checks pass. Full-workspace tests and exhaustive
matrices remain unrun CI scope; no known selected-test failure remains. This
repair does not activate the deferred frame/slot/Native API proposal.

#### Installation current-lock measurement

The user-requested [MS03 lock-removal comparison](performance-baseline.md#runtime-owned-publication-and-lock-removal-windows-2026-11-09)
measures `6cab2a83` versus its immediate successor `c2980dd0`, with identical
harness/fixtures and seven alternating pairs for 19 workloads. Ordinary calls
decrease 19.14%, matched host callbacks 15.08%, interfaces 18.26% and shared
generics 18.89%; arithmetic is effectively unchanged. All checksums and the strict
paired validator pass. This includes activation admission reuse and less mapping
cloning in the same commit; it does not isolate Mutex instructions. The report
records process ranges, unchanged Lua image sensitivity, setup/build separation
and the Windows 11/i9 environment. Earlier Windows 10/i7 migration acceptance is
a separate series. Only documentation changes remain; no further optimization or
new full CI result is claimed.

The user-authorized 2026-11-08 [current-cell Mutex measurement](performance-baseline.md#installation-current-cell-mutex-measurement-windows-2026-11-08)
is complete as a diagnostic, with no production optimization/cutover. Uncontended
state read/lock/unlock is 9.14 ns; Arc capture/drop is 16.12 ns with the lock versus
11.49 ns without it. These are tight-loop costs, not additive latency guarantees.

First compare same-layout locked and frozen-publication images, retaining Arc
clones and other admission work. Unchanged Lua changes substantially, motivating
a separate follow-up using one image with a process-selected locked/frozen mode.
Seven alternating pairs, three warmups and eleven samples per route give median
elapsed-time reductions of 2.45% for 10k ordinary calls, 4.23% for 5k matched host
callbacks and 6.35%/6.86% for interface/shared-generic rows. Arithmetic is nearly
unchanged. Preserve pair ranges, identical-image A/A controls, original experiment,
environment, reproduction source and attribution limits in the report. This does
not explain the remaining order-of-magnitude call gap or authorize snapshot caching.

The experiments assume fixed publications and do not preserve reload/close
semantics. Rust sources were restored byte-for-byte, production rebuilt, and all
original/form workload checksum checks passed. Only documentation remains changed;
links/content/whitespace and diff checks pass. No Clippy, workspace tests, contended
lock, multi-Runtime throughput, empty Native or full CI result is claimed.

#### Empty-call cost attribution

The user-authorized 2026-11-08 [empty-call attribution](performance-baseline.md#empty-call-attribution-windows-2026-11-08)
is complete as a diagnostic. Seven ordinary processes with three warmups and eleven
samples give incremental costs of 531 ns for script, 661 ns for raw Native, 638 ns
for flat CallContext and 1,977 ns for owned NativeContext, after loop subtraction.
Host entry is measured separately. Calls are zero-argument/Unit and remain present;
source preparation, building and diagnostics are excluded from ordinary timing.

Separate diagnostics use exact allocation/event counts and calibrated sampled
scopes. WPR could not enable its performance policy (0xc5585011), so no CPU-stack
sample is claimed. Replace exploratory 1/32 timing with a final full 1/31 pass to
avoid aliasing two/three-entry paths. Script preparation is about 386 ns in that
diagnostic image, including selection 155 ns and admission 198 ns; driver/region/
return are separately measured. Diagnostic perturbation and nested scopes preclude
assigning these as exact production percentages. Complete methods/limits remain
in the report; no forced residual or sum of overlapping scopes is used.

Owned conversion creates the known Rust result mapping twice: 16 requests/896 bytes
per call. Two empty root registrations add two requests/112 bytes, with additional
periodic allocation outside those construction scopes. The total is about 18.06
requests/1.05 KiB per invocation; raw/flat have no proportional allocation growth.
Review callable/type preparation versus invocation authority and frame-local versus
escaping roots in the existing Runtime refactor. This does not authorize a fix.

All 18 instrumented Runtime/VM sources were restored byte-for-byte, temporary
probe/fixtures removed, production rebuilt, and original/form checksum checks
passed. Only documentation remains changed. Sample matrices, restoration hashes,
links/content/whitespace and diff checks pass. No workspace tests, Clippy, general
Native-call/GC/reload correctness or full CI acceptance is claimed for discarded
diagnostic code; no production optimization or API migration was committed.

### Existing architecture and documentation review

The [HIR architecture and module review](review.md#hir-architecture-and-module-organization)
at `75a8b7ee` on `refactor/hir-architecture` is complete. It inventoried all source
modules and traced representative dependencies, stage/public interfaces, file
responsibilities and test owners against the final HA0-HA5 design. The bounded
protocol-budget issue, declaration attribute staging and unused public bridges no
longer remain open. The review retains shared-utility and completion test
placement findings. Broader native selection and normalization stay with Sema's
[trait-resolution review](hir-model-review.md#generic-substitution-and-trait-resolution).
These remaining findings are not activated.

The review retains the implemented checked handoff, immutable facts and temporary
body expansion, and records the primary-source comparison, bounded repair owners
and validation limits. Full-workspace and backend acceptance remain CI-only.
General solver changes remain outside this review.

The five authorized syntax/HIR contract repairs from the 2026-11-06 review
were originally implemented at `e027d2a0` on `fix/syntax-hir-review-contracts`
and are integrated into `refactor/hir-architecture` at the user's direction.
The target baseline is `4531b9f7`; its HA0-HA5 HIR migration is the review subject.
The parser rejects top-level named call type arguments while preserving associated
equalities inside types,
restores ordinary struct expressions inside delimited conditions, decides
statement termination from the completed expression and stops speculative type
lookahead at invalid type-argument boundaries. Optional HIR binding usage now
projects async-block captures from the resolver's existing facts. Lasting contracts
live in the [syntax](architecture/syntax.md#grammar-fields-and-recovered-roles) and
[HIR](architecture/hir.md#optional-source-tool-facts) architecture.

The lookahead boundary follows the separation of expression/type context and
angle-argument grammar in the
[Rust 1.90 parser](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_parse/src/parser/path.rs)
(`PathStyle`, `parse_angle_args`). Kagari retains its own `Type<T> { ... }` and
`Type<T>::member` forms rather than importing Rust's expression turbofish policy;
the same immutable parse owns probing, fields and diagnostics. No persistent cache,
AST model migration or duplicate semantic type parser is introduced.

Target-branch validation passed 37 selected tests: 16 syntax grammar/resource/
cancellation, 7 typed-field/traversal, 8 HIR callable/admission/reuse/cancellation/
trait-search, 3 lint capture and 3 formatter cases. The selected contracts cover
the five repairs and representative refactored handoff boundaries. Structure,
formatting, workspace all-target Clippy and diff checks passed. Original main-based
comparison timings remain [historical workload evidence](performance-baseline.md#independent-comparison-lookahead-2026-11-06),
not measurements of this HIR branch. The target does not contain main's fuzz crate
or dependency updates; that initial integration carries only the five review repairs.

Both P2 findings from the subsequent HA0-HA5 review are repaired. Selected-body
queries refresh the current signature context while sharing unchanged immutable
body facts; retained old results keep their original context. Whole-result reuse
compares the revision and complete signature-file set. The
[query ownership contract](architecture/hir.md#query-work-reuse-and-publication)
preserves matching source/arena/definition owners, cancellation and older-request
publication protection without rechecking or copying body tables.

HIR completion owns whether matching can continue beyond an arm. A terminating
guard on an irrefutable pattern excludes the arm value and later concrete instances;
pattern failure or a normally completing guard preserves continuation. The same
iterative completion algorithm governs type joins and the checked-body query used
by elaboration; MIR consumes the resulting arm sequence. Independent source
diagnostics remain required. The guard defect predates the migration. Lasting
rules live in [match completion](spec/syntax.md#blocks-and-statements) and the
[HIR handoff](architecture/hir.md).

Both failures were reproduced before repair. Focused validation passed 31 HIR
cache/reuse/cancellation, completion, generic-completion and checked-body admission
tests, plus 4 compiler tests for match instance budgets and terminating evaluation
prefixes. One runtime control-flow test passed through source, encoded artifacts
and JIT, including guard return, pattern failure, false guards and guard breaks
with once-only side effects. These 36 tests extend existing contract owners;
syntax/lint/format evidence above remains valid for unaffected code. Structure,
formatting, workspace all-target Clippy and diff checks passed. Cache capacity and
general flow/model migrations remain outside this repair.

Full-workspace tests and the complete feature/backend/platform matrix remain
CI-owned and unrun locally. The remaining
[syntax/HIR follow-up](review.md#syntax-and-hir-follow-ups) for ambiguous
comma-separated lookahead and SA11 remain outside these repairs.

The authorized R15 -> R11 -> R12 repairs are implemented. The
[debugger observation contract](spec/debugger.md#safe-debug-points) keeps scalar
constants on their control-flow paths; the [GC contract](spec/runtime.md#gc-heap)
owns committed backing pressure, release-driven roots and occupied-object discovery.
The unpublished native API replaces `NativePayload::units()` with fallible
`charge() -> NativeResult<HeapCharge>`; providers and configuration consumers have
been migrated without compatibility aliases. Attributed bytes are not RSS or a
quota, and the 64 KiB collection floor is policy, not a measured optimum.

Focused local validation selected optimized/unoptimized debugger behavior and
artifact round-trip, all 12 MIR-pass contract tests, committed native storage and
mutation/cleanup accounting, cross-thread/stale root leases, sparse relocation,
interface snapshot independence. Extraction-only coverage was retired in RR03. These passed, as did the
runtime `execution-diagnostics` feature check, structure, formatting, workspace
all-target Clippy and diff checks. The old loop-hoisting test was replaced with
original block/span/scope preservation while retaining forwarding/reuse assertions.
[Deterministic work counts](performance-baseline.md#root-release-and-occupied-discovery-work-counts-2026-10-20)
establish only the selected release/discovery algorithm bounds, not timing gains.

Full-workspace tests and the complete feature/backend/platform matrix remain
CI-owned and unrun locally. BO04/IP12 historical timing failures remain open;
their measured hoisted images do not validate the current constant-placement policy.
Other review findings and native/frontend expansions are not activated by these
repairs.

[The consolidated review](review.md) owns unresolved SA and R findings. SA entries
include inline AST reuse, compact module handles, HIR model cleanup, local
functions, patterns, generic interface construction and host-registration unification. Resolved definition-identity,
namespace/import/default-body/Array work is described by the current architecture,
specifications and reading guides, not retained as review tasks.

The scoped R9/R10 runtime repair is handed off to
[execution failure semantics](spec/failure-semantics.md) and the
[completion contract](spec/host-interop.md#completion-transport-foundation).
Shared ResourceState admission covers conversion, native, VM and frame exhaustion,
retaining the first termination and origin, including observer precedence.
Completion transport contains payload, waker and hook destruction; the first hook
is retained after a registry fault. Guarded retirement continues cleanup,
quarantine drains remaining owned executions, and Runtime Drop also drains
standalone retained owners. Local validation selected conversion/reentry and
observer precedence, atomic frame admission, Task business rejection, completion
transport and source-free owned-retirement contracts; those tests passed.
Structure, formatting, workspace all-target Clippy and diff checks passed.
Full-workspace tests and the complete feature/backend/platform matrix were not
run locally and remain CI-owned. This scoped handoff is not a
whole-runtime audit or performance acceptance. The
[runtime review](review.md#runtime-architecture-review) retains R13 type-only code ownership;
unrelated open findings are not activated by that runtime repair. R7 is
locally resolved by the [separate scheduling work](#program-owned-generic-instance-worklist).

[Architecture findings](review.md#architecture-findings)
R1/R2/R5/R8 were supported by source inspection at `b71e0cdd`: raw-kind
safety, prepared-JIT policy, trait-search cancellation/limits and conservative
semantic invalidation. Their current disposition belongs to the review; R7's
repeated specialization lowering is removed, with bounded measurements above.
Behavioral reproduction and performance measurement remain task-specific. Native expansion
requires checked call/root/effect contracts and actual-native conformance; LLVM
remains a separate choice.

Earlier identity measurements predate removal of semantic path projections.
Re-measure retained-prefix table-index copying and normalized metadata copying
across independent runtimes before optimization; compact IDs alone do not
establish whole-module sharing or universal speedups.

HIR model documentation is complete within its scope. The whole-crate
`cargo rustdoc -p kagari-hir --lib -- --document-private-items -D missing_docs`
audit had unsuppressed gaps in imports/namespace/solver APIs, including
`PerNamespace`, `LookupOutcome` variants and work/limit records. Complete those
docs at their owning documentation checkpoint; model examples do not establish
whole-crate missing-docs acceptance.

## Trait interfaces and comparison

The trait/interface comparison implementation is complete as of 2026-10-13.
Specifications own [supplied conversion contexts](spec/traits.md#accepted-interface-conversion-context),
[whole-trait dynamic eligibility](spec/traits.md#interface-compatibility-rules) and
[static comparison/identity rules](spec/value-semantics.md#accepted-comparison-design).
Architecture records their [proof and execution owners](architecture.md#library-identities-and-representation-boundaries).

Focused local checks cover branch contexts, dynamic admission, conditional and
explicit comparison, rejected interface identity, malformed portable contracts,
callback effects/cleanup, pinned reload and source-free loading. Full workspace
and exhaustive feature/backend acceptance remain unrun locally and belong to CI.
The completed plan and resolved findings are retained in Git history.

BI01–BI04 implement [conditional blanket trait impls](spec/traits.md#blanket-trait-implementations)
and [library conversion forwarding](spec/builtins.md#conversion-protocols). Focused local checks cover
unused header conflicts, generic caller evidence, the former installed Script check, reload, and
once-only forwarding with the declared error in a frontend-free artifact consumer. Full workspace
and exhaustive feature/backend checks remain CI-only.

Source interface impl targets, derive additions and NC migration remain outside this work. Host
registration/interop is implemented separately as described above.

## Interface type tests and downcast

The [interface downcast execution plan](interface-downcast-plan.md) records the
accepted `is::<T>() -> bool` and `downcast::<T>() -> Option<T>` direction and owns
DC01-DC04. Implementation has not started. Reuse concrete interface metadata,
checked type environments, roots and pinned versions; no Any trait is added.
The [runtime storage predecessor](#runtime-storage-redesign) is locally complete.
Refresh DC01's implementation inventory against its shared descriptions before activation.
Ordinary read-only interfaces may explicitly recover their concrete storage,
while Host access restrictions and scope-bound Host exclusions remain intact.

DC01 closes intrinsic/member resolution, target eligibility and cross-version
recovery/call provenance before implementation. Later phases own source-independent
contracts/runtime execution, source/tooling integration and focused boundary
acceptance. Arbitrary trait queries, extensions to generic construction, NC, broader
reload redesign and native interface expansion remain separate. Recording this
plan does not activate those tracks or imply executable downcast support.

## Standard trait bounds

SA24's implementation is complete within its bounded scope as of 2026-10-17.
[Operation-specific bounds](spec/traits.md#operation-specific-bounds) and
[native declarations](spec/standard-declarations.md#explicit-registration) own the
language/registration contracts; [architecture](architecture.md#library-identities-and-representation-boundaries)
owns nominal bound storage and checked adapter identities. Special standard
constraints and their wire wrappers are removed without compatibility aliases.

Focused local evidence covers ordinary/custom and shared primitive operations,
bound/unbound associated outputs, malformed proofs/callables, canonical portable
records, native declaration installation, recovery, checked numeric traps/effects,
root cleanup, pinned reload and six-operator artifact execution in a build without
the source feature. Representative existing arithmetic tests require actual native
execution, not fallback. Full workspace tests and the complete feature/backend/
platform matrix remain unrun locally and CI-owned.

Method authoring is implemented through
[module-owned registration](native-registration.md#closed-declarations-and-typed-calls).
SA23 scalar cleanup, Script collection performance and
broader native-backend work remain separate. No performance improvement or
completion of those tracks is implied.

## Default and struct update

Ordinary core-library [Default](spec/builtins.md#default-construction),
[contextual static factories](spec/traits.md#contextual-static-factories) and
[struct update expressions](spec/syntax.md#struct-update-expressions) are implemented.
[Value semantics](spec/value-semantics.md#struct-update-construction) owns evaluation
order, fresh outer identity and shared members; the [HIR guide](architecture/hir.md#struct-update-facts)
owns base/omitted-field facts. The completed plan is retired; Git history owns its
phase decisions and local validation ledger.

Focused local checks passed for registration/prelude, the finite scalar/String/Vec/
Option implementation inventory, generic/contextual calls, nominal/generic/access
rejection, recovery/navigation/reuse, source/editor syntax, effects/traps/cancellation,
GC cleanup, retained generic Default calls after reload and source-free artifact
execution. Scalar fixture entries still require actual native execution; new object
and library cases may fall back before entry and do not claim native expansion.
Structure, formatting, workspace all-target Clippy and diff checks passed. Full
workspace and complete feature/backend/platform/editor inventory remain CI-owned.

Updated Zed WASM loading/rendering remains unverified: the fixed official SDK 34
Windows archive failed to download twice with curl 56 connection errors. Native
parser/capture/incremental tests and staging passed, but are not host rendering
evidence. Retry the [existing pinned build/host workflow](../editors/README.md#syntax-change-workflow)
when SDK acquisition is available; do not substitute SDK 29 or infer host acceptance.

Deriving Default, automatic enum selection, field declaration initializers,
host/view update, new native instructions and broader standard Default implementations
remain separate. Default is not a language protocol or special runtime constructor.

Two bounded investigation probes need separate triage, not silent feature expansion.
On the DF04 working tree, a direct closure call with projected parameter
`<Tag as Pick>::Item = Cell<i32>` rejected a concrete Cell<i32> argument with
ArgumentTypeMismatch; the checked Fn::call path passed. HIR's direct function-value
argument normalization is the follow-up owner; independence from update syntax was
inferred from that path, not established on a historical baseline. A generic identity
closure in `duplicate<T>(base: Cell<T>) -> Cell<T>` also reached MIR InvalidGraph
with no update expression; unused generic associated-type declarations remained in
the reproduction. Compiler generic-closure/environment lowering and whole-program
MIR graph validation own initial triage. Neither introduction revision nor precise
root cause was isolated; ordinary generic update functions passed.

## Review follow-up order

The following is the proposed default order for the unresolved [SA review](review.md)
work, chosen to reduce replacement of newly implemented models. It does not
activate implementation, settle open language/API choices or combine unrelated
findings into one migration. Explicitly grouped scopes below share one plan; each
activated task retains a finite scope and focused gates. Default/struct update is
implemented [above](#default-and-struct-update); the table below retains the default
order for the other queued findings.
SA21 registration/interop is implemented as described above. Struct-pattern rest
and ordinary destructuring declarations are implemented; their current contracts
live in [syntax](spec/syntax.md#blocks-and-statements),
[patterns](spec/syntax.md#patterns) and the
[HIR guide](architecture/hir.md#pattern-based-declarations).
Focused local grammar, typing, execution, capture/tooling, lifecycle cleanup and
source-free artifact checks passed. Complete feature/backend/platform acceptance
remains pending CI; the other entries below remain queued.

Ordinary collection-interface ownership is implemented. Current contracts live in
[collection semantics](spec/collection-access.md), [value semantics](spec/value-semantics.md)
and [architecture](architecture.md#library-identities-and-representation-boundaries).
Trait markers and receiver comparison forwarding are removed. Explicit stdlib
content protocols/helpers and checked interface methods are validated by focused
source, artifact and reload tests.
Exhaustive workspace and feature/backend validation remain CI-owned; local focused
results do not claim those unrun checks. The queued items below are not activated
by completion of the collection-interface work.

SA22 generic interface construction is implemented through static and shared
execution. [Trait conversion](spec/traits.md#current-interface-conversion-boundary)
owns language behavior; [interface dispatch](architecture.md#interface-dispatch),
[bytecode](spec/bytecode.md) and [artifacts](spec/artifacts.md) own proof, generation
and source-free admission contracts. Methodless traits, parent and associated
bounds, generic implementation dependencies, imported helpers, retained closures
and supported host receivers use exact checked evidence without runtime impl search.

The follow-up to [CI run 39587942382](https://github.com/kagari-lang/kagari/actions/runs/39587942382)
composes symbolic tuple construction capabilities and preserves their shared adapter
bodies. Focused coverage includes nested tuple boxing, caller-owned types in imported
helpers, source-free rejection of missing/forged tuple evidence, and retained versus
evicted witness environments. The complete matrix still requires a new CI run.

Focused local coverage includes forged capabilities/instructions, default and
override execution, old-provider/new-caller applications, forced GC, synchronous
host reentry and trap/depth/cancellation cleanup. Canonical artifact emission and
one build without default features passed; existing actual-native scalar and
explicit fallback assertions remain intact. Workspace all-target Clippy, structure,
formatting and diff checks passed. Full workspace tests and the exhaustive
feature/backend/platform matrix remain pending CI; new native conversion support
is not claimed. The completed BI01-BI06 plan is retired; Git history owns its ledger.

Blanket interface self-conformance, broader associated-type solving and the other
review tracks remain separate. SA11 is still deferred by user instruction.

| Order | Review scope | Reason for placement |
| --- | --- | --- |
| Deferred | [SA11](review.md#sa11-hir-declarations-and-adt-members-carry-container-derived-identities): declaration identity review | Deferred by the user. Any later review must preserve the implemented function ownership model; field removal remains undecided. |

SA9 context-owned module handles are implemented. The
[identity architecture](architecture.md#definition-identity-ownership) and
[HIR guide](architecture/hir.md) own module-root scope, retained catalogs and
file/revision/arena checks. Focused identity/import/cache/publication, source-program,
canonical-output, source-free export and pinned-dependency reload cases pass,
as do structure, formatting, workspace all-target Clippy and diff checks.
The [matched graph measurements](performance-baseline.md#context-owned-module-graph-handles-2026-10-21)
include initial registration, publication, retained graphs and table growth;
their reductions apply only to that bounded graph workload. Full-workspace tests
and the complete backend/feature/platform matrix remain pending CI acceptance.
The completed MH01-MH05 plan is retired; Git history owns its phase ledger.

SA1 inline AST reuse is implemented. Physical text, line indexing and parse storage
are shared; logical modules retain separate identities/arenas and owned syntax
views. The [HIR query contract](architecture/hir.md#query-work-reuse-and-publication)
and [syntax guide](architecture/syntax.md) own recovery, diagnostic projections,
physical error gates and snapshot retention. Focused source/HIR/lint/compiler/SDK
checks, structure, formatting, workspace all-target Clippy and diff checks pass.
The [matched declaration measurements](performance-baseline.md#inline-module-ast-reuse-2026-10-21)
record allocation reductions and the unchanged nested-query timing limitation;
these do not establish end-to-end compile latency or finer cache invalidation.
Complete workspace and backend/feature/platform acceptance remain pending CI.
The completed IA01-IA05 plan is retired; Git history owns its ledger.
SA14 named local functions are implemented. The
[language contract](spec/syntax.md#blocks-and-statements) and
[HIR ownership model](architecture/hir.md#named-local-function-ownership) own
noncapturing block scope, forward references/recursion, independent generics,
function values and async behavior. Source-free artifact, imported default-body,
query/navigation/lint/formatting and retained-generation lifecycle cases pass.
Focused checks cover traps, stack exhaustion, cancellation and GC cleanup;
structure, formatting, workspace all-target Clippy and diff checks pass.
Complete workspace and backend/feature/platform acceptance remain pending CI.
The LF01-LF06 plan is retired; Git history owns the phase ledger. SA11 remains
deferred and unstarted. FA06 keys cached local function facts by their enclosing
body's structural fingerprint so edits to a sibling signature cannot leave them
stale.

**Open syntax gap: block-local `struct` declarations.** A helper type used by
only one function still needs a module-level declaration. Block-local structs
remain a separate follow-up to [named local functions](spec/syntax.md#blocks-and-statements);
name visibility and type identity for such declarations are not yet specified.

Structured import paths (SA15) are implemented. The
[HIR guide](architecture/hir.md#structured-import-paths-and-source-sites) and model
rustdoc own written segments, normalized lookup boundaries and physical prefix-site
contracts. Focused import/recovery/visibility/publication, navigation/cache/snapshot,
native declaration and compiler source-free export checks passed, as did required
local code-quality checks. Complete feature/backend/platform acceptance remains
CI-owned; no speed or memory improvement is claimed. The completed SA15 plan is
retired and Git history owns its phase ledger.

Important ordering constraints and limits:

- SA11 must preserve the implemented local-function reservation/finalization,
  record origins and separate body ownership when reviewing self IDs.
- Inline syntax views preserve written import segments and physical source
  identities. Module handles do not replace either of those inputs.
- SA21 consumes ordinary trait declarations and checked interface operations.
  Collection readonly views and Rust host borrow capabilities remain distinct
  contracts; the removed trait marker must not be recreated by host adaptation.
- Frontend pattern/local-function work need not wait for the complete host track.
  Checked host initializers preserve their access contract; any future direct
  host/view destructuring requires an explicit scope decision and checked field
  projections rather than resolving/extracting patterns again in a backend.
- [Script collections](#script-collections-and-concrete-native-bindings) use
  ordinary interfaces and typed Alloc buffers. They do not depend on
  persistent borrowed returns, host facade expansion or call-cost work.
- SA21's retained [Host interop contract](spec/host-interop.md) owns Opaque receiver
  loans, checked Host roots/paths and explicit host method/trait registration. The
  bounded root/typed-call cost follow-up remains queued at
  [SA21](review.md#call-boundary-cost-follow-up). 9G does not add borrowed returns
  or replace the removed script reference views.
- [Focused validation policy](../AGENTS.md#verification-and-tooling) applies
  throughout: reuse already implemented preparation. Coordinate any further
  preparation changes with the existing [test preparation task](test-preparation-plan.md),
  not a second implementation.
  Measure its finite changed scope after the relevant owners stabilize; do not
  postpone acceptance until every queued review feature is implemented or promise
  unmeasured speedups.

## Dependency and codec refresh before 04

[RustSec RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141.html)
records the end of bincode maintenance. The baseline is 1.3.3. The
[Compact file contract](spec/bytecode/encoding.md) already has independent
readers and writers. Preserve KBCE, KBC2, KAPP, the ABI and existing format
identifiers. A storage change can still affect symbols inside otherwise
identical programs. For example, a different integer encoding of the same
definition must not rename a generated function.

**D01** refreshed the workspace lock within the existing compatible ranges
using [Cargo update](https://doc.rust-lang.org/cargo/commands/cargo-update.html).
It includes Cranelift 0.137.5, Serde 1.0.230, blake3 1.8.9 and clap 4.6.10.
The locked SDK JIT native-entry test passed before storage changes.

**D02–D04** established the [key and storage contract](architecture.md#canonical-keys-and-stored-records).
Sema already depended on Postcard. Its private
checked-body cache keeps the slice-only configuration. Base, Types and HIR
production graphs stay free of the codec.

| Owner | Result |
| --- | --- |
| Exec, MIR and compiler | Stream canonical keys to digests. Materialize keys for actual comparisons, names and library declaration evidence. Preserve signed-zero bits, reference ordering and instruction tags. |
| Compiler and SDK | Use Postcard for library headers and module identities, local checked bodies and KHST. The compiler fingerprint invalidates stale tool products. Rebuild unit pairs and re-export Host declarations. |
| Registered providers | One ordered projection serves semantic fingerprints and transfer. Export checks dictionary expansion and validation on actual records. Import also checks payload integrity, canonical encoding and trailing bytes. No extra registration authority. |
| Bundled installers and native admission | Regenerate the offline registrar. Only `core.map` changed. The KGAO reader consumes the fixed-width body table directly after checking its exact extent. Keep the deployment, image and program checks. |

The [rustc incremental compilation guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
describes stable identities across sessions. Kagari already projects
portable definition references, so reuse those records instead of importing
rustc query machinery. [Postcard's stable wire grammar](https://postcard.jamesmunns.com/wire-format)
uses variable integers and explicit Serde structure. Its
[slice API](https://docs.rs/postcard/1.2.0/postcard/fn.take_from_bytes.html)
returns a remainder. Only the framing owner knows whether it starts another
record or constitutes trailing data. No general codec registry, archive
borrow model or independent execution trust is introduced.

### D05 local measurements

Windows x64, i9-12900K (24 logical processors), 63.7 GiB RAM, rustc
1.100.1 MSVC. Build `kg` with `cargo build --locked --release -p kagari-cli --bin kg`
and default features and parallelism. Use the same six-archetype inputs from
`uv run python scripts/mega_scale.py --generate-only --mode mixed --steps 100k 250k 500k`.
For each size use `kg build --manifest-path <project>/Kagari.toml --offline --incremental --target-dir <fresh>`
twice, dev script profile, default jobs. Cold means an empty product
directory. Warm is the next unchanged process. OS caches were not flushed.
The process wall clock and Windows peak working set exclude Rust compilation.
The comparison includes both the compatible dependency refresh and migration.

The table uses the final paired run, new then old at each size, with
results displayed old → new. The old binary was built at `47efafaea`.
The source counts include the three manifest lines. Sizes compare one
emitted KBC and the actual `sessions.bin`, excluding duplicate cache
copies and claim files.

| Mixed LOC | Cold seconds | Warm seconds | Cold peak MiB | Warm peak MiB | KBC bytes | Session bytes |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 97,490 | 8.981 → 9.038 | 0.342 → 0.342 | 534.29 → 534.20 | 102.04 → 101.66 | 2,892,769 | 116,587 → 113,017 |
| 247,708 | 24.560 → 24.344 | 0.751 → 0.765 | 1,260.08 → 1,261.16 | 223.25 → 222.55 | 7,277,372 | 288,971 → 280,001 |
| 494,852 | 53.190 → 53.525 | 1.427 → 1.400 | 2,479.05 → 2,478.56 | 423.37 → 423.99 | 14,467,682 | 575,193 → 557,590 |

All three KBC products matched byte for byte. The release CLI changed
from 23,302,656 to 23,217,152 bytes. Sessions shrank about 3.1%.
An earlier old-first run before the last Host export cleanup recorded
cold seconds of 9.772 → 9.702, 25.223 → 24.517 and 66.327 → 53.548.
Its warm seconds were 0.357 → 0.348, 0.922 → 0.732 and 1.551 → 1.412.
The old binary alone varies across runs. These samples do not isolate
a compiler speedup. Peak working set barely changed. Step 04 still
needs phase-level attribution, multi-package and edit workloads.

**KHST isolation.** Compare release SDK builds with default features at
D01 and after D05. Register 1,000 distinct `game::score_{i}` callbacks
`(i32) -> i32` returning `x + 1` in one module. Measure `HostContract::to_bytes`
and `from_bytes` separately on the same registration, excluding setup.
Alternate old and new three times. Each run discards one warm-up batch,
then takes the median of 11 batches of five calls. Median of the three
medians, checking the decoded fingerprint on every call, follows.

| Metric | D01 | D05 | Change |
| --- | ---: | ---: | ---: |
| Contract bytes | 146,974 | 50,494 | −65.6% |
| Export | 4.741 ms | 2.981 ms | −37.1% |
| Import | 3.215 ms | 3.346 ms | +4.1% |

The semantic fingerprint matched byte for byte. The first migration still
reconstructed the just-written projection during export. Checking the
bounded declarations directly removed that work. Import still compares
canonical transfer bytes while deriving an independent semantic key.
The observed import cost increased by 0.131 ms per 1,000 declarations.
This isolated registration case does not measure execution or reload speed.

**Local acceptance.** The combined SDK, CLI and compiler test invocation
initially failed three compiler fixtures with `MissingNativeEvidence` for
`std.log`. The analyzer enabled extra authored documents through Cargo
feature unification. Compiler tests now select the installed profile and
reran successfully with and without I/O. The boundary check now recognizes
the dependency-free Std inventory and Sema's existing cache. Formatting,
workspace Clippy with warnings denied, structure, diff, dependency graphs
and full bundled image verification passed. Focused tests cover identity,
count and truncation failures, positional keys, executable admission,
Host import and export, source-free library reuse, checked-body reuse and
reload. Full workspace, feature and platform matrices remain CI-only.

## Dependency maintenance

The user-requested compiler-warning cleanup is limited to emitted warnings, not a dependency audit.
The SDK's blake3 build dependency is required for AOT fingerprints; Cargo activates same-named normal
and build dependencies together, so source-only builds also enable it. Build helpers now compile
whenever that dependency is enabled and execute fingerprint generation only when
`CARGO_FEATURE_AOT_LOAD` is present. This removes the conditional unused-dependency warning without
suppressing diagnostics, deleting the AOT hasher or changing dependency activation. Default SDK,
AOT-load-only and featureless library checks plus workspace all-target Clippy pass without that
warning. Structure, formatting and diff checks pass; no runtime tests or exhaustive matrices are
required or claimed for this build-script-only change. Affected unpublished AOT build fingerprints
change with their tracked build-script input; old products are disposable, with no ABI bump.

The 2026-10-13 refresh selects Cranelift 0.136.2, Rowan 0.17.0, mlua 0.12.2,
SmallVec 1.16.3 and Serde 1.0.229, with their resolved transitive updates.
Cranelift emission supplies the module target configuration at finalization, uses
`MemFlagsData` with the same empty flags, and explicitly sign-extends comparison
immediates to preserve checked i32 bounds. No runtime ABI or artifact version changes.
The benchmark retains `lua54,vendored`; historical performance results retain their
original dependencies and do not establish performance of the refreshed toolchain.

The [D01–D05 refresh](#dependency-and-codec-refresh-before-04) covers the remaining storage dependency.
The structure checker updates the Rust grammar to 0.24.2 but retains
Python binding 0.25.2: 0.26.0 crashes the full scan on Windows. The
[checker guide](structure-checks.md#dependency-upgrade-constraint) records the
reproduction and the conditions for retrying that upgrade.

Local validation selects backend execution/overflow/lifetime tests, SDK artifact
and native preparation contracts, parser interpolation/recovery/limits, and the
Lua benchmark's empty/single-element cases. These cover the changed dependency
boundaries without running the full workspace or performance matrix. All 36 selected
Rust tests and 43 checker regressions passed; the full structural scan reported
zero findings. Backend-scoped Clippy (`--lib --no-deps -- -D warnings`), workspace
formatting and diff checks also passed. A user-requested workspace/all-targets
Clippy follow-up removed 44 redundant DefinitionId clones in HIR tests and test
helpers, with field shorthand cleanup. `cargo clippy --workspace --all-targets --
-D warnings` now passes; test assertions and production behavior are unchanged.
Exhaustive feature/backend/platform acceptance remains pending CI; no performance
improvement is claimed.

## Verification and open CI acceptance

Subsequent user-directed stdlib pause, 2026-11-14: keep all workspace membership
and dependencies unchanged and comment out the known blocked consumer tests.
No feature gate, alternate runner or active/ignored fixture split is introduced.
This pauses the 272 known failures plus 124 previously passing fixture cases
that share those discovery groups (122 SDK and two HIR); the single Lua boundary
test also pauses its passing scalar subworkloads. Runtime's test harness and
production code are untouched. SDK/HIR/compiler retain 526/562/248 listed cases;
all 16 independently repaired SDK regressions remain registered, allowing for
rstest case renumbering. Stdlib's own targets remained active and the audit
excluded them with `--exclude kagari-stdlib`. Commented tests were absent, not
reported as passing or ignored. See the later
[consumer restoration](#library-owned-native-collections) for current scope.

The four affected consumer test targets build. Selected retained SDK, HIR UI and
compiler pass regressions report 11/74/13 passing tests, respectively; this is not
a full sweep. Structure, changed-file formatting and diff checks pass. The earlier
unrelated workspace fmt/Clippy blockers below remain outstanding.

The user-authorized 2026-11-14 Windows audit ran
`cargo test --workspace --exclude kagari-stdlib --no-fail-fast` with default
workspace features, preserving ordinary ignored tests. Excluding the package's
own targets does not remove its use as a dependency. All targets built; seven
targets reported 330 test failures. The repair resolves 58 original failures:
39 Runtime, 16 SDK and one each in compiler, Cranelift and web. The
[reload walkthrough](architecture/runtime/reload.md#exact-old-bodies-current-ordinary-calls)
owns the corrected retained-origin and associated-output identity rules. Host
field codecs retain their descriptor's revision lease; DTO decoding uses the
checked target layout. Root-entry observer attachment includes custom observers
without interfering with synchronous reentry. Lifecycle assertions now distinguish
actual source retirement, deferred root-release service and collector faults.

Post-repair `cargo test -p kagari -p kagari-runtime --lib --no-fail-fast` reports
Runtime **656 passed, 0 failed, 2 ignored** and SDK **648 passed, 192 failed**,
with no newly failing SDK names. Compiler's 13 pass-owner tests, all 20 Cranelift
and all 10 web tests pass. Exact-name reruns of the original compiler/HIR/benchmark
failures left 14/65/1 failures respectively. At that checkpoint, those and 191
SDK failures were blocked by missing concrete providers, and one SDK witness
conflated fixed arrays with resizable storage. That was 272 failures outside
the Runtime repair, not a current workspace result; see the later
[consumer restoration](#library-owned-native-collections).
Tests remain enabled; no missing provider is replaced with a reduced workload.
The directly affected SDK integration targets `artifact_features`, `async_execution`
and `async_facade` pass all 45 tests, including decoded artifacts, actual Cranelift,
Host interfaces and async driver/retirement boundaries.

Structure, changed-package formatting and diff checks pass. With Rust 1.100.0,
Clippy 0.1.100 and rustfmt 1.11.0, workspace
`cargo fmt --all -- --check` still reports pre-existing
format drift in `kagari-hir/src/hir/ids.rs` and `kagari-syntax/src/ast/tokens.rs`.
Required `cargo clippy --workspace --all-targets -- -D warnings` stops on the
unchanged `kagari-compiler/src/bytecode/placement.rs:110` `needless_range_loop`
lint. These unrelated tooling findings are not repaired by this Runtime task;
local implementation acceptance remains blocked on them. Full feature/backend/
platform matrices, Miri and complete CI acceptance remain unrun. Passing initial
unaffected targets is reused rather than rerunning the entire workspace.

The 2026-11-08 SDK failure batch reproduces all 45 supplied failures with exact
name filters; all 45 pass after the compiler correction. Elaboration distinguishes
flat callable syntax from the Fn method's packed tuple. MIR planning admits
impl-owned script defaults through their checked trait bodies, retains builtin
Debug/Display dispatch, and encodes interface source/target as value views rather
than requirement applications. Block termination uses the instantiated Never
result. Existing source/artifact/JIT, GC, callable ordering and malformed iterator
output assertions remain enabled; no tests or rejection checks were weakened.
Seven selected compiler-owner regressions also pass, sampling elaboration,
Never/MIR rejection and imported default-body provenance. Structure, formatting,
workspace all-target Clippy and diff checks pass. Full-workspace and exhaustive
feature/backend/platform tests still require CI; the 817 other SDK cases were not
rerun locally for this repair. See the [HIR/compiler handoff](architecture/hir.md)
for the lasting call/value-view contract.

Earlier implementation checkpoints recorded scoped local acceptance; the current
workspace audit and its remaining provider/tooling failures are recorded above.
Complete GitHub CI feature/backend acceptance remains unverified; local validation
does not establish that matrix passed.

The main-branch [CI run](https://github.com/kagari-lang/kagari/actions/runs/40112001784)
at `a9fcb9a0` failed before starting any jobs: the unquoted formatter inventory
command ended its Rust module filter with `:: `, which YAML interpreted as a
mapping delimiter. Quoting the command preserves its exact test selection and
allows both workflow files to parse with unique-key validation.

The same revision's [Pages run](https://github.com/kagari-lang/kagari/actions/runs/40112002715)
built and verified browser products and rendered the site, then rejected a stale
static-state heading link and reload description inventory. The link now targets
the current initializer-recipe section, and the inventory matches the current
publication contract. Link, metadata and product-provenance checks remain intact.

Focused local validation uses the existing YAML parser and HTML validator, a
fresh static render of all 25 guide pages plus 404, and 16 existing HTML/Pages
workflow tests. Structure, formatting, workspace all-target Clippy and diff
checks also pass. Both original Pages errors reproduce when the old link and
inventory are restored in memory; the repaired output passes. This selects the
changed configuration/content boundaries without rebuilding unaffected Rust/WASM
products or running workspace tests. The full Rust, editor, Windows AOT and
exact-product Pages workflows still require a new GitHub run; their success is
not established by this static render.

The SDK failure batch from [CI run 40152989100](https://github.com/kagari-lang/kagari/actions/runs/40152989100)
reproduced all 49 supplied failures locally. All 49 now pass with the same name
filters. The repair preserves compiler-selected interface construction witnesses
through MIR, bytecode, identity mapping and bounded wire records; canonical
extraction no longer re-derives missing adapter selections. The obsolete derivation
path is removed, while its meaningful missing/wrong/forwarded/nested evidence,
associated-output, inherited-view and bounded-tree cases now exercise the shared
construction validator directly. Named signature projections are checked against
the caller's linked dependency catalog after local shape checks. Generated bridge
identities remain stable throughout compilation's fixed-point lowering rounds.

Retained-demand lookup indexes exact native applications once per immutable
candidate traversal, preserving every importing witness environment and charging
the existing budget. It does not increase limits or persist query results between
publications. The former Native default path is superseded by Script defaults and
explicit closed Native impl members. Scoped native receiver slots admit checked borrowed
views; native entry still owns loan validation. Admitted host interface methods
root the original wrapper. Nested ordinary calls follow the existing same-
installation current-code rule. Native products retain their code ownership but
cannot authorize a new ordinary call through stale prepared code.

Focused acceptance also passes 13 contract/MIR boundary checks, two serialized
artifact checks and the failing Windows AOT ownership/reload case using lld-link.
The 49 SDK cases include malformed source-free tuple metadata, host borrowing,
GC/root cleanup and reload rejection. The selected set exercises the repaired
contracts and their direct consumers; it does not establish the full platform,
backend or standalone-feature matrix. Workspace all-target Clippy, structure,
formatting and diff checks pass. Development artifacts
using the old construction layout must be regenerated; no published compatibility
or format-version bump is introduced. Pages and editor-tooling passed on GitHub
at `7548b589`; this repair still needs a new CI run.

The remaining failures from [CI run 40158301583](https://github.com/kagari-lang/kagari/actions/runs/40158301583)
now pass in focused local verification: bytecode (1), compiler (27), MIR (2),
package (1), runtime (21), stdlib (1), VM (22, including the static payload panic
case), plus all five allocation contracts and four dispatch regression tests.
Fixture producers retain checked source/body evidence, coherent declaration
inventories and local definition scopes. Negative artifact/ABI checks still reject
malformed inputs at the intended validation boundary. Codec tests account for
canonical evidence copies and preserve aggregate analysis-budget exhaustion.

VM fixtures exercise explicit native frames, compatible frozen-schema reloads,
foreign-installation rejection, retained closure bodies and current inner calls.
Linked construction descriptors can retain their supplying publication; cleanup
checks supersede the cache owner before asserting reclamation. Shared static cells
retain native payloads across reload; clearing them then collecting contains both
destructor panics, disposes each payload once and quarantines the runtime.
Documentation changes alter source manifests, while manifest-free executable
artifact bytes remain identical and full documented artifacts still load.

Same-publication call selection now uses its immutable checked route and identity
mapping without rebuilding correspondence. Installation/phase/liveness admission
and cross-publication selection remain mandatory. All five warmed allocation
contracts pass with their count assertions unchanged. Dispatch-width measurements
exclude automatic whole-program GC and retain explicit collection/lifetime checks.
Validation used Rust 1.99.1 on Linux x86_64, workspace Cargo profiles, default
parallelism and the existing warmed workloads; no speedup is claimed.

Workspace all-target Clippy, structure, formatting and diff checks pass. These
selected checks cover the failed boundaries and directly affected dispatch
lifetime rules, not a local workspace sweep. [CI run 40164046185](https://github.com/kagari-lang/kagari/actions/runs/40164046185)
for `1c864d6e` passed structure, editor-tooling and Windows AOT. Rust passed
formatting/Clippy and every workspace target except the VM library (354 passed,
16 failed). The formatter inventory, async example, standalone SDK consumers and
CLI native-feature steps were skipped after that failure.

The follow-up repairs the remaining VM native-boundary and session fixtures:
explicit native frames participate in depth and traces; named reentry selects
current code; active execution prevents publication; nominal type arguments
require their supplying installation. Frozen declarations and retained native
applications remain available across compatible reload, while changed layouts
use independent installations and remain incompatible at value boundaries.
Old prepared native products cannot authorize current calls; a matching current
product is still executable. All 16 failed cases pass in focused reruns. The
explicitly requested complete VM library target passes: 370 passed, zero failed
or ignored. Workspace all-target Clippy, formatting, structure (1717 Rust files,
zero violations) and diff checks also pass. [CI run 40167596234](https://github.com/kagari-lang/kagari/actions/runs/40167596234)
for `8a947331` passes the entire workspace suite (including all 370 VM library
tests), formatter inventory, async example, structure, editor tooling and Windows
AOT. The subsequently reached standalone SDK consumer step fails; CLI native
feature checks are skipped. Its generated manifest omits Tokio although the
shared artifact test directly uses its executor, which workspace dev-dependency
unification concealed. The harness now declares the test-only dependency and
prints captured Cargo diagnostics on failure. A clean standalone run also exposed
an implicit dependency on an earlier source-enabled test emitting `async_pairs`;
the harness now emits that artifact explicitly from the shared source fixture.
The explicitly requested local full feature matrix passes all four configurations
and numeric acceptance (65 tests), including every production dependency-boundary
check. The requested CLI native-feature command also passes (194 passed, one
ignored). Workspace all-target Clippy, formatting, structure and diff checks
pass. Remote acceptance remains pending the next exact-commit CI run.

[AGENTS.md](../AGENTS.md) owns verification policy. Local implementation checks
select affected contracts and a small dependent regression set; full workspace
and feature/backend matrices belong to CI. Documentation-only changes need
content/link/diff checks. Performance reports retain revision, workload, machine,
toolchain, profile/features, parallelism and cache state, separating compilation,
preparation and execution.

## General value layout

**Layout separation in NA05-C P0-2 and P0-2A.** The
[VL2 and VL4 decisions](value-layout-design.md#layout-consistency-review-2026-12-17)
separate logical derivation and storage from the three-word transport
budget. The [canonical VM layout](value-layout-design.md#canonical-vm-frame-layout)
has its own component positions and root map for each application.
Preserve the [target architecture](value-layout-design.md#target-architecture)
and [layout acceptance criteria](value-layout-design.md#layout-acceptance-criteria).
[Route B](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
separates the [remaining cursor costs](value-layout-design.md#vl4-full-width-fields-and-managed-returns-2026-12-17)
from the [managed tuple fallback](value-layout-design.md#layout-consistency-review-2026-12-17).

**Resume at [24–26](#value-layout-and-allocation).** Preserve the
[VL1 and VL2 controls](value-layout-design.md#delivery-sequence) for
direct payloads and values crossing real calls, including calls without
inlining. Keep the one-word ABI for eligible direct managed payloads.
Existing VL3 and VL4 results cover selected cases. Finish
temporary elimination in 24 and measure persistent layouts, strings and
remaining heap costs in 25–26. Keep fallback, independent source-free
verification and [measurement gates](value-layout-design.md#measurement-gates).
Final acceptance is in [30](#execution-performance-and-integration).

Share representation facts across VM, Cranelift and LLVM. NA05-A owns
dispatch, B/C own shared optimization and NA06 checks existing LLVM
consumers. LA owns additional LLVM layout support.

## Fixed-size value arrays

Keep this proposal separate from [VL5](#value-struct-decision).
Evaluate fixed-size value arrays such as
`[u8; 256]` for local scanline storage and `[u8; 32]` for an embedded
palette. Keep [existing shared arrays](spec/value-semantics.md#repeat-arrays-and-bulk-replacement)
unchanged. Define length as part of the proposed type and measure copy
and stack costs before choosing placement. Consider const generics later
if generic callers need to abstract over the length.

## Deferred bytecode protection and obfuscation

Recorded at the user's request on 2026-12-16; design is captured in
[bytecode protection and obfuscation](bytecode-protection-design.md) and
implementation is deferred (`BP01`–`BP05`, unstarted).

Target use case is client-side `.kbc`/`.kapp` distribution rather than
server-side deployment. Encryption and authentication remain entirely
host-supplied through thin SDK `ArtifactOpener` (client/source-free) and
`ArtifactSealer` (build/source) hooks outside the `KBCE` envelope, with zero
cryptographic dependencies in Kagari. Metadata stripping, origin anonymization
with offline Symbol Maps, hot-reload-safe deterministic symbol renaming, and
opt-in verified MIR obfuscation remain Kagari-owned stages that preserve full
independent verification, checked arithmetic, cancellation, and `v1 -> v2`
reload continuity. No implementation phase is activated by this record.

## Transient live-ops scripts

Recorded on 2026-12-18; design is captured in
[transient live-ops scripts](transient-script-design.md) (`TS01`–`TS05`,
unstarted).

Target use case is game-server live operations: inspecting or repairing live
in-memory state on targeted `Runtime` actors without advancing the global
`SharedProgram` hot-reload epoch, polluting JIT code, or restarting actors.
Phase 1 (`TS01`–`TS04`, Option A) defines one unified **Transient Overlay KBC**
(`KPAT`) verified over the existing Compact v2 ISA, linked into a lightweight
`TransientLease` via `SharedProgram::link_transient_bytes`, and executed in the
VM (`Runtime::call_transient_*`, crossing into live business JIT on ordinary
calls). Compilation reuses `SemanticDb` with opt-in `bypass_visibility` (no
`ReadOnly` effect system and no throwaway `.kapp -> Sema` bridge), supporting
both in-process source-backed intranet servers and offline `kg patch build`
delivery to source-free `.kapp` production servers. Phase 2 (`TS05`, Option B)
remains deferred until [checked library interfaces](#library-units-and-reuse)
can supply `.kmeta` symbols without replaying upstream syntax. Keep the
runtime overlay contract unchanged. No implementation phase is activated
by this record.

## Continuous verification and automated testing

The verification harness is in place. [CV01–CV06 acceptance](continuous-verification-design.md#6-phase-acceptance)
remains open after local, Linux Docker and local Gitea checks. The plan owns
the evidence and outstanding work on build measurements, backend coverage,
loop cancellation, reduced performance and frontend witnesses, delayed issue
reporting and Linux CI regression coverage.

[CV04-A through C](continuous-verification-design.md#metamorphic-jit-checks-cv04)
are implemented locally. Preserve the seed 13 guard regression in CI.
Follow up the four-to-five helper transition and first-use cost of a
deferred checked operation with the synchronous JIT work in 28. Preserve
the existing physical admission and fault rules while evaluating changes.
CV04-D covers the controlled direct edge in
[28](native-runtime-workloads-plan.md#implementation-order-and-gates).
Nested attribution and CV04-E reduced replay remain open. CV04-F and G
own fixed-host workloads and cross-engine integration alongside 27–30.
Keep their timing samples separate from compiler measurements.

Full workspace and platform runs remain CI-only. Phase B generation is
deferred. See [fuzz/README.md](../fuzz/README.md) for stable replay, Miri,
nightly verification and the opt-in Docker service and Gitea reporter.

## C ABI and cross-language bindings

Recorded on 2026-12-19; design is captured in
[C ABI and cross-language FFI](c-abi-and-ffi-design.md) (`FFI01`–`FFI06`,
unstarted).

Defines a single canonical C11 ABI crate (`crates/kagari-capi`, `cdylib` +
`staticlib` + `cbindgen`-generated `include/kagari.h`) strictly above the
public `crates/kagari` SDK with `catch_unwind` isolation, opaque thread-safe
and actor-local handles, three-tier value transport (`KagariVal`, `KagariRoot`,
bulk byte-slice DTOs), reverse host callbacks with explicit `drop_userdata` and
`CHostObject` scoped/durable wrappers, and Tokio-free async interop via
`submit` / `KagariCompleter` / `wake_cb` / `drive_ready`. Priority language
bindings cover C/C++20 (header-only `kagari.hpp`), C# (.NET 8+ / Unity IL2CPP
via `csbindgen` + `[UnmanagedCallersOnly]`), Go (`cgo` + `cgo.Handle` +
`context.Context`), and Java/Kotlin (JDK 22+ FFM via `jextract` + `Arena` +
`CompletableFuture`). No implementation phase is activated by this record.

## GC library redesign

The [actor heap](spec/runtime.md#gc-heap) and
[Runtime architecture](architecture/runtime.md) own the implemented paged
collector, tracing, Host capability and allocation boundaries. Historical GC
measurements refer to the previous standalone collector and keep that scope.
The [W6 comparisons](native-runtime-workloads-plan.md#w6-generational-and-incremental-gc)
isolate allocation, reference stores, Minor, marking and physical reclamation.
The [collector design](gc-implementation-design.md#state-and-ownership)
defines the one-survival promotion rule, common mutation log and closing
proof. The actor can interleave old marking and sweep with young collection.
Explicit requests still obtain a fresh synchronous trace.

[Typed GC buffers](architecture/runtime.md#arrays-buffers-and-guards) back
[Script collections](spec/collection-access.md). Their elements use the array
tracer. An arbitrary Rust payload holding traced edges remains deferred
as a separate unsafe-provider contract. Its authoring review needs explicit
tracing, source protection, accounting and unwind evidence. Keep that work
outside `NativeData`.

## Compact Runtime follow-ups

The Runtime links source-free Compact v2 using independently sealed Core/Alloc
and optional Std providers. Current contracts live in the
[Runtime architecture](architecture/runtime.md), [execution](spec/execution.md),
[Host interop](spec/host-interop.md) and [module activation](spec/module-activation.md).

The public Compact path historically rejects implicit callable-object adaptation,
open Native vtable applications and generic associated implementation type
families. Independently verified MIR retains their checked distinctions where
implemented. Explicit closures, closed typed dynamic applications and exact
associated outputs have active Compact execution tests. Support for more generated
roles or dynamic applications requires producer, full verifier, retained-demand,
attachment and execution evidence together. [Script collection performance](#script-collections-and-concrete-native-bindings)
remains separate.

The shared `kagari-exec` crate retains production validators at distinct declaration,
ABI, named identity, proof, and publication boundaries. Future simplification
needs evidence of an actual duplicate owner. Broader native codegen, modular
bytecode archive/delta reload, [further build reuse](#incremental-build-follow-ups) and optional
Option representation changes retain separate acceptance and migration boundaries.

Full workspace tests, platform/sanitizer matrices and Windows x64 AOT deployment
remain CI acceptance. See the [measurements](performance-baseline.md) for the
matched release workloads, explicit historical differences and local gate scope.

RE03 public cutover and RE04 legacy retirement passed their local acceptance.
Release throughput retained the RE03 behavior and comparison envelope across
all 16 paired workloads. Both Wasm products and their Chromium/Worker harnesses
passed locally, with source-free rejection of an actual earlier artifact also
checked. The [Compact retirement measurements](performance-baseline.md#compact-runtime-retirement-on-macos-2026-12-09)
retain the direct gates, five matched cumulative comparisons, old source-forms
failure, heap/density checks and package verification measurements.
