# Bytecode size and loading performance

**Active.** BL00–BL06 own the size and load costs of
portable packages, applications and embedded platform images. The
[roadmap](implementation-roadmap.md#modular-bytecode-and-applications) tracks
priority. The [artifact specification](spec/artifacts.md) and
[modular delivery architecture](architecture.md#modular-delivery) describe
the current system. The [interpreter plan](bytecode-optimization-plan.md)
owns execution optimizations.

The goal is to ship a small program in proportion to its own definitions
and actual imports, and recover the load and update preparation time lost
in the modular migration. Keep the Compact ISA, interpreter, public SDK,
CLI delivery kinds and managed execution model. This work can proceed
independently of JIT and LLVM AOT development.

## Implementation progress

BL00 starts from the recorded `80354d108` production sources and the
measurements below. The isolated controls use the original stripped
products and warmed verifier attribution. Repeat deployment and end-to-end
measurements against the same inputs for BL06. Compiler demand analysis,
evidence projection, wire prototypes and benchmark preparation proceed
in parallel. Switch coupled formats and consumers together. Keep production
builds on one reader and use scoped local validation under the repository
rules. Full feature, platform and backend matrices belong to CI.

## Where the bytes go

At `80354d108`, compile this single document with `Engine::export_bytes`.

```text
pub fn add(a: i32, b: i32) -> i32 { a + b }
```

| Engine and source | Package bytes | Linked modules / functions | User instruction bytes |
| --- | ---: | ---: | ---: |
| Core only | 1,466 | 1 / 1 | 8 |
| Core plus an unused `use core::cmp::PartialOrd;` | 72,492 | 18 / 104 | 8 |
| Full Std, original document | 677,890 | 51 / 239 | 8 |

With Full, 33 Std module records occupy 441,888 bytes and 62 Std function
records occupy 84,735 bytes **inside the package**. The compressed manifest
adds 138,717 bytes, the user module 8,245, the user function 345 and framing
and directory 3,960. These add up to 677,890. The CLI sample was 678,549
bytes with a different file identity. Keep the source URI fixed for comparisons.

The [prelude](../library/std/std/prelude.kgr) makes declarations and protocol
implementations visible. [Emission](../crates/kagari-compiler/src/bytecode/compact_emit.rs)
materializes the checked graph. [Supplier selection](../crates/kagari-bytecode/src/wire/archive.rs)
requires an exact local record match. To distinguish missing suppliers from
failed matches, take only locally stored Std modules in One with Full Std.
Join their decoded module identities against the six verified group images
and compare individual fields before attributing the cost to specializations.

| Result for One with Full Std | Modules | Local bytes |
| --- | ---: | ---: |
| No matching identity in the six images, including the prelude and common re-exports | 17 | 134,174 |
| Matching identity, different record | 16 | 307,714 |
| **Total** | **33** | **441,888** |

Of the 16 matches, 15 had identical `ModuleContract` values. All 16 differed
in structure tables and dependency counts. Even this scalar example brings
in graph-dependent data. The measurements show where sharing fails. They
do not establish that every differing layout is redundant. BL01 must
distinguish unused declarations, missing platform definitions and genuinely
new applications of a generic.

### Platform inventory

The six Std groups have about 94 KB of authored Kagari source across 16
group files including comments. This excludes common re-exports, the
prelude, Core/Alloc and Rust Native implementations. Their six images total
1,358,629 bytes. Including Core/Alloc gives the following physical breakdown
of the seven images, excluding 23,912 bytes of provider maps.

| On-disk component | Bytes | Share |
| --- | ---: | ---: |
| Module contracts | 658,446 | 34.4% |
| Compressed link manifests | 605,659 | 31.7% |
| Local module and function definition tables | 298,019 | 15.6% |
| External types and layouts | 109,168 | 5.7% |
| Function origins and debug locals | 92,340 | 4.8% |
| Compact instruction words | 21,544 | 1.1% |
| Other tables, signatures, slots, counts and framing | 126,615 | 6.6% |
| **Total** | **1,911,791** | **100%** |

Count each physically stored section once. Measure byte offsets around
[module](../crates/kagari-bytecode/src/wire/module.rs) and
[function](../crates/kagari-bytecode/src/wire/function.rs) fields, excluding
borrowed records. Count words at four bytes each. Reconcile the sum with
the files and report the expanded graph separately. The manifests expand
to 2,111,514 bytes, including 1,519,057 bytes of update evidence (71.9%),
258,665 of source anchors, 190,726 of header and definitions, 142,161 of
imports and 905 of exports. These expanded numbers overlap the compressed row.

### Cost of duplicated update evidence

A storage experiment at `80354d108` varied two fields in the seven
[link manifests](../crates/kagari-bytecode/src/wire/archive/manifest.rs).
Decode each manifest, keep its original definition dictionary and import
rows, then re-encode the header after clearing the indicated fields on a
copy. Repack with the same 64 KiB LZ4 blocks. The unchanged control
reproduced the original bytes. No modified input was admitted for execution.

| Changed fields | Expanded manifest bytes | Stored manifest bytes | Bytes saved across seven images |
| --- | ---: | ---: | ---: |
| None | 2,111,514 | 605,659 | 0 |
| Empty `actual_instructions` lists | 1,397,515 | 482,073 | 123,586 |
| Omit the evidence copy of `source_manifest` | 1,852,856 | 492,152 | 113,507 |
| Both | 1,138,857 | 367,506 | 238,153 |

The combined change saves 12.5% of current image bytes in this experiment.
Compression makes the savings non-additive. The expanded evidence includes
whole-graph contracts and repeated dependency projections. Dividing it by
the 21,544 bytes of distinct stored words would misstate instruction overhead.
BL02 must establish independent validation before claiming realizable savings.

Individually applying zlib level 9 to the seven existing files gave 511,893
bytes in total. This storage probe says nothing about decode cost or random
access. Prioritize reducing duplicated facts before changing compression.

### Java reference and reproduction

Windows x86-64, i7-10700F, 64 GiB, Rust 1.100.1 MSVC, workspace dev O1,
default build parallelism, warm build cache, SDK `source,stdlib`, default
Release lowering, no source attachment. Use one SDK process, Core and
`with_stdlib()` engines, and `memory:///main.kgr` for each document. Load
both outputs and require `add(19, 23) == 42`. Use Zulu JDK 21.0.11 and
`javac` with defaults and `-g:none`. Each Java file contains one public
interface with static methods and no constructor. Exclude the JDK and
Kagari installation from file comparisons. These are byte counts only.

| Workload | Java default / no debug | Kagari Core / Full | Java / Kagari user instruction bytes |
| --- | ---: | ---: | ---: |
| One | 168 / 106 | 1,466 / 677,890 | 4 / 8 |
| Small | 633 / 461 | 7,994 / 685,512 | 44 / 80 |
| Many | 5,311 / 4,060 | 72,147 / 748,380 | 494 / 800 |
| Ten | 782 / 612 | 81,546 / 687,381 | 97 / 228 |

Use the workload name as the Java interface name and one method per line.
One contains `add`. Small and Many append `step1` through `step9` or
`step99`, each returning its integer argument plus the suffix. Ten imports
`core::cmp::PartialOrd` in Kagari and defines add, subtract, multiply,
minimum, maximum, clamp negatives to zero, square, double, recursive Fibonacci and
a loop summing integers from zero up to an exclusive bound. Use matching
`i32` and `int` computations on non-overflowing inputs. Sum JVM
[`Code.code_length`](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-4.html#jvms-4.7.3)
and locally authored Compact words. File sizes include different verification,
debug and reload responsibilities. Use Java as a density reference only.
The Small-to-Many growth is about 52 versus 713 bytes per added function.
That gap remains even without Std.

## Loading and reload baseline

Use the [paired MB00 and MB06 measurements](performance-baseline.md#modular-bytecode-measurements)
for workloads, machine, profiles, sample spread and heap accounting.
MB00 is the pre-modular reference at `4de7dc9ed`. MB06 is the modular
implementation at `d585c4a5a`. Each cell gives **MB00 → MB06 median ms**.
Full here exercises JSON, Random and Math on the full installation. It is a
different program from the one-function Full size probe.

| Workload | First install | First load | Repeat load | Stage successor | Isolated decode |
| --- | ---: | ---: | ---: | ---: | ---: |
| Core | 64.2 → 73.4 | 0.407 → 0.528 | 0.327 → 0.345 | 0.278 → 0.376 | 0.0458 → 0.108 |
| Math | 129 → 151 | 75.4 → 87.5 | 73.1 → 84.8 | 85.2 → 98.2 | 10.7 → 15.7 |
| JSON + Random | 371 → 403 | 146 → 184 | 148 → 165 | 168 → 178 | 20.3 → 37.8 |
| Full | 554 → 619 | 145 → 173 | 151 → 174 | 164 → 196 | 21 → 41.7 |
| Diamond | 298 → 297 | 146 → 166 | 138 → 175 | 158 → 193 | 18.8 → 38.1 |
| Custom Host | 67.6 → 75.1 | 0.588 → 0.71 | 0.391 → 0.541 | 0.385 → 0.509 | 0.0672 → 0.162 |

Full saved 246 µs in file reads but lost 23 ms on repeat load. Its isolated
verification went from 89.6 to 82.1 ms and Runtime linking from 22.9 to
24.2 ms. The main observed increase is in decode and reconstruction. The
timers overlap. Compression, per-record definition decoding, canonical
re-encoding, hashing, import resolution and relocation need separate attribution.
The [reader](../crates/kagari-bytecode/src/artifact.rs) also encodes the
entire verified graph to compute its executable fingerprint.

Full installation retained/peak heap improved from 39,245/41,947 to
32,153/33,869 KiB. First-load heap grew from 2,597/12,387 to
2,796/13,851 KiB. The instrumented Core-only Windows host grew by 456,704
bytes despite the smaller image. Measure code size and live data separately.

In the four-package diamond a single constant edit left 36 of 37 local
records unchanged, yet all 48 modules and 232 functions entered staging.
The copied application measured 162/176/177 ms for first load, repeat load
and staging. Only MB06 has an application path.

### Where warm loading spends time

A separate diagnostic at `80354d108` instrumented
[artifact reading](../crates/kagari-bytecode/src/artifact.rs),
[verification](../crates/kagari-bytecode/src/verify.rs) and
[the module catalog](../crates/kagari-bytecode/src/catalog.rs).
Use the same Windows machine and Rust toolchain as the size probe,
`rustc -Copt-level=1` with workspace dev dependencies and all Std images.
Read the MB06 Full root and Diamond root with its three companions into
memory before timing. For each workload use a fresh process, one thread,
one warm-up and eight sequential verified loads with warm platform
directories. Report median ms with min–max. Exclude disk IO, engine
installation, Runtime linking and execution.

| Stage | Full | Diamond |
| --- | ---: | ---: |
| Decode and relocate | 39.28 (38.48–47.44) | 34.38 (33.46–36.10) |
| Catalog admission | 54.39 (52.97–58.28) | 50.62 (49.30–51.92) |
| Per-function verification loop | 2.04 (1.91–2.93) | 1.86 (1.79–2.24) |
| Update evidence verification | 19.85 (18.61–20.69) | 17.68 (16.62–19.48) |
| Canonical graph encoding for the fingerprint | 22.77 (21.03–25.47) | 19.99 (18.31–21.19) |
| Hashing those bytes | 1.15 (1.14–1.17) | 1.06 (1.05–1.07) |

Within Full catalog admission, [module verification](../crates/kagari-bytecode/src/catalog/declarations.rs)
took 36.91 ms, graph/storage/name preparation 7.39 ms, proof construction
2.11 ms, scoped views 4.45 ms and override checks 2.82 ms. Within evidence
verification, inventory validation took 8.32 ms including budget accounting.
These are nested measurements. The diagnostic locates current costs, while
the paired baseline measures the regression. Neither supports attributing
all catalog work to reusable declarations or all inventory time to accounting.
Prioritize module contracts, evidence and canonical encoding ahead of caching
the per-function loop.

## Proposed acceptance criteria

These are engineering targets. BL00 must reproduce the reference and record
noise before making an acceptance decision. Use decimal bytes. The Full
workload below is the MB06 consumer, distinct from One with Full Std.

| Stripped output | Current bytes | Target bytes |
| --- | ---: | ---: |
| One, Core | 1,466 | 300–500 |
| One, Full Std | 677,890 | Same as One, Core |
| Many, Core | 72,147 | 8,000–15,000 |
| Math | 187,932 | ≤ 5,000 |
| JSON + Random | 568,963 | ≤ 50,000 |
| Full | 685,595 | ≤ 50,000 |
| Diamond, root plus three companions | 502,059 | ≤ 50,000 |
| Diamond, application | 501,462 | ≤ 50,000 |
| All seven platform images | 1,911,791 | 300,000–500,000 |

Use the upper end as the proposed ceiling. Smaller correct outputs qualify.
For One, hold source identity, compiler options and actual checked requirements
fixed. Changing only the available Std groups should yield byte-identical
packages with no optional platform requirement, empty Std contract or prelude
payload. Load the Full export on a Core-only host. Keep Small, Ten and the
unused-import control to expose growth per function and per imported module.

### Deployment and reuse accounting

- Report application files, required platform images, maps and complete host
  sizes separately. Sum each distinct package once. Report the count and
  bytes of unused platform records, newly required specializations and
  unmatched platform definitions with reasons.
- Measure platform reuse by count and bytes. Enumerate distinct required
  records with an equivalent supplier in the selected products independently
  of the packer's choice. Divide the borrowed subset by this inventory, using
  the same uncompressed logical record sizes on both sides for the byte ratio.
  Report numerator and denominator. An empty inventory is inapplicable.
  Keep absent definitions and unnecessary imports visible even at 100% reuse.
- For both [browser products](../crates/kagari-web/README.md#reproducible-products-and-focused-validation)
  record raw, gzip and Brotli sizes of the final WASM, with identical build
  features per comparison, tool versions and compression settings. Separate
  generated JavaScript. Measure cold initialization and first load so a smaller
  download cannot conceal more startup work.

### Latency and heap

- Recover MB00 first installation, first load, repeat load and staging
  medians on matched runs. Give Full and Diamond separate decisions for
  each operation. For example, Full aims for 145/151/164 ms for the three
  load and update operations on the reference machine. Elsewhere, run both
  versions on the same host and target a candidate/reference ratio of at
  most 1.0 per operation. Require no regression against MB06 for application-only
  operations. Track isolated decode as a diagnostic alongside total latency.
- Preserve the MB06 installation heap gains. Recover MB00 load and staging
  peaks where they regressed. Report retained bytes after publication and
  after the last old snapshot retires. Attribute the Core-only host increase
  by linked component, including codec and linker code. Compare against the
  instrumented Windows executables (7,524,864 → 7,981,568 bytes).
  Report installation plus first successful call, repeat install, packing,
  publication, actor adoption and steady calls
  independently to expose displaced costs. Reject changes that recover load
  time by deferring mandatory checks or moving work to first use.
- Compare at least five interleaved fresh processes per workload, alternate
  versions, warm filesystem caches and keep the same allocator instrumentation.
  Separate process-cold installation from warm in-process reuse. Record
  medians, ranges, paired ratios, CPU contention and sample counts. Repeat
  ambiguous cases under lower contention. Keep unresolved regressions open
  and diagnose the owning stage before more tuning.

## Design and ownership

### 1. Separate platform availability from executable requirements

Compiler demand closure owns the distinction. Start from all required
exports, entry, type and access evidence, reflection surface, initializers,
Host and Native declarations, generic and interface demands, and reload
obligations. Include requirements reachable through closures, Futures and
dynamic receivers. Importing a trait can affect resolution even when no
call spells its name. Preserve the checked resolution and all mandatory
selection evidence. Never infer reachability from the call graph alone.

BL01 must classify the 17 missing identities separately from the 16 mismatches.
Omit source-only aliases and re-exports when no executable or publication
fact depends on them. Give any required common definition a canonical
platform supplier available to the applicable selections. Avoid pulling
unrelated groups into restricted builds. A real IO call must still fail on
a Math-only engine, and a signature-only Host type still requires its host.

Split the responsibilities currently combined in
[`CompactModule`](../crates/kagari-bytecode/src/program.rs) at the persistence
boundary. Preserve the resolved execution representation.

| Owner | Persisted facts |
| --- | --- |
| Defining package or platform group | Stable module identity, intrinsic declaration and access contracts, generic definitions and Native declarations |
| Checked build requesting an instance | Additional concrete functions, layouts, interface tables and references to the defining contracts |
| Root link manifest | Required suppliers, typed edges, placement, exports, entry and references to publication evidence |

For example, `Vec<Player>` can require a new layout and methods. Store those
additions without rewriting the Collections definition. Preserve the
logical declaration owner and validate the consumer's checked arguments,
implementation selection, access, layout and provider requirements. Classify
fields such as function origins that may vary with placement even inside a
contract. Never let a consumer authorize a platform implementation.

For a closed build, deduplicate by concrete identity and exact applicable
contracts. Reject conflicting realizations. Prefer an exact supplier already
required by the graph. Otherwise store a shared user-package instance in
its defining companion, and a new platform specialization in the root's
consumer records. Use stable identity order independent of traversal and
retain one instance in either delivery kind. Removing the first requester
in a diamond must leave the other branch linked to the same realization.
An instance still required by an old Future remains a publication obligation
even after both current callers disappear.

### 2. Preserve independent update checks with less data

Exec owns [update semantics](../crates/kagari-exec/src/updates.rs).
Bytecode owns [projection and reconciliation](../crates/kagari-bytecode/src/evidence.rs).
BL02 must classify each [wire field](../crates/kagari-exec/src/updates/wire.rs)
before removing it.

| Fact | Planned representation and check |
| --- | --- |
| Source manifest | Store one authoritative set of anchors. Validate associations, declarations, document bounds and optional attachments against it. |
| Signature, captures and current targets | Reference pooled contracts and derive placement from verified linkage. Reconcile authored signatures with capture prefixes, Future resume arguments and target ownership. |
| Actual instructions | Derive the canonical view from checked words, slot types, resolved imports and preserved call selections where equivalent. Retain independent commitments for comparisons that cannot be reconstructed. |
| Historical requirements | Keep pre-optimization calls, selection and construction witnesses, lexical classification, initializer tokens, inputs and unsimplified recipes, including obligations removed from the final instruction stream. |

[`validate_executable_edges`](../crates/kagari-exec/src/updates/admission.rs)
currently checks declared instructions against independent extraction and
checks surviving calls against preserved requirements. Comparing two views
derived from the same words proves no correspondence. For each omitted
field identify the independent authority, validation point and negative
test. Keep the original fact if that proof is missing. A digest alone
cannot establish authorship, access or correctness. Validate all mandatory
facts before publication, including on first load without an update.

### 3. Choose the disk layout and reader together

BL03 owns both sides of the wire switch. The [current codec](../crates/kagari-bytecode/src/wire/io.rs)
uses fixed integers, including explicit u32 record counts and nested
bincode lengths and enum tags. Measure the savings and CPU cost of the
following alternatives on BL00 inputs. Retain a compact custom encoding
only where it improves the combined result.

| Area | Experiment | Required property |
| --- | --- | --- |
| Shared pools | Intern strings, definition paths, types, signatures and constants in dependency order. Map local first-use slots into package pools. | An unrelated pool insertion or dense-slot shuffle leaves unchanged logical record identities stable. |
| Counts and tags | Compare per-table u8/u16/u32 indices, bounded varints and presence bits for empty optional tables. | Specify canonical width selection, reserved bits, overflow checks and index bounds. |
| Slot banks | Encode consecutive identical slot kinds and types as runs. | Check expanded length before allocation and preserve bank order, cell/value distinctions and capture semantics. |
| Origins and debug records | Delta-code word PCs and source spans with explicit document and synthetic transitions. Evaluate a separate optional locals section. | Preserve every required origin, trap location, watch range and debugger guarantee. Keep source text optional. |

The [Java SE 21 constant pool](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-4.html#jvms-4.4)
and [DEX 041 identifiers](https://source.android.com/docs/core/runtime/dex-format)
illustrate shared references and separate string, type and prototype pools.
[ECMA-335, sixth edition, II.24.2.6](https://ecma-international.org/wp-content/uploads/ECMA-335_6th_edition_june_2012.pdf)
selects two- or four-byte table indices. A one-byte tier is a Kagari
experiment. [WebAssembly 1.0 §§5.2.2 and 5.5.13](https://www.w3.org/TR/2019/REC-wasm-core-1-20191205/)
provides precedents for bounded integers and local runs. Kagari keeps typed
register banks and resolves imports eagerly before publication.

Distinguish three kinds of reference.

- **Within a package**, use a bounded local index. Keep section integrity
  checks and stable identity independent of the local index.
- **Between packages**, store each distinct typed target and digest once
  in the import table. Keep every edge scoped to its declared dependency.
- **Into the platform**, compare exact contract references with one image
  digest per group plus a bounded record index. Bind indices to the exact
  verified directory. Measure invalidation after an unrelated platform
  change before choosing whole-image coupling. Preserve logical ownership
  when JSON supplies a Collections specialization.

Compare raw tiny manifests, current independent LZ4 blocks and offline
[LZ4 HC 1.10.0](https://github.com/lz4/lz4/blob/v1.10.0/lib/lz4hc.h)
for platform sections only after reducing redundancy. Preserve direct
addressing, bounded expansion, cancellation and portable decoding. Measure
build time, dependencies, host code size, WASM transfer size and cold decode.
Compression choices cannot change canonical logical identity.

### 4. Eliminate repeated reconstruction

Design the BL03 reader to validate local canonical form during bounded
decoding. Keep a separate resolution pass for cyclic references and full
graph checks. BL04 measures and removes residual work. Instrument the
following paths separately.

| Current work | Candidate change and oracle |
| --- | --- |
| [Record and header re-encoding](../crates/kagari-bytecode/src/wire/archive/link.rs) | Validate order, unique definitions, normalized imports, counts and exact consumption as fields are read. Compare against existing acceptance and rejection tests. Existing platform seals cover local bytes and kind only. |
| [Fingerprint encoding](../crates/kagari-bytecode/src/artifact.rs) | Feed canonical resolved data to the fingerprint calculation without rebuilding a second graph or materializing a full byte vector. Check equality against canonical KBC2 for identical resolved graphs, including across delivery kinds and compression choices. |
| [Evidence accounting](../crates/kagari-exec/src/updates/admission.rs) | Replace temporary dictionary and wire-record construction with equivalent bounded counting of expanded identities, nested records, visits and bytes. Compare results at and across each limit, including cancellation. |

A streaming sink alone can leave the expensive object traversal intact.
Count bytes hashed, encoded and copied alongside allocations, peak heap
and time. Evaluate borrowed input slices during admission and compact owned
storage after relocation. An SDK caller may release input bytes immediately
after loading. Keep verified snapshots independent of caller buffers.
Attribute host size to linked components before deciding whether to replace
generic codec paths. Preserve validation even for unselected bodies.

### 5. Reuse immutable facts at the measured boundary

BL05 starts with decoded platform records and module declarations. Follow
[JDK 21 Class Data Sharing](https://docs.oracle.com/en/java/javase/21/vm/class-data-sharing.html)
in isolating immutable metadata. Kagari must also handle graph-specific
selections, installed callbacks and old snapshots in a running host.

| Layer | Reuse conditions |
| --- | --- |
| Module declarations | Reuse only intrinsic checks tied to exact bytes, dictionary meaning, owner and codec/verifier policy. Keep scope-dependent visibility, overrides and cross-module checks explicit. |
| Layouts and interface specializations | Require matching concrete arguments, supplier contracts, selected implementations, proof scope and all relevant imported assumptions. Revalidate changed dependents. |
| Function bodies | Consider pure decoding, word grammar and instruction boundaries only if still material. Flow, initialization and call checks require exact applicable slot, type, layout and target assumptions. |
| Candidate and publication | Always resolve actual imports, relocate changed slots, check global invariants, provider maps and Host/Native bindings, and validate [retained demands](spec/module-activation.md#retained-demand-coverage-and-bounds) against the pinned base. |

The immutable platform image may own process-wide local results. A live
installation may retain bounded application records while their snapshots
need them. Account for lookup, eviction and retirement. Never share actor
state, roots, callbacks, capabilities or publication authority. Failed or
cancelled checks cannot publish partial entries. Compare with forced fresh
verification, including a stable body with changed imports. Count modules,
instances and bodies actually decoded and rechecked for each successor.
Skip a cache when its measured benefit cannot justify the cost.

## Implementation sequence

| Phase | Owner and work | Exit evidence |
| --- | --- | --- |
| BL00 | Bytecode and SDK reproduce size, load and verification probes. | Reconciled sizes, supplier inventory, reuse ratios, scoped timers, allocations, host and browser baselines. |
| BL01 | Compiler and providers separate required definitions, common modules and consumer specializations. | One has selection-independent bytes. Real Std consumers require exact groups. Diamond shares one realization across caller edits. |
| BL02 | Exec and Bytecode remove duplicated facts with independent verification. | Field-level proof and rejection tests, single source manifest, preserved call obligations and initializer semantics. |
| BL03 | Bytecode selects pools, references and blocks together with the canonical reader. Switch producers, consumers and tracked products together. | Deterministic output, stable logical identities, malformed-input coverage, source-free delivery and equivalent fingerprints. |
| BL04 | Bytecode and Runtime remove residual reconstruction and allocation costs. | Separate encoding, hashing and accounting costs. Demonstrate equivalent validation, budgets and cold-load behavior. |
| BL05 | SDK and Runtime evaluate declaration and specialization reuse before body caching. | Compare warm against forced fresh checks for unchanged, body-only and dependency-changing updates, including cancellation, stale publication and retirement. |
| BL06 | Integration owners repeat the paired matrix. | Report each size, reuse, latency, heap, binary and WASM target. Diagnose misses and keep unresolved work open. Transfer accepted contracts and retire this plan on completion. |

After BL00, demand analysis and reader profiling can proceed in parallel.
Pool experiments can use the captured workloads while BL01–BL02 agree on
ownership. Freeze those facts before the BL03 switch. Remeasure after the
switch before selecting BL04 or BL05 optimizations.

## Migration and validation

Keep one production reader. Use internal comparisons until the coordinated
switch. Keep `.kbc` companions bound to the same closed build. Keep `.kapp`
self-contained for application packages and restrict external requirements
to matching standard providers. Rebuild affected Core/Alloc and six Std
images, maps, fixtures and dependent AOT bundles.
Invalidate obsolete artifacts under the unpublished development policy.
Preserve ISA and Runtime ABI identifiers. Keep the
64 MiB explicit-input limit, 1,024 dependency limit and independent expanded
data and identity bounds. No new public suffix, binary-only generic frontend,
delta update format, persistent cache or execution backend is in scope.

- Extend [artifact tests](../crates/kagari-bytecode/src/artifact/tests.rs)
  for pool reordering, malformed indices, bounded expansion and attachments.
  Exercise index width boundaries, invalid run lengths and origin deltas
  across document changes. Validate every body even when inspection selects
  a single function. Use a validly encoded body with a conflicting signature
  or call witness to test independent reconciliation after evidence reduction.
- Reuse [SDK scenarios](../crates/kagari/tests/sdk.rs) and
  [CLI delivery tests](../crates/kagari-cli/tests/toolchain.rs). Compare
  source, explicit companions and a copied application for results, traps,
  source locations, effects and provider requirements. Include signature-only
  Host types and reject supplementary application dependencies. Reverse
  companion order and remove one diamond edge. Check instance count, logical
  owner and behavior. Change a provider contract under an unchanged caller
  and require the same admission decision with and without reuse.
- Exercise [transactional publication](spec/module-activation.md#publication-boundary)
  on live actors. Preserve old closures and Futures, current ordinary calls,
  typed handles, static cells and replay behavior on rejection. Check an old
  task that still demands a generic body absent from the new source.
- Run the [repository checks](../AGENTS.md), focused owner tests and
  [standalone consumers](../scripts/check_features.py) for Core, Math and full
  Std. Sample Web admission and trusted AOT correspondence locally. CI owns
  the full workspace, native execution, browser and cross-platform matrices.
