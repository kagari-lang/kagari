# 00 · Kagari architecture review

## Status and links

**Seven decisions across fourteen subsystems.** Start with [task retirement](architecture/async-and-scheduling.md)
and [Host installation](architecture/host-and-sdk.md), then establish which optimized
allocations the collector can actually test. Keep existing execution and W6 as
controls. Each fact needs an owner, a validity boundary and an explicit last reader.

[Integrated measurements](../../performance/architecture.md) used `5400d80c9`;
`1659996be` supplies [replayable witnesses](../../../benchmarks/architecture.md#integrated-witnesses).
The earlier `abde5a652` source references describe the same production code.
No candidate below was benchmarked as a replacement in those runs.

The fourteen reviews below recommend boundaries, not fourteen new packages or
an approved migration. [Goals](../../project_goal.md), [current ownership](../../architecture.md),
[specifications](../../README.md) and [roadmap](../../implementation-roadmap.md) remain authoritative.
[Open findings](../../review.md) are not all reproduced failures. Distinguish
source evidence and [recorded workloads](../../performance-baseline.md) from
standalone experiments. No new Kagari throughput, pause or AWFY result is implied.

## Goal and non-goals

Make idiomatic, expressive scripts efficient across short tools, interactive
extensions, data processing, simulations and long-running services. A user should
not have to replace a generic traversal with a handwritten loop, expose storage
as an API, avoid closures or give up useful diagnostics to get predictable costs.
Preserve the embedded model: typed Host capabilities, one exclusive actor driver,
independent executable admission and compatible updates. None requires every
client to install Std, use JIT, carry a source compiler or run a game loop.

| Product question | Matched comparison | Do not trade away |
| --- | --- | --- |
| Can a small tool start quickly? | Source vs stripped artifact; first useful result vs repeated invocation | Diagnostics, failed-load isolation, source-free interpreter and AOT loader |
| Can a library expose expressive APIs? | Generic iterator + capturing callback vs equivalent explicit loop, including empty and early exit; concrete vs erased receiver | Witnesses, evaluation order, object identity, error location and code size |
| Can an editor or plugin respond promptly? | Edit an incomplete generic call, then change a supplier; ready queue with and without a slow sibling | Correct negative answers, stale-result rejection, cancellation and explicit drive semantics |
| Can a data job run efficiently? | Parse, transform and return a batch; separate strings, collection representation and Host conversion | UTF-8, aliasing, quota behavior and partial effects |
| Can a service run for months? | Persistent graph and transient churn, many actors, reload with an old closure or pending task | Pause tails, memory after last release, first call after change and warm throughput |

[AWFY](../../performance/architecture/native.md) is a comparative control, not a proxy for all five.
Full-native execution does not price object initialization, preserving live state
at calls or tracing retained objects. Test these costs separately.

## Key decisions and invariants

### Discussion order and subsystem conclusions

Choose a **question** first. The first column is discussion order, not a new
roadmap. Two-digit links name enduring subsystem owners. Open a row independently;
only the safety conditions below constrain when an experiment can become a product.

| Order | Design | Recommendation and discriminating control | Standalone model |
| --- | --- | --- | --- |
| **1 · Who must finish a cancelled call?** | [10 · Async and scheduling](architecture/async-and-scheduling.md) | Keep a weak wake route for the lifetime of each ticket. Recheck at park. A retained token can cancel **after** park; a broken subscriber must not strand its peers. | [`scheduler_turn.rs`](../../../benchmarks/tools/scheduler_turn.rs) |
| 1 | [13 · Host and SDK](architecture/host-and-sdk.md) | Generated adapters determine Rust arity; installation matches exact ordered parameters and policy. Remove the conflicting total count, not the receiver or loan checks. | [`host_adapter.rs`](../../../benchmarks/tools/host_adapter.rs) |
| 1 | [06 · Linking and code management](architecture/linking-and-code-management.md) | Retire the task before releasing its selection. Separate route removal, detached-row sweep and last batch reader. Test both rolling edits and pressure without edits. | [`code_retirement.rs`](../../../benchmarks/tools/code_retirement.rs) |
| **2 · Can we test a fast claim safely?** | [09 · Heap and GC](architecture/managed-memory.md) | Check the last valid borrow and final machine stores. After stress tracing, reload **inputs** at the same PC. A slow-only pass or a second poll on a miss fails the experiment. | [`allocation_runs.rs`](../../../benchmarks/tools/allocation_runs.rs) |
| **3 · Who completes a new object?** | [08 · Object and value model](architecture/object-and-value-model.md) · [Storage](architecture/value-storage.md) | Cancel the `reserve_repeat_ref` uninitialized-tail C-ABI callback (~0.7% gain); compete inline JIT dynamic allocation (enhanced W6 inline class + 80/96 B vs non-moving Immix 32 KiB bump) in [Topic 2 Stage 2](gc-heap-and-collections.md). Keep admission, identity and pressure fixed; test scalar `Product` packing separately from VM temporaries. | [`value_layout.rs`](../../../benchmarks/tools/value_layout.rs) |
| **4 · What must a Native call expose?** | [07 · Engine and VM](architecture/execution-engine.md) · [Data model](architecture/execution-data-model.md) | Keep independent frames and unify the semantic transition contract (`BridgeSink`, logical Guard watermark, replayable roots). Prioritize Cranelift JIT `UserStackMap` + FP segments (with simplified fixed-cursor shadow roots as fallback), preserving the last-use receiver, each caller alias and exact fault site. | [`activation_handoff.py`](../../../benchmarks/tools/activation_handoff.py) · [`execution_storage.rs`](../../../benchmarks/tools/execution_storage.rs) |
| 4 | [11 · Native optimizer](architecture/native-optimizer.md) | Derive call maps from the final graph. Freeze expansion during comparison; invalidate affected callers on changed assumptions. A stale register can survive correct bank writeback. | [`optimizer_commit.rs`](../../../benchmarks/tools/optimizer_commit.rs) |
| 4 | [12 · ABI and backends](architecture/native-backends.md) | Prove the [private ABI](native-call-abi.md) on final routes. Isolate adapter cost from publication cost. No collection with unpublished frames through production entry. | [`backend_admission.rs`](../../../benchmarks/tools/backend_admission.rs) |
| **5 · When does memory work get paid?** | [09a · Pacing](architecture/collection-pacing.md) · [Idle capacity](architecture/managed-memory.md#p1--release-capacity-at-the-right-owner) | Keep W6 as control. Measure service through cycle completion, not only the first call. Separate object reachability, page occupancy and retained registration capacity. | [`gc_pacing.rs`](../../../benchmarks/tools/gc_pacing.rs) |
| **6 · Which checks survive an edit?** | [05 · Build and incremental](architecture/build-and-incremental.md) | Land Trial A (P0: defer old admission past edit eligibility) and Trial B (P1: frozen retry with exact payload promotion), then replace transitional `KQRY\x01` caps with sharded per-module/package segments (P2) and 10M arena/streaming cuts (P3) in [Topic 7](ten-million-loc-build-scale.md). A cache miss must not change publication arbitration. | [`build_reuse.rs`](../../../benchmarks/tools/build_reuse.rs) |
| 6 | [02 · Frontend and tools](architecture/frontend-and-semantics.md) | Fix three reproduced P0 correctness cliffs first (iterative flat chains, `constrain_declared_bound` disjoint-head probing, HIR-owner default-method `Self` bounds), then unify Sema/Analyzer `MemberQuery` (P1a) and resident `AnyTrait(H)` reads (P1b) in [Topic 6](frontend-sema-lsp.md). Validate reads including absence against the full view and rebuild diagnostic order. | [`semantic_reads.rs`](../../../benchmarks/tools/semantic_reads.rs) |
| 6 | [03 · Compiler and MIR](architecture/compiler-and-mir.md) | Share checked supplier facts, not consumer demand. Preserve pre-optimization demand even when a call disappears. | [`mir_demand.rs`](../../../benchmarks/tools/mir_demand.rs) |
| 6 | [04 · Compact and verification](architecture/bytecode-and-verification.md) | Reuse an immutable seal only in scope. A fresh process still admits independent bytes and actual suppliers. Do not bypass verification to improve startup. | [`verified_facts.rs`](../../../benchmarks/tools/verified_facts.rs) |
| 6 | [01 · Identity and types](architecture/identity-and-types.md) | Keep structural equality separate from current installation, origin and authority. No representation migration on timing evidence alone. | [`type_identity.rs`](../../../benchmarks/tools/type_identity.rs) |
| **7 · What belongs in the library?** | [14 · Core, Alloc and Std](architecture/standard-library.md) | Keep map policy in Script. Reset one position only when empty with exactly one used bucket. Erasing the last key can leave older tombstones. | [`collection_storage.rs`](../../../benchmarks/tools/collection_storage.rs) |

The [wait and wake failures](../../review/runtime.md#wait-handoff-and-cleanup-source-questions)
and [Host count mismatch](../../review.md#embedding-and-tooling-gaps) are reproduced.
[GC H2](../../review/gc.md#high-priority) is a coverage gap, not observed corruption.
H1 remains open: the Rust sequences do not prove generated accesses safe.

Run [the model suite](../../../benchmarks/tools/architecture_models.py) from the root:
`uv run python benchmarks/tools/architecture_models.py 09 12` for selected topics
or omit IDs for all. This runs correctness controls, **not** timings, integrated
Kagari tests or a CI matrix. See separate [layout](../../performance/values.md#independent-scalar-layout-controls)
and [reservation](../../performance/native-workloads.md#independent-reservation-controls)
measurements for the two synthetic timing comparisons.

### 1. Compilation and delivery

```text
captured source + declaration views -> HIR -> Sema -> checked program
  -> concrete demand + MIR -> Compact <- independent writer / edited artifact
                                  |
                         independent verification
                                  |
             verified facts + installed choices -> VM plan
                         |                     -> linked native input -> JIT
                         + offline constraints -> AOT build -> separate admission
```

Keep two optimization domains, not two definitions of execution. MIR may transform
facts true for the portable result. Codegen may exploit installed or deployment
facts within their validity and record dependencies. Link preparation can also
choose a cheaper representation for **either** engine. It does not follow that
all recognized patterns must move to MIR or that every implementation of Compact
needs a Native optimizer. Never replay Sema to verify an independent graph.

**Counterexample:** `CodePreparation::Jit` is also used by [initial VM links](../../../crates/kagari-runtime/src/code.rs)
with [compilation disabled](../../../crates/kagari-runtime/src/code/compiled.rs).
[VM control preparation](../../../crates/kagari-runtime/src/code/control.rs) consumes counted iteration.
To replace `next`, prove both the installed chain and local cursor privacy.
An edited `next` with the same signature or two aliases of one cursor defeat different
proofs. Keep the ordinary route. This revises the JIT-only premise of the
[earlier optimization proposal](compiler-optimization.md).

### 2. Package graph and responsibility map

```text
consumers -> prerequisites (selected production edges)
analyzer -> lint -> sema -> hir -> syntax -> source -> base
compiler -> mir  -> exec -> types -> base
         -> bytecode -> exec + image-data
runtime  -> core-image -> bytecode
         -> bytecode + exec
machine backends -> codegen -> exec
SDK -> runtime + optional source / backend / library products
```

The [workspace](../../../Cargo.toml) has 31 packages. The middle column below lists direct
internal normal/build dependencies including optional `?` edges across manifests,
not dev dependencies or a single resolved build. Omit `kagari-` in that column;
`SDK` means `kagari`. The last column is a **recommended boundary**, not a request
to add every dependency shown or an assertion that the boundary is already clean.

| Package | Current internal inputs | Own / keep out |
| --- | --- | --- |
| `kagari-base` | — | Names, spans, cancellation and common mechanisms; no type, heap or execution policy. |
| `kagari-types` | base | Semantic types, signatures, binders, roles and numeric rules; no installed rights or storage addresses. |
| `kagari-source` | base | Immutable documents, revisions, scopes and coordinates; no package acquisition. |
| `kagari-package` | base, source, syntax | Selection, discovery and aliases; no platform installation or specialization. |
| `kagari-syntax` | base, source | Lossless parsing and recovery; no resolution. |
| `kagari-hir` | base, source, syntax, types | Structural nodes, namespaces and origin mapping; no executable authority. |
| `kagari-sema` | base, hir, source, syntax, types | Inference, trait selection, checked answers and read dependencies; no SDK, Exec or editor policy. |
| `kagari-format` | base, source, syntax | Trivia and formatting; no semantic prerequisite. |
| `kagari-lint` | base, hir, sema, source, syntax, types | Diagnostics policy over checked queries, not a solver. |
| `kagari-reflect` | base, hir, sema, source, types | Source declaration views; no runtime access grants. |
| `kagari-analyzer` | base, core-source, format, hir, lint, package, sema, source, std-source, syntax, types | Overlays, request freshness, navigation and edits; consume Sema classification. |
| `kagari-exec` | base, types | Shared executable vocabulary, pure layout rules, ABI and admitted image descriptions; exclude optimizer scratch and live owners. |
| `kagari-mir` | base, exec, types | Typed control flow, legality, validation and local optimization; no installed-version assumptions. |
| `kagari-compiler` | base, bytecode, core-image?, exec, hir?, mir, sema?, source?, syntax?, types | Demand, placement, lowering and emission; no live installation, cache store or backend policy. |
| `kagari-bytecode` | base, exec, image-data, types | Portable data, relocation, verification and checked projection; split scoped preparation internally, not into a compiler dependency. |
| `kagari-runtime` | base, bytecode, core-image, exec, types | Installation, publication, actor state, execution, GC and authority; no source, machine compiler or optimization passes. |
| `kagari-codegen` | base, exec, types | Editable Native graph, optimization, effects and physical obligations; no actor access or provider selection. |
| `kagari-codegen-cranelift` | base, codegen, exec, types | Cranelift JIT and reloadable AOT placement, emission and evidence; no independent language policy. |
| `kagari-codegen-llvm` | base, codegen, exec, types | LLVM AOT lowering, supported subset and final stack proof; no implicit JIT parity. |
| `kagari-core-source` | base, source | Authored Core/Alloc inputs and Script bodies; no installed adapters. |
| `kagari-std-profile` | — | Std group selection vocabulary; no callbacks. |
| `kagari-std-source` | base, source, std-profile | Std source, collection algorithms and prelude; no raw heap access. |
| `kagari-image-data` | — | Immutable bundled bytes; bytes alone grant no authority. |
| `kagari-core-image` | base, bytecode, exec, image-data | Core/Alloc image and correspondence evidence; no actor policy. |
| `kagari-stdlib` | base, bytecode, core-image, exec, image-data, runtime, source?, std-profile, std-source?, types | Selected Std bindings and services, not collection membership or a universal runtime dependency. |
| `kagari-derive` | — | Generate typed adapters and schemas; no installation rights. |
| `kagari` | base, bytecode, core-image, exec, runtime, types; codegen?, codegen-cranelift?, codegen-llvm?, compiler?, core-source?, derive?, hir?, mir?, package?, sema?, source?, stdlib?, syntax? | Compose products, seal registration, coordinate requests and updates; no second verifier, VM or solver. |
| `kagari-cli` | SDK, base, bytecode, format, lint, package, runtime, source, stdlib, syntax, types | Store, options, project IO and presentation; no separate compilation semantics. |
| `kagari-web` | SDK?, base, bytecode, runtime, source?, stdlib, types | Browser transport, worker lifecycle and bounded output; no second scheduler or native requirement. |
| `kagari-bench` | SDK, base, bytecode, codegen-cranelift?, exec, runtime, source, stdlib, types | Workloads, attribution and result checks; no production specialization. |
| `kagari-syntax-fuzz` | base; SDK?, bytecode?, codegen-cranelift?, compiler?, exec?, format?, runtime?, sema?, source?, stdlib?, syntax?, types? | Independent malformed/edited inputs and differential oracles; no production dependency on test machinery. |

**Dependency vetoes.** Keep [feature boundaries](../../../scripts/check_features.py): no Runtime or
Exec in analysis, no source frontend or backend in the standalone interpreter or
AOT loader, no source compiler in source-free JIT. `native`, `jit`, `aot-build`
and `aot-load` are [distinct SDK choices](../../../crates/kagari/Cargo.toml). An adapter
may select capabilities, not silently extend them. Moving a module is not worth a
new reverse edge, duplicate opcode taxonomy or a permanent forwarding layer.

### 3. Owners and last use

```text
source revision -> checked answers -> compilation request -> delivery
installation -> revision -> slots, providers and definitions
actor -> adopted view + static cells + heap + Host store + ready/parked tasks
turn -> admitted activations -> live roots, loans and selected code leases
closure / Future / parked work -> selected body, provider and environment
machine allocation <- published entries and remaining readers
```

A source session can retain inputs for the next edit, not to make a running
function meaningful. A type holder needs readable metadata, not authorization
to enter old code. A root protects an object from collection, not a Host capability
from revocation. A wake signals work, not permission to enter the actor. An
admitted frame may outlive its entry's discoverability. Measure last **reader**
release separately from last dispatch; [R13](../../review.md#r13--type-and-layout-provenance-retains-retired-code)
remains a lifetime question rather than a confirmed leak.

### 4. One activation contract, several storage formats

```text
VM or generated caller -> select and check -> execute -> commit once or unwind
                             |                  |
                       pre-entry miss     actual Runtime transfer
                             |                  +-> GC: enumerable live roots
                    eligible fallback           +-> Host: authority, loans, reentry
                    with evaluated inputs       +-> inspection: physical callers
                                                +-> fault: exact logical operation
```

For `parent[i] = build(next_length())`, keep the parent alive and preserve the
advanced seed on an allocation miss. Reacquire derived addresses after transfer.
A helper that can use reserved space need not collect; a call with no roots can
still need stack admission. In [the scheduler](../../../crates/kagari-codegen/src/compact/physical/call.rs)
recursive cycles become `DuringCall`; [the helper](../../../crates/kagari-runtime/src/vm/jit.rs)
publishes pending callers on an actual transition, **not on every recursive edge**.
Compare rootless recursion to recursion with one continuing parent, an inspectable
child and a reentrant Host call. Change neither W6 nor inlining in this comparison.

**Resolve the shared-crate conflict.** [Exec's `NativeSsa`](../../../crates/kagari-exec/src/jit.rs)
contains a working set even though [Codegen admission](../../../crates/kagari-codegen/src/compact/graph/check.rs)
rejects optimizer-only forms in incoming projections. Keep immutable input and
final site descriptions shared. Bytecode constructs the former from checked flow;
Codegen owns the intervening edits, optimization budgets and invalidated proofs;
targets prove actual placement; Runtime admits the latter. Test the split on a
single speculative call before moving more types. Do not move all of `exec/jit`
or `bytecode/native`, or require VM clients to link Codegen.

### 5. Two independent publication paths

```text
patch + exact predecessor -> verify compatibility -> commit revision -> outer adoption
selected immutable inputs -> compile -> check destination and facts -> publish native rows
changed facts -> invalidate consumers -> remove from selection -> last reader -> reclaim
```

Ordinary calls use the adopted view, including inside old code. Saved lexical
work keeps its selection. Reentry does not adopt a different turn. A worker can
publish without an edit; a valid edit need not invalidate every native entry.
In `[ordinary, resume, ordinary]`, wire 2 is ordinary slot 1. Share the filtered
enumeration between [directory](../../../crates/kagari-bytecode/src/patch/directory.rs)
and [Runtime](../../../crates/kagari-runtime/src/code/slots.rs); keep authority, dispatch
and lifetime checks independent. Both currently agree. No extra global index.

## Remaining steps and acceptance

### Cross-system review

These are discriminating checks for future changes. Links identify the existing
witness or implementation to extend; a row does not assert integrated coverage.

| Scenario | What must hold across owners | What distinguishes the alternatives |
| --- | --- | --- |
| [Integer call](../../../crates/kagari-codegen-cranelift/src/jit/compact/tests/calls.rs) | MIR preserves checked or wrapping policy; VM and machine return the same bits or fail at the callee. | Deny entry at the caller separately; never rerun a started callee. |
| [Recursive search](native-call-abi.md) | Machine headroom remains checked even with no collecting descendants. | Count private edges, exposed roots, pending publications and actual stack exhaustion separately. |
| [Construct and store](../../../crates/kagari/tests/compact_jit/pending.rs) | Staged operands survive collection, parent stays rooted and the barrier follows the committed write. | Fail the second allocation; no repeated seed advance, partial result or lost old edge. |
| [Capturing callback](../../../crates/kagari/tests/compact_jit/materialization.rs) | Identity, mutation and captures survive escape; empty traversal may avoid an unobservable temporary. | Compare empty, first hit, erased callback and guard miss; count physical objects, not only helpers. |
| [Generic traversal](../../../crates/kagari/tests/compact_composition/fixed_library.rs) | Demand retains selected witnesses; link validates the installed iterator; VM and native use their own maps. | Change only a transitive helper, share a cursor or hit inclusive MAX; keep the original call when proof fails. |
| [Host reentry](../../../crates/kagari/tests/compact_jit/effect_calls.rs) | Outer roots and borrowed authority survive a nested drive; unwind only the inner suffix on a handled fault. | Inject GC, conflicting loans, panic and sticky cancellation; check exact committed effects and released state. |
| [Park, GC, patch, resume](../../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs) | Own the operand, live continuation and exact body even while the scheduler temporarily removes the task. | Check one wake, cancellation, failed restore, old body and new inner call. Count actual resume PCs, not nearby JIT entries. |
| [Old generic closure](../../../crates/kagari/src/engine/tests/generic_reload.rs) | A removed source caller cannot erase installed demand. Retained captures call current ordinary operations. | Compare two revisions, stale worker and rejected sibling; check metadata vs executable release after last owner. |
| [Source-free delivery](../../spec/bytecode/conformance.md) | Independent rewrites need verification, actual suppliers and installed authority; source is not a repair path. | Same bytes with different provider rights; reject bad maps or contracts at the owning boundary, not by provenance. |
| [Large single edit](architecture/build-and-incremental.md) | Reuse follows actual answers, including negative dependencies. Program demand survives optimization. | Compare leaf hit, late miss and changed impl; count old admission, rechecks, emission, reopen and peak simultaneous ownership. |

### Decisions that need explicit approval

Current Wave 0 authorization covers **contract alignment, P0 defect/safety
fixes and isolated experiments only**. Staged decisions below remain pending
until their entry stage is reached; production ABI/allocator cutover, BL06
closure and 10M-LOC sign-off each retain their own independent acceptance gates.

| Boundary | Stage & status | Proposed choice | If declined or unproved |
| --- | --- | --- | --- |
| [External cancellation](architecture/async-and-scheduling.md#4-order-cancellation-by-the-decision-it-can-still-affect) | P0 · pending Owner decision on external propagation | Internal delivery & owned teardown land first; for external Rust subscribers in unwind builds, isolate each wake and final `WakeRegistration`/`Waker` release, continue the snapshot and suppress failure only after specifying the policy in Base Rustdoc and `embedding-api.md`. | Keep the external guarantee open. Still protect internal delivery and owned cancellation. Never report an interrupted close as successful. |
| [Array construction](architecture/value-storage.md#dynamic-reference-runs-construction-not-a-new-array-kind) | Stage 2 · experimental admission (gated on Stage 0 H1/H2 & card-table decoupling) | Cancel the `reserve_repeat_ref` uninitialized-tail C-ABI callback (~0.7% gain). Compete inline JIT dynamic allocation (enhanced W6 inline class + 80/96 B vs non-moving Immix 32 KiB bump) in [Topic 2 Stage 2](gc-heap-and-collections.md). | Return a fully initialized object from Runtime. Never expose partially initialized slots through a C callback. |
| [Native publication](architecture/native-backends.md#trial-design) | Phase 2 · experimental admission (cutover gated separately) | Only an isolated experimental entry with its own collector contract can try partial publication ([UserStackMap + FP segments prioritized on Cranelift JIT, with shadow roots as fallback](native-call-abi.md)). Require improvement over both the equivalent adapter (B) and the shipped path (A). | Keep full publication if neither `UserStackMap` nor shadow roots delivers a net gain. An adapter-only gain is not a reason to change the ABI. |
| [Memory service](architecture/collection-pacing.md#split-candidate) | Stage 1–2 · deferred ledger remains pending | Solve M1 via exact short-string pooling first, then land H5 early recovery and exact Mark→Sweep crossing transfer; drop `extending guard` and defer persistent debt lending unless residual H4 remains. | Keep W6 pacing. Near the limit retain complete recovery when it determines whether a request fits. |
| [Build retry](architecture/build-and-incremental.md#2-who-owns-a-key-and-what-invalidates-its-answer) | Trial B (P1) · frozen retry remains pending until P0 attribution & payload contract | Freeze completed records within the same capture and memory allowance, directly promoting the exact validated payload handle against the full view; gate fine-grained reuse/sharded publication on `AnyTrait(H)` closed-read contracts. | Keep the cold retry. Deferring old verification (Trial A) can be evaluated without sharing a single new semantic answer. |

The [replay guide](../../../benchmarks/architecture.md) owns commands and worker controls.
Compare candidate and control on the same host. Use [D](../../performance/architecture/lifecycle.md)
for effects and cleanup, [A](../../performance/architecture/native.md) for paired workloads,
[B](../../performance/architecture/memory.md) for survival and tails, and
[C](../../performance/architecture/delivery.md) for work counts and output equality.
A failing historical assertion is not a permanent target: distinguish a corrected
oracle from a production fix. Do not extrapolate synthetic savings to AWFY.

### How to choose the next change

1. Start with one failing lifecycle witness and one passing neighbor. Retiring
   a cancelled waiter must not cancel its independent producer. Check terminal
   state, effects, roots and credits, not just the error. Require 09's lifetime
   and stress evidence before expanding optimized allocation. These are not
   prerequisites for independently studying compiler work or Script collections.
2. **Attribute before redesigning.** [JSON](../../../benchmarks/suites/awfy/macro/json.kgr)
   uses `SomVector` and an index array; [Havlak](../../../benchmarks/suites/awfy/macro/havlak.kgr)
   uses SOM containers, not Std `HashMap`. [Storage](../../../benchmarks/suites/awfy/micro/storage.kgr)
   constructs four children or 1–10 leaf entries, not arrays near the 512-byte
   boundary. Benchmark Std and large arrays separately. Follow the [paired protocol](../native-workloads.md#research-protocol-for-the-next-machine)
   and confirm actual routes outside timed runs. A micro-model is not a suite gain.
3. For each candidate identify the old mechanism it replaces, who can invalidate
   its facts, the fallback **before** effects and a counterexample that should
   block it. Compare cold preparation, warm execution, edit recovery, tail latency
   and retained bytes on the affected products. Report the trade, not just a mean.
   If there is no concrete benefit, keep the smaller existing model.
