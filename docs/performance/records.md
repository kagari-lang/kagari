# UI production: allocation removal versus end-to-end work

[IP20 decision](../interpreter-performance-plan.md#ip20-vm-data-production) · 26 December 2026

In the [UI replay](../host-bulk-data-exchange-design.md#ui-baseline) a VM
frame of 10,001 nodes took 22.34 ms packed vs 4.94 ms for merged labels.
A separate fixed-frame probe resubmitted the completed arrays through
the same callback, validating and copying into an owned tree. It took
0.41 ms vs 35.21 ms with generation in that run. Investigate production
before changing the loan. The demo packs words today. The record costs
below apply only to the prospective typed producer.

- [Matched producers](../../benchmarks/README.md#ui-record-production) add
  10,001 managed temporaries for complete records and 5,002 more for
  2,501 parent updates on VM. The latter read a snapshot and construct a
  replacement. The total increase is 3,840,768 charged bytes per frame.
  The inline stride stays 68 bytes. JIT showed no corresponding increase.
- Copying 5,000 labels with [Bytes](../../library/core/alloc/string.kgr)
  adds 5,000 VM allocations and 160,000 charged bytes for either form.
  In another fixed-frame run the VM took 31.65 ms normally, 22.18 ms
  reusing text, 29.91 ms skipping six overwritten defaults and 28.21 ms
  bypassing the container wrappers and route branch. These are separate
  changes. None isolates a single opcode or proves a general speedup.

Both fixed-frame probes used the UI source on demos `704c01a66` plus BX01
with SDK `77b2e111e`, Windows x64 MSVC, i9-12900K, Rust 1.101.0,
warm release dependencies, LTO off, default build parallelism and one VM
at a time. Reproduce on a temporary copy at rows 5,000, offset 0, limit
1,250. Rotate treatments and compare every owned frame with `stress_label`
outside timing. In three processes compare normal submission with calling
`finish_packet` again on a primed frame (3 warmups, 31 samples). For
the second probe prime independent actors and vary only the byte loop,
default writes or container forwarding (three rounds of 3 warmups and
21 samples). Report the median of medians within each probe. Fixed text
reuse and missing defaults are diagnostic only.

## IP20 validation

Use the two [ui_records commands](../../benchmarks/README.md#ui-record-production)
for timing and allocation diagnostics separately. For each record
experiment use seven pairs of frozen release executables, alternating
which starts first. Set the PowerShell launcher's processor affinity
to 64 (logical CPU 6). Child affinity was inherited by default and
was not independently read back. Pass `--reverse` to both on pairs 3, 4 and
7 (one-based). Check every exit status and compare every `UI_RECORDS_KBC`
export byte for byte. Each pair uses three warmups and eleven samples per
route, with separate actors and changing input. Verify source and stripped
layouts, backend entry, byte counts on each invocation and final words
and used bytes against Rust outside timing. Cross both sizes with complete
parents or backfill and UTF-8 copying on or off. Report the median and
range of paired ratios of process medians. Export and load are individual
observations per process. Apply [performance acceptance](../interpreter-performance-plan.md#verification-and-performance-acceptance)
without favorable reruns. The headless UI trace is a separate integration
check. Full workspace tests and platform matrices stay in CI.

## Why neither store path qualified

**IP20.1 · Keep the controls.** Used `77b2e111e` with the same local
Sema lint edit and [producer harness](../../benchmarks/README.md#ui-record-production)
on both sides. Same Windows x64 machine, Rust 1.101.0 MSVC, release fat
LTO, default features and build parallelism, warm artifacts. Required
at least 10% lower paired median VM time for the 10,001-node typed update
path with UTF-8 off and independently for 5,000 changing short and mixed
labels. Limit other execution controls and VM load to 1.05×. Allow no new
frame slots, retained bytes per instruction or per-frame staging allocations.

The dev diagnostic reproduces 15,003 extra managed objects on the
typed update path. For instruction counts append a temporary entry to
the queue source calling `reserve(10001u64, true)` and
`produce(0, 1250, true, true, copy)`. Export, load and drive that entry
with `drive_observed`. Without the byte loop, including reserve, this
executes 12,503 `MakeStruct`, 12,502 `ArraySetRef` and 17,504 direct
calls. Enabling the loop adds 5,000 constructions, 39,920 direct calls
and 24,920 byte writes. Both return 24,920. These observer counts
describe logical execution. Use separate unobserved allocation counters
to distinguish eliminated heap work. A temporary linked-body probe
confirmed both pairs on the stripped input (word PCs 23/25 and 54/56).
Each uses direct construction with zero roots and 17 scalars, an inline
product destination, no component conversion at either instruction,
result slot 1 dead after the store and a frame of 3 refs and 37 scalars.
The probe was removed before timing.

**IP20.2 · Drop both record paths.** Following the narrow idea of
[HotSpot JDK 21 scalar replacement](https://docs.oracle.com/en/java/javase/21/vm/java-hotspot-virtual-machine-performance-enhancements.html),
consume a verified, direct scalar span at the adjacent product store
when its constructor result is dead afterwards. Keep the store independently
executable on other edges. Preserve the managed path for observation,
live results and unsupported layouts. The VM needs valid roots at each
observable instruction and has no speculative deoptimization. Both
prototypes kept the existing [three-scalar transport limit](../../crates/kagari-exec/src/layout/transport.rs).

The first added a dispatch arm. Its words regression also affected paths
that never execute that arm. The second moved selection into the existing
constructor effect with a prepared site flag and a different continuation.
Both used identical 23,419-byte stripped inputs. Ratios below compare
each candidate with the same frozen original in its own seven pairs.

| Time, candidate / original | Dispatch [range] | Constructor [range] |
| --- | --- | --- |
| VM typed, updates, no byte loop | 0.9801 [0.8187, 1.1891] | 0.9475 [0.9302, 0.9870] |
| VM words, updates, no byte loop | 1.2319 [1.2105, 1.2942] | 1.1434 [1.1258, 1.1547] |
| VM typed, updates, UTF-8 | 1.0539 [1.0008, 1.7327] | 1.0102 [0.9703, 1.1225] |
| VM words, updates, UTF-8 | 1.2220 [1.1458, 1.8728] | 1.1274 [1.1013, 1.4093] |
| VM typed, 513 nodes, updates, UTF-8 | 0.9380 [0.8979, 1.0758] | 0.9160 [0.9010, 0.9687] |
| JIT typed, updates, UTF-8 | 1.0105 [0.9273, 1.0425] | 0.9772 [0.9379, 0.9972] |
| Export | 1.0196 [0.7051, 1.3413] | 0.9778 [0.9235, 0.9986] |
| VM load | 1.0000 [0.8182, 3.6111] | 1.0000 [0.7600, 1.0588] |

Execution rows use 10,001 nodes unless marked. Single loads rounded to
0.1 ms are noisy. Both candidates removed 12,502 objects and 3,200,512
charged bytes per typed frame. With updates and UTF-8 the dev counters
fell from 27,503 to 15,001 objects, 4,160,768 to 960,256 bytes and three
collections to zero. The 2,501 parent snapshots remained. Neither met
the isolated target. All eight VM word controls on the second candidate
regressed by 12–16% despite no eligible stores. This implicates shared
execution or generated code layout, with the precise cause unresolved.
A cold preparation pass alone cannot account for a per-frame regression.
Stop before more dispatch changes. Small grouped and escaping values
would require separate timing before retention. The failed gates already
rule out either path.

The prototypes exercised independent stripped store entry, live-result
fallback, observation under GC and a trapping store. Keep only the
distinct regression where an out-of-bounds product update must report
the store PC, keep the completed RHS effect and leave the row intact.
A subsequent valid update must work. Existing primitive-array coverage
cannot detect a lost effect during record construction.

## Byte iteration and Native transitions

**IP20.3 · Drop the per-label Native copy.** A temporary Core-only
experiment on `77b2e111e` delegated a String method to private
`write_text(dst, at, self, 0, self.len())`. The experimental Core image was regenerated
in isolation. In one release
executable rotate the starting label on each invocation, writing 256
or 5,000 labels at offset five in a 262,160-byte array. Cycle through
`A`, `JOB-405`, `West`, `91%`, `Ready`, `Active`, `Red` or seven UTF-8
labels (灯, 绘制, A🧭, é, UI-界面, 𝄞文字, ϴ). Compare the returned end and
all bytes including sentinel prefix and suffix with a Rust oracle outside
timing. Use the same machine, launcher affinity, profile and seven-pair
ordering as IP20.2. All 14 runs used one executable and re-exported
the same source. Only the 19,209-byte length was checked across runs.
The byte-for-byte export check applies to the record experiments.

| Backend | 5,000 labels | Loop µs | Copy µs | Paired copy/loop [range] |
| --- | --- | ---: | ---: | --- |
| VM | ASCII | 3,420.1 | 754.2 | 0.2211 [0.2163, 0.3800] |
| VM | Mixed | 4,052.5 | 746.8 | 0.1875 [0.1578, 0.2927] |
| JIT | ASCII | 25.7 | 854.7 | 35.0287 [30.8804, 56.8726] |
| JIT | Mixed | 29.1 | 865.1 | 29.9733 [28.3189, 47.3069] |

The 256-label ratios were 0.2342 and 0.1986 on VM, 29.1333 and
26.1176 on JIT. Median VM loads were 1.695 and 1.745 ms, JIT 44.63
and 44.24 ms. Separate dev diagnostics with `jit-dump,gc-stats` and
cancellation showed the copy removed 5,000 VM cursors (160,000 bytes)
but added 5,000 Native calls on JIT where the loop allocated nothing.
Default and cancellation-enabled checks covered empty, exact-fit
256 KiB, overflow, short range without mutation, shared cursor progress,
cancellation and recovery. The large case tested behavior only. Both
reviewers agreed that this fails the JIT control for short labels. Keep
the original UI loop and private binding. Revisit only with a concrete
way to avoid the per-label transition or a different measured workload.

## Controls on an unchanged consumer

**IP20.4 · Skip VM specialization.** On the original pinned UI SDK,
use four independent actors with `stress_bulk(5000, 0, limit)` and one
callback. With the same launcher affinity and one process, prime each
actor, then run three rotated rounds of three warmups and eleven samples.
Check every frame against `stress_label` outside timing. Use the Windows UI build
settings above. Report medians of round medians in µs.

| Nodes | Original | Extra forwarding | Repeated field | Omit defaults |
| ---: | ---: | ---: | ---: | ---: |
| 513 | 830.9 | 865.0 | 822.1 | 803.0 |
| 10,001 | 16,535.8 | 17,286.2 | 16,493.5 | 15,771.8 |

- Add a forwarding helper inside each container branch of `begin`, `style`
  and `end`, keeping the same branches and writes. The additional 771 or
  15,003 source calls cost about 4–5%. This identifies no redundant VM check.
- Replace the stable local in packet construction with repeated `p.words`
  accesses. Source occurrences do not prove dynamic loads. There was no
  consistent penalty justifying a field cache.
- Omit six immediately overwritten style defaults per row (3,078 or 60,006
  writes). This works on the queue. In ordinary UI, `space()` emits a row
  without `style` and could inherit stale data on reuse. Keep the defaults.

Two sizes of one queue supply a small control and a scale check. They do
not establish a common removable cost on a second workload. Stop here.

**IP20.5 · Keep packed BX01.** In the seven original-image runs paired
with the second candidate, the full producer with parent updates and
UTF-8 had these within-process comparisons. Both arms produce the same
final fields and text. Times exclude Host consumption.

| Backend | Nodes | Words µs | Records µs | Paired records / words [range] |
| --- | ---: | ---: | ---: | --- |
| VM | 513 | 383.7 | 502.6 | 1.3099 [1.2090, 1.3579] |
| VM | 10,001 | 7,610.2 | 8,901.1 | 1.1635 [1.1508, 1.1785] |
| JIT | 513 | 36.1 | 36.6 | 1.0053 [0.9972, 1.0194] |
| JIT | 10,001 | 719.6 | 722.7 | 1.0050 [0.9760, 1.0405] |

The headless bulk replay used unchanged scripts on the clean
`77b2e111e` pin and separately with the constructor candidate via Cargo
patches checked against the dependency tree. One release run per SDK with LTO off
and the same launcher affinity.
Both passed all traces and budget recovery, with 11 matching digest
lines across Gallery (350 steps), Studio (700) and queues (160, 120, 64).
On the 10,001-node queue the original and candidate bulk VM medians
were 17.749 and 17.900 ms. Standalone Host decode measured 0.181 and
0.180 ms, GPUI element construction 3.339 and 3.299 ms. These are
separate observations. No layout, presentation or UI speedup claim.
