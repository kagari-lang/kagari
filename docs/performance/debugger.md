# Debugger performance

## D02.4 actor matrix

[Procedure and fixture](../../benchmarks/examples/debugger_matrix/README.md).
One checked, interpreted `run(4096)` sums 0 through 4095 and reads the last
item of a previously initialized 1,048,576-element `i32` array. Wall times
include result checks and, where applicable, synchronous controller traffic
and assertions. No DAP transport, editor, JIT or AOT execution.

| Configuration | Work per call | Median µs/call | Process range µs/call |
| --- | --- | ---: | ---: |
| Feature off | No debugger compiled | 65.3 | 64.8–65.6 |
| Actor disabled | Debugger compiled, no endpoint | 60.5 | 60.4–60.7 |
| Listening | Endpoint, no client | 159.0 | 154.9–161.1 |
| Attached | Zero breakpoints | 159.1 | 156.5–161.4 |
| Sparse breakpoint | One post-loop stop and Continue | 546.9 | 538.7–552.6 |
| Active stepping | Pre-loop stop, 64 StepInto stops and Continue | 618.6 | 616.6–623.4 |
| Conditions and logpoints | Two conditions per iteration, two logs, one stop | 1,609.3 | 1,589.2–1,611.3 |
| Inspection and pagination | Sparse stop plus stack, locals and two 64-item pages | 662.5 | 653.3–666.0 |

Listening and attached without breakpoints overlap. Use actor disabled as the
same-binary control: feature off is a separate link, so its higher time here
does not establish a debugger speedup. Within inspection, the first and last
page requests took **26.8 µs** and **43.2 µs** respectively (round trips before
client validation, already included above). One array size and fixed page order
do not isolate the effect of offset.

- **Machine:** Intel Core i9-12900K (16 cores, 24 logical CPUs), Windows 11
  10.0.26300, x86-64 MSVC, rustc 1.101.0 (`4fe83d837`, LLVM 23.1.8), Cargo
  1.101.0. Base `0f7e0c55e` with local D02.4 runtime changes held fixed.
- **Build:** locked workspace `release` (opt-level 3, fat LTO), default Cargo
  target, cache and parallelism. Both example builds included SDK source,
  derive, stdlib, JIT and Windows AOT support. Cargo reported runtime features
  `default,jit-call-controls` for off, adding only `debugger` for all other
  rows. The feature was also checked on the SDK and example artifacts.
- **Setup:** fresh process per case per round, no persistent Kagari cache.
  Across 40 processes, median engine setup, compile and Debug artifact encoding
  took 54.20 ms; in-memory Debuggable load, link, bind and actor creation took
  0.219 ms. Both and the cold static initialization are outside warm timing.
- **Sampling:** prebuilt workers run serially on an otherwise idle machine,
  reversing case order on alternate rounds. One actor plus a controller thread
  for stops. Each row reports the median and range of five process medians;
  each process discards three warm-up batches and times eleven batches of 16
  calls (880 timed calls per configuration).

## Disabled dispatch code shape

Separate Runtime-only builds of `core_calls` compared no default features
against just `debugger`, with clean build caches, default parallelism and
workspace release settings on the same host. In x64 MSVC post-LTO COFF,
`Execution::interpret::<false>` was 22,080 bytes including padding in both
builds: 4,570 instructions, 470 conditional branches, 347 unconditional jumps,
247 calls and no debugger relocations. Branch targets and ordered callees
matched. The 46 differing bytes were field displacements shifted by eight
bytes, not extra instructions. This is a loop property: controller selection,
async suspension, traps and reentry cleanup outside the loop need not have
identical cost. The two linked benchmark binaries above are not this object
comparison.

For `aarch64-apple-darwin`, cross-compilation used Rust nightly 1.103.0
(`33686a574`), `-Zbuild-std=std,panic_unwind`, pure Rust BLAKE3 and LLVM
23.1.8 pre-link inspection. `arm64::run` was byte-identical: 4,872 bytes
including the 1,024-byte dispatch table. Each fast interpreter called it
exactly once (`bl` at +0x274 and +0x278 respectively); neither instrumented
interpreter called it. This checks code generation, not ARM64 execution.
