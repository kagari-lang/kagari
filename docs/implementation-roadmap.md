# Kagari Implementation Roadmap

## Implementation order

**Resume Step 20: integrate the 1M-line application on all three build routes.**
The pre-20 review has local evidence. The split game ran on the VM at about
10M lines, but that answers a sizing question, not the integration question.
Next isolate fresh-process output and memory costs after a dependency edit,
then fill the missing deployment and live-update comparisons.

| Priority | Decision to make |
| --- | --- |
| [20 · Integration](#large-project-roadmap) | Can both roots build, run and adopt edits correctly within the feedback and memory targets? Use [A–E](#remediation-order-and-exit-conditions) to locate the first miss. |
| [21–23 · Scale and sustained operation](#scale-and-sustained-operation) | Where does each route first fail, and what remains resident after the last old computation releases its owners? |
| [24–26 · Values and allocation](#value-layout-and-allocation) | Which temporary allocations can disappear, what must escape, and what does the remaining live heap cost? |
| [27–30 · Execution and integration](#execution-performance-and-integration) | Measure the VM and synchronous native paths, prove compiled resumption, then repeat affected scale and reload checks. |

Correctness, Host safety and reload failures take precedence at their owner.
Investigate a blocker where it occurs; keep the original case open until
retested. [Independent work](#independent-work-and-open-acceptance),
[editor delivery](#open-review-and-documentation-work), [review findings](#review-follow-up-order)
and [CI](#verification-and-open-ci-acceptance) have separate gates. Listing a
proposal does not authorize it. [Architecture](architecture.md) and the
[specifications](README.md) own current behavior; [measurements](performance-baseline.md)
own comparisons and their limits. Git retains completed work.

### Application delivery and scale measurements

Keep the [Std queue](stdlib-expansion-plan.md) in order: [files and mounted I/O](stdlib/io.md)
(SL04), [clocks and bounded tasks](stdlib/time.md), [formats and codecs](stdlib/data.md),
then [HTTP and SQLite](stdlib/services.md). Check a directory batch, a date
boundary with a test clock, configuration validation before publication and
an import/sync transaction. Preserve mount and redirect authority, cleanup
and JSON compatibility. Networks and drivers, then utilities and [official
packages](stdlib/packages.md), can proceed alongside the numbered work;
optional packages do not block scale acceptance.

Keep the mixed corpus fixed. Measure new business cases separately with the
old provider set, expanded idle installation and active service on the same
revision. Separate feature, image and service costs from disk/network noise.
Check isolated features, the official CLI, fresh projects and stripped consumers.

## Large project roadmap

Target one deployable application per root on a development workstation,
without requiring package splits to evade quotas. Use the [incremental model](incremental-compilation-model.md),
[scale audit](scale-audit/README.md) and [Native acceptance plan](native-execution-architecture-design.md).
A correct full rebuild is a fallback, not incremental acceptance.

### Cross-package build measurements

Keep the same mixed sources, seeds, providers, options, job budget and shared
supplier diamond. Run each scenario in a fresh process. Report game and viewer
per root, with the two-root total separately.

| Route | Include in the comparison |
| --- | --- |
| Single package | All sources together; clean output, exact hit, edit and forced rebuild for each root. |
| Split source workspace | The same business logic across package boundaries. Edit a dependency and charge every affected producer and consumer. |
| Explicit library units | Produce `.kmeta` + `.kimpl` pairs, then downstream units and applications without upstream source trees. Include producer processes, I/O and linking. Separately start with prebuilt pairs and cold, then primed, consumer caches. |

Restore the baseline between independent edits: shared private helper, public
signature and callers, constant, generic body, trait candidate, consumer-only
leaf and viewer-only specialization. Check the actual type argument, not just
the instance count. Reject stale middle pairs and invalid changes without
replacing good output. Compare bytes with forced builds **within** a layout;
across layouts compare diagnostics, access, selected implementations and
results. Execute delivered products with compiler inputs removed.

### Proposed operating targets

Windows x64, i9-12900K, 24 logical CPUs, 64 GiB, local storage. These are
engineering goals, not measurements or validity limits. Score **one requested
application root** per operation, separately for single and split source at
both sizes. Report explicit units and prebuilt costs separately.

| End-to-end operation | Statistic | 1M | 10M |
| --- | --- | ---: | ---: |
| Cold CLI check through complete diagnostics | Median | ≤10 s | ≤60 s |
| Cold CLI build through verified KAPP on disk | Median | ≤30 s | ≤180 s |
| Primed fresh CLI check, failing leaf and repair separately | P95 | ≤1 s | ≤3 s |
| Primed fresh CLI leaf rebuild through verified KAPP on disk | P95 | ≤2 s | ≤5 s |
| Resident leaf edit to first correct type error | P95 | ≤100 ms | ≤200 ms |
| Resident repair to confirmed clean root | P95 | ≤150 ms | ≤300 ms |
| Resident local signature edit through complete diagnostics | P95 | ≤500 ms | ≤1 s |
| Resident SDK compatible leaf edit through publication | P95 | ≤200 ms | ≤500 ms |
| Concurrent process-tree memory during either KAPP build | Maximum | ≤4 GiB | ≤12 GiB |

At 10M, score clean source through published reloadable Cranelift AOT separately:
**≤10 min and ≤24 GiB** (preferred ≤6 min and ≤16 GiB). For each of source-free
VM and reloadable AOT with fallback, target **≤10 s to first correct result,
≤3 GiB deployment peak and ≤1.5 GiB warm working set** (preferred ≤5 s,
≤2 GiB and ≤1 GiB). Use one actor, fixed providers, entry mix, live data and
warmup and sampling window. Report median and maximum whole-process working
set without trimming; score the maximum including resident mapped code.
Repeat after reloads. Report private commit, live Rust allocations, GC heap,
retained generations and mapped pages separately; they overlap. At the concurrent
build process-tree peak, count shared pages once where possible. State sampling
and page-sharing limitations.

For an acceptance claim, per layout and size:

- Freeze ordinary client defaults, release toolchain and worker policy for both
  time and memory. Separate serial, tuned and forced controls. Start cold with
  empty product/compiler caches; report filesystem cache state. Prime only with
  the preceding successful revision; keep the failing check's state for repair.
  Report opt-in reuse separately where the default does not open the store.
- Use a real private non-generic result change with stable callers and imports.
  Alternate wrong type and valid repair. Time the paired cycle too; do not add
  percentiles. Change and revert a local signature with two callers. Report
  broad layout, blanket impl and generic fan-out against fresh results separately.
- Take at least five independent cold runs, 20 primed fresh processes and 100
  resident samples per timed edit class. Use nearest-rank P95. Include launch to
  exit or submission through queueing and debounce. Check revision, scope,
  location and error kind; require explicit completion even when clean. Report
  session creation, publication and next call separately.
- Report median, applicable P95, maximum, failures, peak and retained memory,
  work counts and output sizes. Wrong, stale, missing or timed-out answers fail.
  Verify source-free results outside the build timer. Never pool routes or sizes.

### 04–06 Measure before changing ownership

#### Quick measurements

For routine decisions reuse compatible evidence or one matched pair on the
smallest useful input, often 100k lines. Add a case only to resolve ambiguity
or cover another boundary. Label single samples and leave small differences
inconclusive. Extended sweeps require a separate request; completing the old
04 series is not a prerequisite. Keep independent correctness oracles.

#### Compiler correctness and lifetimes

Profile a build-only process. At the simultaneous peak identify producers and
last readers of captured sources, HIR, checked bodies, MIR analyses and output
buffers. Compare original and transformed MIR on identical inputs. Retain
suspension and root facts, static recipes, trapping calls and update provenance;
measure ordinary builds separately from editable and inspection products.

#### Deployment and Runtime memory

Start a fresh host on the same KBC. Separate provider setup, decode, verification,
link, backend preparation and actual entry. Vary execution coverage. Before
retiring cold data, identify its return, fault, GC, async and fallback readers.
Separate optional address queries from required PC and trap evidence.

### Review follow-up before 20

Use the [NI07 and 05–19 review](scale-audit/ni07-through-19.md) as regression
controls, not another implementation pass: identical branch destinations,
folded Switch capacity, the second root after a joint build, overlapping
supplier admission, trait order and serial error order. Keep the four Compact
threshold pairs and masked backward-work case. Optional Watch failure must
not weaken required verification. Check first use of a pruned supplier as
well as literal edits; source selection cannot grant binary patch authority.

### Compiler pipeline audit and remediation

Decide which owners need work **before** rebuilding views or lowering. Measure
visited owners as well as hits. A–E have focused implementations; the remaining
questions below determine integration, not five new migrations.

#### Remediation order and exit conditions

| Owner | Next comparison and exit condition |
| --- | --- |
| **A · Analyzer and Sema, resident edits** | Compare one context with shared roots during open, save and cancellation. Separate queueing, disk refresh, wide-file parsing and membership scans. Grow unrelated code: an eligible body edit must avoid unrelated bodies and a global header pass. Check the first error **and** clean completion against the current full root, including inline owners and changed participation. |
| **B · HIR and Sema, declaration readers** | Count actual readers, copied prefixes, relocation and fresh index cost. Add an impl to an empty bucket, replace both heads, introduce a glob competitor or constant cycle, move a provider and repair. Compare cold verdicts. Preserve negative lookups, coherence, wildcard readers and full checking where coverage is uncertain. |
| **C · CLI and Sema, fresh checks** | Compare cold, check-primed and build-primed dependency edits. Isolate discovery, imports, revalidation, restored bodies, discarded encodes and memory. Exercise reordered IDs, damaged or missing hints, shared suppliers, concurrent writers, failure and retry. A check cannot publish executable output or advance evidence on failure. |
| **D · Compiler and linker, fresh output** | Profile reading the prior image, decoding, directory closure, assembly, encoding and independent reopening. Measure overlap with checked inputs and MIR at peak. Compare a one-function replacement with changed pools, generic demand added/removed, retained source and library pairs. Require deterministic placements, independent admission and forced-build equivalence. |
| **E · SDK and Runtime, live publication** | Measure declaration fallback, retained views, dense rebinding and first-call adoption separately from body edits. Change `f` while `g` fails on disk, repair only `g`, reject a stale draft and retry. Publish both against the last winner; discard failed supplied buffers. Verify installed static readers, retained concrete demands, old callers and current inner calls. |

### Incremental build follow-ups

#### Cross-package reuse after an exact miss

Keep exact input and participation evidence separate from optional body hints.
A signature hit does not prove a caller's inlined code or its supplier is current.
Rebind locations and compare concrete applications, outgoing demands and layout
before reuse. Replan changed demand graphs. Preserve first-demand order, even
for calls later removed. A bad optional record costs a miss; a bad required
external pair fails admission. Neither timestamps nor a digest grant authority.

Measure wide overlays, declaration-heavy misses, associated-family searches and
linker interface lookups before adding indexes. Only the verifier can transfer
an immutable proof across a closed rewrite. Keep changed-body and catalog checks,
full fallback on changed assumptions, independent reads and atomic publication.
Persistent native code and Compact fragments await safe rebinding, dependency
proofs and measured net savings.

#### Program-owned generic instance worklist

Check that a reused unit still supplies every concrete dependency and adapter.
Exercise a new late bridge, removed demand and shared inherited defaults at the
1,024/1,025 expansion boundary. A repeated key must not consume another step.
Keep generated tuple-bridge update correspondence separate from scheduling.

### Parallel execution across the pipeline

#### 13–15 Bound parallel work

Compare serial and default workers under the same memory goal. Include the
caller and nested jobs in one allowance and bound unpublished results. Measure
ready work, longest task, ordered waits, CPU, wall time, peak and cancellation
latency. Exercise skew, cycles, late bridges, competing errors and retry. Keep
ordered joins and cleanup; do not let the fastest failure decide the result.
Preserve serial shared ancestry and module-ordered patch checks; no worker
startup for a one-body patch.

Compare CLI mimalloc with the system allocator
on Windows, Linux and macOS for cold builds, checks, exact hits, private edits
and explicit compilation. Check output equality and peak as well as time.

### Scale and sustained operation

At every viable size, compare five cumulative updates (three leaves, high
fan-out, addition) with fresh builds. Verify that rejection preserves the
installation, results and live state, then check recovery.

- **20 · 1M integration, open.** Complete the three routes above through source,
  independent KBC, KAPP, actual VM, eager and tiered JIT, and separate AOT
  production and compiler-free execution. Check `main_checksum` and a wider
  entry trace on both roots; a zero process exit cannot validate an `i64` result.
  Record native entry or fallback, first result, background completion and
  sustained execution. Verify retained callers across updates: old bodies stay
  pinned while ordinary inner calls select current implementations.
  Isolate eager definition of current versus general entries, warm reloadable
  AOT call/frame cost versus VM and first JIT rebind after a shared edit.
  Tiering is not evidence for eager execution.
- **21 · 2M and 5M sizing.** Carry all routes forward, varying one dimension at
  a time. Record the first failing stage, owner, narrowest representation or
  allocation, work, peak and retained bytes. Repair and rerun that boundary.
- **22 · 10M demonstration.** Build actual mixed sources and run their artifacts.
  Publish measured, missed, blocked and unrun cells by route and execution mode.
  The Windows split-game VM probes at 1.98M, 5.05M and 10.12M leave other routes
  and statistical acceptance open. At 10M, address build peak, fresh edited
  output and VM verification/link latency independently. Compact words are not
  source lines. Do not raise cache budgets to turn a probe into a default.
- **23 · Sustained operation at each viable size.** Check new exports and
  publication identity even if a checksum cannot change. Separate supplied
  revisions from disk discovery. Rotate through different files and additions;
  vary actor count, coverage and heap independently at fixed live game state.
  Compare synchronized and staggered adoption. Pin then release queued calls,
  closures, cold Futures and suspended frames. Change a lexical child separately
  from an ordinary callee. Trace unique bytes through rollback, pin release,
  GC, native retirement and teardown. Explain growth after owners disappear;
  do not sum overlapping heap, mapped-page and process peaks.

#### Large functions and declaration limits

Isolate eager native definition and peak memory on the 15k/40k long branches
with source and independent single/split KBC controls. Diagnose the 66,000-local
MIR limit, private field/variant record limits and lost wide-tuple diagnostics.
Keep physical bank exhaustion distinct from analysis budgets. For construction,
compare 10,000 pairs as a literal, repeated calls and a pair array; measure live
slots and retention around scalar CSE. Calls hit MIR reverification, arrays fail
earlier. Check the 4,096-pair native SSA budget independently; preserve both guards.

#### Fast Debug builds and shared CLI and SDK defaults

**Proposal, not a default change.** Distinguish the CLI's dev arithmetic policy
from MIR optimization. Evaluate unchanged Debug MIR with one input proof,
exact-typed temporary reuse, dedicated named homes and narrow visibility facts.
Keep Release reverification after rewrites and `None` as an internal control.
Compare 1,024/4,096 locals and 40k additions on source, reloaded VM and actual
JIT. Check running and parked watches, origins, roots and cancellation.

Switch CLI and SDK together only after a clear edit-cycle gain without material
cold or exact-hit regression. Cross both profiles with opposite overflow overrides,
artifact loading and successive edits; keep cache identities distinct and bundled
images checked Release. Compare build, direct run, publication and next call.
Update help, SDK and specs together if selected.

## Value layout and allocation

Use the [value layout plan](value-layout-design.md) and [native workloads](native-runtime-workloads-plan.md).
Distinguish logical layout, stored offsets, VM homes and call transport. Count
physical allocations, not just helper calls. Keep low-heap, stripped and real
non-inlined calls as controls.

| Step | Remaining work |
| --- | --- |
| **24 · NI08, P2c/VL3, W5** | Trace private cursors, adapters, map pairs, rejected keys, collision results, structural Hash tuples and surviving nested calls. Eliminate only unobservable temporaries. Compare escaping results, erased iterators, dynamic dispatch and expanded controls. Preserve callback order and identity. |
| **25 · P2d/VL4** | Measure retained arrays, Buffer capacity, enum payloads, captures and parked values after 24. Separate String calls, copies, substring reuse and UTF-8 validation. Preserve aliasing and exact roots across updates. |
| **26 · W3 and GC** | At equal live roots measure surviving allocations, slow reservations, page reuse, sparse pages, pauses and destructor tails, including the 512→520 byte transition. Use W6 pressure and per-workload regressions before considering a heap redesign. |

### Value struct decision

Keep VL5 snapshot and whole-value replacement controls across VM, JIT and Std
Vec. Ordinary structs retain shared identity. A stored pair is not a temporary:
measure it under 25–26 even if the loop-local version disappears at 24.

#### Deferred value transfer work

- **24–26:** isolate generic `RangeFull` Array/Vec reads against an unobserved
  empty read. Compare `TaggedPoint` with `Wrap<Point>`; width does not prove
  offsets or padding. Keep bounds, occupancy, guards, aliasing and effects.
- **24, 27–28:** only consider capture-cell elimination with measured need and
  proven non-escape after local MIR inlining or current-image JIT expansion.
  No cross-frame stack references in Compact; suspension and reload invalidate
  that assumption.
- **27–28:** separate wide `Particle` reads from replacement, Vec input from
  return at 128/129, the two sealed Buffer calls and repeated layout checks for
  current versus retained providers. Keep 0/1024, direct, raw and callback controls.
  Preserve checked Buffer fallback for cancellation or unproved origins and
  Runtime dispatch for unknown interface reply conventions. No implied ABI change.

## Execution performance and integration

[Native](native-execution-architecture-design.md) owns NA05–09. Run NA05-E
workload and regression checks at every affected checkpoint and carry the
evidence into Step 30. Recheck existing LLVM consumers under NA06 whenever
shared facts, layouts, calls or roots change. Regressions block that change.
New LLVM delivery has its own gates.

| Step | Evidence still needed |
| --- | --- |
| **27 · VM and shared execution, NA05/W4** | With JIT off, separate frame transfers, dispatch, calls, field loops, collection operations, JSON and cancellation. Check code size, actual work, retained bindings and individual regressions including cold edges. Keep required polls. |
| **28 · Synchronous JIT, NA07** | Compare current and retained calls, closures, interfaces, actual coverage, sustained ticks, tiered publication and reload latency. Measure W6 on the comparison host first. Isolate each AWFY miss before changing shared code. Require Windows and cross-ABI controls. |
| **Alongside 28 · NI09** | Compare static and reloadable AOT expansion, ordinary Script defaults, repeated offline imports and real retained-body DLL calls. Change a callee and an unrelated body. Keep expiring edges rebindable. Separate offline cost from warm speed. |
| **29 · Async JIT, NA08** | Prove compiled entry and resume through real suspension, wake, collection, cancellation, traps and reload on stripped input. A native cold Future factory or synchronous call inside a drive does not prove native resumption. Keep suspension bookkeeping off synchronous paths. |
| **30 · NA09/NI10** | Integrate VM and native evidence, repeat affected 20–23 cases, run sustained server and retained-update scenarios and require independent review and platform CI. Report external demos separately. |

Score matched hand-written Cranelift at ≤1.10× geometric mean with Native's
per-group limits. For all 14 AWFY cases compare wrapping arithmetic with warmed
default HotSpot: ≤1.30× overall at NA07, ≤1.20× at NA09, micro ≤1.30×,
macro ≤1.80× and **every case <2×** at both stages. Keep checked arithmetic
as an independent regression control. Do not mix policies or machines.

### Emulator workloads for steps 24–28

Count 60 completed frames on both engines, not 120 requested and clamped to 60.
Check NES and GB final state and media hashes. Separate media transfer from
emulation, then allocation, spills, code placement, mapper targets across reload
and fallback by function. For physics, ArenaSim and RayCraft, separate collision
results, joint/behavior dispatch, BVH helper width, float extrema and Vec staging.
Check tick-local entries, signed zero/NaN and actual pixels, not cumulative counts.

## Independent work and open acceptance

### Interpreter performance follow-up

The [interpreter plan](interpreter-performance-plan.md) retains separate misses:

- **IP12:** lifecycle collection timing remains unresolved with and without
  affinity. Separate work and retained shape from uncertainty before tuning.
  **IP13:** reconcile D2–D5 against current entry events, scalar initialization,
  closure layout and sealed-read polling; do not apply obsolete poll changes.
- **IP15:** native timing and finite-operation cleanup remain. Remove only
  cancellation-only chunking at its owner; retain bounded scratch, I/O, size,
  depth, loop and callback protections. **IP17:** the default arrays regression
  is not cleared by a pinned run. Attribute the separate plain-Result P1 array
  and field regressions too.
- **IP20:** no record-specific win met VM and JIT controls. Revisit wide record
  temporaries or short labels only with shared-path attribution or a way to
  avoid per-label Native transitions.
- **Lua parity:** each unchanged matched workload must take ≤1.0× PUC Lua
  5.4.9 time on one machine, with uncertainty near parity. An aggregate, ARM64
  segment or JIT result cannot substitute. Keep the IE23 1.10× and OC10 1.15×
  speed challenges, mixed-width regressions and [CM06 compiler scale, linking
  and peak costs](compiler-mir-modernization-plan.md) separate.

### Bytecode optimization

[BO04 and BO08](bytecode-optimization-plan.md) remain independent of IP12 and
of each other. BO04 has four lifecycle rows above 1.05×; BO08 has two
unrestricted collection misses. Different affinity failures and later BO19
scalar controls do not close them. No further tuning phase is implied.

### Modular bytecode and applications

[BL06](bytecode-size-and-loading-plan.md) still misses Core first/repeat load
and staging and Host first load against MB00. Isolate SDK allocation and
snapshot handoff from decode, verification and Runtime link. Track heap after
adoption through retirement before changing storage or caching.

### Fast compilation and eager startup

The original 500 ms compile/load target was missed; the 1,500 ms startup
budget and later smaller samples do not close it. Further optimization was
declined. If separately reopened, isolate signature environment preparation,
import binding and checked MIR lowering before proposing persistent state.

### Cranelift synchronous execution

Keep cold scalar Storage 26/27 staging distinct from active expansion crossing
32→33 definitions. The earlier staging fix is not an open regression by
default. Recheck both with surviving calls, 128/129 site placement and unchanged
VM layout. Reconcile [JIT review](jit-v2-architecture-design.md) MIR and update
evidence separately. The [codegen proposal](unified-codegen-abstraction-design.md)
still needs decisions on GC placement, LLVM and BX04 sequencing.

Keep residual calls physical. General non-leaf expansion requires measured
residual cost and a separate recovery decision: post-allocation values, frame
capacity, live roots, pending callers, reentry, exact faults, invalidation and
no replay of effects. Delayed initialization is a distinct ABI gate: prove first
exposure under GC, stale sibling handling and the sole parent alias. General VM
inlining, deoptimization and a [nursery redesign](jit-and-nursery-architecture-redesign.md)
are not activated.

### Cranelift AOT deployment

Prove compiler-free Windows x64 DLL entry, not just linking. Reuse ordinary
public SDK handles across successful and rejected updates with actual native
execution, source-free loading and old-generation cleanup. Linux loaders and
cross-compilation are separate. Before registry publication replace workspace
source fingerprints with a packaged build contract.

**[LLVM LA02](llvm-aot-design.md) remains open.** Scalar, direct-call and
managed subsets exist. Run full and deliberately partial Static Windows DLLs
under their entry policies; verify both fallback directions, machine/stack
evidence, invalid bundles, failed publication and update rejection. Check nested
calls, forced collection during reentry and actor reuse. Cranelift's sparse
export directory does not remove LLVM's PE ordinal limit. LA03–09 own remaining
calls, managed coverage, generics/adapters, reload and retirement, optimization,
platforms and large builds. Neither cross-linking nor NA acceptance proves LA.

## Library-owned native collections

### Script collections and concrete Native bindings

**SC performance remains open.** Earlier Native collection (NC) comparisons
are not acceptance for Script collections. Preserve closed Native declarations
and Script ownership. Attribute these costs independently:

1. JSON traversal, cycle checks, tape assembly and Rust re-decoding on identical
   nested input, byte output and failure limits. An aggregate is not builder cost.
2. Script frames versus Buffer dispatch on fixed arrays, direct Buffer, reserved
   Vec and Map hits. Preserve key callbacks, reload and trap effects.
3. Replacement without fresh rows, admission of each new managed value,
   post-GC retention and sparse-capacity scanning.
4. Code, specialization and metadata growth in stripped images; measure
   verification and linking separately.

### Collection follow-ups

Keep content Hash, list APIs, iterator callback choices and ordered collections
with [Std](stdlib-expansion-plan.md). An ordered `IndexSet` collection is not
the indexed-write trait. Transparent Serde collection codecs are separate.
Backing stores beyond `u32::MAX` elements are unscheduled; keep `u64` positions.
Before widening, test both sides of 2³² with zero-width and real payloads,
allocation failure, tracing, offsets, range proofs and ordinary-array footprint.

## Host API and update execution

### Host bulk exchange order

Keep [BX01](host-bulk-data-exchange-design.md) packed UI as the comparison
and Retro-NES as the scalar control. **BX03.2–5 stay paused** after IP20
unless records show a specific benefit or a concrete schema need justifies the
cost. Consider BX02a only for a measured copy/allocation into synchronous
Host storage, BX02b only for producer progress during a live read. Neither
requires the other or records. BX04 JIT and C remain separately gated.

### Host integration follow-ups

- Separate installation services, actor/world data and request deadlines.
  Reject foreign worlds and reused slots; resolve generation-bearing keys
  again after suspension. No Host borrow may span a wait.
- For subscriptions validate installation, signature, actor and captures before
  rooting. Release loans before dispatch and roots exactly once on teardown.
  Drop stale queued events, preserve admitted invocations, and distinguish
  current named handlers from retained closures.
- Keep UI commands on the owning loop. Before non-Copy resources, define
  accounting, traced edges, exclusive edits, closed-loop handling and idempotent
  cleanup during save, failure and GC. Parallel tiles require disjoint loans,
  a completion barrier and revocation on every exit.
- Align text/file/artifact diagnostics without making overlays compiler inputs.
  Separate fallback from invalid code and runtime failure. Open generic aliases
  need compiler evidence, not runtime specialization. Borrowed returns, general
  Rust-backed views, removed reference wrappers and unrestricted payload edits
  are not enabled. Explicit unload, rollback and cross-actor coordination remain
  separate from compatible reload.

**Cancelled, not deferred:** UP03 state snapshots/schema migration, UP04 actor
state replacement and related UP05 integration. Serde does not restore this scope.

## Open review and documentation work

### Expression editing and generic help

[Analyzer source](lsp-architecture-design.md) includes progressive editing,
LSP26 generic signature help, explicit LSP29 missing-arm completion with checked
`todo()`, LSP30 extraction of a proven first operand and LSP31 inlining at a
sole resolved read. Generic help is not argument insertion. Existing `.await`
is not general postfix support. **Source coverage is not a package refresh or
editor acceptance.** Check the actual bundled server and adapter before claiming
delivery. Function extraction needs separate approval of the observable call
boundary; statement regions, multiline templates and multi-use inline are out.

#### Postfix client gate

**Blocked:** LSP27 `.if`, LSP28 `.val`/`.var`/`.return` and LSP29 `.for`/`.match`.
Keep parity without postfix. Neither wide nor split completion edits reliably
protect newly typed text. A shared action lacks a reliable explicit gesture and
same-lifetime write guarantee. Do not repeat it without a changed client signal
or policy. A VS Code-only `.if` command experiment needs separate authorization.

If selected, prove `.if` alone first. Hold refresh while `ready.if` becomes
`ready.ifx` and `ifx.if` becomes `ifx.ifx`. Test real members, incomplete or
invalid operands, dangling `else`, save/batch/automatic paths and both empty and
populated menus. Race delivery with edits, same-text version changes, reopen,
URI, dependency, owner, focus, cursor and model changes, restart and cancellation.
Check committed bytes or refusal, not the version sent. Stop on automatic
application, lost input, partial write or unreachable action. No fallback or
expansion without approval and independent re-review. One host cannot prove parity.

### Editor experience audit

- Recheck incomplete pattern fields without a comma (`Flags { ac .. }`),
  parentheses without an established destination, inaccessible re-export paths,
  glob capture and associated-type fixes. Trait-member rename needs coordinated
  implementation edits. Preserve method lookup and package participation when
  removing imports. Require formatter preservation around damaged selections.
- Measure refresh stalls under A. Check Zed startup/indexing and signature requests
  racing auto-import edits. Recheck language-client restart hooks on upgrades.
  Linked editing is open; a Run lens needs a deliberate gesture and verified
  package, entry and working directory. Marketplace publication is separate.

#### Reproduce and challenge findings

Pin checkout, executable, package, capabilities, settings and original edits.
For each approved editing checkpoint, define an independent expected result.
Replay incremental snippet and plain-client requests in memory. Apply negotiated
edits to original bytes, fill stops and compare changed and untouched targets
and diagnostics with handwritten source. Edit backwards. Check stale requests,
cancellation and atomicity; test values, traps and effects when evaluation changes.
Require independent adversarial review and replay of fixes at every checkpoint.
Check warm requests for repeated analysis before claiming speedups. Use bounded
stdio only for process questions.

No GUI or package refresh by default. Only the lead may batch an otherwise
unanswerable host question (physical Tab, filtering, selection or undo): one bounded isolated
session per necessary editor for the entire review, Zed first if either suffices.
Verify starting text and caret. No installs, global input, user sessions or
retries. Stop on timeout or unexpected input. Distinguish commands from keys.

## Review follow-up order

[Review](review.md) owns individual findings. Reproduce unresolved behavior
before changing architecture; these are not automatically scheduled phases.

- **SA11 — deferred by the user.** Do not remove declaration or ADT self IDs by
  assumption. Preserve local-function reservation/finalization, independent bodies,
  record origins and physical import sites. Block-local structs still need scope
  and identity rules of their own.
- **SA21 — call costs only.** Separate reusable registration and type preparation
  from invocation authority, duplicate result conversion, frame-local versus
  escaping roots and typed-call costs. Preserve loans, generation checks and
  converter effects. Readonly collections are not Host borrow capabilities.
- **SA23 — deferred.** Move duplicated scalar facts only at the Types/HIR owner.
  Keep numeric classification, heap representation and constant policy distinct:
  `Never` is neither heap-backed nor const-safe. Do not reopen SA24 trait bounds.
- Keep Default derivation, enum selection, field initializers, Host/view update
  and direct Host destructuring separate. Any Host projections need explicit
  checked access. Blanket interface self-conformance and broader associated-type
  solving do not follow from generic interface construction.
- Recheck raw-kind safety, prepared-JIT policy, search budgets and cancellation
  against current owners. Do not reopen the old R7 scheduler or R8 navigation
  cache issue merely because compiler scaling and invalidation remain open.

### Cross-layer audit follow-ups

Use the [architecture audit](architecture-audit/README.md) as hypotheses.
Recheck remaining closure signatures, URI clipping, VM entry and task resume
for duplicate proofs. Compare error order and work removed. At 23 measure
Watch aliases and Buffer prefix reads with different loans, holes, cancellation
and GC. Check [collector review](gc-implementation-redteam-review.md) findings
individually, including M3 against current fixes. The architecture viewer stays
paused at P2; it is not an acceptance gate.

### HIR storage and attribute refactor

[HIR review](hir-model-review.md) retains declaration-input items 4–5 and 7–9;
check item 6 at Runtime-only positional registration. Reassess visibility,
reverse lookup, trait applicability, normalization, helper/test ownership and
copied-source consumers. Complete private import/namespace/solver documentation
including `PerNamespace`, `LookupOutcome` and work/limit records. Measure line
indexing, UTF-16 conversion, retained prefix copying and cross-Runtime metadata
before changing storage. Adversarial hashing needs a separate end-to-end review.

#### Typed AST performance follow-up

Measure logical `descendants()` versus `visit_owned()` on real lint and query
work, preserving authored order, cancellation and child scopes. **SY04 inactive:**
require material current AST allocation/CPU attribution before a single-family
prototype. Compare AST and HIR time, memory and wasm32 layout; parse/drop alone
is insufficient. Defer wide-tuple lookahead memoization until seen in real inputs.

#### Sema catalog and body-checking performance

**SE05 unscheduled.** Require real fallback-heavy bodies dominated by repeated
`solve_root` before replacing checkpoints. Audit early fact writers, branch
joins before defaulting, bidirectional closure inference and ordered per-arm
errors first. Measure field occupancy before packing body tables; keep hot
scalars and sparse single-body queries. Compare frozen dense rows and nominal
or bound storage by allocations and retained bytes. Naming cleanup is separate.

### Native model replacement

Rebase declaration error ownership on authored inputs before implementation.
[Provider products](native-model-design.md), prebuild versus generated code,
HOST/TARGET bootstrap, field adapters, preparation caches and automatic discovery
remain separate. Share declaration traversal only where acquisition and HIR agree;
pair source and lowering inside the owning graph, not a cross-layer parse cache.

### Runtime execution model review

**R13:** distinguish type/layout-only holders from executable leases over
1/16/128 generations. Measure after final release; version tokens alone do not
retire code. Review independent sessions, abandoned owners, scheduling and
retained graphs separately. General managed, mutual and async tail replacement
needs checked root/result handoff, current-target fallback and measured benefit.
Review pending native frame overlap, root publication before collection,
cancellation and publication lock order. These are safety questions, not
established lost roots or deadlocks.

#### Object storage overhead

Owner elision stays deferred. Revisit per-layout grouping only with a model
that keeps sparse overhead within +5% without a second storage engine.
Arbitrary traced Rust payloads require a separate provider contract for source
protection, tracing, accounting and unwinding, not an extension of `NativeData`.

### Compact Runtime follow-ups

Keep A1/P0.4 paused. Before pruning executable inventory distinguish visible
source, proof dependencies, reflection and publication members. Test A→B→C
with a genuinely absent old Native import, retained Core Script targets,
bidirectional Std reload, tampered cohorts and standalone inspection. Do not
infer reachability solely from surviving instructions. Additional callable
adaptation, open vtables or associated families need producer, independent
verifier, retained-demand, attachment and execution evidence together.
Compiler-emitted specialization versus preparation is a separate experiment;
hold hot layout fixed. Cold error detail and error-path timing remain unmeasured.

## Known failures to reconcile

These are **reported witnesses, not a current failure count**. Some old tests
moved or disappeared. Map each to a nonempty current selection with the same
feature, route and assertion, or record missing coverage at its owner. Distinguish
setup failures from the intended rejection. Do not weaken an oracle, infer a fix
from unrelated CI or count absent cases as passed.

| Owner | Distinguishing failure or missing evidence |
| --- | --- |
| Analyzer and Sema | `auto_import_limit_applies_after_checked_selection_and_is_retriggerable` assumes `fu` cannot match `RangeFull`; `invalid_write_indexes_preserve_target_context_and_projected_members` loses `Cell<T>` after a boolean index. Neither is a postfix defect. Recheck local associated-function type arguments (E0203 wording) and generic module values (missing E0107/E0205). |
| Navigation and invalidation | Grouped and repeated-`super` prefixes returned unwanted hits. Check imported constants without retargeting aliases and inferred foreign fields through unchanged facades using snapshot-local IDs. Distinguish the repaired Native dependency route. |
| [Frontend FA02/FA05](frontend-and-identity-architecture-plan.md) | Recheck package-batch incompatible-update classification separately from detached MIR `MissingBinding("requested output module")`; async provenance setup lacked task/prelude bindings. Check root generic impl overlap, specialized bounds, transitive Core artifact membership and wildcard `pkg::facade::cmp` resolution. |
| Identity, coherence and lint | Retained scope/exact trait parent and unused linked-header coherence witnesses hit orphan checks before their intended boundary. Async-block capture imported `Future` without Core. Recheck the formatting override, canonical member docs and shared/interface provenance fixtures, including `make_shared` returning `i32` instead of `Shared<i32>`. |
| Executable admission | Reproduce accepted forged constraint operation (case 3) and cleared trait references independently. Check nested signature final-load contract mismatch, unknown/wrong Native entry rejected before provider loading and unavailable source-only function queries. Preserve negative proof checks. |
| Compiler and MIR | Isolate aggregate instance accounting at limit 4, generic shared Add missing a checked callable requirement and multiple constrained/unconstrained Option or Result impls producing `InvalidInstance`. Recheck foreign shared aggregate return (invalid access flow) and direct symbolic tuple coercion (`InvalidPublicAbi`) through source and stripped execution. |
| Closure calls | Direct projected `Cell<i32>` argument rejected where `Fn::call` worked; generic `duplicate<T>` identity closure reached MIR `InvalidGraph` without an update expression. Triage normalization and closure environments separately. A provider callback fixture used reserved alias `native` (E0008), never reaching capture/heap assertions. |
| Std and Runtime | Recheck reentry depth cleanup, managed root counts, UTF-8 wide slices, both GC safepoints and wide-repeat backing allocation. Keep foreign enum layout rejection distinct from managed replacement and applied-handle accounting. Reconcile formerly provider-blocked collection and interface-result cases against restored Script providers. |

## Toolchain distribution and modes

### Package acceptance and follow-ups

Check `/` plus `add.kgr` without manufacturing `//add.kgr` or admitting UNC.
Measure the unverified <20 ms fresh warm-start goal for 14/29-module applications
on VM and tiered JIT. Separate disabled, cold and warm cache, discovery, link,
first reload, refresh, baseline memory and idle watch reads. Remote registry/Git
acquisition and publication, dependency-update syntax and simultaneous family
versions are queued, not current package guarantees.

- Keep script tests serial; `-j` controls compilation only. ST06 needs a material
  CPU-bound win, invocation-owned print/log capture, bounded ordered UTF-8 output
  behind a slow first case, isolation, cancellation versus skipped work and
  cleanup on worker/writer failure. Thread-local capture alone is insufficient.
- Measure project formatting before sharing acquisition parses. Preserve failed
  discovery before writeback. On-type formatting, import sorting, comment reflow,
  skip regions, stdin overlays, daemon, autofix and [additional lints](check-and-lint-architecture-design.md)
  are separate from build watch. KBC disassembly does not imply decompilation,
  malformed-input browsing, MIR/native inspection or an editor protocol.
- [REPL](repl-design.md) needs snippet ownership, reset and redefinition rules.
  Invalid input must not commit; traps preserve completed effects. Public function
  selection, argument forwarding and standalone provider discovery need explicit
  mode contracts. Legacy analyzer repository removal needs separate authorization
  and preservation review.

### Language documentation website

Verify both locales, project-base links, metadata, search, nested assets and 404
against the exact products. Recheck the reported Host-guide content failures and
[selector-parser advisory](https://github.com/advisories/GHSA-rj75-hqrm-r3gf)
against the current lock; no incompatible override. Reassess before untrusted CSS
or plugins. [Site](../site/README.md) publication, settings and deployment require
separate authorization. Keep source-build instructions until a usable release.

### Browser WASM execution

Check source and source-free products in real Chromium and Workers: cold transfer,
compile/load, warm repeat, cancellation, Stop/Reset and fresh-instance recovery.
Record exact served revision, profile, MIME and caching. Fault wrappers do not
prove Rust panic cleanup. Other browsers, permanent engine reuse, hard quotas,
external wake providers, threads, WASI, live reload and WASM codegen are separate.

## Verification and open CI acceptance

Follow [repository policy](../AGENTS.md) and [testing guidance](testing.md).
Use focused local contracts. Full workspace tests and exhaustive feature,
backend and platform matrices belong to CI on the candidate revision. Check
skipped downstream jobs and actual test selection, not just workflow status.

| Gate | Coverage still required |
| --- | --- |
| Rust and distribution | Workspace, structure, formatting, strict Clippy, ignored formatter and syntax inventories, async example, isolated SDK consumers including source-disabled and mixed artifacts, CLI with and without JIT. Check standalone executor and fixture production without workspace feature unification. |
| Compact and language execution | Verify independent Compact production, editing and instrumentation. Execute [Chapter 14](spec/bytecode/conformance.md) without source. Run the [language inventory](testing.md): require VM and actual native execution after stripped loading for routed cases, including interpolation. |
| Core, registration and derive | Zero-provider and frontend-free consumers, all bundled image/map pairs including `std-log`, LF/CRLF ingestion, declared bindings versus installation, malformed proofs, derive `compact-jit`, `windows-aot` and site checks. Keep static LLVM separate. |
| Native and GC | Windows x64 compiler-free DLLs, macOS ARM64 and Linux JIT, actual transfers, pinned Miri including BX01 loans, GC stress, sanitizer and broader Host coverage. A timed-out Miri case is unverified. W6 local evidence does not close W3/W5 or CI. |
| Files and processes | Unix symlink and process paths, signed CLI exits, Windows junctions and symlink-capable writeback (OS 1314 blocked local assertions), cancellation and cleanup. |
| Editors and Pages | Clean Linux install, packaged VS Code and Zed, native Node 24 capture tests with supported build tools, pinned WASI SDK 34 staging, actual hosts, visual themes and remote workspace checks. Verify static, async, text and struct-update grammar. Run Linux/Node 24 Pages with cold acquisition and exact product provenance. |

### Range values and iteration

RG1–5 are in source; complete matrix acceptance remains open. Check six Core
value forms, stripped/split admission, installed iteration versus fallback,
endpoint overflow, cancellation modes, suspended roots and retained calls.
Rebuild affected images, products, patch bases and caches together. No live
representation migration. Keep residual transfers in 24–28.

### Indexed replacement protocol

IX1–3 are implemented, not CI-certified. Reconcile the missing `IndexSet` import
in `core_only_client_imports_the_authored_traits_selected_by_language_roles`.
Run `custom-list-receiver.kgr` with its actual `test::probe` provider; isolated
E0101 does not exercise it. Check exact `IndexSet<K,V>` selection, once-only
root/key/RHS, no final getter for plain writes, compound read after RHS, no setter
on failure and no writeback of intermediate objects. Include GC, reentry and reload.

### Numeric standard library

Wire representative numeric and float contracts into Windows and browser/WASM
jobs; Linux and standalone selections do not cover them. Preserve checked and
wrapping controls and source-free execution. No new numeric types or global RNG.

### Strongly typed syntax CI acceptance

**Current failure:** `cargo test -p kagari-syntax --lib -- binding_patterns_preserve_direct_children_and_whole_initializer`.
The parser rejects explicit pattern type arguments in `Option::<i32>::Some(item)`.
The syntax test owner must reconcile the stale positive case while preserving
direct-child and whole-initializer coverage.

Replay retained recovery/trivia seeds and run Linux sanitizer coverage on both
push and pull-request paths. Check exact token ownership, recovered roles,
formatter rejection, dependent HIR ranges and editor inventories. Bounded local
fuzzing is not exhaustive. Keep the Windows [structure checker upgrade gate](structure-checks.md).

### Continuous verification and automated testing

[CV01–06](continuous-verification-design.md) remain open. Compare narrower
default members on Linux and Windows. Assert loop cancellation on each backend,
replay injected root failures and distinguish seed smoke from exploration by
stage, backend and fallback. Keep Phase B generation deferred. Preserve CV04
seed 13; at 28 attribute the four-to-five helper transition, deferred first use
and nested calls. Complete reduced independent replay and fixed-host/cross-engine
checks alongside 27–30. Minimize and replay frontend failures. Preserve first
observation time across delayed issue reporting; add Linux supervisor/reporter
and explicit GC-stress occupancy, reentry and resume regressions.

### Test execution cost

[Preparation](test-preparation-plan.md) still needs matched time and retention
measurements. Separate SDK teardown heap waits and proof-catalog reconstruction
from retained HIR, long individual cases and CLI child work. Preserve fresh
mutable state. TP10–13 directory work stays deferred; no whole-suite speedup
or allocator change follows from filtered samples.

## Other queued designs

These require separate selection. Use the linked plans for entry criteria.

| Proposal | Boundary before implementation |
| --- | --- |
| [Interface type tests and downcast](interface-downcast-plan.md) · DC01–04 | Refresh storage inventory; settle nominal identity, applied arguments, invalid handles, Host exclusion and cross-version provenance. Reflection is not downcast. |
| [Debugger](debugger-design.md), [observability](runtime-observability-design.md) and [reflection](reflection-architecture-design.md) | Observed driving and parked watches do not provide interactive pause or DAP. Keep shared snippet evaluation, JIT coexistence, CT3/Serde and RF metadata/access separate. |
| Fixed-size value arrays | Specify length in the type and measure copy/stack cost before placement. Preserve shared arrays. Ordinary struct scalar packing is a separate post-30 question. |
| Async and Host extensions | Task/TaskScope ownership, async Rust closure registration, dynamic/race/timeout composition, generated views and static-watch UI remain separate. |
| [Bytecode protection](bytecode-protection-design.md) · BP01–05 | Deferred. Host owns sealing and opening; preserve independent verification, symbol maps, cancellation and reload. |
| [Transient live-ops scripts](transient-script-design.md) · TS01–05 | Unstarted. Keep overlay lifetime separate from global publication. TS05 waits for checked symbols without upstream syntax replay. Independent cross-installation linking requires explicit authority, no new game specialization and retained-call cleanup. |
| [C ABI and bindings](c-abi-and-ffi-design.md) · FFI01–06 | Unstarted. Reconcile initial installation versus patch publication first. Keep the ABI above the Rust SDK with explicit handle, callback, panic and async ownership. |
