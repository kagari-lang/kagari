# Kagari Continuous Verification & Automated Testing Architecture (`CV01`–`CV06`)

**The verification harness is in place. CV01–CV06 acceptance remains open.**
See [phase evidence and outstanding checks](#6-phase-acceptance) for the
limits of the local, Linux Docker and local Gitea results.
The [roadmap](../implementation-roadmap.md#continuous-verification-and-automated-testing)
tracks remaining CI and deferred work. [Testing](../testing.md) and
[AGENTS.md](../../AGENTS.md#verification-and-tooling) continue to govern test
ownership, local checks and CI-only work. See
[fuzz/README.md](../../fuzz/README.md) for runnable replay, Miri, Docker soak and
opt-in reporting commands.

## 1. Verification cadence and evidence

A green comparison should answer three questions. Which implementation actually
ran? Which observable contract was checked? Can another developer replay the
same input and see the same failure?

For example, a VM and two requested JIT variants can all return `42` because
both JIT runs fell back to the interpreter. That run checks interpreter behavior.
It leaves the native comparison inconclusive. Each campaign therefore declares
its required paths and records how many inputs reached each one.

### Current baseline

- [GitHub CI](../../.github/workflows/ci.yml) owns push and PR integration, including
  the workspace, platform-specific JIT, Windows AOT, syntax and Compact smoke
  fuzzing and selected Miri checks. [Pages](../../.github/workflows/pages.yml)
  stays separate.
- [Local Gitea CI](../../.gitea/workflows/ci.yml) runs structure checks, formatting
  and workspace Clippy on push. Manual dispatch adds Linux suites.
  [Nightly verification](../../.gitea/workflows/nightly.yml) uses a separate
  runner for six fuzz targets and owner properties. Windows and macOS
  coverage remains with GitHub CI.

### Proposed tiers

Budgets are initial scheduling targets. Measure setup, compilation, execution
and reduction separately. Publish actual elapsed time, queue delay and omitted
work. A partial run cannot satisfy a complete gate.

| Tier | Trigger and owner | Scope | Planning target |
| --- | --- | --- | --- |
| 0. Local | Developer, selected by affected contract | Focused owner tests and relevant stable regressions. Keep the required structure, fmt, workspace Clippy and diff checks at implementation checkpoints. | Aim for 10–30 s for a warm focused edit. Measure checkpoint cost separately. |
| 1. Integration | GitHub push/PR and explicitly selected Gitea jobs | Preserve existing gates. Retain selected Miri and both 60 s smoke jobs. Extend stable replay by feature and platform. Keep routine Gitea pushes light. | Measure the critical path against 5–15 min. Record per-job limits and cold starts. |
| 2. Nightly | Scheduled Gitea Linux run, optional GitHub schedule | Rotate all six fuzz targets, GC and backend comparisons, performance checks and larger owner properties. | 30–90 min including overhead. Start with 5 min per target and reserve time for non-fuzz work. |
| 3. Continuous | Dedicated Docker service, independent of the Actions queue | Rotate persistent corpora, reproduce, minimize and group findings. Optional private issue reporting. | Continuous while the host is available, with bounded slices and restartable state. |

The six rotation targets are `syntax`, `compact`, `formatter`, `frontend`,
`differential` and `metamorphic_jit`. A time slice controls exploration.
Deterministic controls establish coverage even when a random campaign is short.
Tier 1 replays selected regression witnesses independently of the random seed.

### Reference mechanisms and limits

- [Wasmtime fuzzing](https://docs.wasmtime.dev/contributing-fuzzing.html) and
  [wasm-smith 0.220.0](https://docs.rs/wasm-smith/0.220.0/wasm_smith/struct.Module.html)
  motivate structured generation and bounded test programs. Record the exact
  generator revision. Kagari's generator owns termination of generated source,
  while the Runtime retains its existing execution policy.
- [OpenJDK 21u GC diagnostics](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/gc/shared/gc_globals.hpp)
  separate verification before and after collection. Kagari's non-moving paged
  heap owns its own root and occupancy invariants. No relocation is assumed.
- [OpenJDK 25 IR Test Framework](https://github.com/openjdk/jdk/blob/jdk-25%2B36/test/hotspot/jtreg/compiler/lib/ir_framework/README.md)
  separates result checks from structural assertions on optimized code.
  Kagari uses actual Runtime transfers and allocations for the latter
  where possible. A residual call in a cold block is legitimate. Static
  call counts alone cannot tell whether that call executed.
- [Miri](https://github.com/rust-lang/miri) on the CI-pinned
  `nightly-2026-10-22` checks selected Rust paths with isolation and strict
  provenance. Generated machine code needs separate native execution evidence.

## 2. Establish the baseline before changing build policy (CV01)

[Workspace defaults](../../Cargo.toml) already exclude `benchmarks`,
`kagari-web` and `fuzz` from default selection, not membership. CV01 still
needs a matched comparison, not another selection change. Keep dev
`opt-level = 1`. Measure the same edits on both configurations.

Record revision, CPU, RAM, storage, OS/target, toolchain, profile, selected
packages and features, parallelism, cache state and repeated timings. Separate
cold build, warm no-op, rebuild, linking and test execution. Report the median
and spread, affected units and the full edit-to-result time.

| Candidate | Comparison | Condition for adoption |
| --- | --- | --- |
| Measure existing `default-members` against all members | Alternate root defaults, a scoped Runtime test and required workspace Clippy. Compare selected packages, feature graphs and actual rebuilds on Linux and Windows. | Show a useful reduction on default commands and retain explicit CI routes for omitted packages. [Cargo package selection](https://doc.rust-lang.org/cargo/reference/workspaces.html#the-default-members-field) leaves explicit `-p` and `--workspace` selection intact. |
| If reopening profile policy, compare level 1 with local level 0 and `[profile.dev.package."*"]` level 1 | Edit Runtime code and an owner test independently. Compare compile and execution time, including interpreter-heavy tests under the [inherited profiles](https://doc.rust-lang.org/cargo/reference/profiles.html). | Keep the change only if total feedback improves without unacceptable execution regressions. Retain the baseline when evidence is inconclusive. |
| Decouple fixture discovery from library rebuilds | Edit, add, rename and delete one fixture in a warm tree. Compare discovered case names, diagnostics, ignored inventory coverage and downstream rebuilds with clean discovery. | Establish reliable discovery at the test owner before removing any watcher. A missed new case or a stale removed case blocks adoption. |

The [syntax](../../crates/kagari-syntax/build.rs) and [sema](../../crates/kagari-sema/build.rs)
watchers cover UI fixture directories. The [formatter](../../crates/kagari-format/build.rs)
watches `examples/syntax` for the ignored grammar inventory. Preserve individual
case identification, authored bytes and explicit assertions. Keep a watcher
where a replacement cannot provide the same coverage. Do not infer a speedup
from a smaller rebuild count alone.

### Portable and platform gaps (C26–27)

[Strict-provenance Miri](../../scripts/check_miri.py) stages record and Native
policy fixtures natively before isolated decoding. Filters include Native
storage, heap arrays, Buffer, guard, record and JIT roots. Require passing names
for every filter. Do not infer coverage of every pointer operation, generated
machine code or platform stack checks. Add portable boundary witnesses only
for uncovered operations such as pending-frame publication and recovery.

[GitHub](../../.github/workflows/ci.yml) selects syntax **and** Compact ASan
smoke and platform machine-code jobs. These do not replace the following:

- macOS ARM64 Runtime library segment tests, including unsupported shapes
  and [real back-edge cancellation](#arm64-interpreter-cancellation). A
  passing Cranelift job does not establish interpreter segment coverage.
- Windows storage locking, path/reparse and Std behavior beyond selected
  CLI, analyzer and AOT checks. Check actual target names and feature gates.
- Web without default features, direct Wasm, actual Worker and browser UI
  behavior. Compare [char, output and reset](../review.md#embedding-and-tooling-gaps).
  A Pages build, graph check or mock does not exercise the deployed product.

Record selected, executed, skipped and unsupported cases by platform. Job
configuration and earlier sample totals do not establish current CI status.

#### ARM64 interpreter cancellation

**Open platform check.** On native `aarch64-apple-darwin`, select
`kagari-runtime --lib` in separate builds with `--no-default-features`
and with `--no-default-features --features cancellation`. Confirm the
effective switch and nonzero matches for each control. In the [segment tests](../../crates/kagari-runtime/src/vm/dispatch/arm64/tests.rs),
`wide_update_stops_at_the_poll_or_first_uncommitted_record` emulates a
successful poll. `counted_step_returns_before_a_polling_update_or_overflow`
checks handoff and wrapping recovery. Neither cancels at a real poll.
[Portable controls](../../crates/kagari-runtime/src/vm/tests/control.rs) check
cancellation and the committed index, but their `before_instruction` hook
disables [segment dispatch](../../crates/kagari-runtime/src/vm/dispatch.rs).

Use a finite loop with an observable write and an eligible unmapped scalar
bank. Prove the [assembly segment](../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
advanced over a supported operation, without stepping or enabling that hook.
For example, synchronize a test-only cancellation request just before
`advance` on the admitted loop body, with no intervening poll before the
taken back edge. Compare the same verified input with portable execution:

- Enabled: `JumpBack` returns to Rust after the preceding write. For
  `ForLoopI32`, Rust owns the update **and** the poll. Require `Cancelled`
  at the back-edge PC and origin, not the arithmetic fault site. Inspect
  the committed index and earlier write exactly once, with no next iteration.
- Disabled: confirm the request was made but the finite loop completes
  with the expected value and write count. A non-taken counted edge alone
  must not poll. Do not run an unbounded loop in this mode.
- Check frame, bank and root cleanup and a successful subsequent call on
  the same actor with a fresh token. A pre-cancelled entry, timeout or
  successful handoff alone is not evidence for this path.

## 3. Execution and comparison contracts

### Compact admission and bounded execution (CV02)

Preserve the [existing Compact target](../../fuzz/src/compact.rs) as an independent
source-free decode and admission path. Within the same target, report wire
and execution results separately. Exercise raw bytes, the current word-edit
recipe, compiled seeds and independently built valid Compact products. Keep
the original input and materialized program when a generator or recipe is used.
The [bytecode specification](../spec/bytecode.md) owns validity. Test resource
limits, availability of providers and JIT eligibility add no verifier rules.

| Stage | Required observation | Handling |
| --- | --- | --- |
| Decode | Input class and decoder result | Record ordinary malformed input separately. A known valid control must decode. |
| Verify | Admission result and rule for an expected rejection | Preserve independent positive and negative controls. A negative control must reach its intended check. |
| Link | Required providers, bindings and link result | Use a closed deterministic environment with no external Host I/O. Classify unavailable providers separately from verification failures. |
| Select entry | Callable identity, signature, type arguments and fixture arguments | [Entry is optional](../../crates/kagari-bytecode/src/program.rs). Retain admission coverage for libraries. Only invoke supported, explicitly prepared calls. |
| Select backend | Requested mode, eligibility and fallback reason per relevant body | Run the VM where callable. Record unsupported JIT cases and require actual native evidence for eligible controls. |
| Execute and compare | Actual path, outcome, ordered effects, resource events and cleanup | Compare equivalent completed runs under the rules below. Preserve the last completed stage on abnormal exit. |

For example, an entryless library can pass admission and stop at entry
selection. A callable program with an unavailable JIT projection can pass VM
checks. Neither contributes to successful native comparisons. Keep a known
callable seed that must reach both engines so a broken linker cannot turn the
whole campaign green.

Use three complementary bounds.

1. The source generator bounds loop iterations, recursion and input size. The
   bound must survive `continue`, nested loops and mutually recursive calls.
   Arbitrary decoded products carry no such guarantee.
2. Configure heap and call/reentry limits and explicitly enable
   [cooperative cancellation](../spec/execution.md#opt-in-execution-cancellation)
   for bounded execution. Check the effective feature in the worker. Preserve
   separate default-off tests. A watchdog requests cancellation and execution
   observes it at existing checkpoints. Keep instruction charging out of
   production and portable code.
3. An independent supervisor owns the hard deadline, memory limit and worker
   termination. Cover preparation, compilation, execution and cleanup. Persist
   the input before dispatch, associate each result with its case and replace
   failed workers. Use fresh actor and provider state for each comparison.
   Record whether cancellation, process termination or a Runtime trap ended it.

A hard timeout, worker crash, panic, failed invariant or sanitizer report fails
the run and retains evidence. Distinguish infrastructure failures from semantic
mismatches. A 100 ms cancellation on one backend and a return at 80 ms on
another leave equivalence inconclusive. Replay with ample resources to
investigate. Quota tests separately check allowed resource errors and completed
effects because [actual storage can differ](../spec/runtime.md#collection-pressure-and-failure).

### GC stress and diagnostic coverage (CV02)

Runtime owns an opt-in hook behind the `gc-stress` feature. Count
eligible opportunities in the existing collection path after all live edges
are published. Preserve allocation reservations, mutation commits, root
publication, borrow rules, cancellation points and finalization order. A pending
stress request waits for a legal collection opportunity.

For example, a native edit can displace the sole traced edge to an object.
Exercise collection once the displaced value is protected and the existing
path permits it. Forcing collection inside an unpublished intermediate state
would test a different contract.

| Mode | Evidence |
| --- | --- |
| Every eligible opportunity or every Nth opportunity | Eligible, requested, deferred and completed collection counts. Exercise small cases at N = 1. |
| Seeded schedule | Seed, schedule version and realized decisions per run. Replay the same route and flag schedule drift. Backend allocation counts may differ. |
| Low heap pressure | Admission, collection, allocation failure, retained effects and post-failure cleanup at the owner. |
| Reentry and park/resume | At legal opportunities on either side of a transition, verify outer roots, parked stacks, JIT root windows and loan cleanup. |

Check published handles, generations, live pages and occupancy accounting at
the relevant pre- and post-collection boundaries. Check finalization once and
cleanup after traps and cancellation. Pair a normal run with a stress run under
adequate resources. A required stress control must actually collect.

[ASan](https://clang.llvm.org/docs/AddressSanitizer.html) and
[UBSan](https://clang.llvm.org/docs/UndefinedBehaviorSanitizer.html) depend on
instrumentation. Record the toolchain, flags, target and instrumented components.
Use ASan for supported Linux fuzz builds and claim UBSan only for components
built and verified with it. Record uninstrumented code explicitly. Running a
Cranelift body in an instrumented process alone proves no instrumentation of
that body. Retain native differential checks, GC invariants and Miri as separate
evidence.

### Typed generation and differential execution (CV03)

Use `arbitrary::Unstructured` to drive a versioned `kagari-smith` generator in
`fuzz/`. Phase A covers checked scalars, branches, bounded loops and recursion,
structs, enums, `Option`, `Result`, propagation, arrays and buffers. Use a
deterministic in-memory trace provider where required. Keep valid-by-construction
cases separate from deliberate frontend errors. Unexpected rejection of a
valid control fails generation or compilation and must be investigated.

Start with `i32`, `i64`, `u64`, `f64`, `bool` and `char`. Include checked
overflow, payload enums, early exits through `?` and ordered events such as
`log_i64(tag, value)`. Keep source generation independent of the valid-biased
Compact builder so a shared lowering bug cannot define both expected results.

Phase B extends the model to generics, traits, dispatch, capturing closures,
iterators and compatible revision pairs. It remains deferred until the Phase A
comparison and replay contracts hold. Record unsupported axes explicitly.

| Comparison | Required evidence |
| --- | --- |
| VM, default Cranelift JIT and optimization-disabled JIT | Same checked program and inputs, independently initialized state, confirmed effective optimization mode and actual target-body execution. A missing no-opt mode remains an open requirement. |
| Source and stripped Compact artifact | Same exported operation and provider bindings. Run the source-free consumer without frontend dependencies. Preserve separate packaging and linking errors. |
| Normal and stressed GC | Same language-visible result and effects, plus realized stress and cleanup evidence. |
| Cold and edited semantic databases, then live reload (Phase B) | Compare diagnostics and checked facts at the same final revision. Separately test [call selection](../spec/module-activation.md#live-installations-and-call-selection) across VM and JIT. Ordinary calls select the current body. Captured closures, Futures and admitted work retain selected bodies and type environments. |

Compare typed returns or specified trap kinds, ordered trace events, committed
mutations and cleanup. Preserve left-to-right once-only evaluation and trap
order. Compare shared values by observable aliasing and contents. Normalize
run-local IDs. Use bit equality where specified and the permitted result set
for floating-point operations with multiple legal representations.

For each axis report the requested and actual backend, compiled and executed
bodies, relevant entry deltas and fallback reasons. A nonzero aggregate JIT
count from an unrelated helper cannot establish execution of the target.
Preserve [legal pre-entry fallback](../spec/execution.md) and prohibit replay of
partly executed work. Keep direct expected values or independent controls
where both backends share lowering.

- **Pass** requires the requested paths and all applicable assertions.
- **Fail** records a contract violation or failed control with its stage.
- **Inconclusive** records missing path evidence, unsupported comparisons and
  nondeterministic interruptions with reasons. Exclude these from successful
  comparisons. Missing required coverage fails the campaign.

### Metamorphic JIT checks (CV04)

Start with curated hot kernels and extend to generated programs. Each rewrite
declares preconditions and the expected work that the rewrite itself adds.

| Rewrite family | Preconditions and controls |
| --- | --- |
| Unused declarations | Preserve name resolution, trait candidates, initialization order and externally visible identities. |
| Cold branch | Use a deterministic, side-effect-free false input. Confirm that the cold path stays untaken. |
| Temporaries, helpers and equivalent control flow | Preserve evaluation order, lifetimes, iteration semantics, overflow and `continue` behavior. Exclude depth-sensitive and cancellation-sensitive cases when adding calls. |
| Parameter, helper or local-count sweep | Vary one dimension, preserve the useful workload and stay within the same declared ABI and supported input domain. |

For a program `P` and transformed program `P'`, first check the preconditions
and compare both VM outcomes. A difference here invalidates the proposed
equivalence and requires triage. Next compare each JIT result with its own VM
reference. Only semantically valid pairs enter performance analysis. A drop
from confirmed native execution to fallback is a separate path regression
candidate even when both results agree.

Define the counter contract before setting thresholds. The existing
[`jit_entries()`](../../crates/kagari-runtime/src/api/runtime.rs) counts Runtime
transfers including faulted entries. With `jit-entry-counts` it also counts
private machine calls. It excludes expanded calls and AOT. Never compare
different counter modes or infer a boundary count from the combined value.

| Observation | Owner and scope |
| --- | --- |
| Runtime-to-JIT entries, private machine calls, Runtime helper calls and VM fallback | Runtime and codegen identify the transfer kind and relevant body. Separate planned eligibility from observed execution. |
| Allocated objects, charged bytes and collections | Heap reports deltas for the measured invocation. Keep retained bytes distinct from cumulative allocation. |
| Compiled bodies and fallback reasons | Backend preparation records the selected projection and configuration separately from invocation work. |

Reuse measurements that already have the required meaning. Mark unavailable
metrics as missing. Add diagnostic counters only for concrete gaps and check
the effect of instrumentation against ordinary execution. Fix the input,
warm-up, tier, feature set and observation interval. Compare deltas after setup
on fresh equivalent state. Check repeated runs for stability.

A per-kernel tolerance flags candidates. Confirm the same mechanism across
multiple workload sizes before classifying a complexity change. For example,
at 100, 1,000 and 10,000 iterations, allocation counts of 1, 1, 1 versus
100, 1,000, 10,000 suggest a new allocation per iteration (illustrative).
Retain the paired traces and first divergent metric. A noisy timing sample
alone cannot fail a semantic gate.

#### Before 04 · deterministic work and structural boundaries

**CV04-A · measurement.** The [curated matrix](../../fuzz/src/jit_cliff.rs)
and [coverage-guided expressions](../../fuzz/src/metamorphic.rs) share
[one sampler](../../fuzz/src/metamorphic/work.rs). Bind once and call twice
on one fresh actor. Repeat the sequence on another actor. Compare first
against first and warm against warm. Each call must agree with its VM
reference, enter JIT and avoid interpreted execution. Preparation stays
outside the observation. Count Runtime and private entries, helper sites,
general Native calls, Native leaf transfers, allocations, allocated bytes,
collections and copied bytes. Do not infer instruction counts or latency
from these counters.

For the six fixed-setup workloads the base and each variant must have
constant work across loop lengths, separately by phase. This catches a
shared regression and a jump at the last size. The expression fuzzer keeps
its own per-rewrite allowance, including a single call outside the loop.
Use the [comparison commands](../../fuzz/README.md#comparing-deterministic-jit-work-across-commits)
to check constant overhead and regressions shared by both versions of a
kernel. Compare the fixed grid including all seed-zero controls. Never
silently update a reference after a failure.

**CV04-B · generated rewrites.** A seed varies the arithmetic tree and
operands on both sides. The nine changes include a helper with one to
four diagnostic parameters, a mixture of String and scalar arguments,
and two orders of nested tests. For the latter, a checked addition of
the zero lower bound forces the optimizer to preserve fault order.
A deliberately changed result must fail VM comparison. An unoptimized
native helper gives a real negative control for private call growth.
The [CI sample](../../fuzz/src/tests.rs) keeps the original shapes and
seed 13. Replay any failing seed with `verify cliff 1 1 SEED`.

On the original optimizer, seeds 13–15 in the mixed array/Buffer loop
needed 17, 65 and 257 Runtime entries on first use. With enough arithmetic
between the definition and the comparison, the bounded edge state lost
the constant bounds. The [range solver](../../crates/kagari-codegen/src/compact/guards.rs)
now keeps literal producers alongside comparison definitions in the
same graph revision. [Scalar inputs](../../crates/kagari-codegen/src/compact/guards/transfer.rs)
read the defining literal even when a path constraint has been dropped.
Join arguments still use the edge state. The oldest dynamic constraint
in the [eviction control](../../crates/kagari-codegen/src/compact/guards/tests.rs)
must still require a check. No analysis capacity was increased.

**CV04-C · boundary scan.** [Scan](../../fuzz/src/jit_cliff/scan.rs) one
source dimension at a time. The independent result for each workload is
the sum of the integers from zero through N minus one. Check VM results
before interpreting JIT work. Use powers of two through 32 scalar or
reference parameters, 16 helper levels, 64 checked additions, 32 conditional
exits, 64 unused siblings and zero through 32 deferred additions. These
are sampling choices. Refine every changed interval to adjacent widths,
including nonmonotonic changes inside it. Equal endpoints may hide an
interior change. Report the first differing metric and both series.
Only the fixed endpoints enter cross-revision comparisons.

Two boundaries remain visible. At helper depth four the private-entry
counts are zero. At five they are 16, 64 and 256, consistent with the
[current inline depth](../../crates/kagari-codegen/src/compact/graph.rs).
A diagnostic-only reference with a total return needs one Runtime entry.
Adding a checked operation after the dynamic guard gives 17, 65 and 257
entries on the **first** call and one on the second. The latter requires
[admission before deferred work](../spec/jit.md#runtime-abi-and-safepoints).
Keep both cases visible. Review their costs in 28 before modifying depth
or physical storage policy. Neither finding establishes a latency ratio.

**Local evidence.** Windows x64 MSVC, i9-12900K, rustc 1.100.1, release
`verification`, warmed dependencies, default Cargo parallelism, 16 matrix
workers and a serial scan. The 16-seed run passed 864 pairs, 11,744 JIT
invocations, 32 inline witnesses and 192 taken checks. A scan sampled 54
widths including refinement. Two local profiles matched on 104 programs
and 1,872 three-size series. A disposable reference with two lowered
series correctly reported both increases and returned failure. This
exercises the comparator locally without claiming historical data on
another revision. Seven focused verification tests, four generated replay
controls, 11 solver tests and nine Compact JIT controls passed. Structure,
format, workspace and verification-feature Clippy passed. Full workspace
tests and platform matrices remain in CI.

#### Later CV04 work

| Step | Owner and acceptance |
| --- | --- |
| CV04-D | [Step 28](native-workloads.md#w4-separate-cancellation-from-collection-and-dispatch) attributes the controlled direct call in diagnostic builds. Other cases report outer call and helper evidence at the first changed sample. Nested causes and missing proof attribution remain open. |
| CV04-E | Use the existing [reduction path](#finding-bundle-and-reduction) to minimize a real equivalent pair. Independently replay each source and preserve the failing phase, metric, route and three sizes. |
| CV04-F | On a fixed machine compare paired revisions on real demos and matched standard library workloads. Separate build, first call and steady-state timings. Record machine, flags, variance and retained memory. |
| CV04-G | Extend to reload, AOT and compiler costs with separate route contracts. Compare retained and current calls before and after adoption. Keep compilation, runtime and deployment memory separate. |

### Frontend, formatter and owner properties (CV05)

Keep the existing syntax oracle for bounded UTF-8 input, both parse modes,
recovery limits, lossless traversal, spans and destruction. Record skipped
oversized or invalid UTF-8 input. For `frontend`, separate valid source,
controlled syntax/type mutations and raw text. Track the furthest reached stage
from syntax through HIR, sema, MIR and Compact. Check intended diagnostics for
negative controls and preserve compiler panic and resource failure evidence.

Exercise [whole-file and range formatting](../../crates/kagari-format/src/lib.rs)
with representative widths, indentation, LF/CRLF, Unicode and comments.
Reparse successful outputs, check grammar, literal and comment preservation
and test idempotence at fixed options. For range edits validate byte boundaries,
apply the returned edit to the original revision, preserve untouched bytes
and remap the selection before repeating. Distinguish no edit, invalid range,
syntax diagnostics and cancellation. Only assert recovery behavior after the
[formatting contract](../spec/toolchain-tools.md#formatting-guarantees-and-writeback) specifies it.
Treat width trends as observations unless a specific layout rule requires them.

Keep `proptest` at the semantic owner. Set `PROPTEST_CASES` to 32 for selected
local properties, 256 for integration and 2,000 nightly. Record effective
counts, rejects and replay seeds. Budget expensive cases separately.

- Runtime/types compare checked, wrapping and saturating arithmetic, shifts,
  division and remainder with independent reference results and trap rules.
- Source compares edit sequences with direct text mutation. Check valid UTF-16
  positions, surrogate interiors, CRLF and revision handling against the
  documented legal positions and rejection behavior.
- Format tests bounded layout and comment properties independently of the
  production preservation check.
- Bytecode checks roundtrips over the representable domain with specified
  canonicalization. Retain independent wire examples and malformed controls
  so a matching encoder and decoder defect remains detectable.

## 4. Replay and findings from CV02 onward

### Ownership and stable replay

Extend the existing [fuzz package](../../fuzz/Cargo.toml) with ordinary modules
under `fuzz/src/`. Keep wire checks in `compact.rs`, independent construction
in `compact_smith.rs` and typed source generation in `smith.rs`. Give
`differential.rs`, `metamorphic.rs`, `formatter.rs` and `frontend.rs` their
own comparison rules. Keep thin libFuzzer entrypoints under
`fuzz/fuzz_targets/` and minimized reusable inputs under `fuzz/seeds/<target>/`.
Keep runtime hooks at their owners. Do not link libFuzzer, a second backend
or a frontend into unrelated production builds. Preserve the independent
source-free route when adding features.

| Stable replay group | Tier 0 | Tier 1 and above |
| --- | --- | --- |
| Syntax | Existing `cargo test --locked -p kagari-syntax-fuzz --lib` for syntax regressions | Run the corpus and boundary tests explicitly even if default members change. |
| Compact admission | Select the existing `compact_seed` example with `--features frontend` and relevant owner tests. | Use `compact_exec` with `--no-default-features --features exec` for independent replay. Keep generation separate from consumption. |
| Formatter and frontend | Select the affected owner's fixtures or `formatter` / `frontend` features. | Replay each enabled corpus and assert expected stage reach. |
| VM, JIT, differential and stress | Select the relevant explicit execution features and supported platform. | Run known controls with actual backend and GC evidence. Check cancellation-on and default-off in separate builds. |
| Performance | Replay a directly affected kernel when useful. | Gate on calibrated deterministic controls. Reserve broad sweeps for nightly and soak. |

Only coverage-guided binaries require `fuzzing` and libFuzzer. In the
[fuzz manifest](../../fuzz/Cargo.toml), `compact` alone stops at admission.
`exec` enables SDK JIT and cancellation plus Runtime `gc-stress` and
`jit-dump`; these are not four independent fuzz-package switches. Use
`compact_exec --controls DIR` with `exec` alone and defaults disabled to
check the source-free route. `verify controls` needs `verification`, which
also enables generation and the frontend. Neither proves default-off
cancellation behavior; select a separate SDK or Runtime build for that.

Check the dependency graph, positive stage markers and nonempty seed
inventory for each selected group. Use the [replay commands](../../fuzz/README.md)
with the matching platform and seed format. Full matrices remain CI-only.

### Finding bundle and reduction

CV02 establishes one replay format shared by later campaigns. An ignored
local directory under `target/` or a persistent findings volume contains:

- The original bytes, generator recipe, materialized input, optional paired
  revisions and the minimized witness. Preserve exact bytes and a content ID.
- A versioned manifest with failing commit, toolchain, image digest when used,
  platform, profile, feature set, generator revision, random seed, invocation
  arguments, provider configuration, backend settings, GC schedule and limits.
- Observations including stage, expected and actual results, ordered trace,
  relevant metrics, worker exit status, diagnostics and a one-line replay
  command relative to the bundle. Record any missing environment dependency.

Capture the original before reduction. Reproduce against the same revision
and route in fresh state. Classify unstable findings separately with hit and
attempt counts. Use bounded `cargo fuzz tmin` for suitable byte inputs and
structured reduction for programs and pairs. Revalidate each candidate
against the same failure class, intended stage, relevant backend, triggering
contract and first meaningful divergence. Recheck equivalence and the scale
trend for performance witnesses. If a JIT mismatch shrinks into a parser
panic, reject that reduction and retain the original mismatch. On timeout,
keep the smallest confirmed witness and the original.

Group reproducible findings by a versioned fingerprint of target, stage,
contract, observed route and normalized failure evidence. Use stable frame
names for panics, the first mismatching operation or trace position and
difference category for semantic failures, and the affected kernel, rewrite,
metric and scaling signature for performance. Exclude transient addresses,
timestamps and commit SHAs from the grouping key. Keep affected revisions,
distinct witnesses and hit counts. Compare supporting evidence before merging
collisions. Two unrelated integer mismatches must remain distinguishable.

After a fix, first strengthen an existing owner test where possible. Otherwise
promote a minimized seed or fixture for a distinct contract or execution path.
Preserve independent expected results, behavioral assertions and necessary
native, source-free or GC coverage. A finding does not automatically justify
a permanent test or a fixed replay-time promise.

### Campaign health

From CV02, each target declares required positive and negative controls and
the evidence needed for success. Report absolute counts alongside ratios.

| Evidence | Decision |
| --- | --- |
| Selected, executed, rejected and skipped inputs by reason, valid-generation rate, stage reach and verifier admissions | Fail a missing or empty required group. Separate expected rejection from failure to reach a control. |
| Eligible versus actual target-body executions, fallback reasons, comparable pairs and realized collections | Fail a required native or stress control that never enters its target. Report untested routes explicitly. |
| Throughput, timeout and worker failure counts, unique findings, repeatability and reduction status | Separate test regressions, infrastructure errors and unstable findings. Preserve the last successful evidence. |
| Last completed rotation per target and revision, age of queued work, disk use, corpus growth and dropped slices | Mark stale or incomplete rotations visibly. A live service alone supplies no coverage evidence. |

Use rates to diagnose changes, with explicit denominators. A zero denominator
means no evidence. Keep required control failures separate from exploratory
findings and declare any sampled-out combinations.

## 5. Nightly and continuous operation (CV06)

Keep the existing loopback boundary. LAN exposure and a dedicated host are
separate deployment decisions. Issue filing and continuous soak are opt-in.

- **Scheduling.** [Nightly verification](../../.gitea/workflows/nightly.yml)
  invokes a bounded rotation on `kagari-verify`. Push jobs use `kagari-linux`
  so they can run concurrently. [The supervisor](../../scripts/soak.py) shares
  target definitions with the [continuous service](../../docker/compose.soak.yml)
  and locks the data directory against overlapping rotations. Pause or
  throttle the service under contention. GitHub platform jobs run independently.
- **Revision selection.** Resolve a trusted ref to an immutable commit at a
  rotation boundary. Build and check the pinned `docker/Dockerfile.verify`
  environment, then run controls before switching. Keep the active revision
  fixed through execution and reduction. If preparation fails, record the
  failed revision and label any continuing work with its actual prior SHA.
- **Storage and recovery.** Use distinct writable workspaces and
  `/soak-data/corpus/<target>/` partitions by input format and generator version.
  Coordinate writers or merge snapshots between rotations. Preserve immutable
  seeds, periodically minimize redundant corpus entries and set disk quotas,
  retention and a free-space floor. Protect unresolved findings before eviction.
  Checkpoint completed slices, rotate the starting target after interruption
  and surface missed work. Bound worker CPU, memory, elapsed time and reduction
  effort independently of the developer's build.
- **Reporting.** Workers receive no issue-writing credentials. A separate
  opt-in reporter consumes reviewed, sanitized bundle summaries with a
  repository-scoped issue credential. Keep raw data in protected storage.
  Include the fingerprint, revision, route, minimal safe example, replay
  instructions and evidence. Link to an accessible artifact or provide the
  necessary reproducer directly. A machine-local path alone is insufficient.
- **Delivery.** Serialize reporting per fingerprint. Persist pending reports,
  issue IDs and hit counts. Reconcile uncertain API responses with the issue
  tracker before retrying. Match exact fingerprints and supporting evidence,
  including closed issues. Record a confirmed recurrence after a fix separately
  and link the previous issue. Rate-limit retries and allow verification to
  continue during tracker outages. Test delivery only against an explicitly
  authorized test repository.

## 6. Phase acceptance

The 2026-12-19 review found the following evidence and gaps. The controlled
JIT fault was injected in a disposable checkout and removed after verification.
The checks below distinguish regression coverage, smoke runs and exploration.

| Phase | Verified evidence | Outstanding acceptance |
| --- | --- | --- |
| **CV01** | Warm fixture discovery retained for syntax, sema and format. Windows workspace Clippy passed. Linux Miri passed 73 tests across 13 filters with `nightly-2026-10-22` and strict provenance. | Record the Linux and Windows comparisons in section 2 for the narrower `default-members`. Compare root builds, focused Runtime tests and workspace Clippy with matched edits and caches. Retain dev `opt-level = 1`. |
| **CV02** | Compact controls exercised the entryless library, invalid return, VM and JIT callable, and loop. Earlier GC samples do not establish current missing-root coverage. The 60 s Linux ASan smoke ran 150,548 units plus 9 worker samples. | Assert cancellation independently on both backends for the known loop. Report stage counts and verify replay of an injected root failure through the finding pipeline. |
| **CV03** | Phase A controls observed both JIT modes, fallback rejection, stripped consumption and GC stress. A controlled wrong result shrank from 12 to 5 bytes and replayed independently. The 300 s differential run executed 216 units without a reported divergence. | Record valid generation, comparable runs per route, fallback reasons and stress collections. Keep inconclusive cases separate. Phase B remains deferred. |
| **CV04** | [A–C](#metamorphic-jit-checks-cv04) cover independent phase replay, fixed and generated kernels, an invalid rewrite, native inlining loss and boundary discovery. | [D–G](#later-cv04-work) retain attribution, reduction and independent replay, application timings and cross-engine work. |
| **CV05** | Formatter and frontend ran under Linux ASan. Five properties across four crates passed with the nightly setting of 2,000 cases per property. | Record effective case counts, rejects and replay seeds. Minimize a failing CV05 example and independently reproduce the same contract failure. |
| **CV06** | Local Docker and Gitea exercised a six-target rotation, concurrent pushes, pause and storage limits, interrupt recovery, revision changes, missing-marker rejection, offline reporting, lost responses and issue deduplication. | Distinguish seed replay from exploration, preserve the first observation time across recovery and add the missing Linux CI regressions below. |

### Reproductions and acceptance criteria

- **CV02 loop cancellation.** `verify controls` observed
  `KG_RUNTIME_CANCELLED` on both engines. [The loop control](../../fuzz/src/compact_smith.rs)
  checks only the returned VM outcome. [The comparison](../../fuzz/src/execution.rs)
  skips interrupted runs, so a JIT return could pass. Require actual JIT entry
  and cancellation on that route as well as VM cancellation for this known
  loop. Keep arbitrary time-based interruptions inconclusive.
- **CV02, CV03 and CV06 coverage.** With `--seconds 6` on local Gitea,
  `differential` reported 20 runs at both `INITED` and `DONE`.
  `metamorphic_jit` reported 6 at both points. These slices exercised seeds
  only. An empty input also reaches both JIT routes for `differential` and
  Compact for `frontend`. [The supervisor](../../scripts/soak.py) checks a positive
  marker and total units. Record initialization and subsequent executions
  separately alongside the stage and backend counts from section 4. Label
  seed-only runs as smoke coverage and require post-initialization executions
  for exploration. A mutation can exercise a contract without adding a corpus entry.
- **CV06 issue recurrence.** A simulated failure at time 1000, issue closure
  at 1050 and resumed archive at 1100 created a spurious recurrence.
  [The archiver](../../scripts/soak_findings.py) assigns `observed` after reduction.
  Persist the first observation with the pending input and preserve it across
  pauses, retries and reduction. Test that the delayed archive associates with
  the closed issue and that a later failure creates one linked recurrence.
- **CV02 and CV06 CI.** Select the [soak regression suite](../../scripts/tests/test_soak_findings.py)
  and each Runtime control below independently on Linux. Require a nonzero
  executed count and the intended assertion for **each** filter. Use the
  same feature set with `--list` first. A batch can succeed with a missing
  filter. These commands describe required checks, not a passing run.

  ```text
  uv run --locked python -m unittest discover -s scripts/tests -p test_soak_findings.py
  cargo test --locked -p kagari-runtime --features gc-stress --lib -- detects_lost_transitive_edge_before_rereading_it
  cargo test --locked -p kagari-runtime --features gc-stress --lib -- detects_lost_write_in_an_unrooted_continuation
  cargo test --locked -p kagari-runtime --features gc-stress --lib -- stress_request_at_exact_drain_fit_still_traces_current_roots
  cargo test --locked -p kagari-runtime --features gc-stress --lib -- native_reentry_rebases_both_live_banks_and_recovers_after_inner_trap
  cargo test --locked -p kagari-runtime --features gc-stress --lib -- async_resume_keeps_script_refs_across_await_and_partial_mutation
  ```

  The two [graph negatives](../../crates/kagari-runtime/src/heap/verify.rs)
  expect distinct panics: loss of a reachable child after a snapshot versus
  a missing old-to-young record before tracing. Neither exercises a root
  absent from the initial occupancy inventory. The old filter for that case
  is gone. Keep a separate injected missing-root check open: require the
  intended `GC stress: missing object or literal` failure before any invalid
  read, then reduction and independent replay through the finding pipeline.
  [Exact drain fit](../../crates/kagari-runtime/src/heap/collection/tests/sweep.rs)
  requires one requested and completed minor and zero live bytes. [Native
  reentry](../../crates/kagari-runtime/src/vm/tests/native/reentry.rs) and
  [async resume](../../crates/kagari-runtime/src/vm/tests/async_execution.rs)
  must show actual collections as well as bank restoration, trap recovery
  or preserved partial mutation. Their ordinary builds omit stress assertions.

### Remaining limits and deferred scope

- **CI scope.** The manual Gitea `rust`, `compact-jit` and `editor-tooling`
  suites remain unverified. On GitHub, complete workspace test runs,
  macOS ARM64 and Windows x64 matrices and remote workflow runs remain
  pending in CI.
- **Phase B differential generation.** Generics, traits, dynamic dispatch,
  capturing closures, iterators and compatible live-reload revision pairs remain
  deferred beyond Phase A.
- **Sanitizer scope.** Linux fuzz campaigns run under AddressSanitizer
  (`nightly-2026-10-22`). Cranelift-emitted machine code lacks ASan instrumentation
  and relies on differential execution, GC invariants and Miri as separate evidence.
  UBSan is not enabled or claimed.
- **Deployment boundary.** The continuous Docker service (`docker/compose.soak.yml`)
  and Gitea issue reporter (`scripts/soak_findings.py --report`) remain explicit
  opt-in local operations with no enabled background auto-filing.
