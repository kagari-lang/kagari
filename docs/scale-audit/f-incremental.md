# F · What survives an incremental build

[Audit index](README.md)

Scope covers [steps 16–18](../implementation-roadmap.md#1619-reuse-work-across-processes) at `896408c6d`.
The initial observations are followed by measured controls for steps 16 and 18.
MIR counts below describe the earlier implementation. See
[the isolated comparison](#isolating-scalar-replay) for its removal.
The [tool contract](../spec/toolchain-tools.md#exact-build-reuse) separates exact product replay from
[local compiler sessions](../architecture.md#local-compiler-sessions). Losing every session record must still allow a valid build.

## Current execution

```mermaid
flowchart TD
    K["kg build with reuse, per selected root"] --> A["Check current ticket, exact inputs and delivery"]
    A -->|"valid"| E["Verify delivery outside lock, recheck revision and epoch, export"]
    A -->|"miss or damaged product"| B["Read available sessions, compile package"]
    E -->|"delivery verification failed"| B
    B --> C["Rebind or check bodies, plan demands, lower MIR, emit Compact"]
    C --> D["Check package fingerprint and writer ticket, commit products, swap history and export"]
    S["kg compile with incremental directory"] --> L["Capture source and external libraries"]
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
    T --> H["Optional sessions.bin per package, two generation frames"]
    H -->|"transfer frames for admission"| Q["Driver QueryInputs plus current environment"]
    Q --> S["Sema BodySession for this snapshot"]
    S --> P["Validated body map and mutex protected next generation"]
    P -->|"partition selected records by package"| G["Driver generation with frames and body counts"]
    G -->|"CLI publishes bytes only"| H
```

The [domain](../../crates/kagari/src/engine/source/driver/incremental.rs#L209-L255) binds toolchain, selections,
providers, analysis environment and compiler. [Body histories](../../crates/kagari-sema/src/db/persistence.rs)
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
Compare forced diagnostics, ranges, outputs and checks. The body edit expects five body hits.
[Lowering](../../crates/kagari-compiler/src/source/lower/function.rs) plans the current instances.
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
[Selection](../../crates/kagari-sema/src/db/persistence.rs) evicts the greatest fingerprint and lowers a ceiling under a mutex.
Before step 18, [save](../../crates/kagari-sema/src/typeck/check/body_memo.rs) always paid for [capture, round-trip binding and serialization](../../crates/kagari-sema/src/typeck/table/persistent.rs) before this decision.
These thresholds restrict optional coverage. Increasing them leaves the repeated work intact.

Consider 10,000 stable eligible keys with hypothetical 512-byte payloads in one layer.
The retained prefix takes 4,096 × 548 + 41 bytes, below 16 MiB. Force successive exact misses by editing a separate unrecordable body while keeping the keys stable.
Both generations select the same 4,096 keys. At least 5,904 have no disk candidate on each fresh build despite valid dependencies.
This example assumes no other reuse path. Different key sets can benefit from the second generation.

Step 18 skips fresh encoding when the current ceiling already excludes the key. The compiler preserves prior lookup and rechecks at insertion without holding a lock across encoding.
The [selection test](../../crates/kagari-sema/src/db/persistence.rs) submits 4,099
ordered one-byte records forward and backward. Ascending submission attempts
4,097 payload bytes and discards one. Descending attempts 4,099 and discards
three. Both retain the first 4,096 keys, with another 36 bytes per record
on disk. A prior candidate remains usable beyond the ceiling.

## F3 · Medium · A sparse lookup reads whole frames and publication rereads history

[CLI acquisition](../../crates/kagari-cli/src/project/store/sessions.rs#L19-L67) may read two 16 MiB frames per package under a shared lock, up to 64 MiB in total.
[Frame checks](../../crates/kagari-cli/src/project/store/sessions.rs#L126-L170) skip a damaged payload but stop at a broken length.
[Parsing](../../crates/kagari-sema/src/db/persistence.rs) verifies the seal and admits complete valid frames before any lookup.
With S valid payload bytes and R records, setup scans S bytes and takes up to O(R log R) map work before even one O(log R) lookup.
[Staging](../../crates/kagari-cli/src/project/store/sessions.rs#L174-L226) rereads the first distinct predecessor under the writer lock.
Reusing the precompile copy risks losing a concurrent repair under the same manifest revision.

### Step 18 · Ownership and selection

Following [Rust's query model](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html),
stable declaration identities can be hashed directly from their structural
path, including every parent. Kagari rebinds checked bodies against
current inputs and plans the concrete calls on each build miss. A complete dependency graph would
permit skipping more work. See [local sessions](../architecture.md#local-compiler-sessions)
for the record contract.

**Leaf edit.** One observation per configuration on Windows x64,
i9-12900K, 24 logical processors, Rust 1.100.1. Use default Cargo jobs,
`cargo build --release -p kagari-cli --bin kg --features aot`, default
script profile, warm filesystem without flushing and fresh processes.
Other builds shared the machine. In [the generator](../../scripts/scale04_inputs.py)
use `generate(directory, 100000, "single")`, select the 98,660-line
game project, change the first `leaf_salt` literal in
`src/l2/g000/m00000.kgr` from `5i64` to `6i64` then `8i64`.
The control included an intermediate `7i64` edit. Each measured edit
changes one byte with two prior generations. For each compiler use a
fresh target directory, then keep it for successive builds. Use a fresh
output and `KAGARI_OBSERVE` file per invocation.

```text
kg build --manifest-path game/Kagari.toml --incremental --target-dir <dir> -o <out>.kbc -j 4
```

Compare step 16 with matching observation spans, step 18 and the final
source with `--no-incremental`. Poll process working set and private bytes
every 5 ms. Wall includes startup, delivery and exit. All three KBC files
matched. Both incremental runs checked 1,504 bodies and rebound 3,324.
MIR hits rose from 198 to 201 of 5,028 instances.

| Build | Process s | Peak working set MiB | Peak private MiB | Frame bytes | Read ms | Decode ms | Writer lock ms | Session stage ms |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 16 | 3.48 | 566.05 | 563.47 | 16,808,702 | 16.42 | 12.10 | 57.84 | 27.28 |
| 18 | 4.60 | 541.39 | 537.71 | 16,809,160 | 14.92 | 7.67 | 76.04 | 33.54 |
| Forced | 5.02 | 525.29 | 522.44 | 0 | — | — | — | — |

Frame bytes exclude two 68-byte headers. The CLI releases 16.03 MiB
after admission, before body checking. Of 3,527 stored records in the new
run, 3,525 matched prior payloads. Borrowed parsing avoids allocating
a second payload for shadowed keys. The writer includes staged sync,
manifest and export work. Session staging inside that interval still
rereads 8,404,351 or 8,404,580 predecessor bytes respectively, but
[streams the parts](../../crates/kagari-package/src/storage/publication.rs)
without a combined frame buffer. The [publication test](../../crates/kagari-cli/src/project/store/tests.rs)
covers competing writers, cancellation, cleanup, stale tickets, corrupt
and truncated generations. Timing and process peaks cannot isolate
individual changes.

**Independent records trial.** In a release probe on the same host use
the two verified step 16 frames (16,808,838 bytes). Of 3,526 distinct layer and key pairs,
3,522 appear twice with identical payloads totaling 8,277,303 bytes.
Pack one copy per key, with two generation IDs, a u32 count, 74 bytes
per entry (layer, generation mask, 32-byte key, u32 offset and length,
BLAKE3 digest), then a 32-byte index digest. This takes 261,024 index
bytes and 8,277,589 payload bytes. Building from resident frames took
9.36 ms and writing with sync took 6.53 ms. Reading and checking the
index and one middle record took 0.36 ms for 263,289 requested bytes.
Reading the 3,522 hits in sorted order including map assembly took
13.09 ms for 8,538,327 bytes. This optimistic trial omits distinct
payload variants, concurrent repair and reclamation. In this dense case
even the entire original read and decode were below 1% of process wall.
A shared index would also couple recovery of the two generations.
Keep the two independently sealed frames, atomic replacement and existing ceilings.

### Step 18 · Instance and object reuse

**Scalar call control.** Same host and commands. Generate eight public
modules `mI` with a private `fn choose<T>(a: T, b: T) -> T { a }` each.
For J from 0 through 524 emit public `stepJ(seed: i32) -> i32`
returning `choose(choose(I+J, seed), I+2*J)` using evaluated integer
literals. Change the entry from `m0::step0(0)` to `m0::step0(1)`.
Of 4,209 instances, prior MIR hits rose from eight to 4,096. Sema
rebound 4,095 bodies and checked 114. Cold capture attempted 4,207
body saves and encoded 4,208 MIR records. Three exclusions preceded
encoding and 223 evictions followed. One and four workers produced
identical session files and KBC. Forced KBC matched. The [SDK test](../../crates/kagari/src/engine/source/driver/incremental/tests.rs)
also changes equal-typed parameter positions, argument order and an
unused concrete type argument against forced builds. Coverage still
excludes control flow, protocols and generated adapters. The latter
retain full parent identity. No Compact fragments are persisted.

Four-worker process wall changed from 0.47 to 1.73 s. Summed lowering
spans rose from 59.71 to 192.18 ms, including one 56.64 ms span.
Current shape matching, validation, demand and budget replay still cost
work. The counts demonstrate broader binding coverage. These samples
provide no evidence of an end-to-end speedup.

**Integration.** The decoded candidate previously duplicated the typed
sequence already needed for operand and call validation. The final path
streams that sequence into the stable key, compares its storage encoding
directly against the entire saved recipe and replays the matching steps.
This eliminates a second step array, decoder and temporary canonical byte
buffer. The cold path still compares against independent MIR. Keys changed,
so the two bounded selections need not evict the same instances as above.

With the same nested-call input, default release CLI features and fresh
targets on the same machine, the final four-worker control hit 4,095 of
4,209 MIR instances, checked 114 script bodies and reused 4,095. Cold
capture skipped two encodings and later evicted 224 records. Serial and
four-worker session bytes matched. Both KBC files matched a forced
four-worker build. Process wall was 0.551, 0.452 and 0.450 s respectively
for the edit. The incremental four-worker lowering spans totaled 57.12 ms.
The small program still pays for checking and replaying call operands,
planning instances and producing a verified linked image. The leaf
measurements above precede this final change to key and comparison handling.

**AOT object trial.** Use the [513-body input](k-backends.md#step-15--offline-handoff)
with four workers and LLD 16.0.4 on the same host. In a temporary
same-process control save the 364,499-byte COFF object after image
projection and Cranelift emission, plus 4,617 bytes for presence,
code and stack sizes per slot (one byte and two little-endian u32s).
Hash with BLAKE3 and verify on read. Check both against the original
object and evidence, rebuild export bindings using the same verified
artifact and dependencies and publish each through the normal linker
to separate fresh destinations. Preparation took 244.67 ms, save
1.37 ms and warm restore and rebind 0.46 ms. The restored object
linked in 404.20 ms within 441.09 ms of publication. Fresh linking
took 668.23 ms within 676.05 ms. KBC, DLL and manifest bytes matched.
The single text section had zero relocation records. Calls use the
invocation context and external relocations are rejected. This samples
real linking but cannot quantify nonzero relocation cost.

The trial knows the original object. A disk cache would have to prove
code and stack evidence, target settings and whole-graph inlining
dependencies again after edits. Keep exact native bundle admission
separate from disposable compiler sessions.

### Isolating scalar replay

Compare the [pre-removal implementation](https://github.com/kagari-lang/kagari/blob/6129c37c97d5ce44292f222028f2c0c79796ec86/crates/kagari-compiler/src/source/lower/function/reuse.rs)
with ordinary lowering in the **same** release binary. At `6129c37c9`,
temporarily gate only the driver's `with_mir_session` call per process.
Count entries to the ordinary named-function Builder branch in
[lower_function](../../crates/kagari-compiler/src/source/lower/function.rs)
and recorder starts in [body checking](../../crates/kagari-sema/src/typeck/check.rs).
Use `cargo build --release --locked -p kagari-cli --bin kg` with default
features and Cargo parallelism. Windows x64, i9-12900K, 24 logical CPUs,
Rust 1.100.1 MSVC, warm build and filesystem caches without flushing.
One diagnostic observation per configuration, including tracing overhead.
Use the [leaf command](#step-18--ownership-and-selection) with `--offline`,
dev scripts, four workers and separate fresh stores at the same source
path. Run enabled then disabled for each input, keeping each store across
edits. Use the eight-module control above and the 98,660-line game
(`5 → 6 → 8`, measure the last edit). Compare the entire package
`sessions.bin` after every step. Each pair was byte-identical.
The empty MIR envelope remained in the disabled control.

| Input | Sema checked / rebound | Recipes built / hits | Builder on / off | Extra bytes read / written | Summed mir.lower ms on / off | Process s on / off |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Nested cold | 4,209 / 0 | 4,209 / 0 | 4,209 / 4,209 | 0 / 490,117 | 91.48 / 53.49 | 0.526 / 0.485 |
| Nested edit | 114 / 4,095 | 4,209 / 4,095 | 114 / 4,209 | 490,117 / 980,234 | 54.17 / 55.23 | 0.455 / 0.461 |
| Leaf cold | 4,828 / 0 | 202 / 0 | 5,759 / 5,759 | 0 / 8,580 | 907.00 / 903.70 | 3.461 / 3.395 |
| Leaf edit | 1,504 / 3,324 | 202 / 201 | 5,558 / 5,759 | 17,160 / 17,160 | 947.31 / 951.69 | 3.326 / 3.329 |

Use `KAGARI_OBSERVE` counts for `mir.supported_functions`, `session.mir_hits`,
`session.read_bytes` (prior payload) and `session.write_bytes` (full publication).
The leaf considered 5,028 package functions for replay. Builder counts
also include functions outside those packages. Both edited products matched
forced builds (0.457 and 3.339 s respectively). Summed spans can overlap.
The small warm differences do not establish a speedup.

For `outer(inner(x), 7)`, a hit still reconstructed the current ordered
loads and calls, hashed them, compared their encoding with saved bytes
and executed the reconstructed steps. Misses also translated ordinary
MIR back into steps. Even the high-hit case barely changed lowering
time while cold capture added work. Remove the recipe, reverse capture,
private step interpreter and derived frame. Retain ordinary lowering and
the independent forced-output controls. A future improvement to checked
call lowering should benefit both cold and warm callers.
