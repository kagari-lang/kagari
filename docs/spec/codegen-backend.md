# Kagari native codegen backend

## Ownership

`kagari-bytecode` verifies the Compact product and projects an explicitly selected
entry to a scalar sink. `kagari-codegen` owns that compilation interface and its
failures. `kagari-codegen-cranelift` owns CLIF generation, machine code and its
immutable executable lifetime. `kagari-exec::abi` owns native calling conventions,
versions and shared invocation structures. Runtime owns live admission, bindings
and execution.

## Verified handoff

`CompactEntryBackend::compile_projected_entry` accepts a function reference and a
verified projection of typed slots, scalar operations, polls and return. PCs are
Compact word offsets. Native products carry enough metadata to independently
admit the exact function, ABI, safepoints and trap locations. A backend checks its
supported operation subset before entering application code.

## Compilation interface and trust

A successful backend is trusted to implement the verified operations, check
cancellation at the projected sites, preserve exact failures and never unwind
through the native ABI. The `NativeCompilationProduct` owns its code pages
independently of the backend and carries checked code metadata. Machine code is
trusted deployment input. Runtime validates its descriptor and binding to the
verified entry before invocation.

## Preparation, installation and execution

`program::native::link_entry` selects the native path explicitly. Unsupported
entries can run in the interpreter if the host selects ordinary linking before
entry. An entered body never reexecutes through another backend. An AOT deployment
pairs the exact artifact, manifest and trusted object/dynamic library. Link and
publication checks prevent a native product for an old or different body from
being installed as an entry in a new one. See [JIT](jit.md) and [AOT](aot.md).

## Current Cranelift subset

The implemented scalar path handles admitted straight-line zero-argument entry
bodies with supported scalar carriers, operations, checked status results and
polls. General reference, call, async, GC and control-flow codegen requires
independent implementation and acceptance. The interpreter remains the semantic
owner for all verified programs.
