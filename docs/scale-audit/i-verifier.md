# I · Compact verifier storage and work after admission

[Audit index](README.md)

Static audit of `896408c6d` for [08](../implementation-roadmap.md#deployment-and-runtime-memory) and the [five-limit sequence](../native-execution-architecture-design.md#L10103-L10136). The numerical examples are derived loop counts and payload estimates. No runtime measurements are claimed.
Move the **distinct-edge check for downstream root preparation into step 1**. Its exposure grows when the 16 MiB expansion ceiling changes, even at today's accepted block and slot widths.

## 08 · Shared operands, dispatch and canonical streams

The [storage sequence](../native-execution-architecture-design.md#compact-verifier-storage-after-hot-reload)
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

Using the [06 setup](j-residency.md#06--source-free-control), release, one
process per revision, wrap System allocations around independent admission
and then around VM-only ProjectionFacts preparation. Repeat through the
standalone codec. The [threshold pair](../architecture-audit/evidence.md)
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
the provider difference. Runtime control tests now supply the actual
Core dependencies and bindings required by the fixture. Focused wire,
artifact, patch, window, switch, native projection and VM controls passed,
as did structure, formatting, workspace Clippy and diff checks. CI owns
the full matrix.

## Current path and lifetimes

```mermaid
flowchart TD
    A["Verified catalog and closure entries"] --> B["Next function, decode or use relocated patch instructions"]
    B --> C["Starts, table checks and optional Watch sweep"]
    C --> D["Check every operation, stage effects, allocate Await masks"]
    D --> E["Forward initialization and window joins, check active watches"]
    E --> F["Release snapshots, retain CFG and entry window summaries"]
    F -->|Any Await| G["Backward program demand, record sites"]
    F -->|No Await| H["If Watch survives, check unreachable coverage"]
    G --> H
    H --> I["If both present, reset solver and derive debug-only roots"]
    I --> J["Release solver, infer tail and receiver facts, seal edges and operands"]
    J -->|More functions| B
    J -->|Done| K["Check sections, strip declined metadata, assemble"]
    K --> L["Link preparations borrow seal, transfer parts"]
```

```mermaid
flowchart TD
    P["Admission owns completed bodies and borrows CompactProgram"] --> A["VerifiedBody per function"]
    T["Current function scratch"] --> S["Steps with input lists, Switch arms and Watch indices"]
    T --> W["Watch masks and current solver rows"]
    S -->|Seal| F["VerifiedFlow with ordered edges and operands"]
    A --> F
    A --> D["Decoded operations and instruction starts"]
    A --> M["Await sites with separate program and debug masks"]
    F -->|Borrow| R["ProjectionFacts and local roots"]
    F -->|Borrow| Q["SlotPlan"]
    D -->|Move| V["VerifiedCompactParts for linking"]
    M -->|Move| V
```

[Admission](../../crates/kagari-bytecode/src/verify.rs#L360-L394) keeps prior bodies as the next [function](../../crates/kagari-bytecode/src/verify/structure.rs#L47-L89) enters [flow, liveness and sealing](../../crates/kagari-bytecode/src/verify/structure.rs#L100-L210). [Complete and patch inputs](../../crates/kagari-bytecode/src/verify.rs#L425-L451) differ in who supplies decoded operations.
[Assembly](../../crates/kagari-bytecode/src/verify.rs#L463-L504) moves inner vectors. The directory allocations overlap, without cloning every instruction.
[Tiered linking](../../crates/kagari-runtime/src/code/compiled.rs#L169-L209) may overlap slot planning and projection. Both read the seal before [transfer](../../crates/kagari-bytecode/src/verify.rs#L644-L672) drops flow and moves decoded bodies and suspension maps onward. Measure these peaks separately.

## I1 · High, step 1 — A shared Switch can multiply work again after verification

[Choice checks](../../crates/kagari-bytecode/src/verify/structure/control.rs#L52-L78) already run once per table, including unused tables. Each use still needs the exact selector type and valid forward destinations relative to its own PC. A second use can land inside a wide instruction even if the first succeeds.
[Expansion](../../crates/kagari-bytecode/src/verify/structure/control.rs#L89-L122) creates a target array per use. [Distinct destinations](../../crates/kagari-bytecode/src/verify/flow.rs#L95-L124) rebuild a hash set on each [forward visit](../../crates/kagari-bytecode/src/verify/flow.rs#L321-L352) and again during [backward setup](../../crates/kagari-bytecode/src/verify/liveness.rs#L51-L78).
[Sealing](../../crates/kagari-bytecode/src/verify/flow.rs#L497-L540) preserves all ordered arms. [Native dispatch](../../crates/kagari-bytecode/src/native/jit.rs#L590-L605) needs their association with keys. [VM linking](../../crates/kagari-runtime/src/code/control.rs#L339-L343) [sorts cases](../../crates/kagari-runtime/src/code/control.rs#L494-L522) per use.
The overlooked consumer is [ordinary local root preparation](../../crates/kagari-bytecode/src/native/jit.rs#L67-L113), including VM-only bodies. [The solver](../../crates/kagari-bytecode/src/verify/roots.rs#L55-L111) stores every repeated predecessor. [Recording](../../crates/kagari-bytecode/src/verify/roots.rs#L127-L148) ORs every successor row in full [for every block](../../crates/kagari-bytecode/src/verify/roots.rs#L200-L220), even when all lanes are zero.

**Counterexample to a width-only gate.** Adapt the [Switch fixture](../../crates/kagari-bytecode/src/verify/tests.rs#L663-L721) to one initialized i32 selector, 32,768 unused reference locals, 32 consecutive single-word switches selecting one table and a final return. Use 32,768 distinct i32 keys. Set every case offset and the default to +1. Use the ordinary VM path with no Await, projected map or back edge.
On a 64-bit target the arrays charge 32 × 32,769 × 8 = 8,388,864 bytes. The 1,048,576 case visits fit the [body work formula](../../crates/kagari-bytecode/src/verify.rs#L854-L885). Only 33 blocks are needed.
Yet the recorder alone performs 32 × 32,769 × 512 = **536,887,296 lane iterations** for 32 distinct edges. A distinct-successor walk would perform 16,384. These are source-level loop counts conditional on reaching preparation, independent of emitted machine instructions.

Keep the original table as owner of arm order. Derive first-occurrence distinct offsets once per table, resolve against verified starts per use, and feed the same distinct relation to predecessor construction and reverse recording. Preserve every arm for dispatch and edge-sensitive consumers. Bound remaining genuinely distinct edges and visits. Test a second version with different destinations to expose accidental folding.
[LLVM 19.1.7](https://github.com/llvm/llvm-project/blob/llvmorg-19.1.7/llvm/lib/IR/Verifier.cpp#L2829-L2861) validates PHI predecessor multiplicity and consistency of repeated entries. Kagari's root union is idempotent across identical destinations. Its ordered dispatch still needs distinct arm identities.

The same 16 MiB counter covers [mixed windows](../../crates/kagari-bytecode/src/verify/structure.rs#L331-L381). [Sealing](../../crates/kagari-bytecode/src/verify/operands.rs#L139-L200) builds a second representation while the first is live. Share relative layout from the signature or fields, retain bases, ancestor and verified root exemplars per use as needed. Keep the separate [Native expansion guard](../../crates/kagari-bytecode/src/verify/operands.rs#L78-L95) at SSA materialization.

## I2 · High, steps 2–3 — The overlapping checks cover different lifetimes

For B reachable blocks, R reference and S scalar locals, [forward snapshots](../../crates/kagari-bytecode/src/verify/flow.rs#L160-L202) plus [working state](../../crates/kagari-bytecode/src/verify/flow.rs#L300-L320) charge at least 8 × (B+1) × ceil((R+S)/64) bytes. [CFG conversion](../../crates/kagari-bytecode/src/verify/flow.rs#L397-L410) releases snapshots before backward rows exist.
[Backward rows](../../crates/kagari-bytecode/src/verify/liveness.rs#L51-L81) need 8 × (B+1) × ceil(R/64) bytes when any Await exists. Today a forward pass implies the backward 32 MiB test fits. Adding those ceilings as simultaneous memory overstates the peak. Removing either check alone saves zero rows.
Conversely [program masks](../../crates/kagari-bytecode/src/verify/liveness.rs#L19-L34) allocate during the structural pass even for unreachable awaits. They overlap both analyses and survive assembly. The 64 MiB debit includes site records and program rows. A separate optional budget covers debug rows. Neither row test includes predecessor vectors.
Keep backward grouping ahead of forward relaxation. Include predecessor storage, event indexes, final [recording replay](../../crates/kagari-bytecode/src/verify/liveness.rs#L155-L193) and charged revisits. Bound [downstream lanes](../../crates/kagari-bytecode/src/verify/roots.rs#L44-L77) too. A grouped solver retaining a full event grid simply relocates the product.
Use an independent dense oracle on diamonds, equal and distinct masks, and no-exit loops. At 8,192 blocks and 32,768 references isolate backward tests first because the forward working row already exceeds the remaining capacity. [MIR analysis](../../crates/kagari-mir/src/verify/analysis.rs#L66-L81) reuses a different buffer and records MIR point facts. Its lifetime changes cannot remove Compact admission costs.

## I3 · High, steps 2 and 4 — Scalar-only Watch still allocates reference demand

[Watch construction](../../crates/kagari-bytecode/src/verify/origins.rs#L179-L212) combines both banks. The [sweep](../../crates/kagari-bytecode/src/verify/origins.rs#L226-L286) charges events, counts and active snapshots against 32 MiB. The [optional work allowance](../../crates/kagari-bytecode/src/verify.rs#L877-L895) counts operations separately.
With one valid scalar interval and no watched references, nonempty Watch still triggers [debug solving](../../crates/kagari-bytecode/src/verify/structure.rs#L158-L175). It [allocates and clears full rows](../../crates/kagari-bytecode/src/verify/liveness.rs#L85-L116) before [filtering scalar bits](../../crates/kagari-bytecode/src/verify/liveness.rs#L219-L251).
For 8,192 consecutive Await sites reusing one initialized future operand in a single straight-line resume body with 32,768 reference locals, this means **32 MiB of all-zero debug rows per body** on a successful solve, besides program rows. A late [Watch rejection](../../crates/kagari-bytecode/src/verify/origins.rs#L66-L90) leaves earlier optional masks resident until [assembly](../../crates/kagari-bytecode/src/verify.rs#L490-L502), even through subsequent unrelated bodies.
First retain position, reachability and initialization checks for both banks. If no reference interval exists, skip only reverse debug demand and leave the empty representation accepted by [parking](../../crates/kagari-runtime/src/vm/parking.rs#L215-L250). On first global downgrade release accumulated debug rows including the current partial result, with cancellation checks. Keep program roots and valid origins under [F6](../spec/bytecode/encoding.md#L175-L194).
Then replace snapshots with the planned [per-word changes](../native-execution-architecture-design.md#L10231-L10263). For mixed final words, pre-write destinations, aliases and loop revisits compare against [existing Watch controls](../../crates/kagari-bytecode/src/verify/tests/async_cases.rs#L488-L536) and [old destination tests](../../crates/kagari-bytecode/src/verify/tests/async_cases.rs#L599-L667). Check late failure at the second and last function with identical suffix sizes.

For all three changes compare independent and split artifacts, cold and patched installations, serial failure location, cancellation and live bytes by owner. Instrument distinct and ordered visits separately. Retain [F7](../spec/bytecode/encoding.md#L299-L345), including checked lengths, fallible allocation and limits on repeated work, until each replacement covers the same operation.
