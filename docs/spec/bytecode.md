# Kagari Compact bytecode

**ISA 2.** Chapters 1–14 define the executable contract. The compiler,
independent producers and editing tools share one set of ordered records.
The [acceptance plan](../plans/native-execution.md#na05-c-p2b-v-compact-verification)
tracks V6 validation. The [architecture](../architecture.md#compact-verification-boundary)
defines ownership. Rebuild earlier unpublished products with the current writer.

| Chapters | Contract |
| --- | --- |
| 1–2 | [Scope](#scope) and [execution model](#execution-model) |
| 3–5 | [Types, program records, layouts and bindings](bytecode/records.md) |
| 6 | [Complete word grammar and instruction set](bytecode/instructions.md) |
| 7–9 | [Calls](#calls-and-helpers), [interfaces](#interface-dispatch), [GC](#gc-and-safepoint-metadata) |
| 10–12 | [Linking](#linking), [verification](#verification-requirements), [optional data](#optional-metadata) |
| 13 | [File encoding and relocation](bytecode/encoding.md) |
| 14 | [Independent construction, mutation and rejection vectors](bytecode/conformance.md) |

[Incremental publication](bytecode/patches.md) verifies a patch against
a selected installation. KPKG and KAPP remain initial-load products.

## Scope

**1.** A valid Compact program defines its own behavior. A producer can
start with source, use another language, build instructions directly or edit
a previous artifact. The same checks apply. Reading a program never grants
Host authority or proves its author's identity. An implementation must not
require a compiler invocation, a particular source language, proof of
equivalence to a previous body or any history of optimizations.

“Must” and “reject” are normative. A rejection cites a rule in these
chapters and the affected record or logical PC where available. Report
format errors, invalid executable operations, environmental limits,
unavailable bindings, incompatible updates and execution faults separately.
Use the chapter 11 rule identifiers for executable failures. Identify a
record as M or F followed by its graph index. Use the logical word PC
when a failing instruction is known, including after relocation. For
example, a malformed return at PC 1 of F0 names V-WORD, F0 and PC 1.
A program-wide failure has no invented source span or instruction.
Missing optional services cannot invalidate code that does not request them.
The numbered rules govern target conformance. Implementation observations
below chapter 12 and examples describe evidence and carry no extra conditions.

## Execution model

**2.** A frame has a selected body and image, word PC, reference and scalar
locals, a separate outgoing window per bank and a return continuation.
Logical locals are indexed from zero within a bank. Storage may change
without changing identity, type, reachability or behavior. The initial PC
is the first instruction after any capture declarations. The normal next
PC is the first word following the complete instruction. Only a control
transfer changes this. There is no fall-through between bodies.

A step reads its specified inputs once, in order, before writing any
aliased destination. An instruction that fails leaves uncommitted results
untouched, unwinds roots and active loans and preserves already completed
effects. The instruction chapter names intermediate commits. A fault
propagates from its actual PC through call continuations. There is no
catch table in this ISA. Result and Option are ordinary values. Cancellation unwinds execution. Checked and wrapping
programs share the [value contract](value-semantics.md). Use the
[execution limits and cancellation behavior](execution.md) in every engine.

### Position in the pipeline

```text
source -> syntax -> HIR -> Sema -> concrete MIR -> Compact
independent producer or transformer -----------> Compact
package or application -> decode and relocate -> Compact
Compact -> verify -> link with installation -> VM or JIT projection
                  -> canonical projection -> offline AOT
```

An implementation can fuse these steps when it preserves their checks.
Source inference, selection of trait implementations and reduction of
associated types finish in the source compiler. Executable types are
closed. Source-only constructs such as a generic family with no concrete
use have no mandatory row.

## Calls and helpers

**7. C1.** Bind captures first, then materialized parameters in signature
order, each at the next position in its own bank. For interface dispatch
the target's first parameter is the unboxed receiver. Preserve Cell
carriers for shared mutation. Unit parameters occupy scalar slots.
Never parameters have no slot and a body with one has only Trap after
its capture prefix. No ordinary entry can supply that parameter.

Result kind 0 has a zero register and no write for Unit or Never.
Kind 1 writes an exact scalar value and 2 an exact reference value.
Other kinds are invalid. Unit completes with ReturnUnit. A non-Unit,
inhabited result requires ReturnScalar or ReturnRef with an exact
initialized local. Never has no successful return. A call or Await
returning Never must have a Trap at the immediately following logical
instruction as the impossible-success continuation. An actual fault
keeps the callee's fault and all earlier effects.

### Outgoing argument windows

**C2.** If a bank has L locals and capacity N, its outgoing indices are
[L,L+N). Only MoveToOut can write those positions. The destination
inherits the source's slot type. Ordinary instruction inputs and results
address locals. A consumer reads each ordered argument from the next
slot starting at its bank's absolute base. A bank with no inputs has
base zero. Each required value must have the exact staged type on every
incoming path. A successful consume clears both windows completely,
including surplus writes. Keep the consumed values live until their
last use or ownership transfer. Any later use requires restaging.

A nonempty reference array or StrConcatN may instead read consecutive
reference locals when its base is below L. In that case the whole range
must be local and both windows empty. Otherwise the input is staged.
Empty arrays have base zero. Storing an element reference never copies
the referenced object. ArrayRepeat uses a local value and count.

**C3.** Verify direct calls against ordinary bodies and Native calls
against the importing module's binding. A helper is a private role 3
body in the same module, selected from the caller's retained image.
It cannot gain Host privileges. A call checks cancellation and frame
resources before transferring control. A failing call cannot publish
an uninitialized result. Ordinary calls select the current implementation
at the call boundary. Keep any already selected frame alive for its
entire execution. Apply [live call selection](module-activation.md#live-installations-and-call-selection)
also to calls inside retained bodies.

**C4.** Zero or more CaptureRef and CaptureScalar words form the entry
prefix of role 1 or 2. They name consecutive bank indices beginning at
zero, in capture order. They are declarations only. No edge enters the
prefix. MakeClosure referencing a local role 1 body takes exactly its
captures as inputs and retains that selected body. A visible named
ordinary target requires zero bases, has no captures and refers to its
current named application. Both produce an exact function value.
CallClosure consumes just the declared user parameters. Reject direct
entry to a captured or suspended body. Never copy a borrow into a closure.

### Async execution contract

**C5.** MakeFuture can target only a private role 2 body of its own
module. It consumes that body's capture carriers followed by its
parameters, allocates a cold Future of the exact resume result type,
and retains the selected body and environment without running it.
Only a resume body can Await. Accept a Future or Task installed for the
exact result. A Task cannot be manufactured by MakeFuture. Await requires
clean windows. Completion writes the designated result once. Pending
execution parks the continuation with the operand rooted independently.
Resume uses the same selected code and commits the result before the
next step. Preserve the faulting operation on failure. Check transitive
ownership and suspension eligibility before parking. No Rust loan, active
mutation Guard, unpublished value or raw stack address can cross suspension.
A Host proxy is not a loan. Capturing one in a closure or cold Script
Future, entering that body and parking or resuming it require no Host
reachability or liveness check. Access and export still obey G1.

Derive one suspension state per reachable Await from the final CFG.
A result write kills the previous value for normal resumption. Keep
debugger-only pre-instruction watches separate. Repeated awaits at
different PCs cannot share an identity solely because they use one
destination. The [async activation rules](module-activation.md#async-activation)
also govern queued and retained work.

## Interface dispatch

**8. D1.** MakeInterface reads a concrete receiver of the table's exact
type in its declared bank. It creates a box of the table's exact view.
UpcastInterface preserves object identity of the underlying receiver and
chooses the unique referenced ancestor of the destination type. Validate
the [concrete rows](bytecode/records.md#5-layouts-imports-and-dispatch)
including cross-module suppliers. M1 applies to the view created by
MakeInterface and to the views selected by explicit and implicit upcasts.
A public table alone cannot make a private view accessible. CallInterface selects the descriptor
in this body, selects its exact view on the box or via the unique
ancestor row, dispatches the indicated slot and
passes the unboxed receiver before the staged user arguments. The
dispatch relationship comes from the final linked tables. Method code
can change under compatible publication. No operation derives a view
by searching source impls or by matching a coincidentally equal ABI.

Boxing and upcasting a Host proxy preserve its exact identity and
readonly restriction without testing transfer authority. At CallInterface
validate the unboxed Host receiver against the installed concrete type
and live registration before entering even a Script implementation that
ignores its receiver. A mapped Host method acquires its declared loan
once, not once for dispatch and again for the method.

## GC and safepoint metadata

**9. G1.** Track the exact live managed edges of initialized locals,
staged arguments, closure environments, pending results, statics,
continuations and temporarily held inputs across all potential collecting
transitions. Protect the old destination until no failure can expose it.
Protect new roots before any subsequent allocation. Publish complete
values only. Clearing a variant, unwinding a frame or invalidating a
window retires its old roots. Preserve required barriers and ownership
checks on all reference writes. A reentrant Host call must observe a
consistent caller and cannot publish stale results after cancellation.

A [Host proxy](host-interop.md#external-host-access-and-scope) is an
immutable actor-local GC leaf holding registry, actor, slot, generation,
kind and readonly status. It contains neither a Rust pointer nor outgoing
managed edges. Trace every live edge **to** it. Scoped and durable proxies,
even expired ones, can occupy any otherwise legal managed position, including
nested tuples, fields, variant payloads, arrays, Buffers, statics, cells,
captures and interface boxes. Moving or storing a proxy neither inspects
the reachable graph nor acquires a loan. Preserve write barriers, dirty
cards and the full-collection fallback even when the child is a leaf.

Scope exit revokes the scoped slot on return, trap, cancellation or unwind.
Explicit removal revokes a durable registration. Neither a root nor slot
reuse revives an old generation. At ingress, dispatch and payload access
validate each proxy in constant time against its registry, actor, slot,
generation, kind, exact schema and required scope. Enforce installed rights,
readonly restrictions and loan compatibility for the operation. A stale
access faults before invoking the provider or publishing a result; prior
effects stand.

**Host export.** An internal Script return can pass a scoped proxy back
within its scope. Before publishing a direct Host value to Rust, check
transfer authority in constant time: require a live, exact, durable
registration with no outstanding reservation. Preserve readonly status.
Apply this to execution completion (including synchronous reentry), direct
selected Native returns, `root_host` and each Host leaf exposed by conversion
or extraction from a struct, array, tuple, interface or Native enum, including
through a Watch. External Host arguments still follow the installed passing
mode; validate every transferred Host leaf of a provider result, including
nested tuples, before publication.

An opaque `ArrayRoot`, `FutureRoot`, `NativeRoot` or `ValueRoot` can keep a
graph containing expired proxies without inspecting its descendants or
granting payload access. Check a Host leaf when it is exposed. Validate a
direct Host outcome while the actor owns completion; `Outcome::result()`
only clones the published lease. Subsequent use still checks authority.
Detached async transfers and `Snapshot` values cannot carry Host proxies.

**G2.** Derive flow, live sets, root maps, frame offsets, GC-safe
transitions, polling sites and JIT assumptions from verified code and
actual installed contracts. Rejected or unavailable optimization hints
cannot reject a valid ordinary operation. Use a checked operation or
interpreter path when necessary. A decoder must never reinterpret
untrusted scalar bits as a managed address. Apply the same contract
to [native projections](codegen-backend.md). No live handle, machine
address, heap content, prepared dispatch tag or backend cache is a
portable input.

Neither initial verification nor patch admission derives or consumes
proofs that captures, parked locals or storage inputs exclude Host proxies.
Do not specialize stores or captures by the actor's handle issuance history.
Keep exact capture prefixes, frame limits, program and Watch liveness masks
and root maps for each selected body. Host reachability neither adds nor
removes GC roots.

[Concrete integer traversal](builtins.md#range-values-and-bounds) uses
ordinary verified field, arithmetic and control-flow instructions. Verify
these like any other loop. No range witness, overflow proof or installation
hint is carried by the package.

## Linking

**10. B1.** Decode the exact supplied package graph. Resolve imports
only through declared edges, including authorized platform owners.
Reject a duplicate owner, missing target, mismatched supplier or
access violation. A local table index has meaning only in its owner's
namespace. Resolve definitions and types before resolving uses. A
cycle in the module graph may be traversed with a visited set. It
cannot make an undeclared owner visible. Determine reachability from
the root. Reject extraneous suppliers. Imports never trigger file
discovery, installation, arbitrary callbacks or compilation.

Offline inspection checks the entire supplied graph, including symbolic
requirements, without calling providers or creating an installation.
It may produce only an unbound result. Missing runtime services alone
cannot block disassembly. Missing required input bytes still fail B1.
Do not reuse an offline result as install authorization.

**B2.** Validate all Host and Native requirements against the actual
installation before exposing an entry. A package can describe a service
but cannot supply its implementation address, increase field rights,
relax borrowing or create a privileged helper. Calls recheck dynamic
ownership, generation and [Host isolation](host-interop.md). Fail
binding when a declared service cannot be supplied. Linking cannot
silently select a different instance. Reflection and public binding
are limited to accessible concrete exports and explicit metadata.

Distinguish sealed VM storage adapters from external Rust providers by
the installed binding, not the signature. `Buffer<Host>` operations and
fixed `[Host]` Index and Fill move managed reference slots. A Host element
result uses the managed reference carrier, not a provider handle result.
Do not reject an element because its layout contains a Host type. Keep
exact element, access, occupancy and [Guard](builtins.md#backing-storage-and-guards)
layout checks. External providers still require the authorized Host adapter
and passing modes of L3.

A sealed Buffer `write` to a physical reference slot is a destructive
transfer with a store effect. Check cancellation at call entry if enabled,
then convert the `u64` index to `u32` and check capacity. Either index
failure reports `IndexOutOfBounds` before mutation. Keep the operands
rooted through the checked write and barrier. The transfer performs no
Host walk and has no intermediate or exit poll.

The sealed `Buffer<T>.fill(self, start: u64, count: u64, value: T)` import
returns Unit. Resolve the exact receiver and input type as for `shift_right`,
but use the [fill range](builtins.md#backing-storage-and-guards), not the
extra slot required by an insertion. For example, `fill(0, capacity, x)` is
valid. A grouped input replaces only the staged element; both coordinates
and the receiver remain live through the original Native call.

For every platform or fixed definition, compare against an independently
selected installation contract after F5 relocation. Check the defining
owner, allowed supplier, closed arguments, signature, role, access and
every resolved operand and dependency. Include generated children,
specializations and defaults even when hosted in another module.
Match the provider's approved concrete image or its independently
validated application, including the full reachable graph relied on
for a fixed optimization. Visit pairs once to handle cycles. Refuse
unauthorized platform bindings. If only an optimization lacks evidence,
use normal checked execution. Pool identity never suffices for either.

For example, changing a fixed `iter` dependency after relocation fails B2
even with an unchanged pool, ordinal and signature. An authorized local
Script implementation runs its own code at explicit call sites.

**B3.** A fresh installation may run without a reload contract. Only a
base with [eligible evidence](bytecode/patches.md#eligibility) can accept
a patch. Verify supplied bodies, additions and affected dependencies
against the exact pinned predecessor under [P2–P5](bytecode/patches.md#predecessor-identity).
Preserve [installed contracts](module-activation.md#compatible-declaration-changes),
including the public namespace, private named applications, importer
bindings, static recipes and lexical grants. An omitted key retains its
installed binding. No source-only declaration history or heap liveness
search participates in binary admission. Check the entire change before
commit. Failure leaves the installation unchanged. Never defer a missing
target to a trap when an old caller resumes.

### References to an installed program

**Design boundary, deferred.** An independently loaded script would use
the ordinary Program and verifier. Its compiler must consume a versioned
public description of the referenced program's concrete exports. Its
linker must require the host to select the exact installation and check
the contract before execution. An import could use an already available
closed generic application. A missing instance must fail compilation or
linking. This leaves specialization of the script's own definitions with
its compiler. No source templates or open predicates enter Compact.

V1 defines no such binding, new file kind, Supply tag, instruction or
implicit search by name. A package with the same bytes cannot stand in
for the selected installation. The [architecture](../architecture.md#temporary-scripts-on-an-actor)
defines ownership and update boundaries for the deferred feature.

## Verification requirements

**11.** Decode and validate the whole graph before initial execution.
The same rules govern all supplied records and the affected dependencies
of an [incremental publication](bytecode/patches.md). These
requirements are independent of producer identity. Implementations
may interleave the passes. No entry can be exposed on partial success.

| Rule | Required check | Failure prevented |
| --- | --- | --- |
| V-FILE | Chapter 13 sizes, framing, indices, relocation and limits | Truncation, overflow, unbounded work, wrong supplier |
| V-TYPE | T1–T3 and M1–M4 for every record | Unknown carrier, missing layout, ambiguous access or launch |
| V-LINK | L1–L4, D1 and B1 offline, plus B2 at binding | Invalid object access, forged service or incompatible target |
| V-WORD | I1–I8 for all instructions, including unreachable ones | Ambiguous decode, hidden operand or invalid operation |
| V-EDGE | Target and successor rules below | Jump into data, lost poll or fall off end |
| V-FLOW | Fixed point below, C1–C5 | Uninitialized local, stale window or invalid suspended state |
| V-ROOT | G1–G2 and dynamic checks below | Corrupt root, escaped loan, invalid native assumption |
| V-UPDATE | B3 only on publication | Incompatible live values or missing current calls |
| V-META | Chapter 12 only for requested metadata | Stale tool views or unsound publication claims |

**V-EDGE.** Scan from PC 0, collecting full instructions. Validate all
explicit targets and fall-through edges against executable starts in
the same body. Exclude captures, extensions and the primary after a
prefix. Stop after unconditional jumps, Switch, returns and Trap on that
path. Conditional jumps and counted loops also have next-PC successors.
All back edges use polling instructions. Check switch offset addition
for each use of a shared table. A body must terminate its final block
explicitly. An unreachable region still needs structural validation.

**V-FLOW.** Start with parameters and captures initialized, all other
locals uninitialized, windows empty. A reached block reads initialized
inputs with the required types. Apply writes on successful paths only.
A local is definitely initialized at entry only when initialized on every
reachable incoming edge. For each outgoing position track possible
states (empty or exact type). Stage replaces its state. Consume resets
all positions to empty. At a join take the union per position. A required
input must have the single expected type. A clean window requires only
empty states. Require this on entry to every I4 back-edge instruction,
even on final loop exit. Iterate from entry until no state changes, including loop
headers. Evaluate the requirements at the fixed point. An exceptional
exit unwinds the frame. It cannot turn a failed write into an initialized
local. Suspended normal continuation includes the result definition.
At joins with different live reference carriers, keep per-path root
information or normalize storage before a collecting transition.

**V-ROOT.** An executable check must either establish the safety condition
or retain a dynamic check. Array bounds, active variant, resource limits,
Host authority at use or export, installed access and cancellation remain
runtime obligations. Failure raises a defined fault with cleanup. Do not reject
a valid program merely because one path could trap. No producer field
may certify a raw pointer, a GC map, an omitted check or a JIT invariant.

## Optional metadata

**12.** The [extension records](bytecode/encoding.md#optional-sections)
are independently bounded. Section framing is always checked. With an
intact envelope, the consumer of optional contents validates those
contents before use. An absent or unusable diagnostic map cannot change
program behavior. Required installed capabilities always come from
executable records and the host.

### Executable origins and final PCs

Choose the diagnostic purpose before preparing execution. `Execution` uses
[lazy checked origins](bytecode/encoding.md#optional-sections), with no Watch
analysis. `Debuggable` verifies origins, locals and Watch liveness before
projection. `Tooling` (including export and rebuild) materializes checked
optional content before use. These choices never relax independent executable
verification or alter formats. A deferred or discarded map is not evidence for
a lossless export, edit or rebuild.

The selected image and epoch, function instance and logical PC are
always available. A suspended caller reports its call or Await PC.
Apply [diagnostic limits](error-reporting.md) to all reported data.
An optional source map associates a PC with an attached document and
half-open UTF-8 byte span. Synthetic positions need no source. Local
watches additionally require an initialized, live local in the indicated
bank and interval. Never expose stale or out-of-scope storage. A loop
update and its taken poll have distinct fault coordinates. A transformer
must relocate affected PCs or drop the corresponding diagnostic records.
Validate origin and watch positions against the executable instruction
boundaries already decoded for V-EDGE. A failed watch-state check or
watch analysis that exhausts its own resources disables watches according
to [F6](bytecode/encoding.md#optional-sections). Independently verified
program roots remain authoritative, including when the watch roots are
discarded.

### Reflection and publication

Reflective names and attributes describe only declared, accessible
members. Metadata cannot add access, a call target or a runtime type.
Check [reflection access](reflection.md#access-control) at the point of
use. Missing required metadata prevents that operation or requested
feature from being installed. The [reload section](bytecode/encoding.md#reload-contract)
supplies per-static commitments and extra structural layouts. Derive
other obligations from executable records and installed bindings. Apply
B3 identically with or without source. Never evaluate source predicates.

### Disassembly output

Display the owning module, concrete instance, signature, bank sizes and
logical word PCs. Preserve exact scalar widths, float bits, switch
destinations, extension operands and supplier-qualified targets. Render
source ranges and local names only as annotations. A disassembler must
resolve references within the selected image without executing it.
Print unreachable instructions and actual owner-qualified table indices.
Show [range construction](bytecode/instructions.md#ranges) as the actual
moves and MakeStruct, never as a derived loop or a source expression.
An interface descriptor names a slot. Never infer a unique runtime
target from it. Escape each untrusted name, path, URI, literal and
annotation separately, including controls, line breaks, delimiters
and bidirectional formatting characters. Preserve numeric identifiers
even for missing names. The [CLI contract](toolchain-tools.md#kbc-disassembly) owns selection,
output ordering, failure behavior and the limits of human-readable text.

## Current implementation

The [file reader](../../crates/kagari-bytecode/src/wire.rs) resolves the
[envelope and record pools](artifacts.md#current-executable-contract)
into [editable records](../../crates/kagari-bytecode/src/program.rs).
Admission checks the final graph and [instructions](../../crates/kagari-bytecode/src/word.rs).
An independently authored [chapter 14 package](bytecode/conformance.md#a-complete-standalone-package)
can run without source or reload data. Publication separately requires
a checked base [reload contract](bytecode/encoding.md#reload-contract).
The [patch reader](../../crates/kagari-bytecode/src/wire/patch.rs)
checks the predecessor and decodes the dedicated patch stream. The
[installation directory](../../crates/kagari-bytecode/src/patch.rs)
resolves both in-memory and binary changes for the same verifier.
Optional diagnostics may describe only some executable starts. The
[layout design](../plans/value-layout.md) owns machine-dependent storage.

### Character representation and validation

Semantic `BuiltinType::Char` lowers to explicit physical `ValueType::Char`, not
I32 or I64. MIR `Constant::Char`, bytecode `ConstantOperand::Char` and runtime
`Value::Char` retain the character domain. Constant-pool identity distinguishes
`'A'` from integer 65 and String `"A"`. Runtime storage reuses the scalar bank;
sharing storage machinery does not authorize character/integer substitution.
Slots, fields, arguments, returns and generic values retain exact-type checks.

The bytecode codec validates character constants without source analysis. Its
scalar encoding rejects surrogate values, values above U+10FFFF, overlong
encodings and oversized malformed payloads. Public/associated constant
metadata uses canonical `const-v1:char:` followed by exactly eight lowercase hex
digits for a valid Unicode scalar; declaration validation rejects alternate
spellings or mismatched declared types. In-memory scalar admission also rejects
surrogates, out-of-domain values and oversized payloads rather than truncating
high bits. Artifact loading independently verifies representations, semantic
contracts and operations; a source-side check or MIR seal cannot replace it.
Character comparisons do not make Char eligible for numeric conversion or
arithmetic instructions.

Cranelift does not currently execute Char bodies, including Char comparisons
whose result is bool. Unsupported JIT/AOT capability is rejected before native
entry; where the selected execution policy permits interpreter fallback, it must
be selected before any native effects. Char must not be reinterpreted as an i32
body to pass backend admission. Interpreter execution is not native support.

### Persistent static descriptors and transitions

MIR static descriptors and Compact [static rows](bytecode/records.md)
carry identity, type, mutability, access and supplier. A static operand
indexes the executing module's bindings. Imported rows bind to the same
installation cell as their defining row. Function-local cells also
restrict which bodies can use them.

The verifiers check the supplier, dependency, access, types and store
permissions at their respective layers. A Compact initializer has a
dedicated body role, zero parameters and the exact declared result type.
It cannot become an ordinary call target, entry or method implementation.

Static accesses are effectful: a load may initialize, call, allocate, mutate,
reenter or trap. Optimizers must preserve unused loads, branch reachability and
evaluation order. Assignment lowering accesses the static root before the RHS
to ensure initialization. For a direct compound update it loads the same cell
again after the RHS for the arithmetic operand. A projected update retains
the original object and resolves its projections after the RHS. Only a successful
computation reaches the checked store. See [static roots](value-semantics.md#static-roots).

The interpreter admits the fixed recipe's loaded module on its existing frame
stack, validates and roots the return through Ready commit, then retries the same
access PC. It does not reinterpret a recipe's function index in the current
caller generation, reevaluate RHS/index operands, or open another root session.
Normal calls still reject initializer entry. [Activation](module-activation.md)
and [failure semantics](failure-semantics.md#static-initialization-failures) own the
state machine and unwind behavior.

The [static artifact contract](artifacts.md#persistent-static-contracts)
defines what survives publication. A native path must preserve the same
initialization, store and fault order.

### Current in-memory shape

`CompactProgram` carries the resolved [integer overflow policy](value-semantics.md#explicit-integer-arithmetic),
root, module and function tables, optional entry and optional metadata.
Bit 31 of the manifest root word selects wrapping. Decode removes that
bit before validating the module index. The policy contributes to the
executable fingerprint and installed record matching.

`CompactModule` supplies dependencies, owner layout definitions, ordered
struct and enum operand type references, closed interface views, exports,
constants, statics, dispatch tables, Native imports and Host fields. Each
operand type resolves to its definition in the checked graph. For example,
two modules can put the same imported enum in different local operand
slots while sharing the same variant definitions. Editing a definition
requires re-verifying all instructions against that definition.
`CompactFunction` supplies identity, access, body role, signature,
slot types, outgoing bank sizes, words, switches and interface call sites.
Debug locations and watches are optional. Runtime prepares links and
native witnesses from independently verified facts.

### Iteration

A [concrete integer loop](bytecode/instructions.md#ranges) has no implicit
iterator calls. A protocol loop calls the selected `Iterable::iter` once and keeps its
`Iter` result live across pulls. Each method uses its own ordinary direct
or interface call. For a closed view returning a concrete cursor this can
be a dynamic conversion followed by a direct `next`. Sema checks sibling constraints.
Linked verification checks closed outputs and parent edges even when
an interface appears only in a value slot. Boxing preserves the exact
concrete receiver, not just its field shape or element width.

Core adapters such as `MapIterator` and bundled array, bounded integer range,
String and Std collection cursors compile to ordinary Script structs and
methods. Cursor invalidation is library policy, not a bytecode rule. The existing JIT
uses its normal interpreter fallback for unsupported iterator/control-flow bodies.
The semantic contract is in [builtins](builtins.md#iteration-protocols).

### Current suspension data

Future factories, Future/Task await and generic script spawn are implemented. The
[async executable contracts](../architecture/async.md#executable-contracts)
define the checked handoff.

Portable metadata identifies the checked Future and Task roles, native producers, factory
and private resume-body signatures, output type and suspension capability. Await
encodes operand and typed destination; the following PC resumes only after output
initialization. Independent verification derives initialized live slots, rejects
direct resume-body calls and non-suspendable resources, and permits rooted cursors.
`ClosureEntry` describes the checked capture prefix, not the capabilities
reachable from its values.

Independent verification derives one `ParkLiveness` record per `Await`, ordered by
the instruction's starting word PC (including a `Wide` prefix). Each record
also identifies the original decoded ordinal in its owning function. This
links the suspension to the verified operand and optional result definition
even when multiple awaits share a block or reuse a destination. Unreachable awaits
have empty live sets. A body without `Await` has no records and needs no backward
suspension analysis. All bodies still undergo control-flow, initialization,
debug-local and outgoing-window checks. These records are absent from `.kbc`.

The program mask describes reference locals needed after resumption. A result
write kills the old destination. The pending operand is independently rooted
and appears in this mask only if used again. A second, disjoint mask covers
debugger-only demand, including pre-instruction watches of the old destination.
Root every demanded managed edge, including each component root home,
and preserve aliases and slot positions across collection and restore.
A scoped or expired proxy is no reason to drop a program or Watch edge.
Synchronous calls have no suspension record. Their inputs, writes and watches
still affect earlier awaits. Equal words may share a range of suspension
sites within that verified body. An absent word means no demand. A Watch
of a scalar never creates a reference root, even at a partial word
boundary. If a later body loses its watches under F6, drop the earlier
debugger-only demand across the same product.

MakeFuture records a local private resume target, all captured arguments and the
nominal Future type. Verification requires exact physical/semantic capture types,
the completed output and a suspendable target, with initialized capture slots.
It allocates cold state without invoking the target. A Task role is valid for Await
but never MakeFuture. Both awaitable roles require exactly one output parameter,
exact operand and destination semantic types, and a suspendable caller. The same
checked liveness and resource facts apply to both; accepting Task cannot bypass
loan or mutation-guard checks.
