# Compact ISA 2

Chapter 6 of the [Compact specification](../bytecode.md).
This chapter fixes the portable words. Runtime dispatch tags have no
encoding here. Numeric tags in the first column are hexadecimal. Each
name consumes one tag. Slashes group corresponding names and operands
in left-to-right order.

## Word grammar

**I1.** Read bytes in order `opcode A B C` in each little-endian word.
A logical instruction has an optional prefix, one primary and the exact
number of extensions listed below. A dash means none. Other entries
denote exactly one word. In extensions `x:n y:m` lists fields **least
significant first**. Unlabelled widths are 32. `0` denotes reserved
zero bits. Signed fields use two's complement. `BC` is B + 256*C.

**I2.** Tag `00 Wide` is a prefix with the three high bytes for the next
primary's register lanes. At least one high byte must be nonzero.
Unused, flag, literal and index lanes have zero high bytes. A missing,
nested or trailing prefix, nonzero reserved bits or a truncated extension
fails decoding. Reject unlisted opcodes (including unassigned 1c, 4b–4d,
5f and 60) at every primary, even after Wide or in unreachable code.
Without a defined instruction length there is no reliable next PC. Do
not test operands or extension bytes as opcodes. Long forms below are
legal even when a short form fits. PC counts words from zero and points
to the prefix if present. Extension words are never executable starts.

Register lanes use `s` scalar, `r` reference, `v` bank selected by
the instruction or descriptor, `d` result register, `R S` reference
and scalar input bases, `Bv` a single bank base. These alone may
widen. All other symbols denote data. `lo hi` denote BC. `k` is the
[result kind](../bytecode.md#calls-and-helpers). The module context
is the executing body's module. All indices except F and body-local
calls and switches address that module. The word “write” means commit
on successful completion after reading inputs.

Effect column codes compose. `L` is a local operation, `T` can raise
a data-dependent fault, `J` transfers control, `P` polls cancellation,
`A` may allocate or collect, `C` enters another execution boundary,
`W` consumes outgoing slots, `E` requires an empty window, `H` checks
installed access and `Y` may suspend. Allocation includes representation
fallback. C and Y are root-publication boundaries. A, C and Y can fail
independently of T. See [safety rules](../bytecode.md#verification-requirements)
for implicit limits, roots and fault order. Marking a potential effect
does not require physical allocation or a poll on disabled builds.

## Values and arithmetic

| Tag and operation | A B C | Extension | Effect | Result |
| --- | --- | --- | --- | --- |
| 01 LoadImmI | s lo hi | — | L | Signed i16 BC must fit destination integer exactly |
| 02 LoadConst | s lo hi | — | L | Scalar constant BC with exact type |
| 03 LoadConstWide | s 0 0 | index:24 0:8 | L | As 02 |
| 04 MoveRef | r r 0 | — | L | Copy B into A, identical slot type including cell |
| 05 MoveScalar | s s 0 | — | L | Copy B into A, identical type |
| 06 MoveToOutRef | r r 0 | — | L | Stage local B at absolute outgoing A |
| 07 MoveToOutScalar | s s 0 | — | L | As 06 in scalar bank |
| 08 AddI32 | s s s | — | LT | A = B + C |
| 09 SubI32 | s s s | — | LT | A = B − C |
| 0a MulI32 | s s s | — | LT | A = B × C |
| 0b AddI64 | s s s | — | LT | A = B + C |
| 0c SubI64 | s s s | — | LT | A = B − C |
| 0d EqI32 | s s s | — | L | Bool A = B == C |
| 0e LtI32 | s s s | — | L | Bool A = B < C |
| 50 LtI64 | s s s | — | L | Bool A = B < C |
| 22 AddI32Imm | s s i8 | — | LT | As 08, signed byte RHS |
| 23 SubI32Imm | s s i8 | — | LT | As 09, signed byte RHS |
| 24 MulI32Imm | s s i8 | — | LT | As 0a, signed byte RHS |
| 25 AddI64Imm | s s i8 | — | — | Assigned but unsupported |
| 26 SubI64Imm | s s i8 | — | — | Assigned but unsupported |
| 69 RemI32Imm | s s 0 | signed divisor | LT | I32 remainder of B |
| 58 NumericUnary | s s 0 | descriptor | LT | Apply unary operation to B |
| 59 NumericConvert | s s 0 | descriptor | L | Convert B |
| 5a NumericBinary | s s s | descriptor | LT | Apply operation to B and C |
| 6a NumericBinaryImm | s s i8 | descriptor | LT | Apply integer operation with signed byte RHS |

**I3.** V-WORD rejects 25 and 26 even in unreachable code. For an
I64 immediate use 6a with the corresponding operation and type.
A width in a mnemonic fixes operand and arithmetic result
types. The four descriptor bytes in memory are op, left type, right
type or target, zero. Type codes are exactly [type tags](records.md#type-table)
00–0c, independent of T indices. Unary encodings are (0, signed integer
or float, 0) negation, (1, 0, 0) Bool inversion and (2, integer, 0)
bit complement. Conversion uses op 0 with numeric source and numeric
target or Bool to integer. Apply [numeric conversion](../value-semantics.md#explicit-numeric-conversions)
including truncation and saturation.

Binary op bytes 0 through 15 **decimal** select add, subtract, multiply,
divide, remainder, bit AND, OR, XOR, left shift, right shift, equal,
unequal, less, less or equal, greater, greater or equal. Both inputs have
the same type except shifts. Integers admit all of these, floats admit
0–4 and comparisons, Char admits comparisons and Bool and Unit admit
equality and inequality. Comparisons write Bool. Other results use the
left type. 6a admits only 0–9 on integers with an immediate representable
in the right type. Shifts allow any integer count. Negative counts fault,
otherwise mask by width minus one. Signed right shift sign extends.
Use the program [integer overflow policy](../value-semantics.md#explicit-integer-arithmetic)
including division and remainder exceptions. On fault leave A unchanged.
Float operations round at their declared width using IEEE binary32 or
binary64, ordered comparisons except unequal on NaN, remainder with
truncated quotient. Equality of Char compares Unicode scalar values.

## Control flow

| Tag and operation | A B C | Extension | Effect | Destination |
| --- | --- | --- | --- | --- |
| 0f Jump | 0 lo hi | — | J | Forward i16 |
| 10 JumpBack | 0 lo hi | — | JPE | Nonpositive i16 |
| 11 JumpIfTrue | s lo hi | — | J | Forward i16 on true Bool A |
| 12 JumpIfFalse | s lo hi | — | J | Forward i16 on false Bool A |
| 13 JumpLong | 0 0 0 | i32 | J | As 0f |
| 14 JumpBackLong | 0 0 0 | i32 | JPE | As 10 |
| 15 JumpIfTrueLong | s 0 0 | i32 | J | As 11 |
| 16 JumpIfFalseLong | s 0 0 | i32 | J | As 12 |
| 17 Switch | s lo hi | — | J | Body switch BC on scalar A |
| 1d Trap | 0 0 0 | — | JT | Raise Trap |
| 1e JumpIfLtI32 | s s invert | i32 | J | Forward if A < B, inverted when flagged |
| 1f JumpIfLtI32Imm | s i8 invert | i32 | J | As 1e, signed byte RHS |
| 6d JumpIfEqI32 | s s invert | i32 | J | As 1e, equality |
| 20 ForLoopI32 | s s i8 | i32 | JTPE | Updated A < B |
| 21 ForLoopI64 | s s i8 | i32 | JTPE | Updated A < B |
| 6b ForLoopNeI32 | s s i8 | i32 | JTPE | Updated A != B |
| 6c ForLoopNeI64 | s s i8 | i32 | JTPE | Updated A != B |

**I4.** Offsets add to the logical start, including for switch cases.
Conditional false edges continue at the next instruction after applying
any inversion (0 normal, 1 invert). Switch admits Bool, Unit, Char and
integers. Select the equal case or default. All switch targets are
strictly forward. Enter every JumpBack and counted loop with empty
windows, even if the loop exits without taking the back edge. JumpBack polls before transfer. Loop A and B are
distinct locals of the named width. Add sign-extended C to A using
the program policy. Commit before comparison, poll only on the taken,
strictly negative edge. A failed checked addition leaves A untouched.
Cancellation after the update preserves A and identifies the poll at
the offset word. No other transfer may enter that word.

## Calls, closures and suspension

| Tag and operation | A B C | Extension | Effect | Action |
| --- | --- | --- | --- | --- |
| 18 CallDirect | R S d | F:24 k:8 | CPW | Invoke ordinary application |
| 19 ReturnUnit | 0 0 0 | — | J | Complete Unit |
| 1a ReturnRef | r 0 0 | — | J | Return A |
| 1b ReturnScalar | s 0 0 | — | J | Return A |
| 27 Await | r d k | — | YPE | Await A into B |
| 2c MakeFuture | R S r | F:24 2:8 | AW | Cold Future at C |
| 39 MakeClosure | R S r | F:24 0:8 | AW | Callable at C |
| 3a CallClosure | r R S | d:16 k:8 0:8 | CPW | Invoke callable A |
| 3b CaptureRef | r 0 0 | — | L | Declare reference capture A |
| 3c CaptureScalar | s 0 0 | — | L | Declare scalar capture A |
| 4e MakeInterface | r v bank | table:16 0:16 | A | Box B at A, bank 0 ref or 1 scalar |
| 4f CallInterface | r R S | d:16 k:2 call:14 | CPW | Dispatch on A via body descriptor |
| 5e CallNative | R S d | import:16 0:8 k:8 | CPHW | Invoke installed binding |
| 61 UpcastInterface | r r 0 | — | A | B to A's ancestor view |
| 68 CallHelper | R S d | F:24 k:8 | CPW | Invoke lexical helper |

**I5.** See [calls and helpers](../bytecode.md#calls-and-helpers),
[interface dispatch](../bytecode.md#interface-dispatch) and
[async entry](../bytecode.md#async-execution-contract). F uses the
body's relocated function dictionary. In an extension d is an unsigned
16-bit index and never takes a prefix byte. A result lane of kind 0
is zero. Dispatch receiver A is separate from the staged arguments.

## Objects and cells

| Tag and operation | A B C | Extension | Effect | Action |
| --- | --- | --- | --- | --- |
| 2d MakeStruct | R S r | layout:16 0:16 | AW | Construct struct at C |
| 2e MakeEnum | R S r | layout:16 variant:16 | AW | Construct active variant at C |
| 2f GetStructFieldScalar | r s 0 | layout:16 field:16 | L | B = A.field |
| 30 GetStructFieldRef | r r 0 | layout:16 field:16 | L | B = A.field |
| 31 GetEnumPayloadScalar | r s position | layout:16 variant:16 | LT | B = A.payload[position] |
| 32 GetEnumPayloadRef | r r position | layout:16 variant:16 | LT | B = A.payload[position] |
| 33 EnumTag | r s 0 | layout:16 0:16 | L | B = active ordinal as U32 |
| 34 TestEnumVariant | r s 0 | layout:16 variant:16 | L | Bool B = tag matches |
| 53 SetStructFieldScalar | r s 0 | layout:16 field:16 | L | A.field = B |
| 54 SetStructFieldRef | r r 0 | layout:16 field:16 | L | A.field = B |
| 5b MakeTuple | R S r | 0 | AW | Construct tuple at C |
| 5c GetTupleFieldScalar | r s 0 | field:16 0:16 | L | B = A[field] |
| 5d GetTupleFieldRef | r r 0 | field:16 0:16 | L | B = A[field] |
| 3d MakeCellScalar | r s 0 | — | A | New cell A with B |
| 3e MakeCellRef | r r 0 | — | A | New cell A with B |
| 3f ReadCellScalar | r s 0 | — | L | B = contents of A |
| 40 ReadCellRef | r r 0 | — | L | B = contents of A |
| 41 WriteCellScalar | r s 0 | — | L | Set A to contain B |
| 42 WriteCellRef | r r 0 | — | L | Set A to contain B |
| 63 IdentityEq | s r r | — | L | Bool A = same object B and C |
| 64 IdentityNotEq | s r r | — | L | Negation of 63 |

**I6.** Construction consumes fields in declaration order, advancing
only the bank of the current field under [C2](../bytecode.md#outgoing-argument-windows).
Check the initialized slots at consumption, not the order of staging
moves or any inferred source evaluation order. The destination type
selects the tuple layout. Otherwise the layout index selects the
module's struct or enum list and must agree with the actual slot type.
Field, variant and payload indices are zero-based and checked against
the indicated layout. Validate access, writes and
exact types. MakeStruct requires access to every field. Initial values
are legal for immutable fields. A later store requires write access.
A payload read checks the live tag before access. A cell
operation requires A of Cell(B's value type). Ordinary payloads cannot
store a Cell carrier. Moves and capture transfer preserve its identity.
MakeStruct and both GetStructField forms use the same operands for
tags 13 and 18. Both SetStructField forms are invalid on tag 18 by
L1. Whole-slot replacement uses existing stores. No update-base operand
survives construction. Identity inputs must each be an ordinary struct
(tag 13), Native object or array. Comparing a tag 18 container address
would expose a representation choice.
All writes to heap references require the collector's barrier.

## Statics

| Tag and operation | A B C | Extension | Effect | Action |
| --- | --- | --- | --- | --- |
| 35 LoadStaticScalar | s lo hi | — | CEP | Load BC into A |
| 36 LoadStaticRef | r lo hi | — | CEP | Load BC into A |
| 37 StoreStaticScalar | s lo hi | — | CEP | Store A at BC |
| 38 StoreStaticRef | r lo hi | — | CEP | Store A at BC |
| 28 HostGetFieldScalar | r s 0 | field:16 0:16 | HCT | Read A.field to B |
| 29 HostGetFieldRef | r r 0 | field:16 0:16 | HCT | Read A.field to B |
| 2a HostSetFieldScalar | r s 0 | field:16 0:16 | HCT | Write B to A.field |
| 2b HostSetFieldRef | r r 0 | field:16 0:16 | HCT | Write B to A.field |

**I7.** Static indices address the current module's static descriptors.
Check M4's per-body permission on each access, including stores.
Access may call a lazy initializer. A cold store preserves its already
evaluated value while initializing. Publish only after successful
initialization. Apply the [static lifecycle](../../spec/module-activation.md)
including recursion and fault cleanup. Check exact type and writability.
Host accesses resolve against the installed field schema. Check generation,
owner, access direction, receiver borrow and result before publishing.
A host callback cannot leak a Rust loan. An access fault cannot commit
a partial script destination. Prior external effects remain observable.

## Arrays and strings

| Tag and operation | A B C | Extension | Effect | Action |
| --- | --- | --- | --- | --- |
| 43 MakeArrayScalar | r Bv 0 | count:16 0:16 | AW | Build scalar array A |
| 56 MakeArrayRef | r Bv 0 | count:16 0:16 | AW | Build reference array A |
| 47 ArrayGetScalar | r s s | — | LT | C = A[B] |
| 48 ArrayGetRef | r s r | — | LT | C = A[B] |
| 49 ArraySetScalar | r s s | — | LT | A[B] = C |
| 4a ArraySetRef | r s r | — | LT | A[B] = C |
| 55 ArrayRepeatScalar | r s s | — | AT | Allocate A with C copies of B |
| 57 ArrayRepeatRef | r r s | — | AT | Allocate A with C copies of B |
| 44 StringPartsJoin | r r r | — | ATP | Join [String] B with String C to A |
| 45 LoadString | r lo hi | — | A | String A from constant BC |
| 46 LoadStringWide | r 0 0 | index:24 0:8 | A | As 45 |
| 51 DisplayString | r r 0 | — | ATP | Display String B to A |
| 52 StrConcatN | r R r | count:16 0:16 | AWTP | Stage [String] in C then join to A |
| 62 FormatBuiltin | r v mode | — | ATP | Format B into String A |
| 65 StringEq | s r r | — | LP | Byte equality of B and C to Bool A |
| 66 StringNotEq | s r r | — | LP | Negation of 65 |
| 67 HashValue | s v mode | — | LP | Hash B into I64 A |

**I8.** Array element types match exactly. Apply [window rules](../bytecode.md#outgoing-argument-windows)
to constructors. ArrayRepeat takes a local element and U64 count.
Check size before allocating. The built-in array protocol implements
`Index<u64>` only. Independent ArrayGet and ArraySet instructions carry
no protocol selection and retain the integer operand domain below.
Array instruction indices are integers of their
declared signedness and width. Reject negative or out-of-range values
at execution before any write. Reference copies preserve aliasing.
Only Value(Array(T)) is an array receiver. Access to Native storage
such as Buffer uses the installed Native operations with their own
loan and initialization rules. For Array(Never) only 43 with count
and base zero can construct an array. Reject 56, repeats and indexed
reads and writes for this element type.
StrConcatN first performs MakeArrayRef into C and commits that result,
then joins with an empty separator. Both steps share the instruction
PC. Preserve the array through a failed join. Use distinct A and C.
All sizing, UTF-8 operations, polling and allocation limits follow the
[string contract](../builtins.md#primitive-operations-and-formatting).

Mode low seven bits select a primitive tag 00–0d. For FormatBuiltin
bit 7 selects Debug, otherwise Display. Reject 0d for 62. String Display
uses 51 and String Debug uses 62 mode 8d. For 51 and 62 more than 1 MiB
of UTF-8 output raises StringFormatLimit. For 44 and 52 check the joined
byte length including separators against u32 before allocating.
Mode 8e is structural Debug on a struct, enum, tuple, array, Native
object or Host value. Traverse tuples and active payloads only, limit
depth to 64 and output to 1 MiB. Expose no addresses. A custom method
requires an explicit call. HashValue admits integer, Bool, Char, Unit
or String codes with bit 7 clear. Mode 0e instead accepts a closed
tuple of these leaves and nested tuples (subject to F7 type expansion limits). Use the [hash contract](../value-semantics.md#member-composition)
in member order. The digest is an execution value, never a file ID.

## Ranges

Example of [I6](#objects-and-cells), not an instruction family. Use 2d
with the module's [value struct](records.md#5-layouts-imports-and-dispatch)
operand. For `Range<I32>`, stage `start` and `end` at S and S+1 with
07 and set R to zero. Staging S+1 first is legal. Exchanging the two
values can change the result, not its validity. For `RangeTo<String>` use
06 at R and zero S. `RangeFull` consumes no fields and has both bases
zero. All three write a reference local.

Script methods read fields with 2f or 30 and construct the selected
`Bound<T>` variant with 2e. For `RangeFull`, the closed method or
`RangeBounds<T>` view supplies T, not the receiver. Use ordinary direct
or interface calls (18 or 4f) for bound access and protocol iteration.
For example, `for i in a..b` over I32 can read the two fields once, test
`i < end` before the body and add one before jumping back. For `a..=b`
skip a reversed input and exit on equality before adding, including on
`continue`. Apply [I4](#control-flow) to the emitted edges. Construction
and field reads alone require no iterator or Native import.
See the [word vectors](conformance.md#range-values).
