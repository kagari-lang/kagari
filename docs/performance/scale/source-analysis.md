# Source acquisition and semantic analysis

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

## Input invalidation

One capture can serve several roots; a later disk request is another observation.

A provider can change a document or add a conflicting child without
sending an event. A parse hit alone cannot decide which file wins.
An editor overlay can also supersede an unchanged disk file.

### One acquisition, independent roots

The [capture](../../../crates/kagari-package/src/snapshot.rs) borrows one
resolved graph and provider under fixed limits. An exact selection fixes
the directory, root, Host revision and aliases within that graph. Reuse
the recovery report and complete package independently. A retained
Program keeps the source tree and fingerprint after the report and
selection index drop. Physical collisions and closure hashes stay
root-local.

[Cargo 1.92 PackageSet](https://github.com/rust-lang/cargo/blob/rust-1.92.0/src/cargo/core/package.rs#L270-L281)
holds one package per exact ID for a set of sources. Kagari also handles
recoverable failures and [providers](../../../crates/kagari-package/src/input.rs)
with changing observations. The [rust-analyzer VFS](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/vfs/src/lib.rs#L1-L23)
tracks changes delivered to file identities. Kagari has no complete
event guarantee for disk callers. Reacquisition probes both child
spellings and rechecks lock and manifests. Supplied edits change only
named captured documents.

#### Single diagnostic samples

Baseline `b371c2522`, Windows x64 i9-12900K, Rust 1.100.1 MSVC, workspace
test profile, default features and Cargo parallelism, no cache flush on
a shared machine. In [graph tests](../../../crates/kagari-package/src/graph/tests.rs)
use `shared_discovery_has_one_request_lifetime_and_independent_root_reports`.
Load game and tool by name, then all members including implicit shared.
Count successful virtual KGR reads, bytes, missing nested children and
actual discovery parses. Toggle only the stable-view promise. Use the
[source-free allocator probe](runtime-memory.md#source-free-control) to measure live
growth at ProjectDiscovery::load return and bytes released by clearing
only the discovery maps with Programs retained.

| Roots and policy | Reads | KGR bytes | Absent | Parses | Live B | Reports B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Two, fresh per root | 6 | 75 | 2 | 6 | 49,642 | 6,646 |
| Two, shared | 4 | 53 | 1 | 4 | 46,705 | 5,669 |
| Three, fresh per root | 8 | 97 | 3 | 8 | 55,866 | 9,266 |
| Three, shared | 4 | 53 | 1 | 4 | 50,104 | 7,312 |

All routes read four manifests and probed one missing lock. No engine
or native provider setup entered this capture. The original three-root
tree independently gave the same read and parse counts as fresh per
root. Corresponding fingerprints matched. Cold process initialization
dominated the first timing. Semantic preparation still parses a newly
bound SourceFile under its own identity and settings. Only repeated
discovery parses were eliminated here.

For [editor additions](../../../crates/kagari-analyzer/src/workspace/local.rs)
reuse the [atomic base update](../../../crates/kagari-source/src/source_database/physical.rs).
Only additions and absent files need disk text. Seed one owner set,
including reserved documents. Overlays keep their IDs and text. From
empty, N distinct absolute paths required N(N−1)/2 prior-owner comparisons.
A batch uses N membership checks against the initially empty set. The
ordered path map still costs logarithmic operations. For 1,000 / 2,000 /
4,000 empty documents, individual set calls including an input map
clone took 12.4 / 29.7 / 114.2 ms versus 2.0 / 4.9 / 11.9 ms for a
consumed batch. The input clone on only one route limits comparison.

For the SDK [combat edit](../../../crates/kagari/src/engine/source/replay.rs),
one engine preceded each probe. The replacement bound visited 22
documents to count four eligible owners, then one document with newest
IDs first and lazy consumption. Provider order affects this count. Each
accepted request still consumes a distinct allowance. Normalized name
matching remains linear and checks ambiguity and ownership. Owned
text moves into the candidate without another full copy. Supplied
edits gave 43 and reacquisition restored 42 with the same checked
server body. Controls include changed children without events, dropped
reports, mutable Host observations, pinned dependencies, relocated
manifests, retained overlays and failed or excessive replacements.

### Independent change protocol

Instrument `SourceInput::read` and parse reuse
by origin, bytes and root on a two-root workspace. Compare one supplied
edit, a disk edit, an unchanged rebuild, a new conflicting child, a
manifest or lock change, an overlay closing and dropped change events.
Match clean discovery including missing paths, ordering and failure
rollback. Exercise [parse controls](../../../crates/kagari-package/src/modules/input_tests.rs)
and [SDK replay](../../../crates/kagari/src/engine/source/replay.rs).
Only an authoritative complete change set can skip validating unaffected
inputs. Keep a full read path on uncertain coverage. [Rust 1.92 rust-analyzer
VFS](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/vfs/src/lib.rs)
separates content and membership changes. Kagari also admits one-shot
filesystem callers without a resident VFS.

## Imports and snapshots

Measure both before attributing a long import to parsing.

### Import sharing and observation

The [Rust 1.90 AST](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_ast/src/ast.rs)
keeps a prefix and nested use trees. Kagari also publishes a flat set
of resolved leaves across snapshots. [ImportPath](../../architecture/hir.md#structured-import-paths-and-source-sites)
therefore shares parents and leaves independently of their source view.
Lowering polls between children and iterates without a child list.
Each solve borrows names and records the terminal lookup once per category.
The Type walk already observes each visited member, even on failure.
Earlier leading `super` segments can select different roots, including
before underflow. Before the first physical module, one walk from the
installed prefix covers the shorter virtual paths. Both use the original
Type exclusion. Value lookups, glob fallback, physical dependency edges
and per-alias provenance remain separate.

For the [batch 5 control](../../implementation-roadmap.md#review-follow-up-before-20),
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
The [resident view experiment](build-memory.md#resident-ownership-control)
distinguishes external snapshots from the session cache.

### Snapshot and membership controls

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
rollback and cancellation. See [acquisition](#input-invalidation) for the different
cost of proving that disk membership is unchanged.

## Trait search

An order-dependent failure and a large flat bucket need different controls.

### Semantic checking

A known operation such as `x + y` used to discover every interface of
`x`, prove applicable declarations and construct every intrinsic protocol
view before asking which `Add` inputs could type `y`. Named constraints
now use the existing trait and receiver buckets. They retain inherited
and assumed interfaces, unresolved receivers and wildcard implementations.
An operator view already carries its validated output. Inference still
has to establish a unique shape and checked selection still proves
bounds. Tooling and unqualified names can require a full interface list.

[rustc 1.85 trait lookup](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L167)
combines blanket impls and a simplified receiver. Kagari also has flat
sets like 4,097 distinct `Marker<Tag>` impls on `i32`. Before the change
one unique lookup exhausted 4,096 checks. The same frozen catalog now
indexes first input heads with one additional 8-byte member reference
per parameterized implementation on x64 plus bucket ranges. A trait
without arguments needs no input bucket. A parameterized implementation
with an open first input still participates in wildcard lookup. Select the shorter candidate
list, merge wildcards in definition order, poll cancellation and check
visibility before filtering on the remaining head. A disjoint receiver
with the same tag costs no proof either. The [charging rule](../../architecture/hir.md#trait-search-budget-and-replay)
still covers actual matches, unresolved heads, recursive proof and
replay. Deeply nested arguments sharing both heads remain unpruned.
No extra answer cache survives the catalog. Signature diagnostics group
reachable providers by conservative receiver head before comparing or
memoizing pairs. Earlier provider order and both original spans remain.

**Single observations.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
`be6d400a6` and the isolated Sema change, default Cargo parallelism,
locked dev CLI,
default providers. Fresh process per case, one check job, uncontrolled OS
cache, other builds possible. Set `KAGARI_OBSERVE` to a new path each time.
Use [scale04_inputs.generate](../../../scripts/scale04_inputs.py) with
100000 and single, then check the game manifest offline. Both checked 5,296 functions in 309 logical
modules, 98,660 game lines, no diagnostics. Discarded a preexisting CLI
control with a different body count.

| Inclusive work | Baseline | Step 07 |
| --- | ---: | ---: |
| Implementation checks | 2,543,101 | 45,040 |
| Inference rows across nine scans | 2,205 | 213 |
| Inheritance visits | 69,227 | 17,903 |
| Provider visits | 37,698 | 37,698 |
| Provider pair probes / distinct misses | 47,541 / 165 | 0 / 0 |
| Function check wall sum, seconds | 8.73 | 2.42 |

Timing includes observation overhead. The change in work is the evidence.
In a separate non-incremental standalone input, give 128 inline modules
their own `Tag` and implement one shared marker, importing each module
as in the generator. Provider visits remained 37,260. Pair probes fell
from 1,071,156 to zero, removing 8,265 stored results including 137
from the providers alone. Same-head and wildcard conflicts still require
comparison.

For the [parent permutation](method.md#trait-assumptions), at 1,366
traits 5,778 initial assumptions led to 6,707 versus 8,072 attempts
and E0503 only in reverse order. Sorting and deduplicating the first
generation after charging original entries gave 6,355 attempts and
3,677 rounds in either order including providers. Both orders passed
at 1,365, 1,366, 2,000 and 2,048. Both still exhausted the budget at
2,049. A source test also verifies the inherited associated output.
An independent callback test isolates duplicate traversal at capacity,
a real cycle and a 4,097th distinct application.

#### Authored implementation pairs

Before the catalog exists, [surface checking](../../../crates/kagari-sema/src/typeck/check/trait_surface.rs)
needs conflicts against earlier accepted headers in the same file.
[LocalHeaders](../../../crates/kagari-sema/src/aggregates/implementations/overlap/local.rs)
partitions those rows by trait and arity. It searches the smaller of
the receiver and first argument buckets, merging exact and open entries
in declaration order. Only closed receivers allow pruning on the first
argument. A generic receiver can exhaust the comparison budget before
reaching the argument. An invalid combined shape stays open on both
axes and conflicts conservatively at equal arity. The [matcher](../../../crates/kagari-types/src/ty/matching.rs)
validates the immutable shape once for this index and creates fresh
binder state for each surviving pair. Cancellation interrupts shape
validation and candidate walks. Dropping the file-local index leaves
provider comparison and independent external admission unchanged.

Use the [worker control setup](build-memory.md#prepared-files-and-function-distribution)
and check a standalone file with one local `pub trait Marker<T> {}`,
N empty public structs `TagI`, one `impl Marker<TagI> for i32 {}` per
struct and a main returning 1. Instrument the former same-trait matcher
entry and compare with `sema.local_overlap`. All checks succeeded.

| N | Earlier local comparisons | Indexed local comparisons |
| ---: | ---: | ---: |
| 16 | 4,306 | 190 |
| 64 | 6,202 | 190 |
| 256 | 36,826 | 190 |
| 4,097 | 8,394,842 | 190 |

The counts include bundled sources. The control with no user impls
recorded 4,186 and 190 respectively. The 4,097 tags added 8,390,656
comparisons before indexing and zero afterward. The separate provider
counter `sema.pair_probes` stayed at zero. This says nothing about
arbitrary headers sharing both heads or end-to-end time.

### Repeated ancestor at capacity

At `896408c6d` the traversal tested length before detecting a duplicate.
Model a root with parents
A and B. A lists L then 4,092 unique leaves. B lists only L. All are
parameterless. In a PowerShell stack replay of the reverse-push loop,
A first rejected the repeated L on pop 4,097. B first completed with 4,096 results. [Signature checking](../../../crates/kagari-sema/src/typeck/supertraits.rs)
reports closure errors as invalid traits. Both permutations of the unpadded source probe failed at A before it could distinguish this modeled boundary.

Check cancellation, declaration cycles and path depth first, then skip seen
applications before enforcing distinct-result capacity. Do not remove bounds
on actual expansion. Test both permutations via the lookup callback, a real
cycle, 4,097 unique nodes and [inherited arguments](../../../crates/kagari-sema/src/tests/typeck/traits.rs).
