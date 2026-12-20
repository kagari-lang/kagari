# L. What keeps an old revision alive

[Audit index](README.md) · Steps 06, 09–10, 23, 28–30. Snapshot `896408c6d`.

A server publishes B and C. One actor remains idle on A. A second
actor adopts C and runs a closure it created in A. The idle actor and
the closure have different retention costs.

```mermaid
flowchart LR
    R[Capture Replay and base] --> B[Build candidate off lock]
    B --> C{Current base and valid cancellation state}
    C -->|No| F[Reject without publication]
    C -->|Yes| P[Switch root and publish epoch]
    P --> D[Unlock and drop previous shared owner]
    P --> A[Actor next outer entry]
    A --> S{Static suffix reserved}
    S -->|Yes| N[Refresh native view and adopt]
    S -->|No| O[Keep prior view]
```

```mermaid
flowchart TD
    U[SharedProgram] --> C[Current image C]
    I[Idle actor] --> A[Adopted image A]
    A --> R[Dispatch root A]
    R --> E[Lexical code units]
    L[Retained closure or Future] --> V[Selected unit and descriptors]
    V --> E
    E --> K[Exact child units]
    V -. ordinary call on active actor .-> C
    H[Source enabled SDK] --> P[Current compiler Replay]
```

## L1 · High · Idle actors retain adopted roots

**Confirmed ownership.** [Publication](../../crates/kagari-runtime/src/vm/publication.rs#L73-L121)
compares the predecessor and cancellation under the lock. Retirement
of the old shared root follows unlock. [VM state](../../crates/kagari-runtime/src/vm.rs#L387-L405)
still holds an image until [adoption](../../crates/kagari-runtime/src/vm.rs#L518-L540).
Literal collection and static extension can make this first entry more
expensive than a warm call. [The reserve failure test](../../crates/kagari-runtime/src/vm/publication.rs#L164-L236)
requires a failed entry to leave the previous selection intact.

With A actors parked on distinct epochs, up to A distinct adopted
images can coexist in those actor fields plus the current published
image. Actors on the same epoch share a root. [Image ownership](../../crates/kagari-runtime/src/code.rs#L258-L332)
includes persistent slots and shared components. Multiplying the latest
image size by the number of actors overcounts shared storage. There is
no demonstrated leak here.

**Step 23.** Measure a synchronized cohort and a staggered cohort with
identical live data and update history. Let the second cohort skip
several releases. Separately record publication, first admission,
quiescent bytes and actor drop. Attribute unique binding pages, changed
units, literal leaves, native mappings, static growth and heap capacity.
If idle roots dominate, first test advancing actors at an existing legal
Host boundary. Never rewrite a running actor or discard a view required
for a failed adoption retry.

## L2 · High · Publication, release and reclamation are distinct

[Escaped selections](../../crates/kagari-runtime/src/code/lease.rs#L95-L145)
hold the required unit and descriptor context. [Units](../../crates/kagari-runtime/src/code/units.rs#L14-L65)
hold lexical children. An old closure may still create an old child,
while an ordinary helper call selects the implementation visible to the
actor. Live descriptors alone need no dispatch root. [Literal accounting](../../crates/kagari-runtime/src/heap/strings.rs#L165-L241)
has another collection boundary. The [SDK](../../crates/kagari/src/program/reload.rs#L54-L111)
separately holds replay state and can have competing drafts alive during
preparation. A source-free VM cannot stand in for that measurement.

**Control.** At fixed actor count retain one closure, queued invocation,
cold Future and parked frame across replacements. Change the ordinary
helper and the lexical child separately. Record which body actually
runs. Then release each owner, drive cleanups and compare before and
after collection and final teardown. Inject a rejected edit and competing
draft. Require no epoch or selection change from either failed publish.
Repeat with no pins and with source replay disabled. [Unit release](../../crates/kagari-runtime/src/code/units.rs#L316-L360),
[Future transfer](../../crates/kagari-runtime/src/heap/tests.rs#L706-L749)
and [native text retirement](../../crates/kagari-runtime/src/compact/jit/tier/tests.rs#L418-L454)
cover different owners. No revision quota or duplicate generation index
is justified by a working-set plateau alone.
