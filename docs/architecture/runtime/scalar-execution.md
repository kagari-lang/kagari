# Compact scalar execution

Verified MIR is lowered to typed scalar and reference banks. Each operation is
encoded as a `CompactOp(u32)` word, with extension words where the instruction
requires more space. The independent verifier reconstructs slot types, branch
landings, outgoing call windows, and required origins from that encoding.

Linking resolves each verified word once into a fixed-width instruction record,
and a word PC indexes those records directly, so every location, origin, watch
and park keeps its word-PC identity. A `RemI32Imm` site with a reducible divisor
carries a multiplier computed at link; `-1`, `0` and `1` keep the checked
remainder for their exact traps.

The VM uses a frame-local scalar cursor and outlines managed allocation and
parking. Each opcode reads only the lanes it uses from its record. Exact
typed-local operations can share scalar slots when checked source
semantics permit the same load/store lifetime. The emitter preserves snapshots and
commits when an expression can observe a previous value. Counted-loop rotation
preserves the poll and the exact checked increment and branch positions. The
immediate remainder carries a signed divisor without suppressing checked arithmetic
or changing its trap origin.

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
