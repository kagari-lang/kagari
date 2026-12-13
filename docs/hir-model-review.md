# HIR Model Review Notes

**Status:** HR04–HR08 compiler/tool separation is implemented on owned, ID-linked HIR.
Required acceptance remains open in the
[roadmap](implementation-roadmap.md#hir-storage-and-attribute-refactor).
The arena/reference migration is withdrawn, not completed. Native frontend phases 1–3 are
implemented. SO00–SO03 integrates origins and record-based IDs into the owned HIR model. The
roadmap retains local acceptance limits and separate follow-ups.
[Current HIR](architecture/hir.md) and [Runtime](architecture/runtime.md) own implemented contracts.

## Selected storage and attribute scope

HIR keeps owned category tables and ID links. `Module` owns declaration headers and typed
attribute attachments; `HirNodes` holds per-body storage and source maps. `LoweringId` identifies
one lowering, not an allocator. There is no borrowed graph, universal owner table or session
cutover.
See [storage and IDs](architecture/hir.md#storage-and-ids) for current data structures.

## Compiler and tooling boundary

The proposed retain/move/split inventory is implemented. The
[architecture owner](architecture/hir.md#editor-query-views-and-indexes) documents `.queries()`
views, canonical bindings, demand-built scope/site/navigation indexes and shared semantic
member eligibility. `kagari-hir` owns structural lowering, origins and namespace solving.
`kagari-sema` owns checked source inputs and semantic facts such as `ResolvedTypeRef.target`;
the compiler owns executable admission. Lint projections are private to lint; compiler,
SDK, HIR and sema production targets do not depend on analyzer. No new LSP capability,
references/rename index or scheduling model is implied.

## Immutable HIR-to-compiler handoff

The [current handoff](architecture/hir.md#checked-handoff-and-registered-inputs)
borrows immutable checked facts and their dependency closure. The former shared
identity writer and its checked-output accessors are gone; no replacement table
crosses the boundary. Compiler-generated entry identity remains a separate concern
in the [active frontend plan](frontend-and-identity-architecture-plan.md).

| Change point | Direction |
| --- | --- |
| Compiler input and lookups | Consume checked source facts and verify actual declaration membership. A constructed name is not a substitute for a missing declaration. |
| [Intrinsic interface bridges](../crates/kagari-compiler/src/source/lower/interface_bridges.rs) | Use selected ordinary impls where available. For checked intrinsic applications, represent the executable target without inventing a source `impl` and method definitions. Preserve intrinsic behavior, including tuple arity support. |
| Compiler-generated entries | Retain the checked closure-body origin; identify resume/initializer bodies and callable/protocol adapters as executable entries, not source functions. Keep a named local function's authored identity separate from its code placement. The exact executable key and storage are still open. |
| Executable publication and reload | Update MIR/KBC references, verification and retained-demand correspondence where they consume generated IDs. Keep generated data under compiler-owned construction and publish it frozen. A local function slot is meaningful only with its owning product; cross-generation selection still requires checked publication correspondence. |

Example: `static val X: i32 = compute()` already has a source ID for `X` and a checked
initializer body. Compilation adds `X -> initializer entry` to the executable product;
it need not add a source definition called `$static_init_X`. First access still runs the
initializer, with the existing generation and [reload rules](spec/module-activation.md#lazy-static-activation).

Rust reference (`5f4effd5795`): [definition collection](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_resolve/src/def_collector.rs#L432)
assigns closure identity before MIR; [codegen instances](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_middle/src/ty/instance.rs#L60)
identify shims separately. Borrow the identity split, not Rust's static initialization or a claim
that its definition storage is lock-free.

Acceptance: no writable HIR handle through checked outputs; repeated compilation of the same
checked input does not mutate its source declarations. Sample declared/intrinsic interface
calls, source-free verification, lazy statics and retained closures/Futures across reload.
No implementation authorized here; global lock removal and unrelated cache changes are out of scope.

## Analysis flow and naming review

FA06 replaces the separate stage wrappers with
[`SemanticDb`](../crates/kagari-sema/src/db.rs) and its
[`ProjectView` / `ModuleView`](../crates/kagari-sema/src/db/views.rs) and
[`BodyView`](../crates/kagari-sema/src/db/body.rs). `SourceSnapshot` supplies
written source and its package projection. Follow
[source preparation](../crates/kagari-sema/src/db/source_preparation.rs) and
[declaration assembly](../crates/kagari-sema/src/db/declarations.rs) before
[signatures](../crates/kagari-sema/src/db/signatures.rs) or
[full-module facts](../crates/kagari-sema/src/db/full.rs). A declaration query does
not check signatures or bodies; a selected-body query checks its prerequisites
without checking unrelated function bodies. Recovered diagnostics are not a
compilable project.

The project retains its exact source and lowering; the bounded
[source](../crates/kagari-sema/src/db/source_cache.rs) and
[semantic](../crates/kagari-sema/src/db/semantic_cache.rs) caches do not replace the
view's source-bound facts. Analyzer has one query adapter over `ProjectView`.
The [roadmap](implementation-roadmap.md#fa06-semantic-views-and-in-memory-reuse)
links the checkpoint evidence; remaining preparation costs belong to the
[repository review](review.md#remaining-frontend-preparation-costs).

### Language protocol shapes and member selection (deferred)

For `for x in xs`, two pieces of code must agree on what `next` means:

- When checking the `Iterator` **declaration**, the [semantic shape checker](../crates/kagari-sema/src/language/items/shapes.rs)
  looks up `next` by name and requires it to be the only method, with signature
  `next(self) -> Option<Self::Item>`. The rules for `Item`, the method signature and the
  method count appear in separate matches, making the complete protocol hard to read in one place.
- When [lowering the loop](../crates/kagari-compiler/src/source/lower/stmt.rs), the compiler
  asks for `protocol_method(Protocol::Iterator, 0)`. This [indexes the checked method list](../crates/kagari-compiler/src/source/lower/support.rs);
  it does not scan for `"next"` per `for` or per iteration. Slot `0` means `next` only because
  of the declaration rules above. The concern is keeping those rules and their consumer in sync,
  not the cost of a name search.

**Proposed direction (deferred): one contract per language protocol, one shared validator.**
Compiler code would declare what each language feature requires. The validator would compare that
contract with the actual `TraitSignature` from `.kgr`. The declaration being
checked does not supply its own expected shape. Each required member's spelling and signature
belong together in the contract; the comparison rules should not repeat names such as `"next"`.

The contract describes compiler requirements, not an exact copy of the standard library trait.
For example, `Iterator` requires `next(self) -> Option<Self::Item>` and forbids extra methods;
`Iterable` permits extra methods with default bodies. Adding such a helper to `Iterable` should
require no compiler change. Adding a language protocol expressible with existing rules should
require a contract but no new validation code. Extend the validator only for a new *kind of
requirement*. Ordinary user traits still use ordinary type checking, not compiler-owned contracts.

The contract representation is undecided. Whether lowering should refer to a named operation
instead of a numeric slot remains a separate question.

### Conditional blanket trait implementations

[Blanket trait impls](spec/traits.md#blanket-trait-implementations) now support ordinary
[library conversion forwarding](spec/builtins.md#conversion-protocols). This is separate from
the deferred design of the general language-protocol shape validator above.

### Other stable Rust `impl` differences (not conversion prerequisites)

These are separate design questions, not a Rust parity checklist. GC affects receiver and
lifetime semantics; it does not decide whether constants, async methods or opaque types are useful.

| Feature | Kagari today | Direction to evaluate |
| --- | --- | --- |
| Inherent associated constants | The [impl grammar](kagari.ebnf) admits `impl Limits { pub const MAX: i32 = 3; }`. | Uses existing scalar const evaluation, not static mutable storage. |
| More general `where` predicates | Function predicates can constrain an applied type; that is distinct from allowing a trailing clause on struct, enum or trait headers. | See the [stable Rust comparison](syntax-coverage.md#comparison-with-stable-rust-syntax) for the checked `Box<T>: Marker` example and the header gap. |
| Const generic parameters | Impl binders are types, not values such as `const N: usize`. | Independent type-system feature, not excluded by GC. Revisit for a use case where the value must distinguish types, such as matrix dimensions. |
| Lifetime parameters, borrowed receivers and `unsafe impl` | Scripts use `self`; Rust host loans and their validation stay at the host boundary. | Do not import Rust's lifetime/aliasing model or let script impls assert unchecked host invariants. |
| Async trait methods | Inherent methods may be async; [general async trait methods](spec/syntax.md#async-syntax) are not supported. | Separate candidate. Specify how `async fn` in a trait relates to its `Future<T>` call result, including interface calls and retained futures across reload. |
| `impl Trait` in type position | Kagari has named generic parameters and interface values, not Rust's anonymous parameter or opaque return syntax. | A parameter `x: impl Read` is largely shorthand for a fresh `T: Read`. A return `-> impl Read` hides one concrete type chosen by the function; an interface value is not the same promise. Evaluate the two separately. |

## Generic substitution and trait resolution

**Status: architecture research and proposal; no implementation authorized.** This review is about
HIR semantic ownership, not Rust feature parity or a new generic-instance planner. Current behavior
remains owned by the [trait spec](spec/traits.md) and [HIR architecture](architecture/hir.md).

### Current flow and reading order

```text
Declaration checking -> binders, signatures, GenericBounds, impl contracts
                                      |
Call + expected type -> infer a substitution for this use
                                      |
                 instantiate signature and obligations
                             /                  \
             normalize projected types      prove trait obligations
                             \                  /
                      check operands and publish ResolvedCall
                                      |
                compiler: apply enclosing instance arguments and materialize
```

The middle is a dependency sketch, not a single pass. During inference, argument/result context
and known associated outputs can already require normalization. The final check still has to prove
obligations and compare operand types; inference success is not proof.

| Read in this order | What to look for |
| --- | --- |
| [Binder identity and substitution](../crates/kagari-sema/src/types.rs#L14), `TyExt::substitute` | `TypeSubstitution` binds `(declaring owner, position)` and owner-qualified `Self` separately. One substitution is simultaneous: `(A, B)` with `A -> B, B -> i32` becomes `(B, i32)`. The inserted `B` is not revisited. No trait lookup. |
| [Constraint lowering](../crates/kagari-sema/src/typeck/constraints.rs), [call inference](../crates/kagari-sema/src/typeck/body/calls.rs), [body solving](../crates/kagari-sema/src/typeck/body/solving.rs) | `GenericBounds` maps semantic subject types to applied trait requirements. Call inference gathers binder substitutions from explicit arguments, expected result and argument expressions. The body solver separately owns temporary `TyKind::Infer` variables and defaults. |
| [`qualified_projection` and `normalize`](../crates/kagari-sema/src/typeck/associated.rs), [projection policies](../crates/kagari-sema/src/aggregates/implementations/projections.rs) | Syntax resolution identifies the associated member and can discharge a known equality early. Later normalization walks child types and can use the qualifier's equality, caller assumptions or receiver interface evidence, depending on the policy. |
| [`RootSearch`](../crates/kagari-sema/src/aggregates/implementations/search.rs) and [`TraitSolver`](../crates/kagari-sema/src/typeck/trait_solver.rs) | Exact search binds receiver and trait inputs, proves substituted bounds, then compares requested outputs. The root owns assumptions, cancellation and limits; the body checker memoizes eligible roots only. |
| [Checked call facts](../crates/kagari-sema/src/typeck/table.rs#L87), [compiler instance planning](../crates/kagari-compiler/src/source/lower/instances/calls.rs) | `ResolvedCall` retains the selected declaration/member, applied signature and ordered type arguments. Those arguments can still name enclosing binders. The compiler applies a concrete instance and picks its execution form; it does not infer source arguments again. |

For `fn get<T: Family<Item = i32>>(x: T) -> <T as Family>::Item { x.item() }`,
`T` stays generic. The `where`/inline environment already proves the `Item` equality, so no concrete
impl is needed to determine the result. For `T: Family` alone, a checked signature may keep a
symbolic projection; a concrete use can later select an impl and reduce it. For
`<Wrap<i32> as Family>::Item<bool>` with `impl<T> Family for Wrap<T>` and `type Item<U> = (T, U)`,
matching the impl binds `T = i32`; applying the member binds `U = bool`; the output is `(i32, bool)`.
These are separate substitutions, neither of which proves the impl's bounds.

### Findings to verify before changing behavior

| Finding | Code evidence and consequence |
| --- | --- |
| Equality ownership is hard to trace | `qualified_projection` can replace its local qualifier with the matching caller bound and reduce immediately. Other routes carry equalities on `Projection.interface`, on the interface value, or in search assumptions. The same source expression does not necessarily reach all consumers in the same representation. |
| Normalization and proof have different impl-selection rules | `normalize_type`'s ordinary fallback calls [`match_implementation`](../crates/kagari-sema/src/typeck/table.rs#L780), which matches headers and compares substituted associated equalities but does not itself prove candidate impl bounds. `normalize_for_search` uses `explicit_applications` and proves those bounds. Thus two locally similar lookups have different guarantees; audit callers before classifying any divergence as a language bug. |
| Protocol logic overlaps general lookup | `normalize_type` tries primitive/iteration outputs before its interface and impl branches. [`iteration_outputs`](../crates/kagari-sema/src/language/semantics.rs#L407) can itself search parent interfaces and explicit impls, then reenter `normalize_type` with an `Iterator` projection. The interface branch can return `None` without reaching the ordinary impl scan. These are not four independent fallback providers; do not move branches purely for readability. |
| The two walks have different failure contracts | `associated::normalize` uses its own node/depth limits and an `Option` lookup. The bounded count path now propagates protocol search errors under the caller budget. Separate normalization callbacks and [declared native selection](../crates/kagari-sema/src/aggregates/native.rs) still need a caller-context audit: native selection uses fixed limits and a default token, then converts search errors to `None`. A symbolic projection, ambiguity and exhaustion/cancellation must not become interchangeable at a checked boundary. |

Ordinary and inherent calls now share one finalized `AppliedCallSignature`
between operand validation and fact recording. This does not remove compiler
substitution limits or source-free validation. See the
[body-checker query boundary](architecture/hir.md#query-work-reuse-and-publication).

### Rust reference and the part to borrow

Reviewed the local rustc checkout at
[`5f4effd579500175af844241eb179e756190f1e7`](https://github.com/rust-lang/rust/commit/5f4effd579500175af844241eb179e756190f1e7).
[`EarlyBinder::instantiate`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_type_ir/src/binder.rs#L652)
returns `Unnormalized`: substitution does not solve the resulting type.
[`AliasTy`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_type_ir/src/ty/alias.rs#L21)
represents a projection by member identity and ordered `Self`, trait and member arguments.
[`ParamEnv`](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_middle/src/ty/mod.rs#L1018)
retains caller clauses separately; a trait object can still own its own associated equalities.
The [next solver](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_next_trait_solver/src/solve/normalizes_to.rs)
solves `NormalizesTo` under that environment. It matches an assumption or applicable impl,
proves obligations and instantiates the output. The [old solver](https://github.com/rust-lang/rust/blob/5f4effd579500175af844241eb179e756190f1e7/compiler/rustc_trait_selection/src/traits/project.rs)
also separates candidate assembly and confirmation; its candidate precedence is not the next
solver's contract. Borrow the separation of substitution, question, assumptions and proof.
Do not import Rust lifetime universes, specialization, canonical query caches or cycle semantics.

### Proposed Kagari architecture

```text
Type checking / compiler specialization
    |-- infer arguments when needed (HIR only)
    |-- instantiate known binders and Self (pure transform)
    `-- request a trait proof or normalize a type
         |
         +-- normalize: walk child types; ask to solve each projection; replace proven results
         `-- trait resolution: one implementation-applicability path
              reads caller evidence + interface view + language rules + impl catalog
              owns search limits, cancellation and active goals
```

Suggested internal data boundaries, not final Rust APIs:

```text
ProjectionKey { receiver, trait_def, trait_args, member, member_args }
ProjectionRequest { key: ProjectionKey, required_equalities }
ResolutionContext { definitions, caller_bounds, catalog, cancel, limits }
SearchState { active_goals, remaining_work }
ProjectionAnswer = Known(Ty) | Deferred
// No solution, conflicting/ambiguous evidence, cancellation and resource failure
// are distinct outcomes; callers decide which to diagnose at their boundary.
```

- **Keep `TypeSubstitution` pure.** `resolve` or `normalize` should never be a hidden side effect
  of `instantiate`. Keep the HIR body's inference workspace separate, and preserve bounded
  substitution during compiler materialization.
- **Separate requirements from evidence.** The qualifier may require an explicit equality;
  it cannot prove itself. A caller bound is scoped evidence, not a property of the projection
  key. Interface values keep their own equalities and inherited interface surface. The initial
  change can derive the request from the existing `Projection`; only consider changing `Ty`'s projection representation
  after auditing every retained projection and its environment across signatures, snapshots and
  compiler specialization. Keep member identity and full applied trait arguments in lookup.
- **Reuse exact applicability**, rather than routing proof through the current best-effort
  fallback or building a new solver. Match inputs, prove substituted bounds, then compute
  the associated result (including GAT arguments). Check required output equalities against
  results; never infer impl binders from the requested associated output. Source recovery may
  preserve a deferred type; executable use must not treat a deferred answer as proof.
- **Give protocol rules a named owner.** Primitive outputs and derived `Iterator -> Iterable`
  supply explicit evidence under the same search state. Preserve the distinction between a
  concrete `Iter` output and the erased interface view; settle precedence against explicit
  impls and inherited outputs with tests, not branch position. No new general protocol-shape
  framework is implied by this review.
- **Preserve the checked handoff.** The compiler consumes checked calls and specializes them
  under retained assumptions; it does not repeat name lookup or body inference. The independent
  [source-free proof path](../crates/kagari-exec/src/exec_types/proofs/normalize.rs) continues
  to validate contracts without HIR. Compare behavior at that boundary rather than introduce
  an executable-to-frontend dependency. No performance claim or new cache is proposed.

### Review and migration order

1. **Classify callers before editing.** Mark inference hints/recovery, signature normalization,
   exact bound proof and concrete specialization. Trace a conditional impl whose header matches
   but whose bound fails, an inherited interface equality, and explicit versus derived iteration.
   Compare both HIR routes on the same inputs; a source bug requires a witness at its owner.
2. **Consolidate lookup rules before changing storage.** Keep the existing representation, pass
   the current environment through normalization, and give proof and normalization a shared
   candidate/applicability path and search state. Preserve existing bounds, cycles, work limits
   and cancellation. Reuse one finalized applied signature where facts and validation agree.
3. **Review representation after the lookup change.** Only remove copied environment equalities
   from projections when generic signatures, inheritance and specialization can recover the same
   evidence without redoing source analysis. Leave wider `Ty`/ABI or language changes out.

Prefer extending existing [generic inference](../crates/kagari-sema/src/analysis/tests/generic_type/context.rs),
[GAT](../crates/kagari-sema/src/analysis/tests/gat.rs), [trait proof](../crates/kagari-sema/src/tests/typeck/traits.rs)
and [compiler handoff](../crates/kagari-compiler/src/source/elaborate/tests.rs) scenarios. Verify exact
result/target or error kind for conditional bounds, receiver and trait-argument distinctions, inherited
outputs, GAT inputs, explicit/derived iteration, ambiguous/cyclic/limited search and cancellation;
include one source-free contract regression. This is a proposed validation set, not test results.

## LoweredModule boundary remediation

[Native input implementation](architecture/hir.md#native-declaration-inputs-and-origins) uses
binding-free HIR lowered from authored source for both tooling and compilation.
`LoweredModule` owns the retained source and module; the lowering's source maps
retain item and body origins. The graph derives import scopes from the captured
source and package projection, not registration attachments. Admission checks independent executable evidence; Runtime matches
actual implementations. The [boundary contracts](native-model-design.md#9-frontend-and-linking-boundary-remediation)
describe the owners and preserved validations. Broader provider/prebuild products stay deferred.

## Deferred HIR reverse lookup

HIR IDs select records and their origins directly. A general span-to-node query would return
candidates, since distinct records can cover the same range. Existing editor indexes are
derived by the analyzer from the matching source and semantic facts. The cross-edit body and
signature remapping scans are removed; they are not part of this follow-up.

The [selected-body route](../crates/kagari-sema/src/db/body.rs) already resolves a
known `DefinitionId` through the module
[declaration inventory](../crates/kagari-sema/src/declarations.rs). That is not a
span-to-node index. No additional lookup or storage migration is selected.

## HIR visibility follow-up

Origin validation follows the owner and source identity carried by each record.
It does not follow from equality of declaration names. The remaining visibility candidates are separate from the origin fix:

- **Internal helpers:** review visibility of Sema-only `ModuleSignatures` helpers
  (`type_bounds` and `statics`) separately from the body-signature reads used by
  compiler lowering.
- **ID construction:** make plain local HIR ID constructors crate-visible after moving
  the analyzer test from `StructId::new(0)` to the ID of the actual lowered declaration.
  Keep public ID types and accessors. Plain IDs still require the matching module.
- **Coupled storage:** keep `LoweredModule` source and module together. Give
  consumers shared access to `Module` declaration slices and node lookup, not writable
  vectors or independent replacement of `HirNodes`. Keep record origins/name ranges,
  IDs, binder lists and body/initializer roots writable only on the construction side.
  Check `DeclarationHeaders` and its binder access when migrating these readers.
- **Published analysis:** the unified views expose signatures and body queries,
  but `AnalyzedModule` still has external fact readers. Audit actual readers before
  restricting fields; keep checked admission and owner-scoped body access intact.
  Public read-only enums and ID accessors do not require a replacement model.

Confirm the changes against compiler, analyzer, lint, SDK examples and benchmarks;
workspace-only caller evidence does not establish downstream compatibility. Do not add
mutable accessors or another HIR model just to preserve field access.

## Native model

Phases 1–3 remove the registration-dependent frontend split, dedicated default recipes and mixed
HIR type/storage classification. Implementation is not all-green acceptance: the
[roadmap](implementation-roadmap.md#native-model-replacement) retains known baseline failures and
local/CI limits. The [boundary contracts](native-model-design.md#9-frontend-and-linking-boundary-remediation)
record implemented ownership alongside explicitly deferred whole-stack discussion, not a second queue.

- Ordinary HIR declares Required/Script/Native functions, fields, methods/associated functions
  and trait impls. Rust implementation code stays outside HIR; no general trait receiver loans.
- Compilation and analyzer lower authored `.kgr` with the selected package edges. The editor
  reads exported documents with exact navigation origins; export does not generate or rewrite
  declarations. Runtime-only structured registration does not enter HIR.
- Native field names/types, var/val and ordinary child-object handles are frontend requirements.
  New Rust field adapters/execution are deferred after scope narrowing, not implied by type checks.
- 9G removes script reference wrappers. Neither same-named user types nor ordinary
  Native declarations gain borrowing, projection or forwarding. Independent Host
  path and Opaque loan contracts remain.
- Ordinary Script definitions/calls replace dedicated NativeDefault recipes; language constructor
  interpretation is separate from Native declarations and execution storage. Binding checks belong
  at linking, not HIR. Existing defaults, Host safety and executable validation remain.
  No new prebuild producer or generalized registration framework was required.
- The design retains future library/provider/build/cache and directory-refresh discussion as
  explicitly deferred direction, not current acceptance.

[Replacement boundaries](native-model-design.md#7-replacement-boundaries-and-acceptance) and
[review limits](native-model-design.md#8-review-decisions-and-limits) preserve existing safety
while preventing a HIR cleanup from silently becoming a whole Runtime migration.

## Unified declaration input review

Review of `341662b37` against its parent; numbering matches the discussion. Items 1–2 no
longer apply after replacing the structured frontend and renderer. Item 3 was fixed in the
language. The remaining findings were traced in code, not confirmed by execution in the
original review; the input replacement does not close them.

### Reproduced: publishing the script interface

1. **P1 — Private defining path in a published signature: resolved by replacement.** The old
   renderer could spell `exact::api::Exposed` as `exact::api::hidden::Secret`, inaccessible to
   the editor. The [SDK exporter](../crates/kagari/src/declaration_export.rs) copies authored
   source; it does not choose a defining path for a type, call, or `pub use` target. Ordinary
   resolution checks the written name in its namespace and still enforces visibility.
2. **P1 — Generated binder captures a nominal type: resolved by replacement.** The old
   renderer could write `pick<T>(x: T, y: T) -> T` when only `y` was generic. The author now
   writes the intended `pick<T>(x: self::T, y: T) -> self::T`, and the exporter preserves the
   spelling. This removes generated capture, not ordinary source shadowing.
3. **P2 — Trailing `where` on structs: fixed in syntax and checking.** `struct Wrap<T> where
   T: Marker {}` is valid [authored syntax](spec/syntax.md) and the bound is checked. Deleting
   the renderer did not itself fix this gap.

### Code-traced: compiler, runtime and editor behavior

4. **P2 — Writing a script field after a Host read fails lowering.** If `player.child` returns
   a shared script `Child`, `val c = player.child; c.hp = 1` works, but
   [place lowering](../crates/kagari-compiler/src/source/lower/place.rs) rejects `player.child.hp = 1`.
   Both forms should read the Host field once and mutate `Child.hp`; neither replaces `player.child`.
5. **P2 — An impl header can make an identical method bound appear different.** For a trait
   method requiring `T: Marker`, repeat that bound on the method of `impl<T: Marker>`.
   [Method comparison](../crates/kagari-sema/src/typeck/check.rs) subtracts inherited bounds on
   each side separately, leaving the predicate on the trait side only. Check that this impl is
   accepted while a genuinely stronger method requirement is rejected. The CLI probe timed out
   during build; it did not produce a diagnostic.
The next three findings describe the original registration and loader paths.
Recheck applicability against [closed provider registration](native-registration.md)
before treating them as defects in Compact.

6. **P2 — Rust trait implementations must copy positional parameter names.** For trait method
   `get(self, amount: i32)`, naming the argument `delta` in the registered impl changes no call.
   [Source checking](../crates/kagari-sema/src/typeck/check.rs) does not require ordinary
   parameter names to match, so the old frontend discrepancy is gone for authored inputs.
   The [Runtime-only registration path](../crates/kagari-exec/src/declarations/module/implementation.rs)
   still compares the entire `FnDecl`, including the name; that part remains open.
7. **P2 — A pinned public trait can disappear from its owner unnoticed.** Install a provider
   that pins `Marker`, then load the defining module without the importer. The [existing test](https://github.com/kagari-lang/kagari/blob/9acc3b9c53863aa7f026a4e12cea0a3429a50978/crates/kagari-runtime/src/native/registry/tests.rs)
   covers making `Marker` private. Deleting or renaming it instead leaves no matching entry for
   the [loader](https://github.com/kagari-lang/kagari/blob/9acc3b9c53863aa7f026a4e12cea0a3429a50978/crates/kagari-runtime/src/native/registry/dependencies.rs) to inspect. Both
   changes should be rejected before the module is published.
8. **P2 — A Host-valued path setter has no usable argument.** For writable `Player.partner: Player`,
   the [declaration check](https://github.com/kagari-lang/kagari/blob/7e4d5f8a85a5268ea0830fe545262165860b4ea2/crates/kagari-exec/src/declarations/path/operation.rs) accepts
   `set_partner(self: Player, rhs: Player)`. The [runtime setter](https://github.com/kagari-lang/kagari/blob/9acc3b9c53863aa7f026a4e12cea0a3429a50978/crates/kagari-runtime/src/host/path_calls.rs)
   requires a heap-storable RHS before calling the adapter, which excludes even a live Host root.
   Decide whether this operation is supported: accept a valid handle under the Host contract or
   reject the declaration before publishing the callable.
9. **P2 — Save then close can restore stale text for other files.** Open disk version `v1`,
   change and save `v2`, then close the buffer. The [editor workspace](../crates/kagari-analyzer/src/workspace.rs)
   captured `v1` at open and only removes the overlay at close. A fresh analysis of an importing
   file should see saved `v2`; closing *without* saving should still reveal `v1`. Neither action
   should change a previously retained snapshot.
