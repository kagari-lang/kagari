# Focused experiments

[Audit index](README.md) · `896408c6d` · Windows x64 · rustc 1.100.1
(20ddd0171). Behavioral probes on unchanged sources. These establish
no throughput, memory or scale claim. Inputs were generated under
ignored `target/`. Reproduce them in an empty directory with the resulting
`target/debug` executables on PATH, default options unless shown, a fresh
process for each invocation, default build parallelism and test profile.

```text
cargo test --locked -p kagari-cli --test toolchain library_units_close_private_templates_after_source_removal
```

One [CLI integration case](../../crates/kagari-cli/tests/libraries.rs#L35-L117)
passed, 60 filtered. Broader CI was outside this review.

## Trait assumptions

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
resource policy even with no method calls. Review the [search contract](../sema-engine-redesign-plan.md#3-explicit-search-budget-contract-intentional-contract-update)
before changing charging semantics.

**Causal hypothesis.** [Expansion](../../crates/kagari-sema/src/aggregates/refinements.rs#L36-L83)
constructs a vector in traversal order, charges initial facts and compares
each complete generation with its predecessor. [Refinement](../../crates/kagari-sema/src/aggregates/refinements.rs#L86-L147)
charges each requirement and sorts the output. An ordered input may
settle in one pass. A permutation may pay for another pass reaching
the same set. The edges agree with 2N versus 3N charges. Trace actual
generation and charge counts before attributing every failure to this
mechanism. Test canonical order before the first comparison. Preserve
associated-type conflicts, cycles, cancellation and expansion protection.

**Negative control.** [B3](b-sema.md) identified a separate duplicate-pop
issue at 4,096 in a traversal model. Using unpadded T names and A, B,
Root on 4,095–4,097 nodes, both orders failed with E0503 at A. That
source experiment does not demonstrate the modeled boundary. Moving
the duplicate check alone would leave the 1,366 case open.

## Two applications sharing a diamond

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

The [edge check](../../crates/kagari/src/engine/source/units.rs#L232-L254)
requires a matching key, name and interface. The [interface digest](../../crates/kagari/src/engine/source/units/wire.rs#L22-L47)
has a distinct purpose. No interface digest or body-check counter was
instrumented. Changed file bytes alone say nothing about which semantic
queries ran. The rejection protects current pair consistency. [G](g-libraries.md)
separates that requirement from opportunities to reuse checked callers.
Keep the stale-input negative case when evaluating a new contract.

The [19 replay](g-libraries.md#step-19--shared-diamond) adds a private
generic helper, a viewer-only specialization, a game-only edit, full
supplier check counts and independent forced application builds.

## Runtime controls

The following scoped library tests passed (three selected, 353 filtered).

```text
cargo test --locked -p kagari-runtime --lib -- shared_helper_cycle_releases_callers_and_deep_descendants_independently reserve_failure_leaves_the_actor_unadopted_and_retry_commits_only_its_snapshot claiming_a_cold_future_transfers_captures_and_releases_its_lease
```

These cover lexical retirement, a failed actor adoption and the transfer
of a cold Future. They do not measure [multi-actor residency](l-reload.md)
or exercise native tiering and offline deployment.
