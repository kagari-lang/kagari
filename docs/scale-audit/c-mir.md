# C · Specialization, MIR verification and Compact emission

[Audit index](README.md)

The diagrams and C1–C3 findings describe the static review of `896408c6d`.
[Step 07](#step-07--input-verification-and-retained-slots) records the implementation and measured controls.
[07](../implementation-roadmap.md#compiler-correctness-and-lifetimes) owns lifetime changes before [15](../implementation-roadmap.md#1315-bound-parallel-work) schedules workers.

## Control flow

```mermaid
flowchart TD
    exports["Lower exports and request layouts"] --> queue["Drain pending owners and extend instance plans"]
    queue --> scan["Scan new products, close views and constructions"]
    scan -->|new demand| queue
    scan -->|closed| capture["Freeze modules and capture pre-pass update evidence"]
    capture --> verify["Verify all input modules and record point facts"]
    verify -->|optimization enabled| passes["Consume one seal, transform functions and reverify module"]
    passes -->|next module| passes
    verify -->|no optimization| link["Link final modules and check program contracts"]
    passes -->|finished| link
    link --> emit["Emit Compact functions and close references"]
```

[Entry](../../crates/kagari-compiler/src/source/program.rs#L63-L108), [scheduler](../../crates/kagari-compiler/src/source/program/scheduler.rs#L164-L270)
and [incremental cursors](../../crates/kagari-compiler/src/source/program/discovery.rs#L241-L290) support the existing
[once-per-body result](../implementation-roadmap.md#program-owned-generic-instance-worklist). Generation counts alone miss the costs below.

## Ownership at the handoff

```mermaid
flowchart TD
    state["Per-owner InstanceState"] --> keys["InstanceKey to InstanceId map"]
    state --> pending["Ordered intrinsic bridge requests"]
    verified["VerifiedMirProgram"] --> evidence["Update evidence from before optimization"]
    verified --> modules["Final VerifiedMirModule values"]
    modules --> raw["MirModule with functions and debug metadata"]
    modules --> facts["FunctionAnalysis per function"]
    facts --> point["Block points own live and root sets plus shared visibility"]
    links["Compact Links"] -->|borrows| verified
    links -->|lowering produces| output["Growing Compact function vector"]
```

## C1 · High · Five live references can force two full rows per point

**Confirmed mechanism.** [SlotSet::save](../../crates/kagari-mir/src/analysis.rs#L5-L59) holds four IDs inline on 64-bit.
One additional ID copies every word, including zero words. [record_liveness](../../crates/kagari-mir/src/verify/analysis.rs#L243-L289)
visits each reachable instruction and terminator. [save](../../crates/kagari-mir/src/verify/analysis.rs#L371-L392) saves live demand
and separately saves its intersection with heap slots. Even equal dense sets own distinct boxes.

**Conditional arithmetic.** Let W = ceil((temps + locals) / 64). With 32,768 total slots and five heap references
kept across 8,193 points, these two sets alone request 8,193 × 2 × 512 × 8 = 67,117,056 bytes.
That exceeds the [64 MiB per-function word allowance](../../crates/kagari-mir/src/verify/analysis.rs#L16-L53) by 8,192 bytes.
This is a sufficient charge if reached. Other visibility rows or checks may fail earlier. Four live heap references
with no other live slots require zero dense bytes for these sets at the same width. The block matrix is separately
[bounded](../../crates/kagari-mir/src/verify/flow.rs#L21-L42) and [already reused](../../crates/kagari-mir/src/verify/analysis.rs#L67-L80).

**07 decision.** Keep inline sets. When they overflow, compare sparse ID bytes with dense word bytes and retain the smaller form.
Charge owned payloads at the existing owner, preserve sorted iteration, checked capacity, cancellation and the work guard.
This addresses retained bytes only. Word scans remain O(points × W) when heap slots exist.
[Intervals](../../crates/kagari-compiler/src/bytecode/compact_emit/liveness.rs#L75-L101) use boundary liveness,
[Watch emission](../../crates/kagari-compiler/src/bytecode/compact_emit/debug.rs#L169-L181) uses visibility and release demand,
and [Await validation](../../crates/kagari-mir/src/verify/suspension.rs#L32-L66) needs exact interior liveness.
Preserve those distinctions. Compare four versus five long-lived references and a truly dense control at fixed width.
Count retained bytes, visited words and first rejection. Recheck [loop roots and Watch-only locals](../../crates/kagari-compiler/src/tests/analysis.rs#L22-L115).

## C2 · High · The optimizer receives all input point facts before discarding them

**Confirmed lifetime.** [compile_program](../../crates/kagari-mir/src/program.rs#L195-L235) captures update evidence first.
[link_program](../../crates/kagari-mir/src/program.rs#L321-L361) queues every checked input with its
[analysis vector](../../crates/kagari-mir/src/verify.rs#L306-L324) before the first optimization.
[optimize_with](../../crates/kagari-mir/src/passes.rs#L89-L119) takes the raw module and drops input analyses via
[into_unverified](../../crates/kagari-mir/src/verify.rs#L95-L104). Passes then produce fresh facts even for unchanged functions.
For M similar modules each retaining A bytes, input facts alone reach M × A. Final facts replace old ones progressively.
[Borrowed emission](../../crates/kagari-compiler/src/bytecode/compact_emit.rs#L94-L154) also overlaps all final analyses with growing output.
A twofold peak does not follow. [Sparse changes](../../crates/kagari-mir/src/program/changes.rs#L31-L64) already process one input module at a time.

**07 decision.** Preserve input verification order and pre-pass evidence. On optimized builds release each input analysis
after its last validation and any [requested tracing](../../crates/kagari-mir/src/passes/diagnostics.rs#L42-L65). Keep the validated module private until transformation and final verification.
No-pass builds retain their sole seal. Measure separately the potentially larger final overlap. Let consuming emission release
point facts body by body only after all users, keeping identities, origins and link metadata. Retained MIR views need their own lifetime.
Count both verification visits and bytes live at the first pass and last emission for identical modules repeated 1, 16 and 256 times.
Check error ordering, [trap preservation](../../crates/kagari-compiler/src/tests/passes.rs#L402-L434) and [revoked visibility](../../crates/kagari-compiler/src/tests/analysis.rs#L225-L256).

[Rust 1.92 ResultsCursor](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_mir_dataflow/src/framework/cursor.rs#L38-L55)
reconstructs interior state from block boundaries. Kagari emits in forward order from backward liveness.
Repeated backward resets for [each emitted instruction](../../crates/kagari-compiler/src/bytecode/compact_emit/function.rs#L143-L170)
could make a long block quadratic. Prefer one reverse sweep recording needed facts before forward consumption.

## C3 · Medium · Intrinsic bridge deduplication scans earlier requests

[Script specialization](../../crates/kagari-compiler/src/source/lower/instances.rs#L905-L939) probes a key map before
[recursive growth accounting](../../crates/kagari-compiler/src/source/lower/recursion.rs#L19-L55). Preserve both.
[Intrinsic coercion](../../crates/kagari-compiler/src/source/lower/instances/interface_coercions.rs#L151-L167) instead reaches
[a vector search](../../crates/kagari-compiler/src/source/lower/instances.rs#L698-L733). K distinct bridges in one owner
cause K(K−1)/2 key comparisons on insertion alone. At K = 1,024 this is 523,776. Actual signature diversity is unknown.
Extend the [callable example](../../crates/kagari-compiler/src/tests/never.rs#L104-L126) temporarily with distinct nominal argument
types versus repeated identical requests. Count comparisons separately from wrapper emission and test [recursive permutations](../../crates/kagari-compiler/src/tests/lower.rs#L466-L515).
If material at 04, replace the [owner vector](../../crates/kagari-compiler/src/source/lower/instances/state.rs#L21-L35)
with insertion-ordered keyed storage before 15. Preserve the first origin and [processed index](../../crates/kagari-compiler/src/source/lower/interface_bridges.rs#L55-L88)
through demand rounds, discard with the owner, and compare wrapper IDs and output with the baseline for each request order.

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
