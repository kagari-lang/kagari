# Kagari synchronous JIT

With the SDK `jit` feature, `engine::with_jit` opts an existing installation into
Cranelift preparation. `Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

The first supported bodies are straight-line, synchronous and call-free, with
scalar parameters and results (`()`, `bool`, `i32`, `i64`, `f64`) and no managed
local slots. Interpreter-only bodies may coexist in the image. An engine
configured with `require_jit_entry` rejects a missing or unsupported normal
artifact entry at link or update, not unrelated bodies. The legacy single-entry
`kg run --jit` and scalar Windows AOT paths are unchanged during this phase.
See [backend contract](codegen-backend.md).

## Runtime ABI and safepoints

JIT reuses interpreter ingress, logical frame admission and the entry poll. It
keeps explicit polls and polls at return before delivering the result. Traps and
poll failures keep their Compact word PCs. Machine-stack admission is separate
from VM stack limits and rejects insufficient or unknown headroom. Runtime
helpers do not propagate Rust unwinding through generated code.

Scheduler slices, including synchronous callbacks invoked from a slice, always
interpret. A synchronous callback outside a slice can enter an eligible JIT body.
An admitted native body never suspends or restarts in the interpreter after failure.

## Code lifetime and reload

An admitted native computation retains its exact code lease. Linked actors can
share the immutable image while owning their independent mutable state. Both
update preparation APIs compile the exact candidate off the publication lock:
compile failure or observed cancellation produces no update, and a stale update
cannot replace the active image. Ordinary typed handles keep selecting the
actor's current publication. See [activation](module-activation.md#live-installations-and-call-selection)
and [execution](execution.md).
cannot provide. See [activation](module-activation.md) and [execution](execution.md).
