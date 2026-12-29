# Architecture validation assignments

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
