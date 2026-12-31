# Architecture validation assignments

See the [integrated report](../docs/performance/architecture.md) and [portable witnesses](#integrated-witnesses)
for results and focused follow-up.

Dispatch one letter per machine. Each assignment is independent and includes the
[common rules](#common-rules). These are baseline studies, not approvals to
implement the [candidate designs](../docs/plans/proposals/architecture-overview.md).

## Common rules

- Read [AGENTS.md](../AGENTS.md). Confirm the requested Git commit and a clean
  checkout before collecting evidence. Do not switch revisions, change production
  code, update dependencies, commit or push. Do not run workspace-wide tests.
- From the repository root, run the indicated [models](tools/architecture_models.py)
  first. They need `uv`, Python, Rust 2024, `rustfmt` and a native linker. Model
  agreement is not production evidence. Use bounded commands. Start small;
  report missing tools, unsupported routes, timeouts and failed checks separately.
  Never count a zero-test filter, incomplete suite or unexpected fallback as a pass.
- Use one otherwise idle host per timing series. Do not overlap builds, diagnostics,
  other workloads or profilers with timing. Keep before/after pairs on the same
  host with matched settings. Compare trends, not absolute times, across machines.
- Keep raw results in the drivers' `target/` directories. Write a portable summary
  to `target/architecture-review/<letter>/report.md`, creating the directory first.
  Include revision, OS/architecture, CPU/RAM, power conditions, toolchains, profile,
  features, jobs, caches, commands, worker identities, sample counts and evidence
  paths. Separate build/load, first result and steady execution. List each finding,
  its counterexample, unresolved questions and the next discriminating experiment.
  Return the summary and evidence directory list to the coordinator; ignored files
  do not travel with Git. No raw dumps in tracked documentation.

## A — Native performance and AWFY

**Question:** Which gaps against warmed HotSpot repeat, and what actual work
could explain them? Use a JIT-capable host with both `java` and `javac` available.
Read [HotSpot acceptance](suites/awfy/README.md#hotspot-acceptance) and the
[measurement protocol](../docs/plans/native-workloads.md#research-protocol-for-the-next-machine).

```sh
uv run python benchmarks/tools/architecture_models.py 07 11 12
uv run python scripts/bench.py check awfy --engines jit,java-jit --only storage --overflow-checks off
uv run python scripts/bench.py run awfy --full --engines jit,java-jit --overflow-checks off --runs 4 --warmups 30 --samples 11
```

Require 14 cases × 4 rounds × 2 engines, including 56 verified full-native Kagari
results. Report per-case ratios, paired ranges, rounds at or above 2× and micro,
macro and overall geometric means. Keep the smoke check out of scoring. On the
largest repeatable gaps, use [separate diagnostics](README.md#jit-isolation-controls)
to distinguish calls, allocation/fill, stores and GC. Do not charge SOM containers
to Std or infer causes from slowdown ratios. Rank the top three experiments.

## B — W6 memory, pressure and pauses

**Question:** Does the application pay primarily for allocation, survival,
reclamation or idle retention? Read [GC frames](README.md#gc-frames) and
[09a](../docs/plans/proposals/architecture/collection-pacing.md). Use a JIT-capable host.

```sh
uv run python benchmarks/tools/architecture_models.py 08 09 14
cargo build --locked --release -p kagari-bench
```

Save `target/release/kagari-bench` as `target/gc/w6` **before** rebuilding with
`cargo build --locked --release -p kagari-bench --features gc-stats`. Save that
worker as `target/gc/w6-time`. Create `target/gc` first and include `.exe` on
Windows in source, destination and driver arguments. Never mix worker types in
`--compare`. For each worker start with this shape (ordinary worker shown):

```sh
uv run python benchmarks/tools/gc_frames.py target/gc/w6 jit graph 150 1024 16384 --frames 128 --warmups 16 --runs 1
```

After smoke validation, use four fresh runs, 2,048 warmups and 310,000 measured
frames for the 0 and 150 MiB graph controls. Keep ring and churn fixed. Separately
probe 150 MiB with `--heap-bytes 158334976` (151 MiB); start short and stop if
admission fails or full collections dominate. Use the documented `buffer`,
`vm roots` and `arena` controls to isolate replacements, external roots and reload.
Verify checksums at matching settings. Report ordinary throughput separately from
instrumented whole-poll and frame tails, maxima, Full counts, debt and charge.
Distinguish sampled charge, page backing and RSS. Report unavailable percentiles
or counters as missing. Do not claim stress coverage from a frame benchmark.

## C — Large builds and incremental delivery

**Question:** What does a dependency edit actually save on each of the three
[build routes](../docs/implementation-roadmap.md#cross-package-build-measurements)?
Use a host with sufficient memory and free local disk. Follow the
[scale controls](../docs/performance/scale.md#measurement-guides).

```sh
uv run python benchmarks/tools/architecture_models.py 01 02 03 04 05
cargo build --locked --release -p kagari-cli --bin kg
cargo build --locked --release -p kagari --features source,stdlib --example mega_scale
uv run python -c "from pathlib import Path; import os, shutil; p = Path('target/release/examples/mega_scale' + ('.exe' if os.name == 'nt' else '')); shutil.copy2(p, p.with_name('scale04_vm' + p.suffix))"
uv run python scripts/scale04.py arch-c --size 5k --case '(single|split|pairs)-(clean-base|prebuilt-base|delivery-base|(warm|forced)-(base|private|leaf))-j1-base-r2-0$' --list
```

`scale04_vm` is the [driver's saved worker name](../scripts/scale04_build.py), not a
Cargo target. Use a dedicated checkout; do not overwrite a different study's
worker. Expect 23 rows. Remove `--list` to execute. Repeat the same selection at
`100k`, then `1m` only after both roots pass and resources permit. Keep `arch-c`
for resumption. Do not enable `--capacity` or expand to the full matrix.

Compare clean, exact, leaf and private edits against forced outputs, including
supplier costs and prebuilt pairs. Check artifact bytes within one layout and
source-free checksums and broad results across layouts. Report game, viewer and
combined time, cache size and peak child memory separately. Use
[report_scale04.py](../scripts/report_scale04.py) on the printed journal directory.
One sample per row is a sizing probe, not P95 or roadmap acceptance.

## D — Reload, cancellation and ownership

**Question:** Do retained computations use the intended code and release their
resources on completion, cancellation and failure? Read the [runtime review](../docs/review/runtime.md),
[Host contract](../docs/spec/embedding-api.md) and [selection rules](../docs/spec/module-activation.md#live-installations-and-call-selection).

```sh
uv run python benchmarks/tools/architecture_models.py 06 07 10 13
cargo test --locked -p kagari-runtime --lib --no-fail-fast -- api::tests::wake:: task::ready::tests:: vm::tests::async_execution::closure_reload:: cancellation_after_wake owned_string_completion
cargo test --locked -p kagari --lib --features source --no-fail-fast -- generic_reload::
```

Repeat the Runtime selection with `--features cancellation` before `--`.
Use the [cross-system cases](../docs/plans/proposals/architecture-overview.md#cross-system-review)
to trace publication, adoption, inner calls, parking, cancellation, Host loans
and final release. Distinguish a retired dispatch entry from its last reader.
For the open [wait handoff](../docs/review/runtime.md#wait-handoff-and-cleanup-source-questions)
and [adapter arity](../docs/review.md#embedding-and-tooling-gaps) questions, check
which assertions actually exercise the specified route. Do not substitute a
Native receiver for a Host receiver or a passing model for a Runtime test.
Report a coverage table: observed result, expected invariant, evidence and
remaining test needed. Separate missing coverage from reproduced failures.

## Integrated witnesses

Use the [measured baseline](../docs/performance/architecture.md) for expected outcomes at
`5400d80c9`. Run the following commands **from a checkout containing this guide and the new
witnesses**. The measured commit itself predates these files. No previous `target/` tree or
external path is required. Start with the models under Common rules, then use a focused case.

```sh
uv run python benchmarks/tools/architecture_cases.py vm admission::
uv run python benchmarks/tools/architecture_cases.py vm owners::self_cancel
uv run python benchmarks/tools/architecture_cases.py vm arity::shared_07
uv run python benchmarks/tools/architecture_cases.py vm scope::scope_drop_256_2
```

Run commands individually. Known failures return nonzero. The
[runner](tools/architecture_cases.py) builds the locked local SDK and obtains Rust and native
library paths directly from that build. It links standalone [test cases](tools/architecture_cases/main.rs)
with Rust 2024, opt-level 1 and unwind. It runs one test thread, rejects zero matches and writes
the executable under `target/architecture-cases/`. It leaves the workspace test graph unchanged.
Use a native host toolchain and default Cargo target. The build deadline is 30 minutes,
link deadline six minutes and SDK test deadline five minutes. Keep stderr when comparing runs.
Some controls intentionally catch a panic, so read the final assertion and effect, not just the
panic hook. Omit the selector to run all 100 SDK cases for one mode.

| Mode | Features beyond defaults | Baseline outcome on the measured host |
| --- | --- | --- |
| `vm` | `source,derive` | 66 passed, 34 failed |
| `cancel` | `source,derive,cancellation` | 67 passed, 33 failed |
| `jit` | `source,derive,jit` | 66 passed, 34 failed |

- [Admission](tools/architecture_cases/admission.rs) passed all 19 cases. In particular, follow
  `MakeFuture` to the selected body in `depth_33`. Do not compare a generated body name to the
  factory name or assume a stripped artifact lost its source anchor.
- [Host methods](tools/architecture_cases/arity.rs) generate the same two receiver families
  at each arity. Both `shared_07` through `shared_16` and `unique_mixed_07` through
  `unique_mixed_16` reached registration but failed installation. The remaining 15 cases passed.
  After correction, require both checked calls per supported shape and keep the separate
  17-argument dynamic Script control.
- [Ownership](tools/architecture_cases/owners.rs) failed `abandoned_call_panicking_hint_drop`,
  `extra_close_secondary_panic`, `extra_forward_disarm_panics` and `wake_panicking_payload_drop`.
  Only `vm` and `jit` additionally failed `self_cancel`. Preserve the legal completed prefix and
  independent producer. A cancelled waiting task should free its slot without a reply.
- [Scope](tools/architecture_cases/scope.rs) failed `fan_complete_2`, `fan_drop_2`,
  `forward_first` and both `scope_close_N_2` and `scope_drop_N_2` for N = 2, 8, 256.
  Compare [terminal outcomes, accepted replies and writes](../docs/performance/architecture/handoff.md).
  Check the failing set, not only its size. The assertions express desired cleanup, so a fix
  should reduce the number of failures. The external subscriber unwind guarantee needs a decision.

```sh
uv run python benchmarks/tools/architecture_cases.py stress
```

The [stress runner](tools/architecture_cases/stress.rs) requires JIT support.
It checks generated closure reservations and compares 32 and 1,024 calls
under off, every, spaced and seeded schedules for VM, forced public JIT and
ordinary JIT. The fixed and dynamic cases require identical ordinal digests,
exact allocation charges and positive post-trace fast hits on the optimized
route. Compare the [original coverage gap](../docs/performance/architecture/memory.md#interpreted-raw-writes-and-actual-generated-entries).
This short replay uses one pass with invocation counters. The original study also used separate
raw tracing processes and repetitions. Diagnostics on stderr can be large.

The original stock initializer assertion and the corrected feature-dependent filters are separate
from this SDK suite. Check these individually when revisiting their owners.

```sh
cargo test --locked -p kagari-runtime --lib --features cancellation --no-fail-fast -- initializer_cancellation_policy_preserves_terminal_arbitration
cargo test --locked -p kagari-runtime --lib --features cancellation --no-fail-fast -- running_entry_observes_local
cargo test --locked -p kagari --lib --features source,derive,jit,stdlib --no-fail-fast -- host_method_conversion_limits cross_module_callbacks module::tests::array_loans::
cargo test --locked -p kagari-stdlib --lib --features full --no-fail-fast -- library_collections::hash_tables::
```

The first selection had three failures at the measured revision. The remaining selections passed
one, six and ten cases respectively. See [the location comparison](../docs/performance/architecture/lifecycle.md#repeatability-resource-checks-and-the-test-oracle).

## Repeating the measured workloads

Apply Common rules and the A–D instructions above. Use the current source and toolchain on the
destination host for a new baseline, then repeat on that host with the candidate. A journal
restored from another machine cannot measure the destination host.

- **A.** Repeat the full scored command with identical KBCs for the replication. Keep cold stages,
  Java switches and JIT controls separate. See the [fill workload](tools/architecture_cases/fill.kgr)
  and [paired protocol](../docs/performance/architecture/native.md#controlled-construction-and-fill).
- **B.** For each label below, append the arguments to
  `uv run python benchmarks/tools/gc_frames.py target/gc/w6`. Repeat with `w6-time`.
  Match checksums and compare with the [tail tables](../docs/performance/architecture/tails.md).
  The four `re-` rows repeated their named controls after background indexing. The single short
  pressure row met the stop condition. Check resources before escalating on another machine.
- **C.** Use the three sizes and fresh primes above. The [input and result table](../docs/performance/architecture/equivalence.md)
  gives both root oracles. Compare hashes within a fixed layout and source origin.
- **D.** Compare the stock selectors above with the integrated witnesses. Internal weak-owner
  counters, allocator observations and Miri probes required temporary test instrumentation.
  Their methods and limits are in the reports. They are not part of the portable SDK test runner.

| W6 label | Arguments following the worker path |
| --- | --- |
| smoke | `jit graph 150 1024 16384 --frames 128 --warmups 16 --runs 1` |
| graph0 | `jit graph 0 1024 16384 --frames 310000 --warmups 2048 --runs 4` |
| graph150 | `jit graph 150 1024 16384 --frames 310000 --warmups 2048 --runs 4` |
| pressure-check | `jit graph 150 1024 16384 --frames 128 --warmups 16 --runs 1 --heap-bytes 158334976` |
| buffer | `jit buffer 32 1024 1048576 --frames 160 --warmups 0 --runs 4` |
| links | `jit links 1 65536 65536 --frames 1024 --warmups 0 --runs 4` |
| drop | `jit drop 150 65536 16384 --frames 6000 --warmups 0 --runs 4` |
| roots20 | `vm roots 524288 65536 8 --frames 190 --warmups 0 --runs 4 --heap-bytes 20971520` |
| roots8 | `vm roots 524288 65536 8 --frames 190 --warmups 0 --runs 4 --heap-bytes 134217728` |
| roots9 | `vm roots 524288 65536 9 --frames 190 --warmups 0 --runs 4 --heap-bytes 134217728` |
| reload | `jit arena 4 1024 2000 --frames 25000 --warmups 512 --runs 4` |
| noreload | `jit arena 4 1024 0 --frames 25000 --warmups 512 --runs 4` |
| fanout | `jit fanout 150 1024 16384 --frames 6000 --warmups 0 --runs 4` |
| writes | `jit writes 150 65536 16384 --frames 25000 --warmups 2048 --runs 4` |
| re-reload | `jit arena 4 1024 2000 --frames 25000 --warmups 512 --runs 4` |
| re-noreload | `jit arena 4 1024 0 --frames 25000 --warmups 512 --runs 4` |
| re-fanout | `jit fanout 150 1024 16384 --frames 6000 --warmups 0 --runs 4` |
| re-writes | `jit writes 150 65536 16384 --frames 25000 --warmups 2048 --runs 4` |
| roots8free | `vm roots 524288 65536 8 --frames 190 --warmups 0 --runs 4` |
| roots9free | `vm roots 524288 65536 9 --frames 190 --warmups 0 --runs 4` |
| drop1 | `jit drop 150 65536 16384 --frames 1 --warmups 0 --runs 4` |
| buffer320 | `jit buffer 32 1024 1048576 --frames 320 --warmups 0 --runs 4` |
| graph8 | `jit graph 8 1024 16384 --frames 25000 --warmups 256 --runs 4` |
| ring0 | `jit graph 0 524288 16384 --frames 310000 --warmups 2048 --runs 4` |
| ring150 | `jit graph 150 524288 16384 --frames 310000 --warmups 2048 --runs 4` |
| graph200 | `jit graph 200 1024 16384 --frames 310000 --warmups 2048 --runs 4` |

## Build and delivery regressions

The baseline selected six SDK cases, two CLI cases and five compiler cases. Compare the selected
tests with the [incremental delivery controls](../docs/performance/architecture/delivery.md#where-reuse-must-stop).

```sh
cargo test --locked -p kagari --lib --features source \
  --no-fail-fast -- \
  driver::incremental::tests::
cargo test --locked -p kagari-cli --bin kg --test toolchain \
  --no-fail-fast -- \
  competing_publications_read_one_generation_and_never_revive_a_cleaned_root \
  library_units_close_private_templates_after_source_removal
cargo test --locked -p kagari-compiler --lib \
  --no-fail-fast -- \
  closed_edits_rebuild_pools_and_leave_demand_changes_to_the_scheduler \
  worklist_interface_wrapper_survives_late_foreign_body_without_regeneration \
  worklist_fixed_slot_layout_survives_late_foreign_body_without_regeneration \
  worklist_chain_and_converging_demands_do_not_regenerate_bodies \
  worklist_recursive_dependency_reuses_the_admitted_body
```
