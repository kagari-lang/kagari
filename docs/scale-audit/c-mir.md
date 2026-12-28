# C · Retained point facts versus verification scratch

[Scale audit](README.md) · A sparse row does not make the whole frame sparse.

## Why five references mattered

Before step 07 the fifth live reference promoted both rows to bitmaps.

**Conditional arithmetic.** Let W = ceil((temps + locals) / 64). With 32,768 total slots and five heap references
kept across 8,193 points, these two sets alone request 8,193 × 2 × 512 × 8 = 67,117,056 bytes.
That exceeds the [64 MiB per-function word allowance](../../crates/kagari-mir/src/verify/analysis.rs) by 8,192 bytes.
This is a sufficient charge if reached. Other visibility rows or checks may fail earlier. Four live heap references
with no other live slots require zero dense bytes for these sets at the same width. The block matrix is separately
[bounded](../../crates/kagari-mir/src/verify/flow.rs) and [already reused](../../crates/kagari-mir/src/verify/analysis.rs).

## Step 07 · Input verification and retained slots

On optimized programs [the linker](../../crates/kagari-mir/src/program.rs)
still verifies inputs in source order. Each seal supplies any requested
developer trace before [OptimizationInput](../../crates/kagari-mir/src/passes.rs)
consumes it. The queue keeps checked records without their point analyses.
The editable listing check borrows those original records and releases
listings before transformations. Each transformed module requires a new
seal and full point facts. Without passes the first seal goes straight
to the final module vector. Sparse patches retain their existing local
initializer and binding rules.

Only the final optimized seal hands its checked local declaration set
to [program verification](../../crates/kagari-mir/src/verify/ownership.rs)
in module order. The set now overlaps layout and binding comparison,
then serves the same closure and update checks. No set survives linking.
Unoptimized programs still collect declarations after those comparisons
to keep the first error stable.

[Batch 5](../implementation-roadmap.md#review-follow-up-before-20) used
the admission fixture's `module` helper for 256 single-function modules
with the first depending on all others. Run serial `optimize_program`
with default options. Count local declaration builds and peak requested
Rust heap above the pre-call live value. Builds fell from 768 to 512.
Each final set had two entries and capacity three with eight-byte IDs.
All 256 sets overlapped the 448-slot binding table and empty layout
tables. The peak increment was 272,158 bytes on both runs. Larger layout
tables can change which phase sets the peak.

The [rustc MIR pass guide](https://rustc-dev-guide.rust-lang.org/mir/passes.html)
(live edition) orders readers before the query that takes a body. Kagari
owns the input directly and can move it after validation. An invalid
later module must still win over any earlier optimization failure.

[Slots](../../crates/kagari-mir/src/analysis.rs) keep up to four IDs inline
on x64. At overflow the checked two-u16 frame bounds the remaining
population count. Stop counting once a bitmap wins or ties, then reserve
exactly one payload. Otherwise store sorted u32 IDs. The existing 64 MiB
per-function retained budget charges the chosen bytes. The iterative work
limit, cancellation, root intersection and definite initialization still
apply. Dense scratch remains proportional to the full frame width.

One direct [save](../../crates/kagari-mir/src/verify/analysis.rs) control
on the [05 machine](d-pipeline.md#step-05--windows-build-only-sample)
used 32,768 temporary slots and 8,193 points in the default Cargo test
profile. For each point set N equally spaced bits in both liveness and
heap masks and accumulate the same function budget. Verify both populations.
Four live references kept zero external bytes before and after. Five
previously exhausted the budget on point 8,193. They now cost 327,720 bytes
for all points. All 32,768 references still hit the limit on point 8,193.
Each complete row pair still intersects 512 words. The wide-frame verifier
test extends the dense interval because the growing and shrinking edges
now cost less. The independent membership test crosses both a word and a
u16 boundary in a sparse set.

The [100k replay](d-pipeline.md#step-07--one-shot-handoff) recorded only
20 intrinsic bridge requests and 100 key comparisons, counted at
[the planner](../../crates/kagari-compiler/src/source/lower/instances.rs).
Keep the ordered vector. An index would need evidence of greater signature
diversity in a relevant workload.

A linear bridge search would make 523,776 insertion comparisons for 1,024
distinct keys in one owner. Before adding an index, vary nominal signatures
against repeated identical requests. Count comparisons and emitted wrappers
separately. Preserve insertion order, first origin, stable IDs and recursive
growth checks across demand rounds.
