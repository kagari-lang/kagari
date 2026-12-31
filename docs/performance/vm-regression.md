# Windows interpreter regression: dispatch, calls and indexing

[Evidence index](../performance-baseline.md) · [Historical Windows baseline](applications.md#portable-windows-versus-arm64) · [Open work](../implementation-roadmap.md#interpreter-performance-follow-up)

The 14-case AWFY score fell from **0.9919 to 0.7008** relative to PUC Lua.
Two effects reproduce **within one VM binary**: a tuple in an untaken branch
slows a scalar loop by 44%, and changing only the form of the `u64` loop bound
cuts Sieve time by 18%. Neither explains all workloads. JSON and DeltaBlue
nearly double in elapsed time without a corresponding increase in observed
instructions. Start with dispatch and linked numeric selection, then measure
call ownership and string transfers independently. Do not roll back the frame
or reload model on this evidence.

## What was measured

Windows 11 Pro build 26300, i9-12900K (24 logical CPUs), about 64 GiB,
`x86_64-pc-windows-msvc`. The December 31, 2026 measurements used Rust/Cargo
1.101.0, LLVM 23.1.8, workspace Release opt-level 3, default Cargo parallelism,
`kagari-bench` with SDK `source,jit,stdlib`, normal GC and checked arithmetic
unless noted. One single-threaded worker at a time. Timings are warm execution
only, not compilation, verification, loading or first-call latency. OS caches,
frequency and background load were uncontrolled.

- **Recent** is the measured `8cbdbfdc6` working tree with changes in the six
  files subsequently committed in `86704add6`, not a clean rebuild of that
  commit. The frozen worker matches the full run's SHA-256
  `70b8e2c51f0aef6442f543368c4a1bee1ee5bd5c15664976fdd71fee871adbb3`.
- **Old** in the short comparisons is `677e0adb2` rebuilt with 1.101.0, not
  the historical 1.100.0 binary. Release did not yet request fat LTO. Recent,
  **P1** (`e4abdf99b`, pending publication) and **P2** (`16258e196`, stack
  maps) use the fat LTO default introduced in `32ba6d2a4`. Cross-build
  differences include code generation and layout, not just VM source edits.

### Full inputs: Lua elapsed / VM elapsed, higher is better

| Windows measurement | Micro (9) | Macro (5) | All (14) |
| --- | ---: | ---: | ---: |
| Historical `677e0adb2` | 0.9083 | 1.1621 | 0.9919 |
| Recent | 0.7157 | 0.6747 | 0.7008 |

The recent [official-size comparison](../../benchmarks/suites/awfy/README.md#official-size-comparison)
used vendored PUC Lua 5.4.9, two alternating rounds, two warmups and three
unbatched samples per process. Take the median of the two within-round
Lua/VM ratios per case, then their geometric mean. Round scores were 0.6962
and 0.7045. All 14 separate VM probes reported interpreted frames and zero
JIT/AOT frames. Build and KBC preparation took 242.15 s and 1.10 s respectively
(14 cache misses, four compiler workers); neither enters the score.
This is a comparison of two campaigns, not a commit bisect: Lua times,
workload sources, compiler and build settings changed.

### Short inputs: VM elapsed, lower is better

Use the [AWFY dev inputs](../../benchmarks/suites/awfy/cases.csv), frozen
workers and precompiled KBC. Each case ran in forward then reverse worker
order on logical CPU 4, one warmup and three unbatched, result-checked samples
per process. Report the pooled median of six samples and observed min–max,
not the official scoring statistic. Old consumed its own artifacts. P1, P2
and Recent produced identical KBC hashes for each of these five cases.
Instruction counts came from separate observer runs; they are not counts of
physical dispatches in the timed runs.

| Case (input) | Old ms [range] | Recent ms [range] | Recent/old | Observed instructions, old → recent |
| --- | ---: | ---: | ---: | ---: |
| Sieve (150) | 23.34 [22.44–24.20] | 56.92 [52.64–61.30] | 2.44× | 13,150,059 → 15,660,609 |
| JSON (3) | 20.58 [19.18–24.53] | 39.43 [36.55–43.30] | 1.92× | 4,180,627 → 4,258,690 |
| DeltaBlue (900) | 31.65 [30.72–37.84] | 67.11 [66.28–70.09] | 2.12× | 7,373,991 → 6,998,042 |
| NBody (15,000) | 27.78 [27.38–31.42] | 30.25 [29.26–31.43] | 1.09× | 12,060,773 → 11,760,752 |
| Storage (30) | 32.81 [30.38–35.79] | 31.14 [29.85–34.26] | 0.95× | 6,670,331 → 5,406,851 |

NBody and Storage overlap across builds. Neither supports a uniform slowdown.
Recompiling with overflow checks off on Recent changed Sieve 56.63 → 55.42 ms,
JSON 38.64 → 37.04 ms and DeltaBlue 69.69 → 67.95 ms. These small differences
are within run-to-run variability and do not justify relaxing checked arithmetic.
Both policies still use a VM that supports runtime policy selection.

## Same-binary controls

The following diagnostic programs used the same short timing protocol and
Recent VM, with variants compiled by P1. They are not scored AWFY replacements.

### An untaken tuple branch changes the hot loop

For `n = 150`, compare no prefix, `if n < 0 { return cold(n); }` with an
identity function, and `if n < 0 { val (x, y) = cold(n); return x + y; }`
with a function returning `(n, n + 1)`. The loop increments `i` until
`n * 20000`; the call controls use `n * 2000` and either `i = step(i)` or
`step(counter); i += 1;` with a mutable integer field. Check the final count.

| Hot work | No prefix ms | Scalar cold path ms | Tuple cold path ms | Tuple vs scalar |
| --- | ---: | ---: | ---: | ---: |
| Integer loop | 16.44 | 16.09 | 23.19 | +44.2% |
| Scalar direct call | 10.75 | 10.83 | 13.75 | +27.0% |
| Object argument and field update | 12.19 | 12.02 | 16.09 | +33.9% |

The loop executed 3,000,001 `JumpIfLtI32`, 3,000,000 `AddI32Imm` and
2,999,999 `JumpBack` in every variant. No tuple was constructed on this path.
The [dispatch loop](../../crates/kagari-runtime/src/vm/dispatch.rs) asks for
`body.access(pc)` before ordinary dispatch and tracks completion afterwards.
With a component map, even a miss checks the [ordinal bitmap](../../crates/kagari-bytecode/src/verify/frame.rs).
A hit additionally computes the row index. The bitmap check is visible in
x64 code. [CallHandoff](../../crates/kagari-runtime/src/vm/call.rs) also uses
caller-wide `values.is_some()` to place the child above the caller and copy
arguments. This protects component locals beyond the wire window. The test
isolates the cold source change, not the individual costs of lookup, bank
placement and copying. See `af800cc6c` and `5db64b718` for the frame changes.

### Sieve exposes missing numeric selections

`55ff83efe` changed [Sieve](../../benchmarks/suites/awfy/micro/sieve.kgr) to
`u64` indexing. The old fused integer comparison gave way to a numeric
operation and a separate branch. The increase of 2,510,550 observed steps
matches the number of inner and outer loop comparisons. The [linked numeric
keys](../../crates/kagari-runtime/src/code/numeric.rs) cover `ADD_U64` and
`LT_U64`, but not `SUB_U64` or `LE_U64`; unmatched operations use the
body-local operation table.

| Same `u64` workload, verified 669 primes per sieve | Median ms | Range ms |
| --- | ---: | ---: |
| Original `i <= size`, `flags[i - 1]` | 58.44 | 52.99–68.03 |
| Precompute `limit = size + 1`, use `< limit` in both loops | 47.97 | 47.42–53.36 |
| Zero-based cursor, `step = i + 1`, start `k = i + step` | 39.22 | 38.25–42.16 |

The strict-bound control adds only 150 immediate numeric operations and
keeps the hot comparison count. The third form also removes work; its gain
is not a measurement of a specialized subtraction. Adding one to an arbitrary
`u64` limit is **not** a valid general rewrite. Separately, P1 took 53.16 ms
with the original loop and 39.91 ms with `i32` counters and explicit `u64`
index conversions. Keep the language semantics and original benchmark.

## Cross-build evidence and attribution limits

### Dispatch without a component map

For the three-op integer loop, trace the successful checked x64 path through
the release worker's dispatch table, with no observer, a non-taken exit and
a valid back edge. Count instructions excluding NOPs, not bytes, cycles,
micro-ops or hardware counter events. Count the common path three times.

| Path | Old instructions | Recent instructions |
| --- | ---: | ---: |
| Common dispatch, once | 22 | 31 |
| Add immediate | 12 | 19 |
| Compare and branch | 16 | 17 |
| Back edge and cursor restoration | 9 | 19 |
| **One iteration** | **103** | **148** |
| Of which stack-relative references | 11 | 30 |
| Of which jumps | 25 | 31 |

Old reads the scalar bank through a resident register. Recent reloads its
base from the stack and saves more cursor state. The map-presence test and
completion checks survive even on this unmapped path. This identifies extra
work, not how much each source edit or fat LTO contributes to elapsed time.

### Calls and strings

Median **ns per whole loop iteration**, not isolated operation latency.
Use 3M iterations for the integer loop, 300k for direct calls and 150k for
closures and field/string tests. The closure receives an integer and returns
its successor; the captured variant adds an immutable one. The string test
compares the slice at byte offsets 1..2 of `katakana text` with `"a"`.

| Loop | Old | P1 | P2 | Recent |
| --- | ---: | ---: | ---: | ---: |
| Integer increment | 3.79 | 4.67 | 4.97 | 5.45 |
| Direct scalar increment | 21.34 | 31.55 | 35.99 | 34.99 |
| Return and match `Option<i32>` | 47.81 | 47.08 | 53.45 | 51.44 |
| Update object field through a call | 22.35 | 40.07 | — | 37.73 |
| Noncapturing closure | 38.83 | 75.04 | — | 77.93 |
| Captured scalar closure | 39.95 | 73.13 | — | 73.76 |
| Integer field comparison | 7.51 | 9.76 | — | 9.89 |
| String field comparison | 16.85 | 19.78 | — | 22.07 |
| Slice and compare | 51.18 | 85.02 | — | 85.59 |
| Slice, store, read and compare | 64.91 | 95.05 | — | 105.56 |

Dashes are unmeasured. The named function-value control did not complete.
Small differences are not conclusive: the Recent `Option` samples span
15.14–30.74 ms per 300k iterations. Several large gaps are already present
in P1, before the P2 stack-map switch. This neither exonerates P1 nor
identifies the first regressing commit.

- **Direct calls.** Old used flat slot and body arrays. Current selection
  traverses [binding pages](../../crates/kagari-runtime/src/code/slots.rs)
  and [unit-local definitions](../../crates/kagari-runtime/src/code/units.rs);
  local return resolves the caller again. Single-member units have a fast
  path. Separate selection, bank handoff and restoration before attributing
  the direct-call gap to the directory (`c32318f85`, `88a1ba6fb`).
- **Generated closures.** The [active closure path](../../crates/kagari-runtime/src/vm/closures.rs)
  can drop the retained selection when the exact owner has a native index.
  [Pure VM installation](../../crates/kagari-runtime/src/code.rs) does not
  assign one. A same-image generated closure can therefore clone both unit
  and descriptor `Arc`s, push a retained frame and clone the body again on
  dispatch. DeltaBlue observed 149,633 closure calls in both builds. The
  share of its slowdown due to ownership traffic remains unmeasured.
- **Strings.** [Short slices](../../crates/kagari-runtime/src/native/bundled/string/text.rs)
  can already share a literal on an unbounded heap. They still miss the
  [sealed VM transfer](../../crates/kagari-runtime/src/vm/native/transfer.rs)
  and take the [general Native path](../../crates/kagari-runtime/src/vm/native.rs).
  Old also used a general adapter. The slice loop regressed despite one fewer
  field read per iteration; it does not isolate the adapter or prove that
  JSON's entire regression comes from slicing.

## What to test before changing the VM

1. Select component handling at link time from checked access facts. Keep
   one interpreter and the 12-byte prepared record. Measure the untaken tuple
   penalty against a provisional 5% ceiling. Check plain-loop spills and back
   edges separately, pairing identical build settings including LTO.
2. Test direct `u64` comparison and subtraction selection before considering
   compare/branch fusion. Preserve overflow, independent branch entries,
   debugger steps, polls and original fault PCs. No Compact wire changes.
3. Measure current-target lookup, copies and retained selection counts outside
   timing. Reuse a body only while its exact owner is live. Never use a local
   ordinal as an ordinary slot or let a child overwrite component locals.
   Test retained closures and current inner calls across reload.
4. Evaluate a nonallocating short-slice transfer only for the installed
   operation. Preserve UTF-8 traps, bounded-heap admission, roots, cancellation
   priority and failure-atomic result publication.

Use the short controls first, then the five unchanged dev cases including
NBody and Storage. Keep the full 14-case comparison for score validation.
Do not add the individual deltas or infer a recovered Lua score from them.
