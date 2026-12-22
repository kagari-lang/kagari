# A · Source, typed syntax and structural HIR at scale

[Audit index](README.md)

At `896408c6d`, the highest-risk inputs are one wide grouped import and many revisions of one large document. A file-count sweep can miss both.
This chapter reports code paths and arithmetic bounds only. No build, allocation trace or benchmark was run.

## Actual path and owners

```mermaid
flowchart TD
  S["Snapshot of physical documents and package scopes"] --> P{"Prior exact source and limits?"}
  P -->|Yes| V["Reuse prepared logical sources"]
  P -->|No| C{"SourceCache hit?"}
  C -->|No| A["Parse tokens and typed AST once for this supplied view"]
  C -->|Yes| M["Discover inline modules and assign diagnostics"]
  A --> M
  M --> H["For each view reuse or lower HIR, then fingerprint new headers"]
  V --> G["Build module graph and resolve imports"]
  H --> G
  G --> D["Finish declarations and publish ProjectView after cancellation check"]
```

[Preparation](../../crates/kagari-sema/src/db/source_preparation.rs#L122-L169) can bypass discovery with an exact prior document. The ordinary
[snapshot route](../../crates/kagari-sema/src/db.rs#L214-L250) passes no prior. [Discovery](../../crates/kagari-sema/src/db/source_preparation.rs#L172-L228)
walks immediate items and supplies each module's existing syntax view. [Lowering](../../crates/kagari-hir/src/lower/context.rs#L81-L94) switches body
builders by owner. [Graph construction](../../crates/kagari-sema/src/db/declarations.rs#L85-L120) consumes the logical modules only after preparation.

```mermaid
flowchart TD
  S["SourceSnapshot"] -->|shared files| F["SourceFile views"]
  F -->|shared physical content| T["Text and line index"]
  C["SemanticDb source cache"] -->|strong key| F
  C -->|cached document| P["PhysicalParse"]
  P --> A["ParsedFile with lexical data, modules and recovery"]
  M["ModuleSyntax"] -->|Arc and module ID| A
  L["ModuleLocation"] -.->|weak and parse-local| A
  C -->|selected lowerings| H["LoweredModule with headers, bodies and sites"]
  V["ProjectView entries"] --> P
  V --> H
  H -->|logical source| F
```

Keep [shared content](../../crates/kagari-source/src/source.rs#L204-L224) and the [weak locator](../../crates/kagari-syntax/src/ast/module.rs#L219-L248).
An [owning syntax view](../../crates/kagari-syntax/src/ast/module.rs#L49-L80) pins its complete [parse](../../crates/kagari-syntax/src/parser.rs#L97-L105).
A weak locator alone cannot restore a view once that parse is gone.

## A1 · High priority · A single import multiplies its written prefix

**Confirmed.** Syntax stores [one prefix and group](../../crates/kagari-syntax/src/parser/grammar/items.rs#L638-L691).
[lower_use_tree](../../crates/kagari-hir/src/lower/item.rs#L233-L275) clones the accumulated vector of strings for each sibling. Every
[Import](../../crates/kagari-hir/src/hir/item/module.rs#L68-L78) owns its path. [Fingerprinting](../../crates/kagari-hir/src/hir/item/fingerprint.rs#L399-L409)
reads it again and [resolution](../../crates/kagari-hir/src/imports/resolve.rs#L141-L165) deep-copies it into each directive on every affected solve. The
[item cancellation poll](../../crates/kagari-hir/src/lower/item.rs#L83-L90) does not interrupt the inner expansion.

For `use prefix::{x0, x1, …}`, P bytes of prefix and L leaves cost Θ(P × L) prefix bytes in HIR alone. Try one 4,096-byte identifier and 4,096 distinct
leaves. That gives 16 MiB of prefix payload before vector overhead, even
if lookup will fail. Parser nesting stays shallow. This estimate concerns paths reaching HIR.

**Steps 04, 07 and 16.** Keep the written prefix once per HIR use group,
with parent and leaf indices scoped to this lowering. Let directives share
the immutable spelling and retain independent aliases, sites and resolution.
Iterate children directly, poll per leaf and invalidate the changed tree.
A mutable traversal stack alone still duplicates every final path. Measure
owned bytes separately from hashing and lookup visits. Preserve namespace
exclusion, [recovery sites](../../crates/kagari-hir/src/imports/tests/provenance.rs#L100-L151)
and [failed-prefix dependencies](../../crates/kagari-hir/src/imports/tests/solver.rs).

### Step 07 measurement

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

## A2 · High priority · Old edits compete with active source products

**Confirmed retention mechanism.** The [editor context](../../crates/kagari-analyzer/src/coordinator.rs#L227-L266)
reuses a database. [Document keys](../../crates/kagari-sema/src/db/source_cache.rs#L22-L55)
own exact allocations. [Eviction](../../crates/kagari-sema/src/db/source_cache.rs#L63-L110)
allows max(4,096, active file count + 256) entries. Each retains a parse
and [up to 32 lowerings](../../crates/kagari-sema/src/db/source_cache.rs#L114-L160).
One file with 512 distinct 1 MiB revisions in a fresh database can keep 512 MiB of text alone after dropping all views. This estimate assumes
every revision reaches preparation. The same cache can repeatedly lower
33 of 65 logical modules on an exact document hit without a prior view.

**Steps 05 and 07.** Retire superseded allocations within a projection
once they leave its active set. Keep old views self-owning and retain the
exact source, limits and locator tests on reuse. Measure alternate projections
and undo before choosing any history allowance. Repeat the edit loop with
one deliberately pinned view, then release it. Record unique live texts,
parses, HIR bytes and lowering counts. Check [old and new sites](../../crates/kagari-sema/src/db/source_preparation/tests.rs#L105-L134)
and [active document eviction](../../crates/kagari-sema/src/db/source_cache/tests.rs#L4-L30).
[Rust-analyzer 2025-02-03](https://github.com/rust-lang/rust-analyzer/blob/2025-02-03/crates/base-db/src/lib.rs#L51-L66)
separates LRU queries for decoded text and parsing by file and edition.
Kagari also has projection-specific bindings and [copy mappings](../../crates/kagari-sema/src/db/source_preparation/tests.rs#L389-L422).

## A3 · Medium priority · New document admission scans every previous owner

[Workspace refresh](../../crates/kagari-analyzer/src/workspace/local.rs#L344-L365)
can call [set](../../crates/kagari-source/src/source_database.rs#L548-L559)
or [bind_module](../../crates/kagari-source/src/source_database.rs#L597-L608)
for each new name. [Conflict detection](../../crates/kagari-source/src/source_database.rs#L629-L633)
visits N(N−1)/2 prior entries for N successful distinct insertions from empty.
Existing-name edits through set skip this. [Complete capture](../../crates/kagari-source/src/source_database.rs#L471-L500)
already uses a set. **Step 11** should compare both at 1k, 2k and 4k files,
counting comparisons. For incremental batches seed a temporary ownership
index once, including reserved names. Keep duplicate rejection, [overlay bindings](../../crates/kagari-source/src/source_database.rs#L962-L991) and cancellation.
