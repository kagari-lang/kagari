# Incremental compilation target architecture

This document defines the complete target for the [large project roadmap](../implementation-roadmap.md#large-project-roadmap).
The [operating targets](../implementation-roadmap.md#proposed-operating-targets)
define success for one and ten million lines. An implementation may do
more work until it meets the target. It must preserve every semantic
obligation below. Coverage and measured speed require separate evidence.

**One rule for reuse.** Keep a result while its own inputs and every fact
it observed remain valid. Declarations, checked bodies and concrete outputs
use the same rule. Their lifetimes and the consequences of a miss differ.
An ordinary implementation change requires no caller traversal for checking.
A local signature change must remain local even in a single large package.

```text
explicit file changes
        |
        v
parse changed files, separate declarations and bodies
        |                                  |
        | declaration input changed        | only ordinary bodies changed
        v                                  |
resolve affected declarations             | reuse declaration facts
and check coherence                       |
        |                                  |
        +--> changed facts -> readers -----+--> check affected bodies
                                                  |
                                        diagnostics complete
                                                  |
                                on build request if check passes
                                         /                 \
                         compatible live update       complete artifact
```

A session owns one root and one configuration. One writer commits complete
batches in revision order. Independent bodies can be checked in parallel against
the same immutable declarations and combined in stable source order.
The first check covers every participating module,
unused declarations, uncalled bodies and static initializers. A client sends
complete edits, creations and deletions against the known revision. A gap
requires resynchronization. Discovery from disk costs extra. Another root,
a changed package graph or participation set, Host declarations, compiler
options or target establishes a new context. Without proof of equivalent
inputs start cold. A fresh invocation restores validated work from local
storage. A resident client retains it in memory. Neither requires a daemon.

**One semantic owner.** `kagari-sema` owns declaration
comparison, body reads, invalidation and check completion. CLI, editor
(`kagari-analyzer`) and reload clients supply inputs to the same rules. They
can have separate sessions for different roots, unsaved edits or processes.
The editor owns scheduling and presentation. The installation owns concrete
applications, verification and publication.

## What ships and what remains a target

[Resident views](../architecture/hir.md#cross-view-reuse) retain the original
source and lowering. Reusing a detached fact never transfers source-unit
identity, lexical bindings, diagnostic eligibility or permission to publish.
[Local compiler sessions](../architecture.md#local-compiler-sessions) also have
real disk reuse. The [driver](../../crates/kagari/src/engine/source/driver/incremental.rs)
can supply a [`BodySession`](../../crates/kagari-sema/src/db/persistence.rs).
[Body replay](../../crates/kagari-sema/src/typeck/check/body_memo.rs) prefers
resident results. Supported persistent function records validate structural
identity, the query domain and observed answers in first-read order. Rebind
against the current resolution and source maps. The first mismatch, an
unsupported record or a missing proof means recheck. A conservative workspace
key can still invalidate unrelated bodies. A valid record does not replace
resolution or the proof of complete module checking.

The rest of this document describes the **target**, not a claim that the
current implementation persists arbitrary errors, every semantic dependency,
MIR or machine code. Use packages, declaration regions, bodies and concrete
instances as useful units. Do not persist an entry per expression or solver
goal. Key executable work by the full application and lexical parent, not a
slot. Bind reuse to compiler and format identity, limits, lowering options,
provider context and target. Recomputing a changed input to an equal result
can stop invalidation of its readers, but replace its own dependencies even
then. Validate before materializing; never assume a hash hit is a proof.

## Ownership and lifetime

| Owner | What persists | Replacement boundary |
| --- | --- | --- |
| Source and package resolution | Exact selected inputs, module membership, imports, participation and file revisions | Committed edit batch or resynchronization |
| Semantic analysis | Current declarations, checked results, their reads, errors and source anchors | Replace affected owners and retire deleted ones, including on an erroneous revision |
| Compiler and linker | Required concrete applications, code dependencies and valid reusable output units | A build chooses a complete input snapshot. Release temporary MIR and work queues after use |
| Local build storage | Recoverable copies of complete results with their validation inputs | Publish a consistent cache entry or ignore it. Eviction changes cost only |
| Installation | Published obligations, selected code and pending differences from that base | Successful atomic publication. Retained executions keep their selected data |

## 1. Which identity survives an edit?

Match a declaration by package instance, logical module, enclosing declaration, namespace,
kind and name. Include any further language-defined disambiguator. Keep
the key separate from the declaration's content. Moving it down ten lines
preserves identity. A changed return type changes its contract. A rename
retires the old identity and adds a new one. Never use offsets, declaration
order, pointer values or output indices as semantic identity. Across processes
store logical keys for references that survive. Bind them to current owners
on restore, rejecting ambiguous or missing bindings. A session-local handle
or an installed slot cannot establish cross-process equivalence.

Collect all new headers before matching resolved implementation heads.
Rebinding an import from `a::Job` to `b::Job` replaces the old impl even if
its text is identical. Withdraw old contributions as a batch. Reuse only
unique matches. On duplicates, recovery or uncertainty invalidate affected
matches and report the ordinary language errors. Never let a retired handle
resolve to an unrelated definition. Local inference, closures and nested
items can be replaced with their enclosing body for checking. Published
lexical identities, initializer commitments and retained children still
obey the [installation rules](../spec/module-activation.md#incremental-publication-contract).

## 2. What work can be skipped?

A file owns its syntax, declaration inputs, body boundaries and source
locations. Each declaration, scope, checked body or concrete output owns
its result or errors and distinct reads. Store both directions of
the same relation so replacing a consumer removes its old reads locally.
Share each lookup set once. A reader stores its identity, never a copy of
all candidates. No expression-level dependency graph is required.

```text
apply(batch):
    parse touched files once and compare their declaration inputs
    reuse participation if proven stable, otherwise resolve it again
    reestablish the root context if participation changed or is uncertain
    work = added or changed bodies and initializers
    if any input to declaration analysis may have changed:
        collect affected declarations before resolving any of them
        resolve that set, checking affected coherence across the root
        compare final facts with previous facts, including removals
        add surviving body readers of changed facts to work
        mark installed readers of changed facts pending for publication
    retire deleted consumers and replace affected diagnostics
    check each surviving body in work once against final declarations
    replace its reads even when its result compares equal
    retain outstanding output changes until their destination accepts them
    finish this revision with its diagnostics and error count
```

**The short path needs a proof.** The enclosing declarations, imports,
attributes, type inputs, participation and all facts visible outside the
body must be independent of the edited implementation. Include inferred
exports, compile-time evaluation, generated declarations and effects in
declaration inputs wherever applicable. If classification is uncertain,
take the declaration path. If a required fact or its readers cannot be
accounted for, run a clean check. Never infer equality from a hash alone.

For example, editing arithmetic in `damage(i64, i64) -> i64` checks
`damage` and leaves the caller `battle` alone. Changing the return type
rebuilds the declaration facts and checks the affected readers including
`battle`. A changed body still needs output even when its contract is equal.

### A declaration edit inside one large package

Use the same reverse index for declarations and bodies. Distinguish
declaration readers from executable and body readers so collecting a
declaration region never requires walking a popular function's callers.

1. Collect all changed declarations, their old and new name bindings,
   removed entries, changed imports, generated contributions and impl
   buckets. Include lookup misses. Key ordinary names by scope, namespace
   and spelling. A glob or enumeration that observes membership reads
   the corresponding set. Resolve import and header changes as a batch.
2. Before reusing resolved values, follow **previous declaration readers**
   transitively from the changed inputs through potentially affected facts.
   Include old and new scopes of moves. Work on the union once. A reader
   of a changed binding can introduce a previously absent dependency.
3. Withdraw stale contributions in this region. Collect current names,
   resolve references and check cycles using the same language rules as
   a clean check. If resolution discovers another affected binding or
   impl bucket, include its old readers and resolve the enlarged region
   before exposing results. Unprovable boundaries require a wider check,
   up to the entire root. Preserve cancellation and recursion safeguards.
4. Replace reads even at equal output. Only changed final facts schedule
   body and concrete readers. Refresh the changed declarations' own
   diagnostics independently. Do not rescan a scope's entire name table
   for a signature edit that preserves membership.

For `A = 1, B = A`, changing the constant to `A = B` includes `B` via its
old read of `A`. Reading cached `B = 1` would hide the new cycle. In
contrast, changing a private helper signature with two callers and no
dependent declarations checks the helper and those callers. It should
touch no unrelated headers even if all functions occupy one package.
This conservative closure can revisit declarations whose meaning stays
equal. It avoids a separate scheduler for individual type computations.

### Package boundaries and global facts

Share unchanged suppliers and propagate changed observable facts through
importers, including re-exports, constants, layouts and impl contributions.
Keep only affected old records during replacement. The normal edit path
must never clone the whole declaration set, even within one package.

The package DAG orders imports. It cannot isolate [participating impls](../spec/packages.md#checking-and-host-entries).
Compute participation from resolved references, including calls inside bodies.
An arithmetic edit with unchanged reference inputs should reuse participation
without enumerating packages. A changed path or binding may require resolution.
Adding or removing the only `extension::marker()` call can change the closure.
Check coherence across all participants, including siblings. Reconsider
declarations relying on changed global impl facts even in an unchanged
supplier. If that influence cannot be bounded, resolve all participating
headers together. An unchanged standard library enjoys the same conditional
reuse. [Private names](../spec/modules.md#visibility) are visible to descendants,
and private fields can change layout. Visibility alone grants no shortcut.

## 3. What exactly does a consumer read?

| Operation | Facts that must cover the decision |
| --- | --- |
| Check a body | Its own parameters, return type, bounds, enclosing impl, `Self` and lexical environment, even if no one calls it |
| Resolve a name | Searched module scopes, including absence, precedence, both namespaces, access, re-export targets and conflicts |
| Select a method | Visible traits including the prelude and imports as `_`, inherent members, candidate contracts and their applicability |
| Prove a bound | The trait's impl set including blanket and derived entries, recursive obligations, associated outputs and failed branches |
| Check a call or infer a local | Resolved target and contract including receiver, bounds, defaults and effects. Recompute local inference with the body |
| Use a constant, match an enum or generate a field access | Evaluated value, variant set or layout actually consumed, including transitive requirements |
| Generate concrete code | Checked body, substitution, selected definitions and evidence, layout and other facts consumed by lowering |

Share resolved name entries within each module. Keep impl membership separate
so adding an impl alone does not invalidate every name lookup in the module.
A change can invalidate many readers. Compare full observable facts, including
failed lookups and target changes with equal signatures. Reading a set must
cover changes to candidate headers, or the reader must additionally record
those headers. A shared solver result must convey its underlying reads.
Check [coherence](../spec/traits.md#coherence-guidance) for the declaration set
even when no code calls a method.

**Share candidate lookup with invalidation.** For each trait, index impls by
the receiver's known outer type constructor after normalization. Keep a
fallback bucket for blanket impls and any head that cannot be classified
safely. A change of head updates both old and new buckets.

| Lookup | Record reads of | Example |
| --- | --- | --- |
| Known head | Matching bucket, even if empty, plus fallback | `Box<T>` and `Box<Job>` share the `Box` head |
| Unknown head | All candidates via one trait-wide dependency | Unresolved receiver or projection |

Notify trait-wide readers on every candidate change. A new `Trait for Foo`
need not notify known `Bar` readers through this index. A new blanket impl
can affect both. Keep the reads used to normalize the head. Narrow only
when different heads cannot match. Check full trait arguments, bounds and
associated outputs under the ordinary selection rules. For coherence,
compare potentially overlapping headers even if their bounds fail today.
The [first-input index](../architecture/hir.md#trait-search-budget-and-replay)
can additionally prune proof work. Receiver plus wildcard reads are still a
safe conservative dependency: a smaller search is not permission to forget
negative input lookups or new candidates.

Changing only the return type of `fn f() -> i64 { 1i64 }` to `bool` must
recheck `f` even with zero callers. Passing the expected type implicitly
cannot exempt it from the read set.

Two counterexamples explain why recording just the winner fails.

- A failed `Job: Ready` proof tried a blanket impl requiring `Job: Marker`.
  Adding an impl of `Marker` changes the answer without changing `Ready`.
- A new higher-priority binding can displace a glob import. A new import
  as `_` can change [package participation](../spec/modules.md) without adding
  an ordinary name. Recompute participation before deciding to reuse.

Check a generic body under its bounds. Emit only demanded applications,
distinguished by the definition, concrete receiver including `Self`, resolved
implementation and normalized type arguments as required. Preserve lexical
bindings of [trait defaults](../spec/traits.md#default-methods). Deduplicate
demands within a build and preserve recursion, expansion, allocation and
cancellation checks. Release temporary lowering data after use.

## 4. How do we know an answer is current?

A local diagnostic means a particular error is known. A completed check
means the whole fixed scope has a valid answer for this exact input revision.
Return revision, scope and completion status even for zero errors. An empty
diagnostic update, cancellation or silence cannot establish success.
Keep current errors by owner and adjust the count on replacement. Enumerate
everything only on an explicit request for the full list.

Accept a batch only against the source revision it edits. Coalesce superseded
edits only when the final inputs are complete. Give the requested files
priority once their declaration inputs are final. A result carries its root,
configuration, revision and checked scope. Only the current request may
report completion. Match these fields on completion as well as publication.
The semantic verdict covers the selected root before any client filtering.
Drop late worker results, cancel obsolete work and never mark a partial
check clean. A build consumes an explicitly selected successful
revision. Refuse to publish a superseded result as the requested revision.
No reader may observe half of a batch.

Carry broken revisions forward with their failed reads. If recovery cannot
describe all dependencies, discard reuse for the next check.
Cancellation after partial writes discards the analysis and forces a cold
restart from the latest complete input. It cannot change installed code.

**Locations have a separate lifetime.** For a reusable diagnostic store each
range relative to its own unchanged body or item in source bytes. Resolve its
current start and file revision when presenting the range. Convert to line
and client column units there. Three new lines in `damage` move a later
`battle` error without rechecking `battle`. A secondary label in another file
has its own anchor. If text inside the anchor changed, the match is ambiguous
or a fix spans owners, refresh the affected information or recheck its owner.
Never apply a stale edit merely because the semantic contract stayed equal.

**Equivalence argument.** Start from a clean check. A retained declaration
outside the affected set has identical inputs. Any first change in its
lookup or dependencies would have included it through an old read. A
new dependency cycle crossing the boundary would need such a change or
a prior edge back to the affected set. Resolve the affected set together.
An unchanged body can first diverge only by
reading a different input. The previous read set includes that decision,
even if the old answer was absence. Its change schedules the body. All
scheduled bodies use final inputs. This argument requires deterministic
owners and complete reads, including errors and ambient options. Untracked
inputs invalidate the proof and require a wider check.

## 5. What does linking actually require?

Keep the latest checked source and the last successful publication distinct.
Only a request for executable output starts lowering. A successful check
does not advance a deployment.

| Request | Required work |
| --- | --- |
| Check | Return diagnostics. No MIR, linking or code generation |
| Update a fixed installation | Accumulate changed definitions, changed concrete readers, removals and new demands against that installation. Resolve and verify the affected set as a group |
| Produce a complete portable image | Determine reachability, assign final indices, emit, independently verify and write the requested bytes. Allow whole-program work here |

For a live update, index installed applications by definition. Mark all of
a definition's applications pending when its checked implementation might
change. Include applications with no remaining source caller. A retained
closure may still invoke one.

An installed application is also a reader in the same index. Retain only
its additional concrete reads, such as a method selected for `f<Job>` that
was unknown while checking `f<T>`. Keep those edges tied to the installed
base until successful publication. Replace them on success even for identical
output bytes. A check that changes source reads cannot erase installed reads.

Check compatibility against the exact installed base, including
source obligations erased during lowering. Reject incompatible edits or
require a fresh installation. Verify changed executable inputs and affected
invariants independently. Preserve Host authorization, access, layout,
initializer, generation and resource checks. Publish atomically. Ordinary
calls select the current implementation. Never fold away or inline across
a replaceable call boundary in a way that freezes that selection. Retained
frames, closures and Futures keep selected bodies and environments under
the [reload contract](../spec/module-activation.md#live-installations-and-call-selection).

If `f` changes while `g` is broken, repairing only `g` must still publish
the edit to `f`. Keep pending changes through checks, cancellation and failed
publication. Compare their final values against the base, including reversions.
Clear them only on success. If cancellation can interrupt change recording,
mark the pending set incomplete. A cold analysis alone cannot recover that
history. An incomplete set, lost baseline or changed installation requires
a complete comparison or fresh installation. In the normal case publication
must avoid copying the whole installed directory for a single replacement.

### New process, existing build products

The incremental CLI has no live installation. It must produce the same
complete verified artifact as a cold build, including the same errors on
bad input. Its reuse boundary ends before anything that depends on the
final image layout unless those inputs also match.

1. Establish the source snapshot, resolved dependencies, compiler and
   standard declarations, target, semantic options and Host contracts.
   Include code generation and output options at their consumers. A client
   without a complete edit stream must pay for discovery, additions,
   deletions and content checks. File times alone cannot prove identity.
2. Restore self-consistent declaration inputs and checked body results
   with their read sets. Reconstruct only the state needed for this request.
   Reuse the semantic owner's comparison rules. An absent read set cannot
   certify an unchanged body. Invalidate unverifiable inputs and dependents.
3. Start from current roots and required exports. A reusable code unit owns
   its concrete reads and outgoing references. Follow those references on
   a hit so new and removed demands are reflected in the output. Deduplicate
   recursion by concrete identity. Preserve first-demand order, source origin
   and recursive expansion checks against the current ancestry. If a hit
   cannot reproduce those decisions, reject it before applying any effects.
   On a miss, lower from checked facts,
   verify the generated result and retain only useful reusable output.
   If numeric positions are embedded, rebind against the final assignment
   and recheck affected properties or regenerate. Do not copy old indices
   into a different image. Preserve current debug positions when requested.
4. Assemble the complete reachable program, validate the independent
   executable contract and publish the output atomically. Cache reuse never
   grants verification, authority or reload privileges. Failed writes
   preserve the prior good output and report the requested build as failed.

Local results are disposable. A cache key locates a candidate. Validate
its provenance and inputs before reuse. Unknown provenance, a partial
write, malformed data or competing writers must produce either a complete
matching record or a miss. Publish immutable records before exposing their
index. Isolate concurrent outputs and reject an obsolete base at commit.
An optional cache write failure cannot make valid compilation depend on
the cache. Bound retained data by current products and active readers,
reclaim superseded data, and measure restoration against recomputation.
No build may rely on access to the previous process or change portable
bytecode to carry compiler history.

## Parallel execution

### Shipped worker boundaries

The [project worker contract](../spec/toolchain-tools.md#project-check-workers)
limits a root to 32 workers including the caller, not 32 input files. Without
`-j`, [CLI project builds](../../crates/kagari-cli/src/project.rs) use available
parallelism, falling back to one worker. [Standalone `kg build --aot`](../../crates/kagari-cli/src/args.rs)
defaults to one worker. Ordinary single-file builds reject `-j`. SDK
`check_program` selects one worker.

[Scoped workers](../../crates/kagari-base/src/parallel.rs) have no
global pool. Nested calls and wasm run on the caller. If a helper cannot start,
the remaining workers drain the same queue. Separate invocations do not share
a jobserver. `-j` governs compilation, not concurrent script execution.

| Work today | What stays ordered or private |
| --- | --- |
| [Discovery](../../crates/kagari-package/src/modules.rs) and [physical source preparation](../../crates/kagari-sema/src/db/source_preparation.rs) | The traversal owns membership. Batch workers can prepare pending physical parses and root lowerings. Source-order delivery assigns inline identities and diagnostic ownership. |
| [Project checking](../../crates/kagari-sema/src/db/views/schedule.rs) | Prepare signatures, imports and constants first. Workers take unchecked files, including within a package, not arbitrary expressions or a wave per package SCC. No check reads another staged body. Join and check cancellation before installing results in the view. Diagnostics are data, collected in reachable order. [Presentation limits](../../crates/kagari-sema/src/db/full.rs) do not turn invalid input into a successful check. |
| [Concrete scheduling](../../crates/kagari-compiler/src/source/program/scheduler.rs) | Initial independent complete-application owners can use local planners. Deliver discoveries in order. Inherited recursive scopes across modules, later demands and installed changes require their ordered owner. Do not revive a whole-program instruction or specialization quota. |
| [MIR](../../crates/kagari-mir/src/passes/batch.rs), [emission](../../crates/kagari-compiler/src/bytecode/compact_emit.rs) and [Compact checking](../../crates/kagari-bytecode/src/verify.rs) | Verify originals, transform disjoint functions and reverify. Assign slots and wrapper owners before local emission. Join ranges in order; keep patch first-use references and cross-module validation with the assembler/verifier. |
| [Cranelift object emission](../../crates/kagari-codegen-cranelift/src/object.rs) | Baseline Windows x64 AOT starts from a complete working graph. Workers have private scratch modules. One output module publishes code, symbols and table rows by body index. This does not imply concurrent live JIT publication. |

### Ordered failure and cancellation

`try_for_each_ordered` permits at most one unpublished result per worker
and reuses worker scratch. If task 310 fails before task 2 finishes, it
must **not** signal a first-arrival stop that hides task 2's error. Deliver
results by input index; only a failure at the ordered frontier can stop
publication. Discard partial output, wake waiters and join before propagating
failure or panic. The queue does not poll for its callers: pass the request
token into long work and check at admission and publication boundaries.
External cancellation is not a synthetic error from a later worker.

The [MIR transform queue](../../crates/kagari-mir/src/passes/batch.rs) can
stop **issuing new work** after a failure because all earlier functions
have already been claimed. Those workers finish. The owner takes the least
failing module/function position, not the first report. It verifies the
fully transformed prefix: a verification error in an earlier module takes
precedence over a later module's transform failure. It never verifies a
partially transformed module. Only the queue cursor and active workers need
to keep each borrowed layout index alive.

### Step 20 controls

The [parallel study](../performance/scale/build-memory.md#worker-scheduling-and-memory) includes earlier package
schedulers as controls, not the current file queue. Hold inputs and policy
fixed; compare one, four and default workers on independent modules, one
wide file, cycles, a diamond, skewed suppliers and overlapping requests.
Force a late error to finish first, cancel during preparation, long body work
and just before publication, then retry. Compare selected facts, diagnostic
order and truncation, resource failures, public ABI fingerprints, complete
artifact bytes and generated library images with serial output. Check
source-free load, retained updates, wasm serial behavior and actual native
symbols, manifests and Windows consumer separately.

Record stage wall and CPU times, queue waits, overlap, cancellation-to-join
latency, peak RSS and retained bytes after repeated failures and retirement.
Count shared inputs once, plus live environments, staged products, per-worker
scratch and stacks. A matching artifact or one faster dispatch sample is not
end-to-end acceptance. Measure cold build, restored build and resident edit
separately; an unrun worker or platform matrix remains open.

### Target scheduling model

Minimize elapsed time for a correct revision within the memory budget.
Parallelism applies to the work that survives invalidation. Scheduling
must never turn a leaf edit back into a root traversal. Within a compiler
process, the CLI, Analyzer or embedding Host divides its worker allowance
among the requests it controls, including active callers.
For identical semantic inputs in the same view, assign each ready module
once and reuse its result across requests. Cancelling one reader must
allow the others to finish or retry. Preserve explicit Host limits and
the serial path for one task, nested batches and single-worker
requests. One writer owns publication. It need not perform all computation.

Every parallel operation follows the same sequence.

1. The owner prepares immutable prerequisites and exclusive destinations
   for ready work in the existing semantic order. Context identity, ID
   assignment and which error wins never depend on thread arrival.
2. Workers claim independent inputs or borrow disjoint mutable owners.
   Local work can discover new demands. Workers never wait for a child
   they submit to the same limited group. Return demands to their owner.
3. The owner accepts results in canonical order, folds new demands into
   the existing queue and releases scratch. Keep the first failing result
   in that order. Cancellation or panic wakes waiters, joins workers and
   prevents partial publication. Superseded results cannot update caches
   as the current revision.

| Independent work | Ordered responsibility |
| --- | --- |
| Parse selected source files and lower syntax using assigned identities | Resolve membership, inline identity and import conflicts |
| Resolve independent declaration regions and check ready files | Complete cycles, lookup coverage, coherence and final diagnostics |
| Lower active modules with independent planners and recursion scopes | Preserve shared admission order, route each new concrete demand once and close the batch |
| Verify original full-image modules, run independent function passes and verify results | Check pre-pass commitments before transformation and final cross-module contracts after it. Keep patch-specific inputs and per-module failure order |
| Emit independent module bodies using fixed global references and local tables | Select unique wrappers, bind final offsets, compose and verify complete output |
| Check independent executable facts with per-body budgets | Apply global metadata decisions, reject malformed input and publish atomically |

In a large build, reserve parallel work for independent owners with measurable
cost. In a resident edit, prioritize the requested result and cancel obsolete
work. A single body may occupy one core. A cold check, a primed build and
an edit during background checks are distinct latency and memory cases.
Require identical semantics at all worker counts. Apply the
[operating targets](../implementation-roadmap.md#proposed-operating-targets)
to the declared default configuration. Serial output provides the correctness control.
See the [owner-specific parallel plan](../implementation-roadmap.md#parallel-execution-across-the-pipeline)
for feasibility checks, worker policy and the order of experiments.

### Work and space bounds

For a supplied edit, pay for the changed files, affected declaration region,
lookups and readers visited, new diagnostics and requested output. A new
process additionally pays for discovery, validation of restored state and
complete output. An exported layout or blanket impl can legitimately reach
the whole program. In that case use the ordinary full operation when it
is cheaper. A precise budget cannot be inferred from line count alone.

Limit concurrent work at the owner of scratch storage. Share immutable
inputs and use bounded worker queues. Release superseded syntax, solver
scratch and lowered bodies after the last reader. Retain errors, read sets
and installed obligations for their stated lifetimes. Under memory pressure
discard recomputable results together with their reuse eligibility. Preserve
checked arithmetic, resource failures, cancellation and explicit Host limits.
Check that memory stabilizes across repeated edits, cancellation and failed
publication after retained executions drain.

## How to challenge this model

Use a fresh compilation of each identical source revision as an oracle
independent of incremental state. Compare canonical bindings, selected
methods, diagnostics and ranges, success and executable behavior.
Compare patch decisions and retained execution against an independent
replay from the same installed base. A
clean executable alone cannot test retained frames. Exercise each example
above, plus deletion and reinsertion, batched changes, cancellation, a bad
revision followed by a repair, and edits that change a dependency without
changing the result.

For one body edit, expect work proportional to the edited file, checking
that body with its lookups, replacing its edges and refreshing affected
diagnostics. A patch additionally pays for affected applications and their
validation. Store current source, declarations, necessary results, distinct
read edges and live obligations. Do not accumulate past analysis revisions.
Count peak overlap of old and new declaration sets during replacement.

Compare the same private field edit in one large package and in a leaf
with unchanged suppliers. Count re-resolved supplier headers and check
descendant access and layout changes. Add a concrete impl to a common trait,
then a blanket impl. Count readers scheduled by each bucket separately from
other invalidations. Check the first member of an empty bucket and a change
of receiver head. Compare moved diagnostic labels and fixes after inserting
newlines and multibyte characters, including edits inside their anchor.

Grow unrelated modules with the edited file fixed, then independently grow
the file, a heavily used trait and the number of installed generic instances.
Measure first correct diagnostic, confirmed clean completion, patch adoption
and complete output separately, cold and warm. Count visited headers, checked
bodies, lookups, edges, emitted instances, copied bytes and peak memory.
Look for hidden global costs in scheduling, clearing tables, copying snapshots,
diagnostic aggregation and publication. A body-only edit should visit zero
unrelated bodies and perform no global header pass. A local declaration
edit must avoid a package-wide pass when its dependency region is bounded.
For a genuinely broad edit compare the same final input with a cold build.
Test restoration after deletion, partial writes, option changes and changed
index assignments. In verification runs recompute selected hits independently,
compare canonical outputs and fingerprints and check projected diagnostics.
Do not silently reuse an old error after adding a previously absent impl.
These are predictions to test.

## What this design leaves out

- **Omit by construction.** No per-expression graph, global work queue reset,
  independent editor checker, persisted query history or second linker.
- **Requires consumer agreement.** Local work depends on complete edit
  delivery, shared semantic reads, revision-specific completion and an
  installation capable of verifying and adopting a delta. Until a consumer
  can establish these conditions, use the corresponding full operation.
- **Keep independent checks.** External bytecode, Host authority, live
  compatibility, resource limits and dynamic execution checks retain their
  own boundaries. Source success cannot stand in for any of them.

## Design cross-checks

[Go 1.25.5 build IDs](https://github.com/golang/go/blob/go1.25.5/src/cmd/go/internal/work/buildid.go#L26-L68)
separate the inputs to a build action from the contents it produces.
Here that distinction lets a rebuilt declaration stop at equal observable
facts. A Go build ID cannot represent Kagari's semantic reads or authorize
a live publication.

[Rust 1.85 trait lookup](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L136-L168)
groups candidates by simplified receiver type and includes blanket impls.
This design also uses the groups as observable inputs for invalidation.
Only measurement can establish their cost for this workload.

[Swift 6.0 dependency analysis](https://github.com/swiftlang/swift/blob/swift-6.0-RELEASE/docs/DependencyAnalysis.md)
records lookup dependencies including member sets. Use that coverage rule,
keeping consumers at body granularity inside one session. Swift's driver
and per-file dependency format are outside this design.
[Rust 1.85 dependency graph](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/dep_graph/graph.rs)
and the [red-green explanation](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
motivate stopping propagation at equal results. Comparing resolved declarations
in memory avoids needing a persisted query graph, cross-process fingerprints
or replay of individual queries. Neither comparison establishes performance.
