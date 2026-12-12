# Compact scalar execution

Verified MIR is lowered to typed scalar and reference banks. Each operation is
encoded as a `CompactOp(u32)` word, with extension words where the instruction
requires more space. The independent verifier reconstructs slot types, branch
landings, outgoing call windows, and required origins from that encoding.

Linking resolves each verified word once into a fixed-width instruction record,
and a word PC indexes those records directly, so every location, origin, watch
and park keeps its word-PC identity. For a relative branch the verifier checks
that the target is an executable start; the prepared record holds that absolute
word PC instead of the offset. For example, a `JumpBack -5` at PC 5 dispatches
to PC 0 directly. The wire form stays relative, and `Switch` still selects an
offset from its table. `RemI32Imm` reads its signed divisor from
that record and shares checked `i32` remainder with the register form. No
per-word arithmetic side table is needed.

The release [emitter](../../../crates/kagari-compiler/src/bytecode/compact_emit/fusion.rs)
uses verified SSA literal definitions before physical slot allocation. A
constant load or a copy of a known constant can disappear when every use
is a consecutive eligible right operand in the same lexical scope. The
liveness and emission passes consume the same selection. An unaccounted
use, a saturated use count or a value outside the encoding leaves the
register path intact. Existing short i32 operations and full-width
immediate remainder retain their opcodes.

`NumericBinaryImm` stores the signed byte in C. Only A and B can be
widened. The extension carries the usual binary descriptor with both
types. Admission requires an integer operation and a representable right
operand. A negative byte cannot encode an unsigned shift count. Unary and
conversion forms require zero in C, so only register binaries read a
slot for the second operand. An admitted count outside
the left operand's width still traps on execution. The interpreter and
compiled projection use the same checked operation as for a register.
For example, `(x * 2u64) / 2u64` can use two immediates without a
temporary for 2. Multiplication still traps at its own origin if the
product would overflow, before division can run.

For a scalar escape, [Bytecode](../../../crates/kagari-bytecode/src/word/numeric.rs)
checks the operand and result types, including the independent shift-count
type. Its contract supplies the same [scalar operation](../../../crates/kagari-exec/src/numeric_exec/payload/operation.rs)
to the linker and to compiled projection. The [linker](../../../crates/kagari-runtime/src/code/numeric.rs)
encodes the measured floating multiply/add and integer families in the
prepared extension. Float keys specify operation and precision. Direct
integer keys select u32/u64 addition, i32 division and xor, and i32
shifts with a u32 count. A high-bit index selects any other operation
from the body's immutable dense table. Verified function size bounds
the indices. Direct and indexed forms use Exec's checked evaluator.
The keys are private to the linked body. Its table and operation
selection survive reload with it.

For example, `u64 + u64` is a `NumericBinary`. After any observer returns,
[dispatch](../../../crates/kagari-runtime/src/vm/dispatch.rs) reads both
live lanes and executes the selected checked add. On overflow it publishes
the instruction PC and leaves the destination untouched. The
[integer evaluator](../../../crates/kagari-exec/src/numeric_exec/payload/integer.rs)
checks canonical operands before arithmetic, including both domains of a
shift. It checks the full count before narrowing. Floating arithmetic uses
the declared precision and keeps multiply and add separate.

[MIR constant propagation](../../../crates/kagari-mir/src/passes/scalar.rs)
folds integer casts at the declared widths. [Copy simplification](../../../crates/kagari-mir/src/passes/copies.rs)
can forward an identity cast on an already canonical, singly defined numeric
result with the same semantic type and representation. The ordinary copy
rules still govern observation points. Equal carrier bits alone do not
authorize coalescing differently typed locations.

The VM uses a frame-local scalar cursor and outlines managed allocation and
parking. Each opcode reads only the lanes it uses from its record. Exact
typed-local operations can share scalar slots when checked source
semantics permit the same load/store lifetime. The emitter preserves snapshots and
commits when an expression can observe a previous value. Counted-loop rotation
preserves the exact checked increment and branch positions, including the
optional cancellation check on a taken back-edge. A release branch can
consume a single-use builtin boolean negation and invert its test.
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
