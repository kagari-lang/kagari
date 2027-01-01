# Kagari Implementation Roadmap

## Implementation order

**Resume Step 20: integrate the 1M-line application on all three build routes.**
The pre-20 review has local evidence, and the split game ran on the VM at ~10M
lines (a sizing check, not full integration). Next isolate fresh-process output
and memory costs after a dependency edit, then close the missing deployment and
live-update comparisons.

| Priority | Decision to make |
| --- | --- |
| [20 · Integration](#large-project-roadmap) | Can both roots build, run and adopt edits within feedback and memory targets? Use [A–E](#compiler-pipeline-audit-and-remediation) to locate the first miss. |
| [21–23 · Scale and sustained operation](#scale-and-sustained-operation) | Where does each route first fail, and what remains resident after old owners release? |
| [24–26 · Values and allocation](#value-layout-and-allocation) | Which temporary allocations disappear, what escapes, and what does the remaining heap cost? |
| [27–30 · Execution and integration](#execution-performance-and-integration) | Measure VM and synchronous JIT, prove compiled async resumption, then repeat scale and reload checks. |

Correctness, Host safety and reload failures take precedence at their owner.

Deferred contract simplifications require measurements and separate approval:

- **Phase 8:** consider sealed build-time metadata only if official Core/Std startup
  remains material. Verify external pairs independently.
- **Phase 9:** consider a build-only offline base only if prior-process `target/kagari`
  admission remains a bottleneck. Never forge a `VerifiedCompactProgram`.

Listing a proposal does not authorize it. [Architecture](architecture.md) and
the [specifications](README.md) own current behavior; [review](review.md) owns
individual findings; [performance](performance-baseline.md) owns recorded
measurements; [plans](plans/README.md) index active plans and deferred proposals.
Git owns completed phase history.

### Application delivery and scale measurements

Keep the [Std queue](plans/stdlib.md) in order: [files and mounted I/O](plans/stdlib/io.md)
(SL04), [clocks and bounded tasks](plans/stdlib/time.md), [formats and codecs](plans/stdlib/data.md),
then [HTTP and SQLite](plans/stdlib/services.md). Complete the ordered
[stdlib and storage foundations](plans/stdlib-and-storage-foundations.md)
(`B-Full` Host simplification, `B2` `Buffer` primitives, `C2`/`C3`/`C4`
collection cleanups and `S0`–`S4`) alongside application services. Deliver
drop-in embedding and editor ergonomics via
[plugin and configuration ergonomics](plans/plugin-ergonomics.md) (`CallbackRoot`,
`try_bind*`, loose-file caching, standalone `.kagari-host` LSP discovery, and
`examples/plugin_host`). Utilities and
[official packages](plans/stdlib/packages.md) can proceed alongside numbered
steps without blocking scale acceptance. Measure new business workloads
separately from the fixed mixed corpus on the same revision.

## Large project roadmap

Target one deployable application per root on a workstation without requiring
package splits to evade quotas. Follow the [incremental model](plans/incremental-compilation.md),
[scale guides](performance/scale.md#measurement-guides) and
[Native acceptance](plans/native-execution.md#large-project-acceptance).
A correct full rebuild is a fallback, not incremental acceptance.

### Cross-package build measurements

Keep mixed sources, seeds, providers, options, job budget and the shared
supplier diamond fixed across fresh processes; report game and viewer per root
plus the two-root total separately across three routes:

- **Single package:** clean output, exact hit, edit and forced rebuild.
- **Split source workspace:** edit a shared dependency and charge every affected
  producer and consumer.
- **Explicit library units (`.kmeta` + `.kimpl`):** downstream builds without
  upstream source trees (full producer+consumer cost and prebuilt-pair cost
  separately).

Exercise private helper, public signature, constant, generic body, trait
candidate, consumer-leaf and viewer-only specialization edits. Reject stale
middle pairs without overwriting valid outputs; compare forced-build bytes
within a layout and execute delivered products without compiler inputs.

### Proposed operating targets

Windows x64, i9-12900K, 24 logical CPUs, 64 GiB, local storage. Engineering
goals (not validity ceilings), scored per requested root separately for single
and split source (explicit units reported separately):

| End-to-end operation | Statistic | 1M | 10M |
| --- | --- | ---: | ---: |
| Cold CLI check through complete diagnostics | Median | ≤10 s | ≤60 s |
| Cold CLI build through verified KAPP on disk | Median | ≤30 s | ≤180 s |
| Primed fresh CLI check (failing leaf and repair separately) | P95 | ≤1 s | ≤3 s |
| Primed fresh CLI leaf rebuild through verified KAPP on disk | P95 | ≤2 s | ≤5 s |
| Resident leaf edit to first correct type error | P95 | ≤100 ms | ≤200 ms |
| Resident repair to confirmed clean root | P95 | ≤150 ms | ≤300 ms |
| Resident local signature edit through complete diagnostics | P95 | ≤500 ms | ≤1 s |
| Resident SDK compatible leaf edit through publication | P95 | ≤200 ms | ≤500 ms |
| Concurrent process-tree memory during either KAPP build | Maximum | ≤4 GiB | ≤12 GiB |

At 10M: clean source through reloadable Cranelift AOT **≤10 min / ≤24 GiB**
(preferred ≤6 min / ≤16 GiB). Source-free VM and reloadable AOT deployment:
**≤10 s to first correct result, ≤3 GiB peak, ≤1.5 GiB warm working set**
(preferred ≤5 s / ≤2 GiB / ≤1 GiB). Acceptance requires ≥5 cold runs, ≥20
primed fresh runs and ≥100 resident samples (nearest-rank P95), ordinary client
defaults, verified results outside timers, and separate reporting of overlapping
memory views (working set, private commit, Rust heap, GC heap, mapped code).

### Quick measurements

For routine decisions reuse compatible evidence or one matched pair on the
smallest useful input (often 100k lines); label single samples and keep
independent oracles. Profile compiler build peaks and source-free deployment
memory separately before retiring data or changing ownership.

### Review follow-up before 20

Use the [large-project regression cases](performance/scale/regression-cases.md)
as checks (identical branch targets, folded Switch capacity, second root after
joint build, overlapping supplier admission, trait/error order, four Compact
thresholds, pruned supplier first use, and optional Watch failure preserving
required verification).

### Compiler pipeline audit and remediation

A–E have focused implementations; isolate these remaining questions during Step 20:

| Owner | Next comparison and exit condition |
| --- | --- |
| **A · Analyzer & Sema (resident)** | Shared-root edits under open/save/cancel; eligible body edit avoids unrelated bodies and global header passes; confirm first error **and** clean root completion. |
| **B · HIR & Sema (declarations)** | Count actual readers, copied prefixes and fresh index cost across empty-bucket impl, head swap, glob conflict, constant cycle and moved provider; preserve negative lookups and coherence. |
| **C · CLI & Sema (fresh checks)** | Compare cold, check-primed and build-primed dependency edits; isolate discovery, revalidation, restored bodies and memory; checks never publish executable output. |
| **D · Compiler & linker (fresh output)** | Profile prior-image reopen, closure, assembly, encode and peak overlap with checked inputs/MIR; require deterministic placement and forced-build equivalence. |
| **E · SDK & Runtime (publication)** | Separate declaration fallback, retained views and adoption from body edits; reject stale drafts, discard failed buffers and keep old callers + current inner calls intact. |

Keep exact input evidence separate from optional body hints (rebind and check
demands before reuse; reject corrupt external pairs). Verify the program-owned
generic worklist at the 1,024/1,025 expansion boundary with late bridges and
removed demands.

### Parallel execution across the pipeline

Bound caller + nested workers under one memory allowance with deterministic
ordered joins and cleanup; avoid worker startup for one-body patches. Compare
CLI mimalloc vs system allocator on Windows, Linux and macOS for time, peak
memory and byte-identical outputs.

### Scale and sustained operation

Compare five cumulative updates (three leaves, high fan-out, addition) with
fresh builds at each viable size, including rollback and recovery:

- **20 · 1M integration (open):** all three build routes through source, KBC,
  KAPP, VM, eager/tiered JIT and separate compiler-free AOT; check `main_checksum`
  and wider traces on both roots; verify retained callers with current inner
  calls and isolate warm reloadable AOT vs VM costs.
- **21 · 2M & 5M sizing:** advance all routes varying one dimension at a time;
  record first failing stage, narrowest representation/allocation, peak and
  retained bytes, then repair and retest.
- **22 · 10M demonstration:** publish measured, missed, blocked and unrun cells
  by route and backend; address build peak, fresh edited output and VM
  verification/link latency independently (do not raise cache budgets to turn a
  probe into a default).
- **23 · Sustained operation:** rotate edits and additions across multiple
  actors/heaps, staggered adoption, pinned closures/queued calls/cold Futures/
  parked frames, rollback and teardown; explain any post-release growth.

#### Large functions and declaration limits

Isolate eager native definition and peak memory on 15k/40k long branches,
66k-local MIR limit, private field/variant/wide-tuple diagnostics and 4,096-pair
native SSA budgets (preserving both guards). Keep **Fast Debug builds** (dev
arithmetic vs MIR optimization) as an unactivated proposal requiring clear
edit-cycle gains across CLI and SDK together without cold/exact-hit regressions.

## Value layout and allocation

Follow the [value layout plan](plans/value-layout.md) and
[native workloads](plans/native-workloads.md). Count physical allocations (not
only helper calls) with low-heap, stripped and non-inlined controls:

- **24 · NI08, P2c/VL3, W5:** eliminate unobservable private temporaries
  (cursors, adapters, map pairs, rejected keys, structural Hash tuples) while
  preserving escaping results, erased iterators and callback order.
- **25 · P2d/VL4:** measure retained arrays, `Buffer` capacity, enum payloads,
  captures, parked values and `String` copies/UTF-8 checks after 24.
- **26 · W3 & GC:** at equal live roots measure surviving allocations, page
  reuse, sparse pages, pauses and the 512→520 B transition under W6 before
  considering any heap redesign.
  [G3](performance/gc-storage.md#g3) remains open for Richards barrier cost
  and single-slot churn. Track the CD slowdown separately.

Keep VL5 snapshot/replacement controls on `value struct` (ordinary structs keep
shared identity). Capture-cell elimination, wide `Particle` reads and 128/129
Vec/Buffer ABI work stay deferred until 24/27–28 prove measured need.

## Execution performance and integration

[Native execution](plans/native-execution.md) owns NA05–09; run NA05-E controls
at every affected checkpoint and protect existing LLVM consumers under NA06.

| Step | Evidence still needed |
| --- | --- |
| **27 · VM & shared execution (NA05/W4)** | With JIT off, separate frame transfers, dispatch, calls, field loops, collections, JSON and cancellation; keep required polls. |
| **28 · Synchronous JIT (NA07)** | [Private call performance and platform gates](plans/proposals/native-call-abi.md#remaining-steps-and-acceptance), [Reload recovery](performance/runtime.md#reload-recovery), closures, interfaces, tiering, reload latency, W6 host baseline and individual AWFY misses; Windows + cross-ABI controls. |
| **Alongside 28 · NI09** | Static vs reloadable AOT expansion and retained-body DLL calls while keeping expiring edges rebindable. |
| **29 · Async JIT (NA08)** | Actual compiled entry and resume across suspension, wake, GC, cancellation, traps and reload on stripped input. |
| **30 · Integration (NA09/NI10)** | Repeat affected 20–23 scale/reload checks, sustained server run, independent review and full platform CI. |

Targets ([scorecard](plans/native-execution.md#scorecard)): hand-written
Cranelift ≤1.10× geomean; wrapping AWFY vs warmed HotSpot ≤1.30× at NA07,
≤1.20× at NA09, micro ≤1.30×, macro ≤1.80× and **every case <2×**. For emulator
and physics workloads (NES/GB 60 completed frames, ArenaSim, RayCraft), check
final state/pixel hashes and separate media transfer from emulation/dispatch.

## Independent work and open acceptance

### Interpreter performance follow-up

See [interpreter evidence](performance/interpreter.md) and [records](performance/records.md):

- **Windows VM regression:** [isolate dispatch and indexing](performance/vm-regression.md)
  before attributing the remaining call, closure and string costs.
- **IP12 (blocked):** post-retirement collection missed the 1.05 limit both
  unrestricted and pinned (1.0513×); isolate trace/sweep work vs scheduler noise
  before changing code.
- **IP13 (stopped at G13):** D2–D5 remain unscheduled; do not reintroduce entry
  `Poll`, elide scalar zero-fill without full reader proofs, alter closure
  layouts without heap/sweep proofs, or drop sealed-read call polls.
- **IP15 / IP17 / IP20:** keep finite-operation cancellation cleanup bounded;
  attribute default arrays and plain-Result P1 regressions; IP20 rejected record
  fast paths (keep packed [BX01](spec/host-interop.md#bulk-exchange-scope)).
- **Lua parity & CM06:** each unchanged matched workload must reach ≤1.0× PUC
  Lua 5.4.9 on one machine; keep IE23 (1.10×), OC10 (1.15×) and CM06 compiler
  scale/linking/memory checks separate.

### Bytecode optimization

**BO04 and BO08 remain unaccepted** ([evidence](performance/interpreter.md#independent-bytecode-gates)):
BO04 missed four lifecycle rows above 1.05×; BO08 missed two unrestricted
collection rows (`forward_complete` 1.101×, `random_cancel` 1.079×). Neither
has an authorized retry; later BO19 scalar controls do not close them.

### Modular bytecode and applications

**BL06 remains open for small inputs and retention** ([evidence](performance/startup.md#bl06-latency-comparisons)):
Core first/repeat load, Core staging and Host first load missed MB00 in both
samples, and Full retained +43,616 B vs +27,216 B at MB00. Isolate SDK
allocation/handoff from decode/verify/link before changing codecs or caches.

### Fast compilation and eager startup

The original 500 ms compile/load target was missed and further tuning was
declined; if reopened, isolate signature preparation, import binding and MIR
lowering first.

### Cranelift synchronous execution & AOT deployment

- **JIT:** keep cold 26/27 staging distinct from 32→33 expansion; reconcile
  [JIT review](review/jit.md) MIR/update findings; keep residual calls physical
  (general non-leaf expansion, delayed initialization, general VM inlining,
  deoptimization and [nursery research](plans/proposals/jit-and-nursery.md) stay
  unactivated; [shared codegen](plans/proposals/shared-codegen.md) rejected `CG01–05` in favor of incremental `Emit`/`Memory` extensions).
- **Cranelift AOT:** prove compiler-free Windows x64 DLL entry with reused
  public SDK handles across updates and old-generation cleanup; replace
  workspace source fingerprints with a packaged build contract before release.
- **LLVM AOT ([LA02–LA09](plans/llvm-aot.md)):** LA02 remains open—run full
  and partial Static Windows DLLs under both entry policies with nested calls,
  GC during reentry, invalid bundles and update rejection.

## Library-owned native collections

### Script collections and concrete Native bindings

**SC performance remains open.** Earlier Native-collection numbers do not close
Script collections. Isolate independently: (1) JSON traversal, cycle checks,
tape assembly and Rust re-decoding ([review](review.md#json-attribution-controls));
(2) Script frames vs Buffer dispatch on arrays/Vec/Map; (3) replacement,
admission, post-GC retention and sparse scans; (4) stripped image growth,
verification and linking. Content Hash, ordered collections and Serde codecs
belong to [Std](plans/stdlib.md); backing stores beyond `u32::MAX` stay
unscheduled.

## Host API and update execution

Keep the [BX01 bulk exchange baseline](spec/host-interop.md#bulk-exchange-scope).
BX02–04 remain closed. See [UI measurements](performance/records.md#ip20-validation).

Keep subscriptions, UI loops and diagnostics separate from [actor data](spec/embedding-api.md#actor-data).
Validate signatures and captures before rooting, release roots once on teardown
and end Host borrows before suspension. **Cancelled (not deferred):** UP03
state snapshots/schema migration, UP04 actor state replacement and UP05.

## Open review and documentation work

### Expression editing and generic help

[LSP architecture](architecture/lsp.md) ships progressive editing, generic
signature help (LSP26), missing-arm completion (LSP29), operand extraction
(LSP30) and single-read inline (LSP31). **Source coverage is not packaged editor
acceptance**—verify bundled server/adapters before claiming delivery.

#### Postfix client gate

**Blocked:** LSP27 `.if`, LSP28 `.val`/`.var`/`.return` and LSP29 `.for`/`.match`.
Keep client parity without postfix; neither wide nor split completion edits
reliably protect newly typed text across editors. Do not retry without a
changed client signal/policy or separate authorization for a VS Code-only `.if`
pilot (which must prove race-free committed bytes on `ready.ifx`/`ifx.ifx`,
reopen, restart and cancellation).

#### Reproduce and challenge findings

Pin checkout, executable, package, capabilities and original edits; replay
requests in memory, apply negotiated edits to original bytes, edit backwards
and check stale/cancelled atomicity. No GUI/package refresh by default (at most
one bounded isolated host session led by the lead for unanswerable key/Tab
questions, Zed first). Audit open editor items (incomplete pattern fields,
inaccessible re-exports, trait-member rename, Zed startup/indexing, Run lens).

## Review follow-up order

The [architecture review](plans/proposals/architecture-overview.md) maps package
responsibilities and open design choices. [Integrated measurements](performance/architecture.md)
test the proposals without reordering the numbered work.

[Review](review.md) and its [subsystem checks](review.md#checks-by-subsystem)
own individual findings and reproducers (not automatically scheduled phases):

- **Deferred by design:** SA11 (HIR container-derived IDs, deferred by user),
  SA23 (duplicated scalar specs), SY04 (typed AST prototype), SE05 (Sema
  checkpoint replacement), owner elision in object storage, Compact A1/P0.4
  pruning, architecture viewer (paused at P2).
- **Targeted measurements/audits:** SA21 (Host/Native call costs), cross-layer
  duplicate-proof checks, [HIR review](review/hir.md) items 4–9 and private
  docs, [GC review](review/gc.md) items (including M3).

### Native model replacement

Rebase declaration error ownership on authored inputs before implementation;
keep [provider products](plans/native-providers.md), bootstrap, field adapters
and automatic discovery separate.

### Runtime execution model review

Track [R13](review.md#r13--type-and-layout-provenance-retains-retired-code)
(type/layout holders vs executable leases across 1/16/128 generations),
general managed/async tail replacement, and pending native frame root/lock
ordering. Owner elision and arbitrary traced Rust payloads stay deferred.

## Known failures to reconcile

**Reported witnesses, not a current failure count.** Map each to a nonempty
current test with the same route and assertion (distinguishing setup failures
from intended rejections) or record missing coverage at its owner:

| Owner | Distinguishing failure or missing evidence |
| --- | --- |
| Analyzer & Sema | `auto_import_limit_applies_after_checked_selection_and_is_retriggerable` (`fu` vs `RangeFull`); `invalid_write_indexes_preserve_target_context_and_projected_members` losing `Cell<T>`; local associated-fn E0203 wording; generic module values missing E0107/E0205; grouped/repeated-`super` navigation hits. |
| Frontend & identity (FA02–06) | Incompatible-update error category vs `MissingBinding`; async provenance setup lacking prelude; dependency generic overlap/bound checks; transitive Core artifact membership; wildcard `pkg::facade::cmp`; orphan-rule setup masking retained-scope/coherence/lint witnesses. |
| Executable admission | Forged constraint witness (case 3) accepted before execution; nested signature contract mismatch; unknown Native entry rejected before provider load; unavailable source-only queries. |
| Compiler & closures | Aggregate limit 4; generic shared `Add` callable check; constrained/unconstrained Option/Result `InvalidInstance`; [shared-body aggregate/tuple witnesses](review.md#shared-body-admission-follow-ups); direct projected `Cell<i32>` vs `Fn::call`; `duplicate<T>` closure `InvalidGraph`; reserved alias `native` in callback fixture. |
| Std & Runtime | Reentry depth cleanup, managed root counts, UTF-8 wide slices, GC safepoints, wide-repeat allocation, foreign enum layout rejection, and restored Script-provider collection/interface cases. |

## Toolchain distribution and modes

- **Packages & CLI:** check `/` + `add.kgr` (no `//add.kgr` or UNC); measure
  unverified <20 ms warm-start goal on 14/29-module apps; remote registry/Git
  acquisition stays queued. Keep `kg test` serial (`-j` compiles only; ST06
  needs invocation-owned bounded capture). Formatting enhancements,
  [extra lints](plans/proposals/check-and-lint.md) and [REPL](plans/proposals/repl.md)
  remain separate.
- **Editors:** package/marketplace publication and legacy analyzer removal need
  separate authorization.

### Language documentation website

Verify EN/ZH locales, project-base links, search, assets, 404, Host-guide
content checks and [selector-parser advisory](https://github.com/advisories/GHSA-rj75-hqrm-r3gf)
against current lock; [site](../site/README.md) publication requires separate
authorization.

### Browser WASM execution

Verify source and source-free runs in real Chromium + Workers (cold transfer,
compile/load, warm repeat, cancellation, Stop/Reset, fresh recovery); record
served revision, profile, MIME and caching.

## Verification and open CI acceptance

Run focused local contracts ([AGENTS.md](../AGENTS.md), [testing](testing.md));
full workspace tests and platform/feature/backend matrices belong to CI:

| Gate | Coverage still required in CI |
| --- | --- |
| Rust & distribution | Full workspace, structure, `rustfmt`, Clippy, ignored formatter/syntax inventories, async example, isolated/source-disabled SDK consumers, CLI with/without JIT. |
| Compact & language | Independent Compact production/editing/Chapter 14 without source; full language inventory on VM + stripped actual JIT. |
| Core, registration & derive | Zero-provider and frontend-free consumers, all bundled pairs (`std-log`), LF/CRLF, malformed proofs, derive `compact-jit`, `windows-aot`, site checks. |
| Native & GC | Windows x64 compiler-free DLLs, macOS arm64 & Linux x64 JIT, pinned Miri (including BX01 loans; timed-out cases unverified), GC stress, sanitizers. |
| Files, editors & Pages | Unix symlinks/signals, Windows junctions/symlink writeback (OS 1314 blocked locally), packaged VS Code/Zed, WASI SDK 34, Linux/Node 24 Pages. |

- **Range values (RG1–5) & Indexed replacement (IX1–3):** implemented in source,
  matrix CI open; reconcile missing `IndexSet` import in
  `core_only_client_imports_the_authored_traits_selected_by_language_roles` and
  run `custom-list-receiver.kgr` with its real `test::probe` provider.
- **Numeric stdlib:** wire representative float/integer checks into Windows and
  WASM jobs.
- **Strongly typed syntax (current failure):**
  `cargo test -p kagari-syntax --lib -- binding_patterns_preserve_direct_children_and_whole_initializer`
  currently fails because the parser rejects explicit pattern type arguments in
  `Option::<i32>::Some(item)`; reconcile the stale positive test while keeping
  direct-child and initializer coverage. Replay recovery/trivia fuzz seeds under
  Linux sanitizers in CI.

### Continuous verification and automated testing

[CV01–06](plans/continuous-verification.md) remain open: Linux/Windows default
members, loop cancellation per backend, injected root failures, CV04 seed 13
(four-to-five helper cliff at Step 28), reduced independent replay, Linux
supervisor/reporter and GC-stress reentry/resume regressions.

### Test execution cost

Slow-test preparation measurements and TP10–13 directory readability moves
([testing](testing.md)) remain explicitly deferred; before adding reuse,
separate SDK teardown heap waits from proof-catalog construction on matched
processes while preserving fresh mutable state.

## Other queued designs

Require separate authorization; see [plans/proposals/](plans/README.md#deferred-and-unstarted-proposals-proposals)
for full entry criteria:

| Proposal | Boundary before implementation |
| --- | --- |
| [Interface downcast](plans/proposals/interface-downcast.md) · DC01–04 | Settle nominal identity, applied args, invalid handles, Host exclusion and cross-version provenance. |
| [Debugger extensions](plans/proposals/debugger.md), [observability](plans/proposals/runtime-observability.md), [reflection](plans/proposals/reflection.md) | Keep `D03` Tier 2 evaluation and `D04` mixed JIT deferred; separate observability, CT3/Serde and RF access. |
| Fixed-size value arrays & async/Host extensions | Specify length-in-type copy cost (keeping shared arrays); keep TaskScope/async closures/generated views separate. |
| [Bytecode protection](plans/proposals/bytecode-protection.md) · BP01–05 | Host owns sealing/opening while preserving independent verification, cancellation and reload. |
| [Transient scripts](plans/proposals/transient-scripts.md) · TS01–05 | Separate overlay lifetime from global publication; wait for checked symbols without syntax replay. |
| [C ABI / FFI](plans/proposals/ffi.md) · FFI01–06 | Reconcile initial install vs patch publication; keep ABI above Rust SDK with explicit handle/panic/async ownership. |
