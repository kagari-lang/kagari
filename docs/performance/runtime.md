# Runtime: separate entry, contention and retention

[Evidence index](../performance-baseline.md) · [Publication contract](../architecture/runtime/reload.md) · [Scale release protocol](scale/runtime-memory.md#revision-lifetimes)

## Fixed and live actor entry on Windows

A temporary control at `77ba8b320` changed only the initial
[`Vm::dedicated` scratch field](../../crates/kagari-runtime/src/vm.rs)
on two of four actors before first entry. Compile once per backend,
bind once, create two fixed actors, convert the same program, then
create two live actors. In each pair assign one boxed scratch buffer
and one [thread-local loan](../../crates/kagari-runtime/src/vm/scratch.rs).
This compares current entry paths independently of scratch ownership.
It does not benchmark a hypothetical rewritten exclusive program.

Median nanoseconds per prebound synchronous Rust call, including conversion
and return. The SDK exposes fixed with owned scratch versus live with
pooled scratch.

| Backend and body | Fixed, owned | Fixed, pooled | Live, owned | Live, pooled |
| --- | ---: | ---: | ---: | ---: |
| Interpreter, add one | 73.70 | 77.79 | 73.49 | 77.61 |
| JIT, add one | 120.35 | 124.49 | 118.72 | 125.64 |
| Interpreter, sum 1,000 terms | 4,090.19 | 4,125.04 | 4,093.65 | 4,099.01 |
| JIT, sum 1,000 terms | 374.58 | 378.06 | 371.09 | 380.14 |

Compute paired differences within each round before aggregation.
On the add call, live minus fixed with the same scratch was −0.07 / +0.14 ns
with owned scratch and +0.25 / −0.05 ns with pooled scratch (interpreter /
JIT). All four comparisons changed sign across processes. There is no
stable measured gain from avoiding the version check here. For live actors,
pooling added 4.36 / 4.84 ns on this short call, positive in all ten
processes. The two exposed paths differed by 6.28% / 3.49% for add and 0.30% /
1.49% for the loop. The loop deltas changed sign. No general speedup claim.

- Windows 11 build 26300, i9-12900K (16 cores, 24 logical), rustc 1.101.0
  (4fe83d837), x86_64 MSVC, LLVM 23.1.8. Workspace release with fat LTO,
  default Cargo parallelism, SDK defaults plus `stdlib,jit`, system allocator,
  no disk compilation cache. A single worker pinned to logical CPU 4.
  Use the interpreter and `with_jit(JitMode::Eager)` separately.
- Generate `add(n: i32) = n + 1` and a while-loop summing i32 values
  from zero up to an exclusive bound. Verify all four routes with backend
  counts over 100 calls, then turn observation off. For the columns A to D
  above rotate ABDC, BCAD, CDBA, DACB. Discard four full warmup rounds,
  then take 12 rounds in each of ten sequential processes. Report the
  median of process medians. Each sample checks the sum of returned results
  from 160,000 calls with 41, or 2,000 interpreter / 32,000 JIT calls
  with 1,000. Inputs use `black_box`.
- Outside timing, check each actor's counter starts at one. After all
  timed calls, reload add to return `n + 2`. Fixed and live actors
  returned 42 and 43 respectively and all counters advanced to two.
  Median source compilation including link took 88.35 / 87.26 ms.
  The one-function reload took 0.87 / 1.10 ms before actor adoption.
  No concurrent writers, first-adoption timing, async throughput, AOT,
  other platforms or real application latency were measured.

Two independent memory costs matter.

1. **Per actor.** With the same release interpreter and a live installation,
   reserve a vector for 8,192 actors before sampling, create them and call
   `sum(32)` once per actor. Compare baseline-adjusted Windows private
   commit and working set in five alternating pairs of fresh processes.
   Owned scratch added 1.59 MiB of private commit and 1.52 MiB of working
   set across the warmed actors. These are process deltas affected by heap
   reuse. Larger stacks may retain more. Keep the live default pooled and
   the fixed path dedicated. Task drives already borrow scratch. Do not
   add a tuning switch without an application-level need.
2. **Per installation.** A live actor keeps the publication and
   [reload indexes](../../crates/kagari-runtime/src/code.rs) alive after the
   host drops `Program`. A fixed actor holds its image alone. In a separate
   dev-profile probe (optimization level 1, same machine, SDK features
   and interpreter, one unpinned thread), export in-memory source with N
   public `f_i(x: i32) = x + i` functions once. Load the same bytes afresh,
   bind `f0`, drop the program, call once and keep only the actor and
   binding. Count live allocation requests above the pre-load baseline
   using a forwarding system allocator. After one warmup pair and five
   alternating pairs, median live-minus-fixed retention was 4.8 KiB at
   N=1, 86.4 KiB at 256 and 655.7 KiB at 2,048. At 2,048 the median
   temporary peak during load was about 4.19 MiB in both paths. This
   includes all measured allocation differences, not RSS or an index size
   formula. The retained indexes are shared by sibling actors. A host
   keeping the update handle already retains them.

The unified SDK cutover repeated the two exposed paths with
`fixed_actor()` and `actor()` on one program, no scratch override, five
processes in the same release environment and fixed/live, live/fixed,
live/fixed, fixed/live order. All ten publication and counter checks
passed. Median fixed/live call costs in ns were 71.52/75.91 for interpreted
add, 116.93/119.90 for JIT add, 4,117.15/4,112.57 for the interpreted loop
and 373.71/377.61 for the JIT loop. Compile plus link took 85.15/80.80 ms
and source reload 0.86/1.11 ms (interpreter/JIT). The dev retention
control with derive also enabled measured 4.8, 86.0 and 656.3 KiB
extra live retention after the call. These checks confirm the ownership
tradeoff without establishing a speedup between builds.

## Rust SDK call and installation costs

The December 14, 2026 Windows comparison used an Intel Core i7-10700F
(16 logical processors), rustc 1.100.1 MSVC, Cargo dev with opt-level 1,
default build parallelism, a single synchronous interpreter actor and no
JIT. The comparison uses independent path consumers with default features
disabled, `source` enabled, and `cancellation` either off or on. The new
consumer also enables `derive` for the record sample. The baseline at
`5af16022f` includes only the limits rename. It calls Runtime directly.
The new consumer uses the [SDK surface](../spec/embedding-api.md) and the
same Runtime call path as a direct user.

Each process warmed each operation once. Record median elapsed time per
operation over five batches, then the median of three process runs per
configuration, alternating checkout order. Black-box inputs and results.
Count Rust allocation requests through a System allocator wrapper with a
relaxed atomic counter. These timings include that bookkeeping. They do
not measure retained memory, GC heap bytes or a production release build.
The [add fixture](../../crates/kagari/tests/fixtures/sdk/add.kgr) used the same
source name and defaults in both builds. Bind once for repeated calls.

| Warm operation | Batch | Before off | SDK off | Before on | SDK on |
| --- | ---: | ---: | ---: | ---: | ---: |
| Install Core providers and source profile | 3 | 3.52 ms | 3.54 ms | 3.59 ms | 3.51 ms |
| Fresh session, check, prepare and link | 3 | 53.02 ms | 50.62 ms | 51.71 ms | 51.82 ms |
| Verify and link stripped KBC | 50 | 145 µs | 145 µs | 146 µs | 146 µs |
| Bind typed add | 20,000 | 190 ns | 192 ns | 186 ns | 192 ns |
| Typed call with reused token | 200,000 | 150 ns | 153 ns | 150 ns | 154 ns |
| Typed call with fresh scope | 200,000 | 215 ns | 154 ns | 216 ns | 155 ns |
| Dynamic call with fresh scope | 200,000 | unavailable | 204 ns | unavailable | 204 ns |

The old fresh-scope row constructs a token for each invocation. The SDK
uses `call` or `call_dynamic`. The reused-token row uses the original
three-argument `call` or the measured SDK `call_with_cancel`. Scalar inputs were
`(3i32, 4i32)` or the corresponding borrowed `Value` slice. The warm
binding and repeated scalar paths averaged zero allocator requests except
for one per old fresh token. The first implementation also allocated once
per default call and twice more for dynamic argument vectors.

The fresh-scope improvement reflects different token construction, not a
faster script body. Compare the repeated binding first. Do not price every
host callback from a two-scalar call.

## Shared actor publication

The [publication probe](../../benchmarks/examples/runtime_storage/publication.rs)
compares `83bd4c89f`'s locked entry with two builds using the same epoch fast
path and the same workload. In the `RwLock` build, `committed`, `bind_export`
and adoption capture take shared read guards. Publication, registration,
adoption commit and retirement take exclusive write guards. There is no lock
upgrade and no other intentional change from the atomic epoch `Mutex` build.
The comparison variant is not a runtime feature.

Windows 11 x64 10.0.26300, i9-12900K (16 cores, 24 logical processors), rustc
1.100.0 (`0ef1bc386`, `x86_64-pc-windows-msvc`, LLVM 23.1.5), ordinary workspace
release profile with default build parallelism and a warmed executable run.
Timings exclude Cargo, compilation and linking, candidate preparation and
actor startup. Only the Compact interpreter runs. Worker threads use the OS
scheduler without affinity overrides. One shared program is exercised by
1,024 actors on eight workers and 4,096 on sixteen. For each population run
fresh processes in all six orders of the three binaries. Each process discards
two warmups and samples seven 128-tick sweeps, seven code-only publications,
and seven static additions. Do not combine setups across variants in one process.

The post-publication wave is released after publishing, intentionally making
many actors enter on the old epoch together. Its end-to-end elapsed time ends
when all actors finish their first tick. Per-call p99 measures `Runtime::call`
on each worker and excludes the worker's wait to start. Publisher work occurs
while the workers are idle and includes drop work outside the lock. This tests
adoption contention, not publisher latency during an actively running game tick,
or game-loop latency with network traffic and real player logic.

Each row below takes the median of six fresh-process medians. Steady throughput
divides the calls in one sweep by that aggregate elapsed time. Reload p99 is
computed per wave before that aggregation, not pooled across processes.

| Actors / workers | Publication variant | Steady, M calls/s | Code-only wave, ms | Code-only p99, µs | New-static wave, ms | New-static p99, µs |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 1,024 / 8 | Old locked entry | 3.88 | 0.735 | 19.8 | 0.800 | 24.3 |
| 1,024 / 8 | Epoch + `Mutex` | 30.60 | 0.654 | 17.8 | 0.794 | 20.3 |
| 1,024 / 8 | Epoch + `RwLock` | 34.16 | 0.652 | 19.0 | 0.840 | 19.7 |
| 4,096 / 16 | Old locked entry | 3.27 | 2.294 | 66.0 | 2.916 | 79.4 |
| 4,096 / 16 | Epoch + `Mutex` | 46.57 | 2.283 | 63.3 | 2.723 | 74.3 |
| 4,096 / 16 | Epoch + `RwLock` | 46.10 | 2.623 | 61.1 | 2.985 | 65.9 |

At 4,096 actors the retained fast path changes the steady median sweep from
160.49 ms to 11.26 ms (14.3× throughput for this short tick). The six process
medians span 130.44–164.38 ms for the old path, 11.00–16.43 ms for epoch +
`Mutex`, and 10.94–12.21 ms for epoch + `RwLock`. The two epoch variants use
neither lock in the measured steady route. The steady difference at 1,024
actors is therefore not evidence of a reader-lock benefit.

At 4,096 actors `Mutex` wins the entire post-publish wave in all six paired
process comparisons for both reload cases. `RwLock` does have a lower
individual-call median p99 in both cases, but a higher median call latency
(4.65 vs 1.85 µs code-only, 6.05 vs 3.40 µs new-static), and the p99 ranges
overlap (`Mutex` 58.6–77.9 vs `RwLock` 55.4–99.5 µs code-only, 67.7–76.0
vs 58.2–84.4 µs new-static). The 1,024-actor reload comparisons are mixed.
Keep the `Mutex` for the shorter whole-population tick here. A game using a
different scheduler or OS, or optimizing individual p99 instead of a shared
tick, should compare the cold path in that environment before switching locks.

## Incremental reload and tiered startup

Windows 11 26300 i9-12900K 64 GB, Rust 1.100.1 MSVC, default release jobs
and features plus `jit-entry-counts`, warm Cargo and filesystem. H0
`688ad383c` (production `f1819d554`), H7 `56135f889`, candidate `7292f8ca9`.
Use independent core ModuleTree exports: a flat 100,007-line, 100,008-body
file and a 21-file million-line, **2,003-body** tree. The latter is not
the mixed step 20 workload. Check actual entries. Do not count an
interpreted first call as tiered machine execution.

### Precompiled startup

The [input generator](../../scripts/hot_startup.py) produced 5,292,267 B
and 8,733,322 B KAPPs. Check the flushed 42 result before recording
startup; `low()` must return 20. Use the same two prebuilt images on all
three binaries. Warmup and steady calls are separate from first result.

Each row has 12 fresh-process blocks with warm files after one warmup
per binary. Rotate the first binary and reverse successive rotations.
Report medians and the median of within-block candidate/reference ratios
with observed range and a 5,000-resample percentile interval (seed 71).
Do not divide the displayed medians to reconstruct the paired statistic.
Use H0 for launch, link and single actor. Use H7 for four actors and
memory. Time 100,000 prebound calls per actor after 128 warmups. Four
actors report the mean time per call across threads. Check values and
aggregate JIT entry counts in each worker. The counts cannot distinguish
wrapper and callee entries. A separate gate delayed compilation until
after the first interpreted result.

Launch includes process creation, file read, verification, linking,
conversion to shared, actor construction and the first result marker.
Link includes conversion to shared. Gate launch, the five single-actor
rows and all four-actor rows on a paired median at most 1.05.
Check the 1M VM link separately against about 32 ms on this host.
Peak memory is the median of OS process high-water marks, including
warmup and steady calls. No memory ratio target applies.

| Startup, ms | H0 | H7 | Candidate | Ratio (range) | Bootstrap 95% |
| --- | ---: | ---: | ---: | --- | --- |
| 100k VM launch | 395.10 | 449.87 | 396.89 | 1.005 (0.949–1.049) | 0.994–1.023 |
| 100k tiered launch | 478.54 | 536.74 | 474.94 | 0.992 (0.956–1.057) | 0.975–1.017 |
| 1M VM launch | 173.46 | 195.31 | 176.35 | 1.021 (0.935–1.037) | 1.010–1.029 |
| 1M VM link | 27.86 | 47.20 | 30.71 | 1.100 (1.026–1.152) | 1.055–1.120 |
| 1M tiered launch | 297.24 | 297.65 | 286.56 | 0.976 (0.942–1.011) | 0.959–0.989 |

The 1M VM link met its separate approximate 32 ms goal but did **not**
return to H0 cost. Do not apply the launch gate to that isolated span.

### HR7 paired acceptance

For H7 vs candidate, use 12 fresh alternating pairs at fixed paths. Edit
the entire 100k document, replace one slot from independent bytes, or edit
a template with 100 installed applications. Check the original handle after
each publication. Time binary preparation through publication excluding
predecessor copy. Take per-process medians before pairing, report first
call separately. Bootstrap percentile intervals, 5,000 resamples, seed 71.
The two 100k edit medians had a 1.00 ceiling.

| Edit or first call | Pairs | H7 | Candidate | Ratio (range) | Bootstrap 95% |
| --- | ---: | ---: | ---: | --- | --- |
| 100k source, ms | 12 | 1243.38 | 1212.53 | 0.974 (0.931–0.991) | 0.957–0.983 |
| 100k source first, µs | 12 | 35.35 | 22.07 | 0.697 (0.470–2.014) | 0.563–1.056 |
| 100k one slot, µs | 12 | 8.70 | 8.60 | 0.989 (0.895–1.000) | 0.977–0.989 |
| 100k one slot first, µs | 12 | 1.50 | 1.30 | 0.867 (0.750–0.929) | 0.862–0.929 |
| 100 applications, ms | 12 | 10.14 | 9.97 | 0.958 (0.906–1.063) | 0.926–1.014 |
| 100 applications first, µs | 12 | 36.60 | 32.23 | 0.891 (0.822–1.178) | 0.857–0.942 |

In a separate control, verify and link scale-100000/before.kbc in the
core VM. Time conversion to shared, bind `high` and check 22. Time the
first independent `after.patch` including base acquisition and predecessor
copying, then publish and check 23 on that handle. Sum preparation,
publication and first call within each process. Timers are in µs. The first 12
pairs gave a total ratio of 1.036 (95% interval 0.969–1.114). Add
36 pairs to resolve the uncertainty. Keep both batches, alternating
order after one warmup per build per batch.

| First update, µs | Pairs | H7 | Candidate | Ratio (range) | Bootstrap 95% |
| --- | ---: | ---: | ---: | --- | --- |
| Convert | 48 | 0.90 | 1.10 | 1.254 (0.500–6.250) | 1.077–1.429 |
| Prepare | 48 | 104.70 | 108.10 | 1.055 (0.864–2.220) | 1.022–1.085 |
| Publish | 48 | 2.30 | 2.90 | 1.333 (0.093–4.882) | 0.784–1.474 |
| Call | 48 | 10.80 | 7.50 | 0.687 (0.392–1.602) | 0.667–0.720 |
| Total excluding conversion | 48 | 121.75 | 118.70 | 1.012 (0.803–2.085) | 0.963–1.052 |

The interval for the total spans parity. Faster calls did not establish
faster total updates. Keep acquiring and copying the predecessor in the
independent first-update control; omission changes the question.

### Ten thousand corrections

Use the 100k program, independent patches and one actor. This controls
repeated replacement of one slot, not [rotating multi-actor updates](scale/runtime-memory.md#revision-lifetimes).

The initial program includes the async task. Each independent 142-byte
patch changes the same slot between 22 and 23. Check every result and
call through the saved closure when present. Resume the parked task with
7 and check its pre-park 22 plus the reply plus the latest result. H0 used
three complete successors, with VM working sets peaking at 533901312,
619802624, 619786240 and 619687936 bytes respectively. Only H7 ran all
10,000 corrections for each owner set. Times below are nearest-rank
p50/p95/p99/max in µs. Peaks include the initial load.

| H7 mode and owners | Verify and link | Publish | First call | Peak bytes |
| --- | --- | --- | --- | ---: |
| VM none | 8.1/13.5/15.2/130.7 | 0.2/0.2/0.3/24.8 | 1.5/2.3/2.4/26.6 | 251977728 |
| VM closure | 8.1/13.2/17.1/112.1 | 0.2/0.3/0.3/9.4 | 1.5/1.9/2.2/24.3 | 251863040 |
| VM Future | 8.2/11.3/19.8/120.5 | 0.2/0.2/0.3/10.9 | 1.5/1.9/2.6/19.4 | 251944960 |
| VM both | 8.2/11.2/16.7/106.5 | 0.2/0.2/0.3/20.1 | 1.5/1.9/2.4/31.6 | 251740160 |
| Tiered both | 10.7/13.8/20.4/119.5 | 1.5/1.7/2.4/33.6 | 2.8/3.2/4.4/104.5 | 364056576 |

Tiered native warmup took 1.857 ms initially. A native transfer was
observed in 1.5 µs after the last edit. This can be the surviving caller.
It does not establish native recompilation of every replacement. H0
took 66.675 ms at first and 62.723 ms after the third publication.

In a separate VM allocator run every correction supplied one body, wrote
one page and retained 100,014 ordinary slots. Live requested bytes were
constant at observations 1, 2, 3 and each multiple of 1000 within each
process. Subsequent corrections requested 14,074 bytes each on average.
Sample the same Ready static even without a saved closure. Distinct
processes can differ in map allocation, so compare within a row.

| Owners | Before first edit | At 10k | After resume | After actor drop | After program drop |
| --- | ---: | ---: | ---: | ---: | ---: |
| None | 127684888 | 127685528 | 127685528 | 127685432 | 1276977 |
| Closure | 127716911 | 127717551 | 127717551 | 127713083 | 1276900 |
| Future | 127722694 | 127723334 | 127722658 | 127712186 | 1276819 |
| Both | 127708376 | 127709016 | 127708340 | 127697720 | 1276689 |

With both owners H0 still had 283,441,489 live bytes after three changes,
283,440,813 after resume, 207,409,347 after actor drop and 11,861,508
after program drop. Final totals include input buffers. H7 does not
retain a complete previous image for the parked computation. The
[GC and late-batch tests](../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs)
also check weak ownership and safe tag reuse. The [worker test](../../crates/kagari-runtime/src/compact/jit/tier/tests.rs)
fills a 1028-byte logical text budget with 257 independent four-byte
test entries. Retiring one removes it from the new snapshot. Its four
bytes still block new work after the old view drops while a single
escaped owner remains. Releasing that owner permits the next batch.
This isolates retirement from allocator residency and executable page
mapping. Logical worker limits exclude mandatory eager code, obsolete
directory pages still pinned by actors and allocator overhead.

## Reload recovery

Windows x64, i9-12900K (24 logical CPUs), Rust 1.101.0 MSVC
(4fe83d837, LLVM 23.1.8). Workspace Release, default Cargo parallelism
and caches, fresh processes, warm filesystem, checked arithmetic,
default GC. Compare the design baseline `93ff9fa31` with the new cache.
Use the [reload drivers](../../benchmarks/README.md#jit-isolation-controls)
with default benchmark features and cancellation off. Four alternating
pairs, reverse JIT order on even runs. Take each process median before
pairing. Timers exclude load and compilation.

| Warm measurement | Base ns | New ns | Paired new/base (range) |
| --- | ---: | ---: | --- |
| VM current, fresh | 60.76 | 58.92 | 0.968 (0.962–0.983) |
| VM current, old live | 61.12 | 59.54 | 0.958 (0.926–1.047) |
| VM retained after edit | 75.62 | 73.71 | 0.965 (0.919–1.012) |
| JIT fixed loop | 1439 | 1411 | 0.991 (0.974–1.008) |
| JIT live loop | 1435 | 1416 | 0.990 (0.904–1.001) |
| JIT repeated edits | 2073 | 2064 | 1.001 (0.987–1.046) |
| JIT retained handler | 2368 | 2348 | 0.992 (0.956–1.046) |
| JIT fresh handler | 2355 | 2304 | 0.973 (0.968–0.982) |

VM rows divide the 5,000-operation batch by 5,000. JIT rows time the
whole 5,000-iteration loop. Warm Runtime-to-JIT transfers per call were one
for current code and two for the handler. The first current call after
one update took 4.9 µs at baseline and 3.1 µs here (2.8–3.6 µs).

| [Within-build comparison](../plans/native-execution.md#hot-reload-acceptance) | Paired loop ratio (range) |
| --- | --- |
| Live / fixed | 1.003 (0.934–1.021) |
| Unrelated / repeated | 1.007 (0.977–1.011) |
| Repeated / once | 0.997 (0.965–1.044) |
| Current with old work / fresh | 0.996 (0.980–1.013) |
| Old / fresh handler | 1.016 (1.000–1.047) |

The one-iteration public entry exposes adoption overhead. Live / fixed
was 1.078 (1.068–1.088), 140 vs 131 ns, against 1.086 at baseline.
Do not generalize the loop results to tiny host calls.

Diagnostic builds counted 5,002 physical entries on the first old
handler invocation and two after expansion. From the subsequent sampling
loop this took 1.059 ms without cancellation and 1.205 ms with it, one
observation per build. These counts include private machine calls.

For the [business tick](../../benchmarks/tools/game_tick.py) compare
only `fixed` and `jit` against the Rust results and independent 64-tick
probe. Seed 271, 128 players per actor, 16,384 warmups and 8,192 measured
ticks per process after the first. Each probe had 64 JIT and zero VM
frames per actor. Alternate order on even runs. Eight actors had a
paired live/fixed p50 ratio of 1.007 (1.000–1.014) over four pairs.
One actor measured 1.063 (1.000–1.125) over four, above 1.05.
The p50 occupied adjacent 100 ns timer bins (800 and 900 ns).
Extend this case to 16 pairs including the first four. The combined
p50 ratio was 1.000 (0.889–1.125). Ratios for total measured work
were 1.004 over the first four and 0.995 (0.912–1.078) over all 16.
These local medians meet the tick gate with appreciable run variation.

### Same endpoint after 10,000 edits

Use `kagari` with `jit-entry-counts`, default features and independent
142-byte patches. The history run keeps a closure and suspended Future,
checks the closure at every step and resumes with 7 at the end. Median
verify/link, publish and first call in µs with both owners were
8.6/0.2/1.2 for VM and 11.7/1.3/2.4 for Tiered. Baseline was
8.5/0.2/1.4 and 11.6/1.4/2.7. Respective peak bytes were
235,651,072 and 297,832,448 vs 236,220,416 and 301,961,216.
One history process per configuration. VM without either owner took
7.7 vs 7.4 µs for preparation. These single runs do not establish
an update latency improvement.

The separate allocation control holds a handler capturing 22 and no
parked work. Four rounds, fresh processes, reverse path order on
alternating rounds. Medians below use the final call to `high` returning
24, including its leaf. Cold decode, verify and link for direct v3 took
391 ms VM and 479 ms Tiered. Its first call took 34.6 and 33.4 µs
respectively. Direct Tiered took 1.62 ms from the first call through
handler setup and both call chains reaching native code.

| Route | Warm before ns | First after last edit µs | Through recovery µs | Warm after ns | Final heap bytes | Peak working set bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| VM direct | 122.5 | — | — | 121 | 127453437 | 242313216 |
| VM once | 121.5 | 7.80 | — | 124 | 127459517 | 242249728 |
| VM twice | 121 | 2.05 | — | 122 | 127466709 | 241483776 |
| VM 10k | 123.5 | 1.20 | — | 125.5 | 127459821 | 241491968 |
| Tiered direct | 157 | — | — | 157 | 192309886 | 303667200 |
| Tiered once | 160.5 | 25.05 | 744 | 158.5 | 192326211 | 302673920 |
| Tiered twice | 157.5 | 5.30 | 743 | 155.5 | 192316423 | 302563328 |
| Tiered 10k | 157 | 2.50 | 689 | 155.5 | 192318975 | 303818752 |

The 10k/direct and 10k/once paired warm ratios were 1.037
(0.976–1.084) and 1.021 (0.976–1.049) for VM, 0.990 (0.939–1.026)
and 0.979 (0.950–1.013) for Tiered. Each Tiered steady interval for
`high` had 360,448 machine entries in 360,448 calls. VM had zero.
The unchanged low caller stayed at one native entry after every edit.
The first post-edit call entered machine code once, which alone cannot
establish leaf recovery. Recovery includes that call, further sampling,
compilation, adoption and observing both callers and both leaves with
one physical entry each and no interpreted frames. Tiered took longer
than VM for this tiny host call even when warm.

Time the retained handler separately after ordinary recovery. Then
create an equivalent handler on a clean actor using the same cache,
and one on the original actor while the previous short tag is occupied.
All three return 46. The ready interval includes the first invocation.

| Route | Old first µs | Old through ready µs | Old ns | Fresh ns | Same actor replacement ns |
| --- | ---: | ---: | ---: | ---: | ---: |
| VM direct | 7.25 | — | 356.5 | 360 | 352 |
| VM once | 7.35 | — | 395 | 352 | 354.5 |
| VM twice | 7.10 | — | 393.5 | 359 | 355.5 |
| VM 10k | 7.85 | — | 395 | 357 | 356 |
| Tiered direct | 1.30 | 1.65 | 162 | 162.5 | 164 |
| Tiered once | 9.30 | 1288 | 159 | 160 | 444.5 |
| Tiered twice | 9.20 | 1260 | 159 | 163 | 437 |
| Tiered 10k | 9.45 | 1206 | 160.5 | 161 | 439.5 |

VM retained handlers cost 1.107× direct at 10k but 1.001× once.
Tiered old/fresh at 10k was 1.003 (0.994–1.006). Both consumed two
physical entries and one Runtime-to-JIT transfer. A competing selection
of the same tag took **two public transfers** without interpreting.
This negative control was 2.677× direct (2.649–2.797) and 0.988× once
(0.967–1.014). The extra cost is present after just one edit. An
untagged instance retains its own metadata even after collection of the
previous binding. A [full collection control](../../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs)
checks that subsequent instances can use the short tag again. Never
substitute a different generation's capture environment to avoid this cost.

Standalone projection of 100,016 bodies requested 47,710,777 bytes.
The direct linked heap delta, 192,274,246 minus 127,448,473, estimates
64,825,773 bytes of incremental Tiered projections and supporting state
before compilation. This includes directory and sampling costs and
process variation. After 10k, requested heap growth within each Tiered
process was 7,449–7,529 bytes from the first warm sample. Fifteen more
actors added 23,040 bytes without changing published statistics.
Six entries shared five batches, 10,588 text bytes
and 19,796 logical table bytes in all four runs,
including 536 bytes of dependency records. Two edits used five batches
and the same median sizes. Direct v3 used three batches, 7,540 and
18,140 bytes. After one edit a detached entry still occupied a row
(12,277 text and 20,608 table bytes in total).
Maintenance can wait for demand or a later edit. Logical accounting
excludes executable page rounding. Heap samples exclude executable
mappings and allocator overhead. These observations cover one repeatedly
edited leaf and leave the broader [scale matrix](../plans/native-execution.md#large-project-acceptance)
open.

A separate dev sizing run counted successful executable chunk requests
at the [Cranelift provider](../../crates/kagari-codegen-cranelift/src/jit/text.rs).
For direct, two and 10k edits the **cumulative** requests were 20,480,
45,056 and 1,011,712 bytes. Respectively 3, 7 and 243 image releases
were observed through shutdown, including clients that became stale.
The allocator grows from 4 KiB. Request volume depends on worker
scheduling and does not measure final resident executable pages.

### Native compilation targets

Windows x64, i9-12900K (24 logical CPUs), rustc 1.101.0 MSVC, Cargo
release with default parallelism, SDK defaults plus `jit-entry-counts`.
Use the [recovery driver](../../benchmarks/README.md#jit-isolation-controls)
with the same cached stripped 100,000-function artifacts, one worker,
one actor plus 15 peers. Four fresh processes per cell, rotate binary
order each round and reverse edit order on alternating rounds. The table
shows process medians. The first round overlapped the end of local checks.
Load includes decode, verification and link. Ready includes the first call,
handler setup and warming both call chains. Recovery starts just after
the final publication and includes the first call. Warm times measure
`high` including the leaf. Edits alternate independent 142-byte patches.

| Tiered configuration | Direct load ms | Cold call µs | Ready ms | First µs, 1 / 10k edits | Recovery µs, 1 / 10k | Warm ns, 1 / 10k | Text / logical tables B, 10k |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Baseline bac9973c6 | 487 | 35.5 | 1.74 | 22.7 / 3.00 | 750 / 627 | 156 / 158 | 10588 / 19796 |
| Target prefix 64c73d719 | 477 | 33.4 | 1.69 | 27.3 / 2.55 | 680 / 542 | 159.5 / 162 | 6779 / 18800 |
| Single root 79ab379f9 | 496 | 33.1 | 1.83 | 25.6 / 2.55 | 706 / 567 | 158.5 / 157 | 6779 / 19028 |
| Single root with patch reclamation | 489 | 33.7 | 1.85 | 45.5 / 2.35 | 698 / 506 | 159 / 159.5 | 5851 / 18176 |

Keep patch reclamation for the [dormant caller](../../crates/kagari-runtime/src/compact/jit/tier/tests/publication.rs)
case. When A fills the cache and B changes, C can make progress without
another call to A. There is a measurable first-use cost. Ten additional
alternating pairs after one edit gave 23.45 µs (22.8–35.0) with the old
general entry and 46.95 µs (41.7–75.2) with reclamation. The latter
first call interpreted and could release the previous view. Recovery
was 671 / 729 µs and warm execution 157.5 / 158 ns respectively.
Requesting each root separately also increased initial time to warm all
four functions. No improvement in cold startup or overall heap is claimed.

With reclamation the paired warm 10k / once ratio was 0.997 (0.994–1.006).
After 10k, retained / fresh was 0.994 (0.977–1.018), both two physical
entries and one Runtime transfer. Same-actor tag contention took 449 ns
and two transfers. Requested heap with the retained handler, before
adding peers, was 192,315,447 B and peak
working set 303,728,640 B, compared with 192,322,143 and 303,441,920 B
at baseline. Direct Tiered link requested 192,279,918 B against 127,445,761 B
for one VM control. The difference includes directories and sampling.
The recovery workload exercises low/high indices and sharing. The remaining
[scale dimensions](../plans/native-execution.md#large-project-acceptance)
remain separate gates.

#### Projection and emission controls

Same build settings and cached inputs, three fresh processes per control.
For the managed variant, capture an array holding the old value and read
element zero in the closure. Compare full-image and individual projections
of the same verified stripped input before link consumes it. In each variant
100,015 bodies matched exactly, one uncalled body rejected with `Resume`
and one caller differed. At PC 6 in function 100013 the single-body path
lost the sole closure candidate (100015). Replacing just that dispatch
with its dynamic call restored equality.

Median of 11 alternating batches of 4,096 copies or projections including
drop, with thread cycles from QueryThreadCycleTime. Peak requested bytes
include the result. Each pair gives clone / individual projection.

| Body | ns | Thread cycles | Peak B |
| --- | ---: | ---: | ---: |
| Scalar high | 205 / 489 | 654 / 1548 | 269 / 737 |
| Managed closure | 306 / 1241 | 972 / 3881 | 623 / 975 |

Full projections held 47,710,777 / 47,711,258 B for scalar / managed.
Consuming the scalar seal released 21,306,141 B of private state, then
dropping decoded instructions released 13,603,544 B. These figures do
not establish the minimal retained input or net savings of lazy linking.
As a separate backend control, forcing dynamic calls after one edit
raised warm retained-handler time from 166 to 420 ns for scalar captures
and 163 to 429 ns for managed captures. Both still made two physical
entries, but Runtime transfers rose from one to two. Keep link-time
projection. The individual projector needs facts consumed at link and
loses dispatch evidence even with the verified input available.

For backend cost alone, supply the same projected scalar high and leaf
with the call rebased to index one. Alternate target counts after warmup,
41 compiles each excluding image destruction. One / two targets took
122.1 / 137.6 microseconds and 383,078 / 434,707 thread cycles. Text was
161 / 217 B and logical tables 344 / 416 B. This isolates emission on a
small graph and excludes queueing, linking and recovery.

## Earlier lifecycle controls

14 November 2026 RR00 `343c29a21` vs `4c18a99a7` plus final RR05 root
repair (ordinary image `56a1e16d42f6`). M1 Max 10 CPUs 32 GiB macOS 26.6.2,
Rust 1.99.1 release default jobs, warm dependencies. Seven alternating
fresh pairs, one thread, three warmups and eleven 10,000-call samples per
route. Check results and callbacks, no observer, allocation or build overlap.

| Route | RR00 ns/call | RR05 ns/call | Paired ratio | Pair range |
| --- | ---: | ---: | ---: | --- |
| core/empty | 3042.9 | 3368.9 | 1.0801 | 1.0637..1.1355 |
| core/script | 3543.0 | 3746.6 | 1.0601 | 1.0416..1.1536 |
| core/native | 6563.3 | 5232.5 | 0.7951 | 0.5529..0.8508 |
| internal/script | 415.6 | 303.4 | 0.7159 | 0.6992..0.7981 |
| internal/raw_empty | 504.6 | 487.6 | 0.9551 | 0.9150..1.0066 |
| internal/raw_scalar | 522.2 | 558.2 | 1.0589 | 0.9540..1.0998 |
| internal/typed_empty | 1601.2 | 695.7 | 0.4244 | 0.3688..0.4400 |
| internal/typed_scalar | 3056.4 | 864.7 | 0.2781 | 0.2759..0.2912 |
| internal/borrowed | 2445.3 | 1258.7 | 0.5073 | 0.4940..0.5223 |
| internal/owned | 3243.5 | 1091.7 | 0.3347 | 0.3315..0.3369 |

The original **1.10** call guard passed. `core/empty`, `core/script` and
`internal/raw_scalar` would not satisfy 1.05. This is not retroactive
acceptance of a root or GC gate. Independently check forward/random,
complete/cancel, idle and released populations. Do not use fewer than
10,000 step events per process to claim a stable p99.

### Standalone GC characterization

These retained measurements characterize the standalone library on their recorded
images. Current Runtime integration is described in the architecture; remaining
collector work belongs to the roadmap. The [historical benchmark protocol](https://github.com/kagari-lang/kagari/blob/1d8bbce27e67dca015280d7d5e8e109560d62112/crates/kagari-gc/BENCHMARKS.md)
belongs to the standalone revision, not the current workspace.

Measurements below were taken on 2026-11-01: Windows 11 Pro 10.0.26300 x64,
i9-12900K (16 cores/24 logical), about 64 GiB RAM; rustc 1.99.1 (58cf8f9c3,
2026-10-13), Cargo 1.99.1, LLVM 23.1.1, x86_64-pc-windows-msvc. They use workspace
default release profile, target and build parallelism, default crate features,
sequential single-thread processes and warm workloads. Compilation/setup are
outside timers; no concurrent builds/tests or CPU affinity/frequency pinning.
gc-arena is 0.7.0 with std. Lua uses mlua 0.12.2, lua54/vendored, lua-src 551.0.2
and PUC Lua 5.4.9, without LuaJIT.

For typed reference writes, seven processes, three warmups and eleven
samples, the thin checked wrapper inlining trial changed Idle 1.898 →
2.058 ns/write, Mark 6.736 → 6.050 and Sweep 6.892 → 5.878. Rejected:
phase mix matters. Do not infer whole Runtime performance. In another
generation (RE03 vs RE04, 9 December, M1 Max macOS 26.6.2 Rust 1.100.0,
release defaults, one test thread), allocate 100 chains of 4,096 nodes,
retain and verify half each round then clear. Separately create 50,000
idle actors sharing one program without dedicated scratch. Seven alternating
fresh processes, medians, RSS delta from `ps`:

| Metric | RE03 | RE04 |
| --- | ---: | ---: |
| Allocation across 100 rounds | 3.620 ms | 3.628 ms |
| Collection across 100 rounds | 1.030 ms | 1.038 ms |
| Idle actor RSS increase | 36,126,720 B | 36,126,720 B |

Neither a no-scratch actor nor the final sweep bounds retained pages after
a real game update. Use [GC frames](../../benchmarks/README.md#gc-frames)
for the maintained pause protocol.
