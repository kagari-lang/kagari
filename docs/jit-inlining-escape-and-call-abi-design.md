# JIT inlining, escape analysis and call ABI

Evidence for the [execution cost model](native-execution-architecture-design.md#jit-execution-cost-model).
The [workload plan](native-runtime-workloads-plan.md#jit-performance-priorities)
owns decisions and the [measurement protocol](native-runtime-workloads-plan.md#jit-measurement-protocol).
JI3 separates two costs shared with JI1 and JB1. JI4 records the boundary
of current recovery support.

## JI1. Keep closure dispatch independent of expansion budget

### Reproduction before JI1

[Closure planning](../crates/kagari-bytecode/src/native/jit/dispatch.rs#L337)
shared eight direct arms across a caller. In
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

### Decision on the W6 collector

[Projection](../crates/kagari-bytecode/src/native/jit/dispatch.rs) charges
up to eight static predictions per caller. Under pressure it remembers
the chosen targets for a receiver SSA ID. Repeated calls have the same
input definition, signature and candidate set. Their PC, physical placement
and result may differ. Construct each site's arms from that site's verified
call. Charge each occurrence to both the
[graph](../crates/kagari-codegen/src/compact/graph.rs#L241) and
[tier](../crates/kagari-runtime/src/compact/jit/tier.rs#L134) work budgets.
Remove the unused input-origin flag. No cache survives projection.

As in [OpenJDK 21+35 C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/callGenerator.cpp#L747-L780),
keep a checked receiver and a complete miss. Kagari derives candidates
statically and can reuse its existing framed call at each hit.
The [paired results](native-runtime-workloads-plan.md#post-gc-comparisons)
remove the observed cliff without an indirect framed ABI. A separate,
unrelated receiver can still exhaust the prediction budget. Indirect
leaf selection and ordinary Runtime fallback remain necessary.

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
  Use the existing framed handoff on a match.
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

### Sharing a recursive decision on W6

The new trace reproduces both rejection rounds above. The eight terminal
factories need a conditional consumer. Its total decision alone costs 198
growth units across 39 blocks. After the twelve factories and one fragment
only 123 of 256 remain. Expanding the decision eight times is not viable.
Relaxing the live-root condition still changes no final use. Keep the
checks, including the four diagonal `StaticRoot` barriers. In
`Motion::find_intersection` the first pass drops from seven frame failures
to four under that relaxation. Two physical consumers at words 39 and
158 and subsequent retries still leave the same seven outer expansions.
Do not add a fixed-point pass.

Use [W5](native-runtime-workloads-plan.md#w5-materialize-escaping-keys-once)
to delay a factory to its first escape. Keep a selected, read-only machine
leaf when a second copy would exhaust expansion. The
[graph](../crates/kagari-codegen/src/compact/graph/inline/prefix.rs)
charges the complete speculative decision against the ordinary per-body
limit even when the leaf is shared. Keep a shared call only for a
recursive edge with an actual sunk input after retry. Record whether
any original block has a single self-call while building the existing
call graph. If so, decline sharing throughout that body. In a chain,
almost every level may repeat the decision. When every recursive
block has siblings, each completed expansion creates multiple children
and a finite tree must have multiple leaves. Other exits can still
reach a leaf after accepting the input. This is a profitability rule,
never a safety proof. Caller pressure and the size of cold arms both
failed to predict this cost in [independent controls](native-runtime-workloads-plan.md#ji2-and-w5-guarded-factories).

The [alias analysis](../crates/kagari-codegen/src/compact/graph/escape.rs)
admits a single root-free, unmodified struct or tuple from a verified
factory at one argument position. Captures, mapped storage, Host checks
and repeated aliases retain ordinary storage. Verify the
[relocated operands](../crates/kagari-codegen/src/compact/graph/check/origins.rs)
and callee independently of the selection heuristic. The decision can
observe fields only, so the [existing outgoing slot](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs)
can hold them until return. The prefix cannot publish the address or
require a heap header. No object, GC map, root bank or recovery mode is
added. The machine edge retains stack and patch dependencies. See the
[contract](spec/jit.md#non-collecting-reservation) and
[regressions](../crates/kagari/tests/compact_jit/materialization.rs).

Graal 24.1.2 [places materializations before fixed uses](https://github.com/oracle/graal/blob/graal-24.1.2/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L259-L298).
[.NET 9](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/jit/objectalloc.cpp#L137-L197)
connects local aliases before stack allocation. [Go 1.24](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/escape/escape.go#L20-L42)
rules out pointers surviving their storage. Kagari already has exact SSA
arguments and a residual call. Use the outgoing slot as a temporary
field view only. Cranelift 0.139.1 sizes the explicit stack slot before
code emission. [OpenJDK 21u](https://github.com/openjdk/jdk21u/blob/master/src/hotspot/share/opto/bytecodeInfo.cpp#L409-L447)
checks caller growth and recursive depth. Without its execution profiles,
Kagari cannot assume cheap failure or predict acceptance. Keep the
[negative controls](native-runtime-workloads-plan.md#ji2-and-w5-guarded-factories)
beside the measured gains.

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

### Decision on W6

On arm64 the same 5,462,001 objects still cost 346,432,016 bytes.
19,205 of 4,096,000 repeat attempts require the collecting instruction.
Use two separate checked controls, generated outside the suite. Compile
both at full scale with the same Random helper and `run(1000)`.

- Each non-recursive batch resets Random, builds 4,096 repeated arrays
  and reads each length. Check the sum 22,420 and final seed 37,891.
  There are 4,097,000 allocations including Random, 280,912,000 bytes
  and 1,001 direct entries.
- For calls, preallocate one leaf per length and a four-element array
  per internal depth. Index them in place of the two allocations.
  Keep recursive stores, the final seed and 5,461 visits per tree.
  Two untaken exits at zero and negative depth respectively return
  a three-element array and call a four-reference helper. This matches
  the seven local roots and four outgoing roots of the original body.
  Both have two reference inputs, one scalar input, one outgoing scalar,
  a reference return and 5,463,001 direct entries. The extra tests and
  indexed reads, shared identities, retention and publication differ.
  This control has 1,019 allocations, 17,200 bytes and nine published
  frames vs 83,641. Neither control is a subtractable cost.

[OpenJDK 21 C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/graphKit.cpp#L3471-L3505)
checks the original length before using a known layout. Keep the
full-width u64 to u32 conversion, live operand, active callback,
Host admission and exact class charge. The heap already publishes
a limit for [bitmap stores](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L143).
A Rust reborrow needs a renewed pointer, but cannot increase this
limit. Consume the same bound, including zero, with checked addition.
Only the existing rooted transfer can move pages, change pacing or
issue new credit. A failed dirty append revokes it even below pending
frames. Keep the independent heap calculation as a debug cross-check.

[Go 1.23](https://github.com/golang/go/blob/go1.23.0/src/runtime/msize.go#L12-L26)
uses inverse tables to serve many classes. The [comparison](native-runtime-workloads-plan.md#post-gc-comparisons)
rejected that extra dependency for Kagari. No new allocation policy.

The recursive arm stores two root arguments, clears the other five
locals, records one PC and passes the next pending depth. Preserve
all initialization. A failed repeat can collect before an early
return. A private pending return takes the register directly. Once
published, the caller and the C adapter use the verified terminal PC
and the associated physical root. Removing the store unconditionally
would expose an old destination on those paths.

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

### Traversals on the W6 collector

Count [vector traversals](../benchmarks/suites/awfy/som/vector.kgr)
in the linked full KBC, including those inside Set. In a temporary
diagnostic build, follow each outer call through nested selection,
expansion, rollback and the last committed graph. The following are
wire function / Compact word pairs, local to those inputs.

| First reason full expansion stops | Havlak | DeltaBlue |
| --- | --- | --- |
| Fully expanded | 29/32 | 42/6 |
| Depth five | 27/7 | |
| Required growth exceeds available | 33/66 (328 vs 232), 34/13 (232 vs 226), 36/29 (281 vs 237), 37/41 (240 vs 216) | |
| No exact nested target | 66/4, 103/4 | 28/10 |
| Reachable reference Buffer write at 75/27 | 37/77 | 50/36, 51/7 |

All eleven remaining traversals have a legal empty path. Only three
stopped at a transfer needing a frame. Raising the limits would still
leave the Buffer write and dynamic targets. Keep real frames and the existing NI03
fallback. Apply the [same materialization rule](#ji2-follow-temporary-objects-through-the-final-graph)
to a closure immediately before a partial call. Only move a deferred,
unpublished constructor with no field uses into its own residual arm.
The [activation](architecture/runtime/calls.md) already excludes issued Host
handles where legal. Test this fact at the existing frame admission,
including on constant decisions. The [origin check](../crates/kagari-codegen/src/compact/graph/check/origins.rs)
matches the guard to the actual sunk constructor. A miss still checks
retention before the call poll at the original allocation word. A hit
can skip the allocation and binding entirely on rejection. No extra
root copies are needed for the unused fields.

This uses the same alias and lifetime constraints as Graal and Go
above. Kagari can use a stronger activation fact only because the
first Host handle cannot be issued by synchronous reentry. Public
entries retain the ordinary implementation. See [cost and negative
controls](native-runtime-workloads-plan.md#ji4-closure-construction-at-the-first-use).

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
