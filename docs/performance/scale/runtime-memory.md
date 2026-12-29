# Memory after installation and reload

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

## Shared and private memory

Use identical KBC and count actual entries before comparing backends.

### Source-free control

At `be6d400a6`, reuse the Windows build input from [scale04_inputs.py](../../../scripts/scale04_inputs.py)
(`generate(path, 100000, "single")`, game, 98,660 lines in 249 files).
Build incrementally with one job on a fresh target. The resulting 2,920,730-byte
KBC was byte-identical to the one published by Cranelift Reloadable
[`AotBuild`](../../../crates/kagari/src/program/aot.rs) with the matching instrumented build.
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
distinct body indices at [observation](../../../crates/kagari-runtime/src/vm/jit.rs),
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
no escaped pins. [Long-lived owners](#revision-lifetimes) require separate controls.

**Ownership decisions.** At verification return the 391,410 decoded
instructions occupy 615,396 vector slots (32.87 MiB, 11.96 MiB spare).
Sealed flow uses 15.86 MiB including 10.45 MiB in operand rows. Count
vector capacities and boxed payloads at their owners. Both tables overlap
the frame and slot preparation in [link](../../../crates/kagari-bytecode/src/verify.rs).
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
[`project_image`](../../../crates/kagari-bytecode/src/native/jit.rs) added
51.74 MiB. A clone added 34.33 MiB, sharing Arc data and losing spare
capacity. This is a sizing control, excluding installation-specific
grouping and relocation. Step 10 should measure vector slack before
retaining a second representation for deferred projection. Keep the
return, fault, fallback and GC consumers in [the backend review](backend-startup.md).

### Installed metadata

The [source-free control](#source-free-control) was replayed with the metadata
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

- **PC maps.** [MethodSymbols](../../../crates/kagari-runtime/src/code/symbols.rs)
  and captured frames share one Arc for the version and exact word map.
  A block covers 32 word PCs. Presence and run-start bits differ, so
  an extension can carry its own range and a hole between two matching
  ranges stays absent. Count preceding runs plus starts through the key.
  Keep the sparse array when indexing would grow the payload or optional
  reservation fails. This uses 3,558,068 payload bytes across 7,198 indexed
  and 233 sparse or empty maps. Compare [HotSpot JDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/oops/method.hpp#L844-L873)
  line deltas. A debugger needs borrowed exact byte ranges at arbitrary keys.
- **Frame sites.** [Frame::access](../../../crates/kagari-bytecode/src/verify/frame.rs)
  uses the [instruction start rank technique](../../../crates/kagari-bytecode/src/verify/positions.rs)
  on ordinals. The VM index fell from 1,256,008 to 98,048 bytes with
  the same 53,097 accesses. The 7,431 local body-index/function pairs
  lost 118,896 bytes from the smaller symbols field. Keep slot and
  lexical indexes distinct for replacement and retained execution.
- **Root maps.** [HotSpot JDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/oopMap.cpp#L709-L743)
  reuses identical consecutive maps. Here nonadjacent functions frequently
  have equal complete maps. A temporary set in [projection and bundle
  admission](../../../crates/kagari-bytecode/src/native.rs) shares immutable
  results by full equality after derivation. Drop the set before publishing.
  The VM retained 140 allocations. Placement and usage stay per body,
  with no change to dynamic roots or Watch visibility.

[Batch 5](../../implementation-roadmap.md#review-follow-up-before-20) now
shares each projected map immediately, including offline images. The
same temporary set remains available to independently derived VM maps.
The [loop control](../../../crates/kagari-bytecode/src/native/jit/tests.rs)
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

### Actor-private static roots

At `896408c6d`, reserving one root per static meant A actors with S scalar
statics held A × S null root entries and visited them once per collection
per cohort. This is a derived count, not evidence of a material cost.

Measure no statics, scalar-only, first reference and last reference at 1 and 8 actors with fixed live values.
If material, derive the highest reference slot plus one when installing immutable static additions. Keep all actor cells but reserve roots
only through that prefix. A final reference saves nothing. Preserve [native bounds for every retained slot](../../../crates/kagari-exec/src/jit.rs)
and [Cranelift's null fallback](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs).
Check [failed reservation and retry](../../../crates/kagari-runtime/src/vm/publication.rs), append a reference after many scalars,
then verify [mutation, collection and failed cycles](../../../crates/kagari-runtime/src/vm/tests/statics.rs). Report adoption, mark time and retained bytes separately.

## Revision lifetimes

[Step 23](../../implementation-roadmap.md#scale-and-sustained-operation) requires sustained operation.

The [call selection rule](../../spec/module-activation.md#live-installations-and-call-selection)
fixes which body should run. Neither the [publication samples](../runtime.md#shared-actor-publication)
nor [cumulative edits](../edits.md#five-cumulative-updates-at-1m)
measure every pin below. Hold useful live data fixed while varying coverage,
heap and actor count independently.

### Adoption after publication

**Confirmed ownership.** [Publication](../../../crates/kagari-runtime/src/vm/publication.rs)
compares the predecessor and cancellation under the lock. Retirement
of the old shared root follows unlock. [VM state](../../../crates/kagari-runtime/src/vm.rs)
still holds an image until [adoption](../../../crates/kagari-runtime/src/vm.rs).
Literal collection and static extension can make this first entry more
expensive than a warm call. [The reserve failure test](../../../crates/kagari-runtime/src/vm/publication.rs)
requires a failed entry to leave the previous selection intact.

With A actors parked on distinct epochs, up to A distinct adopted
images can coexist in those actor fields plus the current published
image. Actors on the same epoch share a root. [Image ownership](../../../crates/kagari-runtime/src/code.rs)
includes persistent slots and shared components. Multiplying the latest
image size by the number of actors overcounts shared storage. There is
no demonstrated leak here.

**Step 23.** Measure a synchronized cohort and a staggered cohort with
identical live data and update history. Let the second cohort skip
several releases. Separately record publication, first admission,
quiescent bytes and actor drop. Attribute unique binding pages, changed
units, literal leaves, native mappings, static growth and heap capacity.
If idle roots dominate, first test advancing actors at an existing legal
Host boundary. Never rewrite a running actor or discard a view required
for a failed adoption retry.

### Release versus reclamation

[Escaped selections](../../../crates/kagari-runtime/src/code/selection.rs)
hold the required unit and descriptor context. [Units](../../../crates/kagari-runtime/src/code/units.rs)
hold lexical children. An old closure may still create an old child,
while an ordinary helper call selects the implementation visible to the
actor. Live descriptors alone need no dispatch root. [Literal accounting](../../../crates/kagari-runtime/src/heap/strings.rs)
has another collection boundary. The [SDK](../../../crates/kagari/src/program/reload.rs)
separately holds replay state and can have competing drafts alive during
preparation. A source-free VM cannot stand in for that measurement.

**Control.** At fixed actor count retain one closure, queued invocation,
cold Future and parked frame across replacements. Change the ordinary
helper and the lexical child separately. Record which body actually
runs. Then release each owner, drive cleanups and compare before and
after collection and final teardown. Inject a rejected edit and competing
draft. Require no epoch or selection change from either failed publish.
Repeat with no pins and with source replay disabled. [Unit release](../../../crates/kagari-runtime/src/code/units.rs),
[Future transfer](../../../crates/kagari-runtime/src/heap/tests.rs)
and [native text retirement](../../../crates/kagari-runtime/src/compact/jit/tier/tests.rs)
cover different owners. No revision quota or duplicate generation index
is justified by a working-set plateau alone.
