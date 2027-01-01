# Compiler optimization controls

## Reloadable Cranelift AOT

Retain final guard facts through emission. On Windows x64 (i9-12900K, 24
logical CPUs, 64 GiB, rustc 1.101.0 MSVC, locked workspace Release, SDK
`aot-build`, default Cargo parallelism), compare `06b4a5be4` with the
`ObjectInput` handoff. Use the same cached KBC with 4,096 guarded functions
plus entry, 32,768 proven accesses. Measure process `PeakWorkingSetSize`
through decoding and `AotBuild::prepare`, excluding linking. Alternate
1 and 4 requested and observed workers in fresh processes, discard one
warmup per setting, then take the median of six runs per setting.

| Workers | Baseline median MiB | Final guards median MiB |
| ---: | ---: | ---: |
| 1 | 105.74 | 105.68 |
| 4 | 105.72 | 105.66 |

No material peak increase on this workload. This measures the whole process,
not the retained size of each proof. The object lowering test distinguishes
one remaining comparison for a repeated index from two for unrelated indices.

## Eager proof admission

Use a 33-body closed ring with one private edge per body. Disable graph
optimization to keep those edges and link once per build without execution.
On the same machine and toolchain, cached dependencies and default build
parallelism, workspace test profile with `jit-call-controls` and
`KAGARI_JIT_PLAN_TIMES=1`, compare `7d5981ced` with structural preflight.
Times are inclusive milliseconds, not additive.

| Work | Before | With preflight |
| --- | ---: | ---: |
| Link | 22.761 | 10.987 |
| Installation | 22.686 | 10.950 |
| JIT compilation | 21.999 | 10.405 |
| Scheduling | 0.061 | 0.078 |
| Machine compilation and definition | 19.187 | 8.936 |
| Publication | 0.152 | 0.080 |
| Core / adapter / general definitions | 33 / 33 / 33 | 0 / 0 / 33 |
| Machine text (bytes) | 61,143 | 35,576 |

Both reject 33 proofs; general text is identical in size. Exclusive stage
sums reconcile to installation, and byte counters reconcile to the image.
This isolates avoidable emission, not general application throughput.

## Closure allocation limits

Inspect Eager graph decisions at link time, not execution time. In Havlak,
`chase_predecessors` needs at least 504 growth units with 218 remaining.
In CD, four of six sites already sink their allocation. One remaining path
has a `Write(Ref)` runtime transfer and the other needs at least 169 units
with 153 remaining. Neither a larger growth allowance nor inlining across
that transfer follows from a static Host-free capture. Keep dynamic capture
checks on paths without a proven admission; do not cache parkability.

## Cranelift alias regions

**Keep JIT memory untagged.** Cranelift 0.139.1 treats untagged memory as a
separate `other` region, not a wildcard. The isolated Speed comparison used
per-function region handles and classified addressed bytes, not pointer values:

- Header plus physical cards: payload lengths, tags, flags, fresh header
  stores, direct-call guards and bulk length checks. No `readonly` assertion.
- Indexed payload and text: array construction, wide and repeated fills,
  product and occupancy bytes, element operations and unaligned text reads.
- `other`: fields and constructor tails, prefixes, borrowed captures through
  bank or argument loads, virtual arguments, root spill/reload, mutable
  `JitBanks`, staging, stack, context and allocation or binding tables.
  Runtime callbacks remain fences.

Same Windows host and Rust toolchain as above, workspace Release, default
features and parallelism, clean isolated target with offline dependency cache.
One serial process per mode, no warmup, 23 definitions and 23 invocations per
mode. Raw CLIF matched after stripping region annotations. Both modes passed
construction followed by immediate read, flags and cards across remember,
bank relocation and borrowed capture checks. Inspect surviving CLIF layout
operations after compilation, not arena totals or machine instructions.

| Speed | Loads / stores | Emitted bytes | Compile and define (µs) |
| --- | ---: | ---: | ---: |
| Untagged | 337 / 210 | 12,612 | 5,912.6 |
| Two named regions | 335 / 210 | 12,604 | 7,012.1 |

Only two Buffer length loads disappeared. Compilation cost more in this
sample. Invocation probes included first use and zero-duration readings;
they establish neither a warm speedup nor a net benefit.

## Release e-graph verification

Use the [same controls](#cranelift-alias-regions) without region tags. Keep
Kagari graph optimization enabled in all modes. All 23 definitions per mode
start with the same combined 341 loads and 211 stores. Machine time includes
Speed's implicit optimization but excludes the explicit pass and its input
or output checks.

| Mode | Explicit passes | Explicit pass (µs) | Final loads / stores | Bytes | Compile and define (µs) |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 0 | 0 | 341 / 211 | 12,637 | 5,688.8 |
| None, selective | 5 | 1,029.1 | 341 / 211 | 12,702 | 6,336.1 |
| Speed | 0 | 0 | 337 / 210 | 12,612 | 5,912.6 |

Release JIT `abi::emit` explicitly verifies CLIF **after** selective
optimization and **before** definition. With Speed the internal e-graph
runs later, inside `Context::compile`. Cranelift's conditional verification
is off here (`enable_verifier=false`). The experiment also verified retained
CLIF after compilation, before publication, in all four controls. Both checks
passed, but the extra check occurs after lowering and does not validate
machine bytes. Keep selective optimization: this single observation does not
justify changing the verification boundary or the production default.
