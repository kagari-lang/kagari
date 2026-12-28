# L · Which owner keeps a revision alive?

[Scale audit](README.md) · [Step 23](../implementation-roadmap.md#scale-and-sustained-operation) requires sustained operation.

The [call selection rule](../spec/module-activation.md#live-installations-and-call-selection)
fixes which body should run. Neither the [publication samples](../performance/runtime.md#shared-actor-publication)
nor [cumulative edits](../performance/edits.md#five-cumulative-updates-at-1m)
measure every pin below. Hold useful live data fixed while varying coverage,
heap and actor count independently.

## Adoption after publication

**Confirmed ownership.** [Publication](../../crates/kagari-runtime/src/vm/publication.rs)
compares the predecessor and cancellation under the lock. Retirement
of the old shared root follows unlock. [VM state](../../crates/kagari-runtime/src/vm.rs)
still holds an image until [adoption](../../crates/kagari-runtime/src/vm.rs).
Literal collection and static extension can make this first entry more
expensive than a warm call. [The reserve failure test](../../crates/kagari-runtime/src/vm/publication.rs)
requires a failed entry to leave the previous selection intact.

With A actors parked on distinct epochs, up to A distinct adopted
images can coexist in those actor fields plus the current published
image. Actors on the same epoch share a root. [Image ownership](../../crates/kagari-runtime/src/code.rs)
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

## Release versus reclamation

[Escaped selections](../../crates/kagari-runtime/src/code/lease.rs)
hold the required unit and descriptor context. [Units](../../crates/kagari-runtime/src/code/units.rs)
hold lexical children. An old closure may still create an old child,
while an ordinary helper call selects the implementation visible to the
actor. Live descriptors alone need no dispatch root. [Literal accounting](../../crates/kagari-runtime/src/heap/strings.rs)
has another collection boundary. The [SDK](../../crates/kagari/src/program/reload.rs)
separately holds replay state and can have competing drafts alive during
preparation. A source-free VM cannot stand in for that measurement.

**Control.** At fixed actor count retain one closure, queued invocation,
cold Future and parked frame across replacements. Change the ordinary
helper and the lexical child separately. Record which body actually
runs. Then release each owner, drive cleanups and compare before and
after collection and final teardown. Inject a rejected edit and competing
draft. Require no epoch or selection change from either failed publish.
Repeat with no pins and with source replay disabled. [Unit release](../../crates/kagari-runtime/src/code/units.rs),
[Future transfer](../../crates/kagari-runtime/src/heap/tests.rs)
and [native text retirement](../../crates/kagari-runtime/src/compact/jit/tier/tests.rs)
cover different owners. No revision quota or duplicate generation index
is justified by a working-set plateau alone.
