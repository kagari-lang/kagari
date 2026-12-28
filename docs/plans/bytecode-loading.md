# Bytecode size and loading: BL06 acceptance

**Small-input latency and post-update retention remain open.** Use the
[paired measurements](../performance/startup.md#bl06-latency-comparisons) for
both samples. BL06 latency uses **MB00 for packages** and **BL00 for the
Diamond application**. MB06 supplies the installation heap goal, not the
application timing baseline. These are historical comparisons, not
measurements of the current reader. The reference workload used Windows x64,
i7-10700F, 64 GiB, Rust 1.100.1 MSVC, workspace dev O1, SDK `source,stdlib`,
Release lowering, default build jobs and warm build caches. Time preparation
and execution separately.

## Open result for small inputs

Four operations missed the MB00 target in both samples. These are the
individual time medians from the five additional low-contention pairs, not
the paired ratios used for acceptance:

| Operation | MB00 → BL06, µs |
| --- | ---: |
| Core first load | 402 → 423 |
| Core repeat load | 217 → 303 |
| Core staging | 251 → 274 |
| Host first load | 554 → 564 |

Host repeat load **failed the first sample (1.052)** and passed the
retest (0.933). Keep both results. Host staging passed both times. Full and
Diamond met their four latency gates and peak heap limits. The single-file
Diamond application met all four gates against BL00. None of these clears
a tiny-graph miss. Isolated Core and Host decode rose by about
15 µs each, but the complete verified reader took 183 → 179 and 238 → 237 µs;
Core linking took 43 µs on both sides. These controls do **not** explain the
repeat-load gap. Instrument acquisition, allocation, directory and pool work,
verification, linking and snapshot handoff at the SDK boundary on the same
inputs before changing a codec or adding a cache.

Full retained **+43,616 bytes** after actor adoption versus **+27,216** at
MB00 and **+45,687** at BL00. Repeat publication and adoption; measure after
the final old snapshot, retained calls and parked work retire. Distinguish
bounded overlap from accumulating state. Do not reopen the separate Windows
host-size question on that evidence. In the instrumented MB00 → BL00 host
(7,524,864 → 7,981,568 bytes), image copies accounted for 254,200 extra
bytes and `.text` for 160,256. BL06 retained one smaller image despite further
code growth. File size is not heap usage.

## Latency and heap acceptance

- Alternate at least five pairs of fresh processes per workload on the same
  machine with warm filesystem caches and matching allocator instrumentation.
  Record hardware, toolchain, features, profile, parallelism, contention,
  sample counts, ranges, medians and paired ratios. Separate cold installation
  from warm in-process reuse. Investigate ambiguous results under lower
  contention without replacing failed rows with favorable repeats.
- Require a median paired ratio ≤ 1.0 separately for first installation, first
  load, repeat load and staging on each matched workload. For Full the three
  historical load/update references were 145/151/164 ms. Preserve MB06 installation
  heap savings and recover MB00 load and staging peaks where regressed. Report
  repeat install, packing, publication, adoption, install through first good
  call and warmed calls separately. Deferring mandatory work to first use fails.
- Keep [artifact](../spec/artifacts.md) and [verification](../spec/bytecode.md)
  checks independent. Compare cold and warm suppliers with a changed layout,
  a failed candidate, a stale commitment and a wrong selection. Exercise
  source-free loading, companions and application delivery, retained typed calls,
  statics, prior async work, cancelled staging and failed publication. A valid
  cached declaration is not authority for changed bodies or mutable state.

## Size controls

All nine historical size gates passed. The limits are in decimal bytes for
stripped outputs. Smaller correct outputs qualify, including below the original
target ranges. One with Full Std must still match One with Core.

| Output | BL00 | BL06 | Target bytes |
| --- | ---: | ---: | ---: |
| One, Core | 1,466 | 486 | 300–500 |
| One, Full Std | 677,890 | 486 | Same as One, Core |
| Many, Core | 72,147 | 8,347 | 8,000–15,000 |
| Math | 187,932 | 3,341 | ≤ 5,000 |
| JSON + Random | 568,963 | 44,932 | ≤ 50,000 |
| Full | 685,595 | 47,618 | ≤ 50,000 |
| Diamond, root plus three companions | 502,098 | 44,989 | ≤ 50,000 |
| Diamond, application | 501,515 | 44,007 | ≤ 50,000 |
| All seven platform images | 1,911,791 | 333,274 | 300,000–500,000 |

Keep source identity, compiler options, stripping and checked demands fixed.
Compare [Core and Full on the same inputs](../performance/startup.md#bytecode-size-and-loading),
including an unused import. A source-free consumer returned 42 for `add(19, 23)`.
Holding the seven images' framing fixed, recompressing just their local pool
blocks at LZ4 HC 12 gave 316,074 bytes; raw pools gave 482,991. This was a
block-only control (Python lz4 4.4.5, liblz4 1.9.4), not evidence of faster
startup or a reason for a second encoder. Do not turn sample sizes into
portable validity limits.
