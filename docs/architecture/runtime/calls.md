# One call through the Runtime

## Selection and frame entry

A typed host handle binds an exported checked declaration to its linked program.
The actor checks that binding and argument carriers before entry. A direct script
call uses the checked outgoing scalar/reference bank windows. A dynamic call also
uses the receiver's exact applied interface table.

The [linker](../../../crates/kagari-runtime/src/code.rs) records the end of
the local slots and the end of the whole window in each bank. For example,
two local references and three outgoing slots give boundaries 2 and 5.
At base 10 the caller stages arguments starting at 12. Returning from a
narrower child restores the bank to length 15 and clears slots 12–14.
The limits apply even when this particular call passes a single reference.

The VM admits a frame with the selected body, bank bases and continuation.
[Scratch](../../../crates/kagari-runtime/src/vm/scratch.rs)
checks depth, representable bank and lease indices, and the current byte limit.
The charge includes unused capacity in both banks, frames, retained images
and guard cleanup storage. Growth budgets the proposed allocations before
changing lengths. When storage fits, a direct or validated closure call
in the active image and a return to a caller register can switch frames
inside the dispatch loop. [Call handoff](../../../crates/kagari-runtime/src/vm/call.rs)
handles other script frame transitions, including growth, retained images
and returns to static initializers. A frame or queued task retains that
exact executable body.

The interpreter can [substitute a verified scalar expression](../runtime.md#program-product-installation-and-publication)
after checking that the same call would fit. For `x = inc(x)` it still
reads the staged argument, polls at the call and checks depth. If
`inc` only returns `x + 1`, success can publish the checked result
without pushing a child. Overflow takes the untouched ordinary call
and reports the add in `inc`. A retained caller or an observer uses
ordinary selection from the start. In a forwarding chain, for example
`next(x) = inc(x)`, a single admission check covers both logical calls.
Insufficient room re-enters the original edge. A limit of two including
the outer caller fails at the call inside next, before the add. Calls
that could expose intermediate frames or roots remain explicit.

## Native call, prepared slots and mutable services

A Native call uses an installed adapter and checked import layout and callable
requirements. The [call site](../../../crates/kagari-runtime/src/vm/native.rs)
borrows the executing body and record from its lease. These determine
the outgoing window even after reload. The current installation supplies
the admitted adapter for the target slot. If a Host callback reenters script, the nested frames occupy a distinct suffix. Returning or
trapping releases the inner suffix without invalidating rooted outer values.

For `state = step(state)`, the checked receiver and RHS are evaluated once in
source order. The returned value becomes visible at the assignment's commit
point. A failure before that point releases the pending result without reversing
earlier completed effects. A later ordinary call selects the current implementation
even when the enclosing code was retained across publication. See
[execution](../../spec/execution.md) and [reload](reload.md).
