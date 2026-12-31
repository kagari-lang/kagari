# GC storage comparisons

## Local controls

Windows 11 x64 10.0.26300, i9-12900K (24 logical CPUs), 64 GiB,
rustc 1.101.0 (4fe83d837, LLVM 23.1.8), locked workspace Release with
fat LTO and default Cargo parallelism. Ordinary kagari-bench features
unless noted. Serial fresh processes, warm files, no affinity, uncontrolled
background load. [AWFY pairs](../../benchmarks/tools/awfy_pair.py) use full
inputs, checked arithmetic, full-native JIT, four alternating process pairs,
three warmups and seven measured samples. Preparation, loading and JIT
compilation are outside warm times. Report process medians in ms and
median paired B/A with range. No inference from tiny changes within noise.

## String-only page classes

Isolate just the string suffix on `f5a502993`, including the effect of
the shorter class array on each scan. Identical checked artifacts in each
pair. B uses all four classes (12, 20, 24 and 28 bytes).

| A | Workload | A ms | B ms | B/A | Range |
| --- | --- | ---: | ---: | ---: | ---: |
| General only | Storage | 136.567 | 134.431 | 0.985 | 0.935–1.019 |
| General only | JSON | 105.169 | 104.625 | 0.995 | 0.987–1.005 |
| 20 and 24 | Storage | 134.526 | 137.611 | 1.025 | 0.991–1.043 |
| 20 and 24 | JSON | 105.626 | 105.070 | 0.997 | 0.994–1.006 |

[Hold one leaf each](../../crates/kagari-runtime/src/heap/strings/tests.rs)
of length 4, 8, 12, 16, 20 and 24 in each of 32 actors. Select the allowed
classes in the real page allocator, Full, then drop the roots and Full
again. General, two and four classes respectively charge 160, 140 and
132 bytes per actor, attach 256, 512 and 768 KiB total, and release all
pages after the second Full. These are physical counts, excluding metadata
and process RSS. Keep all four. The two-class Storage benefit reverses in
one pair, neither pruning control improves median JSON, and pruning raises
the exact-fit quota for this mix. Sparse retention remains a cost.
