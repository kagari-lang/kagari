# H. Package discovery and input authority

[Audit index](README.md) · Steps 04, 11–12, 19. Snapshot `896408c6d`.

A replacement supplies bytes for an existing document. A filesystem
rescan must also discover new children and conflicts. An open editor
buffer can override the same disk path. Those requests differ in what
the caller actually knows.

```mermaid
flowchart LR
    CLI[kg project] --> P[ProjectDiscovery]
    Disk[SDK package replay] --> P
    P --> G[Resolve graph once]
    G --> R[Capture each selected root]
    R --> M[Discover each reachable package]
    M --> C[Complete ProgramInputs]
    C --> A[Analyze]
    Edit[SDK file replacements] --> S[Edit prior snapshot]
    S --> A
```

```mermaid
flowchart TD
    D[ProjectDiscovery] --> G[ResolvedGraph]
    D --> R[Per-root ProgramCapture]
    R --> M[Package discoveries]
    R --> I[Optional complete ProgramInputs]
    E[SDK replay] --> B[Installed CheckedInputs]
    B --> P[Prior physical parses]
    T[Acquisition tree] -. borrows by origin .-> P
    L[Editor reader] --> O[Open overlays before disk]
```

## H1 · High · Shared supplier discovery repeats per root

[CLI selection](../../crates/kagari-cli/src/project.rs#L286-L311) enters
[one resolved graph](../../crates/kagari-package/src/project.rs#L65-L97).
Each selected root [walks its own closure](../../crates/kagari-package/src/snapshot.rs#L165-L200)
and calls module discovery, including suppliers shared with another root.
For R selected roots containing one common package with F files, that
package accounts for R × F file visits on complete inputs, before extra
child probes. This counts requests, not physical disk misses or checking
time. Within a root the closure already deduplicates a diamond.

**Simpler scope.** Compare request-local reuse of a discovery only for
the same immutable input view, selected supplier, directory, limits and
resolution policy. Retain per-root visibility, diagnostics, cancellation,
program fingerprints and output ownership. Measure live discovery bytes
and release after the final root. Avoid retaining all roots to save reads.
A mutable Host input needs a snapshot guarantee before sharing. A second
CLI process requires fresh authority. Step 19 cannot fix this upstream
work by deduplicating code generation alone.

## H2 · High · Reusing a parse still requires acquisition

[Package replay](../../crates/kagari/src/engine/source/replay/package.rs#L60-L123)
builds a map of prior physical parses, then reads inputs. [Selection](../../crates/kagari-package/src/modules.rs#L399-L433)
checks options, diagnostics and exact text before reusing a parse. [Each
external child](../../crates/kagari-package/src/modules.rs#L487-L508)
checks both `a.kgr` and `a/mod.kgr`. Creating the second path can make
a previously valid first path ambiguous even when every known byte
matches. The [500k addition](../performance-baseline.md#rebinding-and-declaration-invalidation)
spent 220.01 of 324.25 ms in discovery in the recorded run.

[Supplied edits](../../crates/kagari/src/engine/source/replay.rs#L253-L296)
avoid this traversal but [count editable files](../../crates/kagari/src/engine/source/inputs.rs#L179-L210)
even for one replacement. This confirmed linear pass has unmeasured
weight. Test using the existing normalized target and ownership checks
while consuming edits, before removing any guard against excess input.
[Editor reads](../../crates/kagari-analyzer/src/workspace/local.rs#L46-L110)
give overlays precedence. Reusing the disk parse blindly would lose edits.

**Step 11 experiment.** Instrument `SourceInput::read` and parse reuse
by origin, bytes and root on a two-root workspace. Compare one supplied
edit, a disk edit, an unchanged rebuild, a new conflicting child, a
manifest or lock change, an overlay closing and dropped change events.
Match clean discovery including missing paths, ordering and failure
rollback. Exercise [parse controls](../../crates/kagari-package/src/modules/input_tests.rs#L92-L145)
and [SDK replay](../../crates/kagari/src/engine/source/replay.rs#L329-L367).
Only an authoritative complete change set can skip validating unaffected
inputs. Keep a full read path on uncertain coverage. [Rust 1.92 rust-analyzer
VFS](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/vfs/src/lib.rs)
separates content and membership changes. Kagari also admits one-shot
filesystem callers without a resident VFS.

## 11 · One acquisition, independent roots

The [capture](../../crates/kagari-package/src/snapshot.rs) borrows one
resolved graph and provider under fixed limits. An exact selection fixes
the directory, root, Host revision and aliases within that graph. Reuse
the recovery report and complete package independently. A retained
Program keeps the source tree and fingerprint after the report and
selection index drop. Physical collisions and closure hashes stay
root-local.

[Cargo 1.92 PackageSet](https://github.com/rust-lang/cargo/blob/rust-1.92.0/src/cargo/core/package.rs#L270-L281)
holds one package per exact ID for a set of sources. Kagari also handles
recoverable failures and [providers](../../crates/kagari-package/src/input.rs)
with changing observations. The [rust-analyzer VFS](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/vfs/src/lib.rs#L1-L23)
tracks changes delivered to file identities. Kagari has no complete
event guarantee for disk callers. Reacquisition probes both child
spellings and rechecks lock and manifests. Supplied edits change only
named captured documents.

### Single diagnostic samples

Baseline `b371c2522`, Windows x64 i9-12900K, Rust 1.100.1 MSVC, workspace
test profile, default features and Cargo parallelism, no cache flush on
a shared machine. In [graph tests](../../crates/kagari-package/src/graph/tests.rs)
use `shared_discovery_has_one_request_lifetime_and_independent_root_reports`.
Load game and tool by name, then all members including implicit shared.
Count successful virtual KGR reads, bytes, missing nested children and
actual discovery parses. Toggle only the stable-view promise. Use the
[06 allocator](j-residency.md#06--source-free-control) to measure live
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

For [editor additions](../../crates/kagari-analyzer/src/workspace/local.rs)
reuse the [atomic base update](../../crates/kagari-source/src/source_database/physical.rs).
Only additions and absent files need disk text. Seed one owner set,
including reserved documents. Overlays keep their IDs and text. From
empty, N distinct absolute paths required N(N−1)/2 prior-owner comparisons.
A batch uses N membership checks against the initially empty set. The
ordered path map still costs logarithmic operations. For 1,000 / 2,000 /
4,000 empty documents, individual set calls including an input map
clone took 12.4 / 29.7 / 114.2 ms versus 2.0 / 4.9 / 11.9 ms for a
consumed batch. The input clone on only one route limits comparison.

For the SDK [combat edit](../../crates/kagari/src/engine/source/replay.rs),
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

The integrated test build initially saw stale local dependencies
(`E0407` for `InputTree` and `E0277` for reverse iteration).
Cleaning only the test profile for kagari-source and kagari-package
restored the actual interfaces. The same filtered package, analyzer
and SDK tests and workspace Clippy passed.
