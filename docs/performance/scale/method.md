# Measuring a large build and its consumers

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

## Cost attribution

Use the same edited leaf for all four paths.

A private helper changes its result without changing its signature. A fresh
build reads the graph; an incremental build can rebind callers but must
refresh changed implementations. A resident compiler can already own the
inputs. A running actor can still own the previous body. Record separately
what the compiler validated, what the publisher installed and what the
actor actually entered. [Supplier selection](library-reuse.md) and [adoption](runtime-memory.md#revision-lifetimes)
are not two names for one cache hit.

### Four proposals that fail without a second check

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

### Cost model and decision points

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

Compare [build-only allocation](build-memory.md#peak-attribution) with [installed ownership](runtime-memory.md#shared-and-private-memory).
The [494,852-line deployment](../scale.md#mixed-package-aot-memory)
entered just 285 of 28,599 native bodies on a separate trace. The 213.21 MiB
after a short call cannot predict a fully touched image or a 10M build.
Use the [current goals](../../implementation-roadmap.md#proposed-operating-targets)
rather than per-line limits inferred from earlier targets.

### External design checks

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

## Independent source and library inputs

Historical protocol only, `896408c6d`.

Windows x64, rustc 1.100.1 (20ddd0171), default build parallelism,
debug tools on PATH, fresh directory and one process per invocation.
These are acceptance results, not timing or memory measurements.

### Trait assumptions

**Reproduced twice.** Generate one source file with this Python fragment.
Preserve spelling, zero padding and order. Each trait is empty. Only
the two parents of A0 change order. There are N distinct traits and one
shared ancestor.

```python
from pathlib import Path
import subprocess

for n in (1365, 1366, 2000, 2048, 2049):
    tags = [f"T{i:05}" for i in range(n - 4)]
    leaves = "".join("trait " + t + " {}\n" for t in tags)
    for parents in ("A1 + Z", "Z + A1"):
        Path("app.kgr").write_text(
            leaves + "trait Shared {}\ntrait A1: Shared + "
            + " + ".join(tags) + " {}\ntrait Z: Shared {}\ntrait A0: "
            + parents + " {}\nfn main() {}\n", encoding="utf8")
        result = subprocess.run(["kg", "compile", "app.kgr", "--out-dir=out", "--no-incremental"])
        print(n, parents, result.returncode)
```

| N | A1 + Z | Z + A1 |
| ---: | --- | --- |
| 1,365 | accepted | accepted |
| 1,366 | accepted | E0503 |
| 2,000 | accepted | E0503 |
| 2,048 | accepted | E0503 |
| 2,049 | E0503 | E0503 |

Failures reported `trait assumption expansion (limit 4096)`. At 1,366
the diagnostic pointed at A0. This finite shallow input exercises
resource policy even without method calls.

The order effect was real. [Measured refinement work](source-analysis.md#trait-search)
confirmed extra attempts; normalizing the initial generation after charging
it made both orders pass through 2,048 and fail at 2,049. Preserve the
[search budget](../../architecture/hir.md#trait-search-budget-and-replay).

**Negative control.** [The traversal model](source-analysis.md#repeated-ancestor-at-capacity) identified a separate duplicate-pop
issue at 4,096 in a traversal model. Using unpadded T names and A, B,
Root on 4,095–4,097 nodes, both orders failed with E0503 at A. That
source experiment does not demonstrate the modeled boundary. Moving
the duplicate check alone would leave the 1,366 case open.

### Two applications sharing a diamond

Create each source just before compiling it and remove it immediately
afterwards. Keep each output directory. Build rules first, then combat
and inventory, then game and viewer. Substitute X in each command.

| File | Contents |
| --- | --- |
| `rules.kgr` | `fn base() -> i32 { 10 }` then `pub fn score() -> i32 { base() }` |
| `combat.kgr` | `pub fn score() -> i32 { rules::score() + 1 }` |
| `inventory.kgr` | `pub fn score() -> i32 { rules::score() + 2 }` |
| `game.kgr`, `viewer.kgr` | `use std::io::println;` then `fn main() { val v = combat::score() + inventory::score(); println("score={v}"); }` |

```text
kg compile rules.kgr --kind=lib --out-dir=rules --incremental=cacherules
kg compile X.kgr --kind=lib --out-dir=X --incremental=cacheX --extern=rules=rules
kg compile X.kgr --kind=app --out-dir=out --extern=combat=combat --extern=inventory=inventory --dep-unit=rules --incremental=rootcache
kg run out/X.kapp
```

1. Both applications printed `score=23`. An unchanged game rebuild did too.
2. Change the private literal to 20. Rebuild only rules. Rebuilding game
   against the old middle pairs failed with `incompatible selection of library unit rules`.
3. Rebuild both middle pairs with unchanged sources. Both members of
   all three pairs changed bytes. Both applications printed `score=43`.
   A game build without the incremental flag also printed `score=43`.

The [edge check](../../../crates/kagari/src/engine/source/units.rs)
requires a matching key, name and interface. The [interface digest](../../../crates/kagari/src/engine/source/units/wire.rs)
has a distinct purpose. No interface digest or body-check counter was
instrumented. Changed file bytes alone say nothing about which semantic
queries ran. The rejection protects current pair consistency. [Library reuse](library-reuse.md)
separates that requirement from opportunities to reuse checked callers.
Keep the stale-input negative case when evaluating a new contract.

The [shared dependency replay](library-reuse.md#shared-diamond) adds a private
generic helper, a viewer-only specialization, a game-only edit, full
supplier check counts and independent forced application builds.

### Runtime controls

The corresponding library tests exercised independent retirement of lexical
descendants, failed actor adoption followed by retry, and claim of a cold
Future transferring captures and releasing its lease. None measures
[multi-actor residency](runtime-memory.md#revision-lifetimes) or actual machine transfers.
