# Kagari Baseline JIT Specification

The JIT is an optional function compiler. Language semantics, verified MIR and the
shared runtime contracts govern both it and the bytecode interpreter. Native code
must preserve results, traps, cooperative cancellation, completed effects and version identity.
The exact compilation/installation API is specified in
[codegen-backend.md](codegen-backend.md).

## Input and Ownership

`kagari-codegen-cranelift` implements the compilation-only `CodegenBackend` trait in
`kagari-codegen`. It accepts a function selected from verified MIR, its sealed
analysis facts and explicit ABI/link descriptions. It does not consume bytecode or
source and cannot infer types or resolve names again. Cranelift objects remain
private to that crate.

Source lowering produces verified MIR and verified bytecode from that same MIR.
A source-backed SDK `Compilation` can retain the MIR in memory for native
preparation. `.kbc` artifacts are bytecode-only during MC01–MC02; MC03 plans to
restore source-free JIT directly from bytecode. Invalid bytecode, mismatched
versions or inconsistent metadata do not authorize fallback to unvalidated execution.

The backend owns emission, legalization, target configuration and executable pages.
Runtime owns installation, invocation, frames, GC, cancellation, generations
and reload. VM owns interpreter execution and selection from a prepared entry.
SDK owns preparation/cache orchestration. The CLI selects this path for source
when built with its `jit` feature and invoked with `--jit`. `kg run --jit <FILE.kbc>`
is a usage error (exit 2), not interpreter fallback. Use `kg run <FILE.kbc>` to
interpret it, `kg run --jit <FILE.kgr>` to request source JIT, or
`kg run --aot <BUNDLE_DIR>` to load a trusted native bundle.

## Supported Native Subset

The implemented backend supports zero-argument functions with a single return block
and Unit/Bool/i32 values: constants, moves, checked i32
add/subtract/multiply/negation, boolean not, supported equality/order comparisons and
return. Native tests explicitly assert native entry/status; interpreter success alone
is not evidence that a function compiled.

Locals, control flow, calls, GC-bearing values, other numeric families and
remainder/division currently use interpreter fallback. Extending this coverage is
separate follow-up work. LLVM, optimizing tiers, speculative inlining, deoptimization and tracing JIT
remain outside this baseline. [AOT deployment](aot.md) persists the same scalar
subset through a separate object/link/load route.

## Runtime ABI and Safepoints

The scalar entry accepts invocation-context and result pointers and returns an ABI status.
The context borrows an opaque runtime pointer and immutable runtime helper table.
Result tags/fields and helper signatures live in `kagari-exec::abi`; runtime Rust `Value`
layout is not a machine-code contract. Backend implementation is trusted unsafe host
code and must retain callable pages/links and avoid unwinding across the C ABI.

Every logical instruction and return visits the declared step helper with the sealed
logical offset. Runtime records the origin, observes terminal state/cancellation,
collects at the safepoint before the operation runs. Optimized MIR preserves
required polling and observable effects; there is no instruction charging.
Overflow and resource exhaustion must agree
with the interpreter in trap order, source location and completed effects.

Current scalar safepoints have empty root maps. Future GC-bearing support requires
physical maps implementing MIR's logical liveness/root facts. Missing native support
for a valid root contract selects fallback before entry. Host calls and direct Host field operations
must preserve installed interface checks, scoped borrows, no-escape rules, generation
validation and mutation commit guarantees through shared runtime services.

## Preparation and Fallback

Hosts explicitly call detached `NativeCompiler::prepare`, then local
`NativeCode::install`, then `execute_prepared`. Compilation has no Runtime,
script effects or local JIT policy. It validates exact product/entry, backend
configuration, cancellation and the compiler product. Native compilation requires
retained MIR from source preparation. Immutable finalized products may be
distributed to recipients without distributing source or MIR.

Installation independently checks the recipient's exact revision and Runtime
ownership before policy can select fallback. It uses the Runtime default
`ExecutionContext.jit_policy`; each invocation independently uses the context
passed to `execute_prepared`. Disabled installation returns an explicit fallback
entry without mutating the compilation product. Enabling a later invocation does
not retroactively install that decision. Disabling an invocation interprets even
a previously native-prepared function without changing or consuming its handle.

Execution validates the local handle's Runtime, function and supplying version
before policy can select interpretation. Invalid/stale/foreign input is an error,
not fallback permission. Reports identify fallback and its policy reason; the same
valid native handle can later execute under an enabled context. Ordinary `execute`
remains interpreter-only. Compilation cache ownership and page lifetimes are in
[the backend contract](codegen-backend.md#preparation-installation-and-execution).

At the SDK boundary, missing retained source MIR, unsupported valid operations,
disabled JIT policy and an attached execution observer select pre-entry interpreter
fallback. This does not change the CLI's usage error for an explicit artifact JIT request. Compiler/link
errors, invalid inputs, stale/foreign handles and failures after native entry remain
errors. Native execution never restarts in the interpreter after partial work.
Execution reports expose Native or InterpreterFallback with diagnostics.

`JitPolicy` includes future scheduling choices, but automatic compile-on-load,
first-call and threshold scheduling are not implemented. Hosts schedule explicit
preparation. Policy cannot change source-visible semantics or bypass installed interface contracts.

## Debugging

The baseline debugger is interpreter-first. Native execution with an attached
observer falls back before entering code. Line tables, spans and flags claiming safe
callbacks alone are insufficient: native observer callbacks and live value locations
must be implemented and tested before debugged execution can run natively.

## Code Lifetime and Reload

Each compilation product owns its code independently of the compiler object and
later compilations. An installed native handle binds that product to an immutable
loaded function and its retained dependency closure. It keeps old pages and versions
alive across publication, active calls and backend/prepared-program destruction.

Reload validates a candidate and publishes a new epoch without retargeting old
handles. Calls through the latest published entry use the new version; explicit
retained old handles execute their original version. Mixing a prepared native entry
with another function/version is rejected. Failed reload leaves current entrypoints
unchanged. Interpreter cache invalidation is separate from native page ownership.

## Acceptance

- Native-supported source cases match interpreter values, traps, origins and completed effects.
- Unsupported and observer/policy cases select fallback before any native effects.
- Native failures preserve traces and do not restart execution.
- GC, cancellation, call-depth failures and faults release roots and frames.
- Old/new native entries retain their exact code and dependency versions across reload.
  Retention does not authorize a new ordinary call through stale prepared code;
  preparation must match the current selected call route.
- Encoded artifacts still validate and run in the interpreter without frontend
  dependencies; the CLI rejects explicit artifact JIT requests with exit 2.
- Workspace checks and optional feature tests pass; follow-up coverage expansion must
  preserve the same runtime safety and semantic boundaries.
