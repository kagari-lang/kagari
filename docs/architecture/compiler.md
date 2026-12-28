# From checked calls to executable code

The compiler chooses **which concrete bodies exist** before the optimizer
changes **how those bodies compute**. Compact verification answers a third
question: can the delivered operations execute safely with their declared
providers? It has to work even if this compiler never ran.

## Demand and freeze

Consider a call to `pick<i32>` in a consumer. Its declaration is in a
supplier; inside `pick`, converting a value to an interface may require a
table and a method adapter. The caller's slot, the declaration, the chosen
application and the code's placement are different facts.

1. [Sema](hir-flow.md#10-how-results-reach-tools-and-the-compiler) supplies
   checked calls, ordered type arguments, binders and conversions over the
   reachable source closure. [Admission](../../crates/kagari-compiler/src/source/admission.rs)
   matches independent provider, access and source evidence. The compiler
   applies enclosing arguments; it does not infer the source call again.
   [`ConcreteFunctionIdentity`](../../crates/kagari-exec/src/exec_types.rs)
   distinguishes authored declarations from typed `GeneratedEntry` roles.
   An initializer is executable code for a real static, not an invented HIR
   declaration. A closure retains its lexical parent even if code is emitted
   elsewhere. Neither an identity nor a slot establishes authority.
2. The [program scheduler](../../crates/kagari-compiler/src/source/program/scheduler.rs)
   retains planners and delivers new concrete demands in discovery order.
   An existing application needs no second body.
   [Discovery](../../crates/kagari-compiler/src/source/program/discovery.rs)
   follows completed bodies, concrete constructions, nested witnesses and
   Native adapters. A copied table in the consumer cannot satisfy a missing
   provider obligation. Body placement and source origin remain independent.
3. For a live update, seed affected applications from the installed inventory.
   Removing the last source call to `pick<i32>` need not remove the demand: an
   old frame may still call it. Stop at unaffected installed targets; include
   newly required ones. The installation preserves [prior obligations](../spec/module-activation.md#retained-demand-coverage-and-bounds)
   by construction. Check changes against the exact base plus additions, not
   a resubmitted history or an estimate of which callers are still alive.
4. [Assembly](../../crates/kagari-compiler/src/source/program/candidate.rs)
   closes dependencies and freezes the candidate. [MIR linking](../../crates/kagari-mir/src/program.rs)
   takes the unoptimized body associations, classifications and initializer
   recipes before optimization. Verify the original inventory before the
   first transform. A pass cannot remove a required body, change its identity
   or lexical owner, lose its last required capture/construction evidence,
   introduce an unscheduled layout or reopen discovery. Check the transformed
   operations against the retained commitments; never derive both sides of a
   reload comparison from the optimized listing.

Two cases distinguish demand discovery from a scan of checked source:

- In [`finish(callback(), late(Payload { value: 7 }))`](../../crates/kagari-compiler/tests/fixtures/specialized-call-reachability.kgr),
  the result of `callback()` is symbolic until `collect<!>` is selected.
  The [concrete call](../../crates/kagari-compiler/src/tests/never.rs) diverges.
  There is no edge to the second operand or the outer call, so neither `late`
  nor `finish` nor the `Payload` layout is demanded by this expression.
- The [recursive specialization limit](../../crates/kagari-compiler/src/source/lower/recursion.rs)
  counts the initial application and new applications of the same active
  declaration **after exact-key deduplication**. Descendant branches share
  the counter across modules; independent roots do not. In the [fork test](../../crates/kagari-compiler/src/tests/lower.rs),
  1,024 applications plus a duplicate fit. The 1,025th distinct application
  fails at the same authored call with one or four workers. This is not a
  limit on the number of bodies in a program.

[Rust 1.90's mono collector](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_monomorphize/src/collector.rs)
likewise follows uses from roots. Kagari's roots additionally reflect live
installations and publication. Rust's static linkage is not a proof that a
private helper will keep its implementation.

## SSA edges and observable effects

[`MirFunction`](../../crates/kagari-mir/src/function.rs) distinguishes an
exact value type from a Cell carrying that type. Physical bank compatibility
alone cannot substitute `i8` for `i32`, a value for its Cell or one applied
interface for another. Function parameters have entry homes. Block parameters
are SSA definitions supplied by the selected **successor ordinal**:

```text
bb0: branch flag, bb1(x, y), bb1(y, x)
bb1(a, b): return a
```

Both destinations are `bb1`. A dictionary keyed by destination would lose
one tuple. The arguments are already evaluated; binding them is simultaneous,
not two sequential assignments. [Slot placement](../../crates/kagari-compiler/src/bytecode/compact_emit/slots.rs)
must break a swap cycle with appropriate typed scratch, preserve live-through
values and handle [self-loops](../../crates/kagari-compiler/src/bytecode/compact_emit/tests.rs).
Only normal completion contributes a value.
An arm ending in a divergent call has no implicit Unit edge to the join.

The [pass driver](../../crates/kagari-mir/src/passes.rs) rotates closed tests
before propagating copies, so sharing a condition snapshot cannot manufacture
an escape. Release promotion precedes forwarding. CFG simplification exposes
constructor arguments before memory simplification, common subexpression
elimination and loop motion. Dead-code marking sees the final edge uses;
compaction keeps instruction, scope and origin records aligned. Optional work
may decline without dropping required checks. An edited body needs fresh
verification, including dominance, edge arity/types, liveness and safepoints.
Cancellation or failure does not publish an intermediate graph.

Useful counterexamples for changing that order:

- **Join and loop.** Read `obj.f`, mutate `alias.f` on just the left arm, then
  read `obj.f` at the join. A readonly view does not exclude the alias.
  [Forwarding](../../crates/kagari-mir/src/passes/memory/tests.rs) needs
  agreement on every path, including backedges. Likewise a later executable
  edge can revoke a provisional [constant](../../crates/kagari-mir/src/passes/constants/tests.rs).
- **Effects and faults.** A checked divide after a Host write cannot move
  ahead of it or onto a zero-trip path. Keep the first trap, its exact source
  when mapped, left-to-right once-only evaluation and every completed mutation.
  [Loop movement](../../crates/kagari-mir/src/passes/licm/tests.rs) must also
  preserve cancellation polls. A failed store commits nothing.
- **Allocation.** Measure two independent function-local, non-escaping
  projections: one from `MakeEnum`, one from `MakeStruct`. For **each**,
  require zero allocations in `Release`, at least one in `None` and the same
  successful result in both. Passing the enum case cannot establish struct
  elision. `Option::unwrap_or` is not an allocation witness. Escaping identity,
  observable captures, aliasing through a join, a trapping variant check or
  an intervening call can defeat elision.
- **Observation and roots.** Keep watches invisible before assignment and
  after scope exit. Test a live watch across park, forced collection and
  observer attachment after parking, separately from stripped execution.
  A self-tail restart must not retain stale reference locals or expose old
  values before initialization. Test denied depth and cleanup, not just the
  successful elided frame.

## Compact emission and independent verification

[Emission](../../crates/kagari-compiler/src/bytecode/compact_emit.rs) fixes
function slots and wrapper ownership, builds local tables and resolves final
references. Instruction boundaries, branch destinations, argument windows,
physical slot types and final PCs belong to this output, not to the SSA
numbering. A fused operation must preserve every legal entry and the fault
coordinate of the operation that can fail. Relocate or discard affected
optional [diagnostic records](../spec/bytecode.md#executable-origins-and-final-pcs).

The [verifier](../../crates/kagari-bytecode/src/verify.rs) consumes the final
program from either source emission or bounded decode. It derives flow,
initialization, access, call state and roots rather than trusting producer
liveness or a compilation log. Keep an independent writer/rewriter oracle:
exercise wrong-bank and uninitialized operands, interior or truncated targets,
malformed switch ranges, broken Await continuations and incorrect supplier or
access claims. Fuzz corrupted `.kbc` inputs and require safe rejection of
invalid streams without panics or undefined behavior. Assert the intended
rejection, not an earlier framing failure. Check verifier-derived park roots
independently; optional watches cannot replace them.

For valid synchronous `.kbc` inputs, measure end-to-end load time as the
encoded input grows. Require linear `O(N)` scaling with input size at fixed
workload shape. Include decoding and verification, not just the instruction
loop. Keep compilation and execution outside the measurement. This is an
acceptance requirement, not a measured result or an input quota. Use the
[wire contract](../spec/bytecode.md) for encodings and limits. A cache hit cannot grant Host
access, a live generation or reload permission.

[Native projection](../../crates/kagari-bytecode/src/native/jit.rs) borrows
verified Compact, not compiler MIR. A [native graph](../../crates/kagari-codegen/src/compact/graph.rs)
can use installed facts only in their valid context. Offline consumers must
not bake in a JIT installation. Preserve the original call PC and continuation
for misses, including observation and resource failure. Follow the
[backend contract](../spec/codegen-backend.md) for eligibility and ownership.

For a failing comparison, use `KAGARI_DEV_MIR` with the exact function name
in a debug-assertions build to inspect [pass decisions](../../crates/kagari-mir/src/passes/diagnostics.rs).
Compare with `kg inspect` on the emitted product; neither the trace nor the
source names are required loader inputs.

Compare `None` and `Release` on the same input, then repeat through independent
bytecode. Check result bits, traps, origins, completed Host writes, captured
state, cancellation, suspension and current inner calls after reload. Sample
real native entry separately from eligibility. Compare serial and parallel
[ordered output](../incremental-compilation-model.md#parallel-execution).
Measure instruction counts outside unobserved timings. Passing these controls
does not authorize [additional call rewrites](../compiler-mir-modernization-plan.md#deferred-call-rewrites).
