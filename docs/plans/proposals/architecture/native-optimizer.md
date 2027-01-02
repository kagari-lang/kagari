# 11 · Native optimizer, SSA and managed optimization

## Status and links

**Converged with [Topic 3](../compiler-optimization.md): keep full analysis
and Release `origins::verify` for the publication trial.** Prioritize P0
compile-cost attribution, AOT `Arc<Guards>` peak-RAM check and
`ArrayRepeatScalar` design/baseline (merging new allocation fast paths serially
after Topic 2 Stage 0 H1/H2/M5–M7), then P1 wasted-emission elimination (doomed
public `current` wrappers / private-only adapters), full-inventory Cranelift
0.139.1 dynamic `AliasRegion` and non-collecting `ReadRoot` forwarding, before P2
unified private-candidate commit (pulling earlier if an earlier rewrite needs
it) and P3 Topic 1-gated residual-call inlining (independent of `UserStackMap`
vs winning shadow-root storage). Neither incremental SSA nor a new universal IR
is a prerequisite. This is a proposal, not a change to execution or an approved
rollout.

[Overview](../architecture-overview.md) · [Current implementation](../../../architecture/native.md) ·
[Verified handoff](../../../spec/codegen-backend.md#verified-handoff) · [Patch rules](../../../spec/jit.md#optimization-dependencies-across-patches) ·
[Native execution](../../native-execution.md) · [Open controls](../../../review/codegen.md)

## Goal and non-goals

Remove redundant calls, reads and checks without retaining an analysis graph for one-shot code.
Keep the VM independent. No source requirement, new portable IR, mandatory profiling, general
deoptimizer, target-specific legality or promise of zero allocations.

## Key decisions and invariants

### 1. Separate the selected input from the editable body

| Boundary | Hand off once | Do not import into the optimizer |
| --- | --- | --- |
| [03 · MIR](compiler-and-mir.md) | Portable, reload-independent transformations end in independently verified Compact. Admit identical stripped, hand-written and edited products. | Sema proofs, syntax patterns or permission to replace `next` by name. [Concrete integer traversal](../../../architecture.md#range-construction-and-iteration) already uses ordinary scalar control flow. |
| [04 · Bytecode](bytecode-and-verification.md) | Keep [projection](../../../../crates/kagari-bytecode/src/native/jit.rs) and [definitions](../../../../crates/kagari-bytecode/src/native/ssa/definitions.rs) over sealed flow, resolved operands, layouts and chosen placements. Supply typed definitions, simultaneous joins, ordered snapshots, words and original maps. | A requirement to rerun verification, parse raw patch words or make VM and native homes identical. Grouping can change a root mask from 3 to 1. |
| [06 · Runtime](linking-and-code-management.md) | Freeze exact definitions, ordinary selections, prepared adapters, layouts and index translations for the job. Runtime owns leases, demand, admission, publication and revocation. | Actor access, mutable directories, or a permanent reference from analysis to an obsolete installation. |
| **11 · Codegen** | Own working SSA, scope copies, proofs, edit budgets and consumed assumptions. Feed one checked revision to shared physical planning. | Target addresses, register assignments, live tags as proof, or authority to install code. |
| [12 · Backends](native-backends.md) | Shared Codegen decides surviving transfers and exposure; emitters realize the route and establish actual sites, stack peaks, storage and dependencies. Exec carries immutable descriptors to Runtime. | Permission to infer a machine root map from an SSA set or silently substitute a collecting helper. |

**Reject moving `bytecode/native` and `exec/jit` wholesale** as in [compiler B1–B3](../compiler-optimization.md).
`ProjectionFacts::prepare` also serves VM and mounted AOT. Keep Bytecode's Codegen dependency
[test-only](../../../../crates/kagari-bytecode/Cargo.toml) and the [injected compiler](../../../../crates/kagari/src/engine/jit.rs).
[Extents::record](../../../../crates/kagari-runtime/src/code/compiled/extents.rs) matches a prepared invoker,
unique result and evaluated count before leaf selection; `apply` can resolve copies and insert
`BindArrayLength` after the call. Keep adapter recognition there. Move copy propagation only when
Codegen consumes that successful-edge seed on every relevant route. A known length neither removes
the call's effects nor permits caching the data address.

**Proposed in-memory split** (roles, not a new crate or serialized format):

```text
Selected   = immutable input rows + binding mode + input-to-definition/slot map + policy
Revision   = owner row + serial + blocks + definitions/homes + operand slices + scopes
Checked    = Revision + Analysis + consumed evidence + recovery choice
Edit       = base serial + typed replacements + new rows/slices + rewrite witnesses + reservation
Final      = frozen checked body + per-use decisions + transfer obligations + evidence by entry
```

- [Selection](../../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs) already budgets and densifies
  imports; a worker publishing `target_end: 1` can use many private inputs. Preserve sparse holes,
  lexical owners and rebound ordinary calls. An input ordinal, old address and stable slot are
  different. Pin immutable inputs through the last user, not the entire live revision per worker.
- Keep common operations, [renaming](../../../../crates/kagari-exec/src/jit/rename.rs), carriers and ABI in Exec.
  [Projection checks](../../../../crates/kagari-codegen/src/compact/graph/check.rs) today reject nonempty
  `WorkingSet`, `FrameFits`, `Probe` and `ReleaseWindow`. Make them unrepresentable on input:
  use common operations plus Codegen-only variants and `Home::Local` in working storage. Split
  [PollSite::in_frame](../../../../crates/kagari-exec/src/jit/working.rs): resolve scopes in Codegen, encode
  checked physical and logical coordinates in Exec; Runtime keeps its decoder.
- Use dense block, definition and operand indices within a revision. Identify a use by block,
  instruction/terminator and operand or successor arm. Map it to `(scope copy, original word)`;
  scope records parent call, selected input, argument snapshot and relocation ranges. Two inlines
  of one word are different uses. Expose facts only through a borrow of `Checked`; qualify queued
  work by job, owner and checked serial. Never reuse a handle after renumbering or serial overflow.

### 2. One transaction, not in-place mutation with dirty flags

Today [Graph::optimized](../../../../crates/kagari-codegen/src/compact/graph.rs) builds initial analyses,
expands, then runs managed memory optimization. `edit` clones one body and forbids scope changes.
[Expander::transform](../../../../crates/kagari-codegen/src/compact/graph/inline.rs) separately clones, splices,
analyzes before escape, retries rejected sites and can analyze again after scalar replacement.
[Memory](../../../../crates/kagari-codegen/src/compact/graph/memory.rs) records sources after `edit` succeeds.
Changing just `edit` misses both nested clone costs and the evidence handoff.

1. **Plan from a checked base.** Visit canonical input callees, never a sibling's latest optimized
   body. Order ties by original site and input index. Batch disjoint replacements; conflict on a
   consumed definition, control edge, snapshot, memory interval or scope means replan on the next
   revision. Enqueue newly exposed uses only; deduplicate by revision, use and rule. No fixed two
   rounds or unbounded retry: each attempt spends work and each failed splice excludes a site.
2. **Stage privately.** Start with one candidate clone per batch. Reserve checked sizes for copies,
   new definitions, join rows, scopes, snapshots, analysis scratch and growth before allocation.
   Build through typed operations (replace read, split entered edge, splice call, materialize).
   Record old and new operands, edges and origin mappings at mutation, not a pass's claim of
   preservation. Treat an unclassified delta as full invalidation. Check actual footprint again.
3. **Check the rewrite and the result separately.** A well-typed copy can replace the wrong load.
   Require a rule-specific witness against the base, e.g. dominating successful read, matching
   receiver/layout and no intervening clobber on *every* path. Check joint applicability; otherwise
   split the batch. Then validate the candidate against immutable originals and solve its facts.
   Give escape a checked intermediate after a splice, never the pre-splice analysis. No intermediate
   becomes visible to another pass, worker or emitter until its obligations hold.
4. **Commit once.** Recheck recovery, dependencies, budget and base identity. Poll compiler
   cancellation immediately before the swap, even for a homes-only edit with no solver work.
   Swap body, facts, evidence and fallback under the single job owner; advance the serial. Drop
   replaced scratch and stale queue entries. A failed attempt drops all candidate state, not work
   already charged. Retain the original for recovery, not an undo chain. This is not publication.

Keep [release checks](../../../../crates/kagari-codegen/src/compact/graph/flow.rs). `Analysis::derive` and
[origins::verify](../../../../crates/kagari-codegen/src/compact/graph/check/origins.rs) distinguish the original
by address today. Replace that shortcut with an immutable input versus edited revision distinction,
not `cfg(debug_assertions)`. Check declaration/lane, def-use dominance, edge arity, staged windows,
exact effect operands, copied scopes, residual exits, trap words and poll ownership including cycles.
Swapping two equal-width arguments can change an effect without changing its type or PC.

### 3. Which facts can survive an edit?

**Default: derive the whole changed body.** Keep unrelated bodies. Distinguish scheduling an
optimization opportunity from invalidating a proof: a missed optimization is legal; a stale
proof is not. Never infer preservation from equal block count, identical PCs or unchanged outputs.

| Change | Required invalidation and repair |
| --- | --- |
| Pure use, copy or edge argument; stable numbering | Rebuild operand roles and affected use lists. Forward from changed definitions and receiving parameters; backward from old and new uses, including outgoing snapshots. Recheck dominance at each new use. |
| Edge insertion/deletion, split, entry, scope, bank or definition renumbering | Full body: reachability, predecessor rows, dominance, loops, origins, staging, polls, guards, live roots and recovery. Reject dangling or unreachable blocks. |
| Call, admission guard, escape or materialization | Include misses, inspection, failure and cleanup. Rebuild effects, live transfers, evidence and physical schedule; invalidate dependent callers through recursive components. |
| Selection, provider, layout or receiver universe | New selected context, not an SSA edit. 06 revokes affected consumers in the successor, preserves admitted leases and rejects stale jobs. Profile changes alone revoke nothing. |

**First selective candidate: preserve [Analysis::liveness](../../../../crates/kagari-codegen/src/compact/graph/flow.rs).**
Keep full structural/origin checks and guards. Require fixed CFG, stable sites and unchanged root
universe. Seed changed use/def blocks and sources of changed edge rows. Close backwards through
predecessors, reset affected entries to empty and import unchanged boundary sets. Retain those
sets only if measurements justify them. Solve in reverse order, requeuing predecessors on entry change:

1. `out[b] = union over b → s of (entry[s] ∪ root_args[b → s])`. Include **every** root
   argument of every remaining join column, even for an unread successor parameter. A missing
   predecessor row is invalid. Include `Root`, `RootWindow` and `Local` definitions.
2. Walk the terminator and instructions backwards: `before = root_reads ∪ (after − writes)`.
   Include staged and deferred inputs. Record `before` at origin sites and edge polls, even if
   the block entry ends unchanged. Then `entry[b] = before_first − join_parameters[b]`.
   Check recovery at all collecting sites against the resulting site sets, not `entry`.

**Different experiment, not repair:** substituting only demanded successor parameters can shrink
root sets. Remove the final read of `p` but keep `jump exit(a, b)` binding `(p, q)`: `a` still
needs a physical home at a preceding collecting site. Demand-only propagation would wrongly admit
`Home::Local(a)` under today's `recoverable` rule. First prove and remove the dead column and all
its incoming operands, recheck the transformed body and compare both escape and recovery consumers.

**Forward analogue, not permission to incrementalize intervals.** Seed both old and new destinations
of changed rows and users of changed producers, including aliases and implicit operands. Close over
successors and nonlocal uses, reset reachable-state inputs to bottom in that region, import unchanged
boundary contributions and solve to convergence. Include backedges and distinguish unreachable from
reachable but unknown. A loop carrying length 8 can receive 1 late: `a[7]` must regain its check.
Removing that path without resetting the cycle can retain 1 forever. If the boundary is unavailable,
IDs changed, work approaches a full solve or the transfer is order-sensitive, use full analysis or
refuse the edit. Never publish a partially solved fact.

[Guards::analyze](../../../../crates/kagari-codegen/src/compact/guards.rs) actually widens, narrows, replays
final states, resolves admission and drops incoming states. Retaining them changes peak memory;
restarting in a different order need not reproduce precision. Keep that solver intact. A missing
proof retains the dynamic check and may restore a Runtime edge. Match index **and** receiver after
binding, compare full unsigned width before narrowing, require the exact tested enum value on all
paths. Checked arithmetic narrows only normal completion; wrapping can cross both ends. Preserve
independent division and shift faults. Separate branch placement from proof, not by deleting a
consumer before measuring generated code.

[LLVM](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/llvm/lib/Transforms/Utils/BasicBlockUtils.cpp)
repairs PHIs and invalidates affected caches. [C2 IGVN](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/phaseX.cpp)
revisits indirect users too. Neither worklist certifies leased patch assumptions.

### Slice exit proof

[Disabling expansion](../../../performance/architecture/native.md#does-expansion-buy-execution-time) left JSON at
1.000× but added 825,493 objects in CD. Freeze expansion, scalar replacement and scheduling for
[12's trial](native-backends.md#trial-design); do not credit publication for changing escape.

1. Runtime [recognizes](../../../../crates/kagari-runtime/src/code/compiled.rs) the installed `StringSlice`
   invoker and direct root result. [Exec](../../../../crates/kagari-exec/src/jit.rs) still says `Runtime`.
   Keep the short hit distinct from the allocating, trapping miss. Require explicit installed
   evidence excluding inspection and reentry on the latter, never infer it from a signature.
2. After final placement choices, derive per-copy maps from checked SSA. For each suspended
   ancestor include continuation, partial windows, cleanup and derived bases. At the exit add
   last-use receiver, deferred operands and old destination if live; separate normal result,
   fault and resume uses. Reject unresolved joins, overlapping owners and live `Home::Local`
   without recovery. Give 12 ordered homes, origins and **every affected return edge**.
   [Ordinary private returns](../../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs#L778-L789)
   bypass `finish_child` and `refresh_roots`. Propagate possible stops through callers; on
   each such return reload all surviving aliases from updated homes before first use, including
   saved SSA copies, and rebuild derived addresses. Preserve the fresh result. Exclude chains
   without that proof; updating banks or the youngest caller alone is insufficient.
3. Change a residual target or add a callback: recompute effects through recursive callers,
   redo liveness, [recoverability](../../../../crates/kagari-codegen/src/compact/graph/flow.rs), maps, bounds and
   consumed dependencies. Force a lost guard after a splice; compare full derivation and VM
   uses. Reject stale maps even if PC and width match. [06](linking-and-code-management.md) revokes
   consumers including private and folded uses, not pinned readers. A different installation
   must prove its own adapter; a Script patch cannot silently exchange the Core provider.

### 4. Order transformations so removed operations stay justified

- **Expand then scalarize.** `Current` permits bounded exact splices; `Rebindable` has zero expansion
  depth, not zero optimization. Keep guarded prefixes only with their admission, disjoint polls,
  original residual call and a demonstrated bypass or sink. Preserve [empty traversal](../../../../crates/kagari/tests/compact_jit/materialization.rs):
  no capture allocation is not permission to skip consumer admission. Retry independent producers
  when their consumer stays physical. Keep residual frame restrictions until [12's ABI](../native-call-abi.md)
  handles every exit. Capturing an interface needs no Host graph walk. Preserve GC
  edges and the captures Runtime must inspect on first
  [callback delivery](../../../spec/embedding-api.md#retained-script-callbacks) to Rust or C.
- **Freeze call and write behavior before forwarding.** [Effects::derive](../../../../crates/kagari-codegen/src/compact/graph/memory/effects.rs)
  already propagates field masks backwards; offsets ≥63 collide conservatively. Derive local may-write,
  collect, inspect and reenter facts separately from surviving operations and slow paths. For exact
  edges union callee summaries onto callers until stable within strongly connected components,
  callees first. Unknown or rebindable calls take worst effects absent an independent contract.
  Reentry implies inspection and collection are possible. No partial negative conclusions. Budget
  demanded components separately if the shared budget loses a hot proof beside cold siblings.
- **Consume, don't mutate, that snapshot.** `a = row.key; normalize(alias); b = row.key` needs a
  no-write proof for a mutable field even through Runtime. Keep [Search::reaching](../../../../crates/kagari-codegen/src/compact/graph/memory.rs):
  walk predecessors backward including the suffix on loop revisits; stop at a possible alias write,
  unknown path or conflicting source. Record transitive `sources` including expansions even if no
  call survives. Allow only summary-preserving read edits in this final batch. If a later rewrite
  changes a premise, discard the dependent batch and restart **before** the eliminated read, or
  decline it. Reanalyzing a graph already missing the read cannot restore its semantics.
- **Next managed experiment:** forward `ReadRoot` only within a noncollecting region with a valid
  dominating load, exact layout, retained first fault and no conflicting store. For `val` reuse the
  reference, not mutable contents. Across a stop require a live refreshed home, not an address.
  [Loop motion](../../../../crates/kagari-codegen/src/compact/graph/memory/loops.rs) may split the entered edge;
  never evaluate `rows[0]` on zero trips or hoist a changing cancellation value. Preserve admission,
  retention, barriers and partial effects. [CD controls](../../../performance/native-workloads.md#call-placement-and-escape-counterexamples)
  still lost all 12 expansions after relaxing liveness; do not remove checks to chase a count.

### 5. Rank candidates before truncation; publish only final evidence

[Projection](../../../../crates/kagari-bytecode/src/native/jit.rs) retains eight plus an overflow witness per
signature. Under pressure [specialize](../../../../crates/kagari-bytecode/src/native/jit/dispatch.rs) narrows
and charges the caller's eight-candidate budget once per selected receiver SSA group (`ids.len()`).
Later sites using that value rebuild arms without another debit: two sites can each get the same
five arms for a charge of five. This is not a limit of eight emitted arms. Selection happens later.
[Recorded controls](../../../performance/runtime.md#projection-and-emission-controls) lost the sole candidate
at word 6 with individual projection. Separately, forcing dynamic dispatch changed managed warm time
from 163 to 429 ns with unchanged physical entries. Neither justifies unbounded candidate products.

Keep deterministic static selection first. If profiling earns its cost, let Runtime sample bounded
hit/miss and target counts by exact caller, original site and selection context, not recyclable tag.
Today's [tier demand](../../../../crates/kagari-runtime/src/compact/jit/tier.rs) is not that histogram. Use an
image-owned signature index plus sparse incoming evidence; resolve nominated targets against the
full eligible directory **before** import truncation. Let Codegen rank bounded arms for 06 to select,
with stable ties and an explicit incomplete set. Recheck membership, ABI, captures and binding;
share choices, never live receivers. A miss uses the original operation once. Age hints with their
owner. No mandatory counters, unguarded prediction or all-sites × all-targets table.

- **General entries consume no mutable assumptions.** An ordinary slot may dynamically select a
  leaf using the adopted implementation's own evidence, never the old caller's proof. [Runtime](../../../../crates/kagari-runtime/src/vm/jit.rs)
  checks actual selection, type environment, exclusions, reentry state and each route's stack bound.
  Current needs its own valid adopted bindings; retained use also requires explicit backend approval.
  Rebound needs separate evidence for the exact retained caller and adopted ordinary callees. Both
  retained optimizations must work with zero credit, no active binding tables and no pending child
  frames. Neither inherits the other's proof. Otherwise select general before entry if admissible.
- For each optimized public/private implementation emit only consumed `Binding` inputs, exact private
  edges (`Private` imports their evidence recursively), and `Receivers` with declaring input and
  word plus selected binding for a closed-set proof. Flatten private evidence without a row. A
  folded helper imports its used facts, not unrelated optimizations of its public entry. A guarded
  miss needs no uniqueness proof. [Plan::assumptions](../../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
  emits the first two today; [Runtime](../../../../crates/kagari-runtime/src/compact/jit/tier/index.rs) resolves
  exact generated definitions and indexes revocation. A conservative slot call need not bind its body.
- If `normalize` gains a writing helper, revoke the optimized reader, even without a machine call.
  Keep unrelated rows and admitted code. An old closure retains its selected body and environment;
  ordinary calls inside select current code. Do not delete [general/rebound recovery](../../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
  per B1. A patch winning publication discards stale work even if ordinals still match.
- Give 12 final uses, exposure, logical origins, ordered inputs, results and failure paths. If a
  target disappears, replan dependents or decline before entry. Cranelift [object handoff](../../../../crates/kagari-codegen/src/compact/graph.rs)
  keeps `has_polls`, not all guards; [LLVM](../../../../crates/kagari-codegen-llvm/src/function.rs) consumes guards.
  Compare final branches before exporting compact per-use decisions. Both offline routes remain
  `Rebindable`; never import JIT-only assumptions to make their output match.

### 6. Refusal and cleanup are part of the decision

[Budget::spend](../../../review/codegen.md#native-preparation-and-publication) charges steps before bytes;
a failed byte charge can consume steps. Track attempts, cumulative work/bytes, peak live scratch and
committed growth separately. Bound one expansion, not project size. Release analysis after its last
consumer; do not retain candidate witnesses or solver queues in code images.

| Failure | Action |
| --- | --- |
| Initial analysis limit vs unsupported operation | Distinguish stage, body and resource despite today's [shared category](../../../review/codegen.md#p1--ssa-budget-diagnostics). Omit optional row, keep indices. Enforce required JIT entries and `require_all` for required projected rows before emission. Never reject Compact for optimizer cost. |
| Optional edit over budget, lost proof or unrecoverable exit | Keep last checked revision and fallback; if keeping a dynamic check changes exposure, recheck recovery. Do not refund work. Invalid SSA, bad evidence or compiler cancellation aborts compilation, not a successful decline. |
| Collecting miss or observation | [Escape](../../../../crates/kagari-codegen/src/compact/graph/escape.rs) and `recoverable` need final `live_roots`, not VM local masks. A staged argument survives local overwrite. Reject a live virtual root without a physical owner; retain full pending publication until coordinated cutover. |
| Executing failure | VM fallback only before entry. After effects use the exact residual site, never restart. Preserve enabled call and taken-backward polls; [Return is not a poll](../../../spec/execution.md#opt-in-execution-cancellation). Reacquire bases after stops. Runtime unwinds only admitted scopes, windows, roots, loans and leases once on fault, exhaustion, cancellation or reentry failure. |

## Remaining steps and acceptance

1. **Independent evidence.** [Topic 11](../../../../benchmarks/tools/optimizer_commit.rs) checks 10,000
   edits by concrete lengths and forward reachability: 2,500 accepted, 7,500 refused without
   mutation. Fewer equations do not price cloning, retained indexes, placement or GC.
2. **First production comparison if selected:** keep projection and pass order fixed. Route memory
   and expansion through one full-check commit; remove separate publish paths and post-commit
   evidence insertion only after parity. Compare refusal then success against success alone with
   equal and replenished budgets. Test huge/small siblings in both orders, 4,096-pair guards,
   invalid origins, sparse imports and edited joins in [graph](../../../../crates/kagari-codegen/src/compact/graph/tests.rs),
   [guards](../../../../crates/kagari-codegen/src/compact/guards/tests.rs) and [projection](../../../../crates/kagari-bytecode/src/native/jit/tests.rs).
3. **Cost gate:** compare full clone/full solve, batched full solve, then affected liveness against
   fresh derivation on every candidate, including rejected edits. Require identical facts and
   decisions at matched budgets. Measure clone bytes, retries, visits, admission losses and peak
   RSS separately. Keep selective repair only for repeatable end-to-end compile gains net of
   indexing and retention. Try block copy-on-write only if copying still dominates; no undo log
   or permanent duplicate liveness. Remove the old map only after both consumers migrate.
4. **Separate optimization trials:** identical stripped and independently edited inputs on VM,
   actual JIT and eligible AOT routes; both numeric policies, zero trips, alias writes, forced GC,
   reentry and cancellation. Assert results, effects, polls, trap words, releases, physical reads,
   checks, allocations and transfers. Vary 1/8/9 and 128/129 receivers, cold order, phase shifts,
   [private dependencies](../../../../crates/kagari-runtime/src/compact/jit/tier/tests/facts.rs), retained loops and
   [worker races](../../../../crates/kagari/tests/compact_jit/tiered.rs). Compare static/no counters against
   sampling on queries, document walks and one-shot scripts. Separate preparation, first call,
   warm, recovery, wasted compilation, text and retained heap. Require payback before retirement;
   [NA05-E](../../native-execution.md#na05-e-workload-and-regression-acceptance) investigates repeatable
   unrelated regressions above 5% and rejects cliffs or shifted costs. No timing assertions in CI.
