# Incremental hot reload for a live installation

**Active after P2b-S. H0–H6 complete locally, H7 next.**
The [activation contract](spec/module-activation.md) and
[Runtime walkthrough](architecture/runtime/reload.md) describe the
incremental publication path. The [roadmap](implementation-roadmap.md#host-api-and-update-execution)
tracks sequencing. H0–H7 also own tiered JIT adoption and
[large precompiled application startup](#large-precompiled-application-startup).
The [background compiler](spec/jit.md#optional-background-compilation)
already exists. Source startup optimization is a separate discussion.

## Decision

**Replace script implementations, append definitions and preserve every
installed contract.** A patch names only its changes and the dependencies
needed to check them. Everything else remains installed. A host deploys a
new installation for structural changes and coordinates any state migration.
Patching changes the shared installation for all its actors. A
[temporary script](transient-script-design.md) has a separate lifetime and
cannot publish a patch implicitly.

Consider a correction to `damage` in a program with 50,000 functions.
At H0 the SDK staged a complete product. Bytecode admitted the whole graph
and Runtime rebuilt the image and compared it with its base. An old closure
could keep the entire image's code allocation alive. The number is illustrative.

Under this design a compatible edit replaces the implementation in the
existing `damage` slot. A caller using that slot keeps its code. A caller
that folded the old result needs a new optimization decision. Neither
case requires resubmitting the other 49,999 functions. A patch affecting
many generic instances or optimized callers can still be expensive.
Measure the affected set and actual work separately.

### What a source edit means

| Operation | Target rule |
| --- | --- |
| Replace a function or method body | Allow private and public script functions, existing trait methods, generic and async bodies. Preserve owner, callable identity, access, receiver, parameters, result, effects required by the caller, calling convention and Host obligations. |
| Replace generated code | Locals, branches, closure captures and suspension points can change with their enclosing implementation. An existing computation retains its original code and environment. |
| Append functions and types | Allow private or public functions, helpers, structs and enums in existing script modules. Add fresh identities, checked layouts and nonconflicting exports together. An existing type alias or path cannot be redirected. |
| Append a relationship | A fresh outer nominal type can implement existing traits. Check coherence, closed parent rows and slot targets. Preserve all prior selections. Allow new concrete applications of existing valid generics. |
| Append state | Add module statics, including public ones, and function-local statics. Allocate new slots, initialize lazily and retain their defining recipes. |
| Change the installed contract | Reject removal, renaming, identity reuse, changed published signatures, fields, variants, trait surfaces, existing implementation relationships, static contracts, public constants, paths or entry. Reject changes to fixed infrastructure, provider authorizations or overflow policy. |
| Deploy structural changes | A fresh installation owns changed schemas, dependency topology, new modules or trait declarations, new Host services and migration. A corrective patch can restore a former body while preserving intervening additions. |

This deliberately narrows the existing [alias rule](spec/module-activation.md#public-namespace-continuity).
Today a compatible function alias may retarget. The target permits new
paths only. Freeze the source binder and bound contracts of installed
declarations in source editing. Sema still checks edits to unpublished
source and their consequences. Compact has no source-level predicate
inventory. Runtime protects concrete contracts only. H0 must revise the
owning clauses and examples before the corresponding behavior changes.

An omitted patch entry means reuse. A source edit that explicitly removes
an installed declaration or a local static is an error. Compare changed
source owners with their checked baseline before emitting the patch.
Reordering or editing trivia preserves identity. Match named block-local
functions by lexical owner and checked key. Reject ambiguous matches.

### Adding a type to a live interface

A game already accepts a list of `DamageRule` values. A patch introduces
`ArmorRule`, its `DamageRule` implementation and a change to the rule
factory. Keep `ArmorRule` private when only the factory constructs it.
Export the type and an accessible constructor if other modules need to
name and construct it. Existing consumers keep the same interface. The
patch never inserts objects into an existing list or reruns its initializer.

Publish the new layout, methods, closed views, tables and optional exports
atomically. Check all reached parent and associated outputs, including
diamond consistency. An existing interface call must work for the new
receiver. Invalidate optimizations that assumed a closed receiver set.

For source, a new `Rule<T>` qualifies as a new outer type. Instantiating
an old `Rule<NewType>` does not license a new impl on `Rule`. Use a new
wrapper to give an old value another role. Disallow new blanket rules
affecting installed types. Sema owns that distinction. For stripped input
check actual receiver/view keys, existing rows, installation authority
and targets. A new row for an old receiver needs an independently
established right to extend that relationship. A producer's assertion
that a generic impl existed is insufficient. H0 must specify when that
right is available and reject unrepresentable additions explicitly.

### Function-local statics

Follow [function-local statics](spec/modules.md#function-local-statics).
The named owner and static name identify one cell per actor, shared by
all specializations and recursive calls. A closure may use its enclosing
cell. Anonymous closures and async blocks cannot declare one. The closed
type and initializer cannot depend on the owner's arguments or captures.

For example, patch `next<T>` to introduce `static var count: i32 = 0` and
increment by one. A later patch changes the increment to two. The
[SDK scenario](../crates/kagari/tests/compact_composition.rs) observes
1 then 3 across two specializations on one actor and 2 on an idle actor.
Removing the cell fails and the first actor can still reach 5.

Preserve the installed owner, scope, schema, mutability, existing grants
and direct recipe with its resolved bindings. Compare touched source
owners directly. A patch cannot supply a new recipe for an existing cell.
Its ordinary helpers remain replaceable.

Today [reload checks](../crates/kagari-runtime/src/code/statics.rs) require
equal concrete grant sets. H0 must specify how a new application proves
it belongs to the installed named owner. For example, adding `next<bool>`
to `next<i32>` may extend access to their one cell only after that proof.
Use the checked declaration and application identity. Reject a missing
proof, a sibling claiming the same name or a rewrite of an old grant.
Keep [per-body access checks](../crates/kagari-bytecode/src/verify/structure/ops.rs)
for both input routes, including generated children in their exact family.
Revise the [static contract](spec/module-activation.md#static-publication-compatibility)
before permitting that extension.

## Ownership and execution

### CodeLease split

Today [ProgramImage and CodeLease](../crates/kagari-runtime/src/code.rs)
put the slot map, prepared bodies, descriptors and compiled code behind
one shared lease. A single generated closure can retain all four. Split
by the lifetime of each reference. The following are logical responsibilities.
They require neither a Rust type per row nor an allocation per function.

```text
Installation
  concrete function identity -> stable slot, introduction and contract
  type, layout, Host and static descriptors -> stable installed facts
  static slot -> exact initializer unit + introducing generation
Publication -> current root R       Actor -> adopted root R or earlier
  root -> visible installed facts, including additions in this revision
       -> binding pages[slot] -> exact unit, local entry
       -> eligible native entries -> executable owners and required bindings

Selected computation -> exact unit + local body + generation + environment
  generated child    -> local body in that family
  ordinary call      -> stable slot in the actor's adopted root
```

| Current storage or consumer | Target reference and release rule |
| --- | --- |
| [SlotPlan and ActiveSlot](../crates/kagari-runtime/src/code/slots.rs) | Keep the installation's concrete key, introduction identity and stable caller contract. Only the binding to a unit and entry changes on replacement. Keep the inherited named-callable and transport guarantees across skipped revisions. Store current-body facts with the binding. Resolve wire indices during linking. |
| [Prepared bodies](../crates/kagari-runtime/src/code.rs) and closure tags | Group a named implementation with its exact children and resume bodies. Keep local offsets, captures' layouts, code-specific constants, fault origins, stack and GC maps together. Store actual captures and roots on the actor. No edge from a unit back to the selecting root. |
| [Heap callables](../crates/kagari-runtime/src/heap/callables.rs), [Futures](../crates/kagari-runtime/src/heap/futures.rs), [queued work](../crates/kagari-runtime/src/vm/driver.rs) and [parking](../crates/kagari-runtime/src/vm/parking.rs) | A named value stores its slot. Generated closures (even without captures), cold Futures, admitted work and parked frames keep the exact unit, local body, type and provider environments. Acquire ownership before escape, suspension or a safepoint that could remove the last owner. |
| Aggregates, packed enums, DTO schemas, collection bindings and literals | Keep immutable descriptors and backing storage reachable by their actual users, including [DTO conversions](../crates/kagari-runtime/src/vm/dto/types.rs) and old objects. Preserve originating layout and generation checks. A descriptor or escaped literal alone cannot retain executable code. |
| [Static slots](#static-cell-adoption) | Each immutable slot owns the original initializer family and its provenance. An actor owns cell state and GC roots. A cold cell needs only its position. |
| Compiled code and [retained templates](../crates/kagari-runtime/src/compact/jit/tier/retained.rs) | Keep rebind inputs with their defining unit. The selected backend view pins its [native allocations](../crates/kagari-exec/src/jit/image.rs), referenced leaf code and metadata through the last reader. A multi-entry allocation retires as a group. Dependency indexes and queued jobs must not pin obsolete units. |

Keep exact children local to their family. A shared child needs an explicit
shared owner. A resumed frame creates children from its original family.
The actor owns the heap, GC roots, cells and tasks. The compiler and SDK
own source dependencies and specialization requests. Runtime consumes
checked concrete applications.

For example, R1 and R2 share the unchanged `heal` unit. Replacing `damage`
changes one slot binding. A closure from R1 keeps its defining family even
after the last actor leaves R1. If it calls `damage` by slot, that call
alone retains neither R1 nor the old `damage` unit. If the closure belongs
to the old `damage` family, it retains that family until its own release.
Measure physical batch retention separately from logical unit lifetime.

#### Identity and lifetime

- **Named call.** A [stable slot](../crates/kagari-runtime/src/code/slots.rs)
  selects the implementation in the adopted root. Preserve lineage and
  introduction identity across competing drafts. Never recycle committed
  slots. Ordinary calls, including recursion, create no strong unit edges.
- **Exact body.** Qualify a local body number by its defining unit. Use
  that pair for [caller checks](../crates/kagari-runtime/src/heap/callables.rs),
  captures, root maps and retained entry lookup. Keep the call site within
  its caller. Wire ordinals and addresses have no independent identity.
- **Execution generation.** Ordinary entry selects the adopted revision.
  Admitted frames, closures, Futures, queued invocations and initializer
  recipes retain their selection. An ordinary call inside them selects
  again. Carry the selected generation with existing execution state.
  [VM allocations](../crates/kagari-runtime/src/vm/dispatch/effects.rs)
  and [native constructors](../crates/kagari-runtime/src/code/compiled.rs)
  must use it even when the body is shared. Do not bake the original
  body's epoch into reusable code. Keep original fault locations and
  [JIT exclusions](spec/jit.md) scoped to their exact image and body.

A [short closure tag](../crates/kagari-runtime/src/code/closure_tags.rs)
can select a private capture layout. Its binding is an optimization
dependency. Use the existing installation pool. Recycle a tag only once
no live callable, usable guard or still-admissible batch can interpret it
as the old target. Invalidate stale consumers before reuse, including
[embedded comparisons](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs).
Preserve ordinary dispatch for tag zero and the named-function sentinel.

Start with copy-on-write pages of slot bindings and a shared indexed
directory. Copy only changed pages and affected index paths. Avoid cloning
all directory heads or following one link per prior patch. Page fanout is
a measurement choice. Compare lookup cost and memory with current dense
tables. A global mutable pointer per function cannot publish several
related changes atomically for independently adopting actors.

### End-to-end flow

```text
Fresh KAPP -> verify complete artifact -> link installed contracts and R1
           -> actor enters R1 -> interpret cold tiered entry -> sample hot code

Source edit + SDK baseline -> affected instances -> Compact changes --+
Independent binary patch --------------------------------------------+
  -> resolve the pinned base plus additions
  -> verify changed bodies and affected invariants against base + additions
  -> stage changed pages, recipes, backend eligibility and SDK baseline action
  -> commit against the pinned base -> actors adopt on their own outer entries

Worker -> compile immutable projection -> validate result against destination
       -> publish eligible batch -> later outer entry can use native code

Last reader leaves -> release superseded pages and unreferenced units
                   -> release native allocations after their final users
```

Both patch paths use [the same verification rules](#concrete-obligations).
An initial KAPP load has no patch base. A JIT completion changes executable
availability only. It cannot commit a source baseline, install a new slot
or advance an actor's adopted revision.

### Publication and adoption

1. The host chooses an installation. Pin its exact committed revision,
   provider environment and source baseline where available. Decode or
   compile against this base. Resolve mutual additions in a private
   directory, then validate every change and affected dependency.
2. Prepare code, appended records, static recipes, affected optimized
   entries and the next lookup root privately. Poll cancellation and reserve
   publication resources before commit. Run no script or Host callbacks.
3. Under the [publication lock](../crates/kagari-runtime/src/vm/publication.rs)
   recheck installation authority, base and cancellation. Commit directories,
   dispatch, metadata, static slots and the coordinated SDK baseline
   as one observable revision. Publish the epoch last. Reject stale or
   foreign drafts. Failure leaves no new names, reserved live slots or
   changed cells. Drop retired owners outside the lock.
4. Adopt one snapshot on outer entry or scheduler drive. Synchronous Host
   reentry shares it. An actor can finish A while another uses B. Reserve
   actor storage before switching. Allocation failure preserves the old
   view and allows retry. No partial adoption or retry after script effects.

#### Static cell adoption

Use the append-only static directory as the sole source of recipes. Each
root exposes its own immutable prefix, including the exact initializer,
its checked bindings and origin for every visible slot. A dormant actor
needs no record of the revisions it missed.

1. Pin the selected root. Read the actor's actual cell count and the
   root's visible slot count. Cover first entry even on a revision match.
2. For the missing suffix `cells.len()..visible_count`, check the prefix
   invariant and [reserve both cells and GC roots](../crates/kagari-runtime/src/vm/statics.rs)
   before changing either logical length. In a non-reentrant commit append
   cold states, register the roots and adopt the captured view. No script
   runs here. Failure leaves the previous view and lengths usable.
3. On first access use the adopted slot's original recipe. If B adds a
   cell and an actor skips from A to C, that actor and one created at C
   both enter B's recipe and call C's ordinary helper. Preserve existing
   Ready and Failed states, admission retry, cycle handling and
   [once-only evaluation](spec/module-activation.md#lazy-static-activation).

After H3 proves equivalence, retire the [delivery queue](../crates/kagari-runtime/src/vm/publication.rs),
subscriber counts used solely for history reclamation and per-cold-cell
recipe leases. Keep the actor's installation binding and adopted revision.

### Concurrent transitions and failure

Use the [SDK coordinator](../crates/kagari/src/program/reload.rs) and
Runtime publication boundary for the same installation. Keep the SDK
baseline lock before the Runtime commit lock. Workers never acquire the
SDK lock. Prepare, compile, reserve and destroy retired owners outside the
commit section. Release the SDK lock as well before any retry. The final
check and publication form a single operation relative to other writers.

| Event | Visible result or failure |
| --- | --- |
| Two drafts start at R1 | The first valid commit publishes R2. The other draft fails the exact base check, even if it reserved identical slot numbers. Dropping a draft releases its private state. |
| Validation, cancellation or reservation fails | Before commit, preserve the old root, SDK baseline, actor views and cells. After commit, cancellation cannot undo publication. |
| Actor captures R2, then R3 commits during reserve | Adopt only the captured R2 prefix. R3 remains pending. On reserve failure preserve the original revision, cells, roots and cached view and fail entry before effects. |
| JIT or reload publishes during an activation | Keep the selected bindings, directory and cutoff through synchronous reentry. The next outer entry can refresh. A parked frame keeps its exact unit while later ordinary calls use the resumed actor's bindings. |
| Last owner leaves during compilation | A weak job can finish private work but cannot publish to a dead destination or keep the installation alive. Discard the result without blocking teardown. |

[Backend publication](#competing-jit-and-patch-commits) covers the race
where a batch changes optimization dependencies while a patch is staged.

### Tiered JIT adoption

Today [ActorNative::begin](../crates/kagari-runtime/src/vm/jit.rs) takes a
[tiered snapshot](../crates/kagari-runtime/src/compact/jit/tier.rs) on every
outer call in tiered mode. Even an unchanged warm actor takes the batch
lock and clones the `Arc<Exports>` handle. H3 should reuse the actor's last
coherent view until a reload or a relevant JIT publication changes it.

Use the existing installation revision and [worker publication counter](../crates/kagari-runtime/src/compact/jit/tier.rs).
The revision selects ordinary bindings and visible static slots. The
worker generation bounds eligible native entries. Keep the existing
synchronized publication reads. No combined notification counter, worker
registration with actors or per-actor mailbox is needed.

- **Outer entry.** Check the revision for reloadable actors. Check the
  worker whenever the selected root supports current or retained background
  publication, even if the queue now appears empty.
  [Eager JIT can compile retained loops](../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
  even without a tiered current image. A fixed tiered program checks only
  the worker. With neither source of change, skip both checks.
- **Reuse.** After initial adoption, matching observations let the activation
  borrow the actor's cached export directory and cutoff without taking
  the batch lock or cloning the directory. Keep the same view through
  synchronous reentry. The cold path must still sample eligible work.
- **Refresh.** On revision change select the new root first and refresh
  its native view even if the worker generation matches. Sample the
  worker before capturing the synchronized directory and visible entries.
  Save only the revision actually adopted and the sampled generation
  covered by that capture, never a later unsynchronized read. Publish
  the actor cache only after successful adoption. A concurrent advance
  stays detectable on the next boundary. Preserve the cold interpreter
  path even if the worker has already published code for other programs.
  Keep a cold entry's zero cutoff distinct from the observed worker count.
- **Scope.** A worker advance alone never switches program revision or
  reinstalls cells. A batch for another installation sharing the worker
  can cause a redundant refresh. Measure that cost separately. H0 verifies
  first use, ordering and counter exhaustion. Preserve the worker's
  [activation visibility rules](architecture/runtime.md#background-compilation-and-activation-snapshots).

### Retirement

Once the final actor or explicit snapshot holder advances or drops its
root, release unshared pages. A selection that outlives the activation
keeps only its [exact dependencies](#codelease-split). Release these on
completion, cancellation or collection as appropriate. Include idle
actors' cached directories and in-flight native calls in last-reader
accounting. Measure [R13](review.md#r13--type-and-layout-provenance-retains-retired-code)
separately. Do not purge a surviving task, scan the heap
to permit deletion or impose a two-revision limit.

## What crosses a publication

### Concrete obligations

Keep one Compact execution model. A complete package or application still
supports fresh installation and independent verification. A patch requires
a specific base and cannot run alone. It extends one installation. This
introduces no cross-installation import, transient-script overlay, script
mutation API or new instruction set.

| Input | Producer and purpose | Independent admission and omission |
| --- | --- | --- |
| Base reference | SDK or offline builder names the exact predecessor of the change. | Host selects the actual installation. Check exact base again at commit. Reject absent, stale or mismatched bases. Portable identity alone cannot choose a live instance. |
| Replacement keys and bodies | Producer names exact ordinary script applications and supplies new Compact bodies with their exact children. | Resolve against the base. Reject duplicate writes, undeclared targets, changed contracts or fixed bodies. Unmentioned applications remain installed. |
| Appended definitions | Producer supplies new concrete definitions, layouts, tables, methods, exports, static grants and recipes as needed. | Resolve references against the union. Reject collisions, missing suppliers, invalid grants, rewrites of existing records and incomplete mutually dependent groups. |
| Referenced dependencies | Local operands identify new records or stable installed keys. Derive dependencies from the final graph wherever possible. | Check declared edges, package ownership, access, exact types, ABI, importer-specific service authorization and installed authority. Missing required dependencies fail preparation. |
| Optional tools | Producer may include valid source origins, diagnostic or reflection data for the changed units. | Check separately. Omission affects only the tool. Metadata grants no executable access or publication rights. |

H0 specifies the precise representation and examples **before implementation**.
A portable patch must distinguish two branches of the same KAPP that both
reached revision 2 through different edits. Define how the producer and
loader agree on the exact predecessor and advance its identity on commit.
Keep only the current identity for matching. Do not replay history or
rebuild a full product per edit. Independently check Host authority and
F6 eligibility because the [executable fingerprint](spec/artifacts.md)
excludes optional sections. Recheck the actual live base under the
publication lock even after the portable match succeeds.

Reuse the Compact grammar and local relocation rules where applicable.
Do not encode physical slots, backend addresses, old source selections
or an inventory of unaffected functions. Document any stored fact that
cannot be derived, its consumer and the result of omission. Preserve ISA
and ABI identifiers under the unpublished development policy.

Use one [verifier](../crates/kagari-bytecode/src/verify/product.rs) with
a resolved directory backed by a fresh graph or the installed base plus
checked changes. Query the existing [catalog](../crates/kagari-bytecode/src/catalog/graph.rs)
and the delta directly. Do not materialize a whole successor to filter
its bodies. Restrict [iteration binding and frame preparation](../crates/kagari-bytecode/src/verify.rs)
to changed inputs and dependent facts. Run the same operand, control-flow,
initialization, capture, suspension, GC, access and limit rules on every
new body. Recheck affected global invariants such as export uniqueness,
parent mappings, call effects and receiver assumptions. Reuse an old
result only while its inputs remain valid. Reject a candidate if the
affected set cannot be established within the verifier's work limits.
No compiler trust flag or silent whole program rebuild. Preserve independent source-free production
and editing.

### Source preparation and specialization

Use the [checked source baseline](../crates/kagari/src/engine/source/replay.rs)
and semantic dependencies to identify changed owners and affected lookups.
An addition can affect resolution outside the edited file. Recheck those
dependencies, including imported names and defaults. Sema owns inference,
coherence, predicates and projection reduction. MIR validates concrete
operands and shape. Keep frontend dependencies out of executable crates.

Index published concrete applications by stable declaration, including
private applications whose last source caller disappeared. Reuse that
lookup for [local static grants](../crates/kagari-compiler/src/bytecode/compact_emit/metadata.rs)
instead of scanning every function for each cell. When the source
body of `clamp<T>` changes, seed the [planner](../crates/kagari-compiler/src/source/program/scheduler.rs)
with every installed `clamp` instance and close only the new requirements.
Unrelated generic functions keep their existing implementations. A future
specialization uses the latest checked source. A binary patch targets
explicit concrete applications. An offline source compiler needs the
matching base application inventory to implement a declaration-wide edit.

Follow the [SDK replay contract](spec/embedding-api.md#source-updates).
Only a successful SDK source transaction advances the checked source
baseline. An independent binary commit clears replay even with attached
source. Subsequent source edits return `MissingCompilationContext`.
Failure and cancellation before commit leave replay untouched. Runtime
never infers missing code.

The [before](../crates/kagari/tests/fixtures/compact-source-reload-before.kgr)
and [after](../crates/kagari/tests/fixtures/compact-source-reload-after.kgr)
fixtures change `work` and `retained<T>`. The new `work` no longer calls
`retained<i32>`. The old submitted work still computes `10 + retained(7i32).read()`.
Replacing the installed specialization and adding the new receiver gives
**42** for the old task and **100** for new work. Leaving the old ordinary
callee in place would give 11. A patch changing only `work` would intentionally
keep that callee. Distinguish these two edits in the regression.

### Backend dependencies

Select the body first, then choose how to execute it. For a named call,
resolve the stable slot in the adopted root. For an exact call, start
with the retained unit and local body. In either case a native entry must
match that body, be eligible under the adopted bindings and be visible at
the [activation cutoff](architecture/runtime.md#background-compilation-and-activation-snapshots).
Resolve eligibility when preparing the view so ordinary calls need no
dependency walk. A newer batch cannot make an invalid entry eligible.

#### Record only assumptions that can change

The optimization producer owns the facts it relied on. Use the same
checked slot, unit, interface or layout identities used to make the
decision. Keep the reverse lookup from a changeable fact to the consuming
optimization at that backend. Reuse existing binding indexes where they
identify all consumers. Retire references with their entries. Do not
serialize optimizer facts into Compact or duplicate the ordinary call graph.

| Decision | Dependency and action in a new view |
| --- | --- |
| Ordinary slot call with conservative effects and stable transport | Resolve through the adopted slot. Replacing its target needs no caller rebuild. |
| Inlining, constant folding, direct leaf address or VM substitution | Depend on the selected implementation and any assumptions imported from it. Drop the shortcut if those facts change. Rebind a replaceable leaf table entry where the caller contract permits. Keep its actual executable owner alive. |
| Devirtualized interface call | A unique-target optimization depends on the applicable receiver set and target. A new receiver can break uniqueness. A guarded exact receiver with a valid fallback depends only on its selected row and assumptions about that target. |
| Elided roots, safepoints, writes or physical call preparation | Depend on the effect, allocation, transport and layout facts that justified the omission. Recompute affected summaries before admitting dependent code. Preserve immutable installed contract checks at link time. |

For a patch, start from changed bindings, additions and changed derived
facts. Visit their indexed consumers, invalidate broken assumptions in the
candidate only, and propagate changed summaries to their users until stable.
Deduplicate pending work and handle recursive groups together.

If `tick` inlined `apply` which folded `damage`, the final `tick` entry
must depend on `damage` even if `apply` never had an independent entry
or has retired. Record the absorbed assumption on the final consumer.
An existing chain can replace this record only if it remains complete for
the consumer's entire lifetime. Keep one representation of each dependency.
A compiler transformation that cannot account for its dependencies must
keep a general call or forgo that optimization.

If `damage` gains a collecting Host call, a caller that omitted roots
based on its old effects must lose eligibility before adoption. Keep the
old entry valid for an actor finishing the old turn. Rebind a [retained caller](../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
from its exact body and the adopted ordinary targets. Recheck transport,
stack and GC assumptions before native admission. Reservation and [actual
entry](../crates/kagari-runtime/src/vm/jit.rs) must use the same selection.
A mandatory verifier or authorization failure always rejects the patch.

#### Competing JIT and patch commits

For reloadable programs, order final batch installation and patch commit
at the same per-installation publication boundary. Keep the existing worker
queue and immutable [leaf pages](../crates/kagari-runtime/src/compact/jit/bindings.rs).
A batch must expose code, bindings, dependencies and cutoff together.
The short commit section checks the expected destination and publishes
prepared state. A worker must release private staging locks before taking
the publication lock. Never wait there for compilation or actor progress.

- **Batch first.** Check the exact semantic base and use the backend's
  dependency lookup to detect new consumers of changed facts. A new
  `tick` that folded `damage` requires refreshing affected backend work
  outside the lock and rechecking at commit. Keep cancellation and reuse
  verified patch bodies. For an unrelated `heal` batch retain its latest
  bindings when applying the prepared changes. Do not replace a newer
  shared page with a stale copy or restart invalidation solely because
  the global counter moved. Prepare any necessary page merge outside
  the lock and recheck touched inputs. Reject a changed semantic base.
- **Patch first.** A [worker](../crates/kagari-runtime/src/compact/jit/tier.rs)
  checks the exact live destination, binding assumptions and expected backend
  view at install. A stale batch cannot fill a new slot by ordinal or address.
  Drop the optional result on mismatch. A surviving old closure can still
  compile for a valid retained destination. Code that inlined R1's `damage`
  cannot enter under R2's changed binding.
- **No publication.** A failed or over-budget optional job leaves prior
  entries intact. Reject an incompatible linked batch as a unit unless its
  entries already have independent owners and validation. Never transfer
  machine addresses across owners or mark a failed batch visible.

Check the actual destination and affected facts under synchronization.
The worker clock governs activation visibility only. A leaf directory
alone misses batches that export no leaf. Never scan all batches to find
a conflict or retry a patch for another installation's publication.

#### Restoring native eligibility

The [worker](../crates/kagari-runtime/src/compact/jit/tier.rs) consumes
its projection and marks the sample skipped. [Installed entries](../crates/kagari-runtime/src/compact/jit/tier/index.rs)
are single-assignment. Reuse valid entries unchanged. For an invalidated
shortcut or a discarded stale job with a still-eligible target, leave a
fresh destination in the affected view and restore its sampling eligibility.
Recreate only the needed projection from verified inputs on demand. Keep
older views intact. Never overwrite an installed entry or retain a spare
copy of every projection. A real compilation failure, cancellation or
budget limit still follows the existing worker policy.

Use safe fallback only before entry where the execution policy permits it.
Never repeat effects. Static AOT rejects patches. Reloadable AOT must have
valid entries or adapters for affected calls, including retained callers,
or reject the patch before commit. Preserve the existing
[native acceptance criteria](native-execution-architecture-design.md#hot-reload-acceptance).

### Resource limits

**Use the same resource limits as ordinary compilation, loading and
execution.** Remove the separate reload allowance for evidence bytes,
records, visits and applications. Do not introduce a patch quota, a
revision count limit or a second host setting for the same resource.
Reuse the [P2b-S capacity changes](native-execution-architecture-design.md#whole-program-limits-to-remove)
for initial loads and patches. Never restore removed ceilings through a
patch reader, retained-demand check or stable slot table.

| Owner | What to check |
| --- | --- |
| Sema, MIR and [Compiler](../crates/kagari-compiler/src/source/program/scheduler.rs) | Deduplicate concrete work and guard recursive type and specialization growth. Preserve cancellation and real allocation checks across retries. |
| Artifact and [Compact](../crates/kagari-exec/src/decode_limits.rs) | Check supplied bytes, record counts, nested lengths and representation bounds before allocation or expansion. Apply equivalent structural checks to in-memory inputs. |
| [Verifier](../crates/kagari-bytecode/src/verify.rs) and linker | Bound traversal, expanded operands and scratch for changed bodies and affected dependencies under ordinary verification rules. Include required evidence and transitive checks. |
| Installed program | Check the resulting graph against actual index widths, addressable storage and explicit Host limits. Count shared definitions once. Use checked deltas where totals are needed, including across successive additions. |
| Runtime and backends | Keep existing allocation checks, actor heap and stack limits, JIT scheduling and code ownership. Account for overlapping staged, current and pinned allocations until release. Preserve required native entry checks. |

For example, replacing `damage` 10,000 times leaves 50,000 function slots.
Adding three concrete functions then gives 50,003 slots. A larger body can
still exceed its own encoding range or fail allocation. A closure can keep
an older body in memory without consuming another installed slot. Reuse checked totals
for unchanged parts of the exact base. Never replay the publication history
to decide whether a small edit fits.

Poll cancellation during long operations. On a required check failure,
reject before publication, release staged resources and leave the base
and its callers intact. Report the owning phase, resource, observed value
and limit when available. Keep cancellation and allocation failure distinct.
Never truncate obligations or evict live owners to fit.

Today's [admission rules](spec/module-activation.md#retained-demand-coverage-and-bounds)
and [eligibility](spec/bytecode/patches.md#eligibility)
apply until their P2b-S replacements land. In the target, a valid base
with complete metadata
cannot lose patch support through exhaustion of a separate evidence
allowance. Missing or unusable optional metadata remains a distinct
eligibility decision. Report execution-only status to the host and fail
installation if the host requires patch support. Never infer missing
publication evidence from source.

### Keep the observable boundaries

Preserve [allocation-generation checks](../crates/kagari-runtime/src/api/runtime/reflection/tests.rs)
even when layouts are shared. Retain origin and fault PCs, evaluation order,
completed writes, Host borrow and reentry rules, cancellation, cleanup,
stored [Hash/Eq obligations](spec/collection-access.md#stored-key-protocols-across-reload)
and active execution limits. Preserve installed library provenance and
the [fixed provider checks](native-execution-architecture-design.md#fixed-infrastructure-across-updates)
for any new concrete use. A new generic application of a fixed definition
cannot replace the definition or authorize a new service.

## Reuse and removal decisions

**Reuse directly.** Keep `DefinitionId`, `ConcreteFunctionIdentity`, closed
views, [slot identity](../crates/kagari-runtime/src/code/slots.rs), checked
access and package membership, Native and Host binding, actor storage,
the prepare/publish transaction, stale-base checks, epoch adoption, fixed
static recipes and independent Compact validation. Keep full initial
loading, artifact inspection and ordinary deployment.

**Delete directly at H6.** Remove the SDK's whole-package and application
update entrypoints, their file and byte convenience wrappers, and the
same-signature alias retargeting branch. Keep normal file and byte loading
for initial installation. Give these obsolete update operations no patch
equivalent, compatibility reader or forwarding API. An omitted key always
retains its binding. A patch cannot submit a replacement for a fixed provider.
Keep the current checks until the new path enforces these rules.

**Replace the following work at its consumer boundary.** Each row names
the latest removal checkpoint. Delete the old path when its final consumer
moves. No permanent dual mode.

| Owner and current cost | Keep or move | Delete at cutover |
| --- | --- | --- |
| [Runtime image](../crates/kagari-runtime/src/code.rs) and [slots](../crates/kagari-runtime/src/code/slots.rs) | H1 separates code units, descriptors and slot bindings. H3 shares unchanged pages. | H5 removes image-wide executable leases and whole-table reconstruction after retained native consumers move. |
| [Reload facts](../crates/kagari-runtime/src/code/reload.rs) and [exports](../crates/kagari-runtime/src/code/reload/exports.rs) | Keep namespace resolution, public lookup, identity, access and addition collision checks in installation indexes. | H6 removes pairwise whole-namespace traversal and recapture/comparison of all installed contracts. |
| [Layouts](../crates/kagari-runtime/src/code/aggregate.rs), [interfaces](../crates/kagari-runtime/src/code/interfaces.rs) and [Native slots](../crates/kagari-runtime/src/code/native.rs) | H3 shares installed descriptors and relationships. Append new applications with exact access and importer checks. H5 tracks direct method bindings and derived layouts. | H6 drops whole-map layout comparison and full table relinking. Keep per-addition checks and invalidation of dependent entries. |
| [Cells](../crates/kagari-runtime/src/code/statics.rs) and [fixed bodies](../crates/kagari-runtime/src/code/fixed.rs) | Keep stable cells, lazy recipes, scope grants, source checks for touched declarations and installed authority for first use. | H3 replaces delivery history with [prefix adoption](#static-cell-adoption) after equivalence checks. H6 removes successor-wide recipe and fixed-code comparisons when existing records cannot be written. |
| Historical demand collection, [projection](../crates/kagari-bytecode/src/evidence.rs) and [source requests](../crates/kagari-compiler/src/source/program/update_requests.rs) | Keep concrete keys, importer checks, affected-instance lookup, compiler work queues and coverage for escaped and optimized-out uses. | H6 deletes historical full-set reconstruction, candidate superset scans and global re-requesting of unchanged products. |
| [Reload evidence](../crates/kagari-exec/src/updates/admission.rs) | P2b-S removed the shared accounting and exhaustion fallback. Each [resource owner](#resource-limits) checks its own fields, allocation and cancellation. | H6 removes comparison-specific work with its last consumer and preserves the checks required for independent patch inputs. |
| [SDK](../crates/kagari/src/program/reload.rs) and [source replay](../crates/kagari/src/engine/source/replay.rs) | H4 routes checked edits and independent patches through one transaction. Keep revision conflict and cancellation behavior. | H6 removes the old staging path and temporary comparison adapters. Migrate callers and examples together. |
| [Compiler publication records](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/publication.rs) and [F6 section 03](spec/bytecode/encoding.md#reload-contract) | H0 inventories each consumer of Recipe and Demand, including source-free eligibility, optimized-out requirements and direct static bindings. | H6 deletes only redundant fields after their last consumer moves. Remove section 03 only if all obligations are independently covered. Keep debug and reflection separate. |

### Compiler and bytecode removals

**H0 specifies patch contracts first.** P2b-S owns earlier changes required
for large programs, including the matching specification changes. Use its
delivered result as the H0 baseline. Retain remaining MIR and F6
checks until the corresponding producers and consumers change together.
Keep full verification of the final executable, including source-free
edits. Never use an old seal to admit an edited body.

| Current mechanism | Action and last consumer |
| --- | --- |
| [Ordinary MIR body records](../crates/kagari-exec/src/updates.rs) | The [P2b-S repair](native-execution-architecture-design.md#p2b-s-evidence-and-reload) removed ordinary transcripts from generated and verified programs. Editable MIR admission retains exact comparison. H4 reuses checked contracts and retained selections for changed bodies. H6 retires remaining whole-successor consumers. |
| [Source provenance](../crates/kagari-compiler/src/source/provenance/update.rs) | H4 uses existing signature indexes and checked source owners. Remove reload-only collection. Retire `SourceBudget` only after ordinary source and [library template collection](../crates/kagari-compiler/src/source/provenance/update/library.rs) have equivalent input and traversal checks. Preserve static initializer identities, direct bindings and lexical children. |
| F6 `Body`, `Dispatch`, `Import` and `Static` demands | H2 resolves each obligation from the installed directories plus additions. H4 stops emitting redundant references. H6 removes their tags, readers, writers and validators together. Preserve independent producer coverage for ordinary bodies, dispatch, importer-specific authority and static grants. |
| F6 `Layout` and `Recipe` | Keep extra structural types without a definition row and any required initializer commitments that cannot be derived. Remove duplicate layout references. Preserve cold cells, fixed providers and optimized-out uses. Delete the section only if no independent obligation or eligibility signal remains. |

For example, [projection](../crates/kagari-bytecode/src/evidence.rs)
already includes every ordinary function. A second reference to the same
body adds no obligation. A structural type without a directory entry can
still add one. Compare both cases with independently authored inputs.
For a body with many distinct callees, eliminate the nested comparison
of extracted and declared call lists. Check required targets by identity
and retain exact operand bindings. Compare work as fan-out grows.

## Implementation plan

**H0 baseline at `f1819d554`.** H0 follows the
[P2b-S capacity migration and scale checks](native-execution-architecture-design.md#large-project-acceptance).
Carry forward both the [V6 Compact baseline](native-execution-architecture-design.md#v2-through-v6-implementation)
and the P2b-S workloads for comparison.

| Phase | Owner and deliverable | Exit evidence |
| --- | --- | --- |
| H0 | Spec, SDK and Bytecode. Freeze patch and precompiled KAPP baselines. Specify [identity and lifetime](#identity-and-lifetime), visibility, transitive optimization assumptions, patch keys, exact predecessors, additions, local grants, old-receiver evidence, optional metadata, limits and rejection rules. Revise affected activation, embedding, artifact and Compact clauses with independent examples. | Resolve the source versus stripped boundary and F6 consumer inventory. Review the target before changing readers. No speculative tag, extension or ABI bump. |
| H1 | Runtime and GC. Split installed facts, immutable dispatch and exact code units. Migrate VM ownership first. Keep worker jobs independent of actor and installation lifetimes. | A retained closure and a cold recipe survive three publications while unrelated retired code is released. Old object metadata stays readable. |
| H2 | Bytecode and linker. Resolve target keys and additions against one base. Apply the P2b-V verifier with [P2b-S shared layouts and diagnostic analysis](native-execution-architecture-design.md#ownership-and-accounting) to patch bodies and affected graph invariants. | Test valid and malformed independent inputs. Reject conflicts, missing dependencies and unauthorized access. A bad watch cannot restart unrelated bodies or suppress a required check. |
| H3 | Runtime. Publish shared pages, new types, dispatch rows, names and static slots transactionally. Adopt the [static prefix](#static-cell-adoption) and [cached native view](#tiered-jit-adoption). | Two actors observe coherent changes, including skipped adoption. Stale drafts, cancellation and failed allocation leave the original state usable. |
| H4 | Sema, Compiler and SDK. Compile changed owners and their concrete dependencies. Advance or clear source replay only on commit. Preserve unchanged instance identities for backend reuse. | Source and stripped results agree. Cover a removed last generic caller, added public and private receivers, a local static and rejected source changes. |
| H5 | VM, JIT and AOT. Invalidate dependent optimizations, check late batches, rebind retained calls and [restore sampling](#restoring-native-eligibility). Release obsolete backend owners. | Witness actual native entry, old and current calls, changed GC effects, devirtualization, late compilation and required-entry rejection. Preserve unrelated hot paths. |
| H6 | All consumers. Perform the removals above, switch the public workflow and invalidate affected unpublished products together. Align [SDK and CLI run modes](#execution-modes). | No old update reader or hidden full rebuild. Migrate fixtures and examples. Retain fresh installation and the independent source-free, provider, cancellation and lifecycle controls. |
| H7 | Integration and independent review. Compare correctness, work, retention, KAPP startup and reload latency with H0. | Review all three execution routes, caller selection, scope, removals and measured limits. Report local checks and outstanding CI separately. |

H0 must specify and H2 must test a source-free base with no optional reload
section, an unusable section and a valid section. Until eligibility is
specified and enforced, keep the current F6 behavior for all three.
Removing redundant demands must preserve optimized-out selections used
by [interface emission](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/interfaces.rs).
Keep the mandatory checks for direct initializer bindings, published static
grants and installed providers. Never delete a mixed-purpose module solely
because one comparison disappears.

H0 maps each remaining resource check to its owner and revises the
activation and optional-section rules before implementation. H2 covers
decoding, evidence and verification. H3 checks the exact base at commit and
preserves static recipes, fixed providers and
[range analysis](../crates/kagari-runtime/src/code/fixed/ranges.rs).
H4 covers source discovery, MIR and emission.
H5 verifies native fallback, retention and release under existing policies.
If a surviving operation lacks a bound, cover it at its ordinary owner
before removing its guard. H6 checks for remaining direct constant uses
and budget-only error paths across all crates.

### H0 findings and validation

The [P2b-S scale checks](native-execution-architecture-design.md#delivery-and-acceptance-across-decoupled-checkpoints)
and [23 audit repairs](native-execution-architecture-design.md#p2b-s-post-implementation-audit)
are locally complete. Commit `786de54b1` repaired the audit cases.
`55ff83efe` and `f1819d554` subsequently changed indexing and named
function values. Use the latter checkout for executable baselines.
Keep Windows DLL loading, actual LLVM execution, full workspace tests
and exhaustive matrices in CI. P2c remains queued.

The [activation target](spec/module-activation.md#incremental-publication-contract)
and [SDK contract](spec/embedding-api.md#incremental-update-target)
distinguish declaration-wide edits from concrete binary changes. The
[Compact clauses](spec/bytecode/patches.md) own the F6 consumer inventory,
grant authority, predecessor and independent vectors. The [JIT clauses](spec/jit.md#incremental-adoption-target)
cover both commit orders. As in the Roslyn generation model below, an
ordinal cannot distinguish sibling edits. A canonical initial input and
each patch's predecessor plus core give the offline producer the same
branch identity as the loader. Live instance selection remains a separate
host decision. No reader or delivery identifier changes in H0.

**Work and guard ownership at entry.** The SDK pins a baseline before
acquisition. [Replay](../crates/kagari/src/engine/source/replay.rs) can
reuse semantic results but still builds a complete candidate. H4 must
retain growth, owner traversal, allocation and cancellation checks during
specialization and source discovery. Preserve independent editable MIR
admission. The [P5 checks](spec/bytecode/patches.md#incremental-verification)
map framing, expansion, flow and actual operand widths to their owners.
[Linking](../crates/kagari-runtime/src/code.rs) traverses all functions,
assigns stable slots, prepares each body and then specializes the product.
Named slots use checked u32 conversion. A tagged exact target in a
24-bit linked operand has 23 index bits. Static slots use u16. Check
those widths at the actual write, including new slots after repeated
appends. Keep fixed-provider realization, range and Host authorization
at link. Eliminate namespace-pair expansion only when namespace rewrites
are impossible. No shared evidence limit survives P2b-S.

The current worker selects a bounded batch but allocates an optional
projection entry per wire body. Keep the queue, transformation work,
text and table limits. H5 must avoid reconstructing an entire projection
to resample a single target. The existing release store follows index
installation and directory replacement under the batch lock. The
acquire read bounds visibility. An eager installation can still have
a retained worker. H3 must observe it independently of current tier.
Six `cargo test -p kagari-runtime --lib compact::jit::tier::tests`
cases passed. The added final-generation case exercises a cold sibling
at a nonzero worker generation and failure after the last representable
publication. It checks entry visibility, directory identity and actual
release of the failed allocation.

#### H0 startup measurements

Windows 11 build 26300, i9-12900K (16 cores, 24 logical CPUs), 64 GB,
Rust 1.100.1 x86_64-pc-windows-msvc. Workspace release, default features
plus `jit-entry-counts`, default parallelism, warm Cargo products.
Run `uv run python scripts/hot_startup.py --prepare-only`, then
`uv run python scripts/hot_startup.py --reuse`. The [generator](../scripts/hot_startup.py)
uses the P2b-S shapes. The flat file is 3,100,269 bytes, 100,007 lines,
100,008 bodies and a 5,292,267-byte KAPP. The 21-file tree is 14,979,950
bytes, exactly one million lines, 2,003 bodies and an 8,733,322-byte KAPP.
Prepare with the core ModuleTree source session and default stripped
export outside the timed runs. Rebuild from the same inputs after cutover.

The [SDK harness](../crates/kagari/examples/hot_startup.rs) reads each
KAPP with a warm filesystem cache in three fresh processes per mode.
Time launch to the flushed 42 result, including process and pipe costs.
Stage medians are independent. Verification includes decoding. Linking
includes shared installation and the eager entry count scan. Peak is the
largest process working set through warmup and steady calls, in MiB.

| Input and mode | Launch min/median/max ms | Setup/read/verify/link ms | Actor/bind/first tick µs | Peak MiB |
| --- | --- | --- | --- | --- |
| 100k VM | 459.65/493.59/599.14 | 4.780/1.598/300.074/174.441 | 5.2/12.3/39.4 | 289.7 |
| 100k eager | 3852.07/3904.50/4461.35 | 4.976/1.604/267.797/3601.171 | 7.9/11.6/30.3 | 524.7 |
| 100k tiered | 544.64/565.15/617.28 | 6.273/1.743/270.766/273.342 | 5.2/12.1/35.4 | 455.2 |
| 1M VM | 177.04/177.17/184.84 | 5.194/2.451/128.353/29.845 | 3.7/10.6/39.3 | 125.3 |
| 1M eager | 5665.45/5792.40/6238.20 | 4.852/2.361/126.424/5644.291 | 4.1/10.3/29.8 | 344.3 |
| 1M tiered | 305.98/321.31/394.24 | 5.095/2.732/140.701/158.902 | 4.7/11.5/35.8 | 224.2 |

Measure from 42 to the return of the first observed native call. Sample
`low() == 20` at least 1,024 times and through that first entry.
Warm percentiles use nearest rank per process, median across processes
and worst maximum, with 100 ns clock quantization. Steady figures are
median mean call latency for one or four concurrent actors sharing a
program, each doing 128 warm calls then 100,000 calls after a barrier.

| Input and mode | Native min/median/max ms | Warm p50/p95/p99/max ns | Steady 1/4 ns | Entries/text bytes |
| --- | --- | --- | --- | --- |
| 100k VM | — | 200/200/200/300 | 166.8/207.6 | 0/0 |
| 100k eager | First tick | 200/200/200/11700 | 151.6/487.3 | 100008/5605422 |
| 100k tiered | 53.69/55.79/68.19 | 200/300/400/106800 | 181.1/601.3 | 2/1569 |
| 1M VM | — | 1000/1000/1300/123300 | 1044.8/1185.0 | 0/0 |
| 1M eager | First tick | 200/300/300/8100 | 208.8/481.8 | 2003/4535106 |
| 1M tiered | 4.63/5.32/6.82 | 2300/2600/3100/61500 | 240.9/657.6 | 2/3919 |

In one separate gated run per input, pause the first compilation requested
by a sampling actor. A second actor interpreted 42, 20 and 22 with zero
published entries. Release the gate and observe native execution on that
actor at 52.82 and 4.71 ms from 42 respectively. A second gate run
also asserted zero interpreted transfers on a later call of `low` itself.
The first native transfer was observed after 63.08 and 4.89 ms in
that run. The ungated timing observes any native entry. Even with just two
entries installed, tiered linking still projects the program up front.
This is a separate cost from worker compilation and activation refresh.

To count snapshot work independently, use a temporary release build
counting immediately after the `latest` lock in `Tiered::snapshot` and
before the export Arc clone. Read the counters across the steady interval
only, with barriers after warmup and after all calls. On both inputs,
100,000 single-actor calls acquired the lock and cloned the directory
100,000 times each. Four actors did each operation 400,000 times in
400,000 calls. The timing build contains neither counter.

#### H0 edit measurements

Same release configuration and machine as the startup runs. Use
`uv run python scripts/hot_reload.py --cases scale generic physics --rounds 3`
with warm files, one process per scenario. The [generator](../scripts/hot_reload.py)
changes the last function from 22 to 23, back to 22, then to 23.
The [SDK harness](../crates/kagari/examples/hot_reload.rs) checks the
original binding and, for the flat source, a stored closure and counter.
The independent binary run starts from stripped output prepared separately.
Medians below are milliseconds. Each stage is timed independently. The
first call includes adoption, execution and any release of the previous
actor view. A retained owner can defer reclamation. The initial binary
runs selected no retained computation. The final harness names the flat
and generic cases separately and also checks the 100 application count
outside the measured stages.
Peaks are whole-process working sets in bytes.

| VM edit | Source reload | Binary decode+verify | Stage | Publish | First call | Bodies verified per binary edit | Peak source/binary |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1k | 47.745 | 3.040 | 1.617 | 0.276 | 0.233 | 1,008 | 39673856/16289792 |
| 10k | 421.325 | 36.296 | 21.048 | 4.072 | 2.073 | 10,008 | 169463808/73195520 |
| 50k | 2597.521 | 181.386 | 127.820 | 23.738 | 10.834 | 50,008 | 737443840/315404288 |
| 100k | 5772.674 | 402.461 | 292.632 | 51.052 | 22.937 | 100,008 | 1445310464/618528768 |
| One generic, 100 applications | 21.105 | 0.821 | 0.288 | 0.053 | 0.075 | 201 | 27160576/10539008 |

For R-3/R-4, generate packages with 373 or 723 contact functions
calling a common impulse rule, plus a separate leaf and an exported
score. Each round changes the leaf, the common rule and then attempts
an incompatible score signature. Check the rejection kind, retained
score of 10, tick sequence 42, 43, 44, 43, 42 and continued editing
on each installation. Eager calls must enter native code. These are
controlled edit shapes, without rendering or external demo dependencies.

| Lines and input | VM alone | Eager alone | VM in pair | Eager in pair |
| --- | --- | --- | --- | --- |
| 1500 files | 36.9/36.4/35.7 | 186.2/185.5/39.5 | 43.3/42.3/40.4 | 181.7/180.4/42.1 |
| 1500 package | 38.1/36.9/36.8 | 202.3/205.9/45.9 | 44.6/43.3/41.3 | 190.4/186.2/41.6 |
| 2900 files | 62.3/62.3/62.0 | 361.8/363.0/64.4 | 78.0/71.0/74.5 | 391.8/359.8/77.5 |
| 2900 package | 67.6/66.3/71.1 | 347.3/343.3/68.7 | 74.8/90.6/77.4 | 391.0/417.1/81.2 |

Paired runs overlap reloads and check the two actors serially after
both return. Each triple gives the median of the last two rounds in ms for leaf,
fanout and rejected edits. The first parallel package leaf edit took
42.2/197.4 ms for VM/eager at 1500 lines and 75.1/363.4 at 2900.

Run `uv run python scripts/hot_reload.py --cases history --history 3`
on the 100k base with an added async task. VM working sets peaked at
533901312, 619802624, 619786240 and 619687936 bytes for no retained
calculation, closure, waiting task and both. With both retained, tiered
native warmup took 66.675 ms initially and 62.723 ms after the third
publication. The old task adds its pre-park 22, the reply 7 and the
latest high result. This short baseline exposes retention across
distinct successors. H7 must run 10,000 corrections and check actual
release separately from the working set.

#### H0 work attribution

Use an isolated instrumented release build of the same inputs. Count
memo hits and body computations at the existing checkpoints in
[check.rs](../crates/kagari-sema/src/typeck/check.rs), enable the compiler's
lowering work metrics, and read function counts at emission, verification
and `PreparedFunc::link`. Count active slots, iteration and special frame
plans at `link_against` and entries from the eager compiler. On the first
flat edit, cold Sema computations/hits were 1/1004, 5910/4095, 45910/4095
and 95910/4095. The [4096-body memo](../crates/kagari-sema/src/db.rs)
can evict unchanged owners. H4 needs the checked installation baseline
independent of memo eviction. All four edits lowered, emitted, verified
and prepared N+8 bodies, rebuilt N+5 active slots and had no special
iteration or frame plans. The generic edit had one cold computation,
101 hits and 201 bodies through all subsequent stages. Both physics
body edits recomputed one semantic owner but prepared all 377 or 727
bodies and eager entries. The changed signature recomputed all owners.

For separate allocation samples use the [counting allocator](../crates/kagari/examples/architecture_baseline/memory.rs)
and accumulate successful allocation and realloc sizes. At 100k the first
source edit requested 4,013,101,337 bytes and the stripped edit through
first call 723,702,501 bytes. In the history case force the static to Ready
even without a saved closure. After three publications live requested bytes
were 207,409,387 with neither owner and 283,441,489 with both. Resuming
the task left 283,440,813. Dropping the actor left 207,409,347 and
dropping the program left 11,861,508 including input buffers. These
are allocator observations, distinct from process peaks and native text.
The temporary instrumentation was excluded from timing runs.

Single instrumented samples in ms, including logging and allocator costs,
give the following breakdown. Acquisition/check includes the file edit or
package traversal. Link includes JIT. Advance measures the subscription
switch separately from first call and the caller's drop of the old view.

| Case | Edit or traversal | Acquisition/check | Lower | Emit | Verify | Link | JIT | Publish | Advance |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 100k VM source | 2.931 | 2482.473 | 4193.518 | 496.896 | 190.472 | 387.396 | — | 80.637 | 0.0076 |
| 2900 eager package leaf | 6.648 | 43.648 | 61.661 | 5.518 | 2.483 | 453.568 | 448.583 | 0.490 | 0.0056 |

Independent review checked the Compact example bytes, branch identities,
authority and tool boundaries, then reviewed the measurement controls.
Clarified commit cancellation, page merging and alias failure. Local
structure, formatting, workspace Clippy, example Clippy with
`jit-entry-counts` and diff checks passed. H1 must distinguish shared
children from their callers. Connecting every caller of one helper into
an undirected unit would allow a single closure to retain unrelated code.

### H1 ownership and validation

For complete VM inputs, [dispatch](../crates/kagari-runtime/src/code/lease.rs)
owns the indexed directory and immutable slot bindings. An escaping frame,
queued entry, static introduction, generated closure or Future selects its
unit before losing the root. The defining unit qualifies the wire index.
Ordinary calls still consult the adopted root. DTO conversion and pending
owned replies borrow or hold only the shared descriptors. A generated
target is already a verified local body number. Remove the redundant
MakeFuture rewrite and collect exact edges during the existing link pass.

If callers A and B share helper C, retaining A keeps C, never B. A cycle
inside C shares one allocation group. Use the directed component graph
as in [rustc 1.90 SCC](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_data_structures/src/graph/scc/mod.rs).
Here its edges own executable data. [Unit destruction](../crates/kagari-runtime/src/code/units.rs)
detaches outgoing references using [Arc::into_inner](https://doc.rust-lang.org/std/sync/struct.Arc.html#method.into_inner)
and reuses the rows as a stack. This avoids reference cycles and recursive
drop on externally supplied chains. Traversal scratch ends at link.
Native preparation skips this temporary VM edge table.

Old and active roots may now have different pointers for the same
generation. Use selected image identity for that distinction. VM object
allocation takes its epoch from execution. H3 separates that selection
from shared definitions across revisions and replaces static deliveries
with the immutable prefix. H5 moves native callers, fast constructors,
batches and tags off whole images. H6 must check retained module constants
and the inherited literal pool against actual escaped literal lifetimes.
Raw heap references still need backing storage.

Independent review prompted a retained VM execution test in which the
new ordinary entry occupies the old helper's index. Only an old helper
and a current self-call produce true. The 4096-edge shared cycle and
chain test checks nonrecursive release. Runtime tests cover ownership
after skipped publication, object metadata, reflection, closure GC,
static failure and retry, cold and parked Futures, cancellation, DTOs,
native calls and publication. The first focused run had one stale source
span in the join failure case after the index cast in 55ff83efe. Match
the exact fixture expression including `as u64`. Both join cases passed
on rerun.

On the H0 machine, profile and inputs, repeat the allocator history
sample (100k, VM, three complete publications, static Ready). Live
requested bytes with neither owner were 213,810,723 and with both
213,827,638. Resumption left 213,825,376. Dropping the actor left
213,810,683 and dropping the program left 11,861,508. The incremental
retention fell from 76,032,102 to 16,915 bytes. The steady directory
cost rose by 6,401,336 bytes. This is a VM result only.

Three uninstrumented fresh VM launches on the same warm flat KAPP
had median launch 625.72 ms, verify 337.00 ms and link 261.02 ms,
slower than H0. Peak rose to about 312 MiB. A complete link still
builds the contiguous array for existing plan consumers and moves
each body into a separately allocated unit afterwards. It also
allocates one empty edge vector per leaf. Eliminate that overlap as
H3 moves consumers onto shared pages. H7 must remeasure and separate
the variable verification time from preparation.

The tiered late-image and retained-loop integration cases passed with
`jit-entry-counts`. Structural review covered the new code children,
private execution accessors, imports and test scopes. Structure, workspace
format and Clippy, links and diff passed. Full tests and exhaustive matrices
remain for CI.

### H2 verification and linking

Two independent reviews traced the graph and linker. Keep the complete
graph check at initial admission. Index the immutable installed contracts
there. For a change, resolve supplied keys as a group and place changed
bodies first in a local directory, followed by borrowed contract
information for referenced ordinary calls. A call to installed f only
needs f's signature, access, owner and slot. It cannot select an old
helper. Reuse the body verifier, decoded instruction stream, diagnostics
and frame planner on the supplied subset. Use the installed owner's
direct dependency set for each access. Resolve only touched type,
static, native and dispatch operands. Separate augmentation of the
directory from preparation. H3 owns commit against the pinned base.
The old complete-product route remains an oracle through H5.

Review also identified two migration hazards. The prepared call operand
must not narrow a stable slot to a wire extension. A current interface
call must not retain the previous physical body after replacement. Check
both before sharing bindings. Keep fixed realization authorization and
the native importer's permission separate from byte validation.

The [patch codec](../crates/kagari-bytecode/src/wire/patch.rs) hashes
the canonical checked base once. On binary input the exact expanded
Core determines the child identity. In-memory input uses the same
grammar. Both paths decode one instruction stream per supplied body.
Apply each first-use map to decoded operands. Keep local words intact
so a Core F above 24 bits remains representable. The 12-byte runtime
record now holds a full script slot or exact target, with result flags,
binding kind and the tail certificate in framing. Native import width
and portable opcodes are unchanged.

The [directory](../crates/kagari-bytecode/src/patch.rs) indexes checked
contracts independently of units. The delta contains only new records
and named grant extensions. An ordinary slot's installation order is
independent of local F. Replacements inherit access and preserve the
signature. An installed operand uses the importer's binding, including
fixed range operations. P4 checks every lexical root, including cycles.
The provider decides new Native bindings. Standalone patches cannot
supply missing independent implementation or lexical evidence, or edit
a fixed library. H3 owns installation-supplied fixed realization and
source-independent authorization. H4 supplies checked source evidence.

Private [VM preparation](../crates/kagari-runtime/src/code/patch.rs)
is enabled in the Runtime test build through this checkpoint. A stripped
base supplies a callee returning 42. Add just its caller by key. The
VM executes it against the original binding after preparing one unit.
No Actor sees a draft. H3 must retain the staged binding set, literals,
appended statics, applications, imports and tooling at commit and enable
production preparation. H5 still owns backend projection. Only the
complete-product route is externally installable during this migration.

Review removed a pass over instructions for table operand bounds and
the Native linker's extra copy of the interface directory. Use indexed
per-module tables, keep known ordinary interface calls by stable slot,
and move prepared grant sets on first insertion. Project relocated grants
only into their own operand lists. The initial and patch linkers share
[body preparation](../crates/kagari-runtime/src/code/preparation.rs).
Preserve VM local-root maps before releasing verified flow. During
integration the test build initially lacked parallel work in progress
and Debug for the checked delta. A watch test expected a synthetic
origin to survive encoding. The format omits such labels. The corrected
test uses a real source span and checks that rejecting a watch before its
first write preserves this span, V-WORD and the original input F and PC.
The structure check identified two qualified paths, now explicit imports.

H2 local checks passed. The 24-case Bytecode sample covered wire,
patch and direct visibility. The 11-case rerun included the final watch
and grant changes. The 24-case Runtime sample covered the private VM
path, interface ancestry and current method selection, Native reuse and
callbacks, full-width script targets, retained callers and skipped
statics. Reviewed the new modules, test-only imports, macro paths and
visibility. Structure, workspace format and Clippy, links and diff passed.
Whole-workspace execution and backend/platform matrices remain CI-only.

### H3 publication and adoption

VM dispatch addresses stable slots. An active frame borrows its binding.
A child operand is local to the caller's unit, including when the caller
and its replacement both use local body zero. A queued or parked frame
converts its address before escape. A reused unit selected in a later
generation can escape with the new descriptor view. It keeps a direct
reference to the defining unit without retaining a chain of selections.
Machine projections still use the complete input address space until H5.

The [rpds 1.2.1 vector](https://docs.rs/crate/rpds/1.2.1/source/src/vector/mod.rs)
uses shared pointers in both its branches and its leaf elements. Use the
thread-safe form with a contiguous group of 64 bindings per element to
avoid one extra allocation per function. Its mutable operations copy the
first shared path they touch in a draft. The static directory stores
one permanent recipe per slot. A cold actor owns just its adopted prefix
and cell state. Actor reservation remains fallible. As for other Rust
shared allocations, a process allocator abort inside a shared node
constructor cannot be recovered as an actor fault. H7 must measure page
lookup, initial construction and edit costs.

First focused runtime run passed 64 cases. Three watch and scoped Host
tests still addressed resume functions through a VM root. Select the
actual resume unit from the factory before inspecting its PC or entering
it directly. Those cases passed alongside the nested resume control.

The same library's [hash trie](https://docs.rs/crate/rpds/1.2.1/source/src/map/hash_trie_map/mod.rs)
shares installed contracts, importer and export names, layout keys and grants.
The verified extension carries the draft root built during resolution.
The VM linker consumes its slot mapping and checked operands. Old bindings
keep their own descriptor, literal and frame plans. Transfers across
preparation batches account for different physical frames even when the
two functions appear together in the latest view. The published root
changes only under the predecessor and cancellation check. A rejected
draft cannot add a name, recipe or native application. Dropping the prior
root occurs outside that lock.

Publication no longer queues historical deliveries. The actor reserves
the missing cells and roots before adopting a static prefix or refreshing
its native view. Unchanged tiered entries read the publication generation.
A changed view records the observed generation before capturing the batch,
so a racing publish can at most cause a later refresh. A drive shares
one capture across tasks. Retained native compilation can also advance on
eager installations. These checks use the existing counters.

The [private VM route](../crates/kagari-runtime/src/code/patch.rs) remains
test-only at this boundary. It preserves installed providers and accepts
no new relationship or lexical grant solely on the binary's say-so.
H4 supplies separate checked evidence and a compiler consumer. The
complete-product oracle still prepares the initial image. Remove its
duplicate cold contract construction in H6 along with complete comparison.
H5 owns new native range projections. The VM does not grant a range
optimization from patch-local evidence. H6 also needs to remove indefinite
retention of old literal keys from the shared pool.

Independent review found two different meanings of an active index.
A slot can select a reused body whose local ordinal differs from the slot.
Fault locations, debugger views and task origins now report the definition's
coordinates. Resume and never-returning test witnesses follow that same
definition. The test provider that selects a local helper by ordinal keeps
the helper's unit with the linked application. The ordinary provider path
retains no test ordinal table. Bytecode review also found duplicate counting
of table aliases at the local bound and ambiguous Native reference keys.
Resolution uses the original operand space and rejects ambiguous keys.
Explicit exports are checked before implicit supplier synthesis.

Local checks passed for Bytecode patch tests including grant extension,
the 22-case wire and catalog selection, a 111-case Runtime selection
covering Host, async execution, closures, GC, statics, reentry, interfaces
and native publication, and all seven SDK tiered controls. A later
119-case diagnostic selection exposed three stale test addresses, and
the follow-up found one more in the never-returning path. The affected
reruns passed, including 11 final diagnostic and publication cases and
13 callback, interface and VM patch cases after the helper correction.
The latter verifies shared Native prefix identity and the actual local
helper definition. The patch controls cover stale and cancelled drafts,
actor lag and reservation retry, and 42/100 through an unchanged factory.
Runtime also checked with `jit-dump`. Structure (1,936 Rust files, 46
existing exceptions), formatting, workspace all-target Clippy with warnings
denied and diff checks passed. Full workspace tests and exhaustive
backend, feature and platform coverage remain in CI.

### H4 checked source edits and validation

The SDK pins one Runtime snapshot and one checked replay owner under the
publication coordinator before acquisition. Compilation and linking run
outside both locks. A draft owns the successor's checked program, provider
matches and frozen initializer facts. Publishing checks cancellation in
the Runtime critical section before the SDK swaps its replay owner. Binary
commits carry no replay, regardless of attached source. The `patch-tests`
dev dependency exercises the VM transaction privately until backend
integration. Remove that gate, the complete-product staging branch and
the optional pilot state at the H6 cutover.

The compiler needs all concrete applications of an edited definition and
all closed layouts behind a new public type path. The P3 directory now
groups its existing contracts by declaration and concrete key. One-entry
families store the single pair directly. There is no second list of keys
to maintain. This also replaces the sets of layout and trait declarations.
The initial owner walk records descendant visibility so a sparse result
does not accidentally make a source-private name owner-only. Direct lookup
and edit enumeration use the same immutable roots. Measure startup and
sparse work again in H7.

When adding `static val b: i32 = a + 1;` beside a local `a`, the exact
initializer needs the grant for `a`. The original P4 implementation
accepted only a cell's own initializer. [P4](spec/bytecode/patches.md#authority)
now also requires a defining local row and independent lexical evidence for
the cross-initializer case. A detached initializer still fails. The
14-case Bytecode patch selection passed after this correction, including
grant isolation, concrete application enumeration and installed parent
tables.

The [Rust 1.90.0 collector](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
starts from code generation roots and discovers concrete uses. The
[rustc query model](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
relates reuse to dependencies of each result. Kagari's live roots also
include an old caller of `retained<i32>` whose source call has disappeared.
Seed changed declarations from the installed application directory and
close only newly required uses. Sema carries the exact checked baseline
through the SDK rather than depending on a bounded editing cache. A
whole-file replacement still needs reading and parsing. Measure that
cost separately from module lookup, owner checking and body emission.

Sema matches checked headers, frozen bounds and resolved declarations
before admitting the edited owners. Reordered anonymous implementations
use the checked header to select the previous occurrence. Ambiguity fails
explicitly. A nonidentity permutation needs one extra import and declaration
graph assembly over the same parsed and lowered arenas before signature
checking. Source replay shares exact unedited physical files, parses and
lowerings, matches batched replacements in one pass and rejects edits to
provider files. The capture owner already checked provider documents.
Drop the repeat byte comparison, its selected-package copy and the
`ProviderSelection` wrapper. Fresh acquisition still checks the selection.

A review found that changing a public constant in a privately reached
module could give a later re-export the old value. Freeze it at its own
declaration. Follow qualified lookups and constant-to-constant uses to
invalidate consumers, including a static initializer. An import added to
another module can shadow an existing glob. Rebind unchanged results to
the new catalog only when the references allow it. For header changes,
compare edited files and the transitive users of their modules, including
cycles. A changed package lookup environment requires checking all such
bindings. An SDK file edit preserves that environment. A package
reacquisition can replace all physical identities.

[Public names](../crates/kagari-sema/src/program/exports.rs) now point to
canonical declarations. This lets an edit share the namespace graph across
fresh source arenas and follow the current checked signature. With changed
headers, keep unaffected namespaces. Lower new spellings and direct uses,
indexing only nontrivial aliases by target for later materializations.
The [application planner](../crates/kagari-compiler/src/source/lower/changes.rs)
roots changed declarations, including placements of edited trait defaults.
The [MIR boundary](../crates/kagari-mir/src/program/changes.rs) checks
supplied local operations. Compact resolves installed external operands.
The producer of a table projects its exact selected methods and parents,
and the emitter groups grantees by checked lexical owner. The SDK consumes
that compiler output directly in the same private operation. Independent
bytes have neither source authorization. The linker still checks all
placement, role, graph, ABI and operand rules. No old body is synthesized.
F6 production omits the redundant ordinary body and import references.
H6 removes the obsolete tags and complete-product demand consumers.

Two integration failures exposed missing access facts. A checked
`next::read` could not read its enclosing cell. P4 now admits this exact
descendant with lexical evidence. A sibling, an arity or access mismatch
on the same declaration and a stripped descendant remain rejected.
A new private helper called from a default method placed in a different
module had owner-only reach. Both emissions now record cross-module
targets at the actual call or closure operand and use the final body
placement. This also removes a complete word decode and dense visibility
scratch from initial emission. Existing access still comes from the
installed contract.

The declaration graph includes synthetic package participation edges.
A targeted check showed that a sibling with no imports is still in the
same component. Keep the semantic dependency closure but reuse the
unaltered local namespace when it has no imports or normalized aliases.
The sibling now retains both its namespace and typed body map after a
qualified constant edit. This does not remove all header work. Changed
headers still require import solving, signatures and comparisons across
the affected components. Current admission visits the module directory,
active type and member contracts, and implementation catalogs when an
edited trait default must find its placements. Keep those costs visible
in H7 alongside full physical document acquisition and parsing.

Local selections passed after repairs. They included the four Sema
editing tests, eviction and checked-source admission, the package export
graph with cycles and private entry, nine compiler cases covering
specialization, origins, direct bindings and provider ABI, and the P4
grant checks. An edited generic in a module with 96 unrelated functions
lowered and scanned three required bodies. The untouched functions were
not emitted. These counts cover lowering, not parsing or import solving.
SDK checks covered ten input and patch scenarios and two public
composition controls. Old and new async work returned 42 and 100.
The two actors observed 1, 3 and 2, then continued at 5 after a rejected
removal. The new nested reader and lazy sibling initializer produced 12
and 13. Adding a public receiver and a specialization preserved shared
state and an old closure. Package editing and reacquisition gave 43 and
42 with shared checked results but fresh source IDs on reacquisition.
One independent patch also ran against stripped bytes. Cancellation and
a stale draft preserved replay. The original pilot incorrectly forwarded
a post-binary edit to complete comparison. It now returns
`MissingCompilationContext` even with valid attached text. The public
cutover and production backend coverage remain in H5 and H6.

The repository structure check, workspace formatting, workspace
all-targets Clippy with warnings denied and diff checks passed locally
after path and formatting repairs. One independent reviewer returned
specific invalidation and scan findings before its session stopped. The
repairs above cover those findings. Full workspace tests and the feature
and platform matrices remain CI work.

### H5 native binding and publication

A change containing only `damage` has a local body zero even if its
ordinary slot is 83. A caller in another projection can still be executing
its own body zero. Use the same exact units as the VM for all backends.
[Native addresses](../crates/kagari-runtime/src/code/machine.rs) translate
the u32 fault lane and pending private frames in one adopted root. Only
that directory counts live paths to lexical SCCs. Old computations own
their definitions independently. The graph producer records private
calls, absorbed scopes and the effect assumptions of successful memory
edits. The [entry index](../crates/kagari-runtime/src/compact/jit/tier/index.rs)
follows reverse edges from changed addresses, including cycles. A
detached entry keeps its general implementation. Access to an interface
row borrows the adopted VM application via a noncollecting helper.
Closure signatures remain local to the defining projection. The live
tag check also distinguishes execution generations.

This uses the OpenJDK 25 dependency and installation mechanisms cited
below with immutable Kagari views in place of stack deoptimization.
A worker takes bounded dense inputs from one projection, compiles
without the destination lock and installs only against a matching
selection. A worker clock is shared by a compiler and controls
visibility. The installation cursor orders semantic and machine commits.
A signature, address, page or worker generation alone provides no
destination identity. Slot pages now share radix branches. The
[retained loop worker](../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
uses a live exact caller and the adopted unframed leaves on demand.
Remove the old scan of weak historical roots and spare wire-sized
worker vectors. Keep dynamic stack, generation, capture, GC and
component-transport checks.

The controlled Cranelift race in `compact_jit::tiered` passed both
orders. The independent binary replacement changes 11 to 42, keeps
the already compiled neighboring 17 and restores native entry after
a stale job or invalidated shortcut.

**Publication and review.** Link the verified changes once and defer
editing native pages to the final writer. Serialize this edit with
completed worker installs at the existing installation cursor. A worker
compiles without the cursor. The semantic publication lock stays free
during the affected traversal, which polls cancellation including inside
consumer fanout. Actors read only their published snapshot and never
wait for a compiler. This removes speculative invalidation and retry.
An unrelated completed batch is already present at the start of the
single edit. A large edit can delay a finished worker's installation.
Measure that writer contention at H7.

Independent graph and ownership reviews identified address collisions
between holes and recycled body indices, missing closure-constructor
relocation, retained work that could stay skipped after a missed leaf,
stale weak rows and stack bounds, and early budget refunds. Dense
selection now leaves absent callees unresolved and relocates both
constructor forms independently of the opaque reservation request.
A native constructor looks up a live unit and its local body through
the adopted directory. Remove the second constructor directory and
batch-wide tag ownership. A private guard depends on its exact target.
The live unit owns the short tag, including while an old actor or
callable can still select it. Reuse after retirement cannot validate
a late job against a different unit.

The first request from a cold escaped definition can compile its
general entry independently of a reused address. A loop retains its
rebind input and signals demand for the ordinary leaf slots it can
expand. Failed terminal inputs and independent unused projections
are released. The last exact caller or last selecting view releases a
retained expansion. The next writer removes only expired weak rows.
Live worker allocations count once against the existing text and table
budgets through their last reader. Current tiered directory pages and
reverse edges are included. Superseded directory pages pinned by
actors, mandatory eager installation, allocator overhead and mapped
executable pages remain separate from these logical worker charges.
A full budget stops new compilation without a whole-input sweep.
The budget test keeps the old view and then just one escaped body
across replacement, and permits new work only after both release.
The actor's sparse tag rows now include the selection identity
(16 bytes per encountered position on this target). Measure the
startup and retention costs at H7.

**Local evidence.** The Runtime selection, closure, AOT, reflection,
prefix, JIT and worker sample passed 48 cases with patch tests enabled.
The SDK source-patch sample passed five cases. A newly allocating leaf
creates 4096 arrays with an 8192-byte heap. Its unchanged native caller
still reads its alias and changes from 12 to 4107. An added receiver
returns 12 where the existing reader returns 3 after the two prior
increments. Both routes observe actual backend entries. The AOT test
uses an ABI-checked Rust entry. It rejects static and required changes
before decoding, calls the new 9 through the old closure, observes 12
on the new closure and releases the old allocation after collection.

The real Cranelift sample covers both writer orders, restored sampling,
retained transport, reentry, required entry failure and the reused
constructor under field generation checks. The initial migration exposed
test shims assuming wire offsets, an obsolete root lifetime assertion
and a harness missing first adoption. The retained loop first timed
out without a worker. After switching to a helper-only patch the test
also needed to let the independent caller job finish. Physical entries
fall from six to two, faults refer to the adopted helper and another
edit restores its write. A field-test patch needed the structure operand
table while leaving installed layout definitions untouched. A concurrent
Windows relink briefly blocked one test executable. The affected cases
passed on rerun. Focused bytecode, optimizer, Cranelift cancellation,
binding and constructor controls also passed. The full workspace test
suite, DLL deployment and exhaustive feature and target runs stay in CI.
Structure, formatting, workspace Clippy with warnings denied and
diff checks passed. H6 removes the complete comparison oracle, the
private patch feature and its temporary directory swap.

### H6 public cutover and validation

Use one cold link for each installation. An eligible installation's
Compact directory also owns named slot lookup. An execution-only
installation needs just the name-to-slot map. Keep provider range
proofs at initial link and translate those immutable slot pairs only
for supplied callers. Static AOT and required AOT keep their explicit
denials. Expose the portable predecessor on the installed handle and
honor required patch support at the engine. The SDK pins the same
Runtime base and replay revision for either input. Only a checked
source edit can advance replay. Independent bytes take explicit module
authority from the host.

Remove complete-successor admission, its comparison-only fields and
its test pilot feature. Move tests to actual patch records at their
semantic owner or to SDK source edits. Keep independent negative
controls at the surviving boundary. Compiler evidence cleanup and
the SDK and Runtime cutover deliberately share this checkpoint.
Crates can temporarily refer to deleted APIs until those callers move.

H6 found two literal lifetime problems. The inherited pool pinned
unreferenced text indefinitely, and a module ordinal in a private native
call could coincide with an unrelated ordinal from a different patch.
Use weak interning within one installation. Keep constants addressed by
each prepared body, preserving the original module table only where a
mounted AOT image uses that ABI. Bind JIT literal access to the exact
linked table. A heap must acquire independent backing before a VM load
or native entry can put raw leaf pointers in its roots. Keep those
leases through a failed mark and through any machine activation which
can still load the table. Sweep retired leaves using the same root and
edge trace as heap objects, without writing shared headers. This follows
the separation between weak interning and strong resolved constants in
[OpenJDK 21 StringTable](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/classfile/stringTable.cpp)
and [ConstantPool](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/oops/constantPool.cpp).
Kagari shares immutable leaves across independent actor heaps, so it
also needs an actor lease when a raw slot outlives code.

**Cutover and observations.** Source edits, file batches and package
reacquisition consume the last committed capture. The SDK's only binary
update input is an authorized patch. CLI run accepts `--jit=off`,
`--jit=eager` and `--jit=tiered`. No source, file or application
replacement reader remains. The standalone Runtime path pins a
`PatchBase`. A host using the compiler route supplies independent
approval of checked selections. The SDK keeps that route private.

Remove the old F6 tags and their producers and consumers. Direct static
commitments and extra structural layouts survive. Source declarations
still freeze their binders and bounds. Changing positional argument names
of an ordinary nongeneric function requires body and label refresh.
The implementation shares verified function and interface views between
admission and reflection. Execution-only installations keep just the
lookup maps. Independent commits cannot supply extra provider authority.
The first concrete view of an installed source trait requires evidence of
the actual row. Substituted associated types come from that checked
application. The declaring trait receives no new module dependency.
Only installed Buffer storage and the two sealed asynchronous intrinsics
support new service applications. Each new import requires its own
authorization.

Migration exposed several distinct regressions. A newly admitted static
was needlessly reserving a retained frame even with a current native
address, moving a stack fault before the intended store. Use the current
address in that case and preserve older recipes' exact selection.
The JIT controls now distinguish local wire positions, recycled native
addresses and the stable slot. After a leaf changes, an unchanged caller
cannot reuse a stale private expansion. Count actual public and physical
native entries for the safe route. A separate fresh projection still
exercises pending allocation and the expanded leaf under the tight heap
limit. Admission of an incompatible physics signature now fails at the
edited source declaration.

Independent review reproduced unbounded actor-side literal growth with
a function returning different text and no script allocation. Count the
new backing since the last sweep against normal GC pacing at changed
publication adoption. Only a new table or previously unseen backing
contributes. Unchanged calls and literal reads never collect by themselves.
Clear stale marks on failed cycles. Deduplicate repeated operands by
module row during body projection. The zero managed-byte regression
failed before this repair and passes with a retained first result and
reclaimed intermediate text.

Local validation included focused Compact, independent patch, MIR,
Sema, source replay, native service, reflection and GC cases, the task
and parked-frame controls, actual JIT calls, CLI modes with and without
JIT and the migrated examples. The provider installation test caught a
stale call to task layout validation. Select the Core module from the
provider's checked owner map and preserve its independent scope binding
check. Updates reuse the admitted task storage result. A fresh Buffer
application with a forged service role fails even with storage installed.
All seven regenerated provider pairs passed the image generator check.
The 1k source, stripped, generic, physics and short history smoke run
passed. Full workspace tests and exhaustive matrices stay in CI.

Structure (1,948 files), rustfmt, workspace all-target Clippy, Clippy
for both feature-gated release harnesses and diff checks passed.

### Migration boundaries

Keep each intermediate build usable. Do not expose a partially supported
patch route. The complete successor may serve as a comparison oracle through
H5. Retire each old consumer at the [specified checkpoint](#reuse-and-removal-decisions).

- **H0 to H1.** Freeze identities, ownership edges, the two writer orders
  and observable examples before moving storage. H1 exercises the new VM
  references with complete products. Only unmigrated native consumers may
  still require image-wide executable ownership through H5. Keep that
  limitation visible in retention measurements.
- **H2 to H3.** Verify independently produced binary changes before wiring
  transaction and adoption. Test privately against the VM. Preserve the
  current public workflow until required backends can accept or reject
  each patch safely.
- **H4 to H5.** Feed affected source instances into the same checked path.
  Compare with fresh builds on the same inputs. H5 moves the remaining
  native consumers, enforces dependency invalidation and demonstrates
  retirement without image-wide leases.
- **H6 to H7.** Switch callers and remove obsolete readers and comparison
  paths together. H7 uses H0 observations and independent expected results
  without retaining an executable legacy pipeline.

### Execution modes

The SDK builder and [CLI](../crates/kagari-cli/src/args.rs) select one
execution mode per run across supported inputs, including precompiled KAPP.
[CLI execution](../crates/kagari-cli/src/compact.rs) uses
`kg run --jit=off|eager|tiered` with `off` as the default. Reuse
[the SDK entry points](../crates/kagari/src/engine.rs). Preserve CLI
required-entry checks for eager runs. Never request `require_jit_entry`
for tiered runs because it forces eager preparation.
Check actual dispatch, invalid modes, builds without JIT and conflicts with
`--aot`. Update help and the [JIT spec](spec/jit.md) at cutover.

### Acceptance and measurement

Use the existing [SDK scenarios](../crates/kagari/tests/compact_composition.rs),
[generic reload cases](../crates/kagari/src/engine/tests/generic_reload.rs),
[producer controls](../crates/kagari/tests/compact_composition/producer.rs)
and [generated histories](testing.md#generated-compact-checks). Extend
owner assertions where the new lifetime or patch operation differs.
Preserve independent oracles. Do not require a complete replacement
fixture solely to test an API that has been removed.

- **H0 and H7, physics scripts (R-3/R-4).** Freeze an in-repository
  reproduction of the Planck2D and Neon Pinball edit shapes at H0. Change a
  leaf rule body without changing its signature, then a high-fanout rule
  and an exported signature. Compare repeated `reload_files` and
  `reload_package` edits on warm and cold baselines. Separate acquisition,
  affected Sema owners, MIR bodies, Compact emission and verification,
  JIT recompilation, publication and first use. Count reused bodies.
  Measure each VM and JIT installation alone and both in parallel.
  The demo reports roughly 645 and 990 ms for concurrent package reloads
  at 1,500 and 2,900 lines. These are end-to-end observations, insufficient
  to infer a scaling law or a speedup. Inject a rejected edit and check
  that the failed installation retains its prior behavior and replay inputs.
  Track the two host publications independently. A successful publication
  on one installation cannot establish success on the other.
- Hold one small change constant in graphs of 1,000, 10,000, 50,000 and
  100,000 functions. Reuse the [P2b-S scale inputs](native-execution-architecture-design.md#large-project-acceptance).
  Count catalog records visited, emitted and verified bodies, iteration
  and frame plans rebuilt, rebindings, copied pages, invalidations and
  allocated bytes. A leaf edit must not scan the unrelated graph, even
  when only one body is reported as verified.
  Unrelated bodies must retain identity and receive no repeated preparation.
  Compare a high-fanout edit and a generic with 100 installed instances.
- Repeat a single-slot correction 10,000 times on the large base. Measure live and retired
  bytes with no retained computation, then one old closure and a parked
  Future. Verify stable contract counts and actual release on dropping
  owners. Report directory growth separately for genuine appends.
- Cross the former 65,536-function ceiling with a valid append. Use a
  focused boundary case for the last representable index, where replacing
  a body still succeeds and a further unrepresentable addition fails.
  Exercise body growth and verifier work independently.
  Compare source and source-free outcomes, including an eligible base
  that previously exhausted only the evidence allowance. Check rollback
  and diagnostics at the owning layer. Retire the old-counter comparison
  after migration.
- H2 rejects a patch for a different branch at the same revision number.
  H4 checks that a binary commit with attached source clears replay and
  a failed commit preserves it. With an unchanged increment of one,
  add `next<bool>` to a base with only `next<i32>`. Check successive
  counts 1 and 2, a fresh actor starting at 1, access by a retained
  child and rejection of a sibling's grant.
- H3 compares [skipped initialization](../crates/kagari-runtime/src/vm/tests/statics.rs)
  with a fresh actor. Assert the original recipe and fault origin, current
  ordinary calls, preserved Ready and Failed cells and exact GC roots.
  Force [reservation failure](../crates/kagari-runtime/src/vm/publication.rs)
  and a newer publication during retry. Verify the adopted prefix, root
  count and cached view before and after retry, including first entry.
- Check the same two-function patch before and after adoption. Include
  an actor completing its old turn, reentry, a stale competing draft and
  a failed patch that would have added a name and a cell. Keep exact
  results and cleanup assertions, including the 42/100 and 1/3/2 cases.
- Follow the [measurement protocol](native-execution-architecture-design.md#scorecard).
  Separate compilation, encoding, verification, linking, commit, adoption,
  first use and warm execution. Compare patch outcomes across source and
  stripped inputs. Report their preparation costs separately. Diagnose any
  graph-wide work before optimizing.
  These sizes are planned controls, not measured results or new limits.

Use focused local cases and the [repository checks](../AGENTS.md) at
implementation checkpoints. Keep full workspace tests and exhaustive
feature, platform and backend matrices in CI. At completion move durable
rules to the architecture and specification owners and retire this plan.

#### Large precompiled application startup

H0 freezes the two [P2b-S workloads](native-execution-architecture-design.md#large-project-acceptance)
with 100,000 functions and one million source lines respectively. H7 repeats
the runs with the same inputs and result checks. Prepare KAPP files outside
the timed runs, rebuilding from those inputs if H6 invalidates the files.
Start each fresh process with only the artifact and its required providers.
Keep initial verification and Host authorization intact.
Exclude source compilation and artifact production from startup timing.
H4 still measures the cost of an incremental source edit.

- Use the SDK at both checkpoints to run the same small set of entries in
  interpreter, eager and tiered modes. Time from process launch to the first correct
  application result, including engine setup, file I/O, verification,
  linking, actor creation, binding and execution. Break out these costs.
  Record filesystem cache state, peak memory, run count and latency spread.
- In tiered mode gate the worker and prove the first tick completes in
  the interpreter without waiting for native compilation. Release the gate
  and witness actual native entry on a later call to the same hot function.
  In separate ungated runs record time to first native entry, foreground
  tick p50/p95/p99 and maximum during warmup, compiled body count and code
  bytes. Unused, unrelated functions must not trigger a whole-program native build.
- Compare H7 with H0 per mode and report the cost over interpreter startup
  and the difference from eager startup. Investigate regressions by stage.
  Keep cold start, first tick after a patch and steady throughput separate.
  No hotness policy change or new compilation tier is required.

#### Tiered publication during reload

Extend the [gated tiered cases](../crates/kagari/tests/compact_jit/tiered.rs).
Exercise a fixed tiered program, a reloadable tiered program and an eager
program receiving a retained batch for an old loop without another reload. Verify
initial and skipped adoption, synchronous reentry, release with queued
work and actual native entry on a later boundary. Failure of an optional
batch preserves the interpreter and prior valid entries.

Use controlled pauses for both [commit orders](#competing-jit-and-patch-commits).
Let `tick` inline `apply` which folded `damage`. Give `apply` no independent
native entry. Check that changing `damage` invalidates `tick` even when a
stale result arrives late. In optional mode force a correct fallback,
then witness renewed sampling and actual native entry. Retain the
required-entry rejection case. Check root survival and cleanup when a
callee starts collecting and when a new receiver breaks a unique target.

Publish unrelated batches continuously on the same installation during
a small edit. Check commit progress, preservation of new bindings (even
on a shared page), retries and affected work. Repeat with a separate
installation sharing the worker. Count extra actor refreshes separately.
The latter case must cause no patch retry.

At H0 and H7 compare warm short calls with one actor and several sharing
one installation. Measure per-call time, batch lock acquisitions and export
directory reference-count updates separately from cold start. On unchanged
tiered entries require zero acquisitions and clones for snapshot refresh.
Keep broader throughput and compiler tuning with NA07.

#### Code unit retirement

At H1 and H5 keep an old object, generated closure and parked frame alive
across publications. Verify old layout access, correct inner calls and
release of the old root and unrelated code after all actors advance.
Drop the last owner of a replaced family and verify its release. Separate
shared native allocation lifetime from retention by dependency indexes.

- Extend the [field generation case](../crates/kagari-runtime/src/api/runtime/reflection/tests.rs)
  that changes `check` alone. Reuse `fresh` in VM and JIT. Verify new and
  retained allocations with both matching and mismatched field handles.
- Use two families with the same local body number and different capture
  layouts and roots. Resume the old frame and exclude one exact JIT
  location without changing the other.
- Extend [tag exhaustion](../crates/kagari-runtime/src/code/closure_tags.rs)
  across three revisions with a retained guard, collection and a late
  batch. Verify ordinary fallback and safe reuse after final release.

## Reference mechanisms and differences

- [Wasmtime 35.0.0](https://github.com/bytecodealliance/wasmtime/blob/v35.0.0/crates/wasmtime/src/runtime/type_registry.rs#L79-L120)
  scopes shared type registrations to a live owner. Kagari keeps local
  body numbers scoped to their unit and guards short tags until last use.
- [Roslyn 4.0.1](https://github.com/dotnet/roslyn/blob/v4.0.1/src/Compilers/Core/Portable/Emit/EditAndContinue/DeltaMetadataWriter.cs#L262-L274)
  distinguishes a generation ordinal from the previous edit identity.
  Kagari also checks the live installation and independent patch authority.
- [.NET 9.0.0](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/codeversion.cpp#L973-L999)
  checks the active IL version before publishing a native entry. Kagari
  additionally permits retained code under checked ordinary bindings.
- [Rust static items in generic scopes](https://doc.rust-lang.org/reference/items/static-items.html)
  share one static across monomorphizations. Kagari confines each cell
  to one actor and verifies access by concrete bodies.
- [Java SE 25 method redefinition](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/Instrumentation.html#redefineClasses(java.lang.instrument.ClassDefinition...))
  separates active frames from new invocations. Kagari extends that
  separation to actor adoption, cold Futures, closures and queued calls.
- [OpenJDK 25 HotSpot](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/prims/jvmtiRedefineClasses.cpp)
  invalidates dependent compiled code during redefinition. Kagari must
  let another actor finish on its old snapshot and preserve parked code.
  Restrict optimization selection per snapshot and lease executing code.
- OpenJDK 25 [DependencyContext](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/code/dependencyContext.cpp#L58-L90)
  finds compiled consumers of a changed assumption. [Compiler installation](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/ci/ciEnv.cpp#L943-L997)
  validates dependencies while excluding intervening changes. Kagari uses
  per-installation commit ordering and immutable actor views. It can select
  a different entry before admission and never deoptimizes an active frame.
- [Rust 1.90.0 monomorphization](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  discovers uses from roots through MIR. Kagari adds installed instances
  of changed declarations as roots. [Rust incremental queries](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  illustrate result-based reuse. Compiler query evidence stays in the
  compiler and cannot authorize an installation.
