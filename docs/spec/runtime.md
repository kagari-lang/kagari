# Kagari Runtime Model

A verified Compact executable can be linked by an `Engine` with the independently
installed providers it requires. Each `Runtime` is a single actor. It owns its
mutable script state and admits one exclusive driver at a time. A synchronous
callback can reenter under that same execution authority. Actors of a linked
program can share immutable executable code, sealed provider definitions and
program bindings. See [embedding](embedding-api.md)
and [activation](module-activation.md).

## Machine and resource boundaries

The interpreter operates over verified scalar and reference banks. Numeric widths,
overflow, division, character representation and argument/result types follow the
language contracts. Physical allocation sizes, bank spans, frame indices, array
indices and rooting operations require checked host-range and ownership arithmetic.
Failures report their own reason and instruction origin. An actor's memory or stack
exhaustion does not consume another actor's heap, tasks or execution limits.

Automatic cancellation during execution is cooperative and requires the
`cancellation` Cargo feature. Watchdog expiry can request actor interruption but
cannot force preemption. The VM unwinds a failed activation's frames, roots and
loans, preserving completed side effects. The task driver runs to quiescence
without a transfer budget or a fairness guarantee. See [execution](execution.md)
and [failure semantics](failure-semantics.md).

## Value model

Fixed-width scalars use exact typed bits. Script structs, arrays, strings, boxed
enums including `Option`, closures, futures and shared references may be stored in
the actor heap. Slots carry their verified value type and access. A readonly alias
permits observation through that alias while an independently authorized alias
can still mutate the shared object. Interface boxes carry the selected applied
interface table and the receiver carrier; object-safe whole traits preserve exact
associated types. Native methods and Host fields use their independently checked
owner, application and access contracts. See [Host interop](host-interop.md).

## GC Heap

### Managed graph and access

Each actor has a nonmoving collector with size-class pages for small allocations.
Objects are initialized before publication. Each live reference slot belongs to the
exact actor and type/layout that admits it. Explicit tracing covers active and
parked VM frames, static cells, continuations, Native payload edges and scoped or
host-visible roots. Scalar bits supply no GC edges. Host references validate the
actor's capability and generation and keep Rust state outside the script heap.

A native edit that may replace a traced edge must protect the displaced live value
before the exclusive payload loan ends. Dynamic borrows prohibit conflicting
loans. Synchronous Rust-to-script reentry protects outer roots and frame suffixes,
revalidates the callback's parameters and isolates inner traps.

### External roots

A public managed handle retains a registered value in exactly one actor.
Resolution checks the owning heap, live slot and generation; the typed
boundary also checks the expected carrier. A matching index or a sibling
actor of the same program is insufficient. The target of a lease does not
change, though the target object's contents may. Root a returned reference
before releasing its last temporary protection, including a payload extracted
from an enclosing result. Failed conversion releases unpublished temporaries.

The last lease drop requests release without touching the heap. A collection
can conservatively keep a value released during that collection. A remaining
lease must still protect it. Reuse cannot make a stale handle valid. A lease
does not keep the actor alive: after teardown it can be dropped safely but
cannot be imported into another actor. See the [root slab](../architecture/runtime.md#values-and-roots)
and [threading rules](embedding-api.md#threading-and-isolates).

### Collection, pressure and failure

Allocation pressure can trigger collection at safe points where all live edges have
been published to a root source. Allocation resumes within the actor's limits or
fails with an allocation error. Reclaiming managed Native state detaches it before
destruction. Finalization sees no reusable slot for the value being finalized and
runs once. The collector cleans up remaining queued dead objects when a finalizer
panics. An actor releases its scratch storage, task resources and owned roots when
it drops.

An automatic collection may retain old objects and everything they
still reference. Each young survivor retains its identity and becomes
old at the young collection commit. Old marking can span several safe
points. Each step stops the actor. A marking step alone cannot reclaim
storage. An object discovered earlier can survive that cycle even after
its last reference disappears.
After a Major commits its liveness decision, physical reclamation may
span more safe points. Storage awaiting reclamation stays charged and
unavailable for reuse. New objects and new writes to survivors remain
subject to ordinary young collection during that interval. The earlier
decision can never reclaim a later allocation. An idle actor may have
pending work until further allocation, explicit collection, image
adoption or destruction.

A committed change to a managed edge must survive a later trap or a
failure to allocate collector metadata. If the collector cannot record
such a write, it must trace from current roots across both generations
before deciding liveness again. It may finish reclaiming storage already
declared dead. It cannot replay the write or lose a reachable target.

An explicit full collection completes any committed reclamation, then
traces both generations from current roots. When reclaiming storage could satisfy
a hard managed allocation limit, use a fresh full trace before reporting
exhaustion. A failed trace cannot retract prior committed effects,
including an earlier completed collection. Native destructor failure
quarantines the actor after mandatory cleanup. Release failures from
retired code or task owners propagate after their drain finishes.

Between drives, `Runtime::collect_idle` requests a full collection without
running tasks or adopting a new image. Parked continuations and live handles
remain rooted. After success the actor releases empty heap pages and can
discard registration storage when all leases have drained. The next
registration then uses a fresh owner identity. Ordinary collections may
retain spare capacity for reuse.

The [managed heap](../architecture/runtime.md) charges each occupied page slot
at its full stride or an individual allocation at its aligned extent. A finite
limit changes admission, never placement. Selecting an immutable empty or
single-ASCII-byte leaf from the fixed 129-entry table consumes no actor slot;
this does not exempt arbitrary generated strings or authorize dynamic interning.
Physical layout, target width and optimization can change consumption,
collection points and the minimum heap quota required by a program.
This includes the [card bytes and padding](../architecture/runtime.md#arrays-buffers-and-guards)
of reference arrays and Buffers with at least 64 physical slots, regardless of storage class.
For example, if `Some(node)` reuses an existing struct reference,
no wrapper is allocated or charged. Every remaining allocation and
backing growth must still pass admission. This gives no permission to
move storage outside resource limits, skip stack or conversion
checks, change shared identity or replay completed effects.

## Module store

The verified image owns executable words and immutable identity/layout metadata.
The linked program supplies exact import bindings; ordinary calls select current
code from its publication. Retained computations own old body and type context
where required. Publication preserves the stable program domain used by actors and
typed call handles. Independently linked programs have distinct script identity
and capability domains even when their artifacts have equal bytes.

## Persistent static cells

Statics belong to the actor, use a checked declaration and initializer recipe, and
initialize on first valid access. Publication preserves cells with compatible
contracts. Completed state remains visible to bodies admitted earlier and to new
calls. Failed or cancelled initialization follows the lazy-static transition rules.
See [module activation](module-activation.md#lazy-static-activation).
