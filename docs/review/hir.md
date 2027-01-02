# HIR and Sema: open design questions

[HIR](../architecture/hir.md) and the [walkthrough](../architecture/hir-flow.md)
describe the implementation. The [roadmap](../implementation-roadmap.md#known-failures-to-reconcile)
tracks remaining acceptance failures and CI holds. This review does not authorize a
migration. The external-arena/direct-reference proposal was withdrawn, not
implemented by moving owned node tables into individual bodies. A retained
snapshot must outlive a request, and eviction must not invalidate its source
maps. A parse allocation experiment cannot establish a HIR lifetime or benefit.

## Immutable HIR-to-compiler handoff

The key question is no longer how to encode a generated entry. The
[compiler](../architecture/compiler.md#demand-and-freeze) uses typed roles and
real declaration identities. For `static val X: i32 = compute()` the compiler
associates an entry with `X`; it does not insert a source function called
`$static_init_X`. A local function keeps its authored identity even if code
moves. Repeated compilation must not mutate checked declarations. Test a
missing declaration, declared versus intrinsic interface bridges, a tuple
adapter, lazy first access and retained closures/Futures across reload.
The [rustc instance split](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_middle/src/ty/instance.rs)
is relevant to generated roles, not to Kagari publication or initialization.

## Analysis flow and naming review

### Language protocol shapes and member selection

For `for x in xs`, [loop lowering](../../crates/kagari-compiler/src/source/lower/expr/control.rs)
asks for `protocol_method(Protocol::Iterator, 0)`. This is a checked slot,
not a search for `next` per iteration. The [shared contract](../../crates/kagari-types/src/language/iteration.rs)
requires `next(self) -> Option<Self::Item>` first and permits Script defaults
after it. `Iterable` requires `iter(self) -> Self::Iter` and a cursor whose
`Item` equals `Self::Item`. An extra default helper must not change lowering.

A general protocol validator is deferred. If needed, put each required spelling
and signature in a contract independent of the declaration being checked.
Extend validation for new kinds of requirements, not for every protocol.
Whether lowering should name operations instead of slots is a separate
choice. Do not impose language-owned shapes on ordinary user traits.
[Blanket implementations](../spec/traits.md#blanket-trait-implementations) and
conversion forwarding do not require that redesign. Const generics, async
trait methods and anonymous parameters versus opaque returns need independent
use cases and semantics; none implies Rust lifetime or unchecked Host access.

## Generic substitution and trait resolution

**Open question:** when can best-effort normalization and exact applicability
share a lookup without giving a hint the force of proof?

- [Substitution](../../crates/kagari-sema/src/types.rs) binds a declaring owner
  and position, with owner-qualified `Self` separate. One simultaneous
  substitution `A → B, B → i32` maps `(A,B)` to `(B,i32)`. It proves nothing.
- `T: Family<Item = i32>` can reduce `<T as Family>::Item` without selecting
  an impl. `T: Family` alone may leave it symbolic. For `Wrap<i32>` matching
  `impl<T> Family for Wrap<T>` with `type Item<U> = (T,U)`, the member
  application `Item<bool>` uses a second substitution to produce `(i32,bool)`.
  Neither a requested equality nor the desired output can establish impl
  applicability. Match receiver and trait inputs, prove substituted bounds,
  then instantiate member arguments and compare outputs.
- [Qualified projection](../../crates/kagari-sema/src/typeck/associated.rs)
  may consume a caller equality early. A retained projection, an interface
  value and a caller assumption need not store it in the same form. Preserve
  member identity, full trait arguments, inherited interfaces and
  [sibling equalities](../../crates/kagari-sema/src/aggregates/refinements.rs).
  Verify both cursor and iterable applications, not just the item type.
- [Header normalization and search](../../crates/kagari-sema/src/aggregates/implementations/projections.rs)
  have different guarantees. A header can match while a conditional bound
  fails. [Declared Native selection](../../crates/kagari-sema/src/aggregates/native.rs)
  takes the caller's token but uses fixed limits and converts search errors
  to `None`. Audit how callers distinguish absence, symbolic deferral,
  ambiguity, cancellation and exhaustion before treating divergence as a bug.

Trace recovery, signature preparation, exact proof and concrete specialization
on the same conditional impl, inherited equality and generic associated member.
If consolidating, share exact applicability and [root accounting](../architecture/hir.md#trait-search-budget-and-replay)
first. Change storage only after showing the environment can be recovered for
retained signatures and specializations. Do not replay Sema in [executable
validation](../../crates/kagari-exec/src/exec_types/applications.rs). Keep a
source-free oracle. The distinction between [instantiation](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_type_ir/src/binder.rs)
and [normalization under assumptions](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_next_trait_solver/src/solve/normalizes_to.rs)
is useful without adopting rustc's lifetime, cycle or cache model.

## SE05 entry criteria

**Unscheduled.** Only consider `DeferredChecks` and removing `BodyCheckpoint`
if profiling real inference-heavy bodies *after* direct checking shows repeated
[`solve_root`](../../crates/kagari-sema/src/typeck/body/solving.rs) rounds on
fallback dominate. An expensive synthetic retry or a cold snapshot speedup
is insufficient. Use the [measurement controls](../../benchmarks/frontend.md#checking-route-controls).
Before designing the replacement:

1. Inventory every `CheckingMode` branch, `is_solving`, `uses_inference`, direct
   bailout and final-only write in [the checker](../../crates/kagari-sema/src/typeck/body.rs)
   and its children. Include early returns recording numeric `ScalarValue`
   and `refine_standard_tail`. Identify what is rolled back on cancellation,
   a failed trial and each nonfinal pass.
2. Model `BranchJoin` completion and sibling context **before** defaulting.
   A blocked-root set must apply to all three tiers: numeric, propagation
   residual and `never`. Preserve bidirectional closure inference with a
   uniform checking context identity (`CheckContextId`) and four-byte
   body-local `BodySlot` links, not module-global scratch.
3. Run final checks in authored order. Preserve local error suppression per
   `match` arm, not a whole-body batch. Compare fresh direct and forced-solver
   facts, operand conversions, diagnostics at caps zero and one, validity,
   selected-body isolation, interrupted trial, retry and cleanup. Neither a
   successful type nor one matching diagnostic proves equivalence.

### Separate layout and naming candidates

Measure [body table](../../crates/kagari-sema/src/typeck/table.rs) occupancy per
field before grouping rare operations. Ordinary literals make `scalars` hot.
Test freezing dense columns to boxed slices independently. Any full-module
layout must retain sparse single-body queries: opening one function must not
allocate a module-sized column. Compare shared `NominalTy` backing with inline
boxed arguments and sorted binding slices, and frozen flat `GenericBounds`,
by both allocation count and retained bytes. A second `Arc` to the same
signature facts is not a second table. No measurement here approves a layout.

Naming is independent: distinguish workspace `SignatureFacts`, header type
facts and normalized `BodySignatures`; clarify `arena` as a lowering identity,
HIR versus compilation `BodyRoot`, and valid `CheckedAnalysis` versus whole
`CheckedProgram` admission. Check consumers before renaming or merging types.

## Deferred HIR reverse lookup

An ID selects its record and origin. A source range can have several records;
a reverse query must return candidates. [Selected-body access](../../crates/kagari-sema/src/db/body.rs)
starts from a declaration, not a span. Analyzer already owns position indexes.
Do not restore cross-edit remapping scans or add another index without a reader.
Keep prefix navigation distinct from exact leaf provenance: compare grouped
imports and repeated `super` in the [Analyzer cases](../../crates/kagari-analyzer/src/query_tests/imports_provenance.rs).

## HIR visibility follow-up

- Audit Sema-only `ModuleSignatures::type_bounds` and `statics` separately
  from compiler reads of body signatures. Before restricting local ID
  constructors, replace the [Analyzer test](../../crates/kagari-analyzer/src/query_tests/analysis_tests.rs)
  spelling `StructId::new(0)` with the actual lowered ID. Keep public ID types
  and lookup; a plain ID still needs the right module.
- Keep source and module together. Prefer shared declaration slices and node
  lookup over writable headers, binders, origins, body roots or replaceable
  node stores. Inventory the remaining `AnalyzedModule` readers before narrowing
  fields. Check compiler, analyzer, lint, SDK examples and benchmarks. Workspace
  use alone does not establish downstream compatibility. Do not introduce a
  second HIR or mutable escape hatch to preserve field access.

## Unified declaration input review

These are **unverified scenarios**, not current defect claims. The old source
renderer no longer owns public spelling or capture (items 1–2). Trailing
struct `where` syntax (3) is a language question independent of rendering.
Recheck the following against authored inputs and [closed registration](../native-registration.md).

| Item and owner | Distinguishing check |
| --- | --- |
| 4 · [Place lowering](../../crates/kagari-compiler/src/source/lower/place.rs) | Compare `val c = player.child; c.hp = 1` with `player.child.hp = 1` for a shared script child. Current lowering can traverse intermediate Host fields; the old unconditional rejection is not established. Check one Host read and mutation of the child, not replacement of the Host field. Separately test an RHS that changes the path before commit. Tuple copyback and compound assignment to a Host field are different cases. |
| 5 · [Method bounds](../../crates/kagari-sema/src/typeck/applications/methods.rs) | Repeat `T: Marker` on a method under `impl<T: Marker>` when the trait method already requires it. Each side subtracts its own inherited predicates. Check that equal requirements survive comparison and a truly stronger method is rejected. The original build timeout gave no diagnostic. |
| 6 · Positional names | `get(self, amount: i32)` implemented with `delta` uses positional matching in source. Check Runtime-only registration separately; the removal of the structured source renderer does not cover it. |
| 7 · Provider publication | Pin public `Marker`, then load its defining module without the importer. Compare making the trait private, deleting it and renaming it. First establish whether the closed provider API can express this state. Missing required declarations must not escape inspection merely because no entry remains to iterate. |
| 8 · Host setter | For writable `Player.partner: Player`, trace both declaration acceptance and delivery of a live Host root as RHS. Decide if the supported contract admits that handle or must reject the declaration before publication. A storable proxy alone does not authorize transfer to the Rust setter. |
| 9 · Editor base | Open disk v1, edit and save v2, close, then analyze an importer. Expect v2 after save and v1 after discard, with the old snapshot unchanged. Distinguish [overlay close](../../crates/kagari-analyzer/src/workspace.rs) from [save and watcher reconciliation](../../crates/kagari-analyzer/src/main_loop/discovery/echo.rs); test a delayed disk notification as well as an identical echo. |
