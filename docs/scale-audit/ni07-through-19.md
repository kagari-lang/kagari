# Architecture review after NI07 and steps 05–19

[Scale review](README.md) · [Five batches before 20](../implementation-roadmap.md#review-follow-up-before-20) · [Next acceptance](../implementation-roadmap.md#scale-and-sustained-operation)

**Review point** · `95c488f0b..345e23c87` on main, 22 commits.
Source coordinates refer to the end revision. The roadmap tracks the
open work. This review leaves the public contract unchanged.

**Fix the Compact acceptance regression before using 20 to evaluate the
compiler.** Also put the multi-root edit and folded Switch in the quick
controls. Otherwise the order of the build or the shape of a cold
function can dominate results. Keep the installed operation model,
immutable input sharing, bounded worker ownership and independent
admission of external libraries.

| Priority | Where the cost or failure appears | Evidence | Change owner |
| --- | --- | --- | --- |
| High | [Conditional with identical destinations exhausts verification work](#one-destination-two-arms) | Old crate accepts, current crate rejects 617 words | 08 control flow |
| High | [Joint build leaves the second application cold](#the-next-build-of-the-second-application) | 129 checks vs 1 for the same edit, identical forced product | 16–19 compiler sessions |
| High | [Folded Switch retains space for removed blocks](#capacity-after-switch-folding) | 3 live blocks, capacity 4 → 514 | 10 JIT projection |
| High | [External units repeatedly admit overlapping closures](#external-library-admission) | 504 reached-module visits for 60 files, 9 admission passes | 12/17/19 checking and projection |
| Medium | [The scalar MIR record gates a second lowering path](#what-a-mir-hit-buys) | Source and existing timing control. Net gain unresolved | 18 lowering |
| Medium | [Module count changes MIR parallelism](#a-small-module-changes-the-work-unit) | 4 → 2 workers with one extra unused module | 15 optimizer |
| Medium | [Body scheduling repeats package topology](#which-dependencies-still-order-body-checks) | Data dependencies inspected. Current spec requires ordering | 13–14 Sema and tools |
| Medium | [Trait search improvement stops at declaration checking](#trait-declarations-and-lookup) | Source control and derived pair counts | 07 Sema |
| Medium | [Retained inputs and recording outlive their consumers](#ownership-at-the-source-boundary) | CLI capture observed, other costs traced in source | 11–12/16–19 |
| Follow-up | [Final analyses, root maps, Native routing and tests](#other-handoffs) | Code paths, no new speed estimates | NI07/05–10/15 |

## How the costs cross layers

Two review batches covered execution, verification and compiler lifetimes,
then acquisition and packages, parallel work and persisted results. The
cross-layer pass followed the same values into their consumers and
compared independently built products. The Compact pass supplied an
initial lead and stopped early. The cross-layer pass independently
checked the forward solver, reverse consumers, ordered edges and JIT
projection. Watch and GC coverage was selective.

```mermaid
flowchart TD
    A[Captured documents] --> B[Current root and import scopes]
    E[External library pair] -->|check and reconstruct| B
    B --> C[Declarations, signatures and constants]
    R[Retained supplier] -->|rebind to next catalog| C
    C --> D[Body checks still needed]
    C -->|already checked supplier| F[Checked program for this root]
    Q[Prior root query records] -->|validate reads| D
    D --> F
    F -->|detach selected packages| R
    D -->|only recorded or promoted answers| G[Next root generation]
    F --> H[Concrete demands and MIR]
    H --> I[Final module checks and link]
    I --> J[Compact]
    K[Independent bytecode] --> L[Structural and dataflow verification]
    J --> L
    L --> M[Runtime frames and root maps]
    L --> N[JIT projection and offline preparation]
```

Reusing a supplier skips body checking and its normal write to the next
generation. Each root can reuse module results yet rebuild its closure.
The verified graph can expose many ordered arms but require very few
physical JIT blocks. Measure both sides of these handoffs.

## One destination, two arms

**Reproduced regression, 08.** Consider a conditional whose taken edge
targets the very next instruction. The condition is still read. Both
outcomes pass the same post-instruction state to the same destination.

| Same live window, same length per row | Words | Old conditional | Current conditional | Current unconditional |
| --- | ---: | --- | --- | --- |
| 60 jumps | 557 | Pass | Pass | Pass |
| 90 jumps | 587 | Pass | Pass | Pass |
| 120 jumps | 617 | Pass | `Limit("instruction verification work")` | Pass |

Use the [verifier fixture](../../crates/kagari-bytecode/src/verify/tests.rs#L44)
with one Bool parameter, no extra locals, Unit result, ordinary body
and `max_out_scalars = 4096`. For i from 0 through 255 emit
`MoveToOutScalar(a=1+16*i,b=0)`. Follow with N copies of
`JumpIfTrue(condition=0,offset=1)` or `Jump(offset=1)`, then
`ReturnUnit` with a synthetic origin. Pass the product to
`VerifiedCompactProgram::new`. Both cases also passed at N = 0 and 1.

[Control::successors](../../crates/kagari-bytecode/src/verify/flow.rs#L120)
enumerates both arms. [Leader discovery](../../crates/kagari-bytecode/src/verify/flow.rs#L343)
counts two arrivals. [Propagation](../../crates/kagari-bytecode/src/verify/flow.rs#L419)
forks a copy, joins the identical state and forks again at the next
merge. With one initialized page and 256 window pages, the
[fork and join charges](../../crates/kagari-bytecode/src/verify/flow.rs#L180)
alone would require 120 × (257 + 258 + 257) = 92,640 units. The
[body allowance](../../crates/kagari-bytecode/src/verify.rs#L870) is
72,448. The limit exposed unnecessary work.

**Recommendation.** Let control flow supply distinct destinations to
leader discovery, forward transfer and the two predecessor builders
for [suspension](../../crates/kagari-bytecode/src/verify/liveness.rs#L145)
and [local roots](../../crates/kagari-bytecode/src/verify/roots.rs#L136).
Keep ordered edges for execution and [incoming multiplicity](../../crates/kagari-bytecode/src/verify/flow.rs#L684).
Use the existing distinction for [Switch](../../crates/kagari-bytecode/src/verify/structure/control.rs#L163).
A two-arm branch only needs an equality comparison. Avoid a set per block.
Do not globally deduplicate the sealed edge vector or raise the allowance.

Extend existing controls with this case, distinct targets where only one
arm initializes a slot, a real loop header, invalid conditions and taken
versus untaken JIT execution. Keep per-site target validation, dirty
window checks, allocation failures, cancellation and the separate Watch
fallback. This example has no Watch data.

## The next build of the second application

**Reproduced interaction, 16–19.** Two applications depend on the same
`rules` library. A developer builds both once, changes one literal in
`viewer`, then builds only `viewer`. A colleague first built only
`viewer`. They get identical output with very different work.

| First build in an empty store | Subsequent viewer checks | Body hits | MIR hits | Matches forced viewer KAPP |
| --- | ---: | ---: | ---: | --- |
| game + viewer | 129 | 0 | 128 | Yes |
| viewer | 1 | 128 | 128 | Yes |

These are script-session counts. The two edited builds reported 597
and 469 total `sema.body_checks` including providers. Both retained
129 body records after the edit. The first joint build reported one
shared package and 130 script checks across two roots. It did save work
during that build. The regression is in what is available next time.

[PackageRequest](../../crates/kagari/src/engine/source/driver/incremental.rs#L121)
hands the second root checked modules. [ProjectData](../../crates/kagari-sema/src/db/views.rs#L178)
skips files whose checked cells are already populated. This skips both
[restore](../../crates/kagari-sema/src/typeck/check.rs#L825) and
[save](../../crates/kagari-sema/src/typeck/check.rs#L969).
[The next frame](../../crates/kagari-sema/src/db/persistence.rs#L124)
contains only this root's selected records. The root participates in
[session identity](../../crates/kagari/src/engine/source/driver/incremental.rs#L215).
The next standalone invocation has neither the first root's records nor
a live supplier. MIR hits mask the loss if reported alone.

**Recommendation.** Give reusable supplier answers a lifetime independent
of which application encountered them first. First preserve eligible prior
records in the same domain when a shared supplier bypasses checking.
That alone cannot fix a fresh joint build. For that case test recording
the supplier once under its own exact package and dependency selection,
compiler, providers and analysis environment, with consumers validating
their observed answers. Reuse the existing record format and publication
owner where possible. Avoid serializing the full supplier once per root
or accepting another root's opaque session. Keep final product keys,
generic demands, visibility, current locations and publication per root.

Add the two sequences above to the [multi-root controls](../../crates/kagari/src/engine/source/driver/incremental/tests.rs#L121).
Also sample an exact first-root hit, reordered selection and changed
supplier signature. Compare actual body checks, bytes read and written,
and forced products. Count a miss when the dependency proof is incomplete.

## Capacity after Switch folding

**Reproduced regression, 10.** The [block builder](../../crates/kagari-bytecode/src/native/jit.rs#L383)
reserves the size of the original verified graph. A dense integer
[selection](../../crates/kagari-bytecode/src/native/jit.rs#L752) replaces
many of those blocks with values. Instruction vectors shrink but the
outer block vector keeps the original reservation. [Tiered preparation](../../crates/kagari-runtime/src/compact/jit/tier.rs#L453)
moves the body into a [cold input](../../crates/kagari-runtime/src/compact/jit/tier.rs#L290).

| Consecutive cases | Projected blocks | Old capacity | Current capacity |
| ---: | ---: | ---: | ---: |
| 8 | 3 | 4 | 10 |
| 64 | 3 | 4 | 66 |
| 512 | 3 | 4 | 514 |

Use one i32 input and result. Emit a Switch on slot 0 with keys
0 through N−1. Case i has offset 1+2i, loads i+1 into slot 0 and jumps
forward by 2(N−i)−1 words to the common return. Default goes directly
to the return at 1+2N. Measure `blocks.len()` and `capacity()` immediately
after `native::jit::project`. At 72 bytes per block on this build, 510
extra reserved slots cost 36,720 bytes per 512-case body relative to
the old vector. These numbers describe capacity. Process RSS was not measured.

**Recommendation.** Keep original indices in scratch. Finalize the
output vector against actual emitted blocks once at the ownership
transfer. Compare that with growing only on emission. Test dense,
residual and ordinary non-folding graphs, first and warm results,
parallel incoming edges and peak allocation. Avoid switch-specific
reservation heuristics or assertions about an allocator's exact capacity.

## External library admission

**Measured residual cost, 12/17/19.** Step 12 removed unrelated owner
probes. The remaining work is upstream of per-package projection.
The following counters come from the final application process only.

| One-file libraries | Shape | File analyses | Body checks | Reached-module visits | Compiler admissions | Owner probes |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | Both | 53 | 470 | 105 | 2 | 1 |
| 4 | Star | 56 | 473 | 264 | 5 | 4 |
| 4 | Chain | 56 | 473 | 270 | 5 | 4 |
| 8 | Star | 60 | 477 | 476 | 9 | 8 |
| 8 | Chain | 60 | 477 | 504 | 9 | 8 |

[LibraryInputs::verify](../../crates/kagari/src/engine/source/units.rs#L393)
checks each external group in a shared snapshot. The checked cells work.
Each root still builds its own [reachable order and program](../../crates/kagari-sema/src/program.rs#L283).
[Projection](../../crates/kagari/src/engine/source/units.rs#L161) admits
that closure, [walking the modules](../../crates/kagari-sema/src/compile_input/program.rs#L146)
before the [owner filter](../../crates/kagari-compiler/src/source/unit.rs#L102).
At N libraries the chain adds N(N−1)/2 visits over the star for this
shape. The 504 visits do **not** mean 504 body analyses. These counts
do not establish quadratic wall time.

**Recommendation.** In one immutable receiving view, share checked
module-local evidence and group the reprojected records by owner.
Build only the root-specific reachability, visibility, exports and
diagnostics that differ. Start with measuring module visits inside
admission. Avoid retaining a transitive closure per package. A union of
all visible names would grant a supplier access through its consumer.

Keep [external admission](../spec/artifacts.md#checked-library-admission)
independent. Check both members, canonical grammar, declared physical
coverage, current declarations, dependencies and provider contracts.
Keep the [stale middle pair](evidence.md#two-applications-sharing-a-diamond),
an undeclared physical child and a second root with new type arguments.
Check diagnostics with a failing supplier before changing traversal order.

## What a MIR hit buys

**Strongest specialization concern, 18.** For a tail such as
`outer(inner(x), 7)`, [Query::new](https://github.com/kagari-lang/kagari/blob/345e23c870bc4552c636c53a8e685be405f298c9/crates/kagari-compiler/src/source/lower/function/reuse.rs#L99)
walks the current checked expressions, reconstructs an ordered list of
loads and calls including concrete identities, and hashes that list.
[On a hit](https://github.com/kagari-lang/kagari/blob/345e23c870bc4552c636c53a8e685be405f298c9/crates/kagari-compiler/src/source/lower/function/reuse.rs#L181)
it serializes the current list into a comparison with the old bytes.
Replay consumes **the current list**. The stored record authorizes
skipping the ordinary [Builder and block lowering](../../crates/kagari-compiler/src/source/lower/function.rs#L237).
On a miss, [capture](https://github.com/kagari-lang/kagari/blob/345e23c870bc4552c636c53a8e685be405f298c9/crates/kagari-compiler/src/source/lower/function/reuse.rs#L364)
also translates the ordinary output back into this smaller instruction set.

The persisted record thus gates a specialized lowering for a subset
of scalar tails. Adding another operation requires agreement among
recognition, normal lowering, reverse capture and replay. The existing
[4,095 hits in 4,209 instances](f-incremental.md#step-18--instance-and-object-reuse)
coincided with 0.452 s incremental and 0.450 s forced at four workers.
Those single observations vary Sema reuse too. They cannot isolate MIR.

**Decision before expansion.** Freeze this subset. In a temporary
comparison hold the same Sema generation, edit, worker count and product
options fixed. Vary only the derived MIR layer. Count Builder work
skipped, recipe creation, bytes, lowering and total work on the existing
nested-call and ordinary leaf cases. If savings do not cover both paths,
remove the persisted scalar recipe and its private instruction set.
Keep ordinary lowering as the reference. If skipping Builder is valuable,
first move the saving into the common lowering of already checked calls.
Do not replace exact comparison with blind digest trust. Preserve
left-to-right evaluation, source spans, concrete instance discovery,
required checks, trapped calls and forced byte equality.

## A small module changes the work unit

**Reproduced scheduling discontinuity, 15.** A four-job project has 128
ordinary functions and a main that calls one of them. Add `mod tiny;`
with only `pub fn id(x: i32) -> i32 { x }`. Leave main unchanged.

| Project | Optimized functions | Optimization passes by module | Peak reported MIR workers |
| --- | ---: | ---: | ---: |
| Original | 129 | 1 | 4 |
| With unused sibling | 130 | 2 | 2 |

[Program scheduling](../../crates/kagari-mir/src/program.rs#L366)
gives one module the full allowance only when it is the only module.
With two, each receives one worker. [Function workers](../../crates/kagari-mir/src/passes.rs#L152)
are therefore disabled inside the large module. The counter reports
participation. It does not measure utilization or elapsed time.

**Recommendation.** Schedule independent functions or bounded runs
of functions under the existing worker allowance after identity and
update admission. Share immutable module layouts. Retain one ordered
module completion and final verification. Avoid nested pools, unbounded
staging or a size cutoff for this particular example. Compare skewed
and balanced inputs with one and four jobs, the first diagnostic, update
evidence, cancellation, peak scratch and identical output. Migrate the
[current scheduling contract](../spec/toolchain-tools.md#L183) if changed.

## Which dependencies still order body checks

**Simplification candidate, 13–14.** [Signature preparation](../../crates/kagari-sema/src/db/signatures/body_environment.rs#L95)
builds import bindings and resolves constant prerequisites up front.
[The checking closure](../../crates/kagari-sema/src/db/views.rs#L192)
takes the prepared file environment. Checked results are staged and
published after workers return. A downstream body cannot consume a
newly completed supplier cell through this handoff. Yet the [group builder](https://github.com/kagari-lang/kagari/blob/345e23c870bc4552c636c53a8e685be405f298c9/crates/kagari-sema/src/db/views/schedule/groups.rs#L14)
builds forward and reverse package graphs and computes strongly
connected components. [Workers](../../crates/kagari-sema/src/db/views/schedule.rs#L100)
wait for each group's last file. A chain of one-file packages serializes
this part even after their environments are available.

The [tool contract](../spec/toolchain-tools.md#L187) explicitly promises
this order. The existing [worker comparison](e-parallel.md#steps-1314--module-workers)
shows useful parallelism. It does not establish that this second readiness
graph is necessary. Compare a flat queue of prepared, unchecked files
against the current scheduler on a chain and a cycle with prechecked
members. Only remove the barrier after reviewing the contract and
checking diagnostic ordering, cache determinism, supplier failure,
panic cleanup, cancellation and no early publication. Keep SCCs that
resolve actual semantic dependencies. Keep bounded in-flight results
for MIR and native objects.

## Trait declarations and lookup

**Residual work, 07.** The new
[4,097-tag control](../../crates/kagari-sema/src/aggregates/implementations/tests/search.rs#L163)
starts with an assembled catalog. Source declarations must pass
[validate_trait_surface](../../crates/kagari-sema/src/typeck/check/trait_surface.rs#L97)
first. In one module, every new implementation scans earlier headers.
For the same trait the [pair matcher](../../crates/kagari-types/src/ty/matching.rs#L24)
checks both shapes each time. The [call site](../../crates/kagari-sema/src/typeck/check.rs#L365)
passes no cancellation token into this loop.

A single file declaring `pub trait Marker<T> {}`, N distinct empty
`TagI` structs and `impl Marker<TagI> for i32 {}` passed `kg check` at
16, 64 and 256. The counter `sema.pair_probes` stayed at zero because
it measures [provider comparisons](../../crates/kagari-sema/src/aggregates/implementations/overlap.rs#L148).
The same-module loop implies 32,640 comparisons at 256 and 8,390,656
at 4,097 distinct declarations. These are derived counts. Only the
smaller source cases ran.

**Recommendation.** Have the existing overlap checker validate a header
once and use conservative trait, receiver and known argument heads
to prune impossible pairs before full matching. Poll cancellation in
remaining long walks. Preserve wildcard, projection and malformed
cases, inconclusive matches and source-order diagnostics. Retain
independent checks on external input. Measure local comparisons alongside
provider probes. For zero-argument traits, check whether the
[extra first-input bucket](../../crates/kagari-sema/src/aggregates/candidates.rs#L243)
can be omitted. An unknown first argument of a parameterized trait
still needs wildcard membership.

## Ownership at the source boundary

### Work that can end earlier

- **17, file-only library output.** Every one of the 16 small library
  producers in the external-unit control reported one
  `sema.supplier_capture`. [LibraryUnit::emit](../../crates/kagari/src/engine/source/units.rs#L141)
  collects typed implementations and evidence after encoding. The
  [CLI](../../crates/kagari-cli/src/standalone/products.rs#L177)
  immediately consumes only the bytes. Let the producer choose the
  result it needs at the existing output boundary. Only detach a
  supplier for in-process consumption. Exercise full unit, metadata
  and retained SDK use. Preserve byte equality and source locations.
- **16/18, ineligible recordings.** [DiskBody](../../crates/kagari-sema/src/typeck/check/body_memo.rs#L318)
  falls back to a workspace key when the narrow key is unavailable.
  [Recording begins](../../crates/kagari-sema/src/typeck/check.rs#L898)
  before [encoding eligibility](../../crates/kagari-sema/src/typeck/table/persistent.rs#L169)
  rejects async bodies. Even the [monotone exclusion check](../../crates/kagari-sema/src/db/persistence.rs#L261)
  comes after [finishing the read list](../../crates/kagari-sema/src/typeck/check.rs#L969).
  Reuse the codec's existing header predicate before recording.
  Look up older candidates before declining new writes. Keep the
  synchronized insertion check because another worker can move the
  ceiling. Count recordings on an async-heavy file and compare one
  and four jobs with the existing prefix-selection test.

### Work that needs a different owner

- **11/19, immutable documents.** [Snapshot construction](../../crates/kagari-package/src/snapshot.rs#L115)
  converts captured text to a new string per root. [The source database](../../crates/kagari-source/src/source_database.rs#L504)
  receives it before [the driver](../../crates/kagari/src/engine/source/driver.rs#L155)
  asks to reuse documents. If an intervening root omitted the supplier,
  [share_documents](../../crates/kagari/src/engine/source/inputs.rs#L39)
  can recompare text and rebuild membership. Select known identical
  physical documents during capture into the root, sharing immutable
  bytes. Keep fresh logical scopes, collision checks, origin equality
  and validation after mutable reacquisition. Compare A/B and A/C/B,
  where only A and B import the library. Count copied bytes, identities,
  parses and allocations alongside diagnostic locations.
- **12/17/19, supplier evidence.** [Capture](../../crates/kagari-sema/src/db/supplier.rs#L112)
  retains typed modules for requested owners but records package scope,
  weak file identities, dependency lists, implementation identities and
  reverse users for the producer graph. [Invalidation](../../crates/kagari-sema/src/db/supplier.rs#L264)
  scans each distinct batch. A tiny shared library can carry metadata
  from a large private subtree of the first application. Weak references
  do not keep the text alive. The 12 alias sharing control measures
  shared keys. Here 256 importers of 64 defaults still submit 16,384
  reverse-edge insertions, even if many alias targets coincide.
  First restrict evidence to requested owners and their dependency
  closure including aliases, prelude, negative reads, cycles and visible
  implementations. Check that growing an unrelated subtree no longer
  increases retained member counts. Keep current catalog rebinding and
  alias/provider-change tests. Measure before adding any alias index.
- **07, import observations.** [Resolution](../../crates/kagari-hir/src/imports/resolve.rs#L302)
  shares spelling but replays each shorter prefix to register changes.
  A deep successful path can visit the same early members repeatedly.
  Collect those observations during the existing traversal where the
  namespace and exclusion agree. Keep separate observations for failed
  terminals, relative underflow and distinct lookup contexts. Run the
  [short prefix invalidation control](../../crates/kagari-hir/src/imports/tests/solver.rs#L363)
  and count lookups as prefix length increases.

## Other handoffs

| Area | Review finding | Smallest useful change and control |
| --- | --- | --- |
| 05/07/15, MIR | [Final local membership](../../crates/kagari-mir/src/verify/ownership.rs#L88) builds a declaration set. [Linking](../../crates/kagari-mir/src/program.rs#L448) collects the same final declarations and checks references in their closure. The [peak reduction](d-pipeline.md#step-07--one-shot-handoff) concerns lifetime. | Reuse the immutable final per-module set at link if the added lifetime is acceptable. Alternatively use the existing program-only verification boundary when it preserves first-error order. Keep original and transformed verification, global update evidence and foreign visibility. Measure set builds and peak overlap together. |
| 09, maps | [ProjectionFacts](../../crates/kagari-bytecode/src/native/jit.rs#L86) shares equal maps only after producing the complete JIT image. [Offline production](../../crates/kagari/src/program/aot.rs#L89) uses the separate image path. [Bundle verification](../../crates/kagari-bytecode/src/native/bundle.rs#L360) already shares per body. | Try the existing batch-local interner as each projection completes. Compare identical and all-distinct maps, peak and hashing costs. Preserve per-body usage and independently derive different physical layouts. The [VM allocation sample](j-residency.md#L91) cannot predict offline savings. |
| 15, offline codegen | [Analysis](../../crates/kagari-codegen/src/compact/graph/flow.rs#L234) derives polls. [Object handoff](../../crates/kagari-codegen/src/compact/graph.rs#L405) returns only bodies. [Cranelift](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L77) collects polls again. [Escape analysis](../../crates/kagari-codegen/src/compact/graph/inline.rs#L333) can also rederive facts for an unchanged clone before replacement. | Compare passing only the final poll data with recomputing it. Release the rest of the graph. Borrow original analysis while the body is unchanged. Recheck every real transformation. Compare cancellation sites, first failure, object bytes and peak scratch. |
| NI07, target choice | [Math lowering](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/numeric.rs#L37) infers permission to embed a process-local address from map availability. The two currently coincide in [Output](../../crates/kagari-codegen-cranelift/src/jit/compact/origins.rs#L133). | Read the existing output kind directly. Avoid a second policy flag. Keep offline Std dispatch through Runtime, installed binding authority and ABI width checks. No current wrong result observed. |
| NI07, test coverage | [The integration test](../../crates/kagari/tests/compact_composition/entry_values.rs#L55) checks the outer engine. [Benchmark assertions](../../benchmarks/examples/intrinsics/measure.rs#L132) for zero helper work cover the dynamic suite. A JIT body can call generic Native and still pass the engine check. | For [sinval_lib](../../benchmarks/examples/intrinsics/scalar.kgr#L424), check first and warm VM/JIT Native and bridge counts plus JIT helpers using [existing metrics](../../crates/kagari-runtime/src/compact/jit.rs#L22). Include a generic-call control. Keep offline expectations separate. |

## Design references

The [Go 1.23 compiler](https://github.com/golang/go/blob/go1.23.0/src/cmd/compile/internal/gc/compile.go)
uses a function queue after preparation. Kagari must additionally
preserve deterministic module errors, update evidence and bounded
publication. The [Rust compiler query guide](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
describes ordered dependency checks and propagation of unchanged
answers. Kagari also needs current source origins, provider identity
and root-specific demands. These comparisons inform the proposed
experiments. Neither establishes a speedup here.

## Reproducing the controls

Windows x64, i9-12900K, Rust 1.100.1 MSVC. These are diagnostic counts
and acceptance outcomes. No repeated timings, CI matrix, whole-project
benchmark or speed claim. The probes ran under ignored target directories.

- **Compact and JIT.** Build `cargo build --locked -p kagari-bytecode`
  with workspace dev defaults. Use an external Rust driver with the
  small fixture above and the public verifier and projector. Compile
  the bytecode crate sources at `95c488f0b` directly with `rustc`
  (edition 2024, default optimization) against the same dependency
  artifacts for the isolated old control. Compare acceptance and vector
  capacity only. No whole-revision historical build or
  full Runtime memory measurement was performed.
- **CLI.** Rebuild at `345e23c87` with
  `cargo build --locked --release -p kagari-cli --bin kg --bin kgc`,
  default features, providers, workspace parallelism and dev script policy.
  The rebuilt tools confirmed the initial local binary observations. Set
  `KAGARI_OBSERVE` to a fresh file per invocation. OS cache uncontrolled.
  Use fresh stores for independent sequences. Commands below describe
  the successful controls and omit incidental paths.
- **Two roots.** Create a workspace with game and viewer, each with a
  path dependency on rules. Use one file per package and version 1.0.0.
  Give rules 128 public zero-argument i32 functions `value0` through
  `value127` returning their index. Both mains return
  `rules::value1() + 1`. Build the joint and solo stores, then change
  only viewer's final literal to 2. Compare resulting viewer bytes
  in each store with a fresh forced build.

```text
kg build --offline --app -j 4 --incremental --target-dir joint -p game -p viewer
kg build --offline --app -j 4 --incremental --target-dir solo -p viewer
# Edit viewer once here
kg build --offline --app -j 4 --incremental --target-dir joint -p viewer
kg build --offline --app -j 4 --incremental --target-dir solo -p viewer
kg build --offline --app -j 4 --no-incremental --target-dir forced -p viewer
```

- **External units.** Follow the [standalone star and chain](g-libraries.md#L35)
  with 1, 4 and 8 libraries, `kgc --no-incremental`, one worker.
  In the star each score returns 1 and main sums them. In the chain
  each non-leaf score returns its predecessor's score plus 1. Main
  calls the last. Supply every other transitive unit via `--dep-unit`.
  Inspect `sema.file`, `sema.body_checks`, `sema.reached_modules`,
  `compiler.admit`, `pairs.owner_probes` and `sema.supplier_capture`.
- **MIR and traits.** Use the single-package shape described above
  with `kg build --offline --app -j 4 --no-incremental -p game`.
  Read the maximum column for `mir.workers` and count column for
  `mir.optimized_functions`. For traits use a fresh standalone
  `kg check markers.kgr` for each size with a main returning 1.
