# Are We Fast Yet? in Kagari

Use this suite to compare execution of complete algorithms, not a particular
standard library or foreign function interface. See [the benchmark guide](../../README.md)
for regression gates, smaller mechanism tests and profiling. The [pinned upstream
sources](../../upstream/awfy/README.md) include Java and Lua implementations and
license notices. Kagari ports are derived from those sources; retain the notices.
No upstream checkout, system Lua, network download of benchmarks or JDK is needed
for `vm,lua` once Cargo dependencies are available.

```sh
uv run python scripts/bench.py list awfy
uv run python scripts/bench.py check awfy --engines vm,lua,jit
uv run python scripts/bench.py run awfy --quick --runs 1
uv run python scripts/bench.py run awfy --only list,nbody --engines vm,lua,jit
uv run python scripts/bench.py run awfy --group macro --engines vm,lua,java-int
uv run python scripts/bench.py run awfy --engines vm,lua,jit,java-int,java-jit --runs 2 --warmups 2 --samples 3
uv run python scripts/bench.py count awfy --only json,richards --reduced
uv run python scripts/bench.py profile awfy --only list
```

## Selection and costs

- [cases.csv](cases.csv) specifies the Java class, group, upstream inner argument
  from [rebench.conf](../../upstream/awfy/rebench.conf), smaller check argument,
  quick subset and ordered SOM sources. There are nine [micro](micro/) and five
  [macro](macro/) cases. AWFY micro cases are independent of `bench.py run micro`.
- `check` invokes each oracle once with the smaller argument; no samples or score.
  Havlak still performs the graph construction and additional recognition passes.
  `--quick` selects six cases, **not** smaller inputs. Use one of `--only`,
  `--quick`, `--group` at a time. `count` observes VM instructions, not elapsed
  time. It uses full inputs unless `--reduced` is given. `profile` samples one
  full VM workload on Windows x64 or macOS, separately from timing.
- `run` defaults to `vm,lua`, two independent process rounds, two untimed warmups
  and three measured samples per worker. A sample is one verified complete inner
  loop, not a single iteration or a process. A full five-engine comparison can
  take **over 20 minutes**. Use a focused selection during development.
- `jit` and `aot` request Kagari native code; AOT deployment requires x86-64
  Windows MSVC. `java-int` and `java-jit` need `java` and `javac` on PATH
  (tested with JDK 17). Both use `-Xss16m`; only `java-int` uses `-Xint`.
  `java-jit` means JVM defaults, not verified C2 compilation or convergence.
  Avoid inherited JVM flags and competing builds or workloads while timing.

## Execution and evidence

[The scheduler](../../tools/awfy.py) builds once, prepares bytecode and JVM
classes before timing, and rotates engine order by case and round. It starts a
fresh process per (round, case, engine). Kagari source is the required [SOM
helpers](som/), the case and a generated `main` calling `run(n)`. The cache key
includes the worker binary, manifest, exact component bytes and input scale.
The worker verifies and links the bytecode in each process. Java classes use a
separate key covering the JDK versions, flags and Java sources. Delete
`target/bench/cache/` to rebuild disposable inputs. Named executable freezes
are for matched comparisons, not cross-language scoring.

[The Rust worker](../../src/awfy.rs) uses a separate, untimed actor to count
interpreted/JIT/AOT frames on the selected input. The machine stack is 64 MiB;
Compact permits 16,384 frames and 32 MiB of execution storage to accommodate
Havlak DFS. The measured actor does not run with observation enabled. A probe
classifies the route, **not** native instruction coverage. Native frames may
still use Runtime helpers. Mixed routes retain their timings but no speed score;
all-interpreted fallback and unavailable AOT have no native timings. A trap or
wrong result fails the command. Lua uses the vendored modules directly, with
`package.path` restricted to the pinned directory. [Java](../../tools/AwfyRunner.java)
uses upstream `innerBenchmarkLoop`. All workers check the oracle on every
invocation. Timers are `Instant` or `System.nanoTime`; GC runs normally.

Each run writes metadata and worker logs under `target/bench/runs/`. Timing adds
`samples.csv` (ns), `results.json` and `report.md` (ms). For multiple rounds,
`checkpoint-N/` contains only complete rounds through N, explicitly marked as
interim. Do not pool partial processes or substitute a checkpoint for the
requested final report. Take the median within each process, then the median of
those medians for time. For speed, pair by round, divide Lua time by engine time
and take the median of those ratios for each case. Higher is faster. Only the
full set of 14 valid pairs earns an equally weighted geometric mean. Report
coverage separately; no imputed times, Java from other machines or stdlib rows.

## What is comparable

All data structures and algorithms under test run in Script, including the JSON
parser, Richards task functions, CD red-black tree and Havlak loop finder. Basic
arrays, `Buffer`, string operations and math primitives remain language services.
This is not a claim of identical machine work, zero runtime helpers or bitwise
identical allocation behavior. In particular:

- [List](micro/list.kgr) uses `Option<Element>` rather than nullable pointers.
  [Storage](micro/storage.kgr) creates actual variable-size arrays as in Java;
  [Lua](../../upstream/awfy/lua/storage.lua#L41) stores the length in a table.
- [JSON](macro/json.kgr#L291) assembles the 25,820-byte input in a static
  initializer once per actor, then parses it `n` times per invocation. DeltaBlue uses Script strength lookup and a local
  sort. Specialized SOM helpers implement the subset needed by these algorithms.
- [Havlak](macro/havlak.kgr) follows [Java](../../upstream/awfy/java/havlak/LoopTesterApp.java#L105).
  [Upstream Lua](../../upstream/awfy/lua/havlak.lua#L576) runs an inclusive
  additional-pass loop (51 vs 50) and connects trees differently. The upstream
  oracle passes, but that ratio cannot isolate interpreter efficiency.

See [first measurements and attribution](../../../docs/performance-baseline.md#awfy-windows-2026-12-13).
