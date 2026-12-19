# Incremental hot reload for a live installation

**Design and implementation plan, queued after P2b-S.** No patch reader,
public API or wire change has shipped under this plan. The
[activation contract](spec/module-activation.md) and
[Runtime walkthrough](architecture/runtime/reload.md) describe today's
complete successor. The [roadmap](implementation-roadmap.md#host-api-and-update-execution)
tracks sequencing. This document owns the target and H0–H7 acceptance.

## Decision

**Replace script implementations, append definitions and preserve every
installed contract.** A patch names only its changes and the dependencies
needed to check them. Everything else remains installed. A host deploys a
new installation for structural changes and coordinates any state migration.
Patching changes the shared installation for all its actors. A
[temporary script](transient-script-design.md) has a separate lifetime and
cannot publish a patch implicitly.

Consider a correction to `damage` in a program with 50,000 functions.
Today the [SDK](../crates/kagari/src/program/reload.rs) stages a complete
product. [Bytecode](../crates/kagari-bytecode/src/verify.rs) admits the
whole graph and [Runtime](../crates/kagari-runtime/src/code.rs) rebuilds the
image and compares it with its base. An old closure can keep that image's
entire code allocation alive. The number is illustrative.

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

Preserve type, recursive schema, mutability, scope, permitted named
bodies, direct initializer and its resolved bindings. Check grants for
generated children in their own code unit. No sibling gains access by
naming a slot. Keep direct source comparison for touched owners. A binary
patch can refer to an old cell but cannot supply another initializer for
it. Its original recipe and lexical children belong to the installation.
Ordinary helpers called by the recipe remain replaceable.

## Ownership and execution

The names in this sketch describe responsibilities. They do not prescribe
new Rust types or a second execution engine.

```text
Host selects one installation
  fixed policy, providers, Core / Alloc / Std authority
  committed root for revision R
    append-only directories of contracts, slots, layouts, exports and cells
    immutable dispatch snapshot   slot -> current code unit
    valid backend entries and their dependencies
Actor
  one adopted root per outer entry or drive
  heap, roots, static values, tasks and scoped Host capabilities
Selected computation
  exact code unit + environment, captures, provider and execution position
  ordinary call -> slot in the actor's adopted snapshot
```

| Owner | Responsibility and lifetime |
| --- | --- |
| Installation | Preserve stable declaration and application keys, slot introduction identity, type and storage contracts, static recipes, module and package access, authorized imports and fixed providers. Additions become visible with the root that introduces them. |
| Dispatch snapshot | Select one coherent set of targets and backend eligibility. Share immutable unchanged data between revisions. Old snapshots live while actors or explicit snapshot owners use them. |
| Code unit | Own one named implementation and its exact lexical family, including captures, resume bodies, helpers, constants, mappings, GC and fault information. A shared exact child needs an explicit shared owner. A recipe has its own unit so replacing a method cannot replace the initializer. |
| Actor | Own all live state. Never write actor heaps or invoke callbacks during staging. Keep the existing generation, root, cancellation, depth, borrow and reentry checks. |
| Compiler and SDK | Own checked source revisions, dependency queries and the declaration-to-application index for specialization. Runtime takes concrete checked inputs and resolves installation facts independently. |

Keep [stable named slots](../crates/kagari-runtime/src/code/slots.rs) and
the Named/Exact split. A wire ordinal, matching signature or machine address
cannot identify a published function. Reuse no committed slot. Preserve
introduction identity so a handle from a losing draft cannot bind the
winner's addition. Keep ordinary edges as slots, including recursive calls,
to avoid strong cycles across code units. Exact child offsets stay local
to their owner.

Start with copy-on-write pages of slot bindings and a shared indexed
directory. Copy only changed pages and affected index paths. Avoid cloning
all directory heads or following one link per prior patch. Page fanout is
a measurement choice. Compare lookup cost and memory with current dense
tables. A global mutable pointer per function cannot publish several
related changes atomically for independently adopting actors.

### Publication and adoption

1. The host chooses an installation. Pin its exact committed revision,
   provider environment and source baseline where available. Decode or
   compile against this base. Resolve mutual additions in a private
   directory, then validate every change and affected dependency.
2. Prepare code, append records, static introductions, affected optimized
   entries and the next lookup root privately. Poll cancellation and reserve
   publication resources before commit. Run no script or Host callbacks.
3. Under the [publication lock](../crates/kagari-runtime/src/vm/publication.rs)
   recheck installation authority, base and cancellation. Commit directories,
   dispatch, metadata, introduction history and the coordinated SDK baseline
   as one observable revision. Publish the epoch last. Reject stale or
   foreign drafts. Failure leaves no new names, reserved live slots or
   changed cells. Drop retired owners outside the lock.
4. Adopt one snapshot on outer entry or scheduler drive. Synchronous Host
   reentry shares it. An actor can finish A while another uses B. Reserve
   actor storage before switching. Allocation failure preserves the old
   view and allows retry. No partial adoption or retry after script effects.

Keep [static introduction history](../crates/kagari-runtime/src/vm/publication.rs)
for actors that skip revisions. If B adds a cell and an actor goes from A
to C, the first read still enters B's exact recipe and selects C's ordinary
helper. Ready and Failed persist. Release introduction batches once every
subscriber has caught up. Keep the recipe available for future actors.
See [skipped initialization](../crates/kagari-runtime/src/vm/tests/statics.rs).

### Retirement

Replace whole-image `CodeLease` ownership with exact code-unit ownership.
Created closures, cold Futures, admitted queued invocations, frames and
parked continuations retain their selected implementation, environments
and providers. A closure created by a resumed old frame belongs to that
frame's family. Named function values, typed handles and ordinary interface
calls select the current slot on the adopted snapshot.

Retire old units when the last actual owner releases them. Keep native
code allocations alive through the last executing entry. Metadata, escaped
literal backing, allocation provenance and type layouts must outlive code
when needed without retaining unrelated executable payloads. Measure
[R13](review.md#r13--type-and-layout-provenance-retains-retired-code)
separately. Verify that one parked body cannot pin its old dispatch root
or an unrelated retired unit. Do not purge a surviving task, scan the heap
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
| Base reference | SDK or offline builder identifies the expected program and revision. | Host selects the actual installation. Check exact base again at commit. Reject absent, stale or mismatched bases. Portable identity alone cannot choose a live instance. |
| Replacement keys and bodies | Producer names exact ordinary script applications and supplies new Compact bodies with their exact children. | Resolve against the base. Reject duplicate writes, undeclared targets, changed contracts or fixed bodies. Unmentioned applications remain installed. |
| Appended definitions | Producer supplies new concrete definitions, layouts, tables, methods, exports, static grants and recipes as needed. | Resolve references against the union. Reject collisions, missing suppliers, invalid grants, rewrites of existing records and incomplete mutually dependent groups. |
| Referenced dependencies | Local operands identify new records or stable installed keys. Derive dependencies from the final graph wherever possible. | Check declared edges, package ownership, access, exact types, ABI, importer-specific service authorization and installed authority. Missing required dependencies fail preparation. |
| Optional tools | Producer may include valid source origins, diagnostic or reflection data for the changed units. | Check separately. Omission affects only the tool. Metadata grants no executable access or publication rights. |

H0 specifies the precise representation and examples **before implementation**.
Reuse the Compact grammar and local relocation rules where applicable.
Do not encode physical slots, backend addresses, old source selections
or an inventory of unaffected functions. Document any stored fact that
cannot be derived, its consumer and the result of omission. Preserve ISA
and ABI identifiers under the unpublished development policy.

The [verifier](../crates/kagari-bytecode/src/verify/product.rs) should read
one resolved directory view backed by either a fresh graph or an immutable
base plus checked additions. Run the same operand, control-flow, initialization,
capture, suspension, GC, access and limit rules on every new body. Recheck
affected global invariants such as export uniqueness, parent mappings,
call effects and receiver assumptions. Reuse an old result only while its
inputs remain valid. Reject a candidate if the affected set cannot be
established within the verifier's work limits. No compiler trust flag or
silent whole program rebuild. Preserve independent source-free production
and editing.

### Source preparation and specialization

Use the [checked source baseline](../crates/kagari/src/engine/source/replay.rs)
and semantic dependencies to identify changed owners and affected lookups.
An addition can affect resolution outside the edited file. Recheck those
dependencies, including imported names and defaults. Sema owns inference,
coherence, predicates and projection reduction. MIR validates concrete
operands and shape. Keep frontend dependencies out of executable crates.

Index published concrete applications by stable declaration, including
private applications whose last source caller disappeared. When the source
body of `clamp<T>` changes, seed the [planner](../crates/kagari-compiler/src/source/program/scheduler.rs)
with every installed `clamp` instance and close only the new requirements.
Unrelated generic functions keep their existing implementations. A future
specialization uses the latest checked source. A binary patch targets
explicit concrete applications. An offline source compiler needs the
matching base application inventory to implement a declaration-wide edit.
A binary publication invalidates unmatched source replay. Never compile
against a stale baseline or infer missing code in Runtime.

The [before](../crates/kagari/tests/fixtures/compact-source-reload-before.kgr)
and [after](../crates/kagari/tests/fixtures/compact-source-reload-after.kgr)
fixtures change `work` and `retained<T>`. The new `work` no longer calls
`retained<i32>`. The old submitted work still computes `10 + retained(7i32).read()`.
Replacing the installed specialization and adding the new receiver gives
**42** for the old task and **100** for new work. Leaving the old ordinary
callee in place would give 11. A patch changing only `work` would intentionally
keep that callee. Distinguish these two edits in the regression.

### Backend dependencies

Track each specialization's assumptions about exact implementations,
inlined results, receiver sets, transport, purity, writes, allocation,
safepoints and root maps. Index optimized consumers by the facts they
depend on, including transitive assumptions. Keep this index with the
backend that produced the optimization. Remove entries with their code.
Cover VM substitutions and known method targets as well as machine code.

If `damage` changes from pure arithmetic to a collecting Host call, a
slot-based caller with conservative effects can stay unchanged. An inlined
caller or one that omitted roots must lose eligibility in the new snapshot
before adoption. Preserve old optimized code for actors completing the old
turn. A retained body executing under new bindings needs a valid general
entry or a specialization checked against those bindings. Discard late
compilation results for invalid dependencies. Preserve the separate
[background compilation cutoff](architecture/runtime.md#background-compilation-and-activation-snapshots).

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
and [first-load fallback](../crates/kagari-runtime/src/code/demand.rs)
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
the prepare/publish transaction, stale-base checks, epoch adoption, static
introduction history and independent Compact validation. Keep full initial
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
| [Cells](../crates/kagari-runtime/src/code/statics.rs) and [fixed bodies](../crates/kagari-runtime/src/code/fixed.rs) | Keep stable cells, lazy recipes, scope grants, source checks for touched declarations and installed authority for first use. | H6 removes successor-wide recipe and fixed-code comparisons when existing records cannot be written. |
| [Demand collection](../crates/kagari-runtime/src/code/demand.rs), [projection](../crates/kagari-bytecode/src/evidence.rs) and [source requests](../crates/kagari-compiler/src/source/program/update_requests.rs) | Keep concrete keys, importer checks, affected-instance lookup, compiler work queues and coverage for escaped and optimized-out uses. | H6 deletes historical full-set reconstruction, candidate superset scans and global re-requesting of unchanged products. |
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

**Queued, no implementation started.** H0 follows the
[P2b-S capacity migration and scale checks](native-execution-architecture-design.md#large-project-acceptance).
Carry forward both the [V6 Compact baseline](native-execution-architecture-design.md#v2-through-v6-implementation)
and the P2b-S workloads for comparison.
Keep each intermediate build usable. The current
complete product can serve as a temporary comparison oracle through H5.
Never publish a partial result to an unsupported backend.

| Phase | Owner and deliverable | Exit evidence |
| --- | --- | --- |
| H0 | Spec, SDK and Bytecode. Freeze baseline inputs and record existing work. Specify patch keys, base matching, additions, old-receiver extension evidence, access, optional metadata, limits and rejection rules. Revise affected activation, embedding, artifact and Compact clauses with independent examples. | Resolve the source versus stripped boundary and F6 consumer inventory. Review the target before changing readers. No speculative tag, extension or ABI bump. |
| H1 | Runtime and GC. Split installed facts, immutable dispatch and exact code units. Migrate VM ownership first. | A retained closure and a cold recipe survive three publications while unrelated retired code is released. Old object metadata stays readable. |
| H2 | Bytecode and linker. Resolve target keys and additions against one base. Apply the P2b-V verifier with [P2b-S shared layouts and diagnostic analysis](native-execution-architecture-design.md#ownership-and-accounting) to patch bodies and affected graph invariants. | Test valid and malformed independent inputs. Reject conflicts, missing dependencies and unauthorized access. A bad watch cannot restart unrelated bodies or suppress a required check. |
| H3 | Runtime. Publish shared pages, new types, dispatch rows, names and static introductions transactionally. | Two actors observe coherent changes, including skipped adoption. Stale drafts, cancellation and failed allocation leave the original state usable. |
| H4 | Sema, Compiler and SDK. Compile changed owners and their concrete dependencies. Update source baselines only on commit. | Source and stripped results agree. Cover a removed last generic caller, added public and private receivers, a local static and rejected source changes. |
| H5 | VM, JIT and AOT. Invalidate dependent optimizations and rebind retained calls. Release obsolete backend owners. | Witness actual native entry, old and current calls, changed GC effects, devirtualization, late compilation and required-entry rejection. Preserve unrelated hot paths. |
| H6 | All consumers. Perform the removals above, switch the public workflow and invalidate affected unpublished products together. | No old update reader or hidden full rebuild. Migrate fixtures and examples. Retain fresh installation and the independent source-free, provider, cancellation and lifecycle controls. |
| H7 | Integration and independent review. Compare correctness, work, retention and latency with H0. | Review all three execution routes, caller selection, scope, removals and measured limits. Report local checks and outstanding CI separately. |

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
  Count emitted and verified
  bodies, rebindings, copied pages, invalidated optimizations and bytes.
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
- Check the same two-function patch before and after adoption. Include
  an actor completing its old turn, reentry, a stale competing draft and
  a failed patch that would have added a name and a cell. Keep exact
  results and cleanup assertions, including the 42/100 and 1/3/2 cases.
- Follow the [measurement protocol](native-execution-architecture-design.md#scorecard).
  Separate compilation, encoding, verification, linking, commit, adoption,
  first use and warm execution. Compare source and stripped inputs under
  matching conditions. Diagnose any graph-wide work before optimizing.
  These sizes are planned controls, not measured results or new limits.

Use focused local cases and the [repository checks](../AGENTS.md) at
implementation checkpoints. Keep full workspace tests and exhaustive
feature, platform and backend matrices in CI. At completion move durable
rules to the architecture and specification owners and retire this plan.

## Reference mechanisms and differences

- [Java SE 25 method redefinition](https://docs.oracle.com/en/java/javase/25/docs/api/java.instrument/java/lang/instrument/Instrumentation.html#redefineClasses(java.lang.instrument.ClassDefinition...))
  separates active frames from new invocations. Kagari extends that
  separation to actor adoption, cold Futures, closures and queued calls.
- [OpenJDK 25 HotSpot](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/prims/jvmtiRedefineClasses.cpp)
  invalidates dependent compiled code during redefinition. Kagari must
  let another actor finish on its old snapshot and preserve parked code.
  Restrict optimization selection per snapshot and lease executing code.
- [Rust 1.90.0 monomorphization](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  discovers uses from roots through MIR. Kagari adds installed instances
  of changed declarations as roots. [Rust incremental queries](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  illustrate result-based reuse. Compiler query evidence stays in the
  compiler and cannot authorize an installation.
