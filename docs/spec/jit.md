# Kagari synchronous JIT

With the SDK `jit` feature, `engine::with_jit` opts an existing installation into
Cranelift preparation. `Engine::link` accepts an independently verified Compact
artifact; `--no-default-features --features jit` needs neither source analysis nor
MIR. Use the same typed handles and actor methods as for interpretation.

Supported synchronous bodies can use scalar and reference arguments, locals
and results. JIT handles scalar operations and control flow, direct and
exact-helper calls, closures, interface dispatch, installed Native calls and
Host fields, statics, and supported managed operations. Unsupported bodies,
including those that suspend, stay in the interpreter. A native caller can
enter an interpreted body, which can in turn call native code.
`require_jit_entry` rejects a missing or unsupported normal artifact entry at
link or update, not unrelated bodies. `kg run --jit` uses this engine
configuration. [Windows AOT](aot.md) shares the same projection, lowering and
Runtime ingress; it supplies a precompiled image instead of compiling at link.
See the [backend contract](codegen-backend.md).

## Runtime ABI and safepoints

JIT and AOT reuse interpreter ingress, logical frame admission and the entry poll. Generated code
keeps explicit polls, polls on Compact back edges, and polls at return before
publishing results. Polls publish their actual word PC even on success so that
cancellation winning before scheduler result publication reports the return site.
In a fused `ForLoop`, a checked step commits before the
branch test; only a taken back edge polls. Step overflow and back-edge poll
failure retain distinct source origins at the same logical word PC. Numeric
traps retain the interpreter's fault kind and word PC. At scalar-only sites a
native caller passes the call-site word PC and a native-stack scalar snapshot.
For calls in bodies with reference slots or outgoing reference windows, Runtime
stages both banks in its rooted frame storage. Runtime resolves the target and
checks the shared logical call windows before committing a child frame. Each
native entry also checks thread stack headroom independently of VM limits.

References never travel through the scalar ABI. An internal reference return
writes to the caller's protected slot before clearing the callee's bank. Only an
external return applies the Host escape check. Heap operations reuse Runtime's
existing helpers with the same roots, Host checks and fault origins; only their
scalar inputs and outputs cross the native helper boundary. A failure retains
the originating frame and word PC. Native providers use the interpreter's
binding and reentry checks; a terminal nested fault wins over a provider's
return value. A Rust provider panic resumes unwinding only after control is
back in Rust. Cold static access uses the exact initializer recipe, then
retries the parked access without replaying prior effects.

In a JIT-enabled installation, unobserved `drive_ready()` can enter eligible
synchronous JIT bodies, including calls made by interpreted async resumes and
synchronous Host/Native reentry. Entry admission still occurs once; resuming an
await does not restart its containing body in native code. Async resume bodies
remain interpreted and an admitted native body never suspends or restarts in the
interpreter after failure.

`drive_observed(observer)` withholds native capability for the whole drive,
including private structured branches and synchronous reentry. AOT installations
retain interpreter-only scheduling; synchronous `run_entry`/calls keep their AOT
policy. This change does not enable JIT on the browser target or add a new native ABI.
`Runtime::set_jit_exclusions` replaces one actor's entry exclusions using exact
image/body locations. It neither pins code nor affects a replacement image or
another actor. It does not change the link-time `require_jit_entry` policy or
provide mid-frame debugger inspection.

## Code lifetime and reload

An admitted native computation retains its exact code lease. Linked actors can
share the immutable image while owning their independent mutable state. Both
update preparation APIs compile the exact candidate off the publication lock:
compile failure or observed cancellation produces no update, and a stale update
cannot replace the active image. Ordinary typed handles and `CallDirect` select
the actor's current adopted publication; `CallHelper` selects from the exact
caller lease. Generated closures retain their creation lease and captures;
named callable values select the current body. String literal reads use the
exact executing lease. A
certified scalar self-tail site reuses its frame only if the resolved
call satisfies Runtime's tail-reuse rules, including exact lease and body
identity. Otherwise it uses ordinary call admission. See
[activation](module-activation.md#live-installations-and-call-selection) and
[execution](execution.md).
