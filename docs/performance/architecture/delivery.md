# C · Large builds and incremental delivery

**Finding.** At one million business lines, a private shared edit saved 90% of two-root build time
in split source, 49% in the single layout and no time with explicit library pairs. Exact
restoration saved more than 93% on every route. The gap after edits tracks how much checked work
each route can reuse after a miss. One sample per row establishes size and direction only.

## Scope and evidence

- Revision `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`, clean checkout. The complete standalone
  suite came first. The 01–05 subset passed 34 Rust tests. The models establish internal
  predictions. The evidence below comes from real compiler and SDK processes.
- MacBookPro18,2, Apple M1 Max (8 performance and 2 efficiency cores), 32 GiB, macOS 26.6.2 arm64,
  AC, normal policy. Native processes, no pinning. Stable rustc 1.100.0 with LLVM 23.1.5, Cargo
  1.100.0, uv 0.12.19, Python 3.14.7.
- Locked workspace Release, ordinary defaults for `kg`, `kagari` with `source,stdlib` for
  `mega_scale`. The CLI build used warm Cargo output. The VM build finished before timings and was
  copied to the previously absent `target/release/examples/scale04_vm`. SHA-256 starts with
  `0a01055b73ad` for the CLI and `ff801fad09a6` for both example and copy. No Rust build time in
  measurements. Kagari dev profile, checked integer overflow, source seed 42, run seed 1234567,
  standard providers.
- The prescribed selection only. Ordered fresh processes, no capacity runs, no JIT. Explicit
  `--jobs 1` on project builds. Standalone `kg compile` has no such argument here. It goes from
  [capture_driver](../../../crates/kagari-cli/src/progress.rs#L181) to
  [Driver::new](../../../crates/kagari/src/engine/source/driver.rs#L46), whose default is one. One
  supplier or application compiler at a time. No artificial disk-cache flush. Base primes are
  copied, never chained through an earlier edit. Clean means empty managed output at entry. Exact
  means the clean input restored from that prime.
- Each build number measures wall from process creation through exit, with CPU and peak child
  memory from [the process harness](../../../scripts/scale04_process.py). Preparation, prime
  copying, hashing and the two VM launches are separate. No sum of RSS peaks. `first_ms` runs from
  before artifact read through the first checksum, including graph counts, providers,
  verification, link, actor setup, bind and the call itself. The
  [broad traversal](../../../crates/kagari/examples/mega_scale.rs#L382) follows separately.
  Neither call is a warmed loop.
- Single duplicates the business program into two independent roots. Split uses two roots above
  combat and inventory, each using rules. Source builds include upstream processing in game and
  viewer. The pairs route compiles suppliers topologically, removes their sources, then passes the
  complete library closure to each client. Prebuilt copies only units. Delivery also restores
  cached outputs. No producer time or transfer-time estimate is included in those two rows. The
  [driver](../../../scripts/scale04_build.py#L199) removes the entire working source before either
  VM check.

### Audit trail

The independent reader recomputed the expected selection, frozen inputs and hashes, row seals,
edit witnesses, command flags, log and exit-code correspondence, supplier inventories, exact
process sums and official CSV fields. It verified clean prime contents and each available last
working directory before advancing. The driver hashes products before replacing its work
directory. Historical intermediate outputs are represented by their recorded SHA-256 values. The
driver does not archive each tree. The VM reports supplied a second size and behavior check. A
zero JIT count alone would be weak evidence. The executable and the actual invocations are
VM-only, and each invocation includes `--broad`.

| Companion | What can be checked |
| --- | --- |
| [Inputs and equivalence](equivalence.md) | Actual business lines, physically duplicated source, checksum pairs, changed members, module counts, functions, type applications, instruction words and application bytes |
| [All builds](builds.md) | Separate producers and both clients, wall, CPU, peak, cache, unit and KAPP sizes for every row |
| [All source-free hosts](vm.md) | Two new VM processes per row, stages, first result, broad, OS elapsed and peak |
| [All warm contrasts](contrasts.md) | Matched forced baselines, savings by component, CPU, peak and retained cache |
| [Observed work](observations.md) and [projected edits](projection.md) | Unscored diagnostics on separately generated primes in the review directory |

## What a dependency edit saved

The 5k, 100k and 1m audits each verified 23 distinct successful cases. Total 69 cases and 339
fresh processes, comprising 63 supplier builds, 138 application builds and 138 source-free VM
runs. No skipped or failed primary rows. No change in commit or worker digest. All 160 before,
after and interim health records showed AC, normal memory pressure, 1,375.44 MiB swap in use and
no thermal warning. Free scratch never fell below 213 GiB in these records. I deferred the large
run during sustained indexing. One-second idle readings at the last preflight and finish were
88.9% and 92.3%. Endpoint readings cannot exclude background noise in between.

For each cell below, saving = (forced − warm) / forced. Forced disables incremental work. Warm
includes reading and possibly extending the store. Exact compares no-edit input with the base
forced control. The edit name identifies the changed definition. In single it changes both
physical copies. In split and pairs it changes one supplier document shared by the roots.

| Size | Layout | Exact saving | Leaf saving | Private saving |
| --- | --- | ---: | ---: | ---: |
| 5k | Single | 79.9% | 32.8% | 31.3% |
| 5k | Split | 80.6% | 32.2% | 37.1% |
| 5k | Pairs | 74.4% | 11.5% | −10.5% |
| 100k | Single | 91.5% | 41.7% | 41.3% |
| 100k | Split | 91.7% | 57.6% | 83.7% |
| 100k | Pairs | 90.8% | 7.8% | −2.6% |
| 1m | Single | 93.2% | 49.3% | 49.5% |
| 1m | Split | 93.3% | 72.3% | 90.0% |
| 1m | Pairs | 93.6% | 9.4% | −1.3% |

The repeated direction supports an absence of useful savings on the pairs private path. A 1.3%
single-sample difference does not establish a general regression. The leaf is the highest-index
generated module. It belongs to inventory at 5k and 1m, combat at 100k. The physical rules package
carrying the private change accounts for 5,859 of 6,941 lines at 5k (84.4%), 6,194 of 98,749 at
100k (6.3%) and 9,739 of 1,003,882 at 1m (1.0%). The larger input makes that particular projection
proportionately smaller. A one-million-line root with most business logic in rules could behave
differently. Do not fit a scaling law through these three samples. At 5k single clean the game
process used 1.224 s wall and 0.313 s CPU, with 0.601 s OS wall for the first VM but only 38.58 ms
internally to first result. Preserve the sample. It does not measure pure compiler speed.

### One million business lines

The [generator](../../../scripts/scale04_inputs.py) produced 1,000,592 business lines across six
shapes. Split and pairs consumed 1,003,882 source lines in five packages with six edges. Single
physically stored 2,007,548 lines for two separate roots. Distinguish physical source volume from
the work of opening two consumers. All figures in the build table use the driver process boundary.
A dash means no separate supplier process. See [per-supplier costs](builds.md) for the details.

| Layout and input | Supplier s | Game s | Viewer s | Total s | CPU s | Peak MiB | Cache MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single clean base | — | 25.577 | 25.673 | 51.250 | 50.807 | 4,150.31 | 144.02 |
| single forced base | — | 23.967 | 23.914 | 47.881 | 47.519 | 4,001.45 | 109.84 |
| single warm base | — | 1.639 | 1.606 | 3.246 | 3.178 | 858.94 | 144.02 |
| single forced leaf | — | 23.828 | 23.683 | 47.511 | 47.372 | 4,001.19 | 109.84 |
| single warm leaf | — | 12.025 | 12.075 | 24.100 | 23.947 | 3,064.55 | 208.88 |
| single forced private | — | 23.865 | 23.739 | 47.604 | 47.464 | 4,001.50 | 109.84 |
| single warm private | — | 12.026 | 12.027 | 24.053 | 23.888 | 3,065.19 | 208.88 |
| split clean base | — | 25.688 | 25.886 | 51.573 | 51.007 | 4,154.08 | 138.24 |
| split forced base | — | 23.934 | 24.046 | 47.980 | 47.789 | 4,028.73 | 103.75 |
| split warm base | — | 1.616 | 1.586 | 3.202 | 3.121 | 827.56 | 138.24 |
| split forced leaf | — | 23.992 | 24.038 | 48.030 | 47.708 | 4,038.44 | 103.75 |
| split warm leaf | — | 6.656 | 6.662 | 13.318 | 13.150 | 2,044.19 | 198.75 |
| split forced private | — | 23.969 | 23.884 | 47.854 | 47.725 | 4,024.42 | 103.75 |
| split warm private | — | 2.411 | 2.395 | 4.806 | 4.676 | 1,220.58 | 190.75 |
| pairs clean base | 15.057 | 28.760 | 28.514 | 72.330 | 71.708 | 4,691.48 | 588.93 |
| pairs prebuilt base | — | 28.755 | 28.666 | 57.420 | 57.308 | 4,611.72 | 51.60 |
| pairs delivery base | — | 1.324 | 1.297 | 2.621 | 2.574 | 1,370.12 | 588.93 |
| pairs forced base | 14.218 | 28.602 | 28.465 | 71.286 | 71.039 | 4,682.23 | 0.00 |
| pairs warm base | 1.960 | 1.302 | 1.299 | 4.561 | 4.350 | 1,370.55 | 588.93 |
| pairs forced leaf | 14.233 | 28.623 | 28.467 | 71.323 | 71.099 | 4,642.95 | 0.00 |
| pairs warm leaf | 7.451 | 28.597 | 28.598 | 64.646 | 64.313 | 4,644.48 | 895.40 |
| pairs forced private | 14.239 | 28.543 | 28.392 | 71.173 | 70.929 | 4,624.08 | 0.00 |
| pairs warm private | 14.960 | 28.681 | 28.481 | 72.122 | 71.655 | 4,679.98 | 1,177.86 |

1. **Cold routes.** Single and split clean were within 0.33 s over both roots. Enabling
   persistence on empty output adds work compared with forced. The two-root pairs clean run took
   72.330 s, including 15.057 s for units. The two downstream processes alone consumed 57.273 s. A
   second comparison supplying only prebuilt units took 57.420 s. Producer cost explains part of
   the total, while substantial downstream work remains even with no upstream source.
2. **Exact restoration.** Pairs warm base spent 1.960 s in producers and 2.601 s in clients.
   Delivering the whole matching prime bypassed producers and took 2.621 s. The latter assumes the
   matching client cache is already present. Lower client time therefore cannot be credited to the
   unit format alone.
3. **Leaf and private.** Split leaf saved 34.712 s and private 43.047 s, shared nearly evenly by
   the roots. Pairs leaf saved 6.677 s overall. Producers saved 6.782 s while clients together
   spent 0.105 s more. For pairs private both producer and client sums failed to improve. The
   private edit changed both members of every pair at all three sizes. A leaf changed both members
   of exactly one pair.
4. **Peak and disk.** Split private child peak was 1,221 MiB versus 4,024 MiB forced. Pairs
   private stayed near 4.6 GiB and its cache reached twice the clean size. The cache statistic is
   a directory sum, not all retained bytes. Source routes include managed products in it. Pairs
   keeps units and app files outside it. The three one-million clean units alone occupied
   563,430,438 bytes. Forced pairs reporting zero cache still wrote products. Nothing here
   estimates RAM by adding cache sizes.

### Execution after source removal

The six clean applications each reported 71,507 functions including 6,430 generic bodies and
5,319,914 instruction words. The compiler changed two-root behavior identically across layouts.
The base game returned 1,526,563,063 and a broad value of 563,366,227,646. Viewer returned the
same checksum and broad +1. Leaf changed both values. Private left the checksum unchanged and
added 16 to broad independently for each root. Comparing the main entry alone would have missed a
stale private implementation.

Clean one-million results below use milliseconds apart from memory. The complete [VM table](vm.md)
includes launch-through-exit time and every edited output as well.

| Layout | Root | Read | Verify | Providers | Link | Bind | Call | First | Broad | Host peak MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | game | 3.298 | 924.248 | 18.334 | 524.286 | 0.150 | 1.629 | 1,472.414 | 41.099 | 995.83 |
| single | viewer | 3.385 | 923.856 | 13.470 | 520.687 | 0.017 | 0.541 | 1,462.422 | 40.834 | 1,019.44 |
| split | game | 3.325 | 932.452 | 17.557 | 522.889 | 0.190 | 1.708 | 1,478.597 | 39.878 | 993.78 |
| split | viewer | 3.181 | 926.509 | 13.183 | 516.037 | 0.018 | 0.561 | 1,459.960 | 40.652 | 977.98 |
| pairs | game | 2.984 | 919.739 | 17.653 | 519.349 | 0.581 | 1.922 | 1,462.699 | 39.622 | 969.67 |
| pairs | viewer | 3.079 | 905.182 | 13.119 | 523.525 | 0.017 | 0.560 | 1,445.945 | 40.802 | 969.64 |

Verification plus link account for 98–99% of the first result on these six launches. This is a
cost of admitting and preparing a substantial fresh graph in the measured configuration. It does
not establish that both stages redo the same analysis, or that a trusted previous in-process
result exists in a fresh VM. Preserving a fact inside one live compiler and accepting unverified
external bytes are very different operations. The small checksum and later broad entry exercise
different code. Neither is evidence of peak memory after warming an entire application.

## Explaining the work

### Same edit, three different amounts of reuse

I rebuilt clean primes in isolated directories for 5k and 100k, then replayed the **same** cases
with `KAGARI_OBSERVE` and compared them to local forced builds. At 5k and 100k all 40 traced rows
plus six separately primed clean rows agreed on execution with the primary runs. The CSV files
cover 80 application builds, 36 supplier builds and 80 VM processes. I used work counts from those
two sizes because the runs happened between timing series while macOS indexing was active. Spans
can nest, and instrumentation itself changes cost.

| 100k, each root unless specified | Function body checks | Emitted functions | Confirmed reused functions | Slots presented to ordinary full verification |
| --- | ---: | ---: | ---: | ---: |
| Exact, all three layouts | — | — | — | 8,562 |
| Forced private, all three | 5,312 | 7,429 | — | 8,562 |
| Single warm private or leaf | 5,312 | 1 | 7,428 | 8,562 |
| Split warm private | 924 | 1 | 7,428 | 8,562 |
| Split warm leaf | 3,336 | 1 | 7,428 | 8,562 |
| Pairs warm leaf, private or prebuilt base | 5,312 | 7,429 | — | 8,562 |
| Pairs private, rules then combat then inventory | 924 / 3,336 / 2,892 | — | — | 1,133 each |

Dashes mean the metric was absent.
[Body checks](../../../crates/kagari-sema/src/typeck/check.rs#L901) count calls into the solver.
[Emitted functions](../../../crates/kagari-compiler/src/bytecode/compact_emit.rs#L198) count final
units in that pass. [Full verification slots](../../../crates/kagari-bytecode/src/verify.rs#L514)
sum directory lengths across normal verification entries. They include provider work. The 1,133
baseline is observable separately on failed builds before application emission and on
supplier-only processes. A count of 8,562 does not imply a newly emitted graph was independently
rechecked twice. On a projection hit the old 7,429-function graph is admitted, the patch is
rebuilt, and export is reopened against checked facts. The latter steps do extra work outside that
count.

**Measured distinction.** Both source routes patch one function. Split checks a smaller view when
it identifies an eligible supplier. Private changes at rules can be much cheaper than leaf changes
in a large branch, although the final patch size is the same. The benefit nearly disappears when
the common scaffolding dominates at 5k. In the explicit-unit path the changed leaf invalidates one
producer at 100k. The other two hit. Both clients regenerate everything. The private change
invalidates all three producers and both clients. The stored units still permit source-free
deployments. Supplying those units alone is insufficient to avoid semantic and lowering work in
these clients.

**Source explanation.** [Standalone compile](../../../crates/kagari-cli/src/standalone.rs#L224)
captures supplier files and attaches the closure before testing the
[exact product key](../../../crates/kagari-cli/src/standalone/cache.rs#L33). The
[capture fingerprint](../../../crates/kagari/src/engine/source/standalone.rs#L195) includes
providers, settings, selected libraries, documents and physical inputs. A miss takes the
compile-library or compile-and-encode path, with
[checked delivery](../../../crates/kagari-cli/src/standalone.rs#L280). A project
[Ticket](../../../crates/kagari-cli/src/project/store.rs#L140) can instead use an old comparison
and a body session. The choice of command therefore changes what evidence can be reused. It is
incorrect to attribute the entire difference to metadata I/O, the language's type rules or package
count.

### Does the distinction survive at one million lines?

This separate replay isolates work counts at the largest size. Its 23 rows do not contribute
another timing sample. In both application processes the ordinary full-verification baseline was
72,640 slots, including 1,133 platform slots. Each source edit below emitted one of the 71,507
application functions and reused 71,506. Each warm pairs client compiled all 71,507. The figures
below show the observed game process and retain stage boundaries. They cannot be added to the
ordinary process measurements.

| 1m warm, game | Body checks | Total function-check spans, s | Old admission, s | CLI total span, s |
| --- | ---: | ---: | ---: | ---: |
| Single private | 48,304 | 6.500 | 0.802 | 12.264 |
| Split leaf | 22,586 | 2.636 | 0.795 | 6.710 |
| Split private | 1,317 | 0.056 | 0.802 | 2.432 |
| Pairs private | 48,304 | 5.888 | — | 29.415 |

The full audit verified 60 traced rows plus nine seeds across the three sizes. That is 120 traced
client builds, 54 suppliers and 120 VM launches, plus 18 clients, nine suppliers and 18 launches
for priming. The span reader also checked admission order on both roots.

In the pairs private case a 10.355 s `pairs.verify` span covered most of the body-check interval.
Its own time excluding nested instrumentation was about 39 ms. The subsequent `standalone.encode`
span included lowering, emission and delivery verification and took 15.702 s. Attributing all of
the former to reading metadata or all of the latter to serialization would give a misleading
diagnosis. For a pairs exact hit `cache.validate` was 0.804 s inside 1.287 s in the observed game
process, with no body-check counter. These are diagnostic spans, with nested child times and
measurement overhead. They cannot predict savings from eliminating an individual step.

### The admission order in proposal 05

Eight edit families and 22 comparisons at each of 5k and 100k, followed by six checks at 1m. The
positive variants compare unchanged compiler commands on fresh copies with old delivery present,
only the optional old managed KAPP removed, and forced rebuilding. The error variants compare full
ordered JSON diagnostics, both current generation manifests and the prior KAPP digests, then
execute prior deliveries with sources removed. There were no wrong outputs or diagnostic
differences in these comparisons.

| 100k split, one root | Old admissions | Function body checks | Full verification slots | Emission |
| --- | ---: | ---: | ---: | ---: |
| Private, eligible | 1 | 924 | 8,562 | 1 |
| Leaf and private in one dependency closure | 1 | 3,336 | 8,562 | 2 |
| One leaf in each sibling branch | 1 | 8,648 | 15,991 | 7,429 |
| Private plus a trailing comment outside the changed block | 1 | 6,236 | 15,991 | 7,429 |
| Dead branch with a new generic application | 1 | 6,236 | 15,992 | 7,430 |
| Type errors in both sibling branches | 1 | 8,648 | 8,562 | none |
| Forced, valid sibling changes | — | 5,312 | 8,562 | 7,429 |
| Forced, sibling errors | — | 5,312 | 1,133 | none |

**Concrete failure of a cost assumption.** A second edit inside the selected dependency closure
allowed a two-function patch. Changing a second branch outside it forced a retry. One successful
old admission and one full current admission account for exactly 7,429 more verification slots
than the forced control. The 8,648 checks are exactly 3,336 plus 5,312. Adding only a trailing
comment to the private edit gave 924 plus 5,312. These are correct fallbacks with a measurable
duplication of work. Errors paid for the old graph too, despite producing no new graph. At 5k the
corresponding comment case paid 1,846 versus 959 checks.

The one-million spot checks repeat only the sibling and comment cases. Both application processes
in the sibling case performed 75,331 body checks, exactly 27,027 projected checks plus 48,304 full
checks. Ordinary full verification received 144,147 slots instead of 72,640. The extra 71,507
match one complete prior application. The old admission span ended before dependency checking
began. A different API for the cache key alone would not change this order. Adding an out-of-block
comment to a private edit also triggered a retry at 1m, with 49,621 checks per root (1,317 +
48,304) and the same 144,147 slots. On game the old admission took 797 ms for the sibling miss and
794 ms for the comment miss in the separate observer run. With the old managed KAPP absent, both
cases checked 44,208 bodies in game and 44,200 in viewer. They emitted all 71,507 functions. All
six pairs of deliveries matched forced SHA-256 and VM results.

[Previous::project](../../../crates/kagari-compiler/src/source/reuse.rs#L107) consumes its one
record and admits before
[comparing the suffix](../../../crates/kagari-compiler/src/source/reuse/inputs.rs#L274) against
the checked projected view. [Ticket::build](../../../crates/kagari-cli/src/project/store.rs#L160)
can suppress reading body histories when a prior output is available. Removing only the old
managed KAPP from a scratch copy avoids projection and changes that history decision too. At 100k
with valid sibling changes, game and viewer then had 1,989 and 1,987 body checks and 8,562
verification slots each. With a valid private hit the same intervention **lost** the patch and
emitted 7,429 functions. It is neither a substitute for the proposed change nor a clean time
estimate of deferred admission.

**Supported, conditionally.** Defer only the expensive old admission until edit and demand
eligibility have been established on this projected route. Keep initial byte binding. The trace
places an upper bound of one ordinary old admission per such miss. Retained memory and hit rate
remain unknown. The two-check pattern on retry would still exist. A separate experiment should
price bounded restoration of body evidence on retry, accounting for capture, cancellation,
predecessor and clean epoch. An invalid old graph can make deferral do more projected work, and
keeping two representations live longer may raise peak. Measure those losses and the fraction of
true misses before accepting the policy.

The dead branch calls `apply::<bool>` inside `if false` in the private helper. Its observable
checksum and broad result equal the cheap private edit, yet a 7,430th function was demanded. One
more function also appeared at 5k. Equality of executed outputs or optimized instructions cannot
establish closed demand. This supports checking both old and current classifications before
optimization and retaining ordered demand discovery for late requests. It does not establish that
a different work queue would run faster.

The first 5k negative harness expected the root itself to be marked failed. A supplier error
instead makes this root incomplete. The corrected assertions require exit 1, no success, one
incomplete root, `KG_BLOCKED`, `E0229`, `E0204` and unchanged diagnostics. Negative-only rerun and
the full rerun passed. The original script failure is excluded.

### Where reuse must stop

Two direct controls kept the application output path fixed and used the existing CLI and VM
binaries.

1. **Inconsistent middle units.** Prime both clients. Change only the private rules helper. Try
   old combat, old inventory, both old, the reverse mismatch and a mixture of old metadata with
   new implementation. No supplier source remains. Each of the ten clients rejected its input
   before either the exact or compile counter, with a library-selection error or an invalid pair.
   Both cached applications and cache files stayed byte-identical, and the old VM results still
   ran. The unchanged pair set hit twice. The repaired set compiled twice and both broad results
   increased by 16, matching forced delivery. An optimization must preserve the rejection before
   use even if a prior client artifact appears useful.
2. **Origin test.** All 138 relocated application comparisons in the observer runs changed digest.
   To isolate the cause, move only the source tree between equal-length directory names A, B, A.
   Hold cwd, input file bytes, worker arguments apart from source path, and output directory
   fixed. Each of the six 5k application deliveries changed at B, as did all six explicit unit
   members. All six returned byte-for-byte at A and the VM answers were stable throughout.
   Independent `kg inspect` output retained origins and different package identities even with
   source text stripped.
   [Named roots](../../../crates/kagari/src/engine/source/standalone.rs#L464) incorporate
   normalized origin and name. Changing the path can also change directory order and encoding
   sizes. The result makes relocation a separate contract question. There is no evidence here of
   nondeterminism at a fixed path or a defect in same-layout forced equivalence.

SDK tests passed six cases on nonadjacent sharing, next-root reuse, generations, selections and
checked verdicts. CLI tests passed two on competing publications and private templates after
source removal. Compiler tests passed five on demand closure, late interface and layout
obligations, recursion and pools. These are test-profile checks with the repository defaults and
selected features recorded in the [command list](../../../benchmarks/architecture.md#build-and-delivery-regressions).

## Decisions and unresolved questions

- **05, build ownership.** Keep exact hits and the independent fresh path. The strongest small
  change to trial is the deferred admission experiment above. Separately test authenticated reuse
  of checked producer facts within an immutable capture. Never restore a consumer solely because a
  public signature is equal. A private implementation can alter broad execution without moving the
  main checksum.
- **02 and 03, frontend and concrete demand.** A smaller dependency view can save checks even when
  both layouts emit one function. Count new checks by supplier, distinguish validation of recorded
  reads from recomputation, and include a negative lookup changed by a new implementation. Keep
  source locations and checked diagnostics current. Measure demand batches, late discoveries and
  first-origin order before changing scheduling. The 13 focused tests and edited projects exercise
  correctness but do not measure a new scheduler or an interactive analyzer.
- **04 and 06, admission and linking.** Do not add the verifier's full-slot count to patch work as
  if they were identical operations. Instrument directory rows visited by the patch and bytes
  decoded on export as separate quantities. Test whether an owned, verified graph can transfer
  more facts once to preparation. Keep the fresh on-disk path independently verified, and test
  mismatched providers against the same bytes. The current experiment covers the cost of a
  complete launch and the consequences of a stale supplier. It cannot say which future fact
  representation will save more work than it costs.
- **01, identity.** The path and stale-selection controls demonstrate why local ordinals and
  coincidentally equal results are unsafe as cross-capture identities. They supply no direct speed
  evidence for a new type key. Require an isolated lookup study with generation, debug-origin and
  type-argument controls.
- **External checks on the design.**
  [Rust's query model](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
  and
  [rustc 1.90 dependency traversal](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_query_system/src/dep_graph/graph.rs#L811-L890)
  distinguish input changes from changes in observed answers.
  [Go's action and content IDs](https://github.com/golang/go/blob/go1.23.6/src/cmd/go/internal/work/buildid.go#L25-L63)
  and
  [cache decision](https://github.com/golang/go/blob/go1.23.6/src/cmd/go/internal/work/exec.go#L440-L456)
  separate reusable build work from the product available to a consumer. For Kagari, reuse of a
  checked answer, equality of emitted bytes and permission to install are three different
  decisions.
- **Outside this study.** No capacity mode, expanded matrix, 10M, P95, resident editor study,
  JIT/AOT deployment result, Windows comparison or acceptance claim. No implementation of the
  proposed changes. No estimate of miss prevalence in a production corpus, concurrent process-tree
  ownership, or cold disk performance. Cost on this single arm64 host is a sizing observation. The
  [roadmap](../../implementation-roadmap.md#proposed-operating-targets) requires its own platform,
  sample counts and workloads.
