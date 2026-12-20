# Cross-layer design review

[Audit index](README.md) · [Reproductions](evidence.md) · [Roadmap](../implementation-roadmap.md#large-project-roadmap)

**Proposal for review.** Keep the existing compiler, verifier and installation
boundaries. Change how long their data lives, where independent work begins
and which answers cross a package boundary. Use 04–06 to reject proposals
whose cost exceeds their benefit. The diagrams in the twelve chapters show
current code. The two diagrams here show the proposed handoffs.

## One edit through four paths

A game and a viewer use combat and inventory. Both import rules. A private
helper in rules changes from 10 to 20. The combined result must change from
23 to 43. [The current CLI](evidence.md#two-applications-sharing-a-diamond)
rejects a new rules pair next to old consumer pairs. That consistency check
must survive any optimization.

```mermaid
flowchart LR
    Files[Fresh capture] --> Select[Resolve selected roots]
    Select --> Facts[Checked declarations]
    Pairs[External library pairs] --> Admit[Validate in current environment]
    Admit --> Facts
    Local[Private local records] --> Match[Match keys and observed answers]
    Facts --> Match
    Match --> Demand[Check affected bodies and close concrete demands]
    Demand --> Code[Emit and verify current product]
    Code --> File[Publish files]
    Code --> Edit[Prepare candidate against installed base]
    Edit --> Commit[Check predecessor and publish]
    Prior[Retained source snapshot] --> Select
```

| Request | What can be shared | What still runs |
| --- | --- | --- |
| Clean workspace | Immutable physical captures and common supplier facts in the same environment | Resolve visibility for each root. Close its instance set, link and verify each output. |
| Fresh incremental build after edit | A checked caller whose complete observed answers match. A failed exact product hit can still admit a partial hit. | Acquire trustworthy inputs. Regenerate the changed body and any inlined copy. Rebind origins and verify new products. |
| Explicit prebuilt libraries | Under a future admission contract, indexed declarations and selected implementations | Today rebuild both middle pairs. An untrusted input must still prove required facts. A new generic request needs its template and private dependencies. |
| Resident update | Checked predecessor, unchanged implementations and established facts with valid bindings | Check compatibility with the current installation. Reject stale publication. Existing closures and parked tasks keep their selections. Ordinary calls follow the adopted view. |

A second case changes no caller bytes but adds a previously absent candidate.
Reuse must observe the candidate set, including negative answers and visibility.
A third case changes only source positions. Code may be stable while diagnostics,
debugging and trap locations need rebinding. These cases distinguish invalidation
of type answers, executable bodies, locations and installed authority.

## Keep only what the next consumer can name

```mermaid
flowchart TD
    V[Input view] --> D[Immutable declarations and visibility]
    D --> T[Ready module or body tasks]
    T --> B[Checked bodies and concrete demands]
    B --> M[Locally verified MIR]
    M --> S[Durable signatures and update evidence]
    S --> G[Global graph and update checks]
    G --> P[Bounded transform and emission]
    P --> O[Compact product]
    O --> Q[Independent executable verification]
    Q --> R[Installed program and selected units]
    R --> A[Actor state and retained leases]
    B -. eligible results .-> F[Optional local records]
    P -. eligible results .-> F
```

| Owner | Last use or invalidator | First experiment |
| --- | --- | --- |
| Input provider and project driver | Physical data may be shared only within a coherent capture. An overlay, membership, missing child, provider or resolution change can invalidate it. | Count reads across roots before changing discovery. Compare trusted change sets against fresh disk acquisition. [A](a-frontend.md), [H](h-inputs.md) |
| Sema | Keep declaration identity, access, dependencies and checked answers. Release temporary candidate comparisons at the end of their solve. | Prune disjoint heads before forming pairs. Compare conflict order, wildcard coverage and cancellation. Canonicalize complete assumptions before a fixed-point comparison. [B](b-sema.md) |
| MIR and source driver | Keep global identities, signature and update checks. Temporary point facts must serve a named consumer or end at local verification. | After verifying inputs retain the verified program facts required by the global update check. First test dropping unused pre-optimization rows. Do not optimize early and hide an input error in another module. [C](c-mir.md), [D](d-pipeline.md) |
| Scheduler | Jobs can share immutable declarations. Body scratch ends after a task. Queued inputs, ordered results and unfinished graph transformations can outlive workers. | Split ready packages into file tasks under one caller budget. Keep the existing join and cyclic residual initially. Preserve deterministic first failure. [E](e-parallel.md) |
| Compiler storage | The driver owns disposable local records. Producer pairs remain independent build inputs. A cache miss can recompute. A missing required supplier fails. | Count avoided work and repeated encoding. Test an owner index before changing any format. Keep conservative invalidation for partial read sets. [F](f-incremental.md), [G](g-libraries.md) |
| Verifier and linker | Arm order, distinct control-flow edges and required roots answer different questions. Keep exact dispatch and safety results until transfer. | Compare downstream root visits with unique successors, including repeated targets. Test scratch and retained rows separately. [I](i-verifier.md) |
| Installed execution | Origins, return sites, roots and executable fallback can have native readers. Actor storage lives independently. | Compress exact spans and sparse sites before deferring VM work. Include the cost of any verified inputs retained for deferred native projection. [J](j-residency.md), [K](k-backends.md) |
| Publication | Current root, adopted actor roots, selected old units, live literal leaves and source replay have different final owners. | Stagger adoption, release pins, collect, retire executable pages and tear down. Compare live unique bytes at each boundary. [L](l-reload.md) |

## Four proposals that fail without a second check

1. **Add workers to meet the build target.** More workers cannot shorten
   serial declaration comparisons. They can multiply body scratch while the
   batch holds completed results. First record ready width, largest task,
   retained inputs and completed result bytes. Use the serial build as a
   semantic and memory control. Keep stable demand assignment at its owner.
2. **Accept a supplier when its public hash matches.** An ordinary call can
   preserve its checked signature while a helper, constant, generic instance
   or inlined copy changes. Maintain the exact external selection contract.
   Evaluate reuse inside the trusted compiler first. Avoid two independent
   dependency graphs for reload and fresh builds.
3. **Remove the verifier ceilings after sharing tables.** Ordered arms can
   reappear in the sealed graph and multiply VM root work. Measure the last
   consumer. Preserve work, recursion, allocation and representation guards.
   Treat disabled debug capture independently from required program masks.
4. **Omit VM records for cold or native functions.** A native return, fault,
   suspended call or a fallback can use them without a corresponding hot
   entry. Count actual consumers. Delaying tiered projection can retain more
   flow data than it removes. Preserve a full eager control. Prioritize
   offline AOT for large deployments.

## Cost model and decision points

For each run record source bytes, files, unique owners, dependency edges,
candidate heads, body instances, control-flow edges, slots, live roots and
entered bodies. Vary each independently at fixed business work where possible.
Source lines alone miss wide signatures, repeated destinations and high fanout.

- **Build wall time** includes discovery, provider setup, checking, lowering,
  output, verification and publication. Time the critical path separately
  from summed worker CPU. Include supplier production exactly once in a
  clean graph. Keep prebuilt-consumer and exact-hit results separate.
- **Compiler live bytes at time t** include unique captured inputs, persistent
  semantic facts, retained IR and products, task scratch, uncommitted outputs
  and cache buffers. Count shared allocations once. Use the maximum of the
  simultaneous sum. Never add per-stage maxima.
- **Installed live bytes** combine unique shared pages, actor-private state,
  distinct older units and live application data. Report compiler Replay
  separately in source-enabled hosts. Report process working set, private
  commit, allocator live bytes and mapped residency as separate overlapping
  measurements.

At 10M lines the [initial goals](../implementation-roadmap.md#proposed-operating-targets)
allow 30 microseconds of wall time per line for clean KAPP, 1,718 bytes
per line of build peak and 161 bytes per line of warm process working set.
These are diagnostic ratios for one workload, never admission checks.
The [494,852-line record](../implementation-roadmap.md#where-the-current-measurements-stop)
has 47.97 s for KAPP production (about 97 microseconds per line) without
the subsequent independent verify. The [earlier host study](../performance-baseline.md#mixed-package-aot-memory)
reports 213.21 MiB after a short call (about 452 bytes per line) at
another revision. It entered only 285 of 28,599 native bodies on a separate
trace. Neither ratio predicts 10M. The one-process mixture in [D](d-pipeline.md)
prevents assigning its peak to compilation. Establish comparable denominators
before declaring the targets feasible or revising them.

## External design checks

- [Rust 1.92 compiler metadata](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_metadata/src/rmeta/mod.rs)
  indexes distinct definition products. Reuse that separation for observed
  interface and implementation reads. External Kagari pairs also have explicit
  Host and source-free validation requirements.
- [LLVM 18.1.8 ThinLTO](https://releases.llvm.org/18.1.8/tools/clang/docs/ThinLTO.html)
  combines summaries before parallel backend transformation. Test smaller
  global inputs here. Kagari still needs precise update evidence, concrete
  demand closure and ordered failures.
- [Go 1.23 compilation](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go)
  separates preparation from independent function work. In Kagari include
  caller jobs, downstream buffers and cancellation in the experiment.
- [OpenJDK 21 compilation requests](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/compileBroker.cpp)
  defer compilation through a queue. Kagari must also account for projected
  SSA built before sampling and code retained through adoption.

No new cache, quota, registry or external format follows from these comparisons.
