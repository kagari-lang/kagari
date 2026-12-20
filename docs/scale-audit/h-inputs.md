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
