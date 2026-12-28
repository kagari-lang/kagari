# Value layout: remaining allocation and transport decisions

## Delivery sequence

[Steps 24–26](../implementation-roadmap.md#value-layout-and-allocation) ask
three different questions. Can an allocation disappear? How much does
surviving storage retain? Which costs belong to the allocator and collector?
Keep the steps in that order. For example, a private map pair may disappear
at 24. A pair saved in an array needs a representation at 25. Only the
remaining live set can establish page demand at 26. Keep VM and JIT
execution controls for 27–28 and integrated acceptance for 30.

VL1/2, Script value structs and six transfer cuts have **local controls**,
not general production acceptance. [Value semantics](../spec/value-semantics.md),
[Compact conformance](../spec/bytecode/conformance.md), [architecture](../architecture.md#value-struct-layout-and-execution),
[roots](../architecture/runtime.md#values-and-roots) and [calls](../architecture/runtime/calls.md)
own shipped behavior. This plan does not introduce an ABI, portable layout,
collector, syntax or release gate. [Measurements](../performance/values.md)
identify the historical failure modes. Do not use a prior boxed path as
the denominator without proving it still executes.

## Target architecture

```text
                    Exact applied declarations
                               │
                  Logical components and domains
                     ╱                       ╲
       Storage for each owner          Transport for each use
                     ╲                       ╱
                Checked value operations and conversions
                       │                     │
               Prepared VM records       NativeSsa
                                         ╱       ╲
                                   Cranelift     LLVM
```

| Question | Authority and lifetime | Remove or avoid |
| --- | --- | --- |
| What value is this? | Exec [Applications](../../crates/kagari-exec/src/layout/logical.rs) in dependency order: exact application, inhabited cases, ordered child edges, scalar domains and demand. Use the verified operand and active case to select a path. | No second type index, flattened program-wide leaf table or source-only proof. |
| Where is it stored? | Installed owner layout, including the [Product recipe](../../crates/kagari-exec/src/layout/storage/product.rs), offsets, stride and the owner's occupancy rule. Surviving storage keeps its installed encoding. | Do not recover nominal identity from offsets, stride, pointer equality or erased single-child recipes. |
| What can move together? | Derive the bounded root-free scalar projection from existing child rows once for an eligible application. Feed [VM layouts](../../crates/kagari-exec/src/layout/frame.rs) and [native carriers](../../crates/kagari-exec/src/layout/transport.rs) separately. At an actual storage use pair the ordered components with the recipe for that exact application. | Replace independent direct-field tests as their consumers migrate. No new persistent IR, heap descriptor per value or recursive per-element discovery. |
| Which positions must exist? | Bind VM offsets, stages and accesses from verified residual VM flow after iteration binding. Bind native groups and call windows in their own coordinates; use final SSA definitions and origins after expansion for physical lowering. | No second executable body, new wire field, common physical register numbering or global carrier policy. |
| Who can commit? | The selected call, storage operation or checked adapter owns admission, original effects, status, conversion and publication. Runtime owns dynamic liveness, roots, Host authority and leases. | Do not replay effects or validate static field graphs in the hot loop. |

For example, a single-child `Wrap<Point>` may share the two offsets of
`Point`, but accessing its inner point still traverses the wrapper's field.
Use the child's existing widths to slice the parent in declaration order;
compose storage offsets only at the codec. A selected small use may walk
bounded paths, not enumerate repeated subtrees to find out whether it fits.
Reject optional projection early on indirect, uninhabited, ambiguous or
excessive demand. Skip a proved empty subtree in constant time. Respect
existing depth, checked arithmetic, allocation, cancellation and frame
limits. Retain the current fallback for mixed roots and unsupported shapes.
Keep the VM layout canonical per application within the environment. Native
eligibility never vetoes a VM span; an unavailable VM conversion does not
forbid private SSA or change persistent storage.

### Selection algorithm

1. Start at the exact application and active case. Check graph growth,
   cycles, depth, counts, alignment, offsets and capacity × stride before
   expansion. Preserve the checked indirect path for unsupported or recursive
   layouts. A malformed input is not an optimization miss.
2. Prefer a valid one-word encoding. Take scalar and reference maxima
   **separately** over alternatives. Mutually exclusive cases can share
   positions; two simultaneous references need two even when aliased.
   No scalar bit pattern can be a root merely because widths match.
3. Preserve the three-word transport starting point including tag and
   roots. It is not an element stride, physical register count or stable
   ABI. Measure the next shape against fallback before widening. Include
   a 32-bit consumer of 64-bit-produced bytecode. A zero-width value still
   has nominal type, bounds and initialization.
4. Establish all consumers before retiring a managed home. Conversions
   belong to the actual handoff, not a second executable IR, recursive
   element walk or program-wide leaf index. Keep independent verification
   after rewriting.

### One-word values and niches

VL1 direct payloads need an exact non-null, non-immediate object proof on
**every** construction and import route. Opaque field eligibility is not
that proof. Test both fresh empty Buffer identity and a shared payload.
A user enum and a standard enum of the same shape need the same proof.
For `Option<Option<bool>>`, distinguish true, false, inner absence, outer
absence and vacancy. Rank only legal states; skip Unicode surrogates, reserve
vacancy once and check the outer tag before rebuilding a child. An ordinal,
a payload, a vacant slot and a direct object word are not interchangeable.
Check both sides of the surrogate gap, ordinal exhaustion and 255/256 cases
in fields and arrays independently. Do not infer DTO ancestry from bits.

### Canonical VM frame layout

Bind one VM representation per application in its environment, independent
of native eligibility. A logical result can need a tag, scalar words and
roots. Keep original bytecode coordinates distinct from extended positions;
size outgoing storage for the maximum of **all** writers, clear stale roots
on overwrite, and include staging in stack admission. A record used only
as a layout exemplar may still be needed by another local. Resolve it before
removing the home. No access sites does not imply no positions or permission
to overlap a child. Mapped frames keep contiguous geometry through capture,
restore and unwind. Test an async parent with dead component locals but
live outgoing space whose child suspends again.

### Frames, calls and returns

- **VL2 surviving calls.** Keep expansion off as an independent route.
  Exercise homogeneous i64/u64 variants, scalar tuples on both sides of
  three words, nested tagged groups, `(Player, i32, i32)`, two simultaneous
  roots, and mixed alternatives. Mutate the original Player through another
  alias, then read it through Err. Preserve identity, trap site and inactive
  root cleanup. One opaque store must not force unrelated uses of a shared
  declaration onto a managed ABI; unpacking and immediately repacking an
  already stored value also lost the [reverse control](../performance/values.md#real-calls).
- A parked value may use managed storage even if a synchronous call is
  grouped. The [stripped witness](../../crates/kagari/tests/fixtures/embedding/wide-transport.kgr)
  holds the sole Owner reference in Err, churns more than twice a 4 KiB
  heap, publishes across two extra scalar words → zero → two, then resumes.
  Require Waiting → Idle, old +100 or +200, current helper +5 or +0,
  Owner 17, reply 7 and one more: **130 and 225**. Count actual machine
  entries separately. This is a conversion control, not native suspension.
- Retained calls must select the actual supplier, exact application and
  encoding. Equal widths are not compatibility. Two N-case outer enums
  sharing an inner application can trigger N² recursive comparisons.
  If measured, compare each reachable pair once at binding with cancellation
  and bounded scratch. Do not index all image pairs or retain retired code.
  Without that proof keep checked conversion on dynamic selection.

## One value across Native and Script

Use the same logical result for a Script constructor and a Native operation
such as checked or overflowing arithmetic. A producer can supply components
only if every admitted consumer can read them, including non-expanded calls,
reload, fallback, suspension and observation. Select after expansion on final
SSA definitions with original origins. A prior extra graph rewrite lost the
checked operation origin. Do not repeat it. Reuse checked VM destinations
and installed machine handoffs before proposing another adapter.

### Connect the existing producers

At construction, `P { empty: Empty, p: Point, bits: u64 }` can have two
reference arguments and one scalar, yet three scalar components and zero
stored edges. Preserve the empty argument and field ordinal. Bind storage
from the exact checked field map, charging child objects only for physical
managed edges. Do not infer constructor indices from offsets. A three-word
`TaggedPoint { point: Point, tag: i32 }` can fit transport while lacking a
flat Array recipe. Check literal, repeat, projection, read, write and recovery
before rewriting the connected uses. A Buffer helper has different authority.

### Physical returns and materialization

- Keep the original operation, outgoing retirement, poll and failure origin
  once. Publish status and the complete selected reply only after success.
  Reject partial replies, wrong active cases and mismatched applications.
  Test reentry and collection during conversion. A reference reply does
  not initialize the scalar result area. Keep protected roots for indirect
  results; do not move a required materialization across effects.
- Standard propagation must call the selected conversion once on failure.
  Compare fresh and reused errors and preserve traps at the conversion.
  Test an inactive wide alternative and an Err whose allocation really can
  fail. Test DTO and reflection via logical fields rather than physical tails.
- Do not change the shared calling convention on the strength of the
  [two-register experiment](../performance/values.md#register-return-experiment).
  Require published returns, fallback, reload, reentry and actual platform
  evidence independently of the private call microbenchmark.

## Value transfer consolidation

The six cuts isolated producers, removed small wrappers, checked storage
and lifetime, narrowed residual frame work, bound installed accesses and
changed selected callback replies. Reuse the [work comparison](../performance/values.md#value-transfer-consolidation-results).
Open costs include generic empty calls, non-flat arrays, wide VM values,
cross-call materialization, dynamic image comparison and direct reads with
cancellation. One image's crossing counts cannot explain another's timings.

### Implementation cuts and rejection tests

- Keep `Wrap<Point>` vs wide `Segment`, repeated empty DAGs and nominally
  different same-width products. Check stripped three-word Array get/set
  and a managed round trip through an ungrouped entry. A dead unwatched
  read of an initialized empty product from a published fixed Array must
  keep its dynamic bounds trap without a wrapper. Repeat **generic** Full
  reads, Vec fill and 128/129 growth independently: this does not close a
  16 B/item slope. Zero words are not the grouped Buffer fast path.
- For residual VM work count actual access probes, extents, copies, frames
  and stack headroom on `manual` and `sweep`. Include hidden writers, mixed
  staging, an unavailable parked Watch, depth failure and cancellation.
  Compare normal same-image calls separately from retained conversions.

### Cut 5: installed Product access

Bind sealed Product reads and writes at initial installation and patch
specialization. Share the installed recipe by `Arc` and preserve the nominal
application. The graph checks the snapshot and component order before
lowering. Review identified two cases not established by matching register
types: a multi-child nested product cannot borrow a flat recipe with the
same leaves but different padding; a staged receiver can differ from the
snapshot. Admit only flat recipes (including unary transparent chains)
and deferred receivers here. Others retain the original grouped helper.
Reads with execution cancellation enabled also keep that helper's exit
check. Writes commit the payload then the occupancy bit. The general entry
retains banked replay. Offline projection gains no installed authority.

The [persistent index witness](../performance/values.md#persistent-element-access)
restores every slot. A wrong permutation could still return 67199. On fresh
storage execute only the first three increments and read independently:
only slots 0, 37 and 74 change, to 1, 38 and 75. Check capacity ≠ length,
0/7/8/last, holes, reuse, huge indices, overlap and forced fallback. A valid
write followed by a vacant read must trap at the latter with the former
intact. Count incremental element helpers, not all Script calls.

### Cut 6: callback and enum results

[Group discovery](../../crates/kagari-bytecode/src/verify/groups/analysis.rs)
keeps explicit closure arguments in their declared banks. Only a generated
zero-capture body with a directly constructed small Product at every return
can supply components. A grouped caller can receive a managed result via
Runtime; private dispatch and expansion require matching representations.
A root is not a one-word group. The adopted interface leaf directory does
not prove the reply convention. Restrict indirect leaf calls there to Unit
and scalar results; use Runtime for roots and groups until there is a proof.
This can cost an extra dispatch even for matching implementations.

[Transport](../../crates/kagari-exec/src/layout/transport.rs) admits one empty
case and a direct single-word i64/u64 Product in either ordinal order.
Use two words, tag and bits, and project just the child. No change to
`WideEnum::integer`, persistent niches or array storage. A managed return
preflights the child and wrapper together and uses the supplier's epoch.
VM and machine decoding share [enum tail checks](../../crates/kagari-runtime/src/heap/storage.rs);
physical flags distinguish tuple, struct and tagged closure shells, not
nominal applications. Verified types still supply that identity.

Independent review found that a required box could move past an effect
when a function forwarded a callback result, returned a constructed enum
or projected its payload. With expansion disabled and insufficient heap,
the first two cases changed the JIT's last committed write from -1 to 2/1
versus disabling the two new selectors. The projected return also wrote 3
before correction. Require an adjacent construction suffix for generated
and ProductEnum returns. For other new temporaries, follow the existing
reaching lifetimes through projections, joins and possible direct argument
to result forwarding. Constrain only the affected local placements; an
escaping return keeps the managed path. The [stripped controls](../../crates/kagari/tests/compact_composition/products.rs)
now see -1 on JIT and 1/2/3 on VM. VM already carries components to static
publication; its first real charge is later. The quota covers actual
storage, not a synthetic charge for every logical value.

The same tests check a rewritten wrong variant at the original payload PC,
zero/MAX under zero quota, callback panic on the third element without
replay, and a retained generated closure and named value at one call site
across publication and GC. The retained body keeps its old constant, calls
the updated helper, and differs from both the latest named implementation
and a newly created closure. The update removes the named address expression.

## VL3. Eliminate temporary aggregates

**Step 24.** Follow private cursor, adapter, map pair, rejected key, captures
and each per-pull reply independently. Keep erased and escaped iterators and
a shared alias. Preserve revision checks, exact progress and failure cleanup.
Do not substitute tuples into a scorecard to avoid identity obligations.

- **P2c collision results (R-1).** Compare the Neon Pinball 120-ball
  segment query returning a fresh `SegHit` with an equivalent tuple and
  manually inlined arithmetic. Vary precomputed segment data separately.
  Keep input order, arithmetic and collision results identical. Include
  Planck2D clipping with multiple return components and a deliberately
  shared result as controls. Inspect the optimized MIR and native code
  for surviving constructors, copies and call boundaries. Measure allocation
  counts, GC work and warmed VM/JIT times. The reported 13.8× change also
  moved arithmetic out of the hot loop. Establish the contribution of each
  change before selecting an optimization. Preserve observable identity,
  aliases and trap order. No change to ordinary struct semantics is implied.

### Private components through block arguments

- At a [join](../../crates/kagari-mir/src/passes/memory/constructors/joins.rs)
  require all incoming producers, exact single transfer of each, and
  only covered reads of the aggregate parameter. Each must transfer the
  latest constructor in its region. The consuming reads must precede
  further allocation, calls, writes and other barriers in the same entry
  region. Reuse the first projection destination per live column as a
  parameter. Replace repeated reads with typed moves. Compact aligned
  instruction, parameter and edge vectors before forwarding. The work
  limit covers the edge by demanded-column product. Facts expire with
  these edits and publication still requires independent verification.

The [component fixture](../../crates/kagari-compiler/tests/fixtures/private-components.kgr)
checks identity, an ignored but trapping division, a changing loop tag
and an escaping call. For the [tariff calculation](../../benchmarks/tests/fixtures/jit-shipping.kgr)
the nested join and repeated divisor lookup exercise the same rule without
objects. Both source and stripped execution use ordinary scalar or rooted
Compact transfers. Existing VL2 physical calls still exercise transport
independently. A materialized parameter, a mixed unknown variant or a
shared use lacking this proof retains its original allocation. W5 needs
a separate placement proof at the first escape.

At a loop join retain variant and field correspondence on each edge. Never
read inactive positions. An ordinary shared object may be sunk only with a
single legal identity dominating every surviving alias. Preserve writes,
checked initializers, failed reservations and collection before exposure.
Do not put cross-frame pointers in Compact: suspension can move frames and
a replacement callee can retain a formerly private closure. Require proven
local non-escape after inlining before demoting a cell. Check current and
retained callees, old captures and newly escaping paths independently.

**Exit.** Compare checked MIR, independently admitted stripped Compact,
VM events, native SSA and machine code for a known match, unknown branch,
real call and escaping control. Inspect failure conversion, cancellation,
removed copies and surviving roots. Compare a matched hand-CLIF case without
crediting omitted GC. The existing combined fixture with reference equality
reported `UnsupportedFunction("LLVM operation")` under strict LLVM rejection;
isolated object emission is not coverage of that route. Keep the [short
escaping miss](../performance/values.md#escape-and-joins) open for native review.

## VL4. Persistent storage and compositional niches

**Step 25.** Measure only survivors after VL3. Compare fields, cells, shared
mutable and immutable captures, parked values, enums, fixed arrays and sealed
Buffer including Vec and hash storage. Separate string calls, copies and
substring reuse. Count occupied and spare capacity. Preserve original field
order for effects, exact GC barriers, replacement and alias semantics. Keep
bounds even at zero stride, vacancy independent of initialized absence,
shrink and failed growth cleanup, overlap and incompatible successor
rejection. Include roots held by old objects after publication and eventual
metadata reclamation. Exercise repeated reservations, full-width fields and
array transfers, constant-index literals vs dynamic uses, reverse scans,
[packed choices at joins](../performance/values.md#escape-and-joins) and groups
crossing a rooted receiver. Preserve
checked fallback on recursive, unsupported and exhausted domains.

**Exit.** No per-element wrapper slope for eligible values after setup;
show the intended byte savings and unchanged unrelated scalar/reference
strides. Test independent source-free rewriting and each existing LLVM
consumer separately. VM parking cannot stand in for compiled suspension.
Preserve NA05-A dispatch coverage. NA06 checks existing LLVM paths;
new offline LLVM coverage needs its own loader evidence. Step 29 owns
compiled suspension, and 30 needs the combined interpreter and JIT proof.

### VL4. Compact scalar fields in ordinary structs

**Deferred outside NA05–NA09.** Word rounding and allocator classes erased
most modeled AWFY savings. `SomVector` at 24 B still charges 32 B. Do not
reactivate without sustained multi-scalar live heaps and a demonstrated
benefit beyond intermediate size classes. Compare allocator quantization
first; do not ascribe a 64 → 128 B class jump to integer packing.

If reactivated, compare word storage against natural widths grouped by
descending alignment only in the scalar tail. Keep ordinal, type, access,
mutability and alias identity independent of placement. Two i32 fields at
0 and 4 need separate writes with canonical extension. Keep reference maps,
object identity, `Vec<Point>` references, ABI and caller order unchanged.
Reject unrepresentable placements before installation. Audit VM, ARM64,
Cranelift, LLVM, mapped allocation, DTO, reflection and reload together.

As a separate synthetic control, one reference plus
`bool, i64, i32` uses scalar offsets 0, 8, 16 in declaration order
(40 / 48 overall). Alignment buckets give offsets 12, 0, 8 for those
same ordinals (32 / 32). Use this to distinguish the two mechanisms.

[Go 1.25.0](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/types/size.go#L151-L180)
aligns fields in declaration order. [HotSpot JDK 25 build 36](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/classfile/fieldLayoutBuilder.cpp#L515-L637)
groups primitive fields by size and accounts for reference maps,
inheritance and contention constraints. Kagari already separates all
traced slots. Limit any sorting to the scalar tail and keep live
installation compatibility explicit.

Reactivation checks:

1. Compare words and aligned compact storage in isolated installations
   of the same checked KBC. Use runtime storage creation, reads, writes and
   traversal plus an independent allocating application. Include equal
   charge and full-width controls, generic substitutions, adjacent
   mutable fields through aliases, hidden fields, mixed roots and wide
   fields. Check signed minima, unsigned maxima, floating-point bit
   round trips and rejection of invalid boolean and character inputs.
   Exercise class boundaries including 512 / 520 bytes, extended counts,
   allocation failure, GC and reload. Check the ten width orders at
   the layout owner. Run favorable and interleaved orders in separate
   builds with equivalent effects. Require equal charge, unchanged
   semantic order within each program and no added Runtime detour.
2. Apply the [measurement gates](#measurement-gates) with normal and
   disabled expansion, source and stripped VM, actual JIT and existing
   LLVM coverage under NA06. Inspect executed allocation and field paths
   for added Runtime calls, fallback, checks, spills and code growth.
   Report charged bytes and retained pages separately. Require measured
   net benefit on a real workload and preserved safety and time gates
   before enabling compact storage. Remove experimental switches after the
   decision. Keep the word policy if the evidence fails.

## Step 26: allocation and GC

Measure slow reservations, page churn and reuse, sparse pages, collection
pauses, root scans and destructor tails under equal live roots. Include
512/520-byte transitions and retained capacity. Separate live payload,
charged slot, reserved page, requested backing and process residency.
Trace owners through suspension, overwrite, release, GC and teardown. Do
not change the collector or select a page policy from a wrapper count.

## VL5. Explicit value structs

The [syntax](../spec/syntax.md#value-structs), [snapshot and replacement rules](../spec/value-semantics.md#value-struct-snapshots),
[Compact contract](../spec/bytecode/conformance.md#value-products) and
[architecture](../architecture.md#value-struct-layout-and-execution)
own the implemented feature. Run the [Point example](../../examples/syntax/value-struct.kgr)
for local, array, Vec and shared-field replacement. The [historical measurements](../performance/values.md)
use the [quick policy](../implementation-roadmap.md#quick-measurements).
Keep the [VL1–VL4 controls](#layout-acceptance-criteria) and existing
scale inputs unchanged.

### Compact layout and replacement acceptance

Use the [product controls](../../crates/kagari/tests/compact_composition/products.rs)
for saved snapshots and whole-value replacement. Require `125 + 14n` for
the combined updates and unchanged capacity and elements after failed
reserve under 4096 B. Compare explicit fields with `..base`, evaluation
once and the original still usable. Follow final constant, dynamic,
indexed and non-expanded calls through both engines. Do not erase category,
private access or nominal distinctions for a zero-size DTO.

Keep the impossible-back-edge case: Inner has an i64 and an impossible
alternative through `(Outer, !)`, Outer holds Inner. A strictly postorder
classification missed a valid three-word call, adding two objects / 32 B.
Resolve direct rows before composing eligible unresolved enums; do not
recursively expand nested carriers. Preserve bounded work on shared DAGs.
See [emulator and placement controls](../performance/values.md#emulator-controls).

## Layout acceptance criteria

The [stripped reload control](../../crates/kagari/tests/compact_composition/enum_storage.rs)
keeps a 16-byte closure. Before replacement its fresh Tracker needs
another 32 bytes in the VM. JIT removes that receiver through the
factory and the method, passing with 16 bytes and failing with 15.
A 48-byte actor keeps the same closure after a change to the method.
The retained machine call now needs both the real receiver and a
managed argument. It fails before committing the result. The VM moves
the same argument in its typed frame. A later replacement restores
the original result in both engines. Keep VL3's separate
[cursor controls](../performance/values.md#real-calls) and full platform CI.

For each family report the proof, owner, saved work, surviving fallback
and reason for each decline. Inspect complete copies, overlapping returns,
watch, roots, parked values, inactive cleanup and failure before commit.
Check stripped malformed variants, wrong applications, truncation, overflow
and invalid initialization at their trust boundary. Verify VM, actual JIT,
declined entry, existing offline and LLVM paths as affected. Full platform
and backend matrices, including 32-bit fallback, remain with CI.

- For each admitted family, compare two input sizes with payloads and
  capacity prepared. For example, repeat the VL1 Buffer control at 1,000
  and 10,000 iterations. The extra 9,000 constructions must allocate zero
  additional wrappers while the same payload remains observable. Count objects, charged bytes, retained backing and
  live roots. Separate wrappers, explicit boxes, payloads, backing growth,
  adapter conversions and cold metadata. Repeat with real allocation
  pressure and forced GC for correctness. Reclaim temporary roots and
  check that retired descriptors do not accumulate across updates.
- Check scalar limits, all relevant tag collisions, wrong applications,
  initialization, invalid variants, truncation and overflow in stripped
  products. Include typed Native and Host access, callback traps, reflection,
  debugger values, old closures and parked Futures. Use actual native
  execution evidence separately from fallback. Test supported 32-bit
  artifact loading and fallback independently of a 64-bit producer.

### Measurement gates

Keep allocation counts, route diagnostics and GC stress outside timed runs.
For a precision release decision use matched builds, four fresh paired processes
per side in AB, BA, BA, AB order and at least seven warmed samples per
process. Report process medians, paired ratios and spread. Record revision,
inputs, hardware, toolchain, features, parallelism, cache state and GC
policy. Separate cold compilation, verification, binding, native preparation
and steady execution. Measure unobserved runs separately from counters.
Use identical verified KBC for runtime-only comparisons. Rebuild matched
source when changing the encoding. Sample a positive, a counterexample
and an independent application. Include call traffic, code size, spills,
root scans, allocation pressure and tail latency.

Retain the previous performance targets for equivalent boxed witnesses
against a fresh baseline. Measure normal and collection-stressed execution
separately. Historical origin-bearing records and old uniform-value sizes
cannot serve as the current denominator.

| Workload | Gate |
| --- | --- |
| Present wide Option, successful wide Result, user Lookup and nested Option | At least 15% lower median execution time on the targeted boxed paths in both GC modes. |
| Standard error forwarding | At least 10% faster. Fresh and reused error controls may regress at most 5%. |
| Existing immediate, direct, ordinary scalar, object alias and unrelated storage controls | At most 5% regression in execution and rooted requested bytes. No new per-value allocation. |
| Cold source preparation and Runtime loading | At most 10% regression in each, measured independently. |
| Matched collections with boxed payload wrappers | At least 50% lower rooted net requested bytes for Option and Ok, 10% for fresh Err. Separate payload retention and capacity. |

If a gate fails or a baseline no longer exercises its intended cost,
identify the first extra operation and its owner. Record any inapplicable
comparison and review its replacement before claiming acceptance. Keep
independent language and workload gates. Do not specialize on benchmark
names or substitute value structs into the scorecard.

## Reference mechanisms

- [Swift 6.0.3 type layout](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst)
  separates size, alignment and stride and passes remaining invalid
  encodings to enclosing enums. Reuse that decomposition. Kagari must
  also protect vacant slots and precise live roots across reentry.
- [Swift 6.0.3 type metadata](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeMetadata.rst)
  associates shared operations and storage properties with a type.
  Reuse prepared information through the installed type environment.
  Kagari keeps caller-owned indirect results in traced, protected banks.
- [CoreCLR 9.0.0 ABI](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/coreclr/botr/clr-abi.md)
  separates platform return mechanisms from managed pointer reporting.
  Use that distinction when selecting direct returns or a result area.
  Neither runtime determines Kagari's three-word starting bound, reload
  rules or performance. Those require the controls above.
