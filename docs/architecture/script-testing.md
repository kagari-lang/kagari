# From a checked test to an isolated invocation

[Package selection](../spec/packages.md#test-selection) decides which sources
exist in each view. [Syntax and Sema](../spec/syntax.md#test-selection) decide
which declarations are cases. The [CLI](../spec/toolchain-tools.md#script-testing)
and [embedding API](../spec/embedding-api.md#script-test-suites) share the
checked inventory, not a generated runner `main` or a list of caller-supplied
private function IDs.

## One inventory, two consumers

```text
capture Test(root) + Normal(dependencies)
  → fresh analysis → checked inventory ──→ list or report skipped cases
                       ↓ matched root
           adapters → verified image → linked program + typed bindings
                                          ↓ one borrowed case
                               new actor → call → report → release
```

The [CLI](../../crates/kagari-cli/src/testing.rs) passes acquired inputs and
matching parses to [source tooling](../../crates/kagari/src/engine/source/testing.rs).
It does not reopen the manifest per root. Enumeration stops after checking;
preparation borrows the same result. On a link error the inventory remains
available to report `not_run`. On success the runner drops checking state
before invocation. The suite retains linked code, bindings and reporting
sites, not an analysis session or a replay baseline.

Suppose `combat::tests` is private and contains a marked unit function and
an unmarked helper with the same signature. A public entry taking a program
and arbitrary function IDs could invoke the helper without the marker.
Instead, [compiler lowering](../../crates/kagari-compiler/src/source/lower/test_entries.rs)
uses only the inventory of this compilation. After resolution it matches
original declarations once, before generated bodies can enter discovery.
Each adapter is an ordinary unit function in the defining module, directly
calling the selected instance. Its fresh suite export avoids declarations
**and aliases**. The source function and its module keep their visibility.
The generated declaration retains the authored origin.

MIR checks, Compact verification, provider linking and `bind::<(), ()>`
apply to the whole root before any selected call. The extra call still
counts toward runtime limits. Test a nested private case, a colliding user
name and a public alias by observing which function ran, not by comparing
adapter names. Keep independent forged-export controls and check the target
after optimization. No test-only executable privilege is required.

Each invocation gets new statics, heap, scheduler and roots. Repeat a case
that increments a static from zero, trap between calls and check it still
observes one. Contrast a shared Rust callback that records both invocations:
actor cleanup does not roll back external effects. The host must arrange
fixture setup and teardown, including after cancellation or failure. Changing
the provider installation requires a new suite.

## ST06 execution measurements

**Decision: keep case execution serial.** `-j` bounds compilation only.
This historical SDK experiment (recorded at repository baseline `5404d15d1`)
measured a possible scheduler, not the current CLI or a release build.

Windows 11 build 26300, i9-12900K (16 cores, 24 logical), 64 GiB, x86_64
MSVC, rustc 1.101.0 (`4fe83d837`), LLVM 23.1.8. A temporary Rust driver used
the workspace dev libraries, optimization level 1, MiMalloc and CLI-default
source, Std and JIT features. Execution was interpreted with overflow checks,
no disk compilation cache and a warm OS file cache.

Generate a library with 64 numbered private tests per workload. Time
`Engine::compile_tests` once per process and workload with one compile worker,
excluding engine setup. Reuse that suite. Compare direct serial iteration
with N scoped workers and at most 2N submitted but unpublished cases. Publish
consecutive results in inventory order. Include startup, fresh actors,
synchronous capture, result checks and joining; exclude CLI rendering and
stream writes. Warm each worker count once, rotate the starting count over
nine rounds in each of three processes. Median wall milliseconds (three
preparations and 27 executions per configuration):

| 64 cases | Compile + link | Serial | 2 workers | 4 workers | 8 workers | 24 workers |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `assert(true)` | 87.96 | 0.057 | 0.217 | 0.248 | 0.405 | 0.949 |
| Sum once | 89.33 | 12.290 | 5.548 | 3.542 | 2.402 | 2.106 |
| Sum ten times | 97.39 | 122.974 | 52.288 | 28.107 | 17.192 | 10.717 |

Each sum checks 199,990,000 from an `i32` loop over 0 through 19,999.
Each compute case also increments a mutable static and checks it is one.
Four workers sped up **only the heavy execution phase** by 4.38×. They
saved 8.75 ms beside 89.33 ms of preparation on the single loop and made
short assertions slower. Neither result predicts end-to-end CLI speed.

### Order, capture and cancellation

Delay case zero in a Host callback for 80 ms. Each case prints a four-digit
ordinal, 22,000 copies of `界` and a final `x`, then fails. Check per-case
UTF-8 prefixes within 64 KiB and publication order despite out-of-order
completion. One process, one warmup and five rotating rounds gave:

| Workers | 1 | 2 | 4 | 8 | 24 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Median execution (ms) | 86.785 | 84.939 | 84.971 | 84.766 | 85.147 |
| Peak completed output awaiting publication (KiB) | 64 | 256 | 512 | 1,024 | 3,072 |

This excludes active buffers, channels, stacks and allocator overhead. More
workers retained more output for almost the whole run without removing the
slow first case. With logging and execution cancellation enabled a second
ordinal through the log sink also stayed with its case. Separately, hold all
workers at their first callback until cancellation: of 32 cases, one worker
yielded one cancelled and 31 skipped; four yielded four cancelled and 28
skipped. Do not count unstarted cases as failed or attempted.

### Reopening gate

As in [Rust 1.85 libtest](https://github.com/rust-lang/rust/blob/1.85.0/library/test/src/lib.rs#L356-L422),
compare serial execution with bounded concurrent work. Kagari additionally
needs ordered publication and a shared installation. The probe checked
`Send + Sync` for `TestSuite` and `TestCase`, not just `Engine` and `Program`.
That does not establish output ownership. Its thread-local sink covered
synchronous callbacks only; the [CLI capture](../../crates/kagari-cli/src/testing/capture.rs)
has a single slot per installation.

Reopen only for a representative CPU-bound project showing material benefit
in the **actual command including reporting**. Keep analysis on the coordinator;
prove shareability without unsafe assertions, per-case recompilation, global
output redirection or an execution lock. Compare one versus N workers for
identity, order, fresh state, cancellation, retained bytes and elapsed time.
Bound the unpublished window behind a slow first result. Prove invocation
ownership for both sinks across callback threads and cleanup on worker and
writer failure. Keep execution serial if any gate fails. See the
[toolchain roadmap](../implementation-roadmap.md#toolchain-distribution-and-modes).
