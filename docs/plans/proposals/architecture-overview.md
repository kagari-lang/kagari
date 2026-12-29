# 00 · Kagari architecture review

## Status and links

**Fourteen candidate decisions against `abde5a652`.** Share behavior and
checked facts, not one execution frame, physical layout, optimizer or cache.
Each fact needs an owner, a validity boundary and an explicit last reader.
Start with [09](architecture/managed-memory.md): with [07's calls](architecture/execution-engine.md)
and [08's layouts](architecture/object-and-value-model.md), when must a fast
allocation stop, and what must be visible before GC? Do not start by moving
objects or packages.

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

Use [AWFY](../../performance/native-workloads.md#windows-awfy-and-the-redesign-decision) as a comparative control, not a proxy for all five.
The recorded Windows wrapping run had 56 full-native probes yet five repeat misses.
That rules out simply enabling JIT as the remedy; it does not identify the slow operations.

## Key decisions and invariants

### Discussion order and subsystem conclusions

Read across a row before approving a change. Numbers identify subjects, not implementation steps.

| Order | Design | Recommendation and discriminating control | Standalone model |
| --- | --- | --- | --- |
| 1 | [09 · Heap and GC](architecture/managed-memory.md) · [Pacing](architecture/collection-pacing.md) | Keep W6, bitmap slots and current age. Fewer polls may hide debt; a smaller class can pin an extra page per actor. | [`allocation_runs.rs`](../../../benchmarks/tools/allocation_runs.rs) · [`gc_pacing.rs`](../../../benchmarks/tools/gc_pacing.rs) |
| 1 | [07 · Engine and VM](architecture/execution-engine.md) · [Data model](architecture/execution-data-model.md) | Use independent frames. A machine → VM call returns to an explicit destination. A capacity miss must not reselect or replay. | [`activation_handoff.py`](../../../benchmarks/tools/activation_handoff.py) · [`execution_storage.rs`](../../../benchmarks/tools/execution_storage.rs) |
| 1 | [12 · ABI and backends](architecture/native-backends.md) | Share obligations, not emitters. Equal stack bounds can hide exchanged targets. Prove the [private ABI](native-call-abi.md) on final routes. | [`backend_admission.rs`](../../../benchmarks/tools/backend_admission.rs) |
| 1 | [11 · Native optimizer](architecture/native-optimizer.md) | Commit rewritten body, facts, assumptions and recovery together. Retain all remaining join arguments even after a use disappears. | [`optimizer_commit.rs`](../../../benchmarks/tools/optimizer_commit.rs) |
| 2 | [01 · Identity and types](architecture/identity-and-types.md) | Trial structural `Ty` for Runtime aggregate lookup. Equal stride proves neither application membership nor live authority. | [`type_identity.rs`](../../../benchmarks/tools/type_identity.rs) |
| 2 | [08 · Object and value model](architecture/object-and-value-model.md) · [Storage](architecture/value-storage.md) | Separate storage from transport. Compare scalar array ordering first; a whole-child copy can overwrite a field in its padding. | [`value_layout.rs`](../../../benchmarks/tools/value_layout.rs) |
| 2 | [04 · Compact and verification](architecture/bytecode-and-verification.md) | Consume the immutable seal into preparation. Never reuse a post-transfer root map to cover the transfer's inputs. | [`verified_facts.rs`](../../../benchmarks/tools/verified_facts.rs) |
| 2 | [06 · Linking and code management](architecture/linking-and-code-management.md) | Share initial numbering through 04's directory view. Distinguish defining code, saved descriptors and current ordinary calls. | [`code_retirement.rs`](../../../benchmarks/tools/code_retirement.rs) |
| 3 | [10 · Async and scheduling](architecture/async-and-scheduling.md) | Consider an explicit dispatch-counted turn, not an implicit yield. Splitting a drain changes adoption and can change 11 to 42. | [`scheduler_turn.rs`](../../../benchmarks/tools/scheduler_turn.rs) |
| 3 | [13 · Host and SDK](architecture/host-and-sdk.md) | Derive rights from the installed adapter and recheck loans. A callback can complete while its returned alias must still be refused. | [`host_adapter.rs`](../../../benchmarks/tools/host_adapter.rs) |
| 3 | [14 · Core, Alloc and Std](architecture/standard-library.md) | Move bundled map naming to Std; keep algorithms in Script. Preserve dense iteration across reserve; compare reset before replacing rows. | [`collection_storage.rs`](../../../benchmarks/tools/collection_storage.rs) |
| 4 | [02 · Frontend and tools](architecture/frontend-and-semantics.md) | Let Sema classify, Analyzer present. A new blanket implementation can invalidate a previously negative lookup. | [`semantic_reads.rs`](../../../benchmarks/tools/semantic_reads.rs) |
| 4 | [03 · Compiler and MIR](architecture/compiler-and-mir.md) | Process sorted per-batch supplier deltas; parallelize only independent expansion families. Preserve first origins and order. | [`mir_demand.rs`](../../../benchmarks/tools/mir_demand.rs) |
| 4 | [05 · Build and incremental](architecture/build-and-incremental.md) | Defer old graph admission until projected edit eligibility. One changed body still need not imply one visited directory row. | [`build_reuse.rs`](../../../benchmarks/tools/build_reuse.rs) |

Correctness questions take precedence regardless of order. In particular, resolve
[GC H1–H2](../../review/gc.md#high-priority) before using stress coverage as proof,
check [wait handoff and cleanup](../../review/runtime.md#wait-handoff-and-cleanup-source-questions)
and reproduce the [Host method arity discrepancy](../../review.md#embedding-and-tooling-gaps).
None requires accepting a subsystem rewrite.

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

### First long validation run: production W6, no design changes

Use the [machine assignments](../../../benchmarks/architecture.md) for independent runs.

Use only checked-in drivers. Freeze one revision, host, toolchains, features,
parallelism and cache conditions. Smoke-test each route before scaling. Run timed
workers serially on an otherwise idle host, separate from builds and profiling.
Keep raw logs and worker identities under `target/`. Stop a case on incorrect
output, unexpected fallback or a missing trace; do not score incomplete suites.

1. **Locate the gaps.** Follow [HotSpot acceptance](../../../benchmarks/suites/awfy/README.md#hotspot-acceptance)
   with the ordinary release JIT and wrapping arithmetic. Require 112 verified
   process results, including 56 full-native Kagari rows. Report each case and
   paired spread alongside micro, macro and overall. Do not reuse historical ratios.
2. **Isolate heap pressure.** Follow [GC frames](../../../benchmarks/README.md#gc-frames).
   Save ordinary and `gc-stats` release workers separately. Run `jit graph` at
   0 / 150 MiB with identical ring and churn, then repeat 150 MiB with a 151 MiB
   limit. Include `buffer` replacements, `vm roots` churn and `arena` reload.
   Compare checksums for identical inputs. Report ordinary throughput separately
   from instrumented whole-poll and frame tails, maxima, emergency full counts,
   outstanding debt and charge. Report sample counts; never infer a missing P99.9.
3. **Explain before optimizing.** On the largest repeatable misses use separate
   [diagnostic runs](../../../benchmarks/README.md#jit-isolation-controls). Distinguish calls,
   allocation and fill, barriers and GC. Do not feed intrusive census logs to
   the timing driver. List missing counters as unknowns. Return a ranked table
   with evidence paths, counterexamples and the next single-variable experiment.

This run measures the control, not the projected benefit of any proposal. The
[coverage questions](../../review/gc.md#high-priority) need separate focused checks;
benchmark success alone cannot close them.

### How to choose the next change

1. Settle the 09 handoff against 07 and 12 on W6. Use 11 to force a rewritten
   call and 06 to force a change of implementation. Keep the existing path as
   the comparison until there is a working replacement. A faster path that
   weakens safety is ineligible.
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
