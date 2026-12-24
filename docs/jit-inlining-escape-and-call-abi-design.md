# JIT inlining, escape analysis and call ABI

Evidence for the [execution cost model](native-execution-architecture-design.md#jit-execution-cost-model).
The [workload plan](native-runtime-workloads-plan.md#jit-performance-priorities)
owns decisions and the [measurement protocol](native-runtime-workloads-plan.md#jit-measurement-protocol).
JI3 separates two costs shared with JI1 and JB1. JI4 records the boundary
of current recovery support.

## JI1. Keep closure dispatch independent of expansion budget

### Confirmed failure

[Closure planning](../crates/kagari-bytecode/src/native/jit/dispatch.rs#L337)
shares eight direct arms across a caller. In
[DeltaBlue](../benchmarks/suites/awfy/macro/deltablue.kgr),
`Constraint::variables` invokes the same `action` argument at five sites.
PCs 3, 13, 29 and 32 each consume two arms. PC 35, `action(offset)`, gets
none. The indirect route supports leaf exports. These two candidates
[require frames](../crates/kagari-codegen/src/compact/physical/call.rs#L87).
The fifth site therefore falls back to Runtime on every warm invocation
of that action.

| Source control | Warm `CallClosure` helpers | Heap allocations | Paired time change |
| --- | ---: | ---: | ---: |
| Original | 12,000 | 780,388 | Baseline |
| Move last action into a forwarding function | 0 | 780,388 | −14.5% |
| Move first action instead | 0 | 780,388 | −14.3% |

These controls isolate dependence on unrelated site placement. They do
not establish a speedup for a proposed dispatch implementation.

### Proposed change

Share only static candidate information for compatible sites. Charge
the actual emitted arms to the existing growth budget. Preserve the
physical route even when no arm fits. Do not raise the caller limit.

Follow the [dynamic closure contract](spec/jit.md#runtime-abi-and-safepoints).
Resolve the rooted receiver on **every call**. Two instances with the same
tag can capture different values. Never cache an earlier match, row pointer
or capture address across calls. Recheck directory bounds, presence, the
same projection's signature and explicit bank lengths, and the actual
target's stack admission. A retained caller cannot use the active closure
directory.

- A terminal call can borrow that receiver's captures across adoption
  when the same definition and all consumed dependencies are proven.
  Preserve this direct path for old closures.
- A call that can publish also needs the actor binding's current image.
  Investigate using the existing framed handoff for an indirect target.
  Copy and root its capture prefix. Preserve staged user arguments and
  require full frame and bank capacity. If overlap cannot be handled
  safely or selection differs, fall back before effects under the
  receiver's saved selection. Ordinary inner calls stay current.

Check both paths with two same-tag instances and a saved closure across
adoption. Preserve call polls, fault origin and cleanup. Keep the leaf
ABI restricted to eligible targets.

### Capture safety

[MakeClosure](../crates/kagari-bytecode/src/native/jit/managed.rs#L142)
deliberately requests a retention check for captured roots.
[Ordinary storage opacity](../crates/kagari-exec/src/abi/representation.rs#L89)
allows a struct or array to hide a Host capability. A closure capturing a
struct that contains an array of Host handles must still pass the
[transitive check](../crates/kagari-runtime/src/vm/host.rs#L289).
Keep the existing no-Host fast path and checked fallback. Removing a
constructor must preserve any observable retention failure, even when the
closure itself never escapes. Reuse a sufficient existing proof or decline
the transformation. Do not introduce a second type analysis for this case.

**Acceptance.** On the same warmed DeltaBlue input, eliminate the 12,000
budget-induced helpers with stable results when sites move or unrelated
sites are added. Count indirect transfers, other helpers, emitted bytes and
compile time. Check leaf and framed targets, unknown receivers, exhausted
capacity, reentry, cancellation, GC and retained closures across reload.
Exercise [nested Host retention](../crates/kagari-runtime/src/vm/tests/host.rs#L736)
under a real borrow. Keep legitimate misses visible.

## JI2. Follow temporary objects through the final graph

### CD counterexample

In [CD's recursive voxel traversal](../benchmarks/suites/awfy/macro/cd.kgr#L526),
four diagonal neighbours use two coordinate operations each. For example,
`voxel.minus(HORIZONTAL).minus(VERTICAL)` produces one intermediate and
one argument to `recurse`. Four other neighbours use one operation each.
The twelve results therefore have two different uses.

- Four pure-scalar intermediates are live across a `StaticRoot` read.
  [Escape analysis](../crates/kagari-codegen/src/compact/graph/escape.rs#L186)
  records live aliases at Runtime operations, even for zero reference fields.
- Eight results are actual arguments to recursive calls. The consumer
  can observe their identity. A safe transformation must either prove the
  consumer no longer needs an object or materialize it before observation.

A temporary compiler skipped only the live-across-Runtime test for
`counts.0 == 0`. Ordinary consuming uses were still checked. Trace
`Expander::expand`, the [rejection and retry loop](../crates/kagari-codegen/src/compact/graph/inline.rs#L386)
and the final projected graph. Both workers ran the same full KBC and
passed the result oracle with full-native entry.

| CD measurement | Current | Relaxed live-root test |
| --- | ---: | ---: |
| Coordinate calls expanded on first attempt | 12 | 12 |
| Rejected on first attempt | 12 | 8 |
| Coordinate expansions retained at completion | 0 | 0 |
| Warm direct calls | 6,497,067 | 6,497,067 |
| Warm heap allocations | 3,282,842 | 3,282,842 |

On retry, the outer factories return to physical calls. The four remaining
intermediates at PCs 73, 89, 105 and 121 now feed those calls and also lose
their expansions. The final expansion at PC 2 is `is_in_voxel`. The
experiment did not test repeated scalar replacement. It gives no evidence
that a fixed number of extra passes would remove the consuming uses.

### Proposed change and acceptance

For ordinary values use [the shared result model](value-layout-design.md#one-value-across-native-and-script).
A private tag and payload may be consumed directly. A CD vector is an
ordinary shared object. Passing its fields through a real call requires
a separate identity proof even if they fit a scalar group.

Use the existing [W5 analysis](native-runtime-workloads-plan.md#w5-materialize-escaping-keys-once),
[prefix expansion](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
and [allocation sinking](../crates/kagari-codegen/src/compact/graph/escape/sink.rs).
As in the Graal 24.1.2 comparison in W5, track where an identity first
becomes observable. Kagari must retain a physical recovery path. Identify
why the existing proof fails for the residual consumer before changing
budgets, adding another pass or specializing a recursive signature.
Revisit affected producers only if new facts can change the outcome.

Keep identity comparison, mutation, aliasing, Host retention, exception order,
collection roots and reload dependencies intact. Never move an observable
allocation across a fault or effect without a proof. Test a rejected voxel
and a successful insertion that must preserve the same object. Check
`Motion::find_intersection` separately. Count surviving calls, allocations
and bytes after the final retry, plus analysis time and generated size.

A source control passed coordinates separately and materialized a vector
after the voxel test. It removed 1,293,431 allocations and reduced time
by 15.8%. That control changes the consumer interface. It measures an
opportunity beyond the isolated live-root change.

## JI3. Separate array construction from recursive call costs

[Storage](../benchmarks/suites/awfy/micro/storage.kgr) made 4,096,000
`repeat_ref` calls per full invocation. Execution sampling attributed 30.8%
to that helper and 26.0% to all generated `build_tree_depth` code. The latter
includes random numbers, arithmetic, array operations, branches and calls.
The ABI fraction is unknown. Replacing repeats with a switch over explicit
lists was 11.4% slower. Constant repeats behind a switch were 27.3% slower.

Replay the [same random sequence](../benchmarks/suites/awfy/som/random.kgr)
for 1,000 trees with 1,365 interior arrays of length four and 4,096 leaves
each. Reference storage is 223.040 MB plus 43.688 MB in headers. Rounding
each allocation to the [heap classes](../crates/kagari-runtime/src/heap/page.rs#L23)
adds 79.688 MB. With one Random per tree and one Storage object this equals
the measured 346,432,016 bytes. Padding counts toward pressure. Its byte
count says nothing about actual stores or elapsed time.

| Investigation | Evidence needed before changing code |
| --- | --- |
| [Dynamic repeat](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L76) | Inspect generated code and separate boundary cost, layout, class lookup, charge, fill and misses. Reuse verified element storage facts only when they cover the exact operation. |
| [Page reservation](../crates/kagari-runtime/src/heap.rs#L389) | Demonstrate an equivalent checked charge and active-image admission on every path. The current ceiling can be zero or near the integer maximum. |
| [Framed calls](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs#L887) | Isolate parameter stores and loads, child root clearing, pending depth and publication one at a time. Compare a recursive control without array allocation and a repeat control without recursion. |
| [Return publication](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs#L265) | Identify the actual result consumer on private, published and C-entry returns. The C entry reads the rooted destination selected by the verified return PC. |

Match recursion depth, live references, root window widths, argument
and return shapes, and the actual call route when removing allocation.
Report any unmatched work. Time the combined workload separately.
The two controls cannot be added or subtracted from Storage.

Keep the [leaf safety rules](jit-boundary-and-publication-tables-design.md#safety-boundaries).
The `reserve` callback is installed only for active execution. Its presence
can guard admission even when an inline hit never calls it. Do not move the
check to a miss block unless another proof dominates the hit. Preserve
checked addition, heap limits, failure selection and complete initialization.
An early return can still reach a collecting repeat miss. Initialize all
physical root locals before entry. Check the [original 64-bit length](../crates/kagari-runtime/src/heap/arrays.rs#L100)
before narrowing. A count of `2^32 + 1` must never produce a one-element
array. Preserve partially staged arguments even when the miss collects.

**Acceptance.** Measure the changes independently with generated code and
unobserved Release timings. Check zero, small, class-boundary and large
lengths, heap pressure, forced GC, deep recursion, stack exhaustion, traps,
cancellation and reload. Keep size-class policy in the heap. Defer new
classes and lookup tables until a measured bottleneck justifies them.

## JI4. Determine which nested calls need recoverable state

Full expansion succeeded at 1 of 9 Havlak `for_each` source sites and
1 of 4 DeltaBlue sites. Some remaining sites still have partial expansions.
The [expander](../crates/kagari-codegen/src/compact/graph/inline.rs#L165)
also checks budget, depth, recursion, staged arguments and arithmetic mode.
Classify each rejection before attributing it to frame recovery.

The [recovery check](../crates/kagari-codegen/src/compact/graph/flow.rs#L298)
cannot publish an inlined local root across a collecting transfer or
generally recover a relocated Runtime instruction without its own frame.
The [NI03 guarded-call design](native-execution-architecture-design.md#ni03-guarded-calls)
keeps the original callee for the residual path. Use that design whenever
it can exclude the transfer from the expanded region.

Manually expanding seven traversals cut Havlak time by 23.0%. The 30.9%
reduction also skipped empty representative paths. DeltaBlue's 29.0%
reduction combined three traversals and variable registration. Expanding `Plan.execute` alone increased time by 2.6%.
These source edits also change allocation and dispatch.

### Design required before general non-leaf expansion

Leave residual calls on physical frames under NI03. Consider an extension
only for a measured case that remains costly with JI1's checked physical
call and W5's legal prefix. Require a separate decision before changing
the recovery contract.

1. Identify every live reference, scalar, argument window and result at
   each surviving call. Specify the physical location or legal reconstruction
   of each value after register allocation. A static PC chain cannot recover
   a register that has already been overwritten.
2. Prove frame depth and bank capacity before entry. Specify traced slots,
   initialization, reuse and retirement. Account for pending physical callers
   during [publication](../crates/kagari-runtime/src/vm/jit/direct.rs#L35)
   and synchronous Host reentry.
3. Preserve call and loop polls, innermost fault coordinates, completed
   mutations, cleanup and once-only argument evaluation. A recovery path
   must never replay a completed effect.
4. Record all selected dependencies under the existing [invalidation rules](spec/jit.md#optimization-dependencies-across-patches).
   Keep saved closures on their selected bodies and ordinary inner calls
   current. Preserve the general entry and reloadable AOT restrictions.

**Acceptance.** Compare against partial expansion on identical inputs.
Inspect committed expansions and remaining helper causes. Require observable
equivalence under collection, faults, cancellation, reentry and replacement.
Measure steady execution, code size, compilation, root storage and cold
publication. A virtual frame table, extra shadow slots and zero fast-path
cost are unproven proposals. Keep the simpler route if it meets the need.
