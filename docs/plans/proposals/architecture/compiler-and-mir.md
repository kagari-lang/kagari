# 03 · Compiler, specialization, lowering, MIR and static optimization

## Status and links

Review of `main` at `abde5a652`. **Candidate, not an approved implementation plan.**
Keep discovery coupled to concrete lowering. Try parallelizing **independent owners in later
rounds**, not parallel admissions into one planner. Retire repeated scans before adding a cache.
Keep portable rewrites independent of the installation that happens to build the artifact.

[Overview](../architecture-overview.md) · [Current compiler](../../../architecture/compiler.md) ·
[Open checks](../../../review/compiler.md) · [Generic bounds](../../../spec/traits.md#generic-bounds) ·
[Retained demand](../../../spec/module-activation.md#retained-demand-coverage-and-bounds) ·
[Compact](../../../spec/bytecode.md). [Delivery](../../../performance/architecture/delivery.md) exercises the current
compiler, not the proposed scheduler. `mir_demand.rs` models ordering, not throughput.

## Goal and non-goals

Make a query pipeline with associated outputs, adapters and capturing callbacks affordable
without forcing authors to erase types, merge modules or replace `for` with `while`. Distinguish
first verified output, a small edit with old callers, executable size and warm execution.
No new crate, universal IR, persistent specialization cache, no-reload language mode or wire hint.

## Key decisions and invariants

### 1. What is demanded, by whom, and for how long?

| Owner | Authoritative fact | Last use / exclusion |
| --- | --- | --- |
| [02 · Sema](frontend-and-semantics.md) and compiler [admission](../../../../crates/kagari-compiler/src/source/admission.rs) | Selected declaration, ordered arguments, conversions, binders; match independent providers and access in this checked closure. | Borrow through lowering and manifest construction. Do not repeat source inference, or use a prior proof under changed assumptions. |
| Compiler, per placement owner | [InstanceState](../../../../crates/kagari-compiler/src/source/lower/instances/state.rs): exact key → append-only local ID, instances, bridges, layouts and tables. | Survive late batches, not freeze. A local ID is neither a stable live slot nor permission to call. |
| Compiler, per candidate | Requests, origins, activation, materialized products, views and construction demands. | Close one inventory; consume into modules, source associations, classifications, manifest and boxing evidence. Never serialize planner state. |
| MIR | Exact types and carriers, edge arguments, operations, source scopes, original commitments and graph-specific verification. | Pass scratch dies with its reader; a transformed body needs fresh facts. No installed selections. |
| Compiler emitter → [04 · Bytecode](bytecode-and-verification.md) | Assign slots, windows, copies, fused words and final PCs → independently validate the delivered program. | No SSA ID, producer liveness, source proof or optimizer log is required by an independent reader. |
| [06 · Runtime](linking-and-code-management.md) and [11 · Codegen](native-optimizer.md) | Authorize providers, bind live choices, prepare VM actions and specialize linked execution. | Scope assumptions to the actual image/dependencies and executing leases. No installed fact flows back into portable MIR. |

**Three identities, not a template hash.** For `B.enter<X>` inherited from `Walk.enter`,
[enqueue_resolved](../../../../crates/kagari-compiler/src/source/lower/instances.rs) keys by implementing
declaration and ordered concrete arguments. Apply impl arguments, trait arguments, method
binders and `Self` in their own scopes. Check newly closed bounds, including associated results.
The authored method supplies the body and recursion subject; the requesting origin supplies the
failure site. `C.enter<X>` can share the text but not the receiver or witnesses. Generated roles
and lexical parents also distinguish entries; moving a closure does not reparent it. Reuse a
checked concrete parent within that lowering, not a conversion cache indexed by printed type.

**Reject signature-first closure** from [10M scale](../ten-million-loc-build-scale.md). In
[`collect<!>`](../../../../crates/kagari-compiler/src/tests/never.rs), `callback()` in
`finish(callback(), late(Payload { … }))` diverges only after substitution. Emit its effects;
no continuation, `late`, `finish` or `Payload` layout from this expression. Conversely, a call
removed by a later fold can already be committed. Neither a syntax walk nor optimized MIR is
the inventory. Discover as operands complete, once, left to right, before optional rewrites.

Borrow [rustc's root/use collection](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html),
not CGU partitioning as the unit of validity. [Go 1.18](https://go.googlesource.com/proposal/+/master/design/generics-implementation-dictionaries-go1.18.md)
scans new instantiations too, but shares shape bodies with concrete dictionaries, including
sub-dictionaries and interface tables. That still needs finite demand. **Defer sharing** until
normalized duplicates dominate bytes or lowering time. Equal-width references prove neither
layout, tracing nor access; price dictionaries, wrappers, capture environments and per-application
reload obligations against exact specialization, including on the small interpreter.

### 2. Close one program without replaying it

**Offline edit or new closure?** [05](build-and-incremental.md#4-change-one-ordering-on-the-executable-miss-path) schedules the view.
Compiler [classifies](../../../../crates/kagari-compiler/src/source/reuse/inputs.rs) every changed block **before old admission**
on the proposed projection route. Require the bound prior independent bit and current
checked leaf: ordinary non-generic synchronous function, builtin signature and expression
types, only supported syntax, bindings and intrinsic operations, no implicit conversion
that requests a callable or interface. Even `false < true` can require layouts. This is
positive evidence of unchanged demand, not a comparison of emitted instructions.

At [100k](../../../performance/architecture/projection.md#100k) adding `apply::<bool>` under `if false` matched the private
edit's observed results but emitted 7,430 functions instead of patching one of 7,429.
Removing it also needs closure; swapping arguments can change the set without changing
its size. On either failed classification discard the edit plan. Reuse [validated bodies](frontend-and-semantics.md#3-record-the-question-even-if-the-answer-is-empty)
if available, **not** projected instances, origins, queue cursors or a prefix of MIR.
On success still require verified contracts and exactly the requested replacements;
[04](bytecode-and-verification.md) checks the rewritten graph. This is not an installed edit.

1. Driver supplies checked inputs, cancellation and jobs. Compiler owns the fixed point,
   not the package graph. Full builds initialize checked modules; distinguish this cost
   from activating executable owners. For **live** edits [select](../../../../crates/kagari-compiler/src/source/lower/changes.rs)
   changed declarations and seed their installed applications in sorted argument order against
   the exact predecessor, including remapped names. Stop ordinary traversal at installed targets;
   include new ones. Deleting the last visible call cannot strand an old closure calling `parse<Row>`.
   No heap scan, historical resubmission or reuse of a prefix whose demand changed.
2. [RequestQueue](../../../../crates/kagari-compiler/src/source/program/update_requests.rs) keeps a sorted ready
   set of compilation indices. Per owner: insertion-ordered sets for functions, constructions,
   layouts and boxes; delivered lengths; first foreign origin by **delta-relative** function index.
   Drain suffixes, not membership. Queue uniqueness prevents duplicate deliveries; planner keys
   also cover locally admitted work. A materialized body is a third fact, not a queue hit.
3. [ModuleLowering::process](../../../../crates/kagari-compiler/src/source/lower/lifecycle.rs) owns local closure.
   Seed once, admit requests, drain bodies, collect layouts, prepare bridges and drain their
   dependencies before emission. Descend through child batches but append in assigned slot order;
   retain out-of-order completions only until gaps close. Preserve the local failure order too.
4. [Discovery::scan](../../../../crates/kagari-compiler/src/source/program/discovery.rs) registers **the entire
   round** before routing any use. Otherwise an early caller can request a later generated adapter
   as a new source root. A copied table or Native import is not provider materialization. Keep
   `(importer, application)` for foreign interfaces and separate importer witnesses. Scan new
   functions and bridges in slot order, including Native results and nested boxing obligations.
5. Close views and repeat while owners, declarations or requests remain. At quiescence discharge
   [construction demands](../../../../crates/kagari-mir/src/program/construction.rs); a requested table still
   missing on revisit is an error, not a duplicate to ignore. Reopen for new export owners on edits.
   [Assembly](../../../../crates/kagari-compiler/src/source/program/candidate.rs) attaches dependencies back to
   caller declarations. Freeze once. No pass can reopen discovery or invent an unscheduled layout.

**Per-client gate.** [Two SDK consumers](../../../../crates/kagari/src/engine/source/standalone.rs) share checked units but
request `calculate` and private `adjust` at `i32` vs `f64`. Compare each to independent
compilation in both orders, including a second use of the same application and a late
foreign bridge. Assert exact ordered identities, first requesting spans, layouts, exports
and absence of the other client's instances. Count supplier checks separately from
per-root queued, newly materialized, optimized and emitted bodies. Full [pairs emission](../../../performance/architecture/observations.md#1m-pairs)
does not identify duplicate instances inside a client or justify a cross-client cache.

**Remove one conditional rescan.** The [chain-8 control](../../../performance/frontend.md#program-owned-instance-scheduling)
cut body generations 45 → 9 and initializations 423 → 47. It does not bound all rounds.
`ProductCursor::activate` slices new layouts but visits the entire sorted `proof_owners` set on
length change. One new supplier per round costs `k(k+1)/2` visits. Skipping the old length loses
`a` when `{z}` becomes `{a,z}`. A proof for a nested interface can exist without a constructor.

Change [Layouts](../../../../crates/kagari-compiler/src/source/lower/layouts.rs) to accumulate a **batch-local**
`BTreeSet<ModuleIdentity>` across both [proof collectors](../../../../crates/kagari-sema/src/typeck/applications/dependencies.rs).
Move it out at registration, process in sorted order at the existing activation point, then drop.
Delete the cumulative set view and `ProductCursor.proof_owners`, not proof collection. Within one
candidate [Requirements::edge](../../../../crates/kagari-compiler/src/source/program/executable.rs) already filters
platform targets, activates once and accumulates edges until finish. Repeats cannot change the
order of first activations, which matters because `next_owner` pops a stack. No second seen set.
Visits become `Σ distinct suppliers per batch`, **not** distinct suppliers globally. Repeating a
large identical set could lose to today's length check; measure it. Count construction revisits
separately; a suffix cursor there alone would silently drop the missing-table check.

### 3. Parallelize only what cannot spend the same counter

[Scheduler::close](../../../../crates/kagari-compiler/src/source/program/scheduler.rs) parallelizes independent
initial owners, then forces one job. `close_changes` starts serially. [CallAncestry](../../../../crates/kagari-compiler/src/source/lower/recursion.rs)
shares a counter for each active authored generic. The first application counts one; **after
exact-key deduplication**, new recursive applications spend from that counter across siblings,
modules and inherited implementations. Entering a different declaration does not reset it.
A fresh independent root gets its own allowance. Retain type node/depth checks **during**
substitution, bounded proof search, layout growth and checked physical widths independently.
Neither a shallow permutation nor an exploding tuple is bounded by counting modules.

**Candidate: conflict-free prefixes of full-build owner batches.** Keep the planner as the only
admission writer for an owner. No speculative body, atomically assigned ordinal or replay log.

```text
CallAncestry = empty | { scopes: persistent map<authored ID, shared counter>,
                        family: identity of the first counter }
window       = ordered [(module index, moved state, pending delta)]
claimed      = transient set<family> for this window only
```

- At first `enter` keep an `Arc` to that counter as the family token. Compare allocation identity
  while live, never pointer order or serialized addresses. No token on an empty path. A clone
  shares it; extension adds a fresh counter or reuses an existing one. [Foreign delivery](../../../../crates/kagari-compiler/src/source/lower/instances/requests.rs)
  restores one path, never unions paths. Thus two paths sharing **any** counter share the first.
  The converse does not imply both will spend it. Lose this invariant (e.g. ancestry merging),
  or find another shared mutable input, and serialize until independence can be established.
- Walk the ready indices in order. Inspect **all** inherited origins of the next delta against
  prior owners, then add its families together. Repetition inside an owner is safe. On overlap
  stop *before* that owner; do not skip ahead. Owner-local new scopes cannot reach a peer until
  the discovery barrier. A later request for an existing key keeps its original path and span.
- Limit a window to available jobs. Use [ordered workers](../../../../crates/kagari-base/src/parallel.rs),
  one moved state per task, worker-local catalog inputs, no nested pool. Return results in index
  order; an earlier slow error beats a later fast error. Reinsert states in the draft, join, reset
  `claimed`, continue. Still register and route only after **all** windows succeed. Window size
  bounds unpublished tasks, not bytes in one body or retained products. Count token scans, waits,
  scratch and helper setup. Decline optional parallel work before dispatch on pressure, never
  truncate demand. Keep small batches, edits with ABI extension and unknown sharing serial.
- Check cancellation while forming windows, within lowering and at handoffs. Stop new claims,
  join, discard the **entire** failed draft including advanced cursors, partial states and counters.
  Retry from immutable inputs; never decrement shared counters or resume a failed planner.
  Only the driver can accept the verified result against its still-current request/base.

An ordered output queue alone is insufficient: if `c` spends the last allowance before `b`,
`b` already failed at the wrong site. Longest-first can also fill a bounded result queue before
the earliest owner is assigned. A single hot owner, a shared fork or a deep chain may offer no
parallelism. Do not infer ready width from the number of functions or split local DFS to fill jobs.

### 4. Make MIR facts expire at their actual last reader

**Freeze before passes.** [Source capture](../../../../crates/kagari-mir/src/program/updates.rs) records body
roles, signatures, captures, source relationships and ordered calls before rewriting. Preserve
exact normalized static recipes, lexical children and direct bindings; ordinary bodies do not
need a second executable listing. Editable input separately requires an exact checked listing,
including edge arguments and call indices. Reject stale rows before transformation, then release.
A digest cannot substitute for either comparison. Keep optimized-out obligations; never compare
two views both derived from the optimized listing.

**Two subjects, not duplicate verification.** [Linking](../../../../crates/kagari-mir/src/program.rs) checks
all original modules and supplied listings before any pass. Without passes keep the seal. Otherwise
`OptimizationInput` already drops point rows after any trace reader. [Batch optimization](../../../../crates/kagari-mir/src/passes/batch.rs)
already distributes disjoint functions with a borrowed layout index. Recheck completed modules
in order: an earlier recheck failure beats a later pass failure. Never verify a half-edited body.
Final linking checks cross-module contracts; a graph-valid rewrite still needs semantic tests.

**Try narrower retention, not skipping `analysis::build`.** [Verification](../../../../crates/kagari-mir/src/verify.rs)
uses forward initialization to reject bad reads, and [suspension](../../../../crates/kagari-mir/src/verify/suspension.rs)
uses backward liveness before reachable `Await`. A value passed to a successor parameter is live
at the preceding await, not the parameter itself. A Host annotation does not discharge dynamic
loan checks. [Analysis](../../../../crates/kagari-mir/src/verify/analysis.rs) already reuses the forward matrix
for backward entries and shares a heap mask. Do not retain both matrices to save point rows.

- First experiment: for pre-pass inputs without trace/API readers, let the same transfer walk
  feed a validation sink. Keep one rolling `SlotSet` and sparse `(block, instruction, live)` await
  rows, consume the latter in existing diagnostic order. Validate tuple selectors even if discarded.
  Preserve cancellation, work and payload accounting including inline/spill decisions and first
  limit errors. Do not mint a backend seal from this result. Keep full facts for trace, no-pass
  and final seals; reject the split if it duplicates transfer logic or saves no material peak.
- For final seals prefer retained [point facts](../../../../crates/kagari-mir/src/analysis.rs) until measured.
  [Intervals and tuple lowering](../../../../crates/kagari-compiler/src/bytecode/compact_emit/function.rs) and
  [lexical watches](../../../../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs) need different answers.
  `live ∩ heap` is not debug availability or a physical root map. Compare [rustc's visitor vs cursor](https://rustc-dev-guide.rust-lang.org/mir/dataflow.html):
  stream a whole block once for dense readers, replay for rare queries only if cheaper. Account for
  reverse live transfer vs forward emission, shadowing, terminators, logical offsets and replay CPU.
- Coordinate consuming emission with 05. [Today](../../../../crates/kagari-compiler/src/bytecode/compact_emit.rs)
  all MIR stays borrowed while ordered module results accumulate. First freeze slot ranges, shared
  wrapper ownership, signatures, origins and foreign fixups; release bodies after their last reader
  only on owned routes. Do not duplicate a program directory or destroy borrowed inspection.
  [One-shot export](../../../performance/scale/build-memory.md#one-shot-handoff) already released checked
  inputs early; peak moved to final MIR linking. Faster emission need not lower that peak.

### 5. Pay for a proof once, but only for the same graph

Use [instruction legality](../../../../crates/kagari-mir/src/instruction.rs), not a single purity flag.
A dominating successful `a / b` permits exact checked reuse, not hoisting the first divide above
a write or onto a zero-trip path. Discarding an unused full-width wrapping operation does not
license a narrow conversion. Keep `fallible()` in `Pair(fallible(), y).second`. Forward a store
only after success; require agreement across all paths. A readonly alias, backedge write, call
or lazy static initialization can invalidate a read. Keep overflow policy and exact value/Cell types.

**Small candidate before inlining:** [memory forwarding](../../../../crates/kagari-mir/src/passes/memory.rs)
and [CSE](../../../../crates/kagari-mir/src/passes/cse.rs) both build `BlockDominance` on multi-block bodies.
After constructor compaction let forwarding return its tree to the immediately following CSE only
when no successor changed. Drop on arm selection, block renumbering or entry change; otherwise
reuse traversal and dominance, **not** expression, alias or point facts. Recompute on absence.
No function-wide cache or invalidation framework. Keep `(predecessor, successor ordinal)`:
`branch p, join(x,y), join(y,x)` needs distinct simultaneous transfers even to one target.
Move instruction, scope and span together on compaction; swapping only scopes preserves lengths.

**Defer [A1](../compiler-optimization.md).** Non-escape alone does not prove the exact closure,
capture/Cell mapping, invocation or observation behavior. A private helper remains replaceable;
fixed library status does not prove a particular supplied body or freeze its ordinary inner calls.
Even `Some.unwrap_or(effect())` evaluates the default. Leave installed substitutions to linked
execution, with dependencies, guards, fallback before entry and [storage/poll obligations](../../../spec/execution.md#optimized-synchronous-calls).
Keep eliminated call effects and origins; do not demand identical physical recursion depth.

### 6. Range is a boundary test, not a compiler intrinsic

Reject unconditional integer `for` lowering and recognizer deletion from A2 and [Compact slimming](../compact-bytecode-slimming.md).
[Range bindings](../../../spec/standard-declarations.md#range-declaration-bindings) fix shape, not
[Script iteration](../../../../library/core/core/ops.kgr). Manual `next()` and independent artifacts matter too.

1. Runtime enforces [B2](../../../spec/bytecode.md#linking). Separately [same_chain](../../../../crates/kagari-runtime/src/code/fixed/ranges.rs)
   checks official vs actual open/pull identities, normalized code, transitive calls and layouts
   including `end_bound`. Reject unauthorized replacement. Authorized local Script without the
   optional proof runs its own code. [Patch preparation](../../../../crates/kagari-runtime/src/code/patch.rs)
   remaps pairs to local slots; [first use](../../../spec/bytecode/patches.md#authority) needs its own authority.
2. Keep [iteration binding](../../../../crates/kagari-bytecode/src/verify/iteration.rs) with 04's link preparation,
   not MIR or mandatory admission. Prove staged endpoints, actual windows and private use groups
   on verified final flow before replacing operands and deriving physical roots. Decline on merged
   cursors, escapes or Resume. Two opens snapshot independently; aliases share one position.
3. [CodePreparation::Jit](../../../../crates/kagari-runtime/src/code/compiled.rs) includes disabled compilation.
   [VM projection](../../../../crates/kagari-runtime/src/code/control.rs) preserves the displaced poll. AOT is
   separate. [Recorded sweep](../../../performance/values.md#range-values-on-windows) allocated nothing
   on either route but entered 50,004 VM frames vs one JIT frame. It also calls `damage`; this
   does not isolate iteration cost or support a JIT-only reading.

## Remaining steps and acceptance

1. `uv run python benchmarks/tools/architecture_models.py 03` compares `mir_demand.rs` to
   a serial frontier with explicit call paths and checks supplier visits and activation order.
   All 24 four-owner orderings × jobs 1–4 preserve first origin across convergence, cycle and
   installed stop. At splits 17/1006 a duplicate is free; application 1,025 fails on the right.
   Omitting the fence or tracking only the newest scope blames the left. All 40 cancellation
   cuts on a small fork preserve prior output and retry cleanly.
   Descending 1,024 suppliers plus a repeated maximum: 524,800 vs 2,047 visits, same first activations.
   Separately, after popping `5`, batch `[8,5,2]` activates `[2,8]` and pops `[8,2]`. Reversing
   the sorted drain fails both order checks even though the activated set is unchanged.
   Synthetic counts, not timings, threads, local DFS, real ABI, allocation failure or patch proof.
2. **Instrument before replacing.** Extend [worklist](../../../../crates/kagari-compiler/src/tests/source_programs/worklist.rs),
   [foreign fork](../../../../crates/kagari-compiler/src/tests/lower.rs), [importers](../../../../crates/kagari-compiler/src/source/program/scheduler/tests.rs)
   and [retained demands](../../../../crates/kagari-compiler/src/tests/source_programs/update_demands.rs). Compare
   current serial order with delayed real workers, mixed origins, late bridges/layouts, missing
   providers, unchanged proof floods and expanding types. Add/remove erased demand, swap
   equal-count applications and split pools with shifted spans. Compare ordinary vs projected
   retry to a clean root before changing scheduling. Require one generation and scan per
   emitted body, one closed candidate, identical same-layout bytes, commitments, first error and
   authored span. Cancel during lowering, registration, recheck and handoff; join, retry, preserve
   prior output. Replace the blanket later-round clamp only on proven paths; no second scheduler.
3. **MIR and independent output.** Compare None/Debug/Release, trace on/off, stale editable input,
   [await edge](../../../../crates/kagari-mir/src/verify/suspension/tests.rs), [alias joins](../../../../crates/kagari-mir/src/passes/memory/tests.rs),
   stripped independent writers and invalid rewrites. Match bits, first fault origin, completed
   writes, polls, watches, GC/park roots and retained vs current calls. Require [16 opens / 8 pulls](../../../../crates/kagari-runtime/src/code/tests/range.rs),
   reversed/empty/inclusive MAX without successor, dirty windows and [rewritten deliveries](../../../../crates/kagari/tests/compact_composition/fixed_library.rs):
   fresh 24/0/65, fixed replacement rejected, saved/fresh 90/190. Force ordinary vs counted, record
   actual VM/JIT/AOT routes, allocations, load and warm execution separately.
4. **Reject unearned complexity.** Isolate supplier drain, windows, point sink and tree handoff
   in that order. Pair alternating release builds against identical-binary noise at fixed toolchain,
   host, features, cache and jobs. Include tiny, deep, wide, one hot owner, [large mixed](../../native-execution.md#large-project-acceptance)
   and resident edits. Report ready vs conflict-free width, waits, substitutions, visits, solves,
   CPU, queue bytes, live heap by phase and process peak. Require a repeatable improvement beyond
   noise in verified wall time or peak memory, no material cold, serial, edit-tail or cancellation
   regression and unchanged outputs for these work-only changes. Otherwise delete the experiment.
