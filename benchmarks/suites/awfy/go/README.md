# Local Go controls for all 14 AWFY cases

These ports follow the [pinned Java implementations](../../../upstream/awfy/java/)
at [6ef79b27](https://github.com/smarr/are-we-fast-yet/tree/6ef79b27efc13f34bcccc9615035e29fdcf328b7)
and the [upstream guidelines](https://github.com/smarr/are-we-fast-yet/blob/6ef79b27efc13f34bcccc9615035e29fdcf328b7/docs/guidelines.md).
They are local diagnostics. Keep them separate from the official 14-case
[AWFY comparison](../README.md#official-size-comparison).
[The runner](../../../tools/go_awfy.py) uses the existing manifest, checked
artifact cache, process protocol, frame checks and sample validation.

Run at the repository root with Go 1.22 or newer, the workspace Rust toolchain
and uv. The three-way comparison also needs java and javac on PATH.
Keep builds, tracing and unrelated CPU workloads outside measurement.
Use the normal Release worker with defaults and record its revision,
features and build command. A saved worker may come from another tree.

```sh
cargo build --release --locked -p kagari-bench --bin kagari-bench
W=target/release/kagari-bench
uv run python benchmarks/tools/go_awfy.py --check --java "$W"
uv run python benchmarks/tools/go_awfy.py --java "$W"
uv run python benchmarks/tools/go_awfy.py "$W"
uv run python benchmarks/tools/go_awfy.py --group macro "$W"
uv run python benchmarks/tools/go_awfy.py --refs "$W"
uv run python benchmarks/tools/go_awfy.py --windows
```

`--check` makes one complete invocation per case. Omit the saved worker
for Go-only checks. Use `--group micro` for the original nine cases or
`--group macro` for the five larger ones. Add `--refs` or `--windows` to check the
separate Storage controls. The Storage check also traverses both
representations using
an independent 64-bit RNG walk to detect an incorrect leaf width even
when the node count still matches. Only check processes read Go's [MemStats](https://pkg.go.dev/runtime#MemStats).
The stderr deltas include incidental runtime activity in that process.
Allocation counts and cumulative GC pauses do not measure retained bytes
or total collector work. Keep automatic GC on. Go runs one benchmark
goroutine with default scheduler and collector parallelism.

## Inputs, results and timing

[main.go](main.go) independently checks [full sizes](../cases.csv).
The integer cases verify every inner invocation. Mandelbrot constructs
one image and NBody advances one system per sample. Every scored
invocation uses the full manifest input.

| Case | Input | Required result |
| --- | ---: | --- |
| Sieve | 3,000 | 669 |
| Mandelbrot | 500 | 3,233,055 |
| NBody | 250,000 | −0.1690859889909308 exactly |
| Queens | 1,000 | all ten solutions succeed per invocation |
| Permute | 1,000 | 8,660 calls |
| List | 1,500 | length plus sum 65 and 2,809 calls |
| Towers | 600 | 8,191 moves with stack order checks |
| Bounce | 1,500 | 1,331 bounces |
| Storage | 1,000 | 5,461 nodes per tree |
| JSON | 100 | object head and 156 operations per document |
| Richards | 100 | 23,246 packets queued and 9,297 holds per scheduler |
| DeltaBlue | 12,000 | 100 chain updates and all four projection checks |
| CD | 250 | 10,830 collisions over 200 frames |
| Havlak | 1,500 | 6,102 loops and 5,213 blocks, plus 50 fresh recognition passes |

## Comparison protocol

With `--java`, run three rounds of 30 warmups and 11 samples per
process. Rotate Go, Java and JIT by case and round so each occupies
each position once. The two-engine Go and JIT comparison defaults to
four alternating AB/BA rounds with two warmups and three samples.
`--runs` overrides the round count. Use a multiple of the engine count
to keep the positions balanced. Every case and engine gets a fresh
process in every round. Use the standard Java worker with `-Xss16m`
and JVM defaults. Warmup does not prove C2 compilation or convergence.
JIT requires a separate full-native probe before warming a new actor.

Go buffers durations until all checks finish. The driver saves Go source
snapshots, binary hashes, host settings, raw samples and verified JIT
frame counts under `target/bench/runs`. For each case report the median
of process medians in ms. Divide JIT time by reference time within
each round and report the median and range of those ratios. Below one
favors JIT. Compute equal-weight geometric means only for a complete
group or all 14 cases. Keep alternate layouts and stability probes separate.

## Macro workload fidelity

- [JSON](json.go) uses the pure-string recursive parser, including
  single-character substrings, captured numbers, arrays, objects and the
  length-based hash. The driver decodes the pinned Java RAP literal and
  compares it with the [Kagari input](../macro/json.kgr) before staging
  `rap.json` beside the Go worker. File loading is outside timing.
  Go substrings can share the original string storage.
- [Richards](richards.go) uses six tasks with private state captured by
  process functions, linked packet queues and priority preemption.
- [DeltaBlue](deltablue.go) uses the two-direction constraint graph,
  strength dictionary, incremental repair and reusable execution plans.
  Go uses a tagged constraint and pointers as in the Kagari port.
  Java dispatches through subclasses.
- [CD](cd.go) keeps pointer-based vectors, ordered red-black trees,
  eight-way recursive voxel traversal and pairwise intersections.
  Every frame scans persistent state against the seen tree. All frames
  have the same aircraft. A missing aircraft fails the Go control.
  There is no general-purpose tree deletion path in this fixed simulation.
- [Havlak](havlak.go) keeps CFG construction, DFS numbering, predecessor
  sets, union-find, nesting and fresh loop graphs. The result oracle
  counts only the accumulated graph. A diagnostic can count entries to
  `findLoops` and inspect each discarded graph outside timing. Expect
  1,500 small and 51 full visits with 1,602 loops per fresh full graph.
- [SOM](som.go) keeps absolute FIFO indices, capacity doubling,
  linear sets and chained identity dictionaries. Go uses typed slices,
  unboxed indices and pointer equality. Escape analysis and GC can
  change the allocation count even with the same algorithm.

## Differences that affect attribution

- [Integer and reference cases](micro.go) use signed 32-bit arithmetic
  for benchmark data, RNG state and the recursive counters. Go
  indices from `range` use machine words. Java and Go do not trap signed
  integer overflow. Kagari keeps checked arithmetic. Input bounds keep
  these counters representable, including the first RNG multiply.
- [Numeric cases](numeric.go) explicitly round products to binary64 before
  addition. The [Go specification](https://go.dev/ref/spec#Floating-point_operators)
  permits fused operations across statements otherwise. NBody uses five
  body pointers in the same order and applies velocity updates in place.
- Go micro cases use fixed-length slices. Boolean and numeric arrays have
  different element sizes across implementations. Bounce and NBody
  traverse pointers. List and Towers use linked nodes. Escape analysis
  may choose the stack. Object headers, padding, write barriers, heap
  admission and the collector differ across runtimes.
- Ordinary Go Storage recursively contains slice descriptors, three
  machine words per slot. `--refs` repeats only full-size Storage with
  one pointer per slot and a separately allocated slice descriptor at
  each node. Neither layout reproduces the physical Java or Kagari
  object header. Both preserve four children in depth-first order, depth
  seven and one SOM random draw per leaf. `runtime.KeepAlive` keeps the
  root live through construction without a heap sink across trees.
- `--windows` builds two fresh pointer-slot variants from the same source,
  changing only the compile-time width of the extra zero arm. The RNG is
  masked to 16 bits before the remainder, so the real choices are 1–10.
  Like the Kagari diagnostic this uses `run(200)`, two warmups and five
  samples. Report the paired 17/16 ratio within Go. This probe has no
  place in a full-size score.

## Audit the compiler separately

Inspect the actual saved binary from a run. Check recursive calls and
swaps, heap calls and element stores in Storage, non-fused floating point
opcodes and guards. Use a separate diagnostic compilation to see escape
analysis, inlining and remaining bounds checks. The commands below assume
`D` is a run's `go`, `go-refs`, `go16` or `go17` directory.

```sh
go tool objdump -s '^main\.' "$D/worker" > "$D/worker.s"
(cd "$D" && go build -trimpath -gcflags='-m=2 -d=ssa/check_bce/debug=1' \
  -o audit *.go 2> compiler.log)
```

## Attribution

Retain the original notices in the Go sources with the
[license overview](../../../upstream/awfy/LICENSE.md) and
[SOM authors](../../../upstream/awfy/AUTORS.md). The SOM cases and RNG
carry MIT terms. Mandelbrot and NBody derive from the Computer Language
Benchmarks Game under revised BSD terms. Include the relevant notices
and disclaimers with any binary redistribution.

Richards and DeltaBlue derive from Mario Wolczko’s versions via SOM.
JSON includes the Stefan Marr and EclipseSource notices. Havlak
includes the Google Apache 2.0 notice and the SOM harness notice.
See the [pinned Java sources](../../../upstream/awfy/java/) for details.
