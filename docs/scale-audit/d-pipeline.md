# D · Which allocations overlap the build peak?

[Scale audit](README.md) · Separate launch and execution from compilation.

## Step 05 · Windows build-only sample

At `be6d400a6` the first high-water mark worth changing was **inside
MIR analysis during input verification**. On one 98,660-line application
the allocator had 467.72 MiB live. Sema body checking accounted for
5,791.41 MiB of cumulative requests but only 46.21 MiB at that peak.
Reducing its temporary work and shortening the MIR queue address
different problems.

### Reproduction and attribution

Windows x64, i9-12900K (24 logical processors), Rust 1.100.1 MSVC,
locked release CLI with default features and Cargo parallelism. Use
[the input builder](../../scripts/scale04_inputs.py) with 100000, single,
seed 42. Select only `game` (249 files, 3,150,851 bytes), one job,
dev script profile and bundled providers. Use fresh independent targets
for incremental KBC, KAPP, non-incremental output and check-only with
the same manifest. One process per route, no execution, no OS cache
flush and no timing claims.

For allocation attribution, enable [stage observation](../../crates/kagari-base/src/observe.rs)
and temporarily tag each successful Rust System request with its innermost
span in one extra byte after the layout. Restore the parent tag on span exit.
Subtract frees from the stored bucket, replace the old layout on successful
reallocation and copy all live counters together under a lock at every new
maximum. Use original requested bytes, excluding tags, allocator overhead,
stacks and mapped pages. These are allocation sites. An Arc can keep an
allocation alive after the allocating stage returns. The Windows process
peaks below come from polling GetProcessMemoryInfo every 10 ms.

| Boundary on cold incremental KAPP | Live MiB | Observation |
| --- | ---: | --- |
| Project acquisition | 3.38 | Discovery parsed 249 files. Sema parsed 300 physical views including library inputs. Together they produced 549 parser entries. |
| Analysis snapshot | 114.46 | 309 logical HIR lowerings. The parse and HIR cohorts still exist at MIR entry. |
| Checked program | 221.17 | 5,296 body checks. Of 4,828 session candidates, 267 bodies and later 199 MIR records reached storage. |
| Demand plan | 393.57 | 7,421 lowerings. This precedes the two verification traversals of 7,431 functions. |
| Input verification exit | 467.27 | 65.64 MiB in analysis allocations alone before the first optimization. |
| Final MIR | 414.21 | Final analysis owns 49.55 MiB. |
| Compact emission exit / after MIR drop | 431.81 / 238.65 | The growing product overlaps final MIR only until emission returns. |
| Compact verification exit | 288.96 | Includes 52.38 MiB from verifier spans, of which 2.07 MiB predated compilation. |
| Session encode exit / driver return | 287.92 / 191.23 | The driver releases checked ownership on return. |
| Delivery verification exit / root release | 123.72 / 118.69 | The outer source session still exists. CLI exit leaves 5.64 MiB. |

The 467.72 MiB simultaneous maximum comprises 27.66 MiB from parsing,
34.88 from HIR lowering, 46.21 from checking functions, 88.60 from other
semantic and namespace work, 163.37 from MIR lowering, 65.92 from MIR
analysis, 8.63 from verification, evidence and linking, 14.54 from other
MIR, admission and instance work and 17.91 from the remaining request.
Total requests were 8,824.24 MiB. The MIR passes reported 790,140 reachable
points, 1,561,207 root intersection words and 6,392,960 dense payload bytes
across both traversals. Changing only dense payloads cannot free all point
storage.

Check-only peaked at 221.09 MiB requested and 267.00 MiB working set.
Incremental KBC peaked at 467.72 MiB requested and 540.96 MiB working set
(539.00 MiB working set without instrumentation). Disabling sessions gave
467.58 MiB requested. A temporary `drop(checked)` before session encoding
lowered live requests there from 287.92 to 191.36 MiB and left the earlier
peak unchanged. These four KBC exports matched byte for byte (2,920,730
bytes). The KAPP and KBC observations cover offline Compact delivery.
Native object generation and parallel scratch remain separate measurements.

### Resident ownership control

Using a Core SourceSession, check three revisions of one in-memory file with
500 functions `pub fn step_i(x: i64) -> i64 { x + Ni64 }` where N is the
function index plus revision. Retain each ProjectView and only the latest
CheckedModule. Live requests grew from 10.95 to 18.11 to 25.23 MiB.
Dropping all views left 13.38 MiB. Parse and HIR allocations remained at
1.43 and 3.16 MiB until dropping the session reduced them to 1.03 and
1.94 MiB. The checked predecessor still held the total at 11.68 MiB.
Releasing it left 1.14 MiB. This samples editor snapshot and SDK compiler
ownership, excluding LSP indexes and installed execution generations.

## Step 07 · One-shot handoff

The [one-shot package driver](../../crates/kagari/src/engine/source/driver/incremental.rs)
captures the fingerprint before lowering. Stripped exports release the
admitted compilation and checked graph once verified MIR owns the program.
With source attachment the driver keeps the exact borrowed documents
through artifact construction. Both routes release the checked owner
before encoding session records. The caller still owns its SourceSession.
SDK inspection, library projection and resident update paths retain their
existing borrowers.

One before/after comparison used the 05 cold incremental KBC configuration,
allocator and host. The candidate isolates [MIR lifetime and storage](c-mir.md#step-07--input-verification-and-retained-slots)
and this handoff on `be6d400a6`. Counts exclude subsequent Sema changes.

| Requested memory (MiB) | Baseline | Candidate |
| --- | ---: | ---: |
| Input verification exit | 467.27 | 401.45 |
| Final MIR | 414.21 | 414.08 |
| Compact emission exit | 431.81 | 334.33 |
| After MIR release | 238.65 | 140.85 |
| Session encode exit | 287.92 | 191.36 |
| Simultaneous maximum | 467.72 | 421.59 |

Peak working set with instrumentation was 540.96 and 507.88 MiB. The
maximum requested bytes shifted to final MIR linking. Payload charges
across both verification traversals fell from 6,392,960 to 6,035,736
bytes. Both runs verified 14,862 functions, processed 790,140 reachable
points, intersected 1,561,207 words, retained 267 bodies and 199 MIR
records and produced byte-identical KBC. This is a lifetime reduction.
Gross requests remained about 8.62 GiB. No throughput claim follows.
