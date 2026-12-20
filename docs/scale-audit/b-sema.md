# B · Semantic analysis at scale

[Audit index](README.md)

Snapshot `896408c6d`. The [roadmap](../implementation-roadmap.md#sema-catalog-and-body-checking-performance)
records indexed candidates and scoped proof replay. Some queries still scan unrelated rows.
Source review and one traversal model only. No Rust tests or timings ran.

```mermaid
flowchart TD
    headers["Signed files"] --> build["Build catalog and freeze candidate indexes"]
    build --> validation{"Any signatures need validation?"}
    validation -->|Yes| all["Index source implementations across all files"]
    all --> local["For each affected file check visible contracts and diagnose overlaps"]
    local --> body["Generic call bound in a body"]
    validation -->|No| body
    body --> infer["Solving pass may infer equalities from declaration shapes"]
    infer --> proof["Checked pass asks TraitSolver to prove applicability"]
    proof -->|Reusable| replay["Debit recorded cost and reuse answer"]
    proof -->|Cold| resolve["Test assumptions, normalize and match visible candidates"]
    resolve -->|Nested bounds| resolve
    resolve --> result["Answer or explicit search failure"]
    replay --> result
```

```mermaid
flowchart TD
    facts["SignatureFacts"] --> catalog["Aggregate catalog with module graph"]
    catalog --> arena["Signature records and ordered candidate buckets"]
    scope["Pass scoped CatalogView"] -->|borrows| catalog
    scope --> filter["ActiveModuleFilter for the selected reachability row"]
    pass["Signature preparation"] --> overlap["Temporary trait and provider pair index"]
    overlap -->|borrows headers| arena
    checker["One body checker"] --> solver["TraitSolver and scoped query maps"]
    solver -->|borrows| scope
    solver -->|starts| root["RootSearch with assumptions, cancellation and budget"]
    solver --> cache["Admissible outcome plus SearchCost"]
```

## B1 · High · Empty overlap pairs grow quadratically

[Signature preparation](../../crates/kagari-sema/src/db/signatures.rs#L301-L335)
indexes all files if even one needs validation. [Each validation](../../crates/kagari-sema/src/db/signatures.rs#L150-L167)
visits every indexed trait and provider. For a trait with C consumers seeing the same P providers, [diagnosis](../../crates/kagari-sema/src/aggregates/implementations/overlap.rs#L103-L141)
performs C × P(P−1)/2 ordered-map probes. Even when each provider implements
the trait on a distinct local struct, [receiver pruning](../../crates/kagari-sema/src/aggregates/implementations/overlap.rs#L177-L212)
runs **after** selecting a pair. At P = 2,000 one such consumer stores
1,999,000 empty results until signature preparation ends (derived count).

Separately, use [implementations_in](../../crates/kagari-sema/src/aggregates/candidates.rs#L367-L378)
for [local validation](../../crates/kagari-sema/src/typeck/supertraits.rs#L122-L133)
and associate spans by identity once instead of searching local headers per row.
For overlap, group reachable rows by conservative head before forming provider
pairs. Include wildcards against every head and preserve same-module exclusion.
Keep comparable pairs in this pass ordered by trait, providers and row ordinals.
Scale the [multi-provider fixture](../../crates/kagari-sema/src/db/signatures/tests.rs#L136-L179)
with disjoint receivers, then add a [projection or over-limit header](../../crates/kagari-sema/src/aggregates/implementations/overlap/tests.rs#L12-L65).
Compare pair counts, peak bytes, diagnostic order and both source spans.

## B2 · High · Inference bypasses the index and proof can exhaust on one flat bucket

[Generic call checking](../../crates/kagari-sema/src/typeck/body/calls.rs#L418-L445)
separates inference from proof. In solving mode without a unique assumption,
[constraint discovery](../../crates/kagari-sema/src/typeck/body/solving.rs#L178-L231)
scans visible implementations before filtering by trait. [Result inference](../../crates/kagari-sema/src/typeck/generic_match.rs#L167-L184)
does likewise. Q full scans over I visible rows visit Q × I rows even with
one relevant trait member. Use [declared_trait_implementations](../../crates/kagari-sema/src/aggregates/candidates.rs#L380-L390)
for both. Preserve unresolved receivers and interrupt checks.
Count hidden rows separately because [visibility is tested after enumeration](../../crates/kagari-sema/src/aggregates/candidates.rs#L341-L364).

For proof, extend [Marker on i32](../../crates/kagari-sema/tests/fixtures/analysis/impl_overlap/a.kgr#L1-L5)
to 4,097 distinct visible tag arguments with no blanket. A unique concrete
goal still visits one [trait and receiver bucket](../../crates/kagari-sema/src/aggregates/candidates.rs#L278-L297).
[Only two matches stop the loop](../../crates/kagari-sema/src/aggregates/implementations.rs#L899-L916).
[Charging before matching](../../crates/kagari-sema/src/aggregates/implementations.rs#L987-L1028)
exhausts [4,096 checks](../../crates/kagari-sema/src/typeck/trait_solver.rs#L128-L134)
even without recursion. Confirmed at algorithm level, untested end to end.
Isolate with [synthetic signatures](../../crates/kagari-sema/src/aggregates/implementations/tests/search.rs#L109-L152)
at 4,095–4,097 and vary unrelated traits independently.

For large buckets evaluate a secondary concrete argument head plus wildcard
merge in canonical order. Fall back for projections and uncertain shapes.
This changes [SE01 charging](../sema-engine-redesign-plan.md#3-explicit-search-budget-contract-intentional-contract-update).
Specify the change before implementation and invalidate dependent answers,
including negative lookups. Keep expansion, recursion and [replay costs](../../crates/kagari-sema/src/typeck/trait_solver/tests.rs#L196-L231).
[Rust 1.85 trait lookup](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L153)
also separates blanket and simplified self types. Kagari must additionally
honor module visibility and explicit per-query credit.

## B3 · High · Parent order changes the work needed to reach a fixed point

**Source reproduction.** [The independent CLI probe](evidence.md#trait-assumptions) found an earlier boundary. With 1,366 empty traits, exchanging just the two parents of A0 changes successful compilation to E0503. Compare the first sorted refinement with the initial order before attributing this to the traversal below.

**Independent model.**

[Inheritance traversal](../../crates/kagari-sema/src/aggregates/traits.rs#L301-L337)
tests result length before detecting a duplicate. Model a root with parents
A and B. A lists L then 4,092 unique leaves. B lists only L. All are
parameterless. In a PowerShell stack replay of the reverse-push loop,
A first rejected the repeated L on pop 4,097. B first completed with 4,096 results. [Signature checking](../../crates/kagari-sema/src/typeck/supertraits.rs#L108-L120)
reports closure errors as invalid traits. Both permutations of the unpadded source probe failed at A before it could distinguish this modeled boundary.

Check cancellation, declaration cycles and path depth first, then skip seen
applications before enforcing distinct-result capacity. Do not remove bounds
on actual expansion. Test both permutations via the lookup callback, a real
cycle, 4,097 unique nodes and [inherited arguments](../../crates/kagari-sema/src/tests/typeck/traits.rs#L759).
Use roadmap [04–05](../implementation-roadmap.md#0406-measure-before-changing-ownership)
for row counts and scratch peaks before [14](../implementation-roadmap.md#1315-bound-parallel-work)
can multiply that work. Compare cold checks and single-header edits separately.
