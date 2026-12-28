# JIT controls and open review questions

## Acceptance and working order

The JV series ended at `911b55711`. Use the [Native plan](../plans/native-execution.md#migration-and-acceptance)
for delivery and the [scorecard](../plans/native-execution.md#scorecard)
for thresholds. The [reproduction data](../performance/native-controls.md) isolate
mechanisms on older builds. They do not establish present coverage or speed.

## Shared JIT and AOT design

[Current execution](../architecture/native.md) separates the verified operation,
installation selection and target lowering. Preserve the ordinary call until
planning. Compare expansion, surviving private calls and Runtime on the same
stripped control. First check a scalar overflow at the callee, admission denial
at the caller and a changed target inside an old closure. Then add a collecting
handoff. Observe native execution separately from timing: observed entry can
itself suppress private dispatch. Keep eligibility, actual staged extents and
what a collector may read separate.

### JV02 Rooted transfers and compact tails

Only reuse a frame under certified tail conditions. Preserve the call poll,
argument permutation, cleanup, correct fault chain and actual Return site.
A pending reference must be rooted before its old home dies. No such proof
allows arbitrary tail elimination, retention of a Rust borrow or a missing
physical stack bound.

### Outgoing capacity and site admission

[Storage windows](../../benchmarks/tools/storage_windows.py) vary an untaken
call in a recursive tree. Reference 17/16 went from 8.395× to 1.016× in
the old review. This was a repair to isolation, not faster array creation.
Retain the rare arm, high live operands, two call placements and a separate
capacity-denied case. No width alone authorizes the next call.

### Scalar staging and expanded inputs

**Storage is repaired locally.** At `f7ddc26a2` six locals plus 27 cold
arguments crossed 32 words and an unrelated recursive site lost its route
(4.634×). Lending Scratch to the youngest child flattened that pair but
changed interpreter initialization; Towers regressed 1.052×. Reject that
trial. NA01 kept verified scalar bases and counts and staged evaluated values
in SSA until a consumer needed words. Mixed calls preserve a partially
prepared window through GC. NA02 measured 30.51/30.24 ms. Keep interpreter
storage unchanged when repeating this control.

**Separate expansion pressure.** At `04121faaa` moving from 32 to 33 scalar
definitions in a different kernel recreated every formal as a mutable variable.
The extra formal prevented expansion, leaving 50,003 *private* calls, not a
Storage bridge. Bind dominating SSA inputs once, keep recovery homes and
charge local definitions and captures. The [measured split](../performance/native-controls.md#width-and-call-placement)
shows both expansions and calls with expansion off. Neither result settles
local-definition pressure, other placements, ABIs or integrated acceptance.

### Host history and typed storage checks

Schema registration does not issue a handle. Compare unused, issued, active,
revoked and past-use states, including the same actor before and after use.
A typed scalar field need not hide a proxy; opaque arrays or captures can.
Keep transitive storage checks, scoped access, callback and retention failures.
Check an independent game tick against Rust with both scalar updates and a
real reference edge. A pure-loop change at `bd3476406` from 7.19 to 547.25 µs
on registration alone was a historical eligibility defect, not an intrinsic
Host-call cost.

### Publication, admission and retained code

The [Windows reload control](../performance/native-controls.md#windows-reload-baseline)
identified 5,002 vs one entry despite a compiled handler. Repeat with the
same final addition, actor state and Scratch strategy. Assert changed additions
separately. Check invalidation, weak queued owners, first call and actual
retirement independently of steady-state [reload ratios](../plans/native-execution.md#hot-reload-acceptance).

## Compiler and JIT audit

Carry these two questions into [review](../review.md), not a new native phase:

* **MIR owner: untyped targets.** [Source lowering](../../crates/kagari-compiler/src/source/lower/expr/calls.rs)
  turns a checked value call into `CallTarget::Closure`. [Verification](../../crates/kagari-mir/src/verify/operation.rs)
  rejects the untyped `Value` and runtime `DynamicCall` as executable input;
  [emission](../../crates/kagari-compiler/src/bytecode/compact_emit/function.rs)
  also rejects `Value`. Audit all construction, rewrite, operand, fixture and
  canonical identity users before removing the untyped arm. `DynamicCall`
  still normalizes real edges in [canonicalization](../../crates/kagari-mir/src/program/updates/canonical.rs).
  Do not remove that identity, source value calls or once-only place evaluation.
* **Update evidence owners:** compare one record's field traversal across
  MIR updates, compiler provenance, [Exec references](../../crates/kagari-exec/src/updates/references.rs)
  and independent [bytecode evidence](../../crates/kagari-bytecode/src/evidence.rs).
  Share traversal only if remapping and budgets remain independently testable.
  Surviving instructions cannot recover a removed closure's outgoing obligations
  or distinguish changed initializer tokens on identical code. Preserve both
  [counterexamples](../../crates/kagari-exec/src/updates/tests.rs), independent
  verification, source-free edits and rejection before publication.

## Reference mechanisms and adaptation

[Go 1.23](https://github.com/golang/go/blob/go1.23.0/src/runtime/stkframe.go#L148-L218)
uses continuation PCs on a walkable stack. Kagari uses the embedding thread
and explicit publication. [HotSpot 17.0.7](https://github.com/openjdk/jdk17u/blob/jdk-17.0.7%2B7/src/hotspot/share/opto/output.cpp#L963-L1090)
separates recovery scopes from root locations. A known return PC cannot
locate suspended Kagari callers or recreate overwritten registers. See the
[non-leaf gate](../plans/native-execution.md#design-required-before-general-non-leaf-expansion).

## Reading the historical controls

### JV00 Cranelift settings

On the [M1 Max control](../performance/native-controls.md#jv00-and-jv07),
`speed` shortened a direct loop but lengthened the dependent arithmetic.
Inspect final code and preparation; do not select a global level from IR size.

### JV07 final evidence

The frozen full KBC and regenerated micro inputs differed in scope.
[Worker and sample details](../performance/native-controls.md#jv00-and-jv07)
keep that distinction and the interpreter regression.

### Independent full-scale pairing

The old adjacent AZZA/ZAAZ pairs used only one warmup and two samples.
Do not treat the mixed DeltaBlue reference as a pure native comparison.

### Matched controls and abstraction costs

At 5,000 iterations a helper could look competitive while folded. Compare
[hand CLIF](../performance/native-controls.md#na00-baseline-and-attribution)
with equivalent work and actual calls on both sides. Keep the general
managed case separate from a scalarized control.

### Same-machine Java controls

Use [MatchedRunner](../../benchmarks/tools/MatchedRunner.java) for equal inputs,
sizes and oracles. Default JVM and `-Xint` are different references. Keep
class loading and compilation logs outside the timed worker.

### Longer Java warmup

JV07's separate three-JVM 30+11 run changed Java CD from 59.724 to 25.277 ms
versus 2+3. Storage ranged from 22.888 to 36.858 ms. This changed the
comparison, not the Kagari binary. Check order and convergence separately.

### JV82 Defer Java reporting until after measurement

Allocate durations before warmup and format only after the last invocation.
[JV82](../performance/native-controls.md#java-reporting) traced output-induced
class loading and recompilation. Longer warmup alone did not stabilize Storage.

### Go controls at the nine official micro sizes

The [nine-case comparison](../performance/native-controls.md#nine-case-go-control)
is a local port control, not an upstream score. Keep the one-pointer Storage
variant outside the mean. Use [all fourteen cases](../../benchmarks/suites/awfy/go/README.md#comparison-protocol)
for new comparisons.
