# F · What survives an incremental build

[Audit index](README.md)

Scope covers [steps 16–18](../implementation-roadmap.md#1619-reuse-work-across-processes) at `896408c6d`.
The paths and limits below are source observations. Counts for generated workloads are predictions.
The [tool contract](../spec/toolchain-tools.md#exact-build-reuse) separates exact product replay from
[local compiler sessions](../architecture.md#local-compiler-sessions). Losing every session record must still allow a valid build.

## Current execution

```mermaid
flowchart TD
    K["kg build with reuse, per selected root"] --> A["Check current ticket, exact inputs and delivery"]
    A -->|"valid"| E["Verify delivery outside lock, recheck revision and epoch, export"]
    A -->|"miss or damaged product"| B["Read available sessions, compile package"]
    E -->|"delivery verification failed"| B
    B --> C["Rebind or check bodies, plan demands, reuse or lower MIR, emit Compact"]
    C --> D["Check package fingerprint and writer ticket, commit products, swap history and export"]
    S["kgc with incremental directory"] --> L["Capture source and external libraries"]
    L --> O["Look up exact cacheable products"]
    O -->|"hit"| R["Decode and replay products"]
    O -->|"miss"| V["Compile supplied units and consumer"]
    V --> T["Complete requested outputs"]
    R --> T
```

Follow [project dispatch](../../crates/kagari-cli/src/project.rs#L147-L196), [ticket selection](../../crates/kagari-cli/src/project/store.rs#L113-L132)
and [driver work on a miss](../../crates/kagari/src/engine/source/driver/incremental.rs#L74-L118).
A stale ticket fails. Cancellation propagates. The [standalone branch](../../crates/kagari-cli/src/standalone.rs#L235-L284)
has [exact product decoding](../../crates/kagari-cli/src/standalone/cache.rs#L106-L157) only. [G](g-libraries.md) traces supplier costs before this lookup.

## Data ownership

```mermaid
flowchart TD
    T["CLI ticket for one root"] --> M["Manifest revision, claims and managed product objects"]
    T --> H["Optional sessions.bin, two generation frames"]
    H -->|"borrow bytes during build"| Q["Driver QueryInputs plus current environment"]
    Q --> S["Sema BodySession for this snapshot"]
    S --> B["Body layer, validated by Sema"]
    S --> D["Derived layer, validated by compiler lowering"]
    B --> P["Each layer owns previous ordered map and mutex protected next generation"]
    D --> P
    P -->|"encode selected records"| G["Driver generation with bytes and separate body and MIR counts"]
    G -->|"CLI publishes bytes only"| H
```

The [domain](../../crates/kagari/src/engine/source/driver/incremental.rs#L41-L69) binds toolchain, root selection,
providers, analysis environment and compiler. [Layers](../../crates/kagari-sema/src/db/persistence.rs#L38-L106)
merge newest first. A successful lookup grants no runtime, installation or reload authority.

## F1 · High · A single header edit can prevent every disk read-set comparison

[Workspace hashing](../../crates/kagari-sema/src/db/semantic_cache.rs#L29-L113) includes all participating module inventories, impl occurrences and imports.
[Body keys](../../crates/kagari-sema/src/db/semantic_cache.rs#L242-L267) mix that result with required constants, limits, owner and effective body.
[Restore](../../crates/kagari-sema/src/typeck/check/body_memo.rs#L226-L266) requires a key hit **before** validating reads, binding current slots and promoting the result.
Change a field type in an unrelated, participating struct. If the workspace digest changes, all B prior body keys in that workspace change.
A fresh process can miss B times even when no recorded answer changed. This is conservative invalidation. No stale result was demonstrated.

Keep that guard until [name resolution, protocols and trait proofs](../../crates/kagari-sema/src/typeck/queries.rs#L220-L246) have complete dependencies.
A newly applicable impl can change selection without changing the old winner. [Absent answers and ordered reads](../../crates/kagari-sema/src/typeck/queries.rs#L279-L325)
matter too. Exceeding 4,096 distinct reads or failing to capture an answer discards the recording.
For step 16 let Sema locate candidates by stable owner and body within the current domain only for demonstrably complete query families.
Compare current answers in recorded order, stop at the first difference and rebind current origins. Preserve coarse keys for everything else.
[Rust 1.85.0 dependency graph](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/dep_graph/graph.rs#L703-L805)
reuses previous dependencies recursively and can force unknown queries. Kagari's partial read list cannot certify the same coverage.

Extend the [six-body control](../../crates/kagari/src/engine/source/driver/incremental/tests.rs#L101-L166) with the unrelated header, then introduce a competing candidate.
Compare forced diagnostics, ranges, outputs and checks. The existing body edit expects five body hits and three MIR hits.
[Lowering](../../crates/kagari-compiler/src/source/lower/function/reuse.rs#L151-L200) only admits narrow tails such as a scalar, parameter or eligible direct call.
Count new concrete demands separately from failed body reuse.

## F2 · High · Two generations can retain the same prefix and repeatedly encode the rest

[Each layer](../../crates/kagari-sema/src/db/persistence.rs#L17-L23) admits 4,096 records, 16 MiB including overhead and 256 KiB per record.
[Selection](../../crates/kagari-sema/src/db/persistence.rs#L209-L242) evicts the greatest fingerprint and lowers a ceiling under a mutex.
[Save](../../crates/kagari-sema/src/typeck/check/body_memo.rs#L268-L285) already paid for [capture, round-trip binding and serialization](../../crates/kagari-sema/src/typeck/table/persistent.rs#L41-L73) before this decision.
These thresholds restrict optional coverage. Increasing them leaves the repeated work intact.

Consider 10,000 stable eligible keys with hypothetical 512-byte payloads in one layer.
The retained prefix takes 4,096 × 548 + 41 bytes, below 16 MiB. Force successive exact misses by editing a separate unrecordable body while keeping the keys stable.
Both generations select the same 4,096 keys. At least 5,904 have no disk candidate on each fresh build despite valid dependencies.
This example assumes no other reuse path. Different key sets can benefit from the second generation.

In 18 first skip fresh encoding when the current ceiling already excludes the key. Preserve prior lookup and recheck at insertion without holding a lock across encoding.
Compare ascending and descending submission, one and many workers, attempted bytes, discarded bytes and retained keys. Descending order may save nothing.
Require identical selected records and forced-build behavior. If coverage dominates, compare independently addressable bounded records with shared unchanged payloads.

## F3 · Medium · A sparse lookup reads whole frames and publication rereads history

[CLI acquisition](../../crates/kagari-cli/src/project/store/sessions.rs#L19-L36) may read two 32 MiB frames under a shared lock.
[Frame checks](../../crates/kagari-cli/src/project/store/sessions.rs#L78-L110) skip a damaged payload but stop at a broken length.
[Parsing](../../crates/kagari-sema/src/db/persistence.rs#L259-L312) verifies the seal and materializes complete valid maps before any lookup.
With S valid payload bytes and R records, setup scans S bytes and takes up to O(R log R) map work before even one O(log R) lookup.
[Staging](../../crates/kagari-cli/src/project/store/sessions.rs#L113-L152) rereads the first distinct predecessor under the writer lock.
Reusing the precompile copy risks losing a concurrent repair under the same manifest revision.

For step 18 measure frame bytes, peak live buffers, distinct hits and writer hold time separately from [exact delivery checks](../../crates/kagari-cli/src/project/store/snapshot.rs#L13-L48).
Compare an immutable per-root record index with atomic selection of the current predecessor and bounded reclamation against the existing file.
Keep [ownership, clean epoch and commit order](../../crates/kagari-cli/src/project/store.rs#L146-L218).
Replay [concurrent publication and clean](../../crates/kagari-cli/src/project/store/tests.rs#L14-L34) and [damage recovery](../../crates/kagari-cli/src/project/store/tests.rs#L133-L155).
Reject added storage complexity if sparse reads save less than indexing, validation and cleanup cost.
