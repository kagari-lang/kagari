# Frontend: which work survives a cheaper parse?

[Evidence index](../performance-baseline.md) · [Workloads](../../benchmarks/frontend.md) · [Resident feedback](feedback.md)

## SY01 trivia-boundary experiments

6 December 2026, `f66cff432`, Windows 11 build 26300 x64 MSVC Intel
family 6 model 151, 24 logical CPUs, Rust 1.100.0, release defaults,
default jobs. Compile the same driver on each side, seven alternating
process pairs, warm source and allocator, fresh parse per iteration.
Median of paired ratios; separate requested-byte and read diagnostics.
The two candidates compare against eager lookup, not against each other.

| Workload | `parse_drop` lazy / base | `parse_drop` compact / base | Retained bytes: base / lazy / compact |
| --- | ---: | ---: | ---: |
| medium | 0.924 | 1.000 | 271,625 / 271,577 / 271,593 |
| large | 0.917 | 0.928 | 4,813,834 / 4,813,786 / 4,813,802 |
| trivia | 0.871 | 0.884 | 293,145 / 274,649 / 277,737 |
| syntax_corpus | 0.853 | 0.924 | 96,888 / 88,632 / 91,428 |

Compact `large` timing had 18.5% baseline process spread; the `trivia` row had
7.0% baseline and 4.3% candidate spread. `trivia` parse-to-structural-HIR ratios
were 0.939 (lazy) and 0.925 (compact); neither run measured full compilation or
editor requests. Each memory lifecycle released all parser-owned allocations,
including when an inline-module view outlived the root.

The read probe timed `full_span()` on two preselected adjacent function nodes,
with setup excluded and arguments and results passed through `black_box`. Gaps
were LF, a trailing line comment followed by CRLF and a short Unicode block
comment, or a newline-free block comment surrounded by spaces. The compact probe
also placed the ordinary gap between 2,048 copies of `fn pad() {}` with that same
gap on either side. Seven alternating process pairs each used three warmup and
eleven calibrated batches. The numbers below are process medians in nanoseconds
for the two reads together; repeated reads of the same pair are a hot-cache probe,
not typical editor latency.

| Gap | Eager / lazy (ns per pair) | Eager / compact (ns per pair) |
| --- | ---: | ---: |
| LF | 10.80 / 16.46 | 10.97 / 4.58 |
| Ordinary | 21.91 / 36.35 | 21.87 / 7.90 |
| Block comment, 1 KiB | 21.72 / 907.79 | 21.85 / 7.87 |
| Block comment, 16 KiB | 21.57 / 13,751.37 | 21.74 / 7.87 |
| Block comment, 256 KiB | 21.69 / 221,524.22 | 21.71 / 7.54 |
| Block comment, 1 MiB | 21.58 / 882,743.75 | 21.77 / 7.54 |
| Ordinary gap in dense file | Not sampled | 22.26 / 51.04 |

Both temporary differential drivers matched 6,412 span records byte-for-byte.
They compared root full extents and every physical descendant's kind, body and
full span across the 12 syntax corpus files, 11 fuzz seeds, and generated bare-CR,
trivia-only and wide-offset inline-module cases. Each source ran with default
limits, a zero diagnostic budget, and a tree depth limit of four. The candidates
were discarded: lazy rescanning grew with gap byte length, and the compact table
regressed ordinary reads in the dense case despite improving the two-function
case. Keep the read cost as a gate on any parse-storage change.

## SY02 recovery frames and path storage

Same setup, two sets of seven alternating pairs each. Compare the trait
recovery repair over `f66cff432` to local scratch (a), then inline the
outer `PathExpr` in `Expr` (b). Separate counters and retained inline
views from timing. Require complete release after drop.

| Workload | SY02a `parse_drop` C/B, first / repeat | SY02b `parse_drop` C/B, first / repeat |
| --- | ---: | ---: |
| small | 0.973 / 1.008 | 0.976 / 0.960 |
| medium | 1.033 / 0.974 | 0.964 / 0.988 |
| large | 0.969 / 0.963 | 0.972 / 0.962 |
| trivia | 0.987 / 0.984 | 0.966 / 0.955 |
| syntax_corpus | 1.004 / 0.978 | 0.953 / 0.978 |
| recovery | 0.972 / 0.995 | 1.018 / 0.996 |
| limits | 0.957 / 0.987 | 1.076 / 1.068 |
| declarations | 0.977 / 0.968 | 1.020 / 1.034 |

The compact `SY02a` frame measures 24 bytes on x64; the watermark does not need
narrowing to fit that layout. `large` shows a modest repeated
parse/drop improvement. Allocation request counts are unchanged except `limits`
(53 to 54), where the scratch buffer adds a request while retained bytes fall
from 3,726 to 3,678. Other retained-byte rows are unchanged. `large`
parse-to-structural-HIR C/B was 0.985 and 0.999; no lowering gain is claimed.

Inlining removed 16,384 of 81,952 requests on large and 193 of 1,851
on the corpus. Retained bytes fell 262,144 and 3,088 respectively but
large peak did not move. This is not an arena cutover.

## SY03 lexer hotspot screening

`81f1ba467`, same Windows release defaults. Sample the primary thread
of an optimized parser build with debug info after 0.5 s warmup for
3.8 s at jittered 1.3–3.2 ms requests. Two captures per workload in
opposite orders. Resolve sampled instruction pointers against the same
PDB; these are leaf hits, not inclusive time. No sampling during timing.
Bundled means the authored `core::num`, `core::task`, `alloc::string`
and `std::collections` at that revision, parsed without installation.
`core::num` alone accounts for 144,412 of 162,327 source bytes.

| Parse workload | Samples | Lexer | Line comments | Identifiers | Whitespace | `Lexical::new` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| large | 2,942 | 12.8% | 0.0% | 4.6% | 3.4% | 13.4% |
| trivia | 2,918 | 13.2% | 1.1% | 3.7% | 2.6% | 13.8% |
| syntax_corpus | 2,933 | 16.3% | 0.5% | 5.4% | 3.0% | 10.4% |
| Four bundled sources | 2,960 | 27.4% | 13.3% | 6.1% | 4.6% | 10.9% |
| `core::num` only | 2,952 | 28.8% | 15.9% | 5.4% | 4.4% | 11.1% |
| Other bundled sources | 2,913 | 23.3% | 11.2% | 4.5% | 4.1% | 11.1% |

### Bounded line-comment search prototype (not retained)

On the same machine, toolchain, and default release settings, the candidate
searched for CR or LF using a byte-slice `position` within the existing ~4 KiB
cancellation window. It advanced to a UTF-8 boundary before polling and rebuilt
`Peekable` from the ending offset, leaving the line ending unread. The rest of
the lexer still uses the checked character iterator. Its replacement constructor
adds an absolute-offset mapping, and both routes share the cancellation watermark.
No new dependency or token-buffer policy was used.

With seven alternating release process pairs on the four bundled source files,
standalone `lex_drop` had a median paired candidate/baseline ratio of 0.790
(range 0.532–1.046) and `parse_drop` 0.909 (range 0.901–1.056). The ordinary AST
benchmark ran separately with the same image pair. Its median `parse_drop` ratios
were 1.034 (`small`), 1.034 (`medium`), 1.019 (`large`), 1.035 (`trivia`), and
1.004 (`syntax_corpus`). The corpus was noisy, but none of the eight ordinary
workloads had a paired parse ratio below 1. The ordinary allocation diagnostics matched
exactly. The prototype compares the search and the cursor bridge together; it
does not isolate which bridge operation accounts for the ordinary timings.

Exact token sequences matched on 85 inputs: the syntax examples, fuzz seeds,
and generated UTF-8 comments around cancellation boundaries with CR, LF,
CRLF or EOF. Focused cancellation (including the long line-comment case) and
fuzz replay passed. The candidate was discarded because the comment-heavy win
did not carry over without an ordinary-input cost. Do not try a different search
primitive first: any renewed experiment should isolate the cursor bridge on
ordinary inputs before adding the comment search. No production changes remain.

An earlier independent line-index screen (5 November, Windows 10 19045
i7-10700F Rust 1.99.1 MSVC, release defaults, warm resident strings and
one thread) also showed why distribution matters. `memchr` 2.8.3 instead
of scalar newline search, unchanged vector strategy: corpus 0.7841,
short lines 1.5029, dense newlines 1.4537, no newline 0.0382. A/A
individual medians 0.9669–1.0115. This was index construction, not
parsing, and the prototype was not adopted.

## SY04 AST allocation attribution

At `81f1ba467`, a temporary `ast_baseline` image ran the ordinary parser and
counting allocator in the same Windows x64 release environment as SY03, with
`CARGO_PROFILE_RELEASE_DEBUG=2` for local PDBs. This was allocation attribution,
not a timed run. Each workload preloaded its source, then retained one parse per
file. The allocator recorded every successful allocation/reallocation and free
in the parse-and-drop window; allocation events captured up to 16 return
addresses via Windows `RtlCaptureStackBackTrace`. A separate process resolved
addresses with DbgHelp and replayed addresses and sizes to distinguish requests
from live blocks. The retained boundary matched the existing allocator counters
exactly and final live bytes were zero. Requested bytes exclude pre-existing
source backing and are not RSS. Optimized source lines can combine inlined call
sites; the buckets below identify conservative locations, not every AST type.

| Workload | Parse requests | Retained bytes | `Box<BinaryExpr>` requests / retained bytes | Lexical table retained bytes |
| --- | ---: | ---: | ---: | ---: |
| large | 65,568 | 4,551,690 | 8,192 / 458,752 | 1,208,325 |
| trivia | 4,131 | 276,761 | 512 / 28,672 | 66,835 |
| syntax_corpus | 1,658 | 93,800 | 117 / 6,552 | 18,990 |
| Four bundled sources (same as SY03) | 3,324 | 338,772 | 0 / 0 | 158,849 |
| recovery | 473 | 47,243 | 64 / 3,584 | 4,227 |

A generated expression-heavy program is a poor sole justification for a
binary-expression pool: only 7.0% of retained corpus bytes, none in the
bundled sample. A smaller synthetic typed-ID node cannot prove parser
benefit: abandoned recovery branches, destructors, thread-safe snapshots,
shared inline views and cancellation still need independent tests. Compare
retained and peak bytes, construction, reads and release on real inputs
before changing storage. No cutover follows from this study.

## Main versus SE04: checked-program handoff

Compare local `main` (`43d55706a7091a5057b386de1a33aaffa089c31c`) with the
completed SE04 branch (`2faa824132e69a81bda911d19a83b6de1e7dbe7e`). This is a
cumulative branch comparison, not attribution to a single frontend phase. Each
build used its revision's `Cargo.lock` and the workspace release profile, default
features and Cargo parallelism. Machine: Intel Core i9-12900K (24 logical CPUs),
Windows 11 x64 build 26300.9974, Rust 1.100.0 (`0ef1bc386`, MSVC, LLVM 23.1.5).

Use the historical HIR baseline recipes with a counter-free contiguous
timer on both sides:

- `main`: `AnalysisDatabase::snapshot` on the captured sources (eager analysis),
  then `AnalysisSnapshot::check_program`.
- SE04: `SemanticDb::snapshot` on the captured sources, then
  `ProjectView::check_program`. The whole-project control also calls
  `analyze_modules` on every module before `check_program`.

The timer ends when `CheckedProgram` is returned, before compiler admission or
MIR lowering. Source text generation, source database construction, provider
setup/installation or authored-source assembly, correctness queries and teardown
are excluded. For the edit routes, first check the original program and retain it
and its snapshot; apply the edit outside the timer and measure the next handoff
on that same database. Cold routes use fresh analysis databases, not cold OS
caches. Run seven serial process pairs per workload in alternating order, with
one discarded suite warmup on fresh databases inside each process. No counting
allocator is enabled during timing. Validate matching source recipe hashes,
user module/function counts, root entry, checked source text and representative
types, including both edited dependents and the unchanged independent module.

| Checked-program handoff | `main` median ms | SE04 median ms | Median paired SE04/main |
| --- | ---: | ---: | ---: |
| Std inputs, plain/24 cold | 470.22 | 78.68 | 0.167 |
| Std inputs, plain/96 cold | 1,430.34 | 128.74 | 0.089 |
| Std inputs, plain/384 cold | 5,877.23 | 333.94 | 0.057 |
| Std inputs, generic/96 cold | 1,434.53 | 129.52 | 0.091 |
| Std inputs, dependency/96 cold | 584.78 | 96.48 | 0.165 |
| Std inputs, dependency/96 body edit | 547.35 | 48.32 | 0.089 |
| Std inputs, dependency/96 signature edit | 552.30 | 91.90 | 0.167 |
| No library inputs, plain/24 cold | 6.40 | 1.53 | 0.233 |
| No library inputs, plain/96 cold | 29.53 | 5.45 | 0.183 |
| No library inputs, plain/384 cold | 189.83 | 24.80 | 0.128 |
| No library inputs, generic/96 cold | 39.16 | 6.80 | 0.167 |
| No library inputs, dependency/96 cold | 13.09 | 4.15 | 0.317 |

The standard-library lane compares each revision's own frontend inputs: native
metadata on `main` (36 provider modules, 469 functions in the checked closure)
versus authored declarations on SE04 (35 modules, 473 functions). This is not an
identical-library microbenchmark. The no-library lane passes neither catalog nor
authored providers; both checked closures then contain only the identical user
sources. In the Std lane, the whole-project control had paired ratios from 0.059
to 0.167 across the five cold cases, close to the normal handoff; skipping unrelated
body checks alone does not explain the measured gain. These are generated workloads
on one machine, not SDK startup, full compilation, incremental cache hit rates,
or evidence that inference-heavy workloads need no further investigation.

## Repeated queries versus a fresh database

A separate HC04 experiment removed retained analysis reuse. Baseline
`2f73c4cce` vs HC04 with matching timing driver at the same absolute path.
Require identical manifests and semantic answers. In particular, an
already-held result is not a new request on a new snapshot.

Apple M1 Max, 10 logical CPUs, 32 GiB, macOS 26.6.2 (25G83), AC power, normal power
mode; Rust/Cargo 1.100.0 (rustc `0ef1bc386`, LLVM 23.1.5), uv 0.12.19. Locked default
release profile, default features and build parallelism, warm build caches. Five serial
AB/BA pairs per workload with one discarded suite warmup per process, no OS cache flush.
The two HIR `checked` blocks are summed per sample; they exclude input setup, reporting,
validation walks and teardown, and do not execute or load code.

| HIR operation, size 96 | Baseline ms | Candidate ms | Median paired ratio |
| --- | ---: | ---: | ---: |
| Plain: fresh snapshot + checked admission | 952.28 [947.16–964.96] | 946.53 [944.11–957.89] | 0.993× |
| Dependency edit: fresh snapshot + checked admission | 373.68 [373.24–384.91] | 371.22 [370.39–372.36] | 0.993× |
| Plain: repeat snapshot with old result held | 64.79 [64.56–65.49] | 939.36 [935.76–945.75] | 14.450× |
| Plain: snapshot after body edit | 77.32 [76.74–77.39] | 940.34 [935.71–945.80] | 12.162× |
| Dependency edit: repeat snapshot with old result held | 75.37 [75.05–75.76] | 364.95 [364.00–371.79] | 4.860× |
| Dependency edit: snapshot after signature edit | 352.81 [351.52–364.69] | 364.90 [364.31–366.14] | 1.034× |
| Dependency edit: first selected-body request | 63.80 [63.66–64.10] | 63.99 [63.83–64.40] | 1.003× |
| Dependency edit: selected body after signature edit | 68.05 [67.70–69.05] | 63.97 [63.85–64.22] | 0.942× |

## Bounded analysis and MIR compaction

21 October 2026. The raw observations, warmups and probe sources are retained
in Git history (`3fa074480:docs/measurements/analysis-efficiency-2026-10-21.json`).
Temporary drivers were removed. These compare
algorithms on the same inputs, not two complete revisions.

Native x86_64-pc-windows-msvc on Windows 11 Professional 10.0.26300, Intel i9-12900K
(16 cores / 24 logical CPUs), about 64 GiB RAM; rustc 1.99.1
(`58cf8f9c3`, 2026-10-13), Cargo 1.99.1, LLVM 23.1.1. Workspace release profile,
default features/target/Cargo parallelism, no custom flags, affinity or frequency
control. Builds completed before timing. Caches were warm; these are not cold
process, browser or deployed network measurements.

R17/R16 use `ea5c1386`; R18 uses the same production compaction implementation in
the AE03 working tree, SHA-256
`7738b27a46dac79b19361d210dc45cf49062b8e7a22f1cb49c64f8a40da3234f`.

R17/R16 use one warmup and seven measured batches per condition, alternating algorithm
order. Batch counts: ranges 1/16/256/4096 use 16384/2048/64/2 operations; blocks
1/16/128/1024 use 4096/256/8/1. Construction/cloning of fixtures, reachability, resets
and assertions are outside timing; algorithm-owned scratch remains inside. R17
includes index creation, 2D reverse-PC queries and destruction, with disjoint
length-one ranges at even PCs and maximum overlap one. Outputs are checked exactly.
R16 uses reachable chains with one bitset word and a terminal parameter use, in
forward/permuted layouts without debug ranges; final facts and actual visits match.
Its timed old solver includes original work/cancellation charges, not the uncharged
test oracle. R17 uses counting callbacks, not the entire verifier's cancellation
plumbing. Larger overlapping ranges, dense joins, wider states and cancellation
latency are not timed here.

R18's replay retains one explicit warmup and five samples per size/algorithm, old
then new, one affected block with half dead prefix and half retained suffix. Timers
include old sorting/removal or production compaction, charges and tail cleanup;
fixture clones/deletion-vector creation/assertions are outside timing. Earlier
samples are retained separately and are not pooled with the replay. The smallest
measurements are resolution-sensitive; all ranges/outliers are retained.

Times are microseconds per operation, median [minimum, maximum].

| R17 ranges | Scan | Index construction + queries |
| ---: | ---: | ---: |
| 1 (control) | 0.0035 [0.0029, 0.0037] | 0.0458 [0.0454, 0.0492] |
| 16 | 0.321 [0.320, 0.347] | 0.731 [0.726, 0.746] |
| 256 | 48.972 [47.781, 50.736] | 20.595 [18.922, 33.389] |
| 4096 | 10921.600 [9759.050, 16135.200] | 689.150 [662.450, 1023.950] |

Construction dominates tiny range sets; 4,096 disjoint ranges need
98,304 B scratch. For a one-block solver, ordering and queue setup also
lose (0.141 → 0.282 µs). At 1,024 forward blocks, visits fell from
1,049,600 to 2,048 (69,353.9 → 85.2 µs). This chain is not a bound on
arbitrary graphs. Compare facts on cycles and unreachable predecessors.

| R18 block entries | Repeated removal | Stable compaction |
| ---: | ---: | ---: |
| 16 (control) | 0.2 [0.2, 0.3] | 0.2 [0.1, 0.2] |
| 256 | 17.2 [17.2, 17.3] | 2.0 [1.9, 2.0] |
| 4096 | 10437.9 [10128.4, 10530.5] | 33.6 [31.8, 36.9] |

For these sizes, old/new logical column relocations are 192/48, 49152/768 and
12582912/12288. These are source-derived element counts, not hardware counters.
New charges 96/1536/24576 exceed old 8/128/2048 because previously uncharged retained
visits/moves/cleanup are now counted. The finder already groups descending decisions;
consuming those groups needs O(D + N) work and O(1) added scratch, with N entries in
affected blocks. No eligibility or pass-order change is included.

## Built-in derive on Windows

**22 December 2026, focused samples.** Compare an ordinary hand-written
implementation with `#[derive(PartialEq, Eq, Hash, Debug)]` on the same
type. Release build at `2610508e5` plus the enum hash change below, before
the final editor, import reuse, streaming digest and receiver reuse
changes. Windows 11 build 26300,
Core i9-12900K, 24 logical processors, rustc 1.100.1 x86_64-pc-windows-msvc,
Cargo default jobs. Use `kagari` with `stdlib,jit`, one driver thread,
standard providers and an uncontrolled OS file cache. Instrumentation
was off for timings. All stripped artifacts verified independently.

Use a fresh process and standard source session for each input, three
rounds in shuffled order. Measure `compile_source`, release export and
`to_bytes` together. File input, session setup and independent bytecode
load are outside this interval. Peak working set is the process high
water mark through encoding (Windows K32GetProcessMemoryInfo), including
setup. The four matched programs took 18.5–18.8 ms median for setup and
1.5–1.6 ms for load. The setup peak was about 15 MiB. Table entries give
median (min–max). KBC is compressed bytes. Count Compact words in the
root module's comparison, hash and formatting methods only.

| Input | Compile ms | Peak MiB | KBC bytes | Roots | Instances | Method words | Tuple sites |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| record manual | 107.74 (107.01–113.31) | 41.68 (41.53–41.88) | 25765 | 8 | 0 | 46 | 1 |
| record derived | 108.90 (106.60–126.46) | 41.82 (41.66–41.92) | 25729 | 8 | 0 | 46 | 1 |
| enum manual | 114.49 (110.92–119.78) | 41.70 (41.68–41.89) | 26317 | 8 | 0 | 123 | 2 |
| enum derived | 108.04 (106.64–112.38) | 41.95 (41.79–42.14) | 26273 | 8 | 0 | 109 | 2 |

The record is `Key { server: i32, id: i64 }`. The enum has two variants,
`Move` and `Stop`, each carrying `(i32, i64)`. Both programs import HashMap,
Hash and Debug. Manual methods use ordered short circuit comparisons,
nested matches, tuple hashes and interpolated member debug strings. For
cost parity the manual enum hash uses the emitted tag literals. This
comparison cannot check the tag encoding independently. The
[behavioral tests](../../crates/kagari/tests/compact_composition/language.rs)
exercise equality, callbacks, collisions and collection semantics.

### Symbolic enum tags

A 128-unit-variant probe varied the enum identifier from 8 to 4096 ASCII
bytes. Previously each variant serialized the entire applied owner and
its definition table and expanded the result to hex. Fingerprint the
canonical applied owner once per emitted hash body with the compiler's
existing BLAKE3 dependency and append the unique variant name. No slots,
source offsets or process identities enter the tag. Like other Hash
results, the output can collide and carries no persistent identity
guarantee.

| Protocols | Before, short → long KBC bytes | After, short → long KBC bytes | Long peak MiB before → after |
| --- | ---: | ---: | ---: |
| Hash | 8,845 → 16,105 | 8,528 → 8,583 | 44.0 → 39.7 |
| Hash and Debug | 31,795 → 41,390 | 31,099 → 33,671 | 48.5 → 43.8 |

These are single samples. Debug alone still grew from 23,915 to 26,524
bytes (41.7 to 43.1 MiB). Unit cases return ready-made literals containing
the full owner name. Splitting that prefix into a runtime join would add
work and allocation on every such call. Keep the literal path pending
evidence from workloads with long names. PartialEq alone changed from
8,325 to 8,380 bytes.

## Strongly typed AST replacement

5 November 2026. Measure the complete parse-and-drop lifecycle, not a
lexer microbenchmark. The Rowan control and the old harness are historical.

Production candidate: `8fdf19e6`, plus the field-only measurement calibration
recorded below. The Rowan control is production source from `e1b38ebb`, rebuilt
with exactly that same calibration; no control production source changed.
Apple M1 Max, 10 logical CPUs, 32 GiB RAM; macOS 26.6.2 arm64; rustc 1.99.1
`58cf8f9c35b355199727627d07ae34a4e2846d67`, LLVM 23.1.1; cargo 1.99.1
`5f94df478`. Both use workspace release, default features and Cargo parallelism,
one measurement thread, resident inputs and warmed allocator/code/data. No
compilation, tests or another benchmark overlap the accepted timed processes.
CPU frequency and affinity are not fixed; normal launch/QoS and ASLR apply.
`RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `CARGO_BUILD_JOBS` and `RUSTC_WRAPPER`
are unset. Allocation counting is inactive during timing.

Seven fresh baseline/candidate process pairs alternate execution order. Each
stage has three warmup batches and eleven measured batches. Times are batch
means, then process medians; C/B is the median of seven paired ratios. This is
not individual-operation p99. Lifecycle calibration targets 20 ms with a one-call
probe and at most 100,000 iterations. Field calibration targets 100 ms with a
1,000-read untimed probe and at most 10,000,000 iterations.

The first field comparison failed its 10% noise gate: the old cap gave
only 1.7 ms of small reads. Recalibrate both sides as above; the failed
first attempt is not part of the accepted comparison.

Candidate and recalibrated control image SHA-256 prefixes were
`2293257aec7c` and `7b4a49f5788e`. The migration-specific tooling is
frozen at `3c8dedff`, not a third measured image. Reconstruct in isolated
historical checkouts, retaining the control corpus path compiled into the
binary. The [current recipes](../../crates/kagari-hir/benches/ast_baseline/workloads.rs)
are a workload reference, not a replacement for the frozen harness. Normalize corpus fixtures to LF. Match
source hashes, lexical counts, diagnostics, function counts and field
checksums. Exclude source and line-index setup and correctness walks.

| Workload | Files | UTF-8 bytes | BLAKE3 |
| --- | ---: | ---: | --- |
| small | 1 | 77 | `669549a370d6e209ba0dbb72e6b51eceede737246d3ff85d7a5db37594492bd1` |
| medium | 1 | 20114 | `af7413102e1b5c17c7d52864469f82a618c6f77474d5370dde8ec429f3b69a01` |
| large | 1 | 326570 | `c1ae1c000158fbd75daf74df8bbd22ec53527661d49214070c83a3f1ae7e22e4` |
| trivia | 1 | 34450 | `d851a4cfeebc30d42f18a178c127713ff0bf69b01bdaa5004dd890f1860a5055` |
| syntax_corpus | 12 | 9268 | `44aeb6877a0b8c35b926f449e61dfcfd7e7420e4b47f7952b95cb138d83035aa` |
| recovery | 1 | 2038 | `f1667a1b1211e31b3d5f8f2c888c61acf360c2cf0d3df6a0cfeb91123dd0060e` |
| limits | 1 | 352 | `9feb535f2264a812ffa02fd8a427c128cc6d26f146b8d5bdd91675388ce50b1d` |
| declarations | 1 | 8338 | `9d58d0c4a6e74b24af28be51b7f8418d3a42f713ba78f70c8f9dc8de47cff10c` |
| inline_retention (memory only) | 1 | 17558 | `3125435cdfe3c659afecef0da93e5dbe944d66a9da28e3da9026bb7c5d49b2fb` |

`parse_drop` includes lexing, fresh parsing and final destruction. Split
construction/drop has extra timer reads and is diagnostic. `field_read` repeats
lhs/operator/rhs, callee/arguments and condition/then/else reads of preselected
nodes; discovery is excluded, so this is not complete AST traversal.
`parse_hir_drop` calls public `lower_module`: parse, structural root-module HIR,
SourceMap and teardown. It excludes name/type checking, full inline-child/package
preparation and executable lowering. Do not subtract independent lexer/parse
rows to invent parser-only or HIR-only timings.

Times are microseconds per complete workload (the corpus row contains 12 files).
Ranges are candidate process-median minimum/maximum. Spreads are baseline/candidate
process range divided by their respective medians. The four primary parse rows each
require C/B <= 0.80; all other parse rows require <= 1.05.

| Row | Baseline µs | Candidate µs | Candidate range µs | Paired C/B | Candidate MiB/s | Spread B/C |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| small | 6.249 | 3.044 | 3.017–3.160 | 0.4891 | 24.13 | 3.2% / 4.7% |
| medium | 842.858 | 603.399 | 601.671–609.217 | 0.7157 | 31.79 | 0.6% / 1.3% |
| large | 14094.312 | 10005.917 | 9999.917–10032.666 | 0.7105 | 31.13 | 3.3% / 0.3% |
| trivia | 890.822 | 665.634 | 664.582–670.006 | 0.7487 | 49.36 | 1.5% / 0.8% |
| syntax_corpus | 382.119 | 225.605 | 225.019–226.235 | 0.5903 | 39.18 | 4.0% / 0.5% |
| recovery | 84.363 | 60.396 | 59.996–60.782 | 0.7147 | 32.18 | 3.9% / 1.3% |
| limits | 15.873 | 7.368 | 7.361–7.384 | 0.4643 | 45.56 | 0.8% / 0.3% |
| declarations | 265.998 | 216.976 | 216.714–217.202 | 0.8166 | 36.65 | 1.0% / 0.2% |

The large parse-to-HIR ratio was 0.3818. The separate lexer ratio was
1.0008. The latter cannot explain the lifecycle gain. In a separate
requested-byte run, large peak fell 12,207,968 → 7,499,845 B and parsed
retention 5,310,576 → 4,781,128 B, **but** requests rose 98,415 → 135,201
and declarations retained 87,440 → 90,203 B. A live inline owner held
152,111 B even after dropping parse handles. Distinguish owner lifetime,
allocation frequency and peak.

The first owned layout exceeded several retained budgets despite lower peaks.
Measured costs came from absent large optional payloads, retained vector headers
and redundant lexical extent entries. The integrated model isolates rare clauses,
uses immutable lists and compact source sites, and stores source-length-proven
16/32-bit starts plus sparse trivia split exceptions. This retains source identity,
recovered roles and module lifetimes without a custom allocator, node cache or
interned graph. It does not infer the proportion of CPU time saved by each change.

**Why not a file-wide arena?** The separate Windows study starting at
`1d8d00d4` used the same large input on an i7-10700F, Windows 10 19045,
Rust 1.99.1 MSVC, default release features and jobs, one warm worker.
Seven fresh processes rotated modes over three warmups and eleven 20 ms
batches. Record sizes, alignment, reallocations and frees through final
drop, marking live blocks at parse return. System replay matched counts,
peak and retention and released to zero. A bump allocator that ignored
individual frees and copied resized buffers retained 33,550,624 B instead
of 4,781,128 B, about 4.5× the **peak** of 7,499,837 B. Of 135,201 requests,
53,251 blocks had already been freed by parse return. Faster event replay
omitted grammar and destructor work; it cannot predict parser speed.

For 64 depth-seven binary trees (8,128 binary nodes), typed Vec IDs cut
node width from 56 to 36 B at equal ordered checksum. Append-only storage
also retained discarded recovery branches. This removed prototype did not
test a complete AST or prove lifetime safety for shared snapshots.

### Coarse syntax cancellation

The first change after `18b1df0c` polled at sequence boundaries and long
scans rather than on ordinary token queries. Windows 10 build 19045,
i7-10700F, 16 logical CPUs, Rust 1.99.1 MSVC, release defaults, default
jobs, one thread, warm resident inputs. The important negative control
is observation versus **return**, not simply counting fewer polls.

In seven fresh alternating pairs (three warmups, eleven samples) the
medium parse/drop ratio was 1.0215, with baseline/candidate spreads of
8.5%/16.2%. Split construction was 1.0596 (15.0%/44.0%). Fewer polls
did not establish a speed gain. Count allocations separately.

A temporary release-test probe extends the deterministic private test hook with
timestamps, requests cancellation just after a successful production check, and
records the next observing check and the outer return. It uses three warmups and
30 measured repetitions per prepared source in one process. The ordinary benchmark
contains no probe. Temporary timestamp instrumentation is removed; deterministic
correctness hooks remain test-only.

Recipes: an 8 MiB ASCII block comment, cancellation after byte 4096; an array with
131,072 `1,` entries in `fn f() { val xs = [...]; }`, requested after grammar
checkpoint 16 or 65,536 (physical record 43 or 131,083); and an attribute
argument list on `fn f() {}` with 131,072 `1,` entries, requested after lookahead record
1024. All requests follow real scanning/parsing work and all returns are cancelled.

| Input / request point | Observation median / p95 / max µs | Return median / p95 / max µs |
| --- | ---: | ---: |
| Long comment | 5.5 / 6.3 / 6.3 | 5.5 / 6.3 / 6.4 |
| Array, early | 0.2 / 0.5 / 1.0 | 114.95 / 157.3 / 203.2 |
| Array, later | 1.1 / 1.7 / 3.6 | 763.15 / 955.9 / 1170.6 |
| Attribute lookahead | 1.7 / 2.8 / 2.9 | 127.6 / 173.9 / 174.3 |

The nearest-rank p95 includes every measured sample. Late-array return is dominated
by scope completion and destruction after observation, rather than the interval
between checks. These are selected same-thread request points, not a distribution
of arbitrary cross-thread requests or an OS-scheduling bound. Test-hook/timestamp
overhead is included. There is no matched old-version response measurement, so no
response improvement or regression follows.

## HIR candidate filtering

6 November 2026. `188ac472` (HA3) → `491f7057` (HA4).

Apple M1 Max, 10 logical CPUs, 32 GiB, macOS 26.6.2 (25G83);
Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), aarch64-apple-darwin. Both revisions use
the workspace release profile, default target/build parallelism and compiler's
default source feature. Measurement drivers are single-threaded. Native providers
from `kagari_stdlib::catalog::shared()` are initialized before timing. Compilation
of Rust, correctness tests and other local builds finish before measurements.
No CPU affinity or frequency control is applied.

Create `profile.kgr` in a fresh `SourceDatabase`. Generate 96 public functions,
substituting `i = 0..96` into the name:

```text
pub fn f{i}(x: i32) -> i32 {
    val a = x + 0; val b = a + 1; val c = b + 2;
    val d = c + 3; val e = d + 4; val f = e + 5; f
}
```

The generic variant prepends the declarations below and replaces every function's
tail with `read(Boxed { n: f })`:

```text
trait Read { fn read(self) -> i32; }
struct Boxed { val n: i32 }
impl Read for Boxed { fn read(self) -> i32 { self.n } }
fn read<T: Read>(x: T) -> i32 { x.read() }
```

Start each sample in a fresh analysis database, install the same providers,
request declarations then signatures then a snapshot, retaining the caches.
Use seven alternating pairs. Run two samples per fresh process,
discarding the first as warmup. Time body checking in the first snapshot
separately from MIR and later unchanged and edited snapshots. Count work
and retained allocations separately from ordinary timing. Require empty
diagnostics, one rechecked body after the edit, 95/97 reused bodies and
1,824/2,117 root expression nodes (plain/generic). Provider analysis is
included; this is not the cost of 96 user functions alone.

The migration does not remove repeated trait-search preparation. Observational
counters from declarations through the first snapshot record 7,417,649 matcher
calls for plain and 7,986,353 for generic. Of those, 5,857,566 (78.97%) and
6,411,006 (80.27%) have a mismatching root trait identity or argument arity.
Previously all four type inputs were cloned/canonicalized before the matcher
rejected those headers. Canonicalization preserves both root identity and arity.

The single experiment moves only that rejection ahead of canonicalization, after
`SearchBudget::check_candidate`. The fixed catalog still owns candidates; no index,
cache, new identity or lifetime is introduced. Candidate order, exact work limits,
cancellation, generic/blanket matching, associated outputs and ambiguity detection
retain their existing owners. Rust 1.85.1's
[trait-indexed candidate search](https://github.com/rust-lang/rust/blob/4eb161250e340c8f48f66e2b929ef4a5bed7c181/compiler/rustc_middle/src/ty/trait_def.rs)
first selects a trait and conservatively filters receiver shapes while retaining
blanket impls. This experiment borrows only impossible-candidate rejection, not
rustc's indexing/query machinery or its different resource policy.

The first snapshot/body median dropped 4,058.279 → 1,095.996 ms plain
and 4,260.632 → 1,121.256 ms generic. Both beat the predeclared 10%
reduction in every pair. Allocation requests fell 70.53% and 71.54%,
but retained bytes changed by at most 0.07%. This is transient preparation,
not a claim about arbitrary edits or current [catalog indexing](scale/source-analysis.md#trait-search).

## Program-owned instance scheduling

26 October 2026. Count regeneration rather than assuming that all demand
must be rediscovered after a new generic call appears.

Baseline `71e72b02be2b5113a0785207a28f00aaa8f4c628` retains whole-module demand
rebuild rounds; candidate `8244d7f7081f73a236e90945e1c348ba63d066cc` retains module
products and scans newly generated bodies. Both trees were clean during the paired
measurement. The [maintained harness](../../crates/kagari-compiler/src/tests/source_programs/worklist.rs)
uses the same source construction, history helpers, sizes and measurement loop:
13 workloads, three repetitions each, 39 samples per revision. Tiny returns a
constant; chains of 2/4/8 imported generic identity functions forward one value;
fan-outs of 2/4/8 branches converge on one generic identity leaf. Retained variants
replace root calls with `0`, preserve imports and supply the original publication
demands. The checked context contributes 38 library modules.

Apple M1 Max, arm64, 32 GiB RAM, macOS 26.6.2 (`25G83`); rustc 1.99.1
(`58cf8f9c3`, LLVM 23.1.1). Workspace test profile (optimization level 1 plus debug
information), default source feature, default Cargo parallelism and target directory,
one test thread, default MIR options with optimization disabled. Each sample has
fresh source/checking/lowering state, with no compiler-output cache. Source checking
is timed separately; lowering excludes history preparation, encoding and Rust
compilation. Test-only event counters are enabled on both revisions.

Baseline build/run preceded candidate build/run, serially, in separate fresh
processes. OS caches were not flushed, and there was no randomized ordering,
warmup policy, thermal isolation or external-process isolation. The cold baseline
Rust build (3m46s) and cached candidate build (0.04s) are excluded from the results.
No script execution was measured.

Times are median milliseconds, baseline -> candidate. Initialization and generation
counts are per measured lowering call, not history preparation. Candidate
verification/pass counts, instructions and encoded MIR sizes were unchanged.

| Workload | Retained | Checking ms | Lowering ms | Module initializations | Body generations | Verification / passes | Instructions | MIR bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Tiny | No | 737.972 -> 441.807 | 708.277 -> 277.983 | 78 -> 39 | 2 -> 1 | 1 / 2 | 2 | 707124 |
| Chain 8 | No | 539.428 -> 472.049 | 1575.359 -> 281.243 | 423 -> 47 | 45 -> 9 | 1 / 9 | 26 | 740684 |
| Chain 8 | Yes | 512.099 -> 471.717 | 683.674 -> 354.936 | 141 -> 47 | 11 -> 9 | 2 / 3 | 25 | 740297 |
| Fan-out 8 | No | 557.357 -> 532.938 | 583.771 -> 284.134 | 144 -> 48 | 20 -> 10 | 1 / 3 | 50 | 751599 |
| Fan-out 8 | Yes | 498.440 -> 477.927 | 648.565 -> 355.829 | 144 -> 48 | 12 -> 10 | 2 / 3 | 28 | 744779 |

Counts establish elimination of module/body regeneration for these bounded shapes.
Checking times also changed substantially although that workload was identical;
this ordered pair therefore does not establish a precise speedup ratio. There is
no runtime-speed, universal complexity, startup-goal or release-profile claim.

## Mixed package scaling and import resolution

Windows 11 x64 26300, i9-12900K, 24 logical CPUs, 64 GiB, Rust 1.100.1
MSVC release default jobs plus `source,stdlib,jit`. At `ab8c95cd3` the
494,852-line instrumented import solve spent 10.24 of 10.71 s enumerating
strong bindings for single-target visibility. The original supplied
end-to-end report lacked environment and samples; it is not a baseline.

For the solver-local index compare `759e4e480` with `76167f898`. Generate
[the six archetypes](../../scripts/mega_scale.py) once, seed 1234567, at
97,490, 247,708 and 494,852 lines. Keep physical paths and inputs fixed,
ascending then descending sizes, fresh processes, no cache flush. Independently
compare every indexed decision against the old scan of the same draft:
16,942 matched. Separately check empty, restricted and mixed visibility. Check cancellation during indexing. Disable the scan and time
fresh then unchanged snapshots with counters. Component times in ms are
from replay, one diagnostic observation per size.

| Size | Decisions | Fresh solve | Replay solve | Build index | All visibility queries | Module keys visited | Path dependencies |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100k | 2,489 | 32.5 | 31.4 | 0.62 | 0.20 | 755,688 | 3.79 |
| 250k | 5,074 | 81.3 | 89.5 | 2.09 | 0.63 | 3,370,528 | 19.88 |
| 500k | 9,379 | 196.8 | 196.8 | 4.71 | 1.25 | 11,860,408 | 69.67 |

At 500k the unchanged replay spent 239.7 ms building the graph, including
196.8 ms in the solver. It still visited 1,354 modules including retries,
changed 1,256 entries and counted 69,580 units of candidate work. Prefix
lookups could address part of that cost. They cannot remove the rest of
the graph construction or package discovery. This replay is a diagnostic
control, separate from the end-to-end edited workloads.
