# One call through the Runtime

## Selection and frame entry

A typed host handle binds an exported checked declaration to its linked program.
The actor checks that binding and argument carriers before entry. A direct script
call uses the checked outgoing scalar/reference bank windows. A dynamic call also
uses the receiver's exact applied interface table.

## Native call, prepared slots and mutable services

A Native call uses an installed adapter and checked import layout and callable
requirements.

The VM admits a frame with the selected body, local banks, outgoing windows and
continuation. One successful admission records the storage it found under the
execution's byte limit. A later frame that fits inside that storage under the
same limit commits without deriving capacities again; anything else returns to
the ordinary admission. A direct call whose caller runs the active image, and a
return to a caller register, switch frames inside the dispatch loop. Closure,
interface, helper, Native, static-destination, retained-image, growth and fault
cases take the frame handoff in [`call`](../../../crates/kagari-runtime/src/vm/call.rs),
which uses the same frame records. A
frame or queued task retains that exact executable body. If a Host
callback reenters script, the nested frames occupy a distinct suffix. Returning or
trapping releases the inner suffix without invalidating rooted outer values.

For `state = step(state)`, the checked receiver and RHS are evaluated once in
source order. The returned value becomes visible at the assignment's commit
point. A failure before that point releases the pending result without reversing
earlier completed effects. A later ordinary call selects the current implementation
even when the enclosing code was retained across publication. See
[execution](../../spec/execution.md) and [reload](reload.md).
