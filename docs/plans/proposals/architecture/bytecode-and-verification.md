# 04 · Compact, verification and artifact contracts

## Status and links

**Discussion proposal, not a new contract.** Source baseline `abde5a652`.
[Overview](../architecture-overview.md) · [current boundary](../../../architecture.md#compact-verification-boundary) ·
[05: build reuse](build-and-incremental.md) · [06: installation and lifetime](linking-and-code-management.md).
[Compact](../../../spec/bytecode.md), [artifacts](../../../spec/artifacts.md) and
[patches](../../../spec/bytecode/patches.md) govern behavior. No change to the
format, ABI, accepted programs, rejection rules or publication rights.

## Goal and non-goals

An [independent instrumenter](../../../../crates/kagari/tests/compact_composition/producer.rs)
can insert an allocating call before a branch. Verify the **new** arguments,
targets, live references, polls and fault PCs. A counter increment before a trap
must survive. Do not demand equivalence to the old call, compiler provenance or
source expressibility. The same rule covers interface dispatch, closures,
products and suspension. Offline inspection needs no engine or installed service.

**Decide now:** admit independent graphs in full. Keep the flow solvers;
consume owned evidence into a separate, installation-specific preparation step
(converged P1a in [Topic 5](../compact-bytecode-slimming.md)).
**Experiment separately:** move shared suspension maps to the body (P3) and
measure selective F6 Watch skipping (retaining verified trap `origins` per
`error-reporting.md`) / explicitly fixed non-reloadable CLI publication-digest
avoidance (P2, never inferred from section `03` length). Do not add an IR,
persistent proof cache, wire certificate, lazy admission or trust tier.

## Key decisions and invariants

### 1. Give each proof a scope and a last reader

| Question | Evidence and owner | What it cannot authorize |
| --- | --- | --- |
| What was supplied? | Bytecode [decoder](../../../spec/bytecode/encoding.md) checks framing, complete consumption, local directories, expansion and relocation with the actual suppliers. | A valid envelope does not establish valid code. |
| What can execute symbolically? | Bytecode admits the resolved graph and derives logical facts under [B1 and chapter 11](../../../spec/bytecode.md#verification-requirements). | No installed address, Host right, live handle, machine map or source replay. |
| What can this host run? | Runtime checks [B2](../../../spec/bytecode.md#linking) against the selected providers, binds slots and owns prepared code. | No permission to skip dynamic checks or reuse a plan on another installation. |
| What can change? | Bytecode checks P1–P5 against a pinned directory; Runtime owns writable modules, live predecessor and commit. | Neither a matching fingerprint nor a successful draft publishes anything. |

`KPKG` needs exactly its `KLIB` suppliers. `KAPP` closes the application, not
its authority. Both can refer to approved platform records. Resolve definitions
before uses in the actual importer's declared scope. Check each relocated index
against **its operand** (including narrow direct calls), not total program size.
Check platform records and resolved dependencies, visiting pairs once across
cycles. [Changing a transitive constant to 43](../../../../crates/kagari-bytecode/src/wire/archive/emit/tests.rs)
can disqualify an unchanged caller for borrowed supply. Emitting local records
can preserve a valid edit; it cannot authorize a changed fixed implementation.
Missing supplier bytes fail offline. A missing service alone need not prevent
`kg inspect`, but must stop binding if required. No implicit search or callbacks.

Borrow the [WebAssembly.Module](https://developer.mozilla.org/en-US/docs/WebAssembly/Reference/JavaScript_interface/Module)
distinction between reusable code and instantiation with actual imports, not
its compiled representation. Compact also needs importer grants, stable ordinary
bindings and retained lexical bodies. [EmbeddedImage::verified](../../../../crates/kagari-core-image/src/lib.rs)
can already share successful in-process verification. Two hosts can bind different
sinks to identical bytes. Neither a CI check nor a cached image selects that sink.

### 2. Admit the final graph once

1. [Close the catalog](../../../../crates/kagari-bytecode/src/verify.rs) over owners,
   applications, access, signatures, layouts and vtable suppliers. Collect lexical
   creation edges, banked captures and entry PCs before body workers start. Check
   exact Value vs Cell, private resume roles and outputs; do not ask Sema to infer
   a missing application. Keep ordered error selection by input record and PC.
2. [Scan each body](../../../../crates/kagari-bytecode/src/verify/structure.rs) into
   decoded operations and executable starts. Keep word PC (including `Wide`),
   decoded ordinal and block index distinct. Validate operands, roles, targets,
   fall-through and polling back edges even in dead code. Check each distinct
   Switch offset **at each use**; `+1` can land inside another instruction at
   the second PC. Share successors, retaining arm order and multiplicity for
   dispatch. Do not turn an origin-only counted-loop offset into a jump target.
3. [Forward flow](../../../../crates/kagari-bytecode/src/verify/flow.rs) starts with
   initialized parameters and captures and clean windows. Intersect definite
   initialization and exact staged types at joins; preserve the maximum possibly
   staged reference prefix and scalar dirtiness (`Some(0)` is not clean). Stage
   replaces one position; consume checks required inputs and retires **all**
   writes. Apply result writes only on success. Iterate reachable entries to
   stability including loops. Transfer unique state, share pages across forks,
   charge changed pages and revisits. Unwind is not a successful successor.
4. Derive suspension facts below. Keep `VerifiedFlow`'s reachable block ranges,
   checked operands, distinct targets, repeated arms and entry windows; release
   checker tables, full initialization states and predecessor scratch per body.
   Keep tail, receiver and length candidates as observations, not call authority.
   [Admission::collect](../../../../crates/kagari-bytecode/src/verify.rs) merges
   adjacent batches in order; batch size 128 is scheduling, not a validity limit.
5. Finish section checks and layout derivation before releasing a seal. Under
   [F6](../../../spec/bytecode/encoding.md#optional-sections), bad outer framing
   is fatal. Bad Debug structure discards that payload. A well-formed Watch that
   cannot be established drops watches **across this product**, including earlier
   workers' maps, retaining valid origins and documents. Isolate reflection and
   source-tail failures. Unusable base 03 leaves execution only; refuse requested
   patchability. Cancellation aborts, never downgrades. No partially checked entry.

### 3. Keep backward demand independent of forward validity

[Bytecode slimming](../compact-bytecode-slimming.md) and [compiler A3](../compiler-optimization.md)
propose `FrameMap` initialization subsets and supplied Await masks. **Reject as
specified.** Both arms can initialize identical `i32` and `i64` locals but stage
`i32` versus nothing or `i64` in outgoing scalar 0. Neither join proves an `i32`
argument or a clean Await. Conversely, redirecting a successor to a loop reading
`s` changes the required roots without changing initialization. Clearing that bit
passes the subset test. Keeping every initialized local can retain a dead Host
capability and change whether parking succeeds.

[JVM StackMapTable](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-4.html#jvms-4.7.4)
checks typed locals **and operand stack** at checkpoints; [HotSpot](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/classfile/stackMapTable.hpp)
checks jump targets against frames. Borrow explicit edge obligations, not the
inference that a forward type certificate establishes precise GC demand. Even
bitmap inclusion can cost `edges × ceil(locals / 64)` word comparisons. Dense
execution masks for 32,768 refs and 16,384 awaits cost 64 MiB before PCs.

**Algorithm to preserve.** For each reachable instruction `i` let `K` be its
successful reference definitions, `R` its reads (including local ranges), and
`W` its verified pre-step reference watches. For each analysis independently:

```text
out[i]    = union(in[s] for s in normal_successors(i))
in[i]     = uses[i] | (out[i] & ~K[i])          uses = R or W
at Await: program = out_R[i] & ~K[i]            before adding this operand
          watch_only = in_W[i] & ~program       includes a watch of old dst
```

[Demand](../../../../crates/kagari-bytecode/src/verify/demand.rs) indexes transfers
by 64-slot word, summarizes blocks backwards, seeds every reachable use (even
in a no-exit cycle) and propagates growing inputs to predecessors. Reuse one
lane per block; skip words without reads. [Record](../../../../crates/kagari-bytecode/src/verify/liveness.rs)
only at Await sites, replaying events backwards in touched blocks. Watch ends,
block ends and watched writes capture visibility without expanding every interval
at every step. Bound partial words to refs. Preserve one site per Await, even
unreachable (empty); skip suspension analysis when none. Calls affect earlier
sites but are not parks. Equal nonzero words share half-open ordinal runs; zero
or unreachable sites interrupt coalescing. Missing word or run means zero.

Example: `await f -> s; use(s)` needs neither old `s` nor a second copy of `f`
for that continuation. Watch `s` at the Await and the old `s` becomes watch-only;
watch it only after resume and the result supplies it. A loop to another read of
`f` makes it program-live. [Parking](../../../../crates/kagari-runtime/src/vm/parking.rs)
roots the pending operand independently, maps logical slots through actual homes,
checks reachable Host state and guards, and can omit inaccessible watches. Late
attachment cannot resurrect a collected value. Keep [10's](async-and-scheduling.md)
scalar prefix, root registration and restoration separate from this analysis.

### 4. Test one owner per suspending body

Today `ParkLiveness` repeats two optional `Arc<Maps>` per site; the maps are
already shared. [Projection::link](../../../../crates/kagari-runtime/src/code/control.rs) relocates Await **at ordinal** to a site
index. Trial one private `Option<Box<ParkTable>>` per body, absent without Await.
Store a boxed slice of `(pc, ordinal)` pairs and both maps of word → runs.

Build the same ordered sites and runs. Publish each map once after its solve;
clear the optional map once per affected body on downgrade. Move the table with
the body through seal, linker parts and `Projection`. Return a borrowed view from
`PreparedFunc::park(ExecPc)` after checking the Await tag and site index. Look up
word then containing run using **that site's ordinal**, subtract overlap at read.
No table ID in the wire or global side table. A saved frame borrows through its
retained selection, never through a new occupant of the same ordinary slot.

`verified_facts.rs` compares backward demand with independent forward searches
for use before replacement across 1,024 graph variants. A [dead Watch](../../../../crates/kagari-bytecode/src/verify/origins.rs)
even in a later body without Await drops earlier watch-only bits, not program
roots. Cover gaps, kills, 63→64 remap, PC/ordinal confusion and 16,384 awaits
(one run, last site dead). Initialized slots and single-step watches; no decoder,
production block summaries, allocation failure, actual GC or publication.

**64-bit header model:** `16 + 24S + 40M` → `8 + (S > 0 ? 64 + 8S : 0)` bytes
for `S` sites and `M` nonempty maps. Count two word-sized Arc counters; exclude
common buffers, slack, rounding and enclosing padding. Not a heap measurement.

No sites: 16 → 8. One site: 40/80/120 → 80 with zero/one/two maps, **worse**
for empty and a tie before indirection for one. At 16,384 sites with one map:
393,272 → 131,144.

Do **not** assume fewer headers speed up lookup. [Historical controls](../../../performance/scale/verification.md#forward-state-suspension-and-watch-replay)
put the repeated case at 4,994,276 additional peak requested bytes, but dense
512-site peak grew and the dense query loop slowed under sparse indexing. This
change removes per-site ownership, not transfers, binary searches or park copies.

### 5. Consume the seal into placement, not another verified program

**Current mismatch.** `VerifiedCompactProgram::assemble` leaves frames, groups,
iterations and native inputs empty. `prepare_for_link` consumes it and temporarily
borrows it back as the **same type** after binding. [Iteration](../../../../crates/kagari-bytecode/src/verify/iteration.rs)
clears replaced managed effects and shifts scalars. `flow(id)` can then select
expanded native input while [VM roots](../../../../crates/kagari-bytecode/src/verify/roots.rs)
read the original bank directly. The scoped borrow prevents exporting an owned
bound seal today; the risk is choosing the wrong coordinates inside that scope.

**Proposed split in `kagari-bytecode`.** Move dense columns and sparse overrides.

| Stage | Owned or borrowed data | Exit |
| --- | --- | --- |
| `VerifiedCompactProgram` | Immutable resolved program, owners, layouts, applications, vtable/closure facts, starts, decoded ops, flow, park tables and candidates. | Inspect/export, offline projection or consume. Editable extraction loses proof. |
| `prepare::Inputs<'a>` | Runtime-selected Buffer availability, proved iterator pairs, inherited named entries, projection request or admitted mount. | Borrow for one preparation only. No callbacks or registry stored in the seal. |
| `prepare::Draft` | Move checked columns in; take layout/flow ownership, add enum choices, iterations, VM frames, groups and sparse `NativeInput` overrides. | Expose read-only directory and explicit VM/native operation views, never `&VerifiedCompactProgram`. |
| Runtime link | Move `VerifiedCompactParts` and `ProjectionFacts` into slot, control, frame and code owners. | Release flow and placement scratch after last projection; retain selected plans and roots with their code. |

Put [06's initial ordinary numbering](linking-and-code-management.md) on an immutable
`PortableDirectory<'a>` view of checked records and storage, borrowed from either
seal or initial draft. [Records::initial](../../../../crates/kagari-bytecode/src/patch/directory.rs)
and [SlotPlan::new](../../../../crates/kagari-runtime/src/code/slots.rs) share the walk:
poll before filtering each wire, check narrowing and slot increment, yield
`(wire, stable slot, &body)` in wire order. Also expose the original decoded
relocation candidates needed by canonical publication (`wire/archive/emit.rs`).
Include fixed links; patches use `VerifiedPatch.slots` instead. Preserve
[parallel projection](../../../../crates/kagari-runtime/src/code/compiled.rs)
without borrowing a seal during preparation or exposing rewritten flow to capture.

1. Bind enum storage and prove private cursor uses against the **installed**
   `iter`/`next` chain, including `end_bound`. An alias defeats privacy. Missing
   optimization evidence keeps ordinary calls and polls; failed B2 is not a miss.
   Skip resume bodies for counted iteration. VM-only links can use this path.
2. For requested grouping, propagate external constraints across connected
   [groups](../../../../crates/kagari-bytecode/src/verify/groups.rs), including
   named entries and carrier budgets. Keep VM homes on post-iteration VM flow.
   Return decoded ops, flow and iteration together per placement; share by
   construction when there is no override. Do not clone every flow or make VM
   eligibility depend on native optimization. Coordinate [08](object-and-value-model.md).
3. [ProjectionFacts::prepare](../../../../crates/kagari-bytecode/src/native/jit.rs)
   emits no running local map for reference-free or `Resume` bodies. Otherwise
   reuse projected or mounted facts only for the **same checked product, body
   and placement**; derive missing VM maps and always derive grouped VM maps
   separately. [Before PC 0](../../../../crates/kagari-bytecode/src/verify/iteration/tests.rs)
   VM mask `3` vs native `1` keeps the string in both but the range only in VM.
   Mounted maps come from Bytecode [reprojecting checked bodies](../../../../crates/kagari-bytecode/src/native/bundle.rs),
   not from the DLL. [Offline AOT](../../../../crates/kagari/src/program/aot.rs) uses
   unbound inputs; [mounting](../../../spec/aot.md#bundle-and-trust-contract) still checks
   trust, target, ABI and exact artifact. Keep Exec carriers and Codegen SSA separate.
4. Query the same word PC **and [phase](../../../../crates/kagari-exec/src/roots.rs)**.
   Use `before` for local inputs, `suspended` only after target selection and
   argument transfer, `after` on success. A [closure receiver](../../../../crates/kagari-bytecode/src/native/jit/tests.rs)
   needs mask `2` before transfer but `0` suspended. Never apply the latter early.
   [Root staged/outgoing arguments separately](../../../../crates/kagari-runtime/src/vm/roots.rs);
   Await park masks never substitute for running maps. Recheck transformed exits,
   polls and roots in final coordinates.

### 6. Invalidate at the transformation, not by a universal cache key

**Distinguish three entries.** [100k split](../../../performance/architecture/projection.md#100k) reported 8,562 full
verification slots for both a one-body patch and a forced 7,429-body emission.
The former includes the **old** application, the latter the **new** one; both
include 1,133 provider slots. Sibling retry paid 15,991. These directory counts
measure neither dirty rechecks nor export bytes. [05](build-and-incremental.md) could avoid one old
pass on an ineligible edit, not the following independent admission.

- **Fresh input:** [verify_delivery](../../../../crates/kagari-bytecode/src/artifact.rs) decodes and resolves the actual set
  and runs whole-program verification, including on a prior-process exact hit.
  A record bound to ordered bytes only nominates an optional base. After edit
  eligibility require admission, preserved diagnostics, manifest and compatible
  overflow before deriving contracts. An unusable optional base can miss; never
  run defective required input or convert cancellation into a miss.
- **In-process export:** `verify_export` reopens the actual encoded set. Compare
  root, entry, overflow, modules, bodies (including float bits), source manifest,
  reflection and reload. Check delivery kind separately. Only exact resolved
  equality carries the proof. A different graph requires full verification; even
  success returns `same = false`. Only equality with preserved diagnostics lets
  [PackageProduct](../../../../crates/kagari/src/engine/source/driver/incremental.rs) bind a pending record once. This proves neither
  byte-for-byte reproducibility nor permission to install.
- **Offline [rebuild](../../../../crates/kagari-bytecode/src/verify/rebuild.rs):** consume
  a checked base under fixed demand, directory, incoming contracts and captures.
  Limit local replacement to ordinary bodies with unchanged ref banks. Remap
  literals in emission order per changed owner, append its exported suffix and
  rebase all referring exports. Relocate origins, recheck catalog and sections and
  replace **all** body facts in affected pool owners and shifted diagnostic users,
  including unchanged words. Rebuild sorted candidate indexes. Changed width,
  unsupported references or uncertain locality require normal assembly or full
  verification as applicable. Check cancellation before retry. No live update.
- **Patch:** keep [VerifiedPatchBodies](../../../../crates/kagari-bytecode/src/patch.rs)
  opaque. Resolve the whole group against one pinned directory before checking
  every supplied body. Raw words remain patch-local: [one supplied body](../../../../crates/kagari-bytecode/src/patch/tests.rs)
  can call resolved target `1` with no second body. Use resolved decoded operands,
  preserve input error ordinals and never export the partial graph as standalone.
  Check compatibility, grants, recipes and affected lookups. Revisit dependent
  effects and receiver assumptions to stability; a conservative unchanged slot
  contract needs no body replay. Invalidate derived native assumptions separately.
- **Identity:** executable fingerprint excludes optional sections; P2 base includes
  checked 03. Extra layout evidence can change P2 alone; corrupt evidence can
  remove eligibility entirely. Neither replaces [06's](linking-and-code-management.md)
  live installation/revision check under lock. Failure drops the draft, not old
  frames. Retained computations keep selected bodies; ordinary inner calls follow
  the adopted view. Recheck liveness, generation, loans, limits and cancellation at use.

## Remaining steps and acceptance

1. Run `uv run python benchmarks/tools/architecture_models.py 04`. Retain the independent
   [dense cyclic and window tests](../../../../crates/kagari-bytecode/src/verify/tests/async_cases.rs),
   [chapter 14](../../../spec/bytecode/conformance.md), raw rewrites and patch-only
   references. Require identical rule, record, PC, F6 disposition and cancellation
   under one/many workers; compare forced-GC results, effects, watches and cleanup.
2. Extend [artifact controls](../../../../crates/kagari-bytecode/src/artifact/tests.rs): compare rebuilt facts with full admission,
   replace words under equal signatures, shift only debug sites, swap companions
   and reopen a different valid graph. Assert fresh rejection vs no association;
   change installed providers under identical bytes and require fresh B2. Count
   old/new full passes, directory visits, remapped operands, `compact.rechecked_slots`,
   reopened bytes and `delivery.recheck` separately from link and first use.
3. Move iteration/group/frame policy first; switch initial, patch and offline
   consumers together. Remove bound fields from the seal, implicit flow selection
   and old entrypoints. No duplicate lifter. Preserve [F7](../../../spec/bytecode/encoding.md#limits-and-invalidation):
   checked growth, per-body amplified work, separate Watch work and fresh allowances
   per required placement. Optional native decline before entry still owes VM roots.
   Required exhaustion fails before publication. No project-wide count gate.
4. Measure matched cold/reused tiny CLI and [broad](../../../performance/scale.md#clean-build-and-source-free-vm)
   deliveries, stripped/debug/reloadable, VM and native. Separate SDK handoff,
   decode, admission, provider install, placement, first result and warm parking.
   Keep [provider setup](../../../performance/startup.md#cli-stage-isolation) separate from application verification.
   [BL06](../../../implementation-roadmap.md#modular-bytecode-and-applications) stays open. Require lower retention and
   no peak, first-use or park regression beyond paired noise, including one-site
   empty bodies and dense changing masks. Only then remove per-site Arcs and
   downgrade walks; keep both analyses.
