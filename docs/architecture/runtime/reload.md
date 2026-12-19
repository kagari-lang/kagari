# Shared program publication

This walkthrough describes the implemented complete successor. The
[incremental design](../../simplified-hot-reload-design.md#ownership-and-execution)
keeps the actor protocol and changes how code and directories are owned.

`Engine::link` validates a verified code image against the selected sealed providers.
`Program::into_shared` exposes a shared installation for independent actors.
`SharedProgram::prepare_update` stages a candidate against one base publication.
The [source scheduler](../../../crates/kagari-compiler/src/source/program/scheduler.rs)
uses the base's concrete requests when lowering a checked candidate. A stripped
candidate supplies its own complete graph. Bytecode checks closed views,
slots and targets. Neither path asks Runtime to repeat trait selection.

[Runtime](../../../crates/kagari-runtime/src/code.rs) checks published contracts,
stable slots, cells, providers and [coverage](../../../crates/kagari-runtime/src/code/demand.rs).
The installation keeps concrete keys including private applications that
may have lost their last source caller. A successor covers its immediate
base, which already covers earlier publications. The current `CodeLease`
owns the image's body array and compiled code. A single old closure can
therefore retain unrelated bodies. `publish` checks the exact base under
the publication lock and commits the checked image and its requirements
together.

## Actor entry and the published epoch

Each actor owns an `Arc` to its adopted image. On outer entry it compares its
adopted epoch with the installation's atomic publication epoch. A match reuses
that image without taking the publication mutex or cloning the image reference.
An actor with no installed static cells still prepares the initial recipes and
roots from its selected image, even on a match.

Publication stores the new epoch after committing the image and introduction
history under the publication mutex. An actor that observes a different epoch
captures one committed image and its pending introduction batches under the
mutex, reserves actor-local storage outside it, then updates its registration.
A failed reserve leaves both the actor's image and its registration unchanged.
If another publication overtakes the captured image during reserve, this entry
adopts only the captured epoch and the next outer entry can catch up again.

## Exact old bodies, current ordinary calls

A closure created before publication leases its selected body and its type and
provider environment. If the next publication changes `helper`, an ordinary `helper()` from inside
that closure selects the current function. A named function bound before publication likewise
selects the current body of its already checked declaration when invoked. Moving
an export alias affects future binding while existing typed handles keep their
declaration. Actor-local statics survive compatible code updates. Parked tasks can
resume on the old body, using the same actor-local state.

See [live installations and call selection](../../spec/module-activation.md#live-installations-and-call-selection)
and [retained demand coverage](../../spec/module-activation.md#retained-demand-coverage-and-bounds).
