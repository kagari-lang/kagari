# Collector ownership

The [Runtime paged heap](spec/runtime.md#gc-heap) owns executable storage and
tracing. The [Runtime architecture](architecture/runtime.md) maps heap, VM,
Native/Host and task boundaries. The standalone collector's implementation and
benchmark recipes are preserved in Git at `2faa82413`. They describe a different
allocation and tracing API, with separate denominators in the performance history.

## Runtime integration map

The actor traces exact verified reference banks, statics, owned values, parked
continuations and protected Native payload edges. Hosts use scoped external
capabilities. `PagePool` owns bounded reuse of nonmoving size-class pages. Heap
space and borrow failures remain local to an actor. See [values and roots](architecture/runtime.md#values-and-roots).

## Mutation and scanner coordination

A traced update must protect the displaced reference during the exclusive payload
loan and release the loan before collecting. Required initializer roots and call
scratch are published at safe points. Native finalization detaches traceable
state before invoking Rust destruction. See [managed graph and access](spec/runtime.md#managed-graph-and-access).
