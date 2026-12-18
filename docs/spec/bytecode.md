# Kagari Compact bytecode

The verified executable uses `CompactOp(u32)` words, exact typed scalar and
reference banks, and bounded `.kbc` and `.kapp` delivery of the v2 ISA. [Artifact contracts](artifacts.md)
own the file envelope, source attachment and limits. This document describes the
current encoder, verified operands and Runtime handoff.

## Scope

This document defines:

- the semantic execution shape of bytecode
- the in-memory Rust model used by the compiler and VM layers
- the lowering boundary from IR into bytecode

This document does not define:

- the final on-disk `.kbc` binary encoding
- versioning and compatibility rules for serialized artifacts
- bytecode verification rules in full detail

## Design Goals

- keep bytecode as the primary interpreter target
- preserve a clean lowering path from non-SSA IR
- avoid coupling bytecode directly to AST or HIR structure
- keep the format compatible with SSA and machine-code backend work
- make VM execution straightforward and predictable
- represent direct Host field access explicitly
- carry enough metadata for hot reload validation and JIT lowering

## Position in the Pipeline

The lowering pipeline is:

1. source
2. syntax
3. HIR
4. verified concrete MIR
5. bytecode
6. VM execution

Optional backend paths include:

- verified MIR -> bounded MIR passes -> reverified MIR -> backend
- verified MIR + ABI/link descriptions -> JIT backend

Bytecode remains a first-class execution format when those backend paths are present.

## Character representation and validation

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

## Persistent static descriptors and transitions

MIR and bytecode carry semantic static descriptors, not synthetic constant
records. `StaticContract` identifies the declaration, supplier `ModuleIdentity`,
name, complete `Ty`, mutability and visibility. `StaticDescriptor<I>` also names
the supplier-local hidden initializer. A `LoadModule`/`StoreModule` operand is a
local descriptor-binding index, not a global cell address or the supplier's raw
module slot. Imported descriptors repeat the checked supplier contract; linking
binds them to the same installation cell.

Both verifiers independently check declaration/supplier identity, dependency
reachability, visibility, operand types and store permissions. The initializer
has a dedicated hidden module-level Function identity, zero parameters, no generic
parameters or suspension contract, and the exact declared semantic result type.
A matching physical register representation alone is insufficient. Initializers
cannot alias ordinary functions, inherent/trait table members or defaults, become
public callable entries, or be invoked through ordinary direct/indirect call
paths. These restrictions survive decoding without source analysis; only internal
initializer admission grants entry authority.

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

Native code generation does not execute statics. Its whole-call capability check
rejects unsupported static execution before entry; interpreter fallback must be
selected before any native effects, never after partial execution. Artifact
encoding and public ABI separation are defined in
[static artifact contracts](artifacts.md#persistent-static-contracts).

## Verified MIR Boundary

Checked analysis can contain valid source imports. The snapshot-owned CheckedProgram
checks every reachable module, and `lower_program_with_demands` produces a VerifiedMirProgram
with preserved module boundaries and declaration-to-module/function bindings.
IR verification checks every imported signature against its bound target and rejects
missing dependencies, unrelated modules, unresolved calls, signature
mismatches and conflicting layouts for the same nominal struct declaration.
Editing any module invalidates the program's verification and link bindings.

`lower_program_to_bytecode` borrows VerifiedMirProgram and accepts caller cancellation.
It returns an immutable `VerifiedBytecodeProgram` retaining the verified graph:
one root ModuleRef and a stable vector of BytecodeModule members. Each
member stores its dependency ModuleRefs. Module identities are unique; all members
must be reachable from the root. Calls to dependencies use
`ModuleFunction { module: ModuleRef, function: FunctionRef }`, scoped to that program.
Verification checks dependency reachability, target signatures, shared nominal layouts
and consistent host contracts. Unused imports remain linked but execute no code.
The unit-only `lower_to_bytecode` rejects source dependencies with UnlinkedSourceModules;
it cannot discard dependencies to form a standalone artifact.

`lower_to_mir(checked, options)` returns an immutable `VerifiedMirModule`.
`lower_to_bytecode` accepts only that handle. An optimizer or inspection tool can
consume it with `into_unverified()`, modify the resulting `MirModule`, and call
`verify_mir(module, cancellation_token)` to obtain a new verified handle. There is
no unchecked bytecode-lowering entry point.

Verification checks instance identity and uniqueness, direct-call targets and
signatures, parameter/local layout, operand annotations, operation representations,
return and branch types, block targets and terminators, debug-table alignment,
readonly access, and conservative instruction effects. Standard calls and numeric
operations share representation contracts with the bytecode verifier; intrinsic
arity comes from the standard declaration table. IR rejects unsupported indirect
calls. The declared entry block is emitted first, even when its arena index is
nonzero; branches use offsets computed in that same emission order.

Every bytecode function ends in an explicit `Return`, `Jump`, `Branch`,
`PredicateBranch`, or `Unreachable`. An empty function or a final ordinary operation
cannot implicitly return `Unit`; the verifier rejects fallthrough before artifact construction or
runtime loading. If a verified execution ever reaches the end without a terminator,
the runtime treats that as an engine invariant failure.

IR struct construction names a nominal declaration and provides each field slot
exactly once. Ordinary field operands contain a declaring struct identity and a
slot, with no field-name fallback. The module carries checked layouts with field
identities, concrete ABI types and writeability. Operand representations are derived
from those types. Verification rejects duplicate or
malformed layouts, absent owners, invalid slots, missing/duplicate initializer
slots, mismatched operand representations and writes to read-only fields.
Initializer expressions retain source evaluation order; bytecode emission arranges
their already-computed values in declaration order. Run the `layouts` example in
`kagari-compiler` to inspect this boundary without runtime registration.

Bytecode carries the same verified `StructLayout` records. `StructId` indexes
this version's layout table; a field operand is `FieldRef { structure, slot }`.
`MakeStruct` carries a layout ID and positional slot operands, with exactly
one value per layout slot. The old field table, field-name operands and named
initializer records are removed. Artifact verification independently checks the
layout identities, field count, slots, representations and write permissions.
Executable aggregate identities use one top-level declaration segment with occurrence
zero. Field and variant identities append one member segment, also with occurrence
zero. Extra parent segments and recovery-only duplicate identities are rejected by
both IR and bytecode layout verification. HIR retains duplicate identities for
diagnostic recovery, but they cannot reach execution.

Interface allocation uses `MakeInterface` with a declared implementation
and ordered arguments. A construction selected through a generic bound
must resolve to its checked implementation or an existing view before
execution. MIR keeps the receiver and result types. Compact uses a
module-local table index and verifies the actual operand through slot flow.
Both independently check the exact receiver and applied interface after
substitution and projection normalization. For example, boxing
`ZipIterator<L, R>` as an Iterator of pairs must prove both components of
`(L::Item, R::Item)`.

A generic implementation's construction evidence includes the required
operations and nested constructions. Each distinct fixed requirement after
normalization has one selection. For an already boxed bound receiver a
checked identity or parent view supplies the slots of that view. For
example, a boxed map adapter over an `Iterator` value still calls its
upstream `next` through that value. Separate implementations on the
same receiver still require selections. Missing, duplicate, forged or
unrelated evidence fails verification, even on a trait with no methods.
The canonical update inventory retains the selected implementation,
arguments and complete evidence tree. Generic templates alone
do not grant executable coverage. The runtime checks the receiver,
retains the selected generation and preserves roots, trap order and
cancellation.

The [retained-demand inventory](module-activation.md#retained-demand-coverage-and-bounds)
can also carry a construction after its last originating body disappears.
Each independent selection must be a distinct declared construction.
MIR checks the applied implementations against the module inventories.
Compact requires the supplier's physical tables for the root and all
declared bounds. An importer alias alone cannot satisfy that check.
The witness is subject to the same linked proof and delivery commitment
as a construction on a body. A preoptimization edge left by a dead
instruction alone does not certify a physical table.

Interface calls use a dedicated `CallTarget::InterfaceMethod` containing the
trait owner's module slot, applied interface identity and declared method
ordinal. IR and bytecode verification check the trait signature, physical
argument/result types and dependency reachability. The runtime checks the
object's exact interface identity and full nominal method ABI, then enters the
implementation's retained version on the same explicit frame stack.
Executable method slots carry `CallableTarget::Script(FunctionRef)` or
`CallableTarget::Native(NativeImportId)`, scoped to the implementation module.
Verification checks the exact implementation identity, concrete arguments, binding
and normalized method signature. Native targets enter a rooted callable frame and
use the same bounded continuation/callback driver as direct native imports.
They do not require a fabricated script body. The frame pins the implementation
generation until return and preserves execution storage checks and cooperative cancellation.

MIR records each concrete native interface target with its complete native import
contract. Bytecode lowering consumes these verified applications; it does not
rebuild a native method signature or choose its callback dependencies.

Native imports may carry ordered, statically selected trait-member dependencies.
The declaration owns each receiver/interface/member requirement; its concrete
application records target identity, type arguments, implementation kind and full
signature. Program verification reproduces the selection from checked portable
implementation facts and requires a matching executable target in the dependency
closure. Native code requests a slot with the complete argument list. The shared
driver checks arguments and results and pins the selected implementation version.

Public and private aggregate layouts must match the owner's declaration,
including exact member identities, order, permissions, variant shapes
and types. Local checks perform substitution. An open MIR declaration
template can still contain a projection. Linked verification checks
every closed field and variant payload against its exact normalized
type in the admitted dependency scope. Examples include `C::Iter` and
a callback of type `fn(I::Item) -> bool`. This applies to owned and
imported instances even when no instruction reads the member. For each
closed layout, prove every bound on the declaration independently of
which projections occur. Validate nested interface values in the layout
arguments, including parameters unused by fields or variants. Only
closed layouts can supply executable operands.
The VM checks the actual receiver's retained layout before slot access. Reflection
resolves names explicitly from this metadata and shares the checked write path.

Locals and temporaries must be initialized on every reachable predecessor before
use. This is a fixed-point analysis for non-SSA IR, including loops and merge
temporaries written in separate branches. Structural and type checks include
unreachable blocks, while definite initialization concerns reachable execution.
Only parameter locals begin initialized. A loop backedge cannot initialize a
value for its first iteration.

Counts are checked before conversion to bytecode ID widths. Verification observes
analysis cancellation, including public-template indexing and each layout/member
comparison, and caps its block/value dataflow matrix at 64 MiB. Failures
carry `KG_IR_*` codes, function/block/instruction positions and available source
spans. During source compilation, encoding or verification-state limits become
`E0503` diagnostics.

This boundary validates declared layouts but does not yet prove the exact nominal
type of every heap-valued operand. Runtime host calls validate nominal object types
against their linked declarations; ordinary script call operands still carry representation contracts.
Struct fields carry complete nested types. Allocation and replacement validate
nominal layouts and nested tuple/container values before committing; operand
verification still checks physical representations rather than proving nominal flow.
Untyped host container mutations do not maintain a permanent element-type invariant.
The artifact loader runs bytecode verification independently. The MIR seal is
neither serialized nor a substitute for artifact validation. MIR supplies logical
root/liveness facts; native physical maps remain a backend responsibility, and
unsupported GC-bearing native functions use interpreter fallback.

## Execution Model

Kagari bytecode uses one function-local logical `Slot` namespace for parameters,
source binding homes and temporary values. It is not a stack-machine format.
`Slot` wraps u32; `Slot::new(usize)` uses checked conversion and panics on overflow
rather than truncating. Compiler/verifier/codec limits bound counts before execution;
`BytecodeFunction::slot_count` is u32, not a sum of two u16 storage counts.

MIR retains separate semantic locals and temporaries. Compiler bytecode lowering
projects their full contracts into this unified namespace; it does not replace
MIR's model or make a physical representation sufficient evidence for aliasing.
Runtime preparation separately maps logical slots to scalar/managed bank locations.
Machine-code backends still consume verified MIR, not interpreter slot placement.

`metadata.parameter_slots[arg_index]` explicitly selects each parameter's home.
The homes must be distinct, in range and agree with `metadata.params` and retained
semantic parameter facts. They need not be the first N slots. Only admitted
parameter homes start initialized; ordinary operations read inputs before defining
their output, including when the destination is also an input.

`metadata.self_tail_calls` is an optional, strictly increasing list of executable
Call PCs eligible for scalar self-tail reuse. Each named site must directly call
the same function in the same module, followed immediately by Return of precisely
that call's destination (including the matching Unit form). Parameter/result
contracts, initialization and ordinary instructions remain independently verified.
The entire frame layout and result must be scalar; protocol adapters,
suspendable functions, closure/resume entries and static initializers
cannot carry these candidates. No actual control-flow edge may enter the following
Return independently; an optional target summary cannot establish that condition.

Candidates retain their ordinary Call/Return pair, origins and debug metadata.
An empty list is valid and does not assert that no source expression is in tail
position. Compiler recognition starts with the strict checked-MIR terminal pair;
merged results and adaptations can retain ordinary behavior. Runtime preparation
may consume the verified facts to prepare reuse, but the marker alone does not
authorize bypassing observation, cleanup, current-target selection, argument
snapshot or execution-boundary contracts. The file codec retains candidate PCs
without source or MIR analysis during loading.

The bounded CFG verifier checks synchronous and suspendable functions: reachable
predecessors meet initialization by intersection, writes invalidate old semantic/
constant/access facts, and joins conservatively retain shared facts. A backedge
cannot initialize a value for the first iteration. Structural/type checks also
cover unreachable code. Exhausting a verification budget rejects the input.

### Semantic projection and placement

`FunctionMetadata::semantic` is `BytecodeSemanticSlots`, with `generic`,
`protocol_adapter`, parameter-indexed `params`, `result` and logical-indexed `slots`.
It preserves full `Ty` facts, including nominal arguments, reference access and
narrow numeric widths, separately from `metadata.slots: Vec<ValueType>`.
Missing annotations do not become unchecked `Any`; generic representations require
scoped generic facts. Capture-cell slots retain a managed representation even when
their semantic type describes scalar contents. Readonly-weakening moves and
managed/cell/call/await snapshots keep their independent checks.

Initial compiler placement uses MIR local homes followed by temporaries. Bounded,
block-local selection forwards proven stable scalar reads and redirects an eligible
scalar producer's sole adjacent assignment into its binding home only when full
types and required debug states agree. For example, `x = x + y` may become one
checked operation with `dst=x`: it reads both inputs, computes, and commits only
on success. Overflow leaves the old `x` intact. Calls, awaits, managed/cell writes
and Host field operations are not redirected by this pass. Uncertain snapshots stay
explicit `Move` operations. Final PCs, branch targets, debug ranges and origins are
repacked after selection; unused temporary slots are removed.

A uniquely defined numeric constant may feed supported immediate operands across
blocks if its next retained instruction is a home initialization with the same
literal, complete semantic type, source span and compatible debug state in the
same block. This retained initializer anchors the original load's source observation
before every use; selection does not move it across an effect or onto another path.
Otherwise constant selection requires the existing block-local observation proof.

Runtime physical reuse is a separate bounded preparation step. CFG liveness,
parameter entry and retained binding availability contribute conservative intervals.
Disjoint scalar lifetimes may share a physical location; managed slots currently
keep distinct locations. Debug bindings map to logical slots, not permanent mirror
storage. Exhausting allocation's budget declines reuse without weakening verification
or changing the final instruction boundaries. See
[public frame access](execution.md#public-frame-access).

## Module Layout

The module model is:

```text
BytecodeModule {
  identity: ModuleIdentity,
  source_name: String,
  functions: [BytecodeFunction],
  module_slots: [ModuleSlot],
  constants: ConstantPool,
  types: TypeTable,
  host_fields: [HostFieldRef],
  public_items: PublicItemTable
}
```

Bytecode modules carry both executable instruction streams and the metadata needed to validate execution against the runtime, host registry, and hot reload coordinator.

Each function contains:

```text
BytecodeFunction {
  id: FunctionRef,
  identity: ConcreteFunctionIdentity?,
  name: String,
  parameter_count: u16,
  slot_count: u32,
  instructions: [BytecodeInstruction],
  metadata: FunctionMetadata
}
```

Function metadata includes:

- source span table, if available
- parameter and return layout
- logical slot representations and full retained semantic projection
- explicit argument-to-slot parameter homes
- mandatory semantic-origin-to-final-PC mapping and actual-origin selections
- effect summary
- safepoint metadata
- public ABI fingerprint, when public

## Implementation status

`kagari-bytecode` owns the [program model](../../crates/kagari-bytecode/src/program.rs),
[word encoding](../../crates/kagari-bytecode/src/word.rs),
[wire format](../../crates/kagari-bytecode/src/wire.rs) and
[independent verifier](../../crates/kagari-bytecode/src/verify.rs). Compiler emission
consumes verified MIR. Runtime links verified products to actor dispatch state.

## Operand Model

Bytecode operands are compact index-like values.
The operand model includes:

- `Slot`
- `ScalarOperand::Slot(Slot)` or `ScalarOperand::Constant { constant: ConstantId, ty: BuiltinType }`
- `ModuleSlot`
- `JumpTarget`
- `ConstantId` into the module's canonical `ConstantOperand` pool
- `CallTarget`
- `FunctionRef`
- `NativeImportId`
- `RuntimeHelperId`
- `TypeId`
- `HostFieldId`
- `FieldId`, if ordinary script fields are indexed directly

Rust representation types are implementation-defined.
Operands must not require runtime string lookup in ordinary compiled execution paths.

String names are valid in debug metadata, diagnostics, or early implementation placeholders.
They do not identify fields, call targets or types during compiled execution.

## Instruction Families

The bytecode instruction set covers:

- `LoadConst`
- `Move`
- unary arithmetic and logical operations
- binary arithmetic and comparison operations, including `BinaryOperands`
- `PredicateBranch` for a comparison used only to select control flow
- `Call`
- `Jump`
- `Branch`
- `Return`
- `Unreachable`

The complete bytecode instruction model also includes:

- aggregate construction
- ordinary script aggregate access
- direct Host field access
- interface dispatch or helper calls, when needed
- runtime helper calls
- module slot load/store
- type checks and downcasts

## Core Instruction Shape

The core instruction set has this shape:

```text
LoadConst dst, const
LoadModule dst, slot
StoreModule slot, src
Move dst, src

Unary dst, op, operand
Binary dst, op, lhs_slot, rhs_slot
BinaryOperands dst, op, lhs_operand, rhs_operand
PredicateBranch op, lhs_operand, rhs_operand, negated, then_target, else_target

Call dst?, callee, args
Jump target
Branch cond, then_target, else_target
Return value?
Unreachable
```

Value operands and destinations use `Slot`; `BinaryOperands` and
`PredicateBranch` use the explicit slot-or-typed-constant form. Control flow remains
explicit. `BinaryOperands` computes a numeric result (including numeric comparisons)
into a slot. `PredicateBranch` publishes no Boolean value: it evaluates its original
comparison, applies `negated` to that Boolean, then selects the corresponding arm.
It supports equality, identity equality and ordered comparisons under the ordinary
comparison contracts, not a special loop instruction.

Polarity is not predicate inversion. For example, `!(a < b)` is not rewritten as
`a >= b`: with NaN, the former is true and the latter false. Operand order, exact
numeric widths, primitive protocol eligibility and statically known object identity
categories remain independently checked for the new forms.

Compiler selection combines only control-only, single-definition comparisons and
eligible `Not` chains with compatible debug states and no intervening retained
operation. A Boolean stored in a source binding or used as data remains a value.
Selection does not fuse instructions during runtime preparation.

## Aggregate Instructions

Bytecode distinguishes ordinary script-owned aggregate access from direct Host field access.

Ordinary aggregate instructions:

```text
MakeTuple dst, elements
MakeArray dst, elements
MakeClosure dst, function_ref, captures
MakeCell dst, initial_value
ReadCell dst, cell
WriteCell cell, value
MakeStruct dst, type_id, field_values
ReadField dst, base, field_id
WriteField base, field_id, value
ReadIndex dst, base, index
WriteIndex base, index, value
```

These instructions apply to script-owned values or runtime-managed aggregates.
They must not silently become reflection over host-owned Rust state.

`MakeClosure` binds ordered capture values to a verified function slot. Indirect
closure calls carry a physical parameter and result contract; the runtime checks
the stored function against that contract before entering its frame. Capture
cells preserve writes to lexically captured `var` bindings and are traced by the
same non-moving GC as other script objects. A closure retains its linked program
version, including the dependency set used by subsequent calls. Invalid slots,
capture counts and slot types are rejected during bytecode verification.

## Host Field Instructions

Each operation names one declared field on a direct Host handle:

```text
HostGetField dst, receiver, field
HostSetField receiver, field, value
```

`field` is a module-local `HostFieldId` indexing `BytecodeModule::host_fields`.
The indexed `HostFieldRef` names the exact field declaration under its Host type
owner. Its type and access come from the checked external `TypeDeclaration`, not
from a duplicate descriptor, debug name or runtime registry slot.

Verification requires an in-range field ID, exact resolution in the owner schema,
and visibility from the accessing module. A get requires readability; a set
requires mutability. The receiver slot must be `HostHandle` with the exact
nominal Host owner type. The result or input slot must match the precise field
semantic type and its physical representation. Ordinary initialization and flow
checks apply to the receiver and set input; a successful get defines its result.

Linking independently requires the matching installed schema and field binding
before publication. Execution checks the live handle (including readonly capability
for a set) and uses the linked callback under a scoped borrow. A set has no
implicit get or dirty record. For a chain such as `player.stats.hp = next`, an
intermediate `HostGetField` can produce another registered Host handle for the
final `HostSetField`; managed aggregate projections use their own instructions.
There is no compound Host field instruction or nested Host view.

## Calls and Helpers

Calls distinguish:

- direct script function calls
- indirect slot-based calls (`CallTarget::Slot` and the typed
  `CallTarget::ClosureRegister` variant, whose `register` field is a `Slot`)
- host function calls
- runtime helper calls
- standard intrinsic calls with verified argument and result representations
- verified interface method calls

The `CallTarget` model records this distinction.

In compact bytecode, `CallHelper` targets an exact module-local `PartialEq`,
`Hash` or `Debug` protocol helper under the caller's code lease, not a named
script body. Intrinsic `Hash` and `Debug` interface tables require the matching
wrapper identity, receiver and result (`i64` and `String`, respectively).
For example, boxing `List<i8>` as `Debug` also requires evidence for `i8: Debug`;
the bridge does not grant that capability on its own.

Host calls and runtime helpers remain explicit because they can:

- trap
- allocate
- trigger declared interface checks
- become safepoints
- enter frame-scoped host borrow guards
- interact with hot reload metadata

## Effect Metadata

Instructions and instruction families are classifiable by effect.

Effect flags include:

- `may_allocate`
- `may_trap`
- `may_call_host`
- `may_access_reflection`
- `may_mutate_script_heap`
- `may_mutate_host_state`
- `may_suspend`
- `is_safepoint`

Effect classification:

```text
Move            value transfer; retain semantic/access checks
Binary          may_trap for checked arithmetic or invalid operands
BinaryOperands  same checked numeric semantics as the corresponding binary operation
PredicateBranch comparison contract plus explicit control transfer
MakeArray       may_allocate, is_safepoint
Call host       may_call_host, may_trap, is_safepoint
HostGetField    may_call_host, may_trap, is_safepoint
HostSetField    may_call_host, may_trap, may_mutate_host_state, is_safepoint
```

This metadata supports:

- bytecode verification
- interpreter resource accounting
- GC safepoint handling
- host interop safety
- JIT lowering
- optimization passes over IR or bytecode-like forms

## Verification Requirements

The bytecode verifier checks:

- logical slot indices/counts/layouts agree and are in range
- explicit parameter homes are distinct, in range and type-compatible
- reads are definitely initialized along every reachable predecessor
- semantic/access/constant facts follow writes and conservative CFG joins
- mandatory origin mappings cover final PCs in order, with explicit actual-origin
  disambiguation for many-to-one groups at the artifact boundary
- jump targets point to valid instruction boundaries
- functions return values compatible with their declared return type
- instruction operands match the expected type layout when type metadata is retained
- private core Native helpers require the declaring module as caller and exact
  semantic argument/result slots in addition to ordinary Native import checks
- field writes and semantic reference access respect their checked writability
  contracts; source `val` / `var` binding rules remain owned by source/MIR checking
- Host field IDs resolve in the checked owner schema and satisfy the
  [Host field operand and access checks](#host-field-instructions)
- public function signatures are concrete and ABI-supported
- private trait contracts have local canonical identities and do not duplicate
  public trait ABI records; host trait tables match the defining public or
  private method contract before publication
- local interface implementation tables match the defining public or private
  trait method roster and substituted signatures before their method slots can
  be used as executable bound evidence
- concrete host trait arguments satisfy every applied trait bound through
  exactly one matching script interface table or host trait table in the
  executable dependency closure. Matching uses declaration identity, ordered
  type arguments, generic substitution and recursive implementation bounds.
  Artifact verification caps the implementation catalog, candidate checks and
  proof depth; exhausting any limit rejects the product before execution
- modules in one dependency closure agree on each host type identity, symbol
  and executable declaration before runtime binding

Verification rejects malformed bytecode before execution.
Runtime checks are still required for host object liveness, dynamic index validity, declared access, and host-side invariants.

## Hot Reload Metadata

Bytecode modules are reload-aware.

Module metadata includes:

- module identity
- module epoch
- dependency identities and epochs, if needed
- public function ABI fingerprints
- referenced type fingerprints
- referenced host function fingerprints
- referenced Host schemas and exact field identities

Reload validation happens before publishing a new module epoch.
Failed validation must not replace the currently active epoch.

Existing active calls continue with the bytecode and metadata of the epoch they entered.
New calls use the latest successfully published epoch.

## GC and Safepoint Metadata

`RootSlotLayout::slots` is the verified, function-wide conservative logical root
layout derived by `RootSlotLayout::from_types(metadata.slots)`. Every representation
whose `ValueType::may_contain_gc_reference()` is true appears exactly once in
ascending logical slot order; extra or missing entries reject verification.
This portable layout currently selects `HeapObject` and `Generic`; scalar, string
and host-handle representations do not appear in that logical list. Runtime frames
separately trace the whole managed bank, including strings/host descriptors and
suspended callers, with complete checked identities.
Physical scalar reuse does not rename the portable logical root contract.

Additional GC and safepoint metadata planned for later backends includes:

- which logical values contain GC-managed references at safepoints
- which logical values contain Host handles
- which Host capabilities must not cross suspension points
- call boundary metadata for host calls and runtime helpers

Machine-code backends require equivalent stack maps or root maps.
Bytecode must not hide value liveness or helper boundaries that those backends need for equivalent root maps.

## Debug Metadata

Bytecode supports source mapping.

Debug metadata includes:

- instruction-to-source spans
- line table entries
- safe debug point markers
- local variable names and live ranges
- parameter names and live ranges
- captured binding names and locations
- frame layout metadata
- function names and module names
- type names for diagnostics

`LocalLiveRange { slot, binding, name, span, start, end, ty, is_parameter }`
separates source binding identity from its logical execution home. Ranges are
half-open final-PC intervals; runtime preparation includes retained availability
when allocating physical storage. A name does not reserve a permanent physical slot.

Optional debugger records are not execution type authority and may be stripped.
Mandatory origins below are a separate executable contract, not optional debug data.

## Executable origins and final PCs

`FunctionMetadata::origins` is indexed by semantic origin ID: compiler output retains
the function-local MIR emission ordinal (instructions and terminators). Each
`InstructionOrigin { instruction, span, line, column }` maps that origin to a final
executable PC and retains its own diagnostic coordinates. The nonempty bounded
mapping is nondecreasing, covers every final instruction without gaps and contains
no out-of-range PC. Several origins may map to one selected instruction; an origin
ID must never be interpreted as a PC merely because its number is in range.

`instruction_origins: Vec<usize>` selects exactly one actual origin for each
many-to-one PC group, in PC order; a unique-origin PC needs no selection entry.
`FunctionMetadata::instruction_origin(pc)` resolves this actual origin, not the
first removed transport alias. Canonical encoding/decoding rejects missing or
invalid disambiguation independently of source and optional debugger metadata.
For example, if a removed outer read and a retained negation share a PC, overflow
must identify the negation's span, not whichever record came first.

Interpreter traces use the selected origin of the actual final PC. Native polling
and trap records carry MIR origin IDs and runtime maps them to final PCs while
retaining the exact native origin. Missing line/column information stays missing;
it is not borrowed from another origin sharing that PC. These facts survive
source-free loading and optional debug stripping. See [error reports](error-reporting.md#bounds-versions-and-source-positions)
and [AOT validation](aot.md#bundle-and-trust-contract).

## Disassembly output

[`kg inspect`](toolchain-tools.md#kbc-disassembly) renders the complete current
instruction model from a [fully validated artifact](artifacts.md#offline-disassembly-validation).
Both output modes identify the delivery kind, root, entry, linked modules,
external suppliers and executable fingerprint. Full output adds referenced
descriptors and selected function bodies. Directory mode adds compact headers.
A global function slot is valid only within this resolved graph.

### Instructions and artifact-local references

Every selected instruction is printed once in stored order, including unreachable
instructions. Its number is the **zero-based function-local word PC**.
A multiword instruction advances the PC by its encoded width. Decimal PCs
have at least four digits and expand as needed. Relative jumps retain their
signed word offsets across package relocation.
Explicit mnemonics and operands distinguish instruction variants and nested
call/numeric/iteration operations, including unified slots, typed constant operands,
predicate polarity, branch arms, optional
results, ordered arguments, captures, generic arguments and member ordinals. There
is no execution, optimization, control-flow restructuring or inferred callee body.

References retain artifact-local owning-module/table slots beside resolved portable
names and types. For example, `@1:const#2` addresses module 1's constant slot 2,
not slot 2 in the function's current module. Process-local definition IDs are not
artifact offsets. Referenced constants, layouts, interfaces/trait contracts, Host fields,
native imports and module slots (including their descriptor dependencies) are
printed once per output operation in module/category/slot order. Unrelated tables
are not dumped; calls do not recursively expand callee bodies. Interface dispatch
shows its declared member/signature without inventing a concrete receiver target.
Native imports describe declared call contracts, not provider implementations.

Host field operands print `@<module>:host_field#<slot>`. The descriptor identifies
the portable field and reports its type and declared access from the retained owner
schema. Rendering does not consult a runtime binding or infer the live receiver's
capability.

Constants retain their stored type. Every `f32`/`f64` constant includes its exact
hexadecimal bits beside decimal text, preserving signed zero and NaN payloads.
Large strings are emitted at their pool entry rather than repeated at each use.
Artifact-owned names, strings, URIs and diagnostics are escaped so they cannot
inject instructions or terminal controls. Quoted text escapes quotes, backslashes,
newlines, tabs, other controls, Unicode format/bidi controls and line/paragraph
separators while retaining ordinary Unicode text. Name components requiring quoting
are escaped individually; displayed names are not the raw CLI selector syntax.

### Execution facts and debug annotations

Headers prefer retained semantic signatures and concrete instance arguments;
missing signature facts are explicitly labeled `physical(...)`. Full bodies list
every logical `sN` slot with separate physical representation and retained semantic
type, or `semantic=unknown`. Unknown does not mean `Any`, and `heap_object` does
not identify a nominal source type. Root slots and retained generic/protocol-adapter
contracts are shown separately.

Entry mappings are `argN -> sM`, read from `metadata.parameter_slots`, not inferred
from a slot prefix or debug parameter flags. A subsequent `move s3, s0` transfers
a value; it does not establish a permanent alias or move a binding name from `s0`
to `s3`. The listing shows logical slots, not runtime bank offsets or native registers.

`recorded_effects` lists set `FunctionMetadata.effects` fields in this order:
`reads_local`, `writes_local`, `reads_module`, `writes_module`, `reads_aggregate`,
`writes_aggregate`, `reads_path`, `writes_path`, `allocates`, `calls`,
`touches_runtime`, `may_trap`, `may_suspend`; the empty set is `[]`. The legacy
summary names `reads_path` and `writes_path` do not imply path opcodes. These are
recorded summaries, **not recomputed transitive effects**, permissions, purity or
execution-cost guarantees. An unset bit does not prove callees cannot allocate or
mutate. The separately displayed `may_suspend` is an execution-entry fact, not
proof of a particular original source spelling of `async`.

Debug annotations are optional and nonauthoritative:

- Locations are associated by explicit `instruction_offset`, not metadata vector
  position. Unsorted records work; multiple matching locations/points are retained
  in stable order and marked ambiguous rather than silently overwritten.
- Binding names annotate their `LocalLiveRange::slot` (`sN`) only within half-open
  `[start, end)` final-PC ranges. Overlapping names remain visible and ambiguous.
  Generated `argN` and `sN` labels remain usable when names are absent. Capture names
  do not imply a slot mapping that the artifact does not retain.
- Debug types, parameter flags and copied frame layouts cannot override execution
  metadata. Verification does not promise sorted/unique records, nonoverlapping
  names or agreement between debug claims and executable facts; disagreement is
  not a new renderer-specific validation failure.
- URIs, line/column values, source byte offsets/spans and source-module references
  come only from retained metadata. Missing line information uses available byte
  offsets/spans as such, never guessed line numbers. A default empty span is
  unknown. No source path is opened and no server is contacted.
- Missing/stripped debug data does not prevent inspection. Per-function metadata
  is inspected independently of the optional envelope debug section.

Output is deterministic for the same artifact and options, independent of fresh
process-local IDs, hash-map iteration, current directory and runtime registration.
It is human-readable text, not a stable machine protocol or a source/text round
trip. See [inspection ownership and design references](../architecture.md#offline-bytecode-inspection).

## Artifact Tables

The `.kbc` artifact is organized around compact tables rather than repeated inline strings.

Logical tables:

- constants
- functions
- module slots
- types
- host functions
- runtime helpers
- Host field references
- public items
- debug metadata

The binary encoding is a versioned artifact detail.
The logical separation is reflected in the in-memory model so the artifact format can evolve without changing bytecode semantics.

## Current in-memory shape

`CompactProgram` carries the resolved [integer overflow policy](value-semantics.md#explicit-integer-arithmetic),
module/function tables, public exports, executable source anchors and update
evidence. In both the canonical KBC2 graph and packed delivery manifest,
bit 31 of the root word selects wrapping. A clear bit selects checked
arithmetic, preserving existing checked product bytes. Decode removes the
tag before validating the module index. No in-memory reference carries it.
The policy contributes to the executable fingerprint. Library pools contain
only records demanded by exact digest, with no independent execution policy.
The same record can serve both builds when its bytes agree.

Each `CompactModule` has its own exact declaration,
layout, constant, static, vtable, Native import and Host field tables. Each
`CompactFunction` supplies its verified identity and semantic signature, type for
each slot, outgoing bank sizes, Compact words and origin data. The Runtime prepares
links and native witnesses against these independently checked facts before entry.

### Outgoing argument windows

Outgoing slots are separate from local operands and debugger bindings. For a
window-consuming instruction, verification requires every input to have been
staged with its exact type on all incoming paths. A successful consume invalidates
both outgoing banks in full, including extra staged slots and the case of zero
inputs. Reading an old argument requires staging it again. The contents of an
invalid slot are unobservable. The [Runtime](../architecture/runtime.md#values-and-roots)
owns physical storage and root retirement.

For a nonempty reference array, including the temporary in `StrConcatN`,
a base below the reference local count selects consecutive locals. Every
element must be local, exactly typed and initialized on every incoming
path. Both outgoing banks must be clean. The range is read in order
before publishing the result and remains rooted through allocation and
live across any preceding suspension that reaches this use. All other
array inputs use the staged window. Empty arrays require base zero.

## Relationship to IR

Bytecode is the flattened interpreter target of verified MIR.

IR is responsible for:

- explicit basic blocks
- control-flow structure
- language-to-execution lowering
- future SSA transition points

Bytecode is responsible for:

- linear instruction streams
- VM-friendly operands
- the direct execution contract for the interpreter

This means bytecode is not the only internal execution representation.
IR remains the better place for control-flow construction and future optimization work.

## Block Flattening

IR uses basic blocks.
Bytecode uses a linear instruction stream.

The lowering rule is:

- choose a block order
- emit each block's instructions into a flat instruction list
- map each `BlockId` to a `JumpTarget`
- rewrite IR terminators into bytecode jumps and branches

The `JumpTarget` representation used by the VM is final-instruction-stream based,
not block-ID or semantic-origin based. Selection repacks PCs after removing eligible
transport or selecting predicates/constants; it then rewrites all branch arms,
origin mappings and optional debug offsets/ranges.

## Constant Handling

`LoadConst` carries a `ConstantId`, indexing the owning module's portable
`ConstantOperand` table. Lowering deduplicates constants by tag and exact payload;
float payloads use bit equality, preserving signed zero and NaN payloads. The
verifier rejects out-of-range indices, duplicate pool entries and destination
representation mismatches. Semantic integer-range analysis reads the indexed
operand. Artifacts serialize indices and portable constants, never runtime handles.

`ScalarOperand::Constant { constant, ty }` also references this pool, retaining the
complete numeric `BuiltinType` rather than just a shared physical carrier. Validation
checks canonical pool tag, width/range and operation contract. For example, an i8
operand must fit i8 even though its pool carrier is `ConstantOperand::I32`; float
operands preserve exact f32/f64 bits. Unit, Boolean and string constants are not
numeric constant operands.

Compiler selection removes only eligible single-definition, block-local numeric
loads whose uses accept constants and whose debug states agree. It does not absorb
cross-block hoisted constants or mandate a literal/immediate byte encoding.

Runtime preparation embeds scalar payload bits in physical scalar operations.
For `BinaryOperands` and numeric `PredicateBranch`, immutable function-owned scalar
sites resolve bits, operand orientation, the existing shared numeric kernel and the
store/branch destination once. Execution does not look up the constant pool or
reimplement numeric semantics. Other predicate categories retain their ordinary
checked comparison path.

Strings are materialized lazily in a runtime-local cache owned by the loaded
module version; subsequent loads copy its compact Value. The GC traces these
cache entries with the program graph. Escaped rooted strings remain valid when
an obsolete cache is reclaimed. Independently loaded runtimes share immutable
verified code but have separate constant storage. Dynamic interning is not required.

This does not mean that `const` items produce heap-backed frozen objects.
Aggregate runtime values are built through explicit construction instructions.

## Worked Examples

The examples below show the execution shape.
Opcode spelling is implementation-defined when the semantic behavior is unchanged.
Literal operands shown on `LoadConst` are shorthand for constant-table indices.

### Example: Simple Arithmetic

Source:

```kagari
fn add(a: i32, b: i32) -> i32 {
    val c = a + b;
    c
}
```

The important semantic steps are:

1. read the admitted parameter homes for `a` and `b`
2. compute checked `a + b`
3. publish the result into `c` only on success
4. return the result

The bytecode shape is:

```text
# entry: arg0 -> s0, arg1 -> s1
Binary     s2, Add, s0, s1
Return     s2
```

In this shape:

- `s0` and `s1` are the explicitly mapped homes of `a` and `b`
- `s2` is the home of `c` in this illustrative selected form
- no separate local read/store opcodes or intermediate Boolean/transport values
  are required; a retained debug-state distinction may still require a `Move`

These are schematic execution shapes, not a promise of exact compiler instruction
counts or slot numbers. Direct destination selection preserves checked failure and
commit order, not the historical transport instruction sequence.

### Example: Conditional Control Flow

Source:

```kagari
fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}
```

The high-level `if` is lowered into explicit control-flow edges.

The bytecode shape is:

```text
# entry: arg0 -> s0, arg1 -> s1
PredicateBranch Gt, Slot(s0), Slot(s1), negated=false, L_then, L_else

L_then:
Move      s2, s0
Jump      L_join

L_else:
Move      s2, s1
Jump      L_join

L_join:
Return    s2
```

This example shows the key execution-model rule:

- high-level structured control flow becomes explicit `PredicateBranch`/`Branch`
  and `Jump` instructions
- the comparison remains `Gt`; no Boolean slot is published when its only use is
  the branch, and both incoming paths initialize the join result

### Example: Short-Circuit Boolean Logic

Source:

```kagari
fn test(a: bool, b: bool) -> bool {
    a && b
}
```

The bytecode must preserve short-circuit evaluation.
That means `b` must not be evaluated when `a` is already `false`.

The bytecode shape is:

```text
# entry: arg0 -> s0, arg1 -> s1
Branch    s0, L_rhs, L_false

L_false:
LoadConst s2, false
Jump      L_join

L_rhs:
Move      s2, s1
Jump      L_join

L_join:
Return    s2
```

This cannot be lowered to a single eager instruction like:

```text
AndAnd s2, s0, s1
```

because a single eager instruction would not preserve the required source-level short-circuit behavior.

## SSA and JIT Compatibility

Bytecode remains downstream of typed IR, not a replacement for it.

That keeps the architecture compatible with:

- future SSA construction
- optional optimization passes
- optional JIT backends

The architecture is:

- IR remains the place where CFG is explicit
- bytecode remains the interpreter-facing flattened format
- SSA and optimizing JIT work branches off from typed IR or SSA IR
- native backends consume verified MIR, sealed analyses and explicit ABI/link descriptions
- bytecode is never used to reconstruct native semantic input

## Future Work

The following artifact and implementation details are not fixed by this document:

- full opcode set
- final aggregate-value opcodes
- exact `CallTarget` encoding
- exact effect flag representation
- exact per-program-point root liveness beyond the function-wide conservative layout
- final module, type, Native import, and Host field table layouts
- bytecode verification rules
- `.kbc` binary artifact encoding
- debug metadata and source mapping for bytecode instructions

These details are finalized as the typed IR, Host field metadata, VM frame model, and module reload model stabilize.

Host calls use `CallTarget::Native(NativeImportId)` and the same ordinary native
import/declaration contract as standard and application callbacks. Verification
checks exact declaration identity, concrete arguments, callable requirements,
receiver access and semantic/physical signatures. External `TypeDeclaration`
schemas and exact Host field requirements accompany the module. Loading checks them
against installed common modules and pins the selected entries to the loaded
version; diagnostic labels never select callbacks. Invocation retains effect,
cancellation, roots, scoped borrow and result validation.

For [synchronous Host methods](host-interop.md#function-registration) the
Host passing vector carries receiver authority. The Native payload access
slot stays empty. Value signatures beyond the handle and scalar ABI require
a public inherent method on the exact Host schema. Verification follows DTO
fields, core wrappers and collection arguments, checking both public batch
operations for an adapted map. Installation independently checks the Rust
payload and exact passing and effect policy. Rewriting a consistent set of
records to request exclusive access cannot upgrade an installed shared loan.

`VerifiedProgram` checks a complete bytecode dependency closure before splitting
its modules into shared immutable code handles. Separate runtimes can link the
same handle without copying functions or layouts, while host bindings and module
instances remain runtime-owned. `Runtime::load_program` constructs the verified
handle for one runtime; `Runtime::load_verified_program` accepts a shared handle.
Direct loading and reload preflight enforce the artifact's in-memory count and
encoded-size limits before fingerprint computation.
Loading returns a live `Program`; its `Module` handles identify logical members
of that installation. Exact `ExecutableModule` owners share immutable executable
data. Public raw ModuleStore loading and mutation of loaded bytecode are unavailable.
Handles and linked host slots carry registry ownership and reject another runtime,
even when numeric module keys or slots coincide. Ordinary call routes select current
implementations; created computations and admitted frames/queues retain exact bodies.
See [activation](module-activation.md) for publication and reclamation boundaries.

An external Host handle (declared with `host struct`) uses `ValueType::HostHandle`,
distinct from the `HeapObject` representation of a runtime-owned opaque native
object. Host handle operands and results must match that representation; neither
general equality nor heap-object identity comparison is valid for it. `Ty::Host` and the required
Host declaration table retain nominal identity; display strings are not evidence. Signature-only references
and member reference closure participate in mandatory linking. This representation
does not enable storing host handles in default script-owned heap payloads.


## Native iteration instructions

A `for` loop calls the selected `Iterable::iter` once and keeps its
`Iter` result live across pulls. Each method uses its own ordinary direct
or interface call. For a closed view returning a concrete cursor this can
be a dynamic conversion followed by a direct `next`. Linked verification
checks the applied outputs, sibling constraints and parent contracts even
when an interface appears only in a value slot. An array or range boxed
as a view retains its exact element and range kind where applicable.

A private integer loop can use the [installed range proof](../native-runtime-workloads-plan.md#w2-route-b-integration).
Its verified direct targets, staging, lifetime and current Core dependencies
are installation facts. They add no wire hint or iterator instruction.
Core adapters such as `MapIterator` and bundled array, bounded integer range,
String and Std collection cursors compile to ordinary Script structs and
methods. Cursor invalidation is library policy, not a bytecode rule. The existing JIT
uses its normal interpreter fallback for unsupported iterator/control-flow bodies.
The semantic contract is in [builtins](builtins.md#iteration-protocols).

## Async execution contract

Future factories, Future/Task await and generic script spawn are implemented. The
[async executable contracts](../async-execution-design.md#executable-contracts)
define the checked handoff.

Portable metadata identifies the checked Future and Task roles, native producers, factory
and private resume-body signatures, output type and suspension capability. Await
encodes operand and typed destination; the following PC resumes only after output
initialization. Independent verification derives initialized live slots, rejects
direct resume-body calls and non-suspendable resources, and permits rooted cursors.
Runtime also checks actual reachable mutable/host state.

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
Synchronous calls have no suspension record. Their inputs, writes and watches
still affect earlier awaits.

MakeFuture records a local private resume target, all captured arguments and the
nominal Future type. Verification requires exact physical/semantic capture types,
the completed output and a suspendable target, with initialized capture slots.
It allocates cold state without invoking the target. A Task role is valid for Await
but never MakeFuture. Both awaitable roles require exactly one output parameter,
exact operand and destination semantic types, and a suspendable caller. The same
checked liveness and resource facts apply to both; accepting Task cannot bypass
scoped-host or mutation-guard checks.
