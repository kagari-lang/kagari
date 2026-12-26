# Compact scalar execution

Verified MIR is lowered to typed scalar and reference banks. Each operation is
encoded as a `CompactOp(u32)` word, with extension words where the instruction
requires more space. The independent verifier reconstructs slot types, branch
landings, outgoing call windows, and required origins from that encoding.

[Script overflow](../../spec/value-semantics.md#explicit-integer-arithmetic)
belongs to the compiled graph. Resolve it before MIR constant propagation.
The verifier admits ordinary operators at exact semantic widths. Link
copies the immutable policy into each prepared body for dispatch and
scalar substitution. A JIT or AOT producer selects checked or plain
fixed-width arithmetic while emitting instructions. Retained bodies
cannot mix policies because an incompatible update fails before publication.

The [linker](../../../crates/kagari-runtime/src/code/control.rs) resolves one
fixed-width record per verified **instruction**, not per word. Frames, returns,
parks and branches use body-local `ExecPc` ordinals. For example, instructions
starting at words 0, 2 and 5 occupy records 0, 1 and 2. A `JumpBack -5` at word
5 targets record 0. Switch offsets are relative to each use, so each site gets
its own resolved destinations. A linked switch record indexes that site's
sorted table. Try the offset from the first key, require an exact carrier
match and otherwise search by key. The wire format is unchanged.

Within a frame, [dispatch](../../../crates/kagari-runtime/src/vm/dispatch.rs)
borrows the remaining records of that immutable body. Fallthrough consumes
one record. A taken transfer selects a new suffix from the target body.
Subtracting the remaining length from the record count recovers the current
ordinal, including before an observer or a fault. No register borrow spans
observation or reentry. A frame saves the ordinal, never a borrowed slice.

[Scratch](../../../crates/kagari-runtime/src/vm/scratch.rs) lends the two
active suffixes to `Registers`. Lane zero is the frame base. Both loans
include the outgoing area. Arithmetic, moves, branches, non-allocating
field accesses and [array reads and scalar writes](../../../crates/kagari-runtime/src/vm/arrays.rs)
share the loans. The portable arms use checked slice indexing. The dynamic
array index still has to fit u32 and be below the current extent. With
Host access, reference stores pass through Execution for retention checks.
Only the two numeric
bases survive reentry. Reborrow after observation, a Native or other
effect, or self-tail restart. Frame switches replace both bases and slices.

The selected body owns the mapping back to word PCs for debugger locations,
faults, retained frames and native boundaries. A mixed-width body stores the
rank and start bits for each 32-word group; a single-word-only body needs no
map. An interior word may carry a second origin, never a new execution entry.
At a verified `Await` ordinal the linked record indexes its body's
[suspension metadata](../../spec/bytecode.md#async-execution-contract).
The operand and result lanes remain available on the ready path. Parking
uses the same selected body's liveness masks even after adoption.
`RemI32Imm` reads its signed divisor from the prepared record and shares checked
`i32` remainder with the register form.

For verified struct, tuple and enum payload fields the [aggregate linker](../../../crates/kagari-runtime/src/code/aggregate.rs)
replaces the layout selector with the physical **bank-local element index**
(low 16 bits) and expected enum variant (high 16 bits, zero for other kinds).
The index cannot exceed the wire field ordinal. The opcode identifies the
bank and distinguishes a struct, tuple or variant zero. No heap address or
object lifetime is cached. For example, a struct's second scalar is at index
1 even if reference fields precede it. The [inline transfer](../../../crates/kagari-runtime/src/vm/aggregate.rs)
still checks the live struct marker or variant tag and the tail bounds. A failed attempt leaves
state untouched before the [effect path](../../../crates/kagari-runtime/src/vm/dispatch/effects.rs)
reports the precise fault. That path also handles reference writes, tuple
checks, scalar enum payloads and projected native effects. Constructors retain a body-local site.
`EnumTag` carries the variant count in its linked extension.
`TestEnumVariant` carries the expected u16 in the low half and the largest
valid representable ordinal in the high half. For an enum with two variants,
testing variant zero carries 0x00010000. The linked operand establishes the
allowed range. The actual tag still comes from the live receiver.

Release [promotion](../../../crates/kagari-mir/src/passes/promotion.rs)
closes aliases and rewrites old uses before reassigning a removed load's
temporary ID to a block parameter. The new local supplies both the semantic
type and the carrier width. Cells and suspended functions stay excluded.
For a rotated loop with one block and one outside edge, [literal motion](../../../crates/kagari-mir/src/passes/licm.rs)
can place a nontrapping scalar load before the entry guard. Its synthetic
span cannot claim a statement in the skipped body. The guard comparison
and any adjacent negation stay together at the branch when this preserves
the first instruction. For `while index != limit` this keeps equality
and its negation available to select one conditional transfer at entry.

The release [slot scan](../../../crates/kagari-compiler/src/bytecode/compact_emit/slots/local_slots.rs)
can reuse the input's typed slot for a read even when a successor block
consumes the result, provided no store anywhere rebinds that slot. A
method can update a field of `self` without rebinding `self`. In contrast,
`f(x, { x += 1; x })` needs a snapshot if evaluation of the second argument
stores a new value in the same local. A cell and a load of its contents
remain distinct.

The release [emitter](../../../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs)
uses verified SSA literal definitions before physical slot allocation. Each
consumer can select an immediate even across blocks or intervening operations.
A load or copy disappears only if no remaining use requires its register,
including edge arguments and loop limits. Liveness and emission share the same
[physical order](../../../crates/kagari-compiler/src/bytecode/compact_emit/layout.rs),
independent of MIR IDs. A promoted induction update can become a `ForLoop` only
when allocation ties the old and new counter, the limit is distinct and the
taken edge needs no copies. Otherwise the original update and transfer remain.

`NumericBinaryImm` stores the signed byte in C. Only A and B can be
widened. The extension carries the usual binary descriptor with both
types. Admission requires an integer operation and a representable right
operand. A negative byte cannot encode an unsigned shift count. Unary and
conversion forms require zero in C, so only register binaries read a
slot for the second operand. An admitted count outside
the left operand's width still traps on execution. The interpreter and
compiled projection use the same operation and policy as for a register.
For example, `(x * 2u64) / 2u64` can use two immediates without a
temporary for 2. Checked multiplication traps at its own origin on
overflow. Wrapping multiplication supplies the low 64 bits to division.

For a scalar escape, [Bytecode](../../../crates/kagari-bytecode/src/word/numeric.rs)
checks the operand and result types, including the independent shift-count
type. Its contract supplies the same [scalar operation](../../../crates/kagari-exec/src/numeric_exec/payload/operation.rs)
to the linker and to compiled projection. The [linker](../../../crates/kagari-runtime/src/code/numeric.rs)
selects f64 register addition, subtraction, multiplication and division
in the [prepared dispatch byte](../../../crates/kagari-bytecode/src/word/read.rs).
`opcode()` always reports the original instruction, here `NumericBinary`.
No wire tag changes. The extension handles f32 multiply/add, f64
`>`, `==`, `<`, `<=`, u32/u64 addition, u64 equality and less-than,
i32, u32 and u8 conversion to u64, u64 narrowing to u8, i32 division
and xor, and i32 shifts with a u32 count. A high-bit index selects
other operations from the body's
immutable dense table. Verified function size bounds the indices. All forms
use the same evaluator for general execution. The AArch64 segment
below can perform the four primary f64 operations and selected direct keys.
The keys are private to the linked body. Its table and operation
selection survive reload with it.

For example, `u64 + u64` is a `NumericBinary`. After any observer returns,
[dispatch](../../../crates/kagari-runtime/src/vm/dispatch.rs) reads both
live lanes and executes the selected add. Checked overflow publishes
the instruction PC and leaves the destination untouched. Wrapping commits
the low 64 bits. The
[integer evaluator](../../../crates/kagari-exec/src/numeric_exec/payload/integer.rs)
checks canonical operands before arithmetic, including both domains of a
shift. It decodes the count with its own signedness before using the
[shared mask](../../../crates/kagari-types/src/integer.rs) for the left
operand width. Cranelift checks a signed count for negativity before
narrowing and shifts the exact-width left operand. Floating arithmetic uses
the declared precision and keeps multiply and add separate.

[MIR constant propagation](../../../crates/kagari-mir/src/passes/scalar.rs)
folds arithmetic and integer casts at the declared widths. For example,
the i64 carrier alone cannot distinguish u8 from u32. A failed checked
operation stays executable with its original origin. The release
[dead code pass](../../../crates/kagari-mir/src/passes/dead.rs) can discard
an unused full-width wrapping add, subtract, multiply or negation.
The proof only permits deletion. Operand effects remain live, and narrow
carrier checks, negative shift counts, division and remainder can still fail.
[Copy simplification](../../../crates/kagari-mir/src/passes/copies.rs)
can forward an identity cast on an already canonical, singly defined numeric
result with the same semantic type and representation. The ordinary copy
rules still govern observation points. Equal carrier bits alone do not
authorize coalescing differently typed locations.

The VM outlines managed allocation and parking. Each opcode reads only the lanes it uses from its record. Exact
typed-local operations can share scalar slots when checked source
semantics permit the same load/store lifetime. The emitter preserves snapshots and
commits when an expression can observe a previous value. Counted-loop rotation
preserves the exact increment and branch positions, including the
optional cancellation check on a taken back-edge. A release branch can
consume a single-use builtin boolean negation and invert its test.
For example, `if !(a < b)` with f64 operands keeps the floating comparison
and branches on the opposite boolean. Rewriting it as `a >= b` would fail
for NaN. The [branch selector](../../../crates/kagari-compiler/src/bytecode/compact_emit/fusion/branches.rs)
requires a private, same-scope negation at the end of the block.
The operand remains live through the terminator. Both successors keep
their own argument lists, parallel moves and polling edges.
An i32 equality can branch directly. Signed i32 and i64 induction
tails preserve either `<` or `!=` on the committed index. For example,
stepping from 1 by 2 skips 6 and must continue under `!=`. If a local
goes out of scope between update and condition, the emitter keeps
them separate and can still select the comparison in its own scope.
The interpreter and compiled projection use the same predicate.

An initialized integer lane contains the full 64-bit canonical carrier of
its exact verified type. Signed values are sign-extended and unsigned
values are zero-extended. For example `i8(-2)` and `i32(-2)` both carry
`0xffff_ffff_ffff_fffe`. `u8(255)` and `i32(255)` both carry `0xff`.
Integer arithmetic commits only a representable result, and conversions,
typed constant decoding and native adapters construct the canonical form for
their declared output. Managed reads, staged call arguments, return values
and parked frames carry forward the bits of an already admitted value.
Raw scalar arguments and completions validate the exact target domain before
they enter those paths. See the [producer and boundary inventory](../../performance-baseline.md#g6--ie11-canonical-carrier-proof-before-editing).

See [execution](../../spec/execution.md#common-executable-contract) and
[the Runtime architecture](../runtime.md). Performance measurements live with the
[baseline](../../performance-baseline.md).

## ARM64 instruction segments on macOS

One execution loop owns frames and effects. On macOS AArch64 its
[segment](../../../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
can consume consecutive operations from the same borrowed records and
register slices. It is a fixed part of the interpreter executable.
Linking a new script emits no machine code. Stepping, instruction
observers, Miri, other platforms and executions with Host access use the
ordinary arms. Backend entry accounting still runs on each frame.

For example, consider an array store, an integer addition and a call.
A successful store is immediately visible through aliases. If the addition
overflows, the segment returns the address of that addition **before**
writing its result. Rust executes that operation at its original PC. It
reports the checked trap or commits the wrapped result and continues.
The earlier store remains committed. On success the segment returns the
call record. Rust selects the current callee,
polls as required and manages roots, leases, admission and return as usual.
A failed projection can also be legal, e.g. a field in a wide object.
Rust handles it without replaying previous instructions.

The [handlers](../../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
form one leaf function with a closed relative jump table. The Rust
declaration supplies each actual dispatch byte. Missing entries return.
A successful operation advances 12 bytes or takes a linked target.
The table and all handler addresses belong to the executable. No
address is serialized, stored in a frame or trusted from a script.

- Verification fixes both the exact lane roles and the existence of
  every possible successor. Link fixes the record targets and scalar
  constant indices. Frame admission provides both initialized extents.
  This permits scaled lane addressing for the duration of the loan.
- Both profiles branch on signed i32 addition and subtraction overflow before
  the store. Negative results are sign-extended. ForLoopI32 adds the
  signed i8 step, commits a representable index and compares it to the
  distinct limit. With cancellation enabled this entire instruction
  goes to Rust before the write. Rust then owns both the update and
  the poll on a taken edge. Floating instructions
  round separately. The same declaration that selects numeric keys in
  Rust supplies constants to the segment. For the four f64 comparisons
  above, unordered operands yield false. Unsigned equality and less-than
  compare all 64 bits. Register and immediate u64 addition share the
  carry check before the store. For i32, u32 or u8 to u64 conversion,
  the source must already be correctly extended. The whole word then
  passes through unchanged. Converting back to u8 takes the low eight
  bits of the completed value. Thus adding 1 to 255 can produce byte
  zero. Adding 1 to u64::MAX returns to Rust for policy selection. Every unhandled
  key, including every body-local table index, returns to Rust.
- Only a live object pointer can reach a tail. A variant test also
  understands inline tags. Fields require the packed kind, a struct
  marker or the exact boxed variant tag, and the bank bound. Writes
  reject tuples and immutable headers. Arrays
  check the entire unsigned index against the u32 length, physical
  kind and stored carrier. A vacant reference cannot complete a read.
  Direct reference stores require both Host clearance and unchanged
  [collector metadata](../../gc-implementation-design.md#arrays-and-generated-stores).
  Return to Rust **before** the store for the first registration of
  an old parent or the first write to a clean card. A later store
  to the same dirty card can complete in the segment.
- The leaf cannot grow a bank, allocate, collect, enter Rust, park or
  change frames. All backward transfers requiring cancellation return
  to Rust before the edge, including an offset-zero loop. No internal
  pointer or temporary value is needed after the leaf returns.
