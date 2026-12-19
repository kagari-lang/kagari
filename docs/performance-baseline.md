# Performance Measurements

## Managed JIT on M1 Max, 2026-12-14

The [JV07 comparison](jit-v2-architecture-design.md#jv07-final-evidence)
uses clean `c3f7c69a7` and `fa09851ee`, macOS 26.6.2 ARM64,
Rust 1.100.0, Cranelift 0.137.1, Zulu 17.0.7+7, PUC Lua 5.4.9,
release defaults, normal GC and automatic cancellation disabled.
Run `uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit`.
Both sessions used identical full-scale KBC. Final preparation rebuilt
14 products. First session hit all caches. Two rounds of sequential
fresh processes, two warmups and three samples. These geometric means
use paired round ratios with equal case weights.

| Cases | Lua/VM | VM/JIT | Lua/JIT | Java -Xint/JIT | JIT/Java default |
|---|---:|---:|---:|---:|---:|
| Micro (9) | 1.105 | 3.823 | 4.224 | 4.958 | 6.079 |
| Macro (5) | 1.068 | 2.134 | 2.279 | 2.772 | 10.823 |
| All (14) | 1.092 | 3.104 | 3.389 | 4.028 | 7.470 |

Final JIT beat VM in 14, Lua in 13 and default Java in zero. All
final probes used only native script frames. In the [independent
pair](jit-v2-architecture-design.md#independent-full-scale-pairing),
JIT improved 13.932× including the old mixed DeltaBlue route or
14.230× on the 13 pure pairs. VM slowed about 1.7% overall. The
[matched forms](jit-v2-architecture-design.md#matched-controls-and-abstraction-costs)
show far smaller overheads for local abstractions, with additional
compilation time and code size. See the [extended Java warmup](jit-v2-architecture-design.md#longer-java-warmup)
before extrapolating. No current AOT or non-Apple result is implied.

Historical commands below describe the test layout at their recorded revisions.
In particular, `kagari-lua-benchmark`, the old standalone benchmark and profiling
commands, and `target/lua-comparison/` refer to those checkouts, not current tools.
For new measurements use the [benchmark CLI](../benchmarks/README.md) and its
`kagari-bench` worker. Current command examples do not imply a rerun.
TP05-TP09 moved ordinary integration suites into source; use the qualified library
filters in [the testing guide](testing.md) for current code. Old timing samples
are not measurements of the consolidated harnesses. CM00-CM04 also moved VM
execution/tests into kagari-runtime; historical kagari-vm labels below refer to
their recorded revisions, not a current workspace package.

The subsequent TC00 test-ownership correction moved provider-dependent targets
to kagari-stdlib. The historical `library_measurements` sorting workload and its
v1 primitive/callback routes belong to `328797b10^`; the current Vec
microbenchmark does not substitute for those samples. The
[NC05 collection baseline](#frozen-original-collection-baseline-windows-2026-12-10)
records the restored `arrays` and `maps` against Lua on Compact, with unchanged
sources, sizes and checksums. Runtime's
provider-independent workload is now `cargo test -p kagari-runtime
--release --test core_calls core_only_script_and_native_calls -- --ignored
--nocapture --test-threads=1`. The recorded measurements below remain specific
to their recorded images and setup, not reruns of the renamed harness.

This page retains measurements needed for the open test-cost, interpreter
performance and architecture follow-up work. Each result applies to its recorded revision and environment,
not automatically to current HEAD. Superseded checkpoint reports live in Git
history; compiler, startup and execution measurements remain separate.
Historical result labels retain `kagari-embed`; current commands and source links
use the renamed `kagari` SDK. The pre-FA05 HIR campaigns likewise retain their
original package names and harness paths. For current analysis benchmarks in
`kagari-analyzer`, see the [frontend benchmark guide](frontend-benchmarks.md).
Neither relocation reruns or revalidates the recorded measurements.

Keep workloads, hashes, environment and timing scope together. Allocation requests
are not RSS; compilation/setup and execution are separate. Small differences are
not significance claims, and local correctness does not imply GitHub CI or Lua parity.
Use [AWFY](../benchmarks/suites/awfy/README.md) for an aggregate across languages.
Matched comparisons keep their own estimators and units.

## Rust SDK call and installation costs

The December 14, 2026 Windows comparison used an Intel Core i7-10700F
(16 logical processors), rustc 1.100.1 MSVC, Cargo dev with opt-level 1,
default build parallelism, a single synchronous interpreter actor and no
JIT. The comparison uses independent path consumers with default features
disabled, `source` enabled, and `cancellation` either off or on. The new
consumer also enables `derive` for the DTO sample. The baseline at
`5af16022f` includes only the limits rename. It calls Runtime directly.
The new consumer uses the [SDK surface](spec/embedding-api.md) and the
same Runtime call path as a direct user.

Each process warmed each operation once. Record median elapsed time per
operation over five batches, then the median of three process runs per
configuration, alternating checkout order. Black-box inputs and results.
Count Rust allocation requests through a System allocator wrapper with a
relaxed atomic counter. These timings include that bookkeeping. They do
not measure retained memory, GC heap bytes or a production release build.
The [add fixture](../crates/kagari/tests/fixtures/sdk/add.kgr) used the same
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
three-argument `call` or today's `call_with_cancel`. Scalar inputs were
`(3i32, 4i32)` or the corresponding borrowed `Value` slice. The warm
binding and repeated scalar paths averaged zero allocator requests except
for one per old fresh token. The first implementation also allocated once
per default call and twice more for dynamic argument vectors.
[Cancellation state](../crates/kagari-base/src/cancellation.rs) now uses
[Rust 1.100.1 OnceLock](https://doc.rust-lang.org/1.100.1/std/sync/struct.OnceLock.html)
for each independent scope. Sharing or cancelling the token can allocate.
[Dynamic preparation](../crates/kagari-runtime/src/api/runtime/dynamic.rs)
keeps four inputs inline, with fallible spill and explicit temporary roots.

At `981523fee` reused-token calls took 165 and 167 ns respectively. The
consumer's LLVM IR (`cargo rustc -- --emit=llvm-ir`) still invoked fallible
scalar preparation twice and iterated a mapped array to borrow the results.
Inlining the direct carriers and projecting the fixed tuple positions lets
the downstream consumer specialize those operations. The same ownership
and error path remains for managed values. The final difference from the
direct baseline was 3–4 ns on this machine. These observations apply to
this small fixture and compiler profile.

For the [one-field Score](../crates/kagari/tests/fixtures/sdk/values/provider.kgr)
use the three bindings in [the value integration test](../crates/kagari/tests/sdk_values.rs).
With 10,000 calls per batch, owned echo measured 2,142 / 2,212 ns
(off / on, 17.004 allocations on average). Passing a previously rooted
Score by reference and dropping the returned lease measured 459 / 471 ns
(2 allocations). A final `read_root` snapshot measured 904 / 904 ns
(8 allocations). For N calls on an existing root include N lease operations
and one snapshot. Creating a fresh root costs extra. The retained identity
has different semantics from N copies.

**Build and storage.** Independent cold target directories with cached
dependencies took 4m01s before and 3m26s after for the initial off-policy
dev builds. Other Cargo builds ran concurrently. Those one-off observations
predate tuning and cannot establish a build speedup. Final off-policy probe
executables measured 16,424,448 and 16,842,240 bytes respectively. The new
probe also exercised dynamic and derived DTO calls. Neither probe enabled
Std. At `4de7dc9ed`, math-only embedded one 751,358-byte Std KBC. All six
[Std group products](../crates/kagari-stdlib/image) totaled 5,493,988 KBC bytes
versus 1,598,765 bytes for the previous combined product, excluding maps.
Each group carried a verifiable prerequisite closure. The independent
consumers in [check_features.py](../scripts/check_features.py) verify which
products are actually present in math-only and full builds.

## Modular bytecode measurements

MB00 (`4de7dc9ed`) → MB06 (`d585c4a5a`). The six Std groups alone fell from
5,493,988 to 1,358,629 KBC bytes (75.3% smaller). Counting Core/Alloc once,
platform KBC bytes fell 69.1% for Full and 53.7% for Math. The Full host
shrank 3,678,208 bytes. The Core-only host grew 456,704 bytes despite a
smaller image. Hosts include linker and codec code.

| Platform | KBC bytes | Map bytes | Frame + directory | Manifest | Local data | Module/function records |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Core + Alloc | 702,643 → 553,162 | 19,139 | 4,916 | 68,785 | 479,461 | 18/104 → 18/104 |
| Plus Math | 1,454,001 → 673,691 | 22,594 | 5,152 | 148,652 | 519,887 | 39/208 → 22/105 |
| Plus JSON + Collections | 3,040,412 → 1,348,358 | 19,966 | 11,475 | 290,488 | 1,046,395 | 73/464 → 40/244 |
| Plus JSON + Random + Collections | 4,029,741 → 1,632,842 | 20,125 | 12,913 | 386,576 | 1,233,353 | 101/605 → 51/268 |
| Plus all six groups | 6,196,631 → 1,911,791 | 23,912 | 13,620 | 605,659 | 1,292,512 | 160/921 → 59/275 |

MB06 counts stored bytes and records including bootstrap clients. All images together resolve to 40 distinct module
and 245 concrete function identities. Some identities have multiple concrete encodings. Compare section digest sets
pairwise across the seven platform images and against both generations of each MB06 package and application. All
intersections were empty. Aligning bootstrap optimization with consumer lowering raised Full's reused record count
from 19 to 157 of 293. Searching required groups for matching specializations raised it to 193.

| Root | Stripped package bytes with deps | Application bytes | Resolved modules/functions | Supplied by platform | Source-free host PE bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 2,285 → 2,055 | 2,055 | 1 / 2 | 0 / 0 | 7,524,864 → 7,981,568 |
| Math | 692,965 → 187,932 | 187,932 | 38 / 105 | 17 / 103 | 8,467,968 → 8,292,352 |
| JR | 1,212,241 → 568,963 | 568,963 | 46 / 238 | 17 / 182 | 11,052,032 → 9,260,032 |
| Full | 1,287,882 → 685,595 | 685,595 | 51 / 242 | 17 / 176 | 13,362,688 → 9,684,480 |
| Diamond | 1,192,624 → 502,059 | 501,462 | 48 / 232 | 17 / 226 | JR host |
| Host | 3,667 → 3,396 | — | 3 / 2 | 0 / 0 | Core host |

Diamond's 475,947-byte root imports 8,246, 9,620 and 8,246 bytes. One edit changed one module's constant table. 36
of 37 local records (363,031 bytes) were unchanged. The successor still decoded, relocated and verified all 48
modules and 232 functions before publication.

**Workloads.** Give each root a public `probe() -> u64` returning 42 and `fn main() -> i32 { probe(); 1 }`. Use
`memory:///main.kgr` for loose files. Core returns the literal. Math calls `gcd(84i64,42i64)`. Host calls
`application::inventory::bonus(41u64)` registered as an increment. JR follows the
[JSON and Random fixture](../crates/kagari/tests/fixtures/sdk/random.kgr), returning shuffled length + 39. Full
replaces 39 with `gcd(78i64,39i64)`. The diamond uses four 1.0.0 packages with `src/lib.kgr` roots. Server sums
combat and loot scores. Each calls `rules::mb_identity(rules::points())` from `../rules`, sharing one concrete
generic body. Points returns 21 on parsing JSON `"1"`, zero otherwise. Increment the literal in Core, Host or Rules,
or add one to each other result.

**Method.** Windows 10 Pro 19045, i7-10700F (8C/16T), 64 GiB, Rust/Cargo 1.100.1 x86_64 MSVC. Build the temporary
probe with `cargo build --locked --offline -p kagari --bin mb --no-default-features`, dev O1, default jobs, cached
dependencies. Add `source,stdlib` for emission. Build separate hosts with no features, `std-math`,
`std-json,std-random` or `stdlib`. Diamond installs JSON plus Collections on JR. Check embedded images and maps in
instrumented PE files excluding PDBs. One interpreter actor, default limits, cancellation disabled. Medians (min–max
where shown) of five fresh processes per workload, rotating workloads, alternating versions, warm filesystem,
excluding build and launch. Start each pair below 38% sampled CPU usage. Background builds may still affect spread.

| Root | Check ms | Lower + verify ms | Pack ms | Write µs | Read µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 62.4 → 58.2 | 1.37 → 1.23 | 0.11 → 0.139 | 445 → 354 | 130 → 139 |
| Math | 183 → 204 | 170 → 177 | 23.5 → 28.4 | 598 → 468 | 397 → 185 |
| JR | 364 → 373 | 341 → 334 | 44.2 → 55.6 | 878 → 666 | 658 → 417 |
| Full | 419 → 408 | 347 → 341 | 50 → 60.1 | 970 → 715 | 502 → 256 |
| Diamond | 359 → 347 | 320 → 329 | 46.1 → 58.1 | 841 → 1430 | 512 → 482 |
| Host | 59.2 → 58.7 | 1.42 → 1.46 | 0.138 → 0.19 | 353 → 373 | 137 → 141 |

In a fresh session time initial `compile_source` or `compile_package`, default `prepare`, then `from_verified` and
`to_bytes` → `to_packages`. Compare root bytes with stripped `export`. Diamond `ProjectInputs::load` took 2.11 → 2.1
ms separately.

| Root | First install ms | Repeat install ms | First load ms | Repeat load ms | Stage ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 64.2 (62.9–76) → 73.4 (72.3–87.2) | 1.86 → 1.81 | 0.407 (0.398–0.653) → 0.528 (0.5–0.709) | 0.327 (0.225–0.498) → 0.345 (0.308–0.445) | 0.278 (0.264–0.305) → 0.376 (0.338–0.583) |
| Math | 129 (128–151) → 151 (148–165) | 2.85 → 2.91 | 75.4 (72.7–78.9) → 87.5 (84.5–94.1) | 73.1 (70.9–77.6) → 84.8 (79.6–90) | 85.2 (83.6–100) → 98.2 (96–99.9) |
| JR | 371 (357–412) → 403 (384–428) | 5.1 → 4.68 | 146 (134–188) → 184 (164–244) | 148 (140–156) → 165 (164–229) | 168 (152–178) → 178 (175–256) |
| Full | 554 (547–611) → 619 (582–659) | 6.88 → 7.04 | 145 (141–151) → 173 (171–198) | 151 (140–157) → 174 (169–232) | 164 (158–212) → 196 (188–219) |
| Diamond | 298 (278–315) → 297 (294–307) | 3.99 → 4.04 | 146 (136–155) → 166 (162–181) | 138 (132–143) → 175 (156–186) | 158 (151–164) → 193 (182–201) |
| Host | 67.6 (65–85) → 75.1 (70.9–82.1) | 1.97 → 1.97 | 0.588 (0.528–0.615) → 0.71 (0.653–0.867) | 0.391 (0.335–0.46) → 0.541 (0.439–0.628) | 0.385 (0.372–0.404) → 0.509 (0.492–0.597) |

Use `load_bytes` → `load` with explicit dependencies. After the call batch repeat construction, then load again on
the original engine. This historical control staged a full replacement and reused the same handle and actor. Live updates now use [patches](spec/bytecode/patches.md).
Diamond returned 44 and the rest 43. Host failed to link without `bonus` and application packing rejected the custom
service.

| Root | Decode ms | Verify ms | Reader ms | Link ms | First µs | Steady µs | Publish µs | Next call µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Core | 0.0458 → 0.108 | 0.0773 → 0.0781 | 0.188 → 0.278 | 0.0396 → 0.0586 | 22.6 → 21.8 | 0.209 → 0.215 | 3.9 → 3.1 | 7.8 → 10.3 |
| Math | 10.7 → 15.7 | 39.9 → 40.8 | 61.3 → 69.1 | 11.5 → 12.1 | 29.1 → 27.3 | 0.273 → 0.273 | 937 → 871 | 289 → 266 |
| JR | 20.3 → 37.8 | 74.6 → 78.2 | 118 → 141 | 19.6 → 20.5 | 124 → 118 | 20.6 → 19.3 | 1340 → 1400 | 467 → 558 |
| Full | 21 → 41.7 | 89.6 → 82.1 | 131 → 147 | 22.9 → 24.2 | 114 → 131 | 20.1 → 24.5 | 1430 → 1680 | 437 → 697 |
| Diamond | 18.8 → 38.1 | 74.3 → 82 | 117 → 139 | 18.5 → 21 | 96.2 → 86.4 | 5.28 → 5.28 | 1410 → 1720 | 365 → 550 |
| Host | 0.0672 → 0.162 | 0.121 → 0.121 | 0.231 → 0.34 | — | 28 → 28 | 0.252 → 0.27 | 3.4 → 4.7 | 7.8 → 10.5 |

Time one bound call, then 10,000 black-boxed calls on Core, Math and Host or 100 otherwise. Report per call.
Separately time `wire::decode` → `archive::decode` including relocation, then `VerifiedCompactProgram::new` and
Runtime `link` except for SDK-only Host. Artifact reading includes verification and canonical encoding. Times
overlap.

| Root | Install KiB | Load KiB | Staged KiB | Released at publish / next call KiB |
| --- | ---: | ---: | ---: | ---: |
| Core | 4526/7207 → 3834/5545 | 5/27 → 6/29 | 5/27 → 6/29 | 3/2 → 4/2 |
| Math | 8969/11648 → 7609/9303 | 1635/5518 → 1702/5903 | 1635/7717 → 1701/8023 | 1404/219 → 1425/258 |
| JR | 26183/30027 → 21151/23993 | 2438/12094 → 2633/13489 | 2438/12537 → 2611/13469 | 1919/493 → 1963/604 |
| Full | 39245/41947 → 32153/33869 | 2597/12387 → 2796/13851 | 2596/13138 → 2772/13835 | 2066/504 → 2111/617 |
| Diamond | 19987/27263 → 16041/20498 | 2417/11562 → 2603/12454 | 2416/12244 → 2585/12877 | 1911/478 → 1955/587 |
| Host | 4526/7208 → 3834/5547 | 8/39 → 9/43 | 8/39 → 9/43 | 6/2 → 6/2 |

Retained / peak heap above each starting point using the
[counting allocator](../crates/kagari/examples/architecture_baseline/memory.rs) with a relaxed atomic high-water
mark. Timers include accounting. Publication leaves a snapshot on the old actor until the next call. Excludes mapped
files, stack, allocator slack and OS caches.

**Diamond application.** Starting from a prepared artifact, packing took 32.7 (28.9–48.3) ms, reading 321 (273–326)
µs, initial load 162 (158–239) ms, repeat load 176 (159–198) ms and staging 177 (173–191) ms. Both delivery kinds
had equal verified fingerprints and the same result before and after publication.

**Regression.** Full's smaller input saved 246 µs in file reads while median repeat load grew 23 ms. Its isolated
decode moved from 20.2–23.8 to 39.4–53.3 ms. The reader now expands a compressed manifest, decodes per-record
definitions, checks canonical local bytes and resolves symbolic imports. The individual costs remain unisolated.
Installed record seals avoid some re-encoding, but verification and linking still consume the entire graph. A change
to one module gets no proportional staging benefit. Full's steady sample spans 19.7–25.3 µs versus 19.8–20.4
previously. It cannot isolate an interpreter change.

## Bytecode size and loading

The [modular bytecode workloads](#modular-bytecode-measurements) above compare MB00
(`4de7dc9ed`) with the initial modular reader. BL00 reproduces that reader at
`80354d108`. BL06 uses the same inputs against the revised compiler and reader from
the 2026-12-14 19:35 UTC+8 working tree. The measured candidate uses the final
layout. Later changes to unordered text map handling and rejection of out-of-order
export names are outside this snapshot.
The Diamond workspace path is fixed within this comparison. Path-dependent source
identities make its BL00 package 39 bytes larger than the earlier run.

### Deployment and reuse

Report decimal file bytes. Compile one loose document as `memory:///main.kgr`
with SDK `source,stdlib`, default release lowering, stripped source, once with Core
and once with `with_stdlib()`. Load both outputs and call `add(19, 23)` for 42.
One exports `pub fn add(a: i32, b: i32) -> i32 { a + b }`. The Use control adds an unused
`use core::cmp::PartialOrd;`. Small and Many add `step1` through `step9` or
`step99`, returning the argument plus the suffix. Ten imports `PartialOrd` and
exercises arithmetic, comparisons, a loop and recursive Fibonacci.

| Stripped files | BL00 bytes | BL06 bytes | Ceiling |
| --- | ---: | ---: | ---: |
| One, Core / Full | 1,466 / 677,890 | 486 / 486 | 500 |
| Use, Core / Full | 72,492 / 677,890 | 487 / 487 | Control |
| Small, Core / Full | 7,994 / 685,512 | 1,273 / 1,273 | Control |
| Ten, Core / Full | 81,546 / 687,381 | 1,643 / 1,643 | Control |
| Many, Core / Full | 72,147 / 748,380 | 8,347 / 8,347 | 15,000 |
| Core | 2,055 | 633 | Control |
| Math | 187,932 | 3,341 | 5,000 |
| JR | 568,963 | 44,932 | 50,000 |
| Full | 685,595 | 47,618 | 50,000 |
| Diamond | 502,098 | 44,989 | 50,000 |
| Diamond application | 501,515 | 44,007 | 50,000 |
| Host | 3,396 | 893 | Control |

One Full returned 42 on a Core engine and on a separate source-free
Core host built with `--no-default-features`. One, Use, Small, Ten
and Many each produced byte-identical files across both selections. All listed
size ceilings were met. Full fell 93.1% as a standalone file. Counting the
complete instrumented host once plus one Full file gives 10,370,075 → 7,357,954
bytes, a 29.0% reduction in that deployment.
The host probe checks each selected KBC and map as a contiguous byte string in
the instrumented MSVC PE file. The PE already includes those products. Report
selected images separately to show costs in hosts sharing an installation.
Diamond selects JSON and Collections on a JR host. Host uses the Core binary.

| Selection, BL00 → BL06 | Image bytes | Maps | Stored manifests in images | Host PE bytes |
| --- | ---: | ---: | ---: | ---: |
| Core | 553,162 → 77,221 | 19,139 | 68,785 → 26,949 | 7,981,568 → 6,729,728 |
| Math | 673,691 → 112,303 | 22,594 | 148,652 → 57,560 | 8,292,352 → 6,936,064 |
| JR | 1,632,842 → 241,661 | 20,125 | 386,576 → 142,098 | 9,260,032 → 7,073,792 |
| Full | 1,911,791 → 333,274 | 23,912 | 605,659 → 227,992 | 9,684,480 → 7,310,336 |
| Diamond | 1,348,358 → 202,111 | 19,966 | 290,488 → 105,009 | 9,260,032 → 7,073,792 |

The seven-image Full selection meets the 500,000-byte ceiling. Of the 333,274
bytes, 227,992 are stored manifests. Sum each image once. Provider maps add
23,912 bytes. Check Core, Math, JR and Full feature sets in separate binaries.

The Core host increase from 7,524,864 bytes to 7,981,568 bytes at BL00 has two
main causes. MB00's instrumented host contains two copies of the 702,643-byte
Core image. BL00 contains three copies of the smaller 553,162-byte image.
These copies alone explain 254,200 extra bytes. `.text` grew by 160,256 bytes.
The rest is 36,616 bytes of other sections and alignment. The probe itself
accesses the image directly, so copy counts describe these exact builds.

| Core host | KBC copies × bytes | .rdata B | .text B | Archive B | Compression B | Codec B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| MB00 | 2 × 702,643 | 2,753,024 | 4,534,784 | 0 | 0 | 377,839 |
| BL00 | 3 × 553,162 | 3,043,840 | 4,695,040 | 54,723 | 2,574 | 379,079 |
| BL06 | 1 × 77,221 | 1,526,784 | 4,947,968 | 53,655 | 0 | 589,349 |

Use PE raw section lengths. Enumerate function ranges in the matching PDB with
DbgHelp, count each covered byte in `.text` once in ascending address order,
and group symbol names by first matching substring. Archive includes
`kagari_bytecode::wire::archive` with linking and relocation. Compression
matches `lz4_flex`. Codec matches remaining `kagari_bytecode::wire`, `bincode`
or `serde`. Optimizer inlining and shared generic instances limit attribution.
Zero means no separately named range. BL06's instrumented hosts contain each
selected image and map exactly once. The Core image's single static address
and reduced payload more than offset a further 252,928 bytes of `.text`.
Within the symbol-based estimate, the codec group grew by 210,270 bytes.

Independently enumerate each verified graph's logical records after local
relocation and canonical encoding. Intersect their exact bytes with all
physical records in the selected images, without calling supplier selection.
A required record is borrowed if absent from the union of all local files.
Match counts and bytes each use distinct, uncompressed records. BL06 counts
module contracts and realizations separately. Unused counts selected records
absent from the graph. New counts generic instances whose concrete identity
is absent. Missing counts the other absent identities. Changed counts known
identities with different record bytes.

| Records / bytes | Borrowed | Equivalent | Unused | New | Missing | Changed |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Math BL00 | 120/475,669 | 120/475,669 | 7/44,218 | 0/0 | 17/55,304 | 3/45,889 |
| JR BL00 | 199/564,849 | 199/564,849 | 120/668,504 | 2/2,497 | 17/131,145 | 63/289,513 |
| Full BL00 | 193/543,561 | 193/543,561 | 141/748,951 | 2/2,497 | 17/134,174 | 78/392,620 |
| Diamond BL00 | 243/619,980 | 243/619,980 | 41/426,415 | 0/0 | 17/124,974 | 10/212,334 |
| One Full BL00 | 193/543,561 | 193/543,561 | 141/748,951 | 0/0 | 17/134,174 | 78/392,449 |
| Math BL06 | 2/9,294 | 2/9,294 | 147/133,777 | 0/0 | 0/0 | 0/0 |
| JR BL06 | 233/195,382 | 233/195,382 | 80/44,842 | 2/876 | 0/0 | 18/9,336 |
| Full BL06 | 235/204,676 | 235/204,676 | 101/49,182 | 2/876 | 0/0 | 18/9,336 |
| Diamond BL06 | 224/192,195 | 224/192,195 | 76/43,966 | 0/0 | 0/0 | 17/8,057 |

Core and Host have no equivalent supplier records in either version. All Core
image records go unused in these packages. One Full in BL06 likewise requires
no platform record despite having 336 records (253,858 logical bytes) available.
The application uses exactly Diamond's records. BL00's missing identities are
the prelude and 16 common Std re-exports. BL06 no longer requires them here.
Full's remaining changed rows are two module realizations (Vec and Random)
and 16 generic Vec bodies. The two new specializations are one each from
Vec and Random. Equivalent-record reuse alone would hide these costs.

### Installation, loading and retirement

Use the same Windows host, Rust/Cargo 1.100.1, workspace dev O1, default jobs,
features and allocator as [MB06](#modular-bytecode-measurements). Run one
interpreter actor with default limits. Warm file caches, rotate workloads and
alternate builds in five fresh-process rounds, starting each group below
38% sampled CPU. Installation is the first engine construction in a process.
Repeat construction uses the same profile after a successful call batch.
Repeat load reuses the original engine. Stage the changed generation from
memory and publish before calling the same handle again. Assert 42 initially
and 44 after update for Diamond, 43 elsewhere. The application row uses
Diamond as a single KAPP. Exclude build and process launch. Report medians
and min–max for the four acceptance operations. A concurrent build started
during the first Full group despite the CPU admission threshold.

| Workload | First install ms | First load ms | Repeat load ms | Stage ms |
| --- | ---: | ---: | ---: | ---: |
| Core MB00 | 63.3 (62.3–66.3) | 0.419 (0.394–0.420) | 0.247 (0.226–0.299) | 0.273 (0.255–0.283) |
| Core BL00 | 71.4 (70.3–79.8) | 0.497 (0.480–0.582) | 0.399 (0.274–0.442) | 0.359 (0.307–0.601) |
| Core BL06 | 55.7 (52.9–64.6) | 0.443 (0.436–0.463) | 0.234 (0.215–0.334) | 0.268 (0.255–0.289) |
| Math MB00 | 140 (124–165) | 76.4 (68.3–85.7) | 75.8 (67.8–92.4) | 85.4 (83.2–96.3) |
| Math BL00 | 181 (141–199) | 87.5 (79.1–108) | 88.1 (81.0–97.7) | 99.8 (90.0–163) |
| Math BL06 | 113 (106–151) | 3.83 (3.69–6.33) | 3.30 (3.12–5.96) | 3.79 (3.60–6.46) |
| JR MB00 | 382 (352–573) | 148 (124–234) | 156 (126–236) | 168 (144–269) |
| JR BL00 | 397 (367–548) | 163 (154–179) | 174 (153–176) | 181 (170–210) |
| JR BL06 | 310 (277–545) | 99.2 (94.4–161) | 100 (89.9–160) | 118 (109–168) |
| Full MB00 | 559 (545–580) | 146 (136–150) | 142 (131–146) | 160 (157–171) |
| Full BL00 | 657 (550–778) | 182 (161–265) | 183 (162–290) | 196 (180–342) |
| Full BL06 | 454 (405–591) | 104 (95.7–308) | 97.7 (95.1–226) | 120 (107–328) |
| Diamond MB00 | 329 (268–524) | 151 (127–207) | 152 (124–214) | 159 (146–210) |
| Diamond BL00 | 316 (282–511) | 159 (152–287) | 160 (149–253) | 182 (169–259) |
| Diamond BL06 | 224 (214–340) | 106 (87.3–173) | 101 (86.7–169) | 129 (104–202) |
| Host MB00 | 67.9 (62.8–328) | 0.552 (0.530–1.08) | 0.591 (0.316–0.952) | 0.678 (0.376–1.27) |
| Host BL00 | 77.0 (70.5–205) | 0.781 (0.681–1.41) | 0.586 (0.480–1.08) | 0.581 (0.495–1.21) |
| Host BL06 | 58.4 (53.1–159) | 0.583 (0.543–1.26) | 0.426 (0.364–1.00) | 0.409 (0.389–0.937) |
| Application BL00 | 284 (284–285) | 154 (151–156) | 149 (145–156) | 171 (168–179) |
| Application BL06 | 211 (209–214) | 89.3 (87.6–93.5) | 91.0 (86.6–94.3) | 102 (99.5–120) |

Each ratio is the median of five within-round BL06/reference pairs. Values at
or below 1.00 before rounding meet the median target. Use MB00 for packages
and BL00 for the application.

| Workload | Install | First load | Repeat load | Stage |
| --- | ---: | ---: | ---: | ---: |
| Core | 0.849 | 1.089 | 1.019 | 1.002 |
| Math | 0.853 | 0.054 | 0.044 | 0.044 |
| JR | 0.811 | 0.689 | 0.679 | 0.703 |
| Full | 0.806 | 0.705 | 0.724 | 0.759 |
| Diamond | 0.803 | 0.686 | 0.677 | 0.723 |
| Host | 0.833 | 1.056 | 1.052 | 0.887 |
| Application | 0.742 | 0.586 | 0.591 | 0.598 |

The early Full and Diamond rounds overlapped background work. Repeat those
cases and the sub-millisecond Core and Host cases in five additional alternating
pairs against MB00. Keep this second sample separate.

| Repeat | Install ms | First load ms | Repeat load ms | Stage ms |
| --- | ---: | ---: | ---: | ---: |
| Core MB00 | 62.6 (62.5–79.5) | 0.402 (0.393–1.008) | 0.217 (0.206–0.319) | 0.251 (0.247–0.444) |
| Core BL06 | 54.5 (52.9–59.1) | 0.423 (0.399–0.460) | 0.303 (0.264–0.331) | 0.274 (0.261–0.289) |
| Host MB00 | 64.6 (62.0–68.6) | 0.554 (0.522–0.597) | 0.404 (0.328–0.576) | 0.387 (0.379–0.515) |
| Host BL06 | 53.7 (52.9–54.3) | 0.564 (0.532–0.639) | 0.377 (0.334–0.379) | 0.386 (0.381–0.399) |
| Full MB00 | 526.8 (520.3–559.2) | 133.1 (132.3–135.2) | 133.2 (132.2–140.4) | 157.8 (151.2–184.0) |
| Full BL06 | 415.9 (406.3–440.1) | 92.9 (91.2–93.2) | 91.6 (89.3–98.8) | 108.6 (105.8–110.3) |
| Diamond MB00 | 262.2 (260.8–292.5) | 128.3 (126.8–129.8) | 126.1 (123.8–127.7) | 143.0 (141.9–144.0) |
| Diamond BL06 | 208.9 (205.6–219.7) | 86.5 (85.9–88.5) | 88.4 (85.4–88.9) | 103.7 (102.6–106.1) |

| Paired BL06/MB00 | Install | First load | Repeat load | Stage |
| --- | ---: | ---: | ---: | ---: |
| Core | 0.854 | 1.016 | 1.269 | 1.078 |
| Host | 0.834 | 1.079 | 0.933 | 0.984 |
| Full | 0.773 | 0.698 | 0.687 | 0.688 |
| Diamond | 0.791 | 0.679 | 0.701 | 0.726 |

Full and Diamond meet each of the four median targets in both samples.
The Diamond application also improves in all four operations against BL00.
Math and JR pass in the main sample. Core remains over MB00 on first and
repeat loads and on staging in the repeat sample. Host first load also
misses. Host repeat load changes direction between samples.

The tiny packages have no borrowed records to amortize directory parsing,
pool decoding, supplier handling or relocation. In the second sample, median
isolated decode rises from 44 to 59 µs on Core and 71 to 86 µs on Host.
Verification changes by at most 2 µs. The complete artifact reader including
fingerprinting takes 183 → 179 µs on Core and 238 → 237 µs on Host. The
reader alone cannot explain the SDK repeat-load difference. Isolate engine
admission, linking and allocation lifetimes on repeated tiny inputs before
deciding whether to specialize that route. The observed deltas are tens of
microseconds and several ranges overlap. Keep these misses open.

Supporting timings compare BL00 → BL06 medians. Sum installation, first load
and first call within each sample, excluding I/O, binding and actor creation.
Calls average 10,000 iterations on Core, Math and Host, 100 elsewhere.
Measure decoding including relocation, verification and Runtime linking
separately after the update. Packaging starts with a verified program.
The single-file application timer uses the already exported Diamond graph
and measures only conversion to KAPP. The artifact reader includes verification so
these diagnostics overlap. Custom Host linking requires the SDK.

| Workload | Check ms | Lower + verify ms | Pack ms | Write µs | Read µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 52.1 → 51.1 | 1.14 → 1.12 | 0.130 → 0.132 | 331 → 323 | 138 → 161 |
| Math | 175 → 178 | 147 → 19.2 | 25.9 → 1.61 | 385 → 348 | 204 → 148 |
| JR | 350 → 344 | 317 → 234 | 52.1 → 32.6 | 641 → 389 | 364 → 146 |
| Full | 392 → 382 | 314 → 241 | 54.2 → 34.2 | 656 → 367 | 331 → 180 |
| Diamond | 341 → 338 | 297 → 230 | 52.0 → 32.2 | 1203 → 1044 | 539 → 454 |
| Host | 58.0 → 57.8 | 1.44 → 1.39 | 0.189 → 0.184 | 335 → 330 | 148 → 151 |
| Application | — | — | 29.0 → 18.7 | — | 306 → 143 |

| Workload | Install + load + first call ms | Repeat install ms | First call µs | Steady µs | Publish µs | Adopt µs |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Core | 71.9 → 56.2 | 1.93 → 1.81 | 20.1 → 22.3 | 0.208 → 0.206 | 4.20 → 2.80 | 12.5 → 7.40 |
| Math | 269 → 117 | 3.18 → 2.90 | 28.9 → 24.5 | 0.283 → 0.280 | 912 → 52.3 | 305 → 20.7 |
| JR | 562 → 411 | 4.86 → 4.99 | 116 → 122 | 19.5 → 19.7 | 1328 → 1291 | 503 → 529 |
| Full | 849 → 571 | 6.98 → 7.21 | 131 → 119 | 20.2 → 21.2 | 1652 → 1412 | 521 → 570 |
| Diamond | 475 → 320 | 3.88 → 4.04 | 86.8 → 92.5 | 5.35 → 5.26 | 1557 → 1272 | 550 → 540 |
| Host | 77.7 → 59.0 | 2.25 → 1.86 | 27.6 → 30.2 | 0.257 → 0.252 | 4.30 → 4.50 | 12.5 → 10.4 |
| Application | 438 → 302 | 3.74 → 3.68 | 80.7 → 79.3 | 5.30 → 5.26 | 1276 → 1161 | 455 → 400 |

| Workload | Decode ms | Verify ms | Link ms | Read and verify ms |
| --- | ---: | ---: | ---: | ---: |
| Core | 0.108 → 0.0593 | 0.0795 → 0.0779 | 0.0683 → 0.0401 | 0.323 → 0.179 |
| Math | 16.0 → 0.656 | 42.0 → 1.28 | 12.4 → 0.736 | 68.6 → 2.53 |
| JR | 36.7 → 14.6 | 77.6 → 62.3 | 20.7 → 16.4 | 138 → 76.1 |
| Full | 39.6 → 12.6 | 85.6 → 52.7 | 21.8 → 18.4 | 147 → 76.6 |
| Diamond | 36.5 → 12.1 | 81.9 → 54.1 | 22.0 → 16.1 | 139 → 78.6 |
| Host | 0.174 → 0.0891 | 0.132 → 0.120 | — | 0.366 → 0.260 |
| Application | 33.3 → 11.3 | 74.6 → 48.7 | 19.8 → 14.6 | 131 → 74.4 |

The system allocator probe counts requested live bytes and peak increase from
entry to each operation. The last two columns give net live changes from just
before staging, after publication and after the actor's next call retires its
old snapshot. The caller holds both input buffers throughout these intervals.

| Workload | Install retained/peak KiB | Load retained/peak KiB | Stage retained/peak KiB | After publish B | After adopt B |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core MB00 | 4,526/7,207 | 5/27 | 5/27 | 2,077 | 345 |
| Core BL00 | 3,834/5,545 | 6/29 | 6/29 | 2,630 | 345 |
| Core BL06 | 3,041/4,003 | 6/24 | 6/24 | 2,630 | 345 |
| Math MB00 | 8,969/11,648 | 1,635/5,518 | 1,635/7,717 | 236,476 | 12,069 |
| Math BL00 | 7,609/9,303 | 1,702/5,903 | 1,701/8,022 | 283,048 | 18,897 |
| Math BL06 | 6,298/7,258 | 135/402 | 122/483 | 10,481 | 772 |
| JR MB00 | 26,183/30,027 | 2,438/12,094 | 2,438/12,537 | 531,265 | 26,631 |
| JR BL00 | 21,151/23,993 | 2,633/13,489 | 2,611/13,469 | 663,415 | 44,958 |
| JR BL06 | 16,140/17,117 | 2,371/5,874 | 2,290/9,171 | 601,883 | 43,217 |
| Full MB00 | 39,245/41,947 | 2,597/12,387 | 2,596/13,136 | 543,439 | 27,216 |
| Full BL00 | 32,153/33,869 | 2,796/13,851 | 2,772/13,837 | 677,067 | 45,687 |
| Full BL06 | 24,744/25,727 | 2,524/6,206 | 2,430/9,651 | 609,742 | 43,616 |
| Diamond MB00 | 19,987/27,263 | 2,417/11,562 | 2,416/12,244 | 516,694 | 27,107 |
| Diamond BL00 | 16,041/20,498 | 2,603/12,454 | 2,585/12,875 | 646,100 | 45,434 |
| Diamond BL06 | 12,240/13,216 | 2,339/5,767 | 2,264/9,053 | 584,568 | 43,693 |
| Host MB00 | 4,526/7,208 | 8/39 | 8/39 | 2,603 | 599 |
| Host BL00 | 3,834/5,547 | 9/43 | 9/43 | 3,300 | 743 |
| Host BL06 | 3,041/4,005 | 9/32 | 9/34 | 3,300 | 743 |
| Application BL00 | 16,041/20,498 | 2,603/12,451 | 2,585/12,875 | 646,100 | 45,434 |
| Application BL06 | 12,240/13,216 | 2,339/5,766 | 2,264/9,051 | 584,568 | 43,693 |

Every installation retained less heap than BL00. The new load and staging
peaks are below MB00 for all six packages. The post-adoption delta remains
larger than MB00 on JR, Full, Diamond and Host. For example, Full retained
43,616 additional bytes, versus 27,216 at MB00 and 45,687 at BL00. This
measures a live-heap change across one update and call. Attribution to old
snapshots or unbounded growth would require a longer ownership trace.

### Warm artifact reader and forced fresh checks

Run a separate, single-threaded reader diagnostic built with `rustc -Copt-level=1`
and the workspace dev dependencies for all six groups. Pre-read the files.
Start one process per case, warm its installed directories with the original
generation, then verify eight artifacts in sequence. Exclude SDK construction,
Runtime linking and execution. Report median ms. Catalog includes module work.
Evidence includes inventory validation and, on the BL06 delivery path,
its commitment. These subintervals overlap.

| Root | Decode | Catalog | Module | Function loop | Evidence | Inventory | Stream | Dense | Hash |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Full BL00 | 38.48 | 52.51 | 35.96 | 1.97 | 18.33 | 7.73 | — | 20.59 | 1.14 |
| Full BL06 | 12.34 | 30.50 | 22.43 | 1.67 | 14.19 | 5.14 | 13.67 | 13.89 | 0.91 |
| Diamond BL00 | 34.56 | 54.99 | 38.28 | 1.98 | 19.02 | 7.21 | — | 21.97 | 1.06 |
| Diamond BL06 | 11.46 | 29.82 | 21.88 | 1.61 | 13.64 | 4.86 | 12.72 | 12.94 | 0.85 |

BL06 streams canonical bytes into the executable fingerprint. After the
timed load, separately encode a dense buffer and hash it with the same
domain and seed. Require exact fingerprint equality. BL00 uses its original
two-step encoding path. These diagnostics separate hash cost from encoding.
The module interval covers declaration verification inside catalog admission,
with BL06 intrinsic checks timed separately below.

| Case | Modules/functions | Intrinsic checks reuse/fresh | Reader reuse ms | Reader fresh ms | Decode ms | Intrinsic ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full unchanged | 23/213 | 1/23 | 73.50 (71.22–74.93) | 80.65 (78.96–83.10) | 12.34 / 15.92 | 0.008 / 3.89 |
| Full body edit | 23/213 | 1/23 | 74.02 (71.80–88.40) | 79.70 (78.58–84.25) | 12.52 / 16.03 | 0.008 / 3.93 |
| Diamond unchanged | 24/207 | 4/24 | 70.10 (68.13–70.81) | 84.16 (74.79–131.60) | 11.46 / 15.06 | 0.021 / 3.81 |
| Diamond body edit | 24/207 | 4/24 | 69.74 (68.15–74.74) | 77.70 (75.58–84.51) | 11.52 / 14.92 | 0.021 / 3.66 |
| Diamond drop JSON | 4/6 | 4/4 | 0.46 (0.45–0.62) | 0.48 (0.46–0.64) | 0.15 / 0.15 | 0.012 / 0.012 |

For the fresh control, force intrinsic validation on every module and canonical
validation on every local or borrowed record, keeping the same decoder and
directory cache. Both modes verify every function and reconstruct the complete
graph. Check each executable fingerprint against its counterpart. Use the
usual successor edits for body changes. For a dependency change replace
Rules' JSON parse with the literal 21 and remove its import. The last two
columns show reuse / forced fresh medians. Reader intervals show min–max.

On Full, the warm reader still spends 30.50 ms in catalog admission, versus
1.67 ms in the function loop. Even eliminating the whole loop would recover
less than the observed difference between reuse and fresh controls. A body
cache would leave the dominant costs in graph checks and reconstruction.

### Browser products

Build both [browser products](../crates/kagari-web/README.md#reproducible-products-and-focused-validation)
with `cargo build --locked --offline -p kagari-web --target wasm32-unknown-unknown --release`,
adding `--no-default-features` for artifact only. Run `wasm-bindgen` 0.2.129
with `--target web`. Compress each final file separately using Node 24.15.0
zlib gzip level 9 and Brotli quality 9. Report raw / gzip / Brotli bytes.

| Product | File | Raw B | gzip B | Brotli B |
| --- | ---: | ---: | ---: | ---: |
| Artifact BL00 | WASM | 8,575,606 | 1,962,487 | 1,241,377 |
| Artifact BL00 | JS | 9,627 | 2,590 | 2,446 |
| Source BL00 | WASM | 18,006,617 | 4,149,748 | 2,692,925 |
| Source BL00 | JS | 11,698 | 3,018 | 2,878 |
| Artifact BL06 | WASM | 6,763,793 | 1,688,654 | 1,167,215 |
| Artifact BL06 | JS | 9,627 | 2,590 | 2,446 |
| Source BL06 | WASM | 16,309,226 | 3,906,935 | 2,634,332 |
| Source BL06 | JS | 11,698 | 3,018 | 2,878 |

Brotli size fell by 74,162 bytes for artifact and 58,593 bytes for source.
Both generated JavaScript files retained their original sizes.

Run five alternating fresh headless Edge 159.0.4402.55 processes per product
and build, with JS, WASM and the Full package fetched into memory first.
Time module import plus WASM compilation and initialization, then
`BrowserSession` construction, `load_artifact`, and `start` plus `drive`.
Check the completed main result equals 1. Total excludes network and browser
startup. Values are medians in ms with observed ranges.

| Product | Init | Session | Load | Start and drive | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| Artifact BL00 | 11.3 (10.4–12.0) | 637.3 (586.9–661.3) | 169.5 (161.6–181.0) | 6.5 (6.2–6.6) | 815.8 (773.3–850.6) |
| Artifact BL06 | 9.0 (8.6–10.1) | 487.7 (478.9–500.5) | 101.7 (96.8–110.3) | 6.5 (6.2–6.8) | 604.9 (590.5–626.7) |
| Source BL00 | 42.7 (17.4–51.0) | 608.1 (593.6–676.2) | 165.0 (160.6–208.1) | 6.3 (6.2–6.5) | 830.5 (779.4–879.1) |
| Source BL06 | 53.4 (19.3–57.5) | 514.3 (498.0–558.8) | 99.8 (98.9–104.1) | 6.4 (6.3–6.6) | 673.3 (622.5–726.8) |

Both products reach a first result sooner. Source module initialization alone
has a higher sample median and overlapping ranges. The repeatable separation
is in session construction and package loading.

## OC10 integrated comparison

Initial A at `7e0acd701`, final B at `c313ad10e`, clean main.
Use the [full protocol](#ie14-m1-max-controls-2026-12-14) and
[study](compiler-mir-modernization-plan.md#oc01oc10-cross-function-optimization-and-abstraction-costs).
Apple M1 Max 32 GiB, macOS 26.6.2 ARM64, Rust/Cargo 1.100.0, LLVM 23.1.5,
Cranelift 0.137.1, Release opt-level 3, default jobs. Warm Cargo targets,
locked dependencies, source, jit, stdlib, vendored PUC Lua 5.4.9.
Single-threaded workers with default heap and no execution cancellation.
Separate engine processes. No competing builds or performance tests.
Desktop, CPU placement, clock and thermals uncontrolled.

`uv run python scripts/bench.py run awfy --full --engines vm,lua`.
Same workload `bda1be1a72b3ba726fadd950063bd516e31feda136dcc74489bde3b9dd47c8e9`.
Each run has 56 records with successful checks, and 14 distinct VM
probes showing interpretation only. Two alternating rounds per case,
two warmups, three single samples. Report ms as medians of process
medians and speed vs Lua as median of round ratios with that session's
Lua. GM gives one vote per case. The displayed Lua times are B's.
The two final columns show B's separate Lua/VM rounds.

A SHA-256 `487c3fbf59bab5e2c90c4aaa2d5e5ea367753525527b1fe208b8d452e3f72010`,
B `8d6a3d8fd871d87d20eecf3d807c7be5a5ccccbe74fc28686dada49d606e3f3c`.
A had 14 KBC hits and 258.18 s in workers. B wall 250.48 s, setup 2.32 s
including Cargo 0.10 s, KBC 1.99 s for 14 misses in four compiler
processes, workers 248.16 s. B load averages 12.27/10.95/10.44 →
2.13/5.76/8.24, no reported thermal or power warning. The
[initial session](compiler-mir-modernization-plan.md#oc01-starting-evidence)
finished with much higher load. No processor affinity or hardware
counter attribution.

| Case | A | B | Lua | A/B | Lua/A | Lua/B | Round 1 | Round 2 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 316.0743 | 315.5091 | 499.4009 | 1.0018 | 1.6035 | 1.5829 | 1.5739 | 1.5919 |
| mandelbrot | 188.9479 | 186.3661 | 182.5295 | 1.0139 | 0.9712 | 0.9794 | 0.9890 | 0.9698 |
| nbody | 370.0958 | 367.4905 | 408.9588 | 1.0071 | 1.1003 | 1.1128 | 1.1113 | 1.1144 |
| queens | 504.9610 | 488.9064 | 502.6710 | 1.0328 | 0.9888 | 1.0281 | 0.9988 | 1.0574 |
| permute | 637.3850 | 608.7042 | 659.0844 | 1.0471 | 0.9917 | 1.0828 | 1.0893 | 1.0762 |
| list | 696.0301 | 561.1056 | 582.0350 | 1.2405 | 0.7528 | 1.0373 | 1.0363 | 1.0383 |
| towers | 1016.7503 | 906.6283 | 686.5081 | 1.1215 | 0.6848 | 0.7574 | 0.7892 | 0.7256 |
| bounce | 543.8774 | 525.6752 | 652.6110 | 1.0346 | 1.1647 | 1.2414 | 1.2752 | 1.2076 |
| storage | 1048.0766 | 970.0159 | 1345.7180 | 1.0805 | 1.2960 | 1.3874 | 1.3984 | 1.3764 |
| json | 654.2179 | 625.9412 | 590.2307 | 1.0452 | 0.8977 | 0.9430 | 0.9438 | 0.9421 |
| richards | 1771.9274 | 1653.2010 | 2580.8595 | 1.0718 | 1.4939 | 1.5611 | 1.5753 | 1.5469 |
| deltablue | 450.9475 | 431.9735 | 354.2860 | 1.0439 | 0.8001 | 0.8202 | 0.8146 | 0.8257 |
| cd | 1254.6215 | 1196.8987 | 1221.3013 | 1.0482 | 0.9893 | 1.0204 | 1.0105 | 1.0302 |
| havlak | 1860.6052 | 1773.9822 | 2383.3769 | 1.0488 | 1.3379 | 1.3436 | 1.3593 | 1.3279 |
| Micro | 521.8407 | 491.3134 | 546.3013 | 1.0621 | 1.0303 | 1.1120 | 1.1187 | 1.1048 |
| Macro | 1040.6202 | 989.6112 | 1094.5387 | 1.0515 | 1.0727 | 1.1060 | 1.1072 | 1.1048 |
| All | 667.7179 | 630.9107 | 700.1926 | 1.0583 | 1.0452 | 1.1098 | 1.1146 | 1.1048 |

Leads 6 → 10. All VM medians improved across live sessions. Largest
gain List. Smallest Sieve. Only List met its named challenge. Queens
crosses parity between rounds. Overall, micro and macro remain below
1.15×. Use the independent comparison for the VM effect. The
[first integrated worker](compiler-mir-modernization-plan.md#oc10-array-payload-follow-up)
also had a different live Lua denominator. For instance List ran
in 559.57 then 561.11 ms yet scored 0.9963× then 1.0373× Lua.
Do not attribute the change in lead count to the array rule.

### OC10 independent pairing

Repeat the [per-case ABBA protocol](#paired-interpreter-effect)
without observation. Check all four fresh processes per case, their
routes, input, three singleton samples after two warmups and the hashes
of both binaries and all 28 products against both clean live runs.

| Case | A ms | B ms | A/B | First | Last |
|---|---:|---:|---:|---:|---:|
| sieve | 313.3115 | 314.7999 | 0.9953 | 0.9897 | 1.0009 |
| mandelbrot | 186.5683 | 186.4172 | 1.0008 | 0.9989 | 1.0027 |
| nbody | 371.6479 | 372.6997 | 0.9972 | 0.9972 | 0.9971 |
| queens | 506.9427 | 490.6309 | 1.0332 | 1.0219 | 1.0446 |
| permute | 629.2952 | 613.7274 | 1.0254 | 1.0324 | 1.0184 |
| list | 692.7931 | 560.9724 | 1.2350 | 1.2378 | 1.2321 |
| towers | 1014.0396 | 909.2631 | 1.1152 | 1.1275 | 1.1031 |
| bounce | 542.9061 | 524.2389 | 1.0356 | 1.0422 | 1.0290 |
| storage | 1049.7584 | 968.1595 | 1.0843 | 1.0857 | 1.0829 |
| json | 631.9372 | 617.5542 | 1.0233 | 1.0202 | 1.0263 |
| richards | 1767.2877 | 1690.1296 | 1.0457 | 1.0291 | 1.0629 |
| deltablue | 441.9549 | 444.8407 | 0.9935 | 1.0148 | 0.9727 |
| cd | 1239.8917 | 1191.2534 | 1.0408 | 1.0420 | 1.0396 |
| havlak | 1812.8543 | 1770.9064 | 1.0237 | 1.0207 | 1.0267 |
| Micro | 519.8938 | 492.5077 | 1.0556 | 1.0567 | 1.0545 |
| Macro | 1020.9893 | 995.8636 | 1.0252 | 1.0253 | 1.0252 |
| All | 661.6001 | 633.3191 | 1.0447 | 1.0454 | 1.0440 |

Across cases the median absolute spread of the two process medians
relative to their mean is 0.45% A and 0.42% B. Maxima 2.78% and 3.94%.
Load averages 7.32/6.29/7.88 → 2.23/4.26/6.63, no reported power or
thermal warning. The directional GMs agree. Eleven paired improvements.
List +23.50% speed, Storage +8.43%. Largest elapsed regression DeltaBlue
+0.65% with opposite directions, then Sieve +0.48%, NBody +0.28%.
Small differences are inconclusive. All 14 KBC hashes changed, including
repeated library code. Total 19,349,308 → 19,309,334 B. The two micro
count runs passed 46/46 checks each. Cumulative source, prepare, link
and init seconds 17.2474/2.4698/0.3875/0.0001 →
16.4858/2.3618/0.3567/0.0001. These totals exclude execution.

### OC10 abstractions and native projection

Repeat `uv run python scripts/bench.py run micro --runs 3`,
`uv run python scripts/bench.py run matched --group forms --runs 3`
and `uv run python scripts/bench.py count micro`. Both stages use
the same [micro protocol](#ie14-m1-max-controls-2026-12-14).
Values are ns per benchmark unit, median of three process medians. B range is
the spread of its three VM medians. Probe reports interpreted entries
for VM, native for JIT and no interpreted JIT frames. Observed counts
include the initial entry and disable substitution. Timing is unobserved.
No native number contributes to the AWFY comparison. Forms use their
own operations and sizes.

| Work | VM A | VM B | B range | JIT A | JIT B | B observed VM frames |
|---|---:|---:|---:|---:|---:|---:|
| alloc_short_lived_enum | 48.85 | 47.99 | 47.87-49.38 | 201.13 | 201.56 | 50005 |
| alloc_short_lived_struct | 39.39 | 39.78 | 39.70-39.79 | 192.48 | 193.22 | 50005 |
| alloc_struct_reuse_control | 16.90 | 17.67 | 17.63-17.75 | 161.41 | 164.25 | 50005 |
| array_i32_rw | 10.06 | 10.12 | 10.09-10.22 | 55.45 | 54.91 | 2 |
| array_index | 8.10 | 8.69 | 8.58-8.70 | 28.76 | 28.03 | 2 |
| array_push_pop | 10.90 | 11.07 | 11.05-11.25 | 56.15 | 55.26 | 2 |
| array_ref_rw | 9.35 | 10.11 | 10.10-10.27 | 66.29 | 65.72 | 2 |
| array_ref_rw_host | 33.19 | 33.53 | 33.53-34.50 | 69.52 | 69.55 | 2 |
| buffer_read | 21.46 | 21.45 | 21.33-21.82 | 68.51 | 67.73 | 2 |
| call_multi_arg_ref | 18.95 | 19.52 | 19.43-19.56 | 196.55 | 195.87 | 50005 |
| call_multi_arg_scalar | 14.99 | 15.87 | 15.79-15.95 | 105.59 | 1.32 | 50005 |
| call_one_arg_ref | 15.25 | 15.40 | 15.39-15.45 | 135.16 | 133.84 | 50005 |
| call_one_arg_scalar | 12.36 | 12.32 | 12.26-12.35 | 103.80 | 1.32 | 50005 |
| closure_captured_cell | 73.82 | 58.32 | 58.26-58.41 | 185.63 | 181.08 | 50005 |
| closure_captured_read | 53.35 | 25.40 | 25.40-25.52 | 149.95 | 153.06 | 50005 |
| closure_stateless | 52.43 | 24.39 | 24.35-24.43 | 145.55 | 148.04 | 50005 |
| enum_construct_match | 65.05 | 63.99 | 63.72-64.20 | 258.45 | 241.89 | 50005 |
| enum_match | 44.71 | 43.30 | 43.11-43.46 | 213.27 | 196.75 | 50005 |
| field_direct | 5.40 | 4.15 | 4.15-4.15 | 56.92 | 26.41 | 2 |
| field_getter | 17.03 | 17.72 | 17.62-17.77 | 160.93 | 160.67 | 50005 |
| field_methods | 37.82 | 31.97 | 31.95-32.03 | 287.54 | 285.92 | 100008 |
| float_f64_loop | 7.09 | 6.82 | 6.82-7.04 | 2.24 | 2.17 | 2 |
| interface_poly | 73.86 | 36.69 | 36.63-36.89 | 225.13 | 198.13 | 50005 |
| nested_loop | 76.58 | 75.71 | 75.57-75.75 | 21.64 | 21.47 | 2 |
| option_branch | 7.75 | 8.87 | 8.81-8.90 | 0.94 | 0.94 | 2 |
| option_chain | 87.09 | 86.29 | 86.11-86.35 | 367.60 | 351.20 | 100008 |
| result_branch | 9.64 | 10.48 | 10.39-10.49 | 1.09 | 1.09 | 2 |
| result_chain | 95.97 | 91.94 | 91.82-92.50 | 394.18 | 375.33 | 100008 |
| step_call | 13.53 | 13.32 | 13.27-13.47 | 104.58 | 1.40 | 50005 |
| step_flat | 3.27 | 3.17 | 3.17-3.22 | 0.75 | 0.83 | 2 |
| step_forward | 56.09 | 13.23 | 13.20-13.29 | 416.55 | 1.42 | 200014 |
| step_generic | 14.71 | 14.74 | 14.64-14.75 | 105.70 | 1.36 | 50005 |
| string_concat | 128.79 | 125.31 | 125.22-129.21 | 300.55 | 296.95 | 2 |
| string_eq_different_length | 12.08 | 11.75 | 11.71-11.89 | 25.88 | 26.64 | 3 |
| string_eq_equal_distinct | 16.95 | 16.78 | 16.78-16.93 | 31.87 | 32.59 | 3 |
| string_eq_equal_length | 17.77 | 17.59 | 17.34-17.67 | 32.84 | 32.75 | 3 |
| string_eq_same_ref | 12.01 | 11.83 | 11.82-11.87 | 26.16 | 26.70 | 3 |
| struct_field_flat_rw | 9.19 | 9.00 | 8.99-9.02 | 113.83 | 111.84 | 2 |
| struct_field_rw | 10.96 | 10.80 | 10.79-10.84 | 143.03 | 139.63 | 2 |
| switch_dispatch | 24.26 | 24.66 | 24.44-25.22 | 2.71 | 2.70 | 2 |
| tail_recursion | 12.21 | 12.58 | 12.58-12.62 | 48.50 | 47.58 | 3 |
| vec_each | 239.50 | 227.49 | 226.80-227.50 | 1143.42 | 1141.21 | 243755 |
| vec_get | 133.92 | 120.88 | 120.60-121.41 | 637.64 | 635.53 | 150005 |
| vec_index | 84.66 | 73.15 | 72.84-73.36 | 416.95 | 415.21 | 100005 |
| vec_iter | 169.90 | 157.04 | 152.77-157.71 | 965.62 | 965.18 | 187505 |
| vec_push_pop | 328.47 | 298.45 | 297.91-314.27 | 1750.59 | 1742.68 | 350007 |
| forms_byte_state | 114.39 | 116.65 | 115.96-116.85 | 83.61 | 82.90 | 1 |
| forms_capture_cell | 84.71 | 69.48 | 69.31-69.62 | 213.20 | 221.54 | 5001 |
| forms_concrete_generic | 20.88 | 21.80 | 21.76-21.80 | 105.62 | 4.62 | 5001 |
| forms_direct | 10.68 | 11.93 | 11.93-11.97 | 4.61 | 4.61 | 1 |
| forms_field | 13.59 | 13.42 | 13.38-13.50 | 87.81 | 56.26 | 1 |
| forms_helper | 32.17 | 32.02 | 31.62-32.07 | 107.20 | 109.39 | 5001 |
| forms_host_callback | 21.35 | 20.66 | 20.62-20.69 | 46.90 | 46.92 | 1 |
| forms_interface | 78.20 | 52.35 | 51.98-52.74 | 143.36 | 130.96 | 5001 |
| forms_native | 21.27 | 20.60 | 20.57-20.77 | 48.74 | 46.88 | 1 |
| forms_string_calls | 51.56 | 51.25 | 51.09-54.38 | 169.01 | 171.11 | 5001 |
| forms_string_constants | 31.70 | 31.59 | 31.24-31.64 | 69.10 | 68.72 | 1 |

Even flat branches and Host controls shifted. The direct field loop can
forward a stored value where the replaceable method cannot. The shared proof removes physical call
work in Forward. An ordinary VM Step still has a staged argument and
a dispatch. The JIT fast arm also removes the packet and helper.
See [ablation](compiler-mir-modernization-plan.md#oc03oc04-current-image-substitution)
and [machine code](compiler-mir-modernization-plan.md#oc09-native-projection-and-eligibility).

### OC10 reload and retirement

Repeat the [16 caller and 64 filler probe](#ie16ie18-reload-and-reselection)
with 198 bodies. Five edits per kind per engine, excluding bootstrap.
Times through Stage in ms. Stage includes checking through linking.
Native preparation is a subset of link. Publication, the adoption
ping minus an ordinary ping, first and steady 4,096-iteration calls
are in µs. Each column reports its own median.

| Engine | Edit | Check | Admit | MIR | Emit | Verify | Link | Native | Stage | Publish | Adopt Δ | First | Steady |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| A.vm | leaf | 49.379 | 1.566 | 47.557 | 4.697 | 17.401 | 10.160 | 0.000 | 132.151 | 258.417 | 6.292 | 151.458 | 146.334 |
| A.vm | cold | 49.131 | 1.685 | 46.019 | 4.793 | 16.404 | 9.147 | 0.000 | 126.849 | 255.375 | 5.750 | 146.125 | 144.083 |
| A.vm | generic | 47.903 | 1.567 | 45.729 | 4.990 | 16.566 | 9.746 | 0.000 | 127.586 | 274.833 | 5.708 | 150.625 | 148.375 |
| B.vm | leaf | 46.216 | 1.412 | 43.858 | 4.489 | 16.180 | 8.800 | 0.000 | 120.985 | 229.250 | 3.917 | 55.750 | 54.833 |
| B.vm | cold | 47.634 | 1.482 | 44.701 | 4.617 | 16.242 | 8.888 | 0.000 | 123.874 | 231.500 | 4.666 | 56.083 | 54.791 |
| B.vm | generic | 46.807 | 1.424 | 43.882 | 4.532 | 16.142 | 8.758 | 0.000 | 121.207 | 225.916 | 3.292 | 55.625 | 54.750 |
| A.jit | leaf | 47.894 | 1.579 | 45.369 | 4.681 | 16.351 | 29.323 | 19.954 | 145.480 | 266.583 | 21.334 | 846.167 | 848.541 |
| A.jit | cold | 47.793 | 1.561 | 45.599 | 4.797 | 16.284 | 29.611 | 20.108 | 145.942 | 274.500 | 25.208 | 831.916 | 828.541 |
| A.jit | generic | 48.196 | 1.603 | 45.342 | 4.807 | 16.436 | 29.657 | 20.347 | 146.492 | 268.959 | 24.084 | 830.125 | 828.875 |
| B.jit | leaf | 46.183 | 1.429 | 43.736 | 4.363 | 15.873 | 28.609 | 19.804 | 140.225 | 231.875 | 22.125 | 6.291 | 5.917 |
| B.jit | cold | 46.084 | 1.422 | 43.625 | 4.349 | 15.794 | 28.544 | 19.789 | 139.955 | 230.250 | 19.916 | 6.250 | 5.916 |
| B.jit | generic | 45.891 | 1.413 | 43.582 | 4.371 | 15.832 | 28.582 | 19.792 | 139.746 | 228.708 | 24.959 | 6.250 | 5.917 |

Full rechecking, MIR and verification dominate, even for an unrelated
edit. All three edits replace the prepared image. No claim of incremental
compile or publication speedup across sessions. Verified answers include
the original and a fixed actor, changed leaf through a wrapper, different
generic selection, old closure with a current inner call, new closure,
retained static values, parked and queued results 42 and fresh result
100. Observing the last run still visits 8,193 frames. Native body count
remains 196 and generated text rises 60,124 → 61,404 B.

For a separate counting allocator, after bootstrap and 36 edits the
last retirement estimate after subtracting the actor is 271,072 →
276,183 B and live bytes at that point are 15,073,933 → 15,086,651. These are process allocator counts with
other state alive. A separate marker backend checks the retained-owner
sequence independently of code generation.

**Real code release.** In a separate diagnostic at `83cdd2f12`, keep a
weak reference to each actual JitImage code owner. Record creation and
the point immediately after the Cranelift module frees memory. Use
the same SDK workload with 16 callers, 64 fillers and two edit cycles.
Initial load, bootstrap and six updates created eight distinct owners.
198 bodies per image, 196 native and 61,404 text bytes on the edited
images. With a lagging actor the live set at the last publish was
{0, 6, 7}. Dropping it left {0, 7}, releasing the original actor left
{7}, dropping the program left the empty set. All eight frees observed.
This confirms native ownership independently of the synthetic marker
probe. It does not measure when an OS returns pages. The later VM unit
exits have no native projection. Neither timing workers nor production
code retain those weak references.

### OC10 collection controls

Rebuild the [collection harness](compiler-mir-modernization-plan.md#ie21-collections-callbacks-and-sealed-storage)
at each revision. Run the same setup and independent checks on each
product before measurement. VM only, no observer for time, ns per
unit, two orders, three warmups and eleven samples. Record canonical
work in a different process. One ring operation contains a push and a
pop. Builder rows have 256 rounds. Reserved and grow append four UTF-8
bytes, char measures a character append. Construction is inside the
timed region for the chain and tuple probes.

| Operation | A | B | Logical ops B | Out B | Direct B | Native B |
|---|---:|---:|---:|---:|---:|---:|
| chain | 10.99 | 9.3 | 336129 | 6000 | 1 | 0 |
| setter | 26.41 | 17.96 | 400008 | 100001 | 50001 | 0 |
| store | 3.43 | 3.34 | 100009 | 1 | 1 | 0 |
| tuple | 53.94 | 4.0 | 200007 | 0 | 1 | 0 |
| map_hit | 460.69 | 458.08 | 103083 | 22008 | 6002 | 5503 |
| map_miss | 395.33 | 386.06 | 91124 | 16312 | 5002 | 4155 |
| map_replace | 460.81 | 438.5 | 103082 | 26008 | 5002 | 6503 |
| map_insert | 912.83 | 899.35 | 211986 | 42215 | 9078 | 9773 |
| map_contains | 389.15 | 373.02 | 86069 | 17006 | 5001 | 4503 |
| set_contains | 379.94 | 373.12 | 86069 | 17006 | 5001 | 4503 |
| custom_hit | 540.73 | 522.02 | 126008 | 29000 | 10001 | 6000 |
| custom_group | 698.48 | 675.29 | 171008 | 35000 | 11501 | 7500 |
| array_ring | 28.15 | 28.25 | 98385 | 8 | 1 | 0 |
| deque_ring | 411.92 | 390.93 | 992222 | 221405 | 65602 | 41001 |
| guard_idle | 7.4 | 8.12 | 131091 | 2 | 3 | 0 |
| guard_checks | 60.51 | 37.75 | 589843 | 65538 | 65539 | 0 |
| guard_probe | 44.23 | 43.75 | 262163 | 65538 | 3 | 65536 |
| guard_exclusive | 44.57 | 43.79 | 262163 | 65538 | 3 | 65536 |
| builder_reserved | 302.9 | 298.99 | 19492 | 4618 | 772 | 1539 |
| builder_grow | 359.46 | 372.31 | 27726 | 4636 | 773 | 1548 |
| builder_char | 240.97 | 237.06 | 15653 | 3594 | 516 | 1539 |

Repeated A B B A, original and reverse order, same checks, build-specific
micro KBC. VM ns per unit, paired process medians. Forward 55.56/55.32 →
13.22/13.24. Getter 16.83/16.81 → 18.13/17.67. Array index 8.07/8.15 →
8.70/8.70, array reference read/write 9.35/9.39 → 10.09/10.17. Direct
Option branch 7.75/7.76 → 8.83/8.82, direct Result branch 9.47/9.62 →
10.39/10.39. The larger gains do not erase these regressions. The
effects on controls with little new work are consistent with sensitivity
to generated code layout. No causal instruction-level attribution.
The forms Native control was 21.26/21.26 → 20.52/20.52, host callback
21.13/21.12 → 20.45/20.58. Avoid a universal Native claim.

### OC10 work and storage

Use a separate local Release diagnostic on B, one checked invocation
per input, same KBC. Disable the ARM segment only in this counting
worker and record Rust steps at the opcode fetch. Keep normal batching
and eligibility, no observation callback. Count successes separately
at scalar writeback, unit completion and dynamic result commit. Track
actual maximum frame vector length at each transfer. Count completed
return instructions, including the entrypoint. A successful expression
may cover several logical calls with just one result. Physical returns
do not count self-tail restarts. Out combines both MoveToOut banks.
Projections count actual struct field and enum payload read opcodes,
excluding reads performed by an expression. Native counts CallNative,
not other runtime helpers.

| Input | Steps | Moves | Out | Direct | Closure | Interface | Native | Scalar hits | Unit hits | Dynamic hits | Max frames | Returns | MakeEnum | Projections |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| alloc_short_lived_enum | 550040 | 1 | 100006 | 50004 | 0 | 0 | 0 | 0 | 0 | 0 | 3 | 50005 | 50003 | 50003 |
| alloc_short_lived_struct | 300027 | 1 | 100006 | 50004 | 0 | 0 | 0 | 50002 | 0 | 0 | 3 | 3 | 0 | 1 |
| closure_captured_cell | 600047 | 100008 | 50004 | 1 | 50003 | 0 | 0 | 0 | 0 | 0 | 3 | 50005 | 0 | 0 |
| closure_captured_read | 300029 | 50004 | 50004 | 1 | 50003 | 0 | 0 | 0 | 0 | 50002 | 3 | 3 | 0 | 0 |
| closure_stateless | 300027 | 50004 | 50003 | 1 | 50003 | 0 | 0 | 0 | 0 | 50002 | 3 | 3 | 0 | 0 |
| deltablue | 97205299 | 2940193 | 18667257 | 5641899 | 1992233 | 60162 | 2929467 | 96154 | 0 | 0 | 16 | 7598142 | 1236747 | 21496145 |
| field_getter | 250027 | 2 | 50004 | 50004 | 0 | 0 | 0 | 50002 | 0 | 0 | 3 | 3 | 0 | 1 |
| field_methods | 350033 | 2 | 150010 | 100007 | 0 | 0 | 0 | 50003 | 50002 | 0 | 3 | 3 | 0 | 0 |
| interface_poly | 450045 | 200011 | 3 | 1 | 0 | 50003 | 0 | 0 | 0 | 50002 | 3 | 3 | 0 | 1 |
| json | 136771034 | 5154501 | 25319808 | 6895002 | 0 | 0 | 7172600 | 0 | 0 | 0 | 20 | 6895004 | 873700 | 16270200 |
| list | 348853511 | 11589001 | 29770502 | 8511001 | 0 | 0 | 0 | 0 | 0 | 0 | 19 | 8511002 | 51000 | 119959500 |
| option_chain | 1025076 | 25005 | 150010 | 100007 | 0 | 0 | 0 | 0 | 0 | 0 | 4 | 100008 | 75005 | 50004 |
| queens | 170202018 | 1 | 37273005 | 12082001 | 0 | 0 | 0 | 1000 | 0 | 0 | 13 | 12081002 | 0 | 22190000 |
| result_chain | 1125080 | 25005 | 175011 | 100007 | 0 | 0 | 0 | 0 | 0 | 0 | 4 | 100008 | 75005 | 75005 |
| richards | 442489208 | 999601 | 63877601 | 17495701 | 6579000 | 0 | 0 | 0 | 0 | 0 | 7 | 24074702 | 21913300 | 109014200 |
| step_call | 300026 | 50004 | 50003 | 50004 | 0 | 0 | 0 | 50002 | 0 | 0 | 3 | 3 | 0 | 0 |
| step_flat | 100014 | 2 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 2 | 0 | 0 |
| step_forward | 300031 | 50004 | 50006 | 50007 | 0 | 0 | 0 | 50005 | 0 | 0 | 3 | 3 | 0 | 0 |
| step_generic | 350030 | 50004 | 100006 | 50004 | 0 | 0 | 0 | 50002 | 0 | 0 | 3 | 3 | 0 | 0 |
| storage | 217859011 | 8192001 | 53435002 | 9560001 | 0 | 0 | 0 | 0 | 0 | 0 | 11 | 9560002 | 15017000 | 9558000 |
| towers | 280068013 | 601 | 68858403 | 19668601 | 0 | 0 | 0 | 0 | 0 | 0 | 18 | 19668602 | 14762400 | 48958200 |
| vec_each | 2225139 | 50004 | 475057 | 193754 | 50000 | 0 | 50018 | 0 | 62500 | 0 | 5 | 181255 | 56250 | 500000 |
| vec_get | 1350134 | 2 | 400056 | 150004 | 0 | 0 | 50018 | 0 | 50000 | 0 | 5 | 100005 | 50000 | 200000 |
| vec_index | 900135 | 3 | 250056 | 100004 | 0 | 0 | 50018 | 0 | 50000 | 0 | 5 | 50005 | 0 | 150000 |
| vec_iter | 1950134 | 50003 | 412556 | 187504 | 0 | 0 | 50018 | 0 | 62500 | 0 | 5 | 125005 | 56250 | 500000 |
| chain | 336129 | 40023 | 6000 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 2 | 2001 | 120000 |
| setter | 300010 | 0 | 100001 | 50001 | 0 | 0 | 0 | 0 | 49999 | 0 | 3 | 3 | 0 | 1 |
| store | 100009 | 0 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 2 | 0 | 1 |
| tuple | 200007 | 2 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 2 | 0 | 0 |
| guard_checks | 262158 | 1 | 65538 | 65539 | 0 | 0 | 0 | 0 | 65537 | 0 | 3 | 3 | 0 | 0 |

Object reservations follow the [OC02 method](compiler-mir-modernization-plan.md#oc02-single-struct-enum-storage).
The peak is charged live bytes when reserving. The root count is the
largest VM root slice at a sweep. No sweep yields zero for the last
two sweep statistics. Separately owned buffer capacity and executable
pages are outside this tally. Constructor counts include every direct
reuse, even if the program visits the same child more than once.

| Input | Objects | Bytes | Peak B | Sweeps | Roots | Max after sweep B | Direct reuse |
|---|---:|---:|---:|---:|---:|---:|---:|
| alloc_short_lived_struct | 50003 | 800048 | 262144 | 3 | 2 | 16 | 0 |
| closure_captured_cell | 2 | 32 | 32 | 0 | 0 | 0 | 0 |
| closure_captured_read | 1 | 16 | 16 | 0 | 0 | 0 | 0 |
| closure_stateless | 1 | 16 | 16 | 0 | 0 | 0 | 0 |
| deltablue | 840775 | 27220016 | 10181928 | 14 | 67 | 5481704 | 708099 |
| field_getter | 1 | 16 | 16 | 0 | 0 | 0 | 0 |
| field_methods | 1 | 16 | 16 | 0 | 0 | 0 | 0 |
| interface_poly | 6 | 96 | 96 | 0 | 0 | 0 | 0 |
| json | 2055302 | 48147492 | 1285460 | 101 | 117 | 642692 | 0 |
| list | 46501 | 1488016 | 262160 | 5 | 29 | 272 | 46500 |
| queens | 40005 | 1280112 | 262176 | 4 | 10 | 240 | 0 |
| richards | 3600 | 176000 | 176000 | 0 | 0 | 0 | 12392600 |
| storage | 5462001 | 346432016 | 524384 | 1499 | 70 | 262160 | 5461000 |
| towers | 9002 | 288048 | 262160 | 1 | 12 | 80 | 9837600 |
| vec_each | 6256 | 200192 | 200192 | 0 | 0 | 0 | 0 |
| vec_get | 4 | 160 | 160 | 0 | 0 | 0 | 0 |
| vec_index | 4 | 160 | 160 | 0 | 0 | 0 | 0 |
| vec_iter | 6254 | 200160 | 200160 | 0 | 0 | 0 | 0 |

The first cold Step may miss capacity. 50,002 of 50,003 loop calls
finish without a physical frame. Forward has three physical returns
against 200,014 observed entries, 50,005 successful substitutions
including the first wrapper's children. Generic still stages 100,006
arguments compared to Step's 50,003. An inline hit need not remove
the dispatch or pending staging. There were no charged allocations
in either scalar propagation chain. The physical returns remain 100,008
in each. Mutable callbacks in each also remain physical. Each constructs
6,256 objects over 6,250 eight-item batches. The array wrapper change
removed 5,461,000 Storage objects and 87,376,000 object bytes, with
1,999 → 1,499 sweeps. Compare the [fixed executable and fixed product
controls](compiler-mir-modernization-plan.md#oc10-array-payload-follow-up).

Separate sizes via size_of on the counted build. The matched Forward
image has 281 bodies of which 10 have actions, 135 closure table slots
and 4 interface contracts. Header change +24 B per body, +8 B per
closure slot and +16 B per interface contract amount to 7,888 B
additional inline storage in those arrays. This excludes allocator
rounding and transient verification data. See [review](compiler-mir-modernization-plan.md#oc10-integrated-decision)
for code and metadata costs.

### OC10 compiler scale

Repeat [OC05](compiler-mir-modernization-plan.md#oc05-sealed-liveness-results)
with both integrated products. Warm Core session per process, two processes
per version with the same input order. A/B ms through link, MIR ms,
emission ms, allocator peak MB in the largest phase, B final blocks,
operations including terminators, temporary table slots and KBC words.
All totals include diagnostic overhead. The last four columns are
unchanged from A for this suite. These timings include neither runtime
execution nor JIT. Tree16 compiles the two calls per level without
running the exponential call graph.

| Work | Total | MIR | Emit | Peak | Blocks | Ops | Temps | Words |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| linear2 | 30.021/29.440 | 3.459/3.399 | 0.120/0.108 | 11.704/11.706 | 2 | 9 | 11 | 10 |
| linear128 | 16.321/15.331 | 2.788/2.547 | 0.194/0.168 | 11.912/11.915 | 2 | 135 | 389 | 136 |
| linear512 | 23.209/20.751 | 7.962/7.250 | 0.446/0.377 | 12.738/12.740 | 2 | 519 | 1541 | 520 |
| branch128 | 24.098/20.992 | 7.331/6.672 | 1.090/0.549 | 12.419/12.379 | 386 | 903 | 901 | 584 |
| branch512 | 63.630/51.517 | 30.542/26.459 | 9.624/2.145 | 26.255/21.351 | 1538 | 3591 | 3589 | 2312 |
| chain32 | 26.178/26.030 | 3.900/3.920 | 0.565/0.506 | 13.161/13.163 | 34 | 103 | 69 | 135 |
| chain256 | 57.787/55.985 | 24.521/23.636 | 3.505/3.315 | 17.584/17.568 | 258 | 775 | 517 | 1031 |
| wide32 | 18.461/17.249 | 3.860/3.514 | 0.511/0.450 | 14.466/14.468 | 34 | 103 | 69 | 135 |
| wide256 | 49.052/46.324 | 23.835/22.756 | 3.317/3.183 | 18.815/18.799 | 258 | 775 | 517 | 1031 |
| tree16 | 24.253/22.774 | 2.738/2.317 | 0.336/0.305 | 15.611/15.613 | 18 | 103 | 85 | 135 |
| generic12 | 25.587/23.279 | 3.288/2.957 | 0.420/0.381 | 15.746/15.749 | 25 | 87 | 62 | 125 |
| generic48 | 35.744/33.547 | 10.200/9.687 | 1.461/1.346 | 16.227/16.229 | 97 | 339 | 242 | 485 |
| array64 | 23.740/22.074 | 1.437/1.275 | 0.189/0.166 | 16.069/16.071 | 1 | 132 | 133 | 262 |
| array128 | 17.868/17.034 | 2.296/2.183 | 0.294/0.273 | 16.149/16.152 | 1 | 260 | 261 | 518 |
| nested3 | 25.091/23.102 | 4.023/3.775 | 0.091/0.066 | 16.212/16.214 | 2 | 11 | 10 | 21 |
| nested6 | 23.157/21.981 | 10.209/9.798 | 0.108/0.079 | 16.238/16.241 | 2 | 17 | 16 | 36 |

Branch512 details in ms. Parse, HIR, type checking, demand closure,
flow, pass sum and slot allocation are nested diagnostics and may
overlap their parents. The combined rows include source preparation,
concrete lowering and verification work outside the optimizer.

| Stage | A | B |
|---|---:|---:|
| front | 22.384 | 21.787 |
| parse | 0.467 | 0.448 |
| hir | 0.266 | 0.250 |
| typeck | 8.596 | 8.633 |
| admit | 0.123 | 0.117 |
| mir | 30.542 | 26.459 |
| demands | 6.012 | 6.324 |
| flow | 5.197 | 3.386 |
| passes | 2.370 | 2.226 |
| emit | 9.624 | 2.145 |
| slots | 7.908 | 0.769 |
| verify | 0.810 | 0.797 |
| link | 0.147 | 0.213 |

Branch512 MIR allocation requests 320,002 → 290,777 and cumulative
requested bytes 79.308 → 65.992 MB. Whole-series peak resident sizes
63,553,536 / 63,913,984 → 50,364,416 / 52,658,176 B. The dense worst
case is still admitted against existing limits. The largest measured
reduction in this example is slot allocation. No expansion of the
16-level doubling tree. Both 256-caller shapes have identical final
sizes but different type checking and analysis costs. Further reducing
the pass sum alone cannot remove repeated analysis, rechecking and
program preparation.

## IE23 integrated comparison

Same [IE14 protocol and hardware](#ie14-m1-max-controls-2026-12-14).
Apple M1 Max, macOS arm64, Rust 1.100.0, workspace Release, default jobs,
single-threaded execution with normal GC. Build source, jit and stdlib
with vendored PUC Lua 5.4.9. Run
`uv run python scripts/bench.py run awfy --full --engines vm,lua`.
Clean `9844580d7`, worker SHA-256
`487c3fbf59bab5e2c90c4aaa2d5e5ea367753525527b1fe208b8d452e3f72010`,
identical workload hash to clean `b509dba64`. Both sessions have 56
process results with the expected routes and all oracles passing.
Separate probes for all 14 VM cases in each show only interpretation.
Final wall 264.75 s including Cargo 9.84 s, 14/14 KBC hits 0.02 s and
254.63 s workers. Load averages 9.65/10.81/12.13 to 2.11/6.76/10.08.
No reported thermal or power warnings. No concurrent builds or benchmarks.

Two separate live sessions, ms. A and B denote initial and final VM,
Lua the final Lua. A/B compares session medians. Lua columns use the
corresponding live Lua process each round and take the median ratio
per case, then geometric means. Final round ratios are shown separately.
Seven leads each, with Permute replacing CD. Permute crosses parity
between rounds. The change from 1.0441× to 1.0384× is within the
observed round variation. Lua time itself went from 708.81 to 691.95 ms
GM. Do not use the two sessions to estimate the causal effect of a patch.

| Case | A | B | Lua | A/B | Initial Lua/A | Final Lua/B | Round 1 | Round 2 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| sieve | 318.5842 | 317.6400 | 506.8659 | 1.0030 | 1.5984 | 1.5958 | 1.5882 | 1.6035 |
| mandelbrot | 187.8115 | 195.7575 | 181.8769 | 0.9594 | 0.9778 | 0.9308 | 0.8932 | 0.9684 |
| nbody | 377.3251 | 380.3170 | 396.7333 | 0.9921 | 1.1282 | 1.0434 | 1.0300 | 1.0568 |
| queens | 529.9436 | 504.6671 | 479.6100 | 1.0501 | 0.9751 | 0.9502 | 0.9707 | 0.9297 |
| permute | 653.6575 | 635.0995 | 651.1619 | 1.0292 | 0.9984 | 1.0261 | 0.9432 | 1.1091 |
| list | 691.3557 | 695.5558 | 550.4620 | 0.9940 | 0.8034 | 0.7916 | 0.7429 | 0.8404 |
| towers | 1027.2469 | 1021.7691 | 672.4296 | 1.0054 | 0.6567 | 0.6581 | 0.6622 | 0.6539 |
| bounce | 605.5694 | 545.8670 | 638.6661 | 1.1094 | 1.0661 | 1.1697 | 1.1978 | 1.1416 |
| storage | 1083.7839 | 1053.3469 | 1357.0912 | 1.0289 | 1.2575 | 1.2884 | 1.2846 | 1.2922 |
| json | 637.9700 | 633.1792 | 597.0324 | 1.0076 | 0.9260 | 0.9430 | 0.9337 | 0.9522 |
| richards | 1778.9886 | 1760.5844 | 2637.5971 | 1.0105 | 1.4546 | 1.4981 | 1.5011 | 1.4951 |
| deltablue | 455.7541 | 439.0639 | 352.0662 | 1.0380 | 0.8127 | 0.8019 | 0.8004 | 0.8033 |
| cd | 1248.3850 | 1240.3653 | 1222.3789 | 1.0065 | 1.0104 | 0.9855 | 0.9856 | 0.9854 |
| havlak | 1876.1603 | 1815.5527 | 2322.9437 | 1.0334 | 1.3628 | 1.2795 | 1.2806 | 1.2784 |
| Micro | 535.8960 | 526.2850 | 536.2085 | 1.0183 | 1.0218 | 1.0192 | 1.0014 | 1.0357 |
| Macro | 1039.1171 | 1019.6566 | 1095.0023 | 1.0191 | 1.0855 | 1.0739 | 1.0720 | 1.0758 |
| All | 678.8739 | 666.5062 | 691.9537 | 1.0186 | 1.0441 | 1.0384 | 1.0261 | 1.0499 |

### Paired interpreter effect

Use independently preserved A and B executables with the exact above
hashes and matching KBC for each. Match hashes retrospectively against
both live runs. Keep the full suite order. For each case start four
fresh processes A B B A, each invoking the benchmark worker with
`awfy vm full 2 3 0 false <name> <passes> <kbc>`. Two warmups and
three samples, one invocation apiece, verified route, input and checksum.
No probes in timing. Take the median of each process, then median of
the two processes per worker in ms. Last columns pair first A with
first B and last A with last B. Geometric means weight each case once.

| Case | A | B | A/B | First | Last |
|---|---:|---:|---:|---:|---:|
| sieve | 316.9614 | 316.9094 | 1.0002 | 1.0051 | 0.9953 |
| mandelbrot | 192.3830 | 194.3489 | 0.9899 | 0.9786 | 1.0019 |
| nbody | 372.6444 | 376.8517 | 0.9888 | 0.9800 | 0.9978 |
| queens | 520.3328 | 508.6577 | 1.0230 | 1.0226 | 1.0233 |
| permute | 637.9675 | 635.8494 | 1.0033 | 1.0013 | 1.0054 |
| list | 692.5218 | 699.4438 | 0.9901 | 0.9895 | 0.9907 |
| towers | 1033.2959 | 1019.8211 | 1.0132 | 1.0140 | 1.0125 |
| bounce | 604.5473 | 547.1751 | 1.1049 | 1.1039 | 1.1058 |
| storage | 1092.3690 | 1070.9077 | 1.0200 | 1.0278 | 1.0123 |
| json | 636.4207 | 635.9563 | 1.0007 | 1.0027 | 0.9988 |
| richards | 1771.9136 | 1773.2336 | 0.9993 | 0.9961 | 1.0024 |
| deltablue | 460.4274 | 455.9161 | 1.0099 | 1.0173 | 1.0024 |
| cd | 1247.2779 | 1263.1490 | 0.9874 | 0.9911 | 0.9838 |
| havlak | 1898.9893 | 1904.4754 | 0.9971 | 1.0085 | 0.9857 |
| Micro | 534.5651 | 527.0441 | 1.0143 | 1.0130 | 1.0156 |
| Macro | 1042.2376 | 1043.4259 | 0.9989 | 1.0031 | 0.9946 |
| All | 678.5157 | 672.6370 | 1.0087 | 1.0095 | 1.0080 |

Load 24.47/19.67/15.50 to 3.78/10.80/12.59, no reported thermal
warnings. Absolute process gap divided by mean, median across cases
0.415% A and 0.441% B, maximum 4.15% and 6.49% on Mandelbrot.
Bounce time −9.49% and CD +1.27%. Macro essentially unchanged.
A separate grouped development ABBA with one warmup and three calibrated
45 ms samples gave **+1.69%** GM time, including B Richards 36.13/49.93 ms
and Json 19.98/23.71 ms. Keep the independent full-size comparison as
the primary estimate. These are two pairs, with uncontrolled scheduling,
temperature, frequency, layout and background activity. They support a
specific Bounce effect much more strongly than a broad improvement.

### Abstraction and preparation costs

Repeat the [micro and forms protocol](#abstraction-contrasts-before-expansion)
on the same extended harness. VM ns per operation, three process medians
after three warmups and eleven samples. Final range across processes.
The matched forms use a different recurrence. Diagnosis and observation
are outside timing. Every JIT probe on these independent runs used native
execution. No JIT timings enter the interpreter score.

| Input | Initial | Final | Final range |
|---|---:|---:|---:|
| step_flat | 3.21 | 3.18 | 3.17–3.19 |
| step_call | 25.33 | 13.42 | 13.41–13.50 |
| step_generic | 26.06 | 14.60 | 14.54–14.69 |
| step_forward | 86.68 | 56.06 | 55.61–56.19 |
| field_direct | 5.39 | 5.36 | 5.35–5.50 |
| field_getter | 27.79 | 16.94 | 16.89–17.40 |
| field_methods | 48.32 | 37.98 | 37.82–38.04 |
| option_branch | 7.74 | 7.86 | 7.75–8.01 |
| option_chain | 87.23 | 86.81 | 85.97–87.13 |
| result_branch | 8.79 | 9.52 | 9.48–9.61 |
| result_chain | 94.43 | 93.74 | 93.73–93.84 |
| closure_captured_read | 55.28 | 53.40 | 53.21–53.57 |
| array_index | 8.16 | 8.15 | 8.13–8.16 |
| buffer_read | 20.49 | 21.53 | 21.51–21.54 |
| vec_index | 88.82 | 85.01 | 84.58–85.18 |
| vec_get | 137.84 | 133.46 | 133.15–134.22 |
| vec_iter | 176.20 | 167.98 | 167.18–168.36 |
| vec_each | 247.54 | 240.95 | 240.31–241.18 |
| vec_push_pop | 355.13 | 327.46 | 327.42–327.93 |
| forms_direct | 10.59 | 10.66 | 10.66–10.87 |
| forms_helper | 31.94 | 32.19 | 32.03–32.44 |
| forms_concrete_generic | 29.51 | 20.82 | 20.81–20.83 |
| forms_capture_cell | 85.46 | 84.67 | 84.67–84.80 |
| forms_interface | 79.46 | 78.63 | 77.90–79.09 |
| forms_native | 20.84 | 21.23 | 21.20–21.43 |
| forms_byte_state | 107.63 | 114.49 | 114.14–114.63 |

Run `uv run python scripts/bench.py count micro` separately, 46/46
checksums for VM and Lua. Cumulative sampled phases in seconds excluding
warmups, one process each. Source to product 17.0956 → 17.2102,
prepare 2.4417 → 2.4634, link 0.3795 → 0.3873, runtime init 0.0001 both.
These mixed compilation totals do not isolate link classification.

Repeat the [update experiment](#ie16ie18-reload-and-reselection) with
16 extra callers, 64 unrelated bodies, 198 linked functions, five edits
per kind per process, A B B A. Medians of ten per kind and worker.
JIT B isolated, five per kind, JIT preparation included within link.
Stage and earlier columns in ms, later columns in µs.

| Edit | Check | Admit | MIR | Emit | Verify | Link | JIT | Stage | Publish | Adopt delta | First | Steady |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| VM A leaf | 47.295 | 1.552 | 45.322 | 4.699 | 16.317 | 9.075 | 0.000 | 124.587 | 250.396 | 5.375 | 191.730 | 188.438 |
| VM A cold | 47.193 | 1.545 | 45.181 | 4.644 | 16.133 | 9.129 | 0.000 | 124.092 | 236.000 | 5.188 | 190.000 | 189.354 |
| VM A generic | 47.382 | 1.536 | 45.164 | 4.664 | 16.253 | 9.079 | 0.000 | 124.178 | 232.750 | 5.146 | 189.542 | 188.292 |
| VM B leaf | 48.126 | 1.554 | 45.656 | 4.749 | 16.174 | 9.097 | 0.000 | 125.823 | 241.270 | 5.313 | 145.958 | 144.479 |
| VM B cold | 47.819 | 1.556 | 45.397 | 4.604 | 16.439 | 9.157 | 0.000 | 124.506 | 249.770 | 5.417 | 145.146 | 143.771 |
| VM B generic | 47.814 | 1.613 | 45.367 | 4.699 | 16.351 | 9.089 | 0.000 | 125.171 | 244.938 | 5.375 | 145.771 | 147.562 |
| JIT B leaf | 47.906 | 1.582 | 45.792 | 4.666 | 16.390 | 29.498 | 19.851 | 145.892 | 270.875 | 25.959 | 846.958 | 842.583 |
| JIT B cold | 47.771 | 1.635 | 45.786 | 4.779 | 16.292 | 29.298 | 20.099 | 146.224 | 251.292 | 25.043 | 834.625 | 832.000 |
| JIT B generic | 47.962 | 1.593 | 45.395 | 4.669 | 16.415 | 29.393 | 20.087 | 145.160 | 245.042 | 21.249 | 855.750 | 841.167 |

Observation reports 8,193 canonical interpreted frames, or 8,193 JIT
frames with 196 native bodies and 60,124 text bytes. No mixed routes.
The weak owner markers all released. Same fixed vocabulary allocation
experiment over 36 post-bootstrap edits each, retired requested bytes
271,117 → 271,072, steady live 15,074,023 → 15,073,933. Flat within
each run. This is allocator accounting for this workload, not process
RSS or a general bound on retained generations or interned names.

### Static and dynamic accounting

Compare all 14 verified full KBC inputs including repeated libraries.
All hashes change, including shared interpolation code. The final
worker and IE19 C3 have byte-identical KBC inputs. Use the
[flow diagnostic](compiler-mir-modernization-plan.md#ie19-producer-placement-and-sliding-calls)
on each set. Count each final body definition once per product.
Start blocks at entry, targets and the next instruction after any
successor set other than a single fallthrough. Both have 3,778 bodies,
13,802 blocks by this measure, 4,096 direct sites, 12,036 reference
and 9,261 scalar locals. Outgoing capacities 4,214 → 4,078 references
and 3,186 scalars. This is reserved space summed across bodies, not
simultaneous live edges. KBC 19,368,392 → 19,349,308 B. Instruction
words 80,832 → 80,465. Decoded records 56,961 → 56,594, saving 4,404 B
at 12 B each. All 367 removed records are outgoing reference moves.
No persistent inline map, new field per frame or additional stream.

Use the same diagnostic worker on both products to isolate emission.
Outgoing moves 537,935,801 → 537,394,396. Local Ref/Scalar moves
34,497,014/16,583,420, direct calls 162,685,263 and Native calls
40,680,900 unchanged. Both use leaf selection in this diagnostic.
Reconstruct the initial dispatch count by restoring the three successful
child sequences inspected with `kg inspect`. Queens 1,000 single returns,
DeltaBlue 60,140 increments and 36,014 field reads each with a return.
Thus another 97,154 physical frames and 193,308 child instructions
avoided. Dispatches 3,476,307,543 (reconstructed) → 3,475,572,830
(counted). The 541,405 omitted copies remove one reference source read
and one staging write apiece. No reduction in mandatory verification,
root checks or Native crossings. Window restoration and traceable
references are distinguished in [IE19](compiler-mir-modernization-plan.md#ie19-consumers-and-outgoing-capacity).

Mach-O worker bytes 25,592,752 → 25,624,416 including fixture growth.
With identical fixtures 25,625,728 → 25,624,416. Matched text
12,961,640 → 12,963,560 B, Rust drive 15,512 → 17,128 B with
234 → 295 static SP references. The final ARM segment including its
table occupies 3,544 B. See [IE22](compiler-mir-modernization-plan.md#ie22-portable-selection-and-arm64-numeric-exits)
for machine checks and mixed-width regressions.

## IE14 M1 Max controls 2026-12-14

Clean `b509dba64`, Apple M1 Max (10 cores, 32 GiB), macOS 26.6.2 25G83,
arm64 rustc/Cargo 1.100.0 LLVM 23.1.5, Cranelift 0.137.1. Workspace
locked Release opt-level 3, default jobs, source, jit, stdlib, vendored
PUC Lua 5.4.9, cancellation off, normal GC. AC power, default power mode.
Load averages 1.63/2.04/2.03 to 2.95/2.61/2.29, no pmset warnings.
No competing builds or timings. Desktop, source lookups, scheduling,
frequency and temperature uncontrolled. The worker was built before any
edits and preserved separately. The [guide](../benchmarks/suites/awfy/README.md)
describes the AWFY inputs, limits and oracle checks.

`uv run python scripts/bench.py run awfy --full --engines vm,lua`
took 261.25 s including 0.30 s warm Cargo, 0.02 s for 14 KBC hits.
Worker SHA-256 `8c5230c1ff72aa904b21a23b92d82c05b7fb16122e47deda76563d0e0664c911`,
workload `bda1be1a72b3ba726fadd950063bd516e31feda136dcc74489bde3b9dd47c8e9`.
Two rounds, per-case processes alternating engine order, two warmups
then three single invocations. Median of process medians in ms.
Separate first-round probes show interpreted frames only. All oracles
passed. Speed uses median of round ratios, equal weight per case within
each GM. Seven leads. Queens crosses parity, so repeat before attributing
a change to call handling.

| Case | VM | Lua | Lua/VM | Round 1 | Round 2 |
|---|---:|---:|---:|---:|---:|
| sieve | 318.5842 | 509.2317 | 1.5984 | 1.5998 | 1.5970 |
| mandelbrot | 187.8115 | 183.6397 | 0.9778 | 0.9850 | 0.9706 |
| nbody | 377.3251 | 425.4493 | 1.1282 | 1.1024 | 1.1539 |
| queens | 529.9436 | 517.4231 | 0.9751 | 1.0422 | 0.9080 |
| permute | 653.6575 | 652.0301 | 0.9984 | 0.9674 | 1.0293 |
| list | 691.3557 | 555.5433 | 0.8034 | 0.7582 | 0.8486 |
| towers | 1027.2469 | 674.5748 | 0.6567 | 0.6502 | 0.6631 |
| bounce | 605.5694 | 645.5714 | 1.0661 | 1.0809 | 1.0512 |
| storage | 1083.7839 | 1362.7635 | 1.2575 | 1.2450 | 1.2700 |
| json | 637.9700 | 590.7899 | 0.9260 | 0.9252 | 0.9269 |
| richards | 1778.9886 | 2587.7002 | 1.4546 | 1.4801 | 1.4290 |
| deltablue | 455.7541 | 370.3782 | 0.8127 | 0.8094 | 0.8160 |
| cd | 1248.3850 | 1261.4180 | 1.0104 | 1.0108 | 1.0100 |
| havlak | 1876.1603 | 2556.4227 | 1.3628 | 1.3382 | 1.3873 |
| Micro | 535.8960 | 547.5699 | 1.0218 | 1.0168 | 1.0256 |
| Macro | 1039.1171 | 1127.9681 | 1.0855 | 1.0844 | 1.0866 |
| All | 678.8739 | 708.8126 | 1.0441 | 1.0405 | 1.0470 |

### Abstraction contrasts before expansion

Same configuration with the [extended fixtures](../benchmarks/README.md#abstraction-costs-within-kagari).
Worker `4d8a8f3c977ebbbf1d115c598f5508cec045291a7948a4dfbb44d6a109375fed`.
Use `uv run python scripts/bench.py run micro --runs 3`, then
`run matched --group forms --runs 3`. Source builds per process,
no KBC reuse. Three warmups, eleven samples, median within each process
then across processes. Excludes compilation, verification, linking,
backend setup and separate frame probes. Includes amortized invocation
and small container initialization. Report ns per item or push/pop pair.
JIT entered only JIT script frames in these probes, including managed
cases that still call Runtime helpers. Whole JIT image text for
abstraction 152,068 B, forms 58,060 B. Independent `count micro`
checks every observed opcode against disassembly. Counts per entry
include setup and wrapper. Out combines both MoveToOut banks. Frames
are VM probe admissions including entry, equal to JIT admissions in
these rows. Debug instruction totals alone do not measure machine
branches or physical allocations.

| Case | VM ns | JIT ns | Instructions | Move | Out | Direct | Closure | Native | Frames |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| option_chain | 87.23 | 357.72 | 1075079 | 25005 | 150010 | 100007 | 0 | 0 | 100008 |
| result_chain | 94.43 | 381.02 | 1175083 | 25005 | 175011 | 100007 | 0 | 0 | 100008 |
| closure_captured_read | 55.28 | 154.06 | 400033 | 50004 | 50004 | 1 | 50003 | 0 | 50005 |
| step_flat | 3.21 | 0.73 | 100014 | 2 | 0 | 1 | 0 | 0 | 2 |
| step_call | 25.33 | 103.95 | 400030 | 50004 | 50003 | 50004 | 0 | 0 | 50005 |
| step_generic | 26.06 | 104.05 | 450034 | 50004 | 100006 | 50004 | 0 | 0 | 50005 |
| step_forward | 86.68 | 411.29 | 850057 | 50004 | 200012 | 200013 | 0 | 0 | 200014 |
| field_direct | 5.39 | 57.01 | 200022 | 2 | 1 | 1 | 0 | 0 | 2 |
| field_methods | 48.32 | 282.87 | 550043 | 2 | 150010 | 100007 | 0 | 0 | 100008 |
| field_getter | 27.79 | 160.60 | 350031 | 2 | 50004 | 50004 | 0 | 0 | 50005 |
| option_branch | 7.74 | 0.94 | 175020 | 3 | 0 | 1 | 0 | 0 | 2 |
| result_branch | 8.79 | 1.09 | 250025 | 25005 | 0 | 1 | 0 | 0 | 2 |
| array_index | 8.16 | 28.99 | 250025 | 2 | 8 | 1 | 0 | 0 | 2 |
| buffer_read | 20.49 | 68.75 | 350070 | 3 | 100025 | 1 | 0 | 50009 | 2 |
| vec_index | 88.82 | 412.90 | 1150135 | 3 | 250056 | 100004 | 0 | 50018 | 100005 |
| vec_get | 137.84 | 634.74 | 1600134 | 2 | 400056 | 150004 | 0 | 50018 | 150005 |
| vec_iter | 176.20 | 935.12 | 2262634 | 50003 | 412556 | 187504 | 0 | 50018 | 187505 |
| vec_each | 247.54 | 1143.72 | 2537639 | 50004 | 475057 | 193754 | 50000 | 50018 | 243755 |
| vec_push_pop | 355.13 | 1729.77 | 4350063 | 1 | 1050020 | 350006 | 0 | 200005 | 350007 |
| array_push_pop | 10.29 | 55.37 | 400011 | 3 | 1 | 1 | 0 | 0 | 2 |

Across VM processes step_flat ranged 3.17–3.27 ns, step_call
24.74–25.95, field_getter 27.78–27.97, vec_get 137.30–138.78.
The separate 5,000-step forms recurrence gives 10.59/4.62 ns VM/JIT
direct, 31.94/106.99 via helper, 29.51/104.60 via generic addition,
79.46/144.53 via interface, 85.46/215.79 via captured cell and
20.84/46.96 via a Native scalar helper. One script frame for direct
and Native, 5,001 for the others. Different helper arity and arithmetic
placement matter. Check elimination on the same input and body.

### IE16–IE18 Reload and reselection

Temporary Release SDK example, no default features, source + jit,
same IE14 host and jobs. VM uses no native backend. Warm Core session,
fixed literal vocabulary, same whole-file replacement base and a fresh
complete successor on every edit. The [plan](compiler-mir-modernization-plan.md#ie18-linked-interpreter-candidates)
describes the discarded alternate-record candidate A. Use the
[source update test](../crates/kagari/tests/async_facade/typed_calls.rs)
for the retained closure pattern and [publication boundary](spec/module-activation.md#publication-boundary)
for admission. Generate 16 extra exported callers of `leaf(x) = x + delta`
and 64 unrelated functions. A 4,096-iteration loop calls middle → leaf.
Change the leaf, an unrelated constant or choose<T>(x,y) returning x vs y
(only i32 instantiated), rotating through nine edits of each kind after
a separate bootstrap. Keep a lagging subscriber through publication
and adoption. No contention benchmark, asynchronous compiler or cache.

Time check_file_replacement, CheckedCompilation::from_program,
historical full lowering (including optimization and MIR verification),
emission, verification and the remaining whole-product staging time,
including snapshot capture. The caller drops MIR inside emit.
Link includes any JIT. Stage is the median of sums. Exclude initial
binding, generating source, observer runs and checked snapshot destruction.
Adopt is the first trivial call minus the median of 15 subsequent pings,
an approximate upper-level delta. First and steady are one and the
median of seven hot-loop invocations after that ping. Each checks the
result. Entries are **ms through stage**, then **µs**.

| Route, edit | Check | Admit | MIR | Emit | Verify | Link | JIT within link | Stage | Publish | Adopt | First | Steady |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| vm leaf | 48.075 | 1.608 | 46.553 | 4.831 | 16.636 | 9.324 | 0.000 | 127.079 | 259.291 | 5.459 | 194.833 | 191.416 |
| vm cold | 48.416 | 1.575 | 46.326 | 4.719 | 16.486 | 9.227 | 0.000 | 126.925 | 251.625 | 5.375 | 193.666 | 192.416 |
| vm generic | 48.303 | 1.627 | 46.178 | 4.899 | 16.808 | 9.399 | 0.000 | 127.785 | 266.666 | 5.500 | 192.875 | 191.333 |
| shadow leaf | 46.111 | 1.439 | 44.375 | 4.512 | 16.091 | 8.804 | 0.000 | 121.590 | 231.083 | 4.043 | 127.959 | 126.792 |
| shadow cold | 46.924 | 1.450 | 44.104 | 4.496 | 15.894 | 8.843 | 0.000 | 121.616 | 228.833 | 4.042 | 127.875 | 126.708 |
| shadow generic | 46.518 | 1.441 | 44.477 | 4.520 | 15.909 | 8.731 | 0.000 | 121.757 | 227.125 | 3.792 | 126.667 | 125.750 |
| jit leaf | 48.185 | 1.576 | 46.129 | 4.787 | 16.523 | 29.745 | 20.290 | 147.368 | 260.750 | 26.833 | 844.334 | 844.292 |
| jit cold | 48.651 | 1.580 | 45.994 | 4.737 | 16.452 | 29.532 | 20.082 | 146.990 | 256.584 | 26.543 | 843.333 | 842.500 |
| jit generic | 48.279 | 1.559 | 46.043 | 4.750 | 16.587 | 29.582 | 20.086 | 147.607 | 261.084 | 26.291 | 844.542 | 844.416 |
| base-wide leaf | 67.375 | 1.692 | 56.060 | 6.336 | 18.013 | 10.040 | 0.000 | 159.501 | 248.625 | 4.292 | 189.312 | 187.688 |
| base-wide cold | 67.094 | 1.686 | 55.834 | 6.317 | 17.994 | 10.073 | 0.000 | 159.087 | 249.958 | 4.875 | 190.958 | 187.542 |
| base-wide generic | 67.068 | 1.664 | 55.649 | 6.314 | 18.165 | 10.050 | 0.000 | 159.014 | 249.646 | 4.521 | 188.875 | 187.458 |
| shadow-wide leaf | 67.228 | 1.668 | 55.703 | 6.334 | 18.006 | 10.005 | 0.000 | 158.940 | 250.375 | 4.938 | 126.562 | 125.229 |
| shadow-wide cold | 67.222 | 1.666 | 55.646 | 6.337 | 18.006 | 10.013 | 0.000 | 158.767 | 250.000 | 5.146 | 126.791 | 125.521 |
| shadow-wide generic | 67.890 | 1.737 | 56.183 | 6.409 | 18.067 | 10.056 | 0.000 | 160.705 | 252.354 | 5.208 | 127.228 | 125.645 |

Shadow denotes A. The 198-body comparisons are separate runs. For leaf
edits the VM stage range was 125.04–131.74 ms vs 119.67–122.28 ms
including the alternate records. Unrelated phases shifted together.
Use the **wide** rows for a paired comparison. These use 64 extra callers,
256 fillers and four edits of each kind per process, base A A base.
There is no credible stage speedup. A rebuilds all variants even on
a cold edit. The current JIT also regenerates all 196 eligible entries
in the 198-body case (about 60 KB text) for every edit. Final loop
probes observed 8,193 interpreted or 8,193 JIT frames respectively with
zero other routes. A uses canonical calls under explicit observation.

In a separate timing of the overlay builder, 118 / 198 / 438 bodies
gave 4 / 20 / 68 affected callers and the same number of copied sites,
1,324 / 3,052 / 8,236 extra requested bytes per lease, taking about
1 / 2 / 5 µs to prepare. In the middle case 1,373 decoded instructions
occupy 16,476 B before metadata. A leaf edit affects all 20 direct sites
plus one transitive caller for a recursive dependency scheme. A cold
edit affects none. The generic edit has one direct caller outside the
selected copies. In all cases original demand evidence survives. No
extra lock. Old and current owners cannot reuse one another's copied
operands merely because they share a slot.

Measure requested heap separately with the existing architecture example
allocator. Hold an old closure and static, park and queue A tasks before
bootstrap, keep a fixed A actor while a subscriber adopts B. Check
11 → 12 vs 102, 42 vs 100, old recipe calling B, repeated updates,
then drop the lagging actor on each step. Net retired bytes (subtract
idle actor storage) **271,117 → 274,169**. Live bytes after every
post-bootstrap edit **15,074,023 → 15,080,127**, flat for 36 vs 27 edits.
Independent weak markers on empty native tables verified only pinned A,
lagging and current generations at the checkpoints, all released at
shutdown. This does not measure RSS or native mappings. Newly introduced
declarations, types and distinct inherited literals can grow separately.

## IE06 ARM64 interpreter baseline 2026-12-14

**0.6160× Lua**, micro 0.5728×, macro 0.7019×, rounds 0.6172× and
0.6147×. All 14 official inputs and both engines passed. The largest
between-round process median spread (max/min − 1) was 6.72% on Lua Richards.
Two rounds characterize this session only. Use live alternating worker pairs
for attribution. [Workload differences](../benchmarks/suites/awfy/README.md#what-is-comparable)
include Storage representation and Havlak graph connections and passes.

Clean `9f985d07f`, Apple M1 Max (10 cores, 32 GiB), macOS 26.6.2 25G83,
AC power. Uptime load averages 2.81/3.12/3.07 before setup, 8.78/7.83/6.12
after the run and diagnostic build/count. Desktop activity remained. No
thermal or performance warning reported by `pmset -g therm`. No affinity,
clock, temperature or hardware counter measurements. Rust/Cargo 1.100.0,
LLVM 23.1.5, aarch64-apple-darwin, locked workspace Release opt-level 3,
default parallelism, warm target with changed dependencies, no environment
overrides. SDK source,jit,stdlib linked. Only interpreter frames observed
on the separate first-round probes. Execution cancellation off, normal GC,
16,384 frames and 32 MiB execution limit. Vendored PUC Lua 5.4.9 via
lua-src 551.0.2 and mlua 0.12.2.

`uv run python scripts/bench.py run awfy --full --engines vm,lua`, serial
single-threaded case processes, rotating engine order, two warmups and three
unbatched samples each. Medians of process medians in ms. Divide live Lua
by VM **within round** before taking each median speed ratio. Wall 374.65 s
including 35.06 s Cargo and 2.24 s KBC preparation (14 misses, four workers).
Only invocation time scores. Worker 25,575,696 bytes, SHA-256
`0f479878908ed023c45bea526002269c5dc439d230ff45d9d84f9ddfc3a7fbdb`,
workload `bda1be1a72b3ba726fadd950063bd516e31feda136dcc74489bde3b9dd47c8e9`.
SHA-256 of concatenated lowercase ASCII artifact SHA-256 hex strings in
[manifest order](../benchmarks/suites/awfy/cases.csv), no separators,
`48278e9879814c360a9466dc57f6bad7e6dc8c174553ff28a2beb7ae602cc14b`.
Source paths participate in identity. The retained executable and full
inputs enable live A/B on this machine.

Separate Release diagnostic build, same KBCs, one fresh verified invocation
per process. Assign a dense counter per linked record in `Projection::link`.
Increment it immediately after the observer point in `drive_until_boundary`,
without installing an observer. Sum by opcode. Static words / records include
dependencies (4 / 12 bytes each), KBC includes metadata. Dynamic dispatch,
MoveToOut (both banks) and CallDirect counts in millions. Count managed
objects and charged bytes at successful object and string publication,
collections at `collect_with_weak`. These include actor setup, exclude leased
literals and do not measure RSS or allocator calls. Probe removed after use.

| Case | n | VM ms | Lua ms | Lua/VM | KBC B | Words / records | Dispatch M | Out M | Direct M | Objects | Charged B | GC |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 3000 | 894.841 | 507.206 | 0.5668 | 1295634 | 4966 / 3508 | 294.204 | 0.009 | 0.009 | 3000 | 15024000 | 57 |
| Mandelbrot | 500 | 414.648 | 183.543 | 0.4426 | 1302575 | 5070 / 3592 | 138.091 | 0.000 | 0.000 | 0 | 0 | 0 |
| NBody | 250000 | 819.048 | 442.036 | 0.5397 | 1334567 | 5463 / 3832 | 201.251 | 9.750 | 0.250 | 7 | 384 | 0 |
| Queens | 1000 | 774.345 | 507.221 | 0.6550 | 1305373 | 5062 / 3582 | 192.214 | 37.273 | 12.082 | 40005 | 1280112 | 4 |
| Permute | 1000 | 983.125 | 646.290 | 0.6574 | 1299225 | 5001 / 3532 | 218.416 | 47.557 | 18.740 | 1002 | 32048 | 0 |
| List | 1500 | 1248.958 | 594.520 | 0.4760 | 1312301 | 5139 / 3634 | 355.292 | 29.771 | 8.511 | 97501 | 2304016 | 8 |
| Towers | 600 | 1640.122 | 697.453 | 0.4253 | 1310152 | 5104 / 3606 | 289.909 | 68.860 | 19.669 | 14771402 | 236486448 | 904 |
| Bounce | 1500 | 1042.488 | 632.994 | 0.6073 | 1333395 | 5505 / 3896 | 295.356 | 11.144 | 10.394 | 153000 | 8436000 | 32 |
| Storage | 1000 | 1454.777 | 1347.980 | 0.9266 | 1307519 | 5126 / 3635 | 222.345 | 53.824 | 9.560 | 20479001 | 586704016 | 1832 |
| Json | 100 | 1628.141 | 599.117 | 0.3680 | 1456741 | 6155 / 4388 | 150.202 | 25.320 | 6.895 | 4724502 | 81814292 | 156 |
| Richards | 100 | 2819.576 | 2690.473 | 0.9541 | 1358332 | 5596 / 3946 | 487.588 | 63.878 | 17.496 | 21916900 | 350803200 | 1350 |
| DeltaBlue | 12000 | 592.852 | 377.042 | 0.6360 | 1576367 | 7645 / 5367 | 104.707 | 18.667 | 5.642 | 1704987 | 42776064 | 18 |
| CD | 250 | 1766.379 | 1246.747 | 0.7058 | 1721862 | 9114 / 6424 | 385.162 | 66.952 | 26.148 | 6656775 | 172566552 | 908 |
| Havlak | 1500 | 2317.131 | 2505.068 | 1.0811 | 1601126 | 7641 / 5411 | 387.746 | 104.931 | 27.290 | 9557935 | 347372440 | 81 |

## IE08 M1 Max instruction paths

Use the [IE06 Release worker](#ie06-arm64-interpreter-baseline-2026-12-14).
Resolve `xcrun nm -n` and `xcrun llvm-objdump -d --no-show-raw-insn`
at the unslid addresses. The offset below is relative to 0x100600000.
The dispatch symbol spans 0x3680–0x6cac exclusive (13,868 bytes), saving
six register pairs and reserving another 448 bytes. `luaV_execute` starts at
0x10008c848 with its own dispatch table. Separate `sample PID 5 1` windows
after three warmups find 3,390 top-of-stack hits in the loop and 700 in
array access for Sieve, 4,036 in the loop for Mandelbrot, 3,540 in the loop
and 410 in try_enum_tag for List. Json has only 1,394 in the loop, 259 in
tiny malloc and 221 in xzm_free. These are wall samples. The sleeping parent
thread, inline frames and collapsed labels complicate percentages.

For [Sieve](../benchmarks/suites/awfy/micro/sieve.kgr#L10-L13), follow the
successful continuing path from each target back to 0x3958. Count each
AArch64 instruction including taken branches once. Read the u16 at
0x100f9a89e + 2 × (opcode − 1), multiply by four and add 0x100603a0c.
The observer-off fetch includes 0x3958 and 0x39c0–0x3a08. It copies w20,
checks the ordinal, loads the record base and computes base + 12 × PC
(`umaddl`). The opcode byte at +11 feeds a range test, table load, address
addition and indirect branch. Table base materialization is independent of
opcode extraction. Both need to finish before the dependent target is known.

| Word | Operation | Target | Instructions outside callees |
| --- | --- | --- | ---: |
| 11 | SubI32Imm | 3f88 | 19 |
| 12 | LoadConst | 3b50 | 19 |
| 13 | ArraySetScalar | 3a9c | 10 |
| 14 | AddI32 | 4230 | 23 |
| 15 | JumpIfLtI32 | 4018 | 23 |
| 17 | JumpBack | 3a0c | 2 |
| | Six fetches | 3958 | 120 |

216 instructions plus 65 in array_access = **281**, a static path count.
For the helper follow b688–b6d8, b700–b714, b780–b784, b86c–b8c8,
b9c8–b9d4, b998–b9a0 and b6ec–b6fc inclusive. Bool kind 2 selects table
byte 63 at 0x100f9aa55 + 2. Three bank bounds are separate from high index
bits, actual length, live array shape and bool validity. A byte store itself
takes one instruction. The 112-byte helper frame and second opcode switch
serve all array transfers. No inferred cycles, mispredicts or cache misses.

For checked i32 add, three operand loads, two data loads, adds, overflow
branch, sign extension and store suffice given a trusted base and fetched
record. Here the scalar pointer depends on the Scratch load and is distinct
from the length. Each operand adds the frame base and compares against that
length. The two data reads can overlap. Field reads at 4538 instead follow
the reference bank to a live object, then its header and tail. Calls at
3e70 and returns at 3ac4 both reload the frame vector, multiply depth by
24 and publish the PC before selecting or retiring a frame. Variant tests
at 3cd4 reload the ref base from the stack and call 0x10060df2c.
A stack access alone does not prove a register spill.

**Unexpected numeric work.** At 3a14 NumericBinary selects the register
right operand. Keys 0 and 2 branch to 3c74. The add path at 3c84 and 3c94
computes **both f32 and f64**, as does multiply at 460c and 461c. A width
test selects one result. The success path stores the payload and status at
frame offsets −152/−160 and reloads both before writing the destination.
The unused precision is an implementation cost. Separate rounding and the
dynamic value dependency between multiplies are required.

## IE11 Native result lifetime on M1 Max

[IE06 settings and initial executable](#ie06-arm64-interpreter-baseline-2026-12-14).
Same KBC, normal GC, no cancellation or instrumentation during timing.
Rebuilt worker SHA-256 `8cdcebb01e8a5b50acf792db537b5fdd8e0ec8da5256855669023220af93edf7`,
8.92 s incremental Cargo, 13,856 bytes for drive_until_boundary.
The original string comparison went through a general nominal constructor.
Of 3,929 worker stack samples in Json, 1,071 passed through PartialCompare,
including 790 through Compare and 388 through construct_enum. These are
nested counts. The new comparison closure at 0x1006c29c4 has no calls
to nominal construction, DTO validation or root registration.

Isolated dev Json probes, two warmups and three calibrated samples,
ABCDDCBA. Returning an owned Rust String from slice lowered elapsed time
6.38% despite an extra copy. Using page allocation for its managed copy
lowered it 8.28% against the original baseline. Passing the unpublished
builder lowered it 9.26%. Choose the last model. It avoids an intermediate
allocation and uses the existing exact admission. In a second run compare
link-prepared Ordering alone (−30.53%), builder alone (−10.17%) and both
(−40.21%). Original source and algorithm throughout.

The integrated dev ABBA screen (one warmup, three calibrated samples) gave
−39.32% Json and −1.97% geometric mean elapsed time over 14 cases. Monitor
NBody +3.31%, List +3.27% and Towers +3.16%. List does not call either new
operation. The main dispatch moved by 128 bytes and changed size. This
does not establish a layout cause. **Official input Json** ABBA BAAB,
fresh processes with two warmups and three unbatched samples, process medians
1,606.57–1,624.76 → 956.39–975.19 ms. Median **1,617.274 → 957.423 ms
(−40.80%)**. This is an isolated before/after pair, not a Lua rescore.

Separate [IE06 count method](#ie06-arm64-interpreter-baseline-2026-12-14)
with a counter at RootSlab insert. Full Json keeps the same per-record
counts, 4,724,502 managed allocations, 81,814,292 charged bytes, 156 GCs,
14,343 VM root slots presented to marking, 1,677,682 gray pops and 3,599,575
outgoing slots scanned. External registrations 3,297,300 → 0, matching
2,848,100 strings plus 449,200 comparison results. Scoped protection and
the direct managed slot remain. The first and second diagnostic builds
spent 50.32 and 49.09 ms inside instrumented collection, including counter
overhead. These times do not estimate a GC speedup or a fraction of the
unprobed interval.

Mechanism controls (ns per loop iteration including the harness). Use
`kg build` on a standalone main that calls check("aé🙂z", 100000), increments
an i32 index and counts a successful predicate each turn, returning 1 iff
all passed. Feed this fixed KBC to the same VM sampling worker, ABBA, two
warmups, five calibrated 50 ms samples. No official scores from these inputs.
The equality test reuses the same literal. Compare to "aé🙂zz" and match
Less or Some(Less). Slice bytes [1,7) and check "é🙂" after any unwrap.

| Predicate | Initial | Integrated |
| --- | ---: | ---: |
| i ≥ 0 | 17.58 | 17.63 |
| String equality | 20.37 | 20.02 |
| Byte length = 8 | 33.05 | 32.45 |
| Nonnegative sqrt of converted i | 43.31 | 43.07 |
| cmp | 1,109.19 | 54.18 |
| partial_cmp | 1,136.56 | 80.98 |
| slice | 143.39 | 90.28 |
| get_slice | 169.34 | 120.66 |

The cmp loop originally registered 100,000 external roots with **zero**
managed allocations. The fieldless value already fit inline. The bulk of
that cost was avoidable even without changing enum representation. The
partial_cmp and slice loops each allocated 100,000 objects and get_slice
allocated 200,000 in both builds. These contrasts include different
operation sequences. They do not isolate the price of one lock or malloc.

## IE10 sequential execution on M1 Max

[IE06 machine and inputs](#ie06-arm64-interpreter-baseline-2026-12-14).
Control [Native result worker](#ie11-native-result-lifetime-on-m1-max).
With the record suffix and flat numeric selection the executable is
25,567,952 bytes, SHA-256
`eaa452508ecd24155e83d27599a8a8b06412d6ba44a0df19b61ab4d2be73c8fa`.
Incremental Cargo 8.93 s. Dispatch grows from 13,856 to 14,284 bytes.
Same KBC, frame, records and dispatch count. At 0x100603ca4 advance x25
by 12 instead of recomputing a record from the ordinal at each step.
Two counters advance. The length load and subtraction for PC recovery
can proceed independently of the opcode load. A taken jump still rebuilds
the slice. At 0x100603ff0 and 0x100604974 direct f64 add and multiply
only compute one precision, passing x9 to the store at 0x100604ac0.
The indexed fallback still contains both precisions.

All 14 dev inputs, ABCCBA with one warmup and three calibrated samples.
Suffix alone saved 7.44% geometric mean elapsed time. Combined saved 8.39%.
The incremental numeric effect varies. Mandelbrot 27.699 → 27.010 → 25.767 ms,
CD 47.297 → 44.530 → 45.578 ms. Retain one list in place of the separate
multiply/add selector. Full-size ABBA, two warmups and three unbatched
samples per fresh process. Both process medians in ms, elapsed change
from the pair medians.

| Case | Native checkpoint | Combined | Change |
| --- | ---: | ---: | ---: |
| Sieve | 885.37 / 889.73 | 764.00 / 761.79 | −14.04% |
| Mandelbrot | 415.01 / 417.91 | 382.33 / 381.29 | −8.32% |
| NBody | 835.97 / 858.69 | 743.64 / 747.86 | −11.99% |
| List | 1275.90 / 1276.13 | 1129.79 / 1129.52 | −11.47% |
| CD | 1784.09 / 1779.49 | 1695.42 / 1691.41 | −4.96% |

These five cases saved 10.21% in aggregate. This sample excludes allocation
heavy cases and cannot establish an overall score.

## IE11 array length and enum representation on M1 Max

[IE06 setup](#ie06-arm64-interpreter-baseline-2026-12-14), identical KBC to
[the sequential control](#ie10-sequential-execution-on-m1-max). SHA-256
`bff40142d342ee8039ddd0181672986e3dbcb7a6f717d131c009482a7dbe5319`,
25,570,768 bytes, incremental Cargo 8.92 s, dispatch 14,716 bytes. No
additional linked tables, records, opcodes or object forms. Each tag test
or tag read drops one body-local aggregate site.

Dev screening with one warmup and three calibrated samples. On NBody,
selecting the scalar length adapter alone saved 6.12%, entering Native
directly from dispatch saved 2.96%, together 9.43%. A probe specializing
scalar cleanup as well saved only 7.95% and lost 3.33% on Bounce. In a
second 14-case screen, adding a scalar-only f64 sqrt registration improved
NBody from 41.149 to 40.427 ms but moved Bounce from 49.772 to 51.313 ms
and overall savings from 4.18% to 4.00%. Keep the ordinary math adapters.

Integrated 14-case dev ABBA BAAB saved **4.42%** elapsed. Largest regression
Mandelbrot +1.64% (25.65–26.21 → 26.00–26.65 ms). Full inputs, ABBA,
two warmups and three unbatched samples in each fresh process. Process
medians in ms and relative elapsed change.

| Case | Sequential control | Integrated | Change |
| --- | ---: | ---: | ---: |
| NBody | 755.10 / 747.66 | 684.20 / 679.39 | −9.26% |
| List | 1133.98 / 1131.39 | 1039.70 / 1040.84 | −8.16% |
| Towers | 1557.87 / 1561.32 | 1458.35 / 1465.89 | −6.25% |
| Storage | 1372.10 / 1376.11 | 1155.87 / 1161.85 | −15.66% |

Separate full invocation counts against IE06. Same dispatch totals.
A saved empty wrapper accounts for 16 charged bytes on this machine.

| Case | Objects saved | Remaining charged bytes | Collections before → after |
| --- | ---: | ---: | ---: |
| List | 4,500 | 2,232,016 | 8 → 8 |
| Towers | 4,924,800 | 157,689,648 | 904 → 603 |
| Storage | 9,556,000 | 433,808,016 | 1,832 → 1,999 |
| Richards | 9,520,700 | 198,472,000 | 1,350 → 763 |
| Json | 61,900 | 80,823,892 | 156 → 156 |

Storage's mark work still falls from 11,041,399 to 8,884,694 gray pops
and 33,802,601 to 27,063,058 slots visited. Its VM root slots rise from
124,240 to 131,930. The [pacer](../crates/kagari-runtime/src/heap.rs)
uses twice the live bytes after sweep with a minimum threshold. Fewer
allocated bytes do not imply fewer cycles when the survivors also change.
No threshold tuning or inference of pauses from collection counts.

## IE07 loop preparation on M1 Max

[IE06 settings](#ie06-arm64-interpreter-baseline-2026-12-14). Keep the
[IE11 worker](#ie11-array-length-and-enum-representation-on-m1-max)
fixed for execution on both sides. Compile original inputs with the
initial worker and with the new compiler, SHA-256
`63c5615119d01ce289ce400abbc856f8b62950346d1b6782d87317ba42db5ac3`.
Incremental Cargo 11.28 s. Control execution has the *same* interpreter
and machine layout as candidate execution. Only the input KBC varies.

On 14 dev cases ABCDDCBA, sharing deleted IDs saved 0.62%, moving
literals across single-block guards saved 0.53%, together 1.05%.
In the first combination, Sieve reloaded false 2,007,000 times instead
of 33,207,000 but separated a compare from a branch, replacing 2,007,000
JumpIfLtI32 by that many NumericBinary plus JumpIfFalse. Keep that pair
adjacent. ABCCBA with the original, combined and adjacency-preserving
versions saved 1.22% and 1.51% overall. Sieve 38.698 → 35.882 → 35.091 ms.
The retained version also leaves the first instruction untouched for
source attribution. Full ABBA on the three affected inner loops with
two warmups, three unbatched samples per process. Process medians in ms.

| Case | Initial KBC | New KBC | Elapsed change | KBC bytes | Dynamic dispatches |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | 775.89 / 774.55 | 703.02 / 704.02 | −9.25% | 1,295,634 → 1,295,634 | 294,204,009 → 263,004,009 |
| Mandelbrot | 393.40 / 392.18 | 369.57 / 382.42 | −4.28% | 1,302,575 → 1,301,688 | 138,091,422 → 129,277,731 |
| Bounce | 929.89 / 927.91 | 878.90 / 877.06 | −5.48% | 1,333,395 → 1,333,042 | 295,356,009 → 272,856,009 |

The separate invocation counter sees only the removed 31,200,000 loads
in Sieve. Mandelbrot loses 9,063,691 scalar copies and adds 250,000 jumps.
Bounce loses 22,500,000 scalar copies. NBody loses 249,999 literal loads.
CD loses 199 loads and adds one scalar copy. Havlak adds 110 scalar copies.
There is no time claim for these last three changes.

## IE10 borrowed banks and primary arithmetic on M1 Max

[IE06 settings](#ie06-arm64-interpreter-baseline-2026-12-14). Compare the
[loop worker](#ie07-loop-preparation-on-m1-max) with the integrated interpreter
using identical KBCs from that compiler. Full KBC set digest in manifest
order `7fb7ff74ca9122b6b097b213bc3597f3c388942053cb5cfe296099a7f9f501a5`.
Candidate `74b67c26d69c5c109222b83f739309aa5f368bf0ba910e4bf8beff08e0cc4065`,
25,588,160 bytes, incremental Cargo 8.95 s. Dispatch 14,716 → 15,584 B.
No change to dynamic dispatch count. Dev ABBA saved 7.13% over 14 cases.
The separate [arithmetic controls](compiler-mir-modernization-plan.md#ie10-typed-execution-selection)
in ns per iteration for f32, f64, u64, shift and divide respectively were
11.20 → 11.09, 11.20 → 6.83, 5.07 → 4.97, 7.56 → 7.45 and 8.07 → 8.19.
The last candidate processes measured 8.31 and 8.07. No claim for small
changes.

**Machine path.** Offset from 0x100600000. In the continuing inner Sieve
iteration, five primary dispatches from 4214–4220 then 42c0–42fc take 20
instructions each. Four pass through 4210 as well. The checked subtract at
5770 and add at 5424 take 15 and 18 including 57cc–57dc. The bool store at
50b8–515c, 5d44–48 and 5d60–64 takes 46. The live receiver, length, physical
kind, u32 index, carrier and all three bank bounds remain checked. One
indirect kind dispatch remains. No call or array helper prologue. The
fallthrough compare at 4610–20, 4744–70 and 5bb0–b8 takes 20. The back
edge at 47f0–480c takes eight. **211 vs [281 initially](#ie08-m1-max-instruction-paths)**.
This counts a path with no observer or cancellation. The compiler removed
the in-loop load. The interpreter eliminated the helper call and repeated
base resolution. The suffix recomputes a target on back edges.

An f64 register multiply takes 29 instructions through the next loop edge
(4210–20, 42c0–cc, 5280–98, 5a40–70). x23 is the record, x28 and x20 the
scalar base and length. Both operand loads use the scaled lane directly.
Only fmul d0,d0,d1 computes a result. Three independent slot bounds remain.
A field read at 54d8 still depends on a reference load from x16 followed by
the object's tag at offset two before the physical tail selection. The
direct call prefix at 4624–60 now addresses the current frame once to
publish and read both bases and the image. None of these counts imply cycles.

**Full inputs, live ABBA.** Two warmups and three samples, independent
process medians in ms. Include Storage because it regressed in dev.

| Case | Post-MIR | Integrated | Elapsed change |
| --- | ---: | ---: | ---: |
| Sieve | 694.11 / 702.36 | 645.59 / 643.55 | −7.68% |
| Mandelbrot | 360.44 / 360.26 | 260.68 / 261.94 | −27.48% |
| NBody | 674.52 / 671.42 | 551.32 / 546.20 | −18.46% |
| Permute | 930.49 / 928.37 | 825.74 / 821.28 | −11.40% |
| Towers | 1469.60 / 1475.49 | 1412.12 / 1409.22 | −4.20% |
| Storage | 1175.61 / 1160.84 | 1186.68 / 1196.65 | +2.01% |

Read these numbers alongside the [placement control](compiler-mir-modernization-plan.md#ie10-integration-and-a-stronger-placement-control).
The main indirect branch at 42fc is in a favorable position in this build.
Future changes can move it. The instruction counts and eliminated ownership
transitions are more portable evidence than the exact elapsed changes.

## IE11 immutable UTF-8 leaves on M1 Max

[IE06 environment and method](#ie06-arm64-interpreter-baseline-2026-12-14),
same KBC from `48f874452` in both workers. Full Json ABBA, 100 iterations,
two warmups and three samples per process. Control SHA-256
`5672e5a87ff888f0048f9f4f614158d381eabb6d2c9066358dcfb82947d36557`,
893.43 / 896.83 ms. Static leaves
`7aaa422b63069bc85677887e8511590e6f318a7edc6cd6c2ccc15f469509c899`,
812.71 / 803.44 ms, **−9.73%**. Release rebuild 9.04 s incremental,
25,588,048 → 25,588,176 file bytes. Both loops 15,584 B with first
indirect branch at 0x10060403c and 0x10060407c respectively.

Separate diagnostic workers on that product. Count the two string paths
at materialization, charges at publication, and visits inside the marker.
143,175,034 dispatches on both. 2,607,300 static results leave 240,800
owned blocks. Object publications 4,662,602 → 2,055,302, charged bytes
80,823,892 → 49,536,292, collections 156 → 101, gray pops 1,700,953 →
1,057,740 and edge slots 3,648,956 → 2,268,783. The 31,287,600 B
difference equals 12 charged bytes per avoided block. No new execution
records, per-actor cache or product preparation. Static storage for the
129 leaves is 1,548 B on this host. File growth includes linker padding.

## IE12 aggregate layout on M1 Max

[IE06 method](#ie06-arm64-interpreter-baseline-2026-12-14), same
`48f874452` KBC and [immutable text control](#ie11-immutable-utf-8-leaves-on-m1-max)
in both comparisons. Linked inline, single-edge and general constructors,
two u16 lengths for ordinary objects and borrowed typed tails. Release
worker SHA-256 `1901ffc414d5c8f31357bcbffe28ed803d633d7ef61a38dd009acb94ddc7114f`,
25,588,576 B, 9.00 s incremental. Dev all 14 grouped ABBA **−5.03%**.
Full BAAB, two warmups and three samples, fresh process medians in ms.
Probe high field traffic, allocation and an arithmetic control separately.

| Case | Before | After | Elapsed |
| --- | ---: | ---: | ---: |
| Mandelbrot | 258.41 / 261.59 | 255.64 / 256.82 | −1.45% |
| NBody | 545.77 / 547.70 | 516.85 / 515.47 | −5.59% |
| List | 983.14 / 984.95 | 861.76 / 869.46 | −12.04% |
| Towers | 1404.55 / 1398.52 | 1323.11 / 1318.22 | −5.77% |
| Bounce | 791.28 / 794.14 | 746.66 / 745.23 | −5.90% |
| Storage | 1188.87 / 1200.39 | 1152.61 / 1144.11 | −3.87% |
| Richards | 2362.89 / 2353.89 | 2201.23 / 2190.68 | −6.89% |

The loop shrinks 15,584 → 15,148 B. For List's Element.next, the control
executes 39 instructions outside fetch through 0x100605290–52c0,
56b8–56f0 and 5b98–5bc0. After checking tag it repeats null and immediate
checks and decodes the kind to select a tail start. The new path at
0x100604dc0–4e24 has 26 instructions including the continuation. The same
target serves a reference enum payload. It still checks receiver, kind,
tag, both bank indices and the tail offset. At 0x100605198 the scalar
version loads both counts in one word. Compare the offset against the
high half, then add the low half scaled by eight at 51b0–51b4. The
one-edge constructor stores the traced word at 0x1006be5fc. Record width
and wire product are unchanged. These paths explain work removed in the
field cases. They cannot explain the Mandelbrot change. Both branches
have the same offset within 64 B but the code and addresses still differ.

Full diagnostic builds on identical KBC. AggregateSite 24 B on the new
worker. List charges 2,232,016 B on both sides and executes 46,500
one-edge boxes against 57,339,000 reference field reads. Towers still allocates
9,837,600 such boxes, still charges 157,689,648 B and still collects
603 times. Neither gain requires eliminating a wrapper. On Havlak the
2,395,214 mixed Script constructions help explain a different effect.
With 7,475,525 publications on both sides, charge falls 314,053,880 →
280,273,896 B and collections 73 → 68. DeltaBlue 40,278,256 → 38,549,600 B
(17 collections both). CD 149,000,152 → 147,329,016 B (802 → 803).
Lower charge can move collection to a different live set.

## IE12 stack ownership on M1 Max

[IE06 protocol](#ie06-arm64-interpreter-baseline-2026-12-14).
Reuse the same products as the [aggregate control](#ie12-aggregate-layout-on-m1-max).
Record the physical ends of both banks at link and remove the Scratch
admission cache. SHA-256
`8f89635e6f26f11711eee46713a1f81c3c7038a146bcf242051549c5963b59a2`,
25,590,416 B, incremental Release 9.74 s. Dev grouped ABBA −0.47%.
Full BAAB −0.42% across four call-intensive inputs. Two warmups, three
samples per fresh process. Process medians in ms.

| Input | Cached | Linked ends and live capacity | Elapsed |
| --- | ---: | ---: | ---: |
| Queens | 611.78 / 617.15 | 612.44 / 612.35 | −0.34% |
| Permute | 714.94 / 719.84 | 715.25 / 710.42 | −0.64% |
| Towers | 1330.76 / 1331.69 | 1330.35 / 1334.93 | +0.11% |
| Havlak | 2020.78 / 2006.87 | 2013.76 / 1980.55 | −0.83% |

No material speed claim. The [earlier controls](compiler-mir-modernization-plan.md#ie12-remove-redundant-stack-state)
also saw regressions. At 0x1006048e4–4900 two loads and two additions
form the ends, down from four each. Adding all five committed byte
counts still requires overflow checks. The loop grows 15,148 → 15,212 B,
the first indirect branch moves 3efc → 3ebc. The simplification saves
five usize fields per Scratch and removes synchronization of cached
state across pooling and guard growth. The frame remains 24 B.

## IE12 ARM64 segments on M1 Max

[IE06 protocol](#ie06-arm64-interpreter-baseline-2026-12-14), unchanged
[stack control and products](#ie12-stack-ownership-on-m1-max). Same 12 B
records and 24 B frames. Worker SHA-256
`5ff46a64d92b5c614e124f293a3d7691897d30519028ca2534f8403ab7ef92d4`,
25,590,240 B, incremental Release 14.51 s. Dev grouped BAAB −16.14%
across 14, previously −16.32% ABBA before consolidating the declarations.
Byte-identical segment and Rust loop across that change. Full BAAB on
arithmetic, objects, calls and two lower-coverage controls, −21.37%
**on these eight**. Two warmups, three samples, fresh process medians in ms.

| Input | Portable | With segments | Elapsed |
| --- | ---: | ---: | ---: |
| Sieve | 627.97 / 627.44 | 316.15 / 312.36 | −49.94% |
| Mandelbrot | 255.40 / 260.44 | 186.86 / 186.69 | −27.59% |
| NBody | 524.80 / 524.69 | 409.44 / 410.97 | −21.83% |
| List | 866.34 / 857.30 | 682.35 / 688.17 | −20.49% |
| Towers | 1315.19 / 1313.88 | 1037.87 / 1022.07 | −21.65% |
| Json | 773.43 / 775.63 | 756.60 / 766.72 | −1.66% |
| Richards | 2182.99 / 2193.20 | 1847.80 / 1859.10 | −15.29% |
| Havlak | 1919.52 / 1917.87 | 1907.30 / 1906.21 | −0.62% |

Rust loop 15,428 B from 0x100603780. Leaf 0x1006e3dc0–0x1006e4924
(exclusive), 1,892 B instructions and 1,024 B relative i32 table.
Read all 256 signed entries at 0x1006e4524 relative to the table.
All destinations are aligned inside the leaf, 38 keys select operations,
the other 218 return at 0x1006e3dd8. Use the [IE08 method](#ie08-m1-max-instruction-paths).
A scalar move takes nine instructions, f64 multiply twelve and an ordinary
reference field read 25. Each includes the next dispatch. With registers
x0–x6 live, the key load, offset load, address addition and indirect
branch depend on the next PC. The separate handlers have distinct
indirect branch sites. No frame spill, helper call or PC publication
inside the run.

Sieve inner loop continuing path, word PCs 12, 13, 14, 15, 17.
`SubI32Imm` 13 instructions at 0x1006e3f14, bool `ArraySetScalar` 27
at 4240 (continue at 42ac), `AddI32` 14 at 3e70, `JumpIfLtI32` 14
at 40c8, `JumpBack` six at 4070 with cancellation disabled. Total **74**
vs 211 after borrowing registers and 281 initially. This includes overflow
checks, null and immediate rejection, array kind, full-width unsigned
index against actual length, bool kind and canonical value. Five indirect
branches remain. Path instructions do not measure cycles. In particular
the [conditional select control](compiler-mir-modernization-plan.md#ie12-arm64-branch-dependency)
hurts despite similar counts.

## IE13 first M1 Max comparison

**1.0358× PUC Lua 5.4.9** across all 14 inputs, up from 0.6160×.
Micro 1.0198×, macro 1.0652×. Seven leads, seven deficits. Both rounds
independently clear parity (1.0300× and 1.0410×). The largest remaining
deficits are Towers, DeltaBlue and List.

This is the first integration control, before the counted i32 step.
See the [additional experiments](compiler-mir-modernization-plan.md#ie13-short-numeric-loops).
Only the i32 counted step changes after this checkpoint.

Repeat `uv run python scripts/bench.py run awfy --full --engines vm,lua`
on clean B `d5cf19a00` using the [A environment, inputs and scoring](#ie06-arm64-interpreter-baseline-2026-12-14).
MacBook on AC, load averages 2.48/12.99/15.94 before and 1.82/7.01/12.52
after, no thermal or performance warning from pmset. No concurrent builds
or profiles. Desktop scheduling, core placement and clocks uncontrolled.
B wall 255.27 s including 0.09 s Cargo and 0.01 s for 14 cache hits.
The preceding warm incremental Release build took 11.31 s. Comparing
these Cargo times with a partially cold build would mix different work.
All oracles passed. The separate first-round probes report interpreted
frames only on each input, zero JIT and AOT. Workload hash unchanged.
B worker SHA-256
`260313a4ca5708cc86424c86c36b90f3b81dd2f2d4c938c5d43256c3a99143a1`.
Aggregate KBC digest
`28c2fac6e2847494333498d5cf93c3faa85cdc958d6e158736e2071e17a679fa`.

The live ABBA check uses A and B with their own verified products,
before this Lua comparison. Two warmups and three samples per fresh
process. Load began at 55.58/30.51/21.34 with indexing activity and
declined to 2.48/12.99/15.94. VM elapsed GM fell 41.74% over 14, vs
42.37% comparing the two official sessions. Between rounds the median
process spread (max/min − 1) is 0.50% VM and 0.78% Lua. Largest spreads
3.25% VM DeltaBlue and 13.63% Lua List. A lead of this size needs
qualification. Omitting Sieve alone would give 1.0025×.

### Compilation, storage and memory

Use the original and first IE13 sources with the same temporary timing probes
in the [AWFY worker](../benchmarks/src/awfy.rs). Eight fresh Release
processes in ABBABAAB order. In each, one SDK and engine, all 14 full
sources once in manifest order, current files and warm OS caches. Time
the four calls separately with Instant. Assert every recompiled artifact
is byte-identical to its frozen version outside those intervals. No script
execution. The table gives median summed ms over 14 per process with
min–max across the four processes. Actor creation here covers only the
runtime constructor. Deferred work, source assembly, SDK setup and
destruction are outside those four timers.

| Phase | A ms | B ms |
| --- | ---: | ---: |
| compile_artifact | 4746.02 (4738.69–4790.37) | 4753.95 (4724.21–4779.06) |
| verify_artifact | 746.32 (743.62–750.31) | 742.87 (740.95–753.81) |
| engine.link | 112.75 (111.67–114.38) | 113.14 (112.54–115.53) |
| program.runtime | 0.0104 (0.0100–0.1472) | 0.0130 (0.0105–0.0230) |

No clear compile or link movement here. The constructor is very small
relative to timer and startup noise. No clean Cargo build comparison.
The larger [compiler scaling issue](compiler-mir-modernization-plan.md#integrated-evaluation)
has a different workload.

Use `/usr/bin/time -l`, median process peaks in MiB. Also run the frozen
execution workers ABBA with NBody, Storage, Json and Havlak in one process,
each once, no warmup, from verified KBC. These sample floating arithmetic,
tree allocation, strings and deep calls. Peak resident set and Darwin peak
memory footprint count different process resources. Both include executable
and setup. Neither isolates managed memory or measures a retained leak.

| Group | A RSS | B RSS | A footprint | B footprint |
| --- | ---: | ---: | ---: | ---: |
| Compile, verify and link | 133.45 | 132.90 | 96.86 | 96.56 |
| Four execution cases | 78.75 | 75.73 | 61.86 | 62.98 |

Release executable 25,575,696 → 25,592,752 B (+17,056). This includes
other linked backends and the Lua worker. Use the [IE08 method](#ie08-m1-max-instruction-paths).
Rust drive_until_boundary 13,868 → 15,512 B, B at 0x100603d40.
The fixed ARM64 leaf begins at 0x1006e9100. 2,332 B instructions and
1,024 B relative table at 0x1006e9a1c, excluding the 60 B gap to the
next symbol. All 256 offsets checked against aligned code in the leaf.
41 primary keys enter handlers and 215 go to the uncommitted return at
0x1006e9118. Byte-identical to the [numeric and caller checkpoint](compiler-mir-modernization-plan.md#ie12-residual-exits-and-selected-callers)
including the table. B call_native 312 B at 0x10060c628.
Release size_of for Scratch 184 → 144 B and NativeOutput 32 → 40 B.
Unchanged sizes in bytes are CallFrame 24, PreparedFunc 376, GcHeap 544,
AggregateSite 24, PreparedNativeCall 112, GcSlot 8, PreparedInstruction 12,
Limits 24. These exclude owned buffers. All 14 serialized KBC files total
19,515,169 → 19,368,392 B including metadata and repeated libraries.

### Where execution still spends time

Same [wall sampling method](#ie08-m1-max-instruction-paths), three full
warmups followed by a ten-second execution window per input. Use the first IE13
worker with `awfy profile NAME`. Count the top frames in a separate five
second sample. Ignore the waiting parent. Inline work can appear in the
loop itself. These counts verify exposure independently of inserted
counters. They cannot resolve the fraction of the gap to Lua.

| Case | Rust loop | Leaf | Other top frames |
| --- | ---: | ---: | --- |
| Towers | 1,560 | 1,362 | execute_effect 264, Classes::allocate 81, alloc_edge 79, publish_tail 62 |
| List | 882 | 2,697 | Scratch::registers 37 |
| DeltaBlue | 1,467 | 851 | try_call_active_closure 202, call_linked_native 127, buffer_operation 61 |
| Json | 1,502 | 917 | execute_effect 281, call_linked_native 212, call_native and materialize_native_output 95 each |

[Independent collection controls](compiler-mir-modernization-plan.md#ie11-aggregate-projections-and-independent-collections)
on the same fixed inputs, ABBA, two warmups and five calibrated 50 ms
samples. Process medians in ms, Vec 9.119 / 9.001 → 7.322 / 7.298 and
HashMap 11.039 / 11.029 → 9.780 / 9.767. The Script collections still
execute their guards, calls and Buffer access. No Lua score for these.

### Independent numeric controls

Use the [scalar recurrence protocol](compiler-mir-modernization-plan.md#ie10-typed-execution-selection)
with the [extended set](compiler-mir-modernization-plan.md#ie12-transfers-on-the-compact-field-layout).
The two engines receive the same kg-built KBC for each input. One warmup,
three calibrated 50 ms samples, ABBA. Process medians in ns per loop
iteration. The last column counts instructions executed in the ARM leaf
in the repeated portion, separately from timing. The numerator excludes
entry and final result validation. These small programs isolate a risk
which the AWFY averages obscure.

| Update | A | B | ARM steps / loop steps |
| --- | ---: | ---: | ---: |
| i64 add | 4.977 / 4.964 | 6.211 / 6.215 | 0 / 2 |
| u32 add | 5.895 / 5.896 | 8.070 / 8.115 | 0 / 2 |
| u64 add | 5.408 / 5.438 | 8.067 / 8.070 | 0 / 2 |
| i8 xor | 7.757 / 7.757 | 9.621 / 9.617 | 0 / 2 |
| u8 add via u64 | 20.481 / 20.520 | 29.583 / 29.403 | 0 / 5 |
| i32 shift and xor | 9.000 / 9.020 | 14.391 / 13.958 | 0 / 3 |
| bool negation | 6.514 / 6.515 | 7.448 / 7.447 | 0 / 2 |
| char alternation | 17.016 / 16.987 | 12.816 / 12.811 | 3.5 / 5.5 |
| f32 multiply and add | 12.396 / 12.398 | 12.410 / 12.434 | 0 / 3 |
| f64 multiply and add | 12.427 / 12.424 | 6.854 / 6.828 | 2 / 3 |
| i32 divide and add | 9.616 / 9.620 | 9.008 / 8.998 | 1 / 3 |

A 250,000-turn u64 addition executes NumericBinary key 3 and ForLoopI32
250,000 times each. Both return before committing. The only 13 committed
leaf steps occur outside the loop. At 0x1006040ac–c4 the caller prepares
arguments and calls the leaf. Even an unmapped opcode needs six entry
instructions and two for return at 0x1006e9100–1c. A register binary
also checks up to five secondary keys. At 0x1006040c8–e0 Rust reconstructs
the suffix length using madd, sub, lsr and a reciprocal multiply before
executing the word. See the [intervention](compiler-mir-modernization-plan.md#ie13-short-numeric-loops)
for measured transition effects. Do not generalize the AWFY result to
all numerical code.

## IE13 final M1 Max comparison

**1.0343× PUC Lua 5.4.9** across 14 official inputs, up from 0.6160×.
Micro 1.0089× and macro 1.0816×. 7 leads and 7 deficits.
Round GMs 1.0360× and 1.0324×. Largest deficits in Towers, DeltaBlue and List.
The [review](runtime-architecture-review.md#14-interpreter-convergence-on-apple-arm64)
covers remaining work and the [plan](compiler-mir-modernization-plan.md#ie13-integration-decision)
records integration limits. The lead is narrow and specific to this host.

### Official pairs

A is [IE06](#ie06-arm64-interpreter-baseline-2026-12-14) at `9f985d07f`.
B is clean `53e16951b` after the [counted step](compiler-mir-modernization-plan.md#ie13-short-numeric-loops).
Repeat `uv run python scripts/bench.py run awfy --full --engines vm,lua`.
Same M1 Max, toolchains, Release profile, features, cancellation off,
normal GC, warmups, samples, input sizes and workload hash as A. No
concurrent profiling or build. AC power, load averages 11.33/8.98/10.45
before and 3.88/5.75/8.56 after. No thermal or performance warning from
pmset. Core selection, temperature, clocks and desktop activity uncontrolled.
Wall 255.65 s including 0.10 s Cargo and 0.01 s for 14 KBC cache hits.
The preceding warm incremental Release build took 8.90 s. All oracles passed.
The separate first-round VM probes show only interpreted frames, zero
JIT and AOT in every case. Worker SHA-256
`8c5230c1ff72aa904b21a23b92d82c05b7fb16122e47deda76563d0e0664c911`.
KBC digest as in the [first IE13 comparison](#ie13-first-m1-max-comparison),
identical bytes in each of the 14 products.

A/B divides VM medians from separate official sessions. Each vs Lua
column divides live Lua by VM within each round and takes the median
of those ratios. Times in ms per invocation. Summary rows are the
geometric mean of each column with equal case weights.

| Case | VM A ms | VM B ms | Lua A ms | Lua B ms | A/B | A vs Lua | B vs Lua | B round 1 / 2 vs Lua |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 894.841 | 313.458 | 507.206 | 503.263 | 2.855 | 0.5668 | 1.6055 | 1.6014 / 1.6096 |
| Mandelbrot | 414.648 | 186.186 | 183.543 | 180.760 | 2.227 | 0.4426 | 0.9709 | 0.9713 / 0.9704 |
| NBody | 819.048 | 369.101 | 442.036 | 385.987 | 2.219 | 0.5397 | 1.0458 | 1.0662 / 1.0254 |
| Queens | 774.345 | 514.530 | 507.221 | 469.970 | 1.505 | 0.6550 | 0.9134 | 0.9165 / 0.9103 |
| Permute | 983.125 | 628.962 | 646.290 | 642.400 | 1.563 | 0.6574 | 1.0214 | 1.0254 / 1.0174 |
| List | 1248.958 | 687.061 | 594.520 | 580.942 | 1.818 | 0.4760 | 0.8456 | 0.8497 / 0.8414 |
| Towers | 1640.122 | 1017.499 | 697.453 | 667.240 | 1.612 | 0.4253 | 0.6558 | 0.6425 / 0.6691 |
| Bounce | 1042.488 | 601.260 | 632.994 | 627.748 | 1.734 | 0.6073 | 1.0440 | 1.0285 / 1.0595 |
| Storage | 1454.777 | 1086.997 | 1347.980 | 1336.900 | 1.338 | 0.9266 | 1.2302 | 1.2539 / 1.2065 |
| Json | 1628.141 | 632.134 | 599.117 | 589.064 | 2.576 | 0.3680 | 0.9319 | 0.9169 / 0.9468 |
| Richards | 2819.576 | 1767.875 | 2690.473 | 2694.267 | 1.595 | 0.9541 | 1.5242 | 1.5656 / 1.4827 |
| DeltaBlue | 592.852 | 438.949 | 377.042 | 357.073 | 1.351 | 0.6360 | 0.8135 | 0.8148 / 0.8122 |
| CD | 1766.379 | 1232.746 | 1246.747 | 1232.183 | 1.433 | 0.7058 | 0.9995 | 0.9962 / 1.0029 |
| Havlak | 2317.131 | 1816.372 | 2505.068 | 2327.993 | 1.276 | 1.0811 | 1.2817 | 1.2836 / 1.2798 |
| Micro | 963.969 | 527.922 | 552.186 | 532.605 | 1.826 | 0.5728 | 1.0089 | 1.0104 / 1.0073 |
| Macro | 1619.464 | 1018.945 | 1136.752 | 1102.055 | 1.589 | 0.7019 | 1.0816 | 1.0838 / 1.0791 |
| All | 1160.193 | 667.671 | 714.625 | 690.542 | 1.738 | 0.6160 | 1.0343 | 1.0360 / 1.0324 |

VM elapsed GM fell 42.45%. All 14 improved. Largest reduction
Sieve (64.97%), smallest Havlak (21.61%). Live Lua elapsed
fell 3.37%. Between rounds the median process spread
(max/min − 1) in B is 0.49% VM and 1.05% Lua. Largest spreads
2.49% on Storage for VM and 4.89% on Richards for Lua. Two rounds provide
limited evidence about variability. In a sensitivity check removing
Sieve alone lowers the GM to 0.9999×. All 14 count officially.
See the [workload differences](../benchmarks/suites/awfy/README.md#what-is-comparable),
especially variable arrays in Storage, optional links in List, initialization
in Json and graph construction and pass counts in Havlak.

### Live VM pairs

After the Lua run, alternate frozen workers BAAB per case. Check both
executables and their own KBC hashes. Fresh process per letter with
`awfy vm full 2 3 0 false NAME 0 KBC`. Validate each result through
[the official reader](../benchmarks/tools/awfy_results.py). Take each
process median, then the median for each worker. This includes all
compiler and interpreter changes. Load averages 3.88/5.75/8.56 →
2.58/3.47/6.62. Independent speedup **1.718×**, elapsed reduction **41.79%**.

| Case | A processes ms | B processes ms | A/B | B elapsed reduction |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 884.17 / 885.81 | 314.92 / 312.50 | 2.821 | 64.55% |
| Mandelbrot | 414.16 / 415.73 | 186.49 / 186.24 | 2.227 | 55.09% |
| NBody | 803.50 / 804.65 | 365.22 / 365.78 | 2.200 | 54.54% |
| Queens | 767.81 / 766.20 | 516.28 / 512.53 | 1.491 | 32.93% |
| Permute | 972.76 / 976.22 | 629.47 / 628.11 | 1.550 | 35.48% |
| List | 1238.98 / 1237.51 | 688.05 / 685.11 | 1.803 | 44.55% |
| Towers | 1616.42 / 1614.04 | 1022.34 / 1016.94 | 1.584 | 36.87% |
| Bounce | 1017.78 / 1018.51 | 599.48 / 599.04 | 1.699 | 41.14% |
| Storage | 1442.01 / 1437.91 | 1079.98 / 1079.39 | 1.334 | 25.02% |
| Json | 1610.63 / 1625.18 | 631.55 / 631.45 | 2.562 | 60.97% |
| Richards | 2793.75 / 2785.24 | 1767.60 / 1758.98 | 1.582 | 36.79% |
| DeltaBlue | 573.60 / 577.62 | 438.93 / 438.34 | 1.312 | 23.80% |
| CD | 1750.87 / 1751.14 | 1230.15 / 1232.82 | 1.422 | 29.67% |
| Havlak | 2257.93 / 2262.40 | 1811.93 / 1809.58 | 1.248 | 19.88% |
| Micro | 952.60 / 952.99 | 527.72 / 526.10 | 1.808 | 44.70% |
| Macro | 1591.30 / 1596.10 | 1017.79 / 1016.67 | 1.567 | 36.17% |
| All | 1144.18 / 1145.72 | 667.24 / 665.65 | 1.718 | 41.79% |

### Final preparation and storage

Repeat the [IE13 phase and peak measurements](#compilation-storage-and-memory)
with the final worker sources and the original setup control. Four
processes per side in ABBABAAB order for preparation, same four inputs
for the separate ABBA execution memory check. Rebuilt bytes checked
against each frozen product after timing. Cells give medians and
min–max over fresh processes. Preparation times sum all 14 inputs.
RSS and footprint include setup and process resources.

| Measurement | A | B |
| --- | ---: | ---: |
| Compile ms | 4751.51 (4727.63–4858.20) | 4745.55 (4738.37–4768.83) |
| Verify ms | 744.61 (742.67–748.86) | 745.60 (741.64–755.62) |
| Link ms | 111.77 (111.72–115.83) | 113.89 (112.12–114.96) |
| Runtime constructor ms | 0.0113 (0.0108–0.0951) | 0.0139 (0.0109–0.0270) |
| Preparation peak RSS MiB | 131.75 (130.81–136.44) | 133.02 (129.69–134.83) |
| Preparation peak footprint MiB | 94.37 (93.69–98.38) | 95.27 (91.25–96.77) |
| Four cases peak RSS MiB | 78.10 (77.77–78.44) | 75.79 (75.61–75.97) |
| Four cases peak footprint MiB | 61.20 (60.84–61.55) | 63.08 (62.89–63.27) |

The executable is 25,592,752 B, up 17,056 B from IE06. The Rust
dispatcher spans 15,512 B from 0x100603d40. ARM leaf at 0x1006e9100,
2,396 B of instructions plus a 1,024 B relative table at 0x1006e9a5c.
42 entries select handlers and 214 select the uncommitted return.
The counted step adds 64 B. The [first IE13 type sizes](#compilation-storage-and-memory)
still apply. No per-body storage, worker size or KBC change for this step.
The compile and link ranges overlap. There is no basis for claiming
faster preparation or a consistent reduction in process memory.

### Counter and cost definitions

Count a separate Release build. For each full product run the ordinary
benchmark VM worker with zero warmups, one sample, no batching and no
observer. Count one entry at each original record after observation in
a portable build using the same KBC, including the four f64 primary
forms under NumericBinary. With segments enabled count fetches within
the leaf, subtract its final uncommitted fetch on each visit and add
one Rust step on return. Check both totals for every input. A Rust exit
can be a successful call or return. It need not be a trap. The table
below reports committed instructions, not fetch attempts. No Lua hook
or timing instrumentation is involved in the official elapsed results.

The 14 products together have 82,587 → 80,832 compact 4-byte words
and 58,353 → 56,961 prepared 12-byte records, including repeated
dependencies. This gives 330,348 → 323,328 bytes of words and
700,236 → 683,532 bytes of records alone. Other tables and debug data
are separate. Summing declared local slots by body gives 12,585 → 12,036
references and 9,579 → 9,261 scalars. Maximum outgoing counts summed by
body stay at 4,214 and 3,186. These sums do not measure stack peaks.

One invocation per full input gives 3,722,483,091 → 3,476,307,543
committed operations (−6.61%). Ordinary moves drop 243,681,890 →
51,080,434. Staging stays at 537,935,801. For attribution, group
consecutive staged moves immediately before an operation in the same
body and require every site's execution count to match the consumer.
360,518,707 precede direct calls, 70,281,630 Native calls, 23,516,358
closure calls and 83,619,106 other constructions and concatenation.
Equal frequencies do not prove the absence of alternate entries for
fusion. The [call packing and chaining experiments](compiler-mir-modernization-plan.md#ie12-short-transfers-after-segmentation)
show why this number is not a forecast of removable time.

Measure heap admissions and GC separately at the same points as IE06.
The arithmetic totals below are for exposure only. Each workload has
its own fresh actor and full input count. The speed estimator weights
workloads equally, independent of those totals.

A second screen looks backward through each same-count staging run to
the preceding producer in that body. Match its written bank and slot
against each move source. Include constants, copies, ordinary arithmetic,
casts, comparisons, tag reads, field, payload and array reads. This finds
115,940,496 potential matches, only 41,968,756 immediately adjacent
(1.21% of all operations). Reference fields account for 25,214,287
adjacent matches. No last-use, intervening entry or alias proof in
this count. It measures the opportunity for that particular local rule.
Earlier arguments and direct staging of call returns pose separate
lifetime questions.

Peak is the maximum live-byte charge observed after publication for the
given input. Count collections and time from MarkCycle creation through
marking it finished, including instrumentation. GC ms are cumulative for
each diagnostic process. A and B totals are 412.49 and 255.66 ms across
14 processes with different counter overhead. Do not divide by official
times or use these to estimate a speedup or the worst individual pause.
ARM % counts committed operations in the leaf, including branches.
Steps/visit includes visits with zero completed operations. Sieve still executes 21,003
Rust steps despite rounding to 100.0%.

| Case | KBC B | Words / records | Steps M | ARM % | Steps/visit | Objects | Charged B | Peak B | GC | GC ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 1287079 | 4862 / 3426 | 263.001 | 100.0 | 12521.07 | 3000 | 15024000 | 260416 | 57 | 0.05 |
| Mandelbrot | 1293071 | 4968 / 3511 | 129.277 | 99.4 | 171.02 | 0 | 0 | 0 | 0 | 0.00 |
| NBody | 1325949 | 5360 / 3750 | 201.001 | 95.1 | 19.62 | 7 | 384 | 384 | 0 | 0.00 |
| Queens | 1296368 | 4954 / 3496 | 170.203 | 85.8 | 6.03 | 40005 | 1280112 | 262176 | 4 | 0.01 |
| Permute | 1290506 | 4895 / 3448 | 201.095 | 81.4 | 4.37 | 1002 | 32048 | 32048 | 0 | 0.00 |
| List | 1302792 | 5027 / 3544 | 348.906 | 95.1 | 19.38 | 93001 | 2232016 | 262144 | 8 | 0.02 |
| Towers | 1301253 | 4994 / 3520 | 280.070 | 80.7 | 4.18 | 9846602 | 157689648 | 262144 | 603 | 1.09 |
| Bounce | 1324236 | 5395 / 3808 | 242.855 | 89.8 | 8.76 | 153000 | 8436000 | 262176 | 32 | 0.08 |
| Storage | 1298964 | 5022 / 3553 | 222.344 | 75.0 | 3.0 | 10923001 | 433808016 | 524304 | 1999 | 105.47 |
| Json | 1444458 | 5983 / 4263 | 139.353 | 67.6 | 2.09 | 2055302 | 48147492 | 1285460 | 101 | 14.17 |
| Richards | 1347617 | 5471 / 3845 | 446.978 | 83.8 | 5.16 | 12396200 | 198457600 | 262144 | 762 | 1.56 |
| DeltaBlue | 1563900 | 7496 / 5249 | 97.974 | 77.7 | 3.48 | 1548874 | 38549600 | 11612952 | 17 | 16.22 |
| CD | 1706016 | 8933 / 6277 | 366.243 | 82.0 | 4.56 | 5183875 | 147329016 | 620304 | 803 | 32.72 |
| Havlak | 1586183 | 7472 / 5271 | 367.008 | 72.2 | 2.6 | 7475525 | 280273896 | 14209408 | 68 | 84.26 |
| Total | 19368392 | 80832 / 56961 | 3476.308 | 84.7 | 5.54 | 49719394 | 1331259828 | — | 4454 | 255.66 |

2,945,037,439 operations in the leaf plus 531,270,104 Rust steps.
Managed publications 80,106,017 → 49,719,394 and cumulative charge
1,845,599,572 → 1,331,259,828 B. Collections 5,350 → 4,454, VM root
slots presented 257,762 → 241,143, gray pops 22,686,008 → 19,043,995,
outgoing slots scanned 67,344,659 → 56,431,860. Storage alone goes
from 1,832 to 1,999 collections despite less allocation. Collection
frequency depends on survivors and threshold changes too.

### Independent controls after the counted step

Repeat [the numeric comparison](#independent-numeric-controls) ABBA
on the same fixed products. Original and final process medians, ns per
iteration. A register u64 addition still executes in Rust. ForLoopI32
now completes in the segment, halving the number of Rust steps in
that two-record loop body. A chain with three u8 conversion operations
and an unsigned add still exits four times per turn.

| Update | A | B | Elapsed |
| --- | ---: | ---: | ---: |
| i64 add | 4.968 / 4.979 | 3.547 / 3.549 | -28.66% |
| u32 add | 5.896 / 5.896 | 4.654 / 4.665 | -20.97% |
| u64 add | 5.276 / 5.274 | 4.351 / 4.358 | -17.45% |
| i32 shift and xor | 8.999 / 9.201 | 9.308 / 8.999 | +0.59% |
| u8 via u64 | 20.971 / 20.471 | 26.476 / 25.959 | +26.53% |
| f64 multiply and add | 12.412 / 12.415 | 6.821 / 6.824 | -45.04% |
| char alternation | 16.998 / 17.340 | 8.780 / 8.972 | -48.30% |
| i8 xor | 7.912 / 8.130 | 5.799 / 5.848 | -27.40% |
| f32 multiply and add | 12.548 / 12.648 | 11.236 / 11.253 | -10.74% |
| bool negation | 6.548 / 6.531 | 4.513 / 4.445 | -31.51% |
| i32 divide and add | 9.825 / 9.835 | 6.583 / 6.565 | -33.12% |

Separate [collection controls](compiler-mir-modernization-plan.md#ie11-aggregate-projections-and-independent-collections)
on the same fixed products, ABBA, two warmups and five calibrated
50 ms samples. Process medians in ms.

| Input | A | B |
| --- | ---: | ---: |
| Vec | 8.836 / 8.837 | 7.287 / 7.286 |
| HashMap | 11.025 / 11.049 | 9.775 / 10.055 |

### Collection intervals

In a separate Release worker measure only from MarkCycle creation to
completion in [collect_with_weak](../crates/kagari-runtime/src/heap.rs#L701-L727).
Save Instant deltas after each interval, emit at thread exit. No dispatch,
root, gray or edge counts in this worker. One fresh invocation per input,
no warmup, normal GC. Match each number of cycles to the count worker.
These intervals include marking, weak processing, finalization and
sweep. They exclude earlier root release draining and surrounding
allocation work. Wall times can include scheduling. Sparse samples,
especially a nearest-rank p95 from fewer than 20 observations, do not
establish a latency bound. Cases without a collection omitted.

| Case | Cycles | Sum ms | Median µs | p95 µs | Max µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | 57 | 0.053 | 0.88 | 1.12 | 2.25 |
| Queens | 4 | 0.008 | 1.50 | 3.54 | 3.54 |
| List | 8 | 0.014 | 1.48 | 3.46 | 3.46 |
| Towers | 603 | 0.955 | 1.54 | 1.71 | 4.50 |
| Bounce | 32 | 0.070 | 2.17 | 2.46 | 3.04 |
| Storage | 1999 | 81.534 | 58.21 | 59.08 | 79.42 |
| Json | 101 | 11.486 | 113.54 | 143.92 | 153.71 |
| Richards | 762 | 1.504 | 1.92 | 2.08 | 23.00 |
| DeltaBlue | 17 | 13.150 | 791.25 | 2089.62 | 2089.62 |
| CD | 803 | 25.891 | 30.71 | 52.75 | 60.46 |
| Havlak | 68 | 68.015 | 1402.52 | 1665.08 | 2546.96 |

## Post-IE13 AWFY on Windows x64 2026-12-14

**0.9919× PUC Lua 5.4.9** on clean `677e0adb2`. All 14 official pairs
passed their oracles. The separate first-round frame probes recorded only
interpreted frames in every case. Windows used the portable Rust loop, not
[the macOS ARM64 segment](../crates/kagari-runtime/src/vm/dispatch.rs#L152-L158).
Six cases led Lua. Macro led overall; Towers and List were the largest gaps.
Both rounds were just below parity. This is not a demonstrated lead or an
estimate of what an x64 segment would save.

Run `uv run python scripts/bench.py run awfy --full --engines vm,lua`.
Windows 11 Pro build 26300, i9-12900K (24 logical CPUs), 64 GiB, Rust/Cargo
1.100.0, LLVM 23.1.5, `x86_64-pc-windows-msvc`, workspace Release opt-level 3,
default Cargo parallelism. SDK `source,jit,stdlib` linked, normal GC,
cancellation off, vendored `lua-src` 551.0.2. CPU load was 6% in a single
pre-run reading; no continuous load, affinity, clock or temperature control.
Wall 299.32 s including 25.02 s setup (Cargo 18.45 s, KBC preparation 4.60 s,
14 misses, four compiler processes). Setup and frame probes are not scored.
Worker SHA-256 `77334b35b4386f67e597dfa6dd7e2aca2b0b5722fe07eef6447bb45f1508ef5d`;
workload `5a4e3a0bad0e374060826fd820f1ccbf5afe73808a187c8d4930813ef9615fe9`;
[KBC digest in manifest order](#ie06-arm64-interpreter-baseline-2026-12-14)
`5b86d78102d2e86f010900701c8812a026db798b655b3be3bea8e4585e7a2d77`.

Two rounds, alternating engine order, sequential single-threaded fresh
processes per case and engine, two warmups and three unbatched samples each.
Times are medians of process medians. [Scoring](../benchmarks/suites/awfy/README.md#official-size-comparison)
takes the median of the two within-round Lua/VM ratios per case, then the
equally weighted geometric mean. Higher is faster. Summary rows use geometric
means of the respective columns, not ratios of aggregate times.

| Case | VM ms | Lua ms | Lua/VM | Round 1 / 2 Lua/VM |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 528.414 | 543.529 | 1.0286 | 1.0322 / 1.0250 |
| Mandelbrot | 225.900 | 192.293 | 0.8512 | 0.8502 / 0.8523 |
| NBody | 466.098 | 451.358 | 0.9683 | 0.9636 / 0.9731 |
| Queens | 512.000 | 432.032 | 0.8438 | 0.8653 / 0.8224 |
| Permute | 636.648 | 589.624 | 0.9259 | 0.9623 / 0.8895 |
| List | 771.118 | 557.905 | 0.7235 | 0.7245 / 0.7225 |
| Towers | 1209.165 | 691.471 | 0.5719 | 0.5732 / 0.5705 |
| Bounce | 605.261 | 673.141 | 1.1122 | 1.1067 / 1.1176 |
| Storage | 1076.048 | 1485.412 | 1.3804 | 1.3746 / 1.3863 |
| Json | 656.264 | 649.998 | 0.9904 | 0.9955 / 0.9853 |
| Richards | 1871.696 | 2490.973 | 1.3317 | 1.3701 / 1.2933 |
| DeltaBlue | 467.345 | 434.456 | 0.9301 | 0.9444 / 0.9158 |
| CD | 1274.575 | 1384.079 | 1.0860 | 1.0690 / 1.1031 |
| Havlak | 1810.799 | 2881.113 | 1.5910 | 1.6084 / 1.5737 |
| Micro | 605.948 | 550.397 | 0.9083 | 0.9139 / 0.9025 |
| Macro | 1057.882 | 1229.107 | 1.1621 | 1.1724 / 1.1516 |
| All | 739.375 | 733.311 | **0.9919** | 0.9989 / 0.9846 |

Median between-round spread (max/min − 1) was 0.64% for VM and 1.75% for
Lua; maxima were 6.42% on VM DeltaBlue and 9.60% on Lua Permute.
Compared with the [previous Windows session](#post-ie05-awfy-against-lua-windows-2026-12-13)
at `4545d5235` (0.7808×), all 14 VM medians fell. VM elapsed geometric mean
went from 898.692 to 739.375 ms (−17.73%); Lua went from 701.631 to
733.311 ms (+4.52%). The workload hash matched but all 14 KBC hashes changed.
These are separate sessions, not a paired VM A/B. Neither this trend nor the
[M1 Max score](#ie13-final-m1-max-comparison) isolates a particular change.

## Post-IE05 AWFY against Lua Windows 2026-12-13

**`4545d5235`: 0.7808× PUC Lua 5.4.9** across all 14 live pairs, including
both the [call handoff](#call-window-handoff-awfy-windows-2026-12-13) and the
[retained array path](#ie05-interpreter-experiments-windows-2026-12-13).
Only unrelated SDK documentation was dirty. All 14 KBC hashes matched the
[previous full comparison](#linked-field-dispatch-awfy-windows-2026-12-13)
(0.7329×). Lua timings also changed between sessions. Use the paired VM
experiments below, not the difference in scores, to attribute speedups.

Run `uv run python scripts/bench.py run awfy --full --engines vm,lua`.
Windows 11 build 26300, i9-12900K, 64 GiB, Rust 1.100.0 MSVC, LLVM 23.1.5,
workspace Release, default Cargo jobs, `source,jit,stdlib`, interpreter only,
normal GC, cancellation off, vendored `lua-src` 551.0.2. Single-threaded,
sequential fresh processes, alternating engine order by case and round.
Two rounds, two warmups and three unbatched samples per process. All oracles
passed. Wall time 305.97 s; 4.69 s setup (including 0.61 s Cargo and 2.03 s
for 14 cold KBC preparations with four workers) excluded from scoring.
Worker SHA-256 `58d32b363e048c594b5629ea0c2ca1f3941d546e8abae049813ddc9729e551e8`;
workload SHA-256 `5a4e3a0bad0e374060826fd820f1ccbf5afe73808a187c8d4930813ef9615fe9`.

Times are medians of process medians. [Scoring](../benchmarks/suites/awfy/README.md#official-size-comparison)
pairs Lua and VM **within each round** before taking the median ratio per
case and the geometric mean across cases. Higher is faster. Individual
rounds scored 0.7793× and 0.7821×; the nine micro cases averaged 0.7484×
and the five macro cases 0.8425× geometrically.

| Case | Full VM ms | Full Lua ms | Lua / VM |
| --- | ---: | ---: | ---: |
| Sieve | 561.189 | 480.256 | 0.856× |
| Mandelbrot | 280.566 | 172.443 | 0.615× |
| NBody | 657.055 | 417.182 | 0.635× |
| Queens | 541.012 | 410.751 | 0.759× |
| Permute | 651.419 | 620.798 | 0.953× |
| List | 856.947 | 526.942 | 0.615× |
| Towers | 1353.923 | 667.307 | 0.493× |
| Bounce | 719.175 | 612.778 | 0.852× |
| Storage | 1256.983 | 1482.998 | 1.180× |
| Json | 1778.476 | 617.256 | 0.347× |
| Richards | 2160.368 | 2319.965 | 1.074× |
| DeltaBlue | 506.369 | 440.230 | 0.869× |
| CD | 1441.374 | 1335.567 | 0.927× |
| Havlak | 2090.293 | 2956.125 | 1.414× |
| **Geometric mean** | — | — | **0.7808×** |

## IE05 interpreter experiments Windows 2026-12-13

[Decision and scope](compiler-mir-modernization-plan.md#ie05-portable-leaves-and-dispatch-experiments).
Same [handoff machine, toolchain, features, cache and estimator](#call-window-handoff-awfy-windows-2026-12-13):
Windows x64 i9-12900K, rustc 1.100.0 MSVC, LLVM 23.1.5, default Cargo jobs,
workspace Release `kagari-bench`, normal GC, no cancellation, debugger or
script JIT. H = **handoff**, not HEAD. A = retained outlined access. B = A
plus the experimental comparison/back-edge pair. Each case ran separately
with identical SHA-checked cached KBC and checked oracles. Two warmups,
`dev 2 5 50` or `full 2 3 0`; median of four process medians per worker.
CPU 4 HAAH AHHA; CPU 8 AHHA HAAH. No builds or profiling during timing.
Ratios below are elapsed time, candidate/control minus one, lower is better.

| Worker | SHA-256 |
| --- | --- |
| H | `cf61b672d16739412d8f8a0ac07c130fe54d936fc9bbb379c3e63e38ad1359ea` |
| A (CPU 4 dev and B comparison) | `cc05f46460a6b1121ec676f4b4cb2e32ed1068cda1376430da9da66e541d9591` |
| A rebuilt (full, CPU 8 dev) | `b04dc841f27b0747a2c06f9ed489c637d030b9d54b26d4c9efa4b91619084275` |
| B | `b18ae559f03190600ac6db2ba7343f71b2c487956eadfff55d8fe347af31fb60` |

A builds have identical 18,772,718-byte PE `.text` (SHA-256
`eeecc37fec365e7d58c8d5092b6610897c86df077b7b810d069c60df1cb347c1`).

| AWFY | Dev A/H CPU 4 | Dev A/H CPU 8 | Full H → A ms CPU 4 | Full A/H CPU 4 | Full A/H CPU 8 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Sieve | −17.86% | −16.84% | 682.053 → 568.516 | −16.65% | −16.98% |
| Mandelbrot | +1.58% | +1.63% | 284.748 → 297.259 | +4.39% | +2.14% |
| NBody | +2.02% | −0.86% | 653.765 → 681.847 | +4.30% | −1.74% |
| Queens | −8.67% | −9.58% | — | — | — |
| Permute | −15.69% | −13.02% | 791.644 → 656.375 | −17.09% | −14.42% |
| List | −3.38% | +0.21% | 946.054 → 908.493 | −3.97% | −3.08% |
| Towers | −2.90% | −4.36% | — | — | — |
| Bounce | +1.30% | −3.13% | — | — | — |
| Storage | −1.47% | −0.81% | — | — | — |
| Json | −1.28% | −1.71% | — | — | — |
| Richards | −1.79% | +0.92% | 2222.511 → 2264.138 | +1.87% | +0.74% |
| DeltaBlue | −3.11% | −0.11% | — | — | — |
| CD | +2.37% | −0.48% | — | — | — |
| Havlak | −1.83% | −3.70% | — | — | — |
| Geometric mean (14 dev / 6 full) | **−3.82%** | **−3.86%** | — | **−4.98%** | **−5.86%** |

Mean instead of median across processes gives −3.90%/−4.11% dev. Full cases
sample array work, arithmetic and unrelated calls/objects; not a suite score.
Load varied (e.g. full Permute H 775–984 ms on CPU 4). No exclusions. The
Mandelbrot regression repeats, NBody changes sign. No PMU or layout-only
control; do not attribute those movements to particular hardware events.

### A and B isolation

Compare the [IE01 Release path](#interpreter-anatomy-windows-2026-12-13).
A loop RVA `cf0f40..cf59a0` (19,040 B, `sub rsp,0x248`), 109 table entries,
41 distinct targets, 19-instruction fetch. In the continuing Sieve iteration
follow `SubI32Imm`, `LoadConst`, `ArraySetScalar`, `AddI32`, `JumpIfLtI32`,
`JumpBack`: 39 + 39 + 31 + 42 + 41 + 21 = 213 instructions including fetch,
17 explicit stack operands and 16 aligned 64 B blocks excluding callees.
`cf16c7` calls `cfb890`; select index 2 in tables `1512ed4` and `1512ee4`.
The 70-instruction helper path checks the bool at `cfbbdf` and commits at
`cfbbe5`, with no nested call. **319 → 283** static instructions including
callees, not measured cycles. The reference retention call remains elsewhere.

The initial in-loop exact-tag prototype and its tag-free control differed by
only −1.10% (tag-free / tagged) across five dev cases, with mixed signs.
The tag-free inline loop vs H gave −1.75% over 14, but +8.13% List and
+5.20% Mandelbrot. The selected outline trades peak Sieve speed for a smaller
shared loop and better aggregate. No claim that extra tags explain layout.

B vs A, paired on CPU 4, **−0.27%** over 14 dev (BAAB ABBA), **+0.71%**
over five full cases (ABBA BAAB): Sieve −6.09%, Permute +4.40%, List −1.04%,
Mandelbrot +5.49%, Richards +1.23%. In a separate instrumented full build,
count once at normal record fetch and once per bypass, no observer, no timing:
Sieve 247,104,009 fetches + 47,100,000 pairs = 294,204,009 original bytecodes;
Permute 1,419,000 pairs, List 0, Richards 599, Mandelbrot and NBody 249,999
each. An inline-array control also improved full Sieve by 5.31% with pairing.
The gain on this latch did not justify the extra encoding and execution rules.

### C generated dispatch microexperiment

Isolated Windows x64 process, CPU 4, same Release libraries, rustc `-Copt-level=3`,
Cranelift 0.137.1 `speed`, frame pointers and unwind info enabled. Generate
before source compilation. Verify one standard export of `probe.kgr`:

```text
fn main() -> i32 { var i = 0; var n = 0; while i < 10000000 { n += 3; n -= 1; i += 1; } n }
```

KBC SHA-256 `8240e275ef371884ae1d6c8f5c304ab84a2edfa7cd026eae0565cbf614601990`.
The Rust worker runs the entry. Both generated probes start after initialization
at ordinal 4 with `[0, 10000000, 0]`, using 12-byte records projected from
those verified words. Assert the exact closed trace before running: checked
`AddI32Imm r0,r0,3`, `SubI32Imm r0,r0,1`, `ForLoopI32 r2,r1,1 → 4`.
Escape before `ReturnScalar` at ordinal 7 with `[20000000,10000000,10000000]`.
Also check each overflow PC and untouched bank, unsupported entry at PC 0
and a three-iteration exit. No dynamic register or PC checks on these fixed
validated traces, no references or runtime escapes inside the loop. The two
generated paths share an emitter; **not** a drop-in production comparison.

Use one shared `Switch` in a generated function vs a Win64 wrapper calling a
private five-word `Tail` chain (table, body, ordinal, scalar base, unused ref
base), 256 pointers, `return_call_indirect`, return the uncommitted PC plus
an overflow bit. Five processes, two warmups each, then six interleaved samples
per implementation, all six orders. Median of process medians: Rust **46.777**,
shared **46.220**, tail **50.801 ms**. Tail was slower than shared in all five
processes (+9.91% at medians). Generating and finalizing both probes together
including unwind construction took median 1.502 ms, outside timing.

Finalized x64 code sizes: shared 384 B; tail add/sub 104 B each, latch 144 B,
escape 12 B, wrapper 231 B plus 2 KiB table. The wrapper saves RSI/RDI and
XMM6–15, reserves 176 B after pushing RBP and calls once. Handlers pop their
frame before `jmp r10` (latch also restores 16 B); 30 million steps return
without recursive growth. Generated Win64 unwind data exists, but
`RtlLookupFunctionEntry` found **none** of the six functions registered.
No production Windows unwind guarantee. Tiny predictable opcode mix only;
this is neither a general template ceiling nor a user-script JIT result.

## Interpreter anatomy Windows 2026-12-13

IE01 reuses the [handoff pair, hashes, inputs, machine and toolchain](#call-window-handoff-awfy-windows-2026-12-13)
without rebuilding either Release worker. A = `030515784`, B = working tree
with the call-window handoff. Same cached full KBC, normal GC, cancellation
off, no debugger, no JIT execution. One process per case, two warmups, three
unbatched samples; median of four process medians per binary. Two separate
runs, no profiler or other build running alongside the timed workers. CPU 8
reverses the order as well as changing affinity, not a test of core speed.

| Logical CPU / order | Case | A ms | B ms | B/A change |
| --- | --- | ---: | ---: | ---: |
| 4 ABBA BAAB | Sieve | 650.845 | 680.045 | +4.49% |
| 8 BAAB ABBA | Sieve | 673.073 | 713.296 | +5.98% |
| 4 ABBA BAAB | Permute | 932.984 | 821.934 | −11.90% |
| 8 BAAB ABBA | Permute | 878.034 | 788.955 | −10.15% |

Even on CPU 4 where the Sieve process medians were tightly grouped
(A 646.35–653.36, B 679.00–683.93 ms), the regression persists. This is
specific to these binaries, not proof that the source edit always causes it.

### Release instruction addresses

Separate diagnostic runs: `kagari-bench awfy profile CASE` with the existing
[Windows sampler](../benchmarks/tools/windows.py#L269-L379), one approximately
10 s window per cell, normal OS scheduling. Use the main executable's raw
`pc - image_base` RVAs, **not** inferred function names or source lines.
No sampling errors. Release Sieve had over 99% unresolved function names.
The following is a manual address classification. All samples inside the
selected PE unwind ranges landed on decoded instruction starts. Columns
are percentages of **all** sampled RIPs, not additive; the last three
instructions are part of the fetch path, which is part of the loop.

| Worker / case | Samples | Loop range | Shared fetch path | Last 3 | Array wrapper + body | 64 B blocks sampled inside loop |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A Sieve | 4,405 | 68.01% | 35.46% | 18.66% | 23.68% | 25 |
| B Sieve | 4,335 | 68.47% | 36.89% | 20.95% | 23.60% | 25 |
| B Mandelbrot | 4,281 | 99.93% | 22.42% | 6.54% | 0% | 32 |
| B Permute | 4,268 | 75.87% | 19.89% | 7.76% | 17.41% | 63 |
| B List | 4,590 | 85.05% | 22.92% | 7.82% | 0% | 71 |

Reproduce with `llvm-objdump -h -p` and `llvm-objdump -d --no-show-raw-insn
--x86-asm-syntax=intel --start-address=VA --stop-address=VA`. Add PE ImageBase
`0x140000000` to the following hex RVAs. `.pdata` gives half-open ranges;
locate the large range containing the dominant Sieve RIPs. Check the 12-byte
record stride, opcode byte at +11, subtract-one table index, compare against
`0x6c` and **all 109** signed 32-bit table offsets relative to the table base.
They land on 43 distinct instruction starts in the range, consistent with
[shared opcode arms](../crates/kagari-runtime/src/vm/dispatch.rs#L198-L221).
Cross-check selected targets against [wire tags](../crates/kagari-bytecode/src/word.rs#L246-L320),
including checked addition, branches and both calls to the array wrapper.
These addresses are build-specific, not stable symbol IDs.

| Region | A RVA | B RVA |
| --- | --- | --- |
| Loop | `cf68f0..cfbd7a` | `d08c80..d0dda5` |
| Shared fetch (two blocks) | `cf6ede..cf6eec`, `cf6f90..cf6fd6` | `d0924d..d0925b`, `d092f0..d09334` |
| Table; final load/add/jump | `1514094`; `cf6fcd..cf6fd6` | `1513f14`; `d0932b..d09334` |
| Array body + wrapper (one padding byte between) | `d01dc0..d0221b` | `d13db0..d1420b` |

Independently `uv run python scripts/bench.py profile awfy --only sieve`
with `--executable` and `--pdb` from each matching `profiling` build
(Release + debug=2) resolved all function names. A/B: 4,429/4,248 samples;
`drive_until_boundary` 3,059/2,854; `try_array_access` 191/167;
`array_access` 839/863; `ArrayKind::admits` 330/358. The last three combined
are 30.71%/32.67%. Do **not** subtract this from Release: different codegen
and the Release helper column excludes the out-of-line carrier check.
RIP sampling is neither a branch-miss counter nor an estimate of removable
cycles. No PMU counters were collected. See the [static path reconstruction
and decisions](compiler-mir-modernization-plan.md#ie01-release-path-reconstruction).

## Call window handoff AWFY Windows 2026-12-13

`030515784` vs the [call window change](compiler-mir-modernization-plan.md#call-window-follow-up).
Same [Windows 11 build 26300, i9-12900K, 64 GiB](#linked-field-dispatch-awfy-windows-2026-12-13),
Rust 1.100.0 MSVC, LLVM 23.1.5, workspace Release, default Cargo jobs,
`source,jit,stdlib`, cancellation off, interpreter only, normal GC. Control
and candidate `kagari-bench` SHA-256 respectively:
`14bc858ce19f58e8b891fd7837ac54a6dd459db4ea8a352846eafcf8f066756c`,
`cf61b672d16739412d8f8a0ac07c130fe54d936fc9bbb379c3e63e38ad1359ea`.

Run one case at a time pinned to logical CPU 4. Reuse identical SHA-256
checked cached KBC and the suite pass count, checking every oracle. Invoke
`kagari-bench awfy vm dev 2 5 50 false CASE PASSES KBC` in ABBA then BAAB
order per case (A = control), using `full 2 3 0` instead for official sizes.
Exclude build, preparation, linking and warmups. Normalize each timed sample
by its batch count. Use the **median of four process medians** per version
because concurrent machine load produced large outliers; also report the
previous estimator (mean of those four) for sensitivity. No samples omitted.

| Case | Dev time change | Full control ms | Full candidate ms | Full time change |
| --- | ---: | ---: | ---: | ---: |
| Sieve | +6.53% | 820.521 | 868.937 | +5.90% |
| Mandelbrot | −0.96% | — | — | — |
| NBody | −2.24% | — | — | — |
| Queens | −10.14% | — | — | — |
| Permute | −9.28% | 894.959 | 795.842 | −11.07% |
| List | −4.12% | 960.801 | 929.107 | −3.30% |
| Towers | −11.03% | 1,610.053 | 1,419.092 | −11.86% |
| Bounce | −9.28% | — | — | — |
| Storage | −6.29% | — | — | — |
| Json | −3.17% | 1,919.539 | 1,879.534 | −2.08% |
| Richards | −12.39% | — | — | — |
| DeltaBlue | −5.90% | — | — | — |
| CD | −4.01% | — | — | — |
| Havlak | −5.45% | — | — | — |

Geometric mean candidate/control time across 14 dev cases: **0.94331**
(−5.67%; mean-based 0.93302). Four full call-heavy cases: **0.92815**
(−7.18%; mean-based 0.92425); including the Sieve control: **0.95296**.
Full control Sieve process medians ranged from 664.64 to 1,058.03 ms.
A separate repeat starting with the candidate still showed **+8.03%** full
(670.141 → 723.960 ms), but −5.88% dev. Treat full Sieve as a regression;
small differences elsewhere are not significance claims. No new full-suite
Lua score; the previous 0.7329× is not a measurement of this change.

## Linked field dispatch AWFY Windows 2026-12-13

`2663762ad` vs the linked-field change, same [machine, build, workflow and
workload](#compiler-modernization-awfy-windows-2026-12-13): i9-12900K, Windows
11 build 26300, 64 GiB, Rust 1.100.0 MSVC, LLVM 23.1.5, workspace Release,
default Cargo jobs, `source,jit,stdlib`, no cancellation, interpreter only,
normal GC, vendored Lua 5.4.9. SHA-256 of rebuilt control and final worker:
`f773af5b2cb4bc8ad44ed543ca9207625bb9207cf16ce17ee855ef46aa342812` and
`14bc858ce19f58e8b891fd7837ac54a6dd459db4ea8a352846eafcf8f066756c`.

- **Dev VM change**: CPU 4, same cached KBC checked by SHA-256, sequential
  workers running all 14 cases, two warmups, five samples, 50 ms batch target.
  Run ABBA then BAAB (A = control). Per case divide the means of the four
  process medians per version. Geometric mean time ratio **0.89526** (−10.47%,
  +11.70% throughput). These are small local samples, not a confidence bound.
- **Full live score**: `uv run python scripts/bench.py run awfy --full --engines vm,lua`,
  two rounds of isolated processes, two warmups, three samples. **0.7329× Lua**
  across 14 valid pairs. Excludes build (12.64 s), 14 cold KBC preparations
  (four workers, 4.79 s), setup and probes. All 14 KBC hashes matched the
  previous full run. Lua times also moved; do not divide the two scores to
  estimate this change's effect.

| Case | Full VM ms | Full Lua ms | Lua / VM | Dev VM change |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 643.474 | 553.214 | 0.860 | −12.55% |
| Mandelbrot | 285.191 | 209.683 | 0.735 | −10.32% |
| NBody | 665.864 | 459.249 | 0.690 | −18.63% |
| Queens | 662.700 | 447.076 | 0.675 | −10.96% |
| Permute | 867.048 | 573.952 | 0.662 | −7.64% |
| List | 962.452 | 590.625 | 0.614 | −23.94% |
| Towers | 1615.152 | 699.439 | 0.433 | −3.96% |
| Bounce | 824.459 | 660.440 | 0.801 | −16.15% |
| Storage | 1542.869 | 1486.105 | 0.972 | −5.28% |
| Json | 1889.812 | 652.319 | 0.345 | −4.15% |
| Richards | 2423.340 | 2519.010 | 1.039 | −9.19% |
| DeltaBlue | 565.533 | 446.921 | 0.790 | −10.77% |
| CD | 1620.755 | 1408.031 | 0.869 | −6.34% |
| Havlak | 2312.607 | 2998.884 | 1.297 | −4.06% |

Separate full-input CPU 4 VM ABBA, same KBC, two warmups, three samples,
no batching, mean of two process medians: NBody 821.045 → 656.245 ms
(−20.07%), List 1,267.892 → 933.954 ms (−26.34%), Json 1,948.318 →
1,855.612 ms (−4.76%). Only these three cases were paired at full size.
See [field dispatch attribution](compiler-mir-modernization-plan.md#field-dispatch-follow-up)
for the mechanisms, alternatives and limits.

## Compiler modernization AWFY Windows 2026-12-13

`a7ab9a22c` plus the CM compiler/interpreter changes. Official inputs, **14/14
live VM/Lua pairs, 0.7181× Lua** (geometric mean of Lua time / VM time).
This misses parity. The [earlier 0.5795× score](#awfy-windows-2026-12-13)
used different rounds and a different checkout; their quotient is not a
paired speedup. See the [port differences](../benchmarks/suites/awfy/README.md#what-is-comparable)
and [CM06 evaluation](compiler-mir-modernization-plan.md#integrated-evaluation).

```sh
uv run python scripts/bench.py run awfy --full --engines vm,lua
```

Windows 11 build 26300, i9-12900K, 64 GiB, Rust 1.100.0 x86-64 MSVC,
LLVM 23.1.5, workspace Release, default Cargo parallelism, benchmark defaults
(`source,jit,stdlib`, cancellation off), interpreter route, vendored PUC Lua
5.4.9. Normal GC, sequential single-threaded isolated workers, two rounds,
two warmups and three samples per process. Excludes setup, frame probes,
reused build (0.60 s) and 14 cold KBC preparations (four workers, 2.35 s wall).
SHA-256: worker `62b3a1dd31aeeb9c254b866d8868d965194583288f3dbc43ccfb3547f7b479e9`,
workload `5a4e3a0bad0e374060826fd820f1ccbf5afe73808a187c8d4930813ef9615fe9`.

The **last column only** is a separate development-input comparison against
`a7ab9a22c`. Rebuild the old and new workers independently, using each build's
own cached KBC for the same inputs (verify artifact hashes against its run
metadata). Pin to logical CPU 4; run old/new/new/old, all 14 cases sequentially
per process, two warmups, five samples, 50 ms batch target. Average the two
process medians per revision and case. Geometric mean new/old time **0.83996**
(−16.0% time, +19.1% throughput). One ABBA sequence, not confidence intervals.
The separate daily `run awfy --baseline cm00-a7ab9a22c` against the frozen
pre-change run showed −15.64% time; that historical comparison is not paired.

| Case | Full VM ms | Full Lua ms | Lua / VM | Dev VM time change |
| --- | ---: | ---: | ---: | ---: |
| Sieve | 834.336 | 551.160 | 0.668 | −32.2% |
| Mandelbrot | 304.835 | 247.124 | 0.816 | −35.2% |
| NBody | 992.493 | 591.493 | 0.603 | +4.5% |
| Queens | 799.141 | 584.495 | 0.727 | −8.5% |
| Permute | 959.027 | 695.357 | 0.724 | −26.3% |
| List | 1298.041 | 574.642 | 0.443 | −22.3% |
| Towers | 1714.217 | 761.762 | 0.444 | −21.0% |
| Bounce | 1033.638 | 676.790 | 0.656 | −1.0% |
| Storage | 1482.886 | 1752.851 | 1.181 | −7.4% |
| Json | 1974.257 | 689.126 | 0.349 | −5.5% |
| Richards | 2842.802 | 3332.586 | 1.162 | −14.7% |
| DeltaBlue | 622.736 | 502.294 | 0.806 | −15.3% |
| CD | 1736.762 | 1508.428 | 0.868 | −21.5% |
| Havlak | 2497.435 | 3236.886 | 1.295 | −6.8% |

## AWFY Windows 2026-12-13

**Exploratory baseline: one complete process round, not a two-round acceptance
run.** On `fd84fac13` plus the uncommitted benchmark migration, the following
command hit a 1,200 s wall limit in round two. Revalidated the 70 complete
round-one logs (14 × 5, 210 samples); excluded all 51 completed workers of the
incomplete second round. No per-case outlier filtering. New runs automatically
write a checkpoint after each complete intermediate round. The command below
uses today's explicit `--full` selection; the original driver used full inputs
by default. Reduced development timings are not comparable with this table.

```sh
uv run python scripts/bench.py run awfy --full --engines vm,lua,jit,java-int,java-jit --runs 2 --warmups 2 --samples 3
```

Windows 11 build 26300, i9-12900K (24 logical CPUs), 64 GiB; rustc/Cargo 1.100.0
x86_64-pc-windows-msvc, LLVM 23.1.5. Workspace Release defaults, default Cargo
parallelism; `source,jit,stdlib,aot-build`, no execution cancellation, mlua 0.12.2
with PUC Lua 5.4.9. Zulu OpenJDK 17.0.7, `-Xss16m`, with `-Xint` or JVM defaults.
Sequential isolated processes, rotating engine order, one benchmark thread,
normal GC, no affinity or desktop-load control. Reused Cargo and Java output;
Cargo build 0.60 s, 14 cold full-input KBC preparations 8.19 s, both excluded.
Also excluded verification/linking, actor setup, the independent Kagari frame
probe and warmups. SHA-256: measured worker
`8c340c3ccd1284029a2d043a6fb2e553b0ad955c3bc675738500fd6dc59a087c`,
[ports](../benchmarks/suites/awfy/) `digest_inputs` over sorted `.kgr` paths
`e310a5aa562e37a1c81fe1b79dd87825df55355da1dc7d26ab0814d171cd1b8f`.
[Upstream and known port differences](../benchmarks/suites/awfy/README.md#what-is-comparable)
are part of the measurement contract, especially Storage and Havlak.

Time in ms per complete official-size invocation, median of three. Speed is
Lua time / engine time (higher is better); geometric means use unrounded ratios.

| Case | VM | Lua | Kagari JIT requested | Java -Xint | Java default | Lua / VM |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 982.25 | 549.53 | 1243.03 | 369.31 | 22.09 | 0.559 |
| Mandelbrot | 405.23 | 207.92 | 32.09 | 188.92 | 35.80 | 0.513 |
| NBody | 861.29 | 448.43 | 2812.05 | 712.65 | 9.53 | 0.521 |
| Queens | 763.00 | 459.56 | 3311.03 | 266.09 | 12.20 | 0.602 |
| Permute | 1194.86 | 648.24 | 5676.00 | 323.55 | 13.57 | 0.543 |
| List | 2176.02 | 682.75 | 9717.63 | 712.20 | 15.66 | 0.314 |
| Towers | 1969.79 | 747.62 | 7746.55 | 527.01 | 14.20 | 0.380 |
| Bounce | 1023.69 | 664.79 | 4279.60 | 307.28 | 9.82 | 0.649 |
| Storage | 1690.34 | 1424.97 | 3998.29 | 739.79 | 44.91 | 0.843 |
| Json | 1993.14 | 668.08 | 4395.05 | 1374.20 | 56.69 | 0.335 |
| Richards | 2988.32 | 2529.72 | 11189.21 | 1574.79 | 49.52 | 0.847 |
| DeltaBlue | 687.50 | 480.92 | 2652.75 (mixed) | 261.72 | 21.09 | 0.700 |
| CD | 2128.31 | 1412.28 | 7295.77 | 621.71 | 35.07 | 0.664 |
| Havlak | 2599.36 | 2986.31 | 9490.69 | 1135.38 | 58.00 | 1.149 |
| **Speed vs Lua** | **0.5795×** | **1.0000×** | **not scored** | **1.4451×** | **32.8659×** | |

Kagari native probes were unmixed for 13/14 inputs. DeltaBlue entered 56
interpreted and 7,694,240 JIT frames. Do not round away those 56 entries. Java
default is a JVM policy, not verified JIT coverage. Two warmups do not prove
steady state, and one round cannot establish variance across processes.

### What to investigate first

1. **List, then Json on the interpreter.** `uv run python scripts/bench.py profile
   awfy --only list` on the same machine, workspace profiling (Release plus
   symbols), three warmups, six verified invocations in 11.66 s. Windows sampled
   4,901 instruction pointers (0.02% unresolved functions, 1.35% missing source).
   Physical functions: [drive_until_boundary](../crates/kagari-runtime/src/vm/dispatch.rs#L64)
   61.15%, [dispatch_effect](../crates/kagari-runtime/src/vm/dispatch/effects.rs#L20)
   11.32%, [try_struct_field](../crates/kagari-runtime/src/vm/aggregate.rs#L317)
   9.73%, [try_enum_tag](../crates/kagari-runtime/src/vm/aggregate.rs#L386)
   7.04%, `read_field` 5.79%. The main loop includes inlined work, **not**
   61% pure dispatch overhead. [List traversal](../benchmarks/suites/awfy/micro/list.kgr#L39)
   repeatedly matches Option and reads next. Pair `enum_match`, `struct_field_rw`
   and reference-call controls before changing representation. Json's reduced
   VM observation saw 181,301 `MoveToOutRef` and 164,380 `GetStructFieldRef` of
   1,704,879 events. Counts are not time; it is a Script parser, not Std JSON.
2. **Native coverage does not imply cheap native execution.** Mandelbrot has four
   JIT frames and ran 12.6× faster than the VM. Permute entered 18,740,002 JIT
   frames and took 4.75× as long as the VM. NBody took 3.26× VM time despite only
   250,017 frames. `uv run python scripts/bench.py count awfy --reduced --only
   nbody,permute,richards,json,mandelbrot` found 330 scalar field loads and 78
   stores in the one-step NBody control. These are **VM** events, not JIT helper
   counts. The [call path](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L154)
   used an indirect ABI, while [effects, since revised in JV02](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
   built a stack packet and [returned to Runtime](../crates/kagari-runtime/src/vm/jit/effect.rs#L29)
   for frame lookup, operand synchronization and dispatch. Instrument calls and
   effects separately outside timing. Compare scalar recursion with field-heavy
   loops before attributing time to either bridge or attempting inlining. No
   measured breakdown of native helper time is implied by the frame probe.

The [IP13 G1–G13 macOS run](#ip13-g1g13-interpreter-experiments-macos-2026-12-10)
uses a separate 45-row M1 Max baseline. [IP13 Compact dispatch and call protocol
on the i7-10700F](#ip13-compact-dispatch-and-call-protocol-windows-2026-12-09) covers all
nineteen original/forms workloads against `be1b772cb`, with instruction-pointer
attribution. [BO17-BO19 scalar dispatch on the i9-12900K](#bo17-bo19-scalar-dispatch-windows-2026-10-27)
holds the preceding bytecode steps and arithmetic machine-code attribution.
[BO13-BO16](#bo13-bo16-scalar-loops-windows-2026-10-27) records the bytecode
improvement before it. Earlier i7 measurements below remain revision-specific
evidence.

## SC06 Script collections, Windows x64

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

For this historical comparison, build the `kagari-lua-benchmark` binary and
both examples (`script_collections` and `native_pilot`) against each image.
Supply the same [collection example](../benchmarks/examples/script_collections/main.rs)
to the earlier checkout. Use original `arrays`/`maps`, the examples' VM rows and
interpreter micro-ops; do not count mixed JIT rows. Pin sequential processes to
logical CPU 2 (mask 4); alternate first revision across seven pairs, reversing
supported case order in pairs 3, 4 and 7. Three warmups, eleven samples each,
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
| Equal distinct Strings | 1,153.8 | 1,185.7 | 1.017 [0.995–1.481] |
| String concatenation | 6,147.1 | 5,977.3 | 0.981 [0.938–1.781] |

**Distribution controls.** With 256 prebuilt keys, equality on `id` and a
separate integer hash field, perform 1,024 lookups cycling through equal but
distinct keys or missing IDs offset by 256. Fresh runs insert 256, overwrite
through distinct equal keys, then read all. Check membership, retained key
identity and alias effects outside timing; instrument callbacks separately.
Use distinct equal text keys for `HashMap<String, Cell>` and push 256 cells,
mutate through Vec and read through the original array for the reference case.

| Workload | Baseline µs | Script µs | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| User-key hit | 364.3 | 596.3 | 1.630 [1.569–1.691] |
| Eight equal hashes per group, hit | 927.5 | 1,040.6 | 1.119 [1.081–1.144] |
| Same groups, miss | 1,475.6 | 2,053.2 | 1.404 [1.204–1.473] |
| User-key fresh/overwrite | 258.5 | 546.7 | 2.097 [2.056–2.194] |
| Collision fresh/overwrite | 679.3 | 923.8 | 1.364 [1.314–1.388] |
| String to Cell hit | 415.9 | 665.6 | 1.599 [1.581–1.683] |
| Vec of Cell | 40.3 | 89.3 | 2.210 [2.162–3.841] |

The intermediate linear probe made adjacent groups (`hash = 8 * group`) one
long run: miss ratio 7.846, versus 0.965 for separated groups (`16 * group`).
The final [triangular probe](../library/std/std/collections/hash.kgr) measured 1.404
and 0.984 [0.835–1.383] respectively; separated repeat 0.958 [0.943–0.976].
Both distributions performed 1,024 hashes and 8,192 equality calls per miss
workload on both revisions. This supports the clustering explanation, not a
single-change speedup or a language guarantee about callback counts.

**Allocation and GC.** Separate instrumented Release builds, three warmups
then 128 invocations, two reproductions per revision. Count completed natural
sweeps, sample charged live bytes after each call (includes unswept garbage),
then collect once at idle for retained bytes. No pause-time attribution.

| Workload | Sweeps before → after | Median charged B | Retained B |
| --- | ---: | ---: | ---: |
| Original arrays | 4 → 8 | 120,988 → 131,368 | 0 → 0 |
| Original maps | 26 → 64 | 136,944 → 187,300 | 0 → 0 |
| Fixed array | 4 → 2 | 132,132 → 134,268 | 0 → 0 |
| Vec reserved | 2 → 2 | 130,788 → 129,276 | 0 → 0 |
| Vec growing | 2 → 4 | 125,316 → 122,688 | 0 → 0 |
| Map hit | 0 → 0 | 45,648 → 94,760 | 45,648 → 62,904 |
| Map overwrite | 0 → 21 | 45,648 → 161,032 | 45,648 → 62,904 |
| Map reuse | 0 → 40 | 45,648 → 148,008 | 45,648 → 62,904 |
| JSON parse | 64 → 102 | 199,632 → 158,708 | 81,636 → 55,620 |
| JSON stringify | 2 → 69 | 164,262 → 163,172 | 81,636 → 55,620 |

Standalone diagnostics on the fourth invocation counted Rust allocator requests
and requested bytes: arrays 25/16,660 → 6/16,680, maps 64/91,328 → 34/137,592.
These are not managed allocations or RSS. Each 1,000 overwrites now allocates
32,000 temporary managed bytes versus zero before; after GC the live table is
the same size as the hit control. Do not bypass managed retention on replacement.

**Preparation.** Combined Core/Std KBC grew from 586,958 + 896,151 to 717,612 +
1,552,273 bytes (+53.05%). Original arrays/maps preparation medians were
440.79 → 593.18 / 444.68 → 636.73 ms. Collection SDK through VM link was
510.65 → 698.14 ms; pilot compile 371.17 → 513.48 ms, verify/link 59.00 →
75.35 ms. Exported arrays/maps artifacts grew from 839,108 / 845,093 to
1,316,572 / 1,346,456 bytes. These are not hot invocation costs.

**Storage controls.** Same platform, Release, logical CPU 10, warm caches,
two process orders, two warmup and eleven measured rounds each, pooled medians.
Matched sequential preallocated `i32` loops (12 × 16,384, verified checksums and
write readback) took 18.90 ns/iteration empty, 22.08/24.07 for fixed reads/writes
and 39.87/49.36 for Buffer. Array bytecode uses one element operation; Buffer
uses two or three outgoing moves and `CallNative`. Ordinary call/return took
50.64 ns versus 99.06 with probe/leave. Complete heap allocations of 16,384
`i32` took 8.447/9.113 µs for array/Buffer; pre-touched zero fills 3.179/2.775 µs
with overlapping spreads. Release IR and x64 assembly showed one `memmove`
per nonempty copy or shift, independently with cancellation on and off.

In isolated heap controls, keep 64 distinct 16-byte Strings rooted only via
the first 64 slots. Capacities 64 / 4,096 / 65,536 / 1,048,576 retained 2,056 /
34,312 / 525,832 / 8,390,152 B and took 0.160 / 2.664 / 41.719 / 743.763 µs
per forced collection. Release of one String reduced retained storage by 24 B
at each size. This is a capacity scan, not a historical live-range measurement.

**Disposition.** Separate frame probes rose from 1 to 10,006 for reserved Vec,
2,001 to 6,001 for Map hit and 1 to 9,196 for stringify. Growth cannot explain
reserved Vec, and GC cannot explain the hit-only regression. The [Script JSON
writer](../library/std/std/json.kgr) walks the DOM, checks the path and builds a
tape before the [Rust codec](../crates/kagari-stdlib/src/json/write.rs) reconstructs
and serializes values. Separate those costs before changing representation.
Frame counts are not CPU shares. The [roadmap](implementation-roadmap.md#script-collections-and-concrete-native-bindings)
keeps the unresolved performance work separate from functional migration.

## CP-F1 shared actor publication, Windows x64

The [publication probe](../benchmarks/examples/runtime_storage/publication.rs)
compares `83bd4c89f`'s locked entry with two builds using the same epoch fast
path and the same workload. In the `RwLock` build, `committed`, `bind_export`
and adoption capture take shared read guards. Publication, registration,
adoption commit and retirement take exclusive write guards. There is no lock
upgrade and no other intentional change from the atomic epoch `Mutex` build.
The comparison variant is not a runtime feature.

This is a read-mostly entry check, not a new reclamation scheme. The Linux 6.2
[RCU design](https://docs.kernel.org/6.2/RCU/whatisRCU.html) similarly separates
read-side access from update and reclamation. Kagari instead already owns
images with `Arc` and tracks subscriber epochs for pending static recipes. It
does not use an RCU grace period or dereference atomically published pointers.
The [Rust atomic ordering contract](https://doc.rust-lang.org/1.100.0/std/sync/atomic/enum.Ordering.html)
supports the release store of the committed epoch and acquire load on actor
entry. Rust's [standard reader-writer lock](https://doc.rust-lang.org/1.100.0/std/sync/struct.RwLock.html)
leaves reader/writer priority to the platform, so lock choice needs data from
the deployment OS.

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

All timed calls checked the per-actor counter and current code or static result.
The local contract set passed six Runtime tests for publication, static recipes
and reserve/retry ownership, and four SDK tests for retained calls, queued and
parked tasks across publication. Structure, Rust formatting, workspace all-target
Clippy, fixture formatting and diff checks pass. Full workspace tests and other
platforms remain CI scope.

## SL03 native JSON parse probe, Windows x64

This disposable experiment compared the shipped [SL03 parser](../library/std/std/json.kgr)
at `92841ce44` with `serde_json` 1.0.154 (`arbitrary_precision`) followed by
conversion to the **same Kagari DOM**. The candidate borrowed the rooted input
for Serde, then projected the resulting Rust `Value` through checked Std Native
callbacks. Each container entry used a temporary root scope. Both routes
constructed `JsonValue`, `Vec` and `HashMap` as appropriate; this was not a
comparison with Serde's standalone parser. Serialization was not benchmarked.

Windows 11 build 26300, Intel Core i9-12900K (24 logical CPUs), Rust 1.100.0
MSVC, workspace Release with the Std feature and no JIT. The default Release
exporter emitted both routes into the same stripped product, linked against one
probe Std image. Build cache was warm, Cargo used default parallelism, and no
other build ran during timing. Per input/route, seven paired fresh processes
alternated order. Each linked and rooted the input outside timing, then made
three warmup calls and eight timed calls on an actor with a 24 MiB managed heap
limit. Each call checked a Rust-computed observation (root string length, or
array length and final value/ID). A separate check compared each pair's full DOM
via deterministic `stringify`, outside timing.

| Input | Bytes | Script median / min | Native median / min | Median paired speedup |
| --- | ---: | ---: | ---: | ---: |
| One string: 8,192 repeats of `éabc\u263a\t\"` | 122,882 | 72.764 / 70.365 ms | 0.140 / 0.135 ms | 528.18× |
| Compact array of integers `0` through `16383` | 87,195 | 78.030 / 77.037 ms | 16.239 / 15.782 ms | 4.88× |
| Compact array of 2,048 `{"id":n,"name":"éabc\u263a","active":true,"xs":[1,-3,0.25]}` records (`n` starts at 0) | 129,963 | 115.368 / 113.655 ms | 29.555 / 28.669 ms | 3.96× |

The candidate was faster in all seven pairs per input. The string result is an
escape-heavy diagnostic with one DOM node and little projection work, not a
representative factor for general JSON. Arrays and objects pay for conversion,
checked callback dispatch and ordinary Kagari allocation. This probe does not
isolate each cost or establish the timing of a different Native adapter.

In separate runs, an instrumented allocator measured the increase from the
fresh linked actor with an already rooted input to the highest live requested
bytes during its first call. This covers the Rust global allocator, including
managed allocations routed through it, not process RSS or hidden temporary
capacity during `realloc`. The smallest observed admitting managed heap quota
was independently bracketed by binary search (up to 3,072 bytes wide), not
inferred from those allocations. The candidate's temporary Rust DOM was **not**
charged to the actor quota. Process peak working sets were already approximately
65 MiB before the parse samples and did not increase at sampled endpoints; they
do not separate parse allocation from linking.

| Input | Global allocation peak delta, script / native | Managed quota bracket, script / native |
| --- | ---: | ---: |
| Escaped string | 314,024 / 250,380 B | (301,056, 304,128] / (285,696, 288,768] B |
| Integers | 900,648 / 940,278 B | (528,384, 531,456] / (479,232, 482,304] B |
| Records | 4,634,790 / 3,026,778 B | (2,595,840, 2,598,912] B for both |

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

See Serde's [deserializer](https://github.com/serde-rs/json/blob/v1.0.154/src/de.rs),
[`Number`](https://github.com/serde-rs/json/blob/v1.0.154/src/number.rs) and
[`Value` visitor](https://github.com/serde-rs/json/blob/v1.0.154/src/value/de.rs).
The probe also only polls cancellation around the Serde scan and in projection;
it does not implement parser error locations or scheduler yields during the scan.
The later [Serde-backed contract](spec/json.md) deliberately adopts default
Serde semantics instead of requiring the original numeric/position/depth rules.
It does not reuse this `arbitrary_precision` prototype. The table above is not a
measurement of the shipped adapters.

## SL03 default Serde codec replacement, Windows x64

This is the production adapter, not the `arbitrary_precision` probe above.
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

The formatter pays for a temporary Rust tree and bounded byte output while the
input Kagari DOM remains rooted. Record formatting gained throughput but used
about 1.29 MB more peak allocations. Keep the bounded adapter; investigate
streaming serialization only with workload evidence that this transient memory
is a problem. The checked bridges use Unit insertion callbacks and a script
ancestor chain to avoid returning growing parent graphs during Host reentry.
The table does not quantify Host retention-check overhead.

## Frozen original collection baseline, Windows 2026-12-10

NC05 was measured on `5e6589fb3` with the restored harness and driver changes
subsequently committed in `5a492b0c7`. This is a matched Compact-vs-Lua baseline,
not a before/after comparison or a measurement of NC06. No Runtime/Std
performance patch or primitive key fast path was included.

Windows 11 build 26300, Intel Core i9-12900K (24 logical CPUs, 64 GiB),
Rust/Cargo 1.100.0 MSVC, LLVM 23.1.5. Workspace Release (`opt-level=3`), default
Cargo parallelism, warm build cache, Kagari source/native/Std features with JIT
off, vendored PUC Lua 5.4.9 (`lua-src` 551.0.2). Seven sequential fresh
processes, three warmups and eleven samples per engine per process, alternating
route/workload order. No build or profiling overlapped timing. Build wall time
(20.002 s) and preparation are outside the execution results. The separate
`--check` run and all timing samples passed the independent Rust checksums.
[Original workload](../benchmarks/suites/matched/) files, sizes and
Rust references are unchanged. Times are medians of per-process medians in µs
per invocation; ratios are medians and ranges of within-process pairs.

| Original workload | Kagari µs | Lua µs | Kagari/Lua [range] |
| --- | ---: | ---: | ---: |
| `maps` (1,000; checksum 47,995) | 2,754.400 | 75.500 | 36.53× [34.16, 38.02] |
| `arrays` (2,000; checksum 286,670) | 1,134.500 | 75.600 | 15.24× [14.14, 15.53] |
| `fibonacci` | 743.300 | 297.900 | 2.50× [2.46, 2.52] |
| `entry` | 0.086 | 0.037 | 2.30× [2.23, 2.40] |
| `calls` | 325.200 | 214.100 | 1.52× [1.43, 1.53] |
| `branches` | 928.400 | 667.500 | 1.39× [1.38, 1.41] |
| `arithmetic` | 379.600 | 366.400 | 1.04× [1.02, 1.04] |

Historical commands at `5a492b0c7`:

```text
uv run --locked scripts/benchmark_lua.py --check --interpreter-only
uv run --locked scripts/benchmark_lua.py --interpreter-only --runs 7 --freeze-baseline target/nc05-unaccelerated/kagari-lua-benchmark.exe
```

The recorded frozen executable SHA-256 was
`d02ff1d5b0182ca0246e7bbc5fcf0e6783f695b5e254522c3f1de6adc9be173f` and
workload SHA-256 was
`5157bff8e9f6278a38f6879dae0df9a828bc6b504cf2ecfe00cbc8006d3a5907`.
The runner validates later paired comparisons against the frozen executable and
report from the corresponding run; a rebuild need not reproduce the binary hash.

`maps` performs 2,000 inserts/overwrites and 2,000 successful reads. The
[probe](https://github.com/kagari-lang/kagari/blob/5a492b0c7286eb2d273f13174fd2bf40a6731f48/crates/kagari-stdlib/src/collections/hash/table.rs#L101-L152)
invokes checked Hash once per operation and equality at least 3,000 times across
overwrites and reads. Reads [materialize `Some`](https://github.com/kagari-lang/kagari/blob/5a492b0c7286eb2d273f13174fd2bf40a6731f48/crates/kagari-stdlib/src/collections/hash.rs#L212-L225)
2,000 times. At 2,048 buckets and capacity for 1,536 rows the six lanes use
45,056 B of backing (about 45 B per live entry): 4 B per bucket head plus 24 B
per capacity row for two links, stored hash, `i32` key and `i32` value. This
excludes headers, staged peak and boxed results. On a separate, untimed
`--features diagnostics` build, one cold and one warmed call made 87/68 Rust
allocator requests for 134,216/99,712 requested B for `maps`, and 34/25 for
21,204/16,644 B for `arrays`. These are not GC object counts or RSS. The work
counts identify costs, not their individual time shares. `arrays` grows a Vec;
it does not measure builtin fixed arrays.

### Earlier collection controls on the same Windows host

The NC03 [hash microbenchmark](../crates/kagari/examples/hash_microbenchmark/main.rs)
at `4a1b4c092` builds a fresh table and reads every key in reverse on reused
actors (Release, `--no-default-features --features stdlib`, warm build cache,
default Cargo parallelism, three warmups and 21 calls per case; no compilation,
linking or actor creation in timing). For `u32 → u16`, 1,536 entries at 75%
bucket load used 41,984 B of lane backing and took a median 2.702 ms; 8,192
entries at 50% used 335,872 B and took 14.210 ms. Backing excludes referents,
headers and resize staging. Custom keys counted 3,072 Hash / 6,144 equality calls
and 16,384 / 32,768 respectively. A separate dev probe at 64 and 8,192 entries
observed three scoped root slots for scalar/reference cases and six for custom
keys, including transfer slots; that is neither a VM stack peak nor timing.

NC04 compared `4a1b4c092` against the implementation in `5e6589fb3` with seven
alternating fresh-process pairs under the same release settings. Median paired
changes for Vec push/traverse were −7.49% (scalar) and −6.76% (reference); for
primitive-key Map insert/get they were −4.71% (`u16` value) and −5.18%
(reference value). Sorted Vec and custom-key Map ranges crossed zero. All
checksums passed, and the custom Map callback counts were unchanged. These are
end-to-end controls, not isolated effects of direct Native method dispatch.
Build both revisions with `cargo build --locked --release -p kagari
--no-default-features --features stdlib --example vec_microbenchmark --example
hash_microbenchmark`, then alternate the binaries with `1024 21` for Vec and
`1536 21` for Map (`8192 21` for the larger NC03-only workload).

A separate rendering probe used a Vec of aliases to one empty struct whose
`Debug` incremented a counter and returned the fixed 24-byte literal
`abcdefghijklmnopqrstuvwx`. The timed checked call reset the counter and
rendered `"{items:?}"`; Rust checked full output and callback count outside
timing. At 1,024 and 2,048 elements, medians moved from 0.9724 to 0.2302 ms and
3.2679 to 0.4612 ms respectively. This excludes collection construction but
includes callback dispatch, GC and result allocation, not just scratch copying.

## IP13 G1–G13 interpreter experiments, macOS 2026-12-10

The common paired control is `7a920fad385058da2a3788adffb28343e44002d8`
on an AC-powered MacBook Pro with Apple M1 Max (10 logical CPUs, 32 GiB),
macOS 26.6.2 (25G83), and rustc 1.100.0 (LLVM 23.1.5). The release image
SHA-256 is `ef386b7fafa423265e75389caea0a91a0b7de2fdb7dcd6d5025a7d8f511cc215`.
Workspace release defaults (opt-level 3), default Cargo parallelism, single-threaded
sequential benchmark processes, fresh process state and warmed execution apply.
The locked Lua is vendored PUC Lua 5.4.9 (`lua-src` 551.0.2), and Kagari JIT is off.
The complete freeze uses the [benchmark driver](../benchmarks/README.md)
with `--interpreter-only --runs 7` in each of the original, source forms, and
micro-op modes, adding `--micro-counts` for the micro-op suite. All 45 workload
checksums passed. Each process used three warmups and eleven measurements.
Build wall times, excluded from execution, were 62.060 s, 19.679 s, and 62.952 s
respectively (the last includes building `kg`). The saved executable was
verified against all three reports. Each candidate uses seven fresh alternating
process pairs against this image and the same workload inputs. The Windows
measurements below are historical context for choosing mechanisms.

### G1 / IE19 dense prepared switch: pre-edit evidence

`--micro-counts` and `kg inspect` report 943,808 Compact instructions in
50,003 iterations, including 43,752 `Switch`, 87,503 `EqI32` and
150,009 `JumpBack`. `Switch` at word 26 resolves keys 1–4 and default;
the zero case bypasses it and keys 5–7 take its default. The iteration
averages 18.88 Compact instructions, 17.75 logical scalar reads and
11.75 writes, with three back-edge checkpoints, zero allocations and no
per-iteration calls at the language level. The bytecode contains two
entry `Poll` and one wrapper `CallDirect` per invocation. `switch_dispatch`
is 3,554.833 µs per Kagari invocation and 3.01× Lua by the process estimator.

Release ARM64 puts the switch arm inside `drive_from`, with a 736-byte
frame including register saves. At `0x100763310..0x10076334c` the search
executes a nine-instruction inner loop twice for four keys, loading a
dependent key each time. A final key load and compare selects an offset or
the default. There are no calls, allocations or hot stack accesses in that
subsequence. The hot-path floor for this switch is one selector read,
wrapping subtraction, bounded offset indexing or default, and the existing
word-PC addition. The change targets two search key reads and the final
key read, their dependent compares and the loop, while retaining the offset
load, selector/table bounds and the original case and default word PCs.
No Compact instruction, checked counter update, checkpoint, watch range or
Host boundary changes.

Time Profiler (`xctrace`, 9 s, 1 ms weights, running main-thread VM samples
with rebased PCs) assigns 138/8,802 ms to the main switch block, including
71 ms to the search sequence. Another 291 ms lands at the default-only
branch target, which is fed by the final key comparison. The search plus
that landing account for 4.11%; the whole arm accounts for 4.87%. The
expected gain is about 1–4% of total time depending on how much of the
default transition cost the shorter dependency chain removes. The sample
at the default target can include branch landing effects. The common dispatch
jump-table load alone accounts for 16.19% and lies outside this experiment.

Mechanism reference: OpenJDK 11's [AArch64 template interpreter](https://android.googlesource.com/toolchain/jdk/jdk11/%2B/e85c3f88beca5ea95cb36a4f1ea955935be2f5b1/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp)
uses bounded direct indexing for `tableswitch` and separate sparse lookup.
The JVM classfile supplies a signed 32-bit dense range. Kagari's verified
wire supplies exact typed scalar keys, including 64-bit unsigned keys.
The loaded code image can own a bounded dense table selected from those
canonical bits during linking, using default-filled holes and an unsigned
distance bounds check. Sparse tables retain exact bit equality.

### G1 / IE19 outcome: withdrawn

The bounded 256-entry, ≥50%-dense table kept the target artifact byte-for-byte
identical and all 29 micro opcode inventories identical. The candidate ARM64
dense block (`0x1007634ec..0x10076350c`) selects the checked offset or default
address with `sub`, `cmp`, `add` and `csel`, then uses the common `ldrsw` and
word-PC addition. The dense execution path has no search or new spill/call.
`drive_from` kept its 736-byte stack frame and grew from 11,200 to 11,264 bytes
for the added table arm. The jump-table base and several branch destinations
shifted. The field/array/Native `dispatch_effect` helper remained 9,664 bytes
and the Native thunk remained 544 bytes. Their observed assembly differences
are moved addresses and PC-relative address immediates.

All 45 execution rows were paired. The primary median was **1.0210**
with zero faster pairs, 1.0105–1.0530, or 3,551.917 → 3,617.292 µs as
independently aggregated process medians. Individual ratios, in order:
1.0174, 1.0135, 1.0221, 1.0210, 1.0218, 1.0530, 1.0105. All other
44 rows passed the 1.050 median guard.

| Explicit guard | Paired median | Pair range |
| --- | ---: | ---: |
| `array_ref_rw_host` | 0.9957 | 0.9749–1.0317 |
| `host_callback` | 0.6035 | 0.5921–1.7192 |
| `native` | 0.5925 | 0.5737–1.6710 |
| `string_calls` | 0.7960 | 0.7663–1.2471 |
| `string_constants` | 0.7595 | 0.7230–1.3821 |

The four Native-heavy rows are bimodal in both images. For example
`host_callback` is 164–167 or 280–282 µs in the baseline processes, and
166–171 or 281–287 µs in the candidate processes. The medians pass the guard;
the overlapping process modes and stable helper shape leave that variation
unattributed.

After withdrawal, a separate Time Profiler run on the saved candidate assigns
40/8,483 ms to the dense switch arm and common exit (0.47%, down from 4.87%).
The candidate shifts samples to the entry to a scalar branch and the back-edge
poll (607 and 628 ms at `0x1007626b4` and `0x100762fd8`, up from 5 and 14 ms).
The instructions at those addresses stay the same. Different branch and
jump-table placement can shift stall attribution; these samples show the loss
of the nominal search gain but do not isolate a microarchitectural cause.
The production patch and its focused tests were removed at the timing gate.
No retained-change correctness or Clippy result is claimed for this trial.

### G2 / IE20a string equality: pre-edit evidence

`kg inspect` shows `StringEq` at word 7 in the shared `score_string_eq` body.
All three profiles run 50,003 iterations. `--micro-counts` reports 350,039
instructions for `string_eq_same_ref`, including two extra taken jumps per
iteration, and 250,033 each for `string_eq_different_length` and
`string_eq_equal_length`. Each iteration reads two reference slots and both
validated string headers, then five logical scalar reads and four writes
including the boolean result, checked sum and induction. There is no per-loop
heap allocation or call in the language. The observed edge poll remains on
the taken `ForLoopI32`. Setup enters the scorer via two direct calls per entry.

Release `dispatch_effect` validates null and `String` tag and loads byte
length for each operand. At `0x1007653cc`, it passes a stack result slot to
`compare_utf8`. That helper saves 96 bytes of registers and calls `memcmp`
once in these workloads (`0x1007f75a0`), with a 63-byte same-reference or
62-byte common prefix compared from each operand. The separate equal-length
control differs at its last byte and still needs that comparison.

The same-reference and different-length rows are 1,350.000 and 1,109.416 µs
per invocation on the frozen machine. Time Profiler attributes 1,119/8,805
and 1,094/8,787 ms (12.71% and 12.45%) inclusively to `compare_utf8` and
also observes the libc leaf. The equal-length control is at 1,143/8,792 ms
(13.00%). External call-stack frames can be incomplete, so the libc leaf
share is reported independently. The floor for both shortcut cases is two
validated operands, pointer or length comparison, and the existing boolean
commit. It removes the compare call, frame, chunk accounting and payload
reads on those cases. The expected net wall reduction is about 10–15%.
Distinct equal-length values still use the existing per-chunk comparisons
and 4 KiB cancellation checkpoints. Existing loop polls, overflow, watch
locations and Host isolation stay in force.

OpenJDK 25's [`String.equals`](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/java.base/share/classes/java/lang/String.java#L1838-L1845)
short-circuits object identity, and its [byte equality helper](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/java.base/share/classes/java/lang/StringLatin1.java#L90-L102)
checks length before scanning. Java's invocation already has a validated
receiver. Kagari's effect handler validates both rooted `GcSlot`s first,
and its long comparison has cooperative cancellation.

### G2 / IE20a paired experiment retained

All 45 execution rows pass. The primary absolute-time ranges are disjoint
in the seven pairs. The 29 micro opcode vectors and the three inspected
comparison artifacts are byte-for-byte unchanged.

| Workload | Paired median | Range | Faster pairs |
| --- | ---: | ---: | ---: |
| `string_eq_same_ref` | 0.8542 | 0.8310–0.8662 | 7/7 |
| `string_eq_different_length` | 0.7765 | 0.7523–0.8092 | 7/7 |
| `string_eq_equal_length` | 1.0368 | 1.0155–1.0427 | 0/7 |
| `string_eq_equal_distinct` | 1.0045 | 0.9794–1.0255 | 3/7 |
| `array_ref_rw_host` | 0.9928 | 0.9779–1.0254 | 4/7 |
| `host_callback` | 0.6061 | 0.5772–1.7204 | 4/7 |
| `native` | 0.6213 | 0.5859–1.7055 | 4/7 |
| `string_calls` | 0.8192 | 0.8026–1.2543 | 4/7 |
| `string_constants` | 0.7509 | 0.7248–1.3661 | 4/7 |

Same-reference pair ratios were 0.8348, 0.8610, 0.8542, 0.8661, 0.8662,
0.8341, 0.8310. Different-length ratios were 0.7901, 0.8092, 0.7523, 0.8033,
0.7765, 0.7710, 0.7669. The four `CallNative` control ranges still cross 1.0
with the bimodality seen in G1.

`drive_from` stays 11,200 bytes with a 736-byte frame. The 752-byte
`dispatch_effect` frame is also unchanged. At `0x1007653b8..0x1007653c8`,
after both null and tag checks, two compare/branch pairs select a boolean
without the result buffer or the compare call. Distinct equal-length strings
pay both new comparisons and still call the original chunk loop at
`0x1007653d8`. This is the only guard with a median slowdown above 2%,
at 3.68%. Both successful shortcuts perform no stack spill or drop call
between the guard and the original checked boolean store. Existing slot
identity and borrowed byte lengths preserve heap lifetimes.

The focused operand-validation test, the multi-chunk cancellation test and
all three `vm::tests::arrays_strings` tests passed. The structure check,
workspace formatting, workspace Clippy with all targets and diff check passed.
Full-workspace tests remain CI scope.

### G2 / IE20b immutable DisplayString reuse before editing

The IE20a image has the same `string_concat` opcode inventory as the frozen
control. `kg inspect` shows `DisplayString` at words 13, 14 and 15,
`StrConcatN` at 19 and `CallNative` at 23, with no `StringEq` in the hot
body. `--micro-counts` reports 1,050,078 instructions in 50,003 iterations.
Per iteration, five `MoveRef` and four `MoveToOutRef` events transfer nine
reference slots. The three display ops each read one ref slot, validate
the header twice, and store one new ref. The remaining allocation work is
one traced parts array and one joined output string. The built-in length
uses one `CallNative` handoff per iteration and the checked StringLength
leaf. The loop alternates 26- and 36-byte outer strings around a 20-byte
middle, so display reads and writes 72 or 92 payload bytes in total each
iteration. The join copies the same number of bytes into its own result.

Release ARM64 `display_string` is 596 bytes. Its success path calls
`StringBuilder::new_with_poll` at `0x100761478`, the libc copy stub at
`0x1007614d0` and `publish_individual` at `0x100761500`. Time Profiler
attributes 2,083/8,808 ms (23.65%) inclusively to this handler on the
retained IE20a image. Join work is 27.04%; heap collection is 14.94%
across call sites. The shortest display path loads and validates one
immutable `GcSlot`, checks the 1 MiB limit and publishes the same ref in
the checked output slot. Existing longer input and due-collection
checkpoints still execute before the commit. This removes three allocations,
three payload copies and three redundant header validations per iteration.
The estimate is about 18–25% wall time, with the separate join, checked
arithmetic, frame/watch contract and Native isolation preserved.

OpenJDK 25's [`String.toString`](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/java.base/share/classes/java/lang/String.java#L4205-L4212)
returns the immutable receiver. Kagari likewise needs only the string value
here. Its caller must validate the slot and enforce format limits and
cancellation before publishing. The source stays rooted in the reference
bank across any poll. Literal leasing and heap tracing already own those
references.

### G2 / IE20b paired DisplayString experiment retained

`string_concat` reached 0.6329 paired median with 7/7 wins and a
non-crossing range. The paired process-ratio range is 0.6252–0.6497,
and the independently aggregated process medians are 16,068.958 →
10,184.500 µs. The measured candidate is 2.92× Lua. Pair ratios in order
are 0.6284, 0.6329, 0.6252, 0.6433, 0.6294, 0.6496, 0.6497. All 45 guards
pass (maximum 1.0282 on `string_eq_equal_length`).

| Explicit guard | Paired median | Pair range |
| --- | ---: | ---: |
| `array_ref_rw_host` | 1.0138 | 0.9801–1.0223 |
| `host_callback` | 0.5905 | 0.5835–1.7393 |
| `native` | 0.6039 | 0.5940–1.7004 |
| `string_calls` | 0.8139 | 0.7863–1.2642 |
| `string_constants` | 0.7423 | 0.6962–1.3604 |

All 29 observed opcode vectors are unchanged and the inspected target
artifact is byte-identical. Release ARM64 `display_string` shrinks from
596 to 380 bytes with a 192 → 64 byte frame. It validates the source,
checks `0x100000`, and commits the original pointer at `0x1007614e0`.
The short ordinary path has no allocator, payload copy, destructor or
additional call. The wide-string and due-collection path still checks
cancellation and can call the collector. `drive_from`, `dispatch_effect`
and `call_native` retain their frame and instruction shapes relative to
IE20a. The address and literal-pool immediates relocate with the shorter
handler, including the jump-table base in `drive_from`. The Host-array
guard has no new write-barrier instruction, call or spill. Its small
median shift crosses 1.0 across pairs. The four Native-heavy guards again
have separate process timing modes and broad overlapping ranges.

Seven focused Runtime tests pass, covering exact alias edges across a
collecting join, UTF-8 content, `DisplayString` cancellation and limit
precedence, literal publication and cleanup. The structure check,
workspace formatting, workspace Clippy and diff check pass. Full-workspace
tests remain CI scope.

### G3 / IE08 slice 2 adjacent producer destinations before editing

`kg inspect` on the current retained image and `--micro-counts` give the
following material sites. Micro rows have 50,003 iterations. The original
counts come from the execution-only `--profile` observer, and `kg build`
and `kg inspect` use the corresponding fixtures with the harness inputs
10,000 and 20.

| Workload | Dynamic Compact instructions | Adjacent producer and local assignment |
| --- | ---: | --- |
| `struct_field_rw` | 700,065 | One reference field read plus two scalar field reads per iteration each copy into a named local. |
| `struct_field_flat_rw` | 600,055 | Two scalar field reads per iteration each copy into a named local. |
| `array_i32_rw` | 500,053 | The loop's read feeds a checked add. Its array constructor copies into a local once at setup. |
| `enum_match` | 1,375,102 | The hot enum payload bindings cross block edges. The per-iteration call result directly feeds the checked sum. |
| `string_concat` | 1,050,078 | The join result has one move to its named local. Its outgoing length argument still needs staging. |
| `calls` | 100,011 | The call result feeds checked add. One move per iteration stages the outgoing argument. |
| `fibonacci` | 218,912 | Recursive calls feed checked add. The transfers stage arguments, materialize a literal or carry a branch result. |

The nested and flat field loops execute roughly 14 and 12 Compact records
per iteration. Their payload work is respectively three or two managed
field reads and two writes. Each performs 12 logical scalar bank reads and
eight writes. The nested loop also performs six reference bank reads and two
writes (four reads and no reference writes in the flat loop). Neither loop
allocates or calls in steady state. Moving the producer's final write into
the exact local gives floors of 11 and 10 records, replacing three or two
bank reads and writes along with their record fetch and dispatch. The field
checks, checked arithmetic, back-edge polls, Host checks, observation stops
and the lexical lifetime of each local remain necessary.

The current ARM64 jump table selects `MoveRef` at `0x10076249c` and
`MoveScalar` at `0x1007624d0` (including their outgoing aliases). Each
checks both bank indices and branches to the load/store at `0x100762364`.
The reference path reloads the bank base from `[sp, #0x60]`. The field path
still uses the shared effect call at `0x100762dc0`. Running main-thread
Time Profiler samples place 280/8,799 ms and 273/8,792 ms in the move arms
for the nested and flat field loops, and 17.51% and 18.88% in the common
fetch/dispatch range. Applying the removed-record fractions to the shared
cost and the matching move fractions to the arms gives estimates of about
6% and 5% respectively. Shared dispatch is attributed proportionally for
this estimate. It cannot identify individual opcodes in a sampled PC.
`array_i32_rw` and `enum_match` have 1.17% and 2.94% total move-arm samples
and no recurring matching adjacent pair in the inspected loop. Separate
`sample` runs put original calls and Fibonacci heavily in `drive_from` and
the string workload mostly below the effect call. Those samples group leaf
PCs and the outlined work dominates the remaining string-boundary cost.

Rust 1.90's [MIR destination propagation](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/dest_prop.rs)
requires equal types and non-interfering live storage for the merged locals.
Kagari already owns local coordinates through the Release emitter. Limit
this extension to an adjacent checked producer and store, with the existing
same-block lifetime check for every use. Calls and managed producers commit
their chosen result slot after validated completion. The verifier still
owns type and access bounds, and the emitter preserves observed statements,
dedicated Debug/None slots and outgoing-window rules.

### G3 / IE08 slice 2 paired producer destination experiment retained

The two primary medians are 0.9227 and 0.9504 with 7/7 wins and disjoint
absolute-time ranges for each target. The nested pair ratios in order are
0.9091, 0.9503, 0.9227, 0.9140, 0.9166, 0.9376, 0.9233. The flat ratios
are 0.9323, 0.9517, 0.9377, 0.9591, 0.9210, 0.9739, 0.9504. All 45
guard medians pass, with a maximum of 1.0279 on `string_eq_equal_length`.

| Workload | Paired median | Pair range |
| --- | ---: | ---: |
| `struct_field_rw` | 0.9227 | 0.9091–0.9503 |
| `struct_field_flat_rw` | 0.9504 | 0.9210–0.9739 |
| `array_i32_rw` | 0.9853 | 0.9757–1.0143 |
| `enum_match` | 0.9986 | 0.9901–1.0157 |
| `string_concat` | 0.6271 | 0.6164–0.6398 |
| `calls` | 1.0008 | 0.9758–1.0488 |
| `fibonacci` | 0.9931 | 0.9536–1.0280 |
| `array_ref_rw_host` | 0.9652 | 0.9421–0.9812 |
| `host_callback` | 0.5465 | 0.5349–1.6821 |
| `native` | 0.5568 | 0.5342–1.7074 |
| `string_calls` | 0.7818 | 0.7496–1.2146 |
| `string_constants` | 0.7269 | 0.7160–1.4127 |

The ratio for `string_concat` includes the retained display optimization.
The G3 artifact has one fewer copy after each join and three fewer in setup
(50,006 fewer `MoveRef` overall). The nested field
getters now write directly to `state` (ref 1), `left` (scalar 1), and `right`
(scalar 2), with 150,011 fewer moves in total. The flat getters directly
write scalar 1 and 2 and remove 100,007 moves including setup. Across the
29 micros, the only opcode changes are fewer `MoveRef`/`MoveScalar` events.
This includes 50,007 fewer `MoveRef` events on each reference-array route
and one fewer per-iteration scalar copy on each closure route. The checked
field, array and call instructions, arithmetic and poll counts stay intact.

Release `drive_from`, `dispatch_effect` and `call_native` retain their
instruction and stack shapes from IE20b. ARM64 differences are link addresses
and address-materialization offsets. The VM executes fewer dispatches for the
same checked field/array writes. There is no new unchecked bank path.

All 23 selected Compiler and Runtime tests passed. The count differences
also select the Runtime closure and Result tests. The structure check,
workspace formatting, workspace Clippy and diff check passed. The initial
formatting check required whitespace-only rustfmt changes. Full-workspace
tests remain CI scope.

### G4 / IE08 slice 3 zero-write local reads skipped

The formatted G3 checkpoint was rebuilt for sampling. Its `drive_from`
and `dispatch_effect` instruction bytes and addresses match the measured
G3 image. For this screen, a disposable read-only probe used the normal
checked std/core providers and Release MIR lowering with the same fixture
sizes. It recorded every `StoreLocal`, then found ordinary `LoadLocal`
results used by instructions, terminators or edge arguments in another
block. It excluded Cell carriers and standalone observations, and also
counted repeated zero-write local reads separated by calls within a block.
The latter count is zero in each of the named hot bodies and reached
callees. The audited `tail_sum` is present in the control module but
unreachable on the selected switch and nested-loop routes.

| Target | Executed Compact instructions | Eligible hot cross-block copies |
| --- | ---: | --- |
| `closure_captured_read` | 500,044 | 0. The receiver is read in its frame slot and the generated body's capture uses stay in one block. |
| `closure_captured_cell` | 700,057 | 0. The mutable capture is a Cell and the scalar argument's uses stay in one block. |
| `branches` | 349,933 | 0. The zero-write `n` parameter already supplies the `ForLoopI32` limit. |
| `switch_dispatch` | 943,808 | 0. The remaining snapshots and copies concern stored locals, constants and selected arm results. |
| `enum_match` | 1,375,100 | 50,003. `payload_score` copies `ref[0]` to `ref[2]` at word 1 for several successor blocks. |
| `string_eq_same_ref` | 350,038 | 0. `StringEq` reads both incoming reference slots directly. The equal/different-length routes share this body. |
| `nested_loop` | 178,250 | 0. `row` is stored on the outer back edge and the inner add already reads its local slot directly. |

The only recurring eligible site would change `enum_match` from 27.5 to
26.5 instructions per iteration and save one frame-bank read and write per
iteration. It would keep the one script call, variant/payload checks, polls
and all zero per-iteration allocations. Release ARM64 has the reference
copy arm at `0x1007625dc..0x100762610`, including the existing frame-base
reload from `[sp, #0x60]`, followed by the common load/store. Time Profiler
attributes 121/8,789 ms (1.38%) to this arm across all 175,010 copies, and
23.73% to common fetch/dispatch. Proportional attribution to the eligible
50,003 copies is about 1.3% of execution. Even assigning the entire reference
copy arm to this one site plus its dispatch share yields about 2.2% in the
same model. Time Profiler attributes 62.31% and 51.04% inclusively to
`call_closure` on the two closure targets, including the callee. This is
evidence for the separate call-path work. No production edit or before/after
timing pair is warranted for G4 on these targets.

### G5 / IE10 slice 2 checked numeric kernels before editing

On the retained G3 image, `--source-forms --profile=byte_state` reports
155,013 instructions in 5,000 iterations. `kg inspect` on the authored
`byte_state` body with the same standard profile and entry shows six
`NumericBinary`, eight `NumericConvert`, four constant loads, two `CallNative`
array reads, one `ArraySetScalar`, two checked scalar adds and the loop
back edge per iteration. The numeric escapes read 20 and write 14 scalar
slots per iteration. The four U32 binary sites account for eight reads and
four writes. The two array calls use the prepared checked array read leaf
and its Native handoff. The setup allocates one array, and the loop allocates
no heap objects. The body and observer agree on the operation counts.

Two sites already have exact U8 XOR and U8 shift-right checks. Four
U32 sites still enter the generic integer evaluator (multiply, two adds
and bitwise AND). In Release ARM64, `drive_from` calls `ScalarOperation::evaluate`
at `0x100762dec`, via `numeric` inlined into the dispatch loop. The shared
integer handler at `0x100a39600` decodes width/signedness dynamically,
constructs complete-carrier bounds through `lsl`, conditionals and
128-bit compare pairs, then branches to the 2,276-byte `integer_operation`
body. The frame for `drive_from` is 736 bytes. Time Profiler attributes
1,130/8,771 ms (12.88%) to the generic integer path including
`integer_operation` and another 342 ms (3.90%) of leaf samples to
`ScalarOperation::evaluate` across numeric escape sites. Conversion
accounts for 703 ms (8.02%) and stays with G6. The Native effect path
accounts for 19.61% inclusive and still fulfills the current poll/Host
boundary contract.

The floor for each selected binary site is two checked bank reads, the
existing full-carrier validation, the fixed checked operator, and one
write on success. Link-selected shared kernels can remove repeated width,
operator and comparison selection in the loop. The estimate for
`byte_state` is an 8–13% reduction, with four kernel substitutions per
iteration. No wire instruction, integer overflow, operand-domain or shift
reason, fault PC, watch span, cancellation or Host check is removed. The
retained F64 add/mul path already implements the arithmetic in
`float_f64_loop` (250,027 instructions per 50,003 iterations) as ordinary
`fadd`/`fmul`. Its two float operations are guards for this slice.

[PUC Lua 5.4.9's VM](https://www.lua.org/source/5.4/lvm.c.html) binds a
specific arithmetic or bitwise operator to each opcode and uses shared
operand-admission macros. Its runtime values are tagged and its integer
arithmetic follows Lua's contracts. Kagari's verifier supplies an exact
operator and domain before link, and execution still has to preserve
complete-carrier validation and checked overflow. Keep existing IR/wire
ops and use compact prepared selection with shared `kagari-exec` kernels.

### G5 / IE10 slice 2 checked kernel trial withdrawn

All 45 median guards pass. `forms_byte_state` has median 0.7235 and a
0.7160–1.2680 range, with only 4/7 wins and overlapping process ranges.
The pairs are 0.7160, 0.7235, 1.2677, 1.2680, 0.7177, 0.7224, 1.2618.
The four forward-workload pairs put the baseline at 1,244–1,251 µs and
the candidate at 896–901 µs. The three reverse-workload pairs put the
baseline at 945–949 µs and the candidate at 1,198–1,201 µs. The control
rows below show the same order-sensitive modes present on earlier trials.
The mode effect cannot be attributed to the new numeric sites from these
pairs. The result misses the primary consistency rule.

| Explicit guard | Paired median | Pair range |
| --- | ---: | ---: |
| `float_f64_loop` | 1.0006 | 0.9817–1.0327 |
| `array_ref_rw_host` | 0.9852 | 0.9803–1.0285 |
| `host_callback` | 0.5511 | 0.5448–1.6957 |
| `native` | 0.5477 | 0.5444–1.6831 |
| `string_calls` | 0.7931 | 0.7835–1.2259 |
| `string_constants` | 0.7908 | 0.7851–1.4415 |

`byte_state` kept all 155,013 instructions and the 29 micro opcode
inventories also stayed identical. The candidate's U32 add, multiply and
AND kernels (72, 80 and 52 bytes) validate high halves and execute `adds`,
`mul` and `and` inline with their existing result and fault conditions.
The saved candidate sample has no generic integer handler in this loop.
It places 187/8,835 ms (2.12%) in the three typed kernels and 601 ms
(6.80%) in the new prepared-site dispatch. `drive_from` shrank from
11,200 to 11,072 bytes and retained the 736-byte frame. The 16-byte
prepared enum, up from a 4-byte descriptor, now uses `ldr q0` and a
`str q0` stack argument at `0x100762df0` before the outlined selector.
The previous hot path passed the 4-byte descriptor in a register. That
new stack transport independently fails the code-shape gate. The existing
floating fast arms still emit `fadd`/`fmul`.

Production code was withdrawn once the primary range was known. The
already-running micro pairs finished with the unchanged candidate image.
There is no retained-change test, numeric-matrix or workspace Clippy
result for this trial.

### G6 / IE11 canonical carrier proof before editing

Interpret a 64-bit lane according to its exact verified type. A signed
integer uses the sign extension of its mathematical value. An unsigned
integer uses zero extension. The invariant is over initialized slots and
rooted typed payloads. It does not infer initialization from scratch
capacity. A strict widening preserves these bits when the source is
unsigned or the target is also signed. An unsigned source going to a
wider signed target fits its positive range. For example `u8(255)` can
be copied to `i32`, while `i8(-1)` cannot be copied to `u32` this way.

| Producer or boundary | Canonical-carrier evidence |
| --- | --- |
| `LoadImmI`, scalar `LoadConst` | [Instruction verification](../crates/kagari-bytecode/src/verify/structure/ops.rs) checks the immediate's exact destination bounds and exact typed constant. [Constant payload admission](../crates/kagari-bytecode/src/program.rs) and [linking](../crates/kagari-runtime/src/code.rs) encode signed/unsigned constants into `u64` only after their domain is checked. |
| Inline I32/I64 arithmetic and induction | [`drive_from`](../crates/kagari-runtime/src/vm/dispatch.rs) uses checked typed operations. A successful narrow signed result casts to `u64` from its signed type, including the checked `ForLoopI32` increment. Reduced I32 remainder produces the exact signed I32 value. I64's entire carrier space is valid. Comparison/identity opcodes write Bool 0/1. |
| Numeric arithmetic, bitwise, shifts, negation and casts | [`NumericOp` contracts](../crates/kagari-bytecode/src/word/numeric.rs) prove exact input and result types. [`ScalarOperation`](../crates/kagari-exec/src/numeric_exec/payload/operation.rs) and the [integer kernels](../crates/kagari-exec/src/numeric_exec/payload/integer.rs) validate domains, apply numeric rules, and return the full canonical bits. [Integer operations](../crates/kagari-types/src/integer.rs) check output width or apply the defined wrap before packing. String/hash length and hash lanes return U64, and predicates return Bool. |
| Ordinary banking, outgoing arguments, control merges, calls and returns | [Forward flow verification](../crates/kagari-bytecode/src/verify/flow.rs) requires initialized reads and exact typed staged inputs. The [runtime handoff](../crates/kagari-runtime/src/vm/call.rs) copies admitted input and result bits, including ordinary, tail and interface routing. Linked closure and Future bodies require matching capture and argument types and copy pre-existing canonical payloads. Debug observation reads a typed slot without writing it. |
| Heap aggregate, array, Cell, enum, tuple, range and interface carriers | The verifier admits exact managed element/field/payload types. Runtime [aggregate](../crates/kagari-runtime/src/vm/aggregate.rs), [array](../crates/kagari-runtime/src/vm/arrays.rs), [Cell](../crates/kagari-runtime/src/vm/closures.rs), [range](../crates/kagari-runtime/src/vm/ranges.rs) and [interface](../crates/kagari-runtime/src/vm/interfaces.rs) paths copy those bits through typed layouts and preserve bounds, slot kind and Host storage checks. Public aggregate/DTO scalar inputs validate exact types and bits before allocating or storing. |
| Statics, parked frames, and asynchronous completion | [Static initialization](../crates/kagari-runtime/src/vm/statics.rs) validates exact scalar output before publication. Reads and stores keep the declared type. [Parking](../crates/kagari-runtime/src/vm/parking.rs) saves and restores the associated frame banks. [Task completions](../crates/kagari-runtime/src/task.rs) and [script task publication](../crates/kagari-runtime/src/vm/driver/script.rs) validate scalar bits against the result type before the checked await copies them. |
| Host ingress, typed API and declared field getters | [Entry argument admission](../crates/kagari-runtime/src/vm.rs) uses `valid_scalar` before writing raw bits. [Typed Rust scalars](../crates/kagari-runtime/src/scalar.rs) use sealed concrete encoders. [Host field binding](../crates/kagari-runtime/src/host/binding.rs) fixes the exact returned type and uses the same encoding before the runtime publishes the getter result. Argument/view/ownership checks remain at the existing boundaries. |
| Native adapters and bundled builtins | [Typed Native output](../crates/kagari-runtime/src/native/binding.rs) uses `Scalar::encode`, including boxed Option and declared Host returns. [Bundled integer methods and checked casts/parsers](../crates/kagari-runtime/src/native/bundled/numeric.rs) use bounded or wrapped arithmetic and exact parse/convert contracts before writing scalar, Option, tuple or Result payloads. Inferred scalar functions use [sealed typed scalar encoding](../crates/kagari-runtime/src/native/binding/scalar.rs). Internal raw scalar bindings supply zero constants or the valid Char-to-U32 identity. [Prepared array and reduction operations](../crates/kagari-runtime/src/vm/native.rs) copy exact array elements, compute U64/Bool lengths and predicates, or use the checked typed accumulator. Native reentry with preselected bits comes from these typed bank or receiver payload paths, while raw ingress validates as above. |
| Native code execution and reload | The [native scalar projection](../crates/kagari-bytecode/src/native/scalar.rs) supports Unit/Bool/I32 slots and cannot admit the narrow or 64-bit integer slots needed by these widened pairs. The historical single-entry AOT path returned its checked result to the host without writing to an interpreter result lane; [J06 AOT](spec/aot.md) now uses shared Compact ingress. Current and retained images independently verify their exact executable contracts; reload, closure leases and park/resume do not retype a saved payload. |

`kg inspect` and the 155,013-instruction `--profile=byte_state` observation
record 40,000 conversions over 5,000 iterations. The five bit-preserving
sites are three U8→U32, one U32→U64 and one U8→I32. U32→U8 is executed
twice and I32→U32 once, and those need conversion behavior. The five
eligible sites currently read and write one bank slot and each call
`ScalarOperation::evaluate` and the shared converter. They require no
allocation or language call. As in G5, the full loop has two checked Native
array reads, no loop allocation, one array mutation and an existing checked
back edge per iteration. The converter is 1,340 bytes in Release. It saves
80 bytes in its prologue, selects source and target, then tests against
`0xff` at `0x100a5a158` or checks the high half at `0x100a5a120` before
writing the same bits through a result buffer. The accepted-image Time
Profiler samples assign 703/8,771 ms to this converter. Proportionally the
five eligible calls are about 5% of the full workload, before removing
their evaluator and fault-result setup. The expected time reduction is
around 6–10%. One checked bank read and write per cast remain needed for
the two exact slot types. There is no change to watch scopes, polls, checked
overflow, Native handoff or fault order for non-widening conversions.

[JVMS 25 `i2l`](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-6.html#jvms-6.5.i2l)
defines widening int to long by sign extension. Its operands have different
JVM stack categories. Kagari already stores both widths in canonical 64-bit
lanes. Release can lower a provably bit-preserving conversion to a local
`MoveScalar` while the verifier admits only the exact range inclusion.
The existing exact outgoing types, non-widening conversion checks and
source-free admission remain authoritative.

### G6 / IE11 widening move trial withdrawn

The Release artifact changes 25,000 `NumericConvert` events to local
`MoveScalar` events on `byte_state` (40,000 → 15,000 conversions), with
155,013 total events and the three bit-changing casts still present.
The 29 micro opcode vectors stay identical. The checked local moves use
the existing ARM64 two-bank-index-check, load and store path. `drive_from`
retains its 11,200-byte body and 736-byte frame. The effect and Native
handlers retain the same instruction shapes. Differences in their dumps
are address and literal relocations. The candidate sample reduces converter
leaf weight from 8.02% to 363/8,834 ms (4.11%).

The primary paired median is 0.6753, but only 5/7 pairs are faster and
the range crosses 1.0 (0.6691–1.2206). The seven ratios are 0.6753, 0.6691,
1.2092, 1.2206, 0.6742, 0.6720 and 0.8882. As in G5 the primary and the
Native-heavy controls show timing modes that vary with workload order.
All 45 median guards pass (maximum 1.0249 on `string_eq_equal_length`).

| Explicit guard | Paired median | Pair range |
| --- | ---: | ---: |
| `float_f64_loop` | 0.9995 | 0.9980–1.0312 |
| `array_ref_rw_host` | 0.9709 | 0.9677–0.9823 |
| `host_callback` | 0.5480 | 0.5398–1.6489 |
| `native` | 0.5529 | 0.5397–1.6372 |
| `string_calls` | 0.8136 | 0.7775–1.2238 |
| `string_constants` | 0.7428 | 0.7242–1.3883 |

Production code was withdrawn at the primary consistency failure. The
in-flight micro suite finished on the same binaries. The canonical carrier
inventory describes the existing contract and remains available. There is
no retained-change correctness or Clippy claim for this candidate.

### G7 / IE09 slice 2 shared constants skipped

The retained image's `--profile=fibonacci` reports 218,912 instructions,
21,891 `JumpIfLtI32`, 10,945 `SubI32Imm` and 10,945 `SubI32`. `kg inspect`
shows `LoadImmI 2` at word 2, consumed by the branch at word 3 and reused
through a temporary by `n - 2` at word 12. The branch-only scope of this
slice could use the signed i8 `JumpIfLtI32Imm` while keeping the literal
for the later arithmetic. This leaves the instruction count constant and
saves one checked bank read per call. It adds no allocation, changes no
call staging, and leaves all entry polls, checked subtract behavior and
watch points in place. Absorbing the single adjacent move at the second
subtract is the already withdrawn narrow slice.

In ARM64 the register branch uses `0x1007627b4..0x1007627d8` to compute,
check and read the RHS and jump to the shared branch tail. The immediate
arm at `0x1007628c8` loads the signed byte before that same tail. On the
Fibonacci workload, Time Profiler puts 51/8,829 ms (0.58%) in the register
RHS sequence, 439 ms (4.97%) in the retained shared branch tail, and
27 ms (0.31%) in the entire immediate-load arm used by literal producers.
The short RHS replacement has an expected contribution below 1%, with
the common dispatch, comparison and branch still present.

The other targets do not supply a larger same-wire case. `branches`
executes all 90,000 remainder events as `RemI32Imm`. `tail_recursion`
executes 1,000 `SubI32Imm` and still needs its exact zero equality,
which has no immediate opcode. In `switch_dispatch`, its loop limit
50,003 does not fit the signed i8 branch immediate, the mask has no
integer immediate form, and its arm literals produce match results.
`byte_state` uses U32 constants in generic arithmetic/bitwise operations,
for which there are no corresponding immediate words. The proof would
need a different wire or a different mechanism for these targets. The
experiment was skipped before a production edit. There is no candidate
or paired improvement to report.

### G8 / IE14 induction fusion skipped

The retained Release image executes 155,013 instructions in 5,000
`byte_state` iterations and 943,808 in 50,003 `switch_dispatch` iterations.
In both inspected bodies the induction tail is `LoadImmI 1`, `AddI32`,
`MoveScalar` of the invariant limit, `JumpIfLtI32`, and `JumpBack` on
continuation. The checked bank traffic is five payload reads and three writes
per regular iteration. A latch with one scope could do one checked read of
each of the counter and limit, one counter write, one checked add and one
comparison, and retain the single continuation poll. It would save nearly
four dispatches per iteration without modifying allocations or calls. The
two Native reads per `byte_state` iteration and two inner match transfers per
`switch_dispatch` iteration would still execute.

`kg inspect` places the `byte_state` local `index` at words 35..57,
between the update at 56 and the conditional jump at 58. For
`switch_dispatch`, local `value` spans words 16..19, between the update
at 18 and the conditional jump at 20. A disposable pass over the actual
Release MIR confirms update/condition scopes 5/4 and 3/2, respectively.
The existing `ForLoopI32` represents one watch scope while its two origin
entries attribute the checked add and the polling back edge separately.
The inner and outer `nested_loop` latches have matching scopes (4 and 2,
respectively), emit both fused sites, and execute 53,159 fused loop events
in 178,250 total instructions.

ARM64 `AddI32` at `0x100762878` reads both bank operands and branches on
the checked add's overflow. The fused arm at `0x100762640` loads the
signed step from its record and still branches on overflow. Time Profiler
puts 32.05% of `switch_dispatch` and 16.98% of `byte_state` in common
record dispatch. Weighting only that component by four removable events
per iteration gives illustrative ceilings of about 6.8% and 2.2%,
respectively, for the dispatch component alone. The `JumpBack` poll
prelude accounts for 5.08% and 0.44%, respectively, across all sites and
is required even on a fused back edge. The qualifying same-scope
opportunity in both target latches is zero. No production edit or paired
candidate was made.

### G9 / IE20c small dynamic string storage: pre-edit evidence

The retained Release image runs 1,000,072 instructions in 50,003
`string_concat` iterations. `kg inspect` shows three `DisplayString`
aliases, one `StrConcatN` with three staged inputs, and one sealed
Native length call per iteration. `StrConcatN` allocates a page-backed
three-reference parts array and an individual flat string with a 72- or
92-byte payload. The join sizes three immutable inputs, then rereads the
three parts and copies 72 or 92 bytes once. It keeps the entry poll, the
allocation check, three chunk polls, and the final poll before publication.
The following Native length read has its own admission and poll. Page
storage changes no bytecode, Native calls, watch intervals, or copy count.

The ARM64 join allocates via `__rust_alloc` at `0x100760b88` before
the copying calls and calls `finish_string` at `0x100760df0` after the
final poll. The finish path initializes the eight-byte string header and
tail-branches to `publish_individual`. The retained image's Time Profiler
trace has 8,829 ms of running VM samples. The direct join allocator
stack accounts for about 4.4%, and collector free stacks under the join
for 4.5%, mostly outside page sweep. These are disjoint paths. The copy
helper is 12.91% inclusive and the Native invocation 5.07%, neither
removable by storage selection. Replacing individual allocation and
reclamation with a free-bit reservation and bitmap sweep gives an
allocator ceiling around 9%, with a tentative 3–6% net estimate after
maintaining the page reservation and charging the published object.

Small joins can reserve a size-class slot after the allocation poll, keep
it private across all subsequent polls, and write UTF-8 directly into it.
The collector must keep the reserved slot without tracing its unfinished
header or counting it as a published object. Publication charges the
actual size class, and errors or unwinding release the reservation. Large
joins and independently leased immortal strings keep the individual
owner. No copying poll moves across an allocation or publication.

### G9 / IE20c page-backed string joins retained

The result uses an occupied page slot while copying. Collection preserves
the bit without reading the uninitialized header and excludes its stride
from the live-byte sum until publication. The reservation returns the
slot on error or unwind. A bounded actor uses the original individual
allocation when size-class rounding would change its live-byte admission.
Large strings, other dynamic-string producers, and leased literals keep
their existing builders. This trial changes the hot join route only.

The seven cumulative `string_concat` ratios against the frozen image were
0.5546, 0.5496, 0.5499, 0.5458, 0.5456, 0.5294 and 0.5488. The median is
0.5488, 7/7 faster with disjoint process-median ranges. The prior retained
image's ratio against that same floor was 0.6271. Normalizing both
measurements to the frozen image gives 0.8752 for the incremental effect.
This is a ratio of campaign medians. All 45 execution guards passed, with
maximum 1.0212 (`string_eq_equal_length`). The explicit Host-reference
array, Host callback, Native, string calls and string constants ratios
were 0.9699, 0.9303, 0.9388, 0.9649 and 0.9980.

All 29 micro instruction vectors match the preceding image, including
`string_concat` at 1,000,072. ARM64 replaces the join's per-result system
allocation with `Classes::allocate` at the call site `0x1007a42f8`.
The remaining allocator samples under the join are infrequent page
refills and sweeps. Inclusive join samples fell from 38.60% to 32.18%.
The `drive_from` frame is still 736 bytes, with the same 185 SP-relative
instructions and the same vector spill/reload pair. The extracted hot
copy helper shrank from 564 to 536 bytes and its frame from 144 to 128
bytes. The enclosing join grew from a 224-byte to a 352-byte frame to
carry the input descriptor, layout decision and error result across the
two storage paths. The copy still dispatches a poll per nonempty chunk,
and the writer performs one payload copy per fragment.

### G10 / IE03 certified tail restart: pre-edit evidence

`kg inspect` shows a two-scalar outgoing snapshot at words 8 and 9
in `tail_sum`, a direct self call at word 10 and its private return at
word 12. The micro observer records 11,016 logical events for 1,000
recursive iterations, including 1,002 direct calls and 1,003 entry
polls. Its ordinary return events include 1,000 elided under the current
unobserved interpreter. Each physical restart copies two scalar reads to
two scalar writes and updates the entry PC and tail diagnostic bit in an
existing frame. It allocates no frame, lease, or heap object.

ARM64 first loads/searches the tail-site table on the ordinary direct path
and then resolves the same body and consults the table again in the
inlined fallback. The calls use the singleton exits of two emitted binary
searches (`0x100763348..0x100763370`, `0x100763568..0x1007635b8`,
`0x100763464..0x10076349c`, `0x10076361c..0x10076364c`). Across an
8,809 ms running Time Profiler sample these ranges are 5.69%. The required
argument copy still contributes 2.27% in `memmove` plus 1.04% in range
checking. A link-only instruction bit permits a single certificate test
and same-image/body check, reusing the loop's body and bank bases after
the copy. The estimate is 4–6% after retaining the call poll, entry poll,
budget transfer, observed fallback, and tail attribution.

The 218,912 observed Fibonacci events include 21,891 direct calls and
21,892 entry polls. Both recursive calls continue with ordinary work.
The two tail-reuse search bodies have zero Fibonacci samples. The
common body match/empty-list path overlaps ordinary target resolution,
so its inclusive 2.01% is only a ceiling. Fibonacci is a guard for the
common dispatch shape; the qualifying primary mechanism is the tail row.
The Compact wire and verifier's certificate checks stay in place.

### G10 / IE03 prepared self-tail restart retained

The seven frozen-image comparisons for `tail_recursion` were 0.6282,
0.6311, 0.6301, 0.6819, 0.6247, 0.6162 and 0.6278. Median 0.6282,
7/7 faster, with disjoint ranges. The preceding image measured 0.9991
against the same frozen comparator. Fibonacci, an ordinary recursive
call guard, was 0.9740. All 45 guarded medians passed, with maximum
1.0261 (`string_eq_equal_length`). Host reference array, Host callback,
Native, string calls and string constants were 0.9703, 0.9398, 0.9221,
0.9572 and 0.9997.

ARM64 tests the link bit with `tbz w13, #31` at `0x100762f60`.
A current body-index match and caller destination check lead to the
same checked argument copy and entry PC write. The two binary searches
and the post-copy frame-result materialization/body lookup are absent
on restart. The 12-byte prepared record and 736-byte dispatch stack
frame remain. The main dispatch grows by 64 bytes in total, with the
same one vector spill/reload pair and five fewer explicit SP/FP memory
operands. In the 8,557 ms candidate trace, the bit/eligibility path is
5.63% including target extraction and the existing epoch/body checks.
The copy is still present and shows up in `memmove` and range checks.
The paired improvement exceeds the pre-edit direct-PC estimate. Search
and copy path samples can establish the changed work, but do not isolate
the full elapsed-time difference from code layout and dispatch effects.

All 29 observed micro instruction vectors agree with G9. Observation
still uses ordinary frames and reports 11,016 logical events on the
tail case. The unobserved call route continues to reuse its already
admitted frame and consume a transfer budget, with no new wire opcode.
Five focused tests cover verifier admission, scalar argument order,
observed overflow/cancellation, retained-image calls, reservation rollback
and a bounded scheduler transfer. Structure, fmt, workspace Clippy and
diff checks passed. Workspace tests remain in CI.

### G11 / IE17 interface admission: pre-edit evidence

The retained Release image records 750,069 instructions in 50,003
`interface_poly` iterations and 45,014 in 5,000 source-form
`interface` iterations. `kg inspect` shows `CallInterface` at word 28
of the polymorphic loop with an empty user window, and at word 13 of
the scalar loop after one `MoveToOutScalar`. Each iteration reads one
box, resolves one method and stages one receiver. The micro method
reads one scalar field through its reference receiver. The source form
shifts one staged scalar argument to bind its scalar receiver. Both
execute one call, one callee entry poll and one return, without
per-iteration heap allocation. The micro allocates three structs and
three boxes in setup; the source form allocates one box.

ARM64 at `0x10075da08`, `0x10075dbf8`, and `0x10075dc5c` calls
the method lookup, generic reserve and generic entry helpers,
respectively, from a 1,316-byte `call_interface`. The cross-view
search part of the method helper (`0x100844130..0x1008441bc`)
has zero leaf samples on either workload. The full method helper is
1.80% in the micro and 1.89% in the source form. Both call the original
box view and execute the same-view fast path. Even eliminating that
helper entirely would miss the 3% threshold. G11 skips table flattening.

In separate 8.84-second running samples, ordinary `reserve` and
`enter` account for a combined 20.36% and 25.72% inclusive. The entry
portion includes the required prefix copy and ref clearing. A current
script target can share the existing argument placement and binding,
check the cached scratch admission, and switch to the admitted frame
without a generic effect result, out-of-line reserve or outer lease
restart. This should remove approximately 8–15% after retaining
the method lookup, receiver null rejection, reference roots, entry
and call polls, transfer budget and ordinary Native/growth fallback.
The call wire and per-iteration memory traffic for script-visible
operands remain the same.

### G11 / IE17 in-loop interface admission withdrawn

The isolated script-frame experiment shared the ordinary placement,
prefix binding, and scratch admission. It tried the fast route only
for the active image and used the complete ordinary path otherwise.
No interface table changed.

Both target rows met the timing gate. The seven `interface_poly` ratios
were 0.8594, 0.8680, 0.8615, 0.8697, 0.8632, 0.8928 and 0.8496
(median 0.8632). The seven `forms_interface` ratios were 0.5834,
0.5825, 0.7601, 0.7500, 0.5849, 0.5800 and 0.7540 (median 0.5849).
Both had 7/7 faster pairs and disjoint process-median ranges. All 45
timing guards passed, with maximum 1.0348 (`array_i32_rw`). Host
reference array, Host callback, Native, string calls and string
constants were 0.9847, 0.5544, 0.5539, 0.7875 and 0.7940.

The ARM64 quality gate rejected the new frame transfer. `drive_from`
grew from 11,264 to 13,376 bytes and its stack frame from 736 to 848
bytes. Explicit SP/FP-relative memory operands grew from 182 to 310,
including new recurring stack traffic to carry the call operands and
frame result. At `0x1007627c8` the new out-of-line admission writes
its result to the stack; the following loads unpack the result and
spill two frame coordinates back onto the stack. The original effect's
`CallNative` stub still emits the same argument setup and call shape
at a new address. Time Profiler puts the new admission helper at
19.54% inclusive on the micro, replacing the reserve/entry stack.
All 29 micro instruction vectors match the previous image. The
production patch was withdrawn after assembly review, while the
already-built candidate finished its remaining measurements.

### G12 / IE21 current-image closure admission: pre-edit evidence

The three micros execute 500,041 (`closure_stateless`), 500,044
(`closure_captured_read`), and 700,057 (`closure_captured_cell`) Compact
events in 50,003 iterations each. Source-form `capture_cell` executes
60,016 events in 5,000 iterations. Each has one `CallClosure` and one
callee entry poll and return per iteration. `kg inspect` shows each
micro stages one scalar argument. The generated prefix is empty,
one scalar, or one traced cell reference, respectively. The source
form has one traced cell and no arguments. The two cell bodies each
perform one cell write and either one or two cell reads. Closure and
cell allocations occur in setup. Live calls reuse the same object.

The 1,596-byte ARM64 `call_closure` loads the frame's body again for
placement and receiver type, calls `GcHeap::callable` at
`0x100761760`, validates its signature/lineage and capture shape, and
calls generic reserve/entry at `0x1007619f8` and `0x100761a50` on the
generated route. The named route has its own reserve call. Time
Profiler puts the total call helper at 60.57%, 61.71%, 51.77%, and
48.89%, respectively. The ordinary reserve and entry portions sum
to 23.69%, 24.88%, 29.47%, and 28.93%. These percentages include
mandatory binding, clearing and cached limit checks. The generated
receiver still needs its borrowed weak-table entry. The signature and
capture layout checks are shared with the complete fallback.

The trial keeps a small success/failure return at the interpreter call
site, using the already published top frame on success. It can avoid
the generic reserve result and outer frame/lease restart when current
code and previously admitted scratch suffice. The estimate is 8–15%
after retaining all necessary validation and writes. There should be
no change in Compact instruction events or allocations. A retained
caller or callee, fault, observation or need for growth takes the full
original admission path, including lease ownership when necessary.

### G12 / IE21 guarded closure frame switch retained

| Target | Median vs frozen | Seven ratios | Pairs faster |
| --- | ---: | --- | ---: |
| `closure_stateless` | 0.8437 | 0.8337, 0.8464, 0.8513, 0.8431, 0.8657, 0.8418, 0.8437 | 7/7 |
| `closure_captured_read` | 0.8528 | 0.8176, 0.8556, 0.8366, 0.8540, 0.8528, 0.8558, 0.8491 | 7/7 |
| `closure_captured_cell` | 0.8852 | 0.8770, 0.8862, 0.8663, 0.8852, 0.9154, 0.8806, 0.8897 | 7/7 |
| `forms_capture_cell` | 0.7947 | 0.7857, 0.7875, 0.8952, 0.8748, 0.7917, 0.7947, 0.8918 | 7/7 |

All 45 guards passed. The highest was 1.0035 (`switch_dispatch`).
Host reference array, Host callback, Native, string calls and string
constants were 0.9675, 0.9733, 0.9712, 0.9532 and 0.9953. The source
form has overlapping ranges when pooling processes in reverse and
forward order, but all 11 within-process observations in every pair
are disjoint. One stateless candidate sample (6.066 ms in pair five)
exceeds that pair's baseline range. Its ten neighbors are all below
the baseline range, and the process medians are disjoint. The outlier
remains in the reported data.

The ARM64 arm at `0x1007630bc` calls a 988-byte out-of-line checked
admission. It receives the boolean in `w0`, with no frame-result stack
transport. The fast helper calls the same `closure_plan` as the slow
helper and keeps the same `ReservedCall::enter` prefix binding. It does
not call generic `CallHandoff::reserve`. The dispatch frame stays
736 bytes, with the same general vector spill/reload pair. Dispatch
text increases by 448 bytes for the added branch and transfer.
In the captured-read Time Profiler trace, the complete validator is
26.14% inclusive and required entry is 8.91%. Generic reserve drops
out of the captured-read top stack. The callable object representation,
capture and signature policy, observation, polls, and transfer budget
stay the same. All 29 micro instruction vectors and the 60,016-event
source-form vector match the previous image.

Three focused closure tests and one synchronous Native reentry test
passed. The borrowed-callable lease-through-sweep test passed under
strict-provenance Miri. The fixture-compiling Miri variant initially
stopped at the isolated `getcwd`; native tests covered those fixtures.
Supplemental fixture and stripped-artifact Miri runs were ended before
reporting a result. The focused borrowed-lease Miri test completed.
Structure, fmt, workspace Clippy and diff checks passed.

### G13a / IE02 checked struct fields: pre-edit evidence

The retained image executes 550,054 (`struct_field_rw`) and 500,048
(`struct_field_flat_rw`) events in 50,003 iterations. The nested case
reads one traced field and two scalar fields, then writes two scalar
fields. The flat case has the same scalar traffic without the outer
reference load. Source-form `field` executes 40,013 events in 5,000
iterations. Its inspected loop has two scalar reads and one scalar
write around the checked arithmetic. All allocate only at setup.
There is no per-iteration language call. Object layout, bounds, exact
Local/Host ownership and checked arithmetic determine the required
receiver/field accesses and the store commit order.

ARM64 `dispatch_effect` publishes the PC, reloads the 12-byte record,
and jumps through its table in `0x100764d80..0x100764e28`. This
prefix alone is 16.97%, 17.94% and 16.71% in the three current
workloads. The field readers and writers themselves also contain
required checks (`read_field` at `0x100790c28`,
`store_struct_field` at `0x10076a71c`). The trial can remove the
generic effect entry and redispatch from each eligible field access
while sharing the exact read and write helpers, using checked scratch
indices and leaving PC publication with the complete failure path.
Both success and failure produce the same Compact instruction vector.
Successful operations write their destination or field once. Any
failed attempt precedes a write and falls back to the full effect
implementation. Reference stores retain the original Host check.
Estimated removable time after a narrow helper branch is 8–14%.

### G13a / IE02 checked struct field dispatch retained

| Target | Median vs frozen | Pair range | Faster |
| --- | ---: | ---: | ---: |
| `struct_field_rw` | 0.7855 | 0.7833–0.7911 | 7/7 |
| `struct_field_flat_rw` | 0.7863 | 0.7748–0.7943 | 7/7 |
| `forms_field` | 0.4807 | 0.4801–0.8808 | 7/7 |

All three paired process-median ranges are disjoint. The preceding
frozen-normalized ratios were 0.9109, 0.9234 and 0.9998. The source
form has two baseline timing modes; all seven pairs favor the trial.
All 45 guards pass, maximum 1.0102 (`enum_construct_match`). Host
reference array, Host callback, Native, string calls and string
constants ratios are 0.9708, 0.9207, 0.9179, 0.9595 and 1.0072.
The actual Native stub keeps the same argument setup after relocation.

The success path calls a 220-byte family helper, then branches
straight to the next prepared word at `0x1007628e4`. The only
`Fault` drop in the helper is behind the failure branch, which also
replays through the existing effect. The copy of `AggregateSite` to
the helper's argument area is a 24-byte ABI transfer. The common
`drive_from` frame stays 736 bytes with the same vector spill pair.
Dispatch text grows by 128 bytes, and the cold effect function
shrinks by 500 bytes. The candidate's call stack samples show the
shared field read/write helpers directly under `try_struct_field`.
The 29 micro instruction vectors remain identical, including the
nested and flat primary workloads.

### G13b / IE02 checked scalar arrays: pre-edit evidence

The Release `array_i32_rw` observer records 500,052 events in 50,003
iterations, with 50,006 `ArrayGetScalar` and 50,003 `ArraySetScalar`.
`kg inspect` puts the loop pair at words 12 and 14, followed by
three final reads outside the loop. Each iteration reads the array
ref and checked index for each operation, loads one scalar element,
performs the checked increment and stores one scalar element. One
256-element scalar array is allocated in setup. There are no calls
or allocations inside the loop. The back-edge poll and index domain
remain as before.

In the retained G13a ARM64 image, the generic effect entry
`0x100764e00..0x100764ea8` consumes 752/8,819 ms (8.53%) in Time
Profiler. The complete effect is 24.97% inclusive, including the
required element access. The scalar reader calls
`load_array_element` at `0x10076536c`; its range, receiver and type
handling remain charged. A checked helper can reuse the live bank
bases and bypass PC publication, a record reload and generic
redispatch on success. A failed access writes nothing, and the
ordinary path reports the original bounds/layout fault. Retain
reference access rules and the sealed Native array read in
`byte_state`. Estimated removable time after the narrow helper
and success branch is 4–7%.

### G13b / IE02 checked scalar array dispatch retained

The seven frozen-Mac ratios on `array_i32_rw` were 0.8612, 0.8716,
0.8603, 0.8612, 0.8728, 0.8612 and 0.8510. The median was 0.8612,
7/7 faster with disjoint process-median ranges. The last retained
image measured 0.9776 on the same comparator. All 45 guards passed,
maximum 1.0091 (`enum_construct_match`). Host reference array, Host
callback, Native, string calls and string constants ratios were
0.9785, 0.9262, 0.9132, 0.9692 and 0.9996.

The scalar array success path calls the 92-byte wrapper at `0x10076820c`
and resumes at the next word without going through the generic effect
entry. The shared array implementation keeps the index conversion,
element bank and length checks. Only a failure branches to the wrapper's
`Fault` drop and then to ordinary dispatch. ARM64 `drive_from` remains
11,840 bytes with its 736-byte frame and the same vector spill pair.
Its effect helper shrinks from 9,064 to 8,328 bytes. The snapshot
call stacks show `array_access` under the scalar wrapper; all 29
micro instruction vectors match G13a. Ref writes keep the same checked
Host retention route.

### G13c / IE02 checked enum tags: pre-edit evidence

In 50,003 iterations, `enum_match` executes 1,375,100 instructions
and `enum_construct_match` executes 1,450,100. Each has 75,004
`TestEnumVariant` events and no dynamic `EnumTag` events. `kg inspect`
shows one or two tests in the shared `payload_score` callee, at
words 2 and 10. Each tag test reads one ref and a checked ordinal
and writes one boolean. Payload reads remain different operations.
The workloads call the script callee once per iteration. The
construction micro allocates one enum per loop iteration, and the
plain match reuses both preallocated alternatives.

In the G13b image the generic effect prologue and record dispatch
(`0x100764e00..0x100764ea8`) account for 5.09% and 4.83% of
running samples. General aggregate argument setup adds 2.03% and
1.39%, and its read prologue adds 2.36% and 1.82%. Payload reads
and allocation share parts of those samples. The actual tag block,
`0x10076a7e4..0x10076a824`, is 0.48% and 0.47%. The trial avoids
the effect and general aggregate entry on valid tag reads. It uses
the same null and ordinal range checks in both paths, changes no
poll or opcode, and retains exactly one checked destination write.
With the tag sites accounting for roughly three fifths of aggregate
reads, the expected savings are approximately 4–6%, concentrated
in call and dispatch overhead.

### G13c / IE02 checked enum tag dispatch retained

The frozen-image `enum_match` pairs measured 0.9206, 0.9500,
0.9648, 0.9634, 0.9603, 0.9642 and 0.9652. The median was
0.9634, 7/7 faster, with disjoint process-median ranges. The
previous image was 1.0062 on the same comparator. The construction
guard measured 0.9692 [0.9552, 0.9805]. The global maximum guard
was 1.0105, and all 45 passed. Host reference array, Host callback,
Native, string calls and string constants were 0.9802, 0.9760,
0.9770, 0.9625 and 1.0105.

In the seventh forms pair, the four Native rows have timing ratios
1.6646, 1.6562, 1.1942 and 1.3976, respectively. Both modes are
included. The ARM64 Native effect stub encodes the same five
instructions at a relocated address. `call_native` is still 134
instructions, with changes in address formation and call offsets
only. There is no new Native argument movement or register spill
in that path. Those timing excursions do not identify a Native
codegen regression.

The new arm calls the checked tag helper at `0x100762324`.
The return on valid ordinals requires neither aggregate redispatch
nor fault materialization. ARM64 directly loads the ordinal and
compares it against the variant limit at `0x10076a2ac`. It then
compares the selected variant when requested and writes once.
The single generic drop is on the failed check route. The
`drive_from` frame remains 736 bytes and adds 64 bytes of text,
with the same vector spill pair. The post-edit samples hit the
expected successful tag helper. All 29 micro instruction vectors
match the previous image.

### G13d / IE02 checked reference array reads: pre-edit evidence

Both `array_ref_rw` and `array_ref_rw_host` execute 500,069 events
in 50,003 iterations, including 50,005 `ArrayGetRef` and 50,003
`ArraySetRef`. `kg inspect` places the repeating read and write at
words 31 and 32, with two extra reads in the checksum. Each
iteration reads one traced slot, writes another traced slot, and
moves one local reference snapshot. The array and its objects are
created before the loop. There are no per-iteration allocations or
language calls. The extra work in the Host variant is checked
retention during reference writes.

In G13c ARM64, generic effect entry and redispatch at
`0x100764e40..0x100764ee8` account for 7.98% and 7.35% in the two
Time Profiler traces. That prefix covers reads and writes. The
ordinary write calls `reject_host_storage` at `0x100767ee4`
before mutation. Its inclusive share is 1.78% without the Host
registry and 8.92% with the registry. The read's checked ref tail,
including the tag, size, null and index checks, remains in the same
shared array handler. Route that read through the accepted scalar
array wrapper, keeping reads bounded and the same complete failure
path. Roughly half the effect entry is eligible. The expected net
benefit is about 3–5%, without modifying the Host write or the
existing user-visible read and write order.

### G13d / IE02 checked reference array reads retained

The seven frozen-image `array_ref_rw` ratios were 0.9453, 0.9482,
0.9331, 0.9465, 0.9334, 0.9516 and 0.9458. Median 0.9458, 7/7
faster, with disjoint process-median ranges. G13c was 0.9886
against the same comparator. `array_ref_rw_host` also had seven
faster pairs and a 0.9472 median. All 45 guards passed with maximum
1.0115 (`string_eq_equal_length`). The Host callback, Native, string
calls and string constants ratios were 0.9756, 0.9796, 0.9672 and
1.0092. The slower Native-family observations stay in the report.

The ARM64 jump table sends `ArrayGetRef` to the existing checked
wrapper through `0x1007624d0`. `ArraySetRef` still lands in the
ordinary effect path at `0x1007629b8`. The 8328-byte effect function,
1128-byte shared array validator, and 536-byte `call_native` are
byte-for-byte identical to G13c. The main dispatch arms are
reordered, with the same 11,904-byte text size and 736-byte frame.
Samples still show `reject_host_storage` on writes and the fast
wrapper on reads. All 29 micro instruction vectors match G13c.

### Final macOS match against Lua 5.4.9

The final execution image was built from clean revision
`f7c6e74623bc9ce86becc76001c47e417672909b`, with SHA-256
`a33bba68ce6fca816e654bbb6ce284d2396c0377024d3f017c0cc9698462b0f5`.
The machine, toolchain, release profile and checksum requirements are
the same as for the freeze. A fresh seven-process run of each suite
used `--interpreter-only --runs 7`, adding `--source-forms` for the
forms and `--micro-ops --micro-counts` for the micros. All 45 workload
checksums passed in every process. Times are medians of process medians.
Each ratio and range are calculated from within-process Kagari/Lua
ratios. The frozen column is from the original three unpaired suites,
on the same Mac and Lua build.

The final standalone forms campaign observed both timing modes on
Native-heavy workloads. For example its process range is 8.188–10.443×
on `forms_byte_state` and 1.063–1.919× on `forms_native`. The final
image's seven alternating pairs for G13d remained within all 45 guards.
The frozen and final standalone columns summarize different process
sets. The alternating candidate/frozen pairs are the admission data.

#### Original

| Workload | Kagari µs | Lua µs | Kagari/Lua [process range] | Frozen Kagari/Lua |
| --- | ---: | ---: | ---: | ---: |
| `fibonacci` | 1022.959 | 353.167 | 2.900× [2.875, 2.923] | 3.012× |
| `entry` | 0.083 | 0.031 | 2.654× [2.617, 2.751] | 2.672× |
| `calls` | 414.000 | 226.125 | 1.833× [1.824, 1.836] | 1.860× |
| `branches` | 1294.416 | 816.958 | 1.576× [1.568, 1.606] | 1.590× |
| `arithmetic` | 532.292 | 387.500 | 1.376× [1.344, 1.389] | 1.369× |

#### Source forms

| Workload | Kagari µs | Lua µs | Kagari/Lua [process range] | Frozen Kagari/Lua |
| --- | ---: | ---: | ---: | ---: |
| `forms_byte_state` | 1153.292 | 111.208 | 10.358× [8.188, 10.443] | 8.482× |
| `forms_string_constants` | 458.000 | 67.667 | 6.753× [4.890, 6.808] | 4.915× |
| `forms_capture_cell` | 732.500 | 141.167 | 5.160× [3.917, 5.275] | 4.345× |
| `forms_string_calls` | 587.750 | 127.167 | 4.659× [3.700, 4.715] | 3.963× |
| `forms_interface` | 463.291 | 137.167 | 3.391× [2.563, 3.429] | 2.840× |
| `forms_concrete_generic` | 228.750 | 103.792 | 2.191× [2.170, 2.302] | 2.201× |
| `forms_field` | 196.041 | 91.583 | 2.141× [2.139, 2.141] | 2.489× |
| `forms_native` | 273.625 | 143.000 | 1.905× [1.063, 1.919] | 1.170× |
| `forms_host_callback` | 273.625 | 168.542 | 1.619× [0.898, 1.635] | 0.974× |
| `forms_helper` | 188.666 | 143.125 | 1.320× [1.305, 1.330] | 1.463× |
| `forms_direct` | 87.583 | 76.500 | 1.144× [1.144, 1.147] | 1.144× |

#### Micro-ops

| Workload | Kagari µs | Lua µs | Kagari/Lua [process range] | Frozen Kagari/Lua |
| --- | ---: | ---: | ---: | ---: |
| `result_chain` | 43985.250 | 2255.709 | 19.484× [19.340, 19.654] | 20.210× |
| `option_chain` | 15787.292 | 2160.791 | 7.320× [6.997, 7.380] | 7.736× |
| `closure_captured_cell` | 5753.083 | 1125.875 | 5.106× [5.082, 5.131] | 5.784× |
| `closure_stateless` | 4349.291 | 885.833 | 4.923× [4.871, 5.057] | 5.981× |
| `array_ref_rw_host` | 2586.667 | 528.500 | 4.893× [4.891, 4.916] | 5.153× |
| `closure_captured_read` | 4557.625 | 979.625 | 4.660× [4.631, 4.689] | 5.498× |
| `array_ref_rw` | 2379.500 | 527.959 | 4.502× [4.486, 4.536] | 4.710× |
| `interface_poly` | 4900.583 | 1389.709 | 3.557× [3.224, 3.577] | 3.729× |
| `enum_match` | 5563.500 | 1678.917 | 3.311× [3.278, 3.383] | 3.484× |
| `array_i32_rw` | 1962.125 | 604.583 | 3.241× [3.230, 3.324] | 3.749× |
| `struct_field_rw` | 2876.000 | 915.292 | 3.142× [2.688, 3.158] | 4.008× |
| `call_multi_arg_scalar` | 2851.875 | 908.917 | 3.140× [2.971, 3.153] | 3.204× |
| `switch_dispatch` | 3520.167 | 1174.208 | 2.998× [2.994, 3.003] | 3.010× |
| `struct_field_flat_rw` | 2369.833 | 855.500 | 2.771× [2.676, 3.167] | 3.854× |
| `alloc_struct_reuse_control` | 2952.334 | 1137.500 | 2.596× [2.586, 2.628] | 2.986× |
| `string_concat` | 8640.667 | 3429.250 | 2.523× [2.509, 2.551] | 4.611× |
| `call_multi_arg_ref` | 2688.791 | 1077.041 | 2.496× [2.458, 2.516] | 2.697× |
| `string_eq_equal_distinct` | 1329.250 | 622.750 | 2.137× [2.127, 2.326] | 2.131× |
| `call_one_arg_scalar` | 1591.916 | 749.959 | 2.123× [1.993, 2.149] | 2.220× |
| `float_f64_loop` | 853.667 | 405.625 | 2.106× [2.079, 2.110] | 2.106× |
| `call_one_arg_ref` | 2013.459 | 986.875 | 2.039× [2.033, 2.111] | 2.202× |
| `nested_loop` | 650.917 | 323.333 | 2.011× [1.998, 2.022] | 2.014× |
| `string_eq_equal_length` | 1134.541 | 569.875 | 1.993× [1.977, 2.088] | 1.973× |
| `string_eq_same_ref` | 1128.166 | 580.000 | 1.944× [1.939, 1.962] | 2.289× |
| `tail_recursion` | 26.458 | 14.166 | 1.854× [1.841, 1.894] | 3.070× |
| `string_eq_different_length` | 845.500 | 520.166 | 1.624× [1.617, 1.627] | 2.093× |
| `enum_construct_match` | 6928.375 | 6834.792 | 1.014× [1.006, 1.041] | 1.076× |
| `alloc_short_lived_enum` | 5247.958 | 5879.166 | 0.891× [0.870, 0.895] | 0.918× |
| `alloc_short_lived_struct` | 4031.917 | 5070.417 | 0.794× [0.792, 0.800] | 0.868× |

#### Remaining execution costs above 1.5×

There are 39 rows above 1.5×. The table assigns each to the observed
cost or to a specific retained execution path. The final image also
ran separate seven-second main-thread samples with `sample` at a 1 ms
interval during a warmed profiling window. These samples identify
executed paths. They are separate from the paired execution estimator.

| Rows | Retained work and evidence |
| --- | --- |
| `result_chain` | 2,900,173 events for 50,003 iterations, with 75,003 `MakeResultErr`, 25,001 `MakeErrResidual` and 25,001 `ForwardErrOrigin`. Reporting allocation captures owned frame/source information and publishes it in a weak-key trace map. Trace capture has 1,557/5,137 inclusive main-thread samples, with allocator, byte copying and trace-map work also prominent. Boxed results and the diagnostic contract both contribute. |
| `option_chain` | 2,450,155 events, including 175,010 `MakeEnum`, 225,012 variant tests and 175,011 ordinary calls. The boxed producer, intermediate propagation and consumer checks incur allocations, tag reads, payload movement and frame polls. `allocate_tail` accounts for 640/5,206 inclusive samples. |
| `forms_byte_state` | Eight checked numeric conversions, six generic binary operations and two sealed Native reads per 31-event iteration. The failed G5/G6 candidates isolated scalar kernels and conversion costs. The retained eight casts, Native admission and polls, and split watch-scope latch all remain. |
| `forms_string_constants`, `forms_string_calls`, `forms_native`, `forms_host_callback` | String constants perform 5,000 sealed length calls and u64-to-i32 conversions in 80,010 events. String calls add a reference-argument script round trip. The other two forms carry numeric arguments through Native or Host-callback admission. `call_native` accounts for 1,333/5,134 inclusive samples on string constants, including 848 in linked Native. Registry/execute glue and typed bank restoration remain. The mode ranges above qualify the timing on these forms. |
| `closure_stateless`, `closure_captured_read`, `closure_captured_cell`, `forms_capture_cell` | All repeatedly enter the same admitted callable. The fast switch still performs lookup, exact signature/lineage and capture-count checks, binding and entry poll. The captured-read fast path spends 26.14% inclusive in the common validator. The mutable cases additionally read/write a managed cell through its checked reference edge. |
| `interface_poly`, `forms_interface` | Current-image target selection, receiver extraction and null checking, erased receiver binding and ordinary frame reserve/entry remain. Same-view lookup samples were below 2%. Ordinary reserve and entry were 20.36% and 25.72% inclusive. The faster interface trial failed the assembly gate. |
| `array_ref_rw`, `array_ref_rw_host`, `array_i32_rw` | About ten Compact events per iteration. Masked addressing, checked bank and element bounds, carry/induction moves and a polling back edge remain after direct access admission. Host reference storage additionally validates retention on each write. Those checks used 8.92% inclusive in the Host trace versus 1.78% without the installed registry. |
| `struct_field_rw`, `struct_field_flat_rw`, `forms_field`, `alloc_struct_reuse_control` | Mutable fields retain checked receiver and payload access and ordered writes. The nested micro reads a reference receiver first. The scalar source form retains the arithmetic and fused tail. The reuse control allocates at setup and keeps a field write, a field read and one direct call per iteration. The remaining work is transport/checks and call or loop dispatch. |
| `enum_match` | 75,004 checked variant tests, 50,003 payload extractions, one ordinary call per iteration and several match branches, payload moves and polling transfers. The two boxed inputs are allocated in setup. Only the tag dispatch was bypassed. |
| `fibonacci`, `calls`, `call_one_arg_scalar`, `call_multi_arg_scalar`, `call_one_arg_ref`, `call_multi_arg_ref`, `forms_concrete_generic` | Ordinary calls retain staged argument windows, frame capacity checks, call/entry polls and return restoration. Fibonacci uses 21,891 ordinary calls in 218,912 events. Five-reference calls still move 250,015 outgoing refs and read one struct field per invocation. The concrete generic resolves to an ordinary scalar direct call for the already specialized body. |
| `tail_recursion` | The in-loop restart has eliminated repeated certificates/body lookup. Its checked decrement/add, parallel snapshot copy, entry/call polls and budget transfer still execute. Actual restart reuses the frame. The 11,016-event observer also counts the ordinary returns used during observation. |
| `switch_dispatch`, `branches`, `nested_loop`, `float_f64_loop` | Shared record dispatch, checked numerics and branch/poll shape dominate. Switch retains 43,752 lookups and 150,009 polling transfers. Branch remainder immediates are already selected. Both nested tails already use `ForLoopI32`. The float loop has two bank constant loads, two linked f64 operations and a fused tail per iteration, and its final sample is concentrated in `drive_from`. |
| `string_eq_same_ref`, `string_eq_different_length`, `string_eq_equal_length`, `string_eq_equal_distinct`, `string_concat` | Same-reference and unequal-length inputs resolve after validating their carriers. Equal-length distinct inputs still compare actual bytes with the cancellation checkpoint. The outer loop/argument moves and effect dispatch remain on all four rows. The join retains three display aliases, the traced parts array, a page-backed result, one payload copy, chunk polls and a Native length call. |
| `entry` | The 0.083 µs measured invocation includes the typed entry boundary, scratch/frame initialization, return and extraction. The report excludes artifact and engine setup. |

The matched table and attribution close the Mac G1–G13 queue. Final
local acceptance passed the repository structure checker, workspace
format check, workspace all-target Clippy with warnings denied, and
diff check. The per-step records above carry the scoped regression and
Miri results. Workspace tests and the full feature/backend/platform
matrices remain CI work.

## IP13 Compact dispatch and call protocol, Windows 2026-12-09

The first [IP13](interpreter-performance-plan.md#ip13--compact-dispatch-and-call-protocol)
checkpoint implements four items of the
[remediation checklist](interpreter-remediation-checklist.md), then removes what
an instruction-pointer profile attributed inside that shape. All candidates are
the baseline `be1b772cb` plus working-tree changes, in three shapes:

- **ie03a**: IE01 link-time instruction records, IE12 constant-remainder
  multiplier, IE04 cached admission and the first IE03 step, each as the
  checklist describes it.
- **r1**: the same with the call and return to a caller register switched inside
  the dispatch loop, scalar admission without capacity arithmetic, polls that
  leave no `Result` temporary on the ordinary path, and the `ForLoop` update
  inlined.
- **final**: r1 without a per-instruction hoist of both bank slices, and with
  the instruction record read by reference so that each opcode reads only its
  own lanes.

### Environment and method

Windows 10 build 19045, Intel Core i7-10700F (8 cores, 16 logical processors),
rustc 1.100.0 (`0ef1bc386`), x64 MSVC, workspace release profile, default
features and Cargo parallelism. Each executable is the release
`kagari-lua-benchmark` binary, started once per workload with
`--interpreter-only --workload=<name>` or `--source-forms`; a process takes the
harness's three warmups and eleven samples. Seven rounds ran with every
executable once per workload and round, in a rotating order, without affinity
pinning, while the machine was otherwise idle and no build or sampler ran.
Compilation, verification, preparation and linking are outside the timed
window and each workload is warmed, so the cache state is the harness's steady
state. Checksums agreed for every workload and executable.

"min" is the smallest sample over all processes of an executable and "med" the
median of the per-process medians; a ratio divides the baseline's corresponding
figure. This is an in-process comparison of several executables, not the paired
driver of [the benchmark procedure](../benchmarks/README.md).
Two binaries with identical runtime code (r1 and a rebuild) agreed within 1% in
the minima and 3% in the medians of all fifteen workloads: that is the noise
floor. A rebuild of the final sources, after two readability edits to the
effect and numeric handlers, agreed with the measured final shape within 1% of
the minima in two further comparisons. Lua figures are the checklist's
measurement on the same box and were not rerun.

### Result

Microseconds for the baseline, ratios for the candidates.

| Workload | Baseline min / med | ie03a min | Final min | Final med |
| --- | ---: | ---: | ---: | ---: |
| arithmetic | 863.3 / 869.0 | 0.84 | 0.49 | 0.49 |
| branches | 1681.0 / 1699.0 | 0.83 | 0.56 | 0.57 |
| calls | 1079.9 / 1090.3 | 0.90 | 0.43 | 0.43 |
| fibonacci | 2329.3 / 2377.6 | 0.94 | 0.46 | 0.46 |
| forms_byte_state | 1492.6 / 1511.5 | 0.90 | 0.92 | 0.92 |
| forms_capture_cell | 971.1 / 976.0 | 0.89 | 0.75 | 0.75 |
| forms_concrete_generic | 536.7 / 540.9 | 0.92 | 0.43 | 0.43 |
| forms_direct | 132.2 / 134.3 | 0.83 | 0.48 | 0.48 |
| forms_field | 360.6 / 364.0 | 0.90 | 0.76 | 0.76 |
| forms_helper | 529.9 / 537.4 | 0.92 | 0.43 | 0.42 |
| forms_host_callback | 307.5 / 310.5 | 0.94 | 0.82 | 0.83 |
| forms_interface | 702.7 / 707.6 | 0.88 | 0.66 | 0.66 |
| forms_native | 307.8 / 310.9 | 0.94 | 0.81 | 0.82 |
| forms_string_calls | 978.3 / 989.1 | 0.87 | 0.61 | 0.62 |
| forms_string_constants | 515.9 / 525.7 | 0.87 | 0.77 | 0.78 |

Per unit, the final shape takes 8.5 ns per `arithmetic` iteration of three
instructions, 46.4 ns per `calls` iteration of ten and 49.3 ns per
`fibonacci` call, which averages ten instructions over its call tree. Against
Lua on this box (`arithmetic` 17.90, `calls` 45.92, `fibonacci` 21.10 ns), that
is 0.48, 1.01 and 2.34 times Lua time; the baseline took 0.97, 2.42 and 5.09.

`forms_byte_state` is the one workload where the final shape is not faster than
ie03a: 0.92 against 0.90 in both of its comparisons, a 2% difference at twice
the noise floor, while every other workload improved by 10% or more. Its 33
instructions include fourteen `NumericBinary` and `NumericConvert` operations
and two Native calls; the cause of the difference was not attributed.

### Why the first implementation fell short

ie03a reached 0.90 and 0.94 where the checklist's model promised 0.28 and 0.19
for the structural steps. Two probes were rejected before profiling: forced
inlining of the handoff helpers gained 3-10%, and hoisting both bank slices out
of the dispatch loop made every workload 7-12% slower.

The profile came from a user-mode sampler. The benchmark process's threads were
suspended about 5,500 times per second and their instruction pointers resolved
through the public PDB symbols with DbgHelp; `dumpbin /disasm` annotated the
hot ranges. WPR needs an administrator prompt on this box. Public symbols name
functions but not code inlined into them, and code after the last symbol is
attributed to it. Skid moves a sample a few instructions past the one that was
running, so a heavily sampled line is read as the stall of the chain before it.
A disposable target ran one workload for twelve seconds and printed its
execution count, which served as a quick proxy between shapes
(`fibonacci`: 8,526 per twelve seconds before the last change, 9,926 after,
under sampling).

Findings on the r1 shape, about 63 ns per `fibonacci` call:

- **Recursive drop glue.** `Fault::DtoMember` owns a boxed `Fault`, so
  `drop_glue<Fault>` is recursive and LLVM never inlines it
  (`-pass-remarks-missed=inline`: "should never be inlined (cost=never):
  recursive"). Every `?` on a `Result<_, Fault>` that the ordinary path
  discarded was a real call: 5% of the samples. Hot checkpoints now test
  `poll_pending()` first and build no `Result` until the slow path runs.
- **Vectorized array comparison.** `Scratch::reserve` compared two
  `[usize; 4]` capacities with `==`, which became `movdqu` and `pcmpeqb` over
  slots that a `push` had just written: 10.7% of the samples in
  store-forwarding stalls. The comparison is item by item.
- **Struct passing.** `Execution::call` and `ReservedCall::enter` moved
  `CallHandoff`, `ScriptCall` and `ReservedCall` through the stack in `movups`
  pairs, 13.1% of the samples together. A direct call and a return to a caller
  register now switch frames in the loop's locals.
- **The loop head.** About 25 machine instructions before any opcode arm:
  seven record loads with a sign extension in front of every arm, and the bank
  pointer chain `self`, `scratch`, `scalars.ptr` and `scalars.len` reloaded in
  each arm. Removing the bank hoist restored four workloads that r1 had
  regressed (`field`, `string_constants`, `native`, `host_callback` from about
  0.95 to about 0.85) and reading the record by reference removed a further
  14-17% on six workloads, 6-10% on eight and 3% on `forms_capture_cell`.

Intermediate shapes, ratios of minima for `fibonacci`, `calls`, `arithmetic`
and `branches`: ie03a 0.94, 0.90, 0.84, 0.83; r1 0.59, 0.56, 0.73, 0.81;
without the bank hoist 0.54, 0.50, 0.59, 0.65; final 0.46, 0.43, 0.49, 0.56.

Also tried and not kept: skipping the callee's entry `Poll` from the call fast
path measured below 1% and reaches into the area of decision D2; `Vec::resize`
for the scalar zero-fill measured slower than element pushes, which stay.

### What remains on this path

On the final shape the loop head takes about 29% of the in-image
`fibonacci` samples and the one indirect jump at its end 11%. The cursor chain
is serial: `pc` grows by the record's loaded `len`, so each instruction waits
one L1 load before the next record is known. A frame PC that addressed dense
records would reduce that to an add and needs a mapping for every word-PC
consumer. Per call, the protocol still publishes the frame PC three times (call
site, entry `Poll`, return), polls three times, and pushes six zeroed scalars
when a call reaches a new depth. `fibonacci` executes ten instructions per call
where a register-machine body needs 4.5, and the entry `Poll` is one of them;
both are compiler or decision work outside this checkpoint.

### Limits

No hardware counters, call stacks or WPR trace were collected. The comparison
is unpinned and in-process, uses three executables and reports minima next to
medians. No allocation or retained-memory diagnostics were built for this
checkpoint. Full-workspace tests and CI were not run; the selected local
commands are in the [ledger](interpreter-performance-plan.md#ip13--first-checkpoint-2026-12-09).
The comparison binaries and the sampler were disposable and are not tracked;
the paired driver is the repository procedure for a two-image comparison.

## IP13 follow-up: matched interpreter roofline, Windows 2026-12-09

Base: `314e36a43` (Runtime `7bc90dfa0`), i9-12900K / Windows 11 26300, Rust
1.100.0 MSVC, workspace Release, PUC Lua 5.4.9, JIT off. Prior [matched
ratios](https://github.com/kagari-lang/kagari/blob/fd84fac13/benchmarks/lua-comparison/README.md#post-ip13-micro-op-baseline) rank
work; new frozen executable/report pairs are the acceptance inputs. This is
not a continuation of the earlier i7/Lua denominator. Whole-process memory,
linked metadata bytes and managed tail accesses are distinct measurements.

### Structural and sampled diagnosis before optimization

`Current` and `target` count logical instructions in the recurring path, not
machine instructions. Targets are explicit guarded instruction schedules where
one could be constructed, not proof that all copies or stops are dispensable.
`?` means no smaller sound schedule was established. Fusing or redirecting
an operation must retain left-to-right commits, exact failure/source origins,
all existing polls, named-current / generated-retained selection, and required
watch/breakpoint stops. Costs below exclude one-time setup and exit where
noted; the standalone checksums and complete dynamic totals are in the matched
suite. Samples are main-thread RIPs, not inclusive CPU cost. `Static` means a
structural diagnosis only, not a sample from that particular workload.

| Workload (Kagari/Lua) | Current → guarded target | Mandatory work or observed evidence | Owner / next investigation |
| --- | ---: | --- | --- |
| `result_chain` (17.21×) | 47 Ok / 72 Err → 41 / 64 | Three success boxes; residual has four, trace capture/transfer and four named calls. Samples include Windows heap routines; no exclusive trace share. | IE08 and CFG; separate origin and boxing costs |
| `option_chain` (5.66×) | 47 Some / 52 None → 41 / 48 | Three success/four residual boxes; three/four calls. Keep existing polls and payload checks. Static. | IE08 and CFG, boxing later |
| `closure_captured_cell` (4.33×) | 16 → 9 | Capture edge read plus one managed scalar read/write; sampled dispatch jump, not 50,003 allocations. | IE08, IE14 and checked IE02; defer D4 |
| `string_concat` (4.31×) | 25 → 17 | Three display conversions, parts array and joined string still allocated; two byte-copy passes, 72/92 B per pass, existing chunk polls retained. Heap RIPs sampled. | IE08/IE14 then string construction |
| `closure_stateless` (4.14×) | 12 → 6 | Stage argument, call, entry poll, add, return, loop tail; same admitted closure. Static. | IE08/IE14; then protocol |
| `closure_captured_read` (3.84×) | 12 → 6 | Same dispatch count; one scalar capture bound at every admission. Static. | IE08/IE14; then protocol |
| `array_ref_rw_host` (3.79×) | 13 → 5 + stops | One ref load/store; same instruction histogram as no-registry row, +3.95 ns/swap from full paired contrast. Host checks still required. | IE08/IE14; do not move writes through Host check |
| `array_ref_rw` (3.48×) | 13 → 5 + stops | Mask, get, set, carry move, tail; one ref payload read and write. Static. | IE08/IE14, then checked IE02 read |
| `interface_poly` (3.43×) | 19 → 10 | Three rotating receiver identities; one receiver/field read per call. Keep current method selection. Static. | IE08/IE14 before IE17 |
| `array_i32_rw` (3.06×) | 11 → 5 + stops | Mask, get, add, set, tail; one scalar payload read and write. Dispatch jump sampled. | IE08/IE14 and checked IE02 |
| `call_multi_arg_ref` (3.02×) | 17 → 11 | Five ref stages, one field payload read, outgoing refs cleared. Static; compare one-arg control. | IE08; then ref-window protocol |
| `enum_match` (2.80×) | 27 scalar / 28 ref → ? | One scalar or two ref/field payload reads; two/four tag checks including projection. Static. | IE08/CFG then checked IE02 |
| `struct_field_rw` (2.77×) | 15 → 7 + stops | One ref + two scalar field reads, two writes. First write commits before the checked add. Static. | IE08/IE14 and checked IE02 |
| `tail_recursion` (2.54×) | 10 reused → 9; 7 with exact zero branch | Two checked updates, two staged arguments copied into formal homes, call/entry polls. Static. | IE08/IE09, keep reuse selection |
| `switch_dispatch` (2.43×) | 18.88 → 9 with present mask | Mixed table/chain; 43,752 searches and 150,009 polling transfers. Target retains two match-internal polls and a tail poll. Static. | IE08/IE09, table coverage, scope-aware IE14 |
| `struct_field_flat_rw` (2.40×) | 13 → 6 + stops | Two scalar field reads/writes each and one checked add plus tail. Static. | IE08/IE14 and checked IE02 |
| `alloc_struct_reuse_control` (2.36×) | 15 → 8 + stops | No loop allocation; one store, one read, one direct call with staged ref. Static. | IE08/IE14 and checked IE02 |
| `string_eq_same_ref` (2.22×) | 9 → 4 + stops | Keep both input validations and chunk rules. Static. | IE08 then string comparator |
| `float_f64_loop` (2.09×) | 5 → 3 with invariant constants | 2 pool reads + 6 scalar reads / 5 writes now, at least 6R/3W in the three-record model; numeric decoder load chain sampled. | IE10 first experiment; IE09 separate |
| `call_one_arg_ref` (2.06×) | 9 → 7 | One ref stage and one field read. Static. | IE08 and checked IE02 |
| `string_eq_different_length` (1.98×) | 7 → 4 + stops | Current comparator reads inputs; length does not shortcut before both validations. Static. | IE08 then comparator |
| `call_multi_arg_scalar` (1.94×) | 15 → 10 | Five exact lanes even though only last used; 5 payload writes remain for staging. Direct producer needs admitted form. Static. | IE08/IE09, no unchecked window writes |
| `nested_loop` (1.81×) | 57 → 54 per row | Both tails already fuse; 16 × (two checked adds + tail), nine current row instructions. Static. | IE08/IE09 row setup, not IE14 |
| `string_eq_equal_distinct` (1.57×) | 9 → 4 + stops | Equal content in two different objects, one-time slice excluded from recurring contrast. Static. | IE08, no identity shortcut claim |
| `call_one_arg_scalar` (1.48×) | 7 → 6 | One literal + stage; same return and polls. Static. | IE08/IE09 |
| `string_eq_equal_length` (1.47×) | 7 → 4 + stops | Late mismatch; 2 ref reads and content comparison remain. Static. | IE08 then comparator |
| Original `entry` (2.27×) | ? | Empty-body control prices embedding admission and return; not a loop. | Host/entry boundary, guard only this checkpoint |
| Original `fibonacci` (2.49×) | 13 internal/7 leaf → 10/3 with staging; 8/3 with typed out producer | 218,912 observed including wrapper; dispatch jump sampled, entry `Poll` retained. | IE08/IE09; no IE05/06 |
| Original `calls` (1.51×) | 10 → 9 with typed out producer | 100,011 observed; one stage, not two; `RemI32Imm` already reduced and tail already fused. | IE08; no IE09 credit for remainder |
| Original `branches` (1.42×) | 11.66 average → ? | 349,934 observed; three remainders/iteration and dispatch jump sampled. | IE08/IE09; inspect branch destinations |
| Forms `byte_state` (6.14×) | 33 → ? | 165,015 observed; 8 converts, 6 generic binaries, 2 Native reads per iteration; scope mismatch reproduced in disposable lowering probe. | IE08–IE11/IE14; IE13 gated |
| Forms `capture_cell` (3.51×) | 13 → ? | 65,016 observed; two scalar Cell reads and one write per iteration, separate from closure admission. | Checked IE02 and IE08 |
| Forms `string_constants` (3.27×) | 16 → ? | 80,010 observed; 5,000 `CallNative` length calls and 5,000 conversions; branch and loop work included. | IE08/IE14; IE13 gated |
| Forms `string_calls` (2.88×) | 22 → ? | 110,010 observed; adds reference identity call to length path; keep returned-edge rooting. | IE08, ref call protocol |
| Forms `interface` (2.53×) | 11 → ? | 55,014 observed; receiver lookup and frame admission, no proven independent cost share. | IE08 then IE17 |
| Forms `field` (1.70×) | 9 → ? | 45,014 observed; two reads and one write in the hot path. | Checked IE02; IE08 |
| Forms `native` (1.63×) | 5 → ? | 25,012 observed; installed adapter executes Rust arithmetic, unlike the Lua route. | Adapter diagnostic; retain as guard |
| Forms `concrete_generic` (1.52×) | 11 → ? | 55,012 observed; already concrete, no per-iteration generic inference. | IE08 staging; no new generic mechanism |
| Forms `helper` (1.41×) | 10 → 9 with typed out producer | 50,012 observed; same scalar staging pattern as `calls`. | IE08 |

For original/forms the observed counts come from the benchmark's `--profile`
route. For micros `kg inspect` and opcode histograms are from the same checked
artifacts. For address correlation, profile the selected micro case with the
matching Release PDB, for example:

```text
uv run python scripts/bench.py profile micro --only float_f64_loop --executable target/release/kagari-bench.exe --pdb target/release/kagari_bench.pdb
```

Rebase main-image RIPs by the sampled module
base and `llvm-objdump -p` image base, then run `llvm-objdump -d` on that PE. DbgHelp
could not prove many ranges in the selected processes, so bucket percentages
from unresolved public symbols are not used. In the sampled executable, exact
RVA `0xc6933e/41` is the dispatch table add/indirect jump and recurs across the
array, Cell, call and Fibonacci runs. In `float_f64_loop`, 1,359 of 4,178 RIPs
map to RVA `0xc695a9..0xc69650`, around the second prepared record fetch, numeric
descriptor fetch/decode and selection. This is an address-range observation,
not a cycle price or evidence for dropping operand validation.

`cargo rustc --release --locked -p kagari-runtime --lib --
-C llvm-args=-pass-remarks-missed=inline` reports recursive `Fault` drop glue
and out-of-line field/handoff work. `DtoMember` is already boxed; recursion
also reaches `Fault` through `ExecutionError` in Native callbacks and tasks.
Wrapping individual payloads in another box would not break that graph.
The current ordinary `poll_pending()` arm avoids constructing that `Result`
entirely. A global error-box redesign has no measured success-path target yet.

**Float calibration and first lever.** An isolated, bounds-checked three-record
register loop (`Mul`, `Add`, checked advance/commit/branch) measured **3.86 ns**
median and **3.53 ns** minimum per iteration; a direct Rust loop was **1.48 /
1.44 ns**. Seven batches of 64 × 50,003 iterations, opt-level 3 MSVC, black-boxed
records/inputs and final checksum, separate multiply and add, cancellation and
empty-heap threshold checks on taken edges. This is a local lower-envelope
reference for the empty-heap, no-event workload only. It does not model frame
admission, collection, debugger observations, image lease selection or word-PC
publication and is not an attainable contract-wide bound. Other rows do not
have newly measured isolated timing floors yet.

Before editing: test **only** link-selected `f64` add/mul on the existing wire
`NumericBinary` descriptor. Primary `float_f64_loop` ≤0.90 of the frozen median
with at least 6/7 pairs faster and no worse minimum; other original, source form
and micro execution rows ≤1.05 median regression guard. Keep the verified F64
lane contract; every carrier bit pattern is valid, and the same floating kernel
runs without reassociation. All typed ingress, checks for every other type,
polls, observers, word PCs, reload selection and prepared record/wire widths
stay intact. Measure `program_link` and separate whole-process working set.

### IE10 experiment 1 — link-selected f64 add and multiply (retained)

Only the exact verified F64/F64 add/multiply descriptor is relocated to a
private prepared tag. Link owns the tag; `drive_from` consumes it from the
same immutable record and CodeLease. Function word count bounds all regular
site indices away from the tags. Reload constructs new records; old frames
cannot combine a tag with a successor's operands. Both cases use the same
shared floating evaluator and checked slots. Wire, NumericBinary observer
opcode, mathematical order, managed roots and poll locations are unchanged.
The matching candidate PE emits separate `addsd` and `mulsd` arms with two
checked input loads and one checked destination store. RIP samples reached
both stores, not the old numeric descriptor extraction for those sites.

Seven alternating process pairs per suite, one separately frozen baseline
executable and report per suite, same harness and inputs; three warmups and
eleven measurements per process. The current equivalents are:

```text
uv run python scripts/bench.py freeze --name ie10-original
uv run python scripts/bench.py freeze --name ie10-forms --group forms
uv run python scripts/bench.py freeze --name ie10-micro --suite micro
uv run python scripts/bench.py run matched --baseline ie10-original --runs 7
uv run python scripts/bench.py run matched --group forms --baseline ie10-forms --runs 7
uv run python scripts/bench.py run micro --baseline ie10-micro --runs 7
uv run python scripts/bench.py gates <micro-results.json> --target float_f64_loop=0.90
```

Freeze before the change and run the pairs afterward. All 45 rows clear the
predeclared gates. The target improves **28.2%** (7/7; 0.710–0.728 pair range);
its absolute minimum improves 23.8%. Candidate/Lua on that round is 1.53×.
Do not credit unrelated guard timing changes to this mechanism.

Execution below in µs per entry (`entry` sampled in 1,000-call batches,
divided by 1,000). Medians are medians of process medians; minima are the
minimum sample. The last column is the median of per-pair process-median
ratios and its range.

| Suite / workload | Baseline → candidate median | Baseline → candidate min | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| Micro `alloc_short_lived_enum` | 4366.7 → 4276.9 | 4178.8 → 4134.0 | 0.979 [0.924, 1.022] |
| Micro `alloc_short_lived_struct` | 3733.9 → 3669.6 | 3557.0 → 3528.9 | 0.981 [0.948, 1.020] |
| Micro `alloc_struct_reuse_control` | 2851.0 → 2866.5 | 2755.4 → 2783.6 | 1.001 [0.982, 1.120] |
| Micro `array_i32_rw` | 1772.3 → 1728.8 | 1695.4 → 1683.3 | 0.973 [0.928, 0.985] |
| Micro `array_ref_rw` | 2098.3 → 2061.9 | 2004.8 → 1988.4 | 0.972 [0.952, 1.028] |
| Micro `array_ref_rw_host` | 2287.7 → 2227.7 | 2216.5 → 2144.1 | 0.971 [0.967, 1.001] |
| Micro `call_multi_arg_ref` | 3623.1 → 3462.9 | 3083.9 → 3059.9 | 0.946 [0.909, 0.983] |
| Micro `call_multi_arg_scalar` | 2122.8 → 2152.3 | 2044.1 → 2110.7 | 1.014 [1.001, 1.031] |
| Micro `call_one_arg_ref` | 1988.2 → 2000.8 | 1926.3 → 1943.1 | 1.006 [0.998, 1.025] |
| Micro `call_one_arg_scalar` | 1225.8 → 1254.1 | 1201.2 → 1201.7 | 1.026 [0.999, 1.039] |
| Micro `closure_captured_cell` | 4800.8 → 4788.7 | 4582.9 → 4585.7 | 0.998 [0.962, 1.058] |
| Micro `closure_captured_read` | 3764.4 → 3755.7 | 3664.1 → 3618.8 | 0.995 [0.985, 1.098] |
| Micro `closure_stateless` | 3572.8 → 3609.2 | 3494.5 → 3466.3 | 1.011 [0.986, 1.044] |
| Micro `enum_construct_match` | 5928.8 → 5749.9 | 5624.4 → 5478.2 | 0.985 [0.939, 1.009] |
| Micro `enum_match` | 4427.2 → 4453.5 | 4294.9 → 4251.2 | 1.004 [0.977, 1.042] |
| **Micro `float_f64_loop`** | **868.6 → 622.0** | **806.9 → 614.5** | **0.718 [0.710, 0.728]** |
| Micro `interface_poly` | 4438.2 → 4495.4 | 4297.2 → 4320.0 | 1.006 [0.828, 1.021] |
| Micro `nested_loop` | 485.4 → 482.6 | 478.4 → 472.5 | 0.995 [0.980, 1.009] |
| Micro `option_chain` | 13127.5 → 13166.4 | 12566.8 → 12334.6 | 0.995 [0.979, 1.047] |
| Micro `result_chain` | 42777.5 → 42161.5 | 41074.4 → 40006.4 | 0.986 [0.969, 1.035] |
| Micro `string_concat` | 14825.8 → 14805.9 | 14355.6 → 13928.4 | 0.996 [0.966, 1.016] |
| Micro `string_eq_different_length` | 1244.8 → 1218.8 | 1213.9 → 1174.2 | 0.976 [0.972, 0.991] |
| Micro `string_eq_equal_distinct` | 1506.5 → 1466.7 | 1449.3 → 1408.0 | 0.975 [0.954, 0.991] |
| Micro `string_eq_equal_length` | 1309.2 → 1273.4 | 1259.7 → 1228.5 | 0.976 [0.964, 1.030] |
| Micro `string_eq_same_ref` | 1509.5 → 1467.4 | 1460.2 → 1417.7 | 0.974 [0.964, 1.040] |
| Micro `struct_field_flat_rw` | 2236.7 → 2174.4 | 2176.5 → 2105.6 | 0.970 [0.947, 0.981] |
| Micro `struct_field_rw` | 2793.2 → 2662.4 | 2696.5 → 2574.7 | 0.957 [0.835, 0.991] |
| Micro `switch_dispatch` | 2525.0 → 2542.4 | 2467.2 → 2481.4 | 1.005 [0.989, 1.027] |
| Micro `tail_recursion` | 35.8 → 35.8 | 35.7 → 35.5 | 1.000 [0.997, 1.000] |
| Original `arithmetic` | 389.4 → 387.4 | 381.3 → 382.6 | 0.998 [0.989, 1.008] |
| Original `branches` | 953.3 → 950.7 | 942.3 → 931.6 | 0.992 [0.982, 1.020] |
| Original `calls` | 330.2 → 329.6 | 320.6 → 317.8 | 1.002 [0.937, 1.079] |
| Original `entry` | 0.084 → 0.086 | 0.084 → 0.083 | 1.017 [0.966, 1.066] |
| Original `fibonacci` | 727.0 → 731.9 | 708.7 → 710.6 | 1.007 [0.982, 1.092] |
| Forms `byte_state` | 804.8 → 806.4 | 772.7 → 770.5 | 1.019 [0.976, 1.034] |
| Forms `capture_cell` | 453.7 → 460.6 | 435.8 → 442.3 | 1.007 [0.985, 1.063] |
| Forms `concrete_generic` | 169.4 → 174.1 | 163.3 → 166.6 | 1.025 [0.958, 1.055] |
| Forms `direct` | 63.7 → 64.4 | 63.1 → 64.1 | 1.011 [1.006, 1.024] |
| Forms `field` | 175.4 → 167.9 | 165.2 → 161.7 | 0.952 [0.945, 1.013] |
| Forms `helper` | 160.0 → 161.8 | 156.3 → 155.0 | 1.012 [0.950, 1.018] |
| Forms `host_callback` | 183.9 → 184.6 | 180.4 → 180.7 | 1.005 [0.943, 1.018] |
| Forms `interface` | 302.1 → 302.6 | 292.5 → 289.3 | 1.001 [0.975, 1.051] |
| Forms `native` | 185.0 → 184.4 | 181.1 → 180.7 | 0.983 [0.968, 1.009] |
| Forms `string_calls` | 399.6 → 402.5 | 380.8 → 382.3 | 0.998 [0.968, 1.037] |
| Forms `string_constants` | 270.3 → 268.9 | 257.5 → 256.5 | 0.997 [0.977, 1.024] |

`program_link` medians over each suite's link rows were 4.184 → 4.160 ms
(micro), 4.029 → 4.102 ms (original), and 4.307 → 4.159 ms (forms). These
aggregate diagnostics are not an improvement claim. In a separate seven-pair
run of the frozen micro executables with `--micro-ops --check`, polling Windows
`GetProcessMemoryInfo` every nominal 15 ms gave median process peak working set
51,666,944 → 51,785,728 bytes (49.27 → 49.39 MiB, +116 KiB). Includes setup, both
engines and code pages; neither a managed heap delta nor a precise late-exit
peak. The optimization changes no record size and omits a numeric table entry
for each specialized site.

### IE09 experiment 2 — absorb adjacent literal move (rejected)

Starting from the retained F64 change, the compiler recognized a sole-use
adjacent `Move` of a verifier-proven dominating exact i32 literal into the
existing immediate arithmetic form. It retained the dominating producer,
original subtraction origin and `n` watch home and declined different watch
scopes. No width, frame window, verifier or debugger contract changed. A
compiler test exercised the positive and watch-scope rejection paths; all 52
focused Compact emitter tests passed on the prototype.

For `fib(20)`, `MoveScalar; SubI32` became `SubI32Imm 2` at the same source
subtraction. Executed instructions fell **218,912 → 207,967** (one saved per
internal invocation, −5.0%). The IP13 dispatch/jump evidence led to testing
this emitter change, not altering the interpreter. The predeclared retention
gate was ≤0.970 median paired time and at least six faster pairs with no worse
minimum. In seven original-suite pairs, Fibonacci was faster 7/7, but median
ratio **0.981 [0.964, 0.995]** missed the effect-size gate. All checksums passed.
The implementation and its dedicated prototype fixtures were withdrawn.

| Original workload | Baseline → candidate median µs | Baseline → candidate minimum µs | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| `entry` | 0.0854 → 0.0844 | 0.0844 → 0.0835 | 0.986 [0.975, 1.007] |
| `arithmetic` | 386.2 → 386.5 | 382.7 → 382.8 | 1.003 [0.994, 1.018] |
| `branches` | 947.3 → 940.7 | 925.4 → 924.9 | 0.995 [0.964, 0.998] |
| `calls` | 325.6 → 330.8 | 317.7 → 317.7 | 1.015 [0.993, 1.519] |
| `fibonacci` | 730.8 → 716.9 | 712.5 → 691.9 | 0.981 [0.964, 0.995] |

`program_link` medians over original-suite link rows: 4.059 → 4.160 ms;
not a causal change claim. The candidate failed its primary gate, so the
remaining micro/form guards and separate RSS diagnostics were not run for it.
Do not repeat this narrow experiment unchanged. A subsequent literal change
should address ownership of both compare and arithmetic uses, not retain a
separate reachability pass for this one copy shape. No new per-case timing
floors from this experiment are implied by its instruction-count gain.

### IE02 experiment 3 — checked scalar Cell dispatch (rejected)

`kg inspect` shows one `ReadCellScalar` and one `WriteCellScalar` in the
16-record `closure_captured_cell` steady-state path (4.33× Lua in the matched
IP13 matrix); the immutable and stateless controls take 12 records with no
Cell accesses. Forms `capture_cell` takes 13 records (65,016 total with
setup/exit), reading twice and writing once per iteration (3.51× Lua). With
current typed banks and independently observable instructions, the Cell slice
alone needs two and three dispatch records respectively, with 4 reads/2 writes
and 6 reads/3 writes of logical operand, payload and destination words before
counting heap metadata. The previously sketched nine-record whole micro loop
also requires separate codegen work. No isolated Cell timing floor was
measured; subtracting the closure controls would mix different bytecode,
arithmetic, and closure admission behavior.

Rebased RIPs against the exact sampled Release PE (image base `0x140000000`):
`0xc69a37/3a` is the dispatch table add/jump (713/4,234 micro Cell samples,
660/4,233 immutable-control samples, 470/4,227 forms Cell samples). The
`0xbeb9b0..0xbeba01` checked scalar heap store has 54 and 53 RIPs in the Cell
runs and none in the immutable control. That range contains null/layout/index
checks as well as the payload store; it is not an estimate of removable cost.
LLVM remarks confirm the `dispatch_effect` noinline boundary and a missed
inline of `GcHeap::set_scalar` inside it. The additional source-level `cell`
match is already inlined into `dispatch_effect`, not another machine call.

**Predeclared gate:** move only the two scalar access arms to the prepared
record dispatch, preserving checked banks and heap checks. Verification
establishes an exact Cell lane; the live frame roots it and the access neither
collects nor reenters after fetching operands. On the fault branch publish the
same word PC before reporting `GcError`. Reference writes, allocation, observer
order, parks, polls and leases are unchanged. Use the frozen post-IE10
executables: median of paired ratios ≤0.93 for micro Cell and ≤0.95 for forms
Cell, at least 6/7 faster pairs and no worse minimum for each. All 45 execution
rows (including both primaries) must stay within 1.05. Record link and separate
process memory only if the primary gate passes.

**Outcome:** both primaries passed, but `array_ref_rw_host` regressed in all
seven pairs (median 1.092; range 1.061–1.116). The other 44 rows passed the
execution bound. The prototype was withdrawn, without changing the guard or
retrying until it passed. The script-only reference-array control was flat
(1.001); neither `ArraySetRef` nor its Host retention path was changed in
source. This is a measured collateral regression, not yet a causal attribution
to instruction alignment, register pressure, or a specific Host check.

Exact forms candidate PE: opcode-table entries for `ReadCellScalar` and
`WriteCellScalar` split from the common effect entry to RVAs `0xc6a281` and
`0xc6a12b`. Rebased samples reach both arms, including the read layout check
at `0xc6a2b4` and the write's inlined layout dispatch at `0xc6a191`. Bank and
heap checks are still present, and `ArraySetRef` still enters the effect route.
The forms Cell run matches the baseline's entire dynamic histogram (10,000
reads, 5,000 writes, 65,016 total); a full candidate micro histogram sweep was
not collected. This isolates a real Cell dispatch saving without evidence of
any change to closure admission or Compact instruction count.

Seven alternating baseline/candidate processes per suite, using the same
post-IE10 frozen binaries as IE09 and the commands above with `--runs 7
--interpreter-only`; select `run micro`, `run matched --group forms`, or `run matched`.
Each suite built its own candidate from the same source, so its measured
binary is not assumed byte-identical to the others. All checksums passed in
all 42 timing processes. Times below are medians of process medians, and the
minimum of process medians (not a single fastest inner sample). Ratios are
paired candidate/base medians and ranges. Bold rows are primaries or failures.

| Suite / workload | Median µs, base → trial | Minimum µs, base → trial | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| Micro `alloc_short_lived_enum` | 4276.7 → 4350.4 | 4184.3 → 4253.4 | 1.021 [0.989, 1.040] |
| Micro `alloc_short_lived_struct` | 3645.2 → 3699.9 | 3586.3 → 3605.0 | 1.013 [0.976, 1.050] |
| Micro `alloc_struct_reuse_control` | 2840.1 → 2898.6 | 2806.9 → 2802.8 | 1.026 [0.987, 1.049] |
| Micro `array_i32_rw` | 1736.4 → 1703.3 | 1701.8 → 1698.8 | 0.991 [0.976, 1.031] |
| Micro `array_ref_rw` | 2027.2 → 2025.8 | 1994.1 → 1997.0 | 1.001 [0.981, 1.026] |
| **Micro `array_ref_rw_host`** | 2204.0 → 2413.5 | 2190.6 → 2400.7 | **1.092 [1.061, 1.116]** |
| Micro `call_multi_arg_ref` | 3415.4 → 3119.8 | 3261.4 → 3068.2 | 0.912 [0.878, 0.959] |
| Micro `call_multi_arg_scalar` | 2139.2 → 2163.2 | 2119.8 → 2154.3 | 1.014 [0.980, 1.027] |
| Micro `call_one_arg_ref` | 1994.0 → 2010.9 | 1978.6 → 1980.8 | 1.011 [0.967, 1.033] |
| Micro `call_one_arg_scalar` | 1250.7 → 1264.3 | 1204.9 → 1252.7 | 1.015 [0.976, 1.068] |
| **Micro `closure_captured_cell`** | 4781.4 → 4398.6 | 4687.3 → 4350.0 | **0.926 [0.869, 0.948]** |
| Micro `closure_captured_read` | 3772.6 → 3808.9 | 3697.1 → 3749.2 | 1.019 [0.988, 1.030] |
| Micro `closure_stateless` | 3673.5 → 3643.7 | 3619.2 → 3589.3 | 0.995 [0.977, 1.018] |
| Micro `enum_construct_match` | 5606.7 → 5728.5 | 5547.6 → 5651.8 | 1.023 [0.829, 1.035] |
| Micro `enum_match` | 4404.0 → 4584.0 | 4367.9 → 4409.5 | 1.040 [1.010, 1.072] |
| Micro `float_f64_loop` | 618.7 → 621.0 | 616.7 → 617.5 | 1.005 [0.990, 1.015] |
| Micro `interface_poly` | 4479.4 → 4501.7 | 4446.0 → 4443.4 | 1.001 [0.992, 1.007] |
| Micro `nested_loop` | 484.3 → 483.1 | 480.1 → 477.6 | 0.996 [0.983, 1.017] |
| Micro `option_chain` | 12901.6 → 13077.8 | 12632.8 → 12916.3 | 1.022 [0.992, 1.046] |
| Micro `result_chain` | 42266.3 → 42098.2 | 41555.2 → 41842.3 | 0.997 [0.988, 1.015] |
| Micro `string_concat` | 14550.2 → 14525.9 | 14219.7 → 14237.6 | 1.005 [0.982, 1.022] |
| Micro `string_eq_different_length` | 1214.3 → 1226.2 | 1207.5 → 1215.9 | 1.007 [0.993, 1.015] |
| Micro `string_eq_equal_distinct` | 1449.6 → 1464.5 | 1440.1 → 1449.5 | 1.010 [0.966, 1.033] |
| Micro `string_eq_equal_length` | 1273.0 → 1270.4 | 1263.1 → 1260.1 | 0.998 [0.869, 1.011] |
| Micro `string_eq_same_ref` | 1482.5 → 1454.7 | 1444.8 → 1444.3 | 0.987 [0.970, 1.029] |
| Micro `struct_field_flat_rw` | 2176.9 → 2179.7 | 2149.5 → 2145.9 | 0.999 [0.981, 1.034] |
| Micro `struct_field_rw` | 2665.3 → 2693.8 | 2629.1 → 2651.4 | 1.011 [0.890, 1.058] |
| Micro `switch_dispatch` | 2523.1 → 2533.0 | 2506.2 → 2508.2 | 1.002 [0.969, 1.015] |
| Micro `tail_recursion` | 35.8 → 35.5 | 35.7 → 35.4 | 0.992 [0.989, 1.252] |
| Forms `byte_state` | 792.0 → 802.4 | 788.7 → 787.2 | 1.004 [0.966, 1.081] |
| **Forms `capture_cell`** | 456.8 → 404.8 | 447.7 → 399.7 | **0.886 [0.845, 0.906]** |
| Forms `concrete_generic` | 169.8 → 171.8 | 166.9 → 170.4 | 1.004 [0.987, 1.040] |
| Forms `direct` | 64.3 → 64.3 | 64.2 → 64.2 | 0.998 [0.851, 1.016] |
| Forms `field` | 169.3 → 169.2 | 166.2 → 167.4 | 1.009 [0.949, 1.047] |
| Forms `helper` | 159.8 → 163.4 | 155.9 → 161.4 | 1.033 [1.005, 1.044] |
| Forms `host_callback` | 185.0 → 183.4 | 181.2 → 181.0 | 0.998 [0.892, 1.051] |
| Forms `interface` | 298.6 → 302.9 | 293.9 → 299.7 | 1.010 [0.985, 1.089] |
| Forms `native` | 183.3 → 182.3 | 181.5 → 181.0 | 1.004 [0.887, 1.059] |
| Forms `string_calls` | 397.6 → 402.1 | 388.3 → 390.8 | 1.011 [0.986, 1.043] |
| Forms `string_constants` | 266.8 → 268.8 | 260.7 → 262.1 | 1.004 [0.984, 1.069] |
| Original `entry` | 0.0857 → 0.0843 | 0.0851 → 0.0841 | 0.983 [0.906, 0.991] |
| Original `arithmetic` | 390.0 → 386.7 | 386.7 → 385.4 | 0.992 [0.986, 1.000] |
| Original `branches` | 945.3 → 946.5 | 937.1 → 939.1 | 1.002 [0.992, 1.018] |
| Original `calls` | 326.4 → 333.5 | 319.2 → 325.7 | 1.018 [0.957, 1.053] |
| Original `fibonacci` | 734.1 → 752.1 | 725.4 → 743.3 | 1.023 [0.984, 1.039] |

`program_link` row medians (ms): micro 4.106 → 4.112, forms 4.121 → 4.134,
original 4.138 → 4.058. These do not show a consistent link shift. In a
separate seven-pair `--micro-ops --check --interpreter-only` run comparing the
frozen micro baseline with the exact sampled forms candidate, median peak
process working set was 51,728,384 → 51,687,424 bytes (−40 KiB). A sampled
Windows working set includes setup and both engines; this does not establish a
managed-memory saving. Prototype-specific trap-origin and Miri tests were not
run after the throughput gate rejected the change. After withdrawal, the
three runtime closure tests, the shared-Cell parking test, the structure
check, workspace formatting and Clippy, and `git diff --check` passed.

### IE08 experiment 4 — coalesce stable reference-local reads (retained)

Base `dd472b06d`, same Windows i9 Release interpreter-only setup as above.
Before editing, fresh `--micro-ops --micro-counts --check` verified all 29
checksums. Five-argument reference calls use 17 records per iteration, including
five `MoveRef` snapshots and five `MoveToOutRef` stages. The active-image
`CallDirect` uses that outgoing window as the callee's argument bank; there is
no second VM copy of the whole window. `array_i32_rw` uses 11 records including
one `MoveRef` of the array carrier per iteration. A same-block load coalescer
can remove the first five moves in the call and the one move in the array
without changing the required stage, field or array checks, or physical
reference-bank/heap operations other than the removed slot reads and writes.
No isolated timing floor is claimed.

**Predeclared gate:** extend the existing Release slot selector only for
ordinary reference local reads. Keep statement observation points that would
lose their only origin, exact slot types, mutable local stores, independent
bytecode verification, and original `None`/`Debug` placement. Invalidate a
candidate if a use crosses a block or a store to its local; changing the
referent is not changing the reference in the frame. No new outgoing writer,
control-flow fusion, or VM mechanism. Seven alternating processes against
`ie08-ref-base` frozen binaries per suite: `call_multi_arg_ref` median paired
ratio ≤0.95, at least six faster pairs, no worse minimum; at least one of
`array_i32_rw` or `array_ref_rw` ≤0.97 and six faster pairs. All 45 execution
rows ≤1.05. Check histograms, link timings and independent RSS if retained.

The existing [Compact slot selector](../crates/kagari-compiler/src/bytecode/compact_emit/slots/local_slots.rs)
now accepts a reference `LoadLocal` (not a Cell carrier) if every use is in
its defining block and still sees the same last store. The emitter consumes
that proof by assigning the temp to the dedicated local's exact slot; its
already-redundant physical load is omitted. The verifier establishes the
original local/load type equality. A later store or a cross-block use requires
an independent snapshot. A standalone source expression still emits its
observation. No mutable object load is forwarded, no roots or stable watch
slots are removed from the model, and the independent bytecode verifier
recomputes executable/park liveness from the emitted slots.

**Outcome:** Both primary gates and all 45 execution rows pass. Across the
29 dynamic micro histograms, 20 changed, and the only change was fewer
`MoveRef` operations. The five-reference call went from **850,081 to 550,063**
operations (five caller snapshots and one callee receiver snapshot gone each
iteration); all **250,015** reference argument stages remain. The reference
array, with or without the Host registry, went from **650,084 to 550,076**;
scalar array **550,057 to 500,053**. Lua hook totals are identical in all 29
cases; elapsed Lua times moved between cohorts, so use paired Kagari times for
attribution, not the change in Kagari/Lua ratios. No VM or wire change.

Use `uv run python scripts/bench.py run matched --runs 7 --baseline NAME`
for originals, add `--group forms` for forms, and use `run micro --micro-counts`
with the same run count for micros. Select the corresponding freeze name each time.
All checksums passed in all 42 processes. The table reports medians of process medians and their minimum, in
µs per complete entry, plus the median and range of candidate/base within-pair
ratios. The retention threshold is on the paired median, not every pair.

| Suite / workload | Median µs, base → trial | Minimum µs, base → trial | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| Micro `alloc_short_lived_enum` | 4404.4 → 4430.1 | 4234.1 → 4360.7 | 1.025 [0.991, 1.070] |
| Micro `alloc_short_lived_struct` | 3885.0 → 3560.6 | 3675.9 → 3495.7 | 0.916 [0.812, 1.542] |
| Micro `alloc_struct_reuse_control` | 2845.4 → 2563.6 | 2801.9 → 2527.7 | 0.899 [0.830, 0.915] |
| Micro `array_i32_rw` | 1753.5 → 1728.4 | 1723.6 → 1704.1 | 0.981 [0.940, 1.064] |
| **Micro `array_ref_rw`** | 2072.0 → 1927.2 | 2030.5 → 1895.7 | **0.934 [0.903, 0.999]** |
| Micro `array_ref_rw_host` | 2251.0 → 2126.0 | 2204.3 → 2071.3 | 0.940 [0.916, 0.966] |
| **Micro `call_multi_arg_ref`** | 3595.9 → 2212.7 | 3464.9 → 2176.4 | **0.620 [0.565, 0.834]** |
| Micro `call_multi_arg_scalar` | 2153.7 → 2157.2 | 2125.3 → 2140.8 | 1.000 [0.967, 1.015] |
| Micro `call_one_arg_ref` | 2016.9 → 1677.1 | 1955.6 → 1642.6 | 0.825 [0.814, 0.858] |
| Micro `call_one_arg_scalar` | 1258.0 → 1247.1 | 1201.9 → 1199.4 | 0.996 [0.948, 1.059] |
| Micro `closure_captured_cell` | 4918.6 → 4681.0 | 4742.3 → 4573.9 | 0.962 [0.930, 1.336] |
| Micro `closure_captured_read` | 3963.8 → 3682.3 | 3766.8 → 3656.3 | 0.929 [0.886, 1.285] |
| Micro `closure_stateless` | 3660.0 → 3532.0 | 3579.2 → 3454.8 | 0.959 [0.934, 0.987] |
| Micro `enum_construct_match` | 5916.9 → 6212.1 | 5801.5 → 6007.1 | 1.043 [0.972, 1.089] |
| Micro `enum_match` | 4647.6 → 4615.7 | 4327.7 → 4472.2 | 0.988 [0.707, 1.074] |
| Micro `float_f64_loop` | 621.7 → 618.5 | 617.0 → 616.7 | 1.002 [0.980, 1.022] |
| Micro `interface_poly` | 4619.2 → 3990.9 | 4450.0 → 3891.1 | 0.870 [0.794, 0.946] |
| Micro `nested_loop` | 485.2 → 485.3 | 481.1 → 480.7 | 1.003 [0.973, 1.067] |
| Micro `option_chain` | 13660.6 → 14000.7 | 13511.6 → 13542.4 | 1.011 [0.945, 1.029] |
| Micro `result_chain` | 44110.2 → 45060.8 | 43693.7 → 43601.2 | 0.995 [0.958, 1.033] |
| Micro `string_concat` | 15181.2 → 15145.4 | 14671.2 → 14638.8 | 0.986 [0.954, 1.120] |
| Micro `string_eq_different_length` | 1226.8 → 995.8 | 1215.2 → 976.4 | 0.807 [0.771, 0.830] |
| Micro `string_eq_equal_distinct` | 1492.9 → 1279.3 | 1468.9 → 1196.1 | 0.813 [0.671, 1.094] |
| Micro `string_eq_equal_length` | 1274.2 → 1045.5 | 1267.2 → 1009.6 | 0.824 [0.775, 0.896] |
| Micro `string_eq_same_ref` | 1497.3 → 1227.6 | 1464.3 → 1188.0 | 0.821 [0.799, 1.129] |
| Micro `struct_field_flat_rw` | 2211.5 → 2189.3 | 2176.0 → 2130.6 | 1.003 [0.941, 1.034] |
| Micro `struct_field_rw` | 2691.3 → 2658.5 | 2638.2 → 2614.2 | 0.978 [0.739, 1.070] |
| Micro `switch_dispatch` | 2528.6 → 2556.9 | 2514.7 → 2543.6 | 1.009 [0.973, 1.278] |
| Micro `tail_recursion` | 35.7 → 35.7 | 35.7 → 35.6 | 1.000 [0.997, 1.272] |
| Forms `byte_state` | 793.4 → 796.9 | 776.3 → 779.9 | 1.009 [0.914, 1.183] |
| Forms `capture_cell` | 486.6 → 469.3 | 449.6 → 445.0 | 0.954 [0.913, 1.093] |
| Forms `concrete_generic` | 178.0 → 177.5 | 168.8 → 174.2 | 0.997 [0.951, 1.033] |
| Forms `direct` | 64.3 → 64.3 | 64.2 → 64.0 | 0.998 [0.994, 1.017] |
| Forms `field` | 171.9 → 164.0 | 166.8 → 160.3 | 0.965 [0.467, 0.997] |
| Forms `helper` | 163.9 → 163.4 | 160.9 → 156.1 | 0.985 [0.910, 1.034] |
| Forms `host_callback` | 184.6 → 185.1 | 183.9 → 182.9 | 0.992 [0.984, 1.054] |
| Forms `interface` | 308.0 → 304.7 | 294.5 → 288.3 | 0.962 [0.902, 1.117] |
| Forms `native` | 184.4 → 186.1 | 183.6 → 181.3 | 0.996 [0.983, 1.119] |
| Forms `string_calls` | 405.6 → 379.1 | 398.2 → 377.1 | 0.936 [0.905, 0.970] |
| Forms `string_constants` | 274.4 → 270.9 | 269.2 → 266.9 | 0.994 [0.973, 1.057] |
| Original `entry` | 0.0844 → 0.0840 | 0.0837 → 0.0835 | 0.999 [0.968, 1.017] |
| Original `arithmetic` | 387.2 → 391.4 | 386.4 → 388.9 | 1.011 [0.997, 1.034] |
| Original `branches` | 953.0 → 960.3 | 943.7 → 949.5 | 1.007 [1.001, 1.018] |
| Original `calls` | 332.3 → 331.0 | 318.9 → 318.9 | 0.985 [0.633, 1.038] |
| Original `fibonacci` | 736.8 → 748.2 | 732.5 → 735.0 | 1.012 [0.994, 1.114] |

Runtime `program_link` row medians in ms were 4.478 → 4.420 (micro),
4.525 → 4.171 (forms), and 4.277 → 4.461 (original): no consistent change.
Separate alternating `--micro-ops --check --interpreter-only` process samples
(7 pairs, Windows `GetProcessMemoryInfo`, 15 ms requested interval) gave median
peak working sets of 59,248,640 → 59,244,544 bytes; no demonstrated memory change.

The source-free runtime snapshot test exercises rebinding a later argument
under `None` and `Release`. The compiler checks that a standalone reference
read retains its origin under `Debug` and `Release`. The Compact emitter suite
(51), VM mutation (4), async/parking (28), closure/reload (3), and public async
step/watch (1) tests passed. The authored fixtures pass `kg fmt --check`;
structure, workspace formatting and Clippy, and `git diff --check` passed.
No new unsafe path or verifier assumption was introduced. Full-workspace
and platform test matrices remain CI-only.

### IP13 experiment 5 — move Fault diagnostics off the hot return path (rejected)

Freeze `95e1f031f` on the same Windows i9 Release interpreter-only harness.
The baseline missed-inline remarks still identify recursive Fault drop glue
inside the effect interpreter after the earlier poll workaround. This trial
changes only representation and disposal of execution failures: keep core
faults inline, bound the hot enum to 16 bytes, and move owned diagnostics to
one fallibly allocated payload with an erased cold destructor. Preserve
classified causes and exact execution locations; do not remove checks or
polls. Historical nested wrappers retain their error chain, not a flattened
string. Check both actual Call/Return code and the remarks; a smaller Rust
layout alone does not prove a register return on MSVC.

Predeclared retention gate: `field` (forms) or `struct_field_rw` (micro) at
most 0.95 of baseline paired median with at least 6/7 faster pairs and no
worse minimum. All 45 execution rows must remain at or below 1.05. Compare
micros, source forms and original with seven alternating process pairs; no
performance change is claimed from smoke checks or a different Lua denominator.

**Outcome:** Both field targets passed, but four Native-heavy source forms
failed the 1.05 guard in a consistent direction (7/7 slower each). The Runtime
prototype was withdrawn. The following is evidence about that prototype, not
about current production layout or speed.

- **Ownership and errors.** A thin owner moved big or recursive cases out of
  `Fault`, including `TaskDependency` (`TaskFailure.original` also leads back
  to `Fault`), Host callback strings, and Native errors. The owner moved its
  existing Box into a cold non-inlined erased destructor without allocation.
  The detail allocation used the global allocator fallibly and returned inline
  `AllocationFailure` on null, while core fault constructors were unchanged.
  Nested causes remained typed and diagnostic formatting delegated to them.
  The scope did not replace existing `Arc` publication at task/Native SDK
  boundaries; there is no claim of end-to-end allocator fault-injection coverage.
- **Layout.** `cargo +nightly rustc --release --locked -p kagari-runtime --lib
  -- -Zprint-type-sizes` reported **32 → 16 bytes** each for `Fault`,
  `Result<(), Fault>`, and `Result<u64, Fault>`, alignment 8. Release MSVC PE
  disassembly still shows a caller-owned return buffer for `call_native`'s
  `Result<(), Fault>`; the narrower Rust layout does not imply register return.
- **LLVM and assembly.** With `-C llvm-args=-pass-remarks-missed=inline`, the
  baseline refused to inline `drop_glue<Fault>` for recursion, including into
  `dispatch_effect` and on `ExecutionError` destruction. The candidate no longer
  reports that reason for the `Fault` drop callee: recursive work remains below
  the intentionally non-inlined cold destroy boundary. Some Fault drops are
  still rejected for size (`cost=110, threshold=45` in dispatch; this is not a
  proof that every success path is free of drop calls). In the original suite's
  exact linked PEs, `drive_from` reserves `0x308 → 0x2f8` bytes of stack and
  copies one instead of two 16-byte chunks before testing an effect result;
  `dispatch_effect` reserves `0x2e8 → 0x2a8`. The selected successful scalar
  field arm has no Fault destructor call. A baseline effect arm calls
  `drop_glue<Fault>` at RVA `0xc7b12f`; compare symbolic calls and their executed
  branches rather than attributing every occurrence to `Ok`.
- **Collateral code shape.** `CallNative` still calls the same two helpers
  with an indirect return. Its linked helper grows `0xd8 → 0xe8` bytes of
  frame. On the `StringLength` success leg the candidate adds overlapping
  scalar stack loads/stores before the Native result join (candidate RVA
  `0xc27ef5..0xc27f03`); the general success leg also rearranges overlapping
  loads/stores of `NativeOutput` before materialization (`0xc27f38..0xc27f56`).
  The corresponding baseline legs do not have those copies. This identifies
  codegen to isolate next, not a measured stall count or proof that the copies
  explain every failed guard. Do not repeat the general box migration unchanged.
  Isolate consumption of a successful Native/leaf result from its cold
  diagnostic edge before proposing another representation-wide change.

All 42 processes passed checksums. Use `uv run python scripts/bench.py` with
`run micro`, `run matched --group forms`, or `run matched`, appending
`--runs 7 --baseline NAME` for the corresponding frozen suite. The times below are
process medians aggregated by median and minimum, in µs per complete entry.
Ratios are the median and range of within-pair candidate/base times, not Lua
ratios. Bold rows are primaries or guard failures.

| Suite / workload | Median µs, base → trial | Minimum µs, base → trial | Paired ratio [range] |
| --- | ---: | ---: | ---: |
| Forms `byte_state` | 783.0 → 805.6 | 776.2 → 797.7 | 1.030 [1.003, 1.067] |
| Forms `capture_cell` | 441.8 → 426.0 | 438.2 → 415.8 | 0.970 [0.917, 1.018] |
| Forms `concrete_generic` | 176.7 → 170.1 | 169.5 → 166.4 | 0.960 [0.942, 1.003] |
| Forms `direct` | 64.2 → 64.2 | 64.1 → 64.1 | 0.998 [0.995, 1.005] |
| **Forms `field`** | 161.5 → 147.7 | 159.1 → 145.2 | **0.920 [0.899, 0.942]** |
| Forms `helper` | 163.2 → 159.8 | 162.1 → 156.0 | 0.976 [0.952, 0.996] |
| **Forms `host_callback`** | 183.8 → 201.4 | 181.7 → 198.2 | **1.108 [1.066, 1.214]** |
| Forms `interface` | 296.5 → 273.1 | 286.0 → 267.0 | 0.919 [0.828, 0.955] |
| **Forms `native`** | 184.2 → 200.3 | 181.7 → 197.0 | **1.087 [1.073, 1.118]** |
| **Forms `string_calls`** | 376.1 → 398.0 | 364.8 → 388.0 | **1.080 [1.023, 1.091]** |
| **Forms `string_constants`** | 267.9 → 296.4 | 258.7 → 285.2 | **1.109 [1.080, 1.151]** |
| Micro `alloc_short_lived_enum` | 4399.5 → 4318.2 | 4346.5 → 4270.9 | 0.975 [0.946, 0.989] |
| Micro `alloc_short_lived_struct` | 3618.0 → 3460.8 | 3435.0 → 3419.9 | 0.977 [0.957, 1.015] |
| Micro `alloc_struct_reuse_control` | 2581.0 → 2541.0 | 2549.0 → 2427.3 | 0.970 [0.943, 1.619] |
| Micro `array_i32_rw` | 1754.9 → 1618.4 | 1709.5 → 1576.2 | 0.941 [0.876, 0.969] |
| Micro `array_ref_rw` | 1937.2 → 1877.6 | 1909.1 → 1837.2 | 0.968 [0.946, 1.024] |
| Micro `array_ref_rw_host` | 2121.3 → 2041.1 | 2082.5 → 2019.8 | 0.968 [0.953, 0.990] |
| Micro `call_multi_arg_ref` | 2211.8 → 2153.0 | 2180.1 → 2123.7 | 0.978 [0.947, 0.988] |
| Micro `call_multi_arg_scalar` | 2182.9 → 2164.7 | 2149.3 → 2127.5 | 0.990 [0.957, 1.022] |
| Micro `call_one_arg_ref` | 1706.5 → 1603.6 | 1644.5 → 1581.9 | 0.941 [0.898, 0.990] |
| Micro `call_one_arg_scalar` | 1258.3 → 1256.3 | 1248.0 → 1241.7 | 0.998 [0.884, 1.013] |
| Micro `closure_captured_cell` | 4674.9 → 4557.7 | 4647.6 → 4441.7 | 0.971 [0.944, 0.993] |
| Micro `closure_captured_read` | 3758.2 → 3460.7 | 3613.3 → 3423.9 | 0.936 [0.898, 0.959] |
| Micro `closure_stateless` | 3492.6 → 3361.4 | 3427.9 → 3302.5 | 0.963 [0.946, 0.986] |
| Micro `enum_construct_match` | 6197.3 → 5902.6 | 6081.8 → 5827.9 | 0.955 [0.937, 1.002] |
| Micro `enum_match` | 4605.0 → 4442.1 | 4490.0 → 4323.0 | 0.963 [0.682, 0.970] |
| Micro `float_f64_loop` | 622.2 → 629.0 | 615.3 → 615.7 | 1.004 [0.982, 1.030] |
| Micro `interface_poly` | 3967.0 → 3742.5 | 3891.8 → 3656.9 | 0.943 [0.876, 1.013] |
| Micro `nested_loop` | 491.7 → 480.6 | 487.0 → 480.3 | 0.979 [0.637, 0.990] |
| Micro `option_chain` | 13762.7 → 13711.2 | 13706.6 → 13442.0 | 0.996 [0.914, 1.090] |
| Micro `result_chain` | 44310.2 → 43375.6 | 43612.0 → 42785.1 | 0.981 [0.975, 0.990] |
| Micro `string_concat` | 14624.0 → 14815.0 | 14523.2 → 14465.1 | 0.994 [0.932, 1.059] |
| Micro `string_eq_different_length` | 987.7 → 1012.1 | 969.9 → 1007.8 | 1.034 [0.886, 1.065] |
| Micro `string_eq_equal_distinct` | 1214.6 → 1253.9 | 1195.9 → 1244.4 | 1.036 [0.973, 1.063] |
| Micro `string_eq_equal_length` | 1043.7 → 1031.1 | 1018.3 → 1024.9 | 0.994 [0.928, 1.021] |
| Micro `string_eq_same_ref` | 1212.5 → 1265.8 | 1194.0 → 1228.3 | 1.037 [1.008, 1.073] |
| Micro `struct_field_flat_rw` | 2179.8 → 1996.3 | 2149.5 → 1963.0 | 0.911 [0.888, 0.953] |
| **Micro `struct_field_rw`** | 2668.8 → 2491.7 | 2632.5 → 2468.6 | **0.934 [0.914, 0.972]** |
| Micro `switch_dispatch` | 2546.6 → 2552.8 | 2520.4 → 2502.2 | 1.006 [0.979, 1.109] |
| Micro `tail_recursion` | 35.7 → 35.6 | 35.6 → 35.5 | 0.997 [0.883, 1.006] |
| Original `arithmetic` | 392.0 → 397.4 | 389.9 → 393.7 | 1.012 [0.827, 1.037] |
| Original `branches` | 963.6 → 954.2 | 948.0 → 950.9 | 0.987 [0.976, 1.052] |
| Original `calls` | 328.7 → 328.4 | 319.9 → 326.3 | 1.004 [0.991, 1.027] |
| Original `entry` | 0.0841 → 0.0697 | 0.0835 → 0.0692 | 0.829 [0.786, 0.855] |
| Original `fibonacci` | 743.1 → 729.1 | 735.4 → 715.9 | 0.983 [0.962, 1.078] |

`program_link` medians in ms: 4.213 → 4.042 (forms), 4.355 → 4.327 (micro),
4.277 → 4.251 (original). No RSS or instrumented allocation sweep for this
rejected trial. Prototype validation sampled Runtime `core_calls` (15 pass,
2 ignored) and SDK `async_facade`/`async_execution` (9 pass, with Serde enabled).
The full fault-specific prototype migration and allocation-failure injection
were not run after the timing rejection. On the restored implementation, the
Runtime DTO/Serde, managed allocation failure, Native reentry, and pair suites
(11 pass) and SDK `compact_composition` (14 pass) verified the affected contracts.

## LSP05 stdio at 100k and 300k LOC on macOS arm64

The [stdio scale runner](frontend-benchmarks.md#lsp-synthetic-multi-package-workspace-over-stdio)
generated separate 500-file and 1,500-file workspaces. Each has twelve packages,
200 authored lines per file, cross-module imports, a package dependency,
documented declarations and trait implementations. The documents total
1,605,916 and 4,817,916 UTF-8 bytes. The edited leaf projects its package and
its provider. The other packages participate in discovery, the lexical index
and the save-triggered workspace check.

Apple M1 Max (8 performance and 2 efficiency cores, 32 GiB), macOS 26.6.2
(25G83), aarch64 rustc 1.100.0 (`0ef1bc386`), workspace release profile, default
features and Cargo parallelism. The release analyzer SHA-256 was
`91376ca6e6b7b18642ea5d48e4944c77d1b44d1d590a211dfb33a18e7ccf524b`.
The Python 3.14 client used real stdio framing, trace to a file, a zero diagnostic
debounce and one workspace-check worker. Each workspace started in a fresh
server after the generator had written its files to disk. Compilation and input
generation are outside the measurements. The filesystem cache was left in its
normal state. The edit, cross-file and token cohorts each have 20 samples
per operation after two warmups. Reported p95s use nearest rank. Startup, first
open and the save-triggered check are single observations. Unrelated builds
were visible during the cohorts. The results characterize that recorded load.

| Measurement | 100k LOC | 300k LOC |
| --- | ---: | ---: |
| Fresh session `initialized` to indexed workspace-symbol reply, ms | 124.208 | 421.863 |
| Cold workspace discovery, ms | 80.451 | 285.644 |
| Cold lexical index, ms | 37.039 | 119.975 |
| Index-ready RSS / lifetime peak, MiB | 47.906 / 229.984 | 120.641 / 510.781 |
| Incremental `didChange` text ingestion p95, ms | 0.076 | 0.170 |
| Body edit → completion p95, ms | 297.922 | 867.542 |
| Body edit → hover p95, ms | 332.906 | 893.116 |
| Body edit → definition p95, ms | 274.957 | 986.684 |
| Body edit → signature help p95, ms | 222.767 | 637.241 |
| Warm references p95, ms | 7.946 | 7.050 |
| Warm implementation p95, ms | 0.270 | 3.199 |
| Warm workspace symbol p95, ms | 0.686 | 1.513 |
| Body edit → semantic token delta p95, ms | 172.232 | 915.983 |
| First `didOpen` diagnostics compute / open → publication, ms | 230.808 / 468.028 | 1,087.352 / 1,412.373 |
| Lane 2 diagnostics compute p95, ms | 163.174 | 552.935 |
| Edit → first current-version parse diagnostic p95, ms | 362.431 | 957.219 |
| Lane 3 full save → end (12 contexts), ms | 3,924.380 | 11,640.726 |
| Hover p95 during actual Lane 3 worker execution, ms | 5.778 | 15.240 |
| Cancellation response p95, ms | 0.754 | 6.598 |

Each of the twenty sampled hovers in both Lane 3 runs replied inside a worker
interval. Cancellation samples pair a references request and `$/cancelRequest`
in one client write and require the `RequestCanceled` response. Current-version
diagnostic samples require a parse diagnostic from the incomplete `items.` edit.
An empty invalidation publication cannot satisfy that oracle.

All measured completion edits reused 98 and 265 exact Sema parses respectively,
with one miss and zero evictions per edit. Both sizes restored the type surfaces
and reused at least one type in 93 and 260 callable contracts per edit. These counts
include foundation files. Each edit returned the expected completion for `items.`
despite the body parse error. The 500-file 12-package rotation separately showed
56–98 unchanged projected misses on every rotated edit before the active-context
lifetime fix. The same control on the final image showed zero unchanged misses.
The 1,500-file control likewise had zero unchanged misses. Both final controls
checked two edits for each package in each of two cycles (48 edits per size).

Text ingestion met 5 ms and the three warmed cross-file operations met 100 ms at
both sizes. Interactive edit requests exceeded the 30 ms budgets and the 50 ms
edit target. Lane 2 compute and edit-to-publication exceeded 100 ms. The single
first-open observations also exceeded 100 ms. The save keeps the document version
and can leave identical open diagnostics deduplicated. Its recorded result is the
separate whole-workspace check. No speedup is inferred across the earlier LSP02
200-file workload and these different workspaces.

For completion, full-root discovery, the sum of twelve projection assemblies,
and eager Sema preparation had separate p95s of 241.316, 1.060 and 10.730 ms at
100k LOC, and 404.596, 3.280 and 18.828 ms at 300k LOC. The phase p95s are
independent distributions. Discovery runs for every edit in a configured root,
re-reading the package tree and parsing its authored modules to observe `mod`
edges. The request waits for that discovery before the exact context can be
published. Sema cache hits describe reuse after this separate traversal. The lazy
signature stage still binds current import and aggregate data after pure contract
replay. The diagnostics lane can enter that same signature stage independently
while Lane 1 needs it. The 30 ms latency gap therefore sits outside text ingestion
and remains even with exact source-parse reuse.

A separate stack sample of the final release image on the 1,500-file rotation
control used macOS `sample` for eight seconds at a nominal 1 ms interval. Its two
discovery workers showed 1,566 and 1,629 samples in the main package-capture
branch, including module file loading and Kagari parsing. During independent
definition and diagnostics jobs the stack passed through `ProjectData::signature_facts`,
then `TypeSurfaceData::bindings` and `NamespaceCatalog::reachable_sources`.
The diagnostics worker had 2,390 samples in type-surface bindings, and the eight
interactive workers had 85–886 each. These stacks identify work in the respective
lanes. They were collected separately from the latency cohorts and do not divide
the client RTT into time shares.

The next architectural work is to reuse module-topology captures under an exact
changed-input contract and make rebinding a bounded function of actual import
visibility changes. That work must keep publication tied to exact overlays,
manifest and Host export observations, and prevent a cancelled worker from making
a stale result available. Body edits, module-edge changes and downstream
provider edits need distinct validity cases. The [roadmap](implementation-roadmap.md#toolchain-distribution-and-modes)
retains these items.

## SY01 trivia-boundary experiments, Windows 2026-12-06

Neither prototype replaced the eager `Lexical` boundary map. Lazy scanning removed
an extra parse pass but repeatedly scanned the same trivia bytes on reads. A
compact table recorded at most one exception per trivia gap while packing lexical
starts and kinds, replacing repeated hash entries with sorted non-overlapping
ranges. Binary search removed source rescans but made lookups more expensive when
many gaps had entries. No public API or syntax contract changed.

The baseline was `f66cff432`, with the same temporary driver source compiled into
both images of each comparison. Windows 11 build 26300, x64 MSVC, Intel family 6
model 151 (24 logical CPUs), rustc 1.100.0 (`0ef1bc386`), workspace release profile,
default features and Cargo parallelism. `uv run python scripts/benchmark_ast.py
--runs 7 --baseline-executable <frozen-image>` ran seven alternating process pairs,
with a warmed allocator and source and a fresh parse per iteration. Builds, the
retained-span probe and separate allocation processes did not overlap timing.
Each paired ratio is the median of per-pair candidate/baseline ratios. Retained
bytes are requested bytes, not RSS. These are two comparisons against the same
production implementation, not a direct lazy-versus-compact comparison.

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
case. The current map keeps expected constant-time lookups without rescanning.

## SY02 recovery frames and path storage, Windows 2026-12-06

Same Windows x64, rustc, release profile, default features/parallelism and
resident-source setup as SY01 above. SY02a compares `f66cff432` plus the trait
member-recovery slot repair against the same tree with parser-local recovery
scratch. SY02b compares the accepted SY02a code with `PathExpr` inlined in `Expr`,
without a different borrowed view. Both used `uv run python scripts/benchmark_ast.py
--runs 7 --baseline-executable <frozen-image>`, then repeated seven alternating
process pairs using both frozen executables. Builds and diagnostic probes were
outside timing. Memory results come from separate, repeatable lifecycles that
fully release after drop, including the retained inline-module route.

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

For `SY02b`, temporary per-parse counters at `parse_path_or_struct`'s outer
`Box<PathExpr>` construction (run via `cargo bench --locked -p kagari-hir --bench
ast_baseline -- --check`) counted 16,384 single-name paths on `large` and 180
single-name plus 13 segmented paths on the 12-file corpus. Counts exclude the
boxes inside a path; no instrumented image was timed. Directly inlining the
same `PathExpr` removed exactly 16,384 of 81,952 requests on `large` and 193 of
1,851 on the corpus, reducing retained bytes by 262,144 and 3,088 respectively.
`large` peak bytes are unchanged. Candidate and baseline layout probes gave
identical sizes:

| Target | `Expr` | `Required<Expr>` | `ListEntry<Expr>` | `ExprView` | `NodeRef` | `BlockExpr` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Windows x64 MSVC | 16 | 16 | 24 | 24 | 24 | 64 |
| `wasm32-unknown-unknown` | 12 | 12 | 20 | 12 | 12 | 48 |

The wasm row is compile-time Rust `size_of` evidence from emitted LLVM IR, not a
WebAssembly timing run. Both `SY02b` timing runs trend slower on `limits` and
`declarations`, which allocate no expression path boxes. Candidate process
spreads are 35.6% and 41.1% for `limits` and 11.4% and 50.0% for `declarations`;
no cause or precise regression magnitude is established. The measured allocation
and retention improvement and small storage-only diff justify retaining SY02b.
No repeatable parse-to-HIR, full compilation or LSP speedup was established.

## SY03 lexer hotspot screening, Windows 2026-12-06

At `81f1ba467`, `uv run python scripts/benchmark_ast.py --runs 7` measured the
unmodified workspace release profile with default features and Cargo parallelism.
Machine and compiler match SY01: Windows 11 build 26300, Intel family 6 model 151
(24 logical CPUs), rustc 1.100.0 (`0ef1bc386`), x64 MSVC. Source and allocator are
warm; every timed parse is fresh. Build time is excluded. These are medians of
seven fresh process medians in microseconds, not phase times within one parse:

| Workload | `lex_drop` (µs) | `parse_drop` (µs) |
| --- | ---: | ---: |
| medium | 190.40 | 749.23 |
| large | 2,835.86 | 10,112.73 |
| trivia | 126.16 | 599.22 |
| syntax_corpus | 42.95 | 223.81 |
| declarations | 38.68 | 178.57 |

`medium` lexer timing had 56.6% process spread; the other lexer rows above had
2.2%–7.9%. Standalone lexer timing includes token-buffer teardown. Parse timing
consumes that buffer, packs the retained lexical table, builds syntax and drops
it. Ratios of those rows are not lexer CPU shares within parsing.

### Instruction-pointer samples during parsing

WPR `CPU -filemode` could not enable the system performance policy (`0xc5585011`);
no recorder remained active. A separate optimized `ast_baseline` image built
with `CARGO_PROFILE_RELEASE_DEBUG=2` looped over the ordinary `parse_drop` route
for one chosen workload at a time. An x64 sampler started each child, waited
0.5 s for setup/warmup, then captured the primary thread's instruction pointer
for 3.8 s with requested 1.3–3.2 ms jittered intervals. It briefly suspended and
resumed that thread around [GetThreadContext](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getthreadcontext)
and resolved the addresses against local PDBs with DbgHelp after sampling. Two
fresh captures per workload were made in forward and reverse order. Builds and
sampling did not overlap the benchmark timing. Driver and sampler were temporary;
no instrumentation or dependency remains in the workspace sources.

The table counts direct instruction-pointer hits, using symbols and source lines.
Lexer includes its scanner sources and lexer symbols; the three scanner columns
are subsets. `Lexical::new` packs the lexical table after the lexer and is separate.
Allocator, generic token-buffer and other shared leaf functions are not charged to
lexer callers. Samples have no caller stacks, and optimized line information need
not identify every inlined operation. They locate hotspots, not exact inclusive
CPU shares or the cost of the checked iterator in isolation.

| Parse workload | Samples | Lexer | Line comments | Identifiers | Whitespace | `Lexical::new` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| large | 2,942 | 12.8% | 0.0% | 4.6% | 3.4% | 13.4% |
| trivia | 2,918 | 13.2% | 1.1% | 3.7% | 2.6% | 13.8% |
| syntax_corpus | 2,933 | 16.3% | 0.5% | 5.4% | 3.0% | 10.4% |
| Four bundled sources | 2,960 | 27.4% | 13.3% | 6.1% | 4.6% | 10.9% |
| `core::num` only | 2,952 | 28.8% | 15.9% | 5.4% | 4.4% | 11.1% |
| Other bundled sources | 2,913 | 23.3% | 11.2% | 4.5% | 4.1% | 11.1% |

The source group reads the authored declarations in
[`core::num`](../library/core/core/num.kgr), [`core::task`](../library/core/core/task.kgr),
[`alloc::string`](../library/core/alloc/string.kgr), and
[`std::collections`](../library/std/std/collections.kgr), with no analysis or
installation. `core::num` accounts for 144,412 of the group's 162,327 source bytes;
separate captures on it and the remaining three files check that it is not solely
responsible for the comment hotspot. This is not a source-free image load or an
editor request. The line-comment loop, not nested block comments or strings, is
the identifiable hotspot in both bundled subsets. Ordinary scanner samples are
spread across identifiers, whitespace and dispatch; the syntax corpus has only
32 direct samples in the string scanner.

**Decision:** do not rewrite the scanner or adopt an ASCII classification table
on this evidence. Evaluate a local line-comment search separately.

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

## SY04 AST allocation attribution, Windows 2026-12-06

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

In `large`, [`Parser::list`](../crates/kagari-syntax/src/parser/core.rs#L505)
growth and conversion each account for 8,192 requests, predominantly argument
and parameter lists. The growth blocks are gone at the retained boundary.
The corpus instead spreads requests across expression, list, pattern and
statement sites. The bundled group has 602 requests under generic argument-list
construction and 333 at method retention; it has no measurable binary-expression
allocation on this input. The lexical table holds almost 47% of bundled retained
bytes even though few requests originate there. Do not use request totals as a
ranking of retained bytes or CPU cost. In particular, neither these traces nor
SY03's leaf instruction-pointer samples give a binary-box CPU share.

The narrow binary-layout screen copied the existing `Expr` declaration into a
scratch type and replaced only its binary variant payload with a `u32` index and
an inline `SyntaxSite`. This shape retains owner-free `NodeData::site()` without
rewriting all site consumers. Rust `size_of` from emitted LLVM IR was:

| Target | `Expr` | `Required<Expr>` | `ListEntry<Expr>` |
| --- | ---: | ---: | ---: |
| x64 MSVC, baseline → link | 16 → 16 | 16 → 16 | 24 → 24 |
| `wasm32-unknown-unknown`, baseline → link | 12 → 16 | 12 → 16 | 20 → 24 |

The probe is a layout comparison, not an arena-backed parser. An index-only link
could avoid the inline-site penalty, but would need owner-aware site resolution
and retained-view changes. It also needs recovery ownership evidence: for example,
[`parse_block_inner`](../crates/kagari-syntax/src/parser/grammar/stmt.rs#L54)
discards a typed static directly when retaining only its error site, so protecting
`Parser::rejected` alone would not reclaim all abandoned pool entries.

**Decision:** leave arena storage unactivated. Binary boxing is a useful target
on the generated expression-heavy file, but is only 7.1% of allocation requests
and 7.0% of retained bytes in the sampled syntax corpus and absent in the bundled
declarations. The narrow link widens all expressions on wasm, and the data does
not justify an owner-aware redesign. No arena parser or speedup is claimed;
temporary capture and layout probes were removed from workspace sources.

## Main versus SE04: checked-program handoff, Windows 2026-12-06

Compare local `main` (`43d55706a7091a5057b386de1a33aaffa089c31c`) with the
completed SE04 branch (`2faa824132e69a81bda911d19a83b6de1e7dbe7e`). This is a
cumulative branch comparison, not attribution to a single frontend phase. Each
build used its revision's `Cargo.lock` and the workspace release profile, default
features and Cargo parallelism. Machine: Intel Core i9-12900K (24 logical CPUs),
Windows 11 x64 build 26300.9974, Rust 1.100.0 (`0ef1bc386`, MSVC, LLVM 23.1.5).

Build `cargo build --release --locked -p kagari-hir --bench hir_baseline` on
`main` and the corresponding `-p kagari-analyzer` target on SE04. For this
campaign, adapt only the timing driver's entrypoint in each extracted revision,
using the existing [`Workload`](../crates/kagari-analyzer/benches/hir_baseline/workloads.rs)
recipes and setup. Replace the staged timing suite with one contiguous interval:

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

## RE00 concrete execution, Windows 2026-12-06

Baseline `d8962fdd1` and the RE00 working tree were built with Rust 1.100.0
(`0ef1bc386`), workspace release (`opt-level=3`), on Windows 11 x64 (build 26300,
Core i9-12900K, 24 logical CPUs). Cargo used default parallelism and reused
build products. The interpreter driver used `kagari` features `source,native,stdlib`
and vendored Lua 5.4. See the [historical baseline overlay and commands](https://github.com/kagari-lang/kagari/blob/fd84fac13/benchmarks/lua-comparison/README.md#re00-baseline-and-shared-generic-migration).
It paired seven alternating fresh processes per revision on 11 identical input
workloads, with three warmups and 11 timed execution samples per process. The
forms fixture uses a fixed array for `byte_state`; it is not the historic Vec
workload. The driver checked fixture identity and result checksums.

All 11 interpreter workloads passed the `1.05` median paired ratio limit;
ratios ranged from `0.956` (fixed-slot interface) to `1.037` (field).
The same-source suite's paired `source_to_artifact` ratio was `0.962` and its
`program_link` ratio `0.994`. Lua controls varied across runs; the small
individual ratios are not isolated causal speedups. The legacy method-generic
interface and its fixed-signature replacement both returned `569840` but use
different dispatch contracts. Their separate seven-process medians were
`119.497 ms` and `39.440 ms`; this is a **migration delta**, not a strict pair
or a claim about unchanged interface dispatch.

A separate same-source `kg emit` workload used `Identity::identity<T>`, a
statically bounded `forward<S: Identity, T>` wrapper, eight receiver struct
impls (four default and four explicit override), and eight distinct value
structs. `main` applied all 64 receiver/value combinations. The CLI used the
same release profile and `source,stdlib,native` SDK features with CLI JIT/AOT
disabled. After one warmup per binary, ten fresh processes per side ran in
alternating order, separately from the Lua runs. Wall time includes process
startup, file reads, compile, serialization and output writes; outputs were
byte-identical across repeated runs of each revision.

| Measure | Baseline | RE00 |
| --- | ---: | ---: |
| `kg emit` median (min–max), ms | 394.3 (385.7–404.5) | 375.2 (369.0–398.3) |
| User `.kbc`, bytes | 2,028,492 | 1,932,152 |
| Closed `forward` plus `identity` bodies | 128 | 128 |
| Additional generic `identity` bodies | 8 | 0 |
| Core image, bytes | 357,178 | 334,522 |
| Std image, bytes | 407,477 | 383,741 |

This sample demonstrates the removal of extra generic bodies and a smaller
artifact, not a general bound on specialization growth, peak memory, or
throughput across platforms.

## Single-run HIR frontend, macOS

HC01–HC04 remove retained source analysis reuse. Compare baseline `2f73c4cce` with the
completed HC04 source. For HIR timing, apply only the candidate's counter-free
`crates/kagari-hir/benches/hir_baseline/timing.rs` and `scripts/hir_benchmark_results.py`
to the baseline. Build both revisions successively at the same absolute path. The benchmark
runner verifies matching manifests, harness/build settings and semantic evidence before pairing.
Use the historical runner from the recorded checkout separately on the baseline and then on
the candidate with `--baseline` pointing to the first archive:

```text
uv run python scripts/benchmark_hir.py --mode timing --workload plain --workload dependency_edit --size 96 --runs 5 --output target/hc04-before
uv run python scripts/benchmark_hir.py --mode timing --workload plain --workload dependency_edit --size 96 --runs 5 --baseline target/hc04-before --output target/hc04-abba
```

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

Browser compile/load is a separate end-to-end measurement. Build each immutable source WASM
product with [`node site/scripts/wasm-products.mjs`](../site/scripts/wasm-products.mjs) and serve
both from loopback. Default web source features, `wasm32-unknown-unknown`, locked release,
wasm-bindgen 0.2.129, no wasm-opt; Node 22.20.0, Playwright 1.64.1, Chrome 158.0.8127.88.
Use `fn main()->i32{42}` and the [direct source preparation timing boundary](#direct-source-preparation-2026-10-21).
Alternate the two products five times in one headless Chrome process, fresh browser context
per sample, no discarded warmup. Time first session construction and `BrowserSession.compile`
separately after WASM initialization; compile includes load. Execute twice outside timing and
assert `i32(42)`; both products pass the same source-free artifact admission control.

| Browser operation | Baseline median [min–max], ms | Candidate median [min–max], ms |
| --- | ---: | ---: |
| First compile/load | 271.5 [270.9–272.9] | 271.6 [270.9–272.8] |
| Fresh session construction + compile/load | 739.4 [736.7–743.5] | 738.9 [738.1–740.5] |

The minimal compile/load target (500 ms, excluding construction) is met by both products on this
machine. The baseline-only run before implementation measured 289.6 ms; that between-run shift
exceeds the pre/post difference in the alternating run. The measurements do not establish a fresh
compilation speedup. The substantial retained full-snapshot regression is expected when earlier
results are not used by new requests. Reading the already-held result is a different operation.

## RR05 parked-root admission and collector characterization, macOS 2026-11-14

These are RR05 local acceptance measurements with the explicit NC/CI limits below.
Intermediate candidates retain their original failures and open-work statements;
the final ordinary root/call and allocator-event peak subsections supersede those
phase-status statements. Use the actual whole RR00
revision `343c29a21` for the owned execution controls. The candidate is RR04
`4c18a99a7` plus the recorded RR05 changes. In each historical worktree, build with
`cargo build --release --locked -p kagari-lua-benchmark --bin kagari-lua-benchmark
--message-format=json`, copy the reported executable, and run each image with
`--interpreter-only --execution-controls` in seven fresh-process pairs, alternating
order. Each process uses three warmups and eleven measured samples for all eight
original population/order/cancellation cases. Validate both matrices with
`scripts/benchmark_results.py`'s `validate_report` and compare every pair's
size/batch/checksum before taking the median of process-median quotients.
All 3,696 samples in each comparison pass their value/cancellation/drain oracles.

Environment: Apple M1 Max arm64, 10 logical CPUs, 32 GiB; macOS 26.6.2 (25G83);
Rust 1.99.1 (58cf8f9c35b355199727627d07ae34a4e2846d67, LLVM 23.1.1), Cargo
1.99.1, ordinary workspace release, default target/parallelism, no diagnostics,
warm dependencies. No build, profiler, Miri or competing measurement overlaps
these timings. Initial builds take 118/117 seconds (baseline/candidate), excluded.
The borrowed-entry and direct-first-node candidate builds take 29.14/43.06 seconds,
also excluded and not compiler speedup comparisons.

The original controls source differs only by the reviewed mutable Runtime and
RootedValue API port; a preflight normalizes exactly those edits and requires
full source equality. The program, cases (1/32 tail, 256 forward/random), release
seed, timer boundaries and checks are unchanged. Both main early-control branches
match. Original registry packages/checksums are unchanged; stacker 0.1.25 and its
three build dependencies are added. Locks and whole harnesses have distinct
recorded hashes: the standard Lua runner's strict equality check is not claimed.
This compares the original semantic workload, without substituting a new recipe.

The table contains admission paired ratios, with cancel/complete variants kept
separate. Every listed value still exceeds the inherited 1.05 throughput limit.

| Case | RR05 entry | Borrow selected lexical parameter facts | Admit first data node directly |
| --- | ---: | ---: | ---: |
| roots_1_tail_cancel | 1.5764 | 1.2744 | 1.2119 |
| roots_1_tail_complete | 1.5556 | 1.2829 | 1.1849 |
| roots_256_forward_cancel | 1.3795 | 1.2380 | 1.1779 |
| roots_256_forward_complete | 1.3612 | 1.2416 | 1.1772 |
| roots_256_random_cancel | 1.3702 | 1.2188 | 1.1627 |
| roots_256_random_complete | 1.3689 | 1.2166 | 1.1595 |
| roots_32_tail_cancel | 1.4911 | 1.2927 | 1.2223 |
| roots_32_tail_complete | 1.5035 | 1.2983 | 1.2278 |

The first repair removes parameter Ty cloning/reification and separate per-input
storability/matching scopes; the second avoids traversal-container allocation for
metadata-only dependencies already excluded by async data policy. Original roots,
full matching, candidate/cancellation checks and actual private data-edge traversal
remain authoritative. These separate comparisons do not establish direct paired
attribution between candidates. The latest admission process medians are
2.584/2.666 us (one cancel/complete), 66.167/66.250 us (32 tail),
767.708/768.583 us (256 forward), and 765.292/763.917 us (256 random).
Retirement ratios at that step are 1.0585 for 32-tail cancellation (failed),
1.0095 for 32-tail completion, 0.671-0.786 for 256 roots, and at most 1.0 for
one root. Full collection ratios are about 0.16-0.31. Faster collection/retirement
does not cancel the admission gate. This workload observes no automatic steps;
it cannot prove incremental service latency.

Executable SHA-256 identifiers:

- RR00: `f301ce04a816696dab8bde2ce025cee86a9101062d0f084110d6d380ee22df8c`.
- RR05 entry: `637ecdc49bcce58375be7cb16524ab7f5da740ee2ba780695d266a9d788172f6`.
- Borrowed parameters: `caec4e24b47f7ea3ae292776dfd49c2f38c08955c439a352eadcdee658546721`.
- Direct first node: `058a9f46052b37f16557db6d3c01534d8572ee4b056f88ca6a3518ea0113fbc6`.

The historical standalone collector comparison uses `scripts/benchmark_gc.py`
and all ten unchanged suites from `crates/kagari-gc/BENCHMARKS.md`. For the baseline,
create a detached worktree at RR04 and restore only `crates/kagari-gc/src` from
RR00; the source directory must match that revision exactly. Keep current lock,
workspace/GC manifests, fixtures, runner and analyzer identical to the candidate.
Run `uv run python scripts/benchmark_gc.py --output target/gc-benchmark/rr00-source`
there, then run the main worktree's runner with `--baseline` pointing to that
archive and a fresh `--output`. The actual dirty revision/diff/source hashes are
recorded. This is the old standalone kernel under matched current build inputs,
not an original whole RR00 Runtime checkout or an assertion that new Runtime
supports the old kernel. The strict metadata/archive/raw validator passes.

There are seven alternating process pairs per suite (140 fresh processes), three
warmups and eleven measured samples where the suite uses fixed samples. Baseline
and candidate builds take 4.95/2.80 seconds, excluded; the environment/profile/cache
policy above applies. The following paired ratios are characterization, not
retroactively frozen gates or replacements for original integrated denominators:

| Standalone metric | Candidate | Candidate/old kernel |
| --- | ---: | ---: |
| Sustained leaf total | 72.482 ns/object | 1.0432 |
| Sustained cycle total | 89.338 ns/object | 1.0829 |
| Sustained leaf allocation | 36.566 ns/object | 1.0579 |
| Sustained cycle allocation | 40.837 ns/object | 1.1240 |
| Leaf median process maximum normal step | 7.375 us | 1.1746 |
| Cycle median process maximum normal step | 10.459 us | 1.1684 |
| Typed reference write, Mark | 8.334 ns/op | 1.3923 |
| Typed reference write, Sweep | 8.275 ns/op | 1.4197 |
| Dynamic reference write, Mark | 9.151 ns/op | 1.3168 |
| Dynamic reference write, Sweep | 9.075 ns/op | 1.3363 |
| Duplicate-root full collection | 67.000 us | 1.3465 |
| Duplicate-root stage | 66.623 us | 1.3264 |

Sustained counts/occupancy/backing peaks match the old-kernel overlay: leaf/cycle
cycles 25/23, assists 25/23, normal steps 100/103, end objects 1,536/2,304,
end backing 29,744/62,920 bytes, observed peak objects 2,711/3,296, managed peak
49,192/90,376 bytes. These observations do not establish all Runtime memory gates.
Step observations total 7,700/7,931; no >=10,000-event/process p99 claim follows.
All original post-release zero-object/zero-backing assertions pass.

The publication regression needs code-generation/layout diagnosis. Fixed
EdgeField::set and Marking source are unchanged since RR00. The archived arm64
EdgeField::set instruction sequences differ in offsets/addresses only; the
candidate's Marking::publish_admitted outlines PhysicalHeap::locate while the
baseline inlines it. No accounting operation appears in that hot set sequence,
so attributing its slowdown to accounting hooks is unsupported. This is evidence
for the next investigation, not a measured remedy.

Collector source SHA-256 is
`00d7b387c21c1eb5dd56b9202bd81321e5f8e962a029d5d43411c81bc0c2068c`;
fixture hash `eeedeb6ddbcd1da639b6ea3d5695344b17852fbbd2cdabf1fd0f84fe3ea2ff13`,
analysis hash `49d0e10c571bbd1e8e8a71d7dc88a2eb974459913709951fd607be7632359c6a`,
lock hash `bd97dc84d0c2a3cb41738dc3734b635cba4c048f78dfcac2b74753373354a368`.
For reference_access, baseline/candidate image hashes are
`f297f979c3d6e44a4192d63aedb01c46d18e22439deb5c7908c2cb6f3441e69d` /
`9c36067b795641ceb341176ca7c13b787d3202dd68180f6508abf60a97da3f79`;
for sustained_allocation,
`c1c09c3b48b444a416114e6cbf60fe3b3fe42796180c230a355f2095cae75ed6` /
`d60693220a10c0e421ea59b3721d90304799a9fcc8b8f2d06e23cd1eb437eb8c`.

Original runtime_storage Vec-backed recipes still fail source analysis with the
ordinary installed standard declarations (unknown Vec/Vec::new). Their acceptance
remains with the authorized NC deferral; no array replacement or historical-time
denominator is used. RR05 remains open for failing root gates, integrated whole
cost/memory/service reconciliation and separately pending CI. The original fixtures remain unchanged. Their runner is
available in the [legacy checkout at be9ad49df](https://github.com/kagari-lang/kagari/tree/be9ad49df/benchmarks/lua-comparison/examples/runtime_storage).
The Compact runtime_storage commands cover [image sharing and reload](../benchmarks/examples/runtime_storage/main.rs)
with new phase boundaries. The historical rows record the original runner's
reclamation and MIR retention metrics.

### RR05 coalesced retirement requests and scalar entry

The next image adds one SessionStore-owned retirement notice shared with its
ExecutionOwners. Owner drop publishes abandonment then the notice; the idle
driver clears the notice before the original checked scan, preserving concurrent
requests. Quarantine forces scanning even without a notice. Finished handles
request no scan. Public native_scope now exercises cross-thread drop, exactly-one
then zero drain, and the retained sibling's original managed result. The existing
Runtime payload/control-waker fault and async retirement owners pass too.
Pure scalar entry also uses the existing builtin-payload predicate directly,
with terminal-state and per-argument cancellation checks; other types retain
full matching in one physical scope. This uses no managed-reference accessor.

The same ordinary release procedure (seven alternating pairs, 3/11 samples,
all 3,696 oracles validated) gives the following paired ratios. These are one
image's results; no earlier candidate's passing row is substituted. Build time
40.96 seconds is excluded. No build/test/Miri/profiler overlaps its timing.

| Case | Admission | Retirement | Full collection |
| --- | ---: | ---: | ---: |
| roots_1_tail_cancel | 1.2307 | 1.0373 | 0.1567 |
| roots_1_tail_complete | 1.2455 | 1.0000 | 0.1685 |
| roots_256_forward_cancel | 0.7930 | 0.4651 | 0.3112 |
| roots_256_forward_complete | 0.7913 | 0.4054 | 0.3078 |
| roots_256_random_cancel | 0.7921 | 0.5116 | 0.3078 |
| roots_256_random_complete | 0.7917 | 0.4534 | 0.3012 |
| roots_32_tail_cancel | 1.1406 | 0.9815 | 0.1649 |
| roots_32_tail_complete | 1.1448 | 0.9239 | 0.1724 |

All retirement and collection gates pass, as do all 256-root admission rows.
The four one/32-root admission rows still fail 1.05; RR05 remains open. This is
not an attribution of scalar matching versus the notification changes in
isolation. Larger populations benefit from avoiding repeated scans; small-root
fixed entry/park preparation still requires diagnosis. Exact selected body and
ordinary current inner-call behavior remain covered by the selected owned reload
and observer owners. Diagnostic allocation/capacity gates are separate and pending.

Candidate executable SHA-256: `3d0387c3f91e5c1d80832f7d35027484f488f0ce7d0335ca43dd38976239955a`.
Baseline image/environment/source-comparison method remain those recorded above.

### RR05 original-control allocation and reuse snapshots

Build separate images using the same build command plus `--features diagnostics`
and run the existing `--interpreter-only --execution-controls --diagnostics`
mode. The unchanged counting allocator and fixture own measurement: prepare the
Program and warm an independent Runtime outside counting, then include one entire
new Runtime lifetime, its load/setup and three live/empty churn cycles inside
counting. The outer host handle Vec is preallocated before counting; state this
shared fixed exclusion explicitly. Compilation/source artifact preparation stay
outside counting. The two diagnostic build costs are 33.48/37.41 seconds, excluded;
no latency claim uses these instrumented images.

Seven alternating fresh-process pairs use the same machine/toolchain/profile and
API-only control-source comparison above. For each case/process take the maximum
of three live snapshots and three empty snapshots before paired normalization;
retain setup and cumulative request counts separately. All 112 complete Runtime
lifetimes (336 churn cycles) reach zero net allocator bytes after teardown; the
second and third empty net-byte snapshots are equal in every case. These are
requested allocation bytes without allocator overhead, not RSS or a continuous
peak measurement. One setup snapshot is taken per independent Runtime, not three
separate setup lifetimes inside a process. No build, test, profiler or Miri overlaps
the diagnostic execution. A separate candidate preflight passes the same oracles
but is excluded from the seven-pair statistics.

Setup net requested-byte process medians are 1,453,768 / 1,459,751 bytes (old/new);
the paired ratio is 1.003984, below 1.10. Post-setup live/empty capacity deltas are:

| Case | Old live growth | New live growth | Old empty growth | New empty growth |
| --- | ---: | ---: | ---: | ---: |
| roots_1_tail_complete | 8,504 | 5,628 | 8,032 | 5,108 |
| roots_1_tail_cancel | 7,216 | 5,628 | 6,744 | 5,108 |
| roots_32_tail_complete | 109,784 | 99,344 | 94,680 | 79,604 |
| roots_32_tail_cancel | 108,496 | 99,344 | 93,392 | 79,604 |
| roots_256_forward_complete | 868,696 | 802,704 | 747,864 | 644,084 |
| roots_256_forward_cancel | 867,408 | 802,704 | 746,576 | 644,084 |
| roots_256_random_complete | 868,696 | 802,704 | 747,864 | 644,084 |
| roots_256_random_cancel | 867,408 | 802,704 | 746,576 | 644,084 |

All live/empty snapshot bounds pass B + max(0.10 B, 4096 bytes); the new post-setup
capacity deltas are smaller in every case. Setup remains separately bounded, so
its roughly 1.46 MB does not hide growth. Full live-net ratios range approximately
0.974-1.003 and full empty-net ratios 0.955-1.003. These results prove bounded
observed reuse and complete requested-byte teardown for this original workload.
They do not establish actual transient peak bytes, standalone or Vec/Map memory,
all managed workloads, GC step latency, or passing root admission throughput.
Those obligations remain at the GC register and RR05 owner.

Diagnostic executable SHA-256 identifiers:

- baseline: `bb1d87e3a5a629dd75b29a007ab42769ae129faaf85df26439be3fbf826e0087`.
- candidate: `a97cbb3903feab3b1d1ebb17d585ccd6828e1ab6d29632007749043d283b80a7`.

### RR05 checked parking and final ordinary root controls

A separate sampling probe extends the original one-root complete recipe for ten
seconds after warming, retaining the same Fixture::park/retire/collect and value/
readiness/drain assertions. It validates 3,153,287 cycles. After ROOT_PROFILE_READY,
macOS `sample PID 5 1 -file ...` records 3,636 main-thread samples in five seconds
at 1-ms intervals. The 1.90-second build is excluded. Ordinary workspace release,
M1 Max/macOS 26.6.2/Rust 1.99.1/default target and parallelism apply. No build,
other benchmark, diagnostics or Miri overlaps sampling. The temporary readiness/
repetition code is restored byte-for-byte before gate builds. Profile image SHA
is `4a0c352a3af1ddafaac868b46fcd645d92d544aae5bab7bb6a9c8d0cb31a480b`.
The trace shows costs across session creation, frame admission, execution and
parking; it does not isolate the RR00 regression or assign exact ns/function.
No sampling throughput is substituted for the frozen estimator.

Three ownership repairs reuse checked session/control loans and avoid allocating
an all-None resumed-link staging list. A bounded source query then recognizes
actual inline-only banks with the session's admitted revision as their sole
dependency, no Native source record, and valid frame banks. It reads no managed
pointer; data objects, ephemeral cells, additional computation dependencies or
larger states use the full existing physical graph walk. The strengthened existing
receiver-data owner requires actual parking to trap when a scalar frame's extra
application dependency privately retains a Host receiver. No static slot layout
or cached transitive admission replaces mutable-graph inspection. Real GC root
tracing, publication, current selection and retained-body semantics are unchanged.

The next control/storage reuse step removes repeated ID lookups within that
closed read. Finally, the idle retirement query acquire-loads its notification
before an exchange, avoiding writes when there is no work. A reported request
still exchanges before the original complete scan; quarantine forces a scan.
Cross-thread drain, fault cleanup, reload, observer, bank and parking owners pass.

The control-borrow image's four small admission ratios are 1.1598/1.1322 (one
cancel/complete), 1.1169/1.1198 (32 tail); all fail 1.05. The first inline-query
image passes one-complete at 1.0367, but fails one-cancel 1.0577 and 32-tail
1.0666/1.0648. Reusing checked control/storage passes 32-tail 1.0295/1.0346 and
one-complete 1.0376, but fails one-cancel 1.0588. These are distinct complete
comparisons after relevant code changes, not favorable reruns of unchanged code.

The final read-only-notice image builds in 38.49 seconds, excluded. Its seven
alternating fresh-process pairs validate every original value/cancellation/drain
oracle and all 3,696 samples, using the immutable archived ordinary RR00 image.
A rejected preliminary attempt had copied the old worktree's later diagnostic
build from its shared target path; its startup guard rejected throughput before
any candidate sample. It yields no comparison. Verify the archived baseline SHA
explicitly instead of trusting that shared target path. All images below use the
original three warmups/eleven samples and source/API preflight described above.

| Case | Admission ratio | Retirement ratio | Collection ratio |
| --- | ---: | ---: | ---: |
| roots_1_tail_cancel | 1.0198 | 1.0000 | 0.1567 |
| roots_1_tail_complete | 1.0383 | 0.9542 | 0.1586 |
| roots_256_forward_cancel | 0.7254 | 0.4476 | 0.3033 |
| roots_256_forward_complete | 0.7286 | 0.3915 | 0.2891 |
| roots_256_random_cancel | 0.7234 | 0.4955 | 0.2956 |
| roots_256_random_complete | 0.7220 | 0.4372 | 0.2888 |
| roots_32_tail_cancel | 1.0269 | 0.9432 | 0.1627 |
| roots_32_tail_complete | 1.0302 | 0.8884 | 0.1608 |

All 24 root control rows in this one image meet the unchanged 1.05 paired-median
threshold. Some individual pair ranges exceed it: one-cancel admission is
1.0000..1.0797 and one-complete 1.0000..1.0588. The estimator remains the frozen
median of paired process-median quotients; this is not a worst-pair or significance
claim. Ordinary call gates, diagnostic memory peaks, integrated active/sustained
GC, NC admission gaps and CI remain separate RR05 obligations.

Candidate ordinary root image SHA-256: `4a35d1fba351873307cf681ddc7adf7c16f1b01c0299a1f3d99c3446d2f3fd1b`.
RR00 remains `f301ce04a816696dab8bde2ce025cee86a9101062d0f084110d6d380ee22df8c`.

### RR05 ordinary call regression check

After the final root repair, build the unmodified ordinary core_calls integration
binary with `cargo test -p kagari-runtime --release --test core_calls --no-run
--locked --message-format=json`. The build takes 26.49 seconds, excluded. Copy the
reported image, verify the original frozen RR00 SHA, and run the same two ignored
owners through `--ignored --nocapture --test-threads=1` in seven alternating fresh-
process pairs. The original three warmups and eleven 10,000-call samples per route
and all result/callback oracles remain unchanged (1,540 validated samples).
No compilation, diagnostics, Miri, profiler or other measurement overlaps timing.
Machine/toolchain/profile/cache policy match the root record above.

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

All ten routes in this one image pass the unchanged 1.10 paired-median gate.
This rechecks the shared frame/control changes, independently of the 24 original
root controls; it does not replace diagnostic/GC gates or CI. The image SHA is
`56a1e16d42f6c6a3d7d10cc0048f567fbfd7b41790d774235581ee968b1837e6`;
RR00 remains `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`.
The root image is `4a35d1fba351873307cf681ddc7adf7c16f1b01c0299a1f3d99c3446d2f3fd1b`.
Both are built from the same current Runtime implementation. A sorted recursive
path/NUL/SHA-256 stream over all Runtime src/**/*.rs files (including the new
parking source) hashes to
`ae6d68e7653404d422c2310ef4535e49d14722bb54005036c404489caa589031`;
parking.rs itself hashes to
`bcf392af0000dc7258b9f1c761eac27af2264b4bdc869c02765fe9dc308f496c`.
These describe the uncommitted build inputs, not a fictional committed revision.

### RR05 allocator-event peaks and complete diagnostic lifetimes

The existing opt-in allocator now tracks peak net requested bytes at each
successful alloc/alloc_zeroed/realloc and deallocation event. `reset_peak` starts
a post-setup interval at current net bytes without resetting request/net totals;
the copied setup snapshot retains its preceding peak. The focused feature-enabled
counter test allocates then releases 8 KiB before any final snapshot, resets the
peak, then allocates/releases 4 KiB: it independently checks both transient peaks,
zero final net bytes and unchanged total requests/bytes. An initial default-feature
filter matched zero tests; only the later `--features execution-diagnostics`
exact one-test pass supplies this evidence. Workspace all-target Clippy and
additional Runtime all-target diagnostic-feature Clippy pass.

For matched diagnostics, start from a clean whole RR00 worktree and apply exactly
the same allocator source and peak/reset/replicate instrumentation there and in
the current harness. This is an explicit measurement-only overlay on RR00, not an
unmodified original binary or an old Runtime on a new collector. After normalizing
only the reviewed Runtime/RootedValue API port, require exact controls source
equality; allocator source is byte-identical. Keep the original hold program,
population/order/seed, park/retire/collect, result/cancellation and cleanup oracles.
Build both with the previous diagnostic command; builds take 34.81/42.25 seconds,
excluded. Archive images, actual dirty revisions/patch and source/lock hashes.
Restore the old source bytes after the comparison; its Git diff is then empty.

Each case/process measures three independent complete Runtime lifetimes, each with
three live/empty churn cycles. Take the maximum of those three lifetimes before
paired normalization, retaining request/net/peak fields from every sample. Seven
alternating fresh-process pairs validate all 336 Runtime lifetimes and 1,008 churn
cycles. Every teardown has zero net bytes, and repeated empty storage plateaus.
No build, test, Miri, profiler or competing measurement overlaps diagnostics.
The same preallocated outer Host handle Vec and source/artifact preparation are
excluded on both sides; Runtime construction/loading and its complete owned
allocation lifetime remain inside. The environment/cache/profile policy is the
M1 Max/Rust 1.99.1 record above. Diagnostics are not execution latency results.

Peak means successful allocator-event requested-byte ownership, not RSS, allocator
metadata/internal temporaries or total process/OS-stack memory. A realloc records
the new owned request after success; it cannot expose the allocator's internal
old/new copy coexistence. Runtime-owned separate replacement buffers are observed
while both are live. Setup peak is retained independently; full lifecycle peak is
the maximum of setup and post-setup peaks, including cleanup. This closes the
previous snapshot-only gap for the original root workload, within that definition.

Per-process-maxima medians are:

| Case | Old post-setup peak | New post-setup peak | Old whole-lifetime peak | New whole-lifetime peak | Old/new post-setup growth peaks |
| --- | ---: | ---: | ---: | ---: | --- |
| roots_1_tail_complete | 1,462,632 | 1,465,187 | 2,022,546 | 2,027,953 | 8,576 / 5,628 |
| roots_1_tail_cancel | 1,462,856 | 1,466,771 | 2,022,546 | 2,027,953 | 8,800 / 7,212 |
| roots_32_tail_complete | 1,563,912 | 1,558,903 | 2,022,546 | 2,027,953 | 109,856 / 99,344 |
| roots_32_tail_cancel | 1,564,136 | 1,560,487 | 2,022,546 | 2,027,953 | 110,080 / 100,928 |
| roots_256_forward_complete | 2,322,824 | 2,262,263 | 2,322,824 | 2,262,263 | 868,768 / 802,704 |
| roots_256_forward_cancel | 2,323,048 | 2,263,847 | 2,323,048 | 2,263,847 | 868,992 / 804,288 |
| roots_256_random_complete | 2,322,824 | 2,262,263 | 2,322,824 | 2,262,263 | 868,768 / 802,704 |
| roots_256_random_cancel | 2,323,048 | 2,263,847 | 2,323,048 | 2,263,847 | 868,992 / 804,288 |

Setup retained medians are 1,454,056 / 1,459,559 bytes; setup peak medians are
2,022,546 / 2,027,953 bytes. The setup peak paired ratio is 1.002768, below 1.10.
All setup/live/empty/post-setup/whole-lifetime peak bounds pass independently,
including B + max(0.10 B, 4096) for the applicable backing/peak rows; all seven
individual pairs also satisfy those bounds. For 256 roots, whole-lifetime peak
ratios are 0.9740-0.9746. These are original-control results, not Vec/Map or all
managed-program memory acceptance. Inherited collection-backed fixtures remain
with their separately named NC admission gap.

Diagnostic image SHA-256 identifiers:

- baseline: `ae1ceea29017f4f2bf80131d0f7b754e89eb6a6c80fa3d5bdb541ee248399583`.
- candidate: `cd41fb88f05b2b688f2d483ac632dd785dcd5c4c6939160e534eb1d9e10fe7f0`.

The peak counter, triple diagnostic replication and reset call are entirely
feature-gated measurement changes. They alter neither ordinary Runtime paths nor
the uninstrumented hold workload; the passing ordinary root/core images above
remain the measured latency evidence. No new latency is claimed for these images.

### RR05 final call allocation and preparation diagnostics

After ordinary timing, build the same core_calls owners separately with
`--features execution-diagnostics` and run both ignored measurement owners through
`--ignored --nocapture --test-threads=1`. The 30.06-s release build is excluded;
both owners pass all result/callback assertions. Machine, toolchain, default
target/parallelism and warm dependencies match the ordinary-call record. Ignore
all instrumented timing. The diagnostic image SHA-256 is
`2cf6d2119fb0c429ee31a258ef254366b0ec638cb6e0254a2f472c0ff31facfc`.

Whole warmed Host entry still allocates: empty/script/Native respectively request
25/27/29 allocations, zero reallocations and 1,256/1,292/1,644 bytes. These include
execution/control entry, result retention and teardown; zero Native call-local
cost does not mean zero complete Host-call cost.

| Internal route | One callback: allocations/reallocations/bytes | 10,000 callbacks: allocations/reallocations/bytes |
| --- | ---: | ---: |
| raw empty | 42 / 0 / 2,420 | 42 / 0 / 2,420 |
| raw scalar | 42 / 0 / 2,429 | 42 / 0 / 2,429 |
| typed empty | 42 / 0 / 2,420 | 42 / 0 / 2,420 |
| typed scalar | 42 / 0 / 2,429 | 42 / 0 / 2,429 |
| borrowed payload | 51 / 0 / 2,924 | 51 / 0 / 2,924 |
| script helper | 42 / 0 / 2,167 | 42 / 3 / 5,111 |
| owned String converter | 44 / 0 / 2,491 | 10,043 / 0 / 72,484 |

The borrowed route also requests 51/0/2,924 at zero loop callbacks: its actual
constructor and fixed outer entry own that cost. The owned converter intentionally
creates one Rust String per call. Script source growth makes three reallocations;
there is no zero whole-script allocation claim. The scalar/empty Native routes
have no allocation growth with callback count; RR04's closed warmed interval
independently observes zero allocator requests and zero Host registrations inside
the callback loop, avoiding attribution from these totals alone.

At 10,000 loop calls every route records zero call descriptors, fixed Native type
mappings, layout comparisons, environment allocations, metadata graph admissions
and method/interface/shared/operation preparation. Call selections are 10,000 and
admissions/returns 10,001, including the outer script frame. The borrowed route has
one additional constructor call. Whole-activation Host root registrations are one,
or three for the borrowed constructor route; they do not scale with callbacks.
Pending inline Native results still reserve real Unit source cells. Initialized
and reserved source/control/collector capacity remains in execution_usage; no
claim removes those bytes or treats the inline path as an untraced second store.

Reproduction, separate from ordinary latency measurements:

```text
cargo test -p kagari-runtime --release --test core_calls --no-run --locked --features execution-diagnostics --message-format=json
<reported diagnostic executable> --ignored --nocapture --test-threads=1
```

## RR04 internal leaf transitions and Native completion, macOS 2026-11-14

Uncommitted RR04 now keeps eligible scalar leaf calls/returns inside one paired
execution interval, using actual ExecutionFrame/FrameStorage and the shared
argument/return transactions. Native result validation no longer opens conversion
scratch solely for matching. Explicit scalar setters stage inline; managed and
encoded results retain their source cells. Builtin scalar matching consumes the
same carrier/domain predicate as scoped matching, preserving type provenance and
terminal-heap rejection. These are the established protocols, not a second engine.

Environment and frozen workloads match the adjacent admission record: M1 Max
arm64/32 GiB, macOS 26.6.2 (25G83), Rust 1.99.1 (58cf8f9c3, LLVM 23.1.1),
workspace release, no Runtime features, default Cargo target/parallelism, warm
dependencies. Five candidate builds take 31.94/34.15/40.35/37.89/27.72 seconds; build
costs are excluded and are not compared as compiler speedups. Each candidate is
copied and run against RR00 in seven fresh-process pairs with alternating order,
three warmups and eleven measured 10,000-call batches per route. All ten original
route/value/callback oracles pass (1,540 samples per comparison). No compilation,
diagnostics, profiler or competing measurement overlaps ordinary timing.

The last comparison, after consolidating duplicate return admission, reports process medians and
matched median quotients as follows:

| Route | RR00 ns/call | Candidate ns/call | Candidate/RR00 | Pair range |
| --- | ---: | ---: | ---: | ---: |
| core/empty | 3038.2 | 3304.3 | 1.088 | 1.070..1.144 |
| core/script | 3468.8 | 3716.6 | 1.071 | 1.064..1.124 |
| core/native | 6524.0 | 5202.2 | 0.790 | 0.756..0.826 |
| internal/script | 412.9 | 296.7 | 0.713 | 0.679..0.740 |
| internal/raw_empty | 501.3 | 488.8 | 0.970 | 0.941..1.002 |
| internal/raw_scalar | 521.0 | 566.1 | 1.083 | 1.048..1.103 |
| internal/typed_empty | 1594.5 | 705.0 | 0.442 | 0.427..0.453 |
| internal/typed_scalar | 3024.1 | 866.6 | 0.286 | 0.278..0.294 |
| internal/borrowed | 2435.2 | 1285.2 | 0.527 | 0.525..0.543 |
| internal/owned | 3217.4 | 1123.6 | 0.350 | 0.348..0.360 |

All ten routes in this one final image meet the unchanged 1.10 paired-median
gate. Individual pair ranges still exceed 1.10 for some routes; acceptance uses
the previously frozen median rule, not a worst-pair rule or a significance claim.
The preceding scalar-matching image failed core/empty at 1.107; do not combine
denominators from different candidates. The four preceding candidates' ratios for
core/empty, core/script, internal/script, raw_empty, raw_scalar respectively are:

| Candidate | core/empty | core/script | internal/script | raw_empty | raw_scalar |
| --- | ---: | ---: | ---: | ---: | ---: |
| Closed leaf transitions | 1.112 | 1.088 | 0.730 | 1.182 | 1.286 |
| Result validation without conversion scratch | 1.111 | 1.084 | 0.700 | 1.109 | 1.191 |
| Inline scalar completion | 1.096 | 1.078 | 0.712 | 1.032 | 1.138 |
| Inline builtin matching | 1.107 | 1.082 | 0.704 | 0.978 | 1.087 |

Each column is a separate paired RR00 comparison; these are not direct paired
attributions between candidates. Whole Host and internal execution stay separate.

Candidate executable SHA-256 identifiers in the same order as those steps and
inline matching and final return-admission steps:

- `cb826d41be2408981f3677e72b7966493538167a2f2bac33659f2ec8853fb7db`.
- `f8fd61df6b723cb06bd07127d19f1f8463da1d4e1e4b055f30fbf02372c8fc99`.
- `ec5aef5f7effb80d09ad05d39a7c8eacaaca8b78c64add13b22a47092db235a2`.
- `5f2f046343aba8d4581b3e5e8321382c29daecb9e66069e17ebc3dab51c61dbd`.
- `6a144de518b46cc49cefb67c19981a503959bd02d2b68cf6d54758853db5817f`.

Use the adjacent core_calls build/copy/seven-pair command and quotient method
unchanged. RR00 remains `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`.

Separate diagnostics after inline completion (before scope-free matching) report
Runtime/ResourceState/SessionState/ExecutionFrame/NativeCall sizes of
5,040/336/896/320/360 bytes. Contained headers are not independent allocations.
The Native source mark still reserves its Unit-initialized result cell and owns
body/application protection, even when inline staging does not write that cell.
No source-capacity reduction follows from skipping the scalar staging/read scopes.
Raw empty/scalar and typed-empty whole activations with one versus 10,000 callbacks
have identical allocator requests/bytes (42 allocations, zero reallocations,
2,420/2,429/2,420 requested bytes respectively); zero-call entry costs 40 allocations.
These are whole-entry totals, not zero-allocation Host calls. Each diagnostic run
records one Host root, zero mapping/descriptor rebuilds and 10,000 real calls plus
the root admission/return. The script activation's 10,000-call sample additionally
reports three reallocations/5,111 requested bytes versus zero/2,167 at one call;
no zero whole-entry script allocation claim is made. RR05 retains whole-cost
attribution. The isolated existing 1,000-call frame entry/return allocation control
passes with zero allocations/reallocations/deallocations/requested bytes after
using instruction slices to preserve its exact entry/publication boundaries.

This closes RR04's local ordinary-call latency gate. CI/platform evidence and
RR05 whole-cost/GC acceptance are separate obligations.

## RR04 closed-region admission, macOS 2026-11-14

Two separate paired runs measure the ordinary integration executable after scalar
tail implementation, then after consolidating closed-region admission. The second
change replaces repeated session/scope/frame checks and a separate source inspection
with one control admission and the actual paired bank/body admission. It introduces
no unchecked source accessor, cache or alternate execution protocol.

Environment: Apple M1 Max arm64/32 GiB, macOS 26.6.2 (25G83), Rust 1.99.1
(58cf8f9c35b355199727627d07ae34a4e2846d67, LLVM 23.1.1), workspace release,
no Runtime features, default Cargo target/parallelism and warm dependencies.
Warm builds take 24.59/24.66 seconds respectively, excluded from execution timing.
For each candidate, run seven fresh-process pairs against the frozen RR00 binary,
alternating process order. Each process executes the unchanged two ignored
core_calls owners, three warmups and eleven measured 10,000-call batches for each
of ten routes. All values/callback counts pass: 1,540 samples per paired run.
Compilation, diagnostics, profiler and other benchmarks do not overlap timing.
Preparation/installation/binding stay outside the existing timed intervals.

The following are the second run's median process medians and median paired
quotients. Quotients need not equal ratios of the displayed medians.

| Route | RR00 ns/call | Region admission ns/call | Candidate/RR00 | Pair range |
| --- | ---: | ---: | ---: | ---: |
| core/empty | 3093.7 | 3337.2 | 1.077 | 1.068..1.109 |
| core/script | 3534.4 | 4127.8 | 1.169 | 1.152..1.189 |
| core/native | 6654.3 | 5254.0 | 0.790 | 0.787..0.800 |
| internal/script | 422.5 | 685.1 | 1.622 | 1.554..1.681 |
| internal/raw_empty | 511.0 | 587.2 | 1.156 | 1.109..1.176 |
| internal/raw_scalar | 536.0 | 658.8 | 1.239 | 1.206..1.284 |
| internal/typed_empty | 1622.9 | 778.2 | 0.480 | 0.469..0.492 |
| internal/typed_scalar | 3085.8 | 962.6 | 0.312 | 0.304..0.318 |
| internal/borrowed | 2475.4 | 1339.4 | 0.543 | 0.536..0.551 |
| internal/owned | 3286.0 | 1170.7 | 0.357 | 0.353..0.366 |

The preceding post-tail candidate's paired medians in the same route order are
1.081, 1.198, 0.812, 1.749, 1.161, 1.260, 0.481, 0.315, 0.544, 0.356.
Its failed-route pair ranges are core/script 1.189..1.209, internal/script
1.713..1.766, raw_empty 1.140..1.172 and raw_scalar 1.233..1.270. Both candidates
fail these four denominators at the frozen paired-median ceiling of 1.10.
The separate runs are not a direct paired attribution of the consolidation's
speedup, especially for the smaller Native differences. No phase exit follows.

Executable SHA-256:

- RR00: `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`.
- Post-tail: `3efe1e43e9c6e52d28bd6bcafb11e1f3136aa5a5f6b36f6b636897b65637c7f9`.
- Consolidated region admission: `b52fac2601065229854bf2abb502e5be3732a055768240a7cd51f04a6ae844b2`.

Reproduce by building `cargo test -p kagari-runtime --release --test core_calls
--no-run --message-format=json`, preserving its emitted executable and alternating
it with the preserved RR00 executable seven times. Invoke each as
`core_calls --ignored --nocapture --test-threads=1`. Compute a process median
from each route's eleven ns/call samples, then the median of seven matched
candidate/RR00 quotients. Preserve distinct candidate images when rebuilding.

A separate macOS sample of the post-tail internal-call owner observes repeated
ManagedMemory/RootDriver scopes on the worker. The process covers all internal
routes and setup; waiting harness samples cannot be attributed to script calls,
and inlined call/return paths are not separately resolved. This is supporting
mechanism evidence, not a percentage or causal latency attribution. Source review
also confirms that same-execution body dependency reuse already exists. Remaining
diagnosis concerns repeated internal call/return transitions and dynamic admission,
not a missing body-root cache. Full CI/platform and RR04/RR05 acceptance stay open.

## RR04 uncommon frame pool, macOS 2026-11-14

The next uncommitted RR04 step moves optional method/initializer control from
every ExecutionFrame to a Runtime-owned reusable pool. A frame is 320 instead of
592 bytes, with an eight-byte private linear index. Ordinary calls allocate no
pool slots; explicit control cleanup also survives owned session detachment.
This remains an intermediate result: VM-space exhaustion, self-tail reuse and the
frozen latency gates are not complete.

Environment: Apple M1 Max arm64/32 GiB, macOS 26.6.2 (25G83), Rust 1.99.1
(58cf8f9c3, LLVM 23.1.1), workspace release, no Runtime features, default Cargo
target/parallelism and warm dependencies. Build the ordinary target once
(24.13 s, excluded), copy its emitted executable, then run seven fresh-process
triples against frozen RR00 and the immediately preceding direct-entry binary.
Rotate the six process orders. Each route has three warmups and eleven measured
10,000-call batches per process, with actual values/callback counts checked.
No compiler, diagnostics, profiler or other benchmark overlaps ordinary timing.
There are 2,310 valid samples. Displayed times summarize seven process medians;
ratios summarize their matched quotients, not ratios of the displayed totals.

| Route | RR00 ns/call | Direct-entry ns/call | Pool ns/call | Pool/RR00 | Pool/direct | Pool/RR00 pair range |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| core/empty | 3037.5 | 3265.6 | 3246.3 | 1.070 | 0.994 | 1.060..1.103 |
| core/script | 3467.2 | 4165.6 | 4093.5 | 1.182 | 0.985 | 1.170..1.244 |
| core/native | 6532.3 | 5365.8 | 5272.2 | 0.807 | 0.984 | 0.801..0.834 |
| internal/script | 421.3 | 751.5 | 715.4 | 1.702 | 0.952 | 1.670..1.726 |
| internal/raw_empty | 500.8 | 661.9 | 602.9 | 1.205 | 0.911 | 1.170..1.213 |
| internal/raw_scalar | 520.4 | 735.5 | 679.7 | 1.306 | 0.924 | 1.258..1.312 |
| internal/typed_empty | 1595.8 | 864.2 | 803.9 | 0.504 | 0.930 | 0.486..0.506 |
| internal/typed_scalar | 3022.7 | 1053.2 | 999.5 | 0.331 | 0.949 | 0.330..0.340 |
| internal/borrowed | 2434.0 | 1426.7 | 1381.1 | 0.568 | 0.970 | 0.567..0.587 |
| internal/owned | 3215.7 | 1262.7 | 1226.3 | 0.381 | 0.969 | 0.378..0.393 |

The paired-median 1.10 ceiling stays unchanged. Whole-Host script and internal
script/raw empty/raw scalar still fail it. This comparison measures the complete
layout/ownership step, not a proven attribution to cache lines or an individual
instruction. General call/source admission remains an architecture owner; no
typed-route win waives the remaining denominators.

Separate actual typed-empty diagnostics report 2,923 initialized/6,568 reserved
execution/source/control bytes, versus the preceding 3,195/7,656. Runtime inline
size rises from 4,976 to 5,024; ResourceState is 320, SessionState 880 and
NativeCall 336. These contained sizes are not independent allocations to add
together. The common callback has one physical 320-byte frame and one logical
32-byte Native record, with zero uncommon pool capacity.

The real parked-method lifecycle separately retains four 288-byte pool slots
(1,152 bytes). Its complete snapshot is 2,194 initialized/7,400 reserved bytes
while parked and 1,464/6,088 after owned retirement, stable across three fresh
activations. The pool is included even when every method/static owner has retired.
This is not a memory improvement claim for every uncommon-state workload or RSS.
Collector metadata, immutable code, managed payloads, allocator overhead and
external state remain separate. Existing frame-slot allocation controls retain
unchanged active/retired bank totals and zero-net teardown; they do not allocate
full ExecutionFrame records and cannot measure this header reduction themselves.
The scalar/array and script-window allocation contracts still report zero
allocations/reallocations/deallocations/requested bytes in their warmed boundaries.
Their incidental elapsed times and diagnostic timings are discarded.

Ordinary executable SHA-256 identifiers:

- RR00: `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`.
- Direct-entry: `c34320a384449444200cf1768950349f9b23376d6db9e4be25c9976c8f5bc7bb`.
- This pool implementation: `c64be31bba95f8200b75789e53aba3e61591a0fa1ff19a981b6a6e62258357da`.

Reproduce with the same core_calls build/copy/process commands in the adjacent
record, substituting these three ordinary binaries and rotating their order.
Compilation, installation and binding remain outside timed execution. The
diagnostic owners are:

```text
cargo test -p kagari-runtime --release --lib --features execution-diagnostics -- frame_storage_counts parked_method_control_reuses_after_session_detachment closed_observations_count_real_sources_and_do_not_allocate_backing_snapshots --include-ignored --nocapture
cargo test -p kagari-runtime --release --features execution-diagnostics --test core_calls internal_script_and_native_calls -- --ignored --nocapture --test-threads=1
```

These are local results, not Windows/Miri/full CI or RR04 final acceptance.

## RR04 direct selected Native calls, macOS 2026-11-14

This intermediate, uncommitted RR04 implementation adds one cleared execution
storage cache, directly invokes selected closed synchronous Native targets through
NativeCall, and establishes temporary preparation marks only for semantic
shared/closure/interface preparation. It removes the dead caller-pinned Native
table. It does not yet compact ordinary frames, implement VM-space exhaustion or
optimize self-tail calls, and it does not pass final acceptance.

Environment matches the entry record below: Apple M1 Max arm64/32 GiB,
macOS 26.6.2 (25G83), Rust 1.99.1 (58cf8f9c3, LLVM 23.1.1), workspace release,
no Runtime features, default Cargo parallelism/target and warm dependencies.
Build once (25.31 s, excluded), copy the emitted ordinary core_calls executable,
then run seven matched fresh-process triples against frozen RR00 and RR03.
Rotate through the six orders; every process runs three warmups plus eleven
10,000-call batches per route. Compilation, diagnostics, profiling and other
benchmarks do not overlap timing. All results/callback counts pass; 2,310 valid
samples. Each process is summarized by its eleven-batch median; displayed ns
summarize seven process medians, while ratios summarize the matched quotients.

| Route | RR00 ns/call | RR03 ns/call | RR04 ns/call | RR04/RR00 | RR04/RR03 | RR04/RR00 pair range |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| core/empty | 3040.3 | 3263.3 | 3275.7 | 1.078 | 1.007 | 1.058..1.104 |
| core/script | 3468.5 | 4151.7 | 4164.4 | 1.202 | 1.004 | 1.191..1.208 |
| core/native | 6525.1 | 5794.6 | 5356.3 | 0.820 | 0.924 | 0.810..0.834 |
| internal/script | 414.5 | 791.9 | 751.2 | 1.807 | 0.949 | 1.769..1.835 |
| internal/raw_empty | 499.4 | 1038.3 | 660.7 | 1.323 | 0.636 | 1.319..1.331 |
| internal/raw_scalar | 519.6 | 1147.0 | 734.4 | 1.413 | 0.640 | 1.411..1.416 |
| internal/typed_empty | 1592.9 | 1238.2 | 864.4 | 0.542 | 0.697 | 0.540..0.546 |
| internal/typed_scalar | 3015.6 | 1461.7 | 1052.8 | 0.349 | 0.720 | 0.347..0.355 |
| internal/borrowed | 2429.7 | 1867.0 | 1425.8 | 0.587 | 0.763 | 0.582..0.590 |
| internal/owned | 3216.9 | 1710.6 | 1261.5 | 0.392 | 0.738 | 0.391..0.395 |

The frozen paired-median 1.10 ceiling is unchanged. Whole-Host script and internal
script/raw empty/raw scalar still fail it. Direct selected Native removes a
measured cost relative to RR03, but faster typed/borrowed/owned routes do not
close other denominators. Ordinary frame admission and its uncommon-state storage
remain architecture work; no attribution of individual remaining cycles is made.

The separate diagnostic internal-call run passes with zero metadata graph
admissions and Native mapping rebuilds. Empty/scalar routes have one outer Host
registration, 10,001 admissions/returns and one outer argument transfer per
10,000 callbacks; internal script retains 10,001 argument transfers. Borrowed
setup has its distinct three registrations and extra construction call. Ordinary
raw/typed empty/scalar allocator requests are identical at 1 and 10,000 callbacks
(41 allocations, zero reallocations per outer execution). Zero callbacks uses
39 allocations, so the first Native activation still adds two fixed allocations;
this is no claim of zero whole-Host allocations. Actual owned conversion retains
its per-value allocation. Diagnostic timing is discarded.

The actual typed-empty callback has one full 592-byte ExecutionFrame and one
32-byte logical Native entry, versus two full frames before. SessionState grows
from 848 to 880 bytes; library Runtime stays 4,976 bytes after the earlier cache
addition (ResourceState 272; NativeCall 336). Execution/source/control initialized
backing is 3,195 versus entry's 3,691 bytes; reserved backing rises from 7,400 to
7,656, including four-slot frame capacity, logical control capacity and enlarged
session directory entries. All are included, not hidden behind the smaller
occupied frame count. Collector metadata, immutable code, managed payloads,
allocator overhead and external state remain separate; this is not a total-memory
or RSS improvement claim.

Ordinary executable SHA-256 identifiers:

- RR00: `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`.
- RR03: `a4aa4182a10f9486df698c89e58ed90afb9d44cd60c5c41cc8fd544b11e3f1bb`.
- This RR04 implementation: `c34320a384449444200cf1768950349f9b23376d6db9e4be25c9976c8f5bc7bb`.

Reproduce by building the ordinary target below, copying its reported executable
before a feature build, and running each of the three preserved binaries in each
rotated process order. Compilation/installation/binding costs remain outside each
timed batch; allocations and snapshots are distinct from ordinary latency.

```text
cargo test -p kagari-runtime --release --test core_calls --no-run --message-format=json
<copied ordinary executable> --ignored --nocapture --test-threads=1
cargo test -p kagari-runtime --release --features execution-diagnostics --test core_calls internal_script_and_native_calls -- --ignored --nocapture --test-threads=1
```

No Windows, Miri, full CI or RR04 final gate is inferred from this local result.

## RR04 entry paired calls, macOS 2026-11-14

The RR03 production graph cutover at `52ab7b58` now has matched call evidence
against the unchanged frozen RR00 executable. This is RR04 entry characterization,
not acceptance of the remaining compact-call/stack/tail work. The ordinary
core_calls target and script workloads remain the RR00 semantic owners.

Environment: Apple M1 Max arm64, 32 GiB, macOS 26.6.2 (25G83), Rust 1.99.1
(58cf8f9c3, LLVM 23.1.1), workspace release profile, no Runtime features, default
Cargo target/parallelism and warm dependencies. Build the ordinary target once,
copy the exact reported executable, then run seven paired fresh processes with
alternating RR00/RR03 order. Each of the ten routes has three warmups and eleven
10,000-call measured batches per process; results and actual callback counts are
checked. No compiler, profiler, diagnostic run or other benchmark overlaps timing.
There are 1,540 valid timing samples. Ordinary/diagnostic builds take respectively
24.43/24.12 s, excluded from execution timings. Diagnostic timings are discarded.

| Route | RR00 median ns/call | RR03 median ns/call | Paired median ratio | Pair ratio range |
| --- | ---: | ---: | ---: | ---: |
| core/empty | 3036.0 | 3260.7 | 1.071 | 1.041..1.081 |
| core/script | 3467.6 | 4155.3 | 1.196 | 1.192..1.202 |
| core/native | 6513.2 | 5815.1 | 0.894 | 0.881..0.900 |
| internal/script | 421.1 | 790.8 | 1.902 | 1.866..1.928 |
| internal/raw_empty | 500.2 | 1037.9 | 2.076 | 2.073..2.130 |
| internal/raw_scalar | 520.9 | 1144.9 | 2.199 | 2.156..2.269 |
| internal/typed_empty | 1595.5 | 1239.4 | 0.775 | 0.756..0.803 |
| internal/typed_scalar | 3021.4 | 1460.5 | 0.483 | 0.483..0.485 |
| internal/borrowed | 2432.8 | 1870.0 | 0.768 | 0.766..0.770 |
| internal/owned | 3217.3 | 1709.5 | 0.532 | 0.516..0.539 |

Medians first summarize eleven batches in each process; the displayed time is the
median of seven process medians and each ratio divides matched pair medians.
The frozen 1.10 latency ceiling remains unchanged: whole-Host script and internal
script/raw empty/raw scalar currently fail it. Faster typed/borrowed/owned routes
do not close those denominators. These are complete workload costs (including
loop/control and default GC), not isolated instruction or thunk costs.

A separate execution-diagnostics run records zero metadata graph admissions and
zero Native type-mapping rebuilds in each 10,000-call batch. Empty/scalar routes
have one outer Host registration and 10,001 call admissions/returns. The actual
typed-empty callback snapshot still contains two complete 592-byte frames;
execution/source/control buffers total 3,691 initialized/7,400 reserved bytes,
excluding separately reported collector metadata, managed/code payloads and
allocator/external overhead. Library Runtime/ResourceState/SessionState inline
sizes are 4,704/272/848 bytes and NativeCall is 336 bytes. Inline containment sizes
must not be added as independent allocations. The frame-slot diagnostic separately
measures FrameStorage=128 and FrameMark=96 bytes. Its controls do not allocate full
ExecutionFrame records, so their source-bank sizes are not whole-stack totals.

Source review identifies two different costs: source banks are recreated between
independent Host entries, while ordinary fallback calls still admit full frames
and Native pending/argument/result state. The first explains concrete outer-bank
allocation activity; it cannot by itself account for a roughly twofold internal
raw-call regression. RR04 must review those common-call responsibilities and
measure again. No individual cycle attribution or unmeasured speedup is claimed.

Reproduction keeps compilation outside timing:

```text
cargo test -p kagari-runtime --release --test core_calls --no-run --message-format=json
<copied RR00 binary> --ignored --nocapture --test-threads=1
<copied current binary> --ignored --nocapture --test-threads=1
cargo test -p kagari-runtime --release --features execution-diagnostics --test core_calls internal_script_and_native_calls -- --ignored --nocapture --test-threads=1
cargo test -p kagari-runtime --release --lib --features execution-diagnostics frame_storage_counts -- --ignored --nocapture
```

The ignored target/rr04/before images and paired samples are disposable; source,
method and results above permit reproduction. Frozen ordinary SHA-256 values:
RR00 `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`,
RR03 `a4aa4182a10f9486df698c89e58ed90afb9d44cd60c5c41cc8fd544b11e3f1bb`.
Current Cargo.lock SHA-256 is `0d0a20ec92a21c137ba955f0bfbc90816bec20fe117b8b52c2940241856749a3`.
Full CI, standalone/integrated GC denominators and final complete footprint gates
remain separate; these ten call routes do not substitute for them.

## RR00 Runtime and Native baseline, macOS 2026-11-12

This freezes the pre-migration implementation at `7b05d2ed` plus RR00's manual
workloads and opt-in counters. No execution/collector algorithm changes are
included. Source and semantic oracles are the existing
[core_calls target](../crates/kagari-runtime/tests/core_calls.rs), its
[internal workload](../crates/kagari-runtime/tests/internal_calls.rs) and
[script fixture](../crates/kagari-runtime/tests/fixtures/internal_calls.kgr).
The execution plan owns the finite migration inventory and acceptance selection.

Environment: Apple M1 Max, 32 GiB, macOS Darwin 25.6.0, aarch64-apple-darwin;
Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1, workspace release profile,
default Cargo parallelism. Ordinary measurement has no Runtime features; the
compiler dev dependency enables source preparation. Automatic collection retains
Runtime defaults (1024 logical units / 64 KiB attributed backing). No compilation,
profiling, diagnostic run or other benchmark overlaps ordinary timing. Inputs
and binaries are warm within each process; each process constructs fresh Runtime
state. This is a core-call baseline, not a sustainable GC or inherited PG gate.

Reproduce with:

```text
cargo test -p kagari-runtime --release --test core_calls --no-run
<reported-core_calls-binary> --ignored --nocapture --test-threads=1
cargo test -p kagari-runtime --release --features execution-diagnostics --test core_calls --no-run
<reported-diagnostic-binary> internal_script_and_native_calls --ignored --nocapture --test-threads=1
```

Build once, copy the reported executables and run seven ordinary processes
serially. Each row has three warmups then eleven measured batches of 10000 calls.
All 770 ordinary timing samples and their maxima are preserved in the local
ignored `target/rr00/frozen` images/logs; the workload and summary here permit
fresh reproduction without those files. Earlier exploratory images/logs remain
under `target/rr00/baseline`; they are not substituted for the frozen samples.
The final ordinary build took 23.32 s; diagnostic relinking took 2.30 s, excluded
from execution. The preparation rows below separately time provider construction
and source-to-bytecode, recipient installation/verification, and typed binding.
They are characterization, not a compilation regression gate.

Host rows retain the original whole-call workload: empty script, scalar script
forwarding, and typed Native forwarding. Internal rows execute one Host call
containing 10000 script or Native calls. They include loop/control, frame transfer,
polling and any automatic collection. Each Native callback executes one common
relaxed AtomicUsize increment; a separate before/after assertion checks its exact
count and the independent sum checks returned values. No callback is replaced by
an empty loop or optimized away. Raw callbacks use explicit codecs; typed scalar
uses NativeContext plus a tuple; borrowed reads a checked `&Point` payload; owned
converts the real seven-byte String each iteration. Borrowed creates one Point
per batch and owned materializes its String outside the inner loop, inside the
batch timer. They therefore include their real setup and conversion costs.

All times below are ns per useful call/iteration: each process takes its median
of eleven samples, then the summary takes the median of those seven medians.
Internal timings are not isolated thunk latency and are not subtracted from a
loop control. The range is across all 77 measured batches, not a p99 estimate.

| Route | Seven process medians (ns) | Median | All-sample min/max |
| --- | --- | ---: | --- |
| core/empty | 3112.7, 3135.1, 3061.3, 3069.6, 3040.1, 3046.1, 3130.1 | 3069.6 | 3032.1 / 3198.3 |
| core/script | 3507.3, 3509.5, 3552.0, 3526.3, 3530.4, 3472.9, 3475.8 | 3509.5 | 3464.9 / 3637.2 |
| core/native | 6622.6, 6613.2, 6535.4, 6569.1, 6654.3, 6587.9, 6597.3 | 6597.3 | 6516.0 / 6766.6 |
| internal/script | 421.2, 418.9, 409.5, 424.5, 424.4, 429.0, 425.0 | 424.4 | 409.2 / 438.2 |
| internal/raw_empty | 508.3, 499.4, 505.6, 509.8, 508.2, 501.1, 507.8 | 507.8 | 498.7 / 521.7 |
| internal/raw_scalar | 522.5, 521.0, 533.1, 528.9, 530.8, 530.9, 525.2 | 528.9 | 519.3 / 542.1 |
| internal/typed_empty | 1620.6, 1615.0, 1654.4, 1645.3, 1623.8, 1611.9, 1621.6 | 1621.6 | 1590.0 / 1687.8 |
| internal/typed_scalar | 3044.5, 3044.8, 3065.9, 3107.7, 3021.7, 3043.8, 3035.4 | 3044.5 | 3014.1 / 3166.4 |
| internal/borrowed | 2463.0, 2450.8, 2448.8, 2453.8, 2431.9, 2474.0, 2434.6 | 2450.8 | 2425.4 / 2510.6 |
| internal/owned | 3268.9, 3249.7, 3310.1, 3271.3, 3229.8, 3224.2, 3212.1 | 3249.7 | 3209.5 / 3969.5 |

Largest process-median spread is 4.76% (max/min minus one).
Freeze a **1.10 paired latency ceiling** for these ten rows before migration:
this exceeds twice the largest observed baseline variation rounded upward to a
whole percentage point. Compare seven alternating baseline/candidate process
pairs, normalize each candidate process median by its paired baseline first,
then take the median of ratios. All samples/maxima stay visible. Diagnose a
stable regression or a failed row at its real owner; never move the denominator
or average it away. The zero warm internal empty/scalar/borrowed allocation,
Host-root-registration and fixed-mapping-rebuild targets are separate hard goals;
owned conversions and outer Host entry are reported separately. Inherited GC
throughput/latency/memory gates remain at the GC acceptance owner.

Allocation counts below come from separate per-thread allocator runs after
warming. All reported reallocations are zero except borrowed/one (two).
Totals include the enclosing Host activation, real conversions, cleanup and any
service, so do not divide the total by 10000 and call it pure thunk cost.
Zero/one/10000 comparisons expose call-dependent work. Root release/collection
can straddle a measured boundary; requests are neither retained bytes nor leaks.

| Route | Calls | Allocation requests | Requested bytes |
| --- | ---: | ---: | ---: |
| core/empty | 1 | 37 | 1824 |
| core/script | 1 | 37 | 1824 |
| core/native | 1 | 102 | 4864 |
| internal/script | 10000 | 76 | 3784 |
| internal/script | 0 | 77 | 4784 |
| internal/script | 1 | 76 | 3784 |
| internal/raw_empty | 10000 | 76 | 3784 |
| internal/raw_empty | 0 | 76 | 3784 |
| internal/raw_empty | 1 | 76 | 3784 |
| internal/raw_scalar | 10000 | 76 | 3784 |
| internal/raw_scalar | 0 | 76 | 3784 |
| internal/raw_scalar | 1 | 76 | 3784 |
| internal/typed_empty | 10000 | 260721 | 13288784 |
| internal/typed_empty | 0 | 76 | 3784 |
| internal/typed_empty | 1 | 102 | 5048 |
| internal/typed_scalar | 10000 | 650721 | 31048784 |
| internal/typed_scalar | 0 | 76 | 3784 |
| internal/typed_scalar | 1 | 141 | 6824 |
| internal/borrowed | 10000 | 331056 | 16412364 |
| internal/borrowed | 0 | 88 | 4364 |
| internal/borrowed | 1 | 123 | 11412 |
| internal/owned | 10000 | 681044 | 32161784 |
| internal/owned | 0 | 76 | 3784 |
| internal/owned | 1 | 144 | 6903 |

Raw empty/scalar have 76 requests / 3784 bytes for zero, one and 10000 callbacks:
no observed internal-call allocation growth. Typed empty adds 26 requests at one
callback, typed scalar adds 65. Borrowed includes payload retention/mapping and
one real payload allocation; owned includes String copying. The larger 10000
batches include release-channel/collection work as well. This establishes targets,
not an assertion that per-call overhead is unavoidable.

The separately instrumented run adds counter overhead and an active-storage
snapshot. Its timings are discarded. Counters below cover one 10000-call batch,
including two outer root registrations and three outer type checks/mappings.
Native type mappings count entries to Runtime::native_type_argument (adoption,
identity mapping and resolution), not just successful allocations. Other fixed
binding/application preparation remains visible in the existing counters.

| Internal route | Host-root registrations | Conversion type checks | Native type mappings | Frame windows |
| --- | ---: | ---: | ---: | ---: |
| script | 2 | 3 | 3 | 10001 |
| raw_empty | 2 | 3 | 3 | 10001 |
| raw_scalar | 2 | 3 | 3 | 10001 |
| typed_empty | 20002 | 20003 | 20003 | 10001 |
| typed_scalar | 20002 | 50003 | 50003 | 10001 |
| borrowed | 30006 | 20005 | 20003 | 10002 |
| owned | 30002 | 50003 | 50003 | 10001 |

This source route still admits a Native frame/window for every ordinary call.
`frame/native.rs::invoke_prepared_native` has a separate caller-slot fast path;
its existence does not prove this workload uses it. RR02/RR04 must unify the real
source route without losing the existing fast path. Typed invocations add copied
root packs and repeated mapping work; zero NativePreparation events alone would
miss that cost. Ordinary script calls already use reusable scalar banks.

The aarch64 diagnostic reports Value=16 bytes, ExecutionFrame=392, Window=208,
SessionState=992, ResourceState=416 and Runtime=4112. These inline sizes overlap
containment and must not be summed as separate allocations. During typed-empty
callback execution there are two physical frames/windows, four occupied scalar
cells/initialization bits and one session. Their observed execution/root/control
Vec backing totals 2596 occupied / 7024 reserved bytes. After each batch, reserved
backing is 6992 (script/raw/typed empty), 7024 (typed scalar), 7376 (borrowed) and
7392 (owned). This includes the session directory (four 1000-byte slots), frame
directory, frame capacity, value banks, window directory/order, Host root table,
free lists and retained root value/metadata buffers. Frame scopes are included
in the active snapshot. This is broader than sizeof(frame), but excludes immutable
code, managed payloads, allocator overhead, root leases/release-channel allocations
and other Runtime caches. Requested allocator bytes above expose activity outside
those capacities; no total-RSS/whole-Runtime-memory claim is made.

Preparation observations (seven-process median, microseconds):

| Phase | Median | Min/max |
| --- | ---: | --- |
| provider + source compilation | 6346.7 | 6178.8 / 6526.5 |
| installation + verification | 3037.6 | 3019.6 / 3114.2 |
| bind script | 8.8 | 7.4 / 11.4 |
| bind raw_empty | 6.6 | 3.9 / 10.8 |
| bind raw_scalar | 6.0 | 3.5 / 8.5 |
| bind typed_empty | 6.3 | 3.5 / 8.4 |
| bind typed_scalar | 9.1 | 7.6 / 11.4 |
| bind borrowed | 9.7 | 6.7 / 19.0 |
| bind owned | 9.0 | 6.7 / 18.8 |

Frozen SHA-256: ordinary `dcad529e99a95332bce33e2883ee909136c3b9f144428bd80afcba985f669b7e`;
diagnostic `99e45b0c51f0964303f16a323f919f3cd7aca6688203ddcf8d9d00a636e5d155`;
Cargo.lock `d1c416d4b854249b9f5f02c636bd5c3f6de4b99c8660650a13b392a1d9c2d40f`.

No speedup, integrated collector acceptance or remote CI pass is claimed.

## Runtime consolidation core-call comparison, Windows 2026-11-11

CM00-CM04 compares baseline implementation `a656554a` with `03a9be95` plus the
CM04 synchronous default-context borrow cleanup. The candidate's production change
borrows the immutable default context instead of cloning the context left over
from the mutable SDK wrapper. Its existing context/cancellation/retained-result
contract passes. Frame layout, scalar dispatch and Native adapters are unchanged.

### Comparable preparation and reproduction

The frozen CM00 binary used the old raw loader, which verified/imported code into
the recipient Runtime's identity context. The migrated instruction-fixture helper
prepares VerifiedProgram in an independent context before loading. That is a
meaningful setup difference: detached code has recipient/product identity
correspondence even before any reload. A first comparison reported roughly 5-10%
Native-call differences, with large run variation. Instruction-pointer sampling
of the two child processes exposed identity-remapping work in the detached route;
this is not evidence of a new per-call version lookup. Scope and timing variability
prevent attributing that initial difference solely to crate consolidation.

For the matched comparison, build a detached worktree at `a656554a`, changing only
`crates/kagari-vm/tests/core_calls.rs` preparation to match the current helper:

```text
let context = DefinitionContext::new().unwrap();
let verified = VerifiedProgram::new(bytecode.into_unverified(), &context).unwrap();
let program = runtime.load_verified_program("core", verified).unwrap();
```

Here DefinitionContext is `kagari_common::identity::map::DefinitionContext` and
VerifiedProgram is `kagari_runtime::module::VerifiedProgram`. The baseline retains
its existing Vm construction/call path; no baseline production code changes.
Build its `kagari-vm --release --test library_measurements` target and the current
`kagari-runtime --release --test library_measurements` target separately, sharing
the repository's normal Cargo target/cache. Invoke each test executable with
`core_only_script_and_native_calls --ignored --nocapture --test-threads=1`.
Preparation, compilation, loading and typed binding remain outside timed calls.
This is a complete bound host call, not a lookup-only or inner-loop measurement.

Environment: Windows x64 MSVC, Intel Core i7-10700F (16 logical processors),
Rust 1.99.1 `58cf8f9c3` / LLVM 23.1.1, workspace release/default features and default
Cargo target/parallelism. All builds/tests finish before timing. Each child uses
one test thread, the same logical CPU 8 affinity and AboveNormal process priority;
these settings affect only the benchmark children. Runtime/binding caches are warm.
Each shape has three warm-up and eleven measured batches of 10,000 calls, plus a
separate allocation sample. No standard library is installed. Build costs were
excluded and were not benchmarked. Sampling runs are excluded from timing evidence.

The SHA-256 images are: frozen local-scope baseline
`3b4fcf44779781e2e9b71e5be5bed5fe3b81c2eb3f4856a3e367cfe4e548e635`,
matched detached baseline
`8ee65bc98f5b247655ea552e135344db4c2153e3212294316ec1deeef41a9e4b`,
and candidate
`cb1f1dfad0959fc5043853166c70f0c0b3c467f52b25e0b62a27bf8484ef6e7a`.
The source, preparation sketch and commands above reproduce the method without
requiring ignored local probe files; compiler/build paths can change image hashes.

### Observations and limits

Two sets of three sequential pairs alternate baseline/candidate order. The table
uses the median of each image's six run medians; percentages compare those medians.

| Shape | Matched baseline ns/call | Candidate ns/call | Observed change | Allocations / bytes, baseline -> candidate |
| --- | ---: | ---: | ---: | --- |
| empty | 5355.92 | 5324.29 | -0.59% | 38 / 1808 -> 37 / 1752 |
| script forwarding | 6101.51 | 6216.17 | +1.88% | 38 / 1808 -> 37 / 1752 |
| Native forwarding | 12630.21 | 12312.67 | -2.51% | 103 / 4688 -> 102 / 4632 |

Variation matters: paired changes span -18.18% to +9.92% for empty, -1.28% to
+7.25% for script and -4.14% to +6.38% for Native. Median paired changes are
+1.58%, +1.15% and +1.12%, respectively. The final three-pair confirmation has
baseline/candidate medians 5000.45/5078.21, 5726.98/5775.35 and
11694.14/11860.85 ns/call (+1.56%, +0.84%, +1.43%). Whole-process wall/CPU
observations also expose scheduling variation; no samples were silently discarded.
This bounded comparison did not reproduce a median regression above 5% with
matched preparation. It does not establish a speedup or eliminate machine noise.

Every allocation sample agrees: one fewer request and 56 fewer requested bytes per
call, zero reallocations, and matching deallocations. The old Vm default call creates
a fresh cancellation token; canonical Runtime uses its persistent invocation context.
The separate warmed scalar/array Native-boundary oracle still observes zero
allocator requests. These are whole-call/allocation observations, not RSS, compact
frame results, compiler throughput, whole-interpreter performance or restored NC
collection coverage. Current ownership and deferred work live in the
[Runtime map](architecture/runtime.md#single-runtime-and-preparation-boundary).

## Runtime detachment core-call comparison, Windows 2026-11-11

Compare D00 `17845d5f` with detached implementation `ccc7b25c`. Both use
`cargo test -p kagari-vm --release --test library_measurements core_only_script_and_native_calls -- --ignored --nocapture --test-threads=1`.
The D05 target was rebuilt before measurement, then executed alone after builds
and other tests finished. Build time (D05: 2m 35s incremental rebuild) is excluded
from timings. There are three warm-up batches and eleven measured batches of
10,000 calls per shape, plus one separate warmed allocation sample. Compilation,
loading and typed binding are excluded; each measured operation is a complete
bound SDK-style host call, including conversion, admission, execution and cleanup.
This is not a function-lookup-only or interpreter-loop measurement.

Environment: Windows x64 MSVC, Intel Core i7-10700F (16 logical processors),
Rust 1.99.1 `58cf8f9c3` / LLVM 23.1.1, workspace release profile/default features,
default Cargo target/parallelism, warm runtime/binding caches and one test thread.
All shapes run in one Runtime with only the application provider installed; empty
and script forwarding make no Native call. No stdlib is installed or composed
inside a timed call.

| Shape | D00 median ns/call | D05 median ns/call | Observed change | Allocations / requested bytes, both |
| --- | ---: | ---: | ---: | ---: |
| empty | 5254.03 | 4969.08 | -5.42% | 38 / 1808 |
| script | 6036.41 | 5836.64 | -3.31% | 38 / 1808 |
| native | 12484.13 | 12092.53 | -3.14% | 103 / 4688 |

All samples have zero reallocations; deallocations equal allocation requests.
The separately measured prepared scalar/array Native-boundary contract still
observes zero allocations; it excludes the host entry work measured here.
Allocation counts/bytes are unchanged, and this run shows no median-time regression.
Small timing differences are observations without statistical significance or a
causal speedup claim. The modest sample does not establish whole-language speed,
memory compactness, tail-call performance or restored collection-library coverage.
The [Runtime handoff](architecture/runtime.md#test-ownership)
records that separate integration boundary.

## Persistent HIR baseline, Windows 2026-11-07

Use the [frontend benchmark guide](frontend-benchmarks.md) for current AST same-lock
comparisons and HIR timing/allocation campaigns. AST comparisons no longer apply
Rowan migration budgets. This is a **candidate-only characterization**, not a
before/after speedup or a comparison with the older macOS experiment below.
Production analysis algorithms were unchanged.

This Windows baseline was recorded **before** the harness relocation from
`examples/` to `benches/`. The measurements, hashes and example-target identity below
remain historical, not newly measured bench-target results. Changed harness paths,
tooling and target fingerprints invalidate the old HIR runner archives for current
comparisons. Regenerate a baseline only during the next performance campaign; the
relocation needs neither a compatibility reader nor a full rerun.

### Environment and reproduction

- Intel Core i9-12900K, 16 physical / 24 logical CPUs; Windows 11 Professional
  10.0.26300, x86_64-pc-windows-msvc.
- Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`). Workspace
  release profile: optimization level 3, no debug info/assertions; HIR example
  features empty, dependencies resolved by the unchanged lockfile. Default Cargo
  parallelism/target; serial, single-threaded measurement processes.
- Base revision `3c8dedffbdd09fa838919045882e370dd0c46e35` plus the persistent
  benchmark patch. Source SHA-256:
  `dfadc9057627d2ff4166607a1e9e576ec7b68579699ae83371209497e2ad825c`.
  Harness SHA-256:
  `62cfe4408835546faed68567c8e3069136329dedb7dbfc5548567d4e542abdba`.
  Runner/tooling SHA-256:
  `621acf800fa94d6019d9614b21894053abdba316766b4265baa2979f3254884b`.
  Lock SHA-256:
  `b7e97eeadc9e6d58b129b207206e0f1e1d984984802804a56b7cf742fdfa98cd`.
- Each timing process discarded one complete suite warmup and then measured one
  suite using fresh databases per route. Catalog initialization was separate;
  provider analysis remained inside queries. Memory processes had no warmup and
  used a separate allocator-instrumented executable. OS caches were uncontrolled,
  with no affinity/frequency control. Builds and tests did not overlap measurement;
  background OS activity was not controlled.

Historical commands (see the [frontend guide](frontend-benchmarks.md#hir-commands-and-defaults)
for the current CLI and relocated bench targets):

```text
uv run python scripts/benchmark_hir.py --check --output target/hir-check-validated
uv run python scripts/benchmark_hir.py --output target/hir-baseline-current
```

The campaign's warm Cargo build took 2.072 s, excluded from all query samples.
Seven independent samples were collected for each of seven timing cases and three
size-96 memory cases. The outer command's 1,200 s limit interrupted the campaign
**after all 49 timing samples and 19 of 21 memory samples**. The two remaining
memory-only processes (generic and dependency, sample seven) were run separately
from the same archived image. Completion first verified all retained raw/sample
pairs, manifests, image hashes, source fingerprints and environment; it then
repeated whole-run validation and archive loading. No timing sample was resumed,
replaced or synthesized. The archive records the interruption. Allow more than
20 minutes for an uninterrupted campaign on this machine; a partial archive alone
is not an accepted baseline, and the runner has no general resume mode.

Source bytes for plain 24/96/384 were 3,137 / 12,497 / 50,221; generic bytes were
3,757 / 14,485 / 57,681. Dependency/96 used 7,578 bytes across five user modules.
All routes included 38 standard-provider modules with 594 provider functions;
user function counts were size + 1 (plain/dependency) or size + 4 (generic).
For the maintained source recipes, edits and hash framing, see
[`workloads.rs`](../crates/kagari-analyzer/benches/hir_baseline/workloads.rs).
The reported hashes belong to the historical example harness.

### Query measurements

All times below are **milliseconds, median ± MAD**, each from seven processes.
Cold means a fresh analysis database, not cold OS caches. Snapshot numbers exclude
provider installation and destruction; program checks follow a direct snapshot.
Staged numbers depend on earlier preparation in the same route and must not be
subtracted from independent direct measurements.

| Workload / functions | Direct cold snapshot | Unchanged snapshot |
| --- | ---: | ---: |
| Plain / 24 | 539.18 ± 4.27 | 139.03 ± 1.30 |
| Plain / 96 | 1,512.58 ± 11.63 | 139.87 ± 1.92 |
| Plain / 384 | 5,920.72 ± 57.96 | 139.39 ± 1.84 |
| Generic / 24 | 539.17 ± 7.70 | 138.91 ± 3.91 |
| Generic / 96 | 1,548.77 ± 26.29 | 140.99 ± 2.99 |
| Generic / 384 | 6,051.63 ± 64.46 | 139.07 ± 1.37 |
| Dependency / 96 | 650.14 ± 15.31 | 155.74 ± 1.97 |

| Size-96 workload | Declarations | Signatures after declarations | Snapshot after signatures | Direct-route program check |
| --- | ---: | ---: | ---: | ---: |
| Plain | 23.74 ± 0.35 | 84.84 ± 1.37 | 1,498.02 ± 14.27 | 18.67 ± 0.43 |
| Generic | 23.97 ± 0.23 | 84.74 ± 0.29 | 1,533.98 ± 13.91 | 19.43 ± 0.29 |
| Dependency | 24.76 ± 0.71 | 96.64 ± 2.47 | 623.71 ± 6.98 | 19.79 ± 0.36 |

| Edited/selected query | Median ± MAD | Observed min–max |
| --- | ---: | ---: |
| Plain/96 body-edited snapshot | 155.80 ± 0.49 | 155.31–160.80 |
| Dependency body-edited snapshot | 591.36 ± 8.97 | 564.36–600.33 |
| Dependency signature-edited snapshot | 571.79 ± 7.21 | 562.31–594.85 |
| Dependency selected body after declarations | 140.30 ± 5.79 | 133.05–155.40 |
| Dependency unchanged selected body | 130.58 ± 4.24 | 125.44–136.32 |
| Dependency signature-edited selected body | 132.91 ± 1.41 | 131.50–138.72 |

The unchanged selected query retained the same result `Arc` in all seven samples;
its reported one checked / zero reused bodies describe the **original result's
construction**, not another body check. Signature edits returned distinct results,
changed both consumers' inferred type from `i32` to `i64`, and preserved the old
snapshot's `i32`. Body edits additionally asserted old/new lowered literal and
checked scalar facts, not just changed source metadata.

Cached body facts did not eliminate query preparation. The measured `snapshot` and `body`
prepare declarations/signatures and body environments before deciding whether
retained file/body facts are compatible. See the baseline's
[`prepare_signatures`](https://github.com/kagari-lang/kagari/blob/3c8dedffbdd09fa838919045882e370dd0c46e35/crates/kagari-hir/src/analysis/signatures.rs#L315)
and [selected query](https://github.com/kagari-lang/kagari/blob/3c8dedffbdd09fa838919045882e370dd0c46e35/crates/kagari-hir/src/analysis/body.rs#L240).
This is not the current [query ownership contract](architecture/hir.md#query-work-reuse-and-publication).
For example, in the measured version an unchanged
`consumer_a::f0` can rebuild surrounding environments and then return the old `Arc`.
This explains why sharing and measurable warm latency can coexist; **which step
accounts for most of that latency remains unprofiled**. Do not infer isolated
checker cost by subtracting these independent medians. Optimization is outside
this infrastructure change.

### Snapshot lifetime and allocation measurements

Lifecycle timing sums nine measured operation blocks, excluding validation; it is
**not contiguous elapsed time**. All explicit checked-program/snapshot aliases are
released at the indicated boundary, followed by the analysis database.

| Size-96 workload | Measured block sum | Drop old aliases | Drop new aliases | Drop database |
| --- | ---: | ---: | ---: | ---: |
| Plain | 1,754.94 ± 39.34 | 3.26 ± 0.21 | 3.06 ± 0.38 | 12.11 ± 2.68 |
| Generic | 1,768.44 ± 17.93 | 4.48 ± 0.25 | 4.83 ± 0.48 | 11.91 ± 0.47 |
| Dependency | 1,266.90 ± 20.45 | 3.67 ± 0.15 | 3.19 ± 0.17 | 10.18 ± 0.61 |

The following table reports **median requested allocator bytes**, not RSS. Except
for baseline live bytes, byte rows are within-process deltas from the baseline
checkpoint. Reallocation contributes a successful request and an old-layout free.
Peak tracks logical live bytes, not allocator-internal realloc overlap.

| Size-96 lifecycle observation | Plain | Generic | Dependency |
| --- | ---: | ---: | ---: |
| Baseline live bytes (absolute) | 5,876,798 | 5,887,756 | 5,845,555 |
| Old snapshot/program live delta | 67,977,159 | 68,963,885 | 71,522,925 |
| Both snapshots/programs live delta | 98,027,228 | 99,992,936 | 103,647,919 |
| After old aliases released | 69,657,539 | 70,648,886 | 72,934,731 |
| After new aliases released | 45,981,657 | 46,886,988 | 47,744,219 |
| After database released | 14,519 | 16,507 | 2,050 |
| Peak live delta | 98,964,366 | 100,934,922 | 103,649,379 |
| Cumulative requested-byte delta | 6,638,135,485 | 6,690,986,163 | 4,555,595,246 |
| Successful request-count delta | 34,662,396 | 35,126,259 | 24,374,646 |

For both-snapshot live deltas, MAD was 2,064 / 32,992 / 4,496 bytes respectively;
final live deltas were identical across each family's seven samples. Source backing,
shared catalog and process facilities remain alive at the final checkpoint: the
nonzero residual is not a leak assertion. Database-owned facts explain why caller
release is not complete reclamation. Cumulative allocation is churn across the
whole instrumented lifecycle, not simultaneously retained memory or speed evidence.

### Validity and limits

All 70 samples passed manifest, semantic, timing and allocation-accounting checks.
Summary output flagged 26 of 220 timing metrics with MAD above 10% of their median,
mostly installation, lookup, source-edit and destruction blocks; plain database/new
alias destruction and generic lifecycle program-check noise also remain visible.
The large generic cold snapshot ranged from 5,965.08 to 6,895.65 ms despite its
smaller MAD. These samples are descriptive, not significance or regression-budget
claims. Raw vectors/ranges remain in the local archive; this section retains the
method, representative results and limitations independently of ignored files.

A separate same-implementation plain/24 pilot exercised one-sample baseline
archival, two fresh AB/BA pairs for timing and memory, and saved-only comparison.
Both comparison paths passed validation; low sample counts were correctly flagged,
and saved-only output was explicitly unpaired. This is tooling validation, **not
speedup evidence**. Workspace Clippy, focused HIR cache/snapshot contracts and
benchmark correctness checks are separate from performance measurement; complete
workspace tests and other platform/backend matrices remain CI scope.

## HIR architecture and candidate filtering, macOS 2026-11-06

### Ownership change and workload

The architecture comparison uses `2c1fcf9b` (HA0) and `188ac472` (HA3).
HA3 separates checker workspace from retained facts, shares normalized signature
contracts, and admits a fixed dependency closure for per-body elaboration and
instance planning. Temporary expanded bodies are dropped with their MIR builder.
The [HIR guide](architecture/hir.md) owns those contracts; these measurements do
not imply a general incremental-compilation improvement.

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

Each sample installs the same shared providers into a fresh `AnalysisDatabase`.
Time these operations in order, retaining the database caches between steps:

```text
declarations(source_snapshot)
signatures(source_snapshot)
snapshot(source_snapshot) -> retain old analysis snapshot
old_snapshot.check_program(root) -> retain checked program
CheckedCompilation::from_program(checked) -> admitted input [HA3 onward]
lower_program_to_mir(input) -> consume/drop MIR and admitted input
snapshot(unchanged source_snapshot) -> consume/drop warm query
replace first "x + 0" with "x + 9" in an Overlay
snapshot(edited source_snapshot) -> retain new snapshot
```

The HA0 compiler receives its checked program directly. `MIR` time below includes
HA3 admission, elaboration, planning, verification and input destruction, so that
its scope matches HA0's whole compiler call. The total is the sum of these measured
stages, excluding diagnostic/assertion bookkeeping between them. Admission is additionally timed inside
that interval; elaboration, instance planning and MIR emission are not separately
isolated in these results. Each sample requires empty diagnostics, one rechecked
body after editing, 95/97 reused bodies and 1,824/2,117 root expression nodes
(plain/generic). The whole closure includes provider analysis: this is not a
measurement of only 96 user functions.

Temporary compiler examples were built with
`cargo build -p kagari-compiler --example hir_profile --example hir_memory --release`
and their executables run directly. Use the API sequence and generation rules above
to reconstruct the driver; temporary source/log files are not documentation inputs.
For timing, each fresh process runs two samples and discards the first as warmup.
Run seven process pairs per workload, alternating revision order on each pair.
Medians and median absolute deviations (MAD) use the seven retained samples.

### Architecture comparison

| Stage, ms (median ± MAD) | Plain HA0 | Plain HA3 | Generic HA0 | Generic HA3 |
| --- | --- | --- | --- | --- |
| Declarations/parse/lower/import | 18.954 ± 0.067 | 18.839 ± 0.196 | 18.905 ± 0.086 | 18.669 ± 0.032 |
| Signatures | 84.337 ± 0.635 | 85.325 ± 0.412 | 84.274 ± 0.148 | 83.914 ± 0.188 |
| Snapshot/body checking | 4,064.276 ± 7.245 | 4,078.070 ± 6.062 | 4,272.194 ± 20.901 | 4,291.671 ± 11.738 |
| Checked-program gate | 10.826 ± 0.155 | 9.299 ± 0.051 | 10.980 ± 0.040 | 9.716 ± 0.130 |
| MIR, including admission | 317.989 ± 0.463 | 308.177 ± 1.005 | 318.746 ± 3.254 | 307.478 ± 0.587 |
| First declarations through MIR | 4,498.285 ± 6.858 | 4,499.828 ± 5.508 | 4,710.951 ± 31.373 | 4,711.124 ± 12.531 |
| Warm snapshot | 129.790 ± 0.394 | 129.916 ± 1.295 | 128.485 ± 0.272 | 128.050 ± 0.373 |
| Single-body edit snapshot | 173.145 ± 0.422 | 173.609 ± 1.025 | 174.475 ± 0.531 | 174.012 ± 0.375 |

First declarations through MIR has paired median changes of +0.14% (plain) and
+0.00% (generic), with ranges −0.25%..+0.46% and −1.28%..+1.11%. Neither crosses
the predeclared 5% regression investigation threshold. Small stage differences
are not evidence of a general speedup.

Memory uses a separate executable and seven alternating pairs, one fresh-database
sample per process with no warmup. Its `System` allocator wrapper counts successful
allocation requests and live/peak requested bytes; `realloc` uses the wrapper's
default allocate/copy/free implementation. Counts therefore depend on this wrapper,
and are not production allocator syscall counts. Timings from this instrumented
executable are excluded from speed comparisons. Byte values subtract live bytes after provider construction, root-source creation
and empty analysis-database creation, before installing providers into that database.
They are neither RSS nor allocator-reserved pages.

| Requested bytes or requests (median ± MAD) | Plain HA0 | Plain HA3 | Generic HA0 | Generic HA3 |
| --- | --- | --- | --- | --- |
| Peak bytes | 111,605,799 ± 33,608 | 101,694,078 ± 30,048 | 113,190,914 ± 2,992 | 103,636,193 ± 2,800 |
| Old/new snapshots and checked program retained | 76,230,676 ± 21,752 | 75,386,300 ± 20,248 | 78,085,383 ± 1,264 | 77,241,819 ± 2,112 |
| After dropping old snapshot and checked program | 46,004,262 ± 10,552 | 46,122,554 ± 9,800 | 46,894,595 ± 632 | 47,013,711 ± 1,056 |
| After dropping new snapshot and analysis DB | 13,792 ± 0 | 13,792 ± 0 | 15,780 ± 0 | 15,780 ± 0 |
| Successful allocation requests | 133,316,817 ± 375 | 132,926,369 ± 311 | 139,803,909 ± 198 | 139,414,125 ± 651 |

Peak requested bytes fall by paired medians of 8.91%/8.47%; old/new retained bytes
fall by 1.13%/1.11%. After dropping the old snapshot, retained bytes increase by
0.24%/0.23%, below the investigation threshold. The final residual includes the
source database, output and shared process facilities; it does not establish a leak.

### One bounded candidate experiment

The retained candidate is `491f7057` (HA4), compared with `188ac472` (HA3).
The measurement uses the production guard plus temporary drivers; subsequent
documentation changes do not change its algorithm.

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

Before implementation, acceptance was fixed at at least 10% lower snapshot/body
median time in **both** workloads, beyond paired noise, with no greater-than-5%
significant regression in end-to-end time or retained bytes. Allocation reductions
are supporting evidence, not a replacement target. The comparison uses the same
seven-pair protocol against saved uninstrumented HA3 binaries.

| Stage, ms (median ± MAD) | Plain HA3 | Plain candidate | Generic HA3 | Generic candidate |
| --- | --- | --- | --- | --- |
| Declarations/parse/lower/import | 18.626 ± 0.062 | 18.757 ± 0.157 | 18.701 ± 0.094 | 18.787 ± 0.050 |
| Signatures | 84.114 ± 0.407 | 70.593 ± 0.235 | 84.003 ± 0.119 | 70.954 ± 0.798 |
| Snapshot/body checking | 4,058.279 ± 22.204 | 1,095.996 ± 11.077 | 4,260.632 ± 8.613 | 1,121.256 ± 4.901 |
| Checked-program gate | 9.398 ± 0.103 | 9.414 ± 0.219 | 9.780 ± 0.113 | 9.694 ± 0.152 |
| MIR, including admission | 309.210 ± 3.029 | 110.086 ± 0.827 | 308.613 ± 2.132 | 112.803 ± 0.309 |
| Admission alone (included above) | 0.338 ± 0.009 | 0.327 ± 0.002 | 0.335 ± 0.005 | 0.333 ± 0.006 |
| First declarations through MIR | 4,479.793 ± 26.076 | 1,307.807 ± 10.373 | 4,684.565 ± 7.697 | 1,333.315 ± 6.026 |
| Warm snapshot | 129.819 ± 0.949 | 112.659 ± 0.105 | 128.672 ± 0.781 | 112.234 ± 0.488 |
| Single-body edit snapshot | 172.883 ± 1.342 | 126.146 ± 0.422 | 175.125 ± 0.738 | 126.552 ± 0.176 |

| Requested bytes or requests (median ± MAD) | Plain HA3 | Plain candidate | Generic HA3 | Generic candidate |
| --- | --- | --- | --- | --- |
| Peak bytes | 101,661,486 ± 1,968 | 101,692,478 ± 2,544 | 103,608,049 ± 3,824 | 103,639,033 ± 32,792 |
| Old/new snapshots and checked program retained | 75,364,356 ± 1,312 | 75,385,356 ± 1,696 | 77,223,179 ± 2,888 | 77,243,467 ± 21,464 |
| After dropping old snapshot and checked program | 46,111,906 ± 656 | 46,122,266 ± 848 | 47,004,207 ± 1,040 | 47,014,535 ± 10,592 |
| After dropping new snapshot and analysis DB | 13,792 ± 0 | 13,792 ± 0 | 15,780 ± 0 | 15,780 ± 0 |
| Successful allocation requests | 132,926,363 ± 304 | 39,180,431 ± 271 | 139,414,154 ± 304 | 39,671,360 ± 335 |

The candidate is retained. Snapshot/body time falls by paired medians of 73.36%
(plain, range 72.61%..73.65%) and 73.81% (generic, range 73.49%..74.43%).
First declarations through MIR falls by 71.17%/71.55%. Both workloads exceed the
fixed 10% body-time target across every pair. Retained-byte changes remain within
±0.07%, well below the 5% investigation threshold; allocation requests fall by
70.53%/71.54%. Avoiding transient preparation does not significantly change retained
storage. These gains are workload-specific, include provider work and say nothing
about runtime execution, cold Rust builds or an arbitrary source corpus.

The bounded-search contract test covers mismatching trait identity/arity with exact
zero/one candidate limits, generic matching, ambiguity and depth exhaustion.
Selected HIR tests cover cancellation publication, foreign trait identities,
caller assumptions, associated types and aliased calls; a compiler cross-module
generic alias case also passes. Workspace all-target Clippy, structure/fmt and
strict HIR rustdoc pass locally. Full workspace/feature/backend/platform tests
remain CI-only and were not run for this report.

Deterministic cancellation tests separately interrupt ordinary visits, solver
constraints, trait candidates, constants, cache comparison and publication. Ordinary
statement/expression polling batches are bounded at 64 visits; tests retain the old
cache identity/source and reject interrupted publication. This establishes progress
and cleanup contracts, not a hard wall-clock cancellation latency. Physical body
storage, general inference algorithms and R8's finer invalidation remain unchanged.

## Independent comparison lookahead, 2026-11-06

These measurements predate integration into `refactor/hir-architecture`; they
do not measure the reconstructed HIR pipeline on that branch.

The syntax/HIR contract repair bounds speculative angle-group scanning at tokens
that cannot belong to type arguments, including statement terminators. The parser
still owns the immutable lexical input; ordinary type parsing owns AST fields and
diagnostics. No retained cache or second semantic type parser was added.

Before: `76ef0798767920649152dbbe235a0ea70bf8e21c`. After: the local
`fix/syntax-hir-review-contracts` repair at `e027d2a0` of
[`skip_angle_group`](../crates/kagari-syntax/src/parser/grammar/signature.rs).
Generate each source with
`format!("fn f(){{ {} }}", format!("val z = x {op} y; ").repeat(count))`,
where `op` is `<` or `>`. Construct `SourceFile` outside timing. Take three serial
samples of `parse(&source, ParseOptions::default(), &Default::default())`, including
lexing and AST construction, stopping before diagnostics checks and `Parse` drop.
All inputs parsed without diagnostics. Medians in milliseconds:

| Statements | Source bytes | Before `<` | After `<` | Before `>` | After `>` |
| --- | --- | --- | --- | --- | --- |
| 500 | 7,510 | 3.689 | 0.418 | 0.431 | 0.393 |
| 1,000 | 15,010 | 13.876 | 0.794 | 0.745 | 0.802 |
| 2,000 | 30,010 | 53.020 | 1.555 | 1.471 | 1.513 |
| 4,000 | 60,010 | 207.392 | 3.159 | 3.048 | 2.955 |

Both runs used Windows x64, Intel Core i9-12900K, Rust
`1.99.1 (58cf8f9c3 2026-10-13)`, default features, workspace test profile inheriting
dev `opt-level=1`, default build parallelism and default `target`, with cached
dependencies and no concurrent Cargo work. The temporary integration probe ran as
`cargo test --locked -p kagari-syntax --test review_lookahead_timing -- --nocapture`;
its compilation took 0.49 seconds before and 0.63 seconds after, excluded from the
parse samples. The probe was removed after recording its method and results here.
These are short serial measurements of this workload, not whole-compiler speed
claims or confidence intervals.

The retained
[work-bound test](../crates/kagari-syntax/src/parser/grammar/signature/tests.rs)
uses 1, 16, 256 and 4,000 independent `x < y;` expressions. One probe per comparison
visits exactly three lexical records after `<` (including trivia) and stops at
that statement's semicolon. This establishes local work for the repaired case;
[comma-separated ambiguous prefixes](review.md#ambiguous-comma-separated-comparison-lookahead)
remain outside a global linear-time claim.

## Line-index newline search, Windows 2026-11-05

At `c47e3df6`, a bounded experiment replaces only the newline search in
[`LineIndex::new`](../crates/kagari-source/src/line_index.rs) with
`for offset in memchr_iter(b'\n', text.as_bytes())`. The CRLF end adjustment,
initial start, final end, push order and vector growth strategy remain unchanged.
The prototype uses memchr 2.8.3 with default features; this version was already
in Cargo.lock but was not a direct kagari-source dependency. Production files,
manifests and lockfile were restored after measurement. No dependency or scanning
policy change is adopted by this report.

Ownership is already appropriate: `SourceFile::new` builds one immutable physical
line index, and inline module views share it through `Arc<SourceContent>`. This
experiment changes local byte search, not source ownership or parser execution.
The [memchr 2.8.3 documentation](https://docs.rs/memchr/2.8.3/memchr/) describes
byte-oriented searches and default-feature runtime SIMD detection on x86_64.
Searching ASCII LF preserves UTF-8 boundaries; CRLF handling still belongs to
LineIndex. This is a library primitive replacement, not a custom SIMD algorithm.

### Environment and timing scope

Intel Core i7-10700F, 16 logical CPUs, Windows 10 build 19045, x86_64 MSVC;
Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`). Workspace
release profile, default features and build parallelism, one measurement thread,
no affinity/frequency controls. RUSTFLAGS, CARGO_ENCODED_RUSTFLAGS,
CARGO_PROFILE_RELEASE_LTO and CARGO_PROFILE_RELEASE_CODEGEN_UNITS were unset.
Builds used `cargo build --offline --release -p kagari-source --example <probe>`
with temporary examples; compilation and correctness checks are outside timing.
Input strings are prepared once and resident; code, allocator and data are warm.
This is neither cold startup nor disk IO measurement.

An initial experiment builds separate baseline and candidate images from the
actual production constructor, then runs seven alternating process pairs with
three warmups and eleven samples each. Each timed iteration constructs and drops
either `LineIndex::new(black_box(text.as_str()))` or
`SourceFile::new("bench.kgr", black_box(text.as_str()))`, passing the result to
`black_box` before destruction. SourceFile therefore includes text/name copying,
identity and Arc creation. A corpus iteration processes every file separately.
Batch sizes double until the baseline calibration reaches 3 ms, then target
10 ms per sample. Initial images calibrate independently.

That experiment's A/A control has substantial drift: the corpus SourceFile
candidate/control paired ratio ranges from 1.0334 to 1.7989 despite identical
binaries, and the index ratio ranges from 1.1068 to 1.5042. Its observed corpus
SourceFile ratio of 0.8796 is not accepted as a stable end-to-end improvement.
Several synthetic rows also fluctuate or reverse. Do not infer parser speedups
from this noisy whole-SourceFile diagnostic.

The follow-up isolates index construction in one executable: the production
baseline and a module copy of the candidate constructor share the same harness.
It runs seven fresh processes, three warmup batches per implementation, and
21 adjacent sample pairs per workload, alternating baseline/candidate order on
every pair. Both use the same batch count calibrated from the baseline to 10 ms;
the faster candidate is deliberately allowed shorter batches. Timing includes
allocation and destruction, not only scanning. Results can include code-generation
and allocator effects; they do not identify an isolated instruction cost.
Three additional A/A processes use the baseline constructor in both slots.
The full experiment takes 83.3 s for separate images and 52.1 s for paired indexing.

For reproduction, the core timed body is sketched below (setup omitted):

```text
let start = Instant::now();
for _ in 0..iterations {
    for text in texts {
        // Run the original or candidate constructor in alternating batches.
        drop(black_box(LineIndex::new(black_box(text.as_str()))));
    }
}
let ns_per_iteration = start.elapsed().as_secs_f64() * 1e9 / iterations as f64;
```

The candidate is the original constructor with the loop substitution above and
the enclosing `if byte == b'\n'` removed. No pre-count, reserve, reuse, density
heuristic or parallel scanning is added. Use the workload recipes below and the
sampling/calibration policy above; raw local files are not required to define
the experiment.

### Inputs and paired index results

`line` is the following 77-byte UTF-8 string, including its final LF:

```text
fn sample(value: i32) -> i32 { value * 17 + 42 } // source indexing workload
```

| Workload | Recipe | Bytes | Indexed lines |
| --- | --- | ---: | ---: |
| empty | Empty string | 0 | 1 |
| tiny | `x` | 1 | 1 |
| small | `fn main() -> i32 {\n    42\n}\n` | 28 | 4 |
| lf_medium | `line.repeat(900)` | 69,300 | 901 |
| lf_large | `line.repeat(14_000)` | 1,078,000 | 14,001 |
| crlf_large | lf_large with LF replaced by CRLF | 1,092,000 | 14,001 |
| utf8_large | `"// 中文 😀 café\r\n".repeat(50_000)` | 1,100,000 | 50,001 |
| no_newline | `"x".repeat(1_048_576)` | 1,048,576 | 1 |
| long_lines | `("x".repeat(4095) + "\n").repeat(256)` | 1,048,576 | 257 |
| short_lines | `"x\n".repeat(32_768)` | 65,536 | 32,769 |
| dense_newlines | `"\n".repeat(65_536)` | 65,536 | 65,537 |
| syntax_corpus | All 48 direct `.kgr` children of `examples/syntax`, sorted by path, read as checked out at c47e3df6 | 37,472 | 1,235 |

Times are medians of seven process medians, in microseconds per complete workload.
Each process ratio is the median of its 21 adjacent candidate/baseline sample
ratios; the displayed ratio is their median, not the quotient of rounded times.
The range contains all seven process ratios. A/A is the corresponding median
over three control processes.

| Workload | Original us | memchr us | Paired ratio | Process ratio range | A/A ratio |
| --- | ---: | ---: | ---: | --- | ---: |
| empty | 0.098 | 0.099 | 1.0067 | 1.0055..1.0179 | 0.9969 |
| tiny | 0.099 | 0.100 | 1.0098 | 1.0035..1.0217 | 0.9938 |
| small | 0.705 | 0.707 | 1.0038 | 0.9935..1.0065 | 1.0006 |
| lf_medium | 39.042 | 8.241 | 0.2111 | 0.2071..0.2114 | 0.9973 |
| lf_large | 679.613 | 193.747 | 0.2825 | 0.2784..0.2923 | 1.0003 |
| crlf_large | 687.915 | 189.667 | 0.2752 | 0.2654..0.2911 | 0.9979 |
| utf8_large | 833.292 | 505.500 | 0.6208 | 0.5816..0.6708 | 0.9880 |
| no_newline | 463.086 | 17.823 | 0.0382 | 0.0378..0.0389 | 1.0009 |
| long_lines | 473.911 | 22.314 | 0.0476 | 0.0471..0.0481 | 1.0022 |
| short_lines | 165.987 | 253.079 | 1.5029 | 1.3258..1.6703 | 0.9980 |
| dense_newlines | 445.072 | 656.067 | 1.4537 | 1.4002..1.5080 | 0.9963 |
| syntax_corpus | 80.090 | 62.825 | 0.7841 | 0.7798..0.7924 | 0.9990 |

All individual A/A process median ratios in the paired experiment are within
0.9669..1.0115. This supports the direction of the ordinary-source improvements
and dense-newline regressions; sub-percent small-file changes are not useful wins.
The real corpus reduces index construction time by 21.6%, ordinary large LF/CRLF
inputs by about 72%, and long sparse-newline inputs by about 95%. The workloads
with one character per line or only empty lines instead increase time by 50.3%
and 45.4%. These reductions
and increases use paired ratios. Newline density is therefore material, and a
universal speedup claim would be false. Allocation/output work remains per line;
the experiment does not attribute each regression to a particular mechanism.

For typical source files, replacing just the loop is a promising small follow-up.
Do not add a density detector or a second scanning policy on this evidence alone.
The real parse/lower pipeline has not been measured here; the index-only gain
cannot be reported as an overall parsing or compiler improvement. Memory use was
not instrumented, and no allocation-reduction claim is made.

Correctness compares complete start/end arrays against the original algorithm for
all workloads and 3,905 generated strings of lengths 1 through 5 over
`a`, CR, LF, `中` and `😀`, plus the empty workload. This covers leading/trailing
newlines, adjacent CR/LF combinations and multibyte text. The candidate also passes
`cargo test --offline -p kagari-source --lib unicode_positions_reject_partial_codepoints_and_crlf`.
Temporary probes and the candidate dependency were removed. Only this report
remains changed; complete platform/backend suites were not run for this experiment.

Frozen image SHA-256:

- Separate baseline: `b710508fdc33fa7e9b454ee333cfa8c3babb3fd730256c3a104a92b5c456b139`.
- Separate memchr candidate: `35533bc15f57c0bc11f137fe183d7f5c02c77be21f225c6c4d62f5346fa74db2`.
- Paired index probe: `765390db811b1a33631ac15dd5ded74fcb49c64cf0f18fe07a5240faec88da05`.

## Current typed AST diagnostics, Windows 2026-11-05

This investigation starts from `1d8d00d4`, including the syntax/HIR correctness
repairs. It compares current typed syntax with itself, not with Rowan. A temporary
short-list builder did not establish a speed improvement and was removed.
Existing visitor APIs show a concrete opportunity to avoid temporary traversal
allocations. The later allocation investigation retains a measured lexer borrowing
change. No AST storage migration or end-to-end compiler speedup is claimed.

### Environment and method

Intel Core i7-10700F, 16 logical CPUs, Windows 10 build 19045, x86_64 MSVC;
Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`). RAM capacity
was not available through the sandbox's machine inventory. Workspace release,
default features/build parallelism, one measurement thread, resident sources and
warmed allocator/code/data. No affinity or CPU-frequency controls; all four build
environment overrides listed in the macOS report are unset. Compilation and
tests finish before timing. The existing workload recipes, input hashes and
three-warmup/eleven-sample configuration remain unchanged. Allocation counting is
separate from timing. These Windows measurements are not comparable speed ratios
against the macOS numbers below.

### Short-list construction experiment: not adopted

Only `Parser::list` changed: a `SmallVec<[ListEntry<T, S>; 1]>` builder replaces
`Vec`, then `into_vec().into()` produces the same boxed AST list. All existing
list indices, checks, recovery and ownership remain. The bounded stack buffer
trades transient allocation for inline storage and spill/copy work. This follows
the existing smallvec 1.16.3 dependency's
[inline/spill ownership](https://docs.rs/smallvec/1.16.3/smallvec/struct.SmallVec.html)
and Rust 1.99.1's [Vec-to-box conversion](https://doc.rust-lang.org/1.99.1/std/vec/struct.Vec.html#method.into_boxed_slice),
which discards spare capacity. It does not replace retained lists with SmallVec,
introduce an arena, or alter runtime/GC ownership.

Seven fresh alternating baseline/candidate process pairs retain all samples.
Input hashes and correctness evidence match. Times are medians of process medians
in microseconds for lex + parse + final destruction; ratios are medians of paired
ratios, not quotients of displayed medians. Spread is process range / median.

| Workload | Current µs | Prototype µs | Paired ratio | Spread current/prototype |
| --- | ---: | ---: | ---: | ---: |
| small | 5.937 | 5.717 | 0.9643 | 36.5% / 59.4% |
| medium | 1337.818 | 1324.044 | 0.9940 | 3.5% / 45.7% |
| large | 19830.500 | 19629.250 | 0.9945 | 7.5% / 12.8% |
| trivia | 1117.128 | 1113.547 | 0.9901 | 13.2% / 54.4% |
| syntax_corpus | 431.250 | 435.459 | 1.0121 | 4.0% / 7.6% |
| recovery | 101.359 | 106.931 | 1.0345 | 5.8% / 164.7% |
| limits | 13.351 | 14.415 | 1.0799 | 5.4% / 210.1% |
| declarations | 363.706 | 387.224 | 1.0418 | 4.8% / 35.0% |

Parse-to-HIR paired ratios for small/medium/large/trivia/corpus are
0.9960 / 0.9917 / 1.0087 / 0.9567 / 1.0121. All five have at least one process
spread above 10%; no lowering improvement is established. The runner's historical
Rowan-migration acceptance returns false, including its inapplicable 20% replacement
target and unresolved noise. No thresholds were changed, samples discarded or
favorable retries selected. This is an exploratory result, not accepted performance.

Four repeated allocation lifecycles agree. Parse requests decrease from
8474 to 8218 for medium, 135201 to 131105 for large, and 4389 to 4261 for inline
retention. That is only about 3%, despite changing the shared list builder.
All nine workloads have unchanged peak and retained bytes; large remains
7,499,837 peak / 4,781,128 retained requested bytes. All owners release to zero.
Fewer requests alone do not justify the extra builder machinery. The experiment
does not show that parser allocation in general is cheap or that a different
buffer size would win; CPU/allocation attribution is needed before further changes.

Baseline image SHA-256:
`7b0dcd165a96e86b7e4318bd67e154a902e2bf21105490c3838d75710c24b35a`;
prototype: `5c917595288e82b17f9c6c7edb5cf5383425b7776330f45ea5f066561ffa276f`.
Paired report stamp: `20261105T040723451873Z`. The earlier single-process freeze
only supplied an immutable image/metadata; its timing is not acceptance evidence.

### Existing traversal APIs

The [traversal probe](../crates/kagari-hir/benches/ast_baseline/traversal.rs)
compares physical `NodeRef::descendants()` with `NodeRef::visit()`, and logical
`ModuleSyntax::descendants()` with `visit_owned()`. The logical pair excludes
independently owned child-module bodies; do not compare it against the physical
pair when nested modules exist. Every pair checks equal node counts and an
order-sensitive checksum of kind and byte span, including malformed-source rows.

Seven fresh processes use the restored production parser. Parse/setup is outside
timing; each mode calibrates to 20 ms, takes three warmups and eleven measured
batches, then independently counts allocations for one complete traversal.
Mode order is fixed (physical iterator, physical visitor, owned iterator, owned
visitor), not randomized. All processes retain identical counts/checksums and
allocation counters; every traversal releases its temporary storage to zero.
Values below are microseconds per complete workload. V/I is the median of each
process's visitor/iterator ratio. This measures traversal plus the same checksum,
not a complete lint pass, documentation query or parse-to-HIR lifecycle.

| Workload | Physical iterator µs | Physical visitor µs | Physical V/I | Owned iterator µs | Owned visitor µs | Owned V/I |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| small | 10.880 | 0.935 | 0.0856 | 1.510 | 0.930 | 0.6176 |
| medium | 2684.062 | 235.436 | 0.0907 | 319.539 | 229.499 | 0.7182 |
| large | 42010.800 | 4259.800 | 0.1013 | 7100.133 | 4397.940 | 0.6019 |
| trivia | 2621.333 | 245.352 | 0.0903 | 424.470 | 233.052 | 0.5488 |
| syntax_corpus | 714.614 | 70.822 | 0.0999 | 93.570 | 70.657 | 0.7689 |
| recovery | 221.677 | 21.353 | 0.0950 | 24.931 | 22.087 | 0.8902 |
| limits | 9.870 | 2.222 | 0.2286 | 2.656 | 2.280 | 0.8363 |
| declarations | 842.888 | 81.802 | 0.0975 | 87.482 | 80.769 | 0.9182 |

Timing noise remains material: large physical iterator/visitor spreads are
7.1% / 17.3%, owned spreads 36.0% / 27.0%; corpus owned spreads are 18.0% / 13.3%.
Declarations is the quieter row: physical spreads 5.3% / 3.4%, owned 5.9% / 5.9%.
These observations establish a useful direction and deterministic allocation
cost, not a precise accepted speedup percentage for production consumers.

| Workload/scope | Iterator allocation requests | Iterator requested bytes | Visitor requests/bytes |
| --- | ---: | ---: | ---: |
| medium physical | 31,502 | 3,319,696 | 0 / 0 |
| medium owned | 13 | 786,336 | 0 / 0 |
| large physical | 503,826 | 53,116,816 | 0 / 0 |
| large owned | 17 | 12,582,816 | 0 / 0 |
| syntax_corpus physical | 8,551 | 881,000 | 0 / 0 |
| syntax_corpus owned | 82 | 169,344 | 0 / 0 |
| declarations physical | 10,766 | 1,240,976 | 0 / 0 |
| declarations owned | 11 | 196,512 | 0 / 0 |

Requested bytes are cumulative allocator requests, including reallocations, not
peak memory or RSS. Physical iteration materializes elements and children per
node. Logical iteration already uses the visitor internally, but eagerly collects
the entire logical module into a vector before its consumer starts. Lint policy,
lint rules and documentation queries use that logical API; the much larger
physical-iterator factor must not be attributed to those callers. Direct typed
field access and HIR lowering do not automatically pay either iterator cost.

The existing [Rust compiler visitor model](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_ast/visit/index.html)
(documentation `rustc_ast` 1.101.0-nightly, `6f5da406b`) supports borrowed field
walking without materializing a node inventory. Kagari already has this mechanism.
Its authored-order and logical-module boundaries differ from rustc's documented
execution-order traversal and must remain Kagari-owned. A future consumer change
should reuse these visitors or a bounded lazy traversal, preserving cancellation,
attribute ownership and independent child-module scopes. Actual lint/query timing
must establish the end-to-end benefit before adoption; no new cache is proposed.

Traversal image SHA-256:
`d72dc8b555d4f5554614a7b55f46732cd3b1ee76d54b3911715470c5b9ca7949`.
Historical reproduction: build with workspace release
`cargo build --release -p kagari-hir --example ast_baseline`, then run
`target/release/examples/ast_baseline --traversal` in seven
separate sequential processes. Use the median of each mode's eleven samples,
then report medians/ranges across processes and paired within-process ratios.
The short-list experiment uses the unchanged runner with a frozen baseline image
and the three builder edits described above. All raw outputs remain supplemental;
the method, results and limits are recorded here.

Validation: 13 focused typed-field/limit contracts pass for the temporary builder;
the restored benchmark's `--check`, all seven traversal processes, structure,
formatting, workspace all-target Clippy and diff checks pass. Full workspace and
feature/backend testing remains CI-only. These traversal results use unchanged
production syntax/HIR; the later lexer experiment is reported separately.

### Arena and typed storage investigation

This bounded experiment is complete. Its bumpalo 3.20.3/slab 0.4.12 dev-dependency
references, allocation-event recorder, storage models and `--storage` entrypoint
have been removed. Existing transitive dependencies of other crates are unchanged.
The lasting decision is to eliminate avoidable temporary allocation before
considering AST storage migration; the lexer change below is retained.

On the environment above, seven fresh sequential processes rotated mode order
inside three warmup and eleven measured rounds, calibrated to 20 ms batches.
Compilation took 4.26 s and the measured processes took 79.1 s; builds/tests did
not overlap them. Sources, trace buffers and replay-slot arrays were prepared
outside timing. An initial pilot overlapping tooling is excluded.

The recorder captured allocation sizes, alignments, reallocations and frees from
parse construction through final destruction, marking live storage at parse
return. System replay matched allocation/free counts, requested bytes and
peak/retained memory exactly; every lifecycle released to zero. These are
allocation-lifetime measurements, not Rust-type or CPU-stack attribution.
For large input, 135,201 requests included 12,310 reallocations; 53,251 blocks
were freed before parse returned, leaving 69,640 live blocks. The separate lexer
made 53,261 requests. Inspection identified its per-identifier String builder as
a concrete avoidable cost, isolated in the experiment below.

Naively replaying every allocation into one bump arena per physical file retained
33,550,624 bytes instead of 4,781,128 for large input, exceeding the current
7,499,837-byte peak by about 4.5 times. This model ignores individual frees and
copies resized buffers; scratch storage, superseded buffers and chunk slack stay
until final drop. System/bump replay took 10.430/4.820 ms, versus 20.301 ms for
actual parse/drop. Replay omits grammar, normal payload initialization and
ordinary destructor work while adding event dispatch and slot checks. Its times
cannot be subtracted from parser time to predict a speedup. Process spreads were
10.4%/14.3% for the two replays, so exact percentages are not acceptance evidence.

A separate synthetic model retained site/operator payloads, named left/right
roles and missing-role anchors. All stores produced the same ordered checksum
and released to zero. The nested recipe built 64 depth-seven binary trees
(8,128 binary nodes), starting with empty stores and ordinary growing root Vecs.
Timing included construction, checksum traversal and final destruction:

| Store | Median microseconds | Retained/peak requested bytes |
| --- | ---: | ---: |
| Box | 623.333 | 456,192 |
| bump references | 175.016 | 524,640 |
| typed Vec IDs | 153.398 | 295,424 |
| slab IDs | 157.807 | 328,192 |

All four nested timing spreads were below 5%. Pointer nodes were 56 bytes,
matching current BinaryExpr width; typed-ID model nodes were 36 bytes. These
results concern one synthetic node family, not a complete parser or HIR pipeline.
The append-only stores retained discarded branches in a separate missing-role
recipe; slab removal/key reuse was deliberately unused because published syntax
has no arbitrary-deletion requirement. No arena-backed parser was implemented.

[bumpalo 3.20.3](https://docs.rs/bumpalo/3.20.3/bumpalo/struct.Bump.html) does not run
allocated values' destructors and its allocator is not Sync. A real candidate
would need separate builder/final-storage ownership and sound snapshot sharing.
[slab 0.4.12](https://docs.rs/slab/0.4.12/slab/) provides uniform reusable slots,
which have no demonstrated advantage over typed append-only storage here.
The [Rust arena guide](https://rustc-dev-guide.rust-lang.org/memory.html)
(consulted 2026-11-05) and
[IndexVec documentation](https://doc.rust-lang.org/nightly/nightly-rustc/rustc_index/vec/struct.IndexVec.html)
(1.101.0-nightly, `7189d39d9`) supply mature ownership mechanisms. Kagari instead
needs per-physical-file ownership lasting until the final retained view dies;
compiler-context arenas and typed indexes alone do not establish that contract.

No storage migration is queued from this experiment. Only renewed real-path
profiling could justify one, followed by actual parse/HIR, recovery, cancellation,
limits and old/inline-view acceptance. Historical probe image SHA-256:
`54a4d9cb3ed88e04f5ffe25c5f9c723893628aa94337ce0ee9c48a7233b91f79`.
The method and bounded findings remain here; the removed experiment is not a
currently supported benchmark command.

### Borrow identifier spellings: retained local optimization

Allocation attribution identified a simpler production change than an AST arena:
`lexer::lex_with_cancellation` constructed a temporary String for every ASCII
identifier/keyword, used it for classification, then discarded it. The scanner
already knows the start and end byte positions. It now classifies the borrowed
source slice instead. Token construction, keyword classification, cancellation
polling, unknown-Unicode handling and source spans use their existing paths.
AST node layouts and source snapshot ownership do not change.

Seven alternating baseline/candidate process pairs compare only this scanner
change, using the same benchmark harness and dev dependencies in both images.
Workload hashes, token/diagnostic counts, logical field checksums and HIR function
counts match before/after measurement. All samples are retained. The existing
default suite measures lex/drop, parse/drop, split construction/destruction,
parse-to-HIR/drop and retained field reads; its three warmups and eleven samples
are unchanged. Compilation took 37.86 s, focused tests/Clippy completed before
timing, and the fourteen measured processes took 225.9 s. Source/code/allocator
are warm as above; no affinity/frequency controls or background-load guarantee.

| Workload | Baseline parse/drop µs | Borrowed spelling µs | Paired ratio | Process spread baseline/candidate |
| --- | ---: | ---: | ---: | ---: |
| small | 6.264 | 5.247 | 0.8471 | 3.9% / 7.4% |
| medium | 1413.921 | 1161.825 | 0.8133 | 8.1% / 4.5% |
| large | 20138.000 | 16138.850 | 0.8004 | 6.2% / 8.5% |
| trivia | 1187.435 | 931.830 | 0.7851 | 3.0% / 3.4% |
| syntax_corpus | 441.074 | 377.924 | 0.8557 | 4.4% / 3.0% |
| recovery | 107.335 | 84.906 | 0.7943 | 1.4% / 5.9% |
| limits | 13.093 | 13.473 | 1.0264 | 2.4% / 2.8% |
| declarations | 387.054 | 257.493 | 0.6653 | 0.9% / 4.9% |

The primary parse/drop rows improve about 15–21% in these paired medians, corpus
about 14%, and declarations about 33%. The limits workload regresses about 2.6%
(roughly 0.38 microseconds); it has only four removed requests. This observation
is retained, not discarded as an inconvenient sample. The tiny-row cause is not
isolated by this experiment; the local change is retained for the substantial
ordinary-input improvement and simpler source-backed ownership.

Lexer-only paired ratios for small/medium/large/trivia/corpus are
0.3896 / 0.5733 / 0.4849 / 0.4045 / 0.4805. Medium is noisy (18.9% / 63.1% spread),
so its exact lexer percentage is not reliable. Parse-to-HIR/drop paired ratios
are 0.9837 / 0.8728 / 0.9325 / 0.9618 / 0.9567 respectively; medium again exceeds
10% noise (14.6% / 18.9%). Large measures 72.922 / 68.146 ms, corpus
1.220 / 1.165 ms. These measure syntax plus structural lowering, not full static
analysis or compilation. Retained field-read ratios are 1.0041 / 1.0422 / 1.0091 /
1.0023 / 1.0007; medium candidate spread is 14.8%, and node layouts are unchanged.
No field-access optimization or precise small lowering improvement is claimed.

| Workload | Parse requests before | After |
| --- | ---: | ---: |
| small | 46 | 33 |
| medium | 8,474 | 5,146 |
| large | 135,201 | 81,953 |
| trivia | 8,484 | 5,156 |
| syntax_corpus | 2,797 | 1,861 |
| recovery | 858 | 538 |
| limits | 58 | 54 |
| declarations | 3,353 | 1,561 |
| inline_retention | 4,389 | 2,661 |

Four repeated memory lifecycles per image agree: every row retains exactly the
same bytes and peak as before, and releases to zero including the independently
retained inline-module view. Large eliminates 53,248 requests (39.4%) without an
allocator or node-storage migration. The lexer/string finding explains why arena
request-count reductions alone would have overestimated the necessary scope.

Baseline image SHA-256 is the storage-probe image above. Candidate:
`fafe73fcd505381d006ad74c5ec652ec5c3a1a1be6b3cb90b5fbbad9ea2c6886`.
Both measured images contained the temporary storage diagnostics, now removed
along with their dev-dependency references. These timings remain evidence for
the isolated lexer change; no new timing claim is made for experiment cleanup.
After cleanup, the rebuilt benchmark passes all eight correctness workloads;
all nine memory workloads repeat four lifecycles with exactly the candidate's
allocation evidence, including retained-view teardown. The unchanged lexer keeps
its focused-test evidence; structure, fmt, workspace Clippy and diff checks pass.
To reproduce, freeze one release executable with the original String builder
and one with the borrowed source slice. Run each with no arguments in seven
alternating process pairs and run each image's `--memory` mode separately. Use
the existing benchmark validator for workload identity/correctness, aggregate
eleven-sample process medians and retain each pair's candidate/baseline ratio.
Historical Rowan replacement thresholds are not used as acceptance for this
local optimization; no existing runner threshold is changed.

Validation selects the directly affected scanner and its source/AST boundary:
19 `cargo test -p kagari-syntax --lib lexer` tests, three `--lib cancellation`
tests and seven `--test typed_fields` tests pass. No new duplicate test is needed.
Benchmark identity checks, repeated memory lifecycles, structure, fmt, workspace
all-target Clippy and diff checks pass. Structure uses the cached environment
with the checker's locked parser dependencies because the default uv cache is
restricted. Full-workspace and complete backend/feature validation remain CI-only.

### Coarse syntax cancellation: first version

This follow-up compares `18b1df0c` with the first coarse-cancellation implementation.
The objective is simpler checkpoint ownership: ordinary token queries no longer
poll, grammar sequence owners use one local stop helper, and long scans use about
4 KiB of source progress or 1024 physical records. Shared literal decoding changes
only its polling cadence. Token semantics, exact limits and AST storage are unchanged.
The [syntax contract](architecture/syntax.md#failure-and-resource-boundaries)
owns scope, checkpoint responsibilities and the design rationale.

The machine/toolchain, workspace release profile, default features/parallelism,
single measurement thread and warm-source methodology are the Windows environment
above. Seven fresh alternating executable pairs use the existing eight workload
recipes, three warmups and eleven samples; compilation/tests do not overlap timing.
Allocation counting is separate. Historical reproduction: freeze the baseline
release example, build the candidate with `cargo build --offline --locked --release -p kagari-hir
--example ast_baseline`, then run both executables without arguments in alternating
order seven times and with `--memory` separately. Validate workload identity and
correctness using `scripts/benchmark_ast.py`; aggregate process medians and paired
ratios without applying the historical Rowan replacement thresholds.

The final candidate build took 34.84 s; the fourteen timed processes took 222.8 s.
All eight workload identities and correctness records match. Times below are
medians of process medians; ratios are medians of paired ratios, so they need not
equal the quotient of displayed times. Spread is process range / median.

| Workload | Baseline parse/drop µs | Coarse µs | Paired ratio | Spread baseline/candidate |
| --- | ---: | ---: | ---: | ---: |
| small | 4.985 | 4.966 | 0.9901 | 3.4% / 9.7% |
| medium | 1105.021 | 1110.644 | 1.0215 | 8.5% / 16.2% |
| large | 15806.050 | 15760.750 | 0.9682 | 13.9% / 19.8% |
| trivia | 883.885 | 887.081 | 1.0012 | 5.3% / 3.3% |
| syntax_corpus | 371.245 | 363.914 | 0.9766 | 12.6% / 9.9% |
| recovery | 80.977 | 79.622 | 0.9800 | 2.9% / 7.5% |
| limits | 13.121 | 12.060 | 0.9171 | 25.6% / 6.0% |
| declarations | 246.224 | 243.014 | 0.9892 | 1.7% / 3.3% |

Normal parsing is broadly similar; these noisy samples do not establish a general
speed improvement or exclude small regressions. Medium's adverse parse ratio is
retained. Its split-construction ratio is 1.0596 (15.0% / 44.0% spread) and
parse-to-HIR ratio is 1.0314 (9.7% / 21.0%). Parse-to-HIR ratios for
small/large/trivia/corpus are 1.0083 / 1.0056 / 0.9910 / 0.9893; large has
17.8% / 17.5% spread. No HIR or end-to-end compiler improvement is claimed.
Lexer ratios for small/medium/large/trivia/corpus/recovery/limits/declarations are
0.9492 / 0.9759 / 0.9791 / 0.9541 / 1.0038 / 0.8960 / 0.5961 / 0.9280;
medium/large lexer spreads exceed 40% in at least one image. Fewer atomic reads
alone do not imply a proportional throughput gain. The first version is retained
for simpler ownership, with the noise and adverse rows open to review.

All nine memory workloads are exactly equal between images over four lifecycles,
including allocation/reallocation counts, peak/retained bytes and complete release
after the retained inline view is dropped. Large remains 81,953 requests,
7,499,837 peak bytes and 4,781,128 retained bytes. No allocation optimization is
claimed for the cancellation change. Frozen executable SHA-256 values:

- Baseline: `b81837cd552782f61e2eccb2d8aad02785d7b59f0ff323145eb7263af2bdc537`.
- Candidate: `201b38689d68d83beaf9e96a7ca4381634e35b862869e3c98b7203116c6f4a82`.

The subsequent `ParseOptions` entrypoint consolidation updates benchmark callers
without changing workload recipes. It has not been retimed; the hashes and timings
above describe the frozen pre-consolidation images, not a new API performance claim.

#### Current-version cancellation response diagnostic

A temporary release-test probe extends the deterministic private test hook with
timestamps, requests cancellation just after a successful production check, and
records the next observing check and the outer return. It uses three warmups and
30 measured repetitions per prepared source in one process. The ordinary benchmark
contains no probe. Temporary timestamp instrumentation is removed; deterministic
correctness hooks remain test-only. Probe compilation took 8.64 s; the complete
probe test took 1.19 s, separately from normal-path timing.

Recipes: an 8 MiB ASCII block comment, cancellation after byte 4096; an array with
131,072 `1,` entries in `fn f() { val xs = [...]; }`, requested after grammar
checkpoint 16 or 65,536 (physical record 43 or 131,083); and an attribute
`#[meta(...)] fn f() {}` with 131,072 `1,` entries, requested after lookahead record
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
response improvement/regression claim follows. Lexical newline search, numeric and
character validation, conversions and larger destruction workloads are not bounded
by this table. No hard deadline is promised; the fixed intervals remain unchanged.

Local validation selects lexer/interpolation/declaration/cancellation/limit tests
(37), source literal tests (10), and typed-field/recovery/retained-view tests (7).
All 54 pass. The former worker-spawn race is replaced by deterministic requests
inside text scans, grammar/recovery, speculative lookahead and final publication;
decoder tests also cancel after emitting the first character. Full-workspace tests
and complete backend/feature/platform matrices remain CI-only.
Formatting, structural checks, workspace all-target Clippy with warnings denied,
and diff checks pass. The structural checker uses its cached locked-dependency
environment because the default uv cache is restricted.

The subsequent entrypoint migration passed 29 focused tests: 13 syntax
cancellation/limits/declaration tests, seven typed-field/retention tests, four HIR
native-declaration/cache-invalidation tests, three formatter tests and two package
input/recovery tests. CLI parsing of valid source, malformed source and 300 unknown
tokens returned the expected exit codes 0/1/1, with diagnostic-budget exhaustion
reported for the last input. The final syntax documentation has five passing
doctests and passes rustdoc with broken intra-doc links denied. These checks
validate the API/documentation follow-up; the frozen timing evidence is unchanged.

## Strongly typed AST replacement, macOS 2026-11-05

The production parser and all source consumers use owned grammar fields. The
[syntax architecture](architecture/syntax.md) owns current contracts. Rowan,
raw-tree construction and the bounded representation prototype are removed.
This measurement accepts the local TA1–TA4 replacement; complete CI remains
pending. These are parser/source-lowering results, not runtime or complete
compilation speed claims.

### Environment and measurement control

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
1,000-read untimed probe and at most 10,000,000 iterations. Actual iterations
remain recorded for every stage/process.

The field calibration is an explicit correction to the initial frozen method.
The original one-call probe and 100,000 cap gave only about 1.7 ms for the new
17 ns small-row reads; a complete initial comparison failed its 10% noise gate.
Scheduling and fixed-address diagnostics did not resolve that row and are not
accepted results. The same field-only correction was applied to both images.
Inputs, logical reads, three/eleven sampling, seven pairs and every numerical
budget remain unchanged. The original frozen image is retained with SHA-256
`270fd10917c9f2592f1f41c8add05d1d6c7ccd7ee2099400a5434c8cdbe8557f`.
Original/rebuilt control input/evidence and all memory counters match exactly.
The rebuilt control's one-process freeze is metadata preparation, not acceptance.

Accepted report UTC stamp: `20261104T184103054561Z`. Candidate image SHA-256
`2293257aec7c0661224ae1a7bbff135bf7e7bacc1918d511d967fe86b61a585c`; recalibrated control
`7b4a49f5788e22a046432f6916b6068ee06a00fc6b802ca8bd2b194e64fdd5d7`. Candidate lock SHA-256
`8df058e58d1c0a11df6b3734b4c9dead286f65bff63bdd80bd6e724c4a73c826`; control lock
`431f73298cb3a76908c7b488f2012acfc3b8cebfb17dccf31dee2538db00147b`.

The only resolved dependency changes are orphan removal of `countme 3.0.1`, `hashbrown 0.14.5`, `memoffset 0.9.1`, `rowan 0.17.0`, `rustc-hash 1.1.0`, `text-size 1.1.1`. Retained versions, checksums, sources and other edges match; version-qualified lockfile spelling is normalized for comparison. No ABI/format identifier changed.

### Workloads and timing scopes

[Driver](../crates/kagari-hir/benches/ast_baseline/main.rs),
[recipes](../crates/kagari-hir/benches/ast_baseline/workloads.rs),
[allocator probe](../crates/kagari-hir/benches/ast_baseline/allocation.rs) and
[runner](../scripts/benchmark_ast.py) locate the current implementation; the
historical method uses their frozen revisions as explained in
[reproduction and acceptance limits](#reproduction-and-acceptance-limits). Hashes below
use length-delimited BLAKE3 over source bytes. Corpus fixtures normalize CRLF to
LF. File/source/line-index setup, input loading, compilation and correctness
walks are excluded. Every process checks input hashes, lexical counts, diagnostics,
function counts and logical field checksums before/after timing.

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

### Required lifecycle results

Times are microseconds per complete workload (the corpus row contains 12 files).
Ranges are candidate process-median minimum/maximum. Spreads are baseline/candidate
process range divided by their respective medians. The four primary rows each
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

| Valid row | Parse-to-HIR candidate µs | HIR C/B | Field candidate ns/workload | Field C/B | Maximum required spread B/C |
| --- | ---: | ---: | ---: | ---: | ---: |
| small | 8.489 | 0.3623 | 17.580 | 0.0162 | 3.0% / 9.6% |
| medium | 1755.977 | 0.3536 | 3903.948 | 0.0139 | 1.2% / 2.5% |
| large | 32984.000 | 0.3818 | 62338.231 | 0.0139 | 6.8% / 2.4% |
| trivia | 1895.847 | 0.3769 | 3908.774 | 0.0139 | 1.1% / 1.1% |
| syntax_corpus | 573.068 | 0.3739 | 803.887 | 0.0166 | 0.7% / 1.1% |

All five parse-to-HIR rows meet <= 1.05 and all five field rows meet <= 1.00. The maximum required process spread is 9.64%, below 10% on both images. No ratio is within 0.02 of its budget; the independent near-threshold repeat rule is not triggered.

### Diagnostic intervals

These ratios are reported separately and do not replace lifecycle gates. A noisy
auxiliary row cannot establish fine-grained attribution or a standalone lexer win.

| Row | Lexer C/B | Split construction C/B | Split final drop C/B | Auxiliary rows over 10% spread |
| --- | ---: | ---: | ---: | --- |
| small | 1.0084 | 0.5069 | 0.3774 | none |
| medium | 0.9992 | 0.7074 | 0.7959 | none |
| large | 1.0008 | 0.7036 | 0.7996 | none |
| trivia | 1.0039 | 0.7454 | 0.7626 | none |
| syntax_corpus | 0.9970 | 0.6161 | 0.4411 | none |
| recovery | 0.9974 | 0.7176 | 0.6784 | none |
| limits | 1.0007 | 0.5192 | 0.2326 | none |
| declarations | 0.9953 | 0.8147 | 0.8366 | none |

### Owned allocation acceptance

Separate diagnostic processes forward the System allocator and count successful
allocation/reallocation requests, requested bytes, frees, net live requested bytes
and peak live requested bytes. Existing source text/line storage is excluded on
both sides. These are owned requested allocation bytes, not RSS, allocator slab
size or internal allocator/reallocation working space. Every row repeats four
complete lifecycles with identical counters and zero live bytes after all owners
drop. The inline case retains the first child after releasing all root parses,
then inspects four items and its physical content range before releasing it.

Each peak and retained metric must satisfy C <= B + max(0.10 B, 4096 bytes),
separately per row. B/C below means baseline/candidate, not a ratio.

| Row | Peak bytes B/C | Parsed retained bytes B/C | After parse handles drop B/C |
| --- | ---: | ---: | ---: |
| small | 4592 / 2207 | 3456 / 2143 | 0 / 0 |
| medium | 764768 / 468805 | 333936 / 269641 | 0 / 0 |
| large | 12207968 / 7499845 | 5310576 / 4781128 | 0 / 0 |
| trivia | 805864 / 492365 | 350456 / 291153 | 0 / 0 |
| syntax_corpus | 164888 / 107895 | 141168 / 96778 | 0 / 0 |
| recovery | 113304 / 56261 | 54952 / 47823 | 0 / 0 |
| limits | 32848 / 14072 | 7888 / 3790 | 0 / 0 |
| declarations | 321664 / 222277 | 87440 / 90203 | 0 / 0 |
| inline_retention | 572936 / 444109 | 174488 / 152111 | 174064 / 152111 |

All nine rows meet every peak, parsed-retained and independently retained-view
budget. Allocation counts are reported without a count-based speed claim.
"After parsing" includes view creation/inspection and all owner release.

| Row | Parse requests B/C | Parse requested bytes B/C | After-parsing requests B/C | After-parsing requested bytes B/C | Final frees B/C | Final freed bytes B/C |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| small | 88 / 46 | 6592 / 3447 | 0 / 0 | 0 / 0 | 88 / 46 | 6592 / 3447 |
| medium | 6235 / 8474 | 1219976 / 1234733 | 0 / 0 | 0 / 0 | 6235 / 8474 | 1219976 / 1234733 |
| large | 98415 / 135201 | 19529160 / 19294760 | 0 / 0 | 0 / 0 | 98415 / 135201 | 19529160 / 19294760 |
| trivia | 6239 / 8484 | 1285648 / 1278809 | 0 / 0 | 0 / 0 | 6239 / 8484 | 1285648 / 1278809 |
| syntax_corpus | 3418 / 2797 | 460543 / 391225 | 0 / 0 | 0 / 0 | 3418 / 2797 | 460543 / 391225 |
| recovery | 764 / 858 | 187296 / 172211 | 0 / 0 | 0 / 0 | 764 / 858 | 187296 / 172211 |
| limits | 77 / 58 | 55528 / 31790 | 0 / 0 | 0 / 0 | 77 / 58 | 55528 / 31790 |
| declarations | 2629 / 3353 | 567976 / 601663 | 0 / 0 | 0 / 0 | 2629 / 3353 | 567976 / 601663 |
| inline_retention | 3103 / 4389 | 982920 / 1041391 | 38 / 0 | 1520 / 0 | 3141 / 4389 | 984440 / 1041391 |

The first owned layout exceeded several retained budgets despite lower peaks.
Measured costs came from absent large optional payloads, retained vector headers
and redundant lexical extent entries. The integrated model isolates rare clauses,
uses immutable lists and compact source sites, and stores source-length-proven
16/32-bit starts plus sparse trivia split exceptions. This retains source identity,
recovered roles and module lifetimes without a custom allocator, node cache or
interned graph. It does not infer the proportion of CPU time saved by each change.

### Reproduction and acceptance limits

This is a historical Rowan-to-owned-AST migration result, not an instruction to
run the current benchmark against a Rowan checkout. The migration-specific runner
and validation policy are frozen in Git at `3c8dedff`:

```text
git show 3c8dedff:scripts/benchmark_ast.py
git show 3c8dedff:scripts/tests/test_ast_benchmark.py
```

That revision is a reference for the old tooling, not a replacement for the measured
candidate/control revisions and image hashes above. Reconstructing the experiment
requires isolated historical checkouts: production control `e1b38ebb` with only
the documented field calibration, the recorded candidate and matching calibrated
harness, and the original toolchain/configuration. Preserve the images, exact
lockfiles, metadata and source corpus; keep the control checkout because its corpus
root is compiled into the executable. Do not apply current production code or the
current neutral runner to recreate the historical acceptance decision.

The frozen tooling allowed the documented Rowan/orphan dependency removals,
archived images, lockfiles, harness/input hashes and raw samples, and evaluated
migration timing/noise and retained-memory budgets. Near-threshold results required
a second independent complete paired report with identical images. Those rules
explain the historical acceptance tables above; they are not current performance
policy. The [current frontend guide](frontend-benchmarks.md#ast-neutral-same-lock-comparisons)
describes same-lock comparisons with no Rowan exception, confirmation mode or
performance acceptance thresholds. Ignored archives remain supplemental to the
method and results recorded here.

At the recorded measurement checkpoint, focused local acceptance covered explicit
missing/list/skipped/trivia roles, both offset widths, cancellation/depth limits,
lowering/source sites, physical inline
parse/projection ownership, ordinary/native admission, documentation/navigation,
formatter exact output/token/typed-shape preservation, lint policy and package
external/inline visibility. Structure, fmt, workspace all-target Clippy with
warnings denied, diff checks and benchmark-tool tests passed. The analysis-navigation
checks exercise HIR's actual implementation; an analyzer name filter selecting
zero tests is not evidence.

At that checkpoint, complete acceptance in CI remained outstanding: workspace tests,
ignored complete formatter grammar inventory, complete editor/syntax inventories,
standalone SDK feature/source-free consumers, JIT/AOT and Windows/platform contracts. The existing
[CI workflow](../.github/workflows/ci.yml) owns those jobs. Local results do not
assert that CI passed or that other machines/features have the same performance.

## BO08 Kagari/Lua cost attribution, Windows 2026-10-27

This is a fresh analysis of production revision `03246d94a1a153b18746f0c245ec2c07cb015421`,
with a clean working tree during measurement and no runtime changes. It supersedes
the applicability of older attribution to this revision, not the older measurements
or their unresolved IP12/BO04 acceptance gates. The 16 matched non-entry rows take
1.47..100.84 times PUC Lua time on this machine. Ordinary calls and native/library
boundaries now explain much more of the gap than excess scalar instruction count.
These measurements do not establish a regression against another revision/machine.

### Environment and timing method

Intel Core i7-10700F, 16 logical CPUs, 67,017,248 KiB visible memory, Windows 10
10.0.19045; rustc 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`),
x86_64-pc-windows-msvc. Workspace release defaults (opt-level 3), default Cargo
parallelism and target directory; no environment overrides, affinity or priority
changes. Kagari source/native features are compiled in, but JIT backend preparation and
execution are disabled by `--interpreter-only`. Lua is vendored PUC 5.4.9 through
mlua 0.12.2 / lua-src 551.0.2, not LuaJIT.

The original, source-form and numeric suites ran sequentially, each with two fresh
processes, three warmups and eleven checked execution samples per engine/workload.
Workload/engine order reverses in the second process. Tables report the median of
the two process medians, normalized by batch size. Each process's full sample range
remains in raw data; the final column below is only the range of process medians,
not a confidence interval. All 1,276 timed batches and warmups passed independent
result checks. No build, test or profiling process overlapped throughput timing.
The original release rebuild took 206.154 seconds; forms/numeric reused it (0.263 /
0.293 seconds). Compilation, validation, linking and construction are excluded from
execution. Host entry/result handling and default automatic GC remain included.
Desktop activity/frequency/temperature were uncontrolled; two processes do not
establish significance for close rankings among numeric types.

Executable SHA-256: `883ea385c40e3d262b5019889ddc7ad697209ac9a585734ded4426f69ee07f9a`;
Cargo.lock: `23d256429adeecc8ad6c0501a6c2ee3e900532aecb6e4571c3b06862b0ccfca4`.
Original/forms/numeric workload SHA-256 values are respectively
`cbe3cd56a118fcca729ecdbdfaf09291fbb6f73a31d1ee19a8d80e01b644b57d`,
`38a7c148386d55a90a6c8aa2e632552d8cf632fb527db739db927b58a003889b`,
`81cc727e81bedcac2e27a99c61716fe212f85c1e6822e7c65be91d229f91fa95`.

### Execution observations

Times are microseconds per complete workload; entry is per host call from a batch
of 1,000. Original sources use matched while loops. Source forms use 5,000
iterations; `native` compares a Kagari Rust callback with a Lua script helper and
is diagnostic only. `host_callback` invokes the same checked Rust helper through
both adapters. Interface/shared-generic rows match algorithms, not type systems.

| Workload | Kagari (us) | Lua (us) | K/L | Kagari process medians (us) |
| --- | ---: | ---: | ---: | --- |
| arithmetic | 1,568.350 | 891.100 | 1.76 | 1,562.200..1,574.500 |
| arrays | 11,748.100 | 145.950 | 80.49 | 11,734.100..11,762.100 |
| branches | 2,169.750 | 1,480.500 | 1.47 | 2,114.000..2,225.500 |
| calls | 8,690.450 | 433.050 | 20.07 | 8,673.400..8,707.500 |
| entry | 2.800 | 0.061 | 46.02 | 2.779..2.822 |
| fibonacci | 18,659.850 | 469.050 | 39.78 | 18,499.000..18,820.700 |
| maps | 9,486.850 | 131.700 | 72.03 | 9,471.600..9,502.100 |

| Workload | Kagari (us) | Lua (us) | K/L | Kagari process medians (us) |
| --- | ---: | ---: | ---: | --- |
| forms_byte_state | 21,378.550 | 212.000 | 100.84 | 21,316.400..21,440.700 |
| forms_capture_cell | 9,551.550 | 218.400 | 43.73 | 9,480.200..9,622.900 |
| forms_concrete_generic | 4,252.550 | 189.700 | 22.42 | 4,204.800..4,300.300 |
| forms_direct | 210.150 | 118.350 | 1.78 | 205.600..214.700 |
| forms_field | 1,085.600 | 180.700 | 6.01 | 1,082.800..1,088.400 |
| forms_helper | 4,176.600 | 195.350 | 21.38 | 4,174.700..4,178.500 |
| forms_host_callback | 5,127.500 | 384.550 | 13.33 | 5,111.400..5,143.600 |
| forms_interface | 12,603.000 | 217.150 | 58.04 | 12,437.300..12,768.700 |
| forms_native | 5,149.050 | 196.550 | 26.20 | 5,126.200..5,171.900 |
| forms_shared_generic | 18,723.250 | 205.600 | 91.07 | 18,099.300..19,347.200 |
| forms_string_calls | 10,463.150 | 215.800 | 48.49 | 10,411.000..10,515.300 |
| forms_string_constants | 5,858.300 | 140.500 | 41.70 | 5,852.300..5,864.300 |

The numeric matrix uses 20,000 iterations. Kagari uses while and fixed-width
checked arithmetic/casts; Lua uses numeric-for and its integer/double domains.
These are bounded-input diagnostics, outside the matched parity gate. In
particular, f32 is not equivalent to Lua's double semantics, and the rows do not
justify ranking integer widths by implementation quality.

| Workload | Kagari (us) | Lua (us) | K/L | Kagari process medians (us) |
| --- | ---: | ---: | ---: | --- |
| numeric_f32 | 1,183.450 | 444.000 | 2.67 | 1,183.400..1,183.500 |
| numeric_f64 | 1,431.450 | 593.550 | 2.41 | 1,191.000..1,671.900 |
| numeric_i16 | 1,880.550 | 913.850 | 2.06 | 1,467.500..2,293.600 |
| numeric_i32 | 1,435.250 | 723.450 | 1.98 | 1,432.500..1,438.000 |
| numeric_i64 | 1,508.400 | 728.200 | 2.07 | 1,440.500..1,576.300 |
| numeric_i8 | 1,467.350 | 726.300 | 2.02 | 1,452.800..1,481.900 |
| numeric_u16 | 1,374.100 | 722.300 | 1.90 | 1,367.200..1,381.000 |
| numeric_u32 | 1,743.350 | 761.800 | 2.29 | 1,431.400..2,055.300 |
| numeric_u64 | 1,403.550 | 725.250 | 1.94 | 1,403.500..1,403.600 |
| numeric_u8 | 1,402.550 | 732.300 | 1.92 | 1,369.800..1,435.300 |

### Independent instruction and lifetime observations

After throughput, the existing Windows sampler ran the same saved executable/PDB
for every original and source-form row, one process at a time. Each has three
warmups and a ten-second ordinary execution window. GC/object deltas come from
that window; observer-based Kagari counts and Lua instruction hooks run separately,
outside the window. Object counts exclude executable metadata records, including
admitted method computations. Counts are logical VM operations, not CPU instructions
or equally costly units. Sampling timings are not substituted into the tables.

| Workload | Kagari instructions | Lua instructions | Objects / invocation | Collections / invocation | Unresolved RIP samples |
| --- | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 300,011 | 250,007 | 0.000 | 0.0000 | 99.6% |
| arrays | 56,021 | 42,012 | 1.000 | 2.0000 | 43.7% |
| branches | 390,012 | 309,968 | 0.000 | 0.0000 | 99.2% |
| calls | 120,011 | 110,007 | 0.000 | 0.0000 | 37.3% |
| entry | 2 | 2 | 0.000 | 0.0000 | 68.6% |
| fibonacci | 164,183 | 120,400 | 0.000 | 0.0000 | 27.9% |
| maps | 46,021 | 24,012 | 2001.000 | 6.0000 | 50.6% |
| byte_state | 130,014 | 80,523 | 2.000 | 1.0000 | 25.0% |
| capture_cell | 70,013 | 75,007 | 2.000 | 0.0057 | 46.5% |
| concrete_generic | 55,008 | 60,007 | 0.000 | 0.0000 | 47.6% |
| direct | 40,008 | 40,006 | 0.000 | 0.0000 | 98.4% |
| field | 60,010 | 55,008 | 1.000 | 0.0019 | 57.7% |
| helper | 50,008 | 65,007 | 0.000 | 0.0000 | 41.1% |
| host_callback | 30,008 | 45,006 | 0.000 | 0.0000 | 46.2% |
| interface | 55,010 | 65,009 | 1.000 | 4.9107 | 41.9% |
| native | 30,008 | 65,007 | 0.000 | 0.0000 | 43.0% |
| shared_generic | 60,010 | 60,009 | 1.000 | 4.9196 | 31.1% |
| string_calls | 90,008 | 77,506 | 0.000 | 0.0000 | 35.2% |
| string_constants | 70,008 | 52,506 | 0.000 | 0.0000 | 42.4% |

RIP samples use local release PDB names only when size/unwind boundaries verify the
address. Many addresses remain unresolved, especially scalar loops. Identified
call samples include route selection, installation validation, frame/window setup,
driver transitions, polling and hashing. They corroborate those paths but do not
partition total execution into CPU percentages; unresolved samples must not be
relabelled as dispatch, numeric kernels or some nearby PDB symbol. No new assembly
or hardware-counter attribution was collected. The prepared operation is 24 bytes,
canonical bytecode instruction 144 bytes, Value and return packet 16/24 bytes on
this build; canonical size is not the hot-stream footprint.

### Current mechanisms and avoidable work

**Scalar loops (arithmetic, branches, direct, numeric).** The old 550,015-operation
arithmetic stream no longer applies: arithmetic executes 300,011 operations versus
Lua's 250,007, with 50,004 remaining Moves. Branches executes 390,012 versus
309,968, with 60,004 Moves. Direct is already 40,008 versus 40,006. Unified slots,
direct destinations, constant operands and predicate branches are implemented.
Remaining work includes transport retained by conservative placement, per-instruction
PC/initialization/state checks, and indirect calls to shared numeric payload kernels
returning Result. Checked overflow, source width, trap position and cancellation
are real contracts; source code alone does not prove which checks survive LLVM or
their elapsed shares. The current token check is inline, unlike the old Windows
assembly finding. See [scalar execution](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/frame/cursor/scalars.rs)
and [payload kernels](https://github.com/kagari-lang/kagari/blob/03246d94/crates/kagari-types/src/payload.rs).

**Small script calls (calls, fibonacci, helper, concrete_generic, string_calls).**
Helper takes 19.87 times direct time, although it dispatches only 1.25 times as many
Kagari operations and fewer than Lua's helper. Calls executes 120,011 operations
versus Lua's 110,007; no script objects or GC occur. Fibonacci admits 21,892 script
frames including main. Each invocation selects the current route, admits its
publication and arguments, reserves/initializes banks, copies parameters, publishes
dependencies, leaves/reenters the driver, retires the window and publishes return
values. [Route selection](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/module/dispatch/mod.rs)
captures current code through a Mutex; [installation validation](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/module/installation.rs)
also locks current metadata, and [frame admission](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/frame/admission.rs)
validates executable metadata again. Repeated registry/liveness admission inside
one callback-free transition and initializing parameter storage before overwriting
it are concrete ownership-review candidates, not permission to remove checks.
Same-publication correspondence no longer rebuilds an identity table, and direct
scalar calls already avoid temporary argument Vecs. Ordinary nested windows retire
at the tail; independent-session compaction does not explain these rows.

**Native/library routing (arrays, byte_state, string_constants, native,
host_callback, maps).** [prepare_calls](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/module/execution/calls.rs)
rewrites native imports into the common current-selection Call operation and sets
native_calls to zero. Thus the earlier region-native descriptors for String length
and Vec index/set are not selected by these ordinary prepared functions. This
source change is present in `4d9f2afa`; it prevents a pinned old native callback
from bypassing current publication selection. It also means every such operation
now pays explicit native frame admission, entry, result publication and return
through [native frames](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/frame/native.rs). Arrays has
8,001 native invocations (construction, 2,000 push, 4,000 get, 2,000 set), plus its
call to run. Byte_state has 15,000 index/set calls and one Vec construction.
String constants has 5,000 native len calls. A length load or scalar element read
is therefore surrounded by a general invocation protocol. Merely editing the old
cursor-native handler would not optimize these selected execution paths.

**Vec-specific repeated admission (arrays, byte_state).** Storage is already
Vec<i32>/Vec<u8>, not a boxed object per scalar. Sequence argument checking,
sequence-family admission and buffer access repeatedly resolve the same handle
and storage contract. [VecSet](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/native/primitive.rs)
checks its value signature and runs replacement preflight, then
[buffer_set](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/buffers.rs) repeats mutable/type/bounds
admission; multiple polls surround those stages. General SDK conversion may
reenter, so that gap requires revalidation; the closed primitive has no such gap.
Byte_state additionally executes 40,000 conversions, 25,005 Moves and 10,000
numeric operations for its explicit width/bit rules. These are additional costs,
not evidence that eight-bit arithmetic itself is 100 times slower. Arrays allocates
one script object and collects twice per workload; byte_state allocates two objects
and collects once. Per-element object allocation is not their explanation.

**Map insertion/results (maps).** Integer keys use the builtin-key branch, with
no script Hash/Eq invocation. `crates/kagari-runtime/src/gc/maps_sets.rs` (retired)
checks contains_key and reserves, then `crates/kagari-runtime/src/native/hash_storage.rs` (retired)
checks contains_key and reserves again before insert. The 2,000 inserts therefore
make 6,000 explicit membership/insertion searches, plus 2,000 gets (rehash work is
additional). In this baseline, constructing the `Option` result allocates a heap
enum and payload buffer for every successful get. The workload
allocates 2,001 script objects and collects six times, then separately executes
2,000 variant tests and 2,000 payload reads through
[canonical VM handlers](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/executor/aggregate_ops.rs).
Repeated searches and result protocol are concrete excess work; their separate
elapsed shares are unknown. IP11 previously rejected an insertion-only prototype
after it missed its timing target, so that experiment is not a promised solution.

**Interfaces and shared_generic.** Interface has 55,010 Kagari instructions versus
65,009 Lua; shared_generic has 60,010 versus 60,009. Slowdown therefore cannot be
explained by a large opcode-count multiplier. Each fresh
[MethodInvocation](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/objects/invocation.rs) repeatedly
constructs/views current selection during application, compatibility and admission;
admit then inserts a MethodComputation in the
[application store](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-runtime/src/execution_metadata/applications.rs).
The 5,000 calls therefore create 5,000 admitted metadata records, independently of
whether semantic application/environment caches hit. Retirement drops the frame
edge; records are reclaimed by metadata GC, not immediately on return. Both runs
collect about 4.9 times per workload despite creating only one ordinary interface
object. Shared_generic additionally validates type arguments, looks up an application,
transports scoped generic Values and validates adapted results. A Value carrying i32
is not itself a heap box. Application-cache hits do not eliminate this invocation
work, and historical zero warm application-allocation claims do not cover it.

**Captured cell and fields.** capture_cell creates one closure and one cell per
workload, not per iteration. Its 5,000 calls add 10,000 ReadCell and 5,000 WriteCell
operations through canonical VM boundaries; those repeatedly acquire frame/slot/type
and checked heap access. Field uses the prepared scalar-field path and only one
struct allocation per workload; 10,000 field reads and 5,000 writes still admit the
current heap identity/layout, acquire storage and decode/encode field bytes. Neither
row is repeated object copying. Cell access needs shared mutation semantics; fields
must keep alias-visible writes and trap order. A prepared cell operation is a
candidate for the existing region owner, not scalar replacement across arbitrary calls.

**Strings and entry.** Both warmed string windows allocate zero script objects and
perform zero GC. Literal materialization is once per module constant pool; handle
copies do not copy the 62/68-byte texts. string_constants is primarily the length
call protocol plus managed transport; string_calls adds 5,000 identity script calls
and managed argument/result admission. Entry executes the same two logical operations
as Lua but includes SDK selection/context validation, outer session scope, VM nested
scope admission (same session, not a second independent session), frame execution,
rooted result/report creation and retirement. Its 2.800 us host cost is a distinct
embedding/API question, not the scalar engine's arithmetic throughput.

### Direct bytecode inspection, 2026-10-27

A follow-up inspection compiled the full SOURCE string from the source-form harness
with the same declared native_step interface, default compilation options and SDK
artifact verification. A temporary Rust probe linked the existing release libraries
and used PreparedDisassembly to inspect the resulting validated artifact. No runtime
source or benchmark timing changed. direct has eight logical slots (state=s0,
sum=s1, i=s2) and fifteen stored instructions. The existing execution count of
40,008 is exactly five entry operations, 5,000 iterations of eight operations,
one final predicate and two exit operations. Simplified operand spelling below
resolves constant-pool operands and abbreviates checked i32 operation names:

```text
00  load_const s0, 1
01  load_const s3, 0
02  move s1, s3
03  move s2, s3
04  jump 05
05  predicate_branch.lt s2, 5000, then=06, else=13
06  mul s4, s0, 3
07  add s5, s4, 7
08  rem s6, s5, 251
09  move s0, s6
10  checked_add s1, s1, s6
11  checked_add s2, s2, 1
12  jump 05
13  move s7, s1
14  return s7
```

The hot redundancy candidate is 08-10: the final remainder can commit directly to
state, with the following sum reading state, eliminating the 5,000 executions of
09. Multiplication/addition must keep their intermediate results separate from
state: if either traps, the assignment must not partially commit. The current
[placement rule](https://github.com/kagari-lang/kagari/blob/03246d94a1a153b18746f0c245ec2c07cb015421/crates/kagari-compiler/src/bytecode/placement.rs) only redirects
an adjacent producer/Move when the temporary's sole use is that Move. The displayed
result also supplies the sum, so this multi-use form requires a more general proof
and rewriting of later uses. Full types, origin selection, debugger availability
and successful assignment publication still constrain the transformation.

The jump at 04 targets the immediately following instruction; the return temporary
at 13 carries no additional computed value; and the zero temporary at 01-03 uses
three instructions where two direct constant-to-home writes could suffice. These
are entry/exit savings, not per-iteration costs. Together with the hot Move, an
illustrative compact form would have eleven stored instructions and 35,005 dynamic
operations, assuming those origin/debug/commit proofs are supplied. This is a
work-count proposal, not an implemented change or a measured elapsed improvement.
Scalar physical slot reuse does not itself remove the Move instruction/dispatch.

Constant operands 3, 7, 251, 1 and 5000 already avoid per-iteration LoadConst;
PredicateBranch already combines comparison and control without materializing a
Boolean slot. There is no repeated type resolution, heap operation or call in the
loop body. The arithmetic operations, loop predicate and backedge do real work;
intermediate slots alone are not proof of redundant operations. The full disposable
dump is target/lua-comparison/direct-bytecode.txt; the listing and method above
preserve the relevant evidence independently of that local file.

### Direct Lua instruction comparison, 2026-10-27

A temporary Rust probe linked the benchmark's existing mlua release library and
compiled the exact Lua direct source generated by forms.rs (the explicit while,
not numeric-for). Function::dump(true) produced the stripped 5.4 chunk. A local
reader followed the vendored Lua 5.4.9 ldump.c layout and lopcodes.h bit fields,
checked its header/sizes/native test numbers, consumed the entire stripped chunk,
and resolved all instruction words/constants. The vendored Lua execution returned
569840 and its independently attached instruction hook counted exactly 40,006,
matching the original profile. No new execution timing was measured. The artifact
and reader are disposable target/lua-comparison/direct-lua54.luac and
read-direct-lua.py; relevant decoded facts are retained here.

Lua uses four register slots (state=R0, sum=R1, i=R2, scratch=R3), two constants
K0=3/K1=251, and nineteen 32-bit instruction words. Its decoded body is:

```text
00 LOADI    R0, 1
01 LOADI    R1, 0
02 LOADI    R2, 0
03 LOADI    R3, 5000
04 LT       R2, R3, polarity=0
05 JMP      17
06 MULK     R3, R0, K0
07 MMBINK   (multiply fallback)
08 ADDI     R3, R3, 7
09 MMBINI   (add fallback)
10 MODK     R0, R3, K1
11 MMBINK   (modulo fallback)
12 ADD      R1, R1, R0
13 MMBIN    (add fallback)
14 ADDI     R2, R2, 1
15 MMBINI   (add fallback)
16 JMP      03
17 RETURN1  R1
18 RETURN0
```

Successful integer arithmetic skips its following metamethod fallback. LT consumes
or skips its following jump without a second dispatch. RETURN0 is unreachable after
the explicit return. The successful iteration therefore dispatches eight handlers:
LOADI bound, LT/conditional control, MULK, ADDI, MODK, ADD, ADDI and the backedge
JMP. Its temporary R3 also holds the bound, so LOADI 5000 executes on every check,
including the last failed check. This explains exactly 40,006 total dispatches:
three initializations, 5,000 * eight handlers, two final-check handlers and RETURN1.
Fallback instruction words still occupy code storage; they do not add five dispatches
per successful iteration.

The proposed [Kagari target](bytecode-optimization-plan.md#direct-target-instruction-shape-2026-10-27)
has eleven semantic instructions, four target scalar locations and 30,005 dynamic
operations with the entry guard retained (30,004 after proving that guard true).
Both engines can use one scratch register, write the final remainder directly to
state and update sum/i in place. Kagari's target saves a standalone bound load
through its constant comparison operand, and saves the unconditional backedge
through a conditional-backedge layout. This is two fewer dispatches per successful
iteration (six versus eight), about 25% fewer dynamic dispatches for this fixture.
The earlier placement-only target has seven per iteration / 35,005 total; current
unmodified Kagari still has eight / 40,008. These are representation/work-count
comparisons, not measured CPU instruction counts or elapsed speedups.

Storage density is a separate result. Lua's nineteen encoded words occupy 76 bytes
of instruction code, including the skipped fallbacks/dead return. Current Kagari
prepared instructions are 24 bytes each and scalar sites occupy additional tables.
If eleven target instructions retain that representation, their instruction array
alone is 264 bytes before sites/origins/layouts; the target has no finalized new
encoding. Do not claim that fewer operations automatically gives a smaller hot code
representation. Lua's wire chunk size, Kagari's serialized artifact size and their
complete runtime metadata are not being equated with these instruction arrays.

Primary confirmation: vendored PUC Lua 5.4.9
[lopcodes.h](https://www.lua.org/source/5.4/lopcodes.h.html),
[lvm.c](https://www.lua.org/source/5.4/lvm.c.html) arithmetic skip and comparison/jump
macros, and [ldump.c](https://www.lua.org/source/5.4/ldump.c.html). Kagari arithmetic
retains checked i32 commits; Lua has dynamic numeric/metamethod handling and different
integer overflow semantics. One handler in either engine is not an equal unit of
machine work. No runtime source, compiler pass or benchmark fixture was changed.

### Review order and preserved guarantees

1. Review the selected call/native owner first: carry current target and admission
   facts through one closed transition; avoid repeated selection/registry checks
   where the synchronous publication guard proves stability. Preserve candidate
   restrictions, current-call reload semantics, depth, cancellation, traces, reentry,
   native result rooting and suspended exact bodies. Never restore a stale callback
   captured only in the caller's old publication. The reusable semantic application
   and one admitted computation need distinct lifetimes; investigate frame-owned
   selection rather than mandatory GC records for every synchronous invocation.
2. Address native collection transactions within the existing joint GC/native
   collection plans, retaining one owner for checked handle access, type/mutation
   admission, accounting and fallible reserve/commit. Do not revive the rejected
   IP11 prototype or run a parallel concrete-container migration. Preserve custom
   key callbacks, SDK reentry gaps and replacement-without-growth behavior.
3. Review prepared enum/cell handlers and general enum representation separately.
   Option discrimination is required; one heap object/payload buffer plus separate
   boundary dispatches is a representation choice. A map-only sentinel shortcut
   would create incompatible semantics. A new GC alone does not remove these allocations.
4. Revisit scalar kernels/transport using new machine-code attribution after the
   common invocation boundary is understood. Keep source-width arithmetic and
   executable/inspection proofs; do not remove initialization checks or per-instruction
   observations merely because a source program typechecks.

Mature references checked for this diagnosis: Lua 5.4.9
[lvm.c](https://www.lua.org/source/5.4/lvm.c.html) and
[ldo.c](https://www.lua.org/source/5.4/ldo.c.html) keep ordinary script calls in the
interpreter with arguments already in stack slots and implement length/table
access as VM operations; [ltable.c](https://www.lua.org/source/5.4/ltable.c.html)
owns table storage. Rust 1.99.1
[Entry](https://doc.rust-lang.org/std/collections/hash_map/enum.Entry.html) carries an
occupied/vacant lookup into update. These support ownership/transport models, not
copying Lua pointers or unchecked integer semantics into Kagari. Kagari additionally
requires checked runtime handles, explicit native-frame observability, hot publication
selection and fallible allocation/commit order. Any implementation needs a frozen
same-machine candidate/baseline comparison plus focused ownership, reload, cancellation,
depth, alias/effect/trap-order and source-free validation; these analysis measurements
activate no new implementation phase and do not close existing performance gates.

Historical BO08 commands, run sequentially on that revision (including the retired
`shared_generic` workload):

```text
uv run python scripts/benchmark_lua.py --interpreter-only
uv run python scripts/benchmark_lua.py --source-forms
uv run python scripts/benchmark_lua.py --numeric-matrix
uv run python scripts/profile_lua_comparison.py entry arithmetic branches calls fibonacci arrays maps --executable target/release/kagari-lua-benchmark.exe --pdb target/release/kagari_lua_benchmark.pdb
uv run python scripts/profile_lua_comparison.py direct helper concrete_generic interface shared_generic capture_cell field native byte_state host_callback string_constants string_calls --source-forms --executable target/release/kagari-lua-benchmark.exe --pdb target/release/kagari_lua_benchmark.pdb
```

Raw reports were saved under target/lua-comparison at 20261027T034301Z,
20261027T034721Z-forms and 20261027T034746Z-numeric; profiles at
profile/windows-20261027T034806Z and profile/windows-20261027T035017Z. These are
disposable evidence, not required links or documentation dependencies. This report
retains the method, scope, results and source explanation. No production code or
test assertions changed; full workspace tests/feature/backend CI were not run.

## Program-owned instance scheduling, 2026-10-26

### Method and workload

Baseline `71e72b02be2b5113a0785207a28f00aaa8f4c628` retains whole-module demand
rebuild rounds; candidate `8244d7f7081f73a236e90945e1c348ba63d066cc` retains module
products and scans newly generated bodies. Both trees were clean during the paired
measurement. The [maintained harness](../crates/kagari-compiler/src/tests/source_programs/worklist.rs)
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

Build the selected test executable, then run the executable reported by Cargo under
macOS `/usr/bin/time -l`; do not include Cargo/build memory in the measured process:

```text
cargo test -p kagari-compiler --lib tests::source_programs::worklist::bounded_worklist_measurements --no-run --message-format=json
```

At these revisions Cargo reported this executable; use the path from the build
output on other toolchains rather than assuming the hash is stable:

```text
/usr/bin/time -l target/debug/deps/kagari_compiler-a6a945148dfa7197 tests::source_programs::worklist::bounded_worklist_measurements --ignored --exact --nocapture --test-threads=1
```

Baseline build/run preceded candidate build/run, serially, in separate fresh
processes. OS caches were not flushed, and there was no randomized ordering,
warmup policy, thermal isolation or external-process isolation. The cold baseline
Rust build (3m46s) and cached candidate build (0.04s) are excluded from the results.
No script execution was measured.

### Paired observations

Times are median milliseconds, baseline -> candidate. Initialization and generation
counts are per measured lowering call, not history preparation. Candidate
verification/pass counts, instructions and encoded MIR sizes were unchanged.

| Workload | Retained | Checking ms | Lowering ms | Module initializations | Body generations | Verification / passes | Instructions | MIR bytes |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Tiny | No | 737.972 -> 441.807 | 708.277 -> 277.983 | 78 -> 39 | 2 -> 1 | 1 / 2 | 2 | 707124 |
| Chain 2 | No | 738.362 -> 442.492 | 1026.313 -> 279.114 | 123 -> 41 | 6 -> 3 | 1 / 3 | 8 | 715472 |
| Chain 2 | Yes | 838.734 -> 444.025 | 1126.773 -> 354.097 | 123 -> 41 | 5 -> 3 | 2 / 3 | 7 | 715085 |
| Chain 4 | No | 672.325 -> 452.301 | 1183.041 -> 280.251 | 215 -> 43 | 15 -> 5 | 1 / 5 | 14 | 723876 |
| Chain 4 | Yes | 499.006 -> 452.031 | 702.804 -> 353.736 | 129 -> 43 | 7 -> 5 | 2 / 3 | 13 | 723489 |
| Chain 8 | No | 539.428 -> 472.049 | 1575.359 -> 281.243 | 423 -> 47 | 45 -> 9 | 1 / 9 | 26 | 740684 |
| Chain 8 | Yes | 512.099 -> 471.717 | 683.674 -> 354.936 | 141 -> 47 | 11 -> 9 | 2 / 3 | 25 | 740297 |
| Fan-out 2 | No | 490.266 -> 455.354 | 587.186 -> 280.261 | 126 -> 42 | 8 -> 4 | 1 / 3 | 14 | 720627 |
| Fan-out 2 | Yes | 473.678 -> 447.656 | 659.466 -> 351.893 | 126 -> 42 | 6 -> 4 | 2 / 3 | 10 | 719321 |
| Fan-out 4 | No | 505.317 -> 479.966 | 581.730 -> 282.852 | 132 -> 44 | 12 -> 6 | 1 / 3 | 26 | 730951 |
| Fan-out 4 | Yes | 478.372 -> 457.578 | 649.049 -> 353.645 | 132 -> 44 | 8 -> 6 | 2 / 3 | 16 | 727807 |
| Fan-out 8 | No | 557.357 -> 532.938 | 583.771 -> 284.134 | 144 -> 48 | 20 -> 10 | 1 / 3 | 50 | 751599 |
| Fan-out 8 | Yes | 498.440 -> 477.927 | 648.565 -> 355.829 | 144 -> 48 | 12 -> 10 | 2 / 3 | 28 | 744779 |

Every candidate sample initializes exactly the final module count and generates
exactly the final unique body count. Required scheduling passes and the second
retained-demand verification remain; the result is not a one-pass compiler.
MIR byte lengths alone do not establish byte-for-byte equality; the separate
registration-order canonical-output test passed on the candidate.

| Whole-harness process metric | Baseline | Candidate |
| --- | ---: | ---: |
| Elapsed seconds | 83.91 | 44.82 |
| User / system CPU seconds | 71.35 / 0.13 | 44.71 / 0.09 |
| Maximum resident set size, bytes | 191954944 | 149422080 |
| Maximum resident set size, MiB | 183.062 | 142.500 |

RSS covers all 39 samples, source checking, history preparation, encoding, library
initialization and allocator retention. It is not lowering-only peak memory or
per-workload memory. This is macOS `time`'s maximum resident set size, not its
separate peak-memory-footprint statistic. No allocation-level ownership measurement
or large-project capacity result is claimed.

### Interpretation and remaining work

Counts establish elimination of module/body regeneration for these bounded shapes.
Checking times also changed substantially although that workload was identical;
this ordered pair therefore does not establish a precise speedup ratio. There is
no runtime-speed, universal complexity, startup-goal or release-profile claim.

A separate candidate-only attribution run on `8244d7f7` plus test instrumentation
and enabled scheduling assertions extracted uses exactly once per final body.
The same 39-sample harness passed. Candidate snapshot/evidence/optimization/verification
accounted for 71.827-138.042 ms of ordinary median lowering (443.787-611.444 ms),
and 166.424-274.421 ms of retained median lowering (514.743-769.502 ms). These are
ranges of workload medians, not matched baseline ratios. The timing excludes
coverage expansion and construction-closure work, which remain separately bounded
but unattributed. Large timing differences from the paired run reinforce the
noise limitation; no further optimization was added to chase a transcript target.

Five maintained scheduling cases assert once-only initialization, body generation
and scheduling extraction for chains, converging demand, recursion, late retained
bodies after bridge emission, and persistent shared-layout binders. The
[closed-table test](../crates/kagari-compiler/src/source/program/scheduler/tests.rs)
separately preserves table-only versus explicit-layout charging. Existing focused
compiler checks cover imported generics, private layout arguments, static/closure
obligations, foreign default origins, canonical output, interface budgets,
cancellation, update evidence and optimization failure isolation. Four selected
SDK checks cover shared helpers, source-free witness/layout rejection and current
operation selection after retained-demand publication. Local structure, formatting,
workspace all-target Clippy and diff checks passed. Full workspace tests and the
complete feature/backend/platform matrix remain CI-owned and unrun locally.

Two discarded inputs exposed [pre-existing shared-body admission defects](review.md#shared-body-admission-follow-ups),
reproduced at both `71e72b02` and the candidate. They were not repaired by R7.
Further frontend latency, R8 invalidation, artifact pruning and phase-specific
assembly/proof optimization remain separately scoped work.

## RL03 exact version identity and bounded retention, 2026-10-23

### Scope and before/after evidence

Baseline: `fd661985027dc2fe71b6d094f5e4ae670bd96bd1`, after RL02, initially clean.
Before changing production, a test-only probe in the existing native execution
owner prepared one referenced program, loaded source -> A -> B, and recorded
actual `Weak<BytecodeModule>` liveness. It passed with the original payload-backed
marker: the source allocation survived source drop and A drop, while A's remapped
allocation expired after A drop; the source expired only after B drop.

After: RL03 working-tree changes on that baseline. A private `Arc<VersionToken>`
replaces the original module-array marker, and `version_definitions` is removed.
`same_version` still compares root plus allocation identity. Normalization still
imports from the current immutable scope and preserves destination reference IDs,
exports, execution preparation and dependency facts. Independent equal programs
remain distinct. Native/AOT production consumers and executable leases are unchanged.

| Observation after dropping the named owners | Before: source alive | After: source alive | Intermediate A alive, before/after |
| --- | ---: | ---: | --- |
| Source preparation/context | 1 | 0 | 1 / 1 |
| A loaded handle/runtime | 1 | 0 | 0 / 0 |
| B native handle/loaded handle/runtime | 0 | 0 | 0 / 0 |

The maintained [normalization test](https://github.com/kagari-lang/kagari/blob/96980a7f8155ecc81cbbeeb06e3ba9658a01376b/crates/kagari-runtime/src/native/tests/native_execution/lifecycle.rs)
uses the existing two-instruction `Jump(1); Return(None)` native fixture and adds
one empty nominal `Record` layout. It observes every module Arc (one module in
this fixture), checks A/B-local IDs and portable paths, rejects a later ID through
A's immutable accepted prefix, and executes the installed B native fixture after
source and A release. The baseline used the same release schedule with source-live
assertions at the first two checkpoints; the current test requires source-dead.
No baseline flag or obsolete production implementation remains.

The [private token test](https://github.com/kagari-lang/kagari/blob/96980a7f8155ecc81cbbeeb06e3ba9658a01376b/crates/kagari-runtime/src/module/tests.rs) retains only
the token after old descriptor drop: original/current bytecode, descriptor and
execution-preparation Weaks expire. Before dropping that descriptor, its registry
entry is retired and executable admission/lease registration are rejected. A
same-token/different-root comparison remains unequal. Existing identity tests
retain independent-equal, foreign-runtime and intentionally shared reference-free
current-payload controls; referenced same-context normalization also shares current
records. These tests do not claim that a token grants execution authority.

### Environment and reproducible probes

Windows `x86_64-pc-windows-msvc`; Intel Core i7-10700F, 8 cores / 16 logical CPUs;
rustc 1.99.1 (`58cf8f9c3`, 2026-10-13), Cargo 1.99.1, LLVM 23.1.1. Default workspace
`target` and Cargo build parallelism. The ownership correctness tests used the
workspace test profile (dev optimization level 1, debug information). Allocation
probes used the workspace release profile and `execution-diagnostics`, one test
thread, and a single allocation observation per matrix cell. Existing build caches
were reused; the changed runtime/test targets were rebuilt. Cargo invocations were
serialized. There are **no elapsed-time, speedup, peak-memory or RSS claims**.

The maintained [private probe source](https://github.com/kagari-lang/kagari/blob/96980a7f8155ecc81cbbeeb06e3ba9658a01376b/crates/kagari-runtime/src/native/tests/native_execution/lifecycle/probes.rs)
reuses the [existing allocator counter](https://github.com/kagari-lang/kagari/blob/96980a7f8155ecc81cbbeeb06e3ba9658a01376b/crates/kagari-runtime/src/diagnostics/allocations.rs),
not a public instrumentation extension. It counts successful allocation/reallocation
requests, gross requested bytes and signed net requested bytes on the test thread.
It includes fixture holder/observer containers; it does not count allocator overhead,
other threads or executable mappings. Weak observers retain Arc allocation shells
until their own drop, even after payload destruction. Final balanced teardown is
asserted separately from payload Weak expiry and registry retirement.

```text
cargo test -p kagari-runtime --release --features execution-diagnostics --lib -- --ignored identity_domain_retention_probe type_only_provenance_retention_probe --nocapture --test-threads=1
```

This selects two ignored tests, not all diagnostics. The exact finite matrices are
3 counts (1/16/128) x 2 name policies x 2 installation lifetimes x 2 snapshot policies
= 24 domain cells, and 3 counts x 4 holder kinds = 12 provenance cells. All passed.
The existing native fixture supplies instructions, function metadata and ABI; the
local `scoped_program` helper supplies the nominal record. No source compiler or
large generated workload is required to construct these probe inputs.

### Identity-domain observations and decision

Inputs are independently verified before allocation accounting. The module identity
and instruction/layout shape stay fixed. Names are `Record000` repeatedly or the
fixed-width sequence `Record000` through `Record127`. Each cycle creates a runtime
from an empty prepared native installation, loads one input, optionally retains its
post-load table snapshot, and drops the loaded handle/runtime. Every remapped module
Weak expires at that cycle's end, even when snapshots or installation remain.

The retained arm keeps one `NativeInstallation`; the independent arm prepares and
drops a fresh installation each cycle. Table IDs are asserted equal across retained
cycles and unequal across independent cycles. This directly exercises the writer
shared by installation clones. SDK `new_session()` clones that same installation;
it is not an independent runtime identity domain. No source-session compiler-cache
measurement is claimed.

`cycles` below is net bytes after all runtimes are dropped; `snapshots` is net after
dropping the snapshot holder vector, while a retained installation is still alive.
The vector reserves 16*N bytes even in the released-snapshot control. All final net
counts after installation drop are **zero**. Request/gross totals include runtime
construction, installation preparation, linking and their teardown, but exclude
pre-verification of the retained input programs.

| N | Installation | Names | Keep snapshots | Requests | Gross bytes | Net after cycles | Net after snapshots |
| ---: | --- | --- | --- | ---: | ---: | ---: | ---: |
| 1 | Independent | Either | No | 523 | 49710 | 16 | 0 |
| 1 | Independent | Either | Yes | 523 | 49710 | 13116 | 0 |
| 1 | Retained | Either | No | 523 | 49710 | 14212 | 14196 |
| 1 | Retained | Either | Yes | 523 | 49710 | 14212 | 14196 |
| 16 | Independent | Repeated | No | 8353 | 795360 | 256 | 0 |
| 16 | Independent | Repeated | Yes | 8353 | 795360 | 209856 | 0 |
| 16 | Independent | Distinct | No | 8353 | 795360 | 256 | 0 |
| 16 | Independent | Distinct | Yes | 8353 | 795360 | 209856 | 0 |
| 16 | Retained | Repeated | No | 5893 | 394395 | 14452 | 14196 |
| 16 | Retained | Repeated | Yes | 5893 | 394395 | 14452 | 14196 |
| 16 | Retained | Distinct | No | 5910 | 399227 | 17108 | 16852 |
| 16 | Retained | Distinct | Yes | 6103 | 641910 | 219082 | 17600 |
| 128 | Independent | Repeated | No | 66817 | 6362880 | 2048 | 0 |
| 128 | Independent | Repeated | Yes | 66817 | 6362880 | 1678848 | 0 |
| 128 | Independent | Distinct | No | 66817 | 6362880 | 2048 | 0 |
| 128 | Independent | Distinct | Yes | 66817 | 6362880 | 1678848 | 0 |
| 128 | Retained | Repeated | No | 45989 | 2968043 | 16244 | 14196 |
| 128 | Retained | Repeated | Yes | 45989 | 2968043 | 16244 | 14196 |
| 128 | Retained | Distinct | No | 46123 | 3003003 | 35732 | 33684 |
| 128 | Retained | Distinct | Yes | 47770 | 6238526 | 2678714 | 38752 |

N=1 "Either" combines two identical observations, not an omitted name-policy cell.
The final loaded table contains 116 records / 41 symbols in every independent cell
and every retained/repeated cell. Retained/distinct counts are 116/41, 131/56 and
243/168 at N=1/16/128. The installation includes runtime builtin registration:
these are not counts of just the single script struct.

**Decision: retain the present installation-scoped writer for this lifetime.**
Repeated-name churn is flat after runtime/snapshot release (14196 bytes), distinct
names grow within the deliberately retained owner, and all measured allocations
balance after final owner release. There is no demonstrated process-global payload
leak. Hosts requiring unrelated identity lifetimes can prepare independent
installations; cloning sessions does not reset the writer. Retaining all distinct
prefixes is materially more costly (2678714 live requested bytes at 128), so this
result does not endorse unbounded snapshot/name retention. The
[common-owner follow-up](#common-owner-snapshot-backing-and-capacity-follow-up)
separately records private capacities, append-time COW isolation and backing-snapshot
Weak evidence. Runtime totals are not a substitute for that evidence or a measured peak.

### Type-only provenance observations and decision

One fixed `Record` layout and the two-instruction Unit function are loaded, then
replaced with independently prepared generations N times. Only the selected old
holder is retained per generation: none, `StructLayoutRef`, nominal `TypeArgument`,
or `InstalledNativeFunction`. Source metadata is outside allocation accounting;
all verified/loaded old owners other than the selected holder are released. The
final current version stays alive through both collection checkpoints.

After publication/collection, layout facts and nominal paths remain readable.
Retired layout owners fail executable admission. Native controls retain executable
leases and are actually invoked, returning Unit. Every old module Weak and every
native product-owner Weak expires after the final holder drop and collection;
all old registry entries are then absent. The native fixture controls ownership and
invocation, not OS executable-page accounting; the separate real AOT test below
covers library-owner lifetime.

`R/P` is old registered modules / live old bytecode payloads. Request/gross columns
are sampled at the first retirement checkpoint, before readability/native calls.
`holders` is net after those checks, holder drop and another collection. It includes
the current runtime, current code, store capacities and observer containers, not
just the old payload. Native invocation can warm execution storage, explaining why
its post-holder net differs from the non-native controls. Full runtime/container
teardown has zero net bytes in every cell.

| N | Holder | R/P | Requests | Gross bytes | Net after retirement | Net after holders |
| ---: | --- | --- | ---: | ---: | ---: | ---: |
| 1 | None | 0/0 | 1547 | 152079 | 22337 | 22281 |
| 1 | Layout | 0/1 | 1547 | 152079 | 25246 | 22281 |
| 1 | TypeArgument | 0/1 | 1559 | 152719 | 25702 | 22281 |
| 1 | Native | 1/1 | 1555 | 151764 | 25755 | 28641 |
| 16 | None | 0/0 | 13990 | 1172843 | 52689 | 51793 |
| 16 | Layout | 0/16 | 13990 | 1172843 | 99233 | 51793 |
| 16 | TypeArgument | 0/16 | 14182 | 1183083 | 106529 | 51793 |
| 16 | Native | 16/16 | 14173 | 1173483 | 107377 | 58513 |
| 128 | None | 0/0 | 106847 | 8817163 | 290577 | 283409 |
| 128 | Layout | 0/128 | 106847 | 8817163 | 662929 | 283409 |
| 128 | TypeArgument | 0/128 | 108383 | 8899083 | 721297 | 283409 |
| 128 | Native | 128/128 | 108271 | 8826123 | 728081 | 292817 |

Relative to None, Layout retains 2909 additional requested bytes per old generation
and TypeArgument 3365 for this small fixture: 372352 and 430720 bytes respectively
at 128. These differences include required type facts, program descriptors and
execution preparation, not exclusively instruction buffers. Payload Weak liveness,
not those byte differences or registry counters, proves the old code remains owned.

**Decision: separately scope a type/layout-provenance versus executable-payload
split.** A host keeping only nominal descriptors across reload can keep every old
program alive despite executable retirement; this is a concrete ownership mismatch
for that lifetime, demonstrated at 1/16/128 rather than inferred from pointer
identity. A future design must retain scoped IDs, immutable layout/associated-type
facts, accepted-prefix checks, old-object allocation compatibility and actual
callable/native dependency leases. This change implements no such split, no new
identity-domain writer and no cache/collector migration. The measured effect is not
a claim about production prevalence or larger-program byte savings.

### Focused validation and remaining limits

Seven selected runtime contracts passed: shared verified identity, referenced
source/A/B release, token/root/non-admission, scoped normalization/epochs, scoped
input snapshots, nominal origins without execution parents, and shared code with
private runtime instances. The two SDK tests
`rejects_equal_but_distinct_versions_before_compiling` and
`reload_reuses_candidate_code_and_keeps_old_native_entries_version_pinned` passed;
the latter asserts actual Native status, not fallback.

The exact AOT `installed_images_pin_versions_share_bindings_and_release_after_last_owner`
test first compiled but failed with `AotError("program not found")`: its default
`lld-link` was absent, and the PATH `link.exe` was Git's unrelated utility. It then
passed using the existing environment override, without SDK source changes:

```powershell
[Environment]::SetEnvironmentVariable('KAGARI_AOT_LINKER', 'C:\Program Files\Microsoft Visual Studio\18\Community\VC\Tools\MSVC\14.51.36231\bin\Hostx64\x64\link.exe', 'Process')
cargo test -p kagari --features aot-build --lib installed_images_pin_versions_share_bindings_and_release_after_last_owner -- --nocapture
```

That test links/loads real images, asserts Native execution of pinned old/new
results, rejects foreign/mismatched installation, and checks library-owner Weaks.
The linker override was process-local, not persisted. The scoped IDE build request
timed out; Cargo supplied successful compilation. An early token-test fixture used
persistent static initialization, which legitimately retained an old recipe; it
was replaced by a stateless fixture to isolate token ownership, not by weakening
retention assertions. A transient test-edit syntax error was corrected before the
successful selected runs.

Local structure, formatting, workspace all-target Clippy, diagnostics-feature
runtime all-target Clippy and diff checks passed. Full-workspace tests and complete
feature/backend/platform matrices were not run and remain CI-only. The common-owner
snapshot/capacity/COW checks below also passed. R19/R14 and payload-backed version
identity are resolved; the remaining type-only retention finding stays in
[review](review.md). No type/layout-code split or broader R13 closure is claimed.

### Common-owner snapshot backing and capacity follow-up

This supplies common-owner evidence independently of runtime
`Weak<BytecodeModule>` observations. The two owner-local
[historical table tests](https://github.com/kagari-lang/kagari/blob/2c6e22dfd/crates/kagari-common/src/identity/table/tests.rs) passed serially
on the same RL03 working tree/environment, using release, default features/target/
build parallelism and existing caches. No production changes were needed.

```text
cargo test -p kagari-common --release --lib identity::table::tests::rl03_imported_snapshots_release_source_and_intermediate_backings -- --exact --test-threads=1
cargo test -p kagari-common --release --lib identity::table::tests::rl03_snapshot_capacity_matrix -- --exact --nocapture --test-threads=1
```

The first test checks source -> A -> B exact imports with different local indices,
omitted identities and immutable accepted prefixes. Direct `Weak<TableData>`
probes expire after source/intermediate writer and snapshot owners drop, while
B still resolves the imported path. Retained snapshot controls stay alive until
explicitly dropped. Probes are captured after final mutation or protected by strong
snapshots during append, avoiding `Arc::make_mut` Weak disassociation as false release.

The second test seeds `probe::nested::Type0`, then repeats Type0 or appends Type1
through TypeN. Each pre-operation snapshot is retained or dropped before interning.
All 12 cells passed, including final backing release. `V` lists current capacities
for modules/symbols/nodes/depths; `I` is the capacity of each symbol/node index map.
The other three map capacities are always 3. Records and symbols have equal counts.
`C/S` means COW copies / retained handles sharing current; unique old backings equal
C. Extra V/M are summed capacity-times-element-size estimates for unique old vector/
map containers alongside current, not per-handle sums.

| N | Names | Keep snapshots | Records | V | I | C/S | Extra V/M slot bytes |
| ---: | --- | --- | ---: | --- | ---: | --- | --- |
| 1 | Repeated | No | 3 | 4/4/4/8 | 3 | 0/0 | 0/0 |
| 1 | Repeated | Yes | 3 | 4/4/4/8 | 3 | 0/1 | 0/0 |
| 1 | Distinct | No | 4 | 4/4/4/8 | 7 | 0/0 | 0/0 |
| 1 | Distinct | Yes | 4 | 2/6/6/8 | 7 | 1/0 | 168/240 |
| 16 | Repeated | No | 3 | 4/4/4/8 | 3 | 0/0 | 0/0 |
| 16 | Repeated | Yes | 3 | 4/4/4/8 | 3 | 0/16 | 0/0 |
| 16 | Distinct | No | 19 | 4/32/32/32 | 28 | 0/0 | 0/0 |
| 16 | Distinct | Yes | 19 | 2/36/36/36 | 28 | 16/0 | 10310/12332 |
| 128 | Repeated | No | 3 | 4/4/4/8 | 3 | 0/0 | 0/0 |
| 128 | Repeated | Yes | 3 | 4/4/4/8 | 3 | 0/128 | 0/0 |
| 128 | Distinct | No | 131 | 4/256/256/256 | 224 | 0/0 | 0/0 |
| 128 | Distinct | Yes | 131 | 2/260/260/260 | 224 | 128/0 | 555414/559116 |

Repeated identity retention shares one backing; retaining every distinct prefix
keeps N extra containers, including 8512 old node records at N=128 versus 131 in
current. COW still shares existing module/string payload Arcs. These capacity
estimates exclude nested payloads, Arc headers, map bucket/control overhead and
probe bookkeeping; they are not allocator-request counts, RSS or append-time peak
measurements. Weak expiry establishes backing-value destruction, not OS page return
or runtime executable release. This supports bounded snapshot lifetimes, not a new
identity-domain model or an elapsed-time/performance claim.

## RL02 transition-owned parking, 2026-10-23

### Scope, baseline and ownership

Before: `b47f79edef87bc976cb9d2743748297c0f9732b7` (RL01), initially clean.
The before probe was compiled and executed with only `cfg(test)` instrumentation
and the parking fixture added, **before any production edit**. After: the RL02
working-tree changes on that revision. Allocation/layout, version identity,
scheduler policy and RL03 are unchanged. No ABI/schema identifier changes.

[`ExecutionStack::try_park_ready`](https://github.com/kagari-lang/kagari/blob/fd661985027dc2fe71b6d094f5e4ae670bd96bd1/crates/kagari-runtime/src/frame/owned.rs)
now accepts `&mut Option<ExecutionStack>` and consumes it only after a successful
runtime-owned proof. Decline retains the runnable activation; errors retain it
for admission, trace capture and cleanup. The VM attempts this at slice exhaustion
and returns Runnable only after commit, instead of querying and proving again at
slice exit. `park_waiting` uses the same ownership slot but is strict and proves
fresh post-poll state. It never overwrites readiness. Ready commit sets the parked
flag before invoking the wake route; both paths end the activation and retain the
runtime-owned frames/roots. `can_park` is now crate-private admission machinery;
the obsolete public consuming `park` entrypoint is removed.

The ownership discipline follows the already selected
[Tokio 1.48.0 task harness](https://github.com/tokio-rs/tokio/blob/tokio-1.48.0/tokio/src/runtime/task/harness.rs):
commit state before notification. This does not import Tokio scheduling or imply
that a stack borrow freezes Kagari's interior-mutable heap. The actual proof stays
with Kagari's collection guard and checked value traversal. There is no transferable
permit, cached object safety, alternate collector or persistent traversal scratch.

[`GcHeap::with_async_values`](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/future.rs) owns one
visited set and temporary edge/pending buffers inside one collection-guarded
operation. Sequential frame root batches retain frame-order errors: an earlier
invalid graph still errors before a later frame can decline. Every root and emitted
Value is validated before object-identity deduplication, including differently
tagged aliases. [`collector::Visited`](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/collector.rs)
is the shared marking loop used by both existing marking and async retention.
Native trace hooks remain inside the guard; panic and ignored reentry/mutation
rejection still quarantine rather than becoming a declined slice.

Future capture, queued-factory closure/argument, queued-Future, awaitable and
post-poll checks remain independent. No proof crosses submission, conversion,
script execution or host polling. Claimed capture roots and output validation are
unchanged. A later transition rechecks mutable aliases.

### Environment and frozen probe

Windows x86_64-pc-windows-msvc, Intel Core i7-10700F (8 cores / 16 logical CPUs),
rustc 1.99.1 (`58cf8f9c3`, 2026-10-13), Cargo 1.99.1, LLVM 23.1.1.
Default workspace features, target directory and build parallelism. Cargo work was
serialized; no other Cargo workload was launched during either timing run. A
process inspection before the baseline build found no running cargo/rustc process.
No CPU pinning or machine-wide idle guarantee was established.

The durable fixture is
[`frame/owned/tests.rs`](https://github.com/kagari-lang/kagari/blob/fd661985027dc2fe71b6d094f5e4ae670bd96bd1/crates/kagari-runtime/src/frame/owned/tests.rs),
`parking_transition_probe`. It builds a checked `hold` function with no parameters,
one Return instruction and A managed HeapObject slots or A scalar I32 slots. It
creates D real owned frames and installs roots directly in their managed windows
for this owner-local retention test; it does not claim these injected values are
typed script assignments. Other selected tests exercise ordinary source/decoded
execution and await admission.

Each managed graph contains eight objects: one Unit cell wrapped in seven
single-element tuples. Shared frames reuse one graph; disjoint frames retain
separate graphs; cyclic frames reuse a graph whose cell points back to the outer
tuple. Each frame repeats its graph root A times. Scalar controls assert zero
managed slots. Cases are `(D,A) = (1,1), (4,1), (4,3)` for each shape. Setup,
initial admission parking, graph construction and teardown are outside measurement.
The disjoint fixture's unused seed graph is not a retained frame root and is not
included in the traversal counts.

[`gc/retention_probe.rs`](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/retention_probe.rs) is
compiled only for runtime unit tests. Its thread-local scope is filtered by heap
identity and reset on unwind. It counts proof entries, frame examinations, guarded
walk scopes, managed-root occurrences, object expansions and outgoing value-edge
visits. Distinct objects use complete generational HeapObjectIds; distinct edges
use `(source object ID, trace ordinal)`, not destination identity. The final cell's
Unit is a traced value edge in acyclic cases; the cycle replaces it with a heap
edge. Thus these fixtures each have eight outgoing **value** edges, not necessarily
eight heap-to-heap edges. Repeated work is total minus distinct. Root enumeration
is separate and is not deduplicated. These are not public or production statistics.

#### Reconstructing the before probe at `b47f79ed`

Use a separate checkout of `b47f79edef87bc976cb9d2743748297c0f9732b7`, leaving
its production parking and collector implementations unchanged. The following
recipe uses the retained source files linked above, not ignored logs or patches.
**Do not copy the entire current `frame/owned/tests.rs`: its other tests use
RL02-only APIs and will not compile against this baseline.**

1. Copy `gc/retention_probe.rs` in full to the same runtime source path. Create
   `frame/owned/tests.rs` containing **only** the six functions `module`, `graph`,
   `set_frame`, `fixture`, `transition`, and `parking_transition_probe` from the
   current file. Keep the last function's `#[test]` attribute. Do not copy any
   other test, the `TraceFailure` type or its implementation, or the waiting test
   module. Use exactly these imports for this subset:

   ```rust,ignore
   use crate::{
       Runtime,
       frame::ExecutionStack,
       gc::retention_probe::{measure, replace_cell},
       module::LoadedModule,
       session::owned::OwnedExecution,
       value::Value,
   };
   use kagari_abi::representation::ValueType;
   use kagari_bytecode::{
       instruction::BytecodeInstruction,
       module::{
           BytecodeFunction, BytecodeModule, FunctionMetadata, FunctionRecord,
           InstructionOrigin, RootSlotLayout,
       },
       program::{BytecodeProgram, ModuleRef},
   };
   use kagari_common::identity::metadata::DefinitionMetadata;
   use kagari_contract::ids::FunctionRef;
   use std::{hint::black_box, time::Instant};
   ```

2. Add the following test-only module declarations. The existing `mod owned;`
   in `frame.rs` stays unchanged; no other module wiring is needed.

   In `crates/kagari-runtime/src/gc.rs`:

   ```rust,ignore
   #[cfg(test)]
   pub(crate) mod retention_probe;
   ```

   In `crates/kagari-runtime/src/frame/owned.rs`:

   ```rust,ignore
   #[cfg(test)]
   mod tests;
   ```

   In both `frame/owned.rs` and `gc/future.rs`, add this module-scope import:

   ```rust,ignore
   #[cfg(test)]
   use crate::gc::retention_probe::{self, Event};
   ```

   Add only the instrumentation below to the baseline methods. Prefix **each**
   statement with `#[cfg(test)]`; do not copy the after implementation or its
   `with_async_values`/`Visited` machinery.

   | Baseline insertion point | Statement |
   | --- | --- |
   | `can_park`, before `self.validate_runtime(runtime)?` | `retention_probe::record(runtime.gc(), Event::Proof);` |
   | First statement in `can_park`'s `for frame in frames.iter()` body | `retention_probe::record(runtime.gc(), Event::Frame);` |
   | `validate_async_values` entry, before `ensure_no_native_borrow` | `retention_probe::record(self, Event::Walk);` |
   | Immediately after that Walk statement | `retention_probe::record(self, Event::Roots(values.len()));` |
   | First statement of its `collector::mark(pending, \|id, pending\| { ... })` callback | `retention_probe::record(self, Event::Object(id));` |
   | Immediately after `.trace(...)?`, before `valid_edges(&edges)` | `retention_probe::record(self, Event::Edges(id, edges.len()));` |

3. Adapt the two parking call sites in the copied fixture. At the end of `fixture`,
   replace the `try_park_ready` assertion with `stack.park(runtime).unwrap();`,
   retaining the following `owner` return. Replace the **whole** `transition`
   function, including its Option/consumption checks, with:

   ```rust,ignore
   fn transition(runtime: &Runtime, stack: ExecutionStack<'_>) {
       assert!(stack.can_park(runtime).unwrap());
       stack.park(runtime).unwrap();
   }
   ```

   Setup still parks only once, outside `measure`; the measured transition executes
   the baseline driver's successful query followed by slice-exit parking. There
   must be no `try_park_ready` or new-signature `park_waiting` reference in this
   baseline test module.

4. In `parking_transition_probe`, replace the **entire count-expectation block**
   from `let unique = ...` through the final `distinct_edges` assertion with the
   following before expectations. Keeping the after assertions would fail before
   entering the optional timing loop, even with `KAGARI_PARK_TIMING=1`.

   ```rust,ignore
   let scalar = shape == "scalar";
   let unique = if scalar {
       0
   } else if shape == "disjoint" {
       depth * 8
   } else {
       8
   };
   let expansions = if scalar { 0 } else { 2 * depth * 8 };
   assert_eq!(counts.proofs, 2);
   assert_eq!(counts.frames, 2 * depth);
   assert_eq!(counts.walks, 2 * depth);
   assert_eq!(counts.roots, if scalar { 0 } else { 2 * depth * aliases });
   assert_eq!(counts.objects, expansions);
   assert_eq!(counts.distinct_objects.len(), unique);
   assert_eq!(counts.edges, expansions);
   assert_eq!(counts.distinct_edges.len(), unique);
   ```

   These formulas cover every Before entry in the Actual work counts table below,
   including all scalar and alias controls. Each graph has eight traced value
   edges, including the acyclic cell's Unit, so baseline edge visits equal object
   expansions. Leave `fixture`'s managed-range assertion and the final zero-call-depth
   assertion unchanged. Also retain the four shapes, all three `(depth, aliases)`
   pairs, `measure` boundary, printing, warmup/sample loop and teardown unchanged.

Run the focused count command below first, then build release and run its reported
executable for timing. The normal current-tree probe retains its **after** assertions
and single atomic transition; these substitutions apply only to the separate
baseline reconstruction. No production baseline implementation is retained.

### Actual work counts

Counts used the workspace **test** profile (optimized + debuginfo), deliberately:
these are deterministic structural measurements, not debug-profile elapsed claims.
The same counts were also observed in the release timing binaries. Each row is one
successful measured transition. Objects and edges are `total/distinct`.

| Shape | D | A | Proofs before -> after | Frames before -> after | Walks before -> after | Roots before -> after | Objects before -> after | Value edges before -> after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Shared | 1 | 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 16/8 -> 8/8 | 16/8 -> 8/8 |
| Shared | 4 | 1 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 8 -> 4 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Shared | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Disjoint | 1 | 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 16/8 -> 8/8 | 16/8 -> 8/8 |
| Disjoint | 4 | 1 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 8 -> 4 | 64/32 -> 32/32 | 64/32 -> 32/32 |
| Disjoint | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/32 -> 32/32 | 64/32 -> 32/32 |
| Cyclic | 1 | 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 16/8 -> 8/8 | 16/8 -> 8/8 |
| Cyclic | 4 | 1 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 8 -> 4 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Cyclic | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 24 -> 12 | 64/8 -> 8/8 | 64/8 -> 8/8 |
| Scalar | 1 | 1 | 2 -> 1 | 2 -> 1 | 2 -> 1 | 0 -> 0 | 0/0 -> 0/0 | 0/0 -> 0/0 |
| Scalar | 4 | 1 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 0 -> 0 | 0/0 -> 0/0 | 0/0 -> 0/0 |
| Scalar | 4 | 3 | 2 -> 1 | 8 -> 4 | 8 -> 1 | 0 -> 0 | 0/0 -> 0/0 | 0/0 -> 0/0 |

For shared/cyclic D=4, repeated expansions fall from 56 to zero; for disjoint D=4,
from 32 to zero. Necessary root occurrences and disjoint-object expansion remain.
Scalar cases still enter the scoped guard but expand no objects and allocate no
visited entries. No heap-sized scratch survives the operation.

### Isolated elapsed observations

Both binaries were built using workspace **release** before sampling. Each row
uses one discarded warmup batch and five retained batches, each containing 1,000
transitions. Each activation is resumed before the timer; timing includes only the
baseline query-plus-park or the new attempt, including proof, commit, scope drop
and timer overhead. Counters are disabled during timing, although the test binary
still contains their disabled-scope checks. No host waker is registered. This is
not end-to-end `Vm::drive`, compilation, script execution, GC collection or
reclamation throughput. Those elapsed scopes were not measured.

All values below are milliseconds per 1,000 transitions. Cache state: baseline
release dependencies were compiled locally; each executable then ran in one process
with setup and warmup preceding retained samples. The after build reused unchanged
dependencies. Graph timings in the before run vary substantially; scheduling,
clock overhead, allocator/cache state and test-only hook overhead are not separated.
**No speedup ratio or general runtime speed claim is made.** The acceptance evidence
is the actual reduction in repeated proof/traversal work. The tiny scalar control
shows no measured regression in this sample, not a universal latency guarantee.

| Shape D/A | Version | Five retained samples | Median | Range |
| --- | --- | --- | ---: | --- |
| Shared 1/1 | Before | 4.2273, 8.6450, 9.1274, 7.5203, 14.4836 | 8.6450 | 4.2273-14.4836 |
| Shared 1/1 | After | 1.9297, 1.1154, 1.2102, 1.0996, 1.0925 | 1.1154 | 1.0925-1.9297 |
| Shared 4/1 | Before | 70.0007, 56.5872, 28.1886, 21.9994, 29.2790 | 29.2790 | 21.9994-70.0007 |
| Shared 4/1 | After | 1.2792, 1.2937, 1.2893, 1.4317, 1.3174 | 1.2937 | 1.2792-1.4317 |
| Shared 4/3 | Before | 29.4734, 20.4260, 21.3739, 20.8992, 16.9249 | 20.8992 | 16.9249-29.4734 |
| Shared 4/3 | After | 1.6245, 1.6238, 1.5674, 1.5656, 1.5845 | 1.5845 | 1.5656-1.6245 |
| Disjoint 1/1 | Before | 5.3638, 8.3148, 7.9726, 11.3092, 7.5422 | 7.9726 | 5.3638-11.3092 |
| Disjoint 1/1 | After | 1.2535, 1.1138, 1.1178, 1.1251, 1.1115 | 1.1178 | 1.1115-1.2535 |
| Disjoint 4/1 | Before | 15.5136, 27.7406, 31.4386, 40.6192, 38.9026 | 31.4386 | 15.5136-40.6192 |
| Disjoint 4/1 | After | 4.7334, 3.7112, 3.6949, 3.8413, 5.0454 | 3.8413 | 3.6949-5.0454 |
| Disjoint 4/3 | Before | 18.8588, 21.0377, 24.7772, 22.5867, 21.1399 | 21.1399 | 18.8588-24.7772 |
| Disjoint 4/3 | After | 5.3984, 6.4041, 4.0269, 4.2482, 4.0331 | 4.2482 | 4.0269-6.4041 |
| Cyclic 1/1 | Before | 5.1829, 7.9924, 6.4687, 9.5857, 6.9510 | 6.9510 | 5.1829-9.5857 |
| Cyclic 1/1 | After | 1.1212, 1.1230, 1.1693, 1.1991, 1.1876 | 1.1693 | 1.1212-1.1991 |
| Cyclic 4/1 | Before | 19.5601, 23.2380, 26.0052, 25.3708, 22.2098 | 23.2380 | 19.5601-26.0052 |
| Cyclic 4/1 | After | 2.4030, 1.7020, 1.3311, 1.2859, 1.4039 | 1.4039 | 1.2859-2.4030 |
| Cyclic 4/3 | Before | 18.4584, 12.8577, 15.7150, 14.0743, 14.4120 | 14.4120 | 12.8577-18.4584 |
| Cyclic 4/3 | After | 1.5783, 1.6607, 1.6290, 1.6013, 1.5977 | 1.6013 | 1.5783-1.6607 |
| Scalar 1/1 | Before | 0.3224, 0.2216, 0.2211, 0.2396, 0.3063 | 0.2396 | 0.2211-0.3224 |
| Scalar 1/1 | After | 0.1254, 0.1441, 0.1234, 0.1246, 0.1227 | 0.1246 | 0.1227-0.1441 |
| Scalar 4/1 | Before | 0.7722, 0.7825, 0.7721, 0.7652, 0.7767 | 0.7722 | 0.7652-0.7825 |
| Scalar 4/1 | After | 0.1682, 0.1695, 0.1836, 0.1696, 0.1695 | 0.1695 | 0.1682-0.1836 |
| Scalar 4/3 | Before | 0.9094, 0.9046, 0.8802, 0.8924, 0.9078 | 0.9046 | 0.8802-0.9094 |
| Scalar 4/3 | After | 0.1734, 0.1689, 0.1688, 0.1695, 0.1695 | 0.1695 | 0.1688-0.1734 |

Reproduction commands (Git Bash; use the executable reported by the no-run build):

```text
cargo test -p kagari-runtime --lib frame::owned::tests::parking_transition_probe -- --exact --nocapture --test-threads=1
cargo test -p kagari-runtime --release --lib frame::owned::tests::parking_transition_probe --no-run
KAGARI_PARK_TIMING=1 target/release/deps/kagari_runtime-311c7eab2e0fa4bc.exe frame::owned::tests::parking_transition_probe --exact --nocapture --test-threads=1
```

### Focused correctness and limits

The selected runtime run passed 12 tests: four `frame::owned::tests` cases,
`waiting_commit_rechecks_graph_after_poll_mutation`, `async_retention_graph_contract`,
`pending_commit_preserves_completion_and_cancellation_notifications`,
`initializer_frame_drop_poison_survives_termination_and_releases_recipe_edges`,
the two `execution_state` collection panic/reentry tests,
`collection_callbacks_cannot_replace_roots_even_if_they_ignore_rejection`, and
`owned_retirement_drains_all_parked_roots_after_payload_drop_fault`.

The selected VM run passed these six exact tests: `tests::owned_drive::async_owned_drive_contract`,
`tests::native_wait::async_wait_live_storage_contract`,
`tests::native_wait::async_native_completion_contract`,
`tests::native_wait::async_native_completion_contract_retirement_and_admission`,
`tests::native_wait::async_native_completion_contract_cleanup_quarantine`, and
`executor::driver::tests::driver_admits_resource_errors_before_frames_unwind`.
This selection covers the changed transition plus directly affected cancellation,
root, trace and cleanup contracts; it is not a whole-crate or workspace sweep.

The new deterministic notification test uses the existing native completion
fixture, publishing completion/cancellation after a real Pending poll and before
waiting commit, plus a no-notification control. A separate native-poll fixture
injects a hidden invalid edge during polling and verifies a fresh commit error,
retained diagnostic frames and cancellation cleanup. Graph injection is test-only;
ordinary mutation admission is not weakened. Other cases verify retry after
decline, error retention, per-frame error order, alias mutation between transitions,
trace-hook panic/quarantine and differently tagged roots after deduplication.

The scoped IDE build request timed out and was not repeated. Focused Cargo builds
and tests succeeded. Initial structure/format checks identified one qualified
import and one formatting issue, both corrected. Final structure (1,509 Rust files,
zero violations), formatting, workspace/all-target Clippy and diff checks passed.
Tracked files retain CRLF working-tree line endings. Full workspace tests and
feature/backend/platform matrices remain CI-only;
no complete acceptance or BO/IP performance claim follows from these local results.

## RL01 scalar storage-class allocation, 2026-10-23

### Scope, environment and interpretation

Before: `289bee0b82325d85449db30bbd0bb41f9f964dd6`, clean tree before adding
only the temporary test probe. After: RL01 changes to
[`allocation.rs`](https://github.com/kagari-lang/kagari/blob/b47f79edef87bc976cb9d2743748297c0f9732b7/crates/kagari-runtime/src/module/execution/allocation.rs) and
[`layout.rs`](https://github.com/kagari-lang/kagari/blob/b47f79edef87bc976cb9d2743748297c0f9732b7/crates/kagari-runtime/src/module/execution/layout.rs) on that base.
The frozen probe ran successfully before changing production code, then ran with
unchanged workloads after implementation. No parking, version-token, solver,
managed coalescing or BO/IP tuning is included.

Windows 10 Pro 10.0.19045, Intel Core i7-10700F (8 cores / 16 logical CPUs),
67,017,248 KiB visible memory; native x86_64-pc-windows-msvc, rustc 1.99.1
(`58cf8f9c3`, 2026-10-13), Cargo 1.99.1, LLVM 23.1.1. Workspace **test** profile
(optimized + debuginfo), default features, target directory and Cargo parallelism;
test harness serialized with `--test-threads=1`. These are deterministic work and
bank-capacity counts, **not elapsed comparisons**. No warmup/sample timing series,
release-speed claim or compilation/execution throughput measurement was made.
Build caches were reused; after an interrupted post-change build and subsequent
MSVC LNK2019/LNK1120 anonymous LLVM-symbol errors, `cargo clean -p kagari-runtime`
was followed by a successful rebuild/probe. An unrelated Beacon Cargo build was
observed on the machine; its processes were not changed. This does not alter the
logical counts and is another reason not to interpret build durations as timings.

The mechanism follows the storage/interference-class separation selected in RL01
(Cooper and Torczon, *Engineering a Compiler*, second edition, chapter 13): these
are VM backing slots, not CPU registers or spilling. Layout's existing
`scalar_type` remains the single physical classification, including Unit and Char.
A managed capture cell with a scalar content type still occupies managed storage.
`SlotColor::Managed` consumes no scalar color; dense scalar colors directly index
the scalar bank, removing layout's obsolete color-to-bank `BTreeMap`. All logical
ranges and the existing CFG/debug solver remain intact.

### Frozen workloads and measurements

Each function has six logical slots, no parameters, and nine instructions:
`load 0; load 1; load 2; move 1 <- 1; load 3; load 4; move 3 <- 3; load 5; return`.
`load` is `LoadConst` with constant ordinal zero; these are owner-local allocation
fixtures, not executed or presented as independently verified programs. Mixed
representations are `[I32, HeapObject, I32, HeapObject, I32, HeapObject]`.
Scalar-only and managed-only replace all six representations with I32 and
HeapObject respectively. Debug uses mixed storage plus slot 0 availability
`[1, 6)`; fallback uses mixed storage and initial work `4_000_000`.

Common closed allocation ranges before and after are
`[(0,0), (1,3), (2,2), (4,6), (5,5), (7,7)]`. Debug extends the first to `(0,5)`;
fallback has no reuse ranges. Thus slot 0's debug use and slot 4's definition at
PC 5 still interfere. All managed locations remain distinct.

| Control | Scalar slots before -> after | Managed slots before -> after | Preparation work delta before -> after |
| --- | ---: | ---: | ---: |
| Mixed | 2 -> 1 | 3 -> 3 | 34 -> 32 |
| All scalar | 2 -> 2 | 0 -> 0 | 34 -> 40 |
| All managed | 0 -> 0 | 6 -> 6 | 34 -> 27 |
| Debug extended | 3 -> 2 | 3 -> 3 | 55 -> 50 |
| Budget fallback | 3 -> 3 | 3 -> 3 | 1 -> 7 |

Work is the allocator's charged-unit counter, not CPU instructions or a complete
count of allocator traffic. Six new classification units are charged per normal
control; excluding managed intervals reduces active/free processing in mixed and
managed controls. The all-scalar control therefore has a real six-unit preparation
increase, not a claimed speedup. Fallback also charges the mandatory linear output
classification even after optimization exhaustion; the counter saturates safely.
The explicit color enum carries a discriminant in addition to the old usize
color; this is temporary preparation storage, not retained frame memory. Its
full `size_of::<SlotColor>()` per logical slot is included in the bounded scratch
admission calculation; peak preparation allocator traffic was not measured. No heap-wide scratch or persistent cache was introduced.

For each condition, start with a fresh `ExecutionValues`, allocate either one or
eight simultaneous windows using the prepared layout and an empty loaded module,
then release in reverse order. No arguments or values are populated. "Requested"
below means the logical backing requirement at peak bank length, not cumulative
allocation requests: scalar bytes = `payloads.len()*8 + initialized.len()`, managed
bytes = `values.len()*16`. Retained bytes use the corresponding `Vec::capacity()`;
capacities were checked unchanged after release, with all three lengths zero.
Measured element widths are u64=8, bool=1, Value=16 bytes. Tuples list
`(payload capacity, initialization capacity, managed capacity)` in elements.

| Control | Windows | Bank capacities before -> after | Scalar requested / retained bytes before -> after | Managed requested / retained bytes before -> after |
| --- | ---: | --- | --- | --- |
| Mixed | 1 | (4,8,4) -> (4,8,4) | 18 / 40 -> 9 / 40 | 48 / 64 -> 48 / 64 |
| Mixed | 8 | (16,16,32) -> (8,8,32) | 144 / 144 -> 72 / 72 | 384 / 512 -> 384 / 512 |
| All scalar | 1 | (4,8,0) -> (4,8,0) | 18 / 40 -> 18 / 40 | 0 / 0 -> 0 / 0 |
| All scalar | 8 | (16,16,0) -> (16,16,0) | 144 / 144 -> 144 / 144 | 0 / 0 -> 0 / 0 |
| All managed | 1 | (0,0,6) -> (0,0,6) | 0 / 0 -> 0 / 0 | 96 / 96 -> 96 / 96 |
| All managed | 8 | (0,0,48) -> (0,0,48) | 0 / 0 -> 0 / 0 | 768 / 768 -> 768 / 768 |
| Debug extended | 1 | (4,8,4) -> (4,8,4) | 27 / 40 -> 18 / 40 | 48 / 64 -> 48 / 64 |
| Debug extended | 8 | (32,32,32) -> (16,16,32) | 216 / 288 -> 144 / 144 | 384 / 512 -> 384 / 512 |
| Budget fallback | 1 | (4,8,4) -> (4,8,4) | 27 / 40 -> 27 / 40 | 48 / 64 -> 48 / 64 |
| Budget fallback | 8 | (32,32,32) -> (32,32,32) | 216 / 288 -> 216 / 288 | 384 / 512 -> 384 / 512 |

One-window minimum capacities mask the scalar slot reduction; eight-window banks
show a retained reduction. Managed retention is unchanged. This excludes window
records, layout/guard metadata, module/code ownership, referenced heap objects,
allocator overhead and RSS. Total frame/process memory, execution speed and all
function shapes are not established by these numbers. Existing public-frame and
scalar-window/root tests provide behavioral checks separately from these counts.
Full feature/backend/platform tests remain CI scope.

### Reproduction source recipe

The temporary probe was removed from production test sources after measurement.
To replay, add the following ignored test inside `layout.rs::tests`, using that
file's `storage_control`, `storage_module` and module-scope test imports. On the
before revision, copy those two fixture helpers and their test imports only from
the RL01 revision; do not copy the production changes or post-change assertions.
The helpers preserve the workload above, including the exclusive debug-range end.
This recipe uses both revisions' existing APIs and does not depend on ignored logs.

```rust
#[test]
#[ignore = "manual RL01 bank-capacity and preparation-work probe; no timing"]
fn rl01_storage_probe() {
    let mut runtime = Runtime::default();
    let module = storage_module(&mut runtime);
    let mixed = || vec![
        ValueType::I32, ValueType::HeapObject, ValueType::I32,
        ValueType::HeapObject, ValueType::I32, ValueType::HeapObject,
    ];
    for (name, types, debug, initial_work) in [
        ("mixed", mixed(), false, 0),
        ("scalar", vec![ValueType::I32; 6], false, 0),
        ("managed", vec![ValueType::HeapObject; 6], false, 0),
        ("debug", mixed(), true, 0),
        ("fallback", mixed(), false, 4_000_000),
    ] {
        let function = storage_control(types, debug);
        let mut work = initial_work;
        let layout = Arc::new(FrameLayout::prepare(&function, &mut work));
        let mut allocation_work = initial_work;
        let allocation = SlotAllocation::prepare(&function, &mut allocation_work);
        println!("RL01 {name}: scalar={} managed={} work_delta={} ranges={:?}",
            layout.scalar_count, layout.managed_count,
            work - initial_work, allocation.ranges);
        for depth in [1, 8] {
            let mut values = ExecutionValues::default();
            let mut frames = Vec::new();
            for _ in 0..depth {
                frames.push(values.allocate(
                    6, &[], &FrameArguments::plain(&[]),
                    FrameMetadata {
                        program: module.clone(), environment: None, invocation: None,
                    },
                    Some(layout.clone()),
                ).unwrap());
            }
            let requested = (
                values.payloads.len() * size_of::<u64>() + values.initialized.len(),
                values.values.len() * size_of::<Value>(),
            );
            let capacities = (
                values.payloads.capacity(), values.initialized.capacity(),
                values.values.capacity(),
            );
            let retained = (
                capacities.0 * size_of::<u64>() + capacities.1,
                capacities.2 * size_of::<Value>(),
            );
            for frame in frames.into_iter().rev() {
                values.release(frame).unwrap();
            }
            assert!(values.payloads.is_empty() && values.initialized.is_empty()
                && values.values.is_empty());
            assert_eq!(capacities, (
                values.payloads.capacity(), values.initialized.capacity(),
                values.values.capacity(),
            ));
            println!("RL01 {name} depth={depth}: requested={requested:?} \
                capacity={capacities:?} retained_after_release={retained:?} \
                value_size={}", size_of::<Value>());
        }
    }
}
```

Run the same command before and after, serially:

```text
cargo test -p kagari-runtime --lib rl01_storage_probe -- --ignored --exact module::execution::layout::tests::rl01_storage_probe --nocapture --test-threads=1
```

Only the probe executes (one passing test per successful invocation). Permanent
coverage is at `storage_classes_determine_actual_bank_capacity_without_losing_ranges`
and `unused_unit_char_and_managed_capture_slots_keep_their_physical_class` in the
same layout test owner. The first checks actual execution-bank lengths, managed
separation, mixed/all-scalar/all-managed controls, closed debug endpoints and
fallback. The second covers empty/unused slots, Unit, Char, initialized parameter
ranges and managed capture-cell physical storage despite scalar content semantics.

## Bounded analysis and MIR compaction, 2026-10-21

R16-R18 local algorithm acceptance is complete. Current
[ownership contracts](architecture.md#bounded-flow-debug-availability-and-mir-deletion)
replace repeated debug-range filtering, coupled full-graph flow sweeps and repeated
MIR deletion shifts. These results do not resolve CS's 500 ms goal or the outstanding
BO04/IP12 lifecycle gates. Full feature/backend/platform coverage remains CI-owned.

### Environment and method

Native x86_64-pc-windows-msvc on Windows 11 Professional 10.0.26300, Intel i9-12900K
(16 cores / 24 logical CPUs), about 64 GiB RAM; rustc 1.99.1
(`58cf8f9c3`, 2026-10-13), Cargo 1.99.1, LLVM 23.1.1. Workspace release profile,
default features/target/Cargo parallelism, no custom flags, affinity or frequency
control. Builds completed before timing. Caches were warm; these are not cold
process, browser or deployed network measurements.

R17/R16 use `ea5c1386`; R18 uses the same production compaction implementation in
the AE03 working tree, SHA-256
`7738b27a46dac79b19361d210dc45cf49062b8e7a22f1cb49c64f8a40da3234f`.
Old algorithms are source-inspected test-only baselines compiled alongside the new
algorithms, not an old-checkout end-to-end benchmark. The
[tracked record](measurements/analysis-efficiency-2026-10-21.json) contains every
sample/warmup, environment, methods and probe sources; ignored local logs are not
required. Temporary probes were removed after measurement.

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

### Bounded operation results

Times are microseconds per operation, median [minimum, maximum].

| R17 ranges | Scan | Index construction + queries |
| ---: | ---: | ---: |
| 1 (control) | 0.0035 [0.0029, 0.0037] | 0.0458 [0.0454, 0.0492] |
| 16 | 0.321 [0.320, 0.347] | 0.731 [0.726, 0.746] |
| 256 | 48.972 [47.781, 50.736] | 20.595 [18.922, 33.389] |
| 4096 | 10921.600 [9759.050, 16135.200] | 689.150 [662.450, 1023.950] |

For 16/256/4096 ranges, old predicate inspections are 512/131072/33554432;
new build charges are 177/5700/139887 and query charges 181/5893/143365, including
node visits and emitted records. Scratch is 384/6144/98304 bytes. Indexing improves
the larger sparse cases but **regresses the tiny controls**, including 16 ranges:
construction/allocation dominates there. No small-input specialization is introduced
as another unplanned tuning round. Actual caller benefit depends on metadata size
and query frequency; do not infer a whole-compiler speedup.

| R16 blocks / layout | Original coupled solver | Directional worklists |
| --- | ---: | ---: |
| 1 (control) | 0.141 [0.131, 0.216] | 0.282 [0.270, 0.444] |
| 16 / forward | 18.267 [17.867, 20.237] | 1.483 [1.424, 1.553] |
| 16 / permuted | 17.428 [16.468, 28.646] | 1.593 [1.408, 2.781] |
| 128 / forward | 1078.037 [976.962, 1168.500] | 10.675 [9.700, 22.163] |
| 128 / permuted | 1023.763 [977.925, 1061.888] | 10.325 [9.863, 11.650] |
| 1024 / forward | 69353.900 [67498.300, 74595.100] | 85.200 [77.600, 183.600] |
| 1024 / permuted | 66044.100 [64428.500, 69121.900] | 80.000 [74.100, 90.200] |

At 1024 blocks, old forward/permuted combined visits are 1049600/1048576 versus
2048 new directional visits. Charged work is 7345150/7337984 versus 21499, excluding
fixture reachability. The one-block control regresses due to explicit ordering/queue
setup. Chains demonstrate removed scheduling work, not a universal linear solver
bound. Correctness additionally compares all 512 directed three-node edge sets,
including unreachable predecessors and no-exit cycles; those are not timing probes.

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

### Current SDK paths and correctness limits

Current-only native release SDK measurements use one warmup and five samples per
route, with fresh engines, separately timed setup and a fixed source containing
debug locals, branches and dead pure temporaries. Each product has 2 functions,
10 debug ranges and 2 branch instructions. All 18 executions (direct, staged-source
attribution and artifact routes, including warmups) return exact `Value::I32(42)`.
No JIT/AOT is requested. Portable MIR is exported by default artifact options and
validated with native-enabled preparation; direct preparation does not retain it.

| SDK phase | Milliseconds, median [min, max] |
| --- | ---: |
| Direct `compile_to_program` | 572.886 [566.497, 584.976] |
| Staged source checking | 127.440 [124.257, 130.590] |
| Staged lowering/preparation | 454.498 [439.459, 464.156] |
| `compile_to_artifact` | 593.022 [590.606, 756.243] |
| Artifact serialization | 5.186 [4.865, 5.363] |
| Artifact decode | 4.076 [4.007, 5.238] |
| Artifact preparation | 209.492 [201.751, 210.075] |
| Direct runtime linking / first execution | 5.194 [4.980, 5.422] / 0.0184 [0.0157, 0.0199] |
| Artifact runtime linking / first execution | 4.869 [4.827, 5.859] / 0.0173 [0.0160, 0.0189] |

Engine setup medians are 427.452/425.178/425.347 ms for direct/staged/artifact, outside
these source timers; runtime construction is separate in raw samples. Build time
55.13 s is excluded. Three earlier attempts detected competing Cargo activity and
were rejected before accepted sampling; the accepted 20.13 s run found no competing
build/test across 182 monitor polls and stable Rust/Cargo input hashes. Do not pool
attribution medians or compare these numbers to the historical Mac CS timings.
These verify current paths, not matched end-to-end before/after improvement.

Selected local acceptance passed availability (4), flow solver (5), async verifier
(3), allocation (4), lexical debug ranges (1), malformed debug metadata (1), ordinary
entry/join initialization (1), source-free predicate branches (1), MIR compaction
(5), compiler passes (13), debugger optimized/unoptimized plus artifact roundtrip
(1), and independent source-disabled artifact execution (1). The last test initially
failed because its ignored generated fixture was absent; running
`cargo run -p kagari --example regenerate_feature_artifact` and rerunning only that
test passed. Structure, formatting, workspace all-target Clippy with warnings denied
and diff checks passed. No in-scope carried error remains. Full workspace suites,
backend/platform matrices and browser acceptance were not run; these local results
do not establish Lua parity, old lifecycle gates or deployed latency.

## Inline module AST reuse, 2026-10-21

Baseline `e7135c16` and candidate `3400f651` compare complete HIR declarations
queries before/after SA1. The [HIR ownership contract](architecture/hir.md#query-work-reuse-and-publication)
now shares physical text/line indexes and one parse across logical module views,
while retaining independent lowering arenas and source identities. Source acquisition,
signature/body checking, MIR/codegen and execution are outside this measurement.
Graph construction and declaration resolution remain inside it; this is not a
parser-only timing and does not isolate SA9's earlier graph improvements.

### Workloads and method

Use SourceDatabase with a single `inline.kgr` input and AnalysisDatabase without
native registrations. The source fixtures are:

- Control: `// 中文😀\r\nfn entry() {}` (28 UTF-8 bytes, one logical module).
- Siblings: concatenate `mod m{i} { pub fn f{i}() {} }\r\n` for i=0..31
  (908 bytes, 33 logical modules including the physical root).
- Nested: concatenate `mod m{i} { ` for i=0..7, append `pub fn leaf() {}`,
  then eight ` }` suffixes (104 bytes, nine logical modules).

Here `\r\n` denotes actual CRLF. All declarations queries assert the module count
and empty diagnostics. Fresh work constructs a new AnalysisDatabase and publishes
its declarations. Unchanged work reuses that database/input while retaining the
first snapshot. Edit work creates and retains a fresh old snapshot outside timing,
replaces each `() {}` with `() { val changed = 1; }` in an overlay outside timing,
and measures publication of the edited declarations. Every measured result is kept
alive until after timing/counting; old snapshots remain retained. Input creation,
compilation and result destruction are excluded.

Build the same temporary integration probe with
`cargo test -p kagari-hir --test sa1_probe --no-run --message-format=json`, preserve
each revision's executable, then run it with
`--ignored --nocapture --test-threads=1`. Per workload/process: one warmup, seven
elapsed-time samples and a separate allocation pass. Edit samples rebuild their
old setup outside each measurement. A forwarding System allocator with thread-local
counters records successful alloc/realloc requests, gross requested bytes and
requested bytes allocated minus freed during the operation. Net bytes exclude
pre-existing retained input/old snapshots; they are not RSS or total resident size.
A small negative unchanged-query net value reflects release of previously allocated
cache storage. Timing runs disable allocation counters.

Environment: Windows x86_64 MSVC, Intel i7-10700F (8 cores/16 logical processors),
rustc 1.99.1 (58cf8f9c3, 2026-10-13), LLVM 23.1.1. Workspace test profile
opt-level 1 with debug info, default HIR features/dev dependencies, default target
directory and default build parallelism. Compilation/cache rebuild time is excluded.
Workload caches are warmed as above; process startup, system load, frequency and
affinity are uncontrolled. No Cargo/rustc process was observed before/after each
final pair; this does not exclude other background load.

Initial three paired processes showed broad timing variance, including a 22%
unchanged-nested median increase. Before collecting final data, the follow-up was
fixed at ten pairs with alternating baseline/candidate execution order. The tables
use all 70 timing samples and ten allocation samples per revision/workload in that
follow-up; no timed outliers were removed. The earlier exploration is excluded.
Temporary probes/logs are disposable; the method, fixture recipe and results here
are the retained evidence.

### Complete declaration query observations

Times are microseconds: median followed by the complete observed sample range.
Wide ranges and these small fixtures preclude a general compiler speed claim.

| Workload | Baseline median [min, max] | Candidate median [min, max] |
| --- | ---: | ---: |
| control/fresh | 38.10 [31.1, 155.3] | 38.85 [31.4, 99.5] |
| control/unchanged | 13.55 [10.7, 114.6] | 13.40 [10.7, 49.5] |
| control/retained_edit | 46.85 [37.6, 77.4] | 46.15 [38.5, 145.8] |
| siblings/fresh | 2,042.00 [1,790.3, 9,242.9] | 1,300.10 [1,079.2, 6,281.7] |
| siblings/unchanged | 5,050.50 [4,237.3, 63,213.5] | 4,721.25 [3,902.9, 20,914.7] |
| siblings/retained_edit | 2,072.65 [1,751.8, 8,805.3] | 1,266.60 [1,048.0, 14,274.1] |
| nested/fresh | 404.75 [332.5, 1,029.8] | 336.45 [225.4, 1,483.6] |
| nested/unchanged | 423.55 [379.8, 2,335.0] | 463.00 [383.0, 8,552.7] |
| nested/retained_edit | 320.50 [265.2, 2,073.3] | 205.50 [160.5, 5,300.6] |

Allocation columns show the complete observed range, baseline to candidate.

| Workload | Requests | Gross requested bytes | Net requested bytes |
| --- | ---: | ---: | ---: |
| control/fresh | 180 → 184 | 35,267 → 30,707 | 17,191 → 17,287 |
| control/unchanged | 56 → 59 | 21,087 → 16,487 | 0 → 0 |
| control/retained_edit | 234 → 238 | 39,499 → 34,939 | 18,232 → 18,328 |
| siblings/fresh | 9,523–9,524 → 6,528–6,529 | 1,775,252–1,775,620 → 1,528,476–1,528,844 | 1,036,359–1,036,727 → 905,367–905,735 |
| siblings/unchanged | 21,657 → 21,509 | 9,445,638 → 9,337,078 | -368–0 → -368–0 |
| siblings/retained_edit | 10,194–10,195 → 8,223–8,224 | 1,530,417–1,530,785 → 1,205,753–1,206,121 | 779,886–780,254 → 594,686–595,054 |
| nested/fresh | 2,280 → 1,288 | 298,002 → 235,722 | 156,037 → 136,357 |
| nested/unchanged | 2,139 → 2,176 | 832,272 → 829,208 | 0 → 0 |
| nested/retained_edit | 1,818 → 1,097 | 279,648 → 205,632 | 135,356 → 111,052 |

Fresh sibling requests fall about 31% and fresh nested requests about 44%; gross
requested bytes fall about 14% and 21%, respectively. Fresh retained net bytes fall
about 13% in both fixtures. Retained-edit requests/bytes also fall; those net values
count only incremental allocation during the edited query, not the complete pair
of snapshots. The ordinary-file control adds four allocation requests and 96 net
bytes while reducing gross requested bytes; its timing medians are approximately
unchanged relative to the observed variance.

The mechanism is verified by shared parse/content ownership tests and the removed
masking/parser path: fresh user-source preparation performs one physical parse
instead of 1/33/9, with no per-child full source or line-index construction.
Unchanged queries perform no new parse in either version. Candidate snapshots
retain exact physical parse ownership, so no old view resolves against newer text.

The unchanged nested-query median increases from 423.55 to 463.00 microseconds
(about 9%), with 37 extra requests (about 1.7%) and slightly fewer gross bytes.
Inspection shows the unchanged query still rebuilds logical descriptors and the
module/declaration graph: parse sharing does not skip those owners. New logical
locators/diagnostic projections have bookkeeping cost; the measurements do not
isolate how much of the timing difference is bookkeeping versus background noise.
The initial larger increase did not persist at the same magnitude in the fixed
follow-up. No cache redesign or weakened namespace checks were added to hide this
limitation. Finer invalidation remains R8, and no uniform speedup is claimed.

Correctness acceptance uses focused source mappings, parser recovery/budgets,
retained views, signature/body remapping, declaration cache/cancellation, docs/lint,
portable inline origins, source-free exports and SDK inline execution/error cases.
The decoded-artifact nested execution returns 42. Required local structure,
formatting, workspace all-target Clippy and diff checks pass. Complete workspace,
feature/backend/platform acceptance remains CI-owned and unrun for this change.

## Context-owned module graph handles, 2026-10-21

Baseline `79ed7606` and implementation `8f029cd7` compare the ordinary HIR import
builder before/after SA9. Source units, namespace owners, dependency edges and
compiler source indexes now carry checked module-root handles. The
[identity architecture](architecture.md#definition-identity-ownership) owns the
contract; these measurements cover graph construction only, not end-to-end
compilation, checked-program construction, MIR lowering, encoding or execution.

### Environment and method

Windows x86_64-pc-windows-msvc, Intel Core i7-10700F (8 cores/16 logical CPUs),
rustc 1.99.1 (`58cf8f9c3`, 2026-10-13), LLVM 23.1.1. Workspace test profile
(opt-level 1, debuginfo), default HIR features/dev dependencies, default Cargo
target and parallelism. Compilation used mixed caches and is excluded: the
baseline harness build took 130 seconds, candidate harness build 53.53 seconds.
These compile times are not a performance comparison.

A temporary ignored library test calls production `ModuleGraph::build`; there
is no benchmark-specific preparation path or disabled validation. Reproduce with
`cargo test -p kagari-hir --lib imports::sa9_probe::measure_module_graph --
--exact --ignored --nocapture` after recreating the temporary harness described
below. The harness is removed after measurement; the workload and counting rules
here do not depend on retained local logs or executables.

Bind 32 SourceDatabase modules in package `game`, with paths
`combat::damage::mNN` for NN 00 through 31 and source URIs `mem://mNN`. Module i
contains `pub fn fi() {}` and two public named imports: the next module's function
(wrapping after 31) as `next`, and m00's f0 as `shared`. For example, module 00 is:

```text
pub use game::combat::damage::m01::f1 as next; pub use game::combat::damage::m00::f0 as shared; pub fn f0() {}
```

Capture the sources and call `lower_module` on each. Measure source acquisition,
parsing and lowering separately. Build the graph over the same lowerings; assert
32 nodes, 93 deduplicated edges (including the existing package hub), and no import
diagnostics. The candidate fresh operation creates its DefinitionContext, registers
all paths/prefixes through the normal builder, freezes/publishes the table and
returns both context and graph. Its rebuild uses that same context while retaining
the first graph. The baseline rebuild retains its first graph as well. Candidate
registration and publication are inside the measured operation, not free setup.

Use a forwarding System global allocator with thread-local counters, counting
successful alloc/realloc requests, gross requested bytes, and net allocated bytes
still live on return (subtract deallocations and old realloc sizes). Counting runs
separately from timing. For each stage/process, warm once, take seven elapsed
samples with destruction outside timing, then take one allocation sample. Both
executables use the same allocator instrumentation, including its disabled-counter
check during timing. Alternate three baseline/candidate processes: 21 elapsed
samples and three allocation samples per stage. No timed sample is removed.

An exploratory pass overlapped editor-triggered Cargo checking and is excluded
from the comparison below. The final three pairs ran after it finished; checks
before/after each pair found no Cargo/rustc processes. Other host activity, CPU
frequency and affinity were not controlled. Source-stage noise and graph timing
outliers are retained in the ranges. No RSS, allocator-overhead, production-load
or statistically established general compiler-speed claim is made.

### Matched results

Times are microseconds. Requested/net bytes exclude allocator overhead; net bytes
are incremental live allocations, not an exclusive heap attribution or RSS.
Ranges include variation across all three allocation passes.

| Stage | Median time (21 samples) | Time range | Requests | Requested bytes | Net live bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline source/parse/lower | 1403.2 | 1354.4-1648.6 | 13364 | 711692 | 187224 |
| Candidate source/parse/lower | 1368.0 | 1337.3-2505.0 | 13364 | 711692 | 187224 |
| Baseline fresh graph | 6694.4 | 6482.2-11351.6 | 70243-70244 | 3661132-3661940 | 734800-735608 |
| Candidate fresh graph + context | 2888.6 | 2830.0-3997.1 | 12310 | 1949069 | 427927 |
| Baseline rebuild, first graph retained | 6619.5 | 6480.9-7362.7 | 70243 | 3661132 | 734800 |
| Candidate rebuild, first graph/context retained | 2873.0 | 2757.7-3171.7 | 11869-11870 | 1923659-1924027 | 413469-413837 |

Per-process fresh-graph medians are 6719.2/6694.4/6648.2 for baseline and
2862.7/2933.6/2903.3 for candidate; rebuild medians are
6520.8/6699.1/6619.5 and 2798.6/2924.5/2867.1 respectively. Source-stage medians
are 1366.7/1374.9/1408.5 and 1349.0/1355.1/2377.1, illustrating unrelated timing
noise despite identical source-stage allocations.

For this graph workload, the fresh operation reduces median allocation requests
by 82.48%, requested bytes by 46.77%, net live bytes by 41.83%, and elapsed median
by 56.85%. Rebuild reductions are 83.10%, 47.45%, 43.68% and 56.60% respectively.
Keeping both graphs alive retains about 0.84 MB of requested allocations including
the candidate context, versus about 1.47 MB for the baseline pair. This is not a
process-memory comparison. The representation removes repeated portable-path
copies and content-key operations; the measurements do not isolate each mechanism.
There is no basis here to extrapolate the timing ratios to full compilation.

### Table growth with an old prefix retained

The candidate graph registers 35 roots and 35 symbols: package root, `combat`,
`combat::damage` and 32 leaf modules. As a separate candidate-only boundary probe,
prepare those roots and retain the frozen table outside timing/counting, then
intern `game::combat::damage::late` and publish a new table inside the operation.
Repeat from the same initial state for seven timing samples and one allocation
sample per process. Verify the old table has 35 roots and rejects the new handle;
the new table has 36 roots. Input path construction and setup are excluded here.

Across three processes this append/publish costs 26 requests, 9933 requested bytes
and 8382 net live bytes, with a 3.7 microsecond median (3.4-9.2 range). It includes
the copy-on-write table/index growth caused by keeping the old prefix alive.
It has no baseline counterpart and is not a speedup claim. Larger retained
semantic tables can cost more; this bounded graph-only result does not resolve
identity-domain reclamation (R13) or broader compilation preparation costs.

## Direct source preparation, 2026-10-21

The compilation/startup work is measured separately from the historical Windows
investigation below. Baseline `77ef42e8` and implementation `48f3ba40` use matching
release settings on this Mac. CS02-CS05 replace source artifact round trips, retain
verification evidence, remove wire allocation from type-limit predicates, and share
graph proof resources. The CS06 bounded repair shares admission for identical
closures and prepares the lowering native-default catalog once per graph. On
2026-10-21 the user accepted closure with the 500 ms compile/load target unmet;
the [roadmap](implementation-roadmap.md#fast-compilation-and-eager-startup) owns
that deferred follow-up. The measurements and original thresholds are unchanged.

### Environment and method

macOS 26.6.2 (25G83), MacBookPro18,2, Apple M1 Max, 10 logical CPUs, 32 GiB RAM;
Rust/Cargo 1.98.1, rustc `48a229ceaefd4985c50990b14116b6d856af0985`, LLVM 22.1.8;
Chrome 155.0.8059.82; Node 22.20.0, npm 10.9.3; wasm-bindgen crate/CLI 0.2.129.
Standard Cargo release profile (opt-level 3), default target directories and build
parallelism, no wasm-opt or custom profile. All builds finished before timing;
no other task builds or benchmarks ran during sampling. Host/browser background
activity, CPU frequency and V8 code caching were not controlled.

The baseline native workspace was reconstructed with `git archive 77ef42e8` under
ignored `target/`. The baseline release WASM was built before source changes and
retained with its matching bindgen wrapper. Current exact source/artifact products
were rebuilt by `node site/scripts/wasm-products.mjs`. Native probes use default
SDK source+native features with interpreter execution and no JIT compilation;
source WASM uses the web adapter's default source feature, without native. These
feature sets differ across native and WASM; percentages must not be extrapolated.

Browser measurements serve immutable local products with the maintained
`startProductServer`/`launchBrowser` helpers. For each minimal and generic-trait
workload, five samples alternate baseline/current, each in a fresh browser context
in one Chrome process. After WASM initialization, each context constructs a first
session, compiles, executes twice, resets and frees it; constructs a second session
and repeats; then recompiles/executes on that retained second session. The external
artifact control uses a new session and the same fixture in both versions. Import/
initialization, construction, compile/load, first/repeat execution, reset/free and
external admission are separate observations. No sample is discarded as warmup.
Fresh construction+compile is computed per sample before taking its median. It
excludes WASM import/network initialization, as the plan's goal specifies.

The minimal source is `fn main()->i32{42}`. The generic-trait fixture defines
`Echo<T>`, `Pair { number: i32 }`, `impl Echo<i32> for Pair`, and
`read<U: Echo<i32>>(value: U) -> i32 { value.get() }`; main reads a Pair containing
42. It exercises generic trait dispatch, not a broad stress test. Both browser
executions assert 42. The external fixture asserts u64 max and `artifact hello 😀`.

Native timing uses five observations per workload in one process per revision;
baseline ran first, then current, with no discarded warmup. Each observation creates
an engine, checks/prepares source, constructs/loads a runtime, executes, repeats,
explicitly exports/encodes outside the measured regions, separately decodes/prepares
and loads that artifact, then checks/prepares again on the retained engine. Source
and external results are checked. The old preparation uses `emit_bytecode` followed
by `PreparedProgram::from_artifact`; current uses `engine.prepare`. This is the
intended public operation replacement, including the old default native-input
serialization costs. No native-backend timing claim is made.

The growth inputs add 1/8/32 leaf modules, each calling one shared function returning
42; root sums their results. On the 8-leaf graph, body edit returns 43, then public
signature edit adds an i32 parameter and updates callers with zero. Both edits
assert 344. The helper rebinds all module URIs on each preparation, including retained
and edit samples. Thus these measurements describe this workload's costs, not cache
hit rates, minimal invalidation or incremental dependency reuse. Record counts
include standard-library records. Table-bound constraints are counted, not dynamic
solver invocations; maximum type nodes covers function semantic parameters/results/
slots, not every carried contract or a worst-case type-limit workload.

A separate allocator-counting executable measures requested live Rust heap bytes
using the existing architecture-baseline `System` wrapper. It drops the checking
engine and checked module before measuring the prepared program, then binds to a
separate engine/runtime, and finally drops all owners. This is not allocation
traffic, peak memory, allocator overhead or RSS. The first observation includes
process-wide initialization; it is retained and labelled. Browser linear-memory
page counts are committed high-water storage and cannot establish live heap or
cleanup by themselves. Reset/failure/cancellation behavior is checked by the exact
browser and Worker suites, not inferred from page counts.

### Results and acceptance

All values below are milliseconds, median [minimum, maximum], with five samples
per condition. [Complete observations, product hashes and probe sources](measurements/compilation-startup-2026-10-21.json)
retain every timing/memory sample, including first-process initialization and the
separate excluded profile. Zero browser execution samples reflect timer resolution,
not a zero-cost execution claim.

| Browser workload / revision | First compile/load | Fresh construction + compile/load | Retained compile/load | External artifact admission |
| --- | ---: | ---: | ---: | ---: |
| minimal / baseline | 2748.8 [2731.5, 2799.9] | 3554.6 [3538.7, 3623.6] | 2574.4 [2556.5, 2606.5] | 541.0 [539.2, 554.3] |
| minimal / current | 708.9 [702.8, 808.4] | 1458.2 [1448.3, 1646.4] | 587.0 [585.7, 688.7] | 142.4 [141.8, 159.4] |
| trait / baseline | 2743.1 [2733.8, 2755.2] | 3543.1 [3536.7, 3572.0] | 2569.4 [2566.6, 2580.2] | 541.9 [540.4, 546.4] |
| trait / current | 717.8 [713.9, 734.1] | 1461.3 [1459.9, 1478.2] | 600.9 [595.3, 611.7] | 142.6 [141.6, 148.3] |

The minimal fresh-session median meets the 1500 ms goal, but its 1646.4 ms maximum
exceeds it; this is a median target, not a tail guarantee. First compile/load still
misses the 500 ms goal, including on the retained session. The user accepted this
remaining gap when closing the implementation; closure is not a claim that the
latency goal passed. These are matched Mac results, not acceptance on the historical
Windows machine or measurements of deployed network delivery.

For the minimal workload, first execution is 2.6 [2.5, 2.7] ms baseline versus
3.8 [3.4, 4.1] ms current; generic-trait first execution is 4.3 [4.2, 4.7] versus
4.6 [4.4, 4.6] ms. Repeat executions are 0.0-0.1 ms at browser timer resolution.
The first-call difference is reported rather than hidden inside compile savings;
there is no deferred graph verifier in the execution path. Current minimal reset
is 1.3 [1.2, 1.4] ms and free is 7.7 [7.5, 8.1] ms. WASM import/initialization is
50.1 [48.3, 54.9] ms current versus 59.6 [50.4, 61.5] ms baseline on loopback;
this is not a CDN/download claim. Second fresh-session construction and compile
observations are retained in the linked data, separately from retained-session reuse.

| Native workload | Baseline source check/prepare | Current source check/prepare | Baseline external decode/prepare | Current external decode/prepare |
| --- | ---: | ---: | ---: | ---: |
| minimal | 4152.2 [4141.7, 4165.1] | 576.9 [570.6, 624.9] | 1536.5 [1526.2, 1553.4] | 181.0 [178.8, 185.9] |
| trait | 4160.5 [4147.0, 4265.1] | 575.7 [574.4, 581.8] | 1532.6 [1528.5, 1554.1] | 180.2 [179.6, 183.8] |
| growth1 | 4292.0 [4277.6, 4297.1] | 584.0 [582.4, 592.7] | 1585.3 [1579.6, 1602.0] | 180.1 [179.9, 180.5] |
| growth8 | 4847.5 [4842.7, 4857.8] | 689.9 [680.1, 739.9] | 1784.3 [1775.7, 1793.9] | 182.8 [181.7, 184.3] |
| growth32 | 6864.0 [6828.9, 6923.8] | 1128.1 [1125.8, 1129.5] | 2446.5 [2437.2, 2455.7] | 192.3 [189.3, 197.2] |

| Native minimal phase | Baseline | Current |
| --- | ---: | ---: |
| Engine construction | 434.380 [432.437, 672.033] | 428.379 [420.423, 561.675] |
| Runtime construction/load | 5.615 [5.547, 5.993] | 4.349 [4.234, 4.686] |
| First execution | 0.016 [0.015, 0.107] | 0.016 [0.015, 0.112] |
| Repeat execution | 0.002 [0.002, 0.002] | 0.002 [0.002, 0.002] |
| External runtime construction/load | 5.506 [5.456, 5.538] | 4.242 [4.099, 4.317] |
| Retained engine check/prepare | 4158.833 [4148.038, 4262.450] | 574.334 [572.387, 575.456] |

Growth's remaining source preparation increases from 584.0 ms (1 leaf) to 1128.1 ms
(32 leaves), while external preparation increases from 180.1 to 192.3 ms. This
supports reduced shared verifier setup on these inputs; it does not establish
linear source compilation or a bound for generic fan-out or dense dependency graphs.
Body-only edit check/prepare is 4870.9 [4855.9, 4906.8] ms baseline versus
697.5 [697.3, 707.7] ms current. Public-signature edit is 4858.4 [4847.2, 4876.9]
versus 704.4 [703.1, 704.8] ms. All bindings are refreshed as described above;
these are not R8 incremental-reuse results.

| Workload | Modules | Functions | Instructions | Declarations | Table-bound constraints | Physical type records | Max measured semantic type nodes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| minimal | 37 | 1 | 2 | 618 | 89 | 47 | 1 |
| trait | 37 | 3 | 10 | 621 | 89 | 48 | 1 |
| growth1 | 39 | 3 | 6 | 620 | 89 | 49 | 1 |
| growth8 | 46 | 10 | 34 | 627 | 89 | 56 | 1 |
| growth32 | 70 | 34 | 130 | 651 | 89 | 80 | 1 |

### Retained memory and remaining diagnosis

After source analysis/engine disposal, minimal prepared-program live requested heap
is 5,791,387 bytes baseline versus 2,382,713 current for samples 1-4. The first
minimal sample is 18,700,868 versus 15,292,194 bytes, including 12,909,481 bytes of
one-time global initialization in each executable. Generic-trait prepared retention
is 5,819,191 versus 2,394,746 bytes across all five samples. Old default artifact
preparation retains portable native input; current interpreter preparation does not
request MIR retention. These are whole-route comparisons, not a claim that the seal
representation alone saves those bytes.

All samples after the first return to zero net requested live heap after dropping
program, independent runtime and engines; the first retains that same global
initialization. Current minimal runtime+program median is 49,520,279 bytes versus
52,917,937 baseline (all five observations, including the first, are retained).
Browser minimal linear memory ends at 71,041,024 bytes baseline versus 70,975,488
current; generic-trait ends at 71,237,632 versus 71,106,560. These high-water page
counts do not shrink on reset/free and must not be interpreted as leaked live objects.

The plan's one bounded reassessment/repair batch is complete. A separate retained
minimal compile with CDP profiling took 597.3 ms, after one explicit warmup compile.
Requested sample interval was 1000 us; actual intervals vary. Disjoint ancestry
weights are approximately 179.2 ms source analysis, 195.6 ms MIR lowering excluding
verification, 36.1 ms MIR verification, 36.0 ms bytecode lowering excluding
verification, and 62.7 ms bytecode graph verification. Remaining samples include
teardown and profiler/JS overhead. These are sampled weights, not exact phase timers
or a proven attainable floor. The initial excluded profile's linked-catalog
validation was about 253 ms inclusive; the final profile is about 16.5 ms inclusive.
Do not add inclusive costs to the disjoint phase totals.

Source inspection connects the remaining profile to two ownership boundaries:
`AnalysisDatabase::prepare_signatures` constructs imported type bindings for each
file before deciding whether the old signature result can be reused; MIR lowering
builds callable/interface ABI facts and resolves native-default applications through
HIR aggregate normalization. Inclusive samples identify about 81.3 ms in type
bindings, 67.7 ms in namespace reachability, 94.7 ms in interface instance recording
and 72.2 ms in ABI collection, with substantial overlap. This justifies a focused
review of snapshot-owned signature inputs and checked lowering facts, not an
unmeasured cache or a blanket removal of verification. It does not prove an R7
round-count cause, activate R7/R8/R16, or authorize permanent browser engine reuse.
The user chose closure with the remaining goal unmet after the bounded repair.
No additional optimization phase was activated; future work requires a separately
authorized scope. The 500 ms threshold is retained as an unresolved target.

### Correctness and product boundaries

Selected local seal/provenance, shape limits, dependency visibility, associated
outputs, host binding, cancellation, reload, package, debugger and shared source/
artifact/JIT contracts passed at their implementation checkpoints. The final repair
reran affected verification/host contracts and representative runtime boundaries;
separate Cargo invocations passed source-free portable and Cranelift artifact
execution. The exact final browser source/artifact products passed all maintained
adapter boundary cases. The selected real Worker `cooperative-loop-reset-effects`
case and its Node protocol suite passed. Product hashes were checked unchanged
through each browser run. Full workspace tests and feature/backend/platform matrices
remain CI-owned and were not run locally; the complete Playground UI matrix was
not rerun for this internal adapter/recipe change.

Source WASM is 18,986,115 bytes baseline and 17,832,439 current; the final artifact-only
WASM is 10,589,141 bytes. SHA-256 values, wrapper sizes and the 929,790-byte external
fixture identity are retained in the measurement data. These local products were
not pushed or deployed. Structure checks (1400 Rust files), formatting, workspace
all-target Clippy and diff checks passed for implementation `48f3ba40`.

## Browser compilation latency, 2026-10-20

**Historical diagnosis at the recorded revision, not a current latency gate.** The user reported
long Run waits at `https://kagari-lang.github.io/kagari/playground/`. Separate remote
delivery, session preparation, compilation and execution; the interpreter's steady
execution benchmarks do not explain this path. Subsequent
[source handoff and eager-verification changes](#direct-source-preparation-2026-10-21)
have their own matched measurements above; the
[roadmap](implementation-roadmap.md#browser-wasm-execution) retains browser delivery
follow-ups. The later 500/1500 ms goals are not results of this historical measurement.

### Live delivery versus repeated execution

Read-only Chrome measurements on the machine below observed the default example's
first successful Run at 36.30 s and immediate repeat at 4.14 s; the minimal program
`fn main()->i32{42}` took 25.24 s then 4.44 s. Both repeats made **zero requests**.
WASM fetches alone took 27.62 s and 15.63 s respectively. A separate minimal adapter
sample measured 41.27 s download/initialization, 1.085 s construction, 3.840 s
compile/load, 3.6 ms execution and 1.9 ms reset. Streaming compilation may overlap
transfer, so fetch duration is not a pure network-versus-V8 decomposition.

The later live WASM response was **23,762,457 decoded bytes / 4,546,825 gzip bytes**,
HTTP/2 200, `Content-Type: application/wasm`, `Content-Encoding: gzip`,
`Cache-Control: max-age=600`, `Vary: Accept-Encoding`. Missing compression is not the
cause. Several WASM and ordinary page-asset requests failed with
`net::ERR_CONNECTION_CLOSED`; this does not identify which network/CDN/intermediary
caused the failure. These observations are from this machine's route, not the
user's connection.

The served representation changed during the 13:13-13:19 UTC investigation
(earlier WASM: 23,758,722 decoded bytes). The public `.checked-build.json` returned
404 and no complete live binary hash was obtained. Thus neither live commit nor
profile was established, and these individual observations are **not a controlled
build comparison**. At that revision, local checked-in product orchestration used dev; that alone
is not proof of the deployed profile. No publication or remote setting changed.

### Matched local dev/release comparison

Revision **98f5c39d9d29449b3856bb155f677c48d37aee99**, source/default features,
`wasm32-unknown-unknown`, default target and build parallelism. Rust 1.99.1
(58cf8f9c3), LLVM 23.1.1, Cargo 1.99.1, wasm-bindgen crate/CLI 0.2.129. Workspace dev
uses opt-level 1; standard release uses opt-level 3 with debug assertions disabled.
No custom profile, wasm-opt, CPU affinity or deliberate throttling. Target build
outputs were initially absent; Cargo/registry caches were not purged. Both builds
finished before measurement; no concurrent build/probe was running.

Environment: Windows x64 10.0.26300, Core i9-12900K / 24 logical CPUs / about 64 GiB
RAM; headless Chrome 155.0.8059.82, Playwright 1.64.1, Node 22.21.1, 1280x900 viewport.
Local immutable loopback serving with HTTP cache disabled/no-store removed remote
transfer delays. Three sequential fresh-context samples per profile in one browser
process, no discarded warmups. OS, allocator, V8 tiering and WASM code caches were
uncontrolled; this is not a statistically established cold-cache benchmark.

Each context initialized the module, constructed session A, compiled/executed/reset
and freed it, then constructed B and compiled/executed/reset twice on B before
freeing it. Source: `fn main()->i32{42}`; all 18 baseline executions returned exact
`i32 "42"`. Medians in milliseconds:

| Boundary | Dev | Release |
| --- | ---: | ---: |
| Import + WASM initialization | 83.5 | 77.9 |
| First session construction | 1053.5 | 821.9 |
| First compile/load | 3823.9 | 2817.9 |
| First construction + compile/load, median of per-sample sums | 4877.4 | 3646.5 |
| First start + drive | 3.6 | 2.9 |
| Second fresh session construction | 611.6 | 460.3 |
| Second session first compile/load | 3643.9 | 2639.2 |
| Recompile on retained second session after reset | 3565.7 | 2631.5 |

Release reduced the measured fresh construction/compile sum by **25.2%**, but did
not remove multi-second compilation. Retaining the engine avoids construction,
not the remaining approximately 2.63 s compilation. Faster second *fresh* construction
also reflects warm-instance effects; it is not evidence of engine reuse.
Initialization uses import + adapter init; compile measures the synchronous adapter
call (analysis, lowering, artifact verification/preparation and runtime loading),
excluding response JSON decoding. Execution includes start/drive and JSON decoding,
not Worker scheduling/UI. First reset/free medians were 1.6/8.1 ms dev, 1.4/7.3 ms
release. These are adapter timings, not end-to-end Run latency.

| JS + WASM product | Raw bytes | gzip level 9 | Brotli quality 5 |
| --- | ---: | ---: | ---: |
| Dev | 24,098,645 | 4,373,978 | 3,090,904 |
| Release | 18,872,247 | 4,058,774 | 2,937,124 |

Each file was compressed separately offline; these are not HTTP transfer sizes.
Raw WASM SHA-256: dev `ca115d7f9e643de7c91ea09974250d7b78fb836892a26b161e08271b4418a7b2`,
release `88a642a0f8c386df1c825c57d97d90aefba582fda8a95eb0ee8ebea79e78257b`.
Both JS files hash to `886d761d598aaff0a18ddf7d05775e610c2739e1fc0b6de6e5471e59972d2be0`.

Reproduce products with `cargo build -p kagari-web --target wasm32-unknown-unknown
--locked`, adding `--release` for the other profile; run matching wasm-bindgen
`--target web` on each profile's `kagari_web.wasm`, keeping outputs separate under
ignored target. Use the phase timing technique in
[the maintained browser harness](../site/scripts/playground-browser.mjs), with the
minimal source above and separate fresh/retained sessions as specified here.

### Sampled compile hotspot and architectural cause

One additional release compile, excluded from medians, took 2676.5 ms. CDP CPU
profiling requested 1000 microsecond intervals; actual intervals varied. Of 1725
samples, 1719 were under `BrowserSession::compile`. Weight samples by `timeDeltas`
and classify exact ancestor boundary frames, prioritizing verifier frames over
their lowering callers; do not match arbitrary substrings in Rust generic names.
The disjoint approximate sampled attribution was:

| Boundary | Approximate ms | Share |
| --- | ---: | ---: |
| Source analysis | 200 | 7.5% |
| MIR lowering excluding verification | 237 | 8.9% |
| MIR verification | 340 | 12.7% |
| Bytecode lowering excluding verification | 298 | 11.1% |
| Bytecode verification | 1506 | 56.3% |
| Other | 95 | 3.6% |

Verification accounts for about **69%** of this trace. `verify_trait_bounds`
accumulates about 1475 ms inclusive across three call paths: compiler bytecode
emission (477 ms), `VerificationMetadata::from_program` (492 ms), and
`KbcArtifact::validate_execution` during preparation (505 ms). This establishes
repeated work at distinct boundaries, not permission to remove safety checks.

Largest self-time entries: `Ty::within_wire_limits` about 613 ms, allocator malloc
301 ms, free 205 ms. [The limit predicate](https://github.com/kagari-lang/kagari/blob/98f5c39d/crates/kagari-types/src/ty/wire.rs)
constructs temporary wire-node vectors merely to return `wire_nodes().is_ok()`;
[type matching](../crates/kagari-types/src/ty/matching.rs) invokes it on candidate
and requested receiver types. Sampled stacks connect this to trait proof and
normalization during verification. Inclusive function, allocator and phase totals
overlap; do not add them or infer allocation/call counts from sampling.

Source inspection explains the fixed work even for returning 42:

- [Worker](../site/src/playground/worker.js) retains the WASM instance but creates
  and frees a Rust BrowserSession on each Run. Its engine/native analysis baseline
  does not survive; stdlib's static authored bundle does survive.
- [Implicit dependencies](../crates/kagari-hir/src/imports/resolve.rs) add installed
  native APIs to nonnative modules. Checked closure/lowering therefore carry stdlib
  contracts even for an import-free program; this does not recompile Rust callbacks.
- [The adapter](../crates/kagari-web/src/lib.rs) forks a fresh source session, emits
  an artifact, prepares it and loads a fresh runtime. Existing native syntax caches
  can be reused within that fork; claiming all stdlib bodies are re-typechecked
  would overstate the evidence.

The measured priority is allocation-heavy validation/proof preparation and its
ownership across compile/artifact/load boundaries, not interpreter dispatch.
Artifact reachability and engine baseline lifetime also need explicit semantics;
reuse must not retain unlimited user identities or weaken source-free validation,
GC roots, cancellation, host contracts, reflection or reload generations. No core
implementation was changed, no optimization speedup is claimed beyond the measured
profile comparison, and full CI/platform coverage was not run.

## Root release and occupied discovery work counts, 2026-10-20

**Current R12 implementation evidence, not a timing baseline.** Root registration
drains final-lease IDs from MPSC instead of pruning the historical slot table.
Dead-object discovery walks occupied concrete stores and a narrow interface-wrapper
index; it does not scan directory tombstones. The lasting ownership and safety
contracts are in [the runtime model](spec/runtime.md#gc-heap).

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

Reproducibility owners and exact library-test paths:

- [roots/tests.rs](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/roots/tests.rs):
  `gc::roots::tests::registration_work_follows_releases_not_root_high_water`.
- [gc/tests.rs](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/tests.rs):
  `gc::tests::occupied_discovery_follows_live_payloads_not_directory_peak`,
  `gc::tests::interface_occupancy_tracks_wrappers_not_snapshot_liveness_or_history`.

The extraction-only measurement and its test were retired when RR03 removed that
API. The remaining measurements above still have executable owners.

Run an individual case with `cargo test -p kagari-runtime --lib <test-path> -- --exact`
using the workspace test profile, default target and build parallelism. The assertions
above are algorithm evidence, not a success-command log or a fresh timing run.
Root snapshots still scan historical root slots; metadata discovery, marking and
changed-store compaction retain separate costs. Discovery counts occupied objects,
including not-yet-collected garbage, **not only live objects**. MPSC sending may
allocate. Neither allocation-free release nor total GC O(live), wall-time improvement
or closure of BO04/IP12 gates follows from these counters.

## Bytecode slot and operand evaluation, Windows 2026-10-19

**Implementation is present, but BO04 performance acceptance is blocked.** The
[independent bytecode plan](bytecode-optimization-plan.md) owns the bounded decision
and outstanding gate. This result neither completes historical IP12 nor establishes
Lua parity. Current slot/origin/operand behavior is specified in
[bytecode](spec/bytecode.md) and [architecture](architecture.md#compilation-pipeline).

**Historical images versus current status:** these BO results and the earlier IP
measurements used the then-current scalar-constant hoisting behavior. R15 now keeps
scalar constants block-local, with no cross-block hoisting. Historical hoisted
images are not validation of that implementation; the focused debugger repair and
R11/R12 runtime changes establish no new performance result. BO04/IP12 failed gates
remain recorded below, not converted to passes or remeasured by this update.

### Images, environment and procedure

Baseline production revision: `06172d5e1aee6dca0b8f88fe46fc9726d8992b85`;
ordinary executable SHA-256
`ba2c5e44beba5fee14800275483585c7d3a862f02c48503433f08ed042afc740`,
27,663,872 bytes. BO02 is `6257833c`, BO03 is `9e739cd7`; the final image additionally
contains the bounded BO04 completion-publication ownership correction. Its SHA-256
is `7992458ac9914ffc0869daf69f442727b3d86989077ae9edcd15644300e3b9b8`,
27,816,448 bytes, 1.00552x baseline (limit 1.02). Cargo.lock SHA-256 is
`6fe327a7801e48778ae27a74764b556250f9c9007a0528e4fa3d38d424099009`.

Windows 11 10.0.26300, Intel Core i9-12900K, 24 logical CPUs, 66,843,692 KiB visible
memory; rustc 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`),
x86_64-pc-windows-msvc. Workspace release profile, default target and build
parallelism, Kagari source/native and vendored Lua 5.4.9 via mlua lua54/vendored;
no build flags/job overrides. Existing build cache was reused, with fresh process,
engine and runtime state for each run; execution follows three warmups. Compilation,
verification, preparation and linking are separate diagnostics, not execution time.
Builds/tests/diagnostics did not overlap timing.

Use the unchanged [benchmark procedure](../benchmarks/README.md):
seven alternating process pairs, eleven checked samples per process, sole estimator
median(candidate process median / baseline process median). Preserve ranges, not a
second estimator or favorable sample selection. Workload SHA-256 values remained:
original `ce648a8dc75951a9f148ff3ce1fd0497c44b93e21ffb2b7324fc63f9e1eaaaee`,
forms `63da18bd97ed4e11e9cdb6a3fb8d77c7903031559020bc452dc1d90018f8808f`,
controls `8570e946697b691a2989188686033c8be32af26f4c2e7a35a017af464d227492`.

Initial unrestricted BO03 runs failed 16/43 execution/lifecycle rows, with pair
ranges as wide as approximately 0.35..3.08. One predeclared scheduling diagnosis
pinned the unchanged image pair to logical CPU 2, affinity mask 0x4: Windows
GetLogicalProcessorInformationEx reports this as class-1 P-core/SMT (core mask 0xC),
versus class-0 E-cores. Both engines/processes inherit the same affinity. Forty of
43 rows then passed; forms_native 1.05204 and single-cancel admission/retirement
1.09091/1.10 still failed. Unrestricted failures were not converted into passes.

Source diagnosis found an added post-region `current_mut()` solely to record
completion, repeating validated frame admission immediately after native result
publication. The one bounded repair assigns completion to the existing closed-region
or result-publication owner, within its current frame borrow. It retains post-callback
admission, value/window checks, exact executing PC, cancellation and slice rules.
There was no collection optimization, poll reduction, inline-hint sequence or new
fast interpreter. The final comparison below reruns affected suites after that code
change, using the same CPU, image baseline, sample count and thresholds.

For new runs, follow the [three-suite procedure](bytecode-optimization-plan.md#performance-budgets-and-reproducible-measurement).
The historical freeze commands at the specified revision were:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline target/bytecode-optimization/before
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --freeze-baseline target/bytecode-optimization/before
uv run python scripts/benchmark_lua.py --execution-controls --freeze-baseline target/bytecode-optimization/before
```

That driver used `--baseline-executable` on the candidate.

For the fixed-CPU experiment, set parent-process affinity with Windows
`SetProcessAffinityMask(GetCurrentProcess(), 0x4)` before launching each driver;
children inherit it. The ordinary driver does not set affinity itself. Check the
original paired report with `--target arithmetic=0.90 --target branches=0.95` and
the forms/controls reports with the unchanged default 1.05 limit. Do not replace
these thresholds or hide unrestricted results.

### Final timing and remaining failures

All checksums pass; 39/43 timing gates pass, **four controls fail**. Original seven
and forms twelve all pass. Selected ratios and complete failure list:

| Row | Paired median ratio | Pair min..max | Gate |
| --- | ---: | --- | --- |
| arithmetic | 0.691811 | 0.676915..0.713096 | <=0.90, pass |
| branches | 0.719951 | 0.504493..0.822588 | <=0.95, pass |
| maps | 1.005201 | 0.946474..1.043956 | <=1.05, pass |
| fibonacci | 1.008655 | 0.931481..1.061990 | <=1.05, pass |
| forms_direct | 0.668096 | 0.617169..0.699187 | <=1.05, pass |
| forms_native | 0.961690 | 0.917887..0.988957 | <=1.05, pass |
| forms_capture_cell | 1.042731 | 1.027786..1.114443 | <=1.05, pass |
| admit / roots_1_tail_complete | 1.076923 | 0.636364..1.083333 | <=1.05, **fail** |
| collect / roots_256_forward_cancel | 1.068182 | 0.763636..1.361111 | <=1.05, **fail** |
| collect / roots_256_random_cancel | 1.067797 | 0.657143..1.238095 | <=1.05, **fail** |
| retire / roots_1_tail_cancel | 1.100000 | 0.625000..1.111111 | <=1.05, **fail** |

The two single-root deltas are approximately 0.1 microseconds, but that does not
make a failed gate pass. Hybrid scheduling and quantization remain uncertainty;
no exact cost partition establishes that all residual failures are noise. Do not
continue favorable reruns or add a collection tuning queue. Further disposition
requires an explicit bounded scope decision under the active plan.

Diagnostic total-setup paired medians are 1.015981 original and 1.010372 forms
(limit 1.10); ranges 0.958320..1.059369 and 0.988551..1.025129. Totals sum Kagari
engine/runtime initialization, source-to-artifact, artifact preparation and linking
per process where supplied. They are matched setup diagnostics, not controlled cold
startup measurements. Lua comparison remains diagnostic: final Kagari/Lua
arithmetic is 2.18x and branches 1.64x. No parity claim follows.

### Complete affected retained bytes and allocation boundaries

Separate release diagnostics compared the BO01 source archive and BO03 source using
the same lockfile/toolchain/features and eight actual fixture/population states.
The archive used its own default target directory, never current compiled outputs.
The diagnostic feature was `kagari-runtime/execution-diagnostics`; ordinary timing
images were restored afterward. The later completion-owner repair changes neither
fields/types nor capacity policy, so these retained-layout results still apply.

The existing [counting allocator](https://github.com/kagari-lang/kagari/blob/9e739cd757af427e189aaee53ccf6f9fa1f73c2c/crates/kagari-runtime/src/diagnostics/allocations.rs)
measured net live allocation bytes and actual deallocation, not cumulative requests.
Temporary private-owner instrumentation consumed uniquely owned snapshots and
measured disjoint drop deltas; it was removed after measurement. To repeat the method:
compile outside accounting using identical absolute fixture paths, perform a balanced
PreparedProgram/runtime lifecycle, warm or park actual windows, retire roots in
seeded out-of-order sequence, then uniquely consume and drop each owned component.
Measure both actual canonical copies (source version and normalized user module),
one shared prepared product, and retained banks/frame/session capacities. Credit an
allocation only on final-owner drop; assert unique ownership rather than approximate
Vec capacity, BTreeMap nodes or shared Arc children. Complete independent teardown
must reach zero without subtracting process-lazy initialization from the result.

The affected total includes canonical instructions/nested buffers, full semantic types,
binding/debug and mandatory origins/actual-origin choices, slot/parameter/root/CFG
maps, function/module-owned allocation, constants and other affected tables, hot
prepared instructions, 48-byte scalar sites, layouts/reuse guards/call/field/index/
await tables, root execution links/constants, scalar/managed bank capacities,
initialization/window/free-link/allocation-order capacities and actual frame/session
backing storage. Distinct normalization copies count twice, shared prepared storage
once. Unchanged stdlib identity/declaration residue and the unchanged 2,892-byte
program-layout cache are reported separately, **not denominator padding**. SDK
retirement bytes are also identical per fixture; all six portable MIR payloads are
byte-identical and not used to dilute representation growth.

| Selected state | BO01 affected bytes | BO03 affected bytes | Ratio |
| --- | ---: | ---: | ---: |
| arithmetic | 38,346 | 32,708 | 0.852970 |
| branches | 56,061 | 49,743 | 0.887301 |
| forms_direct | 35,137 | 35,302 | 1.004696 |
| forms_helper | 40,346 | 35,868 | 0.889010 |
| forms_capture_cell | 44,282 | 42,460 | 0.958855 |
| owned, 1 complete | 30,108 | 27,226 | 0.904278 |
| owned, 32 complete | 89,876 | 90,666 | 1.008790 |
| owned, 256 cancel | 543,252 | 570,922 | 1.050934 |

All selected rows satisfy 1.10; even removing session-record storage from the
denominator gives maximum 1.068820. Frame growth 240->272 bytes accounts for much
of the large-population increase; hot instructions remain 24 bytes and scalar
sites add 48 bytes each. Arithmetic's canonical instructions shrink 7,892->5,336
bytes, semantic maps 9,888->4,848, while new origins cost 1,824; prepared hot code
528->408 plus 48 site bytes. Its physical payload bank shrinks 88->72 bytes. These
figures explain the whole-representation result without equating hot-enum size
with retained memory. This is not RSS, allocator overhead or an OOM guarantee.

All sixteen measured before/after lifecycles end at zero net bytes. Existing focused
allocation contracts pass on both images: warmed native boundaries and script scalar
argument/return windows have zero new allocations. Whole SDK calls retain existing
allocations: eight warmed arithmetic calls request 56 allocations/1,472 bytes on
both versions, not zero. Await-heavy/generic/aggregate-heavy retained workloads and
exhaustive feature/backend/platform coverage were not measured here. Focused local
correctness, workspace Clippy and lightweight checks pass; CI remains unrun and
BO04 stays open because the four timing gates above are unresolved.

## Object storage overhead, 2026-10-18

OM01-OM05 completed local acceptance. Native mutation revisions now belong to
runtime-owned native records; the common directory entry is 12 bytes rather than
24 on this target. Interface heap identities locate metadata snapshots directly,
removing the intermediate 40-byte wrapper record. Full checked identities, 16-byte
Value transport, packed struct fields, shared descriptions and the collector are
preserved. Per-layout struct groups were explicitly deferred after a sparse-cost
projection failed the declared limit. Current contracts live in
[architecture](architecture.md#runtime-model) and the [runtime specification](spec/runtime.md);
Git history owns the completed execution ledger.

### Environment and matched procedure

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
the original rows. Historical build command for each saved OM image:

```text
cargo build --locked --release -p kagari-lua-benchmark --example runtime_storage
```

Run the saved before/after images sequentially for the seven alternating pairs,
checking identical counts/results and all eleven samples, then compute each row's
paired ratio. Build separately with `--features diagnostics` for counting-allocator
and backing-store attribution; never overwrite the saved ordinary images with
diagnostic builds. The current forms commands for the call control are:

```text
uv run python scripts/bench.py freeze --name om-before --group forms
uv run python scripts/bench.py run matched --group forms --baseline om-before
uv run python scripts/bench.py gates <paired-results.json>
```

Freeze on the baseline checkout, then compare on the candidate checkout. Methods
and results here do not depend on ignored local reports or orchestration scripts.

### Total requested-byte storage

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

OM02 lowers Point/Pair live increments by 21.49%/21.20% and empty increments by
31.14%/31.11%, clearing the 10% targets. Dense native entries grow from 136 to
144 bytes. With 1,024 reserved directory slots and four reserved native entries,
12,288 saved directory bytes minus 32 extra native bytes explain the 12,256-byte
live reduction. Struct records remain 24 bytes and Point fields remain eight bytes.

OM01 Point live backing attribution is 49,816 bytes: directory 24,576, struct
records 12,288, field bytes 4,096, native entries 544, native payload box 120 and
sequence capacity 8,192. The remaining 7,220 bytes include roots/frame capacity,
shared layout/type/codec and lookup metadata not individually attributed by the
shallow store view. Pair's remainder is 7,996. Interface/node metadata and native
children also require their own owners; an unattributed remainder is not available
payload savings. Diagnostic accounting allocates no result buffer or permanent
counters and reports actual interface snapshot-slot backing (48-byte slots).

OM04 further lowers narrow/wide/generic live increments from OM02's
103,040/104,264/104,416 by exactly 20,480 bytes each (512 x 40):
19.88%/19.64%/19.61%, above the 15% targets. Snapshot roots and checked heap aliases
remain independent. Empty interface wrapper capacity had already been released
under OM02, so OM04 does not claim another empty-capacity saving.

Both final 96-row comparisons pass: all setup/construction/live/released/empty/reused
increments meet the OM01 common +5% budget and Point/Pair targets, and the three
interface targets meet OM02's additional 15% reduction. Loaded setup moves from
5,251,635 to 5,251,827 net bytes (+192, within 5%). All sixteen runtime teardowns
are zero, all three reuse cycles plateau, and warmed field loops retain
98 allocation requests/6,928 requested bytes/zero net bytes.

Construction allocation totals below subtract setup; these are requested bytes
over the operation, distinct from retained bytes above.

| Population (512) | Requests, before → after | Requested bytes, before → after |
| --- | ---: | ---: |
| Point | 654 → 654 | 143,208 → 118,712 |
| Pair<i32> | 682 → 682 | 144,608 → 120,112 |
| Narrow interfaces | 3,761 → 3,753 | 520,745 → 430,873 |
| Wide interfaces | 3,794 → 3,786 | 525,377 → 435,505 |
| Generic interfaces | 31,435 → 31,427 | 2,743,915 → 2,654,043 |
| Repeated interface copy | 1,167 → 1,166 | 41,077 → 40,901 |
| Cyclic nodes | 7,324 → 7,324 | 972,743 → 939,991 |
| Numeric buffer | 102 → 102 | 15,240 → 15,224 |

Live/empty GC allocation requests and requested bytes are unchanged in these
512-object cases. Release GC requests are unchanged; Point requests eight extra
bytes, all four interface populations request 48 fewer bytes each, and the other
cases are unchanged. Retained storage wins do not conceal repeated preparation.

### Timing gates and rejected candidate

All 29 final OM01 gates pass at <=1.05. The following maxima cover every row in
each group; ranges are the seven individual paired ratios.

| Rows | Maximum median ratio | Workload | Paired range |
| --- | ---: | --- | --- |
| Eleven execution/control rows | 1.009081 | read_fields | 0.973097–1.025891 |
| Six construction rows | 1.018304 | nodes | 0.997398–1.048227 |
| Six live-GC rows | 1.016003 | points | 0.997858–1.038660 |
| Six release-GC rows | 0.990580 | interfaces | 0.965156–1.004211 |

Growth/iterator/callback ratios are 1.005592/0.997324/1.001721. All 26 inherited
pre-RS gates also pass without compounding OM allowances: fields/float/read/write
ratios are 0.597290/0.615716/0.615961/0.793797 (limit 0.90); other execution maxima
remain <=1.05. Node release GC is the maximum lifecycle ratio, 1.049002
(1.017606–1.075983), within the original 1.10 limit.

All twelve forms rows pass <=1.05 against accepted OM02. Maximum is direct
recurrence 1.014041 (0.980426–1.027427); interface is 0.999405
(0.980566–1.002674), shared generic 0.996589 (0.985080–1.001047), and the remaining
rows range from 0.989149 to 1.003984. This covers byte state, captures, concrete
generics, fields, helpers, host callbacks, native calls and strings as well.

The first OM04 prototype at `90342034` passed 28/29 OM01 rows but failed growth:
1.062032 (1.042037–1.069698), above 1.05. Its pre-RS/forms comparisons did not run.
Diagnosis found that copying interface method count into every transient object
view widened shared/exclusive views to 40 bytes. `65bbf477` moves count lookup to
accounting boundaries and restores those views to 32 bytes while retaining full
metadata IDs and the same unit formula. The complete new comparisons above follow
that production change; the failed result is retained, not reclassified. Layout
size alone does not isolate the cause of the full timing delta. No inline hints,
name-based specialization, cache or alternate semantic implementation was added.

### Layout grouping decision and reference fit

OM03 measured one/64 exact eight-byte scalar layouts with one/four rooted rows.
An optimistic group model uses a 56-byte group (description Arc, byte Vec and
reverse-owner Vec), eight-byte global row and four-byte per-row directory backref,
excluding lookup/slack/control allocation costs in its favor.

| Layouts / rows each | Current live bytes | Current empty bytes | Projected byte change | Projected live ratio |
| --- | ---: | ---: | ---: | ---: |
| 1 / 1 | 924 | 700 | -4 | 0.995671 |
| 1 / 4 | 1,044 | 700 | +8 | 1.007663 |
| 64 / 1 | 29,064 | 16,264 | +2,816 | 1.096890 |
| 64 / 4 | 55,944 | 33,928 | +512 | 1.009152 |

All four diagnostic teardowns were zero. The sparse 64-layout case exceeds +5%
even before omitted costs. A projected 6,088-byte homogeneous Point saving cannot
override that gate. Keep the single packed arena; do not add a second sparse
fallback. This rejects the evaluated model, not every possible grouping design.
The temporary probe was removed; no grouping implementation or speedup is claimed.

Reference review used OpenJDK `jdk-25-ga`
[AbstractList](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/java.base/share/classes/java/util/AbstractList.java),
[markWord](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/oops/markWord.hpp)
and [InstanceKlass](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/oops/instanceKlass.hpp),
Go `go1.25.2` [mheap](https://github.com/golang/go/blob/go1.25.2/src/runtime/mheap.go),
and Rust's [trait objects](https://doc.rust-lang.org/reference/types/trait-object.html)
and [dyn compatibility](https://doc.rust-lang.org/reference/items/traits.html#dyn-compatibility).
Adopt the split between collection mutation state, identity and shared type/dispatch
metadata. Java's optional int fail-fast counter/header bits, Go's concurrent span
allocator and Rust's exclusion of dispatchable type-generic methods do not replace
Kagari's u64 exhaustion, checked nominal generations, GC roots, scalar/generic
interface receivers or pinned reload. No new collector follows from those sources.

### Local correctness and remaining scope

The final 28 selected contracts cover fourteen interface metadata/alias boundaries,
revision relocation/replacement/exhaustion, two lease/error/unwind cases, three
bulk edits, sparse relocation, layout budget, iterator GC/failure, concrete identity,
ordered traps/root cleanup, host GC/reentry/reload, retained generic reload and
native-enabled source-free payloads. Earlier OM02 native data/managed-field/extraction
checks remain evidence for unaffected paths. Initial disposable-fixture and
intermediate unit-signature build errors were resolved before acceptance.

Workspace all-target Clippy, diagnostics-example Clippy, formatting, structure
(1,307 Rust files, no findings or exceptions) and diff checks pass. OM05 reuses the
final unchanged runtime's composition and measurement evidence; documentation edits
need content/link/diff checks. Full workspace/feature/backend/platform acceptance
remains pending CI. DC/NC inventories are refreshed without activating either;
Lua parity and the separate interpreter lifecycle acceptance remain unresolved.
Handoff checks cover balanced fences and 280 local links/anchors across six changed
Markdown documents; no findings or deleted-plan references remain.

## Interpreter follow-up evaluation, Windows, 2026-10-17

**Outcome: measured interpreter gains; final lifecycle performance acceptance is
outstanding. Lua parity remains unmet.** IP09 (`ebb22ec2`) retains shared call
admission/return ownership; IP10 (`af9051f7`) retains ordinary cross-crate inlining
of the cancellation predicate. IP11 (`c2e6fbbc`) rejects both collection candidates
rather than retaining complexity that misses predeclared gates. The
[active plan](interpreter-performance-plan.md) retains the unresolved IP12 gate,
phase decisions and exact focused local test selection; this is not complete CI or
performance acceptance.

### Environment and method

Same Windows 11/i9-12900K/24-logical-CPU/approximately 64 GiB machine, Rust/Cargo
1.99.0 and LLVM 23.1.1 as the investigation below. Ordinary workspace release
profile (opt-level 3), default target and Cargo parallelism, unchanged lockfile
SHA-256 `1a18e39bd7312c9ca332af0ebeb81aabb3aca293256f75c85b028a3873b7ba06`.
SDK source/native features were built, but only the interpreter executed; vendored
PUC Lua 5.4.9 through mlua 0.12.2, no JIT/native preparation or execution. No CPU
sampler/counting allocator, build or test overlapped ordinary timing. Process
placement, power management and desktop load were uncontrolled except in the
explicitly separate affinity diagnosis below. No current CPU-stack/hardware-counter
cost partition is available.

Baseline code: `88e87fd4`, frozen before production edits. Measured integrated
candidate: `c2e6fbbc` (production state is IP09 + IP10; IP11 changes were removed).
Original, source-form and lifecycle workload checksums are unchanged. Image SHA-256:

- Baseline: `2a6605f8368310cae43e4981c66a55d7df376dc088b4f66a432574c9bcf5286c`.
- Integrated candidate: `3e04133b0137fc518c5f9248aa195f9ee030a7b631eb31cda89493371cad002c`.

The [existing paired procedure](../benchmarks/README.md)
uses seven alternating baseline/candidate process pairs, three warmups and eleven
checked execution samples per route. Pass/fail uses the median of seven within-pair
candidate/baseline sample-median ratios, not the ratio of pooled medians. Pair
ranges are not confidence intervals. Workloads, algorithms, result checks and
cancellation/checked-arithmetic policies are unchanged. Compilation, verification,
preparation and linking are outside execution timers. Setup is diagnostic, measured
once per process; processes reuse warmed execution state.

For new runs, freeze the old revision's ordinary executable and each suite
report under separate names, then check each paired report:

```text
uv run python scripts/bench.py run matched --baseline ip08-original
uv run python scripts/bench.py run matched --group forms --baseline ip08-forms
uv run python scripts/bench.py run runtime --group controls --baseline ip08-controls
uv run python scripts/bench.py gates <paired-results.json>
```

The old image must actually contain the baseline revision; rebuilding current code
at its path is not a valid baseline. Reports below retain methods/results directly,
not a dependency on ignored local files. The integrated original/forms/control runs
started at 12:06:15, 12:17:02 and 12:18:53 UTC respectively.

### Retained mechanisms and phase evidence

- **Calls:** one admission transaction inspects candidate membership and heap
  identity together, but reports heap failure at the original late gate and completes
  subsequent candidate/window validation. No callback/collection/mutation invalidates
  that operation-local evidence. Nested return retirement and caller publication
  reuse one bank borrow; allocating result adaptation remains outside it, and caller
  locations resolve after possible compaction. Physical admission/copy, root windows,
  prepared calls, scalar return packets and error order remain checked. No cache,
  new frame field, stack ABI or additional allocation site was introduced.
- **Polling:** ordinary `#[inline]` on the existing cancellation check exposes its
  Acquire load/result across crate boundaries. Scalar release-object inspection
  found two outlined cancellation-check call relocations before, zero after, with
  direct flag reads/tests. The number/order of polls did not change. Numeric kernels,
  initialization checks and checked arithmetic remain in their existing owners.
- **Representation decision:** defer broad local/debug storage remapping, numeric
  kernel ABI replacement and fusion. Ordinary source-free bytecode flow verification
  is not a general initialization proof, and arbitrary in-range frame jumps are not
  a verified CFG transition. No safety defect or permission to remove checks follows
  from this investigation. See the plan's producer/consumer/validity inventory.

IP09's isolated calls ratio was 0.97725 (range 0.94334-1.05190), helper 0.96473,
recursion 0.99459. The 0.98 calls target passed narrowly; this does not establish a
stable 2% improvement. IP10 versus accepted IP09 gave arithmetic 0.83496
(0.81809-0.85699), branches 0.85936 (0.83999-0.87411), calls 0.94873
(0.90982-0.98592), passing its 0.98 arithmetic target and 1.05 controls. These are
complete-workload gains, not isolated per-poll costs. Do not multiply phase medians
to manufacture the independent integrated results below.

### Integrated ordinary execution

All checksums and the 1.05 execution regression checker gates passed for the original
and source-form suites. The 16 matched pure-interpreter workloads remain **2.20-41.07x
Lua time** in this run. Entry (0.99155 before/after), native (0.96859) and host callback
(0.98266) controls are outside matched-language parity.

| Matched workload | Candidate/baseline paired median | Pair range | Candidate/Lua time |
| --- | ---: | ---: | ---: |
| arithmetic | 0.83042 | 0.77824-0.96265 | 3.12 |
| branches | 0.88532 | 0.82278-1.35284 | 2.20 |
| calls | 0.97088 | 0.88663-0.99536 | 16.88 |
| fibonacci | 0.96830 | 0.92993-1.10564 | 25.69 |
| arrays | 0.99899 | 0.96155-1.04545 | 26.22 |
| maps | 0.98648 | 0.85948-1.05306 | 39.72 |
| direct | 0.85357 | 0.46357-0.88567 | 2.90 |
| helper | 0.93514 | 0.58978-0.97103 | 15.32 |
| concrete generic | 0.99503 | 0.52325-1.15236 | 16.81 |
| interface | 0.98029 | 0.91748-1.25348 | 27.60 |
| shared generic | 0.98563 | 0.94326-1.02766 | 41.07 |
| capture cell | 0.95953 | 0.92075-1.02769 | 36.25 |
| field | 0.99614 | 0.95376-1.05850 | 7.00 |
| byte state | 0.99482 | 0.97005-1.05788 | 22.18 |
| string constants | 0.93057 | 0.54098-0.97936 | 8.15 |
| string calls | 0.98510 | 0.79368-1.01230 | 19.43 |

The ranges include substantial placement/load outliers, especially direct/helper/
concrete generic and branches. They are disclosed, not filtered or replaced with
favorable reruns. Small median movements are not general speed claims. For scale,
candidate complete arithmetic took 1,171.4 us, calls 3,401.4 us and helper 1,679.6 us;
matching Lua medians were 375.3, 201.5 and 109.6 us respectively.

Total Kagari setup paired medians were 1.00141 (original) and 0.98867 (forms), within
the predeclared 1.10 diagnostic limit. Executable size is 26,782,208 versus 26,843,136
bytes (0.99773); no new prepared product or retained layout was introduced.

### Rejected collection experiments

Both transactions were prototyped through existing owners with shared semantics,
not private benchmark implementations. Sealed Vec reused nominal/element and mutation
admission while retaining polls, late borrowing, bounds checks and the final checked
write. Map carried occupied/vacant membership through fallible capacity/accounting
preparation and commit. Standard Entry was used only with spare capacity to avoid
infallible growth before the original gate; full occupied tables still needed two
lookups. SDK conversion/reentry validation, custom Hash/Eq, original keys and
collision tokens remained checked. No enum/Option representation changed.

The predeclared target was 0.98 for each affected workload, other controls 1.05:

| Candidate | maps | arrays | interface control | Disposition |
| --- | ---: | ---: | ---: | --- |
| Map + sealed Vec | 0.97634 | 0.98290 | 1.07466 | Reject Vec target miss and control regression. |
| Independent map only | 0.98530 | 0.98599 | 1.00075 | Reject map target miss. |

All selected semantic tests/checks passed, but performance did not. The first
reports started 11:53:49/11:55:51/11:57:26 UTC; the independently scoped map-only
reports 11:59:55/12:01:54/12:03:30. These are different candidates, not replacement
samples selected to pass. All prototype production code/tests were removed. The
second result clears the interface median regression but cannot establish its exact
cause; CPU/code-layout attribution remains missing. Further collection work needs
new attribution; repeating these near-threshold candidates or adding enum effects
is not the accepted next optimization.

### Lifecycle gate still outstanding

All owned admission/retirement median gates passed; explicit post-retirement
collection failed three unrestricted-scheduler rows: forward cancel 1.09524,
forward complete 1.21053, random cancel 1.06061. For scale, forward-complete process
medians were baseline 4.0 us versus candidate 4.6 us; pair range 0.39048-1.60000.
No collection/storage algorithm changed. This is not enough evidence to dismiss the
failure as noise or to claim a GC regression's root cause.

A separate bounded diagnosis was declared before execution: same unchanged images,
seven alternating pairs/3 warmups/11 samples, pin parent/workers to logical CPU 0
with process affinity mask 1, no priority/power changes or relaxed threshold. Windows
GetSystemCpuSetInformation reports group 0 CPUs 0-15 as EfficiencyClass 1, CPUs 16-23
class 0. The run started at 12:21:32 UTC. The original three failed rows then passed,
but random-complete collection **failed at 1.0512820513**, versus the exact 1.05
limit (range 0.82222-1.22500). Do not round that into a pass. All admission/retirement
rows passed again. This experiment reduces one source of variation but does not
establish why the collection gate fails. Both reports remain evidence; IP12 is not
complete, and no more unchanged-candidate acceptance reruns are planned.

Historical Windows affinity command for the IP08 checkout, after building the ordinary image:

```text
uv run python -c "import ctypes,subprocess,sys; k=ctypes.WinDLL('kernel32',use_last_error=True); k.SetProcessAffinityMask.argtypes=[ctypes.c_void_p,ctypes.c_size_t]; assert k.SetProcessAffinityMask(ctypes.c_void_p(-1),1); raise SystemExit(subprocess.call([sys.executable,'scripts/benchmark_lua.py','--execution-controls','--baseline-executable','target/interpreter-ip08/before']))"
```

The affinity is local to that process tree and ends with it. It is not the default
benchmark environment or a new language/runtime execution policy. Next diagnosis
belongs to this existing lifecycle gate: distinguish collection work, retained-state
shape and microsecond-scale measurement uncertainty before changing runtime code.

### Correctness and allocation limits

Focused runtime window/frame and VM frame/depth/trap/reload/reentry/owned-drive tests
passed, as did cancellation subscription and observed-effect/cleanup tests. Prototype
collection contracts passed before rejection. Structure, format, workspace all-target
Clippy with warnings denied and diff checks passed at implementation checkpoints.
Unchanged passing checks retain their evidence; no full-workspace test sweep or
feature/backend/platform matrix was run locally. Those remain CI-only.

Separate counting-allocator builds (not throughput evidence) passed original/forms
checksums and all eight owned lifecycle diagnostic cases. Original warm diagnostic
rows exactly match the pre-edit investigation: calls/recursion still request seven
Rust allocations total, create no heap objects/GC, and initialize 360,090/1,182,132
bank bytes with zero moved bytes. Helper requests seven allocations; interface/shared
identity eleven total, one object each, no new environment/application/preparation
per call. Arrays/maps remain 51/2,216 requests and 1/2,001 objects; no collection
prototype benefit is retained. Owned controls assert a three-cycle reuse plateau
and **zero net requested bytes after complete runtime teardown** in every case.
This is neither RSS nor allocator-failure/OOM proof; a live returned report may
legitimately retain bytes before teardown.

```text
cargo build --release --locked -p kagari-bench --features diagnostics
cargo run --release --locked -p kagari-bench --features diagnostics -- --diagnostics
cargo run --release --locked -p kagari-bench --features diagnostics -- --diagnostics --source-forms
cargo run --release --locked -p kagari-bench --features diagnostics -- --diagnostics --execution-controls
```

Do not use the diagnostic binary for ordinary timing; restore the default-feature
ordinary build afterward. These local checks establish selected contracts and
bounded allocation behavior, **not** full CI, the outstanding lifecycle timing gate
or Lua parity.

## Interpreter attribution, Windows, 2026-10-17

This is a read-only execution investigation at `88e87fd4`, not a new optimization
checkpoint. It combines fresh pure-interpreter timing, independent logical/protocol
counts, source inspection and ordinary release-object disassembly. No production
code or workload was changed. The earlier macOS results below are not pooled into
this measurement; their sampling percentages are not current Windows attribution.
The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up) continues
to own the bounded unresolved work, not a second optimization queue.

### Environment and method

- Intel Core i9-12900K, 24 logical CPUs, approximately 64 GiB RAM; Windows 11
  10.0.26300, x86_64-pc-windows-msvc.
- rustc 1.99.0 (`b940084d7`, LLVM 23.1.1), Cargo 1.99.0. Workspace release defaults
  (opt-level 3, no LTO override), default target and build parallelism, no RUSTFLAGS,
  jobs, target, CFLAGS or CC overrides. SDK source/native features are enabled;
  native preparation/execution is excluded through `--interpreter-only`.
- mlua 0.12.2, lua-src 551.0.2, vendored PUC Lua 5.4.9, not LuaJIT. The resolved
  dependency's `lua-5.4.9/lua.h` reports release 9.
- Two sequential fresh processes per suite, second reversing workload/initial engine
  order; three warmups and eleven execution samples per row/engine/process. Tables
  report the median of the two process medians, normalized by batch. Ranges are the
  two process medians, not confidence intervals. All checksums pass.
- Compilation, verification, preparation and linking are outside execution timing.
  Cargo cache was reused where available; the original release build took 103.110 s
  and the forms no-change build 0.396 s. Execution is warmed; these are not cold-start
  observations. No agent-started build, test, diagnostic or profiling command overlaps
  ordinary timing. CPU affinity, P/E-core selection, clocks and desktop load are not
  controlled. Two processes support diagnosis, not a small-change significance claim.
- Both suites use the same ordinary executable SHA-256:
  `4098796eb2770062ecb7ffe20fcd9e02696836fb2fe95e6dc7670c418c905237`.
  The Cargo.lock SHA-256 is
  `1a18e39bd7312c9ca332af0ebeb81aabb3aca293256f75c85b028a3873b7ba06`.
  Reports were collected at UTC 20261017T103032Z and 20261017T103359Z.

The paired sources use matching successful algorithms, not identical runtime
contracts. Kagari retains checked numeric behavior, typed results, scoped handles
and pinned executable dependencies. Vec is compared with dense Lua tables; map
lookup returns an ordinary Option versus Lua's value/nil. No semantic difference
is assigned an assumed fraction of the measured gap.

### Fresh execution observations

Microseconds per complete workload; entry is normalized per public call.

| Original workload | Kagari us | Kagari process range | Lua us | Lua process range | VM/Lua |
| --- | ---: | --- | ---: | --- | ---: |
| entry | 1.242 | 1.238-1.246 | 0.035 | 0.034-0.035 | 35.68 |
| arithmetic, 50,000 iterations | 1422.850 | 1420.100-1425.600 | 384.250 | 377.400-391.100 | 3.70 |
| branches, 30,000 iterations | 1690.150 | 1680.500-1699.800 | 681.700 | 679.200-684.200 | 2.48 |
| calls, 10,000 iterations | 3609.300 | 3561.500-3657.100 | 202.950 | 199.700-206.200 | 17.78 |
| fibonacci, n=20 | 7601.100 | 7484.300-7717.900 | 280.700 | 280.500-280.900 | 27.08 |
| arrays, 2,000 elements | 1975.350 | 1966.200-1984.500 | 76.050 | 75.800-76.300 | 25.97 |
| maps, 1,000 keys | 3033.200 | 3008.200-3058.200 | 74.800 | 72.200-77.400 | 40.55 |

The source forms each run 5,000 iterations. The matched rows are:

| Source form | Kagari us | Kagari process range | Lua us | Lua process range | VM/Lua |
| --- | ---: | --- | ---: | --- | ---: |
| direct | 194.800 | 193.200-196.400 | 57.100 | 57.100-57.100 | 3.41 |
| helper | 1819.050 | 1781.000-1857.100 | 110.550 | 109.100-112.000 | 16.45 |
| concrete_generic | 1833.100 | 1818.700-1847.500 | 105.800 | 105.400-106.200 | 17.33 |
| interface | 3469.650 | 3442.900-3496.400 | 122.550 | 122.500-122.600 | 28.31 |
| shared_generic | 4854.400 | 4833.300-4875.500 | 115.750 | 114.300-117.200 | 41.94 |
| capture_cell | 4721.250 | 4697.500-4745.000 | 126.450 | 124.200-128.700 | 37.34 |
| field | 743.950 | 741.800-746.100 | 103.650 | 103.200-104.100 | 7.18 |
| byte_state | 3191.450 | 3175.600-3207.300 | 138.000 | 137.100-138.900 | 23.13 |
| string_constants | 691.000 | 675.700-706.300 | 79.000 | 78.500-79.500 | 8.75 |
| string_calls | 2616.200 | 2593.500-2638.900 | 133.950 | 133.600-134.300 | 19.53 |

Separate controls are host_callback 914.300/257.800 us (3.55x) and unmatched native
917.450/110.400 us (8.31x). The former calls the same Rust helper through both host
adapters; the latter compares a Rust helper with a Lua script helper. Neither is
substitute evidence for script-call or interpreter parity. The 16 matched rows take
2.48-41.94 times Lua time on this machine.

### Instruction stream and scalar execution

Independent observer/hook counts, outside ordinary timing:

| Workload | Kagari logical instructions | Lua hook-counted instructions |
| --- | ---: | ---: |
| arithmetic | 550,015 | 250,007 |
| calls | 210,015 | 110,007 |
| fibonacci | 240,801 | 120,400 |
| arrays | 82,030 | 42,012 |
| maps | 63,030 | 24,012 |
| direct | 75,015 | 40,006 |
| helper | 105,012 | 65,007 |
| interface | 110,014 | 65,009 |
| shared_generic | 95,017 | 60,009 |

These count language VM operations, not CPU instructions or equally costly units.
Observer attachment changes Kagari's execution route, so its elapsed time is not
throughput evidence. Lua skips successful arithmetic's encoded metamethod fallback;
its comparison consumes/skips the following jump without a separate dispatch.

For `sum += i % 97; i += 1`, the successful Kagari iteration executes three local
loads, two local stores, four numeric/comparison operations, one branch and one
backedge: eleven logical operations. Lua executes five handlers: comparison,
constant remainder, addition, immediate increment and backedge. Both fixtures use
while, not Lua's specialized numeric-for. Kagari's 250,005 local loads/stores are
about 45.5% of this complete logical stream, not 45.5% of elapsed time.

At this historical baseline, copy propagation reused and hoisted scalar constants,
so those constants were not loaded every loop iteration. Current
[copy propagation](../crates/kagari-mir/src/passes/copies.rs) instead keeps scalar
constant reuse block-local; this old instruction stream is not current validation.
At the measured revision, loop-header forwarding declined an unprocessed backedge,
and local stores retained debugger availability.
[Physical preparation](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/module/execution.rs) turned
local reads/writes into moves while
[register allocation](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/module/execution/allocation.rs)
reused temporary slots but kept named locals separate. Thus better slot allocation
alone did not eliminate that baseline's local traffic or comparison-result/branch pair.

The ordinary, unbounded
[scalar loop](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/frame/cursor/scalars.rs) was disassembled
from its release runtime object using llvm-objdump. It confirms that:

- Rust match already lowers to a jump table; dispatch is not a linear opcode chain.
- Fetch checks instruction range, publishes executing-PC state and advances the PC.
- Operand initialization/range checks and result initialization writes survive.
- The normal logical-boundary path calls the out-of-line
  [`CancellationToken::check`](https://github.com/kagari-lang/kagari/blob/88e87fd4/crates/kagari-common/src/cancellation.rs), then
  checks observer/collection/abandonment state. The cancellation check is not merely
  an inlined atomic load on this build. There is no active unbounded countdown.
- Numeric execution performs an indirect call through the prepared kernel pointer.
  The Windows ABI returns its Result through a stack-addressed output; the loop
  tests the status and reloads the payload. This is in addition to opcode dispatch.

The i32 Add, Rem and Lt
[kernels](https://github.com/kagari-lang/kagari/blob/88e87fd4/crates/kagari-types/src/payload.rs) were inspected separately. Carrier
range validation remains; addition uses native 32-bit add plus an overflow branch,
and remainder uses 32-bit idiv, not an i128 division helper. Source-level overlapping
numeric checks must not be counted twice without machine-code evidence. Prepared
instructions are 24 bytes, Value is 16 and canonical BytecodeInstruction is 136 on
this target; only the prepared representation describes the hot instruction stream.
Lua's regular instruction is four bytes. These are layout facts, not cache-miss or
speedup measurements.

This separates excess logical work from per-operation machinery, but does not assign
a fraction of time to dispatch, cancellation, initialization, ABI traffic or cache
behavior. The old macOS broader-loop attribution cannot supply those missing fractions.

### Calls: warm preparation is not a cheap transition

The [forms source](../benchmarks/src/forms.rs) places the same
recurrence directly in a loop or in `step(i32) -> i32`. Helper takes about 9.34 times
direct time, while its logical instruction count rises only about 1.40 times.
Lua's corresponding time ratio is about 1.94. This is strong evidence to inspect
call execution, not a precise isolated per-call latency or a proof that all of the
difference is frame setup. Helper also executes more moves and callee constants.

Fresh warmed diagnostics record:

| Workload | Rust allocation requests | Script objects | GC collections | Frame admissions/returns | Initialized bank bytes | Moved bank bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| calls | 7 | 0 | 0 | 10,002 / 10,002 | 360,090 | 0 |
| fibonacci | 7 | 0 | 0 | 21,892 / 21,892 | 1,182,132 | 0 |
| helper | 7 | 0 | 0 | 5,001 / 5,001 | 180,072 | 0 |
| interface | 11 | 1 | 0 | 5,001 / 5,001 | 225,120 | 0 |
| shared_generic | 11 | 1 | 0 | 5,001 / 5,001 | 205,147 | 0 |

Warm method/interface/shared/native/operation preparation, environment allocation
and layout-comparison counters are zero in these cases. No per-call eight-byte
allocation from the historical HP06 observation remains. Metadata-validation counters
exclude cheap availability/ownership checks. Zero preparation does not imply zero
application-key lookup, argument validation or program/environment admission.

The current concrete path is: end cursor borrow ->
[`push_prepared_call`](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/frame/calls.rs) ->
[frame admission](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/frame.rs) ->
[transactional window allocation/transfer](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/frame/values.rs)
-> driver and new admitted region ->
[return/window retirement](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/frame/returns.rs) -> caller
region. Arguments still participate in candidate-value admission, heap-value
admission, physical admission and transfer. Scalar arguments avoid heap graph walks,
but source-window/initialization work remains. Reserve and zero-initialization can
cost work without a warmed allocator request. Ordinary nested calls retire tail
windows; independent-session compaction is not their bottleneck explanation.

Interface calls additionally select the current receiver/method and validate typed
arguments/results. The shared_generic fixture is a generic method through an
interface, not the separate statically selected Shared-call branch.
[Application processing](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/objects/application.rs) checks
arguments and builds/looks up a key even on a warm hit. Generic values use tagged
Value transport rather than the concrete all-scalar route; an i32 Value is not a
heap box. Shared_generic has fewer logical instructions than helper but about 2.67
times its elapsed time. This identifies materially different operation costs, not
an exact application-lookup percentage.

### Collections: concrete repeated work

Warmed arrays record 51 Rust allocation requests, 19,828 requested bytes, one script
object and two GCs. Maps record 2,216 requests, 1,490,978 requested bytes, 2,001 script
objects and five GCs. These are per-invocation allocation traffic, not RSS or retained
memory. Independent ordinary ten-second windows also observe one script object and two
GCs per array invocation, and 2,001 objects and five GCs per map invocation.

**Vec:** this fixture already uses compact `Vec<i32>` backing storage, not one heap
object per element. Index/set use the installed in-region primitive, not a general
native callback for every access. Push remains an allocating callback transition.
The 2,001 slow-boundary count corresponds to construction and 2,000 pushes; calls
and returns through the prepared script path are not counted as slow boundaries.

The [sealed Vec setter](https://github.com/kagari-lang/kagari/blob/88e87fd468319a3601e10561465dd3ca88d82448/crates/kagari-runtime/src/native/primitive.rs) still uses
preflight followed by a separately checked commit through
[buffer operations](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/buffers.rs): mutation exclusion,
bounds and element admission overlap. The general SDK separation permits conversion
and reentry; this particular sealed path has no such gap. Source shows five explicit
execution-poll call sites across primitive entry/exit, setter and preflight, in
addition to surrounding interpreter polling. This is a candidate for one checked
transaction owner, not authorization to delete dynamic validation or polls.

**Map insertion:**
`crates/kagari-runtime/src/gc/maps_sets.rs` (retired) calls contains_key
for growth/accounting, then
`crates/kagari-runtime/src/native/hash_storage.rs` (retired)
calls contains_key again before HashMap::insert. Each successful insertion or
replacement therefore makes three explicit table-search API calls, not one. The
fixture's 2,000 inserts issue 6,000 such calls, plus 2,000 gets; rehash work is extra.
This is verified duplicate membership work across accounting/storage ownership,
not a required language semantic. Its elapsed share is not measured.

**Map lookup and match:** the i32-key fixture takes the
`crates/kagari-stdlib/src/foundation/hash/operations.rs` (retired); it does not call
script Hash/Eq per lookup or allocate a key vector. Each get nevertheless constructs
an ordinary heap-backed Some with a payload buffer. The 2,000 successful gets explain
2,000 enum objects in addition to the map. They then execute exactly 2,000
TestEnumVariant and 2,000 ReadEnumPayload instructions. These remain canonical
[VM boundary handlers](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/executor/aggregate_ops.rs), separately
borrowing/validating the enum. They are not in-region prepared enum operations.
Maps' 8,001 slow boundaries cover 4,001 native operations and 4,000 enum operations;
GC transitions add their own duties. This is a multi-stage result protocol, not
merely a slower hash function.

### Mature implementation comparison and follow-up limits

Primary reference is PUC Lua 5.4.9, consulted on 2026-10-17:

- [Instruction encoding](https://www.lua.org/source/5.4/lopcodes.h.html) and
  [VM](https://www.lua.org/source/5.4/lvm.c.html): compact register instructions,
  constant/immediate arithmetic and comparison-controlled jumps; dynamic numeric
  labels remain, but common arithmetic lives directly in handlers.
- [Call implementation](https://www.lua.org/source/5.4/ldo.c.html): supplied arguments
  already occupy the callee's stack area; CallInfo is reused when available. Lua-to-Lua
  execution switches frames within luaV_execute. The usual single-result return has
  a hook-disabled direct path. Lua still checks capacity and handles growth/errors.
- [Table helpers](https://www.lua.org/source/5.4/lvm.h.html) and
  [storage](https://www.lua.org/source/5.4/ltable.c.html): dense integer access can
  directly address the array part; sparse integer lookup uses a specialized hash
  path. Replacement reuses the found slot, and successful get returns its TValue
  without a separately allocated Option. New-key/growth/metamethod paths remain.

Lua's live stack/closure graph owns roots and code retention; it does not implement
Kagari's typed host loans, checked stale handles, versioned publication or method
application contracts. Numeric overflow/remainder rules differ too. Copying its
unchecked pointer access or dropping Kagari's boundaries is not an equivalent
implementation. Conversely, these differences do not prove the present amount of
repeated admission, polling, transport or result allocation is necessary.

The proposed [interpreter performance plan](interpreter-performance-plan.md) owns
the finite follow-up sequence, model constraints, attribution questions and acceptance:
internal call admission/return, uniform instruction/local/PC representation, then
bounded collection transactions and the enum-boundary decision. Its phases are
unstarted. This measurement section owns the evidence, not a parallel implementation
or decision ledger.

No current-HEAD CPU-stack/hardware-counter profile or removal experiment was collected.
The remaining time shares, branch/cache effects and achievable speedups are unknown.
The investigation establishes actual excess logical work, surviving machine-code
mechanisms and repeated source-level operations; it does not prove that one change
will close the whole gap or that dispatch is 81% of current Windows time.

### Reproduction and validation

Historical commands for the recorded interpreter and `shared_generic` fixtures:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --runs 2
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --runs 2
cargo run --release --locked -p kagari-lua-benchmark -- --interpreter-only --profile=arithmetic
cargo run --release --locked -p kagari-lua-benchmark -- --interpreter-only --profile=calls
cargo run --release --locked -p kagari-lua-benchmark -- --interpreter-only --profile=fibonacci
cargo run --release --locked -p kagari-lua-benchmark -- --interpreter-only --profile=arrays
cargo run --release --locked -p kagari-lua-benchmark -- --interpreter-only --profile=maps
cargo run --release --locked -p kagari-lua-benchmark -- --source-forms --interpreter-only --profile=direct
cargo run --release --locked -p kagari-lua-benchmark -- --source-forms --interpreter-only --profile=helper
cargo run --release --locked -p kagari-lua-benchmark -- --source-forms --interpreter-only --profile=interface
cargo run --release --locked -p kagari-lua-benchmark -- --source-forms --interpreter-only --profile=shared_generic
cargo run --release --locked -p kagari-lua-benchmark --features diagnostics -- --diagnostics
cargo run --release --locked -p kagari-lua-benchmark --features diagnostics -- --source-forms --profile=helper --diagnostics
cargo run --release --locked -p kagari-lua-benchmark --features diagnostics -- --source-forms --profile=interface --diagnostics
cargo run --release --locked -p kagari-lua-benchmark --features diagnostics -- --source-forms --profile=shared_generic --diagnostics
```

Actual counting runs invoked one saved ordinary executable serially, using the same
arguments as the commands above; diagnostic runs used the separately built diagnostics
image. Profile mode supplies ten-second execution-only windows and counts afterward;
no sampler was attached. Diagnostic timings and hook/observer timings are excluded.
For assembly, run llvm-objdump --syms on the ordinary release runtime/type rlibs,
select ExecutionCursor::execute_slice<Unbounded> and the signed 32-bit Add/Rem/Lt
payload monomorphizations, then disassemble those symbols with relocations and Intel
syntax. Keep the ordinary object identity distinct from diagnostic artifacts.

All timing/counting/diagnostic results passed their existing independent result
assertions. Only documentation is changed; documentation link/content and diff
checks apply, not workspace builds/tests or new correctness acceptance. No production
performance improvement or full CI acceptance is claimed.

## Interpreter call lifecycle, 2026-10-17

IP01-IP07 completed local implementation/decision acceptance with runtime f070a092.
Baseline runtime is 60bfaacb, rebuilt with the same simplified benchmark harness
from b1d20e87. Earlier Windows runs and earlier macOS candidates are separate
historical evidence; they are not pooled into this result. Required window-slot
reuse and prepared calls are retained. Conditional session segmentation, typed/fused
instructions and additional library shortcuts are deferred for the reasons below.
Complete workspace/feature/backend/platform CI and interpreter/Lua parity remain
outstanding. The [roadmap](implementation-roadmap.md#interpreter-performance-follow-up)
owns further work; [architecture](architecture.md#runtime-model) owns current contracts.

Environment: Apple M1 Max, 32 GiB, 10 logical CPUs, arm64 macOS 26.6.2;
rustc 1.98.1 (48a229cea, LLVM 22.1.8), Cargo 1.98.1, workspace release profile
(opt-level 3), default target/build parallelism. Benchmark features are SDK
source/native and vendored Lua 5.4.9; native execution is excluded. Private-window
controls use the runtime's ordinary release test harness. Builds reuse Cargo cache;
workers run sequentially on one thread in fresh processes. No compilation, tests,
allocation instrumentation or sampling overlaps ordinary timing.

Each suite uses seven fixed process pairs, alternating B/C and C/B. Workload/engine
order reverses every two pairs. Every worker prepares once, then runs three warmups
and eleven execution samples per row, checking results outside timers. The sole
gate statistic is median(C_i/B_i), where each input is a process median after batch
normalization. Ranges below are min/max paired ratios, not confidence intervals.
Setup and Lua timings are diagnostics, outside regression gating. Workload, binary,
lockfile and build identities are checked; there are no per-source-file manifests,
reference calibration, report extensions or second acceptance estimator.

All **61/61** gates pass: 19 execution rows (16 matched language workloads plus
entry, host-callback and unmatched-native controls), 24 owned-root lifecycle rows
and 18 private-window rows. Calls, Fibonacci, interface and shared-generic targets
require <=0.90; every other row requires <=1.05. The four reports were collected at
UTC 20261017T072149Z (owned roots), 072334Z (forms), 072510Z (private windows) and
072624Z (original). They remain the final evaluation because the later conditional
reviews and documentation handoff change no production code. No rerun was used to
replace an unfavorable result from the same candidate.

Medians below are microseconds; the paired ratio is not the ratio of these two
aggregate medians. Lua ratios use candidate process medians for diagnostic context.

| Matched workload | IP01 us | Final us | Paired ratio | Pair range | Final / Lua |
| --- | ---: | ---: | ---: | --- | ---: |
| arithmetic | 1793.291 | 1731.458 | 0.972187 | 0.947320-0.980760 | 4.44 |
| arrays | 2611.166 | 2043.375 | 0.777376 | 0.772635-0.798497 | 28.70 |
| branches | 2212.666 | 2174.709 | 0.977975 | 0.973450-0.983599 | 2.66 |
| calls | 5119.458 | 3938.125 | 0.770502 | 0.762498-0.782246 | 17.28 |
| fibonacci | 10408.667 | 8067.459 | 0.774058 | 0.765708-0.781639 | 22.62 |
| maps | 3683.958 | 3020.375 | 0.826254 | 0.770090-0.851394 | 42.17 |
| byte_state | 3792.667 | 3210.500 | 0.846110 | 0.831384-0.858971 | 27.39 |
| capture_cell | 6214.166 | 5231.916 | 0.838625 | 0.827451-0.851557 | 35.96 |
| concrete_generic | 2579.916 | 1930.500 | 0.746617 | 0.736781-0.763291 | 18.42 |
| direct | 246.166 | 241.333 | 0.984530 | 0.965304-1.024987 | 3.15 |
| field | 724.208 | 698.458 | 0.966744 | 0.930720-0.989838 | 7.60 |
| helper | 2521.667 | 1940.708 | 0.770671 | 0.764262-0.782624 | 13.49 |
| interface | 4503.750 | 3452.209 | 0.767535 | 0.763770-0.791600 | 24.94 |
| shared_generic | 6434.917 | 4818.042 | 0.750595 | 0.732977-0.758593 | 43.68 |
| string_calls | 3151.958 | 2500.083 | 0.796388 | 0.775182-0.809549 | 19.52 |
| string_constants | 693.084 | 649.500 | 0.938492 | 0.910989-0.960564 | 9.59 |

The 16 matched workloads still take **2.66-43.68 times Lua time**. This work improves
call transitions; it does not meet parity. Additional control ratios are entry 0.876029, host_callback 0.629000, native 0.626827.
The largest accepted ratio in owned roots/private windows is 1.026663/1.034768.
The 256-forward-cancel collection ratio is 0.515312 (range 0.460761-0.559034),
with admission/retirement 0.809541/0.982578.

The earlier b1d20e87 comparison passed 60/61 and observed 1.068697 on that collection
row, with pair range 0.89118-1.28109. Identical temporary baseline/current GC probes
found equal graph work in 112 corresponding records: no value/metadata roots,
active windows, linked calls or live/reclaimed objects, and one 35-member program.
They also exposed 1/32/256 expired weak lease registrations in one member table,
matching the preceding session population. This was a shared bookkeeping cost;
it does not prove the precise cause of the isolated 6.9% observation.

The retained change counts live registrations with lazy per-kind Arc ownership
tokens. Clones share a registration, and only last drop releases it; whole-program
registrations belong to the program root, with local/member counts composed on
read. Collection no longer prunes expired registration lists. Complete member
validation, foreign/stale identity checks, generation-pinned dependencies and
cross-thread final drop are preserved. No custom atomic counter, finalizer queue,
unsafe storage or workload recognition is added. The new comparison above is a
changed implementation, not reclassification or extension of the earlier failure.

Allocation instrumentation runs separately. Seven original and 36 forms/protocol
warm records have no increased request count/bytes. All eight owned-root cases keep
identical warmed requests/bytes; their live/empty/reused increments are below IP01
(ratios 0.99618-0.99730), reuse plateaus are bounded and teardowns return to zero.
Eight artifacts over three setup cycles pass every +5% gate: prepared retained
1.00123-1.00208, additional loaded retained 1.00113-1.00138, preparation requested
0.99752-1.00335, additional load requested 0.81564-0.82255. Warmed teardowns are zero;
cold shared preparation is accounted separately. Unchanged IP01 setup observations
are reused; execution/root observations were collected for the new implementation.
The named registration wrapper preserves the measured single-Arc layout/allocation.

Ordinary original-suite setup ratios are source-to-artifact 1.0001-1.0042,
artifact preparation 0.9997-1.0063, runtime initialization 0.7264-0.9499 and linking
0.7414-0.8345. Forms-module ratios are 1.0015/1.0044/0.9066/0.7810 respectively.
These prepare-once diagnostics can mix first-workload and reused process state;
they establish no cold-start guarantee. Prepared instructions remain 24 bytes and
Value remains 16 bytes. Whole-image Mach-O __TEXT is 17,874,944 bytes at IP01 and
17,891,328 bytes at f070a092 (+0.092%); this is not isolated handler footprint.

The projection/publication review retains one shared operand decoder and window
allocator. Scalar operands require a temporary Value while managed operands can
be borrowed; a closure keeps both within the admitted borrow. The existing
with_value/with_operand inline boundary avoids materializing that projection
across calls. Windows::insert consumes publication after reserve; earlier MSVC
assembly showed an outlined 176-byte temporary. Existing hints remain localized
to these boundaries, with no struct-only decoder or handler-specific hint added.
Rust 1.90.0 [Option](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/option.rs)
and [Vec](https://github.com/rust-lang/rust/blob/1.90.0/library/alloc/src/vec/mod.rs)
illustrate borrowing/consuming ownership, but their ordinary inline hints are not
proof of Kagari's stronger hint requirements. ARM64 field assembly confirms the
projected path has no calls to either decoder layer; this is platform-specific.

### Conditional decisions and remaining attribution

Session segmentation is deferred. Four existing 256-root controls were sampled
sequentially for five seconds at one-millisecond intervals inside ten-second warmed
lifecycle loops, using temporary non-inlined park/retire wrappers. Results were
checked and sources restored. The denominator is retirement samples; movement is
a subset of release, and nested inclusive samples are not added twice.

| Retirement | Samples | Storage release | Release memmove | Abandoned-owner scan |
| --- | ---: | ---: | ---: | ---: |
| Forward complete | 2,137 | 20.82% | 8.33% | 28.64% |
| Forward cancel | 2,107 | 23.78% | 8.88% | 32.99% |
| Random complete | 1,876 | 14.02% | 5.38% | 31.56% |
| Random cancel | 1,822 | 15.20% | 5.60% | 36.94% |

Forward/random cycles move 2,350,080/1,237,464 bytes, with 18,432 initialized bytes
and 256 windows. The entire random-completion release share is below the proposed
15% retirement gain; segmentation cannot remove all release duties. Sampling and
compiler effects prevent a hard upper-bound claim, but the evidence does not justify
per-session banks, retained capacities and GC/reentry migration under the +5% memory
gate. The separate owner scan visits 131,328 slots during 256 terminal retirements
and the final drain (source-derived count). No owner-notification queue is added.
[Lua 5.4.9 state stacks](https://www.lua.org/source/5.4/lstate.h.html) and
[JVM SE 25 private stacks/shared heap](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-2.html#jvms-2.5.2)
are useful ownership references; Kagari sessions additionally require suspension,
host reentry, explicit roots and pinned reload. They are not Java threads.

Typed/fused additions are deferred. Existing ordinary-image `--profile=arithmetic`
and `--profile=branches` runs use three warmups and a ten-second execution window;
five-second/one-millisecond sampling precedes independent logical counting.
Numeric kernels account for 273/3,602 samples (7.58%) and 341/3,653 (9.33%);
the scalar loop directly accounts for 81.45%/81.00%. Logical counts are
550,015/600,022. The loop includes fetch, operand access, publication and polling;
the profile does not isolate indirect dispatch or predict a typed-opcode gain.
The five candidate i32 Add/Mul/Rem/Eq/Lt variants would add dispatch selection
beside already type-selected shared kernels. A uniform representation review is
preferred over that narrow addition; no prototype or speed claim is retained.
Fusion has no accepted interior-PC/resumption/root model and remains deferred.

The [Rust MIR guide](https://rustc-dev-guide.rust-lang.org/mir/index.html) informs
explicit operand/control-flow ownership. JVM SE 25
[iadd](https://docs.oracle.com/javase/specs/jvms/se25/html/jvms-6.html#jvms-6.5.iadd)
wraps instead of trapping; [Rust overflow behavior](https://doc.rust-lang.org/reference/expressions/operator-expr.html#overflow)
depends on compilation policy. Both differ from Kagari's checked numeric contract.
These sources, read on 2026-10-17, support design comparison, not copying host
operators or an unmeasured speedup.

Existing StringByteLength, VecIndex and VecSet/VecSetFluent bodies remain installed
by exact identity/signature and share their native/SDK semantic owners. No duplicate
stdlib body remains. Vec push is deferred because heap growth invalidates the
closed cursor's entry collection snapshot. Map lookup is deferred because selected
hash/equality may call script and the ordinary Option result allocates. The existing
native transition owns these effects; no name-based shortcut or second collection
engine is added. Lua 5.4.9's [VM](https://www.lua.org/source/5.4/lvm.c.html) saves state
around reentry and publishes live stack limits before relevant GC checks. Kagari
also preserves scoped host borrowing, checked handles, pinned calls and cancellation.

### Local validation and reproduction

The implementation passes eleven selected retention/generation, generic reload,
async lifecycle and source-free tests, plus post-wrapper clone/count checks.
Structure (1,284 Rust files, zero violations), formatting, workspace all-target
Clippy and diff checks pass. Earlier applicable window reuse, transfer, trap/cleanup,
scoped host/reentry and allocation checks remain evidence for unchanged code.
Final composition adds four passing tests: two deterministic frame isolation/depth
cases, nested host breakpoint/trap reentry, and the public owned native-wait contract.
The existing runtime-storage diagnostic also passes all sixteen zero-net teardowns.
Its 512-object live/empty/reused increments remain below the recorded RS values:

| Population | Live bytes | Empty bytes | Reused bytes |
| --- | ---: | ---: | ---: |
| Point | 57,036 | 39,460 | 65,644 |
| Pair<i32> | 57,812 | 39,500 | 66,004 |
| Narrow interface | 127,584 | 100,704 | 148,064 |
| Wide interface | 128,808 | 100,704 | 149,288 |
| Generic interface | 128,960 | 101,120 | 149,472 |
| One copied interface | 17,544 | 6,848 | 17,608 |
| Cyclic nodes | 413,380 | 71,828 | 429,764 |
| Numeric buffer | 9,176 | 5,896 | 9,208 |

Loaded setup is 5,196,147 requested bytes (+0.193% against the recorded RS setup).
The three 50,000-iteration field loops retain 98 requests/6,928 bytes/zero net bytes.
These are allocation observations, not fresh RS timing claims. They preserve the
RS savings; no OM heap-layout implementation has been introduced. Exhaustive CI is
not run locally and is not claimed passed.

The final selected commands on that historical checkout were:

```text
cargo test --locked -p kagari-vm --lib -- tests::execution::frames::deterministic_frames_
cargo test --locked -p kagari-vm --lib -- tests::reentry_debug::nested_breakpoints_
cargo test --locked -p kagari --test async_execution -- sdk_owned_native_wait_contract
cargo run --locked --release -p kagari-lua-benchmark --example runtime_storage --features diagnostics
```

The [benchmark guide](../benchmarks/README.md)
owns the simplified procedure. To reproduce this historical comparison, build the
same historical harness (including window controls) on the baseline runtime.
Save each suite's executable and companion report, then compare the candidate
on the same machine. Do not use
an old report format or freeze the candidate as its own baseline. For example:

```text
uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline <baseline>
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --freeze-baseline <baseline>
uv run python scripts/benchmark_lua.py --execution-controls --freeze-baseline <baseline>
uv run python scripts/benchmark_lua.py --window-controls --freeze-baseline <window-baseline>
uv run python scripts/benchmark_lua.py --interpreter-only --baseline-executable <baseline>
uv run python scripts/check_benchmark.py <original-results.json> --target calls=0.90 --target fibonacci=0.90
uv run python scripts/benchmark_lua.py --source-forms --interpreter-only --baseline-executable <baseline>
uv run python scripts/check_benchmark.py <forms-results.json> --target forms_interface=0.90 --target forms_shared_generic=0.90
uv run python scripts/benchmark_lua.py --execution-controls --baseline-executable <baseline>
uv run python scripts/check_benchmark.py <controls-results.json>
uv run python scripts/benchmark_lua.py --window-controls --baseline-executable <window-baseline>
uv run python scripts/check_benchmark.py <windows-results.json>
```

Freeze commands run on the baseline checkout; comparison commands run on the
candidate. Keep saved binaries unchanged throughout a comparison. For scalar
attribution, use the ordinary benchmark's `--profile=<workload>` and attach the
sampler only after PROFILE_READY. Allocation and temporary ownership probes are
separate diagnostics; their timing is not throughput evidence. Git history owns
the completed phase ledger and rejected implementation history.

## Runtime storage, 2026-10-16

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

Historical commands for the frozen storage harness:

```text
cargo run -p kagari-lua-benchmark --example runtime_storage --release
cargo run -p kagari-lua-benchmark --example runtime_storage --release --features diagnostics
```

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

These totals include retained directory/store capacity and descriptions, not only
live field bytes. Current loaded setup is 5,186,139 requested bytes for this complete compiled
workload plus standard declarations; it is not a universal empty-runtime estimate.
Point/Pair live increments fall approximately 73-74%; interface populations fall
85-91%. The directory entry is 24 bytes instead of 168 on this target. Value stays
16 bytes and external identities stay 12 bytes. Each Point has eight field bytes;
its total cost also includes the directory, arena record and amortized descriptions.

The initial per-object byte buffers added an allocation after constructor staging.
A packed arena removes that boundary while preserving exact field widths. Relative
to 7a8c85f4, constructing 512 Points now requests 1,712 allocations instead of 2,214;
Pair construction requests 1,740 instead of 2,754 (canonical description keys also
avoid argument-vector copies). Repeated field loops retain the baseline 98 requests,
6,928 requested bytes and zero net bytes per invocation, including entry/exit.
Empty/sparse capacity and teardown are checked independently of those loop costs.

Owner elision is deferred. Removing four owner bytes from each Node's one managed
struct field would save 2,048 bytes, about 0.49% of the reference-heavy live increment.
Native edge-vector elements are outside that proposed encoding change. Retaining
complete identities avoids an additional owner-capability/reconstruction protocol;
no compressed handle or unsafe speedup is claimed.

Final latency comparison uses seven process pairs, alternating baseline/current
and current/baseline order. Baseline afec4a3b and final 35077323 use the identical
frozen probe; both were built with the toolchain above. Builds reused the ordinary
Cargo cache and were excluded from timing. Each process compiles/prepares the fixed
script once, then runs warmed execution samples; lifecycle setup loads each fresh
runtime outside its construction/GC timers. These are warm-machine measurements,
not cold filesystem/startup guarantees. Earlier exploratory runs are not combined
with the final samples.

The table gives the median of seven process medians, in nanoseconds. Ranges are
minimum/maximum **process medians**, not confidence intervals or individual-sample
bounds. Every gate also passes using the median of seven paired current/baseline
ratios. Frozen limits are at least 10% lower time for each field loop, at most 5%
regression for scalar/traversal/numeric execution, and at most 10% for each
construction/GC workload. All 26 aggregate latency gates pass.

| Workload / phase | Baseline ns | Current ns | Change | Baseline process range | Current process range |
| --- | ---: | ---: | ---: | ---: | ---: |
| Scalar loop: execute | 1,582,417 | 1,633,750 | +3.2% | 1,566,000–1,603,750 | 1,601,750–1,661,125 |
| Field read: execute | 4,565,250 | 3,170,917 | -30.5% | 4,480,167–4,580,958 | 3,117,542–3,298,125 |
| Field write: execute | 3,759,084 | 3,173,625 | -15.6% | 3,728,417–3,798,666 | 3,134,708–3,337,333 |
| i32 field RMW: execute | 9,595,584 | 6,070,625 | -36.7% | 9,573,416–9,642,417 | 6,066,000–6,143,666 |
| f64 field RMW: execute | 9,381,709 | 6,085,041 | -35.1% | 9,331,667–9,455,375 | 6,015,708–6,192,542 |
| Point traversal: execute | 216,083 | 184,167 | -14.8% | 214,583–222,625 | 183,209–188,250 |
| Pair traversal: execute | 219,208 | 187,542 | -14.4% | 217,958–225,583 | 186,000–191,208 |
| Numeric-buffer traversal: execute | 242,833 | 249,625 | +2.8% | 241,750–261,375 | 246,750–251,708 |
| Point: construct | 523,792 | 559,250 | +6.8% | 509,500–534,416 | 547,292–581,333 |
| Point: live GC | 106,417 | 103,250 | -3.0% | 101,417–107,458 | 99,250–106,291 |
| Point: release GC | 20,667 | 21,833 | +5.6% | 19,542–21,125 | 20,542–22,708 |
| Cyclic nodes: construct | 1,542,125 | 1,638,708 | +6.3% | 1,518,250–1,583,542 | 1,610,666–1,665,541 |
| Cyclic nodes: live GC | 219,375 | 219,625 | +0.1% | 210,667–224,875 | 217,667–225,834 |
| Cyclic nodes: release GC | 69,917 | 76,500 | +9.4% | 69,000–73,166 | 75,375–77,667 |
| Narrow interfaces: construct | 1,833,000 | 1,155,042 | -37.0% | 1,796,458–1,865,458 | 1,124,083–1,182,583 |
| Narrow interfaces: live GC | 454,042 | 302,333 | -33.4% | 441,334–464,458 | 298,250–309,167 |
| Narrow interfaces: release GC | 76,667 | 41,875 | -45.4% | 73,000–77,167 | 39,583–43,833 |
| Wide interfaces: construct | 2,686,209 | 1,158,458 | -56.9% | 2,623,834–2,832,291 | 1,136,458–1,181,750 |
| Wide interfaces: live GC | 466,083 | 305,666 | -34.4% | 445,167–488,000 | 295,959–314,916 |
| Wide interfaces: release GC | 108,458 | 42,500 | -60.8% | 104,583–117,583 | 39,583–44,292 |
| Generic interfaces: construct | 3,504,375 | 2,462,291 | -29.7% | 3,455,334–3,606,875 | 2,434,667–2,564,625 |
| Generic interfaces: live GC | 586,500 | 307,958 | -47.5% | 564,292–601,208 | 300,041–313,209 |
| Generic interfaces: release GC | 161,667 | 42,417 | -73.8% | 157,458–162,416 | 41,125–45,209 |
| Numeric buffer: construct | 322,625 | 318,292 | -1.3% | 317,333–339,791 | 310,583–327,084 |
| Numeric buffer: live GC | 6,375 | 5,959 | -6.5% | 5,708–6,833 | 5,625–6,792 |
| Numeric buffer: release GC | 3,958 | 3,875 | -2.1% | 3,584–4,042 | 3,667–4,833 |

Current field read/write/i32 RMW/f64 RMW cost is respectively 63.4, 63.5, 121.4
and 121.7 ns per loop iteration (about 15.8, 15.8, 8.24 and 8.22 million iterations/s).
An RMW iteration includes both field access and arithmetic; these are complete
benchmark iterations, not isolated instruction latency. Node release (+9.4%) is
close to the 10% gate. Numeric release is particularly noisy: its aggregate ratio
is -2.1%, while the paired-ratio median is +4.6%. Individual runs can exceed a
threshold; this result establishes the fixed aggregate local gate, not a guarantee
for every run or machine. Scalar (+3.2%) and numeric execution (+2.8%) are regression
controls, not evidence of faster general arithmetic.

Compilation/preparation/linking median times are 3.352 s / 1.744 s / 9.024 ms
baseline and 3.372 s / 1.749 s / 9.052 ms current, excluded from execution results.
The representation changes preserve all memory gates: Point/Pair live and empty
increments fall more than 50%; each interface population falls more than 40%;
node live storage does not grow; numeric retained storage stays within +5%; sparse
release/reuse and all sixteen teardowns remain bounded. Warm field-loop requests
do not grow. Nonempty sweep allocates one bounded list of changed payload kinds
(at most twelve), replacing transfer/disposal of empty typed stores; that temporary
allocation is included in lifecycle accounting and retains no bytes.

Focused local correctness covers GC ownership/generation reuse/relocation, every
scalar field domain and float bits, rejected initializer accounting, managed-field
nominal provenance, overflow side effects, pinned generic reload, source-free
nominal/reference rejection, scoped Rust loans, interface sharing/dispatch/retirement,
native extraction and trace/destructor panic cleanup. Final changed-owner reruns
pass 21 runtime and three native cleanup cases; earlier selected VM/host/source-free
results remain evidence for unchanged paths. Structure, formatting, workspace
all-target Clippy and diff checks pass. The exhaustive workspace and feature/backend/
platform test matrix remains CI-only and was not run locally. The
[architecture](architecture.md#runtime-model) and [runtime contract](spec/runtime.md)
own lasting storage behavior; the completed RS01-RS06 ledger remains in Git history.

## Focused preparation recheck, 2026-10-11

After the user reported lower CPU load, nine selected scenarios ran twice: 18
successful executions, with no workspace sweep. Code is 294dce32 plus the working
TP01-TP03 implementation. The machine/toolchain are Windows x86_64 MSVC,
i9-12900K (16 cores / 24 logical CPUs), 63.7 GiB RAM, rustc 1.99.0 (b940084d7,
LLVM 23.1.1) and Cargo 1.99.0. Default `source,native` features, workspace test
profile (opt-level=1, debug info), target directory and build/test concurrency
were retained. Each group ran in a fresh process; groups/probes ran sequentially.

The selected incremental build took 23.28 s (Cargo reported 23.15 s), rebuilding
affected libraries and test binaries against existing artifacts. This is separate
from the following harness times and is not a cold-build measurement.

| Selected group (3 tests each) | Run 1 | Run 2 | Peak working set across runs |
| --- | ---: | ---: | ---: |
| Default methods | 23.09 s | 22.97 s | 410.9-412.5 MiB |
| Syntax examples | 17.14 s | 17.13 s | 413.8-414.3 MiB |
| Language contracts | 23.08 s | 23.53 s | 402.0-403.2 MiB |

Selections, passed together as libtest filters with `--exact`:

- `default_methods`: `default_body_calls_the_implementation_override_through_static_and_dynamic_dispatch`,
  `explicit_override_takes_precedence_over_the_default_body`,
  `generic_implementations_and_default_local_binders_are_specialized`.
- `syntax_examples`: `array_operations`, `collection_pipelines`, `callables`.
- Embed library: `runtime::language_contract::evaluation::scalar`,
  `runtime::language_contract::evaluation::host_reject`,
  `runtime::language_contract::types_and_dispatch::publication_pins_old_dependencies_and_rejects_stale_candidate`.

For example, build the three targets with `cargo test -p kagari --lib
--test default_methods --test syntax_examples --no-run`. Reproduce the syntax
selection with `cargo test -p kagari --test syntax_examples -- array_operations
collection_pipelines callables --exact`. The other targets accept their listed
filters in the same way. Report Cargo compilation separately from harness time.

Windows GetSystemTimes/GetProcessTimes indicated approximately 14.7-17.8% of
total logical CPU capacity was still used outside each test process. Thus this
is a reduced-load sample, not a dedicated idle-machine benchmark. Two similar
runs establish useful current timings, not statistical confidence or a whole-suite
speedup. The earlier interrupted 866.93 s aggregate is not a comparison baseline.

A retained pre-change probe linked against 294dce32 and a freshly linked current
probe were also run sequentially in this session. Both use `fn main() -> i32 { 42 }`,
three fresh engines followed by three compilations in one retained engine. Each
case compiles, encodes/decodes, prepares, creates a runtime, loads and executes,
with default options. The current probe additionally creates three fresh sessions
from the retained engine. The drivers use rustc's default optimization while
linking the workspace test-profile libraries. Values below are medians of the
three fresh-engine cases, except the explicitly separate session row.

| Stage | Before | Current |
| --- | ---: | ---: |
| Construct full engine | 692.255 ms | 720.409 ms |
| Compile source to artifact | 4.470 s | 4.580 s |
| Prepare decoded program | 2.726 s | 2.822 s |
| Create runtime | 222.275 ms | 0.016 ms |
| Load prepared program | 9.370 ms | 9.576 ms |
| Execute | 0.020 ms | 0.020 ms |
| New source session from prepared engine (current-only, 3 samples) | N/A | 0.852 ms |

The runtime-creation reduction is consistent with reusing validated installation.
Full engine construction still performs preparation; creating a session amortizes
that work but does not clone callback captures. Compilation and program preparation
remain the main costs. Later current samples varied to 5.775 s for compilation and
3.431 s for preparation; these sequential, background-loaded probes do not isolate
small regressions or prove those stages improved. The first full engine in each
process also pays cold standard registration initialization (1.94 s before,
1.74 s current), which is amortized by subsequent samples.

Probe executable SHA-256: baseline
`810e2c58711dfa8992c0c760b5236c552ef932a7fd49052c694fd03029b44da9`;
current `7cdf8065a27727152b0cbcfc958de10fcb740943d90067389fb6f758424cb536`.
Raw logs/binaries remain disposable local measurements. Current probe peak memory
cannot be compared directly with the baseline because it runs additional sessions.
Matched suite timing and retained-identity growth remain open in the
[test preparation plan](test-preparation-plan.md); these samples do not establish
a memory reduction.

## Workspace test-cost audit, 2026-10-11

The user explicitly requested one complete workspace audit after the targeted
sample below. This is a one-off diagnostic, not a change to the CI-only policy
for routine full-suite validation. No tests, assertions, production code or Cargo
profiles were changed, and no failed/final sweep was repeated.

Command: `cargo test --workspace --no-fail-fast --timings --color never`.
Source baseline: `35de1818`; working changes were documentation and CI policy.
Environment matches the sample below: Windows x86_64 MSVC, i9-12900K (16 cores /
24 logical CPUs), 63.7 GiB RAM, rustc 1.99.0 (b940084d7, LLVM 23.1.1), Cargo 1.99.0.
Workspace test profile uses opt-level=1 and debug info, default target directory,
default build/test parallelism and existing incremental artifacts. This workspace
selection rebuilt several targets; it is neither a cold build nor an unchanged
warm rerun. No other agent build/test/probe ran concurrently. The earlier sample
used serial tests; its wall times must not be mixed into this ranking.

| Measurement | Result |
| --- | --- |
| Complete command wall time | 2,210.66 s (36 min 50.66 s) |
| Start through Cargo's build-finished message | 179.50 s (2 min 59.50 s) |
| Remaining wall time | 2,031.17 s (33 min 51.17 s) |
| Sum of harness-reported test execution times | 2,009.15 s |
| Executed scope | 18 workspace members, 97 test executables and 16 doctest groups |
| Results | 1,952 passed, 0 failed, 2 ignored; Cargo exit 0 |

The gap between remaining wall time and harness totals includes process startup
and rustdoc preparation outside reported execution intervals. Cargo executes test
targets sequentially while each harness uses its default parallelism. Timings
come from one run; they identify expensive targets, not statistically established
performance changes. This covers the default workspace selection, not all feature
combinations, ignored manual measurements or the full CI matrix.

The audit covered all 113 targets; the slowest targets and package totals are
recorded below. Target wall intervals were measured from each Cargo announcement
to the next announcement (or command exit); doctest preparation can make them
much larger than harness time. Raw measurements are not part of the repository.

| Slowest targets | Harness time | Passed |
| --- | --- | --- |
| kagari-embed / lib: language_contract_routes_preserve_values_diagnostics_and_effects | 366.66 s | 1 |
| kagari-hir / lib | 204.36 s | 429, plus 1 ignored |
| kagari-embed / syntax_examples | 171.92 s | 9 |
| kagari-vm / native_boundary | 168.71 s | 160 |
| kagari-vm / lib | 94.47 s | 118 |
| kagari-compiler / lib | 86.83 s | 174 |
| kagari-embed / native_provider_reset | 56.30 s | 18 |
| kagari-stdlib / documentation | 41.24 s | 1 |
| kagari-embed / offline_nominal | 40.93 s | 12 |
| kagari-embed / source_modules | 38.62 s | 30 |
| kagari-lua-benchmark / binary unit tests | 37.53 s | 1 |
| kagari-embed / default_methods | 35.82 s | 32 |
| kagari-embed / standard_traits | 35.76 s | 20 |
| kagari-vm / prepared_execution | 33.45 s | 7 |
| kagari-embed / instantiation | 31.21 s | 25 |

The first six targets account for 54.4% of summed harness time. By package,
kagari-embed accounts for 1,270.15 s (63.2%), kagari-vm 320.15 s (15.9%),
kagari-hir 206.62 s (10.3%) and kagari-compiler 92.56 s (4.6%). In contrast,
runtime's 156 library tests take 1.04 s, syntax's 81 library tests 0.02 s and
bytecode's 32 library tests 0.12 s. Test counts alone do not explain elapsed time.

### Concrete follow-up candidates

1. [SDK language contract](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-embed/src/runtime/language_contract.rs):
   one test contains a large serial collection of scenarios (146 Case::new source
   sites, not a claimed executed-case count). Successful scenarios traverse Source,
   Artifact, Jit and ArtifactJit routes. It already shares compilation/prepared
   inputs across routes; do not propose removing that duplication as if it still
   existed. Review distinct route coverage, prepared declaration reuse and
   individually filterable cases while retaining fresh mutable runtime state.
2. [Syntax examples](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-embed/tests/syntax_examples.rs): 45 examples
   inside one test each create an engine and compile a program, then execute
   direct/serialized artifacts. Default test parallelism cannot parallelize this
   inner loop. Preserve example validity and artifact coverage while reviewing
   repeated immutable setup and selective execution.
3. [Old ABI rejection](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-compiler/src/tests/bytecode/artifacts.rs):
   rejects_previous_runtime_abis_even_when_loader_requests_them loops over 28 old
   versions and recompiles the same `fn main() -> i32 { 1 }` in each iteration.
   The full-run log reports this individual case exceeding 60 s. Prepare the
   invariant program once when fixing this path; independently preserve each
   metadata mutation/rejection assertion. No exact standalone case time was
   measured during this parallel run.
4. [Provider cancellation](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-embed/tests/native_provider_reset/main.rs):
   cancellation_boundaries_unwind_nested_provider_callbacks constructs an engine
   and runtime for each cancellation point, stopping after normal completion or
   the 200-point bound. The program is already prepared outside the loop. Audit
   engine/declaration reuse independently of necessary per-attempt runtime state.
5. [Stdlib documentation](../crates/kagari-stdlib/src/tests/documentation.rs): one test
   deduplicates documentation examples and analyzes them sequentially. Review
   reuse of checked provider inputs without dropping documentation coverage.

The HIR and VM aggregate targets also require targeted attribution before changing
their tests. Libtest reported some cases running over 60 s, including HIR completion
and generic-recovery matrices, import graph cancellation, VM native cancellation
and retained selected calls. These are wall-time warnings under concurrent tests,
not a precise per-case CPU ranking. Do not remove boundary coverage merely because
its name appears in a slow target. The benchmark crate's 37.53 s is an ordinary
test over empty/single-element workload inputs, not a `cargo bench` run.

Cargo build timings separately identify the HIR library test build at 178.80 s,
compiler library tests at 127.50 s, bytecode library tests at 126.72 s, VM library
tests at 101.40 s and runtime library tests at 78.49 s. These build units overlap
and their times cannot be summed into wall time. Bytecode's expensive test build
and 0.12 s execution particularly illustrate why build/execution need separation.

Measurement method: timestamp Cargo's merged output for the command above,
separate the build-finished boundary, and record each harness summary. Cargo's
--timings flag generates build timing data on the machine running the command.
The temporary wrapper only captured output and timestamps, preserving default
parallelism. Its source and raw logs are not distributed; the tables preserve
the observed results, not a portable raw-data archive. No complete individual-test
timing is claimed. Use targeted follow-up measurements for proposed changes;
routine full sweeps remain with CI.

## Targeted test-cost audit, 2026-10-11

This is a diagnostic sample, not a workspace timing or a global ranking. No full
suite was run. Baseline: `35de1818`, with documentation/CI-policy edits only.
Machine: Windows x86_64 MSVC, Intel Core i9-12900K (16 cores / 24 logical CPUs),
63.7 GiB RAM. Toolchain: rustc 1.99.0 (b940084d7, LLVM 23.1.1). Existing default
target cache; workspace test profile inherits dev opt-level=1 with debug info;
default package features and Cargo build parallelism. No environment overrides
for build jobs, target directory, test threads, Rust flags or profile optimization
were present. No other agent build/test/benchmark ran concurrently with sampling.

Five integration targets were selected from source inspection: example batches,
collection execution matrices and allocation loops. Build them separately from
execution to distinguish Rust build time from work performed inside the tests:

```text
cargo test -p kagari --test syntax_examples --test collection_interfaces --no-run --message-format=json
cargo test -p kagari-vm --test interface_allocations --test library_collections --test native_allocations --no-run --message-format=json
```

The two incremental build commands took 7.78 s and 9.28 s wall time, respectively.
These are warm-cache observations, not cold-build estimates. Each emitted test
executable was then run once, from its crate directory, with `--test-threads=1`.
Suite time includes process startup/exit; individual times are approximate deltas
between completed libtest output lines, with startup included in the first case.
Serial execution attributes costs but does not predict normal parallel test wall
time. Do not sum these results into an estimate for the whole repository.

| Target | Passing cases | Serial execution wall time |
| --- | --- | --- |
| kagari-embed / syntax_examples | 9 | 159.96 s |
| kagari-vm / library_collections | 18 | 43.95 s |
| kagari-embed / collection_interfaces | 5 | 25.13 s |
| kagari-vm / interface_allocations | 3 | 7.46 s |
| kagari-vm / native_allocations | 2 | 3.88 s |

All 37 selected cases passed. Reproduce individual hotspots with package/target
and exact test-name filters; do not turn this diagnostic inventory into a routine
acceptance checklist. Raw logs and the temporary measurement helper are not
distributed; the method and measured results are recorded here.

The largest measured case was
`standalone_language_examples_execute_from_source_and_artifact` at 141.36 s,
approximately 88% of its target's serial time. The
[example loop](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-embed/tests/syntax_examples.rs) runs 45 sources
inside one test, constructing a fresh engine for each and executing both direct
and serialized artifacts. This inner loop stays serial even when libtest runs
different tests concurrently. Other measured examples:

- `list_failures::active_iteration_rejects_list_edits_and_releases_the_guard_on_failure`:
  6.76 s in library_collections.
- `hash_collection_interfaces_use_custom_key_protocols`: 6.73 s.
- `user_containers_implement_the_same_storage_independent_contracts`: 6.04 s.
- `callback_alias_writes_and_nested_edits_are_rejected_without_changing_slots`:
  5.52 s in library_collections.
- `inherited_closed_dispatch_does_not_allocate_parent_wrappers_or_copy_unused_methods`:
  4.16 s in interface_allocations.
- `warmed_scalar_and_contiguous_i32_boundaries_add_no_allocations`: 2.40 s,
  including its 100,000 scalar calls and three 1,000-call bulk cases. Large loop
  counts alone did not identify the largest elapsed-time costs in this sample.

A separate disposable Rust probe linked the exact embed/source rlibs from the
first build, using rustc opt-level=1 and the existing dependency directory. Probe
build/link time was 2.41 s, excluded from the following measurements. Its input
was `fn main() -> i32 { 42 }`; each operation was timed with Instant. Three fresh
engines and then three uniquely named sources on one reused engine were measured
sequentially, without forced GC or JIT. Fresh-engine ranges:

| Operation | Wall-time range across three samples |
| --- | --- |
| KagariEngine::default | 0.700-1.401 s |
| compile_to_artifact | 1.199-1.437 s |
| artifact serialize + decode | 0.029-0.040 s |
| PreparedProgram::from_artifact | 0.402-0.511 s |
| engine.runtime | 0.230-0.259 s |
| runtime.load_program | 0.005-0.007 s |
| runtime.execute | 0.016-0.106 ms |

The temporary probe source and raw samples are not distributed. Its procedure
calls the listed APIs in order, drops the returned execution result,
then drops loaded module/runtime/program and engine with separate timing. This
is a scale diagnostic, not a precise interpreter throughput benchmark. Reusing
the engine removes another engine construction, but compile_to_artifact still
took 1.416-1.473 s on the three reused-engine inputs: engine reuse alone does not
remove the remaining compilation/preparation cost.

Source inspection explains repeated work, but does not yet attribute the time
inside those stages. At the measured revision, structured engine declaration
preparation rendered, prepared and checked installed declarations on each fresh
engine. The authored-only frontend no longer has that path. [Collection interface tests](https://github.com/kagari-lang/kagari/blob/35de18181480b0cd0e0813a3ad81ab3c2f45cde5/crates/kagari-embed/tests/collection_interfaces.rs)
exercise direct, serialized and JIT-enabled routes with GC threshold 1. Similar
helpers exist in default_methods, type_inference and trait_inheritance; these
other targets were not timed and are candidates, not measured hotspots.

The next optimization review should separate ordinary semantic coverage from
the smaller set proving serialization/backend/GC boundaries, investigate repeated
immutable declaration and artifact preparation, and review the 45-case example
batch's isolation requirements. Preserve distinct source-free/backend/ownership
coverage and avoid sharing mutable engines globally or skipping validation merely
to shorten tests. No tests, runtime code, assertions or profiles were changed by
this audit. Complete test acceptance remains with CI.

## Execution architecture evaluation (HP06), 2026-10-10

HP00–HP06 implementation and final local correctness checks are complete. All 16
unchanged matched workloads improve against HP00, but **none reaches Lua parity**:
current interpreter medians are 2.57–51.11 times Lua. This closes the bounded
migration/evaluation, not the performance objective or complete GitHub CI acceptance.
Implemented ownership and execution boundaries are described in
[architecture](architecture.md); future activation belongs to the roadmap.

Runtime-owned executable identities and checked publication now own prepared facts;
active execution regions borrow admitted function/link views and disjoint PC/window
state. Internal calls/returns share one protocol, managed/scalar operations share
prepared execution, and canonical layout admission plus borrowed enum reads replace
the separate VE09 shortcut and snapshot consumers. External entry, real dynamic
boundaries, roots, bounds, generation checks, cancellation and observable failure order
remain. Value stays 16-byte Copy; ordinary Option still allocates traced enum objects.

### Frozen paired throughput

Baseline: HP00/VE09 f97b4095, SHA-256
`a10ea34693c9a113b97cf2f1e2af1906c07a2b175e1bfcd209bb055c01cecc22`.
Candidate: eca16497 (production code 375c727d;
eca16497 changes only an opt-in test and documentation), SHA-256
`5161d2859bb0e693960c7e7fa0b1b6e288f182eafc52ee6f804571494b9d3d33`.
The ordinary candidate binary is identical to the accepted HP04 region-view binary.

Apple M1 Max, 32 GiB, 10 logical CPUs, macOS 26.6.2 arm64; rustc 1.98.1
(48a229cea, LLVM 22.1.8), Cargo 1.98.1, vendored PUC Lua 5.4.8 through mlua.
Workspace release/opt-level=3, default target and Cargo parallelism; SDK source/native
features, only interpretation executed. No allocation counters, observer, debugger
or profiler runs in throughput. Normal GC/allocator and public host entry/return are
included; compilation, verification, loading and setup are excluded. Build cache
was warm; the two excluded build times were 0.094/0.134 seconds.

Both matrices run serial baseline/candidate/candidate/baseline, three warmups and
eleven samples per process/engine/workload (22 pooled). Workload and initial engine
order reverse in the second pair. All 1,672 measured batches pass checksums. Fixture
source/Lua bodies, sizes, expected results and ordinary loops are unchanged from HP00.
No agent-started build/test/profile or Rust edit overlaps timing. CPU placement,
frequency and desktop activity remain uncontrolled. No best samples are selected.

Microseconds per complete workload; C/B is candidate/HP00 elapsed time, so lower is
better. Ranges are sample extrema, not confidence intervals.

| Matched workload | HP00 VM | HP06 VM | C/B | Candidate Lua | VM/Lua | HP06 VM min–max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 2491.125 | 1711.479 | 0.687 | 387.584 | 4.42 | 1669.292–1754.792 |
| arrays | 5021.667 | 1403.771 | 0.280 | 67.292 | 20.86 | 1395.875–1472.250 |
| branches | 2953.709 | 2158.021 | 0.731 | 838.812 | 2.57 | 2096.459–7976.209 |
| calls | 6229.958 | 4980.124 | 0.799 | 222.417 | 22.39 | 4933.250–5085.416 |
| fibonacci | 12528.646 | 10268.604 | 0.820 | 353.416 | 29.06 | 10151.000–10640.209 |
| maps | 5991.374 | 3344.417 | 0.558 | 71.916 | 46.50 | 3227.041–11025.333 |
| byte_state | 6941.542 | 1341.688 | 0.193 | 109.250 | 12.28 | 1331.667–1394.917 |
| capture_cell | 10118.166 | 5943.458 | 0.587 | 138.292 | 42.98 | 5890.750–6086.166 |
| concrete_generic | 3073.312 | 2525.312 | 0.822 | 103.833 | 24.32 | 2497.958–2576.375 |
| direct | 348.708 | 239.792 | 0.688 | 75.312 | 3.18 | 233.833–253.041 |
| field | 3718.396 | 1017.646 | 0.274 | 90.166 | 11.29 | 1009.375–1088.208 |
| helper | 3056.749 | 2456.876 | 0.804 | 139.833 | 17.57 | 2431.625–2607.208 |
| interface | 10379.437 | 4334.583 | 0.418 | 134.480 | 32.23 | 4264.042–4394.583 |
| shared_generic | 21593.500 | 5460.146 | 0.253 | 106.834 | 51.11 | 5417.625–5576.791 |
| string_calls | 12899.812 | 3057.000 | 0.237 | 125.604 | 24.34 | 3018.125–3232.375 |
| string_constants | 7059.167 | 671.375 | 0.095 | 66.396 | 10.11 | 667.834–705.083 |

Branch and Map outliers remain in the table (7,976.209 and 11,025.333 us).
Their two candidate-process medians are 2,339.000/2,120.250 and 3,407.042/3,297.000 us;
HP00's are 2,940.208/2,954.875 and 5,974.875/6,007.375 us. Both process orders support
lower elapsed time and both remain far above Lua. Candidate/baseline Lua controls
range 0.978–1.042 in the original suite and 0.985–1.016 in the ten matched source
forms. No >5% control regression against HP00 is observed; uncertainty near parity
is not relevant because every row is far above 1.0.

Entry and adapters stay outside the 16-workload parity gate. Entry is normalized
per public call; native compares a Rust body with a script helper and is unmatched;
host_callback measures the same Rust body through each engine's host adapter.

| Diagnostic | HP00 VM | HP06 VM | C/B | Candidate Lua | VM/Lua | HP06 VM min–max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| entry | 1.430 | 1.336 | 0.934 | 0.028 | 47.00 | 1.328–1.423 |
| host_callback | 1913.396 | 1429.146 | 0.747 | 249.750 | 5.72 | 1416.625–1530.666 |
| native | 1896.417 | 1428.333 | 0.753 | 141.062 | 10.13 | 1418.125–1456.917 |

### Allocation, preparation and transitions

Separate diagnostic builds count one warmed script execution after three warmups.
The 86 final rows at production 375c727d are reused: eca16497 changes no production
code. Common HP00 rows are compared below. Original workloads each have their own
runtime in both versions; HP00 source forms shared one runtime, while final probes
use freshly linked runtimes per entry. Allocation traffic and protocol counts remain
useful, but GC/live/net deltas across the source forms are not equal-context retained
memory comparisons. Final cold/warm/changing-key probes stay separate from throughput.

| Workload | Rust allocation requests, HP00 -> HP06 | Requested bytes, HP00 -> HP06 | Metadata graph entries, HP00 -> HP06 | Region exits to ordinary dispatch, HP00 -> HP06 |
| --- | ---: | ---: | ---: | ---: |
| arrays | 12059 -> 59 | 180250 -> 20282 | 0 -> 0 | 16003 -> 2002 |
| maps | 30207 -> 2178 | 1313040 -> 1022792 | 0 -> 0 | 12003 -> 8002 |
| interface | 70040 -> 5039 | 3923832 -> 43832 | 5001 -> 1 | 10002 -> 5001 |
| shared_generic | 315599 -> 5050 | 26257537 -> 44785 | 20002 -> 2 | 20002 -> 5001 |
| field | 5009 -> 8 | 40231 -> 223 | 0 -> 0 | 10002 -> 1 |
| byte_state | 36 -> 38 | 2888 -> 3112 | 0 -> 0 | 25002 -> 1 |
| string_constants | 7 -> 7 | 170 -> 170 | 0 -> 0 | 25000 -> 0 |
| string_calls | 7 -> 7 | 166 -> 166 | 0 -> 0 | 45000 -> 5000 |

Shared-generic per-execution method preparation/environment allocation counts fall
5,000/10,000 -> 0/0. Alternating receiver/type probes keep distinct checked identities:
at 5,000 iterations their requests fall 315,726 -> 5,093 and graph entries 20,004 -> 4.
Their warm preparation does not scale with iterations. There is still roughly one
8-byte allocation per interface/shared invocation; zero preparation is not zero
call cost. Byte-state requests increase slightly; it is not an allocation win.

Scalar/direct/helper/concrete-generic/calls/fibonacci still request seven allocations
per complete warmed execution; no per-recursive-call Rust allocation is introduced.
Arrays still create one script object with two collections, Map 2,001 with five,
and both string cases zero objects/collections. Region exits are neither host
crossings nor opcode counts. Metadata counters exclude cheap Program ownership
validation and GC traversal; zero does not imply checks were removed.

### Preparation and retained memory

Preparation is intentionally visible. Across original fixtures, median program-link
time moves from 2.348–2.508 ms to 2.817–3.134 ms (six setup samples per workload/version).
For the source-form module (two samples/version), source-to-artifact is
1,141.288 -> 1,159.579 ms, artifact preparation 263.630 -> 268.355 ms and linking
2.779 -> 3.355 ms. Candidate runtime creation is 111.375 ms; the frozen HP00 forms
binary did not report that phase, so no comparative value is fabricated. This is
an execution improvement with preparation/storage costs, not a startup speed claim.

Release layout measurements: prepared instruction 24 bytes, ExecutionFrame 264,
LinkedFunction 56, ExecutionFunction 128, field/index operand 40/28, native primitive
slot 40, region exit/result 24/32. FunctionLayouts is 40, AppliedLayouts 16 (40 in
debug due to its extra environment check), AggregateLayout 56 and its lazy cell 64.
Linked constant cells are 24 bytes versus the previous 16-byte Option<Value>.
These are shallow type sizes, not total transitive metadata or bytes per instruction;
variable tables, shared Arc slices and lazily prepared descriptors add storage.

Isolated release probes compare identical runtime/input roots without versus with
preparation, with no script execution/VM frames. They cover cold preparation, two
warm repeats, 30 further repeats with GC, compatible reload/old-version retirement
and runtime teardown. Optional indices retain at most 128 keys; the 160-key case
also grows tuple widths from 1 to 160, so it is neither fixed-cost entries nor an
allocation-free steady state. Capacity can grow at eviction and remain after records
retire. Values below are extra **net allocated bytes after GC**, not RSS or peak.

| Prepared owner | Cold: 1 / 4 / 160 keys | After 30 repeats: 160 keys | After retirement: 1 / 4 / 160 keys |
| --- | ---: | ---: | ---: |
| native application | 1512 / 5824 / 1730312 | 1730312 | 0 / 0 / 0 |
| method application | 3408 / 7340 / 2633956 | 2699236 | 1376 / 1760 / 176128 |
| shared environment | 1464 / 4576 / 165896 | 167688 | 0 / 384 / 24576 |
| witness scope | 3200 / 13732 / 467856 | 496272 | 0 / 448 / 56896 |
| struct layout | 3185 / 11080 / 3851472 | 3868112 | 0 / 0 / 0 |
| enum layout | 3616 / 11488 / 3856600 | 3873240 | 0 / 0 / 0 |
| cross-version admission (two producers/key) | 900 / 1388 / 21148 | 26396 | 0 / 0 / 0 |

Setup deltas are zero; closed native preparation adds zero in this fixture. Every
control and prepared runtime returns to zero net allocation on teardown. Retirement
assertions verify old executable records/environments are reclaimed; a replacement
program's valid closed witness and reusable store capacity must not be mistaken for
old-version leaks. Small capacity differences may depend on hash/eviction order.
HP00 has no equivalent isolated owner probe, so these are final design costs, not
an invented HP00 memory speedup or retained-byte delta.

### Remaining architecture costs and bounded follow-up

Five ordinary-binary profiles use `/usr/bin/sample PID 5 1` within a ten-second
warmed execution window: three warmups for original fixtures, six for source forms.
The same candidate hash and workspace release settings apply; no allocation counters,
observer or Lua hook is active in that window. Logical instruction counting runs
separately afterward. All profile-window/counting checksums pass. The table
retains the observations; raw sampling reports are not distributed.

| Workload | Main-thread samples | Kagari / Lua logical instructions per execution | Observed remaining cost |
| --- | ---: | ---: | --- |
| shared_generic | 3657 | 95017 / 60009 | `push_prepared_call` 63.36% inclusive, return 11.18%; SipHash 9.76% and ModuleKey hashing 3.83% leaf |
| maps | 3652 | 63030 / 24012 | native invocation 53.72% inclusive; frame validation 9.53%; identified enum allocation/GC stacks 8.08% |
| fibonacci | 3703 | 240801 / 120400 | prepared call entry 36.94% inclusive, return 10.40%, frame validation 12.18%; value-window allocation 9.13% leaf |
| arrays | 3615 | 72030 / 42012 | native invocation 45.48% inclusive; scalar kernel 15.35% leaf; typed storage and access checks remain |
| string_constants | 3670 | 100012 / 52506 | scalar kernel 47.87% and region kernel 13.27% leaf; no objects or collections |

These are wall-clock stack samples, not exact CPU fractions. Inclusive families count
a sample once per family and include callees; families overlap and must not be added.
Leaf values use the sampler's collapsed-symbol list (entries >=5). Optimized inline
attribution is incomplete. The Map enum-allocation/GC family covers named
Runtime/GcHeap `alloc_enum` and collector stacks, not every representation-related
instruction. None of these percentages is a predicted speedup or an unboxing bound.

For example, the shared identity body merely returns its argument, but 5,000 calls
still select an applied invocation, check current dependencies/arguments, establish
frame slots, return and retire slots. Reused descriptors remove preparation, while
`frame/calls.rs`, `objects/invocation.rs` and frame admission still perform runtime
lookup/validation at those transitions. Fibonacci allocates no script objects and
only seven Rust allocations per complete execution: `ExecutionValues::allocate`
primarily means initializing/reusing window storage, not one heap allocation per
recursive call. Thus shrinking Value or changing GC alone cannot explain these costs.

For Map, each successful `get` still produces an ordinary Option followed by tag and
payload operations. The frozen workload executes 4,002 calls, 2,000 tag tests and
2,000 payload reads, creating 2,001 objects and five collections. Native invocation
also includes argument/result validation, installed storage authority, hashing and
mutation guards. Array indexing now uses prepared operands, but 2,000 growing
`push` operations still use native transitions; growth, type checks and real access
checks remain. Neither finding justifies deleting dynamic checks or calling the
remaining cost entirely allocation.

The next **proposed, unactivated** scope is one finite call-lifecycle migration:
review prepared invocation contracts and active-session frame ownership across
selection, argument admission, slot initialization and return. For the same identity
call, carry checked executable/type facts into a bounded internal transition rather
than rediscovering them through general module/type lookups, while validating real
receiver/version changes and retaining host/reentry boundaries. Avoid another
callsite cache, duplicated fast-call implementation or unchecked public API. Accept
only with changing receiver/type/version, eviction, source-free, GC/trap/cancel/reentry
contracts, measured call-window/lookup counts and paired shared/interface/capture/
fibonacci controls, including setup and retained memory.

After that bounded result, reconsider native collection contracts separately. Any
prepared collection operation must use exact installed binding/effect authority and
one storage implementation, preserving alias/growth guards and result publication;
ordinary Option representation should be changed only with evidence isolating its
material cost. A distinct future kernel/bytecode review can address excess logical
loads/stores/branches and general operand checks. It must retain observable trap
order, logical stepping and cancellation. These are remaining architectural questions,
not silently activated phases or proof that completing HP06 makes the design sufficient
for Lua parity.

### Correctness and reproduction

The measured revision passed its recorded local behavioral, structural and
release lifetime checks. Complete CI/feature/backend acceptance was unverified;
local success does not establish it. The implementation adds no JIT suspension,
collector replacement or general enum unboxing.

Shared generic Add failed MIR lowering with
`MissingBinding("checked callable requirement")` at the measured revision. Save
the following source and use `cargo run -p kagari-cli -- run <file>` to check it
on a selected revision. The shared-identity benchmark does not cover this capability.

```kagari
use core::ops::Add;
trait Forward {
    fn forward<T: Add<T>>(self, a: T, b: T) -> T::Output { a + b }
}
impl Forward for i32 {}
fn main() -> i32 { val receiver: Forward = 0; receiver.forward(1, 2) }
```

The tracked [benchmark driver and instructions](../benchmarks/README.md)
provide current throughput, paired-baseline and diagnostic commands. For a
historical comparison, build both recorded revisions with the same toolchain,
features and fixture inputs; supply the resulting baseline binary explicitly.
Prebuilt binaries, logs and one-off probe sources from the original machine are
not distributed. Exact historical raw samples therefore cannot be recovered from
this document; the tables retain the measured results and their limits.

Reproduction commands for current measurements:

```text
uv run python scripts/bench.py run matched --interpreter-only
uv run python scripts/bench.py run matched --group forms --interpreter-only
uv run python scripts/bench.py profile matched arrays maps fibonacci
uv run python scripts/bench.py profile matched --group forms string_constants
cargo test --release -p kagari-runtime --lib --features execution-diagnostics diagnostics::memory -- --ignored --nocapture --test-threads=1
```

The CLI selects the macOS or Windows sampler. The historical `shared_generic`
profile has no current workload and is omitted here.
Keep allocation counters and profiling separate from ordinary throughput runs.
These are targeted measurement commands, not a full-suite validation requirement.

## Architecture review measurements, 2026-10-03

These historical measurements cover committed baseline
`9581f5ad2a754911d1edb92eb35e957a18d7b5df`. They preserve the evidence behind
[architecture review follow-ups](review.md#architecture-findings),
not current startup, allocation or interface-dispatch costs. Later work changed
interface descriptors, registration sharing and verification reuse; consult the
[current architecture](architecture.md) and newer measurements above before
selecting an optimization. The consolidation's source audit is recorded in the
review; no new measurement was performed and these numbers were not refreshed.

### Environment and method

- Baseline above; Apple M1 Max / MacBookPro18,2, 32 GiB RAM, 10 logical CPUs,
  macOS 26.6.2 (25G83), `aarch64-apple-darwin`.
- Rust 1.98.1 (`48a229cea`, LLVM 22.1.8), Cargo 1.98.1; Cranelift 0.132.0 from
  the baseline lockfile. Workspace dev/test O1 profiles with debug information,
  default target directory and Cargo parallelism; default SDK source/native features.
- The isolated worktree initially needed compilation. Timed runs then used warm
  prebuilt executables, serially, with compilation excluded. The desktop was not
  reserved from user/OS activity. One brief standalone frontend harness compilation
  may overlap the first baseline process; it was never executed. New probe runs
  had no competing review build/test jobs.
- Three independent processes per original benchmark/probe. Table centers labeled
  median-of-medians summarize the three within-process medians, not confidence
  intervals. Foundation call means and single edit timings are stated separately.
  Ranges below expose variability rather than silently discarding slow runs.
- `architecture_baseline` uses an atomic counting allocator; the interface probe
  uses a thread-local counting allocator. Both perturb timings. The startup split
  and foundation baseline use ordinary allocation. Never subtract differently
  instrumented/scoped timings as an exact cost decomposition.
- No successful sampling profile was captured during this review. Code inspection
  identifies mechanisms, but does not provide per-function CPU percentages. No
  release-mode, cross-machine or historical-regression claim is made.

### Existing architecture baseline: `fn main() -> i32 { 40 + 2 }`

| Interval | Samples per process | Median of process medians | Range of process medians |
| --- | ---: | ---: | ---: |
| Fresh engine + source-to-artifact | 21 | 432.671 ms | 427.760–439.009 ms |
| Decode + native-input preparation/verification | 101 | 208.602 ms | 207.840–210.570 ms |
| Fresh runtime + shared-program link + disposal | 101 | 247.197 ms | 241.197–254.334 ms |
| Native compilation | 21 | 97.750 µs | 97.167–100.292 µs |
| Cached native preparation and installation | 101 | 1.750 µs | 1.709–1.833 µs |
| SDK interpreter call | 10,001 | 1.500 µs | 1.500–1.583 µs |
| SDK native call, actual `Native` asserted | 10,001 | 1.834 µs | 1.833–1.917 µs |

The tiny native entry does less useful work than its entry machinery; these numbers
do not predict loop or application speedups. Compilation/preparation and execution
are distinct intervals. Fresh-engine compilation is cold with respect to that
engine's analysis state, not a cold OS/registry cache.

Artifact bytes: **505,550**, with **267,717** for the bytecode-only artifact and
**237,805** in portable MIR. The remaining difference includes envelope metadata.
The startup probe uses a different source filename and therefore reports **505,536**
total bytes and **237,799** MIR bytes; source identities affect encoded size.

| Live runtimes | Shared prepared program: retained requested Rust heap bytes | Independently prepared programs: retained bytes |
| ---: | ---: | ---: |
| 1 | 11,782,678 | 11,782,678 |
| 8 | 65,612,636 | 94,261,424 |
| 32 | 250,172,492 | 377,045,696 |

These include retained prepared programs, runtimes and links. They exclude RSS,
allocator overhead and executable page mappings. The result demonstrates useful
program sharing and substantial independent per-runtime cost at the same time.

### Construction versus linking: separate System-allocator probe

One warmup and eleven samples per process; fresh runtime each sample, shared
prepared program. Engine creation, compilation, preparation, validation execution
and all drops are outside both timers.

| Interval | Run 1 median | Run 2 median | Run 3 median |
| --- | ---: | ---: | ---: |
| `engine.runtime(default_context)` | 239.872 ms | 239.077 ms | 234.404 ms |
| `runtime.load_program(shared_program)` | 0.658 ms | 0.656 ms | 0.643 ms |

The root module has one function/four instructions and no native imports of its own.
The foundation module carries 53 imports at this baseline. All are linked;
linking remains small beside construction in this workload.

### Interface width: identical selected method, 1,000 interpreted calls

Five warmups and 21 samples per width/process. Each sample includes SDK execution,
one interface construction, 1,000 calls and return-report creation; preparation,
linking and report destruction are excluded. Every result is checked as `1,000`,
and bytecode is checked to retain dynamic interface dispatch.

| Methods in interface | Allocation calls per sample, excluding realloc | Median cumulative requested bytes, same median in all runs | Median of process medians | Range of process medians |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 75,099 | 3,931,475 | 6.181 ms | 6.021–11.254 ms |
| 8 | 243,358 | 13,718,643 | 12.060 ms | 11.952–15.805 ms |
| 32 | 820,246 | 47,460,629 | 31.936 ms | 31.906–58.759 ms |

Allocation counts are stable across processes; this column counts `alloc` and
`alloc_zeroed`. Additional reallocations vary from 1–2, 9–10 and 35–36 per sample
for widths 1, 8 and 32 respectively; their requested sizes are included in bytes.
The table reports byte medians, not identical byte counts for every sample.
Timings show appreciable variability on an unreserved desktop; a width
32 process had a 102.6 ms maximum sample. Allocation counts and the inspected clone
path are the stronger evidence. Bytes are cumulative requests, not retained/peak
memory. The test includes one width-dependent construction, so it is not an exact
per-instruction allocation attribution or a before/after optimization comparison.

### Architecture measurement reproduction and limits

[Companion probes](review-support/architecture-2026-10-03/README.md) retain the
standalone workloads. From the recorded baseline, build the architecture_baseline
and foundation_baseline examples, then execute prebuilt binaries serially in
three independent processes. Raw logs under target/architecture-review are
disposable; baseline, environment and scope remain recorded above.

The original review ran 515 focused tests and dependency/structure checks, not
full workspace tests/Clippy or the complete feature matrix. Successful checks
are not a soundness proof. New implementation acceptance belongs to the roadmap;
these retained measurements introduce no additional active phase sequence.

## Source-owned test pilot (2026-10-15)

TP05-TP09 consolidated 97 integration targets into five justified external or
instrumented targets. [Testing ownership](testing.md#default-placement-and-integration-exceptions)
describes the resulting layout. This section records focused observations, not
whole-workspace speed or memory acceptance.

The matched execution workload contains the same 43 `associated_types`,
`collection_interfaces` and `conversion_traits` cases, with unchanged source,
artifact/JIT routes and assertions. Baseline products were built before TP05
(19d74c5b layout); the candidate has the ea58ebc3 pilot layout. Both products were
saved before later edits, then executed in alternating order three times without
compilation inside the timed process. Baseline wall/CPU times sum its three
sequential executables; candidate filters select only those cases in the library.

Environment: Windows x86_64-pc-windows-msvc, Intel i9-12900K, 24 logical CPUs,
rustc 1.99.0 (b940084d7, LLVM 23.1.1), workspace test profile (opt-level 1), SDK
default source/native features, default Cargo and harness parallelism, warm
filesystem/build caches and fresh test processes. Installation and later focused
builds overlapped some samples; these are not idle-machine acceptance runs.
Process CPU and peak working set use Windows process counters; sampling interval
was approximately 50 ms. The wrapper's polling adds up to one interval per exit.

| Workload | Three wall samples (s) | Median wall (s) | Median CPU (s) | Median process peak (MiB) |
| --- | --- | ---: | ---: | ---: |
| Three original executables | 116.96 / 127.32 / 124.23 | 124.23 | 820.22 | 956.7 |
| One filtered library harness | 84.23 / 81.30 / 82.36 | 82.36 | 882.09 | 1425.6 |

All six runs passed. More available cases reduced the observed wall time while
CPU time and process peak increased. More simultaneous source contexts are a
plausible contributor to peak memory, not an isolated causal measurement. The
final 20% of each candidate run averaged about 0.97 logical cores; the numeric
aggregation overflow scenario remained last. Consolidation does not parallelize
the steps inside that scenario. CPU deltas describe utilization, not a direct
count of active test workers.

Build observations were 24.76 s before and 6.50 s after the pilot, with different
dependency rebuild sets. The larger SDK checkpoint built in 37.03 s. These do
not establish matched compile/link costs or build-memory improvement; a controlled
comparison remains open. No full-workspace build or execution was used locally.

### Shared-baseline lifetime control

A temporary SDK engine unit probe used the existing shared execution helper and
128 fresh sessions: first 64 distinct filenames/types, then the same 64 again.
Each session compiled an artifact and released both artifact and engine. Inputs
were `retention-{key}.kgr` with this generated source (`key` is 0 through 63):

```text
struct Value{key} { val value: i32 }
fn main() -> i32 { Value{key} { value: 42 }.value }
```

At each checkpoint a new empty session inspected its analysis snapshot's retained
definition and symbol counts, then released the snapshot/session. Windows
GetProcessMemoryInfo sampled working set and private bytes during a 150 ms pause
after release. No other build or test ran concurrently with this probe; the
single selected test used the same profile/features and default harness settings.
The source probe was removed after its executable was built; it is not a new
permanent test or public inspection API.

| Released sessions | Definitions | Symbols | Working set (MiB) | Private bytes (MiB) |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 1825 | 335 | 82.7 | 75.5 |
| 16 | 1949 | 353 | 121.7 | 109.4 |
| 32 | 2013 | 369 | 93.7 | 81.2 |
| 64 | 2141 | 401 | 105.6 | 100.4 |
| 96 | 2141 | 401 | 125.7 | 113.1 |
| 128 | 2141 | 401 | 124.8 | 112.2 |

Distinct source identities remain in the shared baseline after session teardown;
replaying the same names did not further grow the table in this workload. Working
set/private bytes include allocator and other preparation state, so their deltas
are not the byte cost of the identity table. This controls same-name reuse over
a longer session sequence; it does not prove whole-harness memory bounds, compare
fresh-baseline lifetimes, or replace the earlier deferred preparation acceptance.
Keep the baseline bounded to the test process. The existing plan retains the
controlled compile/link and original preparation timing/memory follow-ups.


## General loop placement follow-up (Windows, 2026-10-27)

The user authorized BO05-BO08 after the direct bytecode review. Compiler placement
now initializes scalar homes directly, selects stable multi-use destinations,
forwards scalar tail returns with their visible bindings, and removes final
fallthrough jumps. A bounded MIR pass retains entry guards and clones closed
scalar conditions on dominated Jump backedges with fresh temporaries and original
spans/scopes. Runtime allocation reuses dying unnamed scalar inputs only where
handlers read inputs before computation and commit after success. Named/parameter
homes and managed storage retain their existing boundaries. The
[architecture](architecture.md) and
[public frame contract](spec/execution.md#public-frame-access) own these mechanisms;
the [active plan](bytecode-optimization-plan.md#authorized-general-follow-up-2026-10-27)
owns the still-open integrated acceptance.

This is a general, conservative selection, with no benchmark-name recognition,
numeric-for opcode, numeric-kernel ABI change, collector change or call-boundary
rewrite. Header snapshots consumed outside a closed condition and suspending
functions are declined. Not every while loop acquires the direct shape, and no
speedup is inferred for unchanged cases. The first-entry guard remains even when
a separate future proof could establish one iteration.

### Measurement contract and validation

Baseline production is 03246d94, frozen at documentation HEAD 22854ff9 before edits;
candidate production is f6aa9cbc. Ordinary binary SHA-256 values are
883ea385c40e3d262b5019889ddc7ad697209ac9a585734ded4426f69ee07f9a and
01791dd819e30149109b0ac294bee2090c94bce0a6fd8fb18224c9a76d2c04e8.
The machine is an i7-10700F, 16 logical CPUs, 64 GiB RAM, Windows 10 Pro
10.0.19045, x86_64 MSVC. Toolchain: rustc 1.99.1 (58cf8f9c3), LLVM 23.1.1,
Cargo 1.99.1. Workspace release defaults, opt-level 3, source/native and
mlua lua54/vendored features, default Cargo parallelism, sequential single-thread
benchmark processes and unchanged workloads/estimators were used. No build,
test, profiler or diagnostic allocator overlapped a throughput window. Build and
source/artifact/runtime/link preparation were excluded from execution timings.

Freeze all three ordinary suites before changing production. On the candidate run:

```text
uv run python scripts/bench.py run matched --baseline general-original
uv run python scripts/bench.py run matched --group forms --baseline general-forms
uv run python scripts/bench.py run runtime --group controls --baseline general-controls
```

Each suite used seven alternating baseline/candidate pairs, three warmups per
route and 11 samples per process. Fresh runtime/process state is separate from
warmed execution. All checksums and image/contract validation passed. Gates use
the median of seven within-pair candidate/baseline process-median ratios, not a
ratio of the displayed seven-process medians. UTC starts: original 08:14:02,
forms 08:18:54, controls 08:20:10. Both ordinary check routes also passed before
throughput measurement; their cold single-sample numbers are not speed evidence.

Focused local parser, compiler lowering/pass/canonical/invalid-artifact, runtime
frame/allocation/layout/origin, VM numeric/trap/loop/slice/cancellation checks pass.
The loop fixture exposed a pre-existing frontend error: a block condition was
also selected as the body. WhileStmt now selects the correct body position,
including binding conditions; optimized/unoptimized and decoded execution pass.
The structure check (1,732 files, zero exceptions), format check, full workspace
all-target Clippy with denied warnings and diff check pass. Full workspace tests
and the complete backend/feature/platform matrix remain CI-only and unrun here.

### Execution results

All 7 original and 12 forms execution gates pass, including the predeclared direct
limit 0.90 and other limits 1.05. This does not mean every case improved. In
particular, helper and concrete_generic slowed about 4.17% and 3.97% by the paired
estimator; arithmetic is essentially unchanged. Those results are retained.

| Workload | Baseline median (us) | Candidate median (us) | Paired candidate/baseline | Candidate VM/Lua |
| --- | ---: | ---: | ---: | ---: |
| arithmetic | 1580.700 | 1583.500 | 1.00316 | 1.77 |
| arrays | 12325.800 | 11398.400 | 0.92758 | 79.10 |
| branches | 2140.400 | 2114.000 | 0.98152 | 1.45 |
| calls | 8630.400 | 8663.300 | 1.01645 | 19.10 |
| entry | 2.850 | 2.743 | 0.97375 | 53.37 |
| fibonacci | 19007.400 | 18707.100 | 0.97884 | 39.68 |
| maps | 9507.200 | 9293.600 | 0.98153 | 69.93 |
| forms_byte_state | 21081.100 | 21412.100 | 1.01106 | 100.06 |
| forms_capture_cell | 9567.400 | 9740.200 | 1.01613 | 44.68 |
| forms_concrete_generic | 4298.200 | 4472.300 | 1.03967 | 23.34 |
| forms_direct | 206.500 | 179.700 | 0.87306 | 1.51 |
| forms_field | 1082.600 | 1102.200 | 0.99427 | 6.10 |
| forms_helper | 4206.600 | 4362.300 | 1.04174 | 22.08 |
| forms_host_callback | 5180.800 | 5184.100 | 1.00949 | 10.61 |
| forms_interface | 12559.400 | 12489.500 | 0.99376 | 57.85 |
| forms_native | 5139.800 | 5236.300 | 1.01815 | 26.72 |
| forms_shared_generic | 18428.700 | 18425.100 | 0.99962 | 89.36 |
| forms_string_calls | 10389.600 | 10802.700 | 1.02534 | 49.37 |
| forms_string_constants | 5869.300 | 5951.900 | 1.01407 | 41.77 |

Direct's paired ratio is 0.873062, range 0.853751..0.894915: about 12.7% less time.
Its displayed medians are 206.5 -> 179.7 us; the median-of-ratios estimator differs
from their quotient. Candidate Lua is 119.4 us, making VM/Lua about 1.51. Lua's
paired direct ratio is 1.00758. Cross-engine ratios for the host_callback row need
care: Lua's own paired ratio was 1.28560 while Kagari's was 1.00949, so that row
does not establish an improvement in Kagari's host-call implementation.

### Direct executable and retained storage

The real full forms module produces the following simplified canonical code,
with checked arithmetic and success-only destination commits:

```text
0  const state, 1
1  const sum, 0
2  const i, 0
3  branch (i < 5000), body, exit
body:
4  mul scratch_a, state, 3
5  add scratch_b, scratch_a, 7
6  rem state, scratch_b, 251
7  checked_add sum, sum, state
8  checked_add i, i, 1
9  branch (i < 5000), body, exit
exit:
10 return sum
```

The two logical scratch values share one physical location. Static instructions
15 -> 11; logical slots 8 -> 5; physical scalar locations 5 -> 4. The independent
observer pass counts 40,008 -> 30,005 actual instructions, with 6 loop operations.
Lua's unchanged hook counts 40,006 instructions, with the previously established
8-operation successful integer loop. These are dispatch counts, not equal-cost
operations or evidence of Lua code-density parity. Prepared Kagari instructions
remain 24 bytes and scalar sites 48 bytes; no byte-packing migration was made.

A temporary private-owner probe loaded both complete KBCs, adopted/verified them,
and compared the baseline/current allocator and layout. A separate public probe
cloned canonical functions exactly as VerifiedProgram::from_bytecode does and
measured vector capacities times element size. Temporary source was removed.
The intermediate decoder reserves 16 canonical instruction elements in both
cases; that staging capacity is not the runtime's cloned retained code payload.
All changed instruction/site/layout/origin/debug array payloads are included below:

| Direct retained payload | Before (bytes) | After (bytes) |
| --- | ---: | ---: |
| Canonical instructions, 144 bytes each | 2160 | 1584 |
| Prepared instructions | 360 | 264 |
| Prepared scalar sites, 5 -> 6 | 240 | 288 |
| Logical location table | 64 | 40 |
| Reuse guards, 4 -> 2 records | 160 | 80 |
| Scalar payload and initialization banks | 45 | 36 |
| Mandatory origins, 28 -> 31 | 1120 | 1240 |
| Actual-origin selections, 7 -> 10 | 56 | 80 |
| Slot types plus debug frame slot types | 16 | 10 |
| Debug spans, lines and points | 2496 | 2760 |
| Debug local range records | 216 | 216 |
| Control targets | 12 | 8 |
| Selected payload sum | 6945 | 6606 |

This is a selected retained-array/bank comparison, not whole-program allocator or
RSS accounting; unchanged headers, declarations, shared source metadata and other
heap allocations are outside the sum. Hot prepared instruction/site storage is
600 -> 552 bytes, while additional origins/debug columns offset part of the
transport savings. The entire forms KBC, including all modules and portable MIR,
is 1,738,824 -> 1,743,458 bytes (+0.267%). Fewer executed operations do not imply
a smaller complete artifact or a proportional memory reduction.

### Remaining execution costs

Fresh ordinary-image Windows samples used the existing sampler, copied matching
PDBs, selected the main thread, three warmups and independent 10-second windows.
Instruction/GC counting ran afterward and was excluded from throughput. Original
arrays/maps began 08:25:50 UTC; forms direct/helper/interface/native/byte_state/
string_constants began 08:26:19. PDB attribution is incomplete: unresolved samples
range from 25.0% to 53.5% for boundary-heavy cases and 98.4% for direct. Only range-
verified names are treated as sampled evidence. No precise direct kernel/dispatch
percentage, inclusive call-chain total or attribution of unresolved preceding
symbols is claimed.

| Workload | Kagari instructions | Lua instructions | Kagari Calls | GC collections/entry | Heap objects/entry |
| --- | ---: | ---: | ---: | ---: | ---: |
| direct | 30005 | 40006 | 0 | 0 | 0 |
| helper | 45005 | 65007 | 5000 | 0 | 0 |
| interface | 50008 | 65009 | 5000 | 4.910 | 1 |
| native | 25005 | 65007 | 5000 | 0 | 0 |
| byte_state | 130011 | 80523 | 15001 | 1 | 2 |
| string_constants | 67505 | 52506 | 5000 | 0 | 0 |
| arrays | 56016 | 42012 | 8002 | 2 | 1 |
| maps | 46017 | 24012 | 4002 | 6 | 2001 |

Native body work and metadata admissions have no script-bytecode event; the
counts do not measure the operations inside a native callback.

The source paths and these measurements identify the following review order:

1. **General call admission/return.** Helper executes fewer bytecodes than Lua,
   yet takes about 22 times as long; direct and helper run the same 5,000-step
   recurrence. Range-verified samples include select_call_route, installation
   validation/current capture, DefaultHasher/HostFrameId hashing, termination
   checks, type comparison, bank allocation and memmove. Source
   [call selection](https://github.com/kagari-lang/kagari/blob/eaefa543d3099e94337698ccf60a99f95ad105e9/crates/kagari-runtime/src/module/dispatch/mod.rs) captures
   the current installation and validates it; subsequent admission/metadata and
   host paths perform more checks/lookups. Review which facts can be owned across
   an exact internal transition while preserving publication selection, reentry,
   cleanup and host borrow validation. This is a lifetime/ownership review, not
   evidence that all generation, argument or cancellation checks are redundant.
   Calls/Fibonacci and concrete/shared/captured variants inherit this boundary.
2. **Interface invocation allocation.**
   [MethodInvocation::admit](https://github.com/kagari-lang/kagari/blob/eaefa543d3099e94337698ccf60a99f95ad105e9/crates/kagari-runtime/src/objects/invocation.rs)
   allocates a MethodComputation for each newly live invocation to pin its selected
   body/environment. Reusable semantic application caches do not remove this
   allocation. The interface profile observes about 4.91 collections per 5,000
   method calls even though ordinary heap-object allocations are only the one
   interface object. Application/computation allocation is a separate metadata
   store and is not counted by heap_object_allocations. Invocation ownership and
   exact-method pinning require review before considering a cache or alternate
   allocation owner; shared generic witness/environment work is additional.
3. **Native boundaries for Vec/String.**
   [prepare_calls](https://github.com/kagari-lang/kagari/blob/eaefa543d3099e94337698ccf60a99f95ad105e9/crates/kagari-runtime/src/module/execution/calls.rs) replaces
   all native-import sites with common prepared Calls and sets native_calls to
   zero. Existing in-region Vec/String primitive handlers are consequently not
   selected for these sites. Index/len/get/set operations still enter generic
   selection, native frame, argument/borrow and return handling. The fresh array,
   byte-state and string profiles resolve those boundary/check/allocation paths.
   Warm string_constants has zero heap-object allocations and collections, so
   repeated string allocation is not its observed bottleneck. Native and host
   callback bodies also retain their checked Value adapters.
4. **Container-specific work after admission.** Map insertion performs an outer
   contains_key, another in HashMapStorage::insert and the final insert. This is
   repeated probing visible in
   `crates/kagari-runtime/src/gc/maps_sets.rs` (retired) and
   `crates/kagari-runtime/src/native/hash_storage.rs` (retired). Map gets
   construct Option records; the fixture produces 2,001 heap objects and 6
   collections per complete workload. Option representation, checked collection
   mutation and host boundaries are current semantic costs; they are separate
   from the clearly repeated probe. Scalar field/cell cases retain object identity,
   generation/type checks and shared mutation semantics. Local transport removal
   does not erase those requirements.

Direct has no observed GC or heap allocation. Checked arithmetic, indirect numeric
kernels, prepared-site operand selection, initialized/bounded bank access and
final-executable polling are visible source-level remaining costs. The unresolved
profile prevents assigning precise shares among them. More bytecode removal or
unsafe check deletion is not justified by the instruction count alone. Helper
still has an explicit call-result commit Move per iteration; that conservative
call/observation boundary is outside scalar destination selection and cannot
explain the much larger whole-call cost by itself.

### Lifecycle timing remains open

Unrestricted controls pass 22/24 gates. The failures are:

| Phase/workload | Paired ratio | Pair range | Limit |
| --- | ---: | --- | ---: |
| collect/roots_256_forward_complete | 1.101449 | 0.324786..2.033333 | 1.05 |
| collect/roots_256_random_cancel | 1.078947 | 0.490683..1.586667 | 1.05 |

One bounded diagnostic was declared before running it: the PowerShell parent and
children used affinity mask 0x4 (logical CPU 2), unchanged binaries/workloads,
seven pairs and the same limits. At 08:23:08 UTC this also passed 22/24, but failed
different rows: forward_cancel collection 1.271429 (1.029412..2.25) and
random_complete collection 1.273973 (0.739496..2.197183). The two original failed
rows were 0.944444 and 0.985915 in that diagnostic. Pinning did not stabilize the
collection rows or establish the cause; no more samples, threshold relaxation,
GC tuning or passing-result substitution was performed. Both default failures
remain unaccepted. BO08 integrated acceptance and full CI remain open; BO05-BO07
implementation/correctness and the 19 execution gates are reported separately.
The older BO04/IP12 failures keep their own owners and are not closed by this run.

## Direct scalar execution attribution (Windows, 2026-10-27)

The user requested a deeper direct-only diagnosis after BO05-BO07. This is analysis
of the unchanged production candidate f6aa9cbc, documented at HEAD 179f0dbe; it
does not activate a runtime implementation phase or close BO08/IP12/BO04 gates.
The preceding paired result remains 179.7 us versus Lua 119.4 us (1.51x).
No new throughput comparison or speculative speedup is reported here.

### Measurement and address validation

Reuse the preceding report's i7-10700F / Windows 10 19045 / Rust 1.99.1,
LLVM 23.1.1, x64 MSVC, default workspace release profile and source/native plus
vendored Lua 5.4.9 configuration. There was no rebuild, feature/profile change,
affinity override or concurrent build/test. A fresh process with three warmups and
a ten-second main-thread sample window reproduced the earlier direct profile.
The executable SHA-256 remains
`01791dd819e30149109b0ac294bee2090c94bce0a6fd8fb18224c9a76d2c04e8`;
PDB SHA-256 is `5bb577186aa927be5ee73c8d858b3087836cab8d82ad54447f7faef7708a3d72`.
Both windows report zero script heap allocations and zero collections; independent
observer counting remains 30,005 Kagari / 40,006 Lua instructions.

Public PDB lookup alone leaves approximately 98% unresolved. Resolve these addresses
by comparing the same-build release COFF function sections with the exact sampled
PE image, masking only COFF relocation bytes. Find a unique full match of all
remaining bytes, translate the file offset through the PE section table to RVA,
then subtract the sampled module base from each RIP. Do not use preceding PDB
names as evidence. The unbounded loop matches 2,005 of 2,169 bytes; the other 164
are relocation fields. Its interval also agrees with the sampled unwind range.
The matching typed kernels are complete leaf-function sections:

| Function | PE RVA interval, half-open | Nonrelocation / total bytes |
| --- | --- | ---: |
| Unbounded `ExecutionCursor::execute_slice` | `0x00ffbfe0..0x00ffc859` | 2005 / 2169 |
| `integer_value::<0,32,true>` (add) | `0x017d0200..0x017d025b` | 83 / 91 |
| `integer_value::<2,32,true>` (multiply) | `0x017d06e0..0x017d073c` | 84 / 92 |
| `integer_value::<4,32,true>` (remainder) | `0x017d0d70..0x017d0e03` | 135 / 147 |
| `integer_binary::<7,32,true>` (less-than) | `0x017d19b0..0x017d19f8` | 68 / 72 |

Reproduction uses the existing sampler and MSVC 14.51.36260.0 dumpbin `/symbols`
and `/disasm` on the ordinary release `kagari_runtime` and `kagari_types` rlibs:

```text
uv run python scripts/bench.py profile matched --group forms direct --executable target/release/kagari-bench.exe --pdb target/release/kagari_bench.pdb
dumpbin /symbols target/release/deps/libkagari_runtime-<current-hash>.rlib
dumpbin /disasm target/release/deps/libkagari_runtime-<current-hash>.rlib
dumpbin /disasm target/release/deps/libkagari_types-<current-hash>.rlib
```

The first and repeated windows contain 3,904 / 3,921 successful RIP samples:

| Sampled function | First samples (%) | Repeat samples (%) |
| --- | ---: | ---: |
| Scalar interpreter loop | 2758 (70.65) | 2744 (69.98) |
| i32 remainder kernel | 584 (14.96) | 598 (15.25) |
| i32 add kernel, three sites per iteration | 275 (7.04) | 276 (7.04) |
| i32 multiply kernel | 127 (3.25) | 115 (2.93) |
| i32 less-than kernel | 70 (1.79) | 67 (1.71) |
| Everything else, including remaining unresolved addresses | 90 (2.31) | 121 (3.09) |

Within the interpreter, the following disjoint code ranges account for these
fractions of *all* samples. Offsets are relative to the unbounded function start:

| Instruction range / work | First (%) | Repeat (%) |
| --- | ---: | ---: |
| `0x1ad..0x222`: site lookup, operand shape, checked constant-slot input and argument arrangement | 22.98 | 23.00 |
| `0xb8..0xf4`: instruction bounds, PC publication, fetch and jump-table dispatch | 13.70 | 13.57 |
| `0x63..0xb8`: executing reset, cancellation, observer, collection and abandonment polling | 13.22 | 13.75 |
| `0x371..0x38c`: site kernel call and Result unpack | 5.35 | 4.54 |
| `0x38c..0x3d6`: site destination selection and conditional branch | 5.35 | 4.79 |

The remaining loop samples cover two-slot arithmetic, result reloads, destination
bounds, payload/initialization writes and branch-PC writes. These are sampled
locations, not exclusive causal cycle accounting, confidence intervals or removable
time. A load/branch sample does not identify its cache-miss or prediction cause;
call/return effects can appear at adjacent instructions. No hardware counters or
ablation timings were collected. In particular, 70% in the loop is not 70% opcode
dispatch, and a range's percentage is not a promised optimization gain.

### Confirmed work and its ownership

For `i += 1`, bytecode placement already emits one constant-operand operation.
Physical preparation still represents it as `OperandSite { index }`. The
[scalar loop](https://github.com/kagari-lang/kagari/blob/eaefa543d3099e94337698ccf60a99f95ad105e9/crates/kagari-runtime/src/frame/cursor/scalars.rs) checks that
index, loads a 48-byte site's operand variant, checks the scalar bank and
initialization state, selects constant-left/right, calls a function pointer,
unpacks a stack-returned Result, selects Store versus Branch, and finally checks
and writes the destination. The successful arithmetic itself is a 32-bit add plus
overflow branch. This second generic execution layer is a concrete cost even
though operation/type selection already happened during preparation.

The complete direct invocation performs 25,001 site lookups, 30,001 indirect
numeric-kernel calls, 35,002 scalar payload reads and 25,003 payload writes.
Each current input read checks two slice bounds and an initialization flag; each
output write checks two bounds and writes that flag again. The generated machine
code retains these checks. Each of the 30,001 kernels validates both u64 carriers
against the i32 domain, including prepared constants: 60,002 carrier checks.
These are dynamic operation counts derived from the verified stream and inspected
handlers, not time shares.

The kernel ABI in the measured `kagari-types/src/payload.rs`,
`fn(u64, u64) -> Result<u64, &'static str>`, also survives unchanged in machine
code. The caller passes a stack result address; successful kernels store the
payload and success status there, and the caller reloads both. Caller-saved bank
and polling registers are restored after the call. Even the less-than predicate
uses this path, then checks the returned payload is boolean and selects a target.
Typed input selection therefore avoids dynamic type dispatch but does not avoid
carrier validation, the indirect call or its result transport.

The remainder kernel uses ordinary 32-bit `idiv`, not an i128 division helper.
It also tests zero divisor and signed MIN/-1 overflow. The prepared divisor 251
is passed as an ordinary runtime argument, so this kernel cannot exploit it as a
compile-time constant. Remainder is a real cost, but its whole kernel accounts for
about 15%, not the majority. The i128 source implementation has already optimized
to native 32-bit arithmetic on these paths; replacing it merely because its source
mentions i128 would misdiagnose the generated code.

The cancellation token check is now an inlined acquire load, contrary to the older
out-of-line cancellation observation in historical reports. The hot loop still
checks cancellation, observation, invariant collection-due state, automatic-GC
policy and asynchronous module abandonment on each final logical instruction.
It resets and republishes executing-PC state and advances the memory-resident PC.
No optional slice countdown survives in this unbounded instantiation. Zero actual
collections does not mean zero polling cost.

The mature comparison is the locally vendored PUC Lua **5.4.9** `lvm.c`:
`op_arithI`, `op_arith_aux`, `op_arithK`, `vmfetch`, and `dojump`. Integer add/mul
fast paths perform arithmetic inside their handlers after tag checks, without
Kagari's per-arithmetic function-pointer/Result boundary. Fetch uses a local PC
and hook/trap state; selected boundaries save state or refresh it. This explains
how Lua can execute more bytecodes yet less machinery per arithmetic operation.
Lua integers wrap and its hooks/GC/publication rules differ, so copying its unchecked
arithmetic or polling policy is not a valid Kagari optimization. The inspected
vendored source agrees with the relevant mechanisms in the official
[Lua 5.4.9 interpreter source](https://www.lua.org/source/5.4/lvm.c.html).

### Recommended finite next review

Prioritize prepared scalar execution shape and numeric-call transport. The semantic
owner stays `kagari-types`; reusable typed checked operations should remain the
single arithmetic implementation. `ExecutionModule::prepare` can establish the
operation, width, operand shape and destination kind once; review a bounded set of
closed handlers that can inline those shared semantics rather than rediscover the
shape and invoke an opaque pointer. For example, a prepared i32 add-constant and
an i32 compare-constant branch can carry their actual operands directly. Measure
handler/code-size growth as well as time; do not create direct-specific opcodes,
unbounded specialization or a duplicate unchecked arithmetic implementation.

Repeated carrier/bounds validation is a proof-ownership issue. Prepared constants,
validated frame inputs and successful typed results establish facts currently lost
at the generic u64/slice boundary. Review carrying those facts into the privately
borrowed, callback-free region. Public frame mutation, arbitrary debugger jumps,
resume and uninitialized states still require admission checks; their guarantees
cannot be deleted just because normal direct execution never exercises them.
Keep overflow, divisor checks where not proven, read-before-write failure commits,
trap origins and same-PC reuse semantics. Only after this boundary is explicit
should internal redundant checks be considered for elimination.

Review PC publication and invariant poll inputs second. Cancellation and asynchronous
abandonment remain genuinely dynamic; preserving the existing observation/trap
contract is mandatory. Do not obtain a benchmark win by disabling checks or moving
them to backedges without an explicit semantic decision. Any later implementation
needs focused checked-trap, source-free validation, scalar reuse, debug mutation /
side-entry, cancellation and cleanup coverage, followed by paired direct timing and
a small scalar regression set. This analysis makes no production code changes;
earlier failed gates and pending CI remain unchanged.


## Compact prepared scalar execution, Windows 2026-10-27

BO09-BO12 replace the second scalar interpretation layer with a private catalog
of **231 scalar + 7 base prepared variants**, each 24 bytes. This is an internal
execution enum, not the complete language opcode count: managed and cold boundary
operations retain their own representations. Canonical bytecode and its verification
contract are unchanged. Checked source-width integer semantics, casts/IEEE behavior,
read-before-write commits, manual entry and logical polling remain authoritative.
The catalog uses direct RR/RK arithmetic handlers, with conditions, count domains,
conversion domains and uncommon KR/KK shapes represented as data where appropriate.
The [architecture](architecture.md#numeric-scalar-library-ownership) and
[active plan](bytecode-optimization-plan.md#prepared-scalar-execution-follow-up-bo09-bo12)
own the implemented boundaries and checkpoint ledger.

### Method and measured images

Rust 1.99.1 (58cf8f9c3), LLVM 23.1.1, x86_64-pc-windows-msvc; Windows 10 build
19045, i7-10700F, 64 GiB RAM. Workspace release defaults (opt-level 3), default
Cargo parallelism/target directory, kagari source/native and mlua lua54/vendored
features; Lua is 5.4.9. Fresh sequential benchmark processes, one benchmark thread,
three warmups and eleven samples per process, seven alternating baseline/candidate
pairs. No concurrent build, test or profiler ran during timings. Builds reused the
existing cache; execution excludes compilation, artifact preparation and linking.
No workload, affinity, checking or GC-policy change was used to improve timings.

The baseline frozen by BO09 has executable SHA-256
`01791dd819e30149109b0ac294bee2090c94bce0a6fd8fb18224c9a76d2c04e8`.
The final BO12 image, based on BO11 commit `95e252b1` plus the native arithmetic
adapter repair, is
`207901bd948eb8fdf350f809d2e72bfa9a67efcc917a4418cc4c5abe4d73059b`.
A later Rustdoc-only restoration does not change the measured implementation.
Its cache-reusing release build took 106.9 seconds; this is not a clean-build
comparison. Forms setup process medians, baseline -> candidate: source-to-artifact
1,990.257 -> 1,974.511 ms; artifact preparation 475.129 -> 454.137 ms; program linking
43.698 -> 43.231 ms. These setup observations are separate from execution claims.

The current command is `uv run python scripts/bench.py run matched --baseline scalar-before`.
Use `run matched --group forms` for forms and `run runtime --group controls`
for lifecycle controls, each with its own `--baseline NAME`. Numeric diagnostics
run each frozen/current executable with `--interpreter-only --numeric-matrix`,
alternating order for seven pairs and reducing the eleven execution samples to
a process median. Their Lua workloads are not matched parity evidence. Ratios
below are the median of seven within-pair candidate/baseline process-median ratios;
they need not equal the ratio of separately aggregated process medians.

### Execution results and retained failed evidence

Final forms and original runs began at 11:53:17 and 11:56:34 UTC. Every checksum
passes; all predeclared median-ratio gates pass (direct <=0.90, others <=1.05).
Every pair is retained, including outliers. Calls is close to the limit and noisy;
this does not establish a stable improvement for all nonscalar workloads.

| Workload | Paired ratio | Pair minimum..maximum |
| --- | ---: | --- |
| arithmetic | 0.64988 | 0.62685..0.68483 |
| arrays | 0.94832 | 0.65943..1.00802 |
| branches | 0.67414 | 0.65551..0.72793 |
| calls | 1.04618 | 0.93758..1.72638 |
| entry | 1.00977 | 0.99495..1.34740 |
| fibonacci | 0.97509 | 0.93967..1.07953 |
| maps | 0.99288 | 0.86851..1.32905 |
| byte_state | 1.00613 | 0.97615..1.02104 |
| capture_cell | 0.94950 | 0.93191..1.05328 |
| concrete_generic | 0.94628 | 0.92848..0.99598 |
| direct | 0.59821 | 0.56963..0.61734 |
| field | 0.97474 | 0.95298..1.06145 |
| helper | 0.94655 | 0.92408..1.10940 |
| host_callback | 0.99232 | 0.98878..1.01582 |
| interface | 1.02116 | 1.00830..1.04319 |
| native | 0.99323 | 0.97059..0.99897 |
| shared_generic | 1.01985 | 0.96386..1.05698 |
| string_calls | 0.99848 | 0.82936..1.11095 |
| string_constants | 1.02042 | 1.00453..1.03973 |

Direct process medians are **180.2 us -> 108.0 us**, versus **119.4 us Lua** in
the final candidate processes. The paired ratio 0.59821 is a 40.2% reduction against
the Kagari baseline. This particular scalar workload now runs about 9.5% below
Lua's elapsed time; it is not a general language/runtime performance claim.

The final numeric run began at 12:01:36 UTC. Ratios: f32 0.73657, f64 0.76686,
i8 0.81866, i16 0.82504, i32 0.80076, i64 0.81934, u8 0.83151, u16 0.83135,
u32 0.83518, u64 0.81728. All ten pass; the f64 maximum pair ratio 1.32126 remains
in the evidence. All 24 owned-control rows passed at 11:46:34 UTC on the earlier
BO11 image, worst admit/roots_1_tail_cancel exactly 1.05. That evidence is retained:
these fixtures execute typed RR/RK scalar paths, not the subsequently repaired
Value adapter/shared KR/KK arithmetic. They were not rerun as a fresh all-green sweep.
These are explicitly two-image results, not 53 rows remeasured on the final image.

The first integrated image
`f88ec00086c0e49e816503226c4e602136bd200c2a9085ee5c104decd58930f0`
FAILED host_callback 1.0725 (1.0596..1.0968) and native 1.0886 (1.0655..1.0936).
The bounded investigation found ordinary `numeric::binary` reconstructing prepared
operation metadata despite already knowing a full-width Value carrier, followed
by shared domain decoding. Both forms call the same host_step using this adapter.
The repair admits the carrier once and invokes the existing typed arithmetic owner;
shared integer operations also compute their domain layout once. No second numeric
semantics implementation or extra opcode was added. The final affected-suite rerun
passes host_callback 0.99232 and native 0.99323. Lua host_callback invokes the same
Rust helper and also benefits; its changed time must not be attributed to Lua VM
changes. The failed image/results remain recorded in the plan. Earlier BO04/BO08/
IP12 lifecycle/collection failures are independent and remain unresolved.

### Representation and remaining direct costs

Direct remains 11 static / 30,005 dynamic Kagari instructions, versus 40,006 Lua
instructions, with five logical locations and four physical scalar slots. The
following retained payload accounting derives from the unchanged canonical/layout/
debug arrays and removal of the six 48-byte scalar sites:

| Direct retained payload | BO09 bytes | BO12 bytes |
| --- | ---: | ---: |
| Canonical instructions | 1584 | 1584 |
| Prepared instructions | 264 | 264 |
| Scalar sites | 288 | 0 |
| Logical locations / reuse guards | 40 / 80 | 40 / 80 |
| Scalar payload and initialization banks | 36 | 36 |
| Origins / selections | 1240 / 80 | 1240 / 80 |
| Slot and debug slot types | 10 | 10 |
| Debug spans, lines and points / local ranges | 2760 / 216 | 2760 / 216 |
| Control targets | 8 | 8 |
| Selected retained payload sum | 6606 | 6318 |

This is selected array/bank payload, excluding unchanged headers/shared metadata
and allocator overhead, not RSS. Hot prepared instructions/sites decrease from
552 to 264 bytes. PE SizeOfCode increases from 26,165,760 to 26,203,136 bytes
(+37,376 bytes, 36.5 KiB, 0.143%); whole executable bytes are 32,863,232 -> 32,900,096.
The unbounded scalar function grows from 2,169 to 25,615 bytes, and the bounded
function is 28,025 bytes. Direct handlers exchange interpreter code size for less
per-operation interpretation; the measurements do not prove 238 universally optimal.

A separate ten-second main-thread direct profile at 12:02:37 UTC uses the final
image and matching runtime archive, three warmups and 3,866 samples. PDB names alone
leave most samples unresolved. Exact COFF-to-PE matching masks only relocation
bytes and verifies 25,227 of the unbounded function's 25,615 bytes; it locates 3,719
samples (96.2%) in that function. The remaining 147 (3.8%) are other/unmapped code.
Instruction/GC observation runs separately: 30,005 instructions, zero collections,
zero script heap-object allocations and zero live-object delta.

| Final unbounded function offsets | Sample location | Samples / all samples |
| --- | --- | ---: |
| 0x72..0xc4 | Boundary control and cancellation/observer/abandonment polling | 945 / 24.44% |
| 0xc4..0xf5 | Checked fetch, local PC advance and dispatch | 702 / 18.16% |
| 0x5d30..0x5d5d | Checked result writeback, initialization and loop backedge | 529 / 13.68% |
| 0x2c86..0x2ce7 | i32 immediate remainder, operand/domain/divisor checks | 577 / 14.92% |
| 0x4d5e..0x4da5 | i32 immediate add, operand/domain/overflow checks | 306 / 7.92% |
| Other offsets in scalar loop | Other arithmetic, comparison and paths | 660 / 17.07% |
| Other/unmapped | Outside matched scalar loop | 147 / 3.80% |

These are sampled locations, not causal cycle percentages or removable-time
predictions. In particular 403 samples occur just after idiv; sampling skid and
dependencies prevent assigning them all to that single instruction. Remainder is
shared workload work, not an explanation by itself for a Kagari/Lua difference.
The prepared constant is runtime data, so `% 251` still uses native i32 idiv.

Assembly confirms direct arithmetic is inline, with no numeric function-pointer
calls, site lookup or stack-returned kernel Result. Successful add retains a real
overflow branch. PCs stay local and publish at the common segment exit. Operand
bank bounds/initialization and source-domain checks remain; writes still update
initialization. A comparison's condition is data, so condition selection remains
inside its typed handler. These are the next concrete proof/dispatch costs to
review if needed. Eliminating bank/domain checks would require a private validity
contract covering all writers, debugger/manual side entry and resume; removing
polls would change semantics. Neither is authorized as an automatic extra phase.

Focused numeric, frame, source-free, slicing, trap/observation, cancellation and
reentry contracts pass, as do structure, formatting, diff and workspace all-target
Clippy checks. The BO12 repair specifically passes six runtime numeric boundary,
three payload and eleven VM numeric tests. Full workspace/backend/feature/platform
correctness remains CI-only and unrun; local evidence does not close that acceptance.

## BO13-BO16 scalar loops, Windows 2026-10-27

Production `41d613a9` reaches the arithmetic target: four scalar slots, eight static
run instructions and four instructions per iteration. Independent counting confirms
300,008 -> 200,007 instructions for n=50,000, including unchanged main/run calls.
All 19 original/forms execution gates pass against the freshly frozen `36c4419c`
image. Arithmetic's median paired ratio is 0.77414 (22.6% lower elapsed time),
against the predeclared <=0.90 target; every other row is below its 1.05 limit.
This completes BO13-BO16 locally, not full CI or earlier BO04/BO08/IP12 gates.

### Environment and matched measurement

Windows 11 Pro 10.0.26300, Intel Core i9-12900K, 24 logical CPUs, 66,843,692 KiB
visible memory. Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`),
x86_64-pc-windows-msvc; workspace release opt-level 3, default target and Cargo
parallelism. Kagari source/native and vendored PUC Lua 5.4.9 are compiled in;
execution is interpreter-only. No environment, affinity or priority overrides.
Use fresh process/runtime state, three warmups, eleven execution samples per
process and seven alternating baseline/candidate pairs per suite. Compilation,
preparation and linking are excluded from execution. Builds, tests, counting and
profiling do not overlap throughput measurements. Baseline freezes began at
14:03:28 and 14:05:42 UTC; paired original/forms runs at 14:17:02 and 14:20:37 UTC.

Baseline executable SHA-256:
`de8d76c7c7754cab3c2a1ed990d5d14d8f832640dc79880f9c21f826993ed154`.
Candidate executable SHA-256:
`d7c2457b345ba1ead750d3d51b72da2618032efaca5a982a552facefdb180697`.
Both paired suites use that same candidate image with a clean tracked working tree.
The existing [driver](../benchmarks/tools/matched.py) and
[gate checker](../benchmarks/tools/gates.py) validate unchanged inputs, samples,
hashes and every checksum. Reproduction commands and the frozen-image procedure are
in the [active plan](bytecode-optimization-plan.md#measurement-contract-and-acceptance).

Times below are medians of seven process medians, in microseconds per complete
workload. Paired ratios are medians of seven within-pair ratios, so they need not
equal the quotient of the displayed medians. All pairs, including the broad
arithmetic/branches/field minima, remain in the evidence; no retry or outlier
deletion was used. Small changes on unaffected paths are not proven speedups.

| Workload | Before us | After us | Lua us | After/Lua | Paired after/before | Pair minimum..maximum |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| arithmetic | 644.700 | 503.700 | 366.500 | 1.37 | 0.77414 | 0.62756..0.79492 |
| arrays | 7646.400 | 7526.600 | 84.300 | 89.28 | 0.97594 | 0.94961..1.00737 |
| branches | 1006.600 | 869.700 | 670.800 | 1.30 | 0.87085 | 0.64380..0.91947 |
| calls | 5723.100 | 5496.800 | 212.700 | 25.84 | 0.95938 | 0.93771..0.99669 |
| entry | 2.007 | 1.953 | 0.037 | 52.35 | 0.96385 | 0.88853..0.98826 |
| fibonacci | 12741.400 | 12326.800 | 303.300 | 40.64 | 0.96241 | 0.94027..1.01224 |
| maps | 5841.100 | 5835.200 | 83.900 | 69.55 | 0.98372 | 0.95176..1.00883 |
| forms_byte_state | 14612.700 | 14225.700 | 135.800 | 104.75 | 0.97352 | 0.94658..1.00853 |
| forms_capture_cell | 6295.700 | 6190.200 | 130.800 | 47.33 | 0.98231 | 0.95324..1.01143 |
| forms_concrete_generic | 2823.000 | 2757.100 | 112.600 | 24.49 | 0.96455 | 0.94363..1.01708 |
| forms_direct | 68.700 | 68.700 | 55.200 | 1.24 | 0.99858 | 0.93452..1.02537 |
| forms_field | 706.200 | 701.900 | 102.000 | 6.88 | 0.99886 | 0.80180..1.02294 |
| forms_helper | 2769.300 | 2739.700 | 114.500 | 23.93 | 0.98924 | 0.88234..1.03230 |
| forms_host_callback | 3484.900 | 3409.200 | 224.200 | 15.21 | 0.98011 | 0.92644..1.00781 |
| forms_interface | 9140.900 | 8707.200 | 122.700 | 70.96 | 0.95811 | 0.89056..0.96163 |
| forms_native | 3445.600 | 3370.000 | 114.800 | 29.36 | 0.97084 | 0.96100..1.00564 |
| forms_shared_generic | 13222.700 | 12677.900 | 118.400 | 107.08 | 0.95674 | 0.93835..0.99480 |
| forms_string_calls | 7269.300 | 7051.100 | 137.600 | 51.24 | 0.96651 | 0.93919..0.99405 |
| forms_string_constants | 4087.100 | 4002.400 | 80.400 | 49.78 | 0.97649 | 0.89710..1.00409 |

Entry's underlying medians are 1.9526 us versus 0.0373 us; rounding explains the
displayed ratio. Original workload sizes/checksums and the 5,000-iteration forms
are unchanged. Kagari checked i32 arithmetic and Lua integer arithmetic have
different overflow contracts; these bounded workloads match results. Byte-state
compares typed u8 storage/casts with Lua's integer/table representation.
`forms_native` compares a Rust callback with a Lua script helper and is diagnostic,
not equivalent native-boundary performance. `forms_host_callback` invokes the same
checked Rust helper from both engines. No numeric/backend matrix was added here.
Earlier i7 timings cannot establish gains or regressions on this i9 machine.

Candidate build wall time is 18.964 seconds; forms reuses it in 0.389 seconds.
Arithmetic setup process medians, before -> after: source-to-artifact 801.678 ->
809.058 ms; artifact preparation 266.779 -> 271.042 ms; program link 25.815 ->
25.307 ms; runtime initialization 20.1 -> 19.5 us. These are separate setup
diagnostics, not costs hidden in the 503.7 us execution time.

### Instruction shape, generality and storage

The unchanged arithmetic body is `sum = sum + i % 97; i = i + 1`. Rotation now
runs before copy propagation, preserving its closed-condition eligibility. Numeric
constant selection removes a shared literal temporary only when the next retained,
same-origin home initializer anchors its original observation. Runtime preparation
and instruction handlers are unchanged. Equivalent final bytecode is:

```text
load i, 0
load sum, 0
branch 0 < n -> body, else -> done
body:
  rem t, i, 97
  add sum, sum, t
  add i, i, 1
  branch i < n -> body, else -> done
done:
  return sum
```

The entry guard preserves negative/zero-trip behavior. Every successful result
commits separately; overflow, cancellation, source observations and sliced resume
keep their contracts. Final instruction observation reports BinaryOperands 100,000,
PredicateBranch 50,001, Binary 50,000, LoadConst 3, Return 2 and Call 1. Both logical
and physical run slots fall from five to four. Lua's independent hook reports
250,007 instructions: fewer Kagari dispatches now coexist with higher elapsed time.
One bytecode in either VM is not an equal unit of machine work.

Unchanged branch/call/array sources also benefit: static run instructions/slots
change 19/11 -> 18/10, 11/7 -> 10/6 and 35/23 -> 32/20 respectively. All three
array loops use conditional backedges. The pre-call sum and managed object snapshots
remain. These results demonstrate general compiler rules, not a benchmark match;
they do not remove the much larger collection/call-boundary costs in the table.

Run's canonical instruction payload falls 1,296 -> 1,152 bytes (144 bytes each);
prepared instructions 216 -> 192 bytes (24 bytes each); physical scalar payload plus
initialization bytes 45 -> 36. These are selected payload arrays, excluding metadata,
headers and allocator overhead, not RSS. Whole executable bytes change 32,896,000 ->
32,904,192; PE SizeOfCode 26,198,528 -> 26,204,672 (+6 KiB). The runtime scalar-loop
function remains 25,615 bytes; this compiler change does not shrink each handler.

### Remaining arithmetic costs

A separate ten-second profile began at 14:21:44 UTC using the exact candidate image
and PDB SHA-256 `de19f3024a7083ebc21029b4c9c5e48bf5c5ef97a89aaff601c5a55e43aa54ef`.
The [sampler](../benchmarks/tools/windows.py) waits for warmup completion,
briefly suspends the main thread at jittered 1.5..2.5 ms intervals and records RIP;
it does not collect inclusive stacks. There are 4,219 samples and zero capture
errors. Counting occurs after the sampling window. The window records zero GC
collections, zero script heap-object allocations and zero live-object delta.

PDB names leave 99.41% unresolved. Match the same-build runtime rlib's COFF function
section against the exact PE, masking only relocation bytes, then map samples by
module-relative address. The unique match verifies 25,227 of 25,615 bytes at RVA
`0x010a9310..0x010af71f`; it agrees with unwind function bounds and attributes 4,177
samples (99.00%) to unbounded `ExecutionCursor::execute_slice`. The bounded
28,025-byte function at RVA 0x010a2590 has zero samples. Reproduce symbol/assembly
inspection with `llvm-nm` / `llvm-objdump` on the matching release runtime archive;
the sampler command is:

```text
uv run python scripts/bench.py profile matched arithmetic --executable target/release/kagari-bench.exe --pdb target/release/kagari_bench.pdb
```

Offsets below are relative to the matched unbounded function, half-open. The
comparison path is split by LLVM's shared tails; retain these exact intervals when
reclassifying the saved sample addresses.

| Machine-code offsets | Sample location | Samples / all |
| --- | --- | ---: |
| 0x72..0xc4 | Boundary control and cancellation/observer/abandonment polling | 697 / 16.52% |
| 0xc4..0xf5 | Checked fetch, PC advance and opcode dispatch | 663 / 15.71% |
| 0x5d30..0x5d5d | Checked result writeback, initialization and backedge | 409 / 9.69% |
| 0x2c86..0x2ce7 | i32 immediate remainder, operand/domain/divisor checks | 1416 / 33.56% |
| 0x8ac..0x924; 0x15cd..0x15dd | i32 register add, operand/domain/overflow checks | 365 / 8.65% |
| 0x4d5e..0x4da5 | i32 immediate add, operand/domain/overflow checks | 174 / 4.12% |
| 0x4452..0x44d9; 0x59b2..0x59ba; 0x5a0a..0x5a1b; 0x5c48..0x5c61 | i32 predicate operands, condition dispatch and checked target | 453 / 10.74% |
| Outside the matched function | Other/unmapped | 42 / 1.00% |

Polling/fetch/writeback account for 41.93% of sampled locations. The remainder
handler still loads 97 from prepared runtime data and executes `idiv r8d`; it is
not native compile-time constant division. Of all samples, 1,053 occur at 0x2cdf,
immediately after idiv. Sampling skid and data dependencies prevent interpreting
these as precise division cycles or removable-time percentages. Remainder is also
work Lua must perform, so this profile alone does not attribute the entire Lua gap.

The source/assembly evidence now places remaining arithmetic cost in executing the
required operations, rather than excess counter transport. The scalar loop retains
bank bounds/initialization checks, i32 payload-domain validation, checked overflow
and target checks. Comparison also selects its condition inside the typed handler.
GC, script allocations and repeated function calls are not hot-loop causes here.
Review prepared execution validity and dispatch ownership before any further runtime
optimization: a private proof would have to cover every writer, public frame access,
debug/manual side entry and resume. Preserve overflow commits and per-instruction
polling. Constant-divisor specialization needs a separate general design and measured
case; no new opcode, unchecked path or reduced cancellation frequency follows from
these samples automatically. These questions remain in the existing plan ledger.

The selected compiler/VM contracts and required structure/fmt/workspace Clippy/diff
checks pass; details are in the BO14-BO15 checkpoint. Only documentation changed
after that implementation checkpoint. Exhaustive tests remain CI-only and unrun.

## BO17-BO19 scalar dispatch, Windows 2026-10-27

Production `19aa9570` preserves the ideal BO16 bytecode and reduces work inside
its checked interpreter handlers. All 19 original/forms timing gates pass against
the new `817147a7` baseline. Arithmetic's median paired ratio is 0.92315
(7.7% less elapsed time), against the predeclared <=0.95 target. Every other
row passes <=1.05. This is local acceptance; exhaustive CI and earlier independent
BO04/BO08/IP12 gates remain open.

### Method and complete matched results

Use the same Windows 11 Pro 10.0.26300 / i9-12900K / 24-logical-CPU / 66,843,692 KiB
machine as BO16, Rust 1.99.1 (`58cf8f9c3`, LLVM 23.1.1), Cargo 1.99.1 (`5f94df478`),
x86_64-pc-windows-msvc. Workspace release defaults, opt-level 3, default target/build
parallelism; source/native plus vendored Lua 5.4.9, interpreter-only execution.
No affinity, priority or environment overrides. Each suite uses seven alternating
process pairs, three warmups and eleven samples per process, with unchanged
workloads/batches/checksums. Fresh process/state and warmed execution are separate
from source compilation, artifact preparation and linking. No build, test, observer
counting or sampling overlaps the timing windows. All samples/outliers are retained.

Use `uv run python scripts/bench.py freeze --name dispatch-before` and compare with
`uv run python scripts/bench.py run matched --baseline dispatch-before`. Repeat both
with `--group forms` and a distinct baseline name. Check the original results
with `uv run python scripts/bench.py gates <results.json> --target arithmetic=0.95`, forms with
the default 1.05 limit. The [plan](bytecode-optimization-plan.md#scalar-dispatch-follow-up-bo17-bo19)
records the rejected images, diagnosis, exact timestamps and local validation.
Baseline image SHA-256 is
`d7c2457b345ba1ead750d3d51b72da2618032efaca5a982a552facefdb180697`;
final image is
`735352aeda2e1b85259a0590cc80a20ab0b086d78a51e13a2fb20308310fa834`.
Both final suites measure the same image on clean production `19aa9570`.

Original/forms start at 14:49:02 / 14:52:02 UTC. The final release rebuild takes
53.05 seconds; paired-driver cached builds take 0.395 / 0.364 seconds. These and
setup are excluded from execution. Arithmetic setup medians, before -> after:
source-to-artifact 794.6342 -> 790.9557 ms, artifact preparation 269.0252 ->
266.7526 ms, program linking 25.6411 -> 25.1917 ms, runtime initialization
0.0193 -> 0.0201 ms. Forms module setup: source-to-artifact 1196.4798 ->
1197.4837 ms, preparation 285.5042 -> 279.0743 ms, linking 27.4192 ->
27.1705 ms, runtime initialization 0.0264 -> 0.0240 ms. Setup has one sample
per process and is diagnostic, not a compile-time improvement claim.

Times are medians of seven process medians, in microseconds per complete workload.
Paired ratios use the median of the seven individual ratios, not the quotient of
displayed medians. Small differences do not establish a stable improvement on
unaffected paths. Lua times are from these candidate processes, not older reports.

| Workload | Before us | After us | Lua us | After/Lua | Paired after/before | Pair minimum..maximum |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| arithmetic | 504.900 | 467.100 | 362.300 | 1.29 | 0.92315 | 0.88084..0.93145 |
| arrays | 7495.900 | 7463.000 | 87.400 | 85.39 | 1.01522 | 0.97338..1.03052 |
| branches | 876.800 | 869.500 | 690.900 | 1.26 | 0.99209 | 0.97421..1.00251 |
| calls | 5368.700 | 5349.700 | 206.700 | 25.88 | 0.99247 | 0.97263..1.01911 |
| entry | 1.937 | 1.952 | 0.038 | 51.37 | 1.01467 | 0.99010..1.01988 |
| fibonacci | 12207.700 | 12293.400 | 299.400 | 41.06 | 1.01007 | 0.97489..1.02028 |
| maps | 5741.800 | 5888.000 | 80.900 | 72.78 | 1.00938 | 0.91824..1.04804 |
| forms_byte_state | 14243.800 | 14405.100 | 134.700 | 106.94 | 1.00347 | 0.96729..1.07423 |
| forms_capture_cell | 6107.100 | 6063.100 | 130.500 | 46.46 | 0.98154 | 0.96864..1.03037 |
| forms_concrete_generic | 2715.700 | 2756.000 | 109.000 | 25.28 | 1.01648 | 0.95961..1.06334 |
| forms_direct | 68.700 | 67.400 | 56.100 | 1.20 | 0.97962 | 0.61267..1.00446 |
| forms_field | 703.600 | 706.700 | 99.200 | 7.12 | 1.00441 | 0.95398..1.18207 |
| forms_helper | 2699.700 | 2683.100 | 114.300 | 23.47 | 0.98313 | 0.92761..1.04270 |
| forms_host_callback | 3340.600 | 3335.900 | 234.900 | 14.20 | 1.00173 | 0.93210..1.03694 |
| forms_interface | 8713.000 | 8879.900 | 124.600 | 71.27 | 1.01916 | 0.99077..1.06132 |
| forms_native | 3335.900 | 3334.800 | 114.200 | 29.20 | 0.99967 | 0.95603..1.01102 |
| forms_shared_generic | 12448.600 | 12687.400 | 118.400 | 107.16 | 1.01134 | 0.98499..1.04713 |
| forms_string_calls | 6971.900 | 6991.700 | 135.100 | 51.75 | 0.99952 | 0.94546..1.02014 |
| forms_string_constants | 3944.400 | 3960.500 | 80.600 | 49.14 | 1.00340 | 0.98291..1.02600 |

The BO16 comparability limits still apply: checked i32 and Lua integer overflow
contracts differ; these bounded workloads match outputs. Byte-state uses typed u8
storage versus Lua integer/table storage. `forms_native` compares a Rust callback
with a Lua script helper and is diagnostic; `forms_host_callback` invokes the same
checked Rust helper from both engines. No new native/numeric/lifecycle matrix or
cross-machine claim is made.

### What changed and what was rejected

The admitted scalar payload and initialization slices already cover the same range.
Their separate slice lengths cross a non-inlined execution-function boundary, so
LLVM previously emitted two bounds comparisons for an operand and two for writeback.
An explicit equality check at segment entry now exposes one shared bound. For each
read, that bound and the initialization flag are still checked; the handler still
validates the full payload domain. Writes still commit only a successfully computed
result. The code uses ordinary checked `.get` / `.get_mut`; no unsafe indexing,
new bank layout, validity cache or weakened public-frame rule is introduced.

Known-domain comparison functions now request `inline(always)`, while dynamic
domain evaluation retains `inline(never)`. These are the same shared checked
comparison bodies. Actual final assembly has no calls to the known-domain
comparison helpers inside the scalar loop; source annotations alone are not proof.

Two earlier images were rejected, with their full failed evidence retained in the
plan. The common-tail dispatch experiment misses arithmetic at 0.95635 and slows
branches to 1.04945: per-handler register saves offset the eliminated checks. The
equal-length-only image misses arithmetic at 0.97106 and arrays at 1.05377. Assembly
shows LLVM outlining the i32 comparison into a call with a stack-returned Result.
The final implementation retains the original loop control flow and preserves the
intended inline typed comparison boundary. It does not tune collection routing or
change the acceptance threshold to hide either failure.

### Code size, observations and remaining cost

Bytecode/prepared instruction layouts remain 144 / 24 bytes. Arithmetic still has
eight static run instructions, four logical/physical scalar slots and 200,007
dynamic instructions; Lua remains 250,007. The same-image 14:47:46 UTC observer
window independently confirms these counts, with zero script heap allocations,
zero collections and zero live-object delta. No interpreter boundary was skipped.

Unbounded scalar machine code shrinks 25,615 -> 20,101 bytes (21.5%); bounded code
28,025 -> 21,150 bytes. PE SizeOfCode changes 26,204,672 -> 26,194,944 bytes (-9,728),
and whole executable bytes 32,904,192 -> 32,894,464. Bank storage and retained
bytecode/prepared data sizes do not change; these measurements are not RSS.

The separate ten-second profile uses the exact final image and PDB SHA-256
`6e0f8fe97a1d86e159e841debd20b87f0501ff2dc540e8f9eae80929c9f7792b`.
It records 4,224 main-thread RIP samples with no capture errors. Matching the same
runtime COFF function section to PE while masking relocation bytes verifies 19,809
of 20,101 bytes at RVA 0x010a7830 and attributes 4,169 samples (98.70%) to the
unbounded loop. The bounded function has no samples. Counting runs separately
after sampling; sampled calls/second are never used as throughput acceptance.

| Matched function offsets, half-open | Sample location | Samples / all |
| --- | --- | ---: |
| 0x70..0xb8 | Boundary control and cancellation/observer/abandonment polling | 741 / 17.54% |
| 0xb8..0xed | Fetch, PC advance and dispatch | 733 / 17.35% |
| 0x4870..0x489c | Checked writeback and loop backedge | 455 / 10.77% |
| 0x2204..0x225b | Checked i32 immediate remainder | 1375 / 32.55% |
| 0x69d..0x704; 0x3c73..0x3caf | Checked additions and shared result tail | 412 / 9.75% |
| Remaining offsets in the matched loop | Predicate handling | 453 / 10.72% |
| Outside the matched loop | Other/unmapped | 55 / 1.30% |

These are locations, not causal cycle percentages or predicted removable time.
1,038 samples fall immediately after `idiv` at +0x2253; sampling skid and dependency
stalls preclude assigning that count solely to division. Remainder is shared
workload work, not an explanation by itself for the Lua gap. Remaining interpreter
cost still includes polling/dispatch, initialization, payload-domain validation and
checked arithmetic. The former duplicate bank-bound comparison is gone; required
guards remain. No division specialization or new execution-validity model is
automatically activated by this result.

### Cancellation-only diagnostic after BO19

At the user's request, temporarily removing only the scalar loop cancellation
poll produces arithmetic medians of 465.0 -> 442.4 us in seven alternating pairs:
median ratio 0.95386 (4.6% less elapsed time), range 0.92461..0.96505. All other
scalar polls and outer cancellation checks remain. The same-image A/A control has
median ratio 0.99531, range 0.96845..1.04597. Unchanged Lua logic also speeds up
in the ablation comparison (paired ratio 0.91325), so this is an observed image
difference, not an isolated atomic-load cost. Code-generation/layout effects and
environmental variation remain possible contributors.

The [diagnostic ledger](bytecode-optimization-plan.md#cancellation-ablation-diagnostic-2026-10-27)
records every Kagari pair, hashes, environment, reproduction, A/A evidence and
restoration. Production source and the default release binary were restored and
the arithmetic checksum check passes. This experiment weakens cancellation and
is not an accepted optimization; it does not change BO19 acceptance or activate
a new implementation phase.

### Abandonment and combined polling diagnostics after BO19

Two further user-requested arithmetic ablations use the same fully checked frozen
baseline, seven alternating process pairs and unchanged workloads. Medians below
are per complete 50,000-iteration workload; reductions use median paired ratios.

| Masked scalar poll | Original us | Experiment us | Paired ratio | Elapsed-time reduction | Pair ratio range |
| --- | ---: | ---: | ---: | ---: | --- |
| Abandonment only | 467.0 | 419.3 | 0.90578 | 9.4% | 0.88615..0.93511 |
| Cancellation and abandonment | 465.6 | 387.9 | 0.83598 | 16.4% | 0.82013..0.85493 |

Cancellation remains enabled in the first variant. Observer and collection-due
checks remain in both, as do the outer driver checks. Removing abandonment also
allows its automatic-collection guard to disappear. These are whole-image timing
differences, not isolated atomic-load costs. The earlier cancellation-only 4.6%
cannot be added to the abandonment result to predict the combined result.
Lua's paired ratios are 1.00879 and 0.91462 respectively, so layout/environment
effects remain an attribution limit, particularly for the combined experiment.
An identical-image A/A control gives Kagari ratio 1.01110 and Lua ratio 1.00667;
it does not isolate layout effects between different images.

The [diagnostic ledger](bytecode-optimization-plan.md#abandonment-and-combined-polling-ablation-2026-10-27)
retains per-pair numbers, exact changes, hashes, environment, commands and restoration.
Neither ablation is an accepted implementation or a change to BO19's production
performance claim; production retains both polling guarantees.
Source and the default release benchmark were restored; the arithmetic checksum
check passes with both guarantees enabled.

## Installation current-cell Mutex measurement (Windows, 2026-11-08)

User-requested diagnosis on `design/runtime-execution-model`, production source
`48d79b2a`. The initial worktree changes were documentation only. This measures
the `Installation.current` lock identified in the [ordinary Call walkthrough](architecture/runtime/calls.md#selection-and-frame-entry).
It is not a production optimization, reload implementation or native-tier change.

### Environment and estimator

Windows 11 Pro 10.0.26300, i9-12900K (16 cores, 24 logical processors),
66,843,692 KiB visible RAM. Rust 1.99.1 (58cf8f9c3, 2026-10-13), Cargo 1.99.1,
LLVM 23.1.1, x86_64-pc-windows-msvc. Runtime workloads use workspace release
defaults/opt-level 3, default Cargo parallelism/target, Kagari source/native and
mlua 0.12.2 with lua54,vendored (lua-src 551.0.2). Execution is interpreter-only;
native preparation/compilation, source preparation, verification, loading, linking
and build time are outside execution timers. GC/cancellation and the remaining
admission checks remain enabled. No diagnostic allocator, profiler, affinity or
performance environment override is used. Processes run sequentially; no builds,
tests or profiling overlap their timed execution. OS background activity and core
placement are not controlled.

For each workload experiment/control, freeze seven alternating process pairs in
advance, three warmups and eleven checked samples per route. Reverse engine and
workload order every two pairs, following the [existing benchmark protocol](../benchmarks/README.md).
Normalize batch durations, take each process's sample median, then report the
median of seven candidate/baseline ratios. Time columns are medians of process
medians, so their quotient need not equal the paired-ratio estimator. Ranges retain
all pairs/outliers and are not confidence intervals. All independent workload
checksums pass. Entry uses batch 1,000; other rows use batch 1.

### Uncontended operation cost

A separate std-only executable models `Mutex<Option<Arc<u64>>>`, with the Arc
allocation outside all timers. It measures the pointer/state operations, not the
actual ProgramDescriptor's graph or full Runtime. Each case executes 2,000,000
operations per cycle, three warmup and eleven measured cycles in each of seven
sequential processes. Alternate forward/reverse case order each cycle/process.
Use optimization barriers on each access/result, independent checksum assertions,
and rustc edition 2024 with opt-level 3. No other thread accesses the cell.

| Operation | Median ns/operation | Process median range |
| --- | ---: | --- |
| plain_live | 0.376 | 0.354..0.415 |
| mutex_live | 9.141 | 8.946..9.189 |
| once_live | 0.397 | 0.369..0.413 |
| plain_capture | 11.489 | 11.372..11.572 |
| mutex_capture | 16.124 | 16.007..16.244 |
| once_capture | 11.523 | 11.472..11.607 |
| mutex_live_minus_plain_live | 8.726 | 8.535..8.823 |
| mutex_capture_minus_plain_capture | 4.586 | 4.512..4.815 |

The lock's incremental cost is about 8.73 ns for a state read, and about 4.59 ns
when added around Arc capture. These are paired per-process differences. A mutex
operation and Arc reference-count operation do not compose as independent additive
timers. The 16.12 ns capture row includes the Arc clone/drop and cannot all be
attributed to locking. A read uses one lock acquisition/release pair. This is
uncontended throughput on this machine, not a latency guarantee under contention.

To reproduce this microbenchmark, save the following as an ignored temporary Rust
file, compile with `rustc --edition=2024 -C opt-level=3 FILE -o IMAGE`, then run
IMAGE with process indices 0 through 6 sequentially. Keep compilation outside
timing. All imports, loop bounds, barriers and case bodies are included:

```rust
use std::{env, hint::black_box, sync::{Arc, Mutex, OnceLock}, time::Instant};

const ITERATIONS: u64 = 2_000_000;

fn timed(mut action: impl FnMut() -> bool) -> (u128, u64) {
    let mut checksum = 0;
    let start = Instant::now();
    for _ in 0..ITERATIONS {
        checksum += u64::from(black_box(action()));
    }
    let ns = start.elapsed().as_nanos();
    assert_eq!(checksum, ITERATIONS);
    (ns, checksum)
}

fn main() {
    let process: usize = env::args().nth(1).unwrap().parse().unwrap();
    let plain = Some(Arc::new(42_u64));
    let locked = Mutex::new(plain.clone());
    let once = OnceLock::new();
    once.set(plain.as_ref().unwrap().clone()).unwrap();
    let cases = ["plain_live", "mutex_live", "once_live", "plain_capture", "mutex_capture", "once_capture"];
    println!("process,phase,sample,case,iterations,ns,checksum");
    for cycle in 0..14 {
        let phase = if cycle < 3 { "warmup" } else { "sample" };
        for ordinal in 0..cases.len() {
            let index = if (cycle + process) % 2 == 0 { ordinal } else { cases.len() - ordinal - 1 };
            let name = cases[index];
            let (ns, checksum) = match name {
                "plain_live" => timed(|| black_box(&plain).is_some()),
                "mutex_live" => timed(|| black_box(&locked).lock().unwrap().is_some()),
                "once_live" => timed(|| black_box(&once).get().is_some()),
                "plain_capture" => timed(|| {
                    let value = black_box(&plain).as_ref().unwrap().clone();
                    black_box(Arc::as_ptr(&value));
                    true
                }),
                "mutex_capture" => timed(|| {
                    let value = black_box(&locked).lock().unwrap().as_ref().unwrap().clone();
                    black_box(Arc::as_ptr(&value));
                    true
                }),
                "once_capture" => timed(|| {
                    let value = black_box(&once).get().unwrap().clone();
                    black_box(Arc::as_ptr(&value));
                    true
                }),
                _ => unreachable!(),
            };
            println!("{process},{phase},{cycle},{name},{ITERATIONS},{ns},{checksum}");
        }
    }
}
```

### First experiment: two separately linked images

Freeze the unchanged production image first. Build a locked control with an unused
`measurement_snapshot: OnceLock<Arc<ProgramDescriptor>>` field in Installation,
initialized with OnceLock::new. Import OnceLock in module.rs/installation.rs.
This keeps the control and experimental Installation layouts equal. The control
retains the original lock paths. The experimental image changes only these reads:

```text
Installation::capture_current:
    if measurement_snapshot has a descriptor:
        return that descriptor's root, cloning its Arc as before
    otherwise run the original locked capture
    store a cloned successful descriptor in measurement_snapshot

ModuleStore::validate_executable_installation:
    retain installation registration/owner checks
    live = measurement_snapshot.get().is_some()
           OR the original locked current.is_some() check
    retain the original handling of a non-live installation
```

The fixed-version process prewarms the snapshot; timed reads avoid the mutex.
Remaining parameter, depth, window, type, GC and other admission work stays in
place. The snapshot deliberately cannot follow reload/close: it is a diagnostic
for fixed-publication fixtures, never a valid production replacement.

Freeze each suite with `uv run python scripts/bench.py freeze --name NAME`, using
`--group forms` and a separate name for forms. After the temporary change, run
`uv run python scripts/bench.py run matched --baseline NAME --runs 7` with the same group; both routes
are interpreter-only. The original and source-form scripts/fixtures are unchanged.

| Workload | Locked us | Frozen-read us | Paired ratio | Pair ratio range |
| --- | ---: | ---: | ---: | --- |
| calls | 5500.100 | 5305.400 | 0.97686 | 0.95390..0.99980 |
| forms_helper | 2674.700 | 2596.700 | 0.97466 | 0.89459..0.99925 |
| forms_host_callback | 3386.700 | 3388.100 | 1.00410 | 0.97608..1.02111 |
| forms_interface | 8972.500 | 8556.800 | 0.94512 | 0.93516..1.03401 |
| forms_shared_generic | 12884.300 | 12166.500 | 0.94406 | 0.91739..0.96379 |

These small Kagari changes cannot be assigned purely to locking: unchanged Lua
logic changes as well. In particular, Lua host_callback changes 442.8 -> 215.5 us,
paired ratio 0.48577. Lua helper changes 111.1 -> 98.6 us, ratio 0.88569.
Different code generation/link layout is a concrete confound. Preserve this first
experiment, but use a separate same-image follow-up for the call-path estimate.

### Identical-image A/A control

Before the follow-up, run the original frozen production image for both roles,
using the same seven-pair original/forms protocol and no build between roles.

| Workload | A us | A us | Paired ratio | Pair ratio range |
| --- | ---: | ---: | ---: | --- |
| arithmetic | 468.400 | 471.300 | 1.00212 | 0.98463..1.91690 |
| calls | 5501.000 | 5504.300 | 0.99698 | 0.96905..1.01863 |
| fibonacci | 12493.900 | 12340.700 | 1.00211 | 0.96059..1.03881 |
| forms_direct | 65.800 | 66.000 | 1.00152 | 0.97710..1.03605 |
| forms_helper | 2683.000 | 2671.500 | 0.99132 | 0.95493..1.04433 |
| forms_host_callback | 3341.400 | 3375.000 | 1.01006 | 0.96202..1.07970 |
| forms_interface | 8982.000 | 9078.200 | 1.00021 | 0.98056..1.05361 |
| forms_shared_generic | 12756.500 | 12906.700 | 1.00240 | 0.99218..1.02634 |

The arithmetic pair range reaches 1.91690 despite its near-one median; that outlier
is retained. A/A checks process-order/environment variability but is not a bound
on separately linked images' layout effects. It does not repair the first
experiment's attribution problem.

### Follow-up: one image, process-selected read mode

Build one switchable executable containing both paths, with the same snapshot
field plus an immutable `measurement_enabled: bool`. Set that flag once when
reserving each Installation, using the presence of the diagnostic environment
variable `KAGARI_MEASURE_CURRENT_SNAPSHOT`. Never read the environment inside a
timed call. Mode selection is additional benchmark-only machinery in both roles.

```text
capture_current:
    if measurement_enabled AND snapshot is initialized:
        return snapshot root with the original Arc clone
    run original locked capture
    if measurement_enabled: initialize snapshot from successful capture

validate_executable_installation:
    live = (measurement_enabled AND snapshot is initialized)
           OR original locked current.is_some()
```

Run the exact same image with the variable absent for the locked role, present
for the frozen-read role. All other inputs/flags are identical. Fix seven
alternating process pairs separately for original and forms, again three warmups
and eleven samples, with the same reverse schedule. Before timing, run both modes
with `--check --interpreter-only` and also with `--source-forms`. Assert exactly
14 processes x 11 execution samples x 2 engines x 7 or 12 workloads, and verify
the image hash after each suite. This follow-up was selected because the earlier
unchanged Lua rows exposed a layout confound, not because a desired speedup was
missed. Neither experiment changes the other one's estimator or samples.

| Workload | Locked us | Frozen-read us | Paired ratio | Pair ratio range |
| --- | ---: | ---: | ---: | --- |
| arithmetic | 466.200 | 462.700 | 0.99955 | 0.90520..1.10017 |
| arrays | 7473.800 | 7364.800 | 0.98963 | 0.93335..1.02006 |
| branches | 879.700 | 885.400 | 0.99908 | 0.98080..1.01958 |
| calls | 5475.700 | 5302.500 | 0.97548 | 0.94617..1.01321 |
| entry | 1.945 | 1.905 | 0.97741 | 0.95782..1.00886 |
| fibonacci | 12551.300 | 12157.600 | 0.96554 | 0.95163..1.04585 |
| maps | 5774.200 | 5704.900 | 0.98800 | 0.93617..1.02019 |
| forms_byte_state | 14198.400 | 13986.600 | 0.98329 | 0.97048..0.99668 |
| forms_capture_cell | 6117.100 | 5965.600 | 0.97981 | 0.95349..0.99128 |
| forms_concrete_generic | 2777.300 | 2646.300 | 0.95298 | 0.88617..1.04991 |
| forms_direct | 67.400 | 67.100 | 0.98822 | 0.96582..1.05085 |
| forms_field | 677.000 | 674.900 | 0.99747 | 0.96220..1.01472 |
| forms_helper | 2698.900 | 2577.900 | 0.95517 | 0.87353..1.00423 |
| forms_host_callback | 3359.900 | 3205.400 | 0.95770 | 0.92365..0.97844 |
| forms_interface | 8998.500 | 8422.700 | 0.93646 | 0.91901..0.98639 |
| forms_native | 3396.800 | 3189.100 | 0.93726 | 0.90151..0.98803 |
| forms_shared_generic | 12864.600 | 11926.600 | 0.93143 | 0.91214..0.94578 |
| forms_string_calls | 6984.000 | 6731.400 | 0.95675 | 0.93754..0.98483 |
| forms_string_constants | 3979.100 | 3881.000 | 0.98123 | 0.94530..1.00068 |

Median paired elapsed-time reductions are calls: 2.45%, forms_helper: 4.48%,
forms_host_callback: 4.23%, forms_interface: 6.35%, forms_shared_generic: 6.86%.
Arithmetic's ratio is 0.99955 and direct's is 0.98822; neither establishes a
meaningful per-instruction lock cost. Lua controls remain much closer to one in
the same image: calls 0.99659, direct 1.00348 and host_callback 1.00624. These
controls support the fixed-image comparison while pair variability remains
visible; no statistical confidence or universal speedup is claimed.

This is the net effect of substituting an immutable snapshot read for the current
lock paths in one fixed-version image. The mode branch, OnceLock read and
compiler/CPU interactions remain; it is not an isolated mutex timer. It removes
reads in all reached capture/liveness paths, not only the three statically
identified acquisitions. No exact dynamic lock-count claim is made.

The ordinary-call workload still amortizes to hundreds of nanoseconds per iteration
(including the call, arithmetic and loop control), and matched
Kagari/Lua calls remain far apart with the frozen path. Lock removal alone cannot
explain or eliminate the observed order-of-magnitude call overhead. Frame
admission, argument/result transfer, metadata/environment work and ownership paths
remain candidates for separate architectural diagnosis, not measured time shares
in this experiment. Contended metadata queries, concurrent multi-Runtime throughput,
reload latency and empty Native bodies were not measured.

### Build provenance, restoration and remaining scope

Build wall times, excluded from execution: initial production 90.946 s (reused
available dependencies), locked-layout control 28.628 s, frozen-read image
28.483 s, switchable image 28.923 s, final production restoration 29.732 s.
Additional suite builds were cache hits. Cargo.lock SHA-256:
b7e97eeadc9e6d58b129b207206e0f1e1d984984802804a56b7cf742fdfa98cd.

| Image | SHA-256 |
| --- | --- |
| production.exe | 075d05795c7e3ce6e94cbabc21e4bb6c0e8fcca24bd4715cea4ced0430e83c64 |
| locked-control.exe | e7d9b281923224e108de0daa5d1e202f9af292b93f6e3a9e7548b80c7321d299 |
| frozen-read.exe | 37dff14559857a0a749d26060d33f245bd575017733b625cdd36c65e4386f95c |
| switchable.exe | 674eebff8b95e0a4a68b110151f5cc5dd0f0177f9878054a4f7b80e8b2c4c323 |
| lock_micro.exe | c7358812c457ad25a84cad5063f97fb4651c7c8d840d5005926f1104761efcf0 |
| restored production | 59d22425df28083831cf6da5511d56b32b7e520e9fd57d288d9750d835cd61c8 |

Restored production source SHA-256:

- [module.rs](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/module.rs): 6b0c35feabc4747af91cbc500e2d8ed4cad126bb77939eb70a9367a30b805242
- [module/installation.rs](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/module/installation.rs): 359ac7217325eb1f33cd6f60668b09db37c68e2bc01919c377d0e07bc4cbcd27

After each temporary experiment, restore module.rs and module/installation.rs
byte-for-byte and rebuild the normal release benchmark. The final production
image passes `--check --interpreter-only` for all original workloads and the
source-form suite. No Rust, Cargo or fixture edits remain. The only retained work
is this report and documentation links/roadmap updates; experimental sources,
images, CSVs and JSON are disposable ignored artifacts. The methods and conclusions
above do not depend on those artifacts remaining available.

Documentation link/content/whitespace and git diff --check validation pass. No
workspace tests or Clippy run is claimed for these discarded experiments. No
reload correctness, production optimization, full CI acceptance or Lua-parity
claim follows from their passing checksums.

## Empty-call attribution (Windows, 2026-11-08)

User-requested diagnosis on production `48d79b2a`, following the
[current-cell lock measurement](#installation-current-cell-mutex-measurement-windows-2026-11-08).
Measure zero-argument, Unit-returning script and host-native functions, rather than
reusing an arithmetic-helper or host-entry result as an empty-call estimate.
The [Call walkthrough](architecture/runtime/calls.md) owns the source-path map;
this report adds measured throughput, scoped times and allocation counts.
No production optimization, public API change or implementation cutover is retained.

### Workload, environment and ordinary throughput

Environment is the same i9-12900K / Windows 11 Pro 10.0.26300 / Rust-Cargo 1.99.1 /
LLVM 23.1.1 / x86_64-pc-windows-msvc machine as the preceding measurement. Use
workspace release defaults/opt-level 3, default target/build parallelism, Kagari
source/native and mlua 0.12.2 with lua54,vendored (lua-src 551.0.2). Execution is
interpreter-only; Native below means a Rust host callback, not script AOT/JIT.
No affinity override, profiler or counting allocator is present in ordinary runs.
Automatic GC, checked operations and cooperative cancellation remain enabled.
Builds/setup and diagnostics do not overlap ordinary execution timing.

Prepare one complete program and one Runtime per process, then reuse them.
Native callback bodies are exactly:

```text
raw:
    NativeBinding::new(Vec::<Codec>::new(), Codec::Value, |_| Ok(Value::Unit))
flat:
    fn flat_empty(_: &mut CallContext<'_>) -> NativeResult<()> { Ok(()) }
owned:
    fn owned_empty(_: &mut NativeContext<'_>, (): ()) -> NativeResult<()> { Ok(()) }
```

Register all three through ModuleBuilder::define_function/bind, with zero parameters
and the default Unit result, then install the module in the engine. The script
fixtures are complete fixed functions, not timed source generation:

```text
use probe::empty::{raw_empty, flat_empty, owned_empty};

pub fn empty() {}

pub fn loop_only(n: i32) -> i32 {
    var i = 0;
    while i < n { i += 1; }
    i
}

pub fn script_calls(n: i32) -> i32 {
    var i = 0;
    while i < n { empty(); i += 1; }
    i
}

pub fn raw_calls(n: i32) -> i32 {
    var i = 0;
    while i < n { raw_empty(); i += 1; }
    i
}

pub fn flat_calls(n: i32) -> i32 {
    var i = 0;
    while i < n { flat_empty(); i += 1; }
    i
}

pub fn owned_calls(n: i32) -> i32 {
    var i = 0;
    while i < n { owned_empty(); i += 1; }
    i
}
```

The matched Lua chunk defines a local empty script function and equivalent while
loops. Its native loop calls `host_empty`, installed by
`lua.create_function(|_, (): ()| Ok(()))`. The three native rows deliberately use
the same Lua operation; their small Lua differences reflect measurement/context,
not distinct native contracts. Neither runtime delegates the loop to Rust.

Loop entries use `execute_typed::<_, i32>(..., (n,), ...)` with n=50,000. The SDK
Value-slice execute route does not implement argument passing; an initial harness
check rejected that route before timing, and the benchmark was corrected to the
supported typed entry. Inner measured callees still have zero arguments. Assert
the returned loop counter equals n; check all warmups and samples independently.
Runtime diagnostic event counts additionally verify 50,000 selections/returns,
so the compiler did not remove the empty calls.

Fix seven fresh sequential processes, three warmups and eleven samples per case.
Reverse case order by process and engine order by sample/process. For each process,
subtract its loop-only sample median from its call-loop median and divide by
50,000. Report the median of those seven differences; ranges are process estimates,
not confidence intervals. This estimates incremental amortized call cost, not
cold latency or an individual invocation's distribution.

| Route | Kagari incremental ns/call | Process range | Lua incremental ns/call |
| --- | ---: | --- | ---: |
| Script empty | 531.22 | 518.90..543.72 | 6.95 |
| Native raw | 661.49 | 647.16..667.02 | 14.94 |
| Native flat CallContext | 638.42 | 617.55..648.13 | 14.53 |
| Native owned NativeContext | 1977.47 | 1930.68..2027.16 | 14.42 |

Loop-only totals are 299.9 us for Kagari and 168.1 us for Lua per 50,000 iterations.
They are subtracted within each process, not pooled across processes. The extra
owned-adapter cost over the flat entry is about 1.34 us per call. A separate
1,000-call host-entry batch gives 2.096 us per Kagari empty entry, including live
lookup, session/root setup, result inspection and cleanup. Its Lua harness includes
table lookup and gives 0.088 us; neither is the internal empty-call measurement.

### Diagnostic timing method and its limits

Use a separately built diagnostic image with execution-diagnostics and its counting
allocator, retaining all original semantics/checks. Temporary RAII probes bracket
the function scopes below. Only one selected stage is timed in a run: other probes
do not read clocks. Reentrant paths are absent from these empty fixtures.

Sample one in 31 entries, recording call count, sampled count and elapsed ns in
fixed thread-local counters. Seven processes, three warmups and eleven measured
iterations per selected stage use n=10,000. Calibrate each process with 100,000
empty probe scopes per cycle, using the same sample period and protocol. Subtract
the process's median empty-scope ns/sample, multiply by actual stage entries/n,
then take process and cross-process medians. Multiple entries, such as two root
registrations, are therefore reported as their aggregate per script iteration.

The final median empty-scope correction is 22.95 ns/sample (process medians 22.60..23.22 ns). Aggregate many samples because Windows Instant observations here are quantized; small corrected scopes remain approximate.

An exploratory pass used a period of 32. Reviewing the two/three-entry driver and
conversion paths exposed deterministic sampling aliasing: every 32nd event can
always select the same half of a two-event pattern. Its timing results are not
used below. A coarse driver follow-up preceded the final full pass. The final
1/31 pass includes all stages in one image and cycles across those patterns;
ordinary throughput and full-count allocation attribution were unaffected.
These are diagnosis corrections, not extra favorable throughput samples.

Windows WPR CPU capture could not enable its performance policy (0xc5585011);
no trace remained active. These measurements are explicit scoped timers, not
sampled CPU stacks or hardware-counter attribution. Clocks, extra TLS/branches,
changed code layout and compiler register allocation perturb the diagnostic
image. Calibration removes its empty-scope timer baseline, not all perturbation.
Do not equate these times to exact production CPU shares or add nested scopes.

### Coarse stages in the final diagnostic image

The following scopes are disjoint within each row's call cycle. RegionCore includes
caller loop/control work and, for script calls, the empty callee's return operation;
it is not pure empty-body arithmetic. DriverPreparation includes action selection,
polling, frame instruction preparation, safepoint and observer checks before region
or native execution. Ordinary script cycles enter the driver/region about twice;
native cycles enter the driver about three times and the script region once.

| Stage, ns per iteration | Script | Native raw | Native flat | Native owned |
| --- | ---: | ---: | ---: | ---: |
| CallPreparation | 386.31 | 389.73 | 386.15 | 416.12 |
| DriverPreparation | 59.41 | 67.98 | 64.23 | 96.18 |
| RegionCore | 88.44 | 53.98 | 53.55 | 60.69 |
| NativeEntry | n/a | 137.52 | 110.94 | 1385.75 |
| NativeReturn | n/a | 111.53 | 106.03 | 123.98 |
| Return | 76.07 | Included in NativeReturn | Included in NativeReturn | Included in NativeReturn |

Diagnostic totals are around 0.61 us per script iteration, 0.71-0.75 us for flat/raw
native, and 2.06 us for owned native, including the loop. They are slower than the
ordinary image, especially for the shortest calls. Summed medians need not equal
the separately timed total exactly; no residual is forced into a named bucket.
The stage comparison identifies preparation as the largest script-call component
and the owned conversion path as the largest added native component.

### Nested call preparation and return

These scopes are included in the coarse stages, not additional costs:

| Included scope | Script ns/iteration | Process range | Included by |
| --- | ---: | --- | --- |
| Selection | 155.05 | 151.23..158.75 | CallPreparation |
| Admission | 197.60 | 192.23..204.62 | CallPreparation |
| Depth | 7.49 | 5.87..9.69 | Admission |
| FrameMetadata | 56.28 | 55.72..63.61 | Admission |
| WindowAllocate | 42.59 | 39.82..46.35 | Admission |
| WindowRetire | 17.02 | 12.77..20.26 | Return |

CallPreparation reads the caller/prepared call, retains required owners, selects
the current target and admits the callee. Selection includes current-version
capture, installation validation, target lookup and publication mapping.
Admission includes argument/entry checks, frame capacity/depth, metadata checks,
window creation and frame publication. WindowAllocate validates source/destination
banks, reserves reusable capacity, initializes slots and publishes dependencies.
It is only part of admission. Return includes window retirement, frame/owner drops,
depth cleanup and caller continuation/result handling.

For script calls, CurrentCapture is about 15 ns per iteration and the two whole
installation-liveness validations aggregate to about 83 ns. The latter includes
installation-table/owner/registration checks, not just Mutex lock/unlock. Comparing
it to the previous 9 ns primitive lock measurement does not make the difference
another lock cost. Other nested scopes overlap those validations.

### Owned Native conversion and allocation origin

The owned adapter's measured scope is about 1.24 us per call. Its nested operations
show why a zero-argument Unit callback is materially more expensive:

| Scope | ns per owned call | Entries per call, excluding host constants | Inclusion |
| --- | ---: | ---: | --- |
| NativeInvoke | 1281.65 | 1 | Inside NativeEntry |
| OwnedAdapter | 1237.24 | 1 | Inside NativeInvoke |
| ConversionContext | 63.95 | 1 | Inside OwnedAdapter |
| CheckRustType | 839.73 | 2 | Inside OwnedAdapter; includes encode check |
| NativeTypeArgument | 679.33 | 2 | Inside CheckRustType |
| RootArguments | 169.20 | 2 | Inside OwnedAdapter |
| EncodeResult | 471.42 | 1 | Inside OwnedAdapter; includes one CheckRustType |

CheckRustType executes twice: once before the callback and once in encode_value.
KagariType's default mapping calls check_declared_type, which obtains a fresh
native_type_argument through resolve_type_arguments/type_arguments. The fixed Unit
mapping therefore traverses the generic scoped-type construction path on every
call. NativeTypeArgument is included in CheckRustType. EncodeResult includes the
second CheckRustType; adding all three rows would double count it.

The [owned invocation](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/native/typed.rs) creates one
RootSet for its values pack, then [FromKagariArguments](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/native/conversion/arguments.rs)
creates another RootSet for decoding. Both packs are empty here. Root creation
allocates an Arc RootLease and later sends a release ID through the
[root table's queue](https://github.com/kagari-lang/kagari/blob/a1eb6919bad6b3b9386508a201670303a403f9fe/crates/kagari-runtime/src/gc/roots.rs). No argument values
need copying, and Vec::new/empty Vec cloning is not the allocation source.

Scoped allocation attribution times no clocks: enable the existing global
allocation counter, count every selected scope, and subtract the raw route's
one-time host-entry conversions from owned totals. Nested allocation scopes are
again overlapping. The measured differences over 50,000 calls are:

| Attribution | Extra requests | Extra requested bytes | Per-call interpretation |
| --- | ---: | ---: | --- |
| Total inside owned invocation | 903,226 | 53,626,000 | 18.06452 requests, 1072.52 bytes |
| Two result mapping checks | 800,000 | 44,800,000 | 16 requests, 896 bytes |
| Two empty root registrations | 100,000 | 5,600,000 | 2 requests, 112 bytes |
| ConversionContext creation | 0 | 0 | 0 requests |

The 16 type-mapping and two root-lease requests are directly attributed. The
remaining 3,226 requests of 1,000 bytes each occur outside those construction
scopes. The source release path sends IDs through mpsc and can allocate; attributing
the entire residual to its queue is a source-based inference, not an allocation
stack trace. Total owned-allocation attribution is inside OwnedAdapter itself.
ConversionContext construction makes no allocation in this empty case.

Raw and flat Native loops have no allocation growth proportional to the number
of inner calls. The script loop has one extra 1,000-byte request in the sampled
count run, not one allocation per invocation. Root queue blocks can cross these
host-call measurement boundaries; raw/flat net-byte differences of +/-1,000 are
not per-call leaks. Each measured ordinary execution also has about 58 fixed host
entry/conversion/root requests; those are excluded by the n=0 or loop control.

All four inner routes have one selection, admission, return and window per call,
zero argument transfers and zero moved bank bytes. They initialize nine scalar
bank bytes per call (payload plus initialized flag). Frame/window allocation events
mean logical window creation, not a System allocator request. These observations
distinguish fixed frame machinery from actual owned-adapter allocation traffic.

### Architectural diagnosis and remaining limits

An empty script call still traverses the complete current-target and frame
admission protocol. Zero arguments do not remove module/metadata/depth/window
preparation. Return and driver transitions remain, while the function does no
business work. Removing the current-cell Mutex alone leaves most of that work.

The owned Native adapter additionally reconstructs the known Rust result mapping
twice and uses persistent root-lease machinery twice for an empty argument pack.
The measured allocation count, about 1.05 KiB of requested Rust bytes per call and
roughly 1.34 us extra ordinary cost over flat Native identify a separate boundary
defect to review. This is not evidence that all Native registration forms allocate
per call, nor that a script GC object is created for each Unit result.

Future refactoring should distinguish immutable callable/type preparation from
per-invocation dynamic authority, and frame-scoped protection from escaping host
retention. Any replacement must preserve reload selection, scoped loans, GC roots,
checked results, cancellation, trap/effect order and cleanup. No check is removed
by this diagnosis, and no speedup for a proposed replacement is asserted.

This is a warmed, synchronous, non-generic, zero-argument/Unit case. Cold entry,
managed arguments/results, reentry, traps, async suspension, contention and
cross-thread/multi-Runtime throughput need their own bounded evidence. The probe's
exact results are not a universal function-call cost.

### Reproduction and restoration

The temporary probe was an example in the historical `kagari-lua-benchmark` package.
Build ordinary with `cargo build --release --locked -p kagari-lua-benchmark
--example empty_call_probe`; diagnostics add `--features diagnostics`. The example
registers the callbacks above and loads the complete fixture. For ordinary runs,
use the protocol above and Rust Instant around the execution only. For timing,
add the listed RAII scope probes and a thread-local selected-stage recorder; the
essential algorithm is:

```text
enter(stage):
    if stage is not selected: return inactive guard
    increment stage call count
    if count mod 31 != 0: return inactive guard
    return guard with Instant::now()

drop(active guard):
    elapsed = start.elapsed()       // Before updating counters.
    add elapsed and one sample to fixed thread-local counters

corrected ns per iteration =
    (sum_elapsed / samples - empty_scope_baseline) * calls / n
```

Guard construction is before a scoped function's locals so it drops after their
cleanup. For DriverPreparation, start at each drive loop and drop before
finish_native_return, start_native_entry or execute_region. RegionCore covers
execute_admitted_region and excludes complete_transition. Scope owners are
[frame calls/admission](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/frame/admission.rs),
[selection](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/module/dispatch.rs),
[frame storage](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/frame/values.rs),
[returns](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/frame/returns.rs),
[Native entry](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/frame/native.rs),
[Native binding](../crates/kagari-runtime/src/native/binding.rs),
[conversion](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/native/conversion/context.rs),
[type preparation](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/native/context/enums.rs),
[driver](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-vm/src/executor/driver.rs) and
[cursor](https://github.com/kagari-lang/kagari/blob/48d79b2a20a304f087aab375e79258684b17f0b4/crates/kagari-runtime/src/frame/cursor.rs).

| Image | SHA-256 |
| --- | --- |
| Ordinary empty probe | 324149d3770cb1d9ff1289d950d6a73f85b1def3c5294c3b73288b7547b7c54a |
| Fine diagnostic / allocation scope image | 609971228a824c56a979a1509f63913d51d2263b540191cd5be51fa0bb741e2f |
| Final 1/31 diagnostic | f0497451bd8941c925593e84ed7843c63356182cd3e552a9e4a600713cd1896b |
| Restored production benchmark | fc38605b449791d5c7e84e4ed3003fe0e64e1faba4fead8cba819974c3ce53e9 |

Temporary Runtime/VM diagnostic builds used the same workspace profile. The final
production restoration build took 32.440 s, outside execution timers.
No dependency or Cargo configuration change was needed.

Restore all 18 instrumented Runtime/VM source files byte-for-byte and remove the
temporary diagnostic module/example/fixtures after archiving the measurements.
Rebuild the normal release benchmark; all original and source-form checksum
checks pass. Only documentation remains changed. Relative links, content/fences,
whitespace, source restoration hashes, complete sample matrices and git diff
--check pass. No workspace test/Clippy or full CI acceptance is claimed for
discarded diagnostic code; no production code was committed.


## Shared Program and prepared reload acceptance (Windows, 2026-11-09)

The MS00-MS05 migration shares immutable products and optional MIR, prepares source
updates outside Runtime, and installs final current/retained call bindings under
Runtime-owned publication. The [ownership map](architecture/runtime.md) and
[reload sequence](architecture/runtime/reload.md) own the lasting implementation;
the completed phase ledger is in Git history. This is a bounded synthetic acceptance,
not a production player-capacity estimate, universal call speedup or R13 completion.

### Environment, frozen workload and gates

Baseline: MS00 commit `25aace9e`, executable production `1d66c45a` plus the checked-in
storage probe. Candidate: MS01-MS04 through `95f02e6a` plus MS05's local cold Native
validation repair and probe/document changes. Windows 10 Pro 10.0.19045,
i7-10700F (16 logical CPUs), 67,017,248 KiB visible RAM, x86_64-pc-windows-msvc;
rustc 1.99.1 (58cf8f9c3, LLVM 23.1.1), Cargo 1.99.1. Workspace release defaults,
opt-level 3, default Cargo target/parallelism; SDK source/native and vendored
Lua 5.4.9 through the locked mlua/lua-src dependencies. Build caches are warm where
available; fresh process/state and three warmups precede eleven measured lifecycles.
All benchmark processes are serial, with no overlapping builds/tests/measurements.
Desktop background activity and CPU frequency/placement are not controlled.

`runtime_storage --sharing N F DOMAIN INPUT` prepares one product outside N
simultaneously retained Runtime lifecycles. F=0 uses the tiny control; F=32/128
uses the fixed struct/trait/static/generic fixture plus generated scalar functions.
All seven cases below are frozen in this order for ordinary timing and separate
allocation builds. The fresh-domain empty phase constructs/drops a default engine
per recipient and includes provider preparation. It is not pure Runtime creation.
The corrected domain counter reads the recipient host definition scope; the old
counter read the product scope, which no longer denotes the recipient after the
identity-admission migration. One cold metadata snapshot per recipient changes no
script workload. Root backing counts are one in all cases; fresh recipients have
N distinct local domains, shared recipients one provider domain. Source/native
contracts and shared recipe ownership are also checked at their semantic owners.

Frozen gates are all required: one immutable code/recipe backing per product;
at least 50% reduction in marginal load-retained bytes and in the large/fresh
32-player cases; load medians at most 75% of baseline for 32 ordinary/large players;
tiny shared empty Runtime time at most 110%; every current-call paired-median ratio
at most 1.05. Stable requested-byte counts establish memory gates, not RSS proxies.
A setup timing crossing its limit within observed variation requires a second
complete serial timing series; disagreeing runs are inconclusive. The first
candidate series has a large-case 1,229.076 ms outlier and variable tiny-empty
samples, so all seven timing cases are repeated without filtering any outlier.
Both complete series pass the frozen median gates. No threshold is relaxed.

### Shared and local requested memory

Allocation builds count Rust requests, cumulative requested bytes and live requested
bytes; they do not measure allocator capacity, process RSS, native mappings or peak.
Engine/checked inputs and the one shared product are held outside recipient snapshots.
Each player checks return values and its independent static increment. All eleven
load-retained samples are identical per case and every warmed enclosing lifecycle
balances to zero. Pre-reserved vector/set buffers are outside phase snapshots but
freed during teardown, so printed phase deltas alone need not sum to zero.

| N / extra functions / domain / input | Baseline load live bytes | Candidate load live bytes | Reduction | Candidate load requests / cumulative bytes |
| --- | ---: | ---: | ---: | ---: |
| 1 / 32 / shared / bytecode | 13,335,904 | 2,280,926 | 82.90% | 204,063 / 24,005,412 |
| 32 / 32 / shared / bytecode | 426,748,928 | 72,989,632 | 82.90% | 6,529,984 / 768,172,672 |
| 128 / 32 / shared / bytecode | 1,706,995,712 | 291,958,528 | 82.90% | 26,121,216 / 3,072,711,168 |
| 32 / 0 / shared / bytecode | 410,915,232 | 71,467,360 | 82.61% | 6,483,360 / 759,867,584 |
| 32 / 128 / shared / bytecode | 475,100,608 | 77,815,744 | 83.62% | 6,628,768 / 791,204,224 |
| 32 / 32 / fresh / bytecode | 428,487,296 | 73,175,808 | 82.92% | 6,531,264 / 768,505,088 |
| 32 / 32 / shared / mir | 426,748,928 | 72,989,632 | 82.90% | 6,530,016 / 768,173,184 |

Marginal load-retained cost `(load(128)-load(32))/96` is 2,280,926 bytes/player
versus 13,335,904 baseline; limit 6,667,952. Large/fresh limits are 237,550,304 /
214,243,648 bytes. Optional MIR changes no per-player load-retained bytes.
Fresh-engine empty-phase request totals vary slightly; they are not invariant
load counts and are not used as a memory gate.

Separate diagnostic snapshots of one warmed ordinary player attribute local
requested bytes as follows. The stage row includes its dispatch/routes subsets;
these rows must not be added twice. Small remaining load allocations lie outside
these selected snapshots. Diagnostic execution time is not ordinary timing.

| Preparation owner/boundary | Requests | Cumulative bytes | Net live bytes |
| --- | ---: | ---: | ---: |
| Native/identity link | 41,213 | 7,304,289 | 204,048 |
| Staged records/state, including next two rows | 114,497 | 8,985,896 | 1,747,876 |
| Dispatch/declaration index subset | 104,224 | 8,165,729 | 1,018,142 |
| Route/final selection subset | 1,007 | 72,812 | 66,416 |
| Closed Native signatures | 8,009 | 495,180 | 310,284 |
| Linked function call/layout views | 45 | 3,600 | 1,864 |
| Publication net after displaced views drop | 19 | 18,460 | 10,596 |

Product preparation over held engine/checked inputs retains an incremental
7,552,986 bytes without MIR / 11,957,974 with MIR (cumulative requests 544,628,958 /
544,473,398 bytes). These are incremental preparation allocations, not the full
transitive product size: already held source/definition backings are excluded.
First load retains another 359,229 shared/domain warm bytes; subsequent lifecycles
retain zero beyond their local teardown. These counts include shared caches and
append-only identity-domain growth, not exclusively Program payload. Native pages
are outside this accounting; actual Cranelift page sharing and last-recipient release
are independently asserted, not inferred from these byte counts.

Attribution snapshots use the existing thread-local counting allocator around
`link_program`, `stage_verified_program`, `PublicationDispatch::prepare`,
`bind_members`, closed-signature preparation, `link_execution` and commit after
old view release. The shared product uses an outer `measure` around engine.prepare;
first-load cache retention uses the enclosing lifecycle count. Three warm lifecycles
and eleven samples use the identical fixed workload. All temporary instrumentation
is removed and each affected source restored byte-for-byte before normal checks.

### Preparation and setup timing

| N / extra functions / domain / input | Baseline load ms | Candidate series 1 ms | Candidate series 2 ms (min-max) |
| --- | ---: | ---: | ---: |
| 1 / 32 / shared / bytecode | 42.954 | 23.365 | 23.087 (22.326-29.989) |
| 32 / 32 / shared / bytecode | 1417.558 | 796.606 | 813.645 (773.175-852.033) |
| 128 / 32 / shared / bytecode | 5756.381 | 3217.202 | 3175.501 (3087.160-3381.591) |
| 32 / 0 / shared / bytecode | 1360.255 | 782.989 | 782.920 (753.679-863.622) |
| 32 / 128 / shared / bytecode | 1537.477 | 797.838 | 797.767 (790.877-855.201) |
| 32 / 32 / fresh / bytecode | 1432.275 | 805.405 | 786.556 (776.059-836.281) |
| 32 / 32 / shared / mir | 1431.042 | 782.663 | 782.951 (772.496-825.997) |

32-player ordinary/large load limits: 1063.169 / 1153.107 ms. Tiny shared empty
Runtime total: baseline 0.3239 ms; series 1/2 0.3162/0.3272 ms; limit 0.35629 ms.

The initial candidate fails: 5,988.913 ms ordinary 32-player load (183.363 ms
single player). Temporary phase timing attributes about 81.37 ms per Native-link
pass to required-catalog validation; staging and precommit both validate. Product
IDs made a linear search adopt unrelated full contracts repeatedly. Filtering by
checked declaration identity (necessary type name/kind before full equality), then
reusing successful validation for exact immutable catalog-map identities within
one pass, fixes that local cold defect. Registry owns all keyed Arcs; a fresh set
is used for every product/recipient/staging/revalidation pass. Exact contract,
provider, binding, signature and installed-module checks remain. There is no
persistent authority cache, execution lookup, full-image remap or weakened gate.

### Current calls and retained old work

MS00 unchanged-image A/A controls use seven alternating pairs, three warmups
and eleven measured samples per process; every selected median pair ratio is 0.9716-1.0180, inside
0.95-1.05. Reuse that unchanged-image stability evidence. Candidate comparisons
again use seven alternating process pairs, unchanged inputs/size/batch/checksum,
matched machine/toolchain/features/lockfile and separate setup. Gate is the median
of seven pair ratios, not an average across routes or pooled individual samples.

The strict driver initially rejects the changed harness digest. Exact source
reconstruction from MS00 `25aace9e` verifies only API adaptations: SDK product
renaming, InstalledProgram naming, and the native prepare/install branch excluded
by interpreter-only mode. Workload fixtures/loops/timers/checksums are unchanged.
A disposable adapter accepts only these exact digest pairs under interpreter-only
mode, records that audit, and delegates every other metadata/binary/sample/order/
checksum check to the unchanged validator. Frozen images/reports are unmodified;
the general benchmark validator is not relaxed. The full harnesses are not claimed
to be byte-identical. Audited original/candidate digest pairs:

- original: `cbe3cd56a118fcca729ecdbdfaf09291fbb6f73a31d1ee19a8d80e01b644b57d` / `7915c88998ddbdf8a2b2a8c3a1173ee87380f44b888b07f6fe16c4bbf24d5718`.
- forms: `38a7c148386d55a90a6c8aa2e632552d8cf632fb527db739db927b58a003889b` / `5f946c8933b402bf9635bda0b06f83ac013db510be2992c53d8fd9c002e7fa7e`.

| Route | Baseline median ms | Candidate median ms | Median pair ratio | Pair ratio min-max | A/A median |
| --- | ---: | ---: | ---: | ---: | ---: |
| calls | 8.5385 | 6.9425 | 0.81734 | 0.73515-0.83998 | 0.98235 |
| forms_byte_state | 21.6137 | 20.5137 | 0.95289 | 0.93215-0.96483 | 1.00324 |
| forms_capture_cell | 9.7381 | 10.1000 | 1.03838 | 0.98868-1.05424 | 1.01804 |
| forms_concrete_generic | 4.2537 | 3.5722 | 0.83856 | 0.81149-0.91120 | 0.99927 |
| forms_direct | 0.0998 | 0.0983 | 0.98195 | 0.90516-1.58889 | 1.00101 |
| forms_field | 1.0576 | 1.0791 | 1.02236 | 0.92010-1.05814 | 0.99172 |
| forms_helper | 4.1354 | 3.4351 | 0.84291 | 0.72811-1.07243 | 0.99121 |
| forms_host_callback | 4.9875 | 4.2822 | 0.85730 | 0.83877-0.89658 | 1.01205 |
| forms_interface | 12.5495 | 10.8375 | 0.86910 | 0.82985-0.88264 | 1.01632 |
| forms_native | 5.0054 | 4.2522 | 0.85783 | 0.84210-0.95498 | 0.99628 |
| forms_shared_generic | 18.2471 | 14.7407 | 0.80597 | 0.71202-0.82745 | 0.99953 |
| forms_string_calls | 10.6570 | 9.1314 | 0.85712 | 0.84530-0.85937 | 0.99520 |
| forms_string_constants | 5.9730 | 5.2337 | 0.86267 | 0.84728-0.89547 | 0.97164 |

All thirteen routes pass 1.05. Capture-cell and field have small measured increases;
no every-route speedup is claimed. Ordinary frame/window transfer, roots, interface
selection and typed Native conversions remain outside reload-specific selection.
Source inspection separately confirms ordinary Direct uses its final generational
entry without a current-cell lock/revision comparison/retired-table lookup/solver
or unused mapping clone. Host live bindings and generic/interface operations have
their documented distinct checked paths; Arc ownership is not zero total call cost.

Seven additional sequential `runtime_storage --reload` processes run five checked
5000-helper workloads, each with three warmups/eleven samples. The fresh candidate,
current while old closure alive, old closure and current after collection are distinct
rows. The old closure keeps its +10 body while helper changes +1 to +2. Drop+GC
must remove its old ModuleKey, changing records 78 to 39. The fixture has no static
provenance that would independently retain A; it does not establish R13 reclamation.
Rows include their actual host entry/conversion and are not pure lookup nanoseconds.

| Reload route | Median process ms | Process median min-max ms |
| --- | ---: | ---: |
| reload_current_fresh | 3.3529 | 3.3171-3.3840 |
| reload_retained_before | 3.3501 | 3.3072-3.9862 |
| reload_current_old_alive | 3.3554 | 3.3361-5.4824 |
| reload_retained_after | 3.3089 | 3.2883-3.4387 |
| reload_current_old_collected | 3.3683 | 3.3200-3.5317 |

Separate cold setup, in milliseconds (median process; min-max):

- original_prepare_ns: 822.383 (794.872-901.491).
- candidate_prepare_ns: 801.645 (783.716-876.475).
- compatibility_ns: 94.477 (89.198-105.785).
- fresh_load_ns: 24.521 (22.988-26.898).
- publication_ns: 137.273 (130.757-188.684).

### Reproduction and acceptance limits

Use the original runner at the historical revisions above for these saved
images. The Compact `--sharing` probe has separate link and actor boundaries,
and Compact `--reload` times release of the retained script edge. The historical
MIR and old-collected rows require the original runner.

Build ordinary and allocation storage executables separately and save each before
the other build. Run the seven-case order above without overlaps, then repeat the
ordinary timing series. Use `--features diagnostics` only for allocation evidence.
Run the ordinary `--reload` probe in seven serial processes. Historical calls/forms commands:
`scripts/benchmark_lua.py --workload calls --runs 7 --baseline-executable BASELINE`
and `--source-forms --runs 7 --baseline-executable BASELINE`, with the strict exact
API-adaptation audit described above for these historical images. A new baseline
must be frozen before future harness changes; altered inputs/checksums/configuration
are not covered by this historical audit. No outlier removal or gate relaxation.

| Saved image | SHA-256 |
| --- | --- |
| MS00 calls/forms | 1a9fdce6c5a4a49b2f1bb0f92bcb754782345f27792c4813980a51a2a614b516 |
| MS05 storage ordinary | 3a07223c9cae9f29362be79e94eac9218868d2d7da5641946dd1c3de0f8d83e9 |
| MS05 storage allocation | e8a40fafe60d5d3ad2ad70e212627fc2de5e4039b58a62edf1eb6bbe1301939e |
| MS00 storage ordinary | 94307c1a073165a60e567454d6081c356d2730954e8526c3b3179125b7666897 |
| MS00 storage allocation | da4122106eae3797257a0788057fdf9d554f1902e1df2af7e4e492b17a059c2c |
| MS05 calls/forms | 3c49d11295cfbcf56c79be7e05716d2085696a51e98709b6f17a4d829cfd4a60 |

Final storage/main build wall time 5.022 s; separate allocation build 52.316 s;
diagnostic attribution build 51.78 s, all outside execution timers. Raw logs/reports
remain disposable under ignored target; this section retains methods/results/limits.

Thirteen focused final tests pass for the changed Native linking/provider/source-free
boundaries, detached distribution, retained generic reload and real-Cranelift two-player
source/encoded-MIR scenario. Earlier unchanged phase evidence covers cancellation,
loans/reentry, whole-stack resume, stale/foreign handles and cleanup. Structure,
Rust fmt, workspace all-target Clippy and diff/link checks pass. Full-workspace tests
and exhaustive feature/backend/platform matrices remain CI-only and unrun locally.
Shared products do not bound retained revision count; actual long-lived roots and
inherited static/type provenance can retain whole versions. No production capacity,
RSS/peak, native continuation/deoptimization or type/code split result is claimed.


## Runtime-owned publication and lock removal (Windows, 2026-11-09)

### Scope and environment

User-requested comparison of the Runtime lock-removal commit: baseline
`6cab2a83` (prepared final calls, installation-owned current Mutex) versus its
immediate successor `c2980dd0` (Runtime-owned exclusive publication). Both precede
the later Native-validation acceptance work and `dcf090ea` identity-scope repairs.
This measures the complete `c2980dd0` change, including activation admission reuse
and avoiding unused publication-mapping clones in ordinary Direct calls. It does
not isolate the machine cost of Mutex lock/unlock; the earlier
[current-cell experiment](#installation-current-cell-mutex-measurement-windows-2026-11-08)
answers that narrower question with different mechanisms and assumptions.

Windows 11 Pro 10.0.26300, i9-12900K, 24 logical CPUs, 66,843,692 KiB visible RAM;
rustc 1.99.1 (58cf8f9c3, LLVM 23.1.1), Cargo 1.99.1,
`x86_64-pc-windows-msvc`. Workspace release defaults, opt-level 3, default Cargo
target and parallelism. SDK source/native and mlua 0.12.2 `lua54,vendored` are
compiled, but JIT preparation/execution is disabled. Lua is PUC 5.4.9. No profiler,
counting allocator, forced GC policy or compiler flag override is introduced.
Desktop background activity, CPU frequency and core placement are uncontrolled.
These measurements use a different machine from the preceding MS00-MS05 acceptance
record; do not compare their absolute timings as a before/after series.

A detached worktree builds both revisions sequentially at the same source path.
The main working tree remains at `dcf090ea`; no production source is instrumented.
The harness, fixtures, Cargo manifests/lock and benchmark scripts are unchanged
between the measured revisions. The dependency cache is reused where available;
the isolated worktree's first release build takes 111.011 s, the candidate build
28.778 s; cached forms builds take 0.361/0.365 s. All builds finish before their
execution series and are excluded from the execution timers. An initial launch
from the main checkout was stopped during setup and contributes no comparison data.

### Protocol and results

Use the existing [comparison driver](../benchmarks/tools/matched.py) and
[strict evidence validator](../benchmarks/tools/results.py) unchanged. Freeze one
checked baseline process for each suite, then run seven baseline/candidate pairs
per suite, alternating which image runs first. Workload/engine reversal changes
every two pairs. Each process creates fresh engine/Runtime state, prepares its
workload outside execution timing, performs three warmups and eleven measured
samples, and verifies results outside the timer. Processes and suites run serially;
no build, test or other measurement overlaps them. Default execution GC remains
part of each workload. Native rows run host callbacks through the interpreter;
they are not JIT results.

All 19 selected scenarios pass their independent checksums on both images. The
28 paired processes contain 5,852 checked execution samples across both engines;
all sample/configuration/order/binary-hash/workload-hash validation passes.
Compilation, linking and other setup rows remain separate diagnostic samples;
they do not establish a controlled startup speedup.

Times below are microseconds per complete workload, except `entry`, normalized to
one host invocation from its 1,000-call batch. Workload sizes remain frozen:
50,000 arithmetic iterations, 30,000 branches, 10,000 helper calls, Fibonacci(20),
2,000 array elements, 1,000 map keys and 5,000 iterations for every forms row.
Before/after values are medians of seven process sample medians. The ratio is the
median of seven paired candidate/baseline ratios, so it need not equal the ratio
of the displayed medians. Min-max is the observed pair range, not a confidence
interval. The last column is the unchanged Lua workload's diagnostic pair ratio;
it is not used to normalize Kagari timings.

| Workload | Before us | After us | After/before | Pair min-max | Lua after/before |
| --- | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 465.400 | 466.100 | 0.99935 | 0.96412-1.10219 | 1.04642 |
| arrays | 6973.100 | 6178.000 | 0.88159 | 0.86755-0.90637 | 0.93432 |
| branches | 871.300 | 860.800 | 0.99147 | 0.97483-1.01102 | 0.98213 |
| calls | 4675.500 | 3764.300 | 0.80865 | 0.77251-0.85999 | 0.98452 |
| entry | 1.885 | 1.758 | 0.93289 | 0.89035-0.96025 | 0.85859 |
| fibonacci | 10972.200 | 8896.000 | 0.81148 | 0.80179-0.82601 | 0.94880 |
| maps | 5445.400 | 5031.100 | 0.90073 | 0.82807-0.95427 | 0.94881 |
| forms_byte_state | 13292.500 | 12006.000 | 0.91010 | 0.88325-0.92262 | 1.04003 |
| forms_capture_cell | 5987.300 | 5556.700 | 0.92705 | 0.90665-0.95671 | 0.98686 |
| forms_concrete_generic | 2384.600 | 1928.300 | 0.82165 | 0.77560-0.83272 | 0.99906 |
| forms_direct | 66.400 | 64.400 | 0.97765 | 0.94239-1.02333 | 1.03025 |
| forms_field | 694.600 | 676.600 | 0.99252 | 0.93636-1.13418 | 1.04330 |
| forms_helper | 2302.400 | 1841.300 | 0.80816 | 0.75907-0.82446 | 0.95559 |
| forms_host_callback | 2971.800 | 2523.700 | 0.84922 | 0.82059-0.88648 | 1.00043 |
| forms_interface | 8357.100 | 6832.900 | 0.81744 | 0.79507-0.86093 | 0.99421 |
| forms_native | 2966.100 | 2512.500 | 0.84942 | 0.82292-0.86238 | 0.96800 |
| forms_shared_generic | 11795.500 | 9508.900 | 0.81107 | 0.77371-0.84207 | 0.98041 |
| forms_string_calls | 6386.900 | 5300.500 | 0.84147 | 0.80704-0.86005 | 0.97984 |
| forms_string_constants | 3674.100 | 3164.700 | 0.86622 | 0.85736-0.89545 | 0.98753 |

Ordinary 10,000-call workload time decreases 19.14%; the forms helper decreases
19.18%, matched host callbacks 15.08%, interface calls 18.26%, shared generic calls
18.89%, and recursive Fibonacci 18.85%. Arrays/maps decrease 11.84%/9.93% in their
complete mixed workloads. Arithmetic is effectively unchanged (ratio 0.99935);
small branch/direct/field differences do not establish specific improvements.
All 19 Kagari rows satisfy the existing 1.05 regression threshold for this series.

This pattern is consistent with the changed call path: admitted synchronous
execution reuses installation authority instead of repeating current-cell liveness
lookups, and ordinary Direct calls avoid copying unused binder transport metadata.
The data does not separate those mechanisms or show that all saved time was lock
cost. Unchanged Lua shifts across images, especially entry (ratio 0.85859), arrays
(0.93432) and Fibonacci (0.94880), demonstrating image/layout or environmental
sensitivity. Source inspection and the unchanged arithmetic control support the
call-path interpretation, but no causal percentage is assigned to each change.
The matched Lua host-callback row is nearly unchanged (1.00043). Do not claim every
route improves by 19%, an isolated empty-call latency or general Lua parity.

### Reproduction and evidence limits

Historical commands from one detached worktree, using an absolute freeze destination outside it:

```text
git checkout --detach 6cab2a83
uv run python scripts/benchmark_lua.py --interpreter-only --freeze-baseline BASELINE.exe
uv run python scripts/benchmark_lua.py --source-forms --freeze-baseline BASELINE.exe
git checkout --detach c2980dd0
uv run python scripts/benchmark_lua.py --interpreter-only --runs 7 --baseline-executable BASELINE.exe
uv run python scripts/benchmark_lua.py --source-forms --runs 7 --baseline-executable BASELINE.exe
uv run python scripts/check_benchmark.py ORIGINAL_PAIRED_RESULTS.json
uv run python scripts/check_benchmark.py FORMS_PAIRED_RESULTS.json
```

| Evidence | SHA-256 |
| --- | --- |
| Baseline release image | `21f6d2fc778defd3c238fb2276ca2261b83957427fd6820782280062bdce0a84` |
| Candidate release image | `99bf6dc2581453f0800b7a822b93a849d188f3a281cc3d8438de5c3521db1ae2` |
| Original harness/fixtures | `0d1e838cc1366c9ef45678242309d9605c3f7b930a26067e59b78b7566bca25b` |
| Forms harness/fixtures | `5f946c8933b402bf9635bda0b06f83ac013db510be2992c53d8fd9c002e7fa7e` |
| Cargo.lock | `b7e97eeadc9e6d58b129b207206e0f1e1d984984802804a56b7cf742fdfa98cd` |

Raw samples, frozen reports, image snapshots and validated summaries are disposable
under ignored target; this record retains methods, results and limits. These
benchmarks establish measured behavior only for their checked inputs; the historical
revisions' other language failures are not repaired or timed by this comparison.
No new memory/GC-pause, actual-native, hot-reload lifecycle or full CI acceptance is
claimed. Retained changes are documentation only, with content/link/diff checks;
no production implementation or further optimization is included.

## Explicit scalar source generation (Windows, 2026-11-10)

Compare the ordinary interpreter at `de8c8804` against the same base plus the
explicit scalar-generation working-tree change. The baseline had only the two
pending design-document edits, with no Rust changes. The candidate replaces the
three catalog macro consumers with committed-source regions, moves the enum and
loop to their actual owners, and omits identity casts/redundant bindings exposed
by Clippy on the expanded source. Numeric helpers, variant order, polling, frame
layout and canonical bytecode remain unchanged. The profiling-only benchmark
import follows the moved enum; measured harness, fixtures and driver are unchanged.
The [scalar guide](architecture/runtime/scalar-execution.md) owns the mechanism.
This image comparison precedes the later named ScalarFailure/thiserror follow-up;
that error-representation change has no separate performance measurement here.

Environment: Windows 11 Pro 10.0.26300, i9-12900K, 24 logical CPUs,
66,843,692 KiB visible RAM; rustc 1.99.1 (58cf8f9c3, LLVM 23.1.1), Cargo 1.99.1,
`x86_64-pc-windows-msvc`. Workspace release defaults, opt-level 3, default Cargo
target/parallelism; SDK source/native and mlua lua54,vendored features. JIT is
disabled for preparation and execution. Both images use ordinary GC policy, no
instrumentation, and no compiler/environment overrides. CPU affinity/frequency
and desktop background activity are uncontrolled.

Reuse the existing original-seven driver: seven alternating baseline/candidate
pairs, three warmups and eleven samples per process. Fresh engine/Runtime state
per process; setup/checksum validation is outside execution timing. No tests,
builds or other measurements overlap the paired run. Builds reuse available Cargo
caches and finish before execution: baseline cached build 0.560 s, candidate
incremental release build 28.486 s. These are setup observations, not a compile-time
comparison. All 14 processes pass their independent checksums. The unchanged
strict paired validator accepts 2,156 execution samples (both engines) within
2,940 total raw rows and all seven existing 1.05 regression gates.

Times are microseconds per complete workload, except entry, normalized to one
host invocation from its 1,000-call batch. Sizes are unchanged: 50,000 arithmetic
iterations, 30,000 branches, 10,000 helper calls, Fibonacci(20), 2,000 array elements
and 1,000 map keys. Before/after columns are medians of seven process medians;
ratios are medians of seven paired ratios and need not equal their quotient.
Ranges are observed pair ranges, not confidence intervals.

| Workload | Before us | After us | After/before | Pair min-max | Unchanged Lua ratio |
| --- | ---: | ---: | ---: | ---: | ---: |
| arithmetic | 459.500 | 463.100 | 1.01435 | 0.96366-1.05518 | 0.87236 |
| branches | 864.300 | 858.000 | 0.99237 | 0.98937-1.01215 | 0.98039 |
| calls | 3889.200 | 3822.100 | 0.99062 | 0.96927-1.00529 | 0.94197 |
| entry | 1.7747 | 1.7825 | 0.99751 | 0.96820-1.04715 | 1.04611 |
| fibonacci | 9135.600 | 9058.300 | 0.99482 | 0.97991-1.03068 | 0.97391 |
| arrays | 6228.100 | 6118.800 | 0.98245 | 0.95873-0.99969 | 0.93054 |
| maps | 4961.500 | 4896.000 | 0.98918 | 0.95836-1.02151 | 0.93962 |

Kagari paired medians change -1.75% to +1.44%. This establishes no material
regression under the existing gate for this series, not a speedup or instruction-
level equivalence proof. Unchanged Lua arithmetic shifts by about -12.76%, and
several other Lua rows shift too; image/layout/environment effects prevent causal
claims about small changes. Do not normalize Kagari by Lua. One arithmetic pair
exceeds 1.05 while its seven-pair median passes; preserve the complete series.
No new memory/GC pause, floating-point timing matrix, actual-native, hot-reload
performance or full CI result is established.

Current procedure: freeze the unmodified base, then apply the migration and compare:

```text
uv run python scripts/bench.py freeze --name scalar-generation-before
uv run python scripts/bench.py run matched --runs 7 --baseline scalar-generation-before
uv run python scripts/bench.py gates target/bench/runs/PAIRED_RUN/results.json
```

The workload SHA-256 is
`7915c88998ddbdf8a2b2a8c3a1173ee87380f44b888b07f6fe16c4bbf24d5718`;
Cargo.lock is `b7e97eeadc9e6d58b129b207206e0f1e1d984984802804a56b7cf742fdfa98cd`.
Baseline image SHA-256 is
`c860c5ce590bcab9e050d72d4cce7761b382a00cba4cbe9755a5c4afde3645be`;
candidate is `e53f95037d8dedfd5012e9a6f769c6830e18d29d078fa96fd6435ddcc55684a8`.
Raw evidence and frozen images under ignored target are disposable; the tracked
record retains method, results and limits.

## RR04 scalar self-tail execution (macOS, 2026-11-14)

The owning [execution fixture](../crates/kagari-runtime/tests/fixtures/execution/self-tail.kgr)
and [ordinary timing control](https://github.com/kagari-lang/kagari/blob/4c18a99a7bdefe8bf3e013e69feb5a9a60700566/crates/kagari-runtime/src/interpreter_tests/execution/tail/timings.rs)
compare positive triangular sums by verified self-tail replacement, an explicit
loop and ordinary non-tail recursion. Arguments/results are checked independently;
the fixture's checked-trap and lifecycle tests own preservation outside these
non-overflowing inputs. This measures the same numeric inputs, not a general
reassociation of checked arithmetic or an alternative language semantics.

Rust 1.99.1 (58cf8f9c3, LLVM 23.1.1), aarch64-apple-darwin, Apple M1 Max/32 GiB,
macOS 26.6.2 (25G83); ordinary workspace release profile, default features,
target and Cargo parallelism, warm dependencies. No compilation, profiler,
allocation diagnostics or other benchmark overlaps the samples. The unit-test
binary includes cfg(test) Runtime lifetime probes; these results are internal
comparisons within that same image, not a comparison with the frozen integration
core_calls images or a pass of their 1.10 gate.

Seven fresh processes each run three warmups per route and eleven batches per
input, rotating the three route orders each round. N=16 uses 1,000 invocations
per batch; N=1,024 uses 100. Each invocation includes exact root admission,
execution, result handoff and scope cleanup through Executor. Compilation,
installation/linking and warmups are outside timing. There are 462 batch samples;
the table is the median of process medians, with median within-process ratios.

| Input N | Tail ns/invocation | Loop ns/invocation | Ordinary recursion ns/invocation | Tail/loop | Tail/ordinary |
| --- | ---: | ---: | ---: | ---: | ---: |
| 16 | 2,080.6 | 1,312.6 | 12,501.5 | 1.591 | 0.166 |
| 1,024 | 60,105.8 | 14,993.8 | 722,861.7 | 4.009 | 0.083 |

Tail replacement is faster than this ordinary-recursion control and remains
slower than the explicit loop. There is no claim of universal speedup or completed
ordinary-call acceptance. Median source compilation/codec preparation is 7.993 ms;
preparing three independent runtimes is 5.414/5.961 ms for the two input groups,
reported separately. The warm-dependency ordinary test-binary build takes 38.72 s.
Its SHA-256 is
`e4a90fb2f267a42f65e7ee9716c186793a373eae6e64816c7376c3d1d66949e0`.

Separate source-free correctness runs use a 16 KiB execution account. A 100,000-step
sum retains one physical frame and 1,453 committed account bytes; permutation of
two independent argument cycles retains one/1,471, repeated-source fanout
one/1,453, and a parent awaiting the sum two/1,480. Ordinary N=10 retains eleven
frames/5,824 account bytes. These include owned frame/source/control capacity under
the account contract, not fixed Runtime/directories, immutable code, collector
metadata, payloads, allocator overhead or RSS. Active frames remain 320 bytes.
ExecutionFunction grows from 152 to 168 bytes for its candidate-plan table header;
candidate move arrays and boxed Runtime-local tail bindings are additional cold
metadata, not hidden per-iteration allocation or another managed root source.

The separate release diagnostic control measures only uninterrupted execution
after root preparation and before scope destruction. Both 10,000 and 100,000
replacements make zero allocator requests/bytes, have zero net byte change and
retain the same 1,453-byte account capacity. It counts respectively 10,000/100,000
actual replacements, 20,000/200,000 parameter assignments and 50,000/500,000
initialization-byte resets. There are no new physical call admissions, call
selections, bank reservations, metadata graph admissions or Host registrations
inside that interval. Setup, result-independent scope teardown and cold plan
construction are excluded; instrumented timings are discarded.

Reproduction (repeat the ordinary command in seven fresh invocations for the
table; keep builds and instrumentation outside that interval):

```text
cargo test -p kagari-runtime --release --lib -- scalar_tail_loop_and_ordinary_recursion_timing --include-ignored --nocapture
cargo test -p kagari-runtime --release --lib --features execution-diagnostics -- warmed_tail_replacement_allocates_no_iteration_storage_or_roots --include-ignored --nocapture
```

Full CI/platform measurements remain unrun. The RR04 ordinary empty/Native/script
gate still uses its original frozen workloads, images and ceiling; this control
does not replace it.


## Standalone GC characterization, Windows 2026-11-01

These retained measurements characterize the standalone library on their recorded
images. Current Runtime integration is described in the architecture; remaining
collector work belongs to the roadmap. Commands and comparative acceptance belong
to the [benchmark owner](https://github.com/kagari-lang/kagari/blob/1d8bbce27e67dca015280d7d5e8e109560d62112/crates/kagari-gc/BENCHMARKS.md).

### Method and interpretation

Measurements below were taken on 2026-11-01: Windows 11 Pro 10.0.26300 x64,
i9-12900K (16 cores/24 logical), about 64 GiB RAM; rustc 1.99.1 (58cf8f9c3,
2026-10-13), Cargo 1.99.1, LLVM 23.1.1, x86_64-pc-windows-msvc. They use workspace
default release profile, target and build parallelism, default crate features,
sequential single-thread processes and warm workloads. Compilation/setup are
outside timers; no concurrent builds/tests or CPU affinity/frequency pinning.
gc-arena is 0.7.0 with std. Lua uses mlua 0.12.2, lua54/vendored, lua-src 551.0.2
and PUC Lua 5.4.9, without LuaJIT.

Unless identified otherwise, each row reports the median of seven process
medians, with three warmups and eleven measured samples per process. Scalar loops
perform 50,000 operations; cases and comparison orders rotate. Brackets are the
range of process medians, not confidence intervals. All measured batches check
results and reclamation. Keep all samples; tiny loop throughput depends on
compiler layout and execution conditions and is not individual access latency.
The [crate guide](https://github.com/kagari-lang/kagari/blob/1d8bbce27e67dca015280d7d5e8e109560d62112/crates/kagari-gc/README.md) provides tracked fixture commands.
Source baseline is main `00254a09` plus the standalone GC implementation; the
field comparison identifies the successive check/handle variants below. These
are characterizations, not frozen regression gates or Runtime measurements.

### Current field access

These measurements precede the typed schema-builder API. Registration/binding
changed outside the field timers; no post-builder timing result is claimed.

The retained implementation removes the redundant scoped heap-ID check and
shrinks Gc from 16 to 8 bytes on x64. Faulted/Closed state checks and dynamic
layout admission remain. For attribution, three release variants used identical
fixtures: prior checks/16-byte handles, check removed/16-byte handles, and the
final pointer-sized handle. Seven rotated process groups ran field_access
(normal, --dynamic-borrow and --alternating) and arena_comparison. Build times
were 1.46/1.40/1.42 seconds, excluded from timing. All 12,642 CSV rows validated.

| Operation (ns/op) | Prior checks | Check removed | Pointer-sized Gc |
| --- | ---: | ---: | ---: |
| Matched static read | 0.450 [0.450, 0.450] | 0.368 [0.368, 0.368] | 0.306 [0.306, 0.338] |
| Matched static write | 0.614 [0.614, 0.614] | 0.614 [0.614, 0.614] | 0.614 [0.410, 0.836] |
| Matched static increment | 0.480 [0.460, 0.616] | 0.412 [0.412, 0.414] | 0.412 [0.410, 0.516] |
| Matched borrow each | 0.616 [0.614, 0.618] | 0.616 [0.614, 0.884] | 0.452 [0.452, 0.464] |
| Dynamic read | 0.864 [0.864, 0.864] | 0.750 [0.750, 0.752] | 0.760 [0.752, 0.766] |
| Dynamic write | 0.834 [0.834, 0.840] | 0.766 [0.764, 0.814] | 0.754 [0.754, 0.762] |
| Dynamic increment | 1.634 [1.632, 1.634] | 1.498 [1.496, 1.498] | 1.562 [1.534, 1.570] |
| Dynamic borrow each | 0.894 [0.892, 0.896] | 0.834 [0.834, 1.156] | 0.824 [0.822, 0.826] |

Batch-borrow medians remain 0.412 ns/op. Matched gc-arena read/write/increment
medians remain 0.204/0.614/0.412; compact-variant ranges are [0.204, 0.206],
[0.614, 0.692], [0.412, 0.452]. Its borrow-each median is 0.818. Separate
field_access typed reads are 0.410/0.308/0.308, not interchangeable with the
matched arena rows. Plain Rust controls remain 0.204/0.614/0.412.

The static matched read improves about 32%, but compact dynamic increment is
about 4.3% slower than the intermediate variant while remaining faster than the
original. The unchanged gc-arena root-copy control also varies (0.688 -> 0.750,
final range [0.686, 0.770]). No uniform speedup or isolated per-comparison CPU cost
is established. Machine-code inspection confirms the static read loop falls
from 15 to 12 to 11 normal-path instructions: the ID reload/comparison/branch
and then extra handle store disappear. Per-iteration state checks remain;
there is no page lookup, helper call or runtime borrow counter on that path.

DynamicLayout::pointer retains an inline annotation so cross-crate callers can
inline exact-layout validation and merge repeated read/write admission. Its prior
paired measurement reduced dynamic reads from 1.128 to 0.864 ns/op while retaining
all checks. Broad forced inlining was not retained; measured improvements do not
justify a blanket inline policy. External Root/RootSet/layout and unbranded edge
admission still validates membership before access.

### Reference-write state-check diagnostic

The reference_access fixture was measured after the direct-return schema builder,
using main c5567989 plus the current standalone builder edits. Environment,
profile, features, warm-cache and single-thread conditions match the method
above. rustc 1.99.1/LLVM 23.1.1, workspace release/default target/default build
parallelism; all builds complete before sequential timing, with no tests or
profiling running concurrently. No compiler inlining or profile flags change.

Compare the original source, removal of only EdgeField::set's initial check, and
that removal plus a diagnostic release-only omission of Marking::publish's state
gate. The last variant is only for valid, healthy inputs: it is not a reviewed
replacement for the generic publication contract. Scope/receiver state checks,
physical lookup, reference marking and all fixture assertions remain active.
An identical original executable is also run as an A/A control. Build each image
with `cargo build --release --locked -p kagari-gc --example reference_access` and
archive it before changing source. Builds took 1.61/1.34/1.23 seconds, excluded.
Run seven groups rotating/reversing four image orders. Each invocation has three
warmups and eleven samples of 50,000 writes for typed/dynamic Idle/Mark/Sweep.
Values below are medians of seven process medians, with their range, in ns/write.
All 2352 CSV rows validate; process execution took 0.969 seconds. These alternate
two retained targets; this is not a fresh-white target or null-write distribution.
Scope entry, registration, collection and result/reclamation checks are untimed.

| Typed reference write | Original | Remove outer check | Also omit inner gate |
| --- | ---: | ---: | ---: |
| Idle | 1.838 [1.838, 1.848] | 1.636 [1.634, 1.746] | 1.636 [1.634, 1.788] |
| Mark | 6.586 [6.532, 6.870] | 6.326 [6.228, 6.348] | 5.958 [5.934, 6.094] |
| Sweep | 6.940 [6.736, 7.006] | 6.376 [6.326, 6.488] | 5.862 [5.796, 5.974] |

Original A/A control medians are 1.840/6.588/6.972, versus original
1.838/6.586/6.940; control ranges are [1.838, 1.932], [6.530, 8.036],
[6.736, 7.400]. Dynamic controls (same order of three source variants) are Idle
1.840/1.838/1.838, Mark 6.868/6.790/6.512, Sweep 6.938/6.906/6.468. Removing only
the typed outer check leaves dynamic source unchanged; small control movement
shows that whole-image layout/execution variation is not eliminated by pairing.

Final-binary inspection uses LLVM 16 objdump/PDB tools. At the typed set function
(original and outer-removed address 0x1400075c0), LLVM already merges the three
Scope checks into one phase load/control path. The original Idle path skips
Faulted/Closed comparisons once phase==Idle is established. Deleting the initial
source check changes branch ordering/register allocation rather than removing
three independently executed state checks. The active path still calls the
non-inlined Marking::publish, whose original entry at 0x1400088f0 checks phase
again; outer-removed entry is 0x1400088b0. Diagnostic entry 0x14000cdb0 removes
that gate, also changes saved registers and moves the function. Thus the observed
0.368/0.514 ns additional Mark/Sweep saving includes generated-code effects; it
is not an isolated cycle cost for two comparisons. Original-to-diagnostic total
savings are about 0.20/0.63/1.08 ns, or 11%/10%/16% of these writes, not script
speedups or whole-GC gains. Optimizing generic publication requires keeping an
authoritative state check at each admitted entrypoint, including caught failures.

All experiment source edits are restored byte-for-byte to the saved original
fields/scope/marking files. Force a rebuild after restoration because copied old
timestamps can otherwise leave Cargo's experimental artifact cached. The normal
release example is rebuilt from restored source. No production change, new unsafe
API, test/assertion removal or timing gate is retained. Previous implementation
validation remains applicable; this documentation update needs link/diff checks.
CI and failure-path acceptance are not claimed by healthy-input benchmark runs.

### Admitted reference publication

The retained implementation moves repeated lifecycle checks to each closed field
operation's admission and shares one publication algorithm with checked callers.
Measure reference_access on main c5567989 plus the current builder/admission
changes, under the environment and release/default-profile/feature/parallelism
conditions above. Baseline is saved immediately before this change. Seven groups
rotate/reverse baseline, an identical baseline A/A control, and the candidate;
each image runs three warmups plus eleven 50,000-write samples per typed/dynamic
Idle/Mark/Sweep case. Build before timing; no concurrent build/test/profile.
Setup, descriptor/Root admission, full collection and result checks are untimed;
all 1764 CSV rows pass. Candidate build took 1.26 seconds, excluded; sequential
process execution took 0.704 seconds. Values are ns/write, median of seven process
medians with their minimum/maximum. Targets alternate between two retained values;
no fresh-white-target latency or Runtime speedup is established.

| Operation | Baseline | Retained candidate |
| --- | ---: | ---: |
| typed Idle | 1.878 [1.838, 2.042] | 1.838 [1.634, 1.838] |
| typed Mark | 6.600 [6.552, 6.736] | 5.162 [5.114, 5.190] |
| typed Sweep | 6.790 [6.734, 6.870] | 5.096 [5.056, 5.114] |
| dynamic Idle | 1.838 [1.838, 1.840] | 1.838 [1.838, 1.840] |
| dynamic Mark | 6.794 [6.758, 6.940] | 5.692 [5.564, 5.892] |
| dynamic Sweep | 6.838 [6.764, 6.948] | 5.714 [5.558, 5.726] |

A/A typed control medians are 1.846/6.578/6.758; dynamic controls are
1.838/6.804/6.938. Static active-phase medians improve about 22%/25%, dynamic
active phases about 16%. Idle static ranges overlap; claim no material Idle gain.
Assembly confirms one state gate in EdgeField::set (0x1400075c0) and a direct
call to the shared admitted core (0x140010d40). The checked wrapper remains for
other callers. Compared with the earlier omission-only diagnostic, the compiler
also inlines physical location into the shared core; this whole-path improvement
is not a cost attribution for individual comparisons or proof of full-collector
throughput. No release-mode Faulted/Closed checks repeat on the field write path.

A separate attempt to inline the thin checked wrapper regressed typed Idle
1.898 -> 2.058 ns/write in its paired run; Mark/Sweep were 6.736 -> 6.050 and
6.892 -> 5.878. It is rejected, retaining default inlining and the result table
above. All samples are preserved. After rebuilding the retained source, the full
instruction stream matches the measured retained image; no favorable rerun of
unchanged code replaces these results. Other provider/scanner callers keep the
checked entry; broader collection/performance acceptance remains open.

The existing quarantine unit test now exercises typed panic, dynamic error and
paired-source error publication failures, then rejects reads, Some/None writes
and source publication while preserving old fields. The generic checked wrapper
also rejects Faulted. An empty RootSource fixture supplies a valid driver without
installing additional managed edges. Debug/release unit tests, the selected
mixed-graph/source/dynamic/failure contracts and strict-provenance Miri pass.
Local acceptance passes structure (1791 Rust files, zero findings), workspace
fmt and all-target Clippy with warnings denied, document/link and diff checks.
The selected native set has 22 distinct tests; both field units also pass in
release. Three strict-provenance Miri cases cover the expanded quarantine unit
and paired dynamic roots. Previous unchanged doctest evidence remains applicable.
No carried failure; exhaustive workspace/platform/backend tests remain CI-only.
No commits.

### Lua context

The Lua fixture was measured before the final GC field optimizations; Lua itself
has not changed. Its single table uses existing keys, no metatables or loop
allocation, and collection is stopped during timing. One host call executes a
whole batch. The GC/Lua builds took 1.47/48.84 seconds and were excluded; the
seven-process refresh validated 5,096 CSV rows across its five suites.

| Operation (ns/iteration) | Named field | Integer index | Local control |
| --- | ---: | ---: | ---: |
| Read/sum | 4.644 [4.568, 4.714] | 4.156 [4.152, 4.240] | 2.808 [2.806, 2.930] |
| Write | 4.708 [4.700, 4.776] | 4.098 [4.092, 4.272] | 2.830 [2.760, 2.858] |
| Increment | 9.798 [9.648, 10.084] | 7.036 [6.944, 7.146] | 2.764 [2.756, 2.894] |

These include bytecode dispatch, lookup/tag handling, arithmetic and loop control;
the native Rust GC suites do not. Do not infer a Kagari-script/Lua ratio or
subtract the local control to claim isolated field lookup cost.

### Collection and retained capacity

The pre-final-field-optimization arena refresh measured 8192 leaves: Kagari /
gc-arena allocation plus frame store 387.9 / 193.3 us, live collection 81.6 / 27.2
us, dead collection 256.9 / 122.0 us. Different resumable-root/retirement contracts
remain; these figures identify remaining gaps, not whole-collector parity.

Metadata reclamation was measured independently of the later field changes.
The capacity fixture creates 8192 entries, retains the highest-ID survivor,
collects, then drops it and collects again. Requested directory bytes are:

| Directory | Peak | One survivor | Empty |
| --- | ---: | ---: | ---: |
| Physical pages | 200192 | 6752 | 0 |
| Root slots | 527872 | 16992 | 0 |
| Descriptors | 134656 | 4704 | 0 |

Partial leaves retain 256 slots. This excludes inline Heap/allocator overhead
and RSS; freeing allocations need not return OS memory. The paired radix change
cost ordinary allocation 373.5 -> 395.0 us, live collection 78.7 -> 81.2 us and
dead collection 232.2 -> 250.5 us for 8192 leaves. The retained memory fix has a
measured throughput tradeoff; do not describe it as a speedup. Work no longer
scales with released historical entries, but live multilayer tables need further
throughput and pause characterization.

The earlier sustained fixture exercised 128 batches, a 512-target live ring and
one default-policy safepoint per batch. Regular batches allocate 256 objects;
burst mode replaces every sixteenth batch with 4096. Timers include allocation,
root writes, scope transitions and service, excluding setup and final cleanup.
Each process observes 1408 measured batches; p99 below is nearest-rank per process,
then median across seven. This small-fixture tail is not a latency gate or SLO.

| Workload | ns/object including service | Batch p50/p99 (us) | Steps/assists/cycles per run | Peak objects | Peak managed bytes |
| --- | ---: | ---: | --- | ---: | ---: |
| Regular leaves | 60.61 | 9.05 / 45.3 | 100 / 25 / 25 | 2711 | 49192 |
| Regular self-cycles | 79.41 | 15.5 / 56.4 | 103 / 23 / 23 | 3296 | 90376 |
| Burst leaves | 58.75 | 9.0 / 221.6 | 108 / 17 / 17 | 8128 | 145288 |
| Burst self-cycles | 73.16 | 14.5 / 270.7 | 108 / 18 / 18 | 8192 | 224224 |

These preceded metadata and field changes and require refreshing before a current
performance gate. Peak managed bytes exclude metadata and source ring capacity.
There is no matched sustained gc-arena policy result. Lower burst amortized cost
does not imply better tails. Actual Runtime safepoint frequency remains unmeasured.

## Compact Runtime retirement on macOS 2026-12-09

Environment was Apple M1 Max arm64, macOS 26.6.2, rustc 1.100.0
(`0ef1bc386`), and the workspace release profile, default Cargo target and
parallelism. The benchmark uses `kagari` with source/native/stdlib and
vendored Lua 5.4. The selected normal/build graphs of the candidate and both
baselines resolve the same 86 external package identities and checksums.
The full workspace lock differs because retirement removes unrelated legacy
packages. The carried `kagari-runtime-abi-v139` and helper v6 remain unchanged.

### Interpreter throughput

Frozen baselines are the accepted cutover `328797b10` and cumulative
`2faa82413`. Each line below is the median of seven alternating fresh-process
pairs. Each process does three warmups and eleven timed repeats. Separate
preparation phases are excluded from execution. The benchmark binaries, frozen
inputs, expected samples and fresh Kagari/Lua checksums were validated. Original
source inputs match both baselines. Source forms match RE03, including exact
fixture bytes reported by each executable. The cumulative source-forms fixture
differs and fails its own source checking on implicit `String` and removed
`Vec<u8>` declarations. Its forms suite does not supply a numerical pair.

| Original workload | RE04 / RE03 time | RE04 / cumulative time |
| --- | ---: | ---: |
| entry | 0.9933 | 0.0428 |
| arithmetic | 0.9985 | 1.1650 |
| branches | 0.9913 | 1.0830 |
| calls | 0.9926 | 0.2587 |
| fibonacci | 0.9966 | 0.1168 |

The eleven source-form ratios versus RE03 range from 0.9760 to 1.0124. The
sixteen direct pairs pass the 1.05 execution review ceiling. Both higher
cumulative scalar times were already present at the public cutover, as shown by
the unchanged RE03 comparison. Core/Std image bytes and selector maps are
unchanged from RE03. The cumulative image sizes were 357,178 and 407,477 bytes,
versus 353,948 and 401,543 bytes for the current pair. The size change on these
library images is small because both generations retain complete checked
provider contracts and source anchors.

### Heap allocation and idle actor footprint

Run the ignored Runtime release probes independently with one test thread.
`heap_stress` allocates 100 chains of 4,096 nodes, traces a surviving half-chain
per round, checks its content and clears all nodes on the last sweep.
`idle_actor_rss` creates 50,000 actors of one shared immutable program with no
allocated dedicated VM scratch and measures the RSS delta with `ps`.
The same macOS measurement adapter was applied to the detached RE03 test only.
The measurements below are the medians of seven alternating fresh processes.

| Metric | RE03 | RE04 |
| --- | ---: | ---: |
| Allocation across 100 rounds | 3.620 ms | 3.628 ms |
| Collection across 100 rounds | 1.030 ms | 1.038 ms |
| Idle actor RSS increase | 36,126,720 B | 36,126,720 B |
| Inline VM size | 720 B | 720 B |

The separate historical `2faa82413` actor experiment clones one verified code
product, links each of 50,000 old Runtime instances without running their entry,
and retains the instances for the RSS read. That run grew RSS by 3,414,753,280 B.
Legacy entry creation includes per-runtime linking, and this single observation
has a different ownership model from the seven shared-program pairs. The old
standalone collector's `collection` and `sustained` recipes were run separately
at the same historical revision, with seven processes each. Its sustained leaf
and cycle estimates are 76.404 and 116.326 ns/object and include that allocator's
own service. The Compact chain exercise has a different operation mix and live
fraction. It checks page reuse and actor ownership through the corresponding heap
tests and supports a matched GC comparison with RE03.

### Cold package build, artifact size, and verification

Each generated package has one root and 1, 8 or 32 source modules. Each module
contains its own trait, two nominal implementations and both concrete calls of
one generic helper. The root checks the expected sum before returning `42`.
The harness uses identical sources on all revisions. It runs the real release
CLI, discards one process per configuration and alternates seven measured ones.
`build --offline` includes cold-process SDK and package preparation, lowering,
verification and writing. Offline inspect includes process startup, decoding,
verification and rendering the function list. The old CLI names these two
artifact routes `disasm` and `run-artifact`.

| User modules | Selected generic instances | Cold build ms cumulative / RE03 / RE04 | Artifact size B cumulative / RE03 / RE04 | Offline inspect ms cumulative / RE03 / RE04 |
| ---: | ---: | --- | --- | --- |
| 1 | 2 | 218.34 / 150.13 / 146.62 | 853,704 / 416,337 / 416,337 | 35.85 / 25.04 / 24.10 |
| 8 | 16 | 256.88 / 182.63 / 178.63 | 1,121,011 / 512,384 / 512,384 | 41.55 / 28.47 / 27.41 |
| 32 | 64 | 463.59 / 364.84 / 354.63 | 2,281,154 / 925,214 / 925,214 | 71.04 / 43.31 / 41.48 |

Full inspected function counts match across all three revisions at 6, 41 and
161. These user artifacts shrink by about 2.05–2.47× versus the cumulative
baseline. The compact owner retains typed identities, publication evidence and
origins in addition to the word stream, and RE04 preserves the accepted RE03
wire bytes. The separate `entry` benchmark's prepared product median under the
RE03 pair is 20.05 → 19.44 ms for decode/verification and 3.13 → 3.18 ms for
program linking. The earlier sub-millisecond load aspiration is unmet.

An isolated release verifier also preloads each artifact's bytes, then times the
public decode and exact program verification in memory. The cumulative probe
uses `KbcArtifact::from_bytes` and `validate_for_loader`. Both Compact probes use
`CompactArtifact::from_bytes`. With three warmups and eleven measured decodes in
each of seven alternating fresh processes, the process-median estimates for
1, 8 and 32 modules are 28.13/33.10/58.58 ms at the cumulative baseline,
20.18/23.53/37.48 ms at RE03, and 19.38/22.60/35.83 ms at RE04. File I/O, rendering,
Runtime provider linking and application execution are outside this estimate.

## J06 Compact Interpreter, JIT and Windows AOT

Measured on Windows 11 x64 (build 26300), Core i9-12900K, 24 logical CPUs,
Rust/Cargo 1.100.0, Cranelift 0.137.1, `lld-link` 16.0.4 and vendored PUC Lua
5.4.9 (`lua-src` 551.0.2). This is the J06 working tree over `63e641fbf`, not a
before/after comparison with J05. The workspace Release profile (`opt-level=3`),
default Cargo parallelism and a reusable workspace build cache were used. The
runner enabled Kagari `source,jit,stdlib,aot-build` and `mlua` `lua54,vendored`.
The separate runner build took 24.125 s and is excluded below. Current commands
for the same 47-workload protocol on Windows x86_64 MSVC:

```text
uv run python scripts/bench.py check matched --all-native
uv run python scripts/bench.py run matched --all-native --runs 7
```

The original, forms and micro suites each ran in seven independent processes
with alternating order. Each route had three warmups and eleven timed samples
per process with rotating route order. The table gives medians of process
medians in µs per invocation, not per inner iteration. All four routes checked
the same Rust reference checksum. Kagari routes for a workload use the same
artifact bytes and installed providers. The eleven forms call named bindings
in one linked image without synthesizing `main`.

Backend coverage is from a separate untimed Runtime frame probe. The JIT and
AOT probes agree: 46 full-native, one mixed, zero unsupported for each backend.
Full-native refers only to **entered script frames**; it does not exclude
Runtime helpers, GC or Rust Native providers. In `maps`, both routes entered
3,002 native and 4,000 interpreter frames per probe. The interpreter control
entered no native frames. JIT and AOT medians were within 10% on all 47 cases;
this is not a per-process equivalence test.

| Suite | Workload | Interpreter µs | JIT µs | AOT µs | Lua µs | JIT/AOT coverage |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| original | `entry` | 0.092 | 0.107 | 0.105 | 0.037 | Full-native |
| original | `arithmetic` | 427.0 | 163.9 | 153.5 | 368.7 | Full-native |
| original | `branches` | 1040.4 | 302.0 | 299.5 | 687.5 | Full-native |
| original | `calls` | 349.4 | 992.4 | 987.0 | 204.0 | Full-native |
| original | `fibonacci` | 795.4 | 2311.4 | 2271.3 | 284.6 | Full-native |
| original | `arrays` | 1198.5 | 1624.7 | 1560.5 | 94.7 | Full-native |
| original | `maps` | 2762.3 | 3178.1 | 3180.8 | 88.6 | Mixed |
| forms | `forms_direct` | 69.4 | 21.8 | 21.8 | 57.4 | Full-native |
| forms | `forms_helper` | 152.7 | 470.3 | 476.5 | 110.1 | Full-native |
| forms | `forms_concrete_generic` | 181.4 | 478.9 | 473.5 | 108.7 | Full-native |
| forms | `forms_interface` | 331.9 | 619.1 | 601.7 | 123.8 | Full-native |
| forms | `forms_capture_cell` | 407.2 | 1076.4 | 1086.8 | 128.2 | Full-native |
| forms | `forms_field` | 154.4 | 396.7 | 397.9 | 104.3 | Full-native |
| forms | `forms_native` | 179.0 | 275.6 | 275.1 | 109.8 | Full-native |
| forms | `forms_byte_state` | 751.5 | 801.1 | 805.9 | 136.5 | Full-native |
| forms | `forms_host_callback` | 178.4 | 276.9 | 279.7 | 166.1 | Full-native |
| forms | `forms_string_constants` | 262.3 | 432.4 | 443.1 | 80.2 | Full-native |
| forms | `forms_string_calls` | 369.6 | 1092.2 | 1100.9 | 135.4 | Full-native |
| micro | `switch_dispatch` | 2797.3 | 494.3 | 488.8 | 1049.6 | Full-native |
| micro | `call_one_arg_scalar` | 1262.4 | 4835.7 | 4727.9 | 803.6 | Full-native |
| micro | `call_multi_arg_scalar` | 2280.9 | 4705.5 | 4767.6 | 1038.4 | Full-native |
| micro | `call_one_arg_ref` | 1556.4 | 6998.7 | 7016.0 | 926.8 | Full-native |
| micro | `call_multi_arg_ref` | 2115.3 | 10747.3 | 10666.7 | 1175.8 | Full-native |
| micro | `array_i32_rw` | 1634.1 | 2712.1 | 2660.5 | 660.3 | Full-native |
| micro | `array_ref_rw` | 1854.7 | 3526.8 | 3623.7 | 651.5 | Full-native |
| micro | `array_ref_rw_host` | 1994.8 | 3689.8 | 3782.6 | 656.7 | Full-native |
| micro | `struct_field_flat_rw` | 1881.4 | 5267.0 | 5275.6 | 983.9 | Full-native |
| micro | `struct_field_rw` | 2376.8 | 6630.6 | 6595.3 | 1016.3 | Full-native |
| micro | `enum_match` | 4435.0 | 13320.8 | 13062.8 | 1530.8 | Full-native |
| micro | `enum_construct_match` | 5735.3 | 15221.4 | 15295.9 | 6834.9 | Full-native |
| micro | `option_chain` | 12661.0 | 44029.7 | 43951.7 | 2362.1 | Full-native |
| micro | `result_chain` | 41695.8 | 78782.7 | 78536.5 | 2426.7 | Full-native |
| micro | `interface_poly` | 4294.8 | 11250.4 | 11131.9 | 1288.9 | Full-native |
| micro | `closure_stateless` | 2990.2 | 6784.7 | 6657.1 | 841.2 | Full-native |
| micro | `closure_captured_read` | 3162.8 | 6906.6 | 6832.0 | 916.9 | Full-native |
| micro | `closure_captured_cell` | 4154.7 | 10404.1 | 10362.5 | 1061.9 | Full-native |
| micro | `string_eq_equal_length` | 1050.2 | 1719.3 | 1715.6 | 901.6 | Full-native |
| micro | `string_eq_different_length` | 687.3 | 1260.5 | 1264.6 | 640.1 | Full-native |
| micro | `string_eq_same_ref` | 932.8 | 1263.2 | 1267.6 | 746.1 | Full-native |
| micro | `string_eq_equal_distinct` | 1272.4 | 1641.6 | 1633.0 | 993.1 | Full-native |
| micro | `string_concat` | 7568.4 | 17114.5 | 17084.6 | 3414.0 | Full-native |
| micro | `alloc_short_lived_struct` | 3326.1 | 10236.2 | 10250.9 | 5345.4 | Full-native |
| micro | `alloc_struct_reuse_control` | 2279.1 | 8242.1 | 8167.0 | 1162.5 | Full-native |
| micro | `alloc_short_lived_enum` | 4187.8 | 12370.8 | 12255.7 | 6297.1 | Full-native |
| micro | `float_f64_loop` | 639.3 | 162.3 | 153.4 | 486.5 | Full-native |
| micro | `tail_recursion` | 20.9 | 27.2 | 27.6 | 11.4 | Full-native |
| micro | `nested_loop` | 522.1 | 166.9 | 166.9 | 259.3 | Full-native |

The same six cases beat the Kagari interpreter under both native routes:
`arithmetic`, `branches`, `forms_direct`, `switch_dispatch`, `float_f64_loop`
and `nested_loop`. JIT is about 2.25× faster than Lua on `arithmetic` in this
run; the Kagari interpreter is not. Native `calls` and `fibonacci` take about
2.8–2.9× interpreter time, and the reference multi-argument call takes about
5×. The contrast identifies short native calls, managed effects and allocation
as measurement priorities; it does not isolate helper, frame-admission and GC
costs or make performance parity a J06 acceptance condition.

Preparation is separate from hot execution. The middle column is the median
of the 37 per-image medians; the range spans those medians (not raw samples).
`native_prepare` links the verified artifact and compiles JIT code;
`aot_emit` produces the object, `aot_link` runs the external linker and
publishes the bundle, `aot_load` verifies and opens it, and AOT `program_link`
checks providers and mounts the image. These are not total cold-start timings.

| Stage | Median ms | Per-image range ms |
| --- | ---: | ---: |
| JIT `native_prepare` | 12.286 | 8.442–17.587 |
| AOT `aot_emit` | 12.270 | 8.916–18.656 |
| AOT `aot_link` | 67.316 | 64.037–75.392 |
| AOT `aot_load` | 34.846 | 22.916–37.123 |
| AOT `program_link` | 5.951 | 4.569–6.368 |

JIT and AOT reported equal emitted text for each corresponding image in this
run: 9,595–28,386 bytes per image, with 10,177 bytes for the shared forms
image. Interpreter images had no native text. These totals include compiled
bodies not exercised by a particular entry; they are not DLL sizes, reserved
executable memory or RSS. The harness emits raw frame counts, checksums,
per-image preparation/text and environment metadata alongside the Markdown
report under `target/bench/runs/` (historically `target/lua-comparison/`).
Platform coverage beyond this Windows run is CI work.

## LSP06 stdio at 40k, 100k and 300k LOC on Windows

Matched runs on an Intel Core i9-12900K (16 cores, 24 logical CPUs, 63.746 GiB)
with Windows 11 Pro 10.0.26300 x64, Rust 1.100.1 (LLVM 23.1.5), and Python
3.13.16. Both ran the default-feature Cargo release binaries built with
default parallelism. The baseline is `98c7ad1ce` (binary SHA-256
`26dddc9803fa235464fb610c228d6126d7c60ffca3f040b2fd80e359e8faa812`).
The candidate is that revision with the LSP06 working-tree changes (binary
SHA-256
`620f8aae5cf8c842c8b4ef4ca4a0f904f076bee1b368def8f8163c0ac13e394b`).
The candidate build took 39.12 s with a warm dependency cache. The baseline
build time was unrecorded. Each run started a fresh analyzer, completed the
cold workspace and index checks, then took 20 navigation samples per method
after two warmups. The 12 packages used 200 authored lines per file, zero
diagnostic debounce and one workspace-check thread. The timed runs had no
Cargo or editor work in parallel. See the [stdio recipe](frontend-benchmarks.md#lsp-synthetic-multi-package-workspace-over-stdio).

Edit-to-reply and publication latency in milliseconds at p95. Peak working
set covers the complete analyzer process.

| Operation | 200 before → after | 500 before → after | 1,500 before → after |
| --- | ---: | ---: | ---: |
| Text ingestion | 0.048 → 0.048 | 0.060 → 0.065 | 0.120 → 0.132 |
| Completion | 100.657 → 8.398 | 222.531 → 10.636 | 1,040.535 → 25.169 |
| Hover | 90.216 → 8.074 | 199.717 → 10.671 | 677.370 → 24.518 |
| Definition | 93.054 → 8.161 | 208.589 → 10.849 | 662.547 → 19.023 |
| Signature help | 88.375 → 8.819 | 213.723 → 12.005 | 832.033 → 27.533 |
| Diagnostic compute after edit | 29.659 → 3.081 | 50.754 → 3.629 | 250.946 → 6.101 |
| Edit to current-version diagnostics | 102.803 → 8.496 | 224.673 → 10.678 | 1,022.508 → 25.176 |
| Warm Markdown resolve | 0.220 → 0.126 | 0.287 → 0.120 | 0.243 → 0.256 |
| Cancel-to-response | 0.264 → 0.159 | 0.134 → 0.117 | 0.132 → 0.293 |
| Peak working set (MiB) | 173.504 → 126.332 | 248.055 → 177.031 | 509.234 → 339.422 |

Each cohort went from 80 full discoveries to zero. Every candidate edit
carried a reuse trace for its root and source revision, with zero disk
probes. The legacy trace did not count individual probes. At 1,500 files,
full discovery took 492.529 ms at p95. Candidate inspection took 0.181 ms.
Each edit updated one affected projection instead of assembling all 12.
Projection p95 went from 2.075 to 0.014 ms. Sema preparation took 16.134 and
18.358 ms at p95. The traces are separate distributions.

The navigation workload met the 5 ms ingestion, 30 ms request, and 100 ms
current-version diagnostic budgets after initial analysis. The first open at
1,500 files took 781.458 ms to publish with 17.514 ms of diagnostic computation. Opening
still runs full disk acquisition. The cold workspace and index gate took
598.575 ms before that open. A save-triggered workspace check took
1,614.320 ms, and p95 hover was 0.410 ms over 20 confirmed overlaps. The
small warm Resolve sample showed negligible change at this scale. Protocol
tests separately verify that a documentation resolve checks its admitted
owner versions without rebuilding candidate or import sets.

A separate first-open attribution used an unchanged 1,500-file fixture and a
release probe around `WorkspaceInputs::load`, `resolve_local_sources`, and
`ModuleDiscovery::load` for each of the 12 distinct package roots. The probe
delegated every source read to `FilesystemSources::read`, accumulated its wall
time, and checked that each discovery was complete. Six sequential trials each
observed 1,500 files and 1,488 absent alternate paths. Workspace manifests and
dependency resolution took 3.091–8.289 ms. Module acquisition took
446.147–952.759 ms, of which source reads took 339.623–761.447 ms. The remainder,
including declaration parsing and traversal, took 106.523–191.312 ms. These
trials diagnose the acquisition route separately from stdio. Initial acquisition
and publication are reported as scale measurements. Warm interaction keeps
the fixed latency budgets. The refresh contract includes actual disk sources
and both candidate paths.

Rotation ran a separate process, rotating through all 12 packages twice and
editing each package again before moving on. The independent definition
oracle passed every edit. Both sizes had 48 legacy scans and zero candidate
scans or probes. Each edit missed just its changed source in the Sema cache,
with no evictions or unchanged-source misses.

| Files | Rotated p95 ms before → after | Repeated p95 ms before → after | Peak working set MiB before → after |
| --- | ---: | ---: | ---: |
| 500 | 218.442 → 14.226 | 235.777 → 11.945 | 239.195 → 156.180 |
| 1,500 | 636.635 → 18.201 | 681.882 → 17.144 | 467.441 → 285.465 |

The LSP08 editor-validation image (SHA-256
`8be6eb4aa1a9b8cddcc86eb2a53e0ca84bb7f80252e14f38de598e9bbf9feaa6`)
also passed the matched 1,500-file stdio workload. The warm Cargo release
build took 32.84 s. The 80 edits performed zero full discoveries and zero
disk probes. p95 in milliseconds was 0.071 for ingestion, 17.703 for
completion, 16.073 for hover, 18.636 for definition, 16.950 for signature
help, 17.662 for edit to current-version diagnostics and 0.179 for Markdown
resolve. Peak working set was 338.488 MiB. The first-open diagnostic publish
took 459.861 ms.

## FMT01 paired release workloads on Windows

The formatter comparison used the same Windows 11 system and Rust 1.100.1
toolchain as the LSP runs above. The baseline was `98c7ad1ce`, SHA-256
`f5f759c9453ced48ef8d7cf0f685cc7c9b2f6aa0ec54260f8358e25ff051703f`. The candidate
included the FMT01 working-tree changes, SHA-256
`a15f49d54753882783a73ddb83863dd93c15c5b4470880ec7a8cd1994fc4f2cd`. Warm-cache
release builds took 12.04 s and 6.64 s with Cargo's default parallelism and
features. Formatter invocations ran serially with width 100, four-space indent,
newline preservation and no concurrent builds or editor tests.

The harness alternated three baseline and three candidate processes. Each case
used three warmups followed by eleven timing blocks of eight invocations.
The p95 below is the median of the three process p95s of those block means.
The counting allocator ran separately for one invocation of each route and
recorded allocation and reallocation requests and their requested sizes.
Generated inputs include nested calls of depths 8–28, calls of 32 or 256
positional arguments, 64 arguments with line comments, a chain of 56 method
calls, and 512 functions each with two bindings and a return expression.
The real sources were [DeltaBlue](../benchmarks/suites/awfy/macro/deltablue.kgr)
and [Core operators](../library/core/core/ops.kgr). Each process required exact
second-pass equality. Paired output lengths matched across all cases.

| Workload | Changed p95 ms before → after | Unchanged p95 ms before → after |
| --- | ---: | ---: |
| Nested calls, depth 8 | 0.118 → 0.042 | 0.114 → 0.022 |
| Nested calls, depth 28 | 0.696 → 0.106 | 0.731 → 0.078 |
| 256 arguments | 1.161 → 0.386 | 1.148 → 0.237 |
| 64 line suffixes | 0.433 → 0.173 | 0.466 → 0.081 |
| 56 method calls | 4.492 → 0.302 | 4.213 → 0.141 |
| 512 functions | 42.867 → 16.851 | 44.051 → 10.470 |
| DeltaBlue | 8.247 → 1.736 | 8.816 → 1.789 |
| Core operators | 3.879 → 1.017 | 3.999 → 1.000 |

The changed 512-function route went from 814,846 to 262,817 allocator requests
and from 83,273,609 to 39,607,378 requested bytes. For byte-identical output,
the same workload went from 821,004 to 144,978 requests and from 88,411,685 to
24,713,364 requested bytes. The changed 56-call chain dropped from 84,231 to
3,849 requests. Borrowed source slices and moved child documents eliminate
subtree cloning. Cached group widths belong to the invocation and reuse fixed
subtree summaries. Changed output still pays for a fresh parse and the paired
typed and lexical comparison.

A separate instrumented build counted entries to the parser and lexer for one
changed source, its byte-identical second pass, malformed syntax and cancellation.
The baseline parsed twice and lexed four times on both successful routes.
The candidate parsed and lexed twice for changed output and once for unchanged
output. The malformed and cancelled controls each entered both functions once.
Both images produced the expected bytes, the same malformed diagnostic codes and
positions, and a cancelled result without output. Timing binaries excluded
entry instrumentation.

Separate width counters observed 251, 13,395 and 28,115 recursive width visits
in the baseline for depth 8, depth 28 and the 56-call chain respectively. The
candidate visited 122, 362 and 1,034 nodes while building fixed summaries.
It made 4, 60 and 157 group-fit decisions with zero dynamic width visits on
these three inputs. This probe compared the formatted bytes between images.

## Final LSP and formatter confirmation on Windows

The final release analyzer used by both native editors has SHA-256
`81bcb65e01a51d422aa68d7b6ac13e60653b4010eb4445967d2a116f711e7f9a`.
Its incremental Cargo release build took 21.60 s. A quiet stdio run repeated
the [same 1,500-file, 300,000-line workload](frontend-benchmarks.md#lsp-synthetic-multi-package-workspace-over-stdio)
with 12 packages, 20 samples per method, two warmups, zero debounce and one
workspace-check thread. All 80 measured body edits reused committed discovery
with zero full scans and disk probes. Each edit missed only its own source in
the cache. Peak working set was 337.008 MiB.

| Warm operation | p95 ms |
| --- | ---: |
| Text ingestion | 0.121 |
| Completion | 24.357 |
| Hover | 23.520 |
| Definition | 28.162 |
| Signature help | 22.375 |
| Edit to current-version diagnostics | 24.799 |
| Diagnostic compute | 6.016 |
| Markdown resolve | 0.246 |
| Cancellation reply | 0.188 |

The initial workspace-open gate took 779.056 ms, with 651.778 ms in discovery
and 115.055 ms in lexical indexing. The first file open subsequently took
585.747 ms through diagnostic publication, with 564.226 ms in discovery and
11.412 ms in diagnostic computation. A save-triggered refresh ran discovery for
574.175 ms. The hover admitted during that refresh took 584.697 ms, while the
remaining 19 overlapping hovers returned in at most 0.453 ms. The workspace
check took 1,746.877 ms. These observations retain the cost of acquiring new
inputs separately from the warm interactive budgets.

The completed formatter repeated the earlier alternating release protocol with
the same baseline image, inputs, environment and sampling method. Its probe
SHA-256 was `61ff6f1f899efeeea72e755526a556c757ab1872f0d51b8ae87f9ec63777a54`.
The warm Cargo release build took 8.50 s. Typed layout and grammar-specific
commas change the output lengths for some cases. Every case verified final
content and exact second-pass equality for its own image.

| Workload | Changed p95 ms before → after | Unchanged p95 ms before → after |
| --- | ---: | ---: |
| Nested calls, depth 28 | 0.876 → 0.139 | 0.878 → 0.091 |
| 56 method calls | 5.943 → 0.400 | 6.125 → 0.226 |
| 512 functions | 57.450 → 28.805 | 60.559 → 16.077 |
| DeltaBlue | 11.845 → 4.645 | 11.671 → 2.067 |
| Core operators | 4.859 → 2.027 | 4.127 → 1.283 |

The changed 512-function route required 271,009 allocation requests after
814,846 in the baseline, with cumulative requested bytes falling from
83,273,609 to 41,868,314. The unchanged route required 154,706 requests after
821,004. These allocation totals measure requested bytes separately from the
analyzer's peak working set. Each row uses the baseline collected in the same
alternating trial as its candidate.

## Incremental reload and tiered startup

Compare the H0 whole-program path (`688ad383c`, executable baseline
`f1819d554`) with H7 on the same P2b-S inputs. Small independent changes
now scale with the supplied code and its affected dependencies. The
source path still pays for the edited document. These are measurements
on one host. They do not set validity limits or NA07 throughput targets.

### Precompiled startup

Windows 11 build 26300, i9-12900K (16 cores, 24 logical CPUs), 64 GB,
Rust 1.100.1 x86_64-pc-windows-msvc. Workspace release, default features
plus `jit-entry-counts`, default parallelism, warm Cargo products.
Run `uv run python scripts/hot_startup.py --prepare-only`, then
`uv run python scripts/hot_startup.py --reuse`. The [generator](../scripts/hot_startup.py)
uses the P2b-S shapes. The flat file is 3,100,269 bytes, 100,007 lines,
100,008 bodies and a 5,292,267-byte KAPP. The 21-file tree is 14,979,950
bytes, exactly one million lines, 2,003 bodies and an 8,733,322-byte KAPP.
Both checkpoints used the core ModuleTree source session and default
export outside the timed runs. The artifact sizes matched.

The [SDK harness](../crates/kagari/examples/hot_startup.rs) reads each
KAPP with a warm filesystem cache in three fresh processes per mode.
Time launch to the flushed 42 result, including process and pipe costs.
Stage medians are independent. Verification includes decoding. Linking
includes shared installation and the eager entry count scan. Peak is the
largest process working set through warmup and steady calls, in MiB.

H0 measured the following launch distributions.

| Input and mode | Launch min/median/max ms | Setup/read/verify/link ms | Actor/bind/first tick µs | Peak MiB |
| --- | --- | --- | --- | --- |
| 100k VM | 459.65/493.59/599.14 | 4.780/1.598/300.074/174.441 | 5.2/12.3/39.4 | 289.7 |
| 100k eager | 3852.07/3904.50/4461.35 | 4.976/1.604/267.797/3601.171 | 7.9/11.6/30.3 | 524.7 |
| 100k tiered | 544.64/565.15/617.28 | 6.273/1.743/270.766/273.342 | 5.2/12.1/35.4 | 455.2 |
| 1M VM | 177.04/177.17/184.84 | 5.194/2.451/128.353/29.845 | 3.7/10.6/39.3 | 125.3 |
| 1M eager | 5665.45/5792.40/6238.20 | 4.852/2.361/126.424/5644.291 | 4.1/10.3/29.8 | 344.3 |
| 1M tiered | 305.98/321.31/394.24 | 5.095/2.732/140.701/158.902 | 4.7/11.5/35.8 | 224.2 |

Measure from 42 to the return of the first observed native call. Sample
`low() == 20` at least 1,024 times and through that first entry.
Warm percentiles use nearest rank per process, median across processes
and worst maximum, with 100 ns clock quantization. Steady figures are
median mean call latency for one or four concurrent actors sharing a
program, each doing 128 warm calls then 100,000 calls after a barrier.

| Input and mode | Native min/median/max ms | Warm p50/p95/p99/max ns | Steady 1/4 ns | Entries/text bytes |
| --- | --- | --- | --- | --- |
| 100k VM | — | 200/200/200/300 | 166.8/207.6 | 0/0 |
| 100k eager | First tick | 200/200/200/11700 | 151.6/487.3 | 100008/5605422 |
| 100k tiered | 53.69/55.79/68.19 | 200/300/400/106800 | 181.1/601.3 | 2/1569 |
| 1M VM | — | 1000/1000/1300/123300 | 1044.8/1185.0 | 0/0 |
| 1M eager | First tick | 200/300/300/8100 | 208.8/481.8 | 2003/4535106 |
| 1M tiered | 4.63/5.32/6.82 | 2300/2600/3100/61500 | 240.9/657.6 | 2/3919 |

The H0 gate held back compilation while a second actor returned 42, 20
and 22 with no installed entries. After release the actor reached native
code in 52.82/4.71 ms respectively. The control also checks the later
native call to `low` itself. Ungated native timing observes any entry.


H7 used the same launch protocol with a preflight after rebuilding the
executable. Filesystem cache was warm. Each measured instance was a new
process. The tiered linker can use one temporary system thread for index
construction. All other settings match H0.

| Input and mode | Launch min/median/max ms | Setup/read/verify/link ms | Actor/bind/first tick µs | Peak MiB |
| --- | --- | --- | --- | --- |
| 100k VM | 451.19/457.03/492.66 | 4.664/1.639/237.840/203.617 | 3.8/15.0/43.7 | 239.7 |
| 100k eager | 3234.68/3254.74/3262.13 | 4.833/1.700/238.186/2990.526 | 4.6/15.2/31.7 | 473.2 |
| 100k tiered | 538.91/541.44/553.37 | 4.781/1.599/235.210/289.762 | 4.1/16.5/39.0 | 347.9 |
| 1M VM | 191.81/193.29/193.99 | 4.736/2.675/126.119/47.468 | 3.3/12.6/45.4 | 125.6 |
| 1M eager | 5283.69/5364.82/5396.27 | 4.642/2.514/125.683/5218.010 | 3.0/11.9/33.4 | 345.2 |
| 1M tiered | 292.96/295.50/301.70 | 4.903/2.656/128.066/148.959 | 2.9/11.7/38.4 | 224.9 |

| Input and mode | Native min/median/max ms | Warm p50/p95/p99/max ns | Steady 1/4 ns | Entries/text bytes |
| --- | --- | --- | --- | --- |
| 100k VM | — | 200/300/300/4400 | 208.7/255.1 | 0/0 |
| 100k eager | First tick | 300/300/300/45100 | 244.8/289.2 | 100008/5607204 |
| 100k tiered | 1.242/1.295/1.305 | 200/300/300/21700 | 233.2/255.5 | 2/1569 |
| 1M VM | — | 1000/1200/1500/28300 | 1056.5/1310.1 | 0/0 |
| 1M eager | First tick | 300/300/400/400 | 274.7/320.3 | 2003/4535106 |
| 1M tiered | 3.738/3.780/3.836 | 1100/1100/1100/25800 | 272.6/287.7 | 2/3919 |

At 100k H7 tiered cost 84.4 ms over VM and saved 2713.3 ms against
eager. At 1M the corresponding differences were 102.2 and 5069.3 ms.
Tiered launch medians fell 23.7 and 25.8 ms from H0. Three samples
describe these runs only. The gated control again completed on the VM
with the worker blocked and no entries installed. After release it saw
a native call in 1.203/3.687 ms and executed the same hot target natively.
The gate run is excluded from launch statistics.

**Where the time went.** The first incremental build took 726 ms tiered
and 7770 ms eager at 100k. Emitting an unframed entry for every possible
future caller inflated eager text to 43,106,846 bytes. Restricting initial
exports to actual destinations brought it back to 5,607,204. Later
patches still account for old callers. Both the installed collision
index and public lookup previously indexed the same paths. One checked
namespace now serves both. Moving labels onto bindings reduced label
preparation from 44.2 to 4.9 ms in individual instrumented runs.

After these changes the serial tiered launch still took 621 ms at
100k. In a separate instrumented link, the portable predecessor took
71.7 ms, installed records 50.9 ms, projection 74.3 ms, VM preparation
38.3 ms, lexical units 19.6 ms and tier metadata 45.1 ms. At 1M the
predecessor took 18.1 ms and projection 116.5 ms. That predecessor work
also explains most of the 1M VM link increase from 29.8 to 47.5 ms.
Use the canonical encoder with reusable scratch and compute the
directory concurrently with the independent tiered projection. In six
alternating serial/overlapped pairs the median link fell from 348.7 to
285.6 ms at 100k and 164.5 to 150.4 ms at 1M. The first rebuilt process
had an outlying 2849 ms launch including a 298 ms link. This paired
experiment measures the link only. Temporary stack and scheduling cost
may differ elsewhere. A host running many simultaneous loads may see
less benefit. Projection still scales with the initial program. The
worker compiles selected bodies and never needs a wire-sized batch for
one cold call.

**Unchanged calls.** Count snapshot captures after the actor's warmup
barrier separately from timings. H0 took one batch lock and one export
Arc clone per call, 100,000 each with one actor and 400,000 each with
four. H7 captured a view for each actor before timing and had zero
refresh captures in both steady windows on both inputs. A drive borrows
the export directory from that view. There is no refresh clone.
Tiered throughput per actor at 100k went from 5.52 to 4.29 million
calls/s in isolation and 1.66 to 3.91 million with four actors. At 1M
the rates went from 4.15 to 3.67 and 1.52 to 3.48 million. These rates
are reciprocals of reported mean latencies. Single-actor calls regressed
despite eliminating refresh work. The new path still resolves an exact
unit, selection and current slot. The measurements do not isolate their
individual costs. VM and eager also have slower single-actor rows.
Leave broader throughput attribution to NA07.

### Sparse edits

Same release configuration and machine as the startup runs. Use
`uv run python scripts/hot_reload.py --cases scale generic physics --rounds 3`
with warm files, one process per scenario. The edit measurements and
allocation probes preceded the final change to overlap two initial
link stages. Neither stage overlaps during edits. Startup, history
timings and append were measured again after that change. The [generator](../scripts/hot_reload.py)
changes the last function from 22 to 23, back to 22, then to 23.
The [SDK harness](../crates/kagari/examples/hot_reload/main.rs) checks the
original binding and, for the flat source, a stored closure and counter.
The independent binary run starts from stripped output prepared separately.
H0 medians below are milliseconds. Each stage is timed independently. The
first call includes adoption, execution and any release of the previous
actor view. A retained owner can defer reclamation. The initial binary
runs selected no retained computation. The final harness names the flat
and generic cases separately and also checks the 100 application count
outside the measured stages.
Peaks are whole-process working sets in bytes.

| VM edit | Source reload | Binary decode+verify | Stage | Publish | First call | Bodies verified per binary edit | Peak source/binary |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1k | 47.745 | 3.040 | 1.617 | 0.276 | 0.233 | 1,008 | 39673856/16289792 |
| 10k | 421.325 | 36.296 | 21.048 | 4.072 | 2.073 | 10,008 | 169463808/73195520 |
| 50k | 2597.521 | 181.386 | 127.820 | 23.738 | 10.834 | 50,008 | 737443840/315404288 |
| 100k | 5772.674 | 402.461 | 292.632 | 51.052 | 22.937 | 100,008 | 1445310464/618528768 |
| One generic, 100 applications | 21.105 | 0.821 | 0.288 | 0.053 | 0.075 | 201 | 27160576/10539008 |

H7 reuses the verified base. Each independent edit pins the exact
predecessor before timing. Timed preparation includes decoding the
supplied patch, verification and linking. H0 used a complete stripped
successor for those operations. Source timing includes publication.
The measured patch length is for the first edit. The generic case has
100 affected applications.

| VM edit | Source ms | Source first µs | Patch bytes | Prepare µs | Publish µs | First µs | Peak source/binary bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| 1k | 13.260 | 17.7 | 143 | 24.0 | 0.4 | 2.2 | 42504192/12529664 |
| 10k | 92.211 | 24.8 | 143 | 24.2 | 0.3 | 2.0 | 162553856/34930688 |
| 50k | 564.164 | 24.0 | 143 | 56.8 | 0.5 | 3.1 | 666710016/130510848 |
| 100k | 1312.881 | 26.9 | 142 | 22.5 | 0.5 | 2.6 | 1299902464/251064320 |
| Generic | 10.288 | 34.3 | 1458 | 660.3 | 0.8 | 41.7 | 31150080/10973184 |

For 100k the source median fell from 5773 to 1313 ms. Preparing an
independent change previously took 402.461 ms to decode and verify
plus 292.632 ms to stage. The patch now touches one body in both
phases. Three timings do not characterize microsecond tails. See the
[longer run](#ten-thousand-corrections) below.

Run `uv run python scripts/hot_reload.py --cases append` to start with
65,531 numbered functions plus five ordinary helpers. Adding one ordinary
slot and redirecting `high` returned 20 through the old binding in both
source and independent runs. The latter used 183 bytes and assigned index
65,536. Peak working set for the combined control was 908,652,544 bytes.
The [directory boundary control](../crates/kagari-bytecode/src/patch/directory.rs)
seeds the final representable count on a tiny verified base and distinguishes
replacement from an unrepresentable addition. It does not allocate a
four-billion-function graph.

### Work and allocation attribution

Count Sema body computations and reuse at the type checker, read the
compiler's lowering metrics and count the supplied bodies at emission,
verification and Runtime preparation. Inspect the wire-to-slot mapping,
touched 64-slot pages, iteration and special frame plans, native entries
and reverse-edge invalidation set. Sample successful allocation and
reallocation requests with the [counting allocator](../crates/kagari/examples/architecture_baseline/memory.rs).
Use a separate release build for instrumentation and include first use
in the binary sample. Run the same scenarios with one edit round.
Counters, timers and allocator hooks are excluded from the timing builds.

H0 checked 1, 5910, 45910 and 95910 bodies on first edit as the ordinary
memo evicted earlier owners. Each size prepared all N+8 bodies, rebuilt
N+5 ordinary slots and had zero special frame or iteration plans.
At 100k H0 requested 4,013,101,337 bytes for source and 723,702,501 for
binary. A single generic edit prepared 201 bodies. H7 work follows.

| Input | Sema computed/reused | MIR/emitted/verified/prepared | Slot writes/pages | Source/binary allocated bytes |
| --- | --- | --- | --- | --- |
| 1k | 1/1004 | 1/1/1/1 | 1/1 | 15101604/14746 |
| 10k | 1/10004 | 1/1/1/1 | 1/1 | 94678088/14162 |
| 50k | 1/50004 | 1/1/1/1 | 1/1 | 389200328/14202 |
| 100k | 1/100004 | 1/1/1/1 | 1/1 | 771839456/14810 |
| Generic | 1/101 | 100/100/100/100 | 100/3 | 11284827/508756 |

On each flat input one module and one ordinary record reached verification.
No special frame or iteration plan was rebuilt. Each binary patch had
the same verified, prepared and rebound counts as its source counterpart.
The generic had 201 installed slots. Unchanged body results survive memo
eviction. The large single-file source still incurs linear physical input,
syntax, HIR and declaration work. Edited headers, associated methods and
constant dependencies can broaden checking. The figures do not imply a
constant-time source edit.

Single instrumented first edits in ms include allocator and logging costs.
H0 combined acquisition and checking. H7 separates Sema and compiler
admission. Link includes eager compilation. Adoption times capture the
actor switch independently of executing the function.

| Input | Acquire | Sema | Admit | Lower | Emit | Verify | Link | JIT | Publish | Adopt |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| H0 100k source | 2482.473 | incl. | incl. | 4193.518 | 496.896 | 190.472 | 387.396 | — | 80.637 | 0.0076 |
| H7 100k source | 999.847 | 169.982 | 0.013 | 0.819 | 0.041 | 0.059 | 0.055 | — | 0.006 | 0.019 |
| H7 100k binary | — | — | — | — | — | 0.082 | 0.056 | — | 0.005 | 0.011 |
| H7 generic source | 6.042 | 3.439 | 0.013 | 2.057 | 0.342 | 0.415 | 0.191 | — | 0.008 | 0.044 |
| H0 2900 eager package leaf | 43.648 | incl. | incl. | 61.661 | 5.518 | 2.483 | 453.568 | 448.583 | 0.490 | 0.006 |
| H7 2900 eager package leaf | 15.765 | 5.485 | 0.014 | 0.149 | 0.042 | 0.057 | 0.390 | 0.252 | 0.048 | 0.038 |
| H7 2900 eager package fanout | 14.972 | 4.773 | 0.006 | 0.124 | 0.033 | 0.038 | 0.346 | 0.263 | 0.250 | 0.080 |

### Concurrent source edits

For R-3/R-4, generate packages with 373 or 723 contact functions
calling a common impulse rule, plus a separate leaf and an exported
score. For H0 and H7 each round changes the leaf, the common rule and then attempts
an incompatible score signature. Check the rejection kind, retained
score of 10, tick sequence 42, 43, 44, 43, 42 and continued editing
on each installation. Eager calls must enter native code. These are
controlled edit shapes, without rendering or external demo dependencies.

| H0 lines and input | VM alone | Eager alone | VM in pair | Eager in pair |
| --- | --- | --- | --- | --- |
| 1500 files | 36.9/36.4/35.7 | 186.2/185.5/39.5 | 43.3/42.3/40.4 | 181.7/180.4/42.1 |
| 1500 package | 38.1/36.9/36.8 | 202.3/205.9/45.9 | 44.6/43.3/41.3 | 190.4/186.2/41.6 |
| 2900 files | 62.3/62.3/62.0 | 361.8/363.0/64.4 | 78.0/71.0/74.5 | 391.8/359.8/77.5 |
| 2900 package | 67.6/66.3/71.1 | 347.3/343.3/68.7 | 74.8/90.6/77.4 | 391.0/417.1/81.2 |

Paired runs overlap reloads and check the two actors serially after
both return. Each triple gives the median of the last two rounds in ms for leaf,
fanout and rejected edits. The first parallel package leaf edit took
42.2/197.4 ms for VM/eager at 1500 lines and 75.1/363.4 at 2900.

| H7 lines and input | VM alone | Eager alone | VM in pair | Eager in pair |
| --- | --- | --- | --- | --- |
| 1500 files | 7.5/7.3/7.7 | 7.0/8.0/7.3 | 6.9/7.1/7.8 | 7.9/7.7/7.8 |
| 1500 package | 16.3/16.6/15.2 | 17.3/17.6/15.6 | 17.9/17.8/16.3 | 19.4/18.5/16.8 |
| 2900 files | 7.5/7.5/8.1 | 9.6/9.5/9.1 | 8.1/7.7/8.9 | 8.5/8.7/8.2 |
| 2900 package | 21.8/22.3/21.1 | 22.2/21.8/21.6 | 23.8/29.8/20.1 | 24.7/24.2/20.5 |

First parallel package leaf edits at H7 cost 19.4/20.7 and 24.9/25.4 ms.
At 2900 lines each valid change checked one owner and reused 726. It
reached two module records, prepared one body, wrote one binding page and
compiled one eager entry. H0 compiled all 727 entries. H7 visited and
invalidated two native definitions for the leaf and 724 for the shared
rule. The latter includes the affected optimized callers. The rejected
signature stopped before emission. These are controlled Planck2D and
Neon Pinball shapes. The reported 645 and 990 ms demo totals are separate.

For the additional [13-module input](../scripts/hot_reload_demos.py)
run `uv run python scripts/hot_reload.py --cases demos --rounds 3`.
Each installation has eight concurrent actors with separate state and
a callback capturing its ID and the original result. Nine tile modules
supply 288 independent helpers. Time a shader edit, a rules edit and an
incompatible signature in that order. Use the same warm statistic as
above. This additional control was backfilled on the H0 checkout with
the same driver and each version's original rejection assertion.

| Input | VM alone | Eager alone | VM in pair | Eager in pair |
| --- | --- | --- | --- | --- |
| H0 files | 62.0/70.4/67.5 | 105.8/100.4/64.9 | 81.5/81.8/104.9 | 124.3/139.9/89.9 |
| H7 files | 8.4/9.3/10.5 | 9.7/9.4/10.4 | 10.5/11.0/15.1 | 11.4/10.9/15.9 |
| H0 package | 51.5/71.6/67.4 | 113.9/132.8/67.2 | 97.1/87.0/92.1 | 126.0/130.0/100.2 |
| H7 package | 23.5/30.7/34.1 | 29.5/22.8/24.9 | 46.7/41.2/41.0 | 49.5/42.5/41.5 |

Each version produced 576 positive per-actor observations between ready
and completion markers. Minimum/median/maximum ticks were
13952/43308/150439 at H0 and 1568/7790.5/31215 at H7. The intervals
include waiting for the controller and differ in length. They establish
progress only. Each actor checked old-to-new selection, the saved value,
exact visit count, unchanged score after rejection and its native entry
counter. Paired hosts publish independently. The [driver](../crates/kagari/examples/hot_reload/demos.rs)
joins each edit and checks each actor on each installation.

### Ten thousand corrections

Run `uv run python scripts/hot_reload.py --cases history --sizes 100000 --history 10000`.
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
[GC and late-batch tests](../crates/kagari-runtime/src/vm/tests/async_execution/closure_reload.rs)
also check weak ownership and safe tag reuse. The [worker test](../crates/kagari-runtime/src/compact/jit/tier/tests.rs)
fills a 1028-byte logical text budget with 257 independent four-byte
test entries. Retiring one removes it from the new snapshot. Its four
bytes still block new work after the old view drops while a single
escaped owner remains. Releasing that owner permits the next batch.
This isolates retirement from allocator residency and executable page
mapping. Logical worker limits exclude mandatory eager code, obsolete
directory pages still pinned by actors and allocator overhead.

### Concurrent JIT publication

The [Cranelift gates](../crates/kagari/tests/compact_jit/tiered.rs)
exercise both orders of a conflicting change, later sampling and native
entry. Eight unrelated batches overlap a prepared change, including one
straddling publication. The neighboring slot survives on the same page.
The separate installation control shares a worker and requires no retry.

For writer contention, use an isolated release control at
[the installation cursor](../crates/kagari-runtime/src/compact/jit/tier.rs).
On each fresh destination populate one or 4096 independent test bodies,
hold an unrelated job at the end of preparation and release it while
staging and switching the edit. Measure release to switch, excluding
finish, and release to job completion, including validation and install.
Use one warmup then 31 samples per row. Times are p50/p95 in µs.
These include scheduling and preparation tail, so they cannot isolate
mutex wait time.

| Worker destination | Replaced | Switch | Job completion |
| --- | ---: | --- | --- |
| Same | 1 | 2.7/4.3 | 5.8/9.0 |
| Same | 4096 | 2046/2310 | 2087/2368 |
| Other installation | 4096 | 2092/2696 | 16.9/21.7 |

All 93 edits switched without retry. A large edit can delay another
install on the same destination. A separate worker-generation probe
published 1024 jobs to one installation while reading a sibling with
no entries. Checking after every publication caused 1024 extra captures
on that sibling. Checking every eighth caused 128. Repeated unchanged
reads required none and its visible cutoff stayed zero. There is no
actor registry or per-actor delivery queue.
