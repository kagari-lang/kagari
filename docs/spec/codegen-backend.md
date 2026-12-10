# Kagari native codegen backend

## Ownership

`kagari-bytecode` verifies Compact products and projects eligible bodies to
source-independent scalar facts. `kagari-codegen` owns the backend interfaces and
failure types; `kagari-codegen-cranelift` owns CLIF generation, machine code and
executable memory. `kagari-exec::jit` owns the in-process projection, image and
entry ABI; `kagari-exec::abi` also owns the legacy single-entry native ABI.
Runtime owns live admission, bindings and execution.

## Verified handoff

The SDK `jit` feature projects reachable scalar blocks with typed operations
and branch destinations from verified bodies in function index order.
`CompactJitCompiler` compiles them into one immutable `JitImage`, leaving
unsupported indices empty. PCs are Compact word offsets. The trusted
compiler reports a machine-stack bound for each entry. Runtime checks that the
image has the expected body count and stores it with the exact verified code lease.

The separate scalar AOT producer projects a selected zero-argument entry to an
object file. Its metadata is admitted against the exact function, ABI,
safepoints and trap locations.

## Compilation interface and trust

A successful backend is trusted to implement the verified operations, check
cancellation at the projected sites, preserve exact failures and never unwind
through the native ABI. The JIT image owns its code pages independently of the
backend and binds entries to their verified code lease. Deployed AOT machine
code is trusted input. Runtime validates its descriptor and binding to the
verified entry before invocation.

## Preparation, installation and execution

`engine::with_jit` adds eager JIT preparation to normal SDK linking and both
update preparation APIs. CLI JIT uses the same path. An entered body never
restarts through another backend. AOT deployment pairs the exact artifact,
manifest and trusted dynamic library. See [JIT](jit.md) and [AOT](aot.md).

## Current Cranelift subset

The SDK JIT handles eligible synchronous scalar bodies with Compact control
flow, including multiple returns, back edges and switch tables. It preserves
width-exact checked arithmetic, shifts and conversions. Floating remainder uses
an ABI leaf helper. Scalar direct and exact-helper calls re-enter Runtime for
callee selection and admission; certified self-tail calls may reuse their
frame. Generated bodies do not perform reference operations or suspend. The
separate single-entry AOT path still requires zero arguments. The interpreter
remains the semantic reference for all verified programs.
