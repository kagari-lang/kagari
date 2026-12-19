# Shared program publication

[`Engine::link`](../../../crates/kagari-runtime/src/api/engine.rs) binds a
verified image to the selected sealed providers. A usable publication
contract also produces a [directory](../../../crates/kagari-bytecode/src/patch/directory.rs)
of immutable installation facts and stable slots. An execution-only
installation can still run. Converting the program to a shared program
leaves previously created actors on their original view.

## Preparing a change

The [SDK](../../../crates/kagari/src/program/reload.rs) pins the committed
Runtime base together with its source capture before acquiring edits.
The compiler checks affected declarations and lowers their installed
applications, including private specializations whose last source call
disappeared. A stripped producer submits [patch bytes](../../spec/bytecode/patches.md)
against the portable predecessor. The host supplies writable owners.
Neither the patch nor attached diagnostic source can authorize a provider
change or invent a relationship on an existing receiver.

Both paths resolve local operands against that directory and the private
additions. [Linking](../../../crates/kagari-runtime/src/code/patch.rs)
consumes the verified bodies, maps ordinary references to stable slots
and resolves lexical edges within each supplied family. It shares the
unchanged pages of the previous publication. The installation keeps
contracts and grants. It does not accumulate previous function bodies.

[Publication](../../../crates/kagari-runtime/src/vm/publication.rs) checks
the exact live base and cancellation before switching the root. The SDK
serializes its replay action with that switch. A successful source edit
advances replay. An independent patch clears it. A stale or failed draft
leaves both usable. No script, initializer or host callback runs at commit.

## Actor entry and the published epoch

An actor owns its adopted root. Outer entry compares the adopted epoch
with the installation's published epoch. On a mismatch it captures a
committed root under the publication mutex, then releases the mutex.
A first entry also checks the visible static prefix. Reserve the missing
suffix of cells and roots before advancing either length or the view.
A failed reserve leaves all three unchanged. A publication that overtakes
the capture is visible at the next outer boundary. Synchronous reentry
uses the existing activation throughout.

For example, if B adds a lazy cell and C changes its ordinary helper, an
actor skipping B allocates one cell at C. First access enters B's recipe,
which calls C's helper. Ready values, failures and roots survive adoption.
The immutable prefix replaces delivery queues and actor registration.

## Exact old bodies, current ordinary calls

A [code lease](../../../crates/kagari-runtime/src/code/lease.rs) selects
a strongly connected unit of lexical bodies, its outgoing exact children
and the descriptor view of execution. Closures, Futures and parked frames
keep this selection. A resumed frame can still create a child using the
old capture layout. Its ordinary `helper()` resolves through the adopted
root even if the caller and helper were prepared together. Named handles
and public aliases keep their original declaration. See [activation](../../spec/module-activation.md#live-installations-and-call-selection).

An executing table leases its referenced string literals. Before exposing
a raw leaf the actor [attaches the table](../../../crates/kagari-runtime/src/heap/strings.rs).
Collection preserves externally reachable leaves independently of their
retired code and protects tables that can still be read by native frames.
Interning uses weak references. Live objects keep layout and diagnostic
facts without holding unrelated executable units.

## Native publication

[Native addresses](../../../crates/kagari-runtime/src/code/machine.rs)
belong to one root. A reused number cannot identify a definition outside
that root. Each optimized entry records its final assumptions. Removing a
target invalidates its consumers. An old general entry can still use
ordinary selection. Installed machine code and code on the stack retain
their allocation owners until their last use.

The [worker](../../../crates/kagari-runtime/src/compact/jit/tier.rs)
compiles outside the publication lock. Integration checks selected
definitions against the current installation and merges valid entries.
The actor caches its adopted machine view. A stable entry compares the
worker generation and reuses that view. A semantic publication also
refreshes it. Neither path changes an active turn. See [JIT](../../spec/jit.md#code-lifetime-and-reload).
