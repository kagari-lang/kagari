# Storage: layout, live roots and reclamation

[Evidence index](../performance-baseline.md) · [Runtime](runtime.md) · [Value layout](../value-layout-design.md)

A narrower object can leave capacity behind. A cheaper traversal can still
need every root. These studies use historical Runtime representations;
linked probe sources are for their frozen revisions, not current commands.

## Runtime storage

16 October 2026. Compare the same 512-element populations through release
and reuse. An interface copied 512 times is not 512 independent objects.

Baseline runtime: 159c74ef, with the probe frozen in afec4a3b. Storage checkpoints:
086e422f (shared interface descriptions), ce56ae7f (compact directory), 7a8c85f4
(type-directed fields/direct scalar transfer), followed by the packed field arena
and sweep-count correction in d4b5a761. Final measured implementation: 35077323
(closed scalar admission and nonempty retirement batches). These are storage
microbenchmarks, not Lua/Java parity or a general interpreter speed claim.

Environment: Apple M1 Max, arm64 macOS 26.6.2 (25G83), rustc 1.98.1
(48a229cea 2026-09-01); workspace default release profile, target directory and
build parallelism. The benchmark enables SDK source/native features. Ordinary
latency runs do not enable diagnostics. Allocation runs separately enable the
counting allocator through diagnostics; their times are not performance evidence.

The [probe on the frozen harness](https://github.com/kagari-lang/kagari/blob/afec4a3b/benchmarks/lua-comparison/examples/runtime_storage/main.rs) reports
compilation, program preparation and linking separately. Field/scalar loops run
50,000 iterations; traversals and lifecycle populations use 512 objects. Each
ordinary workload uses three warmups and eleven measured samples, reporting
minimum/median/maximum. Lifecycle samples use fresh runtimes and explicit live
and post-release collections; automatic collection is disabled equally. No test
or build runs concurrently with reported latency comparisons. Small controls use
one object. Allocation runs first warm shared immutable program preparation, then
measure setup, construction, live GC, sparse/released roots, empty GC, reuse and
runtime teardown. One Point initially populates 6,430 shared-program bytes, reported
separately; warmed teardown is zero in all sixteen population/control cases.

Requested-byte increments above each independently loaded setup:

| Population (512) | Baseline live | Current live | Baseline empty | Current empty | Current reused |
| --- | ---: | ---: | ---: | ---: | ---: |
| Point | 220,896 | 58,084 | 187,632 | 40,508 | 66,692 |
| Pair<i32> | 221,672 | 58,860 | 187,672 | 40,548 | 67,052 |
| Narrow interface | 834,960 | 128,616 | 613,056 | 101,752 | 149,096 |
| Wide interface | 1,437,072 | 129,840 | 613,056 | 101,752 | 150,320 |
| Generic interface | 1,314,192 | 129,992 | 666,304 | 102,168 | 150,504 |
| One copied interface | 18,776 | 18,576 | 9,472 | 7,896 | 18,640 |
| Cyclic nodes | 581,360 | 414,428 | 367,456 | 72,876 | 430,812 |
| Numeric buffer | 10,256 | 10,224 | 7,520 | 6,944 | 10,256 |

Use seven alternating pairs, warm machine. Median of process medians:
field reads −30.5%, i32 and f64 read-modify-write −36.7% and −35.1%.
Scalar and numeric-buffer execution instead rose 3.2% and 2.8%. Point
construction rose 6.8% and cyclic-node release GC 9.4%. All 26 aggregate
gates passed: at least 10% lower field time, at most 5% regression on
scalar/traversal/numeric time and 10% on construction and GC. These gates
do not establish uniform improvement.

## Object storage overhead

18 October 2026. The later OM experiment has its **own** baseline. Do not
subtract the two studies to estimate a component cost.

Apple M1 Max, 32 GiB, 10 logical CPUs, arm64 macOS 26.6.2; rustc/Cargo 1.98.1,
LLVM 22.1.8. Workspace release profile (opt-level 3), default target/build
parallelism, warm Cargo cache, SDK source/native features and vendored PUC Lua
5.4.9 through mlua 0.12.2. Execution is single-threaded and interpreter-only.
No build, test, sampler, allocation instrumentation or other measurement overlapped
ordinary timing. Desktop scheduling/power were uncontrolled.

The frozen OM01 runtime is `51ca855d` plus the probe-only changes committed at
`b5ab2bb9`. Native revision migration is `1788d94b`; final runtime is `65bbf477`.
The additional interface-call control was frozen on accepted OM02 before OM04
production edits. All OM comparisons use the same lockfile/toolchain/workload.
Inherited RS comparison uses `afec4a3b` with only equivalent raw-sample output added:
its original script is byte-identical and shared external dependency versions
match; its lock predates unrelated, unused LSP dependency additions.

Each comparison uses seven fixed alternating baseline/candidate process pairs,
three warmups and eleven checked samples per row. The sole threshold estimator
is median(C_i / B_i), where each term is one process's sample median. Preserve raw
samples and paired ranges; ranges are not confidence intervals. No second estimator,
calibration, report extension, discarded pair or unchanged favorable retry is used.
Compilation, verification, preparation and linking are outside execution timers;
setup and Lua are diagnostics. This is regression acceptance and measured storage
reduction, not a general execution speedup or Lua-parity claim.

The [storage probe on the frozen OM harness](https://github.com/kagari-lang/kagari/blob/b5ab2bb9/benchmarks/lua-comparison/examples/runtime_storage/main.rs)
keeps the original 26 rows: eight execution cases and construction/live-GC/release-GC
for six 512-object populations. Scalar/field loops use 50,000 iterations; traversal
uses 512 elements. Three separately compiled 2,000-element controls cover sequence
growth, iteration and callback-driven retain/reverse; their preparation follows
the original rows.

The separate diagnostic probe measures eight populations at one and 512 objects,
each through setup, construction, live GC, sparse/released roots, empty GC and
three equal create/release/reuse cycles. Values below are net requested-byte
increments above each loaded runtime's setup; they include capacity, roots and
metadata, and are neither per-object sizes nor RSS.

| Population (512) | OM01 live | Final live | OM01 empty | Final empty | OM01 reused | Final reused |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Point | 57,036 | 44,780 | 39,460 | 27,172 | 65,644 | 53,388 |
| Pair<i32> | 57,812 | 45,556 | 39,500 | 27,212 | 66,004 | 53,748 |
| Narrow interfaces | 127,584 | 82,560 | 100,704 | 76,128 | 148,064 | 103,040 |
| Wide interfaces | 128,808 | 83,784 | 100,704 | 76,128 | 149,288 | 104,264 |
| Generic interfaces | 128,960 | 83,936 | 101,120 | 76,544 | 149,472 | 104,448 |
| Repeated interface copy | 17,544 | 17,368 | 6,848 | 6,800 | 17,608 | 17,432 |
| Cyclic nodes | 413,380 | 396,996 | 71,828 | 47,252 | 429,764 | 413,380 |
| Numeric buffer | 9,176 | 9,160 | 5,896 | 5,848 | 9,208 | 9,192 |

Both final 96-row comparisons pass: all setup/construction/live/released/empty/reused
increments meet the OM01 common +5% budget and Point/Pair targets, and the three
interface targets meet OM02's additional 15% reduction. Loaded setup moves from
5,251,635 to 5,251,827 net bytes (+192, within 5%). All sixteen runtime teardowns
are zero, all three reuse cycles plateau, and warmed field loops retain
98 allocation requests/6,928 requested bytes/zero net bytes.

### Timing gates and rejected candidate

All 29 final OM01 gates pass at <=1.05. The following maxima cover every row in
each group; ranges are the seven individual paired ratios.

| Rows | Maximum median ratio | Workload | Paired range |
| --- | ---: | --- | --- |
| Eleven execution/control rows | 1.009081 | read_fields | 0.973097–1.025891 |
| Six construction rows | 1.018304 | nodes | 0.997398–1.048227 |
| Six live-GC rows | 1.016003 | points | 0.997858–1.038660 |
| Six release-GC rows | 0.990580 | interfaces | 0.965156–1.004211 |

The first OM04 prototype at `90342034` passed 28/29 OM01 rows but failed growth:
1.062032 (1.042037–1.069698), above 1.05. Its pre-RS/forms comparisons did not run.
Diagnosis found that copying interface method count into every transient object
view widened shared/exclusive views to 40 bytes. `65bbf477` moves count lookup to
accounting boundaries and restores those views to 32 bytes while retaining full
metadata IDs and the same unit formula. The complete new comparisons above follow
that production change; the failed result is retained, not reclassified. Layout
size alone does not isolate the cause of the full timing delta. No inline hints,
name-based specialization, cache or alternate semantic implementation was added.

## Transition-owned parking

23 October 2026, `b47f79ed` versus the RL02 transition. Windows x64
i7-10700F, 16 logical CPUs, Rust 1.99.1 MSVC LLVM 23.1.1, workspace test
profile, default features and jobs. Inspect the [historical fixture](https://github.com/kagari-lang/kagari/blob/fd661985027dc2fe71b6d094f5e4ae670bd96bd1/crates/kagari-runtime/src/frame/owned/tests.rs),
not a current benchmark target. Inject roots into D owned frames with A
managed or scalar slots each. Compare one successful transition on shared,
disjoint and cyclic eight-object graphs with scalar-only frames. This is
an owner-local control, not compiler-generated suspension or elapsed time.

Each managed graph contains eight objects: one Unit cell wrapped in seven
single-element tuples. Shared frames reuse one graph; disjoint frames retain
separate graphs; cyclic frames reuse a graph whose cell points back to the outer
tuple. Each frame repeats its graph root A times. Scalar controls assert zero
managed slots. Cases are `(D,A) = (1,1), (4,1), (4,3)` for each shape. Setup,
initial admission parking, graph construction and teardown are outside measurement.
The disjoint fixture's unused seed graph is not a retained frame root and is not
included in the traversal counts.

| Shape | D | A | Proofs before -> after | Frames before -> after | Walks before -> after | Roots before -> after | Objects before -> after | Value edges before -> after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shared | 1 | 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 16/8 -> 8/8 | 16/8 -> 8/8 |
| Shared | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Disjoint | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/32 -> 32/32 | 64/32 -> 32/32 |
| Cyclic | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Scalar | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 0 -> 0 | 0/0 -> 0/0 | 0/0 -> 0/0 |

For shared/cyclic D=4, repeated expansions fall from 56 to zero; for disjoint D=4,
from 32 to zero. Necessary root occurrences and disjoint-object expansion remain.
Scalar cases still enter the scoped guard but expand no objects and allocate no
visited entries. No heap-sized scratch survives the operation.

## Root release versus occupied discovery

20 October 2026, `a1eb6919`, workspace test profile, default jobs. Unlike
the frame experiment this separates the cost of draining final leases
from finding occupied objects at collection. These counters describe
that implementation only.

Scope: default-feature `kagari-runtime` library tests with `cfg(test)` counters in
the actual [release-drain loop](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/roots.rs)
(`release_visits`) and
[occupied-directory iterator](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/directory.rs)
(`discovery_visits`). These count processed release records and yielded occupied
object identities, not inferred table lengths, elapsed time or total GC work.
Collections are invoked explicitly; discovery counters are reset before each
collection. The input sizes and ownership transitions below determine the counts;
CPU affinity, cache warmth and clock resolution are not measurement inputs.

| Workload / retained history | Counted work |
| --- | --- |
| Register and retain 64 / 4,096 distinct roots | 0 release records processed at both peaks |
| Drop all but four roots, then register once to drain releases | 60 / 4,092 records processed respectively; historical slot capacity remains |
| Then perform 32 registration/drop reuse iterations | 32 release records processed at either peak; no historical-slot scan |
| Object directory history 256 / 16,384, with eight occupied objects after the first collection | 8 discovery visits per collection at either history, including the collection reclaiming those eight; 0 on the following empty collection |
| Interface directory peaks 65 / 4,097, then two retained wrappers | Discovery visits 2 -> 2 -> 1 -> 0 -> 1 at both peaks: retain two, retire one, retire the last, metadata-only snapshot, then create/retire one replacement |

The object workload creates 64 / 4,096 groups of String, cell, struct and tuple;
the first collection visits all 256 / 16,384 occupied objects, including garbage,
before retaining two four-object groups. The interface workload's first collection
likewise visits all 65 / 4,097 wrappers before retaining two. Metadata-only snapshot
retention neither keeps a wrapper occupied nor prevents its directory slot reuse.

Root snapshots still scan historical root slots; metadata discovery, marking and
changed-store compaction retain separate costs. Discovery counts occupied objects,
including not-yet-collected garbage, **not only live objects**. MPSC sending may
allocate. Neither allocation-free release nor total GC O(live), wall-time improvement
or closure of BO04/IP12 gates follows from these counters.
