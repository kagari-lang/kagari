# Hot reload by body replacement and compatible additions

The [activation contract](spec/module-activation.md) defines the observable
rules. [Shared program publication](architecture/runtime/reload.md) describes
the installation and actor protocol. This note explains why the compiler,
linker and execution owners need different information.

## Decision

Publish a **complete, independently verified successor** to one installation.
Keep the installation's named call slots stable. Store their targets in an
immutable image adopted by each actor. Existing computations keep their exact
code. Carry forward the concrete targets they can still call.

Apply [one reload boundary](spec/module-activation.md#reload-scope) to the
whole graph. The installation fixes infrastructure. First-party and
third-party script edits use the same compatibility rules below.

Use the same prepare/publish transaction for checked source and stripped KBC.
A source edit can touch a single function. The compiler and linker still have
to close its dependencies and present one coherent program to the runtime.
No patch language, partial bytecode loader or second dispatch engine is needed.

Keep the existing host workflow. A host edits a source snapshot and uses
`SourceSession::prepare_update`, or passes a decoded `CompactProgram` to
`SharedProgram::prepare_update` for verification and linking. Both paths
produce an unpublished update for
`SharedProgram::publish`. A caller bound to an existing function keeps its
handle. A host can bind a newly exported function after commit. A rollback
uses the same checks and must preserve declarations already added.

### What a source edit means

| Edit | Publication rule |
| --- | --- |
| Change a script function or method body | Accept, including private functions, generic functions, existing trait implementations and async bodies. Locals, branches, capture shapes and suspension points may change. |
| Add a function | Accept checked free functions and inherent methods on existing or new types. Add stable slots for new concrete applications. A new generic declaration may have no executable instance yet. |
| Remove or rename a named function, move its semantic owner, change its contract | Reject, even for an unused private declaration. Preserve receiver, parameter passing, result, generic binders and bounds, visibility, sync/async mode and Host policy. |
| Add a module, struct, enum or trait | Accept after normal checks, preserving existing public paths and contracts. |
| Implement a trait for a newly introduced nominal type | Accept in the same publication, including a generic new outer type. Check coherence, method targets, associated outputs and dispatch coverage. |
| Add a trait implementation for an existing type | Reject, including a new trait on an old type. A different generic argument or alias does not introduce a new outer declaration. |
| Add a module or function-local static | Accept a new actor-local cell with a closed type and lazy initializer. No initialization during staging or publication. |
| Change existing fields, enum variants, trait members, implementation relationships, constants, static recipes or provider contracts | Reject. Preserve existing stored values and object identity. No automatic state migration. |
| Reorder declarations or change comments | Accept if checked identities, bindings and contracts remain equivalent. |

Keep [namespace continuity](spec/module-activation.md#public-namespace-continuity),
including its distinct rules for retained bindings and fresh lookups. New
declarations become subject to the same preservation rules at commit. A
failed candidate cannot reserve their names or publish their metadata.

Keep the existing rule for named block-local functions. Match using checked
lexical ownership. Reject ambiguous changes when correspondence cannot be
proved. Anonymous closures and generated resume bodies are owned by the
creating body and can change freely in its replacement. A source candidate
is a full result of editing the project. Omission of an existing declaration
in that result is deletion. Omitting an unchanged file from an editor edit
does not remove it from the project.

### Adding a type to a live interface

A ships `DamageRule` and code that accepts a `DamageRule`. B adds
`FixedDamageRule`, its `impl DamageRule for FixedDamageRule` and a factory.
B can pass a new object through the existing interface. Existing objects
keep their concrete types and layouts. Existing collections acquire a new
object only through normal program actions. C cannot add a field or a
second trait relationship to `FixedDamageRule`, which is now an old type.
If an existing type needs a new role, a new wrapper can hold that type and
implement the role without changing the wrapped object's contracts.

[Runtime compatibility](../crates/kagari-runtime/src/code/reload.rs#L294-L317)
checks the outer receiver declaration. A new `Rule<T>` qualifies.
An existing `Rule<NewType>` with a previously unseen argument still has
the old outer declaration. A new application of an already admitted generic
implementation remains legal. Recheck historical dynamic call requirements
against new admissible concrete receivers before publication.

### Function-local statics

The [language](spec/modules.md#function-local-statics) gives each local
static a named owner. Resolution enforces block scope. The checked owner
and static name determine a persistent declaration. Its initializer is
a separate closed computation. [Artifact admission](../crates/kagari-exec/src/statics.rs)
checks the declaration and its lexical owner, including relocated method
bodies. A function can start using a new local static without changing its
call signature. Replacing the function later preserves the cell.

## Why signatures alone are insufficient

The SDK [before](../crates/kagari/tests/fixtures/compact-source-reload-before.kgr)
and [after](../crates/kagari/tests/fixtures/compact-source-reload-after.kgr)
fixtures combine an old async caller with a new concrete receiver.
The following sketch omits the constructor that keeps the original table
available in both standalone products.

```text
A    retained<T>(value: T) -> Read { initial() }    work() { 10 + retained(7i32).read() }
B    retained<T>(value: T) -> Read { Updated {} }   work() { 100 }
```

A's `Initial.read` returns 1. B adds `Updated` implementing the same trait
with a method returning 32. Submit the async work under A and drive it
after adopting B. The old task must produce **42**, the new task **100**.
B's standalone build has no reason to emit `retained<i32>`. It is valid
by itself and insufficient as an update. Using the old callee produces 11.
Redirecting the already selected work body produces 100. Both violate
[the SDK test](../crates/kagari/tests/compact_composition.rs#L289-L350).

This also explains why an update needs a base. Source preparation seeds
specialization from the installation. An offline producer needs the equivalent
portable requirements to build a sufficient KBC. A standalone artifact that
already covers them is admissible. A missing target rejects the whole update.
Runtime never compiles source, guesses a type or falls back to a stale callee.

## Ownership and execution

```text
Installation
  current publication -> immutable image + checked declarations and requirements
  stable named keys   -> installation slots, preserved across successors
Actor
  adopted image       -> slot -> current body, provider and backend entry
  own state           -> heap, roots, static cells, tasks, Host capabilities
Selected computation
  exact lease         -> body index, constants, captures, type environment, origins
  ordinary inner call -> stable slot in the actor's adopted image
```

Keep the existing [slot planner](../crates/kagari-runtime/src/code.rs#L806-L905)
and [call split](../crates/kagari-runtime/src/vm/call.rs#L45-L98). Normalize
semantic owners and type arguments once during staging. An installation slot
is local to that installation. A wire index, declaration spelling, equal
signature or implementation occurrence cannot establish identity. Retain
the introduction identity on handles so a losing candidate cannot authorize
a winner's new slot. Published slots are never recycled within an installation.

| Operation | Selection |
| --- | --- |
| Direct or recursive call, named function value, retained typed binding, ordinary method or Native callback into script | Current implementation of the checked application in the actor's adopted image. Private visibility makes no exception. |
| Created closure, cold Future, parked resume, active frame, admitted queued work | Original body, type environment and selected provider. A closure created later by an old resumed frame still comes from that frame. |
| Generated exact helper | Same verified body family as its caller. Preserve the narrow helper admission rule. |
| Static access | Existing actor-local cell. Cold runs its original recipe once. Ordinary helper calls from it use current code. Ready and Failed survive. |

Compiled call sites follow the same rule. Keep frame admission, roots, fault
PCs, cancellation, reentry and provider validation. An optimization that
embeds a replaceable body must preserve selection for **old** callers too.
Updating a global JIT pointer halfway through an activation would violate
the actor snapshot. The JIT must respect the same activation boundary.

[Background compilation](architecture/runtime.md#background-compilation-and-activation-snapshots)
adds a separate visibility cutoff. Each job owns its projected inputs
and a weak reference to one exact lease's compilation state. A late
result may serve a still-live older installation. It cannot publish to
the successor, even with identical function indices. A fresh drive
acquires one generation, including for reentry. New batches become
visible only in subsequent drives. [Same-image calls](architecture/runtime/calls.md#same-image-machine-calls)
also require the active installation. Retained code uses ordinary
selection for its inner calls. No actor pins an old batch merely by
having once used it.

A [linked scalar substitution](architecture/runtime.md#program-product-installation-and-publication)
keeps its ordinary slot and exact argument/result coordinates. In A,
a closure computing `10 + value()` can use the proof for `value() = 1`.
After B changes the closure to `100 + value()` and the helper to return
2, an actor finishing A still gets 11. On adoption an A closure runs
its own addition, declines its old site proof and selects B through
the ordinary slot, giving 12. A B closure can use B's newly linked
proof and gets 102. The same retained-body rule applies after an await.
For a chain of calls the proof embeds only the final expression and
maximum logical stack requirements. A retained native caller receives
zero inline headroom. It maps the miss through its own original word
PC to a current callee, which can use its own new proof. No
mutable entry cell, dependency graph, on-stack replacement or separate
retirement queue. If future expansion can cross an effect, fault or
suspension, it needs explicit origin, continuation and root information
before it can replace that call. The [integrated timing and lifetime probe](performance-baseline.md#oc10-reload-and-retirement)
measures whole-image preparation and owner release. See also
[earlier controls](performance-baseline.md#ie16ie18-reload-and-reselection).

### Publication and adoption

1. Capture the installation and exact committed base. Prepare and link the
   entire candidate privately, with bounded work and cancellation. Resolve
   declarations, check frozen contracts and coverage, and build the successor
   tables. No initializers, user callbacks or live state writes.
2. Under the [publication lock](../crates/kagari-runtime/src/vm/publication.rs),
   check authority and base again. Replace the committed image and its
   requirements together, then publish the epoch. Drop retired owners outside
   the lock. Rejection, cancellation before commit or a stale base changes no
   live slots, roots, cells or history.
3. On outer entry or scheduler drive, adopt one complete publication. Synchronous
   reentry uses the same snapshot. A running actor may finish its turn on A
   while another actor uses B. An idle actor can advance directly from A to C.
   An adoption allocation failure leaves the actor retryable on its old view.

Keep the [static introduction history](../crates/kagari-runtime/src/vm/publication.rs)
while actors may skip versions. If B introduces an unread cell and an actor
moves directly from A to C, the cell still needs B's original recipe and
origins. Its ordinary helper call selects C. The [existing test](../crates/kagari-runtime/src/vm/tests/statics.rs#L71-L173)
checks both success and failure and release of B. Only actors that missed an
introduction need to catch up. Release introduction batches when no subscriber
needs them, independently of live recipe leases. Function-local statics
use the same path. Hash and equality bodies remain replaceable under the
[stored-key contract](spec/collection-access.md#stored-key-protocols-across-reload).

### Retirement

Use absolute image ownership and the existing `CodeLease`. Keep one selected
publication per installation and one adopted view per actor. The number of
leased old code images depends on live owners. Do not force a two-generation
limit, rewrite a parked frame, cancel an old task or purge a closure.
A [three-version test](../crates/kagari-runtime/src/vm/tests/async_execution.rs#L745-L845)
already checks that a v1 computation can call v3 and release its original code.

Keep escaped literal backing alive independently of the publishing actor.
Keep type, layout and Native storage identity valid across adoption. A list
of historical needs must never own machine code. Separating remaining
type-only owners from executable payloads belongs to
[R13](review.md#r13--type-and-layout-provenance-retains-retired-code).
Long-lived closures or cold recipes can retain old images. Expose and measure
those owners before considering any explicit resource policy.

## What crosses a publication

| Question | Authority | Retention |
| --- | --- | --- |
| Can this artifact execute? | Independent MIR and Bytecode verifiers and the linker with the actual providers | Verified executable and checked facts |
| Is this a compatible successor? | Installation declarations, namespace, static recipes and concrete obligations | One cumulative set and implementation headers |
| What can still execute old code? | Actors, selected computations, recipes and backend owners | Exact leases until their last owner releases them |

### Concrete obligations

[Exec](../crates/kagari-exec/src/updates/demands.rs) indexes only the
candidate's targets and exact bodies. Every body contributes outgoing
requirements, including generated code that may escape through unknown
reentry. Local child references must resolve in the candidate. Native
witnesses must match the importing module before their caller's context
is discarded. The independently checked selections include calls eliminated
by optional optimization.

Suppose the same body directly calls `f` then `g` in A and `g` then `f`
in B. Both sequences require the same two targets. Their order matters for
execution and initializer comparison. Keeping the original sequences in
the installation's demand set would add no information for the next update.
An old closure still executes its original sequence through its lease.

The [Runtime projection](../crates/kagari-runtime/src/code/demand.rs)
maps classifications, requirements, targets and selections into a shared
comparison scope. Typed equality after correspondence deduplicates obligations
in first-publication order. The [wire codec](../crates/kagari-exec/src/updates/wire.rs)
charges bounded semantic records and sizes before hashing. There are no
serialized membership keys or origin-to-version lists. Genuinely distinct
dependencies can grow the set until the admission bounds reject an update.

```text
base obligations + source roots
    -> compiler closes concrete requests and checked selections
    -> independently verify and link the complete product
    -> validate inherited and new obligations against the candidate
    -> commit the image and deduplicated obligations together
```

The [compiler](../crates/kagari-compiler/src/source/program/scheduler.rs)
retains its dependency fixed point. A missing function, construction, layout
or exact Native witness can lead to a compilation request. The same coverage
check rejects missing products at installation. The compiler's input never
authorizes a publication. [An old closure](../crates/kagari-runtime/src/code/demand/tests.rs)
can require A's import in C even if B has no instructions mentioning it.

Every checked candidate table contributes its method targets. Checking this
inventory once per coverage pass includes new receivers, even with no
current dynamic call site. Each dynamic call still carries its own typed
operation and construction obligations. Associated outputs and exact method
bindings remain independently verified.

### Evidence and function scale

All bodies keep checked provenance, call requirements and independently
reconciled emitted instructions. Only static recipes and their lexically
owned children also keep full preoptimization instructions. Their
[comparison](../crates/kagari-exec/src/updates/initializers.rs) includes the
direct expression, bindings and owned computation. Ordinary callees can change.

[MIR frame records](../crates/kagari-mir/src/program/updates/canonical/frame.rs)
separate the entry and result, parameter bindings, locals and temporaries.
Ordered typed records keep positions, representations and carriers explicit.
A function's entire frame no longer shares one 4,096-byte operand. Nested
limits still apply to individual operands. Initializer input facts use an
ordered table with bounded individual facts. Total work, byte and record
limits remain enforced. [The scale regression](../crates/kagari-compiler/src/tests/source_programs/update_demands.rs)
runs a large initializer and an ordinary function from stripped bytecode.

### Keep the observable boundaries

Immutable layouts alone do not make field bindings interchangeable. The
[reflection API](../crates/kagari-runtime/src/api/runtime/reflection.rs)
requires the allocation generation. The [reflection test](../crates/kagari-runtime/src/api/runtime/reflection/tests.rs)
rejects an old field on a new struct and a new field on a reacquired old
struct. The heap tracks post-publication struct origins separately from
executable leases.

## Reference mechanisms and differences

- [JVM Specification 21, class derivation](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-5.html#jvms-5.3.5)
  resolves a new class's direct superinterfaces. JVMTI redefinition rejects
  a changed direct interface set on an existing class. Kagari checks the
  new outer declaration and the selected interface methods at publication.
- [Rust Reference, statics and generics](https://doc.rust-lang.org/reference/items/static-items.html)
  gives one static per declaration across specializations. The
  Kagari cell belongs to an actor and initializes lazily.
- [JVMTI 21, RedefineClasses](https://docs.oracle.com/en/java/javase/21/docs/specs/jvmti.html#RedefineClasses)
  keeps active method versions for their frames and uses replacements for
  new invocations. Kagari additionally supports adding functions, explicit
  actor adoption and script-owned suspended computations.
- [Erlang system documentation 29.2, code loading](https://www.erlang.org/doc/system/code_loading.html)
  separates current calls from executing old code. Its third-version purge
  can terminate lingering processes. Kagari must preserve parked work and
  cannot use that retirement policy.
- [Rust 1.90.0 monomorphization collector](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
  discovers concrete uses from roots through MIR. Kagari adds roots from
  previous successful publications and checks them again at installation,
  including when only KBC is available.
