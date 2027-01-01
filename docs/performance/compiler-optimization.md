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
