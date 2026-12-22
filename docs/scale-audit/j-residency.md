# J · Runtime memory after installation

[Audit index](README.md)

[Steps 06, 09 and 10](../implementation-roadmap.md#deployment-and-runtime-memory) · Code at `896408c6d`. One installation and its actors.
[Step 23](../implementation-roadmap.md#scale-and-sustained-operation) varies actor count independently of coverage and retained versions.

**Measured previously.** The [mixed AOT study](../performance-baseline.md#mixed-package-aot-memory) at `76167f898` used Windows x64,
release, Cranelift Reloadable with fallback, 494,852 lines and one checksum. It predates reader changes.
Rust live requested bytes peaked at 420.37 MiB during link, fell to 159.80 MiB after link, then reached 159.84 MiB after the call.
The separate post-call process working set was 213.21 MiB. These measures overlap. Neither measures marginal actor cost.
The host prepared 35,407 Compact bodies. A separate trace entered 285 of 28,599 native bodies.
Unentered native bodies accounted for 27.87 MiB of origins, 16.47 MiB of instructions and 12.75 MiB of function boxes.
Those are allocation groups. Entry counts alone cannot establish how many bytes could be released.

## 06 · Source-free control

At `be6d400a6`, share the 05 input from [scale04_inputs.py](../../scripts/scale04_inputs.py)
(`generate(path, 100000, "single")`, game, 98,660 lines in 249 files).
Use `kg build -j 1 --incremental` on a fresh target. The resulting 2,920,730-byte
KBC was byte-identical to the one published by Cranelift Reloadable
[`AotBuild`](../../crates/kagari/src/program/aot.rs) with the matching instrumented build.
Load that trusted bundle with `AllowFallback` or verify its KBC independently.
Use one process per backend, Windows x64 i9-12900K, Rust 1.100.1 MSVC,
workspace release, default build parallelism, no file cache flush, one actor,
standard providers and SDK features `stdlib,aot-load,jit-entry-counts` without
defaults. These are single diagnostic samples on a shared host.

Track requested bytes with a global allocator wrapping System. Subtract
frees and replace old sizes on successful resize. Reset the peak to current
live bytes between stages. Sample process working set separately with
`GetProcessMemoryInfo`. Heap and process measurements overlap. Neither is
a measure of DLL text residency. Exclude offline compilation. Providers
used 5.23 MiB. Reading the KBC raised this to 8.01 MiB. Verification
reached 83.19 MiB with 76.66 MiB live on return. Release disk bytes
before linking. AOT load includes independent verification, digest and
symbol checks, with a combined peak of 83.33 MiB. Load return below
includes a small replacement template made from the verified product.

| MiB | VM | AOT | Tiered | Eager |
| --- | ---: | ---: | ---: | ---: |
| Live before link | 73.88 | 76.36 | 73.89 | 73.88 |
| Link peak | 87.36 | 89.83 | 147.98 | 384.15 |
| Installed | 37.03 | 37.74 | 92.13 | 107.65 |
| First checksum / second | 37.07 / 37.08 | 37.78 / 37.80 | 92.21 / 92.22 | 107.73 / 107.74 |
| Second broad trace | 37.35 | 37.89 | 92.49 | 108.00 |
| Working set peak through link | 101.34 | 104.71 | 166.96 | 469.56 |
| Reported native code at link | 0 | 7.69 | 0 | 40.67 |
| After patch publication, actor on predecessor | 37.34 | 37.88 | 92.44 | 108.02 |
| After adoption and broad trace | 37.31 | 37.90 | 92.41 | 107.97 |
| After actor drop | 37.03 | 37.74 | 92.21 | 107.64 |
| After program drop, providers live | 5.24 | 5.23 | 5.24 | 5.23 |

The seed 1234567 returned 976577927 for `main_checksum` and 59873961903
for `broad_trace` on every backend. Count actual Runtime transfers and
distinct body indices at [observation](../../crates/kagari-runtime/src/vm/jit.rs),
resetting per call. The following pairs are transfers / distinct bodies.
Private calls and expansions do not reenter Runtime.

| Entry | VM interpreted | AOT | Tiered interpreted before sampling threshold | Eager JIT |
| --- | ---: | ---: | ---: | ---: |
| First checksum | 2,566 / 255 | 2,610 / 261 | 2,566 / 255 | 183 / 38 |
| Second checksum | 2,566 / 255 | 2,610 / 261 | 2,566 / 255 | 157 / 14 |
| Broad trace, each of two calls | 25,923 / 1,949 | 26,649 / 1,977 | 25,923 / 1,971 | 595 / 168 |

Including private calls, eager counted 1,503 JIT entries on either
checksum and 12,330 per broad trace. For tiered only, reach 64 checksum
calls and wait for initial publication. The next checksum made 535 JIT
and 1,090 interpreted transfers. The next broad trace made 7,197 JIT
and 16,303 interpreted transfers with 51 installed entries in two batches.
This warmup peaked at 201.99 MiB. Worker timing can change that split.
For the binary patch replace `probe::private_bonus`, changing 11 to 13
and stripping the new body's debug records. Require a changed predecessor
and 59873961907 on the same bound broad entry. AOT then made 26,647
native transfers and interpreted the replaced body twice. The after-drop
figures include provider state. This measures a single adoption with
no escaped pins. [Long-lived owners](l-reload.md) require separate controls.

**Ownership decisions.** At verification return the 391,410 decoded
instructions occupy 615,396 vector slots (32.87 MiB, 11.96 MiB spare).
Sealed flow uses 15.86 MiB including 10.45 MiB in operand rows. Count
vector capacities and boxed payloads at their owners. Both tables overlap
the frame and slot preparation in [link](../../crates/kagari-bytecode/src/verify.rs).
Shorten this overlap in 08 before changing admission.

Across 7,431 prepared bodies VM held 390,583 origin keys in 206,538
runs (7.56 MiB including Arc headers), 4.48 MiB of instructions,
4.43 MiB of value frame plans (53,097 accesses at 314,002 ordinals),
3.34 MiB of local body-index/function pairs and 1.33 MiB of debug local
and Watch type rows excluding indirect data. The index itself contributes
only four bytes per pair before padding. In a separate VM pass count
distinct original-bank root map allocations by Arc identity, then compare
all locals, lane boundaries, points, phases and masks. Only 140 distinct
maps (45,472 bytes) occurred across 5,447 allocations (1,986,936 bytes).
Test sharing complete immutable maps in 09 alongside origins and site
indexes. Preserve distinct native placement.

The tiered link retained 55.09 MiB more than VM before compilation.
Separately, projecting all 7,431 bodies from the standalone seal with
[`project_image`](../../crates/kagari-bytecode/src/native/jit.rs) added
51.74 MiB. A clone added 34.33 MiB, sharing Arc data and losing spare
capacity. This is a sizing control, excluding installation-specific
grouping and relocation. Step 10 should measure vector slack before
retaining a second representation for deferred projection. Keep the
return, fault, fallback and GC consumers in [the backend review](k-backends.md).

## 09 · Installed metadata

The [06 control](#06--source-free-control) was replayed with the metadata
changes alone against the same `be6d400a6` KBC. Rebuild the matching DLL
for every instrumented loader. One sample per side, same setup, heap MiB.

| Route | Installed before → after | Link peak before → after | Second broad trace before → after |
| --- | ---: | ---: | ---: |
| VM | 37.03 → 30.01 | 87.36 → 86.25 | 37.35 → 30.32 |
| AOT | 37.74 → 30.71 | 89.83 → 86.87 | 37.89 → 30.86 |
| Tiered | 92.13 → 84.71 | 147.98 → 146.88 | 92.49 → 85.07 |

All three produced both 06 results and the edited value 59873961907.
Cold and warm transfers matched, including the two interpreted calls
after AOT replacement and the warmed tier's 7,197 JIT transfers.
The changes affect shared definitions. Static cells, static root banks
and application objects remain actor-owned. Most installed bytes saved
are freed too late to reduce link peak by the same amount.

- **PC maps.** [MethodSymbols](../../crates/kagari-runtime/src/code/symbols.rs)
  and captured frames share one Arc for the version and exact word map.
  A block covers 32 word PCs. Presence and run-start bits differ, so
  an extension can carry its own range and a hole between two matching
  ranges stays absent. Count preceding runs plus starts through the key.
  Keep the sparse array when indexing would grow the payload or optional
  reservation fails. This uses 3,558,068 payload bytes across 7,198 indexed
  and 233 sparse or empty maps. Compare [HotSpot JDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/oops/method.hpp#L844-L873)
  line deltas. A debugger needs borrowed exact byte ranges at arbitrary keys.
- **Frame sites.** [Frame::access](../../crates/kagari-bytecode/src/verify/frame.rs)
  uses the [instruction start rank technique](../../crates/kagari-bytecode/src/verify/positions.rs)
  on ordinals. The VM index fell from 1,256,008 to 98,048 bytes with
  the same 53,097 accesses. The 7,431 local body-index/function pairs
  lost 118,896 bytes from the smaller symbols field. Keep slot and
  lexical indexes distinct for replacement and retained execution.
- **Root maps.** [HotSpot JDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/oopMap.cpp#L709-L743)
  reuses identical consecutive maps. Here nonadjacent functions frequently
  have equal complete maps. A temporary set in [projection and bundle
  admission](../../crates/kagari-bytecode/src/native.rs) shares immutable
  results by full equality after derivation. Drop the set before publishing.
  The VM retained 140 allocations. Placement and usage stay per body,
  with no change to dynamic roots or Watch visibility.

[Batch 5](../implementation-roadmap.md#review-follow-up-before-20) now
shares each projected map immediately, including offline images. The
same temporary set remains available to independently derived VM maps.
The [loop control](../../crates/kagari-bytecode/src/native/jit/tests.rs)
checks both equal maps and different banks with live suspended calls.

Generate 4,096 maps with 64 locals, one lane and 32 runs ending at
`Point::before(i)`. Use mask `i+1` for equal maps and add 32 times
the body index for distinct maps. Keep all results. Count concurrent
map payloads before each share, including the incoming map. Each costs
568 bytes including Arc counters and slice headers, excluding allocator
overhead. Single samples include construction and any hashing.

| Maps | No sharing | Share after projection | Share on production | Peak maps, late → early | Set capacity |
| --- | ---: | ---: | ---: | ---: | ---: |
| Equal | 0.87 ms | 2.62 ms | 2.10 ms | 4,096 → 2 | 3 |
| Distinct | 0.79 ms | 6.27 ms | 6.29 ms | 4,096 → 4,096 | 7,168 |

JIT already paid for sharing. Offline emission accepts the extra hash
work and temporary set for the lower duplicate peak. Distinct maps gain
no space. This isolates the interner and cannot predict offline workload
mix, whole-process peak or execution time.

For a separate diagnostic pass compare every key through the last key
plus two words with the original sorted entries. Check each frame access
against the old dense ordinal index. Time 16 scans per body with opaque
indices and returned references. For 8,653,760 origin queries the flat
and selected tables took 85.0 and 24.2 ms sequentially, 100.3 and 36.0 ms
at `(i * 113) % length`. For 5,024,032 sequential frame lookups the dense
and ranked tables took 5.19 and 7.09 ms. Accept that isolated lookup cost
for 1.10 MiB less retained memory. Shared-host execution times varied
substantially. These samples cannot establish an end-to-end speedup.

Focused tests covered mixed dense and empty blocks, hole and span
boundaries, wide calls, native return PCs, loop faults, aggregate GC,
Watch masks, debugger stepping, parked and cold Futures across reload,
Host field authority and snapshot cancellation. The restricted test
source views now include the actual `alloc::string` dependencies. Host
fault assertions resolve a body-local ordinal against the selected
entry's lease. Workspace and platform matrices remain with CI.

## Current control flow

```mermaid
flowchart TD
    P["Verified program and projection facts"] --> B["Link each supplied body, relocate operands, attach maps"]
    B --> I["Install shared image and dispatch"]
    I --> A["Actor enters, adopts static prefix and freezes native view"]
    A --> S["Resolve selected slot and admit physical frame"]
    S --> V["VM dispatch by instruction ordinal"]
    S --> N["Native execution"]
    N --> R["External return checks exact word, instruction and result"]
    V --> G["At collection select physical roots for published frames"]
    N --> G
    V --> W["Await parks selected frames, masks and saved state"]
    V --> E["Fault lookup uses selected body and origin word"]
    N --> E
```

[Preparation](../../crates/kagari-runtime/src/code/preparation.rs#L78-L144) consumes the supplied function list even at zero execution coverage.
[Link](../../crates/kagari-runtime/src/code.rs#L949-L1038) builds a projection and optional native boundary, then moves or derives per-body tables.
[Actor entry](../../crates/kagari-runtime/src/vm.rs#L518-L554) can fail before adoption. [Parking](../../crates/kagari-runtime/src/vm/parking.rs#L61-L95)
uses an Await-specific mask and captures the selected lease for each saved frame.

## Ownership and growth

```mermaid
flowchart TD
    A["Actor Vm"] -->|"shared Arc"| I["ProgramImage, literals, statics, interfaces and providers"]
    A --> H["Own heap, static cells and roots, Host store, tasks and scratch as needed"]
    A -->|"optional tier view"| T["Shared native snapshot"]
    I --> C["CodeLease root, active slots and compiled code"]
    C --> U["Exact units own local BodyIndex and PreparedFunc pairs"]
    U --> F["Projection, optional frame plan, root maps and site tables"]
    U --> M["MethodSymbols, origins and version"]
    M --> D["Shared image document labels and fingerprints"]
```

[Root and slots](../../crates/kagari-runtime/src/code.rs#L271-L332) select [unit-local bodies](../../crates/kagari-runtime/src/code/units.rs#L13-L48).
A named slot and an exact body index serve distinct lifetimes. The historical 15.94 MiB index and function group
includes [PreparedFunc](../../crates/kagari-runtime/src/code.rs#L738-L782) itself. Measure header bytes separately before merging indexes.
[Vm construction](../../crates/kagari-runtime/src/vm.rs#L394-L442) shares the image. A [tier view](../../crates/kagari-runtime/src/compact/jit/tier.rs#L393-L402)
holds a shared snapshot. Multiplying all installed tables by actor count would overstate memory.

## J1 · High · Share repeated spans without inventing origin keys

The study counted 908,953 adjacent repeated spans among 1,947,452 origins occupying 37.77 MiB.
[Symbols](../../crates/kagari-runtime/src/code/symbols.rs#L46-L89) binary-search exact word keys and return a borrowed origin.
[Debugger sites](../../crates/kagari-runtime/src/vm/debug.rs#L98-L111) require allocation-free lookup.
[Fault capture](../../crates/kagari-runtime/src/vm.rs#L281-L301) can report a different PC from its source key.
Two equal spans at words 0 and 2 with a missing key at 1 must still yield no origin at 1.
A [ForLoop extension](../../crates/kagari-bytecode/src/program.rs#L282-L308) can have its own origin even though it cannot start execution.

For step 09 keep exact sorted word keys in MethodSymbols and compare a second array of runs indexed by first key ordinal,
each owning one full Origin. Binary-search keys, then locate the run. Preserve borrowed access and distinguish synthetic from absent.
Retain flat storage when tiny or mostly unique tables lose to extra headers. [HotSpot JDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/oops/method.hpp#L842-L862)
encodes bytecode and line deltas. Kagari must preserve byte spans and holes, so delta encoding alone needs a separate exact lookup strategy.
Compare all word queries against the original map, [wide instructions](../../crates/kagari-runtime/src/code/tests.rs#L244-L265),
taken back-edge faults, random trap lookup and sequential stepping. Count extra link scratch and post-link bytes.

## J2 · High · Shrink the frame index before deferring interpreter tables

Only 16.93% of the measured 6.16 MiB frame index pointed at accesses within 22.51 MiB of value frame plans.
[Construction](../../crates/kagari-bytecode/src/verify/frame.rs#L335-L355) appends an access in ordinal order or stores a sentinel.
[Dispatch](../../crates/kagari-runtime/src/vm/dispatch.rs#L264-L281) consults this index on the hot path.
Compare a 32-ordinal presence mask and base rank per block using the [existing rank technique](../../crates/kagari-bytecode/src/verify/positions.rs#L57-L69).
With N sites the index payload would be 8 × ceil(N / 32) bytes versus 4N. Test tiny, dense and sparse functions including block edges.
Keep [Frame::access](../../crates/kagari-bytecode/src/verify/frame.rs#L114-L117) as sole lookup. Measure first use and steady dispatch before deciding.

[Collection](../../crates/kagari-runtime/src/vm/roots.rs#L51-L93) uses that output to protect destinations, distinguishes before from suspended
and may select different native roots. [LocalRoots](../../crates/kagari-exec/src/roots.rs#L64-L86) already stores runs. The measured 9.52 MiB
does not establish duplicates. Count equal complete maps after deduplicating Arc identities. Preserve [Watch versus live masks](../../crates/kagari-runtime/src/code/tests/re02.rs#L117-L138).
[Native return validation](../../crates/kagari-runtime/src/vm/jit.rs#L535-L564) still reads prepared instructions. Keep them through step 10
unless all return and fallback consumers migrate. Check [invalid native PCs](../../crates/kagari-runtime/src/vm/tests/jit.rs#L595-L650)
and [component roots across collection](../../crates/kagari-runtime/src/vm/tests/aggregates.rs#L166-L206).

## J3 · Medium · Actor root banks scale with every admitted static, even scalars

[Static cells](../../crates/kagari-runtime/src/vm/statics.rs#L72-L95) and [heap root slots](../../crates/kagari-runtime/src/heap.rs#L673-L699)
grow together before first use. [Marking](../../crates/kagari-runtime/src/heap.rs#L965-L982) scans every slot.
For A admitted actors and S scalar statics, A × S root entries stay null. One collection per actor visits all of them.
This is a derived count, with [u16 stable slots](../../crates/kagari-runtime/src/code/statics.rs#L53-L86) limiting the current range.

Measure no statics, scalar-only, first reference and last reference at 1 and 8 actors with fixed live values.
If material, derive the highest reference slot plus one when installing immutable static additions. Keep all actor cells but reserve roots
only through that prefix. A final reference saves nothing. Preserve [native bounds for every retained slot](../../crates/kagari-exec/src/jit.rs#L1385-L1388)
and [Cranelift's null fallback](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs#L218-L236).
Check [failed reservation and retry](../../crates/kagari-runtime/src/vm/publication.rs#L218-L243), append a reference after many scalars,
then verify [mutation, collection and failed cycles](../../crates/kagari-runtime/src/vm/tests/statics.rs#L314-L331). Report adoption, mark time and retained bytes separately.
