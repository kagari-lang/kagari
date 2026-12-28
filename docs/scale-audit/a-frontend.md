# A · Separate prefix storage from lookup work

[Scale audit](README.md) · Measure both before attributing a long import to parsing.

## Import sharing and observation

The [Rust 1.90 AST](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_ast/src/ast.rs)
keeps a prefix and nested use trees. Kagari also publishes a flat set
of resolved leaves across snapshots. [ImportPath](../architecture/hir.md#structured-import-paths-and-source-sites)
therefore shares parents and leaves independently of their source view.
Lowering polls between children and iterates without a child list.
Each solve borrows names and records the terminal lookup once per category.
The Type walk already observes each visited member, even on failure.
Earlier leading `super` segments can select different roots, including
before underflow. Before the first physical module, one walk from the
installed prefix covers the shorter virtual paths. Both use the original
Type exclusion. Value lookups, glob fallback, physical dependency edges
and per-alias provenance remain separate.

For the [batch 5 control](../implementation-roadmap.md#review-follow-up-before-20),
give each module `mI` a public import of the next module as `next` and
declare `pub struct Thing {}` in the last. Import `pkg::m0::next::…::Thing`
from a separate module. Count `lookup_member` calls inside its final
directive resolution and assert a resolved target without diagnostics.
At 4, 16 and 64 modules, calls fell from 14, 152 and 2,144 to 8, 32 and
128. Observation counts stayed at 5, 17 and 65. This isolates member
visits, excluding earlier solver rounds and the cost of identity hashing.

On Windows x64 i9-12900K, Rust 1.100.1 MSVC, default test profile and
Cargo parallelism, one fresh HIR lowering per side against `1fa519541`.
Generate `use p…p::{x0,…,x4095};` with 4,096 ASCII prefix bytes.
Assert every local name and prefix, keeping all leaves alive. Count
distinct addresses of the first segment. This gave 4,096 → 1 allocations
and 16,777,216 → 4,096 prefix payload bytes. No claim about total heap
or timing. Long full paths still cost hashing and lookup visits.
The [05 view experiment](d-pipeline.md#resident-ownership-control)
distinguishes external snapshots from the session cache.

## Snapshot and membership controls

At `896408c6d`, 512 retained revisions of one 1 MiB file could hold 512 MiB
of text alone if every revision reached preparation. This is conditional
arithmetic, not a current cache measurement. Repeat replacement and undo
with no views, then one pinned view. Vary projections of one file, including
65 logical modules. Count unique live text, parses, lowerings and HIR before
and after release. Compare old and new origin sites, limits and overlay
bindings. A retained client view is not a session leak.

Inserting N fresh names by scanning all earlier owners takes N(N−1)/2
comparisons. Compare batch capture and incremental admission at 1k, 2k
and 4k files against existing-name edits. Check reserved names, duplicates,
rollback and cancellation. See [acquisition](h-inputs.md) for the different
cost of proving that disk membership is unchanged.
