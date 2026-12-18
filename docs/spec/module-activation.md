# Module loading and activation

The [Runtime model](../architecture/runtime.md) and
[reload walkthrough](../architecture/runtime/reload.md) describe the implemented
immutable products, Runtime-owned current state and prepared final call bindings.

Import resolution is a compile-time and link-time operation. It does not execute script code. Cyclic imports are allowed when their declarations and linked contracts are valid.

An `Engine` links the complete verified executable closure against its sealed
providers before returning a `Program`. `Program::runtime` creates independent
actors, and `Program::into_shared` provisions a live installation whose actors
observe compatible publication. Each actor owns its heap, Host capabilities,
static cells, tasks and limits. Import resolution performs no initialization.

## Reload scope

**Decision for live installations.** The installation fixes the official
Core, Alloc and Std definitions and implementations, Rust Native providers,
Host registrations and Rust layouts. Upgrading this infrastructure requires
a new installation. Host state can still change and capabilities can expire.
Every other script package, including third-party dependencies and shared
business libraries, follows the same compatible publication rules. There is
no package annotation, manifest switch or per-dependency opt-out.

This boundary applies to source, package graphs, applications and native
successors. Interpreter and JIT actors follow their installation. Static AOT
rejects all successors. Reloadable AOT uses the same boundary subject to
[entry requirements](aot.md#build-load-and-publication). Execution tier,
fallback and the availability of source files do not change eligibility.

An update may demand a new application of a fixed generic, such as
`Vec<NewPlayer>`, without changing its definition. Preserve previously
required applications. A fixed generic can still invoke replaceable user
code. In `players.iter().for_each(action)`, a closure created as `action`
before publication keeps its body and captures. After adoption its ordinary
`damage()` call selects the new business implementation.

**Enforcement status.** Source edits exclude packaged foundation
documents. Complete Compact replacements must preserve the verified
executable bodies of previously installed library applications. A new
checked application joins this set on publication. The comparison uses
normalized instructions and can reject a different lowering of the same
source. A first application has no prior body to compare. Code generation
still needs [independent proof](../native-execution-architecture-design.md#fixed-infrastructure-across-updates)
of any specific implementation or transitive assumption it uses.

## Live installations and call selection

One linked program establishes the installation identity. `SharedProgram`
publishes an `Update` while preserving that identity. Typed binding records the
checked declaration and can be used by sibling actors of the same installation.
A nominal value, root, continuation or external Host capability also requires its
own actor and generation checks. Equal names and identical executable bytes give
an independently linked program a separate identity domain.

The installation fixes its [integer overflow policy](value-semantics.md#explicit-integer-arithmetic).
Source edits inherit it. Preparing an update with another policy fails
before publication even if the declarations and initializer recipes agree.
The current image, typed handles, statics and replay inputs remain usable.
Changing policy requires a new installation.

Ordinary direct, recursive, fixed-slot interface and native-callback calls
select the current implementation of their already checked declaration/application.
Typed function handles and named function values
select current bodies. Public path lookup happens at
binding: changing an alias does not retarget a retained binding to another declaration.
Implementation selection does not repeat trait inference or erase lexical type,
receiver, argument, result or host-borrow checks.

For [standard Core Option and Result `?`](builtins.md#propagation-protocols),
the variant test, projection and early return belong to the caller. There is
no `branch` or `from_residual` call to retarget on reload. If a resumed v1 body
must convert `Err(e)` after publication of v2, it calls the current implementation
of the already checked `From` once. `Ok` and identity conversions make no such
call. Custom `Try` implementations, custom return types accepting Core residuals
and explicit protocol calls retain ordinary call selection.

Created closures, cold Futures, admitted frames and admitted queued invocations
retain their selected body/provider and matching type environment. An old resumed
body's ordinary inner calls still use current implementations. For example, if a
parked v1 Future resumes after v2 changes `helper`, it continues its v1 resume body
but an ordinary `helper()` call enters v2. A named function value saved before the
publication also enters current code when called; it is not a closure snapshot.
Old executable payloads remain while exact computation, explicit executable owners
or retained layout/native evidence need them, not merely because source diagnostics
or a named binding survive. [Type-only retention separation](../review.md#r13--type-and-layout-provenance-retains-retired-code)
remains deferred; releasing final actual owners is not proof that R13 is implemented.

## Compatible declaration changes

The following changes apply to [reloadable script packages](#reload-scope).
Compatibility preserves every existing named declaration contract, including private,
unused and generic declarations, while admitting checked additions. It is not whole
artifact equality, public ABI equality alone or a test of currently live values.
"Existing" includes declarations introduced by any earlier successful publication.

| Change | Compatible publication |
| --- | --- |
| Existing function or method body, including Hash/Eq and ordinary initializer helpers | Allowed after checking and retained-demand coverage |
| New free function, inherent method, module, struct, enum or trait | Allowed when old contracts and public namespaces remain valid |
| Trait implementation for a newly introduced outer nominal type, including `New<T>` | Allowed with normal coherence and checked implementation evidence |
| New trait implementation for an existing type, including a newly added trait | Rejected; primitive, tuple and blanket extensions are not loopholes |
| Delete, rename or change visibility/access of an existing declaration | Rejected |
| Existing parameters/receiver, result, generic parameters/bounds or sync/async mode | Frozen |
| Existing struct fields/types/writeability or enum variants/payloads | Frozen, including layout additions |
| Existing trait members, parents or associated-type requirements | Frozen |
| Existing implementation receiver, trait, associated outputs or dispatch relationship | Frozen; method bodies may change |
| Existing named constant value/type | Frozen |
| New module or [function-local static](modules.md#function-local-statics) | Allowed with a new checked cell and lazy recipe per actor |
| Existing static's direct initializer expression and checked direct bindings | Frozen, ignoring trivia, independently of initialization state; ordinary called helpers may change |
| Existing public function alias | May retarget under the separate public-namespace contract; retained bindings keep their declaration |

For example, a batch may add `FixedDamageRule` implementing an existing `DamageRule`
trait. Business code may then construct it and insert it into an existing collection
of `DamageRule` through normal type/ownership checks; publication does not mutate the
collection. Existing elements retain their concrete types and implementation
relationships, while subsequent method calls select current bodies. Once published,
`FixedDamageRule` is an existing type: a later batch cannot extend its trait
relationships or fields. No automatic interface upgrade or object migration occurs.

Declaration correspondence uses checked package/module/authored-owner identity, not
source order, numeric executable slots or same-shaped signatures. Semantic impl
headers and binder correspondence preserve method ownership across placement changes.
Named block-local functions are declarations, unlike generated closures/resume bodies.
Ambiguous same-name locals require unchanged enclosing text and indexed executable
evidence; they are not paired by occurrence or signature when the owner changes.
Ordinary local variables, temporaries and generated capture layouts may change with
new bodies; already retained computations keep their matching old body/layout.
Native registrations and host passing/storage contracts remain checked; compatible
script publication does not replace arbitrary Rust code.

## Public namespace continuity

Compatible publication preserves each previously public canonical namespace as a
reachable query start, including namespaces retained through an earlier alias.
Equivalent root path spellings alone do not justify removing a namespace held by
a retained public selection. Explicit snapshots retain immutable publication metadata.
Every query captures one latest publication; declaration
lookup and executable-target lookup cannot mix publications. Failed publication
leaves the same handles observing the old contents; success exposes additions
without reacquisition.

Existing public paths and signatures, nominal type applications and the separate
root `main` contract remain checked. Bounded cyclic-graph comparison permits
compatible additions and equivalent graph shapes, not removed/private paths.
A function alias may retarget to another public declaration with the same checked
signature: fresh binding chooses the new declaration, while retained bindings call
the original declaration's current implementation. Type aliases instead preserve
normalized nominal target and arguments; another same-shaped type is not equivalent.
[Artifact type exports](artifacts.md#public-type-exports) owns that comparison's
portable evidence. Frozen declarations and direct static-initializer bindings remain
additional requirements, not exceptions to be bypassed through aliases.

Type identities and trait implementation relationships are fixed within an
installation; that does not freeze method bodies. Independently loaded copies do
not share script nominal or trait authority merely because names/layouts match.
Shared native-trait authority requires actual installed native imports, not a
reference or an empty same-name provider. Dependency-only private-type evidence
can prove layout/bound validity but grants no public name or private-member access.

## Publication boundary

Preparation captures the expected live publication and independently verifies and
links the candidate against its providers, compatible declarations and retained
demands. `SharedProgram::publish` serializes the single publication, rechecks the
expected base and atomically installs the candidate. A stale or cancelled
preparation leaves the current code unchanged. Preparation and publication are
metadata operations and execute no candidate entries, initializers, callbacks or
Host mutations. A running or parked activation retains its selected body; its next
ordinary call can observe the new publication.

One publication covers one complete installation, including affected imported
modules. It is not a global update of every installation using a package. Code
atomicity is not a business-state transaction: an operation can call a helper,
suspend, then call its new body after publication. If unchanged storage acquires a
new business meaning, the host owns any necessary admission/routing coordination.
Ordinary compatible body fixes do not require all parked work to drain, and
publication does not cancel tasks or roll back completed script/external effects.

Native declarations, explicit impls, external schemas and local projector/storage
capabilities remain part of that checked dependency contract. Reload does not
redirect an existing method or field descriptor to a different Rust layout.
Pinned code still validates receiver liveness. A revoked Host capability remains
invalid after publication, and retaining a code generation does not by itself
retain an Opaque receiver or extend a Host execution scope.

## Lazy static activation

Each [static declaration](modules.md#persistent-module-statics) has one checked
cell with explicit `Uninitialized`, `Initializing`, `Ready` or `Failed` state.
`Unit` is a valid value, never an initialization sentinel. Loading, imports,
publication and diagnostic inspection do not force a cell.

The initializer recipe is fixed to the generation that introduced the cell.
Its hidden synchronous, zero-argument function returns the declared semantic type
and retains that generation's recipe body, not an old transitive call graph.
For example, if A introduces an unread `COUNT = make_count()`, B may change the
body of `make_count` while preserving the direct expression and its checked binding.
A first read after B publishes enters A's recipe, whose ordinary call selects B's
`make_count`. Once Ready, old and new generations observe and update the same cell;
publishing B neither reruns the recipe nor resets it. Failed cells remain Failed;
changing a helper does not retry a failed initializer.

The first executing access admits an initializer frame in its caller's execution.
It uses the exact recipe from the generation that introduced the cell. Completion validates and commits the result before retrying
the accessing instruction; already evaluated arguments, indexes and RHS values
are not evaluated again. A store cannot substitute its operand for the
initializer's result or rebind a `val`: a cold access must complete the recipe
first. The compiler ensures a static root before evaluating an assignment RHS;
[assignment ordering](value-semantics.md#evaluation-and-assignment) defines the
separate root-capture and projection-commit rules.

Initializer functions are not ordinary callable entries, even in source-free
artifacts. Only internal initializer admission may enter them. Initialization
shares cancellation, execution storage, roots, observers and synchronous reentry with
the caller; it does not create a nested interpreter or independent root session.
[Failure semantics](failure-semantics.md#static-initialization-failures) defines
cycle poisoning and cleanup. [Runtime ownership](runtime.md#persistent-static-cells)
defines the cell/value/recipe graph and non-forcing inspection.

## Static publication compatibility

Staging builds a per-generation binding plan: existing declarations share their
installation cells, while additions remain private until commit. No initializer
runs during staging or commit. Commit rechecks the expected base and publication
authority and publishes atomically without callbacks. Dropping a candidate or
rejecting a stale or invalid publication does not change existing cell states,
values, or active bindings. A candidate carries its originating shared installation and expected base.

| Change | Compatible publication |
| --- | --- |
| Add a static in an existing module | Allowed after full checking; initially Uninitialized |
| Change an existing direct initializer expression or its checked direct bindings | Rejected; trivia is ignored and the original recipe remains fixed |
| Change an ordinary helper called by an initializer | Allowed after normal checking; calls select its current implementation |
| Reorder declarations without changing contracts or direct initializer meaning | Allowed after full checking |
| Delete, rename or move an existing static | Rejected |
| Change an existing static's type, mutability or visibility | Rejected, including private statics |
| Change a relevant applied type/layout, native or interface contract | Rejected |
| Add/reorder unrelated generic specializations | Not a change to the existing static's applied schema |

Compatibility follows the declared applied type's recursive schema closure, not
just currently stored values or the inventory of every specialization of a nominal
type. `None` and empty collections do not excuse a changed declared contract.
Existing declaration, public path, callable, type and implementation contracts
remain frozen. Additions, including modules, must satisfy complete candidate checking,
retained application demands and local initializer comparison. Code rollback is another
checked publication, not state rollback: it cannot remove an introduced static.

## Local initializer comparison and body provenance

Compatibility compares each existing static's direct initializer expression and
checked direct bindings, not the transitive implementation of its callees. Non-trivia
tokens remain equal even if different expressions would optimize to the same result;
comments and formatting may change. Changing an import or alias so that the same
expression binds to a different declaration is incompatible. The rule applies to
cold, Ready and Failed cells alike, independently of live heap values.

Explicit authored body provenance identifies the initializer's own executable
recipe and lexically owned generated bodies, such as a closure written directly
in the initializer. These local bodies and their checked call/type facts remain
part of comparison. An ordinary named helper and generated bodies owned by that
helper are not part of the initializer merely because it calls them. There is no
Hash/Eq protected-root graph, transitive body freeze or installation-wide `Unknown`
freeze. Dynamic/interface/native calls do not expand local initializer ownership.

Frozen declarations, signatures, types, layouts and trait relationships remain
mandatory. MIR/bytecode validation independently reconciles explicit authored
provenance, preoptimization call requirements, surviving executable instructions
and checked selections with the executable inventory. Only an initializer and
its lexically owned children also carry a full preoptimization instruction
record for comparison. Missing or forged evidence is
not accepted as an empty record. Source-free evidence declares compiler facts,
not authenticated original source; removing transitive protection does not remove
executable verification or [retained-demand coverage](#retained-demand-coverage-and-bounds).

Hash/Eq bodies and their ordinary helpers follow normal compatible body updates.
Users must preserve stable key hashing/equality while keys remain stored. Publication
neither rehashes a table nor pins old protocol execution to preserve lookup results.
Engine memory, GC and host-borrow safety remain enforced, but successful lookup is
not guaranteed after the user breaks the key contract. See
[stored key protocols](collection-access.md#stored-key-protocols-across-reload).
Failure to admit a candidate leaves the old publication and statics unchanged;
publication never implicitly migrates state.

## Retained-demand coverage and bounds

The installation retains a deduplicated, monotonic union of concrete
obligations. Each publication contributes every named application and checked
selection, plus the outgoing obligations of every body, including generated
children, callbacks and initializer recipes. Local body references must resolve
in their own candidate. The installation can discard their edges after
validation because the exact old code stays with its execution owners.
Unknown reentry cannot drop a published target. A change in call order or
multiplicity alone adds no historical obligations.

Staging checks the union against the complete candidate, including all
admissible method targets and importer-specific Native witnesses. Rejection
leaves the committed set untouched. An old task can still call a generic
application no longer reachable from new source. That application must resolve
to the current implementation. The retained set owns no executable leases.

Compiler preparation closes concrete function, interface, construction and
layout demands with checked type and selection evidence. Dynamic receiver coverage includes
admissible new implementations for new types without changing old relationships.
Prepared/source-free reload rejects missing current coverage rather than substituting
an old specialization, inferring types or compiling source in Runtime. Candidate
claims do not replace the installation's own history or executable verification.
For example, a retained generic caller can still require a checked interface
construction after a newer `pull` uses only direct calls. Staging against
the installed demands can preserve that table independently of the new
function bodies. A replacement built in isolation must supply the same
coverage to be admitted.
Cross-function optimization must not fold, inline or remove a replaceable call in a
way that hides its required current-version selection from retained callers.

Shared hard admission limits are 64 MiB of canonical records, 1,000,000 records/edges
and fixed-point work visits, 65,536 body applications and 4,096 entries per nested
list, with existing type depth/transform limits. Ordered MIR frame records
and the full initializer input table use aggregate limits. Individual
instruction operands and nested facts remain bounded. A MIR
`MakeInterface` record identifies its input, output and typed construction
requirement by call index. The typed record carries the selected table,
applied arguments, operations and nested witnesses. It counts against the
same record, byte, depth and traversal limits as other typed requirements.
An opaque byte operand has one record and no edges. Its full encoded length
counts against the byte budget and remains subject to the nested length cap. Requests may tighten the
admission bounds. Traversal observes cancellation and rejects overflow or
exhaustion; it never truncates history or evidence to admit a publication. Retirement releases the summary; there
is no claim of precise liveness pruning or an unlimited number of updates. The
contract owner is [updates](../../crates/kagari-exec/src/updates.rs), shared by
compiler, verifier and runtime rather than independently reimplemented solvers.

## Async activation

The implemented [async executable contracts](execution.md#structured-two-input-composition)
define the checked handoff.

Cold Futures and waiting executions retain their original body, types and native
provider contracts across compatible publication; ordinary calls made by those
bodies select current implementations. Publication preserves parked computations
and does not migrate actor state.

While any static initializer is active in a session, cold Future creation (script
or native), spawn, creation of an async scope and await are rejected before their
effects or parking. Indirect calls and synchronous host reentry inherit this
marker. An initializer cannot suspend; owned execution slicing continues to a
valid parking boundary rather than stranding an Initializing cell. Cooperative
cancellation remains active.

An async closure may itself be a stored value: storing the closure is not creating
its Future. During ordinary execution, Future/Task handles may be stored under
normal durable-storage and scope rules, for example in an initialized `Option`.
A static does not extend a scope, revive a cancelled task, permit consuming a
Future twice, or rebind its body/provider generation.
