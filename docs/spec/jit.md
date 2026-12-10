# Kagari synchronous JIT

With the SDK `jit` feature, `engine::with_jit` opts an existing installation into
Cranelift preparation. `Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

Supported bodies are synchronous with scalar parameters, results and local
slots. The SDK JIT handles branches, switches, loops, scalar arithmetic and
conversions, but no script calls, managed operations or suspension. Unsupported
bodies may coexist in the same image and run in the interpreter. An engine
configured with `require_jit_entry` rejects a missing or unsupported normal
artifact entry at link or update, not unrelated bodies. The legacy single-entry
`kg run --jit` and scalar Windows AOT paths are unchanged during this phase.
See [backend contract](codegen-backend.md).

## Runtime ABI and safepoints

JIT reuses interpreter ingress, logical frame admission and the entry poll. It
keeps explicit polls, polls on Compact back edges, and polls at return before
publishing results. In a fused `ForLoop`, a checked step commits before the
branch test; only a taken back edge polls. Step overflow and back-edge poll
failure retain distinct source origins at the same logical word PC. Numeric
traps retain the interpreter's fault kind and word PC. Machine-stack admission
is separate from VM stack limits and rejects insufficient or unknown headroom. Runtime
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
