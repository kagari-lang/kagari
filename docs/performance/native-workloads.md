# Native workload evidence

Decision-relevant summaries for the [workload plan](../plans/native-workloads.md).
Only the Windows **wrapping** run below matches the [AWFY scorecard](../plans/native-execution.md#scorecard).
Full per-run logs, intermediate pairs and raw counter dumps are retained in Git
history at commit `3fa074480`.

For a same-machine comparison of the private-call ABI and stack walks,
see the [Apple Silicon controls](native-call-abi.md).

## Windows AWFY and the redesign decision

**Baseline (`9f9559c18`, 2026-12-26):** Windows 11 x64, i9-12900K, Rust 1.101.0
MSVC, Cranelift 0.139.1, Zulu 17.0.7+7 (`-Xss16m`), workspace Release, 4 rounds
× (30 warmups + 11 samples), `--overflow-checks off` (K) vs warmed HotSpot (J);
all 112 workers passed and all 56 Kagari probes were full-native.

| Case | K ms | J ms | K/J | Paired K/J (range) | Pairs ≥2× | Control C/K |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Sieve | 28.538 | 20.679 | 1.380 | 1.364 (1.292–1.446) | 0/4 | 0.871 |
| Mandelbrot | 31.886 | 39.447 | 0.808 | 0.812 (0.765–0.821) | 0/4 | 0.980 |
| NBody | 14.936 | 9.958 | 1.500 | 1.507 (1.427–1.552) | 0/4 | 1.001 |
| Queens | 21.048 | 14.488 | 1.453 | 1.490 (1.180–1.737) | 0/4 | 0.983 |
| Permute | 18.965 | 13.139 | 1.443 | 1.446 (1.398–1.466) | 0/4 | 0.973 |
| List | 25.803 | 15.675 | 1.646 | 1.643 (1.244–1.671) | 0/4 | 0.855 |
| Towers | 21.635 | 15.875 | 1.363 | 1.368 (1.092–1.489) | 0/4 | 0.969 |
| Bounce | 17.474 | 10.062 | 1.737 | 1.696 (1.343–1.794) | 0/4 | 0.942 |
| Storage | 142.935 | 37.600 | 3.801 | 3.803 (3.548–4.176) | 4/4 | 1.020 |
| JSON | 136.075 | 48.891 | 2.783 | 2.786 (2.592–2.964) | 4/4 | 1.078 |
| Richards | 39.695 | 50.765 | 0.782 | 0.777 (0.764–0.787) | 0/4 | 1.005 |
| DeltaBlue | 27.995 | 10.468 | 2.674 | 2.689 (2.429–2.894) | 4/4 | 1.229 |
| CD | 58.996 | 23.373 | 2.524 | 2.535 (2.418–2.592) | 4/4 | 0.818 |
| Havlak | 175.637 | 27.469 | 6.394 | 6.124 (5.216–8.521) | 4/4 | 0.960 |

- **Verdict:** **1.834× overall** (1.551× micro, 2.481× macro), missing NA07
  and NA09; 5/14 cases miss `<2×` in every round. Even Java parity on Storage
  and Havlak leaves 1.460× overall. Checked vs wrapping (`C/K` geomean 0.973×)
  varies by case and does not justify a uniform arithmetic credit.
- **Storage call placement (Windows, checked):** unfolding 3 levels with root
  in `benchmark` cut builder calls 5,461 → 260/tree (−95%) and time −12.5%
  (147.6 → 129.1 ms); fixed depth alone did not eliminate leaf calls.

### HotSpot call sites and roots

Structural control on Windows 10 x64 (19045, i7-10700F), Zulu OpenJDK
17.0.19+10 Server VM, tiered C2, `-Xbatch -Xss16m`. Each fresh JVM used
one driver thread alternating 250 verified invocations each of the unmodified
[Queens](../../benchmarks/upstream/awfy/java/Queens.java) and
[Storage](../../benchmarks/upstream/awfy/java/Storage.java) benchmarks.
Two baseline processes agreed. One process per flag isolated recursive
inlining and frame-pointer use. Only C2 compilation output was inspected.
These observations provide no timing or scorecard result.

| Residual recursive call | Inlined recursive levels | Roots at the return PC | Distance to caller SP |
| --- | ---: | ---: | ---: |
| Queens `placeQueen` | 1 | 1 stack slot | 144 B |
| Queens with `-XX:MaxRecursiveInlineLevel=0` | 0 | 1 stack slot | 96 B |
| Storage `buildTreeDepth` | 1 | 4 stack slots | 176 B |
| Storage with `-XX:MaxRecursiveInlineLevel=0` | 0 | 3 stack slots | 112 B |

C2 passed the receiver in RDX and depth or column in R8, plus Random in
R9 for Storage. Both baseline methods inlined one recursive level and kept
the next call. The baseline Storage allocation at bytecode index 24 had
an empty map in the outer method and three stack roots in its inlined copy.
At index 29 the outer allocation slow path reported RBP and one stack root.
With `-XX:+PreserveFramePointer` it reported two stack roots instead.
The two recursive sites retained their baseline root counts and frame sizes.

Compare final machine sites and inline scopes separately. An empty map is
meaningful. A map entry describes a live location and cannot establish how
many extra stores or reloads GC caused. Inlining trades fewer dynamic calls
against potentially larger surviving frames. Measure both on the same graph.

### Private call root storage

Standalone Storage-shaped tree on Windows 10 x64 (19045, i7-10700F),
rustc 1.100.1 MSVC, release fat LTO, Cranelift 0.139.1 native speed JIT
and LLVM 22.1.8 Win64 AOT (O2 IR, statepoint rewrite for maps, O3 codegen).
Default build parallelism and dependency features. No Kagari runtime.
One thread, five fresh processes per backend mix, shuffled variants,
two warmup and eleven measured batches of 350 trees. Warm code and reused
arena with seed and cursor reset. Generation and loading excluded.

Median of process medians in microseconds per depth-seven tree. Same
5,461 allocations, 266,728 bytes, stack comparison and no leaf expansion.
Scan includes 65 Runtime exits and root reads. No timed relocation.

| Representation | Cranelift, no exit | LLVM, no exit | Cranelift, scan | LLVM, scan |
| --- | ---: | ---: | ---: | ---: |
| Fixed depth-indexed array, bounded control | 18.09 | 17.01 | 19.71 | 18.38 |
| Link a three-word record per collecting edge | 26.97 | 25.18 | 28.07 | 26.52 |
| Dense bank, checked index passed to children | 19.18 | 18.26 | 20.22 | 19.20 |
| Backend maps and fixed-frame walker | 17.46 | 15.30 | 20.40 | 18.31 |

The [design](../plans/proposals/native-call-abi.md) uses the dense bank
to avoid per-edge links and target-specific walking. With ample space,
maps still beat the dense bank, particularly on LLVM. The median paired
dense overhead over maps was 9.8% on Cranelift (7.9–25.0%) and 20.0%
on LLVM (19.0–22.1%). Revisit with real exit rates and root widths.
Expanding only the 4,096 leaf calls reduced dense times to 12.51 and
13.48 microseconds respectively.

Separate checks moved objects, changed the dense bank base, poisoned
old storage and resumed across nested callbacks. The oracle checked live
parents, all child links, lengths and final seed. Each frame had at most
one live root. The bank used a fixed test capacity with a refusal path.
This does not measure growth, physical trace capture, real GC, Kagari
publication or the Java gap. Require integrated controls before migration.

## Publication table counterexample

Pre-W6 Windows probes (`eb632e59c` / `7b13bf7ef`, checked) tested flattening
publication tables: flattening Native slots + address rows moved JSON −13.9%
and Havlak −8.3% even though JSON made zero closure reservations (showing
code-layout sensitivity). **Decision:** keep persistent publication tables
([JB3](../plans/native-workloads.md#jb3-retain-publication-tables)).

### Call placement and escape counterexamples

- **JI1 (dispatch):** DeltaBlue `Constraint::variables` exhausted 8 predictions
  before word 35; forwarding one site removed 12,000 closure helpers (−14.5%).
- **JI2 (final uses):** relaxing root liveness in CD still rolled back all 12
  coordinate expansions after `StaticRoot` barriers (0 net reduction).
- **JI4 (residual calls):** manual Havlak/DeltaBlue traversal expansion gave
  −23% to −31% by changing both dispatch and allocation; see
  [JI4 analysis](../plans/native-workloads.md#ji4-closure-construction-at-the-first-use).
- **Java attribution controls:** disabling targeted C2 inlining slowed Storage
  +30.7–34.0%, DeltaBlue +16.2–32.0%, Havlak +9.4–20.3%, CD +6.5–8.2%, JSON
  +1.2–4.3%. Neither allocation volume nor escape analysis alone explained the
  gap (disabling Java EA left JSON at 151.3 MB and Havlak at 29–31 ms).

## Post-GC comparisons

Checked macOS arm64 (M1 Max, Rust 1.100.0, Release) progression from W6
`2489889bc` to integrated `dda6749e2` (2026-12-26). Combined integration scored
**1.738× overall** checked vs HotSpot (1.616× micro, 1.979× macro; −5.95%
paired geomean vs W6, 6 paired `<2×` misses including Queens). Key isolated
findings (full intermediate tables in Git `3fa074480`):

- **JB1 / W3:** shared closure binding reuse removed per-hit lease clones
  without regressing allocation paths.
- **JI1 (repeated receivers):** caching static prediction choices per receiver
  SSA ID removed the DeltaBlue site-placement cliff without an indirect framed
  ABI.
- **JB2 (scalar & managed calls):** direct scalar leaves removed Native bridges
  for installed math; Guard and buffer moves remained on checked slot paths.
- **Integer carriers / NI08:** checked/overflowing ops reuse prepared call
  slots; component placement alone regressed wide matches.
- **Guarded factories (JI2):** read-only prefix sharing helps recursive edges
  with sunk inputs, but long chains and all-accept controls repeat work.

### Closure first use

Sinking deferred unpublished closures into residual arms (JI4) reduced
allocations on empty paths without establishing a whole-suite speedup; residual
calls remain framed pending the non-leaf expansion gate.

### Execution outside AWFY

Non-AWFY reload and eight-actor game-tick controls on `dda6749e2` showed wide
run-to-run variance on short ticks; keep reload and multi-actor tick evidence
separate from AWFY aggregates.

## Collector controls

macOS 26.6.2 arm64 (M1 Max, Rust 1.100.0, Cranelift 0.139.1, Release, checked
arithmetic) comparing G0 (`d104d5099`, synchronous), G3 (`45ddf472e`, young +
page reuse), matched `Sync` (G6 visitor/Minor + synchronous Major) and G6
(`2489889bc`, incremental Major). Full pressure/census tables are in Git
`3fa074480`.

| Workload | Control → G6 | Elapsed Δ % | Peak RSS MiB | Frame GC P99.9 / max ms | G6 Major P99 ms |
| --- | --- | ---: | --- | --- | ---: |
| 150 MiB graph (10 × 540k frames) | Sync → G6 | +0.24% | 194.2 → 194.4 | 0.012 / 22.92 → 0.146 / 1.787 | 0.153 |
| 150 MiB graph (4 × 310k frames) | G0 → G6 | −38.45% | 338.5 → 187.3 | 17.91 / 52.91 → 0.155 / 1.430 | 0.161 |
| 150 MiB graph (10 × 540k frames) | G3 → G6 | −2.22% | 193.8 → 194.4 | 0.021 / 47.98 → 0.157 / 29.40 | 0.164 |
| 8 MiB mixed (4 × 25k frames) | G0 → G6 | −33.48% | 33.0 → 30.9 | P99: 0.847 → 0.127 (6.65×) | 0.137 |

- **AWFY collector-only deltas (checked, G0 → G6):** Havlak **+17.13%**,
  DeltaBlue **+4.36%**, Towers **+4.14%**, JSON **+1.64%** (barrier overhead
  on Richards/List/DeltaBlue stayed <3%, but Havlak and Towers remain open).
  Raising spare credit 2 → 6 MiB did not justify extra retention.

### Limits, large replacements and external roots

- **Tight quota (151 MiB):** forced a 54.742 ms GC frame (emergency full trace).
- **Large ring (524,288 slots):** ~96 MiB higher peak than Sync.
- **Mass 128-byte lease replacement:** −12.17% throughput (−11.56% repeated),
  missing the ordinary 8% throughput target.
- **Excluded policies:** delaying sweep or capping old work hid accumulating
  debt (earlier 32+8 MiB control peaked at 1,304 MiB vs G6's 128 MiB); no
  separate quota scheduler was adopted.

## Independent reservation controls

[09 design](../plans/proposals/architecture/managed-memory.md) ·
Standalone Rust (`allocation_runs.rs`). **Not a W6, JIT or
AWFY timing.** Compare two compiled word drains, not a copying nursery or the
cost of a single instruction. Both take the lowest free slot, check a shared
byte ceiling and write one ordinal in its first eight bytes. `Bits` clears one
bit per claim. `Runs` extracts the next contiguous extent from the same mask
and bumps a byte offset within it. Both include opening each word. Neither
returns to an owner on its last bit as the generated path must today. The
optimized x64 `Runs` store retains a bounds check absent in `Bits` (`rustc`
with `--emit asm`). A target backend may generate different checks and spills.

Windows 11 x64 build 26300, i9-12900K, 24 logical CPUs, rustc 1.101.0 MSVC,
LLVM 23.1.8. `rustc --edition 2024 -O -D warnings benchmarks/tools/allocation_runs.rs -o target/allocation_runs.exe`;
no dependencies, Cargo features or compiler job override. Five fresh serial
processes reusing that binary; one worker, no core pinning or cache flush.
Each pattern drains the first 64 slots of 4,096 logical 4 KiB pages at 48 B
stride (16 MiB buffer, not page-aligned by contract). Reverse the mask on odd
pages. Prefill the entire reused buffer with a sentinel before every timed pass;
verify final charge and all bytes against independent linear enumeration after.
Exclude compilation, startup, storage allocation, prefill and checks. Two warmups,
twelve passes per kernel with alternating order. Median of process medians in µs;
ratios are median and range of **paired** process ratios, above 1 favors Runs.
Compare **within** each pattern; the number and locality of stores can differ.

| Free slots per word | Claims | Bits µs | Runs µs | Bits / Runs |
| --- | ---: | ---: | ---: | ---: |
| 64 contiguous | 262,144 | 470.00 | 506.45 | 1.000 (0.928–1.078) |
| 32 contiguous | 131,072 | 256.40 | 275.75 | 0.969 (0.930–0.996) |
| 4 runs of 8 | 131,072 | 295.50 | 299.85 | 0.997 (0.875–1.018) |
| 32 isolated | 131,072 | 361.60 | 451.65 | 0.803 (0.656–0.881) |

No consistent dense win; isolated holes favor Bits in all five pairs. **Do
not replace the bitmap with this cursor.** A larger fresh-only extent, a
cheaper owner transition or fewer allocations is a different experiment.
No real object initialization, allocator call, root publication, GC, partial
word interruption, page switching policy or fragmented long-run trace here.

[Storage](../../benchmarks/suites/awfy/micro/storage.kgr) geometry only: 1,365
four-child arrays and 4,096 leaf lengths from [the benchmark seed](../../benchmarks/suites/awfy/som/random.kgr),
one x64 reference per slot, 8 B header, all arrays retained together. Raw
266,728 B. Current classes charge 346,416 B on at least 90 pages; adding 80
and 96 charges 294,032 B on at least 77 (15.1% less charge). Conversely,
**one actor** retaining one 72 B and one 88 B object charges 256 → 176 B but
needs one → two pages. At 1,024 such actors this is 4 → 8 MiB minimum page
storage. No wrappers, spares, side metadata, RSS or actual survival inferred.

## Offline models

An earlier offline C++ prototype modeled register ABI, broad inlining and
copying nursery options; its projected savings (e.g. 81.3 MB direct-old array
assumption and 1.143× scenario) did not reflect actual W6 (`LARGE` arrays,
card tracking, hole reuse and packed enums). Treat offline estimates as
unvalidated hypotheses—use the [next-machine protocol](../plans/native-workloads.md#research-protocol-for-the-next-machine)
on real W6 binaries instead.
