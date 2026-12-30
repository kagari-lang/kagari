# Scalar arrays and actual Std reuse

**Findings.** Narrowing the row stride changed allocation, large permuted reads and the ability to
replace a live array under quota. The largest per-pass charge difference came from VM temporary
values at the transport boundary. Removing the last Std map row repeatedly exposed a separate
capacity-sized reset that comparable updates avoided. Neither finding comes from an AWFY
container.

## Conditions and boundaries

- Supplement to B on `5400d80c9017b1615a23a5a8eb33ec5c94f1a0fa`. Same M1 Max 8P + 2E, arm64 macOS
  26.6.2, 32 GiB, AC, automatic power, unpinned. Same locked workspace profiles, compiler and
  Cargo 1.100.0, uv 0.12.19, Python 3.14.7. No Rust or standard-library change.
  [Test conditions](memory.md#conditions-and-decision-rules). Cargo defaults, warm file caches and
  one process at a time. No profiling or build during ordinary measurements.
- Checked arithmetic, default heap, 32 MiB Compact stack, fresh processes. Frozen Release
  binaries. `kagari-bench` is the same ordinary binary as W6. Independent application compilations
  with the [standard installation](../../../benchmarks/src/artifact.rs#L14-L33).
  The runner checked frozen inputs and worker identity. The table below separates compilation,
  verification and linking from execution. Loading and the checked first result are outside
  samples. No separate first-call latency was captured.
- Each ordinary process used the [existing protocol](../../../benchmarks/src/jit_calls.rs). One
  checked result, powers-of-two calibration to at least 20 ms, six additional warm batches and
  eleven recorded batches. Each batch checks its accumulated result. Four fresh processes per
  cell, measurement order reversed twice for every within-group pair. Medians of process medians,
  with same-round ratios and extrema. 112 cells, 448 processes, 4,928 measured batches. No
  comparison of absolute timings across separately run families as if paired.
- Separate census worker with `jit-dump,gc-stats` checked all 142 input pairs in both modes,
  requiring positive public JIT and physical counts, or interpreted entries and zero physical JIT.
  The first checked probe also rejects mixed and AOT routes. An invocation witness linked the same
  Release diagnostic set. One new actor per input, three calls, verifying value and all observed
  backend entries on every call. The count comparison uses calls two and three after
  initialization. The reader checked all 852 calls.
  Timing excludes instrumented calls and first-call setup.
- All ten Std tests passed with the required `full` feature, including collisions, cursor
  invalidation, failed probes, quota and reload.
  [Interpreter observation](../../../crates/kagari-runtime/src/vm/jit.rs#L229-L235) and
  [machine transfers](../../../crates/kagari-runtime/src/vm/jit.rs#L416-L446) are different
  counters. The route check requires a positive observation on the requested backend, no
  crossover, and matching private plus Runtime machine counts. The tuple dump
  checks projected code on the identical KBC.

| Family | Compile ms, once | Artifact B | Verify ms | Link ms | Reported code B | Process count |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Std table | 106.63 | 28,843 | 1.044 | 54.781 | 123,612 | 128 processes |
| Value structs | 83.23 | 12,088 | 0.338 | 16.905 | 34,144 | 160 processes |
| Tuple control | 74.48 | 11,721 | 0.341 | 16.635 | 35,948 | 160 processes |

Verify and link use the median of cell setup medians, outside the warm metric. The setup timer
starts after the byte read. At table start, table finish, record finish, tuple preflight and tuple
finish the last idle readings were 94.69%, 90.59%, 88.58%, 93.99% and 93.80%. Desktop indexing and
statistics processes were visible near record finish. The tuple preflight was repeated before timing
that family. Swap remained 1,375.44 MiB and no thermal warning was recorded. Treat small
differences as descriptive.

## Std controls · proposal 14
[Table workload](../../../benchmarks/tools/architecture_cases/table.kgr) ·
[Std implementation](../../../library/std/std/collections/hash.kgr)

The application uses `std::collections::HashMap<i32,i32>` in the installed library. Each fresh
actor retains one table. The measured calls use the already initialized actor. Capacity is the
requested live count, m the
[position array length](../../../library/std/std/collections/hash.kgr). All repeating actions run
64 cycles and return 2,016 with value, length, absence and capacity checks where applicable. The
dense control fills to capacity, reads back every entry, checks each value and clears once. Its
sum must equal n(n−1)/2. Values below are µs per call.

| Capacity / m | Erase last | Keep anchor | Replace | Clear sparse | Clear empty | Fill, read, clear once |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 6 / 8 | 7.35 | 7.10 | 3.18 | 7.18 | 1.23 | 0.89 |
| 192 / 256 | 15.04 | 7.10 | 3.19 | 16.79 | 2.96 | 22.78 |
| 3,072 / 4,096 | 131.08 | 7.13 | 3.19 | 166.29 | 41.60 | 362.52 |
| 24,576 / 32,768 | 986.63 | 7.09 | 3.18 | 1,447.20 | 311.31 | 3,088.19 |

**What changed.** Erase-last versus one extra live anchor cost 1.03×, 2.12×, 18.36× and 139.09× in
the four paired medians. The large range was 134.94–143.31×. Both routes inserted and removed the
same key 64 times, allocated 64 objects and charged 2,048 bytes on each steady invocation in both
engines. Their third JIT invocations at the largest size used 453 and 456 physical entries. The
anchor changes the precise probe sequence and final state. It prevents the empty transition. The
uniform cost of replacing an already live row, also 64 allocations, is an additional negative
control.

**Why this grows.** [Erase](../../../library/std/std/collections/hash.kgr#L279-L296) releases a
single row while leaving a used position. A subsequent
[insert](../../../library/std/std/collections/hash.kgr#L177-L191) pays for every position when the
table is empty with previous use. At m = 32,768 that is 2,097,152 index writes in 64 steady
cycles. [Clear](../../../library/std/std/collections/hash.kgr#L319-L330) separately releases the
entire row extent and advances the revision. Repeating clear on an already empty table also scales
with m, even with no new allocations. Moving only the reset to clear would miss the erase-last
case. A faster reset would not remove the extent cost. Skipping clear entirely can change cursor
invalidation. Verify the observable contract even on an empty table.

### Could the same stores be cheaper?

| m | Script loop µs | Array fill µs | Fill / loop median | Paired range |
| ---: | ---: | ---: | ---: | ---: |
| 8 | 0.448 | 5.460 | 12.199 | 12.172–12.227 |
| 256 | 7.522 | 6.168 | 0.820 | 0.818–0.821 |
| 4,096 | 112.620 | 25.016 | 0.222 | 0.221–0.225 |
| 32,768 | 909.018 | 173.161 | 0.191 | 0.180–0.195 |

These are separate `[u32]` arrays of the same length. Each cycle writes a sentinel, zeros m
positions and checks the written slot. There were zero warm allocations in both versions. The
[bulk call](../../../crates/kagari-runtime/src/vm/native/array_access.rs#L175-L191) incurred 64
Native calls per measured diagnostic invocation. At small m it lost decisively. At large m it won
in every round. This isolates a real candidate cost, with independent evidence that Std reaches a
capacity-sensitive path. It does **not** measure a modified table or show that applications
repeatedly empty large tables. The result supports testing A′ on that workload alongside a
small-table loss control. It gives no basis for picking a single cutoff, changing deletion
invariants or assuming an end-to-end speedup.

[OpenJDK 17u HashMap](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/java.base/share/classes/java/util/HashMap.java#L816-L823)
increments the modification count and conditionally clears bucket references when nonempty.
[Rust's retained-capacity clear](https://github.com/rust-lang/rust/blob/1.90.0/library/std/src/collections/hash/map.rs#L702-L718)
likewise separates released contents from storage capacity. Neither contract establishes Kagari's
cursor behavior. Before changing the
[proposed reset](../../plans/proposals/architecture/standard-library.md#5-target-the-reset-not-the-cursor),
test interrupted first writes, collisions, expensive equality, growth failure, an outstanding
cursor, old references, and both an erased last row and an empty explicit clear. Preserve Hash
even for lookups on an empty table. Test the exact forced-failure point and cancellation latency
under both policies.

## Scalar rows · proposals 08 and 08a

[Scalar value structs](../../../benchmarks/tools/architecture_cases/records.kgr) ·
[Tuple negative control](../../../benchmarks/tools/architecture_cases/products.kgr)

The logical fields are a small unsigned a, wide b, small c and optional 32-bit d. Different
**source declarations** express the same numerical task. No compiler layout was changed. Repeat
publishes an entire initialized array and checks its last row. Stream and scatter check weighted
sums over distinct values. Scatter uses a full permutation with stride 104,729 and offset 17 on
each power-of-two length. Update reads a row, increments b, verifies all fields through a second
alias and restores the row. Only repeat constructs a new array on every call. Each checksum comes
from a separate integer oracle.

### Verify the representation before interpreting cost

The verified-layout reader opens fresh stripped bytes and independently runs group selection with
buffer support, no prior named bodies or iterator substitutions. These inputs have no iterator
calls. Record facts and tuple facts show the array recipe and the action at each Compact
operation. Separately projected repeat bodies came from actual installed JIT code. The three-field
group, four-field product and tuple illustrate the distinction. The charge counts below cover
invocation work in real actors, independent of whether an instruction could be grouped.

| Record | Field widths in order, bits | Verified offsets, B | Stride, B | Array group in preparation | Steady repeat charge, n = 1,048,576, JIT |
| --- | --- | --- | ---: | --- | ---: |
| inter3 | 8, 64, 8 | 0, 8, 16 | 24 | yes | 25,165,840 |
| dense3 | 64, 8, 8 | 0, 8, 9 | 16 | yes | 16,777,232 |
| tie3 | 8, 8, 64 | 0, 1, 8 | 16 | yes | 16,777,232 |
| inter4 | 8, 64, 8, 32 | 0, 8, 16, 20 | 24 | no | 25,165,888 |
| dense4 | 64, 32, 8, 8 | 0, 8, 12, 13 | 16 | no | 16,777,280 |

At n = 4,096 the three-field JIT charges were 98,320 and 65,552 bytes. At n = 16, both orders
charged 512 bytes. At n = 22 they charged 544 and 512, and at n = 32 they charged 784 and 528. The
[production recipe](../../../crates/kagari-exec/src/layout/storage/product.rs#L49-L127) predicts
payload. The [actual small classes](../../../crates/kagari-runtime/src/heap/page.rs) and the
headers determine charge. At the largest length both arities saved exactly 8 MiB for the repeat
call in either engine. That establishes an effect on charged bytes without promising a
corresponding change to RSS.

**First counterexample.** The otherwise matched tuples were references.
[Logical classification](../../../crates/kagari-exec/src/layout/logical.rs#L251-L263)
distinguishes Tuple from Product. Only the latter enters
[this scalar recipe](../../../crates/kagari-exec/src/layout/storage/product.rs#L15-L34). All 50
tuple array sites lacked an ArrayGroup. Three-field tuple repeat at 4,096 charged 32,872 bytes
regardless of order. One small shared seed and its references are sufficient for the repeated
immutable values. Updating all distinct rows is a very different workload. At n = 1,048,576 two
writes per row allocated 2,097,152 objects per warm call in both engines, charging 64 MiB for
three fields and 96 MiB for four. Across the eight large dense/interleaved tuple comparisons, the
median ratios ranged from 0.997 to 1.008. The equal-charge update medians were 279–280 ms for
three fields and 306–308 ms for four. These separate tuple trials show no substantial advantage
from reordering. Neither the number of objects nor charge can be inferred by adding up field
widths.

**Second counterexample.** The value structs with four fields have compact storage but no
three-word group. The
[binding rules](../../../crates/kagari-bytecode/src/verify/groups/analysis.rs#L210-L227) also
distinguish a repeat proof from an element access. The preparation assigned group actions at all
30 array operations on three-field records and none of the 20 on four-field records. On a steady
pass over 1,048,576 four-field rows, the VM allocated 1,048,576 objects and charged 48 MiB on
either read traversal. It allocated 4,194,304 and charged 192 MiB on update, including the two
reads and both writes. Three-field rows incurred zero warm allocations for those operations. In
the JIT, both widths and both orders had zero for these warm read and update calls. Absence of an
ArrayGroup alone does not prove allocation. A more compact array alone cannot remove the measured
VM materialization either. These are whole-call counts. They do not measure retained memory.

### What changed in real warm JIT execution?

Elapsed µs per call on the ordinary worker. The ratio is the median of four same-round dense /
interleaved comparisons. Smaller favors dense. Each pair used both orders twice. Times in the
first two columns are separate medians. The 4,096-element control uses the identical operation.

| Operation and fields | Interleaved 1,048,576 | Dense 1,048,576 | Ratio | Paired range | Ratio at 4,096 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Repeat 3 | 983.24 | 640.91 | 0.653 | 0.650–0.653 | 0.734 |
| Repeat 4 | 984.01 | 640.24 | 0.652 | 0.646–0.657 | 0.722 |
| Stream 3 | 1,227.93 | 1,252.08 | 1.020 | 1.017–1.021 | 1.005 |
| Stream 4 | 1,482.51 | 1,450.43 | 0.978 | 0.949–0.982 | 0.978 |
| Scatter 3 | 7,712.64 | 5,216.52 | 0.680 | 0.674–0.685 | 1.018 |
| Scatter 4 | 8,616.77 | 5,966.21 | 0.692 | 0.684–0.705 | 0.976 |
| Update 3 | 2,211.24 | 2,222.12 | 1.005 | 1.003–1.007 | 0.999 |
| Update 4 | 2,676.82 | 2,690.47 | 1.006 | 1.003–1.006 | 1.000 |

The numerical spacing model correctly predicted which arrays were smaller. It did not predict a
uniform execution benefit. Dense helped construction and large permuted reads in all eight
comparisons per operation across the two widths. The smaller scatter test and sequential
operations are counterexamples. The tie3 control also has stride 16. Its large update ratio
against inter3 was 0.967, compared with dense3's 1.005. The probe changes source placement,
operand order and generated code together. It cannot distinguish cache effects from addressing or
instruction selection, and repeat includes allocation and reclamation. Without hardware counters
these are possible mechanisms only.

### Does this affect what a program can admit?

The 80 fresh actors exercise the same two checked KBCs without timing. Request a new 1,048,576-row
repeated array. If specified, first publish 786,432 rows to the same static. Verify the accepted
size and all retained rows by reading through the public traversal. A wrong length would rebuild
different contents with a different checksum. The traversal checks an aggregate over every row and
cannot prove each byte independently. On cold rejection, retry with 16 rows and check the result.
Both engines matched.

| Heap quota | Previous rows | 24 B record | 16 B record | Tuple references |
| ---: | ---: | --- | --- | --- |
| 20 MiB | 0 | rejected | accepted | accepted |
| 20 MiB | 786,432 | rejected | rejected | accepted |
| 40 MiB | 786,432 | rejected | accepted | accepted |
| 52 MiB | 786,432 | accepted | accepted | accepted |

All 18 rejections reported `ResourceLimitExceeded` at the decoded repeat PC. All 14 failed
replacements retained the previous length and seed checksum. At 40 MiB, the interleaved payloads
alone require 18 + 24 MiB while the dense pair needs 12 + 16 MiB. Early destruction of a live
previous value to save that peak would change failure semantics. This is an application-level
effect of placement. It argues for measuring peak overlap and rollback, even where steady update
time barely moves.

**Decision.** Proceed with a scalar-only comparison of
[08a](../../plans/proposals/architecture/value-storage.md), retaining logical order, ties and
child identity for a fixed installation. Compare physical-only variants with the same source on
reload, wrapper fields, width and overflow limits, quota failures and independent source-free
readers. Preserve all logical checks and keep grouped transfer a separate decision. The strongest
immediate VM question is whether transient four-field values can stay in checked homes while
preserving trap order, escape behavior and admission of every remaining allocation. The
[actual storage rule](../../spec/runtime.md#L109-L118) permits a change in minimum quota when an
allocation disappears. The observations do not qualify flattened child padding, pointer-bearing
elements, mixed card placement or a new transport ABI.
