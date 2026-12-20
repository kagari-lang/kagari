# E · Where parallel work can start

[Audit index](README.md)

Reviewed `896408c6d` against [roadmap 13–15](../implementation-roadmap.md#1315-bound-parallel-work). Static findings only. The cost examples below are models.
Start with module tasks inside the existing ready group. Keep a single owner for instance admission and object publication.
Measure serial preparation and overlapping lifetimes before increasing concurrency.

## Current execution and ownership

[CLI job selection](../../crates/kagari-cli/src/project.rs#L156-L167) reaches [the driver](../../crates/kagari/src/engine/source/driver.rs#L184-L191) for [successive roots](../../crates/kagari-cli/src/project.rs#L201-L212).
[SDK defaults](../../crates/kagari/src/engine/source/analysis.rs#L63-L80) and [incremental checks](../../crates/kagari-sema/src/program.rs#L241-L268) give different serial controls.
The [project worker contract](../spec/toolchain-tools.md#L172-L184) explicitly covers ready groups, serial cycles, the 32-package ceiling and selection order.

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
    E -->|Move one environment| W["Check borrows signed and parsed file"]
    G -->|Reachable identities| Q["Schedule borrows topology and groups file IDs"]
    Q --> W
    W --> R["Batch retains completed analyses"]
    R -->|Publish per file| M
```

## E1 · High, 13–14 — Whole-package tasks waste available workers

[Schedule selection and topology](../../crates/kagari-sema/src/db/views/schedule.rs#L20-L84) disable distribution for one package, one job or wasm. Multiple packages use deduplicated inter-package edges including previously checked files.
[The loop](../../crates/kagari-sema/src/db/views/schedule.rs#L86-L143) decrements dependencies **before** execution. Only the [scoped join](../../crates/kagari-sema/src/db/views/schedule.rs#L146-L185) prevents premature consumer execution. Each queue item owns all selected files of one package.
When readiness empties, legal explicit-snapshot cycles and every remaining downstream consumer run serially. Same-package cycles introduce no package edge.

With two workers, independent suppliers A and B costing 1 and 9 units and C costing 9 requiring only A, a root importing B and C waits 18 units. Immediate readiness would cost 10, ignoring overhead. A single long file sees no gain from either scheme.
First let the same caller and helpers claim individual files of ready packages, preserving the join, caller fallback, serial residual and one admission per package. Include the single-package path. Clarify worker accounting in the spec before extending the CLI limit to file tasks.
Only revisit the barrier if measured idle time warrants changing that contract. Then release consumers on **last completion**, advancing empty prechecked packages too. Enter serial fallback only once no task is running and no supplier can become ready.
The [check closure](../../crates/kagari-sema/src/db/views.rs#L151-L209) reads prepared inputs without requesting the supplier's completed analysis. Package order here is a scheduling guarantee. Adding a second body dependency graph needs new evidence.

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

## Falsifiable checks for the roadmap

- Extend the [diamond and ordering controls](../../crates/kagari-sema/src/db/views/schedule/tests.rs#L61-L189) with one wide package, a single huge file, skewed suppliers and a cyclic pair feeding a consumer. Precheck one supplier. Log task start, completion and joins. Require each missing file once and no early consumer under the current spec.
- Compare cold and warm CLI and SDK checks at 1, 2, 4, 8 and 16 jobs with identical sources, then increase K at fixed M. Record preparation time, worker idle time, CPU, whole-process-tree peak, live allocations by owner and cancellation latency. If preparation or one body dominates, reject further queue tuning.
- Force late failure to arrive first, cancel during preparation and before publication, then retry. Compare ordered diagnostics, selected identities, origins, [sparse symbols](../../crates/kagari-codegen-cranelift/src/object/tests.rs#L21-L49) and artifact bytes against serial runs. Preserve [arena identity](../../crates/kagari-sema/src/compile_input/program/tests.rs#L97-L115) and [cancellation behavior](../../crates/kagari-sema/src/tests/cancellation.rs#L308-L336).
