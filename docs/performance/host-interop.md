# Shared snapshot projections

Keep typed scalar field reads (4a). Keep the existing erased list view.
Contiguous storage with short scalar loans (4b) improved integer indexing
but regressed the ordinary Value controls in two separate runs. The
[projection contract](../spec/host-interop.md#snapshot-projection-safety)
applies to both layouts.

## Comparison

The [table workload](../../benchmarks/README.md#reusing-a-table) ran on
Windows x64, Core i9-12900K (24 logical processors), rustc 1.101.0 MSVC
(`4fe83d837`), workspace release with fat LTO and default Cargo parallelism.
The locked `kagari-bench` example includes source, derive, stdlib and JIT.
Execution used one interpreter thread. Each arm used the same workload and
the same SDK after the Host loan changes. Baseline used general callbacks
and an erased list. Each change was measured independently and in combination.

- 4a borrowed the tagged receiver directly for scalar and unit fields.
- 4b held the original owner, slice pointer and length for contiguous
  storage, retained deque dispatch and borrowed scalar elements briefly.

Rotate the first binary every round. Each of 12 rounds ran all four warm
builds in fresh processes without a compilation cache. Median engine
installation plus compilation took 68.10, 68.37, 69.13 and 68.33 ms in
column order. Actor setup and rooting are outside the reads. Each cell
gives **microseconds / allocation requests** per 4,096-element call.
The time is the median of process medians, each from nine observations
after two warmups. A separate `diagnostics` executable counted one warm
call on the same thread. The script sums were checked on every call.

| Read | Baseline | 4a | 4b | Both |
| --- | ---: | ---: | ---: | ---: |
| A · held row field | 266.00 / 0 | 80.55 / 0 | 271.75 / 0 | 90.60 / 0 |
| B · i32 list | 313.85 / 3 | 308.80 / 3 | 251.35 / 2 | 242.10 / 2 |
| C · Shared, one field | 1263.85 / 4149 | 1068.25 / 4149 | 1279.45 / 4148 | 1034.55 / 4148 |
| C · Shared, four fields | 1949.75 / 4148 | 1111.35 / 4148 | 1965.30 / 4147 | 1146.05 / 4147 |
| D · Value, one field | 58.55 / 1 | 58.50 / 1 | 65.30 / 1 | 67.95 / 1 |
| D · Value, four fields | 87.05 / 1 | 87.55 / 1 | 105.35 / 1 | 105.75 / 1 |
| D · numeric loop | 20.70 / 0 | 20.40 / 0 | 20.70 / 0 | 20.55 / 0 |

4a cut held-row time by 69.7% and four-field scan time by 43.0%.
The scan still materializes a projected handle per row. 4b saved a single
40-byte view allocation per call in B and C. Its isolated B time fell by
19.9%, with little improvement in either full scan.

## Reversed order control

Repeat the same 12 rounds with the binary order reversed, restricting each
process to logical CPU 4. In baseline, 4a, 4b and combined order, B took
317.60, 302.70, 238.65 and 235.30 µs. The four-field Value scan took
87.60, 87.70, 104.30 and 104.85 µs. The baseline range was 85.10–89.40 µs
and the 4b range was 102.30–112.50 µs. Numeric medians stayed within
20.40–20.50 µs. The Value scan does not access Shared storage. These
measurements identify a repeatable regression in the tested binaries
without establishing its cause. Reconsider the layout only with stable
Value controls and a measured application benefit.
