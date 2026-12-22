# E · Where parallel work can start

[Audit index](README.md)

Reviewed `896408c6d` against [roadmap 13–15](../implementation-roadmap.md#1315-bound-parallel-work). Static findings only. The cost examples below are models.
Keep a single owner for instance admission and object publication.
Measure serial preparation and overlapping lifetimes before increasing concurrency.

## Steps 13–14 · Module workers

The 07 Sema control with four jobs still placed all 315 files in the
serial residual. Core and Alloc import each other. No package had zero
pending suppliers. A single slow independent supplier could also delay
an already unblocked consumer until the entire wave joined.

The [project scheduling contract](../spec/toolchain-tools.md#project-check-workers)
now lets workers claim any [prepared unchecked file](../../crates/kagari-sema/src/db/views/schedule.rs).
Each check owns its environment and borrows immutable signatures, imports
and constant prerequisites. No worker reads another worker's staged body.
Results move into snapshot cells after the join and cancellation check.
Diagnostics follow reachable module order. The package SCC scheduler
measured below was an intermediate implementation. SCCs for declaration
visibility and other semantic dependencies are unchanged.

[Rust's 2023 parallel compiler](https://blog.rust-lang.org/2023/11/09/parallel-rustc/)
shares a jobserver limit between processes and compiler threads.
Kagari's build driver selects roots in sequence within one process.
[Scoped workers](../../crates/kagari-base/src/parallel.rs) use the existing
project stack bound, include the caller and execute nested work on the
current worker. No global pool persists between requests. A missing
helper leaves the same queue for the remaining workers. The SDK default
remains serial. Independent external invocations have separate limits.

**Single observed builds.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
default Cargo parallelism, dev CLI and scripts, default providers.
Isolated `be6d400a6` with the 07 Sema edits as control, then the module
scheduler alone. Generate `split` at 100000 using
[scale04_inputs.generate](../../scripts/scale04_inputs.py), seed 42.
Select game and run `kg build --offline --no-incremental -p game --app -j N`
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

## Execution and ownership

[CLI job selection](../../crates/kagari-cli/src/project.rs#L156-L167) reaches [the driver](../../crates/kagari/src/engine/source/driver.rs#L184-L191) for [successive roots](../../crates/kagari-cli/src/project.rs#L201-L212).
[SDK defaults](../../crates/kagari/src/engine/source/analysis.rs#L63-L80) and [incremental checks](../../crates/kagari-sema/src/program.rs#L241-L268) give different serial controls.
The [project worker contract](../spec/toolchain-tools.md#project-check-workers) covers the shared 32-worker ceiling and selection order.

```mermaid
flowchart TD
    A["Root and reachable order"] --> B["Select unchecked files and obtain signatures"]
    B --> C["Bind imports, prepare constant owners, assemble environments"]
    C --> D{"Non-wasm, multiple packages and jobs above one?"}
    D -->|No| E["Serial file checks"]
    D -->|Yes| F["Compute package readiness from all reached files"]
    F --> G{"While inputs remain, any ready packages?"}
    G -->|Ready group exists| H["Advance counters, drain whole package batches, join"]
    H -->|More inputs| G
    G -->|No ready group| I["Serial residual including blocked consumers"]
    E --> J["Cancellation check then set module results"]
    I --> J
    H -->|Done| J
    J --> K["Collect program diagnostics in logical order"]
```

```mermaid
flowchart TD
    V["ProjectView shares Arc of ProjectData"] --> M["FileId to parsed module and checked OnceLock"]
    V --> S["SignatureFacts OnceLock and preparation coordinator"]
    V --> G["Source snapshot and module graph"]
    V --> C["Semantic cache"]
    S --> E["Batch owns one BodyEnvironment per selected file"]
    C -->|Owner keys and reusable facts| E
    G -->|Select missing reachable files| E
    E -->|Move one environment| W["Check borrows signed and parsed file"]
    W --> R["Batch retains completed analyses"]
    R -->|Publish per file| M
```

## E1 · High, 13–14 — Whole-package tasks waste available workers

The earlier scheduler formed a package graph again after preparing body
environments. In a chain of one-file packages it admitted one file at a
time. The [check closure](../../crates/kagari-sema/src/db/views.rs#L170-L230)
can use every required answer before any of those checks finish. Removing
the barrier does not change the supplier diagnostics that block a build.
A dependency on a newly computed body would require revisiting this boundary.

## E2 · High, 05/07/13 — Job counts do not bound preparation memory

[ProjectData](../../crates/kagari-sema/src/db/views.rs#L54-L68) coordinates [signature preparation](../../crates/kagari-sema/src/db/views.rs#L97-L148).
Before dispatch, one pass [projects aggregate scopes, functions, statics and accessible constant owners](../../crates/kagari-sema/src/db/signatures/body_environment.rs#L92-L136).
It [visits sorted distinct owners](../../crates/kagari-sema/src/db/signatures/body_environment.rs#L137-L230), allowing pure cached prerequisites, then [binds constants and enables reuse only with complete keys](../../crates/kagari-sema/src/db/signatures/body_environment.rs#L232-L278).
A worker must receive those snapshot-bound facts and analysis policy. Preserve [exact arena equality for signature reuse](../../crates/kagari-sema/src/program/update.rs#L140-L146) and [fresh implementation admission](../../crates/kagari-sema/src/program.rs#L391-L406) after edits, even with unchanged text or equal slots.

For M consumers each accessing K constant owners, the required sets alone can hold M × K memberships during preparation. Owner deduplication saves evaluation but leaves this fan-out. Peak contribution is unmeasured.
At time t count shared snapshot and cache once, remaining environments, staged results, active worker stacks and scratch, and any buffered outputs across producers. The [publication loop](../../crates/kagari-sema/src/db/views.rs#L188-L209) stages all completed files through a cancellation check. Each result moves into its cell without a second full copy.
Measure [05](../implementation-roadmap.md#0406-measure-before-changing-ownership) and [07](../implementation-roadmap.md#compiler-correctness-and-lifetimes) first. If environments dominate, keep shared owner facts for the batch and bind file-local imports on demand where prerequisite evaluation permits. Avoid repeating constant checks. If retained results dominate, reducing queue depth alone cannot help.
Use one caller-owned pool of permits across simultaneous stages and launched producers, counting active callers. Split the allowance before launching children. A waiting parent must release its permit or drain ready work. Start serially for large scratch classes and widen from measured live overlap. Keep local stack protection. No program-size rejection follows from worker pressure.

## E3 · High, 15 — Admission and first failure still need ordered owners

[InstancePlanner](../../crates/kagari-compiler/src/source/lower/instances.rs#L245-L300) owns keys, ancestry and vector-derived IDs. Concurrent request discovery can change IDs and the first failing origin. Commit requests through that owner in canonical order. Dispatch independent transforms only once each task's identity, call targets, layouts and origin are fixed.
[Offline object generation](../../crates/kagari-codegen-cranelift/src/object.rs#L41-L74) requires a complete optimized graph, then visits sparse slots serially for baseline Windows x64. [Lowering](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L68-L121) makes a local context while still using the mutable module for declarations and calls.
Keep definition serial initially. To widen it later, predeclare symbols once and prove workers can consume immutable declarations and return isolated code, relocations and metadata. Bound outstanding results behind a slow earlier slot, merge in index order and preserve holes.

The [deferred early-stop design](../parallel-compilation-design.md#L174-L180) allows an error at slot 310 to abort slower slot 12, hiding an earlier failure. This is a proposal hazard. Finish the admitted window and select its earliest failure before advancing. External cancellation still interrupts every task.
Sema instead returns diagnostics as data, [truncates per module](../../crates/kagari-sema/src/db/full.rs#L103-L124) and [collects by reachable order with physical diagnostic deduplication](../../crates/kagari-sema/src/program.rs#L294-L356). Preserve these separate rules.

[Go 1.23.0 compiler](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go#L86-L190) initializes symbols before parallel codegen, normally schedules longer bodies first and disables unsafe concurrent size calculation. It permits an unbounded pending queue. Kagari needs measured buffering and explicit module ownership before borrowing that scheduling heuristic.

### Step 15 · Ordered work after instance admission

The [instance planner](../../crates/kagari-compiler/src/source/lower/instances.rs)
remains the sole owner of recursive growth checks, concrete calls and origins.
[Linking](../../crates/kagari-mir/src/program.rs) verifies input modules and
original update evidence before scheduling optimization and fresh verification.
The [function queue](../../crates/kagari-mir/src/passes/batch.rs) traverses
modules and their functions in input order. It builds one borrowed layout
index per module on demand. Each worker holds one mutable function and
shares that module's immutable index. The cursor and active workers release
their references as they advance. No flattened task vector is required.
On failure, stop claiming functions, join earlier claims and choose the
earliest failing position. Recheck complete preceding modules first so
an earlier verifier error retains precedence. On success recheck every
module. Both phases use the same allowance with no overlap. A selected
developer trace keeps the batch serial, as do editable MIR and SDK defaults.

The [ordered queue](../../crates/kagari-base/src/parallel.rs) borrows the
existing scoped workers. If slot 3 fails before slot 1, its worker waits
while 1 can still fail. Each worker holds at most one unpublished result.
The earliest failing slot stops publication and wakes all waiters. Panics
also wake peers. Callers discard partial state, retain cancellation polls
and join before returning. There is no second pool or all-results buffer.
The [offline owner](k-backends.md#step-15--offline-handoff) uses the same
queue. The Go design above motivates isolating code generation. Kagari
takes jobs in stable order because longest-first could fill the entire
bounded result window before the next required slot was even assigned.

**Quick control.** Isolated step 07 MIR plus the shared worker primitive,
before integrating concurrent Sema and later package changes. Use the
[step 05 host and generator](d-pipeline.md#step-05--windows-build-only-sample),
release `kg` with `--features aot`, default Cargo parallelism, separate fresh
`KAGARI_OBSERVE` paths, and `kg build --manifest-path <game>/Kagari.toml
--no-incremental --target-dir <fresh> -o <new>.kbc -j N`. Each build of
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

## Prepared files and function distribution

Compare `17ecf07be` with the new [worker contract](../spec/toolchain-tools.md#project-check-workers).
Windows x64, i9-12900K, 24 logical CPUs, Rust 1.100.1 MSVC.
Use `cargo build --locked --release -p kagari-cli --bin kg` with default
features, providers and Cargo parallelism. Warm Cargo products, no OS
cache flush. Use fresh processes, stores and `KAGARI_OBSERVE` paths,
one observation per configuration, dev scripts unless noted.

**Prepared files.** Use eight one-file path packages in a chain, each
with 32 public functions as below and a function calling its predecessor
and adding 1. The leaf returns 1 and the root uses main. Build with
`kg build --offline --app --incremental -j N` for N of 1 and 4.
Including bundled providers, four jobs initially exposed 18 files among
59 prepared under the package barrier. Count ready files after admitting
empty groups. All 59 are now runnable. Both checked 264 user bodies.
The same builds produced identical applications across schedules and
identical package histories between job counts within each compiler.
Replacing the leaf result with `false` gave byte-identical KG_BLOCKED
and E0229 output, including source locations. The [cycle test](../../crates/kagari-sema/src/db/views/schedule/tests.rs)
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
binary. Adapt the [benchmark allocator](../../benchmarks/src/diagnostics/allocations.rs)
to track the peak sum of positive per-thread net requested bytes during
active function passes, removing each contribution on return. All
single-job samples peaked at 1,212 bytes. With release scripts the
four-worker balanced and skewed peaks changed from 1,961 to 2,525 and
1,434 to 3,242 bytes respectively, again with matching bytes. This
small-input proxy includes observation and changes to the body itself.
Freeing older allocations can mask scratch. It excludes stacks, layout
indexes outside the function, verification and allocator overhead.
No whole-process memory or speedup claim follows.

## Falsifiable checks for the roadmap

- Extend the [diamond and ordering controls](../../crates/kagari-sema/src/db/views/schedule/tests.rs#L61-L189) with one wide package, a single huge file, skewed suppliers and a cyclic pair feeding a consumer. Precheck one supplier. Log task start, completion and joins. Require each missing file once and no publication before the join.
- Compare cold and warm CLI and SDK checks at 1, 2, 4, 8 and 16 jobs with identical sources, then increase K at fixed M. Record preparation time, worker idle time, CPU, whole-process-tree peak, live allocations by owner and cancellation latency. If preparation or one body dominates, reject further queue tuning.
- Force late failure to arrive first, cancel during preparation and before publication, then retry. Compare ordered diagnostics, selected identities, origins, [sparse symbols](../../crates/kagari-codegen-cranelift/src/object/tests.rs#L21-L49) and artifact bytes against serial runs. Preserve [arena identity](../../crates/kagari-sema/src/compile_input/program/tests.rs#L97-L115) and [cancellation behavior](../../crates/kagari-sema/src/tests/cancellation.rs#L308-L336).
