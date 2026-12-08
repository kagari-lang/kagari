# Compact scalar execution

Verified MIR is lowered to typed scalar and reference banks. Each operation is
encoded as a `CompactOp(u32)` word, with extension words where the instruction
requires more space. The independent verifier reconstructs slot types, branch
landings, outgoing call windows, and required origins from that encoding.

The VM uses a frame-local scalar cursor and outlines managed allocation, calls and
parking. Exact typed-local operations can share scalar slots when checked source
semantics permit the same load/store lifetime. The emitter preserves snapshots and
commits when an expression can observe a previous value. Counted-loop rotation
preserves the poll and the exact checked increment and branch positions. The
immediate remainder carries a signed divisor without suppressing checked arithmetic
or changing its trap origin.

See [execution](../../spec/execution.md#common-executable-contract) and
[the Runtime architecture](../runtime.md). Performance measurements live with the
[baseline](../../performance-baseline.md).
