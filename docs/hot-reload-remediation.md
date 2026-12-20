# Hot reload remediation

Follow the [roadmap](implementation-roadmap.md#host-api-and-update-execution)
after H7, before Compact verifier storage and P2c. Execute HR1 through
HR7 in order. Each stage requires its predecessor's acceptance. Review
independently, resolve findings, run [local checks](../AGENTS.md#validation-and-execution)
including focused regressions and workspace Clippy, then commit with a
`Phase: HRn` trailer. CI owns workspace tests and exhaustive matrices.

Keep [publication](architecture/runtime/reload.md), [call selection](spec/module-activation.md#live-installations-and-call-selection),
[patches](spec/bytecode/patches.md) and [JIT](spec/jit.md) semantics.
Reuse checked results under unchanged inputs, assumptions and lifetimes.
Delete unnecessary work before adding indexes. Keep live identity, host
authority, generation, GC, cancellation, resource and commit checks.
Preserve format, ABI and existing guards. Exclude general incremental
parsing, R13 as a whole, allocator rewrites, new backends and policy layers.

Reuse H0's comparisons. [Rust 1.90 collection](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
follows instance requirements. Kagari also needs installed applications
with no remaining source caller. [OpenJDK 25 dependencies](https://github.com/openjdk/jdk/blob/jdk-25-ga/src/hotspot/share/code/dependencyContext.cpp)
identify compiled consumers. Kagari freezes an actor view across reentry
and retains exact code for escaped computations.

## Measurement and gates

Rebuild H0 (`688ad383c`, production baseline `f1819d554`), H7
(`56135f889`) and the candidate on the same host. Use the
[H7 workloads](performance-baseline.md#incremental-reload-and-tiered-startup),
[startup harness](../scripts/hot_startup.py) and [edit harness](../scripts/hot_reload.py).
Record machine, OS, toolchain, workspace release profile, default features
plus `jit-entry-counts`, default parallelism and cache state. Separate
builds and source production from execution. Use byte-identical KAPP, warm
file cache, fresh processes and balanced order within paired blocks.
Use at least eight pairs per comparison and twelve for final gates.
Report absolute medians, median paired ratios, spread and 95% intervals
over independent process pairs. Expand sampling on ambiguous thresholds.
Separate probe runs, phase times, work counts, cumulative and live
allocation and peak working set.

Review medians below used Windows 11, i9-12900K, 64 GB and Rust 1.100.1
MSVC. Gate on contemporaneous results per row. Time 100,000 prebound
calls per actor after 128 warmups. Check values and actual backend entry.

| Workload | H0 | H7 | Candidate maximum |
| --- | ---: | ---: | --- |
| 100k single VM, ns | 145.4 | 201.6 | 1.05 × H0 |
| 100k single tiered, ns | 172.9 | 244.2 | 1.05 × H0 |
| 100k single eager, ns | 155.7 | 246.2 | 1.05 × H0 |
| 1M single tiered, ns | 223.4 | 284.5 | 1.05 × H0 |
| 1M single eager, ns | 198.9 | 278.2 | 1.05 × H0 |
| Four actors, tiered and eager on both inputs | | | 1.05 × H7 per-thread latency |
| 1M VM launch, ms | 178.25 | 195.07 | 1.05 × H0 |
| 1M VM link, ms | 28.83 | 47.31 | about 32 ms on reference host |
| 100k VM launch, ms | 418.93 | 478.41 | 1.05 × H0 |
| 100k tiered launch, ms | 504.90 | 556.16 | 1.05 × H0 |
| 1M tiered launch, ms | 302.00 | 301.79 | 1.05 × H0 |

Preserve zero steady JIT refresh captures. Record conversion to shared,
first update and memory to detect shifted costs. Diagnose any miss
architecturally before more tuning. Bring measured unavoidable costs to
the user for review before changing a gate.

## HR1 — Incremental checking

Reproduce an import edit changing the trait supplying `Player::make()`.
Track participation in implicit selection at its semantic owner. Audit
qualified names, aliases, glob imports, shadowing, constant dependencies,
generic applications and initializer selection. Restrict invalidation to
affected owners. Exit when fresh and incremental results agree on replacement
(100 to 1), ambiguity (E0112) and removal. Rejection preserves the result,
revision and replay. A legal edit updates the original handle. Check
unrelated reuse, owner counts, Sema time and allocation.

## HR2 — Attribution

Trace checked names and declarations, decoded instructions, installation
slots, adopted bodies, native entries and predecessor through consumers.
Separate deletions, migrations and mandatory checks. Compare fixed/shared
VM leaf and wrapper controls (review deltas about 42 and 62 ns). Isolate
binding, unit resolution, frame preparation, sampling and dispatch.
Split verification, canonicalization, relocation, buffers, digest, installed
records, VM preparation, units and JIT projection. The review measured
18.7 ms for the 1M directory. Exit with reproducible controls, isolated
experiments and bounded decisions for HR3–HR5. Keep probes off live paths.

## HR3 — Execution

Reuse the resolved index and borrowed definition within one frozen drive.
Share frame and native selection inputs. Skip unnecessary sampling preparation
when no queue exists. Revisit page and unit layout only on measured residuals.
No per-actor full table, cross-drive raw reference or second version protocol.
Exit at the single and four-actor gates. Check direct and wrapped fixed/shared
calls, first adoption, closures, futures, reentry, traps and cancellation.
No new steady allocation, refresh lock or directory clone.

## HR4 — Startup

Consume verified instructions in initial P2 encoding. Reduce buffers and
duplicate dictionary or relocation work. Preserve independent input checks,
canonical F4/F5 order, checked 03 and first-use maps. Evaluate deferral only
after measuring remaining cost and retained backing. Remeasure tiered overlap.
Exit at all startup gates with no repeated decode of checked bodies, identical
predecessor vectors across memory, compressed, independent and split inputs,
malformed, boundary and cancellation tests, no retained duplicate program
and no hidden first-update penalty.

## HR5 — Sparse source work

Reuse unchanged implementation occurrences and declaration inputs under
the same arena and environment. Follow checked name and constant users.
Activate lowering from changed owners and instance requests. Reuse ABI
facts and preserve installed applications. Hold edited file size fixed
while independently growing unrelated modules, impls, declarations and
constants. Compare visits, ABI items, owners and emitted bodies. Vary
generic fanout separately. Exit with no corresponding unrelated rebuilds.
Keep single-file 100k and one-slot binary edits at least as good as H7.
Account separately for parsing the edited file.

## HR6 — Retirement and competing writers

Measure no owner, old closure, suspended future, native frame, multiple
old versions and one survivor of a large eager batch. Distinguish live
definitions, allocation groups, metadata and roots. Give edit 10,000 a
distinct final value. Cancel after private native staging and commit again.
Reproduce whether a failed batch excludes a viable sibling. Limit permanent
exclusion to demonstrated failures and avoid unbounded retries.
Exit with correct old bodies and current calls, release after last owners
and documented pruning, intact revision, cursor, sampling and entry on
failure, successful retry and VM fallback. Check both worker orders, shared
pages, static prefixes and synchronous reentry.

## HR7 — Integration

Rerun all final performance gates and representative source, binary,
generic, scale, retention and concurrency controls. Independently review
dependencies, executable verification, lifetime and publication, and
measurement validity. Resolve correctness findings. Record evidence,
unrun CI and gaps at their owners. Move lasting contracts to architecture
and spec, update the baseline and roadmap and retire this plan after
required acceptance. Never claim unobserved CI results.

## Progress

HR1–HR6 passed locally. HR7 active.

* The SDK differential failed on H7 with an accepted ambiguous edit.
  Index method candidates by call site, including static receivers and
  callable-field fallback. Use the checked target to exclude inherent calls.
  Explicit projections and named trait factories do not depend on the
  implicit scope. The independent review prompted the contextual control.
  Existing glob, constant, initializer and retained application cases cover
  distinct dependencies. Associated constants use bounds and qualification.
* With 1,000 unrelated constant-returning functions appended to the
  [scope fixture](../crates/kagari-sema/tests/fixtures/analysis/method-scope.kgr),
  change Factory as _ to Other as _. Time ProjectView::check_update after
  source reuse in a fresh DB. Release Sema library, default features, host
  above, warm files, 16 alternating H7/HR1 process pairs. Count requested
  allocation bytes during that call. Changed owners 0 (wrong) to 1 (imported
  only), 2,534,165 to 2,548,077 bytes. Instrumented medians 3.010 to
  3.046 ms, paired ratio 1.017 (0.928–1.268, bootstrap 95% 0.992–1.050).
  No timing improvement claimed.
* Local update tests (6 Sema, 9 SDK, 3 compiler demand tests), fixture
  formatting, structure, workspace formatting, Clippy and diff checks
  passed. Full matrices remain with CI.

### HR2 evidence

Run the release example with `vm-entry target/h0-startup/functions.kapp`
for the fixed/shared VM leaf and wrapper control. HR1 smoke readings were
117/155 and 170/210 ns. Eight rotating batches are one process sample.
Use prepared inputs and prebuilt executables with
`uv run python scripts/hot_startup.py --runs 12 --cases functions --modes vm tiered --compare H0.exe H7.exe candidate.exe`.
The harness warms each binary, rotates the order and resamples whole
process ratios 5,000 times.

Isolate reads in an H7 archive. Replace only the vector above the 64-slot
binding pages with Vec for one build. In another replace only Addresses.rows
with Vec. Both would copy the table on edit. Reject that layout for production.
Eight paired 100k runs in the configuration above gave these single-actor
results. Independent review checked raw pairs. The effects do not add.

| Changed lookup | Mode | H7 / probe median ns | Paired ratio | Range | Bootstrap 95% |
| --- | --- | --- | --- | --- | --- |
| Binding pages | VM | 204.61 / 163.29 | .793 | .752–.888 | .765–.860 |
| Binding pages | Tiered | 239.29 / 230.08 | .964 | .913–1.015 | .935–.969 |
| Native addresses | Tiered | 241.07 / 219.30 | .905 | .881–.939 | .890–.920 |

* HR3 should reuse the definition across bank sizing, entry, input import,
  first dispatch, sampling and native selection. The adopted image owns
  that borrow until drive exit. Retained frames need their own lease. Keep
  dynamic stack and binding checks. Direct transfer and local return already
  pass resolved bodies. Measure residual page costs before replacing rpds
  1.2.1 variable-height walks with fixed-width path copying.
* In an isolated release bytecode build, time canonical encoding over an
  already verified input. Drop one warmup then take eight medians. On 1M,
  directory 19.27 ms, body encoding 15.82 including write_words 15.18,
  framed copies 1.15, other function and map work 0.68, modules and final
  manifest 0.04, digest 1.10. On 100k body encoding took 33.51 including
  words 6.02, modules 19.29 and other function work 25.22. Timers inside
  loops affect these costs. The word interval includes decoding, relocation
  and emission. H7's [breakdown](performance-baseline.md#precompiled-startup)
  separates VM preparation, units and projection. HR4 should reuse checked
  decoding before considering buffering changes.
* HR5 should migrate unchanged implementation ordering and input consumers
  to existing checked modules. Separate discovery from ABI projection.
  Preserve identity validation on changed arenas. Release harness, paired
  comparisons, structure, formatting, Clippy and diff checks passed.

### HR3 evidence

* Borrow one admitted entry through the first dispatch. Check queue presence
  before finding a sample target. Keep the sparse native entry pages and
  hash only internally assigned page numbers with Fx. Keep the persistent
  binding tree. Returning a boxed scratch loan moves one pointer. A call
  still checks bank limits and reentry cannot borrow the outer banks.
  Successful synchronous drives release through Execution drop. Independent
  review caught duplicate initializer failure work. Discard failed frames
  immediately after recording the real fault.
* On the HR2 setup, sharing the entry alone left the 100k VM and tiered
  ratios at 1.288 and 1.198. Moving the loan owner brought the initial
  eager comparison to 1.110. The remaining changes above brought the
  medians within target. Fixed/shared VM leaf and wrapper measured
  85/125 and 96/132 ns in the final control. A separate release global
  allocator probe counted requests around prebound low on a fresh thread
  after runtime construction. Both H7 and HR3 made seven first-call
  allocations, 800 and 344 bytes. The second call, 128 warmups and 100k
  further calls all allocated zero bytes.
* Same startup command and host as HR2. Compare single actor against H0
  and four-actor per-thread time against H7. Pool independent paired
  blocks per row, including the extra samples for ambiguous comparisons.
  A concurrent build overlapped the first 1M batch. Keep all samples.
  Ratios gate on paired medians. Wide intervals require another check
  at HR7 and do not establish a speedup.

| Case | Base | Pairs | Base / HR3 ns | Ratio | Range | Bootstrap 95% |
| --- | --- | ---: | --- | ---: | --- | --- |
| 100k vm | H0 | 10 | 148.94 / 139.51 | 0.940 | 0.827–1.067 | 0.906–1.030 |
| 100k tiered | H0 | 9 | 184.06 / 153.97 | 0.852 | 0.718–1.178 | 0.817–0.946 |
| 100k tiered | H7 | 9 | 265.52 / 170.25 | 0.660 | 0.480–0.844 | 0.589–0.798 |
| 100k eager | H0 | 19 | 158.69 / 155.27 | 0.964 | 0.644–1.634 | 0.900–1.048 |
| 100k eager | H7 | 9 | 261.86 / 203.28 | 0.766 | 0.504–1.079 | 0.539–0.884 |
| 1M tiered | H0 | 18 | 339.14 / 328.01 | 0.878 | 0.610–2.048 | 0.836–0.979 |
| 1M tiered | H7 | 18 | 424.66 / 364.31 | 0.786 | 0.427–1.230 | 0.668–0.953 |
| 1M eager | H0 | 17 | 221.39 / 206.36 | 0.958 | 0.557–1.269 | 0.702–0.989 |
| 1M eager | H7 | 9 | 348.29 / 246.37 | 0.755 | 0.536–1.022 | 0.610–0.835 |

The 34 focused Runtime and eight SDK tests (including actual JIT with
stdlib, snapshot capture, reentry across publication, retained computation,
initializers, stack limits, cancellation and guard cleanup) passed. Local
structure, formatting, workspace Clippy and diff checks passed.

### HR4 evidence

* Reuse checked operands, emit word ranges into the F5 output, promote
  short first-use lists on the ninth distinct id. Independent editable
  readers keep their own checks. Eight paired VM runs still gave 41.07 ms
  link on 1M and a 1.133 launch ratio on 100k. The release directory
  probe over a preverified graph took about 6 and 129 ms respectively.
* Share the instruction rank map with Runtime and collect direct native
  method witnesses during relocation. Overlap contract capture and P2 on
  large directories as described in [initial link](architecture/runtime/reload.md#initial-link).
  The next eight pairs measured 34.98 ms on 1M. Skip searching decoded
  operands when verification found no script target. This costs one
  boolean per body until link. It uses the exact same operand selector
  as F5. No work moves into actor construction or patch preparation.
* Same host and setup, 12 H0/HR4 pairs per row. Absolute launch and link
  medians in ms. Ratios, spread and bootstrap intervals refer to launch.
  The 1M VM link ratio was 1.099 (0.909–1.490, 1.061–1.117).

| Input | Launch | Link including conversion | Ratio | Range | Bootstrap 95% | Peak MiB |
| --- | --- | --- | ---: | --- | --- | --- |
| 1M VM | 179.10 / 180.27 | 29.22 / 31.69 | 1.010 | .967–1.060 | .985–1.028 | 125.6 / 125.8 |
| 1M tiered | 306.29 / 296.43 | 154.69 / 146.34 | .964 | .932–1.018 | .941–.977 | 224.8 / 224.8 |
| 100k VM | 458.26 / 452.39 | 171.51 / 165.60 | .985 | .937–1.102 | .968–1.002 | 290.2 / 241.4 |
| 100k tiered | 515.61 / 510.82 | 248.39 / 240.18 | .989 | .938–1.036 | .967–1.014 | 455.6 / 350.0 |

* A separate VM probe used scale-100000 before.kbc and after.patch,
  verified the same prebound high changed from 22 to 23 and included
  predecessor copying. Twelve alternating H7/HR4 process pairs measured
  conversion 1.15 / 1.20 us, first preparation 111.2 / 109.4 us,
  publish 3.60 / 2.75 us and first call 11.30 / 10.25 us. Total update
  126.65 / 122.50 us, paired .958 (.846–1.647, 95% .949–1.031).
* Cancel directory capture after 1 ms and retry against the same seal
  with a fresh token. H7 and HR4 reported cancellation, then agreed on
  all 32 predecessor bytes and all 100,005 and 2,003 ordinary slots.
  Independent review prompted the first direct P3 native member case.
  Keep the public export and original import while removing just the
  direct site. The draft cannot authorize lookup until commit.
  Focused tests passed (18 bytecode, seven Runtime, ten SDK/JIT), including
  cross-block branch rejection, independent vectors, compressed and split
  products. Structure, fmt, Clippy and diff checks passed.

### HR5 evidence

* Reuse natural impl ordinals in an unchanged arena. Keep an inverse
  permutation only for reordered impls. Reuse header admission under the
  same semantic inputs. Intersect changed spellings and constant identities
  with existing use indexes and follow constants transitively.
* Schedule only newly active owners or owners with demand. Follow ABI
  references through later rounds, including default placements, closed
  aliases, DTO methods and enum schemas. A first view without independent
  evidence remains invalid under P4. Static grants include new applications
  before the first read. The three-revision control failed on the last
  read before the fix and returned 0, 0, 7 afterward.
* Growing the unchanged graph from 2 to 18 modules, or independently
  adding 16 impls, constants or sets of types, aliases and functions
  preserves two initialized owners, two lowered and scanned bodies and
  one named and one public provider record. Growing the requested
  applications from one to three yields four bodies. The control initially
  found 16 unrelated private types through unconditional layout roots.
  File parsing, signature invalidation, module identity and provider
  pairing, and a fresh arena's own header admission can still be linear.
* In eight H7 pairs the 100k source time was 1299 / 1344 ms (1.033).
  Body selection and reuse both reverse-resolved even unchanged free
  functions. Match same-module free slots and spellings directly. Preserve
  canonical lookup for movement, locals and methods. New measurements on
  the same setup below use 12 alternating process pairs. Run hot_reload
  in scale-100000 with source scale 2 and binary vm scale 101 and in
  generic-100 with source generic 6. Compare process medians before first
  call. The 100k source first call was 28 / 32 us with wide variation.

| Edit | H7 / HR5 | Ratio | Range | Bootstrap 95% |
| --- | --- | ---: | --- | --- |
| 100k source | 1252.20 / 1220.13 ms | .972 | .938–1.013 | .959–.983 |
| 100k one slot | 8.70 / 8.50 us | .977 | .933–1.000 | .966–.988 |
| 100 applications | 9.86 / 9.72 ms | .983 | .951–1.039 | .968–1.020 |

* Independent review caught the closed alias and local cell cases.
  After timing, replace linear slot lookup with one insertion-ordered
  inventory to avoid quadratic work for many cells. Recheck edits in HR7.
  Eight Sema and 16 compiler tests passed. SDK checks included source
  and decoded generics, static storage, default and explicit methods,
  rejected replay and type exports. Structure, fmt, Clippy and diff passed.

### HR6 evidence

* A declined group permanently suppressed even a viable callee. Retry
  each member only when independently hot. Keep definitive singleton
  failures excluded. Independent review found partial text headroom
  (2 bytes left for a 4-byte job) also discarded the projection.
  Defer compilation until capacity permits or the destination or kind
  changes. A missing page may be populated by another job. The wait
  record is private to that projection and names its snapshot weakly.
* Cancelling after private staging leaves the semantic root, bindability,
  actor prefix and native cursor unchanged. Restaging the same private
  eager draft exposed a missing initial batch charge on the next
  retirement. Public updates are consumed once. Restore the initial
  charge and weak template registrations when rebuilding a private index.
  Three successive groups of 1,024 test entries each kept one exact
  survivor. Sibling definitions expired. Each allocation expired after
  its own final survivor. Native frame owners and retained weak rows
  follow [native publication](architecture/runtime/reload.md#native-publication).
* Run the edit harness with --cases history --sizes 100000 --history 10000.
  A separate final 24 catches either stale 22 or 23. The closure returns
  46 and the resumed Future 53. VM none, closure, Future, both and tiered
  both passed (peak 255459328, 251674624, 255279104, 255705088 and
  366919680 bytes). Warm tiered transfer was observed before and after.
  A separate VM System allocator control counted requested bytes after
  edit 1 and every 1,000. Each row stayed flat through 10,000. Subsequent
  edits requested 14,087 bytes each, including harness output.

| VM owners | Live at edit 1 and 10k | After resume | After actor drop | After program drop |
| --- | ---: | ---: | ---: | ---: |
| None | 128513719 | 128513719 | 128513623 | 1281656 |
| Closure | 128516030 | 128516030 | 128511562 | 1281819 |
| Future | 128524877 | 128524201 | 128513729 | 1281578 |
| Both | 128533799 | 128533123 | 128522503 | 1281656 |

* Nineteen selected runtime cases, the affected tier and publication
  rerun and 16 SDK native tests passed, including both worker orders,
  same-page neighbors, synchronous reentry and roots across collection.
  Structure, fmt, Clippy and diff checks passed.
