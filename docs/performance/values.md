# Value costs: stored bytes, transfers and observable allocation

[Layout tasks and gates](../plans/value-layout.md) · [Record producer control](records.md)

These are historical comparisons. A root-free representation can still cross
Runtime, and a value with no payload can still need bounds and occupancy.
Count helper calls, managed allocations, charged bytes and first observation
separately. A compiler-generated fallback is not a machine-code sample.

## Independent scalar layout controls

[08 design](../plans/proposals/architecture/object-and-value-model.md) ·
Standalone Rust model (`value_layout.rs`). Synthetic
x64 spacing controls, **not** Kagari throughput or live heap measurements.
A uses eight-byte slots (ordinary scalar tail); B uses natural widths in
source order (current scalar Product element); C groups by decreasing
alignment with stable ties and intact children; D opens one nested prefix
before grouping. Keep declared offsets on a stride tie within the chosen
child structure. No Kagari reference, allocator, collector, compiler or VM.

| Shape | Scalar stride A / B / C / D, bytes | Modeled small object class A / B / C / D, bytes |
| --- | --- | --- |
| `u8,u64,u8,u32` | 32 / 24 / 16 / 16 | 48 / 32 / 32 / 32 |
| `u64,u32,u8,u8` | 32 / 16 / 16 / 16 | 48 / 32 / 32 / 32 |
| `(u64,u8),u32` | 24 / 24 / 24 / 16 | 32 / 32 / 32 / 32 |
| `i32,i32` | 16 / 8 / 8 / 8 | 32 / 16 / 16 / 16 |
| One reference plus `i32,i32` | 16 / 8 / 8 / 8 | 32 / 32 / 32 / 32 |
| One reference plus `bool,i64,i32` | 24 / 24 / 16 / 16 | 48 / 48 / 32 / 32 |
| Six `f64`, one `i32` | 56 / 56 / 56 / 56 | 64 / 64 / 64 / 64 |

Stride excludes references and array metadata. Class adds an eight-byte header,
eight bytes per reference and a word-rounded tail, then rounds to the current
[small slot](../../crates/kagari-runtime/src/heap/page.rs). Do not multiply
object class by array count for inline elements. A million interleaved elements
save 8 MB of payload B → C, whereas B and C cost the same as separate objects.

Windows 11 x64 build 26300, Core i9-12900K, 24 logical CPUs, rustc 1.101.0
MSVC LLVM 23.1.8. Standalone `rustc --edition 2024 -O -D warnings benchmarks/tools/value_layout.rs -o target/value_layout.exe`,
no Cargo features or dependencies, default compiler parallelism, one worker.
Run `target/value_layout.exe --measure` in five fresh serial processes with
one reused binary. No cache flush or core pinning. Each operation uses fresh
initialized buffers of 1,000,000 rows per policy. Rotate A–D starting order
across two warmups and twelve timed passes; median of process medians in µs
per pass. Exclude build, loading, allocation, initialization, permutation
and result checks. Same dynamic offset kernel, four-byte counter access even
in A; update is a read/increment/write. Shuffled indices use a fixed seed.
Copy the nested child fieldwise into a separate 16-byte stride, then test
extraction and insertion separately using initialized block copies where
intact (A–C) versus field reconstruction (D). Verify sums, updated rows,
neighbors and child contents outside timing. Ratios are ranges of five
within-process median ratios; above one favors the denominator.

| Row / operation | A | B | C | D | B/C | C/D |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Interleaved / sequential | 1499 | 1205 | 823 | 819 | 1.43–1.49 | 0.98–1.03 |
| Interleaved / shuffled | 6628 | 6403 | 5355 | 5576 | 1.15–1.22 | 0.92–1.06 |
| Interleaved / update | 2047 | 1558 | 1009 | 1020 | 1.43–1.55 | 0.95–1.08 |
| Nested / sequential | 1263 | 1249 | 1258 | 882 | 0.97–1.05 | 1.34–1.47 |
| Nested / shuffled | 6154 | 6017 | 6164 | 5375 | 0.95–1.00 | 1.09–1.21 |
| Nested / update | 1467 | 1480 | 1513 | 1042 | 0.96–1.03 | 1.41–1.55 |
| Nested / fieldwise copy | 1763 | 1797 | 1798 | 1390 | 0.94–1.03 | 1.20–1.34 |
| Nested / extract | 1771 | 1735 | 1792 | 1432 | 0.96–1.00 | 1.24–1.33 |
| Nested / insert | 1908 | 1800 | 1783 | 1509 | 0.97–1.09 | 1.14–1.31 |

Prioritize an integrated B/C scalar-array comparison. C/D on flat rows and
A/B/C on nested rows have identical accessed offsets and strides: differences
there are noise controls. In D the counter occupies child padding. A full
child store would overwrite it; the copy kernel is not interchangeable.
No conclusion about planning time, register pressure, writes through aliases,
GC scans or calls that already have a contiguous child to pass.

## Direct integer loops on Windows

Compare the installed cursor optimization at `d1e2d7db0` with direct MIR
and regenerated images. Both binaries used the baseline
[fixed range](../../crates/kagari/tests/fixtures/embedding/fixed-range.kgr)
and [counted](../../crates/kagari-runtime/tests/fixtures/compact-kernel-ranges.kgr)
inputs and [DeltaBlue](../../benchmarks/suites/awfy/macro/deltablue.kgr)
with the AWFY SOM vector and dictionary. Results were 500031, 1350015000 and 1.

Windows 11 x64, i9-12900K, 24 logical CPUs, Rust 1.101.0 MSVC (LLVM 23.1.8).
Workspace test profile, default Cargo jobs, reused build cache and uncontrolled
filesystem cache. SDK defaults plus `stdlib,jit-entry-counts,aot-build` and
`jit-dump` on Runtime and Cranelift. Dumps were disabled during timing.
Run 12 alternating AB/BA pairs in fresh serial processes on logical CPU 8.
Compile includes standard session setup, checking, stripped export and encoding
with Release MIR and checked arithmetic. Load includes engine setup, decoding,
linking, eager JIT when enabled and actor creation. After one observed warmup,
take the median of seven batches of one call each, or 100 for the two small
JIT loops. Times are medians across processes. Percentages are median paired
changes in elapsed time.

| Input | Compile ms | VM load ms | JIT load ms | Warm VM µs/call | Warm JIT µs/call |
| --- | ---: | ---: | ---: | ---: | ---: |
| `sweep(50001)` | 162.40 → 158.09 | 3.58 → 3.24 | 38.01 → 32.73 | 2,916.10 → 2,559.75 (-12.3%) | 42.79 → 35.44 (-17.0%) |
| `counted(1, 30000)` | 113.91 → 117.47 | 2.97 → 2.72 | 20.68 → 18.08 | 2,904.00 → 2,843.75 (-2.4%) | 19.27 → 18.04 (-6.6%) |
| `DeltaBlue run(900)` | 149.59 → 141.41 | 4.81 → 4.67 | 159.60 → 152.71 | 91,157.95 → 90,500.80 (+0.2%) | 1,339.45 → 1,338.10 (-0.2%) |

In emitted CLIF and LLVM IR, none of the measured loop advances uses
an add-with-overflow operation. In the JIT, `change` retains a sign check
after the inlined inner loop. The other eight DeltaBlue advances have
no overflow branch. User arithmetic such as the accumulation in `counted`
retains its checks.

## Range values on Windows

These historical samples used the former link-time optimization for private
integer cursors. Under [current lowering](../architecture.md#range-construction-and-iteration)
`sweep` still runs with a zero heap budget. Explicit `manual` calls use the
ordinary cursor allocation quota.

Compare `b4a18b3a2` with the RG5 working tree. Windows 11 x64, i9-12900K,
24 logical CPUs, 64 GiB, Rust 1.101.0 MSVC (LLVM 23.1.8). Default Cargo jobs,
reused build cache, uncontrolled filesystem cache, workspace test profile
(opt-level 1, debug info 2). Time with SDK defaults plus `stdlib,jit`;
collect work separately with `stdlib,jit-entry-counts,kagari-runtime/jit-dump`.
No stress schedule. These are **single samples**, not throughput estimates.

Use `SourceSession::core` for [fixed](../../crates/kagari/tests/fixtures/embedding/fixed-range.kgr)
and `standard` for stored and [VL5](../../crates/kagari/tests/fixtures/measurements/value-products.kgr).
Compile unchanged inputs with default artifact options (release MIR, checked
arithmetic), export stripped, encode once per revision. In fresh serial
processes load the same bytes into VM then eager JIT, including for work
counts. Exclude compilation, export, linking and machine preparation from
the call timer.

Time `actor.call` only (µs), with a fresh actor per case or storage sequence.
Work is per call, managed allocations / charged bytes, not Rust allocations,
retained size or RSS. Both engines agreed unless split below. All observed
JIT invocations had a native entry and no interpreter entry. Return values
matched across revisions and engines. No GC occurred on the range samples.

| Operation | VM before → after | JIT before → after | Allocations / B before → after |
| --- | --- | --- | --- |
| `sweep(50001)` | 5670.5 → 6092.8 | 94.4 → 86.1 | 0 / 0 → 0 / 0 |
| `manual(1001)` | 28.1 → 31.6 | 1.7 → 2.8 | 0 / 0 → 0 / 0 |
| `escaped()` | 55.8 → 54.1 | 41.1 → 40.2 | 3 / 80 → 2 / 48 |
| Array fill | 40.0 → 38.6 | 37.5 → 27.1 | 130 / 5168 → 1 / 1040 |
| Array read | 50.0 → 71.8 | 58.9 → 0.9 | 0 / 0 → 0 / 0 |
| Vec fill | 90.2 → 95.7 | 75.5 → 100.8 | 131 / 5200 → 3 / 1120 |
| Vec read | 105.8 → 124.6 | 55.4 → 52.4 | 0 / 0 → 0 / 0 |
| Full bound check | 68.4 → 60.3 | 72.1 → 39.1 | 1 / 32 → VM 1 / 16, JIT 0 / 0 |
| Full Array fill | 10.6 → 15.7 | 27.2 → 13.3 | 130 / 5168 → 130 / 2080 |
| Full Array read | 47.3 → 54.9 | 54.2 → 13.7 | 0 / 0 → 128 / 2048 |
| Full Vec fill | 65.7 → 71.9 | 14.1 → 44.2 | 131 / 5200 → 131 / 2144 |
| Full Vec read | 92.0 → 103.4 | 53.5 → 34.9 | 0 / 0 → 128 / 2048 |

- In the [fixed controls](../../crates/kagari/tests/compact_composition/fixed_library.rs),
  `sweep` and `manual` returned 500031 and 500500 with zero heap budget.
  Runtime frame entries remained 50004 and 1 on VM, 1 each on JIT. Escaping
  the cursor through an interface returned 64 (VM 14 → 12 entries, JIT 5 → 2).
  In the former frame control, reusing private bounds removed two duplicate
  scalar positions (18 → 16). Component mapping and wide Option storage remained.
- Stored: initialize a lazy static `[0..0; 128]` or `Vec::with_capacity(128)`
  and replace or push `x..(x + 42)` for each i32 index. Read with a `while`
  loop checking both `Bound` results per element, scoring 42 apiece. Repeat
  with `..` and generic `RangeBounds<i32>` checks for two unbounded ends.
  Fill includes the seed and container. Also append `v[127]` to grow capacity
  to 256 and reread 129 items; ordinary growth copied 1024 B in both versions.

## Value transfer audit after the range migration

The previous section measures first calls. For a separate warm comparison,
use isolated archives of `b4a18b3a2` and `f1135ba75`, the same host, toolchain,
test profile, default jobs and separate time/work features above. Reuse each
revision's own stripped fixed, stored and VL5 products, not each other's
bytecode. Inputs were byte-identical across revisions. Run serial fresh
processes with cached builds, no filesystem cache flush. Exclude compilation,
linking, actor creation and binding. Observe the backend and check the result
before timing, then check the batch sum. No observed JIT call entered the
interpreter. No diagnostic invocation collected. This does not rule out GC
in a longer timing batch. Counts are managed charges, not Rust allocations.

**Paired observations.** Use one warmed actor per operation, except for 256
fresh actors per fill/grow sequence; time those calls individually, checking
the contents outside each interval. Fill includes lazy initialization; grow
includes reading the last item. Times below are µs per call in the larger
follow-up batch. The short exploratory batch and the follow-up disagreed on
some directions, including long VM `manual`, VM `escaped`, JIT Full Vec read
and VM `updates`. Do not infer small regressions or steady rates from them.

| Input | Calls VM / JIT | VM before → after | JIT before → after | Work that changed or stayed |
| --- | --- | --- | --- | --- |
| `sweep(50001)` | 20 / 1200 | 6140 → 6379 | 45.7 → 43.7 | Same 50004 / 1 entries, no allocation |
| `manual(1001)` | 2400 / 60000 | 27.4 → 32.3 | 0.72 → 0.78 | One entry, no allocation |
| `manual(50001)` | 56 / 2400 | 1331 → 1628 | 27.4 → 24.1 | Same; result 1250025000 |
| `escaped()` | 8192 | 2.51 → 3.45 | 1.80 → 0.38 | One fewer object; JIT helpers 8 → 3 |
| Full bound check | 8192 | 0.52 → 0.87 | 0.80 → 0.20 | Empty object remains on VM only |
| Array fill / read | 256 / 512 each engine | 11.1 → 15.9 / 58.3 → 103.1 | 19.2 → 1.04 / 56.5 → 0.41 | JIT read helpers 256 → 0 |
| Vec fill / read | 256 / 512 each engine | 71.0 → 84.2 / 99.7 → 201.9 | 12.7 → 47.3 / 59.2 → 40.7 | JIT read helpers 256 → 128 |
| Full Array fill / read | 256 / 512 each engine | 10.4 → 13.3 / 48.2 → 57.3 | 18.7 → 9.8 / 57.3 → 13.3 | Reads now allocate per item |
| Full Vec fill / read | 256 / 512 each engine | 76.0 → 73.7 / 96.6 → 112.7 | 12.8 → 43.2 / 56.9 → 34.9 | Additional Native writes and read allocations |
| Vec grow / Full Vec grow | 256 each | 2.50 → 3.26 / 2.88 → 2.57 | 1.32 → 2.05 / 1.44 → 1.43 | Payload 1024 → 1024 B / 1024 → 0 B |

VM `manual` gained one component home without access sites; `sweep` went
from one to four homes, also with none. This does not assign a time share.
Full Vec growth removed the payload copy but 129 subsequent reads still
charged 129 objects / 2,064 B. Route counts varied across JIT builds even
with identical stored bytes. Compare like builds, not one worker's time
with another's counters.

At `f1135ba75` with the same stripped Std setup:

- **Bounds versus fields.** Prepopulate 128 elements `x..(x+42)`. For 1024
   iterations read once at `i % 128`, compare both ends against that index
   and index + 42, return 42 on success and -1 otherwise (sum 43008). Use
   the original `check` function, replace its two bound calls and enum
   comparisons by field comparisons, then put those comparisons at the
   read site. At 28 calls per batch VM Array took 580 / 210 / 128 µs
   (3073 / 1025 / 1 frames), Vec 790 / 464 / 411 µs (5121 / 3073 / 2049).
   All six had zero allocations. JIT Array used zero helpers, Vec 1024 in
   all three variants. A separate build-and-check loop comparing `x..(x+42)`
   to an explicit `Range` literal allocated nothing, with 1025 VM entries or
   one JIT entry in both. Direct fields are equivalent for this concrete
   range, not arbitrary `RangeBounds` implementations.

## Persistent element access

**One-field control with persistent storage.** Replace only `u64` with
`value struct PlayerId { val bits: u64 }`. Preinitialize a static Array,
Buffer or Vec of 128 elements to their indices. Read and write once per step
at `(37 * i) % 128`, adding one for the first half and subtracting one for the
second. Sum the new values and read back slots 0 and 127. Expect 127 at zero
steps and 67199 at 1024; the permutation restores all slots between calls.
Use 52 calls, one batch, ns per step including entry and two final reads.
Subtract the zero-step helper count only in the last column.

| Container | VM raw / wrapped | JIT raw / wrapped | JIT loop helpers raw / wrapped |
| --- | --- | --- | --- |
| Array | 149 / 372 | 1.68 / 1.39 | 0 / 0 |
| Buffer | 214 / 406 | 1.69 / 400 | 0 / 2048 |
| Vec | 1093 / 1577 | 2.30 / 1195 | 0 / 2048 |

All six loops had zero managed allocations. The two wrapped cases with
2,048 extra crossings show why narrowing an element cannot by itself fix
transport. Use the [asymmetric prefix check](../plans/value-layout.md#cut-5-installed-product-access)
in addition to the symmetric checksum.

## Value transfer consolidation results

Use the same Windows test-profile setup and separate diagnostic features,
[transfer fixture](../../crates/kagari/tests/fixtures/measurements/value-transfers.kgr),
VL5 and persistent controls. Compare earlier producers with the six-cut
working tree. Work is managed objects / charged bytes unless marked.
No release timing or retained-memory claim.

| Operation | Earlier | After | Scope |
| --- | ---: | ---: | --- |
| `nested(1024)` | 1025 / 32800 | 0 / 0 | VM and JIT |
| Initialized empty Array dead read | 1 / 16 | 0 / 0 | Both; bounds still checked |
| Wrapped Buffer or Vec, 1024 updates and tail reads | 2050 helpers | 0 helpers | JIT, default expansion; both zero allocations |
| `updates(1024)` | 4107 helpers | 4 helpers | JIT, setup remains |
| `callback(0)` | 4 / 96 | 4 / 96 | JIT |
| `callback(128)` | 132 / 5232 | 4 / 1136 | JIT |
| `callback(1024)` | 1028 / 41184 | 4 / 8416 | JIT; now matches VM |
| `storage(128)` | 282 / 46136 | 278 / 46072 | JIT; now matches VM |
| `storage(129)` | 284 / 46264 | 280 / 46200 | JIT; now matches VM |

The final 17 cases ran on VM and eager JIT with expansion on and off
(`kagari-codegen/jit-call-controls`, `KAGARI_JIT_NO_INLINE=1`). All 34
machine samples entered JIT once without interpreter entry. Expansion did
not change the measured allocations. The callback returns two scalar words
to `from_fn` for a direct Product write. One Buffer creation helper remains;
at 1024 steps private calls were 1026/3079 and the outer callback workload
body occupied 6024/5056 machine bytes (on/off, including its applicable
adapters and fallback). `storage` still adds two 64 B objects per additional
wide element. `advance(1024)` remains 2053 / 131456 on VM and 4 / 320 on JIT.
See [remaining limits](../plans/value-layout.md#cut-6-callback-and-enum-results).

## Real calls

At `f905f8a65`, Windows 11 i9-12900K, Rust 1.100.0 Cranelift 0.137.1,
release default jobs, source/stdlib/jit/jit-dump, cancellation off,
checked arithmetic, normal GC. Eager fixed image, warm files, serial
fresh process per KBC, one unprimed fully native invocation each.

| Constructed 1,000 times | Total managed objects | Extra wrappers | First applicable step |
| --- | ---: | ---: | --- |
| `Some(i)` as `Option<i32>` | 1 | 0 | Existing immediate |
| `Some(i as i64)` | 1,001 | 1,000 | VL2 |
| `None` as `Option<i64>` | 1 | 0 | Existing immediate |
| `Some(player)` | 2 | 0 | Existing direct reference |
| `Some(buffer)` as `Option<Buffer<i32>>` | 1,001 | 1,000 | VL1 |
| `Ok(i)` as `Result<i32, i32>` | 1 | 0 | Existing immediate |
| `Ok(i)` as `Result<i32, Player>` | 1,001 | 1,000 | VL2 |
| `Err(i as i64)` as `Result<i64, i64>` | 1,001 | 1,000 | VL2 |

To reproduce, use the [enum fixture](../../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
identity pattern with a checked `while` loop over 0 through 999. Create one
`Player { id: 1 }` and one `Buffer<i32>` of capacity 1 before the loop.
Match `identity::<T>(constructor)` each trip. Sum the extracted integer,
the index for `None`, or the existing object's id or capacity. Check 499,500
or 1,000 and both setup values. No range loop. The table predates the
transfer cuts; it is not a current allocation forecast.

Keep the reverse storage control: the VL2 experiment unpacking inputs to
`identity` and repacking the returned array element turned 30,000 objects
into 40,000 for 10,000 iterations and replaced 10,000 private calls with
Runtime transfers. Conversely eliminating wrappers in an all-private loop
cannot qualify calls with a real materialization boundary.

**Which cursor baseline?** The 17 December inclusive u64 cursor missed its
boxed-path time target: 10,003 Runtime crossings and 10,001 boxed successes.
For [cursor(10000)](../../benchmarks/tests/fixtures/jit-history.kgr), start
10,000 below the maximum, include the maximum, check two successive `None`
results and sum 50,005,000. Compare the declared cursor with an explicitly
erased `Iterator<Item = u64>` local. Both bypassed the former link-time loop optimization.

The 18 December Route B release pairs (`05ab77d82` → `c7f388bdc`, controls
matching `f366d158a`) used the [R4 host](native-controls.md#bounded-repair-and-reload),
warm file cache and serial fresh processes. Compare execution only. Typed
VM/JIT ratios were 0.926/0.772, or 0.943/0.771 at 4 KiB. Explicit erasure
gave 0.986/0.763 and 0.989/0.770. R4 **already** had no per-item allocation
slope. The typed VM lost all 10,003 interface calls, but expanded private
calls fell from 10,007 to four in both forms. Do not attribute the entire
gain to removing erasure or claim 15% VM improvement over the boxed path.

## Escape and joins

At the 17 December VL3 checkpoint compare the [component fixture](../../crates/kagari-compiler/tests/fixtures/private-components.kgr)
and [shipping](../../benchmarks/tests/fixtures/jit-shipping.kgr). Match
Core and compiler: the initial stale witness correctly declined expansion
and cost 1.651× JIT and 1.421× VM, not a clean comparison.

**Serial release measurement.** Parent 6eebbb367 and matched new
compiler, M1 Max arm64 macOS 26.6.2, Rust 1.100.0, Cranelift 0.137.1,
default Cargo parallelism, warm build and file caches. Fresh stripped
checked compilations. Use [jit-calls](../../benchmarks/README.md) with
`jit-call-controls` and no counting, dumps or cancellation. Six warm
batches then eleven samples per process. Set `KAGARI_CALL_VM=1` for
the interpreter and `KAGARI_CALL_HEAP_BYTES=4096` for pressure.
AB BA BA AB, medians in µs with paired B/A median and range and
median of each process's slowest batch. Use 50,003, except escaping
(5) and the VL2 scalar baseline (10,000). Game is the VL2 ControlFlow
reward loop.

| Case | Ordinary | Slowest | 4 KiB |
| --- | ---: | ---: | ---: |
| joined JIT | 1944.913→90.814 (0.047, 0.046–0.047) | 1947.531→91.407 | 1955.115→90.807 (0.047, 0.046–0.048) |
| joined VM | 4212.388→697.189 (0.166, 0.162–0.166) | 4402.779→699.649 | 4282.901→697.855 (0.164, 0.162–0.167) |
| known JIT | 231.528→118.124 (0.510, 0.502–0.511) | 238.419→118.836 | 252.916→118.16 (0.468, 0.460–0.469) |
| known VM | 2651.766→1175.433 (0.444, 0.436–0.454) | 2674.294→1203.212 | 2680.367→1190.795 (0.444, 0.438–0.449) |
| quote JIT | 1982.891→144.164 (0.073, 0.072–0.073) | 2003.66→145.508 | 2000.896→144.532 (0.072, 0.072–0.074) |
| quote VM | 6222.354→2168.504 (0.349, 0.346–0.350) | 6275.62→2185.538 | 6274.417→2167.961 (0.346, 0.344–0.346) |
| escaping JIT | 0.13→0.097 (0.744, 0.695–0.756) | 0.132→0.098 | — |
| escaping VM | 0.167→0.221 (1.320, 1.311–1.328) | 0.17→0.224 | — |
| game JIT | 263.245→263.353 (1.000, 0.999–1.005) | 266.009→265.018 | — |
| game VM | 14381.427→14493.729 (1.008, 1.003–1.017) | 14433.042→14795.354 | — |
| scalar JIT | 3.242→3.242 (1.000, 0.998–1.000) | 3.268→3.273 | — |
| scalar VM | 140.496→139.523 (0.993, 0.986–1.001) | 144.002→140.626 | — |

With native summaries and regions off, check slopes at 1,000/10,000/50,003.
Joined and quote changed from 48 B/step to zero, known from 32 to zero.
At 50,003 the two initial players, no payload and one player respectively
remained. No lost payloads. A raw CLIF select with two pointers omits GC.

**Remaining sensitivity.** Escaping takes a single Host invocation
per update. The 167→221 ns interpreter result exceeds 5%. On the
same binary, switching only KBC gave 1.005 (0.999–1.007) with the old
worker and 0.922 (0.825–1.025) with the new worker. Even the old KBC
cost 220 ns there. The projected credit and escaping bodies match
exactly and all 1,160 words in ARM64 dispatch match, at different code
addresses. This isolates an executable effect but does not identify
the cause. In a separate loop summing `escaping(i & 1)` for 50,003
steps (175,010), four pairs gave VM 6.291→6.266 ms (0.994–1.000)
and JIT 373.3→373.8 µs (0.999–1.005). Both off preserved 100,006
private entries and 100,006 objects on both sides. Retain the short
entry discrepancy for NA07. No general VM speedup claim. On joined
the ARM64 body saves two fewer registers with no SP spills in the loop.

**Packed choices.** The first [flags](../../benchmarks/tests/fixtures/jit-flags.kgr)
experiment (control `4df91c185`) wrote 10,000 elements forward and read them
backward, checking a score of 10,000. It regressed 9.5% in JIT and 15.3%
in VM. The VM
called the encoder out of line; CLIF decoded a value, rebuilt a root and
extracted the same bits. Reuse the projections at their SSA definition,
keeping the canonical root where materialization is required.

On the M1 Max release setup above, adding packed join arguments alone saved
32 B at 0.994× time. With shallow if-conversion, the nested scan took 6.5%
longer than shallow conversion alone. Ignoring known endpoints on fixed
flags missed the tighter gate (14.83 vs 13.92 µs). The combined projection
and bounds work against `87d43242a` took 0.619/0.732/0.795 of prior JIT
time for nested/fixed/Buffer scans (four serial pairs, eleven warmed
samples per stripped process, normal GC). Even then, nested took 14.95 vs
13.29 µs for the handwritten control, which omitted managed allocation.

## Whole-value replacement measurements

Windows x64 i9-12900K, Rust 1.100.1 MSVC, VL5 SDK experiment, fingerprint
`ee38632e7b9eb155`. [Products](../../crates/kagari/tests/fixtures/measurements/value-products.kgr),
stripped release MIR, wrapping arithmetic, Std and JIT call controls,
warm dependencies, default jobs. Separate release process, fresh actor
per operation, warm at 128 then one 32,768-update call including setup and
readback. Values in ns/update. Keep single observations inconclusive.

**Particle.** Initialize two slots with (1,2,3,4,5,6,−17). Save slot
zero. Alternate slots using i % 2. Increment x by vx, vx by 1 and
decrement code, leaving four fields unchanged. Sum all seven fields
of both readbacks and the saved value. At even n with k = n/2 expect
12 + 4n + k(k−1), or 12 + 4n for x alone. Compare a method containing
`..self` with a method supplying every field in the same evaluation
order. Also spell both operations directly in the loop.

| Operation | VM base / full | JIT allowed | JIT calls kept | Ratios VM / allowed / kept |
| --- | --- | --- | --- | --- |
| Method, three changes | 237.93 / 236.61 | 1.562 / 1.569 | 166.35 / 170.58 | 1.006 / 0.996 / 0.975 |
| Direct, three changes | 206.74 / 213.14 | 1.346 / 1.508 | 1.605 / 1.559 | 0.970 / 0.893 / 1.030 |
| Direct, one change | 216.71 / 210.30 | 1.349 / 1.245 | 1.953 / 1.367 | 1.030 / 1.084 / 1.429 |

The largest relative difference was on byte-identical 1,472 B machine
bodies. A repeat with calls inhibited gave 1.443/1.346 ns. Do not price
`..base` syntax from a single pair.

## Emulator controls

With `kagari-demos` 430d09b067e6 (clean adjacent checkout),
use disposable copies of the 29 Retro-NES and 24 Retro-GB modules.
In NES `cpu_addr.kgr` change only `pub struct AddrRes` to `pub value struct AddrRes`
or return `(i32, bool)` from `addr_absx`, `addr_absy` and `addr_indy`
and destructure at the 35 sites in `cpu_ops.kgr`. Keep shared audio
channels and the GB program unchanged. In both roots return the actual
loop counter from `step_frames`, expose CPU/PPU counters and retain the
breakpoint exit. Both clamp to 1–600 at this revision. Boot ROMs 3 and 0
on fresh actors, after warming two frames and media on another actor per
ROM. Time one 60-frame call per case. Separately time one final
`emit_video_and_audio` including span15 callbacks and a copy from the demo
Host sink into reserved vectors.

Windows x64 i9-12900K, rustc 1.100.1 MSVC, workspace release, warm Cargo
cache, default jobs (24 logical CPUs), no default features, `source,std-collections,std-math,std-json,jit`.
Use the SDK at `1d33b7e97` with those Std modules, demo Host modules, checked overflow
and 128 MiB heap. Export a single stripped package per variant and load
the same bytes in fresh processes with JIT off or eager Cranelift.
Run counters separately with `jit-entry-counts,kagari-runtime/jit-dump`.
Check full BLAKE3 digests of final RGBA, little-endian i16 PCM and log,
both diagnostic OK strings and state across engines, builds and NES variants.

| ROM | Steps / PPU | Cycles / instructions | Frame / CPU signature | RGBA / PCM digest prefixes | Samples |
| --- | --- | --- | --- | --- | ---: |
| NES diagnostic | 60 / 60 | 1786932 / 590163 | 001fc2cffa75338b / 0081def8e940fda5 | 09a3c424 / 83574287 | 367 |
| NEON RUNNER | 60 / 60 | 1786950 / 578316 | 002f8d38cc28cdb0 / 0080e100001eff27 | 2dd18836 / e6bdb166 | 368 |
| GB diagnostic | 60 / 58 | 4213444 / 79894 | d1df15cb6b88c3c7 / 28c00056fe9f3c30 | c557f31b / d40a2bdd | 370 |
| NEON BREAKOUT | 60 / 58 | 4213444 / 28426 | 14ad8de70af5c0fa / 0070091198df6412 | baf777d6 / d40a2bdd | 370 |

The initial value/ordinary JIT ratios 1.273/1.301 were single samples.
All 35 indexed calls survived and the common caller grew. A mapper 0 ROM
with all vectors at `$8000` and only `JMP $8000` executed zero indexed calls
(595,620 opcodes, 1,786,860 cycles). Keep this negative control.

### JIT dispatch and code placement

Recheck the preceding single samples against `9351d12ca` using the
same machine, release features, four stripped packages and Host setup.
Pin the process and executing thread to logical CPU 10. Keep Cargo
idle while timing. Randomize (backend, package) order in each round.
Warm a separate actor per ROM as above. Use fresh actors for each
60-step call. Read the monotonic clock and Windows
`QueryThreadCycleTime` around only that call. Check one JIT entry, 60
returned steps, CPU and frame signatures, instruction and cycle counts,
sample count and all three full digests against the original VM/JIT
records. The cycle counter is thread accounting, not a hardware cache
counter. Keep diagnostics and machine dumps out of these timings.

The original 27.3% and 30.1% differences did not repeat as steady
real-ROM costs. In a randomized diagnostic build with four processes
and four calls per ROM per configuration, unchanged value took
1.0435/1.0968 versus ordinary 1.0044/1.0681 ms per step. One ordinary
process alone reached 1.2624/1.2953. The old samples lack the individual
load, placement and scheduling traces needed to apportion their time.

**Separate the return from its caller.** The single-opcode JMP control
above never executes the changed helpers. Three randomized fresh processes
per configuration, four calls each, gave these pooled medians in ms per
step. Change one factor at a time in the same release probe. For placement
alone use Cranelift's 8 MiB arena in the probe, leaving all instructions
and function sizes unchanged apart from relocation. For dispatch alone
fuse the nine switches in the large caller, first keeping the frontend's
range splitting, then filling the gaps with the original default.

| JMP only | Ordinary | Value |
| --- | ---: | ---: |
| Original | 0.889 | 1.188 |
| Placement only | 0.761 | 0.765 |
| Merge only | 0.835 | 1.174 |
| Merge and fill only | 1.161 | 1.153 |
| Placement, merge and fill | 0.731 | 0.740 |

The same value image shape yielded process medians from 0.863 to 1.193
in the original control. Changing placement alone removed a large gap
even with no product transfers. Changing dispatch alone could slow the
ordinary control. This identifies sensitivity to generated code layout
and dispatch. It does not identify a particular cache or predictor event.

## Register return experiment

At `f5ceddbad`, isolate the return convention from the preceding dispatch
and placement changes. Keep this as a measurement, with no production
ABI change. Use the same machine, toolchain, release profile, warm Cargo
cache, default jobs, CPU 10 and ROM checks as above. Randomize on/off
order within each process pair using one executable and identical KBC.
Select the variant before JIT compilation. Time execution separately
from loading, assembly, verification and media.

Cranelift 0.137.5 [x64 return registers](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/isa/x64/abi.rs)
let the private Fast convention use RAX for data and RDX for control.
[Rust 1.90 x86-64 ABI classification](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_target/src/callconv/x86_64.rs)
also groups small aggregate fields by register capacity. Kagari must
preserve the failure origin, pending-frame protocol and Runtime's
canonical words. The isolated backend omitted the reply pointer only
for framed private cores returning two root-free components each
fitting a 32-bit lane. It joined the zero-extended low bits and the
second lane shifted left by 32. The private caller unpacked the word
on success. The C adapter and published-frame finish path reconstructed
the two original words, including signed i32 extension. Failure retained
the original trap payload. Exported leaves and fallback calls kept the
existing handoff. The cold path still needs stack space.

**Isolate a surviving call.** Generate a checked release value pair.
For nonnegative `i`, return `((i & 1023) - 512, (i & 1) == 0)`.
For negative inputs call the same helper on `-i` and negate the low
field. For the integer pair use `(i & 1) - 1` and test for -1.
Call with `-(i + 1)` in a loop starting at zero. Subtract the low
field when the flag is true and add it otherwise. The one-field controls
subtract the low field unconditionally or subtract one only on true.
All four sums must equal `-n / 2` for n a multiple of 1024. Check
signed boundary inputs, the overflow at `i32::MIN`, fault location and
successful reuse after the trap against the VM. In separate builds with
`jit-entry-counts`, confirm one outer entry and 4,194,304 private calls
per batch under normal inlining. Positive inputs alone allowed full
inlining and gave just one entry, so exclude those timings.

Median of six process medians, each from seven batches after warmup.
Each of the six paired comparisons improved for each row. Times cover
the loop and caller as well as the callee.

| Fields consumed | Pointer ns/iteration | Register ns/iteration | Reduction |
| --- | ---: | ---: | ---: |
| i32 and bool | 2.3515 | 2.2228 | 5.5% |
| Two i32s | 2.3828 | 2.2052 | 7.5% |
| Low i32 only | 2.4904 | 2.3239 | 6.7% |
| Flag only | 2.3117 | 2.1893 | 5.3% |

**Application check.** Five process pairs with five fresh actors per
ROM per process gave the following pooled medians. The unchanged
ordinary and GB controls used two pairs each. Every state and media
comparison passed. The separate counter build gave 10,383,299 and
10,361,251 total native entries including the outer call for value and
tuple in both modes.

| Input | Pointer ms/step | Register ms/step |
| --- | --- | --- |
| Value | 0.9235 / 0.9471 | 0.9169 / 0.9406 |
| Tuple | 0.9143 / 0.9319 | 0.9126 / 0.9351 |
| Indexed LDA then JMP | 0.7301 | 0.7208 |
| JMP alone | 0.7434 | 0.7447 |
| Ordinary | 0.9131 / 0.9420 | 0.9044 / 0.9317 |
| GB | 0.3424 / 0.3266 | 0.3416 / 0.3239 |

The indexed loop improved in all five pairs. Neither real value ROM
improved consistently. Paired changes ranged from -3.3% to +2.6% and
-2.8% to +3.8%. Even the ordinary control moved by about 1% with
unchanged code sizes. The value image shrank from 1,503,996 to
1,502,877 B, including a 1,096 B reduction in the dispatch core.
The diagnostic VCode for `addr_absx` replaced the two reply stores
with shift and OR. At the measured mixed-loop delta of 0.129 ns, a
hypothetical 14,120 calls would save about 1.8 µs over 60 steps.
This scale estimate cannot predict a different caller's register
pressure or layout. The experiment supports a local benefit for frequent
surviving calls. It leaves the small residual real-ROM gap unexplained.
A production change would need the shared handoff owner to select the
representation and dedicated published-return, reentry and reload
coverage. Keep the current contract pending broader evidence.
