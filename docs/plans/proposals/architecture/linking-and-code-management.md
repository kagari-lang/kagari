# 06 · Linking, installation, reload and code lifetime

## Status and links

**Candidate design, not a new contract.** [Lifecycle evidence](../../../performance/architecture/lifecycle.md#old-units-current-routes-and-native-allocations).
[Overview](../architecture-overview.md) · [04: admission](bytecode-and-verification.md) ·
[Current ownership](../../../architecture/runtime/reload.md) · [07: activation](execution-engine.md) ·
[07a: storage](execution-data-model.md) · [11: optimizer](native-optimizer.md).
[Activation](../../../spec/module-activation.md), [patches](../../../spec/bytecode/patches.md),
[JIT](../../../spec/jit.md) and [AOT](../../../spec/aot.md) govern behavior.

Keep immutable views and exact leases. Share initial numbering independently.
Invalidate the implementation that spent a proof, not the whole allocation.
Test delayed cleanup under pressure before changing metadata ownership.

## Goal and non-goals

Let editors retain a callback across hundreds of edits and services keep
unrelated kernels hot without copying a program per actor or scanning history.
No wire or public SDK change, new loader, state migration, actor rendezvous,
forced purge, on-stack replacement or general deoptimizer.

## Key decisions and invariants

### 1. Link one installation, not one process-wide registry

Keep the [Core seal](../../../../crates/kagari-core-image/src/lib.rs) reusable. Two hosts
can share verified bytes yet select different [Std groups and sinks](../../../../crates/kagari-stdlib/src/portable.rs).
[Bundled installation](../../../../crates/kagari-runtime/src/native/bundled/installation/compact.rs)
checks foundation, owner cohorts, dependencies, selector maps and storage.
[Published::install](../../../../crates/kagari-runtime/src/code.rs) binds actual providers,
importer rights, records, layouts, callable dependencies, statics and entry.
Keep dynamic generation, receiver, loan and resource checks at use. Reject
[trust tier 0](../compact-bytecode-slimming.md) as installation authority. Only
consider sharing parsed declarations with the exact immutable image/map pair
if isolated repeated setup warrants it. Full minus Core launch time is not that cost.

**First change: share a rule, not a table.** [Records::initial](../../../../crates/kagari-bytecode/src/patch/directory.rs)
filters ordinary bodies and `append` assigns the next slot. [SlotPlan::new](../../../../crates/kagari-runtime/src/code/slots.rs)
independently filters and numbers them. They agree today. For
`[ordinary, resume, ordinary]` the wire map is `[0, –, 1]`, inverse `[0, 2]`. Counting
resume in just one path would redirect or lose a replacement.

- Put one checked initial ordinary-slot walk on `kagari-bytecode`'s immutable
  portable directory view. Both `VerifiedCompactProgram` and [04's `prepare::Draft`](bytecode-and-verification.md#5-consume-the-seal-into-placement-not-another-verified-program)
  lend that view of portable records and storage. Preparation consumes the seal;
  it never exposes `&VerifiedCompactProgram` or uses rewritten flow for numbering.
  Poll before filtering each wire, check narrowing and increment, then yield
  `(wire, stable slot, &body)` in original order.
- Directory capture inserts contracts at assigned slots. Runtime fills transient
  forward/inverse vectors and the fixed catalog even without reload evidence.
  Delete its role filter and `stable_to_body.len()` numbering. Two borrowed walks
  need no owned enumeration or change to the [scoped projection join](../../../../crates/kagari-runtime/src/code/compiled.rs).
- [Patch resolution](../../../../crates/kagari-bytecode/src/patch/resolve.rs) is separate. Consume
  `VerifiedPatch.slots`, never the initial walk. Replacements reuse installed slots,
  omissions survive, additions append from installed length and resolve as a group.
  Keep lexical operands local. Check actual relocated widths, not a global body
  count. Release relocation scratch after last use.

### 2. Which identity answers each question?

```text
SharedProgram -> Published { revision: Arc<Revision>, reload: Arc<LineageReloadState> }
Revision      -> ProgramImage { binding pages, descriptors, recipes, providers, ... }
              + CompiledCode { bytecode | JIT cache | AOT mount policy }
actor view    -> revision + optional frozen native snapshot
Selection     -> BodyRef { Arc<Unit>, local } + Arc<Descriptors>
Unit          -> prepared members + lexical child units, never the ordinary call graph
```

Keep these [Runtime owners](../../../../crates/kagari-runtime/src/code.rs). Only preparation
and publication need the reload directory. No revision-to-predecessor chain.

| Question | Lookup and lifetime |
| --- | --- |
| Which declaration? | Resolve a verified public path at bind. [NamedEntry](../../../../crates/kagari-runtime/src/code/entry.rs) checks lineage, slot presence and introduction image against the adopted row. Sibling drafts can add slot 70 at epoch 2; only the winner's introduction works. A separately linked copy fails even with identical bytes. |
| Which body now? | `ActiveSlot.target` supplies a `BodyRef`; pair with **adopted** descriptors. Preserve introduction and prior named-callable demand. Once physical transport differs, replacement cannot restore `uniform_transport` merely by matching its immediate predecessor. |
| Which body then? | `BodyId = (defining image, local ordinal)` identifies a definition, not its execution environment. [Resolved](../../../../crates/kagari-runtime/src/code/selection.rs) borrows both owners. Capture a `Selection` on escape or when the turn pin is insufficient. A lexical child follows the selected unit and inherits execution descriptors. |
| Which machine implementation? | Index the frozen JIT snapshot by `BodyId` or take the exact mounted entry. Addresses, tags and dense compiler ordinals are local accelerators. None proves layout, entry eligibility or liveness. Keep the actual artifact, variant, sites and stack proof together through cleanup. |

Direct calls, named values, ordinary recursion and callbacks into named Script
select again. Interface calls use the actual boxed application, caller's checked
view and current method slot, not a wire vtable number or fresh trait search.
A retained Native import keeps its installed adapter, not an indefinite loan.
Do not turn a retained self call into a restart of the old body.

A v1 factory unchanged in v2 creates a closure with v1 code and v2 descriptors.
Under v3 it allocates in its execution generation, creates its own lexical
children and calls the v3 formatter. Inlining must preserve each scope's
allocation generation, calls and fault words or leave the call intact. A new
turn after suspension can select another formatter; entry invalidation cannot
repair a folded replaceable call embedded across that boundary.

**Handoff to 07.** Select, admit, then start. Keep evaluated inputs, call poll,
receiver checks and fault order. Preserve `(index, retained)` on a capacity miss:
even a current-generation closure can have a unit-local index. No second poll,
resolution, import or effect. A queued v1 `10 + helper()` first driven in v2 is
**fresh** for route selection only: `helper` now returns 32, hence **42**, not
11 (frozen graph) or 100 (replacement entry). Cold Futures keep their family.
A parked frame **continues** at its saved ordinal with its own maps, roots and
provider even at entry PC. No machine stack crosses a wait. Protect the reply
until commit or record the actual fault before unwinding only the owned suffix.
Return is not an automatic poll; preserve its site for terminal arbitration.

### 3. Publish once; adopt independently

1. **Prepare privately.** The [SDK](../../../../crates/kagari/src/program/reload.rs) captures source
   replay and Runtime base together, releasing its coordinator before IO or
   compilation. `kagari-sema` checks affected lookups and source commitments;
   `kagari-compiler` includes affected installed applications even after their
   last fresh private call disappears. [Binary](../../../../crates/kagari-runtime/src/code/patch.rs)
   instead uses host-writable non-library owners, not source-only grants.
   Check portable P2 separately from live identity. Bytecode enforces P4/P5,
   including every supplied body, importer and affected caller obligation.
   Preserve entry, overflow policy, aliases, access, layouts, trait mappings,
   providers and direct static recipes. No new module or implicit deletion.
2. **Build Runtime's `Draft { base_image_id, next, changes }`.** `Directory::commit`
   updates a private clone. Link additions, checked table extensions, units,
   static prefix and required code before exposure. Use fresh nonwrapping image
   IDs even for siblings; an epoch is not a draft ID. Compute JIT changes even
   against an empty cache; VM-only drafts need no native reverse index.
3. **Stage under the destination cursor.** [JitCache::stage](../../../../crates/kagari-runtime/src/compact/jit/tier.rs)
   checks the exact previous State, takes its **latest** snapshot and applies
   changes once into private pages. Hold the cursor through commit, not the
   snapshot mutex. No compilation under the publication mutex. VM skips staging.
4. **Commit.** Under [SharedProgram](../../../../crates/kagari-runtime/src/vm/publication.rs)'s mutex
   recheck the exact authorized installation/base and cancellation. With no
   fallible work left, retire the old destination, switch the weak cursor,
   replace `Published` and Release-store its epoch before unlock. Release writer
   guards before sampling resets and old-root destruction. The SDK serializes
   the infallible replay replacement (source advances, binary clears) with this
   operation; actors never read replay. No initializer, Script or Host callback.
   Stale, cancelled or failed staging exposes no slots, resets or baseline change.
   Consume public drafts once. Cancellation after the switch cannot roll it back.
5. **Adopt at outer call or scheduler drive.** [Vm](../../../../crates/kagari-runtime/src/vm.rs)
   Acquire-checks the epoch, captures a changed root under the mutex, releases
   it, services due literal collection and reserves both static cells and roots
   before advancing lengths or view. Check the prefix on first use too. Failure
   preserves the old selection and logical lengths for retry. Skipping B for C
   still adds B's cell; first read runs B's recipe with C's ordinary helper.
   Preserve ready values and poison. A later publication waits for the next
   boundary **for this actor**; synchronous reentry stays in the outer turn.

**Second clock.** After static adoption, Acquire-read the worker generation
**before** snapshot capture. Reuse only on matching revision and generation,
not local cutoff (possibly zero). Races remain detectable next turn. Fixed
actors see worker progress until retirement, then keep the last snapshot and
cannot submit to its successor. Frozen route lookup needs no per-call lock or
epoch test. Tier sampling may `try_lock` the cursor and skip a busy submission.

### 4. Admit machine code only for the facts it consumed

Keep one bounded engine queue and one publishing worker. `CompileRequest`
holds weak cursor/root plus demand. On dequeue choose the current destination,
recheck root eligibility and any required general entry. Build a bounded dense
[selection](../../../../crates/kagari-runtime/src/compact/jit/tier/selection.rs), drop the revision,
compile owned inputs. `target_end: 1` publishes one worker root, not private
imports. Eager batches remain distinct. Under the cursor check exact destination,
live detached owner, validated artifact and budget. Swap rows, proofs, exports
and cutoff together before Release-advancing the checked clock. No wrap or
advance on refusal. Retry eligible cancelled work; a context refusal may split
an uninstalled root, invalid evidence may not. No actor loans on the worker.

| Order | Required result |
| --- | --- |
| Worker wins after draft preparation | Stage against its rows. Invalidate new consumers too; keep an unrelated neighbor even on the same page or allocation. |
| Patch wins after worker selection | Discard the late result even if every body survives: adding an implementor can change an unguarded proof. Reopen eligible demand. Work not yet selected may use the new context. |
| Unrelated installation advances the clock | Refresh visibility if needed. Never reject a semantic draft on that clock. |

Keep link-time projection: [individual projection](../../../performance/runtime.md#projection-and-emission-controls)
lost the sole closure candidate at PC 6. Price inputs separately from text.

**Proof boundary.** Today [Graph::assumptions](../../../../crates/kagari-codegen/src/compact/graph.rs)
collects absorbed scopes and memory uses; [Cranelift's plan](../../../../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
merges actual private calls. Keep final semantic uses with `kagari-codegen`,
physical transfers, bounds and sites with targets, checked [Assumption](../../../../crates/kagari-exec/src/jit.rs)
records with `kagari-exec`. For the first speculative call, have the shared
plan merge absorbed facts with the target's confirmed edge set. Remove the
backend-local merge only after equal evidence for declined and emitted edges.
Only Runtime translates artifact origins into installed keys. Never derive
all dependencies from surviving calls.

- `Binding(slot)`: a consumed implementation, including folded results and
  narrower effects. `tick` privately calls `apply` which folds `damage`: revoke
  `tick` on a damage edit even without public `apply`. Follow that artifact's
  private edges once per root through cycles; stop at folded evidence. Do not
  import an unrelated public optimization. Conservative slot calls survive.
- `Definition(BodyId)`: an exact predicted arm without a slot, possibly from
  another factory. Revoke before tag reuse. `Receivers(ViewId)`: unguarded
  uniqueness, including affected ancestors; an exact constructor needs no such
  assumption. Recompute affected recursive effects to stability. A newly
  collecting callee invalidates elided root protection, not just its address.
  For [11's slice proof](native-optimizer.md#slice-exit-proof), replace a Script helper with
  one calling an installed reentrant adapter. Remove affected shortcuts and maps
  together from the successor. Keep old sites through cleanup; reentry sees the
  pinned turn. Never infer provider compatibility from a reused tag or signature.
- Keep [one reverse index](../../../../crates/kagari-runtime/src/compact/jit/tier/index.rs) from key
  to consuming IDs. Visit changed memberships, retired definitions and isolated
  retries. Test current and rebound proofs independently. Omitted-input hints
  can wake a caller without revoking its proof. Remove invalid exports and
  obsolete edges; a shared key retains one member while either use survives.
  Bound private expansion per root; refuse the shortcut, not independent roots.

**Route, not reselection.** [VM ingress](../../../../crates/kagari-runtime/src/vm/jit.rs) uses the
same binding for reservation and entry. Respect observation, exclusions and
sticky failure. Private current requires a valid proof and, for a retained
selection, explicit retained safety. Otherwise consider an eligible separately
proved rebound loop, then general code. Check actual headroom for the chosen
variant. Exhausting selected machine alternatives is native exhaustion, not
an interpreter retry. An optional miss permits VM import only before body work
with compatible inputs. Never replay an admitted prefix. Keep today's pending
publication until the [ABI cutover](../native-call-abi.md) passes independently.

Discard an active optional Tiered worker row losing both shortcuts. Restore an
Eager foreground general entry on invalidation. Keep [detached recovery](../../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs):
a loop first hot after address reuse needs a general path independent of the
new occupant; rebound may import checked current ordinary leaves. Reject
[compiler B1](../compiler-optimization.md)'s blanket deletion. `require_jit_entry`
is a preparation gate, not a promise about every call. Static AOT rejects edits;
`RequireEntry` rejects scheduler entry and bytecode successors. Reloadable
fallback keeps unchanged and exact mounted code, never starts a JIT.

### 5. Remove routes, then release owners

- [Addresses](../../../../crates/kagari-runtime/src/code/machine.rs) counts routes in one root,
  not escaped computations. When the last route disappears, retire each member
  and release child routes. [Units](../../../../crates/kagari-runtime/src/code/units.rs) collapse
  lexical cycles, keep sparse ordinals and destruct iteratively. A live closure,
  Future, queue item, frame or installed static recipe can still own a unit.
  Reading one actor's static cannot release the recipe needed by future actors.
- **No reverse edge from metadata.** `Descriptors` already holds IDs, aggregate
  contracts, storage layouts, record schemas and collection codecs. Codecs store
  `NamedEntry` values, not bodies. [Pending conversion](../../../../crates/kagari-runtime/src/task.rs)
  may need those descriptors; a diagnostic needs [symbols](../../../../crates/kagari-runtime/src/code/symbols.rs),
  not the frame. Retain actual backing for escaped [literal leaves](../../../../crates/kagari-runtime/src/heap/strings.rs).
  None should own a revision, unit, adapter closure, snapshot or DLL. Never
  reconstruct admission from readable type data. An object containing a real
  callable is **not** a metadata-only control. Separate heap reachability,
  side-table sweep and provider lifetime from the object's nominal identity.

### Last reader versus delayed cleanup

[Real eager Cranelift](../../../performance/architecture/lifecycle.md#old-units-current-routes-and-native-allocations)
kept 128 sampled helper batches after fixed actors or closures were released,
full GC and 256 more entries. Further edits left just the shared initial batch
by edit 9 or 2 respectively. A snapshot alone kept code without its Unit;
parked work kept Units without comparable native growth. Do not split metadata,
purge after N epochs or promise idle reclamation on that evidence.

| Event | Owner and observable consequence |
| --- | --- |
| Last computation releases its selection | [10](async-and-scheduling.md#4-order-cancellation-by-the-decision-it-can-still-affect) owns terminal retirement; a cancellation request or wake is insufficient. A dropped closure root can still need GC. A detached projection has a weak Unit; expiry denies entry, not necessarily storage. |
| Sweep removes an expired row | [Index](../../../../crates/kagari-runtime/src/compact/jit/tier/index.rs) rotates through at most `2 × retired + 64` on edits or 64 per worker reclaim. Recheck exact State and snapshot under the cursor; discard stale work. Remove leaves and reverse memberships too. Only the last indexed sibling removes that batch from directory totals. |
| Final strong batch owner drops | [CompileResult](../../../../crates/kagari-runtime/src/compact/jit/tier.rs) refunds charged worker text and tables once, including reader-only retention. Eager foreground batches are not worker charges. Track directory growth separately. AOT keeps the DLL pinned through final use. |

Like [HotSpot non-entry versus flush](https://github.com/openjdk/jdk/blob/jdk-21-ga/src/hotspot/share/code/nmethod.cpp#L1321-L1453),
separate denying new routes from freeing storage. Use exact owners, not stack
scanning or deoptimization. Weak expiry does not establish OS page release.

## Remaining steps and acceptance

1. **Control.** [Topic 06](../../../../benchmarks/tools/code_retirement.rs) checks both worker orders
   and 11/42/100. Check the v2 stamp too: a wrong v3 environment also returns 42.
2. **Land numbering alone.** Compare both views against stripped mixed-role
   vectors, fixed and patchable links, reordered replacements, narrow operands in large
   graphs, cancellation across skipped roles and failure before visibility.
   Require identical P2, slots, grants, entry and calls. Then preserve the
   [reserve failure](../../../../crates/kagari-runtime/src/vm/publication.rs), [queue](../../../../crates/kagari-runtime/tests/compact_facade/reload.rs),
   [interface](../../../../crates/kagari-runtime/src/vm/tests/interfaces.rs) and [AOT](../../../../crates/kagari-runtime/src/vm/tests/jit/aot.rs)
   oracles. Check replay, trap words, roots, effects and actual entry routes.
3. **Pressure without edits.** Repeat 1/16/128 replacements with real eager
   batches and separately charged Tiered batches. Compare holder drop + GC,
   warm calls alone, then repeated unrelated optional worker demand at text
   and table limits separately. Prove actual reclaim attempts past a live
   prefix; compare an extra edit separately. Hold a sibling row, then only a
   saved snapshot across unlink, then drop it and retry demand. Record weak
   revision/Unit/batch witnesses, cursor progress, invalidations, active and
   detached rows, unique indexed versus reader-only bytes, worker debits and
   first successful retry. Never add overlapping sampled and indexed totals.
   Reject premature refund, lost neighbor, stale reinstall or stalled progress
   under repeated eligible pressure after final release. Isolate [R13](../../../review.md#r13--type-and-layout-provenance-retains-retired-code)
   record/provider holders and mounted libraries separately through teardown.
4. **Rolling backlog.** Keep the [alternating-reader gate](../../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs#L456-L488):
   replace 512 cold projections across 23 images, rotating two Unit readers.
   After each edit require at most `4 × 512` detached projections and **zero**
   indexed batches. This fixture bounds backlog, not program size or live text.
   Repeat with worker code and alternating snapshots: measure detached rows,
   indexed batches and charged reader-only batches independently. Reject a sweep
   that chases new arrivals forever or refunds code a reader can still reach.
5. **Gate native changes independently.** Extend [proof controls](../../../../crates/kagari-runtime/src/compact/jit/tier/tests/facts.rs),
   [shared refunds](../../../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs) and the
   [two-order race](../../../../crates/kagari/tests/compact_jit/tiered.rs) with receiver-only edits,
   tag reuse and cancellation. Require `tick` 11 → 42 without stale reinstall,
   `heal` native at 17, exact old loops and progress after the last reader.
6. **Price the whole path.** Alternate Release pairs and A/A. Vary rotating
   edits, staggered actors and proof fan-out. At fixed changes and fan-out,
   growing unrelated slots must not cause linear page copies or proof visits.
   Separate link, first result, patch, adoption, queue delay, recovery, warm
   and teardown. [Reclamation](../../../performance/runtime.md#native-compilation-targets) doubled first use
   despite similar warm results. Use [1M/10M targets](../../../implementation-roadmap.md#proposed-operating-targets), not ceilings.
