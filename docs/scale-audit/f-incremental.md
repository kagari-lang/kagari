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

### Step 16 · Recheck ordinary direct calls independently

Adding an unused declaration changed the workspace key before Sema
could compare any recorded read. Computing that digest took only
0.33 ms in the control below. Lost body matches were the issue.
The [disk key](../../crates/kagari-sema/src/typeck/check/body_memo.rs)
uses the same stable owner, span-free content and resolved callable
facts as resident updates. It hashes the owner's signature with the
[caller's answer encoder](../../crates/kagari-sema/src/typeck/queries/fingerprint.rs).
That includes parameter names and order omitted by the content hash.
Only unbounded free functions using builtin or parameter types,
literals, locals, parameters and ordinary direct calls use this key.
The existing codec independently rejects incomplete facts. Caller
resolution and access checks still run and direct targets must match.

This follows [rustc's ordered validation and stable identifiers](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
and the Rust 1.85.0 comparison above. Kagari checks prepared answers
until the first difference. It cannot force arbitrary missing queries.
Operators, formatting, candidate selection, bounds, constants and
statics retain workspace and prerequisite invalidation. Resident
diagnostics retain the original key and geometry checks. Constant
evaluation, demand selection, optimization including inlining, linking
and publication remain independent. A body hit never selects old code
or supplies source ranges.

The six-body test first reproduced zero hits on adding an unrelated
struct. Three bodies now rebind and three involving addition recheck.
A same-arity result change with the same target rejects the recorded
answer. Mismatched arguments, result and competing trait imports
matched forced codes, byte ranges and excerpts. The competing trait
call itself lies outside the codec. A changed local constant, shifted
origins, a new inferred generic demand and a damaged generation matched
fresh package bytes and fingerprints. The edited branch still reuses
five bodies and three MIR instances. The read-list test independently
changes a missing answer and adds a method after the old winner.

**One process per build.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
default Cargo parallelism and CLI features, dev CLI and scripts.
Isolated `be6d400a6` with 07 Sema and 13–14, then this key alone.
Generate `split` at 100000 with [scale04_inputs](../../scripts/scale04_inputs.py),
seed 42. For each compiler start with an empty target and run
`kg build --offline --incremental -p game --app -j 1` before and after
`apply_edit(root, "additive_decl")`. Use a separate `KAGARI_OBSERVE`
file per process and force the edited build with `--no-incremental`.
The OS file cache and concurrent builds were uncontrolled. CPU uses
GetProcessTimes. Sample PeakWorkingSetSize every 25 ms.

| Edited build | Body hits | Checked script bodies | MIR hits | Wall s | CPU s | Peak working set MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Workspace key | 0 | 4829 | 199 | 11.54 | 10.63 | 535.1 |
| Direct key | 236 | 4593 | 199 | 7.05 | 6.97 | 534.9 |
| Forced with direct key build | 0 | 4829 | 0 | 7.17 | 6.91 | 535.8 |

All edited KAPP bytes matched. The new run compared 239 answers and
rebound 236 of 267 prior records. The two cold runs took 12.90 and
8.66 s despite identical check counts. No end-to-end speedup follows.
Only 267 of 4828 initial script bodies encoded, well below the
retention ceiling. The remaining cost is largely outside the subset
of representable facts. Broader coverage must preserve round-trip
equality, query guards and fresh binding.

### Step 16 · Persist ordinary control flow

The earlier format could describe an addition and direct call but lost
the local bindings and assignments of a loop. The [record](../../crates/kagari-sema/src/typeck/table/persistent.rs)
now projects each expression, pattern, place and written type reference
in HIR order. It carries selected fields, method targets, call signatures,
positional enum payloads, and built-in propagation routes that perform no
conversion. An empty variant mapping differs from an absent mapping.
Literals are rebound from the current syntax with their checked type.
The [type dictionary](../../crates/kagari-sema/src/typeck/table/persistent/dictionary.rs)
shares repeated body values. It encodes shallow aggregates with leaf
children and reuses the stable definition wire table without introducing
an executable-layer dependency. A record cannot recursively expand.
The existing per-record limits apply. Unrepresented types, tables,
coercions or nested demands fail the whole-facts equality check on save.

A change of alias target can invalidate an annotation whose initializer
and body text are unchanged. The direct key now limits bindings to plain
unannotated names. Methods, protocol operators, matches and propagation
all keep the conservative key. An ordinary helper body edit can reuse
them, while a workspace header edit can still miss them all. This is the
remaining loss of precision on the declaration control. Closures,
interface coercions, nested type payloads, custom propagation calls and
non-free functions remain outside this record family.

On the split workload above, substitute the `leaf` edit for the declaration
addition. The larger records made ordered validation visible. The first
trial used 522 ms of 1020 ms in restore for 58,475 query checks. Siblings
often ask the same question. [Module answers](../../crates/kagari-sema/src/typeck/queries.rs)
retain at most one maximum read list's worth of answers until the
module's immutable indexes expire. Workers share no mutable entries.
Each hit charges the original expansion to the body so order cannot
change persistence eligibility. Each recording preserves its own first
read order. Both wide runs produced the same 3,324 hits and 58,475
comparisons. The last run shared 72,100 answers across cold recording
and validation within the edited build. Read validation took 78 ms.

| Leaf edit, one observed process | Body hits | Checked | Read bytes | Restore s | Function checks s | Wall s | CPU s | Peak working set MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Earlier codec with direct key | 266 | 4562 | 113837 | 0.013 | 2.904 | 11.24 | 9.92 | 544.1 |
| New codec, independent answers | 3324 | 1504 | 8404283 | 1.020 | 0.933 | 9.98 | 9.00 | 574.6 |
| New codec, module answers | 3324 | 1504 | 8404283 | 0.697 | 0.895 | 13.61 | 9.58 | 574.1 |

All three incremental runs reused 198 concrete MIR instances. Their
edited KAPP bytes matched all three forced builds. Initial coverage rose
from 267 to 3,325 of 4,828 script bodies, below both generation ceilings.
The larger frames cost about 8.3 MB of additional reads. Wall time for
the three forced runs ranged from 8.27 to 16.34 s under concurrent
compilation. The measured work reduction and increased storage are clear.
An end-to-end time advantage remains unproven. Retain the step 18
frame, duplication and eviction controls for larger sessions.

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
