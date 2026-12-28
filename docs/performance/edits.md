# What did a successful edit avoid?

[Evidence index](../performance-baseline.md) · [Scale input and controls](scale.md#input-and-controls) · [Resident checks](feedback.md)

Use the Windows split game from step 20 unless specified: i9-12900K,
24 logical CPUs, 64 GiB, Rust 1.100.1 MSVC, release tools, default Cargo
parallelism, dev scripts. Offline fresh processes, fixed absolute paths,
no cache flush. An exploratory move changed unchanged rules metadata by
23 bytes and changed package IDs. Restore the same target before isolated
edits. Compare outputs with independent forced builds outside timers.
The private edit changes `11i64` to `19i64` in `private_bonus` in
`rules/src/probe.kgr`; `true` must give only E0229 at bytes 80–84. The
1M VM checksum remains 1,526,563,063 while broad changes from
563,366,227,646 to 563,366,227,662. A checksum alone misses this edit.

## Isolating CLI cache limits at 10M

Use the [10.12M split input](scale.md#windows-split-build-through-10m-lines),
eight jobs, tracing, fresh target per policy. Stock after `9912349a9`
repeated 481,574 body checks after a private edit and emitted all 727,607
functions. Check priming alone did not fix it. These are single samples.

At `bdc91a239` temporary Frames allowed 1,536 MiB per frame and semantic
layer, 4,096 MiB per query read, 4,096 bodies and 256 KiB per record.
Wide allowed 524,288 bodies and 1 MiB per record. No bodies kept root
verdict and output evidence only. Preserve exact comparisons, framing,
admission and both generations. Build at 11, edit to 19, check, break,
repair, repeat, rebuild original, repeat, break again. No budget here is a
proposed validity limit.

| Process in order, wall s / peak GiB | Frames | Wide | No bodies |
| --- | ---: | ---: | ---: |
| Empty-target build | 142.399 / 38.08 | 142.076 / 39.10 | 137.481 / 38.07 |
| Build edit | 19.197 / 10.89 | 19.446 / 11.07 | 18.700 / 10.93 |
| First check after edits | 46.975 / 17.34 | 38.202 / 18.32 | 46.825 / 17.33 |
| Type error | 4.276 / 4.42 | 5.421 / 5.58 | 4.360 / 4.40 |
| Valid repair | 4.607 / 4.54 | 5.708 / 5.63 | 4.640 / 4.52 |
| Repeat clean check | 4.413 / 4.51 | 5.554 / 5.65 | 4.537 / 4.50 |
| Rebuild original | 18.677 / 10.90 | 19.772 / 10.88 | 19.011 / 10.91 |
| Repeat identical build | 8.157 / 7.70 | 8.183 / 7.70 | 8.325 / 7.70 |
| Type error again | 4.492 / 4.42 | 5.452 / 5.59 | 4.439 / 4.41 |

All twelve KAPP outputs matched their forced counterparts byte for byte.

With the same experimental binary and Frames cache, repeat the diagnostic
varying only read allowance:

| Same diagnostic | Query MiB read | Bodies checked | Wall s | Peak GiB |
| --- | ---: | ---: | ---: | ---: |
| Large read budget | 164.13 | 956 | 4.492 | 4.42 |
| 64 MiB read budget | 10.24 | 481,573 | 45.982 | 17.34 |

The root verdict did not fit the smaller read. More body records also made
several operations slower. This distinguishes access to the right evidence
from the number of entries admitted.

## Shared root comparisons at 1M and 10M

Same sequence without overrides through `6bb873235` versus the first
shared comparison. Old stock's first diagnostic followed a build, not a
clean check. Keep that sequence difference visible. At 1M the first
check after build fell from 3.711 to 0.475 s. At 10M:

| 10M, wall s / peak working set GiB | Old production | Frames probe | Shared |
| --- | ---: | ---: | ---: |
| Empty-target build | 141.067 / 38.01 | 142.399 / 38.08 | 139.878 / 38.09 |
| Build edit | 143.179 / 38.07 | 19.197 / 10.89 | 18.760 / 10.90 |
| First check after build | not paired | 46.975 / 17.34 | 4.319 / 4.59 |
| Type error | 47.626 / 17.34 | 4.276 / 4.42 | 4.344 / 4.50 |
| Repair | 48.032 / 17.34 | 4.607 / 4.54 | 4.482 / 4.61 |
| Repeat clean check | unmeasured | 4.413 / 4.51 | 4.353 / 4.66 |
| Rebuild original | 142.212 / 38.07 | 18.677 / 10.90 | 18.837 / 10.90 |
| Repeat identical build | unmeasured | 8.157 / 7.70 | 8.298 / 7.68 |
| Type error again | unmeasured | 4.492 / 4.42 | 4.349 / 4.49 |

The old production diagnostic pair reversed the literals and did not
include a preceding successful check. A separate old check prime took
48.280 s. Frames is the earlier temporary control, not a shipped
configuration. The 10M edit went from 481,574 to 1,301 body checks
and from 727,607 to one emitted function. Reuse retained 727,606.

## Closed output rebuild at 1M and 10M

`587a584e5` with timers versus consuming verification and demand-driven
fingerprints. Eight jobs, observer on, warm files not controlled, competing
work. Independent targets; seed 11, edit 19, revert 11 and repeat. New first,
reverse on revert; at 1M repeat starting old first. Every KAPP matched
forced output. Exclude seed and identical repeats from paired rows.

| 1M, four paired edits, median | Before | After |
| --- | ---: | ---: |
| Process wall s | 2.981 | 2.555 |
| Process CPU s | 6.805 | 5.383 |
| Peak working set MiB | 1,267 | 1,225 |
| Acquire project s | 0.503 | 0.498 |
| Admit old delivery s | 0.628 | 0.595 |
| Reassemble including verification s | 0.284 | 0.110 |
| Compute canonical fingerprints s | 0.176 | 0.004 |
| Encode delivery s | 0.351 | 0.364 |
| Reopen and verify delivery s | 0.385 | 0.383 |

The original 1M comparison verified 144,163 slots including 1,145
provider slots. This repeated all 71,509 product bodies after the
independent old admission. The new one fully verifies the old input
and providers (72,654 slots) and then verifies 25 affected bodies.
Canonical fingerprint visits fell from 72,654 to the 1,145 provider
slots. The new assembly span still includes checking the final linked
directory. The exported graph is reopened independently as before.

| 10M, two paired edits, midpoint | Before | After |
| --- | ---: | ---: |
| Process wall s | 26.274 | 18.732 |
| Process CPU s | 62.969 | 42.188 |
| Peak working set MiB | 11,248 | 11,198 |
| Acquire project s | 4.609 | 3.739 |
| Admit old delivery s | 6.228 | 4.855 |
| Reassemble including verification s | 3.485 | 0.843 |
| Compute canonical fingerprints s | 1.645 | 0.003 |
| Encode delivery s | 3.279 | 2.768 |
| Reopen and verify delivery s | 3.573 | 3.294 |

At 10M, full visits fell from 1,456,359 to 728,752 plus 25 local checks;
fingerprinting visited 1,145 providers instead of 728,752 bodies. Both
retained 727,606 bodies and checked 1,301 source bodies. Reopening still
cost seconds. Two edits cannot establish P95 or a cold-build gain.

## Static validation in a split build

22 December 2026, `a3acc2c19`, one job, 1M private edit, restore the clean
incremental target and trace each run. Compare temporary timers around
static checks with whole-process observations separately. A normal call
could search for an external callee then scan owners for initializer slots
even on this static-free input.

| Private edit | Process s | CPU s | Peak MiB | MIR link s | Static check s | Evidence refresh s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Timed original | 137.945 | 130.141 | 4,555 | 86.804 | 77.112 | 0.713 |
| Timed local check | 59.167 | 57.406 | 4,550 | 9.990 | 0.028 | 0.547 |
| Original CLI | 175.484 | 146.453 | 4,554 | 120.096 | — | — |
| Updated CLI | 58.327 | 56.969 | 4,554 | 9.857 | — | — |

Do not attribute all edit time to this scan. In a separate comparison
against `0c7d9c7d6`, the clean traversal control took 57.447 → 57.467 s;
private took 65.853 → 57.867 s while link rose 10.670 → 11.320 s.

## Fresh output after a dependency edit

The next comparisons use 24 workers. Each row is a separate matched
experiment, not one cumulative speedup. Time launch to exit, exclude Rust
build and VM execution. Start from empty, repeat, edit and compare to a
forced build and check. A check verdict must be primed independently.
C is the earlier compiler with successful I/O, D the parallel-output
candidate. Later rows start from their own controls.

| 1M change | Private build wall s | Counter-control and sampling |
| --- | ---: | --- |
| Parallel output, successful-I/O C vs D | 34.948 → 15.060 | Single traced run; CPU 94.562 → 114.000 s, peak 4,692 → 4,105 MiB. Forced 35.949 → 14.899 s. |
| Function reuse vs `c37897dfb` | 15.287 → 9.148 | Before/after/after/before mean, competing CLI activity; empty 15.380/15.372/15.404/15.400. |
| Preparation and verification vs `054317b79` | 9.166 → 5.770 | Single traced run; exact hit 2.340 → 1.012 s but CPU 2.266 → 4.438 s. |
| Semantic reuse vs `267ed0a9e` | 5.567 → 3.290 | Two untraced runs each, reversed order, means. First check 3.635 → 3.685 s; primed error 3.580 → 1.571 s. All modules reached; before dormant-platform correction. |

## Physical inputs and delivery

Versus `564d9a5e8`, mimalloc, warm filesystem, two untraced sequences
per binary, controls first. For checks, prime clean 11, fail, repair to
19 then repeat. Means, CPU user + kernel, peak CLI working set.

| Operation | Before / after wall s | Before / after CPU s | Before / after peak MiB |
| --- | ---: | ---: | ---: |
| Empty target build | 12.557 / 12.336 | 115.66 / 113.39 | 4,084 / 4,014 |
| Exact build hit | 1.005 / 0.911 | 3.98 / 4.27 | 853 / 856 |
| Dependency edit | 3.322 / 1.939 | 9.54 / 7.05 | 2,173 / 1,289 |
| Forced build | 12.252 / 11.816 | 112.36 / 111.09 | 4,085 / 4,006 |
| Forced check | 3.633 / 3.638 | 49.80 / 50.80 | 1,394 / 1,392 |
| First incremental check after build | 3.783 / 3.609 | 49.84 / 43.56 | 1,417 / 1,408 |
| Failing dependency | 1.580 / 0.721 | 4.58 / 2.56 | 1,346 / 574 |
| Valid repair | 1.636 / 0.740 | 4.39 / 2.86 | 1,349 / 591 |
| Repeat clean check | 1.442 / 0.567 | 3.73 / 2.53 | 1,315 / 535 |

For the untraced latency series, start a new target with a build at
`11i64`, then alternate `19i64` and `11i64` for 20 builds. Prime a clean
check at 11. Run 20 cycles replacing the literal with `true` and repairing
to 19 and 11 alternately, retaining the actual failed state. P95 is
rank 19. Sum each pair before sorting. No unexpected failures.

| Operation | Median s | P95 s | Max s | Median CPU s | Max peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Build after edit | 1.910 | 1.957 | 1.967 | 6.80 | 1,324.3 |
| Failing check | 0.613 | 0.635 | 0.636 | 2.34 | 585.1 |
| Repair check | 0.635 | 0.659 | 0.715 | 2.39 | 588.4 |
| Error and repair | 1.248 | 1.287 | 1.324 | 4.67 | 588.4 |

A build alone did not establish a check verdict: without the check prime
the error took 3.468 s. Single-root gains cannot establish supplier or
second-root reuse. Keep the [two-root experiment](scale/regression-cases.md#the-next-build-of-the-second-application).

## Resident publication and sustained edits

Compare the SDK at `e95035b06` and after E on the [same generated game](scale.md#input-and-controls).
Windows x64, i9-12900K (24 logical CPUs), 64 GiB, Rust 1.100.1 MSVC.
Use the workspace release profile with default features plus `stdlib,jit-entry-counts`
and default Cargo build parallelism. Run one process at a time with warm
files and fresh program state. One Host, one actor, serial preparation,
no debounce or helper workers. Send complete replacement texts directly.
The timer includes publication and excludes the next checksum, broad
trace and retained closure calls. Directory discovery after a request to
reopen the package is a separate operation.

Use [the worker's patch list](../../crates/kagari/examples/mega_scale.rs)
with seed 1234567. For the split root copy combat, inventory and rules
under game. Change the two paths in the game manifest to point inside
that tree. Keep the sibling rules paths in both dependencies. This puts
every supplied file within the SDK root. For the first sequence change
`26720i64` to `26739i64` in `inventory/src/l2/g020/m02055.kgr`
and restore the original. Repeat the pair 50 times with checksum changes
required. This is a public leaf with unchanged signature. The second
sequence includes a separate private control. Start each sequence with
a new installation and retain its closure and handles throughout.

| Split VM, 100 public leaf edits, tracing off | Before | E |
| --- | ---: | ---: |
| Initial SDK compilation and installation, one sample | 40.137 s | 40.068 s |
| Publication median / P95 / max, ms | 207.301 / 217.343 / 268.525 | 36.995 / 40.288 / 41.844 |
| First checksum median / P95 / max, ms | 0.612 / 0.812 / 0.953 | 0.602 / 0.865 / 1.246 |
| Broad execution median / P95 / max, ms | 56.108 / 59.373 / 61.465 | 56.930 / 60.792 / 77.381 |
| Approximate process CPU during the sequence including calls | 26.0 s | 9.5 s |
| Peak process working set including startup | 4,297 MiB | 4,311 MiB |
| Working set near edits 25 / 50 / 100, MiB | 2,734 / 2,735 / 2,735 | 2,681 / 2,682 / 2,682 |

All 100 pairs of results matched the forced builds. The changed checksum
and broad values were 1,526,491,890 and 563,366,242,681. Reversals restored
both originals. The saved closure returned 13,446,016 and 13,418,885 in
alternation on both binaries. Publication fell by 82% at nearest-rank P95.

First-call and broad P95 rose, by 0.053 and 1.419 ms. The longer series
sampled memory every 50 ms: E grew less than 1 MiB from edits 25 to 300,
then 93 MiB over the last 20 additions. Final working set was 17 MiB above
control. Directory growth, allocator and compiler share the process. This
is not a leak bound.

## Five cumulative updates at 1M

Replay the generated single-game patches in order with tracing. Keep the
initial closure and typed handles: old capture plus **current** inner call.
Verify both results independently after each edit. Public addition leaves
both unchanged, so check predecessor advancement and invoke `added_helper`.
Reject the changed `leaf_salt` return declaration without changing predecessor,
closure or results, then restore the shared salt. Cells are publication or
rejection / first checksum ms, individual observations.

| Operation | VM before | VM E | Eager JIT E |
| --- | ---: | ---: | ---: |
| Leaf 1 | 258.4 / 0.603 | 55.6 / 0.589 | 54.9 / 0.558 |
| Leaf 2 | 241.0 / 0.664 | 44.8 / 0.649 | 47.1 / 0.357 |
| Leaf 3 | 227.8 / 0.587 | 37.5 / 0.603 | 40.1 / 0.366 |
| Shared core | 254.9 / 0.597 | 77.3 / 0.620 | 105.2 / 12.381 |
| Public addition | 273.8 / 0.589 | 306.2 / 0.653 | 309.7 / 0.491 |
| Incompatible signature | 144.9 / 0.620 | 20.0 / 0.591 | 20.4 / 0.448 |
| Recovery | 248.4 / 0.673 | 69.0 / 0.593 | 70.0 / 0.816 |

Only addition needed full source fallback in E. Eager JIT initial install
was 309.399 s, peak 5,373 MiB. The post-shared checksum made 222 native
transfers and zero interpreted. Do not charge that first call to publication,
or use one actor as [step 23](scale/runtime-memory.md#revision-lifetimes) acceptance.

## Leaf edit in the single-package copies

Use the [1M Windows input](scale.md#input-and-controls) at `78fa956ab`,
one build job and separate fresh processes for game and viewer.

The [leaf edit](../../scripts/scale04_inputs.py) changes only the return
literal of `leaf_salt` in module 2055 in each copy. Force builds with
`--no-incremental` and an empty cache. For reuse, restore the complete
clean two-root output and pass `--incremental`. The driver compared
input digests, every KAPP hash and both VM results with sources absent.
Both roots returned 1,526,491,890. Game and viewer broad results were
563,366,242,681 and 563,366,242,682.

| Edited build | Game s | Viewer s | Total s | CPU s | Peak MiB | Cache bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Forced | 48.094 | 47.682 | 95.775 | 94.000 | 4,572 | 117,192,390 |
| Incremental | 49.448 | 48.569 | 98.017 | 96.391 | 4,609 | 196,878,528 |

There is no observed win on this edit. The 2.242 s gap is one sample
and does not establish a regression.

## Split source versus independent suppliers

Use the same release CLI and VM binaries, one job, game then viewer. For
explicit units build rules, combat and inventory first. Remove each producer's
sources immediately. Supply only the necessary upstream pairs and remove
application sources before execution. Keep absolute paths fixed as above.
Restore the clean input and cache fingerprint between edits.

Each row uses a fresh process per producer and root. Up to six independent
groups ran concurrently in separate directories, some alongside SDK
controls or Rust tool builds. Jobs within each group were serial. These
are **correctness and work-count samples**. Contention varied substantially.
Even clean split builds ranged from 222 to 331 s across the groups.
Do not use the differences as speedup or regression estimates. Filesystem
cache state was uncontrolled. Release CLI, dev scripts, standard providers,
one observation per cell. Forced builds disabled incremental compilation
and tracing. The other columns use the traced incremental run. They
include process startup, validation and publication, excluding harness
setup, hashing and host execution. Supplier time is already included
in total wall and CPU. Peak is the largest producer or application
builder working set within a group. No compiler subprocess was needed.
Cache size excludes separate library and application output directories.

For prebuilt and delivery, start with the three pairs and remove all
supplier sources before either root. Prebuilt uses empty local caches.
Delivery also restores the downstream caches. Compare both against
the clean output. For unchanged and edited builds include every
supplier invocation on the explicit route.

| Layout | Edit or control | Forced s | Suppliers s | Game s | Viewer s | Total s | CPU s | Peak MiB | Cache MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Split | unchanged | 293.8 | — | 3.2 | 3.2 | 6.4 | 6.3 | 716 | 125 |
| Split | leaf | 198.4 | — | 93.5 | 102.1 | 195.6 | 193.9 | 4,590 | 178 |
| Split | private | 173.9 | — | 95.3 | 96.7 | 192.0 | 190.3 | 4,588 | 178 |
| Split | signature | 300.4 | — | 127.8 | 148.2 | 276.0 | 273.5 | 4,584 | 178 |
| Split | constant | 175.8 | — | 95.6 | 82.9 | 178.5 | 176.9 | 4,593 | 178 |
| Split | generic | 279.5 | — | 117.4 | 102.8 | 220.2 | 217.9 | 4,594 | 178 |
| Split | trait | 183.3 | — | 94.0 | 94.7 | 188.7 | 185.9 | 4,586 | 178 |
| Split | specialization | 278.9 | — | 3.2 | 139.0 | 142.2 | 140.6 | 4,586 | 152 |
| Pairs | unchanged | 151.7 | 3.0 | 2.3 | 2.3 | 7.5 | 7.2 | 1,220 | 590 |
| Pairs | delivery | — | — | 2.6 | 2.5 | 5.1 | 5.0 | 1,228 | 590 |
| Pairs | prebuilt | — | — | 64.4 | 67.5 | 131.9 | 130.6 | 4,596 | 53 |
| Pairs | leaf | 149.1 | 13.2 | 64.0 | 62.5 | 139.7 | 138.1 | 4,596 | 897 |
| Pairs | private | 200.7 | 32.5 | 83.6 | 83.7 | 199.8 | 197.9 | 4,583 | 1,180 |
| Pairs | signature | 157.6 | 28.3 | 65.7 | 63.6 | 157.5 | 156.1 | 4,585 | 1,180 |
| Pairs | constant | 149.4 | 31.0 | 64.6 | 66.0 | 161.5 | 159.5 | 4,600 | 1,180 |
| Pairs | generic | 150.1 | 28.2 | 60.4 | 60.2 | 148.8 | 147.2 | 4,585 | 1,180 |
| Pairs | trait | 139.7 | 26.1 | 55.4 | 53.1 | 134.6 | 132.7 | 4,598 | 1,180 |
| Pairs | specialization | 186.5 | 3.2 | 2.3 | 83.1 | 88.6 | 87.8 | 4,583 | 616 |

### What the edit controls distinguish

The [individual edits](../../scripts/scale04_inputs.py) have two independent
checks. Match both application hashes to the same-layout forced build
and compare the executed results with single-package controls. Also
compare both files of every explicit library, including unchanged hits.
For private helper, signature with edited callers, constant, generic
template and trait selection, the expected broad deltas are +16, +10,
+44, +650 and +14 respectively. The main checksum stays fixed. The
generic template contributes 65 calls with an extra 10 per call. The
leaf affects inventory only and must give the same two new results
as [the single-package edit](#leaf-edit-in-the-single-package-copies).

The viewer-only edit replaces the `i64` demand with `bool` and changes
its broad result by one. The game artifact stays byte-identical. For
both layouts independently read the baseline and edited KAPP through
[`verify_executable`](../../crates/kagari-bytecode/src/artifact.rs).
Filter the verified function identities to `apply` with one argument.
All retain `Kind0`. Only edited viewer has `Bool` instead of `I64`.
The count of 6,432 generic bodies alone misses this distinction.

An incompatible `leaf_salt` return type must fail compilation with
`E0229` at that function. Both layouts rejected forced and warm builds
and ran both previous products with their original hashes and results after the
warm rejection. Split rejected in 39.7 / 43.3 s and explicit libraries
in 23.9 / 9.8 s (forced / warm). This source type error differs from
the installed-declaration check in the resident test.

Each unchanged split root still parsed 2,435 inputs and independently
verified its artifact. Neither performed body checks or MIR lowering.
After a leaf or private edit, game and viewer hit 4,111 / 4,096
checked bodies and performed 44,177 / 44,192 function checks. A public
signature edit reduced hits to 295 / 294 (47,993 / 47,994 checks).
Trait selection also gave 295 / 294 hits (47,994 / 47,995 checks).
Constant and generic edits hit 4,107 / 4,090 and 4,096 / 4,100.
The [reader](../../crates/kagari-cli/src/project/store/sessions.rs)
consumes per-package histories. Hits across them can exceed the
4,096 records retained in one new generation. For the leaf, both
roots together read 41,704,965 session bytes and wrote 41,704,084.
