# Performance evidence

Use the [benchmark guide](../benchmarks/README.md) for current procedures.
These studies answer specific decisions at the revisions shown. A historical
probe, removed prototype or temporary counter describes how an observation
was made, not a command for today's checkout. The [roadmap](implementation-roadmap.md)
owns open work. A measured result is not necessarily a passing result.

## Choose a comparison

| Question | Evidence and limits |
| --- | --- |
| Which architecture hypotheses held up? | [Integrated validation](performance/architecture.md) covers task ownership, Host arity, native execution, GC and incremental builds at `5400d80c9`. |
| What blocks a large build or deployment? | [Scale](performance/scale.md): single, split and explicit units; Windows and macOS; actual VM, JIT and AOT coverage. The 10M split VM sample missed memory and first-result targets. |
| What does a cache hit save? | [Edits](performance/edits.md): fresh CLI, forced output, two roots, budget experiments and resident publication. [Scale measurements](performance/scale.md#measurement-guides) include independent checks for steps 20–23. |
| Where does compilation spend time? | [Frontend](performance/frontend.md): lexer and tree experiments, semantic queries, handoff, MIR and derive. |
| When does the user see a correct answer? | [Feedback](performance/feedback.md): resident checking, invalidation, LSP over stdio and formatting. |
| Why is a small application slow to start? | [Startup](performance/startup.md): admission versus installation, failed pruning, Host costs, modular bytecode, browser and SDK controls. |
| What does a standalone plugin cost? | [Plugin host](performance/plugin-host.md): 50 loose installations, explicit cache, idle actors, first edit, repeated reload and unload. |
| Why did the Windows VM lose ground to Lua? | [Interpreter regression](performance/vm-regression.md): full AWFY score, untaken tuple and `u64` controls, x64 dispatch, closures and short slices. |
| Which interpreter changes missed? | [Interpreter](performance/interpreter.md): IP12 lifecycle, bytecode gates, dispatch and propagation. [Records](performance/records.md): IP20 packet and text production. See [open interpreter gates](implementation-roadmap.md#interpreter-performance-follow-up). |
| Which snapshot projections pay off? | [Host interop](performance/host-interop.md) compares scalar reads and list indexing against full scans and Value controls. |
| Does storage survive a call or escape? | [Values](performance/values.md): allocation slopes, calls, joins, element access and register returns. The [layout plan](plans/value-layout.md) defines the remaining proofs and gates. |
| Is a faster codec equivalent? | [Collections and JSON](performance/collections.md): construction, retained storage, rejected prototype and matched codec. |
| Would test workers help? | [ST06](architecture/script-testing.md#st06-execution-measurements): short assertions slowed down and ordered capture retained more output. Execution stays serial; `-j` controls compilation. |
| What remains after installation? | [Runtime](performance/runtime.md) covers [fixed and live actor entry](performance/runtime.md#fixed-and-live-actor-entry-on-windows), contention, reload, retention and GC. [Storage](performance/storage.md) separates object layout from root traversal. |
| Does a local win survive the application? | [Applications](performance/applications.md): paired interpreter runs, reload and backend entry. [Native workloads](performance/native-workloads.md) and [native controls](performance/native-controls.md) separate machine code, helpers, storage and deployment. |

## Reading the numbers

- Keep workload, outcome checks, revision pair, host, build profile, features,
  job count and cache state together. Compare within a table, not across
  generations of the benchmark. A trace or allocation run can explain work
  but cannot replace an unobserved timing run.
- Separate compilation, independent verification, linking, first result and
  steady execution. A native installation is not proof of machine entry.
  Count fallback and retained versions. Never add overlapping process,
  mapped and heap peaks or independently sampled stage medians.
- Preserve misses, controls, sample counts and spread. An isolated sample
  can locate a failure but cannot establish a percentile or a speedup.
  Recheck the original operation before reusing an old denominator.

## Raw observations

The 21 October 2026 raw JSON dumps (`docs/measurements/analysis-efficiency-2026-10-21.json`
and `docs/measurements/compilation-startup-2026-10-21.json`) are retained in
Git history at commit `3fa074480`. For the separate October 3 study see the
[historical probe scope](performance/startup.md#architecture-review-measurements-2026-10-03).
