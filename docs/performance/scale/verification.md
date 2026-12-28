# Bytecode verification at scale

[Large-project measurements](../scale.md#measurement-guides) · [Acceptance criteria](../../implementation-roadmap.md#scale-and-sustained-operation)

## Control flow and root storage

Keep the [wire limits](../../spec/bytecode/encoding.md#limits-and-invalidation) separate from historical charges.

The original [four threshold pairs](#four-observed-thresholds)
are independent oracles. Hold all 2,560 Watch intervals fixed when
varying stride in that experiment. The stride comparison below instead
varies the number of retained intervals. Do not mix the two. At 8,192
blocks, forward admission masked the separate backward limit; isolate
backward work with a final Await even when a full run fails earlier.

### Shared Switch control

This is the I1 loop model at `896408c6d`, **before** distinct-successor
processing. The counts are not current limits or CPU measurements.

**Counterexample to a width-only gate.** Adapt the [Switch fixture](../../../crates/kagari-bytecode/src/verify/tests.rs) to one initialized i32 selector, 32,768 unused reference locals, 32 consecutive single-word switches selecting one table and a final return. Use 32,768 distinct i32 keys. Set every case offset and the default to +1. Use the ordinary VM path with no Await, projected map or back edge.
On a 64-bit target the arrays charge 32 × 32,769 × 8 = 8,388,864 bytes. The 1,048,576 case visits fit the [body work formula](../../../crates/kagari-bytecode/src/verify.rs). Only 33 blocks are needed.
Yet the recorder alone performs 32 × 32,769 × 512 = **536,887,296 lane iterations** for 32 distinct edges. A distinct-successor walk would perform 16,384. These are source-level loop counts conditional on reaching preparation, independent of emitted machine instructions.

Keep the original table as owner of arm order. Derive first-occurrence distinct offsets once per table, resolve against verified starts per use, and feed the same distinct relation to predecessor construction and reverse recording. Preserve every arm for dispatch and edge-sensitive consumers. Bound remaining genuinely distinct edges and visits. Test a second version with different destinations to expose accidental folding.
[LLVM 19.1.7](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/llvm/lib/IR/Verifier.cpp#L2829-L2861) validates PHI predecessor multiplicity and consistency of repeated entries. Kagari's root union is idempotent across identical destinations. Its ordered dispatch still needs distinct arm identities.

### Shared operands, dispatch and canonical streams

The step 08 comparison
uses the wasmparser 0.225 model of borrowing immutable signatures and
walking table entries. Compact adds banked offsets, Cell versus Value
and per-use forward checks. Intern the exact sequence of relative slots
and carrier numbers during a body check. Keep homogeneous runs. Seal
each mixed sequence once, sharing exemplar local IDs by root position.
A second Future constructor using the same signature at outgoing offsets
1 and 2 must still read root 1 and scalar 2. Native grouping now selects
a prefix and scalar range without copying either. Native SSA keeps its
own expansion limit.

Check M2 even for unused tables. For a used table, number distinct offsets
in first encounter order and check them against every use's own word PC.
Only repeated arms need a shared order and multiplicities. Flow, suspension
and local roots use distinct successors. Native dispatch expands in key order
only after checking the ordered edge count. VM sorts once per used table
and resolves the selected offset using the verified starts and the word PC
held in the spare record lanes. The old 16 MiB debit is gone. Work still
charges enumeration, real edges, revisits and merges. Physical edge offsets,
per-bank bounds, fallible growth and cancellation remain.

Using the [source-free setup](runtime-memory.md#source-free-control), release, one
process per revision, wrap System allocations around independent admission
and then around VM-only ProjectionFacts preparation. Repeat through the
standalone codec. The [threshold pair](#historical-admission-thresholds)
with 1,024 choices, 40,000 spare scalars and 2,046 uses took 27,642,275
bytes above the live input at peak and retained 8,602,117 bytes. After
sharing, the same case took 10,951,047 and 258,569 bytes. Use 2,047 now
passed both routes (10,956,312 peak) where both previously failed F7.
For the I1 case above, verification peaked at 16,787,716 then 592,292
bytes. Root preparation peaked at 17,048,616 then 294,920 bytes, with
32 distinct edges replacing 1,048,608 arm visits. The independent input
and decoded copy agreed. These are before changing the lane solver.

A release microprobe used the two dispatch implementations, 32 sites,
1,024 descending keys, offsets +1 and +2, default +1, and a wide jump
after the last switch. Installing the table took 235 versus 17 µs.
1,048,576 black-box lookups cycling sites and keys 0 through 1,024
summed to ordinal 17,825,280 both ways. Resolving through starts cost
3.21 versus 4.44 ms total. Accept that lookup cost for bounded table
storage. A changed offset landing inside a wide instruction at only the
second site is rejected at that site's PC.

Both fingerprints now borrow the admitted instructions. Emit the final
manifest in sections, then stream F5 records from immutable words in
4,096-word chunks with just changed extensions. Keep non-word fragments,
module records and directory rows only until their ordered emission.
The publication and executable domains, order and KBC bytes are unchanged.
The independent fully materialized controls include a relocation crossing
the chunk boundary. Editable emission still reads raw input.

Release decoder growth capacity before verifying the next body, and
release checker scratch before dataflow. On the 06 KBC with the same
allocator but no per-owner counters, providers were 4.96 versus 5.23 MiB.
Verification peaked at 68.09 MiB (64.87 live), VM link at 72.24 and
reloadable AOT load/link at 68.46/74.71 versus 83.19, 76.66, 87.36 and
83.33/89.83 respectively. VM verify/link took 322/159 ms, AOT link 64 ms.
The stale native companion correctly failed the build contract. Rebuild
and load with a matched workspace and byte-identical KBC. Cold and warm
checksums matched 06 with 2,566 VM and 2,610 AOT entries. Broad trace
returned 59873961903 then 59873961907 after adoption, including two
fallback transfers on AOT. These are single observations, including
the provider difference. The [branch control](regression-cases.md#one-destination-two-arms)
checks identical destinations without a Switch.

### Forward state, suspension and Watch replay

Use independent `await_fixture(Unit)` bodies as in
[async_cases](../../../crates/kagari-bytecode/src/verify/tests/async_cases.rs).
Set the reference bank to 32,768 Future slots, with slot 0 a parameter.
Install the matching service and measure `VerifiedCompactProgram::new`
after constructing each draft. The [source-free allocator probe](runtime-memory.md#source-free-control)
counts peak requested heap bytes above that starting point and live change
after admission. These include persistent results, exclude the input and
do not measure process RSS. Windows x64 i9-12900K, Rust 1.100.1 MSVC,
workspace test profile, default features and build parallelism, one test
thread, no cache flush. Compare the verifier at `be6d400a6` with this
isolated change before merging the other 08 work and extracting the
shared root solver. The old replay used the 09 metadata tree with the
same verifier. One sample each on a shared machine. Times indicate scale.

| Body | Old peak B / ms | New peak B / ms | Result |
| --- | ---: | ---: | --- |
| 16,200 Await 0 | 70,585,844 / 37.4 | 4,051,748 / 7.8 | Both pass |
| 16,384 Await 0 | 71,046,044 / 35.9 | 4,994,276 / 5.8 | Park limit → pass |
| 8,191 straight blocks | 35,988,099 / 19.8 | 2,753,140 / 3.9 | Both pass |
| 8,192 straight blocks | 35,791,652 / 18.8 | 2,753,308 / 4.3 | Forward limit → pass |
| 8,192 blocks, final Await | 36,254,797 / 28.5 | 3,355,748 / 6.1 | Forward limit → pass |
| 1,024 staged references through 4,097 blocks | 35,372,585 / 25.1 | 2,206,272 / 3.4 | Forward limit → pass |
| 2,048 diamonds, final Await | 18,597,142 / 20.9 | 2,606,684 / 4.5 | Both pass |
| 512 sites, one changing word per site | 2,344,240 / 4.0 | 524,948 / 2.6 | Both pass |
| 512 sites, dense demand | 20,323,120 / 23.5 | 22,668,380 / 20.4 | Both pass |
| Watch stride 64 | 2,279,636 / 6.0 | 1,254,612 / 3.5 | Both kept 576 |
| Watch stride 2 | 34,028,348 / 30.4 | 1,458,388 / 3.2 | 0 → 2,560 kept |

Use jumps of +1 through the straight path. In the staged case copy slot
0 to every outgoing reference before jumping. Each diamond skips a move
from 0 to one of 254 slots on the taken path. The prior backward solver
in isolation on the linear CFG took 14.7 ms for 8,191 blocks and hit its
own 32 MiB check at 8,192 in 14.9 ms. The new final-Await chain visits
8,191 predecessor edges for one live word after constructing 8,191 edges.
Forward ownership moves through that chain without copying entry bitmaps.
The repeated Await case stores one run up to the last site. At 16,200
sites live growth fell from 68,375,081 to 1,760,913 bytes.

For changing demand initialize and await slot 64i for i = 0 through 511.
For dense demand initialize all locals, await slot 0 repeatedly, then
copy every slot in reverse order to slot 0. Check each of 262,144 word
queries against remaining uses. Live growth was 2,204,909 → 148,693 and
11,340,525 → 9,284,373 bytes. The dense peak **grew** because indexing
the many transfers overlapped the single large body. The respective
query loops with assertions took 1.47 → 4.07 and 1.62 → 7.52 ms.
Parking reuses a lookup for adjacent non-null slots in a word. These
microchecks do not time actual suspension or collection.

Use the Watch stride control
after initializing the watched slots, over 4,096 self moves and a return.
Stride 2 built 5,120 endpoints, 512 words and 4,608 changes, spending
131,609 optional work units. Stride 64 used 640 changes and 20,241 units.
Alias counts combine adjacent or overlapping intervals. Forward flow
checks entry and changed words before writes. Reverse flow seeds block
ends, ending intervals and watched writes. The dense no-exit test in
async_cases compares both demand sets with direct interval membership.
A later failed Watch proof drops the earlier optional maps immediately.
Origins and mandatory roots retain independent admission.

**Ownership and bounds.** As in a chunked bitset,
split independent facts into groups. Here only branch forks and merges
retain shared pages of 16 initialization words or 16 staged types.
An ordinary edge transfers the state. Each changed group copies at most
one page per write, and directory copies, intersections and repeated
transfers draw on body work. A lost definite type cannot erase the
possible staged reference prefix or scalar dirtiness. Backward analysis
keeps one word per block plus predecessors, touched blocks, and an index
of reads, kills and visibility endpoints. Range expansion, repeated
edges, ordering and distinct output runs spend work. The index permits per-word seeks.
An arbitrary suspension needs two binary searches per present map and
word, with no replay from entry. Equal consecutive words share runs
even as other words change. Query-time subtraction yields disjoint
debugger demand. Maps belong to the exact leased body. No wire field
or host authority changed.

#### Combined solver and linking

[Backward demand](../../../crates/kagari-bytecode/src/verify/demand.rs)
now owns the predecessor list, event grouping, touched rows and one
reusable lane per block. Suspension and [ordinary local roots](../../../crates/kagari-bytecode/src/verify/roots.rs)
supply different events and record different positions. Each transfer
uses two bounded u32 ordinals and two u64 masks. Sort sparse results,
or scan in block order when cheaper. Record zero at a gap so a run
cannot leak across an unrelated branch. Retain usage for native code,
poll during propagation, and charge each placement separately under
[F7](../../spec/bytecode/encoding.md#limits-and-invalidation). The interpreter
requires a complete map. Optional Native projection may decline before
entry. Scalar-only Watch still checks initialization and reachability
without constructing backward debugger demand.

Replaying the release Switch and root control above after integration
gave 774,784 bytes at 2,047 uses. Loading an ordinary function with
32,768 unused references, 8,191 blocks of +1 jumps and a return used
2,752,892 bytes of verification scratch and output above input. Root
preparation used 20,528 peak and 8,240 retained bytes, previously
67,624,872 and 8,240. At 8,192 blocks both direct and independent KBC
passed (2,753,116 bytes, 4.04 ms for wire verification after decoding,
49.7 µs for roots). No lane solver is needed when all words have zero
reads. The 06 VM control kept the same 68.09 MiB load and 72.24 MiB
link peaks, both checksums and the adopted value.

The integration samples cover the dense no-exit oracle, disjoint
return runs, loop-carried inputs, pre-write watches, old and new
frames, scoped and durable Host values, cancellation and collection.
Both VM and native maps preserve before, suspended and after locations.
The five historical byte debits are retired. Sparse forward windows
still pay for each genuinely different merge and can exhaust the body
work allowance. The dense-event peak and query cost above remain
tradeoffs. No exhaustive platform, workspace or large-scale run was made.

## Historical admission thresholds

These results belong to `688ad383c`, not current limits. The direct and
wire outcomes also repeated at `2a9b5244a` (JIT disabled for projection).
Use [the updated solver measurements](#control-flow-and-root-storage) for
subsequent behavior. Keep Watch initialization and interval layout fixed
when comparing strides; the later replay uses different inputs.

Windows x86-64, rustc 1.100.1, workspace test profile and default features.
A temporary Rust driver linked the built libraries and called the public
bytecode APIs. No compiler or runtime instrumentation was used. These are
admission results. Payload calculations exclude headers and allocator
overhead. No timings, process peaks or speedups are inferred.

### Four observed thresholds

| Case | Control | Paired input | Observed effect |
| --- | --- | --- | --- |
| Watch | 2,560 intervals, stride 2 | Same intervals, stride 64 | All 2,560 retained versus zero. Both keep the return origin. |
| Forward flow | 8,191 blocks, 32,768 reference slots | 8,192 blocks, same slots | First admitted. Second fails with `flow state memory per function`. |
| Switch | 2,046 uses of one table | 2,047 uses, same table | First admitted. Second fails with `expanded window and switch bytes per function`. |
| Await | 16,200 sites in one block | 16,384 sites, same bank | First retains 16,200 records. Second fails with `park liveness bytes per function`. |

Direct [verification](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L383)
and bytecode round trips agree on these outcomes. The first three use
[standalone encoding and decoding](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire.rs#L53-L68).
The last uses [explicit companions](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L68-L86).

### Reproduction

Use the [test fixture](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests.rs#L44-L114)
with unit result, one private function, one module and no entry. Emit
a final `ReturnUnit` for each program. Generate fresh inputs per case.

1. **Watch.** Use 32,768 i32 locals. Initialize slots `j × stride`
   for j from 0 through 511 and slot 1 with `LoadImmI 7`. Set `base`
   to the next word PC. Emit 4,096 single-word moves from slot 0 to 1.
   Give each spaced slot a watch from `base` through the return.
   Watch slot 1 for one word at every odd offset relative to `base`.
   Attach one 20-byte document and a source span `1..3` on the return.
   At stride 64, shortening the sequence to 4,000 moves and 2,000
   short intervals preserves all 2,512 watches. The direct case used
   parameters as initial values, a zero base and a synthetic return
   origin. The wire case uses the explicit initializers and source
   origin above.
   [The sweep](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L216-L287)
   would store `4097 × 512 × 16 = 33,562,624` bytes of word entries at
   stride 64 before headers, counts and events. Stride 2 uses 16 words.
2. **Flow.** Use uninitialized String reference locals, no reads and
   no outgoing window. Emit `B − 1` single-word forward jumps, offset
   +1. At 8,192 blocks reducing the bank to 32,704 also succeeds. Call
   [local_roots](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/roots.rs#L177-L196)
   on function zero after each success. Both return a map. There is no
   Await. At `688ad383c` the forward bitmap charge covered the same
   block count and at least the backward row width. With equal byte
   ceilings the separate backward scratch check could not fail first.
   This is a deduction, not an isolated backward measurement.
3. **Switch.** Use one i32 parameter, 40,000 unused i32 locals and a
   table with distinct i32 keys 0 through 1,023. All arms and the default
   jump +1. Each one-word Switch selects parameter 0 and table 0. The
   wide bank keeps [work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L773-L791)
   sufficient to isolate storage. Targets occupy `2046 × 1025 × 8`
   bytes, 16 bytes below 16 MiB. One more use crosses the threshold
   even with one distinct successor per instruction.
4. **Await.** Use the [resume fixture and Future provider](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests/async_cases.rs#L44-L107)
   with i32 payload. Resize the reference bank to 32,768 with String
   slots. Repeatedly await reference 0 into scalar 0, the only scalar.
   The continuation needs the operand again until the final Await.
   At 16,384 sites each bitmap needs 4,096 bytes. The bits alone fill
   64 MiB. Obtain the unchanged Future dependency from the admitted
   smaller product with [to_packages](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L215).
   Encode each root with `encode_unverified` and pass the non-root
   package to `verify_executable`. The larger root reaches the intended
   verification limit inside the artifact error.

**Setup controls.** An initial 32,768-parameter Watch signature stopped
at encoder [type work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire/types.rs#L95-L116)
before Watch analysis. The local initializer form avoids that confounder.
An absent manifest dropped the diagnostic payload and a synthetic return
alone supplied no decoded source origin. The final wire pair uses explicit
source evidence. The Future fixture requires multiple deliveries so
standalone encoding failed before verification. Using the companion
route kept the service declaration intact.

### Package and URI boundaries

**Package environment.** Call [PackageEnvironment::new](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-source/src/package.rs#L101-L134)
on a sorted map of independent packages named `pkg0`, `pkg1` and so on
with default scopes. Construction succeeds for 4,096 entries and returns
`PackageLimitExceeded` for 4,097. For two packages, insert distinct
`alias{i}` names from the first to the second. 16,384 aliases succeed
and 16,385 return `EdgeLimitExceeded`. These are two independent checks
during environment construction. [Acquisition defaults](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/graph.rs#L24-L36)
and [snapshot construction](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/snapshot.rs#L116)
are separate. Neither a complete build nor an end-to-end capacity limit
was measured.

**URI.** Use the private unit function above with only a return, a
20-byte document and a source origin at `0..1`. Compare ASCII URIs and
URIs with a final U+754C after a run of ASCII letters. In both cases
[admission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L28-L41)
retains the manifest at 4,096 UTF-8 bytes and drops it at 4,097. Direct
verification and the encode/decode route both admit the program.
The [handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L688-L699) and
[second clipping operation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/symbols.rs#L28-L41)
were traced in code. This probe stopped before linking.

### Separating downstream costs

At `2a9b5244a` the successful wide cases also produced local root maps
through `ProjectionFacts::prepare` without a mounted image. The rejected
8,192-block case stopped **before** projection. At 32,704 rather than
32,768 references it passed. The old layout implied 8,192 × 512 × 16 =
64 MiB of root lanes, not an observed allocation on rejection. Forward
admission masked the 32 MiB backward limit; the [later isolated solver
control](#control-flow-and-root-storage) measures it independently. Repeat
full link and patch separately from direct and wire admission. Projection
and controlled compiler callbacks do not establish machine execution.
