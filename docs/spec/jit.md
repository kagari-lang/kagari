# Kagari baseline JIT

A host can select native compilation of a verified Compact entry through
`program::native::link_entry`. `CraneliftBackend` implements the scalar projection
contract. It accepts only the verified operations, types and entry shape its
backend can implement. The default interpreter handles the complete verified
instruction set. The native request reports an unsupported entry before any
script effects. See [backend contract](codegen-backend.md).

## Runtime ABI and safepoints

Native code preserves the projected word PCs for cooperative cancellation and
checked arithmetic traps. The installation validates the exact body, version,
entry and native product metadata. The linked actor retains a code owner even if
the backend is dropped. Another actor can share that linked program with
independently owned mutable state.

## Code lifetime and reload

An admitted native computation retains its exact executable entry. A native
artifact for a different or changed body fails admission for that entry. Traps
and cancellation propagate through the normal execution boundary, without
restarting interpretation. The host may choose interpreter linking before
execution, including when choosing debugger instrumentation that the native path
cannot provide. See [activation](module-activation.md) and [execution](execution.md).
