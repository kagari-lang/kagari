# Compact records

Chapters 3–5 of the [Compact specification](../bytecode.md).
These are logical records and their exact ordered payloads
after [framing and relocation](encoding.md). A producer writes them once.
Consumers may index them without serializing the index. All fields below
are required in their enclosing record unless marked `?`. An empty list
has count zero. Index zero is a valid first element.

## 3. Concrete types

### Notation

`u` is a shortest unsigned LEB128 value in 0..2³²−1. `b` is a byte.
`w` and `q` are little-endian 32- and 64-bit words. `i` is a signed
two's-complement little-endian 32-bit word. `flag` is one byte, 0 or 1.
`bytes` is a count in `u` then exactly that many octets. `text` is
`bytes` containing valid UTF-8. `[X]` is a count in `u` then X repeated
that many times. `?X` is a flag and, only for 1, one X. Products list
fields in order without alignment. A union begins with its single byte
tag. Tags in code blocks are hexadecimal. Unlisted values are invalid
except where the extension rules explicitly allow skipping a section.

| Index | Representation and scope |
| --- | --- |
| S | `u` into the graph text pool. Byte equality without Unicode normalization. |
| M | `u` into the graph module directory |
| T | `u` into the graph type table. `Sig` is a T naming a function type. |
| F | `u` into the graph function directory |
| P | `u` into the package directory, local to the manifest |
| Other `u` indices | Relative to the table named by the field, in its owning module or body |

S, M, T and F in a pool record use its local dictionaries. The manifest
and optional sections use graph ordinals directly. Stable identity uses
resolved values, never a physical table position. Each symbol is scoped
by its owning package and module. A symbol string is a nonempty opaque
local identifier unique within its kind and owner. It can be a private
tool-generated name. Keep the same key across publications for the
same named application. A key includes concrete arguments and never
depends on the source predicates that admitted them. No source path
or token position is required.
One declaration may have multiple distinct closed argument lists.
Members are local to their containing declaration. Public paths and
display names are separate.

### Type table

```text
Key       = owner:M symbol:S arguments:[T]
Type      = 00 Bool | 01 I8 | 02 I16 | 03 I32 | 04 I64
          | 05 U8 | 06 U16 | 07 U32 | 08 U64 | 09 F32 | 0a F64
          | 0b Char | 0c Unit | 0d String | 0e Never
          | 0f Array(element:T) | 10 Tuple(fields:[T])
          | 11 Function(params:[T] result:T)
          | 13 Struct(key:Key) | 14 Enum(key:Key)
          | 15 Interface(key:Key outputs:[Binding])
          | 16 NativeObject(key:Key) | 17 Host(key:Key)
          | 18 ValueStruct(key:Key)
Binding   = member:S actual:T
Slot      = 00 Value(type:T) | 01 Cell(payload:T)
```

**T1.** Reject any unlisted Type tag, including unassigned `12` (hex):
there is no payload grammar or carrier for it. Type table references
point to earlier entries. Intern equal types once. Equality is structural
for primitives, arrays, tuples and functions. Nominal equality includes
the kind and full key, plus ordered bindings for interface views.
Sort bindings by the UTF-8 bytes of the qualified member key, with
unique keys. Encode the member's owner in that opaque key when inherited
names collide. Recursive nominal fields refer back through a separate
layout table. No recursive expansion of type bodies is required. Reject
a cycle in the type table itself.

Tags 13 and 18 use the same struct symbol namespace. Across the
executable graph every occurrence of a given struct owner and symbol must select
one category, even with disjoint type arguments. This preserves one
identity and storage contract for all uses of that declaration. A
writer emits the category here once. Inferring it from writable bits
would collapse immutable objects and identity-free values.
Include definitions and their dependencies without instruction uses.
A dictionary entry used only by an optional feature needs exact binding
for that feature. Failure does not invalidate independent execution.

**T2.** Concrete arguments distinguish applications such as
`Box<i32>` and `Box<String>`. They also key installed services and
typed exports. No generic binder, projection, inference hole, open
implementation or proof tree is encodable. A function type describes
parameters in call order and the completed call result. A factory
returns its concrete Future. A resume body returns the completed
output. Future, Task and Native storage roles are exact imported or
platform-defined nominal types confirmed by the installation. Spelling
a type name cannot select one of these roles.

**T3.** A `Value` of Bool, integer, float, Char or Unit uses the scalar
bank. String and all constructed values use the reference bank. A
`Cell` always uses the reference bank and cannot be substituted for its
payload. Never is uninhabited. It has no materialized slot. It can
occur in a signature, as an argument of a nominal type or as a component,
e.g. an empty array of Never. Neither Value(Never) nor Cell(Never) is legal. See I8 for the empty
array encoding. No operation can supply a Never value.
A constructor or call requiring such an input has no valid reachable
invocation. No implicit width conversion or reference reinterpretation
is permitted, even if physical carriers agree.

## 4. Program and module records

A linked program consists of one root module, one checked or wrapping
overflow policy, the global directories, exactly one Module record per
M and one Body per F. The root selects the public namespace and optional
entry. Library roots need no entry. Application entry is a synchronous
ordinary script function with zero parameters whose result follows
[entry results](../embedding-api.md#entry-results). Any legal result
type is allowed. Never cannot complete successfully. Source compilation
selects `main`. A file uses the explicit entry regardless of spelling. A direct SDK binding can select
another exported, compatible function.

```text
Module    = constants:[Constant] structs:[T] enums:[T] statics:[Static]
            tables:[TableRef] natives:[Native] hostFields:[HostField]
            exports:[Export] layouts:[Layout] interfaces:[View]
Body      = signature:Sig role:b refs:[Slot] scalars:[Slot]
            outRefs:u outScalars:u words:[w] switches:[Switch] calls:[Call]
Switch    = cases:[Case] default:i
Case      = value:Constant offset:i
Call      = view:T method:u
Constant  = type:T payload:Payload(type)
Static    = key:Key access:b writable:flag type:T initializer:F scope:Scope
Scope     = 00 Module | 01 Local(permitted:[F])
Export    = name:S target:ExportTarget
ExportTarget = 00 Module(M) | 01 Function(F) | 02 Type(T inputs:[T])
             | 03 Static(owner:M index:u) | 04 Native(owner:M index:u)
             | 05 Constant(owner:M index:u)
             | 06 Member(receiver:T arguments:[T] hasReceiver:flag target:Target)
```

**M1.** Each module's directory row defines its package, local name and
visible dependencies. Only local definitions or declared and accessible
imports can be referenced. For stored access bytes use 0 owner module,
1 same package, 2 public. Values denote the maximum reach of the item.
A public alias can expose a target only through permitted access.
Export rows form the public namespace. Module aliases resolve one path
component at a time. Traversal is bounded by the supplied path, including
cycles. Reject ambiguous destinations for the same name, namespace
(type, module or value) and concrete application. Named calls and typed
binding use the exact instance. No lookup can instantiate a missing body.
An internal function need not be exported.

For a cross-module reference require a direct dependency. In a patch,
[P4](patches.md#authority) defines which installation and transaction
facts can establish this edge for the requesting module. A body
uses the access of the referenced FunctionEntry, Static, Layout, View,
field, table definition or Native row as applicable. A native import
also needs L3 authorization for its importing module. Constants and
module namespaces have no direct foreign instruction operand. Only the
defining module can first export its own constants and namespace.
A dependency edge alone permits linking to a module. To re-export a
foreign namespace or constant require its public exposure by the
supplier. A module may export itself. Check re-export chains to a real
definition, rejecting circular grants. For other exports require public
access on the target and member. Private types reachable only through
a signature or layout can be carried opaquely. Metadata references
needed for linking confer no instruction or public lookup rights.

For Type, inputs are the ordered lookup arguments. Export each supported
application explicitly. For example, export Box with inputs [I32] and
BoxI32 with [] to the same Box<I32>. Function and Native lookups use
the target's concrete arguments. Member lookup is scoped to the exact
public receiver, member name and method arguments. This namespace spans
the linked graph. Two modules cannot assign the same member key. Only
the target's defining module declares a member. A receiver method prepends the receiver to
its parameters. An associated function does not. Require an ordinary
public script target or an authorized public Native binding with that
exact application and receiver mode. The application arguments end with
the method arguments. Any preceding arguments specialize its enclosing
implementation. For Native members B2 checks the split and receiver mode
against the installed binding. The installation must also have an
executable binding for the requesting importer, from
a current use or its retained history. A descriptive reference or a use
by another importer cannot supply that witness. No optional name creates
an export.

**M2.** Constants admit only the following payloads. Integer widths
are exact. Signed values use two's complement. Do not canonicalize NaN
bits or signed zero when copying. Switch cases use distinct values of
the selector type, with no fall-through between cases.

| Type | Payload |
| --- | --- |
| Unit | Zero bytes |
| Bool | flag |
| I8, U8 | b |
| I16, U16 | Two bytes, little-endian |
| I32, U32, F32 | w, IEEE 754 binary32 for floats |
| I64, U64, F64 | q, IEEE 754 binary64 for floats |
| Char | w, Unicode scalar in 0..10FFFF hex excluding D800..DFFF |
| String | S, the actual UTF-8 data |

**M3.** Body roles are 0 ordinary (including ordinary wrappers and
factories), 1 captured callable, 2 asynchronous resume, 3 lexical
helper and 4 static initializer. Only the corresponding entry protocol
can enter a nonordinary body. Roles 1–4 are private to the owning module.
Role 1 may have no captures. Its leading capture declarations distinguish
environment inputs from parameters. Role 2 receives its parameters from
the Future. Its captured environment, if any, precedes parameters just
as for a closure. The [call rules](../bytecode.md#calls-and-helpers)
specify retention. All executable bodies have a nonempty word stream.
Each call descriptor identifies one exact closed interface and slot
within that view. It contains no source normalization or candidate set.

**M4.** A static key identifies one supplier and cell. Its initializer
has role 4, no parameters and returns exactly the cell type. Imported
rows repeat the identical supplier contract and refer to the same
initializer. The supplier owns the body and must have a defining row.
An imported module-scoped static may identify that private initializer
only in its descriptor. It cannot call it. Local scope has access 0 and cannot be exported. Only bodies explicitly
authorized by the owner may access it. Its distinct permitted bodies
include the initializer and exactly the bodies granted access to that
cell, including authorized lexical children. Membership is checked by
resolved identity. For a permitted body relocated to another module,
this grant substitutes for module access to this cell alone. Relocated
children need an explicit owner grant and a matching descriptor. Such
a descriptor gives no other body access. Mutable state is per actor. See [static access](instructions.md#statics).
The initializer's instructions are the executable recipe. Initial
values, partially initialized state and live pointers are never shipped.

### Field ownership

| Written by producer | Used by | If absent or changed |
| --- | --- | --- |
| Module dependencies, keys and access | Linker, lookups, installed authorities | Missing referenced owners or unauthorized references fail linking. Renumbering requires relocation. |
| Closed types, signatures, layout and operation descriptors | Type transfer, GC and ABI preparation | Missing referenced types fail. Recompute every derived representation on edits. |
| Local bank types, window capacities, roles | Frame preparation, calls, verification | Cannot infer a read from its bits. Unknown slot, impossible entry or insufficient capacity fails. |
| Code, switches, calls and literal payloads | Interpreter and native projection | Recompute control flow, liveness and target facts. Unused tables can be empty. |
| Static definitions, import requirements, interface rows | Linker and Runtime | Required by current uses or published obligations. A service cannot be created by a file. |
| Namespaces and entry | Public resolution and launch | Omission removes access or launch capability on fresh load. B3 protects previously published paths. |

## 5. Layouts, imports and dispatch

```text
Layout    = type:T access:b body:Shape(type)
Struct    = fields:[Field]
Field     = symbol:S access:b writable:flag type:T
Enum      = variants:[Variant]
Variant   = symbol:S shape:b payload:[T]
Service   = binding:Key role:b
View      = type:T access:b parents:[T] methods:[Method]
Method    = symbol:S signature:Sig
TableRef  = 00 Definition(access:b receiver:T view:T targets:[Target] parents:[Row])
          | 01 Alias(row:Row)
Row       = owner:M index:u
Target    = 00 Script(F) | 01 Native(owner:M index:u)
Native    = binding:Key access:b signature:Sig loan:b callbacks:[Target]
            resultAdapter:?Row
HostField = owner:T binding:S type:T rights:b
```

**L1.** Each nominal type has one definition in its key's owner.
Interfaces use View. Other nominal types use Layout. Its type selects
exactly one shape, Struct for tags 13 and 18, Enum for 14, Service for 16 or
17. Each module's `structs` and `enums` lists are operand tables of
distinct T values of that kind. They can name imported layouts. Aliases
must resolve to the same definition. Field and variant symbols are
unique within a definition. A variant shape byte is 0 unit (empty),
1 positional or 2 named. Its ordinal is its tag. Preserve field and
payload order. Tuple ordinals come from the type. Only a writable field
accessible to the current owner can be stored through an instruction.

Every tag 18 field must have writable = 0, including in unused layouts.
Otherwise a field store could mutate a retained snapshot. Require the
exact application for every referenced nominal, including phantom
arguments, so type reconstruction and binding have complete definitions.

For example, the [Core range values](../builtins.md#range-values-and-bounds)
use tag 18 (hex), distinct declaration keys in `kagari-core::ops` and
these public read-only Struct fields in order. A re-export selects the
same application.

| Declaration | Key arguments | Fields |
| --- | --- | --- |
| `Range`, `RangeInclusive` | `[T]` | `start: T`, `end: T` |
| `RangeFrom` | `[T]` | `start: T` |
| `RangeTo`, `RangeToInclusive` | `[T]` | `end: T` |
| `RangeFull` | `[]` | none |

Equal field lists do not make two keys interchangeable. There is no
kind byte, placeholder field, implicit Unit argument or iteration role. T
follows ordinary field rules, including for String and other managed
values. This example does not reserve names or impose a Core schema on
independent definitions. Check the supplied layouts and [operations](instructions.md#ranges);
B2 separately checks any claim to a fixed definition.

**L2.** Layouts describe logical values. Derive tag storage, niche,
stride, hidden fields, offsets, alignment, roots and frame representation
from the checked concrete graph and installed schema. Reading a variant
requires the matching active tag. Mutually exclusive payloads may share
storage. Two simultaneously live tuple roots must survive collection.
Recursive aggregates must terminate layout computation through a managed
edge. A managed fallback preserves the same logical behavior. No
producer-supplied pointer map or platform offset is authoritative.
A ValueStruct is an ordered untagged product. T3 uses the reference
bank regardless of its physical form. Derive root and niche eligibility
from the actual product. The tag alone guarantees no non-null pointer.
A cycle between Layout rows does not violate T1. Operations still
require all input values. See [vectors](conformance.md#value-products).

**L3.** A Service binds an exact installed type. Role 0 is a Host handle,
1 traced Native object, 2 backing storage, 3 Future and 4 Task. Only role
0 uses tag 17. TaskScope is a zero-argument role 1 binding
created only by the host. Guard uses a platform script definition. Both require independent installed recognition. Other roles use tag 16. Each service type retains
its full Key, including Host arguments, in fields, registers and signatures.
For example, Host(Player, [I32]) and Host(Player, [String]) have distinct
layouts and cannot exchange field descriptors. A service owner validates
the exact application and layout through the installed type binding.
The current Kagari Host registrar supplies only zero-argument applications.
Other closed Host keys remain readable offline and fail B2 with this registrar. A
Future or Task has one output argument. A storage binding supplies a
concrete element contract. A Native row names the installed member and
its application, its callable signature and all callbacks in the
provider's declared order. Loan 0 requests none, 1 a shared receiver
and 2 an exclusive receiver. The installed contract fixes the exact
loan, callback targets and suspension and reentry rules. Obtain every
Host parameter's passing style and the complete effect summary from the
trusted binding, independently of receiver access. This includes a
borrowed String without a receiver. Before binding assume maximal effects
and no permission to borrow or invoke. Enforce the installed importer's
constraints on each call, callback, adapter, dispatch target and export.
A helper name or a matching signature never authorizes an import.
A result adapter is legal only for a provider returning the row's
concrete receiver instead of the declared interface result. Require the
row's view to equal that result and its receiver to equal the actual
supplier output. Host field rights are bit 0 read and bit 1 write, at
least one set and no other bits. The installed
schema must authorize the requested operations on the exact declared
Host type. Omitted required adapters or callbacks fail binding. No
field, name or digest supplies a capability.

**L4.** A View's ordered method signatures exclude the implicit receiver.
Parents name distinct immediate closed views. The graph is acyclic.
An inherited slot belongs to its declaring view. Select the unique
ancestor row by explicit upcast or at the call itself.
A definition supplies one target per method and one row per immediate
parent in the same order. Each row must resolve to a definition for the
same receiver and the indicated parent. An alias refers directly to a
visible definition. Reject duplicate definitions for the same receiver
and view and inconsistent diamond destinations. Target signatures prepend
the receiver to the indicated user parameters and preserve the result,
including Never. Script targets are ordinary functions. Native targets
require a visible installed import. No match by erased width or source
spelling. A rewrite may change the implementation and table together
provided all concrete edges remain legal. See [dispatch](../bytecode.md#interface-dispatch).
