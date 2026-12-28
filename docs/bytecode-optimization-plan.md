# Bytecode optimization: outstanding timing gates

**BO04 and BO08 are independently unaccepted.** Both comparisons completed;
neither has an authorized retry or further tuning phase. A disposition needs
an explicit scope decision and attribution of the remaining lifecycle costs,
not another favorable sample. [IP12](interpreter-performance-plan.md#ip12--integrated-evaluation-and-handoff) has its
own baseline and unresolved gate. No later scalar execution result supersedes
any of the three. The [compiler plan](compiler-mir-modernization-plan.md)
tracks scaling separately.

## BO04: lifecycle misses

The [BO01 comparison](performance/interpreter.md#independent-bytecode-gates)
used seven alternating process pairs, three warmups and eleven timed samples.
The bounded repair moved completion into the already admitted result-publication
borrow. It did not mark failed calls complete or retain a borrow across a
callback. The final CPU 2 comparison passed 7/7 original and 12/12 forms rows.
Arithmetic and branches met 0.90 and 0.95; the **1.05** lifecycle limit still
failed on 4 of 24 rows (paired median candidate/baseline, lower is better):

| Operation | Ratio |
| --- | ---: |
| `admit/roots_1_tail_complete` | 1.076923 |
| `collect/roots_256_forward_cancel` | 1.068182 |
| `collect/roots_256_random_cancel` | 1.067797 |
| `retire/roots_1_tail_cancel` | 1.100000 |

Single-root gaps of about 0.1 µs are not proof of noise. Passing checksums,
setup (≤1.10), executable size (≤1.02), selected retained representation plus
bank storage (≤1.10) and zero net diagnostic bytes at teardown do not override
these failures. Those storage samples are not whole-process peak measurements.

## BO08: collection misses

[General placement](performance/interpreter.md#independent-bytecode-gates)
compared `f6aa9cbc` to `03246d94` under the normal scheduler. Same pairing,
new baseline: all 19 execution rows passed, including `forms_direct` at
0.873062 against 0.90. Admission and retirement passed. Collection left two
of 24 controls above **1.05**:

| `collect/roots_256_…` | Unrestricted | CPU 2 diagnostic |
| --- | ---: | ---: |
| `forward_complete` | 1.101449 | 0.944444 |
| `random_cancel` | 1.078947 | 0.985915 |
| `forward_cancel` | passed | 1.271429 |
| `random_complete` | passed | 1.273973 |

Pinning changed **which** rows failed, not the count. It did not establish
cause or replace the unrestricted result. The direct loop's 11 static and
30,005 dynamic instructions, five logical and four physical scalar slots
were a placement witness, not a collection result. Separate helper calls,
interface admission, Native transfers and allocations before attributing
elapsed time to instruction dispatch.

## Measurement contract and acceptance

Preserve each frozen image, workload identity, affinity policy, estimator,
pair order, thresholds and outliers when evaluating the historical comparison.
If the implementation or workload no longer matches, report a **new** comparison
without relabeling the old one. Use the [benchmark guide](../benchmarks/README.md);
separate build and setup, ordinary timing, instruction counts, allocation and
sampling runs. Compare admission, collection and retirement independently on
completion and cancellation, including root order and count. Check the actual
result, released roots/depth, failed admission, reuse and terminal cleanup.
A correction must preserve public entry checks, independent source-free
verification, exact fault PCs, observation, reentry and cooperative cancellation.

## BO19 controls

The [scalar dispatch comparison](performance/interpreter.md#independent-bytecode-gates)
used `817147a7` → `19aa9570`, not BO01 or BO08. Two rejected images matter:
a common tail missed arithmetic at 0.95635; equal bank lengths alone missed
arithmetic at 0.97106 and arrays at 1.05377. Smaller code had outlined a
known-domain checked comparison. Exposing the shared length **and** keeping
typed comparisons inline passed all 19 execution gates: arithmetic 0.92315
against 0.95, other medians 0.97962–1.01916 against 1.05. The witness still
executed 200,007 instructions with four slots. Inspect generated code rather
than inferring a gain from an annotation or static instruction count.

Temporary polling controls on the Windows 11 i9-12900K host (Rust 1.99.1 MSVC,
workspace Release, default jobs, warm build cache, source/native and vendored
Lua, seven alternating pairs, warmed arithmetic at `n=50,000`, setup excluded)
measured 0.95386, 0.90578 and 0.83598 for cancellation masked, abandonment
masked and both masked. A/A medians were 0.99531 and 1.01110; even unchanged
Lua moved to 0.91325 and 0.91462 in the cancellation and combined comparisons.
These are rebuilt-image effects, not additive atomic-load costs. Masking can
delay cancellation or cleanup indefinitely. Neither experiment is a production
policy, a speed target or permission to weaken polling.
