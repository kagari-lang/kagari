# Kagari synchronous JIT

With the SDK `jit` feature, `engine::with_jit` opts an existing installation into
Cranelift preparation. `Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

Supported bodies are synchronous with scalar parameters, results and local
slots. The SDK JIT handles branches, switches, loops, scalar arithmetic,
conversions, and direct and exact-helper script calls with scalar arguments and
results. Native bodies do not perform managed operations or suspend. A scalar
call can enter an interpreted body that uses managed locals, and that body can
call back into eligible JIT code. An engine configured with `require_jit_entry`
rejects a missing or unsupported normal artifact entry at link or update, not
unrelated bodies. `kg run --jit` uses this engine configuration. Scalar
Windows AOT remains a separate single-entry path. See [backend contract](codegen-backend.md).

## Runtime ABI and safepoints

JIT reuses interpreter ingress, logical frame admission and the entry poll. It
keeps explicit polls, polls on Compact back edges, and polls at return before
publishing results. In a fused `ForLoop`, a checked step commits before the
branch test; only a taken back edge polls. Step overflow and back-edge poll
failure retain distinct source origins at the same logical word PC. Numeric
traps retain the interpreter's fault kind and word PC. A native caller passes
its call-site word PC and a native-frame snapshot of outgoing scalar arguments.
Runtime resolves the target and checks the shared logical call windows before
committing a child frame. Each native entry also checks the thread's remaining
machine-stack headroom, independently of the VM stack limit. On success the
caller banks are restored before the result is delivered; a failure retains
the originating frame and word PC. Runtime helpers do not propagate Rust
unwinding through generated code.

Scheduler slices, including synchronous callbacks invoked from a slice, always
interpret. A synchronous callback outside a slice can enter an eligible JIT body.
An admitted native body never suspends or restarts in the interpreter after failure.

## Code lifetime and reload

An admitted native computation retains its exact code lease. Linked actors can
share the immutable image while owning their independent mutable state. Both
update preparation APIs compile the exact candidate off the publication lock:
compile failure or observed cancellation produces no update, and a stale update
cannot replace the active image. Ordinary typed handles and `CallDirect` select
the actor's current adopted publication; `CallHelper` selects from the exact
caller lease. A certified self-tail site reuses its frame only if the resolved
call satisfies Runtime's tail-reuse rules, including exact lease and body
identity. Otherwise it uses ordinary call admission. See
[activation](module-activation.md#live-installations-and-call-selection) and
[execution](execution.md).
