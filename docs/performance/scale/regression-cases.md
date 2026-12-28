# Regression cases for large programs

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

[Acceptance](../../implementation-roadmap.md#scale-and-sustained-operation) remains with the roadmap.

**Historical comparison `95c488f0b` → `345e23c87`.** The failures below
belong to the latter revision, not a diagnosis of the current tree.
Use the [original reproduction](#reproducing-the-controls) to distinguish
work saved from work moved. Do not repeat the implementation queue.

## One destination, two arms

**Reproduced regression, 08.** Consider a conditional whose taken edge
targets the very next instruction. The condition is still read. Both
outcomes pass the same post-instruction state to the same destination.

| Same live window, same length per row | Words | Old conditional | 345e23c87 conditional | 345e23c87 unconditional |
| --- | ---: | --- | --- | --- |
| 60 jumps | 557 | Pass | Pass | Pass |
| 90 jumps | 587 | Pass | Pass | Pass |
| 120 jumps | 617 | Pass | `Limit("instruction verification work")` | Pass |

Use the [verifier fixture](../../../crates/kagari-bytecode/src/verify/tests.rs)
with one Bool parameter, no extra locals, Unit result, ordinary body
and `max_out_scalars = 4096`. For i from 0 through 255 emit
`MoveToOutScalar(a=1+16*i,b=0)`. Follow with N copies of
`JumpIfTrue(condition=0,offset=1)` or `Jump(offset=1)`, then
`ReturnUnit` with a synthetic origin. Pass the product to
`VerifiedCompactProgram::new`. Both cases also passed at N = 0 and 1.

[Control::successors](../../../crates/kagari-bytecode/src/verify/flow.rs)
enumerates both arms. [Leader discovery](../../../crates/kagari-bytecode/src/verify/flow.rs)
counts two arrivals. [Propagation](../../../crates/kagari-bytecode/src/verify/flow.rs)
forks a copy, joins the identical state and forks again at the next
merge. With one initialized page and 256 window pages, the
[fork and join charges](../../../crates/kagari-bytecode/src/verify/flow.rs)
alone would require 120 × (257 + 258 + 257) = 92,640 units. The
[body allowance](../../../crates/kagari-bytecode/src/verify.rs) is
72,448. The limit exposed unnecessary work.

Keep the condition read, both dispatch arms and original diagnostics.
Compare distinct and genuinely different successors. Also repeat the
[verifier thresholds and backward work](verification.md#control-flow-and-root-storage) independently.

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

Compare first use of a previously pruned supplier, not only literal changes.
Keep [forced builds and stale pairs](library-reuse.md#shared-diamond).
Do not score historical MIR hits as a win: [replay was removed](incremental-builds.md#isolating-scalar-replay).

## Capacity after Switch folding

**Reproduced regression, 10.** The [block builder](../../../crates/kagari-bytecode/src/native/jit.rs)
reserves the size of the original verified graph. A dense integer
[selection](../../../crates/kagari-bytecode/src/native/jit.rs) replaces
many of those blocks with values. Instruction vectors shrink but the
outer block vector keeps the original reservation. [Tiered preparation](../../../crates/kagari-runtime/src/compact/jit/tier.rs)
moves the body into a [cold input](../../../crates/kagari-runtime/src/compact/jit/tier.rs).

| Consecutive cases | Projected blocks | Old capacity | 345e23c87 capacity |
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

[LibraryInputs::verify](../../../crates/kagari/src/engine/source/units.rs)
checks each external group in a shared snapshot. The checked cells work.
Each root still builds its own [reachable order and program](../../../crates/kagari-sema/src/program.rs).
[Projection](../../../crates/kagari/src/engine/source/units.rs) admits
that closure, [walking the modules](../../../crates/kagari-sema/src/compile_input/program.rs)
before the [owner filter](../../../crates/kagari-compiler/src/source/unit.rs).
At N libraries the chain adds N(N−1)/2 visits over the star for this
shape. The 504 visits do **not** mean 504 body analyses. These counts
do not establish quadratic wall time.

## A small module changes the work unit

**Reproduced scheduling discontinuity, 15.** A four-job project has 128
ordinary functions and a main that calls one of them. Add `mod tiny;`
with only `pub fn id(x: i32) -> i32 { x }`. Leave main unchanged.

| Project | Optimized functions | Optimization passes by module | Peak reported MIR workers |
| --- | ---: | ---: | ---: |
| Original | 129 | 1 | 4 |
| With unused sibling | 130 | 2 | 2 |

[Program scheduling](../../../crates/kagari-mir/src/program.rs)
gives one module the full allowance only when it is the only module.
With two, each receives one worker. [Function workers](../../../crates/kagari-mir/src/passes.rs)
are therefore disabled inside the large module. The counter reports
participation. It does not measure utilization or elapsed time.

The [later function queue](build-memory.md#prepared-files-and-function-distribution)
restored participation on 128 + 1. Repeat the skewed control and report
scratch as well as utilization and serial error order.

## Trait declarations and lookup

A single file declaring `pub trait Marker<T> {}`, N distinct empty
`TagI` structs and `impl Marker<TagI> for i32 {}` passed `kg check` at
16, 64 and 256. The counter `sema.pair_probes` stayed at zero because
it measures [provider comparisons](../../../crates/kagari-sema/src/aggregates/implementations/overlap.rs).
The same-module loop implies 32,640 comparisons at 256 and 8,390,656
at 4,097 distinct declarations. These are derived counts. Only the
smaller source cases ran.

The [local matcher control](source-analysis.md#authored-implementation-pairs)
subsequently measured 4,097 tags. The provider counter cannot see this
loop. Compare both orders of the [shared ancestor](method.md#trait-assumptions)
and preserve cancellation and conservative wildcard conflicts.

## Ownership controls

- All 16 small file-only producers captured detached supplier evidence
  once each. Compare byte-only output with retained SDK use. For async
  bodies count recorder starts separately from accepted writes; a decision
  not to write cannot invalidate earlier candidates or relax the final
  synchronized insertion check.
- Compare A/B with A/C/B where only A and B share a supplier. Count text
  copies, parses and physical identities alongside diagnostics. Grow an
  unrelated private subtree. Shared alias keys alone do not rule out 16,384
  reverse insertions for 256 importers of 64 defaults. Check negative reads,
  cycles, current catalog and provider changes. See [inputs](source-analysis.md#input-invalidation)
  and [import visits](source-analysis.md#imports-and-snapshots).
- Check [MIR declaration builds](build-memory.md#mir-scratch-and-retained-facts), [map overlap](runtime-memory.md#shared-and-private-memory)
  and [final polls](backend-startup.md#final-poll-sites) against simultaneous
  peaks. Preserve the first error and reverify actual transformations.
- For `sinval_lib`, count first and warm VM/JIT Native calls, bridges and
  JIT helpers against a generic call. An outer JIT entry can still use
  generic Native. Process-local math addresses depend on output kind, not
  debug map availability. Keep offline Std binding through Runtime.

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
  `cargo build --locked --release -p kagari-cli --bin kg`,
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

- **External units.** Follow the [standalone star and chain](library-reuse.md#physical-ownership-and-exact-replay)
  with 1, 4 and 8 libraries, `kg compile --no-incremental`, one worker.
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
