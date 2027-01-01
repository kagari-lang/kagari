# Interpreter evidence: when a faster path is not a win

[Open gates](../implementation-roadmap.md#interpreter-performance-follow-up) · [Protocol](../../benchmarks/README.md#beforeafter-workflow) · [Whole applications](applications.md)

Ratios here are elapsed candidate/control unless marked. Historical
matched suite: vendored PUC Lua 5.4.9, warmed interpreter, no JIT. Count
work and inspect code in separate runs. A range is not a confidence interval.
The suite and execution policy changed; do not splice campaigns.

## IP12 lifecycle

17 October 2026, `88e87fd4` → `c2e6fbbc` (IP09 admission/return and IP10
predicate inlining, no IP11 changes). Windows 11 i9-12900K, 24 logical
CPUs, about 64 GiB, Rust 1.99.0 LLVM 23.1.1, release defaults, default
jobs, SDK source/native, no overlapping builds or probes.

The [existing paired procedure](../../benchmarks/README.md)
uses seven alternating baseline/candidate process pairs, three warmups and eleven
checked execution samples per route. Pass/fail uses the median of seven within-pair
candidate/baseline sample-median ratios, not the ratio of pooled medians. Pair
ranges are not confidence intervals. Workloads, algorithms, result checks and
cancellation/checked-arithmetic policies are unchanged. Compilation, verification,
preparation and linking are outside execution timers. Setup is diagnostic, measured
once per process; processes reuse warmed execution state.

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

Separate diagnostic runs passed all eight owned controls, three-cycle
reuse and zero-net requested bytes after teardown. Calls/recursion still
made seven Rust requests, initialized 360,090/1,182,132 bytes and moved
zero, without managed allocations or GC. Not a bound on RSS or tail time.

### Rejected collection experiments

IP11 tried carrying map membership through fallible reservation and commit,
using Entry only with spare capacity; a full occupied table still needed
two lookups. The Vec path reused nominal and element admission, not late
borrows, bounds or final checked writes. Preserve original keys, custom
Hash/Eq reentry, structural revisions and failure atomicity.

The predeclared target was 0.98 for each affected workload, other controls 1.05:

| Candidate | maps | arrays | interface control | Disposition |
| --- | ---: | ---: | ---: | --- |
| Map + sealed Vec | 0.97634 | 0.98290 | 1.07466 | Reject Vec target miss and control regression. |
| Independent map only | 0.98530 | 0.98599 | 1.00075 | Reject map target miss. |

The independent map-only result does not attribute the first interface
regression. Neither was an enum representation experiment.

## Independent bytecode gates

Historical hoisted constants and polling differ from later images. Keep
these failures separate from IP12 and from each other. Same seven pairs,
three warmups, eleven samples, default release jobs, source/native,
warmed VM execution, preparation outside timing.

- **BO04, 19 October.** Windows 11 i9 above, Rust 1.99.1 MSVC. `06172d5e`
  versus `9e739cd7` plus the completion-publication correction (image
  `7992458ac991`). 39/43 passed; arithmetic 0.691811 and branches 0.719951.
  These four exceeded 1.05, including two tiny single-root deltas:

| Row | Paired median ratio | Pair min..max | Gate |
| --- | ---: | --- | --- |
| admit / roots_1_tail_complete | 1.076923 | 0.636364..1.083333 | <=1.05, **fail** |
| collect / roots_256_forward_cancel | 1.068182 | 0.763636..1.361111 | <=1.05, **fail** |
| collect / roots_256_random_cancel | 1.067797 | 0.657143..1.238095 | <=1.05, **fail** |
| retire / roots_1_tail_cancel | 1.100000 | 0.625000..1.111111 | <=1.05, **fail** |

- **BO08, 27 October.** `03246d94` → `f6aa9cbc`, Windows 10 19045,
  i7-10700F, 16 logical CPUs, 64 GiB, Rust 1.99.1 MSVC. The starting
  16 non-entry comparisons were 1.47–100.84× Lua. After loop placement
  `direct` still took 179.7 vs 119.4 µs. The lifecycle control passed
  22/24 unrestricted: forward-complete collection 1.101449
  [0.324786–2.033333], random-cancel 1.078947 [0.490683–1.586667].
  Same images on CPU 2 failed forward-cancel 1.271429 [1.029412–2.25]
  and random-complete 1.273973 [0.739496–2.197183]. Do not pool them.

On the i7, the BO11 image (`95e252b1`, image `f88ec00086c0`) passed
**24/24 lifecycle controls** in seven pairs against `f6aa9cbc`. The worst,
`admit/roots_1_tail_cancel`, was exactly 1.05. That image failed Host callback
at 1.0725 and Native at 1.0886. After the arithmetic adapter repair, the final
BO12 image (`207901bd948e`) passed the original, forms and numeric suites.
BO12 **carried forward the BO11 controls without rerunning them**: those
fixtures used typed RR/RK operations, not the repaired `Value` adapter or
shared KR/KK arithmetic. Neither result closes [BO04 or BO08](../implementation-roadmap.md#bytecode-optimization)
or IP12.

On the i9, same Rust 1.99.1, BO13–16
`36c4419c` → `41d613a9` reduced executed events for n=50,000 from
300,008 to 200,007 (arithmetic 0.77414). BO17–19 `817147a7` →
`19aa9570` held bytecode fixed (0.92315 vs 0.95 target). Common-tail
dispatch missed at 0.95635; equal-length-only missed at 0.97106 and
arrays 1.05377, with an outlined comparison and stack result.

A historical diagnostic removed only the scalar loop cancellation poll.
Arithmetic medians went from 465.0 to 442.4 µs in seven alternating pairs:
median ratio 0.95386 (4.6% less elapsed time), range 0.92461..0.96505. All other
scalar polls and outer cancellation checks remain. The same-image A/A control has
median ratio 0.99531, range 0.96845..1.04597. Unchanged Lua logic also speeds up
in the ablation comparison (paired ratio 0.91325), so this is an observed image
difference, not an isolated atomic-load cost. Code-generation/layout effects and
environmental variation remain possible contributors.

### Direct scalar work

On the historical Windows `direct` case, the stream had already folded
`i += 1` to one constant-operand operation. Inspect the [frozen scalar
loop](https://github.com/kagari-lang/kagari/blob/eaefa543d3099e94337698ccf60a99f95ad105e9/crates/kagari-runtime/src/frame/cursor/scalars.rs)
with the matched verified stream. A 48-byte site still selected the
operand form, bank, indirect kernel and destination. On success the
kernel returned a stack `Result`. Counting executed paths yielded 25,001
site lookups, 30,001 indirect calls, 35,002 reads, 25,003 writes and
60,002 carrier checks, including constants. This is work derived from
handlers, not a time share or a description of current dispatch. It
explains why counting only encoded words missed the second selection.

## Dispatch and calls

9 December 2026, Windows 10 19045 i7-10700F, Rust 1.100.0 MSVC,
release default features and jobs. Against `be1b772cb`, rotate seven
rounds of fresh executables per workload without pinning, three warmups
and eleven samples; setup excluded. Prepared records plus the initial
call split gave minimum ratios 0.90 calls and 0.94 Fibonacci. Switching
frames inside the loop, reading only required lanes by reference and
avoiding per-instruction bank hoists gave median ratios 0.43 and 0.46;
direct/helper/interface 0.48/0.42/0.66, byte state 0.92. Still 49.3 ns
per Fibonacci call vs Lua 21.10 ns. Do not compare minima as medians.

The follow-up used **another host**: Windows 11 26300 i9-12900K,
Rust 1.100.0 MSVC, release VM, `314e36a43` (Runtime `7bc90dfa0`),
seven alternating pairs on frozen matched images, 1.05 controls.

| Test | Decision evidence |
| --- | --- |
| Link exact f64 add/multiply | Retained; `float_f64_loop` 868.6 → 622.0 µs, 0.718 [0.710–0.728]. |
| Fold adjacent sole-use literal into subtraction | Reject despite 7/7 wins. Fibonacci(20) 218,912 → 207,967 events; 0.981 [0.964–0.995] missed 0.970. |
| Checked scalar Cell dispatch | Reject despite both targets passing. Host reference-array 1.092 [1.061–1.116], slower 7/7; Script-only 1.001. No evidence of a Host implementation change. |
| Move failure diagnostics out of line vs `95e1f031f` | Both fields passed but Host callback 1.108, Native 1.087, string calls 1.080 and constants 1.109, slower 7/7 each. The successful Native path added overlapping `NativeOutput` stack copies. Isolate that before changing `Fault`; no measured stall attribution or full failure-injection validation. |

### ARM64 control

10 December, `7a920fad3` frozen control, M1 Max 10 CPUs 32 GiB on AC,
macOS 26.6.2, Rust 1.100.0 LLVM 23.1.5, default release jobs, single
threaded warmed VM. Seven alternating fresh pairs per candidate, three
warmups and eleven samples. All 45 original, forms and micro checksums
required. Separate frozen vs final Lua campaigns are **not** those pairs.

| Decision | Why |
| --- | --- |
| Dense switch withdrawn | ≤256 entries, ≥50% dense, identical artifact and micro inventories. No search or spill, yet 1.0210 [1.0105–1.0530], 0/7 wins. |
| Checked kernels and widening moves withdrawn | Byte state 0.7235 [0.7160–1.2680], only 4/7; widening 0.6753 [0.6691–1.2206], 5/7. Both varied by workload order despite all median guards passing. Converting 25,000 casts to moves left 155,013 events. |
| Interface admission withdrawn | Timing passed, but loop 11,264 → 13,376 B, stack 736 → 848 B, SP/FP operands 182 → 310, recurring operand and frame spills. |
| Checked scalar arrays retained | 0.8612, 7/7, prior retained image 0.9776 on the same comparator; Host array 0.9785. No authority to skip bounds or retention checks. |

A strict widening preserves canonical bits for unsigned sources or signed
to wider signed, not `i8(-1)` to `u32`. Check every producer before reusing
that fact: constants, typed operations, merged/staged lanes, heap and static
loads, parking, task completion, raw ingress, Native replies and retained
code. Capacity is not initialization. Zero-write copy elimination had an
estimated 2.2% upper contribution on the screened site, shared constants
saved no Fibonacci dispatch and neither target latch met the same-scope
fusion rule. These were screens, not paired wins.

Final `f7c6e7462`, seven fresh processes per suite, medians of within-process
VM/Lua times. Keep the outlying ratios, not just arithmetic:

| Workload | Kagari µs | Lua µs | Kagari/Lua [process range] | Frozen Kagari/Lua |
| --- | ---: | ---: | ---: | ---: |
| `fibonacci` | 1022.959 | 353.167 | 2.900× [2.875, 2.923] | 3.012× |
| `entry` | 0.083 | 0.031 | 2.654× [2.617, 2.751] | 2.672× |
| `calls` | 414.000 | 226.125 | 1.833× [1.824, 1.836] | 1.860× |
| `branches` | 1294.416 | 816.958 | 1.576× [1.568, 1.606] | 1.590× |
| `arithmetic` | 532.292 | 387.500 | 1.376× [1.344, 1.389] | 1.369× |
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

## Dispatch controls

13 December, Windows 11 26300 i9-12900K, Rust 1.100.0 MSVC, default
release jobs/features, warm VM, no cancellation. In the isolated 16-byte
grouped prototype, CPU 2, seven alternating pairs per suite, reverse case
order every other pair of rounds. The numeric matrix uses Lua numeric `for`
and Kagari `while`, unlike a matched `while` experiment. Times µs. The
last two loops executed **no** specialized actions and still lost 7/7.

| Case | Stock | Grouped | Lua | Grouped / stock [range] | Grouped / Lua |
| --- | ---: | ---: | ---: | ---: | ---: |
| `numeric_i32` | 645.4 | 363.6 | 349.6 | 0.554 [0.550, 0.592] | 1.030 |
| `numeric_u32` | 941.8 | 490.1 | 348.3 | 0.519 [0.506, 0.527] | 1.404 |
| `numeric_u64` | 926.3 | 393.5 | 351.7 | 0.426 [0.414, 0.434] | 1.114 |
| `numeric_i64` | 864.9 | 848.2 | 349.4 | 0.973 [0.955, 1.022] | 2.428 |
| `numeric_f64` | 539.1 | 549.2 | 277.9 | 1.024 [0.992, 1.041] | 1.987 |
| `string_eq_equal_length` | 953.7 | 1007.0 | 955.6 | 1.0559 [1.0457, 1.0713] | 1.063 |
| `struct_field_flat_rw` | 1879.7 | 2015.6 | 1013.8 | 1.0686 [1.0561, 1.1272] | 2.019 |

Reject (67/69 guards). A separate flat-key table passed 68/69 but failed
alternating f64 multiply/add at 1.0576 [1.0209–1.0751]. Keep floating and
integer selection distinct. Neither experiment isolates branch prediction.

**Selection versus operand source.** On the same CPU, freeze stock for
each comparison. Rotate 32 matched loops across three blocks, 20,000
iterations each, three warmups and eleven alternating samples. Take block
then process medians and compare ten alternating process pairs. Use seven
pairs for the ordinary suite; count events separately. The 12-byte split
selector restored floating branches but outlined checked integer work.
Mixed u32/u64 lost all ten pairs (1.0780/1.0869); eight of ten ordinary
numeric medians exceeded 1.05, including i64 at 1.1523. Inlining through
the checked width primitives instead passed all 69 ordinary guards.

Against that revised stock, selecting a register, signed byte **or zero**
sped up all three mixed loops but lost flat fields at 1.0539
[1.0238–1.0785]. Both field runs executed 500,046 instructions with identical
opcode histograms and no numeric escapes. Using the required zero byte for unary
forms left only two choices. Mixed i32/u32/u64 took 0.770/0.913/0.906
of stock; flat fields passed at 0.9917, array reads were worst at 1.0265.
Neither identical counts nor changed code size identify the machine cause.

### Entry timing control for P1 and later comparisons

The `5c0a775a8` parity series used seven alternating release pairs, three
warmups and eleven samples. A cursor variant reached 0.858 arithmetic
but failed entry 1.175. For a 1,000-call `40 + 2` batch, the argument
trial failed entry 1.214 and identical P0 images under different path
lengths gave 1.222 [0.736–1.265], losing all four forward pairs. Equal
two-byte names in one directory, verified identical hashes, gave A/A
1.000 [0.973–1.037]. Do not pool the path-confounded trials or diagnose
alignment without evidence. Under matching paths the argument image
`26e923dfe5` passed entry but still lost array write/read 1.057
[1.038–1.065] despite identical 60,011 events. A closure trial
`4e6173c290` missed field R/W just above 1.05 before rounding. Static
field-kind dispatch `7d458d616b` hit enum 0.945 but missed Option 0.975
vs 0.970. All were withheld.

The dense cursor also had a storage cost independent of the entry noise.
Across 8,808 instructions in 11,567 words, 12 B per instruction plus 4 B
per word cost 9.5% more than 12 B per word before headers. Numeric control
reached 0.790 against P0, but script calls took 1.052 [1.037–1.075]. A
single weak closure key failed matched entry at 1.267 [0.823–1.334], with
opposite directions by order. A shared identity/origin bundle (`44f4f540f5`)
improved `result_chain` to 0.837 yet lost all seven `call_one_arg_scalar`
pairs (1.094 [1.061–1.111]). That control never resolves an error. The
bundle changed every prepared function; the timings do not isolate stride.

## Propagation

13 December, same Windows release environment. The first plain Result
image removed implicit trace capture. Seven alternating process pairs,
three warmups, eleven checks per process. This is a semantic change, not
an optimization preserving the old diagnostic contract.

| 50,003 iterations | Before → after (ms) | Paired ratio [range] | Faster |
| --- | ---: | ---: | ---: |
| `result_chain` | 19.3338 → 11.9545 | 0.6194 [0.604, 0.738] | 7/7 |
| `option_chain` | 10.5876 → 10.8268 | 1.0265 [0.997, 1.101] | 1/7 |
| `array_ref_rw` | 1.1312 → 1.2372 | **1.0834** [0.774, 1.118] | 1/7 |
| `struct_field_flat_rw` | 1.2040 → 1.2825 | **1.0596** [1.010, 1.077] | 0/7 |
| `struct_field_rw` | 1.4591 → 1.5368 | **1.0510** [1.042, 1.063] | 0/7 |
| `array_ref_rw_host` | 1.2774 → 1.3456 | 1.0498 [1.042, 1.068] | 0/7 |

Result fell 38.06% despite 2,425,147 → 2,450,148 Compact events. It still
executes 175,011 direct calls and 175,010 enum constructions. Option stayed
at 2,125,135 events with the same call/construction counts. VM/Lua changed
from 8.70 to 4.84 for Result and 4.84 to 4.49 for Option. Lua itself slowed
(e.g. paired 1.110 on Result and 1.238 on `array_ref_rw`); these ratios do
not establish an Option speedup or explain the VM regressions.

The **three failed 1.05 guards remain unattributed**. A later comparison
used precompiled VM-only micro inputs, warm dependencies, seven alternating
pairs, three warmups, eleven samples, 50,003 alternating successes and
failures. Image prefixes P1 `2af8cb7e9bb6`, P2/P3 `347727de8af8`, P4/P5
`4065963ec9a5`. Do not multiply ratios across experiments.

| Comparison | Workload | VM ms before → after | Paired ratio [min, max] |
| --- | --- | ---: | ---: |
| P1 → P2/P3, unpinned | Option | 10.8605 → 5.3883 | 0.4996 [0.4855, 0.5019] |
| P1 → P2/P3, unpinned | Result | 12.1326 → 5.8026 | 0.4783 [0.4692, 0.5152] |
| P2/P3 → P4/P5, CPU 2 | Option | 5.4237 → 4.4125 | 0.8187 [0.8095, 0.8246] |
| P2/P3 → P4/P5, CPU 2 | Result | 5.8802 → 4.8048 | 0.8267 [0.6969, 0.8507] |
| P2/P3 → P4/P5, CPU 2 | short-lived user enum | 3.4975 → 2.8475 | 0.8056 [0.7952, 0.8444] |
| P1 → P4/P5, CPU 2 | Option | 10.7065 → 4.4094 | 0.4106 [0.4028, 0.4220] |
| P1 → P4/P5, CPU 2 | Result | 11.9422 → 4.7581 | 0.3984 [0.3861, 0.4774] |

The unpinned full P2 → P4/P5 run failed `string_concat` 1.0569. An earlier
record image missed tail recursion vs P1 at 1.0625. Both final CPU 2 comparisons
passed 29/29 with chain targets 0.95; tail recursion vs P1 was still 1.0486
[1.0345–1.0764]. Neither control recovers a pre-P1 denominator.
