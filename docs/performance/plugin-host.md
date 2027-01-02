# Loose plugin startup and first edit

[Evidence index](../performance-baseline.md) · [Cache contract](../spec/embedding-api.md#package-compilation-cache) · [Reference host](../../crates/kagari/examples/plugin_host/main.rs)

**Use an explicit store for repeatedly launched, mostly unchanged plugins.**
With 50 independent installations, a populated store reduced median time to
registered hooks from 2,618 ms without caching to 109 ms. Filling an empty
store took 2,981 ms. The first edit of all 50 warm installations then took
2,405 ms. A host that immediately edits every plugin should not count the
startup saving as eliminated work.

## Workload and controls

Windows 11 10.0.26300, Intel Core i9-12900K (16 cores, 24 logical CPUs),
63.7 GiB visible RAM, x86_64-pc-windows-msvc, rustc 1.101.0 (`4fe83d837`,
LLVM 23.1.8), Cargo 1.101.0. Workspace release profile, fat LTO, default
Cargo jobs and target directory, `kagari` default features plus `cancellation`,
interpreter, no JIT. SDK revision `7221844a0` with the accompanying example.

[Driver](../../scripts/plugin_host.py) and [stage boundaries](../../crates/kagari/examples/plugin_host/measure.rs):
five blocks, each with five fresh processes in table order. The host compiles
and drives plugins serially, with one watchdog worker. Each plugin is a
separate loose file derived from [indent.kgr](../../crates/kagari/examples/plugin_host/sample/plugins/indent.kgr),
with a unique command name and a captured save handler. Each owns one
`Program`, actor and registration set. No package, configuration file or
editor discovery is timed. Sources are prepared before timing; the OS file
cache is not flushed. Cold and warm refer to the SDK store, not physical I/O.
Each warm process uses the preceding cold process's files and directory.
The driver checks 50 delivery seals and modification times for replacement;
this is a populated-store measurement, not a per-request hit counter.

## Startup

Median milliseconds. Ready is the median of per-process sums of engine,
compile/load (including verification and linking), and actor registration.
Brackets show the five-run range. Process launch, build, file preparation,
sampling and interprocess waits are excluded. Dispatch is separate: one
verified save event per actor, including watchdog handoffs.

| Plugins / store | Engine | Compile or load | Register | Ready [min–max] | Dispatch |
| --- | ---: | ---: | ---: | ---: | ---: |
| Engine only | 7.719 | — | — | 7.719 [7.644–8.027] | — |
| 1 / disabled | 8.105 | 52.163 | 0.195 | 60.431 [58.775–61.418] | 0.014 |
| 50 / disabled | 7.850 | 2609.276 | 0.718 | 2618.051 [2513.826–2837.256] | 0.116 |
| 50 / empty | 7.763 | 2972.523 | 0.720 | 2980.907 [2861.765–3126.604] | 0.112 |
| 50 / populated | 7.709 | 100.129 | 0.762 | 108.790 [104.676–144.225] | 0.102 |

## Residency and reload

Cells are **elapsed ms · working set / private bytes in MiB**, each a median.
The parent samples the paused child with `K32GetProcessMemoryInfo` after
each stage. Working set is the Windows resident measurement; Private Bytes
is private committed memory, not an additional resident quantity. Neither
is a peak or an actor-heap counter. Engine alone: **9.71 / 3.42 MiB**.

| Stage | 1 / disabled | 50 / disabled | 50 / empty | 50 / populated |
| --- | ---: | ---: | ---: | ---: |
| Compile or load | 52.163 · 27.17 / 13.52 | 2609.276 · 442.96 / 440.55 | 2972.523 · 443.51 / 440.87 | 100.129 · 11.30 / 4.13 |
| Idle after dispatch | 0.014 · 27.54 / 13.58 | 0.116 · 443.35 / 440.60 | 0.112 · 443.94 / 441.19 | 0.102 · 12.62 / 5.00 |
| `collect_idle()` | 0.014 · 27.58 / 13.58 | 0.054 · 443.39 / 440.60 | 0.044 · 443.98 / 441.19 | 0.042 · 12.67 / 5.00 |
| First edit | 0.601 · 28.03 / 13.60 | 17.838 · 445.77 / 442.39 | 17.161 · 446.86 / 443.59 | 2404.965 · 443.43 / 442.00 |
| Next two edits combined | 0.685 · 28.12 / 13.62 | 35.252 · 446.34 / 442.91 | 34.093 · 447.06 / 443.84 | 36.138 · 444.17 / 442.60 |
| Unload, engine live | 3.008 · 19.57 / 5.87 | 128.813 · 22.08 / 8.31 | 130.736 · 22.54 / 8.74 | 130.163 · 20.80 / 7.70 |

Each round replaces the helper body in every program via `reload_source`
while retaining the original closures. Dispatch verifies new results before
each memory sample, outside the edit timers. On a cache hit the first edit
recovers a checked baseline from captured source. The warm first-edit range
was 2,337–2,571 ms, versus 36–37 ms for both subsequent rounds together.
The large residency difference already appears before actor creation.
`collect_idle()` did not materially reduce process memory here; it cannot
release the program's live compiler state. Unloading drops installations,
actors, hooks and the watchdog, not the engine. These samples do not measure
long-term leak rates or memory attributable to an individual closure.
