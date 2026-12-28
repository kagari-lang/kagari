# Library reuse across packages

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

Read the [standalone diamond](method.md#two-applications-sharing-a-diamond) first.

An exact replay, a trusted live supplier and an independently supplied
pair have different evidence. On a miss, preserving an ordinary signature
cannot prove unchanged constants, generic instances or selected suppliers.

## Physical ownership and exact replay

For the standalone CLI all member reads, pair checks, closure validation,
provider and alias checks still precede the exact product lookup. Each
direct key binds its complete transitive selection. An exact hit restores
only validated products and rebuilds current dep-info. A miss reconstructs
the virtual files. [Sema's physical parse key](../../../crates/kagari-sema/src/db/source_cache.rs)
uses allocation identity and parse limits. The canonical grammar comparison
and normal preparation share that parse while resident. Eviction or changed
limits can still require parsing again. Production reads the retained
physical parse of the checked input, with a fresh canonical parse for
nondefault limits. No new cache or wire fields were added.

The [reader](../../../crates/kagari/src/engine/source/units/wire.rs)
already provides ordered, disjoint, nonempty owner groups with the root
first. Retain those handles through admission and share the consumer's
source index when checking a different root. Previously each supplier
copied the index and searched the entire snapshot. The [package hub](../../../crates/kagari-hir/src/imports/builder.rs)
connects even an undeclared extra physical member. A resealed input first
reached the later declaration mismatch, proving the old reachability
test ineffective. Walk the checked `mod` declarations once per owner,
including inline parents, then check physical coverage in order. That
input now fails specifically at the orphan. Repaired metadata alone
still fails independently. Cancellation and supplier order are preserved.

**One diagnostic per route.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
release CLI, default jobs, features, providers and dev script policy.
Compare `58013acc6` and the 11 + 12 reader with fresh standalone stores
and one immediate replay. OS cache uncontrolled. Use four single-file
library suppliers and a fifth application root. Each function
returns 3 or sums direct calls. Pass other reachable pairs by
`--dep-unit`. Count the app process with `KAGARI_OBSERVE`. In the star
the app calls all four. In the diamond two middle suppliers use one leaf,
the fourth calls both, and the app calls the fourth.

| Shape | Supplier metadata bytes including headers | Reached modules across five checks | Ownership probes before → after |
| --- | ---: | ---: | ---: |
| Star | 3,756 | 264 | 224 → 4 |
| Diamond | 5,918 | 269 | 224 → 4 |
| Chain | 5,032 | 270 | 224 → 4 |

Each cold build checked 473 bodies including providers and projected four
supplier interfaces. Four canonical parses plus 56 preparation parses
became 56 total with four exact parse hits. Each replay previously
reconstructed four trees and now reconstructs none. All KAPP bytes
matched. Counts exclude the new declaration walk and illustrate why
closure work remains distinct from body checking. The [source removal
test](../../../crates/kagari-cli/tests/libraries.rs) also checks missing
transitive members, alias selection and private generic calls.

## Package projections share immutable alias tables

[Acquisition](../../../crates/kagari-package/src/graph.rs) still enforces
caller limits. [Projection](../../../crates/kagari-source/src/package.rs)
no longer sums logical aliases or caps owner counts in either constructor,
owner insertion or default application. Names, targets, prelude identities
and closed membership are checked before publication. Only strict selection
rejects cycles. Its iterative walk keeps a reverse iterator per active
owner to preserve the first cycle without queuing all pending edges.

[Rust 1.92](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_resolve/src/lib.rs#L1008-L1024)
keeps an extern prelude at resolver scope. Kagari has many recipients
with distinct aliases in the same projection. [Supplier assembly](../../../crates/kagari/src/engine/source/units.rs)
builds foundation and bundle names once. Host authorization, explicit
dependencies and conflicts stay per owner. [Source assembly](../../../crates/kagari-source/src/source_database.rs)
validates each default set against the current packages. A shared root
permits one validation in a projection and one merge per batch. The batch
keeps both roots alive for pointer identity. Rebuilding under another
recipient set or graph gets fresh checks.

[Persistent ordered maps in rpds 1.2.1](https://github.com/orium/rpds/blob/50a486ec8e4fade33a286af4bc35c2728b1f268f/src/map/red_black_tree_map/mod.rs#L840-L855)
share unchanged branches. Each distinct merge probes the smaller side in
key order, preserving the first disagreement and the two target roles.
New keys allocate changed paths in the larger tree. Distinct overlaps
can still require distinct work. Equality, canonical serialization and
semantic keys observe the ordered bindings. No projection reserves a
package × alias product or encodes a combined edge count. Frame lengths,
direct dependency keys and independent pair checks remain in force.

One control on Windows x64 i9-12900K, Rust 1.100.1 MSVC, workspace test
profile, default Cargo jobs and features, shared machine, no cache flush.
Use the 11 projection with 256 empty importers and a provider. Apply
defaults to those importers, optionally prebinding one distinct local
name per importer. Count distinct nonempty alias string addresses while
the projection lives. This measures key sharing only.

| Defaults per importer | Local keys total | Logical aliases | Prior stored keys | Shared stored keys |
|---:|---:|---:|---:|---:|
| 63 | 256 | 16,384 | 16,384 | 319 |
| 64 | 0 | 16,384 | 16,384 | 64 |
| 64 | 1 | 16,385 | rejected | 65 |
| 64 | 256 | 16,640 | rejected | 320 |

Two successive groups of 32 names also stored 64 keys after the change.
Separate probes with 4,096 and 4,097 owners and with 16,384 and 16,385
distinct aliases accepted both sizes. Previously each second size failed.
Focused controls cover dangling targets, reversed merge conflicts,
cancellation, explicit Host budgets, local std precedence, semantic keys,
provider acquisition and malformed resealed pairs. The controls do not
establish end-to-end capacity. See the shared diamond below.

## Checked suppliers

[Rust compiler metadata](https://rustc-dev-guide.rust-lang.org/backend/libs-and-metadata.html)
separates downstream queries from object emission. Kagari's in-process reuse
uses a narrower lifetime. Only Sema can detach a checked package. Its producer
supplies one exact catalog, all of the owner's logical modules, retained
lowerings, lexical facts portable to another catalog, typed bodies, constant
values and callable contracts. No admission, namespace catalog, dependency
body, provider grant or previous project view crosses this boundary.
A batch shares weak physical provenance, direct participation edges,
implementation identities and effective package scopes. Publication may assign
the producer root a selection key. Its aliases and prelude must still match,
as must dependency selections, source allocations and analysis budgets.
The consumer solves imports and builds the current catalog. Changed package
membership, provider, scope, participation or impl identity invalidates reverse
users, including cycles. Clean unrelated suppliers still qualify. Current
declarations, overlap validation, callable and static source references,
binding handles, aggregate visibility and executable admission remain consumer
work. Rebound exact constants also serve importer-only reads without evaluating
the supplier initializer. Warning-bearing or partially checked packages fall
back to ordinary analysis. External files carry no such authority.

The Sema projection test checks four documents with two exact supplier
documents, a fresh unrelated document and an importer. Only two lowerings
run. The old catalog drops, old source handles fail, canonical calls bind and
the consumer reads the supplied scalar without entering constant evaluation.
Changed aliases and dependency selections reject stale suppliers. Replacing
a provider with an additional visible implementation reports the same
ambiguous method as independent checking. Cancellation during signature
publication discards the candidate. Scoped supplier, package rebinding,
constant and checked update tests passed in the isolated Sema tree.
A separately supplied inline extent has no physical document to publish.
The inline provenance regression first reproduced a missing-document panic,
then proved ordinary checking remains available and capture declines the
fragment. Nested modules of complete documents keep the shared parse.

[Rust 1.92's per-definition tables](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_metadata/src/rmeta/mod.rs#L360-L405)
and [monomorphization collection](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html)
illustrate independent interface and code demands. Kagari's [planner](../../../crates/kagari-compiler/src/source/lower/instances/requests.rs)
needs checked type arguments, bounds, origin and ancestry before choosing
a concrete body. A lowered i32 instance cannot supply f64 or the private
calls it creates. Keep the existing definition index and typed body
tables in [detached suppliers](../../../crates/kagari-sema/src/db/supplier.rs).
Bind module headers once per projection and consume concrete implementations
through the normal request queue. This retains typed module data while
the producer is live. It does not implement sparse disk decoding.

In the [SDK control](../../../crates/kagari/src/engine/source/standalone.rs)
one process emits rules then combat. The server reuses both packages.
The second root reuses rules alone. The verified programs each contain
one calculate and one private adjust, respectively i32 and f64. Each
reused owner skips virtual grammar reconstruction, rebuilding signatures,
body checking and re-projection.
The [external control](../../../crates/kagari/src/engine/source/units/wire.rs)
changes ordinary symbolic records or adds an orphan document, repairing
both digests. Independent comparison or reachability still rejects it.
[Wire and origin rules](../../spec/artifacts.md#checked-library-admission)
also apply when the two routes share one graph.

## Shared diamond

[Cargo 0.93's build unit](https://github.com/rust-lang/cargo/blob/0.93.0/src/cargo/core/compiler/unit.rs#L17-L66)
distinguishes the target, profile and compilation mode in addition to the
package. Kagari shares a narrower product. The [driver](../../../crates/kagari/src/engine/source/driver/incremental.rs)
counts consumers of an exact selection with the same immutable capture.
A weak reference prevents allocation reuse from identifying a new package.
The first participating check under the [worker scheduler](build-memory.md#module-workers)
detaches the eligible owners in one pass. A subsequent root can restore
the exact physical documents even across an intervening unrelated build.
Sema checks the incoming scope and reverse dependencies as in 17.
A dropped request retires its claim even on a cache hit or error. The
last user releases the batch reference before lowering, leaving the
current checked program responsible for its own lifetime. No worker waits
for another root's publication. Checking and optimization share one job
limit. Concrete demand, serialization, product checks and publication
remain per root in selection order.

In the [SDK control](../../../crates/kagari/src/engine/source/driver/incremental/tests.rs)
server uses combat and loot, which both use rules. Building combat next
removes loot from the session documents. Both later standalone roots
produce the same package bytes as fresh sessions with zero script body
checks and zero disk hits. Skipping the final rules build retires the
last claim. [CLI controls](../../../crates/kagari-cli/src/project/tests.rs)
execute two self-contained images, reject one explicit output for two
roots and stop subsequent work on cancellation.

**Quick comparison.** Windows x64 i9-12900K, 24 logical processors,
64 GiB, Rust 1.100.1 MSVC, workspace release CLI binaries, default
features and Cargo jobs, dev scripts, no OS cache flush. Use one fresh
target per observation, no incremental store, `KAGARI_OBSERVE` and
sequential processes. Wall includes startup, acquisition, emission and
exit. CPU and peak working set are Windows process counters. VM runs are
separate. Generate with [scale04_inputs](../../../scripts/scale04_inputs.py)
using `generate(path, 100000, "split")`. Count shared sources once.
The five packages have six edges, 97,487 business and 1,262 glue lines.
For an observable entry replace each i64 main with the following code.
This yields 98,755 lines in 257 files, 3,153,562 source bytes.

```text
use std::io::println;
pub fn main() {
    val result = main_checksum(1234567i64);
    val broad = broad_trace(1234567i64);
    println("sum={result} broad={broad}");
}
```

Build game and viewer KAPPs together offline with four workers
on the same input locations as each separate selection, starting without
a lockfile. For [external units](method.md#two-applications-sharing-a-diamond)
stage only one package at a time. Keep package names, direct and
transitive edges. Disable incremental compilation and strip debug data
on applications. The standalone driver uses one worker.
These are different product routes and job settings. Compare execution
across routes and exact bytes within a route.

| Builds | Wall s | CPU s | Peak MiB | Syntax parses | Checked files | Body checks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Game alone | 5.420 | 4.875 | 519.9 | 306 | 315 | 5,296 |
| Viewer alone | 3.435 | 4.750 | 519.6 | 306 | 315 | 5,296 |
| Separate total | 8.854 | 9.625 | 519.9 | 612 | 630 | 10,592 |
| One selected graph | 6.197 | 7.891 | 546.7 | 308 | 368 | 5,772 |
| Three external producers | 2.786 | 2.734 | 226.4 | 498 | 525 | 7,104 |
| Game from pairs | 4.951 | 4.891 | 497.2 | 306 | 315 | 5,296 |
| Viewer from pairs | 4.888 | 4.891 | 497.5 | 306 | 315 | 5,296 |
| External total | 12.625 | 12.516 | 497.5 | 1,110 | 1,155 | 17,696 |

Input discovery parses fell from 510 to 257. Source acquisition took
283 versus 147 ms, provider setup 37 versus 18 ms and dispatch 828
versus 443 ms. The second projection bound three packages with 262
logical modules and 4,855 callable contracts. It still checked 53 files
including platform providers. Shared analysis avoided 4,820 body checks
at a 26.8 MiB higher peak. Each image still planned 5,729 distinct
script instances. Wall observations include unrelated system activity.
No sustained throughput or optimal job count follows.

The three external pairs total 54,851,050 bytes. Each middle producer
read 2,975,859 bytes from rules. Each application read all three pairs,
reconstructed 253 documents and checked all three suppliers. Reconstruction
took 214 and 209 ms. Supplier verification including semantic work took
1,675 and 1,700 ms. External checks cannot be elided by passing a digest.
With sources removed, both game outputs gave 976577927 and 59873961903.
Both viewer outputs gave 976577927 and 59873961904. The shared and
individual KAPPs matched byte for byte at 2,752,182 and 2,752,156 bytes.
The standalone images were 2,736,473 and 2,736,788 bytes under different
module identities and debug policy.

**Invalidation control.** Extend the [small diamond](method.md#two-applications-sharing-a-diamond)
with public calculate calling private generic adjust in rules. Combat
specializes it for i32 and exposes a generic forwarder used only by viewer
at 3.5. Each build has only its own source. After changing private base
from 10 to 20, the stale middle inputs failed selection, both members of
all three rebuilt pairs changed and both scores went from 23 to 43.
The original image still returned 23. Viewer also printed 3.5. Private
and unaliased transitive access failed with unknown-name diagnostics.
Prime and changed five-process builds each checked 2,371 bodies including
platform code and admitted eight external suppliers. Both changed images
matched their respective cache-disabled controls, each of which checked
three suppliers and 476 bodies. Changing only game then gave 44 and
viewer replayed 43 with no supplier or body checks.

Only compiler-owned live suppliers skip upstream checking on a miss.
An exact product hit does not populate a batch. Disk records are bound
to the root that computed them. A later process lacking those records
can recompute work, especially if only the second root changes.
See [the second-root control](regression-cases.md#the-next-build-of-the-second-application)
for the resulting difference in work on a later edit.
