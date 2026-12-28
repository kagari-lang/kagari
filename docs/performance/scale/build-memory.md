# Build memory and parallel work

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

## Peak attribution

Separate launch and execution from compilation.

### Windows build-only sample

At `be6d400a6` the first high-water mark worth changing was **inside
MIR analysis during input verification**. On one 98,660-line application
the allocator had 467.72 MiB live. Sema body checking accounted for
5,791.41 MiB of cumulative requests but only 46.21 MiB at that peak.
Reducing its temporary work and shortening the MIR queue address
different problems.

#### Reproduction and attribution

Windows x64, i9-12900K (24 logical processors), Rust 1.100.1 MSVC,
locked release CLI with default features and Cargo parallelism. Use
[the input builder](../../../scripts/scale04_inputs.py) with 100000, single,
seed 42. Select only `game` (249 files, 3,150,851 bytes), one job,
dev script profile and bundled providers. Use fresh independent targets
for incremental KBC, KAPP, non-incremental output and check-only with
the same manifest. One process per route, no execution, no OS cache
flush and no timing claims.

For allocation attribution, enable [stage observation](../../../crates/kagari-base/src/observe.rs)
and temporarily tag each successful Rust System request with its innermost
span in one extra byte after the layout. Restore the parent tag on span exit.
Subtract frees from the stored bucket, replace the old layout on successful
reallocation and copy all live counters together under a lock at every new
maximum. Use original requested bytes, excluding tags, allocator overhead,
stacks and mapped pages. These are allocation sites. An Arc can keep an
allocation alive after the allocating stage returns. The Windows process
peaks below come from polling GetProcessMemoryInfo every 10 ms.

| Boundary on cold incremental KAPP | Live MiB | Observation |
| --- | ---: | --- |
| Project acquisition | 3.38 | Discovery parsed 249 files. Sema parsed 300 physical views including library inputs. Together they produced 549 parser entries. |
| Analysis snapshot | 114.46 | 309 logical HIR lowerings. The parse and HIR cohorts still exist at MIR entry. |
| Checked program | 221.17 | 5,296 body checks. Of 4,828 session candidates, 267 bodies and later 199 MIR records reached storage. |
| Demand plan | 393.57 | 7,421 lowerings. This precedes the two verification traversals of 7,431 functions. |
| Input verification exit | 467.27 | 65.64 MiB in analysis allocations alone before the first optimization. |
| Final MIR | 414.21 | Final analysis owns 49.55 MiB. |
| Compact emission exit / after MIR drop | 431.81 / 238.65 | The growing product overlaps final MIR only until emission returns. |
| Compact verification exit | 288.96 | Includes 52.38 MiB from verifier spans, of which 2.07 MiB predated compilation. |
| Session encode exit / driver return | 287.92 / 191.23 | The driver releases checked ownership on return. |
| Delivery verification exit / root release | 123.72 / 118.69 | The outer source session still exists. CLI exit leaves 5.64 MiB. |

The 467.72 MiB simultaneous maximum comprises 27.66 MiB from parsing,
34.88 from HIR lowering, 46.21 from checking functions, 88.60 from other
semantic and namespace work, 163.37 from MIR lowering, 65.92 from MIR
analysis, 8.63 from verification, evidence and linking, 14.54 from other
MIR, admission and instance work and 17.91 from the remaining request.
Total requests were 8,824.24 MiB. The MIR passes reported 790,140 reachable
points, 1,561,207 root intersection words and 6,392,960 dense payload bytes
across both traversals. Changing only dense payloads cannot free all point
storage.

Check-only peaked at 221.09 MiB requested and 267.00 MiB working set.
Incremental KBC peaked at 467.72 MiB requested and 540.96 MiB working set
(539.00 MiB working set without instrumentation). Disabling sessions gave
467.58 MiB requested. A temporary `drop(checked)` before session encoding
lowered live requests there from 287.92 to 191.36 MiB and left the earlier
peak unchanged. These four KBC exports matched byte for byte (2,920,730
bytes). The KAPP and KBC observations cover offline Compact delivery.
Native object generation and parallel scratch remain separate measurements.

#### Resident ownership control

Using a Core SourceSession, check three revisions of one in-memory file with
500 functions `pub fn step_i(x: i64) -> i64 { x + Ni64 }` where N is the
function index plus revision. Retain each ProjectView and only the latest
CheckedModule. Live requests grew from 10.95 to 18.11 to 25.23 MiB.
Dropping all views left 13.38 MiB. Parse and HIR allocations remained at
1.43 and 3.16 MiB until dropping the session reduced them to 1.03 and
1.94 MiB. The checked predecessor still held the total at 11.68 MiB.
Releasing it left 1.14 MiB. This samples editor snapshot and SDK compiler
ownership, excluding LSP indexes and installed execution generations.

### One-shot handoff

The [one-shot package driver](../../../crates/kagari/src/engine/source/driver/incremental.rs)
captures the fingerprint before lowering. Stripped exports release the
admitted compilation and checked graph once verified MIR owns the program.
With source attachment the driver keeps the exact borrowed documents
through artifact construction. Both routes release the checked owner
before encoding session records. The caller still owns its SourceSession.
SDK inspection, library projection and resident update paths retain their
existing borrowers.

One before/after comparison used the 05 cold incremental KBC configuration,
allocator and host. The candidate isolates [MIR lifetime and storage](#input-verification-and-retained-slots)
and this handoff on `be6d400a6`. Counts exclude subsequent Sema changes.

| Requested memory (MiB) | Baseline | Candidate |
| --- | ---: | ---: |
| Input verification exit | 467.27 | 401.45 |
| Final MIR | 414.21 | 414.08 |
| Compact emission exit | 431.81 | 334.33 |
| After MIR release | 238.65 | 140.85 |
| Session encode exit | 287.92 | 191.36 |
| Simultaneous maximum | 467.72 | 421.59 |

Peak working set with instrumentation was 540.96 and 507.88 MiB. The
maximum requested bytes shifted to final MIR linking. Payload charges
across both verification traversals fell from 6,392,960 to 6,035,736
bytes. Both runs verified 14,862 functions, processed 790,140 reachable
points, intersected 1,561,207 words, retained 267 bodies and 199 MIR
records and produced byte-identical KBC. This is a lifetime reduction.
Gross requests remained about 8.62 GiB. No throughput claim follows.

## MIR scratch and retained facts

A sparse row does not make the whole frame sparse.

### Why five references mattered

Before step 07 the fifth live reference promoted both rows to bitmaps.

**Conditional arithmetic.** Let W = ceil((temps + locals) / 64). With 32,768 total slots and five heap references
kept across 8,193 points, these two sets alone request 8,193 × 2 × 512 × 8 = 67,117,056 bytes.
That exceeds the [64 MiB per-function word allowance](../../../crates/kagari-mir/src/verify/analysis.rs) by 8,192 bytes.
This is a sufficient charge if reached. Other visibility rows or checks may fail earlier. Four live heap references
with no other live slots require zero dense bytes for these sets at the same width. The block matrix is separately
[bounded](../../../crates/kagari-mir/src/verify/flow.rs) and [already reused](../../../crates/kagari-mir/src/verify/analysis.rs).

### Input verification and retained slots

On optimized programs [the linker](../../../crates/kagari-mir/src/program.rs)
still verifies inputs in source order. Each seal supplies any requested
developer trace before [OptimizationInput](../../../crates/kagari-mir/src/passes.rs)
consumes it. The queue keeps checked records without their point analyses.
The editable listing check borrows those original records and releases
listings before transformations. Each transformed module requires a new
seal and full point facts. Without passes the first seal goes straight
to the final module vector. Sparse patches retain their existing local
initializer and binding rules.

Only the final optimized seal hands its checked local declaration set
to [program verification](../../../crates/kagari-mir/src/verify/ownership.rs)
in module order. The set now overlaps layout and binding comparison,
then serves the same closure and update checks. No set survives linking.
Unoptimized programs still collect declarations after those comparisons
to keep the first error stable.

[Batch 5](../../implementation-roadmap.md#review-follow-up-before-20) used
the admission fixture's `module` helper for 256 single-function modules
with the first depending on all others. Run serial `optimize_program`
with default options. Count local declaration builds and peak requested
Rust heap above the pre-call live value. Builds fell from 768 to 512.
Each final set had two entries and capacity three with eight-byte IDs.
All 256 sets overlapped the 448-slot binding table and empty layout
tables. The peak increment was 272,158 bytes on both runs. Larger layout
tables can change which phase sets the peak.

The [rustc MIR pass guide](https://rustc-dev-guide.rust-lang.org/mir/passes.html)
(live edition) orders readers before the query that takes a body. Kagari
owns the input directly and can move it after validation. An invalid
later module must still win over any earlier optimization failure.

[Slots](../../../crates/kagari-mir/src/analysis.rs) keep up to four IDs inline
on x64. At overflow the checked two-u16 frame bounds the remaining
population count. Stop counting once a bitmap wins or ties, then reserve
exactly one payload. Otherwise store sorted u32 IDs. The existing 64 MiB
per-function retained budget charges the chosen bytes. The iterative work
limit, cancellation, root intersection and definite initialization still
apply. Dense scratch remains proportional to the full frame width.

One direct [save](../../../crates/kagari-mir/src/verify/analysis.rs) control
on the [Windows build host](#windows-build-only-sample)
used 32,768 temporary slots and 8,193 points in the default Cargo test
profile. For each point set N equally spaced bits in both liveness and
heap masks and accumulate the same function budget. Verify both populations.
Four live references kept zero external bytes before and after. Five
previously exhausted the budget on point 8,193. They now cost 327,720 bytes
for all points. All 32,768 references still hit the limit on point 8,193.
Each complete row pair still intersects 512 words. The wide-frame verifier
test extends the dense interval because the growing and shrinking edges
now cost less. The independent membership test crosses both a word and a
u16 boundary in a sparse set.

The [100k replay](#one-shot-handoff) recorded only
20 intrinsic bridge requests and 100 key comparisons, counted at
[the planner](../../../crates/kagari-compiler/src/source/lower/instances.rs).
Keep the ordered vector. An index would need evidence of greater signature
diversity in a relevant workload.

A linear bridge search would make 523,776 insertion comparisons for 1,024
distinct keys in one owner. Before adding an index, vary nominal signatures
against repeated identical requests. Count comparisons and emitted wrappers
separately. Preserve insertion order, first origin, stable IDs and recursive
growth checks across demand rounds.

## Worker scheduling and memory

See the [parallel contract](../../plans/incremental-compilation.md#parallel-execution).

A job count limits active workers, not completed files awaiting publication,
shared inputs or scratch in one huge body. Compare against serial results
before attributing wall time to scheduling.

### Module workers

The 07 Sema control with four jobs still placed all 315 files in the
serial residual. Core and Alloc import each other. No package had zero
pending suppliers. A single slow independent supplier could also delay
an already unblocked consumer until the entire wave joined.

The [project scheduling contract](../../spec/toolchain-tools.md#project-check-workers)
now lets workers claim any [prepared unchecked file](../../../crates/kagari-sema/src/db/views/schedule.rs).
Each check owns its environment and borrows immutable signatures, imports
and constant prerequisites. No worker reads another worker's staged body.
Results move into snapshot cells after the join and cancellation check.
Diagnostics follow reachable module order. The package SCC scheduler
measured below was an intermediate implementation. SCCs for declaration
visibility and other semantic dependencies are unchanged.

[Rust's 2023 parallel compiler](https://blog.rust-lang.org/2023/11/09/parallel-rustc/)
shares a jobserver limit between processes and compiler threads.
Kagari's build driver selects roots in sequence within one process.
[Scoped workers](../../../crates/kagari-base/src/parallel.rs) use the existing
project stack bound, include the caller and execute nested work on the
current worker. No global pool persists between requests. A missing
helper leaves the same queue for the remaining workers. The SDK default
remains serial. Independent external invocations have separate limits.

**Single observed builds.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
default Cargo parallelism, dev CLI and scripts, default providers.
Isolated `be6d400a6` with the 07 Sema edits as control, then the module
scheduler alone. Generate `split` at 100000 using
[scale04_inputs.generate](../../../scripts/scale04_inputs.py), seed 42.
Build the game KAPP offline without incremental reuse
with a fresh target directory and a new `KAGARI_OBSERVE` path. The OS
file cache and other builds were uncontrolled. CPU is GetProcessTimes.
Sample PeakWorkingSetSize every 25 ms, so final peaks can be missed.

| Scheduler | Jobs | Dispatch s | Wall s | CPU s | Peak working set MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Package waves | 4 | 1.453 | 6.08 | 5.98 | 542.7 |
| Serial | 1 | 1.467 | 7.88 | 5.83 | 536.1 |
| Ready modules | 4 | 0.474 | 4.93 | 6.19 | 551.5 |

All three produced byte-identical KAPP files and checked 5,296 functions
with 48,529 candidate checks. The final KAPP ran in the VM with exit 0.
The new runs prepared and staged 315 results once each. Seven packages
with 17 edges formed six components and one initial ready group. All
315 modules ran through the queue. Four workers recorded 12 waits
totaling 140.7 ms and 0.18 ms of queue claim time outside those waits.
The 3.1× dispatch comparison supports trying four jobs here. Total build
time varied even between serial executions. No stable end-to-end gain
or optimal worker count follows. A large single file remains indivisible
in Sema. The full job matrix and sustained resource tests remain open.

Local controls covered two simultaneous files in one package, a cycle
with a prechecked supplier releasing a consumer before an unrelated
slow job, diamond reuse, serial diagnostic order, cancellation, nested
work and unchanged visibility rows. Timing from cancellation in the
diamond's loot callback until the two-worker join returned was 70.5 µs
in one test-profile observation. This excludes long-running body work.

### Ordered work after instance admission

The [instance planner](../../../crates/kagari-compiler/src/source/lower/instances.rs)
remains the sole owner of recursive growth checks, concrete calls and origins.
[Linking](../../../crates/kagari-mir/src/program.rs) verifies input modules and
original update evidence before scheduling optimization and fresh verification.
The [function queue](../../../crates/kagari-mir/src/passes/batch.rs) traverses
modules and their functions in input order. It builds one borrowed layout
index per module on demand. Each worker holds one mutable function and
shares that module's immutable index. The cursor and active workers release
their references as they advance. No flattened task vector is required.
On failure, stop claiming functions, join earlier claims and choose the
earliest failing position. Recheck complete preceding modules first so
an earlier verifier error retains precedence. On success recheck every
module. Both phases use the same allowance with no overlap. A selected
developer trace keeps the batch serial, as do editable MIR and SDK defaults.

The [ordered queue](../../../crates/kagari-base/src/parallel.rs) borrows the
existing scoped workers. If slot 3 fails before slot 1, its worker waits
while 1 can still fail. Each worker holds at most one unpublished result.
The earliest failing slot stops publication and wakes all waiters. Panics
also wake peers. Callers discard partial state, retain cancellation polls
and join before returning. There is no second pool or all-results buffer.
The [offline owner](backend-startup.md#offline-handoff) uses the same
queue. The [Go compiler comparison](method.md#external-design-checks) motivates isolating code generation. Kagari
takes jobs in stable order because longest-first could fill the entire
bounded result window before the next required slot was even assigned.

**Quick control.** Isolated step 07 MIR plus the shared worker primitive,
before integrating concurrent Sema and later package changes. Use the
[step 05 host and generator](#windows-build-only-sample),
release `kg` with `--features aot`, default Cargo parallelism, separate fresh
`KAGARI_OBSERVE` paths and fresh non-incremental game KBC outputs. Each build of
98,660 lines optimized 7,431 functions in 279 modules and verified 14,862
function inputs across the two boundaries. Both KBCs matched the step 05
serial control byte for byte. No worker repeated instance planning.

| Jobs | Process wall | First optimize through last recheck | Process peak working set / private commit |
| --- | ---: | ---: | ---: |
| 1 | 10.90 s | 1,059 ms | 507.12 / 505.54 MiB |
| 4 | 8.89 s | 153 ms | 518.69 / 516.33 MiB |

At four jobs, summed optimization and recheck spans occupied 489 of
612 worker-ms in that interval. The remainder includes ordered waiting,
dispatch and tail slack. It is an upper bound on idle time. The serial
input check itself varied from 529 to 260 ms under other local builds.
These are single observations with 5 ms Windows process polling and no
OS cache flush. They demonstrate concurrent work, without establishing a
speedup or the best job limit. Original verification, layout agreement,
global edges and final encoding remain serial.

### Prepared files and function distribution

Compare `17ecf07be` with the new [worker contract](../../spec/toolchain-tools.md#project-check-workers).
Windows x64, i9-12900K, 24 logical CPUs, Rust 1.100.1 MSVC.
Use the locked release CLI with default
features, providers and Cargo parallelism. Warm Cargo products, no OS
cache flush. Use fresh processes, stores and `KAGARI_OBSERVE` paths,
one observation per configuration, dev scripts unless noted.

**Prepared files.** Use eight one-file path packages in a chain, each
with 32 public functions as below and a function calling its predecessor
and adding 1. The leaf returns 1 and the root uses main. Build incremental
KAPP offline with one and four jobs.
Including bundled providers, four jobs initially exposed 18 files among
59 prepared under the package barrier. Count ready files after admitting
empty groups. All 59 are now runnable. Both checked 264 user bodies.
The same builds produced identical applications across schedules and
identical package histories between job counts within each compiler.
Replacing the leaf result with `false` gave byte-identical KG_BLOCKED
and E0229 output, including source locations. The [cycle test](../../../crates/kagari-sema/src/db/views/schedule/tests.rs)
leaves four files after prechecking one member. The old queue initially
released two. Now all four can start. Cancellation before publication
leaves just the prechecked cell and retry fills the others.

**MIR.** In a single package emit public functions `fI(x: i32) -> i32`
returning `x + I`, restarting the ordinal in each module. Main calls
`f0(1)`. Declare unused siblings with `mod`. Build as above with
`--no-incremental`. Count participating workers with `mir.workers` and
peak simultaneous entries with a temporary atomic counter around
`optimize_function`. These are task counts, not CPU utilization.
All single-job peaks were one. Serial and parallel KAPP matched the
previous compiler for all four shapes.

| Functions per module excluding main | Workers old → new | Active functions old → new | Peak net bytes old → new |
| --- | ---: | ---: | ---: |
| 128 | 4 → 4 | 4 → 4 | 2,368 → 2,591 |
| 128 + 1 | 2 → 4 | 2 → 4 | 1,212 → 3,828 |
| 32 + 32 + 32 + 32 | 4 → 4 | 4 → 4 | 2,340 → 4,550 |
| 125 + 1 + 1 + 1 | 4 → 4 | 2 → 4 | 1,582 → 2,997 |

For the last column switch only the MIR scheduler in one temporary
binary. Adapt the [benchmark allocator](../../../benchmarks/src/diagnostics/allocations.rs)
to track the peak sum of positive per-thread net requested bytes during
active function passes, removing each contribution on return. All
single-job samples peaked at 1,212 bytes. With release scripts the
four-worker balanced and skewed peaks changed from 1,961 to 2,525 and
1,434 to 3,242 bytes respectively, again with matching bytes. This
small-input proxy includes observation and changes to the body itself.
Freeing older allocations can mask scratch. It excludes stacks, layout
indexes outside the function, verification and allocator overhead.
No whole-process memory or speedup claim follows.

### Falsifiable checks for the roadmap

- Extend the [diamond and ordering controls](../../../crates/kagari-sema/src/db/views/schedule/tests.rs) with one wide package, a single huge file, skewed suppliers and a cyclic pair feeding a consumer. Precheck one supplier. Log task start, completion and joins. Require each missing file once and no publication before the join.
- Compare cold and warm CLI and SDK checks at 1, 2, 4, 8 and 16 jobs with identical sources, then increase functions per file at fixed file count. Record preparation time, worker idle time, CPU, whole-process-tree peak, live allocations by owner and cancellation latency. If preparation or one body dominates, reject further queue tuning.
- Force late failure to arrive first, cancel during preparation and before publication, then retry. Compare ordered diagnostics, selected identities, origins, [sparse symbols](../../../crates/kagari-codegen-cranelift/src/object/tests.rs) and artifact bytes against serial runs. Preserve [arena identity](../../../crates/kagari-sema/src/compile_input/program/tests.rs) and [cancellation behavior](../../../crates/kagari-sema/src/tests/cancellation.rs).
