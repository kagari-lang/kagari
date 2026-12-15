# Local Go controls for nine AWFY micro cases

These ports follow the [pinned Java implementations](../../../upstream/awfy/java/)
at [6ef79b27](https://github.com/smarr/are-we-fast-yet/tree/6ef79b27efc13f34bcccc9615035e29fdcf328b7)
and the [upstream guidelines](https://github.com/smarr/are-we-fast-yet/blob/6ef79b27efc13f34bcccc9615035e29fdcf328b7/docs/guidelines.md).
They are local diagnostics. Keep them separate from the official 14-case
[AWFY comparison](../README.md#official-size-comparison).
[The runner](../../../tools/go_awfy.py) uses the existing manifest, checked
artifact cache, process protocol, frame checks and sample validation.

Run at the repository root with Go, the workspace Rust toolchain and uv.
Keep builds, tracing and unrelated CPU workloads outside measurement.
Use the normal Release worker with defaults and record its revision,
features and build command. A saved worker may come from another tree.

```sh
cargo build --release --locked -p kagari-bench --bin kagari-bench
W=target/release/kagari-bench
uv run python benchmarks/tools/go_awfy.py --check "$W"
uv run python benchmarks/tools/go_awfy.py "$W"
uv run python benchmarks/tools/go_awfy.py --refs "$W"
uv run python benchmarks/tools/go_awfy.py --windows
```

`--check` makes one complete invocation per case. Omit the saved worker
for Go-only checks. Add `--refs` or `--windows` to check those separate
controls. The Storage check also traverses both representations using
an independent 64-bit RNG walk to detect an incorrect leaf width even
when the node count still matches. Only check processes read Go's [MemStats](https://pkg.go.dev/runtime#MemStats).
The stderr deltas include incidental runtime activity in that process.
Allocation counts and cumulative GC pauses do not measure retained bytes
or total collector work. Keep automatic GC on. Go runs one benchmark
goroutine with default scheduler and collector parallelism.

## Inputs, results and timing

[main.go](main.go) independently checks [full sizes](../cases.csv).
The integer cases verify every inner invocation. Mandelbrot constructs
one image and NBody advances one system per sample. No reduced inputs
enter the local nine-case comparison.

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

Go and JIT alternate AB/BA by case and round. Each letter starts a fresh
process. JIT requires a separate full-native probe before warming a new
actor. Every worker completes two warmups then three samples per process.
Go buffers durations until all checks finish. The driver saves source
snapshots, binary hashes, host settings, raw samples and verified JIT
frame counts under `target/bench/runs`. Four rounds by default. For each
case report the median of process medians, the median paired JIT/Go
time ratio and its range. The local geometric mean includes all nine
ratios and excludes alternate layouts and stability probes.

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
- Go slices have fixed lengths here. Boolean and numeric arrays have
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
  -o audit main.go micro.go numeric.go 2> compiler.log)
```

## Attribution

Retain the original notices in [micro.go](micro.go) and [numeric.go](numeric.go)
with the [license overview](../../../upstream/awfy/LICENSE.md) and
[SOM authors](../../../upstream/awfy/AUTORS.md). The SOM cases and RNG
carry MIT terms. Mandelbrot and NBody derive from the Computer Language
Benchmarks Game under revised BSD terms. Include the relevant notices
and disclaimers with any binary redistribution.
