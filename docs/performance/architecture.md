# Kagari architecture validation

**Measured at `5400d80c9`** · [D · Correctness](architecture/lifecycle.md) ·
[A · Native execution](architecture/native.md) · [B · Memory](architecture/memory.md) ·
[C · Builds](architecture/delivery.md) · [Replay](../../benchmarks/architecture.md)

**Prioritize task retirement and Host installation correctness before changing the execution or
allocation model.** A cancelled task can keep its admission slot while waiting for an unrelated
producer. Under Host unwinding, a caller can even receive Cancelled after a script write. The
selected stock suites missed these paths.

Three measurements set the performance agenda. First, all native route checks passed, yet two
independent AWFY blocks missed the same five cases. Their dominant operations differ. Second, at
fixed allocation volume, longer survival nearly tripled ordinary frame time on a 150 MiB graph.
Third, two incremental routes emitted one changed function each but differed by 36.7× in body
checks. Count work at the decision that causes it. A backend label, allocation count or cache hit
alone cannot explain these results.

**Reading the evidence.** Results below are observations unless marked as interpretation or
proposal. Source explains why a path is plausible. An isolated control can rule out an explanation
without estimating the gain from a future change. The baseline includes failing assertions, missed
performance targets and a prescribed pressure stop. Recommendations are research priorities, not
approved implementation phases.

## Conditions and scope

[Assignment](../../benchmarks/architecture.md) ·
[Candidate designs](../plans/proposals/architecture-overview.md) ·
[Independent models](../../benchmarks/tools/architecture_models.py)

- Clean revision `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`. Apple M1 Max, 8 performance and 2
  efficiency cores, 32 GiB, arm64 macOS 26.6.2, AC, automatic power. Desktop host, no CPU pinning
  or forced cold filesystem cache. Timing series ran serially with builds, instrumentation and
  profiling separated. Background applications remained present. The B report retains original and
  repeated controls around indexing. C deferred the largest measurements until load subsided.
- Rust and Cargo 1.100.0, LLVM 23.1.5, Cranelift 0.139.1, uv 0.12.19, Python 3.14.7. Locked
  workspace profiles and default Cargo parallelism. Release uses opt-level 3 and fat LTO. The
  original target was empty. Later phases reused build output and saved feature-specific workers.
  The independent models ran first across 14 subjects, with 116 Rust tests in 15 binaries, 2,880
  Python scenarios and 16 designated negatives detected. Each assignment reran its subset.
- D used test/dev opt-level 1, unwinding, the VM with and without automatic cancellation and
  separate JIT controls. A used Release, wrapping integers, JIT and default Zulu HotSpot 17.0.7+7
  with G1, `-Xss16m`, 512 MiB initial and 8 GiB maximum heap. B froze ordinary Release before
  adding only `gc-stats`, using checked arithmetic. C used the Release CLI and a saved VM-only
  example with `source,stdlib`, Kagari dev profile, checked arithmetic and one project job.
  Profile-specific exceptions and cache state appear beside the evidence in each report.
- An independent check recomputed AWFY scores from sample CSVs, checked worker and log digests,
  read every paired W6 checksum stream, reconciled C process totals and compared warm and forced
  hashes and answers. D reconciliation preserves the precise failed sets. The studies use
  different populations and clocks. Do not combine them into one score.

## How to continue

Start with the [integrated witnesses](../../benchmarks/architecture.md#integrated-witnesses) on
the current revision. Check the individual failures and saved effects before making changes.
Reproduce performance baselines on the destination machine before comparing a candidate. The
tables below preserve the original controls, observations and limits without requiring the
original target directory.

The [roadmap](../implementation-roadmap.md#review-follow-up-order) owns scheduling.
[Runtime review](../review/runtime.md#wait-handoff-and-cleanup-source-questions) and
[GC review](../review/gc.md#high-priority) track open correctness questions. The
[priority table](#decisions-across-all-fourteen-proposals) gives proposed acceptance criteria.

## D · What can fail

The [required selections](architecture/lifecycle.md#conditions-and-replay) passed 11 Runtime cases
in each feature setting and eight SDK generic reload cases. The added witnesses expose four
distinct defects and an additional forwarding risk.

| Boundary | Observed behavior | Interpretation and limit |
| --- | --- | --- |
| Running task becomes a waiter | With automatic checks off, A cancels itself and waits on independent B. After forced GC the actor holds two tickets and three external roots, versus one and one when A was cancelled while queued. Only 254 new tasks fit. B's eventual reply clears the retention. | The running record is absent from the lookup used to notify A. The park transition can miss its token. The completed prefix of 11 is legal. Requiring B to reply for A to retire breaches the waiting contract. No permanent leak was shown. [Witness](../../benchmarks/tools/architecture_cases/self_cancel.kgr) |
| Wake delivery and scope shutdown | A wake panic followed by another panic on payload disposal left 63 of 64 shared waiters unfinished. With 256 independent scoped tasks, one cancelled and 255 accepted late replies and committed after the Host caught the unwind. The result held for remote Drop and interrupted explicit close. | The shared notification list can be abandoned mid-delivery. Retrying close at size eight worked. Ordinary wake and the tested single-panic hint controls worked. The interrupted close never reported success. [Scope evidence](architecture/handoff.md#when-notification-fails) |
| Owned drive teardown | A failing final waker destructor interrupted cancellation. A later reply committed 37. Dropping a borrowed drive correctly allowed completion. Full actor destruction settled eight outstanding tasks even with a failing hint. | Cancellation responsibility belongs to the owner of the pending call. Giving every driver that authority would break borrowed driving. [Ownership controls](architecture/lifecycle.md#boundary-extensions-and-negative-controls) |
| Real external Host receiver | Shared and unique receiver families registered at every user arity 0–16. Both installed and executed through six. Every count 7–16 failed installation on VM and JIT builds. | A second seven-total-parameter limit counts the receiver. It disagrees with the generated adapters and [public contract](../spec/embedding-api.md#synchronous-callbacks-and-typed-calls). The separate Rust 17-argument rejection is expected. |
| External cancellation subscriber | A preceding subscriber's panic left the parked call pending. A late 37 committed and the caller read Cancelled. Reversing subscriber order prevented the write. | Observed cleanup risk under caught unwind. Token cancellation, forwarding to the task and checking the outcome are separate operations. Define the Host panic guarantee explicitly. [Source path and controls](architecture/handoff.md) |

**What held.** The three configurations each had nine failures among 28 scope and wake cases, and
19 passes among 19 normal-order and admission cases. In 256 races per configuration with
cancellation and reply complete before the next poll, no continuation write occurred. With two
tickets free, a three-ticket join failed atomically and the original inputs worked on retry. Depth
33 produced StackOverflow in the selected resume body at the join Await, then all 256 slots were
reusable. [The first two probe assumptions](architecture/handoff.md#resolving-the-depth-assertion)
incorrectly expected the factory identity and assumed that stripping source text also removes
anchors. Separately, three failing stock assertions expected dispatch slot 98. Independent checks
found original, selected and reported body 109 at word 3. The stock suite remains red.

**Reload and final ownership.** A retained computation used its old +100 body, the new +30 inner
operation and input 5 to produce 135. After 128 edits the same current directory size of 69,208
text bytes coexisted with either two or 128 live sampled native batches depending on readers. In
separate closure and fixed-actor controls, GC and 256 ordinary calls after release left 128
batches. Further edits brought them back to the shared initial batch by edit two and nine
respectively. All expired at teardown. This supports
[last-reader accounting](architecture/lifecycle.md#old-units-current-routes-and-native-allocations)
and distinguishes delayed cleanup from a permanent leak.

## A · The native gap has multiple causes

[Official score and all per-case ranges](architecture/native.md#primary-measurements) ·
[replication](architecture/replication.md) · [cold stages](architecture/cold.md)

Each block used 14 full inputs, four rotating process pairs per input, 30 warmups and 11 measured
samples. All 56 Kagari probes per block met the full-native criterion. The separate Storage smoke
is excluded. Ratios divide Kagari time by HotSpot time. Lower is faster.

| Block | Micro | Macro | Overall | Cases with paired median ≥2× |
| --- | ---: | ---: | ---: | --- |
| Primary, cold KBC cache | 1.578 | 1.889 | 1.683 | Storage, Havlak, JSON, DeltaBlue, CD |
| Repeat, matching KBCs reused | 1.583 | 1.951 | 1.706 | Same five |

Both missed NA07 and NA09. The identical-worker control gave 1.00074. Switching checked arithmetic
to wrapping gave 0.98764 overall with mixed directions. The scored gaps already occur with
wrapping. Richards at 0.576× and Sieve at 0.956× contradict a uniform engine penalty. Setup can
reverse a comparison too. CD required 103.53 ms to compile, 1.33 ms to verify, 84.50 ms to link
eagerly and 51.66 ms for its first invocation in separate cold observations, versus 50.56 ms warm.

| Primary case ratio | Separate observation | What it discriminates |
| --- | --- | --- |
| Storage 5.302× | 5,462,001 managed objects in one diagnostic call, zero individual blocks. Dynamic reference repetition accounted for 41.7% of execution-thread samples. Equivalent escaping literal constructions took 0.583–0.739× the dynamic time at equal charge. | Isolate reservation, initialization and return together before blaming large objects. A Java loop allocating fewer bytes also ran slower than the upstream implementation. |
| Havlak 4.436× | 25.8% collector samples. Separate whole-poll timing averaged about 42.09 ms per invocation, including 36.71 ms tracing. | Reachability and revisited edges matter. Collector time alone leaves much of the cross-engine difference unexplained. |
| JSON 2.262× | 32.6% publication or finish and 28.7% general Native call samples. Only two Runtime-routed JIT entries among 6.77 million on the third diagnostic call. | Most Script edges already bypass Runtime. Examine materialization and string operations at the remaining effectful boundaries. |
| CD 2.010× and DeltaBlue 2.071× | CD crossed 2× in eight of eight pairs, DeltaBlue in six. Lower inlining budget increased CD allocations. DeltaBlue changed from 132,073 Runtime entries on its first call to four on its third. | Separate warm specialization from cold transitions. Neither result justifies blanket inlining. The SOM containers do not measure Std. |

[Profiles](architecture/native.md#independent-stacks-on-the-ordinary-worker) and
[whole-poll clocks](architecture/native.md#collector-time-under-the-actual-awfy-input) use
separate workers and observation windows. Their percentages and durations cannot be subtracted
from the score to predict savings. Four ordinary diagnostic summaries omitted outer JIT groups.
[Invocation-wide counters and an internal check](architecture/native.md#what-reached-the-machine)
recovered all 14 cases. Missing diagnostic output was never treated as zero work.

## B · Allocation volume misses the largest changes

[Tail and counter tables](architecture/tails.md) ·
[pressure and controls](architecture/memory.md) · [idle actors](architecture/idle.md)

The 26 paired settings cover 6,982,076 measured frames per worker. In each long cell, four fresh
processes each ran 2,048 warmups and 310,000 measured frames. Each frame allocated 16,384 escaping
nodes, charged at 256 KiB total. The ordinary worker measures the action including GC. The timer
sums complete stops within a frame, including zero-stop frames.

| Resident graph | Retention ring | Ordinary mean, µs | Ordinary P99.9, µs | Timer frame GC P99.9, µs |
| --- | ---: | ---: | ---: | ---: |
| 0 MiB | 1,024 | 44.20 | 69.25 | 22.13 |
| 150 MiB | 1,024 | 51.09 | 188.25 | 144.37 |
| 0 MiB | 524,288 | 121.12 | 1,479.25 | 1,471.67 |
| 150 MiB | 524,288 | 147.23 | 1,625.71 | 1,565.54 |

**Survival and pressure.** The separate 150 MiB census moved from 0.78% to 100% young survival as
the ring grew. Old edges and new page demand also changed. No fresh Full occurred in these long
rows. With the 151 MiB limit, one stop containing Full accounted for 98.15% of measured GC time in
the 128-frame pressure probe. Escalation stopped there by design. There is no pressure percentile
claim.

**When the work runs.** With 4,194,304 retained 9-byte strings and 8,320 KiB excess in sweep, the
[first post-burst call](architecture/burst.md) took 6.439 ms versus 0.021 ms without the burst.
Including the next 96 calls gave 20.91 versus 20.47 ms, excluding replacement. This is compelling
evidence of concentrated service, weak evidence of a large throughput opportunity. A page-heavy
control did not reproduce the stop train. A hard-limit request that needed one 520-byte block
drained 8,192. A different case one byte below a fit required full tracing to distinguish failure
from a newly reclaimable old root. Preserve that fallback.

**Why the heap shape changed.** In the Host-only root workload at a 128 MiB quota, 8-byte strings
gave 568 stops and 9-byte strings gave 34,004. Without a finite quota the latter fell to 1,220.
The finite path cannot always round an exact charge up to the next page class. The length sweep
found only 28 page-eligible lengths out of 505 with a limit. Moving these values to another
storage class must preserve exact-fit admission and rejection one byte short.

**Which owner retains memory.** At 8 KiB live per actor, 32 actors after Full held 384 KiB of
pages when packed and 64 MiB when scattered. After a peak of 126,976 simultaneous roots per actor,
zero objects and zero pages still left 160 MiB of registration and queue capacity across those
actors. One stale handle per retired actor kept 64 MiB of queue capacity until final release.
These quantities overlap across scenarios and do not measure RSS. At a much larger historical peak
of 4,194,304 slots, keeping only the first root increased ordinary churn from 43.67 µs with
rolling release to 55.32 µs. Dropping it restored 43.52 µs. Incremental scans follow the
historical range while a lease remains.

**Reload and data representation.** Changing an inner callee of a retained closure raised
first-frame helpers to N + 2 for N players, with JIT still active. An unrelated edit did not.
Reusing one object per player kept the count at two but changed identity semantics. That control
isolates allocation specialization and cannot replace arbitrary object creation. In
[actual library and layout controls](architecture/consumers.md), 64 last-key cycles at capacity
24,576 took 986.63 µs versus 7.09 µs with a retained key at equal allocation. The next insert
resets all positions. Bulk fill lost on tiny tables. A scalar value struct stride of 16 instead of
24 bytes saved 8 MiB per 1,048,576 elements and enabled replacement under a 40 MiB budget.
Sequential reads did not consistently improve. Plain tuple arrays used references. VM four-field
reads still materialized temporary values that warmed JIT avoided.

**Coverage boundary.** H1 and H2 need different decisions. Six Rust reservation sequences passed
both Miri borrow models. That leaves generated-code aliasing open. Under stress at every
opportunity, 1,024 calls yielded 1,024 collections on VM and public-only JIT versus four for fixed
and 13 for dynamic construction on ordinary JIT. Results and retained values were correct. The
missing opportunities invalidate a broad stress-coverage claim.

## C · What a small edit actually saves

[Builds](architecture/builds.md) · [equivalence](architecture/equivalence.md) ·
[per-stage work](architecture/observations.md) · [source-free execution](architecture/vm.md)

All 23 prescribed cases at each of 5k, 100k and 1m passed. The 339 processes comprised 63 supplier
builds, 138 client builds and 138 source-free VM launches. The million-line table gives total
seconds for game and viewer including applicable suppliers. Each timing is a single sizing
observation. Work counts come from separate replays.

| Route | Clean | Exact | Leaf edit | Private edit | Forced private | Body checks / emitted per private root |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Two independent source roots | 51.250 | 3.246 | 24.100 | 24.053 | 47.604 | 48,304 / 1 |
| Shared source packages | 51.573 | 3.202 | 13.318 | 4.806 | 47.854 | 1,317 / 1 |
| Explicit library pairs | 72.330 | 4.561 | 64.646 | 72.122 | 71.173 | 48,304 / 71,507 |

The private change affected a package containing about 1% of split source at 1m, versus 84% at 5k.
That distribution helps explain the 90% saving at 1m. Pairs showed no private-edit saving at any
size. Prebuilt units alone left 57.420 s of client work. Restoring matching client caches too
reduced it to 2.621 s, excluding transfer. The pairs private cache reached 1,177.86 MiB. Its peak
child was 4,679.98 MiB versus 1,220.58 MiB for split private.

**Duplicated work.** In a sibling edit, each split root checked 27,027 bodies locally and then
48,304 again across the root. Verification saw 71,507 additional slots from an old graph before
eligibility was known. Adding an out-of-block comment to the private edit also caused fallback,
for 49,621 checks. Deferring old graph admission can address the wasted verification on misses.
Avoiding the repeated body checks requires a separate reuse decision.

**Necessary work.** Private edits left the main checksum unchanged while broad execution increased
by 16. All ten mismatched supplier combinations across clients were rejected before cache
acceptance or compilation. A signature or sample answer alone cannot authorize reuse. In the six
clean 1m launches, verification and linking took 98–99% of 1.446–1.479 s to first result. The
checksum call took 0.54–1.92 ms. A fresh process has to admit external bytes. This timing does not
identify duplicated proofs inside verification and linking.

## Decisions across all fourteen proposals

Priorities below are recommendations for the next engineering work. Complexity is relative to a
change inside the current owner. Expected benefits are hypotheses unless a correctness outcome is
explicitly specified. Each row includes a condition that could stop the change.

| Priority and owner | Decision and expected benefit | Complexity and principal risk | Acceptance or reason to stop |
| --- | --- | --- | --- |
| P0 · 10, scheduler | Recheck cancellation when parking and protect owned teardown and pending notification delivery across unwind. Prevent stranded leases and late continuation writes. | Medium. Cancelling independent producers or borrowed drives would change semantics. | Repeat D with both policies, actor shutdown, ordered subscriber failures and 2–256 members. Require zero unauthorized writes, one terminal decision, full credit recovery and preserved earlier effects. |
| P0 · 13, Host | Derive arity from the installed adapter and remove the conflicting count. Restore the documented 7–16 user forms. | Low. Relaxing receiver, wire or loan checks would admit invalid callbacks. | Execute all 34 shapes per backend from stripped bytes, retain 17 rejection and check bad outputs, alias conflicts and reacquisition. |
| P0 · 09, 12, validation | Close optimized stress coverage and validate reservation lifetimes before relying on new fast paths. | Medium. Forcing slow paths alone can hide the optimized operation being tested. | Count actual opportunities, fast writes, renewals and preserved roots independently. Retain strict-provenance tests. Keep H1 open until the generated operation is covered. |
| P0 · 01, 06, test ownership | Correct the stock location oracle against the selected body. Recover meaningful cancellation regression coverage. | Low. Comparing only a name would hide a wrong image or PC. | Require all three original scenarios to assert image, identity, PC, sticky state and sibling behavior. Keep the join depth witness. |
| P1 · 07, 08, 11, 12, execution | Trial dynamic array initialization first, precise publication second and age-crossing reachability third. Preserve independent VM and machine frames. Reduce work on the measured hot paths. | High for ABI changes, medium for local lowering. Stale assumptions can lose roots, effects or recovery state. | Use [A's ranked controls](architecture/native.md#ranked-experiments), fresh paired AWFY, held-out workloads, failed allocation, reentry, reload and code size. Stop if wins depend on changing identity or moving cost to startup. |
| P1 · 09 and 09a, GC | Bound post-burst service with progress checks. Separately trial skipping vacant root spans and reclaiming idle capacity. Aim for lower tails with comparable total work. | High. Deferred debt, stale handles or an incomplete failure decision can break recovery. | Match end-of-cycle work, quota results, weak state and later idle/refill behavior. Cross page-heavy and individual blocks, sparse and dense roots. Retain Full when required. |
| P1 · 02, 04, 05, build | Test edit eligibility before old graph admission. Reuse valid semantic reads within the same capture. Reduce repeated verification and fallback checks independently. | Medium to high. Negative lookups, changed origins and sibling errors can become stale. | Replay private, comment, sibling and error cases at all sizes. Count body checks and verified slots separately. Require forced bytes, ordered diagnostics and unchanged failed publication. |
| P1 · 05, 06, distribution | Separate supplier change propagation from client reuse. Measure reader-only code, detached rows and foreground adoption separately. | High. A stale pair or premature code retirement can select the wrong implementation. | Retain all ten stale-input rejections, both VM answers, 128 old selections, unrelated edits and post-release memory checks. Reject designs based only on equal signatures or fixed epoch counts. |
| P2 · 08, 14, representation and Std | Trial size-sensitive position reset and reduce VM temporary materialization separately from scalar field packing. | Medium. Padding, cursor invalidation, quota overlap and cancellation are observable. | Require tiny and dense controls, erased-last and clear, failed replacement, VM/JIT parity and sequential access. Avoid blanket bulk fill or tuple layout assumptions. |
| P2 · 01, 03, 04, 11, 12, structural proposals | Keep structural keys, batched demand, fact transfer, optimizer transactions and alternative backend designs experimental. Potential gain is lower repeated analysis or preparation. | High. Models demonstrate invariants but do not price retained data, recovery or determinism. | Measure one owner at a time. Require generation-aware lookup, late generic demands, stable diagnostics, independent admission and exact recovery after rewrites. Defer if cost merely moves between phases. |

**Why these boundaries.**
[Tokio's idle transition](https://github.com/tokio-rs/tokio/blob/tokio-1.49.0/tokio/src/runtime/task/state.rs#L136-L166)
explicitly distinguishes cancellation and notification. Kagari can make that decision in its
exclusive driver.
[Rust's unwind documentation](https://doc.rust-lang.org/std/panic/fn.catch_unwind.html) explains
the separate payload disposal risk.
[OpenJDK G1 policy](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/gc/g1/g1Policy.cpp#L805-L850)
separates card work from survival costs. W6 can measure both while retaining nonmoving pages.
[Rust incremental queries](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
distinguish changed inputs from changed answers. Kagari also has to authenticate supplier
selection and current installation rights. These comparisons support which decision to isolate.
None estimates the return on adopting another runtime's implementation.

## Limits and unfinished experiments

- All prescribed baseline rows ran. The 151 MiB escalation ended at the specified Full-dominance
  stop. Short pressure series cannot support high percentiles. C has one sample per row by design.
  No capacity matrix, workspace-wide tests or CI/platform acceptance was attempted.
- The original filter audit flagged two partial D invocations and one empty Std filter. Their
  replacements actually ran six Host and loan tests, one running-entry test and ten Std cases.
  Only the corrected runs count toward coverage. No measured command timed out.
- At the measured revision the checkout had the diagnostic omissions, failing initializer
  assertions and reproducible runtime and SDK issues. The probes validate selected schedules with
  unwinding. Process abort, all possible interleavings, and a guarantee for arbitrary Host
  callbacks are outside that evidence.
- Alternative pacing, changed ABI, compiler scheduling and new reuse strategies would require
  production changes outside this study. No estimated speedup is assigned to them. Actual
  generated-code provenance, executable page return to the OS, long-term provider and AOT
  ownership, and cross-platform behavior each require additional instrumentation or other
  deployments. No multi-machine extrapolation follows from this arm64 sample.

## Reproduction and provenance

The [benchmark guide](../../benchmarks/architecture.md) contains the primary commands and focused
SDK and stress reruns. The following executable fingerprints identify the measured macOS builds. A
rebuild on another machine will generally have different bytes.

| Saved Release worker | SHA-256 |
| --- | --- |
| kg | `0a01055b73ad669a802530da4df0a6001c59382d6821ed846b7ab550251d0f61` |
| Ordinary bench and W6 | `b823224569a8be4a90f53b6dd49362e68b0fa0e1922747cf0629d8b6352aae6e` |
| W6 with gc-stats | `be63664ca29d31ba4661d5bbf0f3c0609808ba5ed9bcac0de9823014014ffad0` |
| Source-free scale04 VM | `ff801fad09a636569b078448e9d8909693b0e448ff6cd6f75bcd5a85bbcce0df` |

The numerical tables and counterexamples are the portable record. Raw process logs,
machine-specific binaries, generated application trees and temporary internal instrumentation stay
outside Git. On the original host the ledger is `target/architecture-review/commands.jsonl`,
paired samples are under `target/bench/runs/`, and the build journal is
`target/scale04/arch-c/047bc7cd7dbf8a57/`. None of those files is needed to read this report or
run the integrated witnesses.
