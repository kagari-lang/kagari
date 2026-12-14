# Bytecode size and loading performance

**BL06 measured.** Small-input latency remains open. BL00–BL06 cover size and loading for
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

BL00 reproduced the initial SDK exports and the three Windows host sizes
from `80354d108`. The original measurements are preserved in Git. Use the
[performance baseline](performance-baseline.md#bytecode-size-and-loading) for the paired comparison.

**BL01.** [Compiler demand](../crates/kagari-compiler/src/source/program/executable.rs)
starts before scheduling specializations. Checking with Full keeps its
prelude, while a scalar addition exports one module and one body. All 17
source-only identities and all 16 otherwise mismatched group modules are
absent from that product. The 17 are the [prelude](../library/std/std/prelude.kgr)
and 16 forwarding modules for array, char, cmp, convert, default, fmt, future,
hash, iter, num, ops, option, result, str, string and task. Their targets
already have defining groups. An exported namespace remains a publication
fact. Starting a scheduler for every available group
first would have created `Vec<JsonValue>` even for a Collections-only
consumer. Dormant providers now activate from checked demands. MIR tracks
implicit formatting authority and layout and publication requirements.
The [contract](spec/artifacts.md#current-executable-contract) separates
intrinsic declarations from consumer tables and bodies. Both the root
and a companion use the same logical owner.

**BL02.** [Delivery evidence](../crates/kagari-exec/src/updates/wire/delivery.rs)
keeps the authored result, lexical classification, actual format, original
calls and selections, initializer code and source requirements. Producer
and verifier independently commit to full evidence including its identity
dictionary. The reader restores anchors, parameters, captures, targets and
actual instructions from the linked inventory. The verifier still checks
ownership, surviving call edges and recipes before accepting a commitment.
Stale producer evidence, changed Native imports and a missing static recipe
exercise distinct rejection paths.

**BL03.** One reader uses minimal packed fields, builtin runs and origin
deltas. Raw words remain four bytes. A length-delimited local pool shares
an LZ4 window within each block. Dictionaries stay local to keep record
identity independent of unrelated declarations. Per-graph typed indices
replace per-edge digests. A supplier commitment binds ordered expanded
records, so even changing an unrelated record in a borrowed pool invalidates
the old ordinal set. Rebuild consumers with their selected images. A change
to compressed bytes alone does not invalidate them. The seven products
total 333,274 bytes. The default block encoder met every output ceiling,
so a new offline HC dependency and a second dictionary scheme are deferred.

For a block-only control on the same Windows machine, unpack each stored
block of the seven images. Keep framing fixed, then recompress each block
independently with Python lz4 4.4.5, liblz4 1.9.4, no stored size. Choose
the shorter of raw and compressed data and check the full decompression.
The sample used the locally available release, so it does not measure HC
1.10.0 or end-to-end startup. Replacing the nine local pool blocks with
raw bytes gives 482,991 bytes. HC levels 9 and 12 give 316,526 and 316,074
bytes respectively with the production manifests. The sixteen blocks
together would give 309,663 bytes at level 12. One grows from 486 to 589
bytes with a raw manifest. Retain one portable encoder and decoder.

**BL04.** The reader validates minimal fields, canonical local dictionaries,
supplier selection, first-use imports and complete consumption without
serializing the graph back to its delivery form. Directory entries borrow
checked ranges of one owned expanded pool per input. Explicit bytes,
aggregate expanded local pools, the manifest, referenced records and the
dense fingerprint stream have independent bounds. The 64 MiB limit does
not bound aggregate heap usage. Fingerprints stream canonical KBC2 into
FNV-1a. A dense byte oracle checks the result. Evidence accounting streams
the canonical traversal through bounded sinks. It still needs the portable
dictionary for identity binding and temporary checked leaf records.

**BL05.** Immutable supplier entries retain canonicality and a separate
declaration seal as described in [architecture](architecture.md#modular-delivery).
Changed layouts under unchanged declaration bytes must fail identically
with warm and fresh directories. A failed candidate cannot publish a new
declaration seal. Every body is decoded, relocated and checked. There is
no cross-candidate cache of proof scopes, specializations, user code or
mutable state. The original per-function loop was only about 2 ms for Full.
Additional caches need evidence of benefit after demand reduction.

**BL06.** All nine size ceilings passed, including identical Core and Full
exports for One, Small, Ten, Many and the unused-import control. Full and
Diamond met all four latency gates and the peak heap limits. The copied
application also met its MB06 comparison. Keep the current ISA and ABI
identifiers. Regenerate unpublished images, maps, cached packages and
dependent AOT deliveries as a unit. The
[artifact specification](spec/artifacts.md) owns the new wire contract.

## Open result for small inputs

The additional five low-contention pairs against MB00 still show higher
latency on tiny workloads. Core first load, repeat load and staging moved
from 402/217/251 to 423/303/274 µs. Host first load moved from 554 to 564
µs. Host repeat load and staging met the gate. These controls already fit
in a very small graph. Directory validation, separate pool inflation,
canonical dictionaries and the evidence commitment still have a fixed cost.
Isolated Core and Host decode each rose by about 15 µs. The complete
verified reader measured 183 → 179 and 238 → 237 µs. Core isolated Runtime
linking was 43 µs on both. The measurements do not explain the entire
repeat-load difference.

Keep the small-input latency result open. Instrument the SDK load and
staging boundaries, including allocator and snapshot handoff, on the same
tiny graphs before changing the codec or introducing a cache. Keep the
matched MB00 comparisons, independent checks and host boundary. Also track the
heap delta after actor adoption. Full measured +43,616 bytes versus
+27,216 at MB00 and +45,687 at BL00. One update cannot distinguish a
persistent allocation from a snapshot awaiting retirement.

### Local integration coverage

The targeted package, compiler, SDK, CLI and Web run passed 44 cases,
including offline provider generation, selector mismatches, inspection,
applications, explicit companions, IO, tasks, source attachments and
trusted AOT metadata. Four further SDK and Runtime cases covered retained
typed calls, statics, old async work, missing targets, stale publication
and cancellation. Wire and evidence cases cover canonical ordering, range
and budget boundaries, stale producer data and a changed realization under
a warm declaration. A reversed export alias list fails during namespace
construction. The original JSON map test exposed an overly broad order
check during migration. Binary maps require increasing keys and text
maps retain their existing unordered semantics. Both decode-limit suites
passed after correction.

The independent Core consumer, Math and Full Std consumers and dependency
boundary checks passed. A separate SDK executable built with
`--no-default-features` read the 486-byte Full export from disk, bound
`add` to two i32s and returned 42 for (19, 23). The standard image generator
passed `--check`. The structure checker, formatting, workspace Clippy and
diff checks passed. The extra compiler sample used the prior transport
to isolate the scheduling change. CI retains the full workspace and exhaustive
backend, native, browser and platform contracts.

## Size decisions

Sizes use decimal bytes. Full is the MB06 consumer. One with Full Std
is the scalar function. Both generations of Diamond use the same workspace
path in these measurements. Different path identities explain the small
difference from the earlier MB06 report.

| Stripped output | BL00 | BL06 | Target bytes |
| --- | ---: | ---: | ---: |
| One, Core | 1,466 | 486 | 300–500 |
| One, Full Std | 677,890 | 486 | Same as One, Core |
| Many, Core | 72,147 | 8,347 | 8,000–15,000 |
| Math | 187,932 | 3,341 | ≤ 5,000 |
| JSON + Random | 568,963 | 44,932 | ≤ 50,000 |
| Full | 685,595 | 47,618 | ≤ 50,000 |
| Diamond, root plus three companions | 502,098 | 44,989 | ≤ 50,000 |
| Diamond, application | 501,515 | 44,007 | ≤ 50,000 |
| All seven platform images | 1,911,791 | 333,274 | 300,000–500,000 |

Smaller correct outputs qualify. The unused-import control measured 487
bytes with both selections. Keep source identity, compiler options and
checked requirements fixed when testing selection independence.

### Java reference and reproduction

Windows x86-64, i7-10700F, 64 GiB, Rust 1.100.1 MSVC, workspace dev O1,
default build parallelism, warm build cache, SDK `source,stdlib`, default
Release lowering, no source attachment. Use one SDK process, Core and
`with_stdlib()` engines, and `memory:///main.kgr` for each document. Load
both outputs and require `add(19, 23) == 42`. Use Zulu JDK 21.0.11 and
`javac` with defaults and `-g:none`. Each Java file contains one public
interface with static methods and no constructor. Exclude the JDK and
Kagari installation from file comparisons. These are byte counts only.

| Workload | Java default / no debug | BL00 Core / Full | BL06 either | Java / Kagari user instruction bytes |
| --- | ---: | ---: | ---: | ---: |
| One | 168 / 106 | 1,466 / 677,890 | 486 | 4 / 8 |
| Small | 633 / 461 | 7,994 / 685,512 | 1,273 | 44 / 80 |
| Many | 5,311 / 4,060 | 72,147 / 748,380 | 8,347 | 494 / 800 |
| Ten | 782 / 612 | 81,546 / 687,381 | 1,643 | 97 / 228 |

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

## Latency and heap acceptance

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
