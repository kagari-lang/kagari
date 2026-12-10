# Shared program publication

`Engine::link` validates a verified code image against the selected sealed providers.
`Program::into_shared` exposes a shared installation for independent actors.
`SharedProgram::prepare_update` stages a candidate against one base publication.
The source SDK can lower a detached checked candidate against the admitted demand
envelope before preparing the update. `publish` rechecks compatibility, retained
demands and the base generation before changing the live code selection.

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
