# Source-owned script tests and `kg test`

**ST01–ST05 implemented. [ST06 measured and deferred](#st06-execution-measurements).**
The [roadmap](implementation-roadmap.md#toolchain-distribution-and-modes)
owns scheduling. ST01–ST04 deliver the first serial runner. ST05 covers
dual-mode tooling. ST06 is conditional parallel execution. None requires
the GC, observability, debugger or REPL projects.

## User contract

Put a test beside the implementation, including in a private module.
A library needs no `main`, public test API, new manifest section or Rust
launcher. Example for a package named `combat` using the standard prelude:

```text
fn damage(attack: i32, defense: i32) -> i32 {
    attack - defense
}

#[cfg(test)]
mod tests {
    #[test]
    fn damage_reduces_defense() {
        assert_eq(super::damage(10, 3), 7);
    }
}
```

```sh
kg test
kg test damage_reduces_defense
kg test -p combat --list
kg test --workspace --message-format=json
```

The example lists as `combat::tests::damage_reduces_defense`. A direct
module-level `#[test]` needs no surrounding `#[cfg(test)]`. Use the latter
for test-only imports, helpers, implementations or entire modules.

## Review decisions

| Question | Decision and evidence |
| --- | --- |
| Where does selection happen? | [Package discovery](../crates/kagari-package/src/modules.rs) opens external modules before HIR. Use one structural interpretation before either discovery or registration. [Sema](../crates/kagari-sema/src/language/attributes.rs) owns language diagnostics and checked declarations. |
| Does testing need new assertions? | [Core](../library/core/core/panic.kgr) already implements assertions and the [failure contract](spec/failure-semantics.md#explicit-script-failures) distinguishes their causes. Reuse both. |
| Should a runner supply private function IDs? | That would let any caller designate an unrelated private unit function. Compile one ordinary adapter per checked test inside a closed suite. Keep normal public binding and executable verification intact. |
| Does each case need another build? | A linked image can create many [independent actors](spec/embedding-api.md#threading-and-isolates). Compile, verify and link once per executable root. Create a new actor on every invocation. |
| Can test mode use existing disk deliveries? | The [package cache](spec/embedding-api.md#package-compilation-cache) serves ordinary programs and reload. A suite has no deployment or replay consumer. Keep it in memory with its own analysis inputs. |

[Rust 1.85's test harness](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_builtin_macros/src/test_harness.rs)
collects marked declarations and generates a runner entry during compilation.
[Cargo's filtering model](https://doc.rust-lang.org/cargo/commands/cargo-test.html)
separates target selection from case selection. Kagari uses the same division
of responsibility. A host can invoke one case at a time with its own fixtures,
so the compiler leaves scheduling to the caller. No generated runner `main`.

## Test declarations

- Accept the outer marker `#[test]` once on a module-level Script function
  with a body. Require zero parameters, no receiver or generic parameters,
  synchronous execution and a checked unit result. Apply normal visibility.
  An author may write `pub`. Re-exports never create additional cases.
- Reject a test on the package root's `main`. [Entry selection](../crates/kagari-sema/src/program/exports.rs)
  already recognizes that name independently. A regular `main` may exist
  and is never automatically invoked. Reject methods, local functions,
  trait members, Native declarations, async, parameterized and non-unit cases.
- Accept only the outer `#[cfg(test)]` condition on module-level items.
  One condition and one marker on the same function are legal and redundant.
  Reject duplicates of either, arguments to `test`, unknown predicates,
  additional arguments, missing delimiters and unsupported targets.
  No general condition language, inner attributes or macros.
- Parse the full text of every opened file. Report syntax errors and
  malformed selection controls in both modes, including in excluded inline
  syntax. Validate control placement structurally before excluding the item.
  Defer signature and body checks, name resolution and other semantic
  attributes to active items. Invalid controls cannot enable child reads
  through parser recovery. Inactive external files have no diagnostics
  because the compiler never reads them.
- Filter only after checking the entire selected variant. A malformed case
  cannot be hidden by `--list` or a different case filter.

## Compilation modes and source acquisition

Use a per-package analysis mode, `Normal` or `Test`. Keep the existing
single-file versus module-tree source choice independent.

| Request | Each selected root | Dependencies |
| --- | --- | --- |
| Default check, lint, build, run, watch, SDK package compilation and reload | Normal | Normal |
| `kg test`, `kg test --list`, SDK suite | Test | Normal |
| `kg check --tests` and `kg lint --tests` (ST05) | Normal and Test separately | Normal in each |

`Normal` removes marked functions and conditioned items before they
contribute names, imports, impls, constants, statics, types or code.
`Test` includes the ordinary items and tests with normal visibility.
A passing test run alone does not prove that production code builds.
For instance, a production body might reference a helper visible only in
Test. Check Normal independently in CI. ST05 checks both variants without
executing cases. Each diagnostic retains its root and mode.

### Input ownership and reuse

1. Interpret controls once per item through a narrow operation on typed
   syntax in `kagari-syntax`. Inspect complete argument lists, separators and
   recovery nodes. Do not match source strings in multiple loaders. Preserve
   original spans and syntax for formatting. Consume the controls during
   selection so ordinary attribute validation, including alias rules, does
   not reject or reinterpret them.
2. Preserve the condition on an unfiltered module declaration and in
   outline equality. Filter before queuing any serial or parallel reads,
   including nested externally declared children. The [formatter](../crates/kagari-cli/src/formatting/project.rs)
   walks authored modules of the selected members, including test modules,
   without acquiring dependencies or publishing a lock. A missing authored
   file can therefore fail project formatting even when Normal succeeds.
3. For `A → B` with both members selected, build `Test(A) + Normal(B)`
   and separately `Test(B)`. In [multi-root capture](../crates/kagari-package/src/snapshot.rs)
   share discovery by exact package selection **and effective mode**.
   Set the mode from each program's root. Keep package families, dependency
   resolution and lockfile identities unchanged. Do not add dev dependencies.
4. Carry the mode with the captured package and its source scope. Apply
   the same selection before [inline expansion](../crates/kagari-sema/src/db/source_preparation.rs)
   and [HIR registration](../crates/kagari-hir/src/lower/item.rs).
   Preserve it through snapshots, input comparisons and any retained
   lowering or semantic cache keys. A previous module from another mode
   cannot bypass selection. Identical bytes and parser settings can still
   share syntax under existing source-identity rules.
5. Start each test root with fresh analysis state and the request's actual
   providers, limits and diagnostic settings. Bypass persisted queries,
   supplier projection, exact deliveries, cache writes and replay for Test,
   even on a cache-enabled engine. Reject Test captures at ordinary product
   boundaries including [driver preparation and export](../crates/kagari/src/engine/source/driver.rs),
   watch and reload. Keep checked test inputs inside the suite path.
   Ordinary outputs have no test entries or executable test bodies.
   Attached source and private caches can still contain the original
   same-file test text. Selection provides no source redaction.

## Verified test entries

The source check yields one inventory for the selected root. Each case
has its canonical declaration, authored name and source range. Sema alone
decides eligibility. The listing route stops here. The executable route
consumes the same checked result without another discovery or type check.

1. After source names and signatures are frozen, generate one zero-argument
   unit adapter in the defining module for each case. Construct its direct
   call from the checked declaration. Do not inject text, repeat source
   lookup, expose the adapter to Script resolution or change the original
   declaration's visibility. [Existing lowering](../crates/kagari-compiler/src/source/lower/lifecycle.rs)
   already seeds non-generic Script functions. Reuse its instance planner.
2. Give the adapter an ordinary free-function declaration, matching public
   function contract and body in the test image only. Allocate deterministic
   fresh names against actual declarations and root export keys, including
   aliases. A spelling prefix cannot reserve a name. Record the chosen
   root path with the case internally. A direct root function export can
   point to the adapter even in a private module. Keep the module private.
   Never export the original private function or disguise a generated
   closure slot as a free function.
3. Use the existing [MIR export checks](../crates/kagari-mir/src/program.rs),
   [public function contract](../crates/kagari-exec/src/exports.rs), Compact
   emission, independent verification and provider linking. Verify the
   adapter's one-to-one association with the intended case at construction
   and preserve the direct target through remapping. Bind each adapter
   using the ordinary `bind::<(), ()>` on that linked image. A missing or
   mismatched binding fails preparation of the whole root before any case.
4. The suite privately owns the immutable program and typed bindings.
   It exposes no program, raw slot, adapter path, artifact, publisher or
   caller-supplied actor. A case borrows that suite and cannot move to a
   different image. [Named handles](../crates/kagari-runtime/src/code/entry.rs)
   normally follow compatible publications. The suite has no publication
   path. Preserve actual call depth, cancellation, cleanup and any extra
   frame introduced by an adapter. Attribute reports to authored cases.

**First executable checkpoint.** Demonstrate a nested private test, an
unmarked private function of identical signature, a colliding user name
and a public alias. Verify the intended effects, including after optimization.
Keep the [forged export controls](../crates/kagari-compiler/src/tests/package_exports.rs).
A public `link_tests(program, ids)` would lose proof of the source marker
across crates. Do not add it. If existing executable contracts cannot express
the adapter, stop at this checkpoint and revise the owning specification
before changing a record. No KBC, ABI, VM opcode or verifier change is planned.

## SDK and fixture ownership

The `source` API types live in `kagari::engine::source::testing`.
The only additions on the normal engine are the two compilation methods.
Signatures here omit bodies.

```text
impl Engine {
    pub fn compile_tests(&self, path: impl AsRef<Path>) -> Result<TestSuite>
    pub fn compile_tests_with_cancel(
        &self, path: impl AsRef<Path>, cancel: &CancellationToken,
    ) -> Result<TestSuite>
}

impl TestSuite {
    pub fn cases(&self) -> impl ExactSizeIterator<Item = TestCase<'_>> + '_
}

impl TestCase<'_> {
    pub fn name(&self) -> &str
    pub fn source_name(&self) -> &str
    pub fn byte_range(&self) -> Range<usize>
    pub fn run(&self) -> Result<()>
    pub fn run_with_cancel(&self, cancel: &CancellationToken) -> Result<()>
}
```

Use the same directory or manifest selection, approved tree and single
root as `Engine::compile_package`. The CLI uses the same suite preparation
on already selected root inputs. Do not re-open the manifest inside a CLI
root loop. Support check-only enumeration before linking for `--list`
through the source tooling layer. Do not create a second public runner.

```text
let suite = engine.compile_tests("scripts")?;
for case in suite.cases() {
    let outcome = case.run();
    record(case.name(), outcome);
}
```

`name()` is the fully qualified case name. The source name and half-open
UTF-8 byte range identify the authored declaration in the checked input.
Return ordinary SDK errors, including the original execution cause.
The host decides whether to continue, measure or retry.

Compile and link once against the engine's installed providers. Each
`run` creates a fresh actor with the configured limits, heap, statics,
scheduler and roots. Invoke through [the typed call path](../crates/kagari-runtime/src/api/runtime.rs).
Drop the actor and case resources on all paths. Release checking and
lowering scratch after preparation. Retain only linked code, bindings
and data needed for reporting.

Host callbacks may capture shared Rust state. For example, a host can
install a service once, set a fresh world in its own scoped fixture,
run one test, inspect events and clear the fixture even on a trap.
External writes survive. The host owns synchronization and teardown.
Changing the installation requires another suite. Setup failures belong
to the host, which must not record a successful invocation. No plugin
discovery, service container or automatic mock generation.

## CLI and isolation

- Accept `kg test [FILTER]` on projects. Reuse selection, `--manifest-path`,
  `--input-root`, repeated `-p`, `--workspace`, `--locked`, `--offline` and
  `--frozen` with their existing conflicts. No file positional argument,
  stdin, `--host-contract`, watch, artifact output or reuse switches.
  Use the interpreter and normal CLI development arithmetic policy.
  A host-dependent suite runs through the SDK with real bindings.
- Sort roots by member directory, then cases by module segments and
  function name. Match a nonempty, case-sensitive literal substring of
  `package::module::function`. Use one global match count. An unfiltered
  selection with no cases succeeds and reports zero. An explicit filter
  matching nothing across a completely checked selection fails with exit 1,
  including for `--list`. An empty filter is invalid usage.
- Check every selected root before applying its filter. `--list` enumerates
  checked names only, without MIR, linking, actors, initializers or fixtures.
  It does not certify executable preparation. A run skips lowering for a
  root with no matches. Validate and bind the complete inventory of a
  matched root before invoking its first selected case. The filter does
  not mask invalid declarations or checking errors.
- Process independent roots in order and release each suite after use.
  Resolution failures invalidate the request. An incomplete capture or
  failed check or link prevents execution of that root. Continue other
  valid roots. Retain the [complete-capture lock rule](../crates/kagari-cli/src/project.rs)
  for the workspace. A failed case never suppresses subsequent cases.
- `-j N` / `--jobs N` takes a positive integer and caps compilation work
  within each root. Omission uses the existing project compilation budget.
  Case execution stays serial, including with explicit `-j N`.
  Stop scheduling on run cancellation and propagate the request to active
  calls. A host can independently pass a per-call token. Respect
  [opt-in execution cancellation](spec/execution.md#opt-in-execution-cancellation).
  No hard interruption of callbacks, promised loop interruption in default
  builds or guaranteed summary after process termination.

## Assertions and reporting

Use `assert`, `assert_eq`, `assert_ne` and their `_with` forms from the
standard prelude or `core::panic`. The original error kind distinguishes
`AssertionFailed`, `ScriptPanic`, `WrongVariant`, Host errors and cancellation.
A trapping comparison or message callback keeps its actual cause. Never
parse messages or silently add operand formatting. Normal unit return
passes. An observed cancellation is distinct from a failed assertion.

Install case-scoped [text output](../crates/kagari-stdlib/src/io.rs) and
the log sink only when that group is available. Bind once per installation.
Reset and drain capture around each invocation, including failures. Calls
can print indefinitely even with tiny messages. Avoid retaining successful
output across cases. Keep a bounded UTF-8 prefix of combined output per
active case (initial CLI display budget 64 KiB), flag truncation separately
and continue accepting writes. This budget affects reporting only. It
does not constrain script execution, imply a failed log write or capture
arbitrary process stdout. Stream completed results and release buffers.

Reuse [tool output conventions](spec/toolchain-tools.md#output-contracts).
Human and short diagnostics go to stderr. List names and text results go
to stdout. Show captured output for failed or cancelled cases. Quiet mode
suppresses routine status, preserving lists, failures and the summary.
In `--message-format=json` emit newline-delimited records on stdout:

- Use existing diagnostic records for acquisition, checking and preparation.
- Emit `type: test` for each selected checked case with root context, name,
  declaration location and `listed`, `passed`, `failed`, `cancelled` or
  `not_run`. Include elapsed invocation time only for attempted cases.
  Report the actual error kind, code, message, available fault location,
  captured failure output and `output_truncated`. Keep unavailable locations
  null. Synchronous errors do not guarantee a complete backtrace.
- Emit one final `summary` with the usual selected-root counters and
  `exit_code`. Add `cases` counts by status and `filtered_out`. For checked
  inventories, selected cases skipped after preparation failure or run
  cancellation are `not_run`. Do not invent counts for unchecked roots.
  Listing never counts as passing. Count a root with a failed case or
  failed compilation as failed, unfinished acquisition or cancellation
  as incomplete, and other completed roots as succeeded. A global
  no-match error can fail a run even when all roots checked successfully.

Exit 0 requires a complete successful request. Exit 1 covers a case,
compilation, preparation, operational, cancellation or no-match failure.
Exit 2 covers invalid usage or configuration. Follow existing diagnostic
limits, broken-output behavior and argument errors before reporting begins.

## Implementation gates and acceptance

| Phase | Change and owner | Required evidence |
| --- | --- | --- |
| ST01 · Selection | Syntax, package discovery, HIR, Sema, formatter and input identity. Update the language and package specifications first. | In both member orders, A never sees B's test-only public helper and B sees its tests once. Missing or ambiguous excluded external modules receive zero Normal reads. Exercise malformed controls, nested inline syntax, aliases, impls, changed conditions and a previously primed Normal cache. Verify fmt preserves all authored files and failed discovery prevents writeback. |
| ST02 · Checked inventory | Sema and source driver. Validate cases and return deterministic checked metadata. | Reject invalid targets, signatures, duplicate attributes and root test main. Include a re-export once, distinguish same-named tests across modules and check unselected failures. Reject Test input through ordinary build, export, watch and cache routes. |
| ST03 · Executable suite | Compiler and SDK. Prove the adapter checkpoint above, then expose the source-only API. | Run nested private cases with no main, prove a normal main is untouched, reject forged public targets, preserve actual limits and demonstrate one link per root. Repeated runs reset mutable statics. A trap or cancelled case releases roots. Two host fixtures produce independent events under the same installation. Check a source-free consumer separately. |
| ST04 · Serial CLI | CLI selection, reporting, sinks and process tests. Update the tool and embedding specifications. | Exercise successful, failed, empty and cancelled runs, global no-match across roots, a broken sibling package, list with zero execution, a message callback that traps, missing providers, output truncation and parseable JSON with a single final summary. Confirm the failed case does not affect the next case. |
| ST05 · Tooling | Add project-only `check --tests` and `lint --tests`. Keep default tools in Normal and optional lints out of `kg test`. | A production-only reference to a test helper fails Normal. A bad test fails Test. Preserve mode attribution and root counts. Keep formatting independent of compilation. |
| ST06 · Conditional concurrency | Reuse the jobs budget in a separate execution phase only after demonstrating a material benefit and safe output attribution. | Prove the actual suite is shareable. Compare `-j 1` and `-j N` order, isolation, cancellation, peak retained output and elapsed execution. Keep only a bounded window of pending results and preserve order under slow early cases. Retain serial execution if these gates fail. |

The [SDK thread checks](../crates/kagari/tests/sdk.rs) already cover
`Engine` and `Program` as `Send + Sync`. Keep source sessions and checking
state on the coordinator. Share only the immutable executable suite after
checking its actual traits. No unsafe thread assertions, process-global
output redirection, global execution lock or recompilation per case.

Use the closest [test owners](testing.md) and fixed Kagari fixtures.
Compare checked case identities and observable effects independently of
the generator. At implementation checkpoints follow [local verification](../AGENTS.md#verification-and-tooling).
Keep full workspace tests and exhaustive matrices in CI.

## Local progress

- ST01 selects before module reads and declaration registration. Only Normal
  dependencies share discovery between roots. The selection follows the
  source scope through cached lowering and semantic inputs. Ordinary lint
  also skips inactive syntax. Focused checks cover both root orders, excluded
  paths, malformed controls, alias and inline lowering, reusing a primed
  session across mode changes, ordinary SDK rejection and formatter writeback.
- ST02 derives the inventory from checked attribute targets and declaration
  IDs, independently of exported names. The source driver exposes only the
  list, preserving the checked closure privately. The displayed range covers
  the identifier in its physical file. Tests cover visibility, ordering,
  aliases, signature diagnostics and rejection at ordinary product boundaries.
- ST03 binds one generated free function per checked case. The first MIR
  run rejected missing adapter origins. Each adapter now shares its marked
  function's complete declaration extent and fingerprint. Executable checks
  remain unchanged. SDK tests cover collisions, a foreign inventory, a
  private nested case, real host events, limits, location retention on traps,
  cancellation, repeat runs and isolation from ordinary builds and caches.
- ST04 runs cases serially with a shared installation and per-invocation
  output capture. The CLI drops the checked graph before the first run.
  Process tests cover lists, independent failures, global filters, lock
  publication, skipped cases, callback traps, UTF-8 truncation and JSON
  totals. A CLI unit test cancels from a real host callback. A two-member
  workspace probe in both directory orders confirmed that a dependency's
  test-only public helper was visible only to its own suite.
- ST05 adds [project checks for both variants](spec/toolchain-tools.md#checking-both-variants)
  and completion of the two selection controls. The Test view retains the
  installed declarations and analysis limits. It shares signature validation
  with the runner and skips building the sorted inventory. Local checks
  exercise mode-specific errors, recovery linting, lock suppression, reused
  ordinary hints, host contracts, root order and IDE context.

Local validation used focused owner tests, a source-free consumer, forged
export rejection, CLI process tests and the repository checkpoint checks.
The full workspace and exhaustive feature and platform matrices remain in CI.

## ST06 execution measurements

Keep serial execution. Revisit if a representative project spends a
substantial part of `kg test` in independent CPU-bound cases. Measure
the actual command including reporting before committing to a scheduler.
The synthetic heavy suite benefits from parallelism, but four workers save
only 8.75 ms on the single-loop suite alongside 89 ms of preparation.
Short assertions slow down. A slow first case can retain output from
later failures for almost the entire run.

### Method and results

Windows 11 build 26300, i9-12900K (16 cores, 24 logical), 64 GiB,
x86_64 MSVC, rustc 1.101.0 (4fe83d837), LLVM 23.1.8. A temporary Rust
SDK driver used the workspace dev libraries and optimization level 1,
MiMalloc and the CLI's default source, standard library and JIT features.
It ran the interpreter with overflow checks and no disk compilation cache.
The OS file cache was left warm between runs.

Generate one library with 64 numbered private tests per workload. Time
`Engine::compile_tests` with its single compilation worker once per
process and workload, excluding engine setup. Reuse the linked suite.
With one execution worker, iterate `suite.cases()`
directly. With N workers, start N scoped threads, keep at most 2N
submitted but unpublished cases and publish consecutive results in
inventory order. Include thread startup, fresh actors, synchronous capture,
result checks and joining. Exclude CLI rendering and stream writes.
Warm up each worker count once, then rotate the starting count over nine
rounds per process. Values are median wall milliseconds across three
processes (three compilations and 27 executions per configuration).

| 64 cases | Compile and link | Serial | 2 workers | 4 workers | 8 workers | 24 workers |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `assert(true)` | 87.96 | 0.057 | 0.217 | 0.248 | 0.405 | 0.949 |
| Sum once | 89.33 | 12.290 | 5.548 | 3.542 | 2.402 | 2.106 |
| Sum ten times | 97.39 | 122.974 | 52.288 | 28.107 | 17.192 | 10.717 |

Each sum uses an i32 loop over 0 through 19,999 and checks 199,990,000.
Each compute case also increments a mutable static and checks it is one.
The four-worker speedup of 4.38× applies to execution of the ten-sum
suite alone.

### Order, capture and cancellation

Delay the first case in a Host callback for 80 ms. Have all 64 cases
print a four-digit ordinal, 22,000 copies of `界` and a trailing `x`,
then fail an assertion. Each result retained its own complete UTF-8
prefix under the 64 KiB limit. Parallel completions arrived out of order
and publication stayed ordered. A separate timing run used one warmup
and five rotating rounds in one process. Peak counts only captured bytes
in completed results awaiting publication, excluding active buffers,
channel storage, thread stacks and allocator overhead.

| Workers | 1 | 2 | 4 | 8 | 24 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Median execution (ms) | 86.785 | 84.939 | 84.971 | 84.766 | 85.147 |
| Peak pending output (KiB) | 64 | 256 | 512 | 1,024 | 3,072 |

With logging and execution cancellation enabled, a second ordinal
through the log sink also stayed with its case. In a separate 32-case
run, a barrier in the first callback held all workers until cancellation.
One worker yielded one cancelled and 31 skipped. Four workers yielded
four cancelled and 28 skipped.

The SDK types `TestSuite` and `TestCase` passed `Send + Sync` bounds.
Like [Rust 1.85 libtest](https://github.com/rust-lang/rust/blob/1.85.0/library/test/src/lib.rs#L356-L422),
the probe separates serial execution from bounded concurrent work.
Kagari also needs ordered publication and a shared Host installation.
The probe used thread-local capture for synchronous callbacks. The CLI
uses a single capture slot per installation. Before enabling concurrency,
establish invocation ownership for both sinks, handle worker and writer
failures and verify cleanup. Thread-local capture alone gives no guarantee
for callbacks on another thread. No scheduler or capture change shipped.

## Deferred scope and status

Separate integration packages, automatic `tests/`
scanning, dev dependencies, async or parameterized tests, Result returns,
ignore and expected failures, process isolation, timeouts, retries, coverage,
benchmarks, snapshots, persisted suites and new editor or backend work
stay outside this plan. On completion move permanent contracts to their
owners, carry open work to the roadmap and retire the plan.
