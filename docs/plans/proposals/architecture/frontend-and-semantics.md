# 02 · Frontend, Sema and tools

## Status and links

**Candidate design, not shipped behavior or scheduled work.** Baseline `abde5a652`.
[Overview](../architecture-overview.md) · [HIR and Sema](../../../architecture/hir.md) ·
[Traits](../../../spec/traits.md) · [Recovery](../../../spec/error-reporting.md#diagnostic-recovery-and-collection) ·
[Editor](../../../architecture/lsp.md#progressive-editing) · [Incremental compilation](../../incremental-compilation.md).

**First delivery question:** can a checked answer outlive a failed executable
projection? Hand persistent retry orchestration to [05](build-and-incremental.md) /
[Topic 7](../ten-million-loc-build-scale.md). In Topic 6
([converged plan](../frontend-sema-lsp.md)), prioritize the three reproduced P0
correctness fixes (iterative flat chains, `constrain_declared_bound`
disjoint-head probing and HIR-owner caller bounds for default-method `Self`),
followed by P1a method classification and P1b `AnyTrait(H)` resident reads. No
combined solver or cache replacement.

## Goal and non-goals

Suppose `Read` and `Inspect` are in scope and both declare `read`. Today only
`Read` applies to `Packet`. Adding `Inspect for Packet` can make `p.read()`
ambiguous without touching the caller, winner or signature. Adding it for `Job`
should not by itself force every `Packet` consumer through body checking. While
editing `p.`, show only defensible choices, not the last build's winner.

Preserve contextual callbacks, generic methods, associated families, blanket
impls, interface conversions, diagnostic order and once-only evaluation facts.
No new syntax, precedence, implicit conversions, executable evidence, persistent
format, project-size limit or promise of one pass per body. A fast editor answer
need not check the whole program; a compiler cannot admit a partial answer.

## Key decisions and invariants

### 1. Keep the stages and the owners of their evidence

| Lifetime | Owner and retained facts | Boundary |
| --- | --- | --- |
| Acquisition / document revision | Package selects dependencies; Source owns overlays, immutable files and coordinates. Syntax preserves trivia and [unparsed suffixes](../../../../crates/kagari-syntax/src/tests/limits.rs). | One physical document may supply multiple logical modules. A lexical hit only identifies a candidate. |
| Lowering / namespace catalog | HIR owns nodes, source maps, declaration addresses and import decisions. | [SourceUnit::matches](../../../../crates/kagari-hir/src/imports.rs) checks catalog membership, file, revision and arena. A surviving name cannot index a new arena. |
| Project view | Sema resolves declarations, signatures, constants, active catalog and coherence. [Selected bodies](../../../../crates/kagari-sema/src/db/body.rs) need their prerequisites, not all neighbors. | Retained views keep their own maps. Rebind detached facts against current owners and lexical resolution or miss. |
| Body / request | Sema owns assumptions, inference, selected operations and recovery. Analyzer owns cursor routing, display and versioned edits. | Drop trial tables, substitutions, proof memo and query scratch at last use. Publish only completed work for the matching context and revision. |
| Program | Sema admits the [checked closure](../../../../crates/kagari-sema/src/compile_input/program.rs); [03](compiler-and-mir.md) specializes checked applications. | Neither navigation nor a reusable module verdict supplies a body, witness or provider binding. |

[Staged queries](../../../../crates/kagari-analyzer/src/query_tests/staged.rs) resolve `Box`
in `Box<Missing>` without resolving `Missing` or checking the following body.
[BodyEligibility](../../../../crates/kagari-sema/src/analysis/eligibility.rs) survives a
neighbor's body error, not a shared signature error, even with zero diagnostics
retained. Keep formatting syntax-only, lint policy downstream of eligibility and
reflection over declarations. Do not merge authored, imported and checked rows
just because they share names. Share immutable payloads only where measured;
retain membership and access checks. [01](identity-and-types.md) owns type and
binder identity; [13](host-and-sdk.md) must preserve provider origins and routes.
Never give Sema executable callbacks or infer Host rights from a type flag.

### 2. Classify a method name once, not a call twice

[Analyzer](../../../../crates/kagari-analyzer/src/methods.rs) and [call checking](../../../../crates/kagari-sema/src/typeck/body/methods.rs)
already use [MemberQuery](../../../../crates/kagari-sema/src/typeck/members.rs). But
`method_bounds` scans spans for the shortest enclosing function and expands its
bounds. [function_bounds](../../../../crates/kagari-sema/src/typeck/check/body_bounds.rs)
also supplies the owning trait on lexical `Self`. `inherent_items` and
`collect_trait_methods` independently reconstruct claims and ambiguity. Replace
those decisions, not the two consumers' different questions.

Candidate Sema interface (logical records, not a new retained index):

```text
MemberSite<'view> = matched module + body owner + importer + resolved imports
                   + receiver + prepared caller scope + active catalog
Probe             = Named(label) | Surface
Group(label)      = inherent claims | scoped trait pairs + pending arities | vacant
Pair              = method definition × applied interface
Choice            = absent | blocked | ambiguous | needs call | unique signature
```

- Resolve the receiver occurrence to its HIR owner in the matching view. Use the
  checker's [scope preparation](../../../../crates/kagari-sema/src/typeck/trait_solver.rs)
  for that owner, including default `Self`, impl parameters and local function
  ancestry. Closures use their lexical environment. Do not inherit an enclosing
  function's bounds by proximity. If ownership or expansion fails, withhold the
  dependent answer. Keep cancellation and exhaustion distinct from absence.
- `Named` visits just the requested label within the searched buckets; `Surface`
  groups labels in one walk. Borrow headers; keep substitutions local. Route
  checked reads through the existing recorder, including complete inherent
  buckets on early exit. Do not materialize all completions for a call.
- Test visibility, instance `self` and receiver substitution first. Count matching
  inherent declarations and retain possible matches on partial receivers. Two
  matches conflict; a possible competitor can defer even a universal match.
  A claimed name whose method bound fails stays claimed. A private, inaccessible
  declaration alone is not a claim. Only an unclaimed name falls through.
- [Discover interfaces](../../../../crates/kagari-sema/src/aggregates/relationships.rs)
  with assumptions, refinements, blanket and intrinsic rules. Apply
  `MethodTraitScope` (including `_` imports, protocols and receiver bounds).
  Merge repeated paths to the **same pair**, not distinct applications of one
  trait. Preserve candidates needing more inputs. Count competing pairs before
  filtering method-specific bounds; do not rank an ambiguity away.
- Let [calls](../../../../crates/kagari-sema/src/typeck/body/trait_calls.rs) refine groups
  with expected results and prior argument facts **before** deciding uniqueness.
  A generic impl invisible to receiver-only discovery may now apply. Never type
  a closure or literal against a speculative winner. Keep index/key and operator
  disambiguation, explicit trait/static paths, arity diagnostics, proof, coercion
  and final call recording in the checker. A group is not a selected call.
- For `Vec<_>` use rigid owner parameters only for discovery. Check known parts,
  restore actual arguments even in nested results and never assume `Ord` to
  offer `sort`. A hole proves nothing, but [ordinary impl search](../../../../crates/kagari-sema/src/aggregates/implementations.rs)
  can prove `T: Mark` for the rigid parameter of `H<_>` via `impl<T> Mark for T`.
  That makes `impl<T: Mark> Read for H<T>` available; `Mark for Job` alone does
  not. An unknown receiver has no such surface. A recovered unique call template
  stays in the signature-help slot, never dispatch, navigation, import authorization
  or persistent facts. Still check independent arguments.
- Analyzer consumes groups, not solver state. Keep redaction, docs, ranking,
  snippets, override versus default origins and edit safety there. Evaluate each
  missing trait separately against prior claims. [The Lens case](../../../../crates/kagari-analyzer/src/methods/tests.rs)
  requires the extra package already participating; an import cannot silently
  change the checked impl set. No global workspace search as a proof of scope.

### 3. Record the question even if the answer is empty

**Build retry.** [100k observations](../../../performance/architecture/delivery.md#same-edit-three-different-amounts-of-reuse): single and split
private edits both emitted one function per client but checked 5,312 vs 924 bodies.
[Sibling retry](../../../performance/architecture/projection.md#100k) checked 3,336 then 5,312. The counts do not
identify which calls have reusable answers. Test [05's frozen retry input](build-and-incremental.md#2-who-owns-a-key-and-what-invalidates-its-answer)
with the existing [body checker](../../../../crates/kagari-sema/src/typeck/check.rs), **not** a new query graph.

1. Build the full view's membership, lexical resolution, shared signatures,
   constants, coherence and eligibility. A completed clean body from a failed
   attempt is only a candidate. Require the same semantic domain, definition,
   enclosing content and effective contract including parameter order. Keep
   [direct_key](../../../../crates/kagari-sema/src/typeck/check/body_memo.rs) restricted to its simple subset. Even an unused
   binding can now collide with a constructor. Retain the wider workspace and
   constant key for incomplete families; a discarded recording is not empty.
2. For encoded candidates use `DiskBody::restore`: [validate](../../../../crates/kagari-sema/src/typeck/queries.rs) distinct reads
   in first-use order **before** decoding facts. Include [absent definitions and
   whole inherent buckets](../../../../crates/kagari-sema/src/typeck/queries/tests.rs), not just the selected method. Stop at the
   first difference; never force the obsolete suffix. Require valid, diagnostic-free
   facts, current names, owners and successful binding. Promote the exact validated
   payload, never a second lookup by key. If no candidate passes, recompute with
   new reads even on equal results. Cancellation is not a miss.
3. Never replay projected errors. Exclude diagnostic-bearing bodies from retry
   frames. Resident hits require matching owner bytes and relative geometry;
   reproject primary and related sites or miss. Checking suppresses dependent
   conclusions, not independent conflicts. [Module analysis](../../../../crates/kagari-sema/src/db/full.rs) removes duplicate
   parser-gap errors, caps semantic diagnostics per module, marks overflow, then
   attaches parser diagnostics. Validity precedes truncation, even at limit zero.
4. [Program checking](../../../../crates/kagari-sema/src/program.rs) collects errors in logical module order, physical
   errors once per origin/revision before that member's semantic errors, not worker
   completion order. [CLI build](../../../../crates/kagari-cli/src/project.rs) classifies primary error owners before display
   limits: only dependency errors → incomplete + `KG_BLOCKED`; any root or unknown
   owner → failed, even with supplier errors. Related labels do not decide this.

**Separate resident experiment:** change what the reader records.
[CatalogView](../../../../crates/kagari-sema/src/aggregates/candidates.rs) already merges
exact and wildcard receiver rows across traits. But `receiver_implementations`
calls `require_all_candidates`, discarding the entire module trace. The
[bucket test](../../../../crates/kagari-sema/src/aggregates/candidates/tests.rs) explains why:
a new trait can contribute its first row. Recording the previous traits cannot
cover that. Recording the receiver **across all traits** can, for a stable head.

Extend `CandidateReads`, not the body memo. Use a deduplicated set of cross-trait
heads beside today's trait map. Keep `None` for *no usable trace*, distinct from
an empty complete trace. A head is an outer constructor, not an applied type.

| Question | Read before iteration | Invalidate on either side of a changed header |
| --- | --- | --- |
| Named trait `T`, stable `H` | `Named(T,H)` | `T` at `H` or any wildcard of `T` |
| Named trait, no safe head | `Named(T,All)` | Any change to `T` |
| Receiver discovery, stable `H` | `AnyTrait(H)` | Any trait at `H` or **any** wildcard |
| Unclassified cross-trait search, unsupported recovery or incomplete trace | Discard trace, never restart it halfway through the module | Recheck on candidate edit |

1. Preserve the existing [capture restrictions](../../../../crates/kagari-sema/src/db/signatures/body_environment.rs):
   no retained signatures, local/imported constant dependencies or disk session;
   require enabled body reuse. Carry the trace through signature preparation and
   [full module checking](../../../../crates/kagari-sema/src/db/full.rs), not a hover.
   Union all bodies, normalizations, failed probes and recursive obligations.
   `Wrap<Job>` reads `AnyTrait(Wrap)` and may also read `Named(Mark,Job)`.
   Missing `Mark` is as important as a successful proof. A memo hit must already
   be covered by that trace, contribute its reads or disable narrowing.
2. Start only with closed, stable receivers on the existing discovery iterator.
   Keep the active module filter, canonical merge order and cancellation polls.
   **Do not** change which rows an open receiver visits to implement invalidation.
   Keep broad fallback for global enumeration, untraced [resident rebinds](../../../../crates/kagari-sema/src/typeck/check.rs)
   and `implementation_signature` by ID. Even [instantiating a selection](../../../../crates/kagari-sema/src/aggregates/implementations/search.rs)
   can take the last path. Count lost traces by cause before extending coverage;
   weakening only one guard may save no real work.
3. Publish immutable positive or negative dependencies with completed module
   evidence after a cancellation check. Keep no borrowed rows or old source maps
   in the trace. On optional capture pressure discard it; required work continues.
   No global reverse index. Release evidence with its last retaining view.
4. Keep the [single-impl edit fence](../../../../crates/kagari-sema/src/db/edits/candidates.rs).
   Require unchanged participation, scope, provider inputs, settings and other
   lowerings. Rebuild valid shared signatures and check [coherence](../../../spec/traits.md#coherence-guidance)
   even for unused siblings. Overlap ignores currently failing bounds. Dirty the
   edited owner. Compare **both** catalogs by ID and full header including changed
   targets, bounds, derived and renumbered entries. Project removed and added
   sides into named and cross-trait change sets, including wildcard transitions.
5. Intersect each eligible consumer's reads with those sets. Recheck on a hit or
   missing trace; otherwise reuse only the existing verdict evidence. Publish
   **new reads even on an equal recomputed answer**: absent → conditional but
   still absent → add `Mark for Job`. Keeping the first trace misses the last
   edit. Current comparison still visits both catalogs and consumer modules;
   fewer body checks do not make the whole edit proportional to changed headers.

Keep the text fence. In the [glob regression](../../../../crates/kagari-sema/src/program/root/tests.rs), removing an
impl joins `pub fn pick` to a line comment. A header diff cannot prove unchanged
non-impl inventory, token ownership, attributes, imports, extents or recovery.
Fall back on unsupported edits, including inline/copied sources.

This module trace cannot narrow disk keys, validate a projected program or
replace independent supplier admission. Keep its cost out of the retry trial.

### 4. Narrow inference without changing the meaning of proof

[constrain_declared_bound](../../../../crates/kagari-sema/src/typeck/body/solving.rs) first
tries `trait_bounds_for` for the requested trait, **not just caller assumptions**.
Absent a unique compatible result it follows nested obligations. Each scan uses
`declared_trait_implementations` without a receiver, recording a whole-trait read
when tracked. It returns after 4,096 checks across that traversal and skips depth
64. These are not limits on solver rounds. Disjoint rows suppress useful hints
in practice (reproduced at 4,096 unrelated `Accept` impls and 2,047 on nested
2-scan obligations, producing `E0225 + E0224`); this is upgraded to **P0** in
the [converged Topic 6 plan](../frontend-sema-lsp.md#1-p0-correctness-fixes-reproduced-in-live-code).

[Proof search](../../../performance/scale/source-analysis.md#trait-search) already uses
receiver and first-input buckets. [rustc's `for_each_relevant_impl`](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L167)
also separates blankets and simplified self types, but explicitly notes the
whole-trait incremental dependency. Borrow the disjointness test, not Rust's
parameter rigidity, iteration order or dependency granularity.

- Add an inference-specific probe to the existing catalog. Deep-resolve current
  bindings; admit a filter only if a mismatch stays distinct under substitution
  and [semantic normalization](../../../../crates/kagari-sema/src/typeck/body/relations.rs).
  Start with rigid projection-free inputs and audited header forms. If skipping
  a row can hide normalization errors, exhaustion or other reads, keep the wide
  path. Do not turn an unresolved projection, numeric hole, invalid interface or
  recovery term into a rigid key. Retain all dependencies used to establish keys.
- Use `trait_candidates` with optional safe heads. Merge the shorter exact plus
  wildcard list, poll, apply visibility and filter the other head. Keep receiver
  plus blanket dependencies even when selecting by first input; unknown receiver
  reads the whole trait. Match both patterns with one substitution per candidate.
  Count every survivor before matching. Only one complete shape after the whole
  scan may contribute equalities and nested obligations. Never commit a prefix.
- Preserve explicit checked search failures. Compare scan-limit transitions
  separately: a hint obtained only by skipping disjoint rows can change typing.
  Require review against an uncapped small-case reference before accepting any
  changed outcome. Keep [proof replay](../../../../crates/kagari-sema/src/typeck/trait_solver/tests.rs)
  scoped by catalog, query kind and caller assumptions; debit checks and depth
  and honor cancellation on hits. No proof by shape or projection inversion.

**Keep** the [direct trial](../../../../crates/kagari-sema/src/typeck/body/direct.rs) and
forced solving control. Fallback revisits the root and clones the entry environment;
[BodyCheckpoint](../../../../crates/kagari-sema/src/typeck/state.rs) holds an optional shared
result and hole map, not an unconditional deep copy. Retry on semantic progress;
apply numeric, propagation and `never` defaults in order with restabilization
before final diagnostics. Only trial a variable-root wake queue if revisits dominate.
Keep source-ordered checking, occurs checks and distinct binder identities.
[CompletionCache](../../../../crates/kagari-sema/src/typeck/completion.rs) needs immutable
inputs and both normal and break exits: a loop consumes a break its body passes
up. Do not cache tentative exits across `Never` changes or raise recursion limits
for flat chains; test iterative traversal separately.

### 5. Share syntax only on an actual miss

[LexicalIndex](../../../../crates/kagari-analyzer/src/lexical_index.rs) skips unchanged
revisions; [FileSummary](../../../../crates/kagari-analyzer/src/lexical_index/summary.rs)
parses independently. [Context preparation](../../../../crates/kagari-analyzer/src/coordinator.rs)
already uses `snapshot_edit`. Count misses, not `1 + N` parses per keystroke.
If duplication matters, let summarization borrow a ready physical parse matching
[SourceCache](../../../../crates/kagari-sema/src/db/source_cache.rs) allocation and options.
Keep only the summary. Do not wait for semantic jobs or hold an extra `Arc`:
[into_source](../../../../crates/kagari-syntax/src/parser.rs) requires exclusive ownership,
equal bytes/options and no diagnostics. Keep standalone parsing for unavailable
contexts. Never pool recovery coordinates by text or publish a superseded job.

## Remaining steps and acceptance

`uv run python benchmarks/tools/architecture_models.py 02` compares `semantic_reads.rs`
with a full scan over 46,080 transitions. A negative `Named(Mark,Job)` without
`AnyTrait` becomes positive on adding universal `Mark`; dropping just the named
wildcard event misses it. With 4,096 distinct heads, one exact addition rechecks
one reader; with a shared head or a competing blanket, all 4,096. Synthetic coherent
catalogs, not measured coverage, inference, multiple bodies per module or timing.

1. **Classification:** compare named and surface groups against existing calls,
   completion and signature help, including competing partial applications,
   private binders, defaults and `_` imports. Check `take((missing, true))` for
   `(i32, i32)` retains both errors and the independent member underline. Require
   unchanged staged work, targets, truncation and UTF-16 edits. Then remove the
   Analyzer span scan and duplicate claim/ambiguity logic, not its edit policy.
2. **Reads:** shadow the new trace against forced fresh roots over shared packages,
   disjoint and dense heads, head moves, blankets, imports, comments, invalid
   headers, recovery and repair. Compare diagnostics, eligibility, checked calls,
   navigation and retained old views. Cancel during search, replay and publish;
   race [provider contexts](../../../../crates/kagari-analyzer/src/tests/protocol_contexts.rs).
   Any stale result rejects narrowing. Replace only the covered discovery fallback
   and update its bucket test; keep all other conservative paths.
3. **Inference:** compare [direct and forced](../../../../crates/kagari-sema/src/typeck/body/direct/tests.rs)
   with reversed declarations, 4,095–4,097 disjoint and surviving rows, blankets,
   GATs, `?` and divergence. [Nested `apply(Ok(42), sink)`](../../../../crates/kagari-sema/src/analysis/tests/generic_type/context.rs)
   must recover `String`; two `Accept` inputs cannot choose by order. Constrain
   callbacks before defaults; never infer [factory `Self`](../../../../crates/kagari-sema/src/tests/typeck/traits.rs)
   by inventory. Reject changed selections, types, effects or unreviewed errors.
4. **Retry:** per supplier and client separate resident, frozen and disk hits,
   read probes, mismatches, failed rebinds and actual checks. With history off,
   require a projected clean scalar reused on fallback and an invalid reader
   recomputed. Compare forced reports, flags, excerpts and counts on shifted sites,
   competing impls, mixed errors, zero limits, repair and a second edit.
5. **Cost:** vary [source lines, modules and functions](../../native-execution.md#large-project-acceptance)
   independently and repeat edits with old views pinned then dropped. Compare
   paired release cold checks, warm edits and p95 hover versus diagnostics.
   Separate catalog diff, `sema.candidate_reused` / `sema.candidate_invalidations`,
   `sema.inference_scans` / `sema.inference_rows`, retries, parse misses, retained
   bytes and peak RSS. Reject extra state without fewer real checks and a repeatable
   latency gain, or with cold/dense regressions beyond noise or unbounded retention.
