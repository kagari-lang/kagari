# Collections and JSON: isolate the representation change

[Evidence index](../performance-baseline.md) · [Library protocol](../../benchmarks/README.md#standard-library)

## Storage foundation controls

[Storage baseline protocol](../../benchmarks/README.md#storage-baseline) on
`c87abf94a` with the diagnostic probes, before changing Host or Buffer behavior.
Windows 11 Pro 26300, i9-12900K (16C/24T), 64 GiB, MSVC x64 Rust/Cargo 1.101.0
(`4fe83d837`, LLVM 23.1.8). Locked workspace Release, fat LTO, default build
jobs, standard `kagari-bench` example features (source, Std, derive, JIT and
Windows AOT build support). Fresh Release target then warm dependencies; no
cache flush or compilation cache. Serial processes inherited a launcher mask
of 64. Seven process medians per cell, 3 warmups and 11 calls, order reversed
in rounds 3, 4 and 7. Each call processes 1,000 elements. Product cases reserve,
push and sum all i32 fields. Map inserts and looks up keys `17*i+1`.

Warm **µs per invocation**, median of medians. Each triple is **no Host /
installed but unused / issued then revoked**. Both direct and stripped results
and backend entry were checked; only stripped calls timed. Export including
source preparation took 161.12/176.55 ms (cancellation off/on); stripped load
and link without Host took 2.70/2.68 ms VM and 93.61/106.98 ms eager Cranelift,
with Host 2.74/2.73 and 90.14/106.36 ms respectively.

| Case | VM off | JIT off | VM on | JIT on |
| --- | --- | --- | --- | --- |
| Scalar | 3.9/3.9/3.9 | 0.8/0.8/0.8 | 4/4/4 | 0.9/0.9/0.9 |
| Fixed array | 19.6/19.8/19.4 | 1.5/1.5/1.5 | 19.9/19.8/20.3 | 2.1/2/2.2 |
| Growing Vec | 256.7/260.6/259.7 | 6.6/6.6/6.6 | 277.5/278.9/279.1 | 7.9/7.8/7.9 |
| Repeated reference Vec | 147/146.2/224.3 | 1.8/1.7/229.6 | 151.8/151.3/221.1 | 2.6/2.5/236.4 |
| HashMap | 1402/1426.9/1669.2 | 134.3/132.6/762.5 | 1489.9/1462.6/1747.4 | 130.3/141.9/776.2 |
| Product 2 | 388.4/392.7/389.1 | 6.9/7.1/7.1 | 418.1/412.4/418.1 | 161.5/160/160.5 |
| Product 3 | 415.3/417.6/416 | 7.7/7.9/8 | 442.6/438/440.8 | 169.6/168.7/168.3 |
| Product 4 | 466.4/464.9/469.4 | 379.2/383.1/384.9 | 488.1/479.5/487.7 | 388.4/388.2/392.3 |
| Product 16 | 602.7/599.8/601.8 | 433.9/433.2/431.7 | 612.3/608.7/629 | 457/447.6/442.4 |
| Product 17 | 608.2/617.6/617.1 | 434/438.6/448.5 | 633.6/621.2/636.1 | 443.8/448.8/460.5 |

Separate `jit-dump` warm calls: VM has zero JIT replays. On both backends
and cancellation policies, only revoked repeated references and maps incur
retention visits (1,000 and 2,530). Their JIT call replays rise from 1 to
1,001 and 6 to 2,536 respectively; no script operand is a Host handle.
All Host states have 0/0/4 replays for scalar/fixed/growing. Product 2 and 3
have 1 with cancellation off but 1,001 on; 4/16/17 stay at 2,001 either way.
Thus the grouped read penalty is independent of issuance. These are controls
for paired comparisons, not claims about candidate improvements.

### Access-time Host checks

Paired with the frozen `5d2e111b7` binaries under the same conditions above,
using equal-length paths. Seven alternating pairs, frozen first in odd pairs.
These are median candidate/baseline warm time ratios [min–max] after removing
Host graph walks and issuance guards, **before** changing Buffer primitives.
All 120 medians were below 1.05. The highest was the no-Host scalar VM with
cancellation, 1.025 [1.000–1.200]; the highest growing Vec ratio was 1.013
[1.000–1.615]. The range is not a confidence interval.

| After revocation | VM off | JIT off | VM on | JIT on |
| --- | --- | --- | --- | --- |
| Repeated reference Vec | 0.536 [0.528–0.548] | 0.0075 [0.0060–0.0076] | 0.572 [0.555–0.585] | 0.0094 [0.0085–0.0103] |
| HashMap | 0.824 [0.813–0.828] | 0.182 [0.170–0.196] | 0.808 [0.681–0.857] | 0.182 [0.178–0.214] |

The repeated Vec and map now replay 1 and 6 JIT calls respectively even on
the revoked actor. Their managed allocations and charged bytes remain
4/8,104 and 1,030/94,776 per invocation on both backends. The eliminated
walk has no counter in the candidate. These controls isolate the cost of
issuance history, not the cost of accessing a live Rust payload.

### Grouped Buffer reads with cancellation

Against frozen `6db49a2c6` under the same seven-pair Release protocol and
machine above (warm build dependencies), installed reads cut Cranelift
replays from 1,001 to 1 in all six cancellation-on Product 2/3 cases.
Warm times fell from 160.7–161.9 to 8.1–8.2 µs and 168.2–169.2 to 8.7–8.9 µs
respectively. Native calls, allocations, bytes and collections did not change.
All 114 controls had identical work, including the wider Products.

116/120 paired medians met 1.05. Four cancellation-off JIT controls exceeded
it: repeated absent/revoked 1.0625/1.0714 (1.4–1.7 µs at typical single-call
resolution), mapping unused/revoked 1.0639/1.1044. Treat these as placement
and sampling noise, not measured wins. Separate stripped JIT dumps with and
without Host matched VCode and code sizes across both direct call graphs;
only one relative displacement per graph differed. In the timing binaries,
Runtime callbacks moved by `0x850` with matching non-relocation instructions,
including the effect and linked Native dispatch paths. This isolates no extra
hot work; it cannot determine the contribution of placement versus jitter.

### Pre-collection comparison

Use `c94e3cafa` as the pre-collection baseline. Rebuild `5d2e111b7` with
only the same [fixed batches](../../benchmarks/README.md#storage-baseline)
and thread CPU observation, retaining its original visit counter. Same machine,
toolchain, locked Release profile, features, default jobs and affinity as above;
fresh target per revision, warm dependencies between feature builds. Seven
alternating pairs per cell, equal-length paths, cancellation off/on, all three
Host states. Each matrix includes 18,480 batches; no sample exclusions.

| Warm comparison | Median batch | Mean system / CPU 7 load | Cells ≤ 1.05 | Highest paired median |
| --- | ---: | ---: | ---: | ---: |
| Identical `c94e3cafa` binaries | 6.829 ms | 15.28% / 1.72% | 120/120 | 1.0418 |
| `c94e3cafa` / initial | 6.998 ms | 14.90% / 1.48% | 120/120 | 1.0469 |

The two inconclusive single-call controls with cancellation off (JIT mapping
without Host and VM Product 17 with unused Host) measured 0.9987 and 0.9732.
After revocation, JIT mapping measured 0.1593/0.1589 and repeated references
0.0061/0.0077 (off/on). Their replays fell from 2,536 to 6 and 1,001 to 2.
Without issuance, repeated references on JIT now use two Native calls and
replays instead of one each. With cancellation, JIT Product 2/3 measured
0.0495–0.0509 across Host states. No negative control added work; allocations,
charged bytes and collections matched in all 120 cells.

Separate export medians (off/on) were 145.66/150.92 ms initially and
151.77/157.20 ms on the baseline. Across Host and cancellation configurations,
stripped VM load/link took 2.58–2.70 vs 2.56–2.66 ms, eager Cranelift
84.38–102.70 vs 84.54–102.72 ms. None enter the warm ratios.

### Combined collection controls

`f2022e3bd` against the frozen controls below, using the [same machine and
protocol](#pre-collection-comparison), fresh locked Release snapshot and
warm dependencies for subsequent builds. Seven alternating pairs per cell,
51,744 stripped warm batches, no exclusions. Direct and stripped results
were checked separately. The Vec trials use identical harnesses and fixtures
on the candidate and the frozen pre-optimization control.

| Workload | Control | Mean system load | Cells ≤ 1.05 | Median paired ratios |
|---|---|---:|---:|---|
| Storage | `c94e3cafa` | 27.46% | 119/120 | Overall median 0.9975; maximum 1.0576 |
| Repeated reservation | `c94e3cafa` | 19.92% | 8/8 | 4,096 items: VM 0.2814–0.3332, JIT 0.0054–0.0077 |
| Vec compaction | `3e915e7a0` | 31.77% | 28/28 | `retain` 0.2274–0.7831, `dedup` 0.1884–0.7713; build ≤ 1.0291 |
| Vec ordering | `3e915e7a0` | 24.17% | 180/180 | Natural/keyed medians 0.6744/0.7730; comparator ≤ 1.0180 |

All 120 storage work vectors matched in both dev and Release diagnostics.
All 64 build and comparator controls matched their original counts. The
24 compactions saved two allocations and 1,048,592 B each; the 120 natural
and keyed sorts saved one allocation and 16 B each.

The storage exception was cancellation-on JIT `fixed` with a registered
but unused Host: 1,830 → 1,951 ns marginal medians, 1.0576 median of pairs.
As in the [reservation control](#geometric-sequence-reservation), the 528 B
body matched byte for byte, including both call-free loops. VCode matched;
`jit-dump` entry page offsets moved from `0x370` to `0xd30`. Separate
publication probes without counters showed `0x0b0` → `0xaf0`, zero
relocations and the same bytes. Treat this as a placement exception, not a
passing ratio. Timing alone cannot separate address effects from scheduling;
the sibling CPU averaged 8.32% utilization. Export medians (off/on) rose
from 157/154 to 213/219 ms; stripped VM load/link rose from 2.7–2.8 to
3.4–3.5 ms and eager JIT from 90.7–107.9 to 91.6–110.4 ms. These setup costs
are outside the warm comparison.

### Geometric sequence reservation

`1d4b6e514` versus `c94e3cafa`, same locked Release settings, hardware,
features, default parallelism and CPU 6 as above. With warm dependencies,
seven alternating pairs ran the unchanged [`copied` workload](../../crates/kagari/tests/fixtures/measurements/sequence-reserve.kgr)
on both revisions. Each invocation reserves one slot before each Vec push
and deque front push, checks capacity agreement and verifies both sequences.
Direct and stripped results matched the respective growth models. Time only
stripped calls, excluding compile/export and load/link: three warmups, eleven
batches of four calls at 1,024 items or one at 4,096. Mean process system load
was 17.84%. Ratios are medians of pairs, not quotients of marginal medians.

| Items | Inferred copies per container, old → new | VM off/on | Cranelift off/on |
| ---: | ---: | ---: | ---: |
| 1,024 | 523,776 → 1,023 | 0.3928 / 0.3969 | 0.0222 / 0.0262 |
| 4,096 | 8,386,560 → 4,095 | 0.2671 / 0.3040 | 0.0061 / 0.0075 |

The separate fixed-batch matrix passed **117/120** at 1.05 (system load
15.32%). With cancellation on, JIT `fixed` measured 1.1082 / 1.0996 / 1.1248
(absent / unused / revoked); all 21 pairs slowed. Accept these as a placement
exception, not a passing ratio. No production Rust changed. The fixed array
calls neither sequence, all 120 work vectors matched, and the 528-byte JIT
body including both call-free loops matched byte for byte (SHA-256 prefix
`8c1c4235dab36c8c`). Collections grew 23,725 → 28,858 bytes. In separate
publication probes without work counters, entry page offsets moved from
`0x0b0` to `0xd30` with identical alignment modulo 64. Placement is the
working explanation; the specific CPU aliasing mechanism was not isolated.

## Vec compaction: scratch versus live payloads

[Matched calls](../../benchmarks/README.md#vec-compaction) against `3e915e7a0`,
same machine, toolchain, locked Release settings and CPU 6 as the storage
controls. Fresh target per arm, default jobs, warm dependencies for cancellation
on. Seven serial rounds rotating the three arms and reversing within pairs;
mean process system load 16.95%. Exclude export, link, compaction input setup,
idle GC and verification. Warm paired ratios across VM, eager Cranelift and
both cancellation configurations for 65,536 `i32` elements:

| Shape | Two-pointer / original | Lazy tables / original |
| --- | ---: | ---: |
| Keep all | 0.4385–0.7067 | 0.3997–0.6729 |
| Reject only the second | 0.5199–0.7794 | 1.0075–1.0332 |
| Reject three in four | 0.1917–0.5043 | 0.9963–1.0308 |
| Construction control | 0.9780–1.0319 | 0.9891–1.0122 |

Separate locked dev `jit-dump` calls with warm dependencies showed `retain`
falling from four allocations (1,048,624 B) to two (32 B), and `dedup` from
three (1,048,608 B) to one (16 B). Construction work matched. Lazy tables
were faster when retaining everything but cost an extra MiB even for one
rejection. The two-pointer implementation keeps the original multiset through
callback failure without either table.

The [quota witness](../../crates/kagari/tests/fixtures/measurements/compaction-quota.kgr)
keeps eight 4 KiB payloads live through the last callback. A 24 KiB draw fits
at 64 KiB but not 48 KiB, where immediate release previously succeeded.
An 8 KiB draw fits at 48 KiB. After truncation to two survivors and full GC,
a 38 KiB draw fits. See the [failure contract](../spec/collection-access.md#foundation-algorithms).

## Vec sort selection

Reject insertion sort with atomic `Buffer.shift_right` for up to 16 items.
Against `3e915e7a0` on the same machine, toolchain, locked Release profile
and CPU 6 as compaction, seven rotating rounds compared independent arms
(fresh targets, default jobs, warm dependencies for cancellation on, mean
system load 24.05%). Only warm stripped sorts entered timings; preparation,
linking, input construction, idle GC and full result checks stayed outside.
Reversing 16 items cost 5.47×/5.07× on Cranelift and 1.71×/1.66× on VM
(cancellation off/on). Separate `jit-dump` calls showed 15 additional JIT
replays and Native calls, VM Native calls rising from 3 to 17 and copied
bytes from 384 to 480. Saving 128 allocated bytes did not offset these costs.

Specializing just `sort` improved all 60 natural-order cases, but seven
cancellation-off JIT `sort_by_key` controls exceeded 1.05 (maximum 1.0872).
Removing the natural comparator closure changed the shared merge loop from
three direct dispatch targets to two and from 2,192 to 2,000 bytes. Work
counters alone do not establish an unchanged negative control.

[Specializing both natural and keyed merges](../../benchmarks/README.md#vec-sort)
against the same frozen control passed 180/180 at 1.05 (same Release setup,
seven alternating pairs, mean process system load 14.49%; identical-binary
control 180/180, maximum 1.0272). Ratios across 60 cells per operation:

| Operation | Min | Median | Max | Allocation delta per sort |
| --- | ---: | ---: | ---: | ---: |
| `sort` | 0.4892 | 0.6725 | 0.9567 | −16 B |
| `sort_by_key` | 0.5839 | 0.7689 | 0.9350 | −16 B |
| `sort_by` | 0.7768 | 0.9854 | 1.0150 | 0 B |

Each specialized call removed one allocation. All other diagnostic counts
matched, including every `sort_by` control. The frozen Collections image
changed from 30,676 to 30,675 bytes.

## Hash table representation

Keep reference rows and dense indices. [Four-arm measurements](../../benchmarks/README.md#hash-layout)
against `3e915e7a0` used the storage machine, toolchain, locked Release profile,
CPU 6 and default build jobs above, fresh target per arm then warm dependencies.
Seven rotating rounds, mean process system load 26.27%. The initial identical
control passed only 47/52 at 55.35% load. After 60 seconds of preflight at
12.76%, a complete B/B passed 52/52 (maximum 1.0482). No samples were pooled.

Warm stripped ratios (off/on) exclude compilation, linking and setup. Counts
are separate `jit-dump` calls for 192 scalar inserts, not peak live bytes.

| Row / index | JIT insert | VM sparse scan | JIT replays | Allocations / bytes | Cells over 1.05 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Reference / dense | 1 / 1 | 1 / 1 | 5 | 207 / 14,728 | baseline |
| Reference / ctrl | 0.919 / 0.895 | 3.062 / 3.046 | 5 | 202 / 11,520 | 20/52 |
| Value / dense | 9.124 / 8.739 | 1.306 / 1.259 | 569 | 398 / 28,520 | 27/52 |
| Value / ctrl | 6.627 / 6.464 | 3.336 / 3.304 | 569 | 393 / 25,312 | 35/52 |

Scanning controls instead of occupied indices scales with reserved buckets.
Even reference/ctrl slowed all full-collision cases (1.052–1.066). Value rows
added replay and allocation costs during growth. The value/dense JIT array
control also reached 1.1495 with cancellation; do not attribute that drift
to hash probes. Its work matched. Neither alternative warrants a contract
change. Control-byte trials advanced revision on physical rebuild, retained
full hashes and independent guards, and delayed clearing stale controls until
insertion with a one-used-bucket shortcut. Dense reserve still preserves cursors.

The [managed-row probe](../../crates/kagari/tests/fixtures/measurements/hash-layout.kgr)
checks a failed 2,048-bucket rebuild with 32 KiB live in a 40 KiB heap,
old cursor survival, then successful retry after clear and GC. At 48 KiB,
forced GC leaves room for 36/44/40 KiB after erase/clear/singleton respectively.

## Collection startup and Product access

[Independent controls](../../benchmarks/README.md#collection-startup-and-product-access)
used the same machine, toolchain, CPU 6, locked Release settings and build
cache policy as the hash matrix. Seven rounds, both cancellation modes and
both backends. Ratios exclude preparation, link and validation. Keep current
policies; none of the alternatives met all controls.

- Startup B/B passed 152/152. At 15.97% mean system load, preallocating for
  192 distinct keys cut Map and Set construction to 0.795–0.978 of baseline
  and 15,032 → 10,112 B. With one repeated key, Set rose from 336 to 4,000 B
  and Map from 6,448 to 10,112 B. The existing [12 KiB duplicate test](../../crates/kagari-stdlib/src/tests/execution/library_collections/array_constructors.rs)
  failed at 1,024 inputs. First growth to four slots improved 2–5 pushes
  (0.646–0.949) but charged 48 instead of 16 B for one `u64`, with little
  benefit at 192 items (0.964–1.017). Both arms reached 1.057 on reserved
  Vec push in cancellation-off JIT.
- Multiplicative bucket mixing against dense positions (15.75% load) cut
  stride-128 time to 0.191–0.451, but eight cells exceeded 1.05, including
  Set insertion at 1.110. Extracting the high seven bits after multiplication
  against reference/ctrl (23.47% load) improved that stride to 0.675–0.821,
  but 14 cells exceeded 1.05, including VM Set insertion at 1.091.
- At `3eed86f3c` with warm dependencies, all 240 source/stripped `jit-dump`
  probes matched the frozen work counts. For 1,000 reads or writes normal JIT
  replays zero calls at widths 2/3 versus 1,000 through general entries.
  Widths 4/16/17 require 1,000 replays, Native calls and allocations each on
  JIT; VM also allocates 1,000 times. Keep the three-word group. Seven-process
  stripped warm medians spanned 0.95–1.43 µs for narrow normal JIT vs
  97.13–244.76 µs for wider values. System load was 61.71%; these are
  descriptive only, not a speed gate or a comparison of equivalent operations.

## Tree fanout

Choose `B = 24` for the [path-copying tree](../architecture/runtime.md#arrays-buffers-and-guards).
The [1,024-key comparison](../../benchmarks/README.md#tree-fanout) varied only
`B` and regenerated images from `b89f9fbce`. Fresh default-parallel locked
Release builds, Rust 1.101.0 MSVC x64, Windows 11, i9-12900K, 64 GiB. Seven
rotating serial rounds on logical CPU 6 averaged 31.99% system load. Ranges
are warm paired median wall ratios to `B = 6` across VM/eager Cranelift and
cancellation off/on. Quota columns show adjacent failing/passing KiB and
VM/JIT collections at the passing limit for insert then erase.

| B | Insert | Erase | Hit | Miss | Short | Full | KiB | GC |
|---|---|---|---|---|---|---|---|---|
| 4 | 1.147–1.220 | 1.085–1.190 | 1.028–1.141 | 1.030–1.135 | 1.013–1.045 | 0.976–1.016 | 53/54 | 243/319 |
| 6 | 1 | 1 | 1 | 1 | 1 | 1 | 50/51 | 289/364 |
| 12 | 0.905–0.946 | 0.926–0.967 | 0.987–1.006 | 0.978–1.006 | 0.965–1.005 | 0.959–0.994 | 48/49 | 259/304 |
| 24 | 0.790–0.835 | 0.753–0.885 | 0.845–0.990 | 0.826–1.007 | 0.911–0.995 | 0.940–0.986 | 46/47 | 327/383 |

Wider pages reduce path depth but copy more bytes. At default quota, moving
from 6 to 24 cuts VM insert/erase allocations from 10,222/9,726 to 7,112/6,251
but raises charges from 561,360/531,456 to 778,912/730,208 B. JIT charges
rise from 688,240/571,552 to 875,616/765,152 B and replays from 85/65 to
167/166. No default-quota sample collected. This trade is specific to tree
edits: all 24 timing ratios passed (maximum 1.0074), with a smaller live
quota requirement but more frequent collections at that limit.

## Domain value costs

[Domain consumers](../../benchmarks/README.md#domain-values) used the tree
experiment's machine, toolchain, locked Release profile, default parallelism
and CPU 6, with a warm workspace target. Seven serial processes per
cancellation mode, alternating order; median of eleven warmed batches per
process, stripped root and dependency, excluding compilation, loading and
idle collection. Mean system load was 30.83% for values and 25.39% for cells.
Separate `jit-dump` work counts matched across cancellation modes.

Warm µs per 1,025 operations (off/on), 64 calls per batch. Allocations,
charges and collections per call match across backends. No Native calls or
replays. These are different operations, not a speed comparison of layouts.

| Operation | VM | Eager JIT | Allocations | Bytes | GC |
|---|---|---|---:|---:|---:|
| Vec3 add | 211.56/231.65 | 0.65/0.76 | 0 | 0 | 0 |
| Vec4 add | 127.82/134.76 | 7.62/6.78 | 1,027 | 49,296 | 0 |
| Quat multiply | 184.75/194.85 | 8.35/7.90 | 1,027 | 49,296 | 0 |
| Mat3 compose | 2,927/2,985 | 44.02/44.55 | 2,052 | 262,656 | 0 |
| Mat4 compose | 3,485/3,643 | 5,666/5,679 | 47,161 | 2,690,544 | 1 |

## Spatial neighborhood selection

The [spatial package](../spec/packages.md#reloadable-domain-packages) targets
repeated 3×3 cell queries on one static point set. A sparse grid uses one
head per occupied cell and one next index per point. A dense rectangle would
also charge empty cells between far-apart points. A single occupied cell
eliminates all pruning. Do not infer elapsed time from candidate counts.

Candidate counts, **not timings**: enumerate 4,096 points with coordinates
`((i % 64 - 32) * step, (i / 64 - 32) * step)` using integer division. Query
every 17th point starting at zero (241 queries). A full scan examines 987,136
points. At unit spacing, filtering just x leaves 45,760 points; nine cell
lookups per query visit 2,125. With spacing 1,000,000 those counts are 15,424
and 241. With spacing zero both visit all 987,136. These counts exclude
construction, hash probes and result allocation. The independent enumeration
used Python 3.13.16 on Windows x64, i9-12900K, one process, fresh inputs, no
compiler profile or cache. The [consumer](../../crates/kagari/tests/fixtures/domains/spatial.kgr)
checks the indexed results against coordinate expectations.

Warm ms (off/on) under the [domain protocol](#domain-value-costs). Build
columns by chaining point IDs under `i32` x keys; filter y after lookup.
The last three columns include 241 queries, vector output and checksum but
no build. Only the grid guarantees the specified cell ordering.

| Backend | Step | Build columns | Build grid | Scan | Columns | Grid |
|---|---:|---|---|---|---|---|
| VM | 1 | 2.79/2.89 | 5.27/5.46 | 87.80/92.94 | 5.94/6.12 | 2.99/3.14 |
| VM | 1,000,000 | 2.79/2.85 | 5.16/5.34 | 86.71/88.93 | 2.20/2.23 | 1.93/2.00 |
| VM | 0 | 2.72/2.77 | 4.50/4.52 | 389.89/405.80 | 392.62/405.74 | 283.48/301.93 |
| JIT | 1 | 0.212/0.225 | 2.53/2.62 | 1.49/1.57 | 0.171/0.190 | 1.66/1.69 |
| JIT | 1,000,000 | 0.215/0.224 | 2.55/2.63 | 1.44/1.48 | 0.082/0.089 | 1.60/1.63 |
| JIT | 0 | 0.218/0.223 | 2.46/2.51 | 7.37/8.75 | 7.40/8.33 | 8.23/9.25 |

The grid wins repeated VM queries here, not JIT throughput. For distinct
cells, JIT grid construction replays 4,107 calls versus five for columns;
queries replay 2,195/2,171 (unit/far) versus 26/2. Even scanning beats
the grid on these JIT inputs. Single-cell results charge 15,942,632 B for
scan or columns and 16,012,040 B for grid, with seven collections each.
These controls compare algorithms, not a change to the shipped package.

## Script collections

**Local paired comparison, not a speedup or a CI result.** Frozen `88e7a6dff`
versus the Script migration with triangular probing and immutable row replacement
(timed Core/Std KBC SHA-256 prefixes `e12de8b646d8` / `d0df3c5a3188`). After
normalizing the new Buffer source to LF the regenerated images have prefixes
`2f6b71a899c2` / `e8639e468246` and unchanged sizes. Standalone consumers were
rechecked, not retimed. Windows 11 Pro
26300, i9-12900K (16 cores, 24 threads), 64 GiB, Rust/Cargo 1.100.0 MSVC x64,
LLVM 23.1.5. Locked offline workspace Release, default jobs and benchmark features,
cancellation off. Warm dependency and OS caches, no flush. Timings exclude build,
preparation and verification. No AOT measurements or claims about compiled speed.

Use the original arrays and maps, collection and Native pilot VM routes
and matched micros. Pin serial processes to logical CPU 2. Alternate seven
pairs. Reverse the supported case order in pairs 3, 4 and 7. Three warmups, eleven samples each,
checks outside timing. Times are medians of process medians in **µs per whole
invocation**. Ratios are medians of within-pair ratios with min–max, not ratios
of the two displayed medians. Above 1 is slower.

| Interpreter workload | Native baseline | Script | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| Original arrays (growing Vec, 2,000) | 327.9 | 1,194.9 | 3.637 [3.598–4.382] |
| Original maps (fresh, 1,000) | 775.6 | 3,001.1 | 3.859 [3.719–3.899] |
| Fixed `[i32]`, 1,000 | 47.9 | 56.8 | 1.166 [1.153–1.204] |
| Vec reserved, 1,000 | 157.3 | 565.9 | 3.593 [3.424–3.640] |
| Vec growing | 159.7 | 566.4 | 3.551 [3.467–3.674] |
| Vec optional reads | 210.8 | 621.0 | 2.942 [2.871–4.140] |
| Map hit, 1,000 | 152.4 | 567.8 | 3.759 [3.644–5.429] |
| Map miss | 132.3 | 497.4 | 3.752 [3.729–3.805] |
| Map overwrite | 161.1 | 581.1 | 3.629 [3.593–3.807] |
| Map fresh | 763.8 | 2,864.5 | 3.781 [3.678–3.856] |
| Map reuse | 705.7 | 2,467.9 | 3.537 [3.432–3.671] |
| Vec `sort_by`, 256 | 295.6 | 310.4 | 1.064 [1.032–1.102] |
| JSON parse, 64-key nested UTF-8 document | 228.5 | 1,123.7 | 4.905 [4.693–5.032] |
| JSON stringify, same document | 73.5 | 1,189.7 | 16.146 [16.044–16.311] |
| Scalar call, 50,003 | 1,008.4 | 1,069.1 | 1.058 [1.034–1.097] |
| Fixed scalar array R/W, 50,003 | 1,072.6 | 1,373.5 | 1.281 [1.209–1.476] |
| Fixed reference array R/W | 1,138.6 | 1,284.8 | 1.121 [0.876–1.346] |

The 16.146× stringify ratio is **whole-workload**, not the cost of a
builder. Even scalar and fixed-array controls moved. Hold the DOM, key
order, escaping, output and actor constant; separate iteration and lookup,
formatting, backing growth and output publication. Count work in a
different process. Do not multiply by the earlier Lua comparison.

### Frozen original collection baseline

10 December 2026, `5e6589fb3` plus restored harness from `5a492b0c7`.
Same Windows host and Rust, release defaults, warm cache, source/native/Std,
no JIT. Seven fresh processes, three warmups and eleven samples per engine,
vary engine order. Rust checksums, medians of process medians and
within-process Kagari/Lua ratios:

| Original workload | Kagari µs | Lua µs | Kagari/Lua [range] |
| --- | ---: | ---: | ---: |
| `maps` (1,000; checksum 47,995) | 2,754.400 | 75.500 | 36.53× [34.16, 38.02] |
| `arrays` (2,000; checksum 286,670) | 1,134.500 | 75.600 | 15.24× [14.14, 15.53] |
| `fibonacci` | 743.300 | 297.900 | 2.50× [2.46, 2.52] |

## JSON: faster but semantically different

The first SL03 candidate at `92841ce44` borrowed the rooted input, parsed
with `serde_json` 1.0.154 `arbitrary_precision` and projected Rust `Value`
into the same Kagari DOM through checked callbacks. Use one linked stripped
product on Windows 11 i9-12900K, Rust 1.100.0 MSVC, release Std VM, default
jobs and warm cache. Alternate seven fresh pairs per input, three warmups
and eight calls, 24 MiB managed heap. Check length and last value/ID and
compare deterministic output outside timing.

| Input | Bytes | Script median / min | Native median / min | Median paired speedup |
| --- | ---: | ---: | ---: | ---: |
| One string: 8,192 repeats of `éabc\u263a\t\"` | 122,882 | 72.764 / 70.365 ms | 0.140 / 0.135 ms | 528.18× |
| Compact array of integers `0` through `16383` | 87,195 | 78.030 / 77.037 ms | 16.239 / 15.782 ms | 4.88× |
| Compact array of 2,048 `{"id":n,"name":"éabc\u263a","active":true,"xs":[1,-3,0.25]}` records (`n` starts at 0) | 129,963 | 115.368 / 113.655 ms | 29.555 / 28.669 ms | 3.96× |

**Disposition: not retained.** The candidate beat the baseline for valid input,
but failed four contracts of the original `92841ce44` codec in a separate executable
probe:

- `{"$serde_json::private::Number":"123"}` became an integer instead of an
  object (`Value` interprets the first key as its synthetic number tag).
- `{"n":18446744073709551616,"n":1}` succeeded: the Rust map discarded the
  invalid integral token before the projection could report `NumberRange`.
- A scalar nested in exactly 128 arrays was rejected by Serde's default
  recursion limit, even though SL03 accepts it.
- `1e` followed by 1,022 zeros was rejected by the prototype's length check:
  Serde had added `+` in the exponent. `Number::as_str()` is not the original
  token span, and post-parse checks cannot bound the initial token allocation.

## Default Serde codec replacement

Compare the authored codec at `92841ce44` with the default `serde_json` 1.0.154
adapters. The frozen source tree's Std image was regenerated from clean LF sources
because its committed image had CRLF anchors for two math files. No baseline
codec source was changed. The new image used the same LF checkout policy.

Same Windows 11 build 26300, i9-12900K, Rust 1.100.0 MSVC, Release/Std/no-JIT and
input definitions as above. Default build parallelism; the frozen checkout was
built in a separate target directory. Each route exported and linked its own
stripped artifact. Seven fresh-process pairs per case, alternating order, with
three warmups and eight timed calls on a 24 MiB actor. Rooting and linking were
outside timing. Parse times include complete Kagari DOM construction and the
same length/final-value oracle. Format times start from a prebuilt DOM and end
with a rooted output string; the two codecs produced byte-identical output on
all three inputs. No Host schemas were installed in the benchmark actor.

| Route and input | Script median / min (ms) | Serde median / min (ms) | Paired speedup | Global peak delta, script / Serde (B) |
| --- | ---: | ---: | ---: | ---: |
| Parse escaped string | 74.442 / 73.657 | 0.218 / 0.191 | 346.81× | 314,152 / 250,684 |
| Parse integers | 81.232 / 80.338 | 12.140 / 11.942 | 6.71× | 900,776 / 940,364 |
| Parse records | 122.162 / 117.653 | 26.824 / 26.467 | 4.48× | 4,634,918 / 3,026,746 |
| Format escaped string | 47.247 / 46.498 | 0.272 / 0.263 | 172.41× | 415,496 / 344,378 |
| Format integers | 38.099 / 37.431 | 15.482 / 15.155 | 2.46× | 503,880 / 659,916 |
| Format records | 148.555 / 146.108 | 41.743 / 40.851 | 3.56× | 1,798,970 / 3,092,524 |

The table is the repeat on the same frozen executables. An earlier run had
noisy escaped-string and record parses (212× and 5.60× paired, respectively);
other paired factors were within roughly 6%. Both runs favored Serde in every
pair on all six cases. Single-string figures isolate many escapes with almost
no graph conversion, and are not typical document speedups. The allocator-only
runs measured peak live requested bytes above the fresh actor with inputs
already prepared (including the input DOM for formatting). They are not process
RSS, heap quotas or production scheduler latency measurements.

A Rust tree and bounded output overlap the rooted input DOM. The higher
formatting peaks for records and integers matter even when elapsed time
falls. These are different adapters and contracts from the rejected probe.

## Typed collection literals on Windows x64

This sample covers the [ordinary four-protocol implementation](../spec/collection-access.md#construction).
Windows x64, i9-12900K, 64 GiB, Rust 1.100.1, workspace dev profile,
default parallelism, no standalone incremental cache, OS cache uncontrolled.
The CLI builds used default features except where noted. The probe ran during
integration before the last interface-inference refinement. Rebuilding all 15 successful scalar workloads with
the final compiler at `2aeb27b10` produced byte-identical KBC files. These are observations from one
machine, with concurrent build activity, unsuitable for performance gates.

Generate a single `main` with decimal i32 values `v(i) = (7919 * i + 19) % 10007`
for `0 <= i < N`. For Vec, compare `Vec::[...]`, `with_capacity(N)` plus
one push per value and `Vec::from([...])`. For HashMap, use keys `i` with
those same values, comparing a literal, preallocated insert and
`from_entries` on an array of pairs. Give each binding its concrete type.
Repeat uses `Vec::[42; N]`. In every program assert length and check
each `get` against `Some(expected)` in a final loop. Measurements include
these checks. Keep the official benchmark workloads unchanged.

Compile a single file with release lowering and the collections library.
Count main instructions and words independently of file size. Run stripped
KBC and check actual machine entry separately in a Cranelift bundle linked
with lld-link. A 4,096-pair `from_entries` artifact verified and ran in the
VM but exceeded the native SSA work budget. Do not combine the two routes.

For the 10,000-item Vec and Map literals, compiler process peak working
sets were 52.4 and 105.5 MiB. `KAGARI_OBSERVE` reported 721 and 781 ms
in `kgc.compile`, including 341/342 ms in checking and 249/296 ms in
lowering. Stripped KBC decoding and verification took 11.2 and 14.8 ms
in one separate SDK load. Reuse the linked program and time only
`run_entry` with a fresh actor per sample, three warmups and eleven
measured runs in the dev SDK with `stdlib`. Count interpreter entries
on a separate run. Collect managed allocation and GC totals in a separate
CLI diagnostic run, outside the timing sample.

| Program | N | Median ms | Interpreter entries | Managed objects / bytes | GC cycles |
| --- | ---: | ---: | ---: | ---: | ---: |
| Vec literal | 10,000 | 8.38 | 80,008 | 3 / 40,072 | 0 |
| Vec push | 10,000 | 7.32 | 70,007 | 3 / 40,072 | 0 |
| Vec from | 10,000 | 4.50 | 40,007 | 4 / 80,080 | 0 |
| Vec repeat | 10,000 | 4.11 | 40,007 | 3 / 40,072 | 0 |
| Map literal | 4,096 | 10.01 | 53,258 | 4,102 / 254,072 | 0 |
| Map insert | 4,096 | 9.58 | 49,161 | 4,102 / 254,072 | 0 |
| Map from_entries | 4,096 | 14.67 | 61,459 | 8,229 / 541,984 | 2 |
| Map literal | 10,000 | 29.61 | 130,010 | 10,006 / 565,880 | 2 |

For 16 values, the respective Vec medians were 14.7, 13.5 and 9.2 µs.
The Map medians were 39.5, 37.5 and 57.0 µs. A separate nested Map and
shared Vec repeat ran from a source-free KAPP and a native bundle.
The literal saves the array and its second set of 10,000 i32 slots.
The explicit Vec factory reads each array slot and writes each Buffer slot.
The literal adds one constructor wrapper and one insertion wrapper per item
over explicit push. Neither the entry counts nor the timings isolate the
cost of copying. No bulk optimization follows from this comparison.

At 10,000 pairs the two explicit Map controls still fail the 64 MiB
[retained analysis limit](../../crates/kagari-mir/src/verify/analysis.rs).
An explicit `put` per pair fails too. The literal reuses one receiver
temporary, while explicit calls load a local receiver each time before
optimization. Its successful run still reused 9,995 constants across
the optimized module. The exact contribution of scalar reuse requires
a separate [controlled comparison](../implementation-roadmap.md#large-functions-and-declaration-limits).
These are input-specific results, not a general capacity guarantee.
