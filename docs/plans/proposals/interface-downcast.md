# Interface type tests and downcast execution plan

**Queued, not implemented.** The [roadmap](../../implementation-roadmap.md#other-queued-designs)
owns scheduling. This plan owns DC01–04. [Reflection](../../spec/reflection.md#optional-script-reflection)
provides neither operation. All call examples below are targets.

## Outcome and bounded scope

Implement checked recovery of the concrete value hidden by a trait interface:

```text
x.is::<T>()       -> bool
x.downcast::<T>() -> Option<T>
```

Reuse interface payloads, nominal type identities, generic environments, GC roots
and retained execution versions. No Any trait or universal value container is
required. This work does not add implicit downcasts, automatic type narrowing,
arbitrary trait membership queries, interface-to-interface discovery, reflection
invocation, a public raw TypeId API or user-supplied type identity methods.

## Baseline and implementation evidence

Recheck these boundaries at DC01. The Compact model at `5404d15d1` does not
require the earlier snapshot-store design:

- [Interface construction and upcasts](../../../crates/kagari-runtime/src/vm/interfaces.rs)
  pair an application index with a scalar or reference receiver. The source
  local, original box or temporary Native root protects the receiver across
  allocation. [Boxing a Host proxy](../../spec/host-interop.md#interaction-with-traits)
  takes no loan; dispatch checks receiver liveness. [Heap tests](../../../crates/kagari-runtime/src/heap/tests.rs)
  distinguish reference edges from scalars. Never treat a slot or a copied
  index as a root, nominal identity or proof of access.
- Dispatch combines the box with the caller's view in the execution image.
  Establish which linked facts prove the full applied type across publications
  before choosing a representation. A method table or field layout alone is
  insufficient. Reuse [checked ownership](../../architecture/runtime.md#values-and-roots).
- [Sema](../../../crates/kagari-sema/src/typeck/body/methods.rs) owns member resolution;
  [generic call syntax](../../kagari.ebnf) exists. Start from [interface identity](../../../crates/kagari/tests/fixtures/language/interface_identity/),
  [Host interfaces](../../../crates/kagari/tests/artifact_features/host_interfaces.rs)
  and [generic reload](../../../crates/kagari/src/engine/tests/generic_reload.rs).
  These are controls for the surrounding behavior, not recovery tests.

For example, a Player becomes an Actor interface through a checked implementation
table. Today the interface can invoke Actor methods and retain Player's identity,
but source code cannot recover Player. After this work, downcast validates the
live receiver, compares its concrete type against the caller's resolved Player
contract and returns Some containing the same object. An unrelated Monster
produces None. Neither path searches for a new trait implementation.

## Accepted semantic contract

### Surface and admissible types

- The receiver is an interface value. No automatic boxing of an arbitrary concrete
  receiver is added merely to invoke these operations.
- Both operations take exactly one explicit type argument and no value arguments.
  `is` returns bool; `downcast` returns the ordinary nominal Option<T>.
- T identifies a recoverable concrete value type, including eligible primitives,
  structs, enums, applied collections and registered Host types. Scope and
  durability belong to the proxy, not the target type. The target must satisfy
  its ordinary type arguments, bounds and visibility rules.
- A generic T or associated projection is supported when existing checked type
  environments can resolve it to an admissible concrete target. DC01 must specify
  how eligibility is proved for shared generic bodies and independently verified
  at executable boundaries; unresolved or forbidden instantiations are rejected.
- A top-level trait interface target is excluded: `is::<OtherTrait>()` is not an
  implementation query, and `downcast::<OtherTrait>()` does not build a new vtable.
  This does not prohibit a concrete type such as Vec<Actor> from containing
  interface-typed members. Existing parent-interface upcasts remain unchanged.
- A scoped Host proxy is a valid interface payload. The underlying Rust
  reference, borrow tokens and path views are not recoverable Script values.
  DC01 records the finite target-category table, including function/callable and
  special runtime values, using existing admission contracts rather than silently
  promising every runtime Value variant is supported.

### Matching, evaluation and failures

Matching uses concrete nominal identity, complete ordered type arguments and the
applicable version compatibility contract. It is not field-shape equivalence,
numeric conversion, recursive container conversion or an implicit coercion.

| Hidden concrete type | Target | Result |
| --- | --- | --- |
| Player | Player | true / Some of the original value |
| Player | Monster with identical fields | false / None |
| Vec<i32> | Vec<i64> | false / None |
| i32 | i64 | false / None |

Evaluate the receiver exactly once and preserve completed side effects and trap
order. Neither operation consumes it or mutates the hidden value. `is` does not
narrow the receiver's static type. Prefer a single downcast when the result is
needed; users are not required to perform a preceding type test.

For a valid receiver and target, both operations use the same matching predicate.
A valid mismatch returns false or None. For a direct Host receiver, this
proposal checks liveness before matching, even on mismatch. Do not walk an
aggregate looking for expired proxies. Invalid, foreign or stale handles and
corrupt executable metadata remain errors. Do not fold an impossible match to
false if that skips receiver evaluation or required validation. No user conversion,
comparison or reflection callback participates in matching. Ordinary allocation
failure and cancellation behavior still apply when constructing a result.

### Values, roots and access

Recovery follows [ordinary value semantics](../../spec/value-semantics.md): ordinary object structs and
collections retain shared object identity; value structs, scalars, strings, tuples and enums
follow their existing value semantics. Copying an aggregate preserves sharing of
its object members. No deep copy, consuming move or Rust-style reference-return
API is introduced.

The interface, its payload and the Option result must remain correctly traced
through allocation, collection, traps and host reentry. A successful result must
retain the necessary type/operation generations after the original interface is
dropped. Recovering a Host proxy in Script preserves its scope and readonly
restriction without extending a loan. A proxy recovered inside a scope may
remain stored after exit, but access then fails. Check [transfer authority](../../spec/host-interop.md#external-host-access-and-scope)
on direct export to Rust or C, not on Script recovery. Member access, borrow
and liveness checks still apply.

Ordinary read-only collection interfaces hide mutators but do not prevent an
explicit checked recovery of their concrete storage:

```text
val storage = Vec::from([1, 2]);
val readable: List<i32> = storage;
// readable.downcast::<Vec<i32>>() returns Some(storage).
// The recovered Vec can mutate the same collection through its normal API.
```

This is an accepted language decision, not an inference from the existing rule
that another alias may mutate. Document it explicitly at delivery. A dedicated
wrapper restores only that wrapper, never its internal storage. Host access
restrictions and non-interface readonly adaptations are not lifted by downcast.
No collection-name exception or generic permission matrix is introduced.

### Reload and execution provenance

The accepted direction permits recovery across compatible code publication when
the nominal declaration and applied arguments match and the value satisfies the
existing cross-version admission contract. Do not require exact whole-Program
version equality merely because method bodies changed. Conversely, equal names
or equal local table indices never authorize interpreting an incompatible layout.

Recovery does not migrate objects, rewrite original interface dispatch tables or
redirect an active call to the newest publication. DC01 must trace the recovered
value through field access, concrete method calls, generic operation bindings and
conversion back to an interface, recording which retained version supplies each
operation. Preserve [implemented current-call selection](../../spec/module-activation.md#live-installations-and-call-selection)
and exact retained computation bodies; do not invent an independent downcast
dispatch policy or bypass compatible-publication validation.

If existing admission lacks evidence required for safe extraction, make the
smallest shared correction with its owner and acceptance cases recorded here.
Do not weaken validation or silently expand this task into reload redesign.
Valid incompatible types yield mismatch; invalid ownership/liveness still traps.

## Ownership and executable handoff

| Layer | Responsibility |
| --- | --- |
| syntax / HIR / analysis | Parse existing call syntax; resolve names, target types and eligibility; record an explicit checked operation; provide diagnostics, completion and target-type navigation. |
| types / contract | Own source-independent admissibility and operand/result contracts, including generic environments and Option identity. No source-analysis dependency. |
| MIR / compiler / bytecode | Carry and verify the checked operation and complete target identity through lowering, file-local serialization and linked declaration checks. Do not rediscover it from member names. |
| runtime | Own receiver validity, concrete matching, version compatibility, payload recovery and root/metadata lifetime. Both operations share one semantic predicate. |
| VM / native preparation | Execute the checked operation through runtime semantics. Unsupported native bodies select the interpreter before entry; no partial native execution followed by fallback. |

DC01 chooses a bounded opcode/helper representation after inspecting current
contracts. Preserve source-free verification of receiver, target, generic binders
and result shape: malformed artifacts must not forge a successful typed result.
Do not publish raw unchecked extraction as a second API. Retain format/helper ABI
identifiers without routine unpublished-version bumps; invalidate affected local
products and regenerate affected fixtures at coherent checkpoints.

A JIT-enabled test using interpreter fallback proves selection/semantics, not native downcast coverage.
If the relevant native path is supported when implementation starts, it must
consume the same checked contract and receive actual-native boundary coverage.

## Execution phases

Execute DC01 through DC04 in order. Keep coherent checkpoints buildable; attempt
focused checks at changed architecture boundaries. Any carried failure must name
its reproduction, diagnostic, cause and owning phase here. Never use
production stubs, disabled checks or a second semantic implementation to bridge
phases. Implementation commits use a `Plan-Phase: DCxx` trailer.

### DC01 — Close the remaining contract decisions

- Recheck the inventory and existing tests against the implementation baseline.
- Specify intrinsic/member name resolution, including a user method named `is`
  or `downcast`, qualified access and diagnostics. Do not silently replace a
  user method with an intrinsic. Record a deterministic, usable resolution rule
  before adding source execution; changing the agreed surface requires an explicit
  scope decision here.
- Freeze receiver/target eligibility, generic proof and associated-projection
  handling. Avoid introducing Any or widening generic construction rules as an incidental dependency.
- Trace cross-version extraction and subsequent calls as described above; settle
  the identity/admission relation and enumerate its meaningful acceptance cases.
- Select checked operation encoding, Option construction, root ownership and the
  minimal shared runtime entrypoint. Record all decisions in this plan.

Acceptance: no unresolved name-resolution, target-admission, ownership or
cross-version call-policy question remains before DC02. This is a design/code
inspection gate, not a claim that executable behavior exists.

### DC02 — Implement verified executable and runtime semantics

- Add source-independent operation contracts, MIR/bytecode validation and bounded
  codec support; check the target in the declaring module or linked dependency closure.
- Implement the shared receiver-validation/matching/recovery path with checked
  generic/version provenance and traced result construction.
- Wire interpreter execution and native support selection. Exercise operations
  through verified executable fixtures before source syntax is enabled.

Acceptance: focused valid/mismatch, malformed-artifact, GC and host-liveness cases
pass without source analysis in the execution path. Existing interface construction
and upcasts retain their assertions and behavior.

### DC03 — Connect source checking, lowering and tooling

- Implement the DC01 resolution rule, explicit target checking and diagnostics;
  lower checked operations without another resolver/type checker in the backend.
- Cover shared generic targets and projections within the agreed eligibility
  rules, parent-interface receivers, user-name collisions and rejected targets.
- Connect completion/navigation to the target type and the intrinsic operation;
  ordinary user methods keep their own identity.
- Add a small runnable example using Option matching and shared object recovery.

Acceptance: focused source-to-artifact execution agrees with DC02; typing failures
are diagnosed before lowering. The example uses existing syntax without relying
on implicit type narrowing.

### DC04 — Validate composition and publish lasting contracts

- Verify retained results after wrapper release/GC, once-only evaluation and trap
  cleanup, ordinary readonly-to-concrete recovery, host access and revocation,
  generic/version mismatches and compatible reload with pinned calls.
- Retain source-free roundtrip, malformed-program and backend-selection evidence;
  add actual-native coverage only where the backend supports this operation.
- Update traits, value/collection semantics, reflection/runtime identity guidance,
  syntax coverage and architecture at their existing owners. Remove obsolete
  planned examples; keep one authoritative contract per concern.
- Move unresolved out-of-scope work and pending CI acceptance to roadmap/review,
  then retire this plan once implementation and required local checks complete.
  Git history retains its decisions and phase ledger.

Acceptance: the bounded source/runtime/artifact behavior is implemented, selected
local tests and implementation checks pass, and remaining CI scope is explicitly
reported without claiming it passed.

## Validation policy and selection

Use [repository verification policy](../../../AGENTS.md#verification-and-tooling).
Select affected contract tests and a small adjacent regression set, not a local
workspace sweep. Reuse the identity, host-interface and generic-reload owners
linked above, HIR trait tests and existing executable verifier tests. Add cases
only for uncovered rules; backend, source-free and ownership boundaries remain
distinct evidence even when they share a script fixture.

| Boundary | Required evidence |
| --- | --- |
| Source typing/tooling | Correct bool/Option types; explicit arity; same-named user members; concrete/generic/projection targets; top-level interface rejection; Host target eligibility independent of scope; type navigation. |
| Runtime values | Match/mismatch, same-shaped distinct nominal types, ordered generic arguments, primitive/value payloads, parent views and preserved shared identity. |
| Evaluation/lifetime | Once-only receiver effects, unchanged trap order, roots during result allocation, result surviving wrapper release, and cleanup on failure. |
| Access/host | Ordinary List-to-Vec recovery, wrapper non-transparency, durable and in-scope Host recovery, expired/revoked/foreign receiver rejection even on mismatch, preserved borrow/member checks and no direct scoped export. |
| Versions | Compatible body reload, incompatible concrete contracts, retained generic provenance, current-call selection from retained bodies and subsequent recovered-value calls. |
| Executable products | Source-free serialized execution, rejection of undeclared or unreachable targets, forged target/result/generic evidence rejection and pre-entry backend selection. |

Report the selected checks, actual routes, failures and unrun CI scope at
each implementation checkpoint under the [repository rules](../../../AGENTS.md#verification-and-tooling).
Do not infer native coverage from fallback or add a speculative matching cache.
