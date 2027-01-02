# Module loading and activation

The [Runtime model](../architecture/runtime.md) and
[reload walkthrough](../architecture/runtime/reload.md) describe the implemented
immutable products, Runtime-owned current state and prepared final call bindings.

Import resolution is a compile-time and link-time operation. It does not execute script code. Cyclic imports are allowed when their declarations and linked contracts are valid.

An `Engine` links the complete verified executable closure against its sealed
providers. The [SDK `Program`](embedding-api.md#installed-programs-and-public-paths)
creates independent actors. Each actor owns its heap, Host capabilities,
static cells, tasks and limits. Import resolution performs no initialization.

## Reload scope

**Decision for live installations.** The installation fixes the official
Core, Alloc and Std definitions and implementations, Rust Native providers,
Host registrations and Rust layouts. Upgrading this infrastructure requires
a new installation. Host state can still change and capabilities can expire.
Every other script package, including third-party dependencies and shared
business libraries, follows the same compatible publication rules by default.
An offline host may narrow [Reloadable AOT](aot.md#supported-deployment)
to an explicit package allowlist for that installation. A sealed dependency
cannot be patched. Its callbacks into mutable packages still select current code.

This boundary applies to source, package graphs, applications and native
successors. Live interpreter and JIT actors follow their installation. Static AOT
rejects all successors. Reloadable AOT uses the same boundary subject to
[entry requirements](aot.md#build-load-and-publication). Execution tier,
fallback and the availability of source files do not change eligibility.

An update may demand a new application of a fixed generic, such as
`Vec<NewPlayer>`, without changing its definition. Preserve previously
required applications. A fixed generic can still invoke replaceable user
code. In `players.iter().for_each(action)`, a closure created as `action`
before publication keeps its body and captures. After adoption its ordinary
`damage()` call selects the new business implementation.

Source edits exclude packaged foundation documents. A standalone patch
cannot write these modules. A checked compiler can supply the first
realization of a fixed generic against the installed foundation. Once
admitted that application is also fixed. Optimizations still require
[proof of the implementation and its transitive assumptions](jit.md#code-lifetime-and-reload).

## Live installations and call selection

One linked program establishes the installation identity. Publication through
any clone of `Program` preserves that identity. An ordinary actor follows
committed changes at outer entry. A fixed actor pins the committed image at
creation. In the rules below, current code means the actor's adopted image.
A typed binding records a checked declaration. Sibling actors of the same
installation can use it.
A nominal value, root, continuation or external Host capability also requires its
own actor and generation checks. Equal names and identical executable bytes give
an independently linked program a separate identity domain.

Each prepared update belongs to one exact committed predecessor. Publication
consumes it once. Two candidates prepared from the same predecessor can
propose the same epoch, but only one can commit. A rejected candidate
confers no authority to use a new slot introduced by the winner. These
rules apply equally to interpreted execution of stripped Compact.

The installation fixes its [integer overflow policy](value-semantics.md#explicit-integer-arithmetic).
Source edits inherit it. Preparing an update with another policy fails
before publication even if the declarations and initializer recipes agree.
The current image, typed handles, statics and replay inputs remain usable.
Changing policy requires a new installation.

Ordinary direct, recursive, fixed-slot interface and native-callback calls
select the current implementation of their already checked declaration/application.
Each live named application has a stable slot. A compatible replacement
reuses its slot independently of its position in the successor's body table.
The linker checks the actual width of each prepared operand. An instruction
with a narrow operand places no count limit on unrelated bodies.
Typed function handles and named function values
select current bodies. Public path lookup happens at
binding. A retained binding never changes declaration; the [public path
rule](#public-namespace-continuity) rejects redirecting an installed alias.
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

## Incremental publication contract

A [patch](bytecode/patches.md) can replace ordinary script applications and
append definitions **inside existing script modules**. Omission preserves
the installed binding. Fix the entry, overflow policy, package graph,
suppliers, Host authorizations and infrastructure at install. Keep the
identity, access, receiver, arguments, result, calling convention and
caller-required effects of every published application, including private
ones. Preserve nominal layouts, field rights, tags, type arguments, public
constants, existing trait relationships, parent mappings and associated
outputs. Resolve additions as a group before making any of them visible.

| Edit | Decision and observable consequence |
| --- | --- |
| Replace an async function and change its suspension points | Admit a checked family. A parked frame resumes at its original PC with its old roots. Fresh invocation uses the new family. |
| Add a private `ArmorRule` struct and its implementation of installed `DamageRule` | Admit a coherent, complete set of applied rows and methods. An old interface consumer can use the new value. No collection is repopulated. |
| Add a blanket implementation or extend an old outer type by instantiating it with `ArmorRule` | Reject a new relationship on an installed definition. A new application of an unchanged relationship needs [independent authority](bytecode/patches.md#authority). |
| Change `process<T: Display>` to require `Debug` | Reject a change of the installed source contract even if the current applications satisfy both bounds. Unpublished source still undergoes ordinary semantic checking. |
| Add a new module or trait declaration, move a published local function, or change a provider | Require fresh installation. Reordering and trivia preserve an unambiguous lexical declaration key. |

Source editing checks touched declarations against their installed binders,
bounds, implementation relationships and direct initializer commitments,
including resolved references erased by optimization. Removing a published
declaration from an edited source owner is an explicit deletion. Sema checks
the consequences of additions on dependent lookups, including ambiguity and
coherence. Compact checks concrete keys, rows and executable obligations.
A stripped patch cannot assert a source proof, authorize itself to add a
provider or change old contracts by supplying a new declaration with the
same spelling. Both routes must pass the same final executable checks.

### Selected code and adoption

The installation owns stable named slots and their introduction identities.
Each immutable publication selects an exact code unit and local entry for
each visible slot. An ordinary entry uses the actor's adopted generation,
even when two publications share the same unit. A generated closure,
Future, admitted invocation, parked frame or initializing cell keeps its
selected unit, local entry, generation and required environments. A child
created by a resumed frame uses the frame's family. Neither a local number
alone nor a function address can identify a capture layout or a GC map.
Recursion through a named slot selects again. Allocations use the execution
generation, including on native paths. Retaining an object keeps the
necessary layout and provenance without retaining its creator's code.

Pin the exact live installation and revision before preparation. Check the
[portable predecessor](artifacts.md#patch-predecessors) independently.
At commit recheck the pinned base, authority and cancellation. Install
bindings, new contracts, names, static slots, eligible native view and SDK
baseline action as one revision, then make the revision visible. Run no
script or Host callbacks. A stale or rejected draft consumes no live slots
and exposes no additions. Cancellation after commit cannot undo publication.

An actor captures a coherent root on outer entry or scheduler drive.
Synchronous reentry uses that selection throughout the turn. Another actor
can already be using a later revision. On resumption the old frame uses its
own maps and code, while its ordinary calls use the newly adopted slots.
For example, an admitted `10 + helper()` completes with 42 after resumption
if the new helper returns 32. Replacing the containing function with
`return 100` affects new invocations only. No completed effect is replayed.

## Compatible declaration changes

An installed struct declaration fixes its category across every
application. A change of only `value` invalidates dependent source
checks, including identity operators, and is incompatible with live
publication. A new application must agree even without a reference to
an older application. A body-only method edit preserves layout and
existing snapshots under the ordinary call selection rules.

For [reloadable script packages](#reload-scope)
allow body fixes and compatible additions. Preserve the concrete contracts
introduced by all successful publications of this installation. Compare
resolved identities, independent of table order and instruction positions.
This includes private named applications even if no current source calls
them. Never scan the heap or infer that an old caller is dead to admit
a deletion. An incompatible change requires a new installation.

An edit of `process<T>` must update an earlier `process<Player>` even
if the last source call disappeared. A parked Future can resume and call
the new implementation. An independent patch that omits this key leaves
the application unchanged. A source-only declaration has no independent
binary identity until realization. Preserving installed source headers
allows the compiler to reuse checked dependents and their selections.

Named block-local functions with published applications have stable keys.
Generated closures, resume bodies, helpers and capture layouts belong to
their selected image. They can change or disappear from the next image
while admitted computations retain the old state. Check their outgoing
obligations. Initializer-owned children and fixed infrastructure have
fixed definitions. Native registrations and Host passing and storage
contracts remain installation-owned.

## Public namespace continuity

Source reload preserves public unit constructor paths and their nominal targets,
including re-exports. Changing `pub struct Token;` to `pub struct Token {}`
removes a Value path and is incompatible. The reverse can add a binding after
checking conflicts, readers and static commitments. Private form changes need
those checks too. Form alone is not a layout change; changing the `value`
category remains incompatible. Constructor bindings are not executable exports
and impose no additional requirements on independent bytecode.

**Patch rule.** Keep every installed path bound to its original resolved
target. If `hit` aliases `damage`, adding a second alias is allowed.
Reject a patch redirecting `hit` to an identically typed `heal`. Fresh and
retained bindings still select `damage`. Replacing its body updates both.

Compatible publication preserves each previously public canonical namespace as a
reachable query start, including namespaces retained through an earlier alias.
Equivalent root path spellings alone do not justify removing a namespace held by
a retained public selection. Explicit snapshots retain immutable publication metadata.
Every query captures one latest publication; declaration
lookup and executable-target lookup cannot mix publications. Failed publication
leaves the same handles observing the old contents; success exposes additions
without reacquisition.

Existing public paths and signatures, nominal type applications and the separate
root `main` contract remain checked. Type aliases preserve the
normalized nominal target and arguments. Another same-shaped type is
insufficient. [Artifact type exports](artifacts.md#public-type-exports)
define the portable evidence.

Existing concrete type identities and dispatch relationships stay fixed
within an installation. Their method bodies can change. Independently loaded copies do
not share script nominal or trait authority merely because names/layouts match.
Shared native-trait authority requires actual installed native imports, not a
reference or an empty same-name provider. Dependency-only private-type evidence
can prove layout/bound validity but grants no public name or private-member access.

### Independent scripts

[Temporary scripts](../architecture.md#temporary-scripts-on-an-actor)
are a deferred linking feature. An independently bound script and the
game would remain separate update units. The script uses the selected
game's already published public contracts and the same actor's game
objects and cells. Script declarations never enter game coverage.
A retained script callback keeps its code and ordinary calls into the
game follow actor adoption. Publication cannot reclaim reachable script
state or undo completed repairs.

## Publication boundary

Preparation captures the expected live publication and verifies changed
bindings and additions against installed contracts and providers.
A compatibility failure rejects the update before any execution
can depend on it. Keep the current image, handles, cells and source baseline intact.
`Program::publish` serializes the single publication, rechecks the
expected base and atomically installs the candidate. A stale or cancelled
preparation leaves the current code unchanged. Preparation and publication are
metadata operations and execute no candidate entries, initializers, callbacks or
Host mutations. Synchronous reentry uses the same view as the outer turn.
A parked activation retains its selected body. After a live actor adopts a
change on a subsequent drive, ordinary calls from that body see the new code.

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

**Patch rule.** Each installed slot permanently owns its original recipe
family, introduction generation, resolved direct bindings and fault origin.
Only new slots carry recipes. An additional concrete application of the
same named owner may gain access to its local cell under the
[grant rule](bytecode/patches.md#authority). Preserve all old grants.
Check each generated child in its exact lexical family. If `next<i32>`
increments its local counter from zero to one, a newly admitted
`next<bool>` increments the same cell to two. A fresh actor starts at
one. A sibling claiming that name cannot acquire the grant.

Each adopted root exposes a prefix of the append-only static directory.
On first entry and after skipped revisions reserve the missing suffix of
both actor cells and GC roots before changing either length or the selected
view. On failure preserve all three and permit retry before effects. If B
adds a cold cell and C replaces its ordinary helper, an actor going from A
to C and an actor created at C both enter B's original recipe and call C's
helper. Preserve Ready and Failed states, cycle handling, cancellation and
[admission failure semantics](failure-semantics.md#static-initialization-failures).

Staging shares existing descriptors and keeps additions private until
commit. No initializer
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
Preserve published concrete contracts and public paths. Additions must
pass candidate checks, retained application coverage and local initializer
comparison. Publishing earlier code is another checked update. It cannot
remove a static introduced since that code was built.

Access includes module versus local scope and the set of permitted
published body identities for a local cell. Reordering the list or
renumbering functions preserves access. Granting a sibling named
function access to an existing local cell changes its contract.
Image-local closure, resume and helper bodies are checked against
their own image's grants under [M4](bytecode/records.md#4-program-and-module-records).
They need not survive publication.

## Local initializer comparison and body provenance

A patch cannot
resubmit an existing recipe. The source editor still checks direct
commitments when the source owner changes.

Compatibility compares each existing static's direct initializer expression and
checked direct bindings, not the transitive implementation of its callees. Non-trivia
tokens remain equal even if different expressions would optimize to the same result;
comments and formatting may change. Changing an import or alias so that the same
expression binds to a different declaration is incompatible. The rule applies to
cold, Ready and Failed cells alike, independently of live heap values.

The [publication contract](bytecode/encoding.md#reload-contract) is
optional for a fresh load. Missing or unusable contents disable
publication. Invalid framing rejects the file. An independent change
uses the [patch format](bytecode/patches.md) and names the exact base.

Each defining cell needs its own nonempty direct commitment and resolved
bindings, including uses eliminated during compilation. A private constant
used by that initializer can therefore affect compatibility. The reader
derives the initializer's executable recipe, lexical children such as a
closure written in the initializer, and invoked protocol helpers from
the final instructions. Changing an ordinary named callee or its children
does not change this recipe. Dynamic, interface and Native calls do not
extend lexical ownership. No prior MIR listing, historical body graph or
inventory of unused declarations is needed for this comparison.
Commitments do not authenticate source or replace independent executable
verification and [retained-demand coverage](#retained-demand-coverage-and-bounds).

Hash/Eq bodies and their ordinary helpers follow normal compatible body updates.
Users must preserve stable key hashing/equality while keys remain stored. Publication
neither rehashes a table nor pins old protocol execution to preserve lookup results.
Engine memory, GC and host-borrow safety remain enforced, but successful lookup is
not guaranteed after the user breaks the key contract. See
[stored key protocols](collection-access.md#stored-key-protocols-across-reload).
Failure to admit a candidate leaves the old publication and statics unchanged;
publication never implicitly migrates state.

## Retained-demand coverage and bounds

**Patch rule.** Installed definitions and grants remain available by
construction. Check changed operands, new commitments and affected
invariants against the exact base plus additions. Keep independently
required structural and optimized-out obligations. Reuse checks on
unchanged inputs while their assumptions hold. Do not rebuild or
resubmit the historical set on each patch. Apply the
[ordinary verification bounds](bytecode/patches.md#incremental-verification)
and actual destination widths. A replacement consumes no additional slot.

The [installation directory](../../crates/kagari-bytecode/src/patch/directory.rs)
preserves named applications, type and interface relationships, grants,
imports and public names. Local children resolve within their supplied
family. Their exact code owners retain these edges as long as needed.
No heap scan or caller-liveness estimate can remove a published obligation.
A change in call order or multiplicity alone adds no historical obligations.

Cross-function optimization must not fold, inline or remove a replaceable call in a
way that hides its required current-version selection from retained callers.

MIR evidence has no aggregate byte, record, work-visit or application quota.
One declaration can own any representable number of distinct concrete bodies.
Each body has an ordered call directory whose indices fit in a `u32`; its
length is independent of the bounds on an individual operand or type.
Generated and verified ordinary bodies retain their identity, role, signature,
captures, source ownership and ordered call requirements. Their executable
frames and instructions belong to MIR. Static initializers and their lexical
children additionally retain the normalized pre-optimization recipe and
direct bindings. Ordinary callees keep their own contracts.

Editable MIR carries a separate exact normalized listing. Before optimization
or final admission, compare its ordered frame, instructions, block parameters,
terminators and edge arguments against the checked input. Reject missing,
extra or changed rows and changed call indices. Explicit refresh rebuilds
the listing. Discard it after admission. Frame positions use checked local
indices. The encoded payload of a normalized row is sized from its input
with checked arithmetic and fallible allocation. It is not an opaque leaf.
For example, a 4,073-byte string literal retains its full payload. Typed
references remain visible separately. A MIR `MakeInterface` record identifies
its input, output and typed construction requirement by call index. The typed
record carries the selected table, applied arguments, operations and nested
witnesses under the usual type depth and expansion checks.
Additional pre-optimization obligations remain admissible. Traversal observes
cancellation and rejects unrepresentable indices. It never truncates history
or evidence to admit a publication. On-disk delivery checks are specified
separately in [chapter 13](bytecode/encoding.md). Retirement releases the summary; there
is no claim of precise liveness pruning or an unlimited number of updates. The
contract owner is [updates](../../crates/kagari-exec/src/updates.rs), shared by
compiler, verifier and runtime rather than independently reimplemented solvers.

## Async activation

[Scope admission](execution.md#futures-and-scope-admission) claims a Future
already selected at construction. Neither queueing nor first drive rebinds
it. A parked computation resumes with the original body, types and provider
contract; its ordinary calls use the actor's adopted publication. Compatible
publication neither migrates suspended state nor cancels work.

An initializer cannot suspend. The VM rejects [spawn](../../crates/kagari-runtime/src/vm/driver/script.rs)
and [await](../../crates/kagari-runtime/src/vm/futures.rs) while an initializer
frame is active, including under indirect calls and synchronous reentry.
No scheduler turn may strand an `Initializing` cell. Ordinary failure and
[cancellation](execution.md#opt-in-execution-cancellation) rules apply.

Initialization must also reject cold Script or Native Future creation and
new async scopes before their effects. **Implementation check outstanding:**
[`make_future`](../../crates/kagari-runtime/src/vm/futures.rs) checks captures
but has no equivalent initializer test. Verify direct and indirect construction
and provider paths separately; rejecting an await does not prove this rule.

An async closure may itself be a stored value: storing the closure is not creating
its Future. During ordinary execution, Future/Task handles may be stored under
normal durable-storage and scope rules, for example in an initialized `Option`.
A static does not extend a scope, revive a cancelled task, permit consuming a
Future twice, or rebind its body/provider generation.
