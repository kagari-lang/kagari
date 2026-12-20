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
