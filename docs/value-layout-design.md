# General value layout

**Scope.** Follow the [implementation order](implementation-roadmap.md#implementation-order).
Preserve the VL1 and VL2 controls. [Steps 24–26](implementation-roadmap.md#value-layout-and-allocation)
cover remaining work on existing values. Step 30 checks the integrated
product. This plan replaces the deferred enum-only proposal.
It defines target behavior for the implementation, with current behavior
identified separately below. VL1–VL4 require no new syntax, public Native
API or collector. The [VL5 baseline](#vl5-explicit-value-structs) covers
implemented Script value structs. Use the remaining steps above for
shared optimization work. The [unified result design](#one-value-across-native-and-script)
connects Native and Script producers to those same layouts.

**Current foundations.** The [native consolidation plan](native-execution-architecture-design.md#na05-p0-mid-end-ssa-and-specialization-consolidation)
now owns the checked graph and explicit polls (P0-1), and the
[layout correction](#layout-consistency-review-2026-12-17) and canonical
interpreter frames (P0-2). Their independent review is complete.
P0-3 moved proofs to shared SSA. [P0-2A](#canonical-vm-frame-layout)
replaced the one-word reference implementation with typed component
spans. P0-4 brought inlining and scalar replacement to the same
[working graph](../crates/kagari-codegen/src/compact/graph.rs). P0-5 shares
[physical lowering](../crates/kagari-codegen/src/compact/physical.rs)
and the [internal handoff](../crates/kagari-codegen/src/compact/physical/call.rs).
Apply the [target architecture](#target-architecture) and
[layout acceptance criteria](#layout-acceptance-criteria)
to existing consumers before adding more types or call paths. The graph
retains logical components through inlining and scalar replacement. The
backends request decomposition only for surviving operations.
[Arithmetic and storage](native-execution-architecture-design.md#p0-exit-controls)
may use different machine carriers. A floating value preserves its bits
when copied through an Array or Buffer.

[P0-R](native-execution-architecture-design.md#na05-c-post-consolidation-performance-repair)
separated the cost of crossing a VM frame from constructing a value in
place. Preserve the same physical layout and root requirements at every
use. Keep the original multiword, P0-2 single-word and P0-5 A+
controls. Native transport eligibility is independent of VM placement.
[P0-R3](native-execution-architecture-design.md#p0-r3-shared-native-optimization)
carries the selected ordinal and the active scalar's interval across
feasible SSA edges. A grouped ordinal is a logical component. At
physical lowering, an immediate tag comparison uses only the installed
ordinal bits. A direct enum comparison tests the unique object carrier
or the complete canonical empty word. A payload, a null vacancy and an
ordinal remain distinct.

## Goal and motivating example

A script can return `Some(id)`, pass it through `identity<T>`, match it and
store it in a collection. The value must survive every step with its type and
payload intact. For a small eligible value, crossing a call or storing the
result must not require a separately allocated GC wrapper. A payload can
still own or refer to a real allocation.

```text
fn find(id: i64) -> Option<i64> {
    if id > 0 { Some(id) } else { None }
}
```

On the current 64-bit implementation a present value needs all 64 bits of
`id` plus a way to distinguish absence. Even `Some(0i64)` is valid for
this type. Compact names one managed result. At binding, eligible
private calls produce presence and payload. An independent caller can
receive both in its frame. Managed storage can still require a box. Inlining
can leave just the test and the live payload. An array can store the same
values using a fixed element stride. These locations need different
physical representations of the same logical value.

### Current implementation and evidence

[SlotBank](../crates/kagari-exec/src/abi/representation.rs) puts enums and
tuples in the managed bank. [EnumStorage](../crates/kagari-bytecode/src/verify/layout.rs)
classifies the complete applied enum. [Linking](../crates/kagari-runtime/src/code/aggregate.rs)
selects the actual variant operation for the root width. On 64-bit targets,
empty variants are immediate. Unit, bool and integers through 32 bits can
share one word with a tag when every payload qualifies. A sole one-field
script struct, array or linked Buffer variant with ordinal below 255 can use its existing
reference. The other variants must be empty. Smaller targets currently box.
See [values and roots](architecture/runtime.md#values-and-roots) and
[shared construction](../crates/kagari-codegen/src/compact/physical/enumeration.rs).

**Allocation diagnosis.** At `f905f8a65`, Windows 11 x64, i9-12900K,
Rust 1.100.0, Cranelift 0.137.1, Release, default Cargo parallelism,
source + stdlib + jit + jit-dump, cancellation off, checked arithmetic,
ordinary GC. An isolated worker loaded one KBC per case using the W1
[Windows setup](native-runtime-workloads-plan.md#w1-isolate-products-and-refresh-the-baseline)
and an eager fixed image. One process at a time, warm file caches,
no warmup, one counted invocation. All eight cases ran fully native.
These are diagnostic object counts, with no timing claim.

| Constructed 1,000 times | Total managed objects | Extra wrappers | First applicable step |
| --- | ---: | ---: | --- |
| `Some(i)` as `Option<i32>` | 1 | 0 | Existing immediate |
| `Some(i as i64)` | 1,001 | 1,000 | VL2 |
| `None` as `Option<i64>` | 1 | 0 | Existing immediate |
| `Some(player)` | 2 | 0 | Existing direct reference |
| `Some(buffer)` as `Option<Buffer<i32>>` | 1,001 | 1,000 | VL1 |
| `Ok(i)` as `Result<i32, i32>` | 1 | 0 | Existing immediate |
| `Ok(i)` as `Result<i32, Player>` | 1,001 | 1,000 | VL2 |
| `Err(i as i64)` as `Result<i64, i64>` | 1,001 | 1,000 | VL2 |

To reproduce, use the [enum fixture](../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
identity pattern with a checked `while` loop over 0 through 999. Create one
`Player { id: 1 }` and one `Buffer<i32>` of capacity 1 before the loop.
Match `identity::<T>(constructor)` each trip. Sum the extracted integer,
the index for `None`, or the existing object's id or capacity. Check 499,500
or 1,000 and both setup values. Compile the cases separately. The probe
used a temporary benchmark source input and the W2 compiler experiment
under ignored `target/`. No case used a range loop. Replay the resulting
KBC with `KAGARI_JIT_METRICS=1` and the benchmark worker arguments
`awfy jit full 0 1 0 false sieve 0 FILE` (the case slot supplies the
worker protocol only). Inspect the last `JIT_HEAP` and actual frame counts.
Only the Player case keeps both setup objects in this sample. The per-case totals
include surviving setup objects. Repeat with two sizes in VL1 to establish
slopes independently of setup.

The [Havlak control](native-runtime-workloads-plan.md#w3-reduce-allocation-and-page-churn)
removed 1,272,329 empty Buffer creations by deferring private storage.
Total objects fell by only 540,290 and direct calls increased by 2,668,460.
The measured paired time ratio was 1.117. Removing the optional wrapper
addresses one cost. It cannot establish a win for the entire rewrite.

## Contract and ownership

Preserve [value semantics](spec/value-semantics.md#values-and-identity).
Enums and tuples already copy by value. Copying a reference component
preserves the referent and all aliases. Ordinary structs, including all-`val`
structs, and arrays retain shared identity. Do not recursively flatten them.
Keep nominal declarations, generic arguments, variant ordinals, permissions,
pattern semantics, equality, hashing and debug views independent of encoding.
Layout equality grants neither type conversion nor field access.

Separate three decisions. Attach the information to the existing verified
and linked records. Add a new table only for demonstrated reuse.

| Decision | Owner | Output and lifetime |
| --- | --- | --- |
| What values are valid? | Types and checked MIR retain applied types, field order, inhabited variants and origins. [Exec](../crates/kagari-exec/src/layout.rs) owns the shared, source-independent rules. | Logical components and legal projections for an exact application. Preserve them through optimization. |
| Where can a value live? | [Bytecode verification](../crates/kagari-bytecode/src/verify/layout.rs) reconstructs the same facts from declarations and checked operands. Runtime binds target width, storage and installed providers. | A reusable plan for the exact verified product and target. Each owner knows its size, alignment, stride, encoding, field locations and traceable references. |
| How does it cross an operation? | Exec owns the checked call and frame contract. Runtime prepares bank locations. Native projection carries components and effects into both backends. | Agreed argument and result locations, live roots, commit and cleanup. Each backend chooses private registers, spills and result buffers within that contract. |

```text
checked MIR ────────────────────────────► typed optimization
     │                                          │
     ▼                                          ▼
portable Compact ──► independent verification ──► applied layout facts
                                                     │
                                   target binding and call planning
                                      ├── interpreter operations
                                      ├── native SSA → Cranelift / LLVM
                                      └── heap, roots and typed adapters
```

Both native inputs use the same rules. A source path can preserve more
facts but cannot grant itself a different ABI. Stripped KBC must suffice
to verify and prepare every operation. Do not infer an enum from an
opcode pattern or reverse-engineer a logical value from a pointer.
Keep Compact as the sole portable executable representation.

### Target architecture

Derive a value's meaning once per verified application. Storage and
transport make independent choices from those facts. A choice can fail
without invalidating the other choice or hiding fields from MIR.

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

These are responsibilities within the existing pipeline. The diagram
does not require an extra pass, persisted IR or per-value descriptor.

1. **Logical layout.** Exec describes the exact type, ordered field
   paths, inhabited cases, valid leaf domains and the cases in which
   each field is active. Compose tuples by concatenating their fields.
   Compose enums by retaining each variant's field mapping and the
   discriminator needed to select it. Derive candidate scalar and root
   demands separately. Preserve a field's type even when two cases
   could share one lane. Keep shared objects as typed edges. Bound
   expansion and represent recursive edges by checked indirection.
   The description must support multiple roots and arbitrarily shaped
   admitted values even when no inline carrier is available.
2. **Storage.** Each owner selects offsets, alignment, stride, valid
   codes, occupancy and traceable locations. Distinguish a value's
   legal states from the codes required by that owner. For example,
   `Option<Option<u8>>` has 258 logical states. A Buffer
   needs a further vacant state. The 259 codes fit in a halfword.
   This establishes feasibility only. Select the encoding using the
   [storage and lifetime rules](#storage-lifetime-and-updates).
3. **Transport.** Choose immediate, direct reference, component spans
   or checked managed transport per use. Account for the receiving
   entry's capabilities, frame budget and any required result area.
   The current three-word policy counts the tag and all roots.
   Keep a known layout distinguishable from an unavailable binding,
   a carrier the entry cannot accept and an exhausted budget. A
   managed call must leave projections, storage and unrelated calls
   eligible for optimization.
4. **Value operations.** Derive construction, tag tests, projections,
   copies, storage encoding and decoding, and managed materialization
   from the same active-field mapping. A copy preserves every live
   referent. Validate the selected variant and all destination spans
   before commit. Preserve source order and fault sites. Clear every
   inactive root before publication. Materialize only at a boundary
   that requires it, protecting active edges throughout conversion.
5. **Lowering.** Typed MIR can remove an aggregate before any physical
   choice when evaluations and effects are preserved. The verifier
   independently reconstructs facts from stripped Compact. Runtime
   resolves installation-dependent proofs for the selected lease.
   The interpreter consumes prepared operations without building
   NativeSsa. Both native backends consume the same verified mappings
   and choose their own instructions, registers and spills.

#### Worked example across owners

```text
enum Event {
    Idle,
    Move(i32, i32),
    Attack(Player, i32),
    Transfer(Player, Player, u64),
}
```

For an explicit tag, one possible component assignment is shown below.
The score and amount use the same lane under different tag guards.
Two references remain distinct positions even when they alias.

| Active case | Tag | Scalar A | Scalar B | Root A | Root B |
| --- | --- | --- | --- | --- | --- |
| Idle | 0 | 0 | 0 | vacant | vacant |
| Move | 1 | x | y | vacant | vacant |
| Attack | 2 | score | 0 | player | vacant |
| Transfer | 3 | amount | 0 | sender | recipient |

Replacing Transfer with Attack must retire the recipient edge. Replacing
Attack with Idle must retire the player edge. An empty initialized Idle
in a Buffer still differs from an unwritten element. A surviving call
can carry this five-word candidate through the checked managed entry.
A local match on a known Attack can still project the score directly
when the [VL3 proof](#vl3-eliminate-temporary-aggregates) permits it.
The example specifies logical observations and a candidate mapping.
It commits neither a heap stride nor a new calling convention.

On reload, compare declared type and access, surviving object storage,
call transport and native entry assumptions independently. A changed
private return convention can use a checked adapter. A changed live
object stride requires rejection before publication. A retained caller
uses its own homes while its ordinary inner call selects the current
implementation. See [storage, lifetime and updates](#storage-lifetime-and-updates).

### One value across Native and Script

**Target for [NI08](native-execution-architecture-design.md#later-intrinsic-work)
and VL3.** Keep one logical result and its verified type. A producer can
define several SSA values. The receiving operation determines whether it
needs any packaging. This applies equally to a Native operation, a Script
return, a constructor and a read from storage. It requires no new source
syntax, Compact result kind or global layout policy.

| Question | Owner and decision |
| --- | --- |
| Which fields exist? | [Exec logical layout](../crates/kagari-exec/src/layout/logical.rs) supplies the applied type, case, field path, active domains and reference edges. A physical word alone cannot identify a field. |
| Which implementation executes? | The [installed selection](native-execution-architecture-design.md#select-once-at-the-existing-boundary) proves semantics, effects and result encoding. A shape grants no provider authority. |
| Which components survive? | The [working graph](../crates/kagari-codegen/src/compact/graph.rs#L345) follows actual definitions, control flow and observers, including recovery. Track escaping uses of all values. Only shared identities need object alias tracking. Preserve observable effects. |
| How does a surviving use receive them? | Existing frame, transport and storage owners select their own representation. A register pair, two bank words and a stored enum can describe the same value. |

**Three different costs.** Packing an immediate costs instructions.
Passing a group may cost moves or a result area. Allocating a box costs
storage, admission and possibly collection. Count these separately. A
managed slot can already contain an immediate. A spilled pair on the
native stack does not require an actor heap object.

#### Worked producer and consumer

For `x.checked_add(y).unwrap_or(f())`, the example below assumes an
installed integer method and a valid expansion of the selected
[unwrap_or](../library/core/core/option.kgr#L250). It shows data flow,
omitting frame admission and displaced polls from the notation.

```text
x, y             evaluated in source order
sum, overflow    add at the declared width and signedness
fallback         evaluate f() once, including on success
answer           select(overflow, fallback, sum)
```

The pair is the result of one computation. When the next use is a branch,
it can branch on the flag. A constant fallback may permit a conditional
move. Across a real call such as `f()`, preserve live SSA values, never
assume that CPU condition flags survive. An eager argument that traps
still traps. For `unwrap_or_else` evaluate the closure expression once
but invoke it only on None. Preserve capture retention, the original
call polls, fault origins and the selected body's dependencies.
If expansion fails, call the selected method with its actual ABI.
No special rewrite matches a method name or a particular expression.

| Use of the same arithmetic result | Required meaning |
| --- | --- |
| `checked_add` | Overflow means None. The wrapped bits are inactive. Map presence to the installed ordinals when exposed. |
| `overflowing_add` | Both the wrapped number and overflow flag remain valid, even on overflow. |
| Ordinary `+` | Use the program's integer policy. Keep a required overflow trap at the original operation. |
| Only a tag, field or branch is read | Drop unused computation only when total and unobservable. Keep any live-variant guard and its fault. |

Reuse [IntegerMethodContract](../crates/kagari-exec/src/numeric_exec/method.rs)
and the [VM arithmetic](../crates/kagari-types/src/integer.rs#L152).
The shared physical emitter already has a pair-producing `checked` operation
in [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/lower/emit.rs#L157)
and [LLVM](../crates/kagari-codegen-llvm/src/function/emit.rs#L163).
Use the pair directly for explicit methods. Keep the
[ordinary policy and trap](../crates/kagari-codegen/src/compact/physical/numeric.rs#L110)
on ordinary operators only.
Normalize narrow inputs and results at their semantic width. Signed
overflow differs from carry. Explicit methods are independent of the build
profile. Guard zero divisors and signed MIN with −1 **before** division
or remainder. Both return None for these invalid operations. An inactive
value cannot justify issuing a trapping instruction. Follow the
[integer rules](spec/value-semantics.md#explicit-integer-arithmetic).

#### Connect the existing producers

**Installed integer results on W6.** [Rust 1.90 checked addition](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/num/int_macros.rs#L433-L450)
and [rustc checked binary lowering](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_codegen_ssa/src/mir/rvalue.rs#L930-L958)
use the arithmetic result and its overflow flag. Kagari also needs the
actual linked case order, complete general result and call poll.

- [Registration](../crates/kagari-runtime/src/native/binding.rs#L344)
  carries the same sealed contract for checked add, subtract, multiply,
  divide and remainder and for overflowing add, subtract and multiply.
  The scalar-only signature still excludes aggregates. An arbitrary
  same-signature provider retains its own implementation.
- The [VM](../crates/kagari-runtime/src/vm/native/transfer.rs) writes the
  exact two-word span or a narrow immediate after the exit check. Any
  allocation requires the published frame. Runtime materializes an
  ordinary tuple or Option for a managed recipient. A machine caller
  with a complete span can instead receive a checked component reply.
- [Installed selection](../crates/kagari-runtime/src/code/compiled.rs#L507)
  requires the exact unadapted result. [Physical lowering](../crates/kagari-codegen/src/compact/physical/numeric.rs#L198)
  defines the checked SSA outputs directly. Replace invalid divisors
  with one before calculating and use the original invalidity flag for
  None. Canonicalize narrow numbers once. A retained general entry or
  offline import can still use the original operation.
- For a narrow immediate, [the existing lowering binding](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs#L267)
  remembers the two non-traced scalar values for this SSA definition
  and exact copies. A read can consume its tag, or its payload under
  an existing case proof. This relies on [Cranelift 0.139.1 dominance](https://docs.rs/cranelift-codegen/0.139.1/src/cranelift_codegen/verifier/mod.rs.html#18-23).
  Keep the ordinary word definition for stores, unknown joins, real
  calls and recovery. Dead-code removal drops unused packing.
  Group joins already carry their fields. No new alias analysis or
  persisted shape is needed.

Conversions to Result and non-instruction operations are separate
opportunities. Preserve checked error conversion and the existing
[adapter rules](#result-propagation-and-adapters).

**Placement before specialization.** [Group planning](../crates/kagari-bytecode/src/verify.rs#L717)
runs before [installed lowering](../crates/kagari-runtime/src/code/compiled.rs#L425).
[Native group discovery](../crates/kagari-bytecode/src/verify/groups/analysis.rs#L350)
and [assignment](../crates/kagari-bytecode/src/verify/groups/assign.rs#L240)
distinguish an ordinary reply from a Buffer element transfer. A late change to `JitSlot` alone would disagree
with live roots, frame offsets and the general return area.

- For an ordinary Native result, allow a component home in the existing
  analysis only for a verified compatible destination with a complete
  general conversion. Start with actual root-free pairs and wide integer
  enums. Keep the original argument window. Use
  [`Action::Call`](../crates/kagari-bytecode/src/verify/groups.rs#L109)
  with no grouped argument base and the checked result home. Reserve
  [BufferGroup](../crates/kagari-runtime/src/vm/jit/call.rs#L65) for the
  transfer that changes access to Buffer elements. Keep its provider,
  layout and vacancy checks. Never require a Buffer installation for
  an unrelated pair.
- Prove the ordinary path first. [Projection](../crates/kagari-bytecode/src/native/jit.rs#L442)
  and [Runtime](../crates/kagari-runtime/src/code/boundary.rs#L204)
  must agree on the same home, including the old logical root. A managed
  return can use [commit_managed](../crates/kagari-runtime/src/vm/jit/boundary.rs#L297).
  The logical reference destination remains in the
  [banked caller](../crates/kagari-exec/src/jit.rs#L137) even for a
  root-free payload and scalar arguments. Retain the [rejection of
  a scalar-only snapshot with a reference result](../crates/kagari-runtime/src/vm/jit/call.rs#L263).
  Preserve suspended root masks and failure behavior. This placement
  proves no arithmetic semantics.
  Only the selected adapter can replace the call with a computation.
  Unsupported cases keep their previous transport. Do not rerun group
  discovery or reverify the program after projection.
- Reuse [GroupLayout](../crates/kagari-exec/src/layout/transport.rs#L61)
  as it stands. A narrow immediate is not a `WideEnum`. A four-word
  `Option` of a three-component value can have locally eliminable uses
  even when a real call cannot transport the group. Keep the current
  three-word and one-root private transport envelope. The VM selects
  its own [frame layout](#canonical-vm-frame-layout).

**One complete destination.** Retain the verified `JitSlot` on
[the instruction](../crates/kagari-exec/src/jit.rs#L478). The installed
operation has no separate destination. Renaming, staging,
[replay](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs#L387)
and [reply area sizing](../crates/kagari-codegen-cranelift/src/jit/compact/lower/call.rs#L235)
share it. Even a flag-only consumer reserves the complete group when
calling Runtime. No per-operation destination reconstruction or fallback
to an empty result.

A direct Native provider has no Script child to pop. Preserve
[window restoration, sticky failure and cancellation](../crates/kagari-runtime/src/vm/native.rs#L678)
and the publication check before replacing the old destination.
[Commit](../crates/kagari-runtime/src/vm/jit/boundary.rs#L337) checks
physical bounds. Its width check cannot prove a matching applied type,
case or active fields. Reuse a proved exact mapping or validate an
independent incoming group before commit. For example,
`i64::MAX.checked_add(1)` publishes the actual None ordinal and zero.
The overflowing pair instead carries MIN and true.

#### Physical returns and materialization

| Boundary | Minimal action |
| --- | --- |
| Expanded or same-body use | Consume fields directly. No aggregate ABI, scratch area or heap charge for eliminated work. |
| Real Script call | Keep [Handoff](../crates/kagari-codegen/src/compact/physical/call.rs#L54) and its existing status, value, root and group reply rules. Use the callee's whole committed result even if the caller discards a field. |
| Audited Rust computation | Emit the existing instruction sequence when available. Otherwise use the [private C leaf](native-execution-architecture-design.md#scalar-call-contract) only for supported, total, root-free results. |
| Array, Buffer, field or capture | Write the destination's own checked representation. Preserve vacancy, barriers, exact traceable edges and capture ownership. Escape to storage need not create a box. |
| Existing managed or observable boundary | Supply the required complete value before observation. Materialize only if the owner requires an object. This includes unresolved calls, adapted results, retained mismatches and parked or inspected values without a compatible span. |

A machine operation with two results does not imply a two-register
platform return. Keep the [existing reply area](#frames-calls-and-returns)
for surviving groups. The [register experiment](#register-return-experiment-for-small-scalar-groups)
saved 5.3–7.5% on isolated loops without a consistent real-ROM gain.
No new public or private Script calling convention is justified here.

**Optional Rust group result.** Use only when a measured opaque
computation remains, such as a width-specific checked power. Reuse the
same closed definition, exact typed inputs and scalar carrier mapping.
A single scalar keeps its typed return. For a complete root-free group
with an existing transport, generate a private C entry returning void
with one final pointer to a disjoint, aligned, caller-owned area of the
exact scalar word count. Every word is initialized before normal return.
A static Rust function knows only the semantic case and its fields.
For example, write presence and a u64 payload, zero when absent. The
caller maps presence through the [linked ordinals](../crates/kagari-runtime/src/code/aggregate.rs#L309)
before exposing a canonical group. Either case can have ordinal zero.
Reuse the area directly only if the mapping is identical. Never pass
Rust Option, Result, tuple layout, references or hidden ABI returns
across C. The pointer is valid only for this call and cannot alias inputs,
point into movable banks or escape. No GC, unwinding, failure or fallback
inside this entry. A language None or Err is a successful value. Read the
area only on return. An unsupported shape keeps the ordinary route.
Account for the area in the native stack bound. Only when needed, allow
zero results in [signature import](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs#L167)
and [call emission](../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs#L926)
without indexing a nonexistent return. Do not build this adapter for
arithmetic already lowered to instructions.

#### When can a value stay split?

1. Work from the final consuming definitions after expansion. Follow
   copies, projections and block arguments, including loop-carried values.
   At a join align by the exact type, variant and field path. Merge the
   discriminator and each live component on the same predecessor edges.
   Keep inactive components unreadable. At an exposed boundary initialize
   inactive slots to the required empty representation. A failure to
   prove the mapping keeps the original complete value on that edge.
2. Use the selected operation's checked placement even with expansion
   disabled or without a constructor in the body. Leave the original
   call in the immutable fallback. The current implementation retains
   the [poll](../crates/kagari-codegen/src/compact/graph.rs#L64) and
   [outgoing window retirement](../crates/kagari-exec/src/jit.rs#L534)
   exactly once. An experimental extra graph rewrite lost the checked
   operation origin. Reject it. Working from the final definitions in
   physical lowering also avoids an extra retry when expansion changes
   the consumer. A register type alone cannot establish field identity.
3. An ordinary shared object needs the [existing identity proof](../crates/kagari-codegen/src/compact/graph/escape.rs#L28).
   Use [sinking](../crates/kagari-codegen/src/compact/graph/escape/sink.rs#L70)
   only at a legal point dominating every surviving identity use.
   All aliases see the same object and prior mutations. A value struct
   instead preserves its snapshot and any shared referents. Never merge
   distinct object identities or copy a mutable referent to make a value
   appear private. For both pure values and shared objects, decline
   when a required allocation would move across an observable fault,
   mutation, unknown call or loop. For example, an allocating wide
   Some cannot be delayed past a side-effecting fallback without
   proving that the allocation disappears or its ordering is preserved.
4. Every active reference must have a real traced home at collection.
   A register, a [component copy](../crates/kagari-runtime/src/vm/aggregate/value.rs#L17)
   or a Rust local is insufficient. Retain source roots and the old
   destination until all fallible preparation succeeds. For required
   nested allocations use the existing [charge and pack](../crates/kagari-runtime/src/vm/frame/boundary.rs#L124)
   path. Check Host retention and heap limits, publish required frames,
   then commit the whole destination without a safepoint. Clear surplus
   roots and renew invalidated bases. On failure publish no partial result.
   Do not replay a committed edit, such as [removing a Vec element](spec/value-semantics.md#acceptance-examples).
5. A surviving call keeps the existing target selection, dependencies,
   capacity, cancellation, trap and cleanup contract. Distinguish data
   tags, execution status and the public group completion marker. Keep
   the existing checked exit for malformed results. On reload use the
   producing lease and actual destination. Preserve ordinary current calls
   and retained providers. Convert before the transfer when necessary.
   Keep unsupported offline, observer and suspended routes on their checked
   paths. No general virtual frames or new deoptimization machinery.

#### References and design checks

- [Rust 1.90 codegen](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_codegen_ssa/src/mir/rvalue.rs#L939-L948)
  and [LLVM 20.1 overflow intrinsics](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.0/llvm/docs/LangRef.rst#L16342-L16378)
  separate the arithmetic pair from the operation consuming it. Kagari
  supplies its own provider proof and arithmetic policy.
- [Graal 25.0.1 partial escape](https://github.com/oracle/graal/blob/vm-25.0.1/compiler/src/jdk.graal.compiler/src/jdk/graal/compiler/virtual/phases/ea/PartialEscapeClosure.java#L288-L304)
  materializes at an observing use. Kagari can do this only within its
  existing recovery, identity and effect model. The [layout precedents](#reference-mechanisms)
  cover platform return areas and managed roots.

A standalone Rust 1.100.1 x86-64 Windows MSVC design check compared all
131,072 signed and unsigned 8-bit operand pairs against widened addition,
checked and overflowing results and a constant fallback. A separate typed
C call wrote presence and u64 payload into two guarded words for powers
0⁰, MAX¹, MAX², 0¹, 2⁶³ and 2⁶⁴. The caller mapped both ordinal orders
and distinguished Some(0) from None. All checks passed. These
are feasibility checks, without Kagari integration or timing claims.

### Selection algorithm

1. Instantiate fields from checked declarations. Follow only inline
   dependencies. A reference breaks the expansion. Bound type expansion,
   work, nesting and table sizes before constructing a layout. Detect
   cycles on the dependency graph, including expanding generic recursion.
   Break recursive storage with a checked box. Reject malformed or excessive
   products through existing admission limits.
2. Reuse a legal one-word encoding first. For wider values lay out tuple
   fields in order. For an enum reserve a discriminant when needed and
   take the maximum scalar and reference requirements across variants
   **separately**. Mutually exclusive scalar payloads may reuse scalar
   space. A scalar can never masquerade as a reference at a safepoint.
3. Start with at most three transported words for a new inline group,
   counting tag and reference components. This covers the required
   examples below. Preserve existing single-word paths. A wider or
   recursively expanding value may use the checked boxed path. This
   initial bound controls copy and frame costs. It does not dictate an
   element stride, register count or stable ABI. Measure the boundary
   against the next larger shape before changing it. Retain a working
   checked path on 32-bit targets while validating 64-bit delivery.
   A scalar bank word still holds 64 bits on a 32-bit target.
4. Compute all offsets, padding, counts, alignment rounding and
   `capacity × stride` with checked arithmetic. Keep the existing narrow
   storage of unrelated values. A zero-size component still has a type,
   an index bound and initialization rules. Reject invalid inputs before
   reading storage. A deliberate fallback must have a valid representation.

| Applied value | Example execution components | Required distinction |
| --- | --- | --- |
| `Option<i64>` | presence, i64 | All 64 payload bits remain valid. |
| `Result<i64, i32>` | tag, one scalar | Interpret bits with the selected width and sign. |
| `Result<i32, Player>` | tag, scalar, root | Clear the unused root on every `Ok`. |
| `(i64, Player)` | scalar, root | Copy the reference with its ownership intact. |
| `(f64, f64)` | two floating values | Preserve NaN payloads and signed zero where the language exposes them. |
| `Option<Option<Player>>` | outer presence, inner managed word | Keep `None`, `Some(None)` and `Some(Some(p))` distinct. |

A tuple containing a Host proxy remains transparent to retention checks.
A cell is still a managed owner even when its payload can be split.
Every storage decision must account for the actual consumer, including
DTOs, closure fields and parked slots.

### One-word values and niches

A niche is an encoding impossible for the payload. Use the existing empty
immediates for direct managed values. Null in a managed bank means a
vacant slot. Never encode `None` as a vacant slot, steal handle bits, or
guess a payload tag from an arbitrary object header. The existing direct
ordinal byte must remain representable. Larger ordinals use a checked
alternative until that operand changes.

For `Option<Buffer<T>>`, justify direct storage with the exact admitted
Buffer representation. Prove every construction and import path produces
a non-null, non-immediate managed object with the required lifetime.
[Opaque field admission](../crates/kagari-exec/src/abi/representation.rs)
alone does not prove this. Distinguish Native payloads, Host proxies,
transparent tuples, and nested immediates. Preserve the actual Buffer's
identity. A fresh empty Buffer is still distinct from every other one.
Use the same proof for a user enum with equivalent variants. Keep an
unproven Native application on the checked fallback. If a provider fact is
available only at link time, the verifier retains that condition and the
linker resolves it before any consumer chooses direct access.

For compact storage reserve invalid bool encodings, invalid Unicode scalar
encodings and unused child discriminants in a deterministic order. Decode
the outer tag before interpreting payload bits. Pass the remaining valid
niches to the enclosing layout. For example, `Option<Option<bool>>` can
encode false, true, inner absence and outer absence in four byte states.
Prove exhaustion falls back to an explicit tag. No integer, NaN, signed zero
or user convention supplies a spare state. An uninhabited payload cannot be
manufactured by decoding. Exercise the same validity rules in verification,
constant folding, Native conversion and actual reads.

Keep existing managed immediates unless moving a proven reference-free
value to scalar transport demonstrably reduces scans or execution cost.
That experiment saves no wrapper on `Some(i32)`. Measure it independently.

### Canonical VM frame layout

**P0-2A (Option A+).** One logical value has one checked
destination. Its physical span can cover multiple words. Exec derives
the ordered components and active roots from the exact applied type.
Verification or installation assigns offsets in the scalar and root banks.
All VM callers in the same execution environment use the same layout for
that type, including when a native entry is unavailable.

These examples illustrate eligible layouts on a 64-bit target. They
use the same Compact operations and call selection.

| Applied type | Scalar bank | Root bank |
| --- | --- | --- |
| `i64` | Value | — |
| `Option<i32>` | — | One VL1 immediate |
| `Option<Player>` | — | Direct Player slot or the VL1 empty immediate |
| `Option<i64>` | Tag and payload | — |
| `(i64, i64)` | Both fields | — |
| `(Player, i64)` | Second field | First field |
| `Result<Player, Enemy>` | Tag | One shared position for the selected reference |
| `(Player, Enemy)` | — | Two simultaneous references |
| `Option<(i64, i64)>` | Tag and both payload fields | — |

Keep the initial three-word budget across both banks. Use the managed
fallback for larger values or incomplete layout proofs. A native carrier
limit alone does not determine VM placement. Prepare copies, projections,
argument windows and result destinations once. Do not allocate a
descriptor or rediscover the type on every transfer.

For example, replacing `Some((player, enemy))` with `None` retires both
edges. Keep the previous value and incoming roots protected until all
fallible work succeeds. Commit the new tag and components together,
clearing inactive roots before the next collection or observation.
Also zero the unused scalar positions. In particular `Some(7i64)` followed
by `None` must leave a zero payload for a direct wide array store.

[Exec](../crates/kagari-exec/src/layout/frame.rs) records the start of
the payload when both ordinary tail spans can be copied intact. Scalar
payloads align at the high end of the home. Root payloads start at its
first root. The [verifier](../crates/kagari-bytecode/src/verify/frame.rs)
binds member offsets and widths before heap selectors replace ordinals.
[Runtime](../crates/kagari-runtime/src/vm/frame.rs) checks the selected
variant and any retention constraint before writing either bank. A
nested component occupies one edge in a heap tail and can use several
words in the frame. Gather and validate the complete value before
committing it. The [R4 transfer controls](native-execution-architecture-design.md#p0-r4-bounded-acceptance)
preserved the allocation counts. The VM still pays for projecting fields
and crossing real call frames even without allocating a wrapper.

Debugger watches and parked frames must reconstruct the same logical
value. A retained caller uses its own layout until the checked handoff
to the selected body. Convert compatible representations at the boundary
and reject incompatible changes under the existing reload rules.

At a [machine callback](../crates/kagari-runtime/src/vm/jit/boundary.rs)
the original logical destination, scalar offset and layout travel
together. A Native interface provider or a retained script can supply
a managed wrapper even when the caller expects components. Root the
published old destination through collection, decode the wrapper
while its supplier is live and check its tag, payload and root kind.
Only then replace both banks and retire a returning script frame.
Dead machine registers need no shadow copy.

The [logical table](../crates/kagari-exec/src/layout/logical.rs)
records completed children before their parents. The
[frame selector](../crates/kagari-exec/src/layout/frame.rs) walks that
order once after provider and pointer-width binding. It concatenates
fields within a case, overlays alternatives by bank and takes the maximum
root and scalar widths separately. Tags start at the low end and scalar
payloads end at the high end, so nested and direct integer alternatives
can occupy the same last position. An indirect dependency, an unavailable
layout or a combined width above three makes the application managed.
The type keeps this decision across all bodies. A VL1 value is already
complete in a single reference position.

The [verifier](../crates/kagari-bytecode/src/verify/operands.rs) preserves
the applied type of each original outgoing reference via an exact typed
local. A join can have different writers. The
[installed frame](../crates/kagari-bytecode/src/verify/frame.rs) retains
Compact coordinates for narrow values, cursors and boundary operations.
It reserves the additional scalar and root spans after those positions.
For an expanded local, the original reference position is empty outside
a checked heap or C transfer. No duplicate value or second body can
be selected. The outgoing area takes the maximum required capacity per
position across its writers and clears any unused roots on overwrite.
Derived offsets are bounded by admission of the complete stack footprint.
They do not change the 16-bit wire selectors.

[VM operations](../crates/kagari-runtime/src/vm/frame.rs) stage and
copy whole values. [P0-R2](native-execution-architecture-design.md#p0-r2-vm-frame-transfers)
records the full VM span beside the Compact span at installation.
An admitted child starts above the entire component area. For each
argument a managed cell goes to the ordinary window. A vacant cell
with a component destination transfers its staged span directly.
Clear both outgoing root ranges after the last copy. The caller's
component locals between those ranges remain live. Ordinary narrow
windows retain their overlap. A successful return commits before
dropping the child or its lease. A mismatched installation converts
only after actual target selection. A storage read, host argument,
machine result or completed await enters through a [checked conversion](../crates/kagari-runtime/src/vm/frame/boundary.rs).
An installed contiguous scalar run can go straight to a compatible
field, array or sealed Buffer codec. The same checked transfer serves
machine callbacks. A vacant slot still traps. A destructive Buffer move
has no exit poll, and a read publishes its components only after its
exit poll. Other heap operations retain their checked conversion.
A materialization charges all nested tails before the first allocation.
No collection intervenes between supplying an inner edge and publishing
its owner. Liveness, parked references and watches use the same logical
local mask. Saving an inactive position never retains a stale edge.
Debug reads reconstruct a rooted value on request. They may allocate.

### Frames, calls and returns

An execution component is one independently held scalar or managed word.
Keep the two existing banks. Do not widen every local, argument or array
element to the largest supported value. The portable
[ResultSlot](../crates/kagari-bytecode/src/word.rs) names one logical
result. [Returned](../crates/kagari-runtime/src/vm.rs) carries Unit,
one scalar or one canonical reference. A compatible synchronous handoff
can use [Reply::Components](../crates/kagari-runtime/src/vm/call.rs#L19).
Keep the group through calls, branch joins and spills where supported.
A parked VM frame holds its complete canonical value, including any
mapped component spans.

For instance, a native caller of `find` can reserve two scalar slots at
`s` and `s + 1`. The callee writes the tag and payload for `Some`, or
the tag and a cleared inactive word for `None`. The verifier rejects
an attempt to read `s + 1` as an independent local. A successful tag
test permits an ordinary typed payload projection.

Use one logical destination with a checked mapping to consecutive spans
in each required bank. Derive component offsets once from the applied type
and frame plan. Keep compact single-word forms. Give grouped operands an
unambiguous logical start and type in Compact wherever the existing
operand and verified type environment do not suffice. The verifier checks
matching component types, initialized inputs, allowed overlap, widths and
destinations along every edge. Reject a branch or projection into the
middle of a group, partial definitions, forged tags and undersized windows.
Serialized data cannot supply trusted host pointers, target offsets or GC
maps. Derive physical spans for the actual target after verification.

For a call returning `Result<i64, Player>`:

1. Evaluate each source once, left to right, into protected argument
   windows. Validate effects, access, storage limits and the selected
   signature before transferring ownership. Protect last-use arguments
   across admission and reentry.
2. Reserve the caller's result space. An `Ok(7)` supplies the success
   tag, 7 and a cleared root. An `Err(p)` supplies the failure tag, an
   initialized inactive scalar and the live reference to `p`.
   The execution status for either result is success. A trap, cancellation
   or pending suspension cannot be encoded as a script `Err`.
3. Stage all fallible conversions and protect the new roots before
   overwriting an aliased source. Commit the complete group with no
   intervening observation or collection. Retire surplus outgoing roots
   and the callee only after the result is protected. On failure unwind
   the uncommitted group, preserving prior observable stores and effects.
4. Test the tag before projecting a payload. If the caller only uses the
   success value, native SSA can remove dead components after proving that
   no exceptional path, safepoint or debug recovery still needs them.

Closed calls use the prepared spans. Shared generic bodies receive the
checked application through the existing type environment. Use offsets
and a caller-owned result area for a dynamic shape. Resolve the layout at
application preparation, outside the element loop. No per-call descriptor
allocation or mandatory cloning of every generic body. Keep roots in
registered storage and reacquire bank bases after growth. An indirect
result need not allocate a GC object.

Preserve the [checked entry boundary](native-execution-architecture-design.md#entry-and-private-calls)
for interpreter, Rust, retained and cross-backend transfers. Use a protected
caller-owned result area plus execution status for wide results there.
Private native calls can pass components directly when the exact signatures,
stack budget and root maps agree. Test surviving calls on Windows x64 and
macOS arm64. Use a result area when returns would spill or a private ABI
cannot carry the group. Do not assume Cranelift Fast, LLVM fastcc and
platform C returns are interchangeable.

### Result propagation and adapters

`Result` has no hidden error origin. Preserve the
[propagation protocols](spec/builtins.md#propagation-protocols).
For example, forwarding `Err(e)` from `Result<i32, E>` into
`Result<i64, E>` may change the carrier even when the error type is
unchanged. Reuse a representation only when the error encoding and
ownership match. Otherwise project the error and build the destination
shape. Run a required conversion once on failure. Preserve its effects
and trap location. Custom carriers and explicit calls keep their selected
methods. Explicit backtrace capture remains separate.

Native, Host, reflection and debugger adapters expose the applied type
and active fields. Validate the declared schema, access, owner, generation
and active variant before conversion. Preserve logical DTO depth and
cycles without double-counting a directly represented edge. A Native
borrow or caller view cannot outlive its protected scope. Rust state
stays outside the script heap. Any explicit interface box, conversion
allocation or retained root has its own measured cost and owner.
Keep the existing registration boundary and library-owned collections.

### Storage, lifetime and updates

Use owner-specific layouts for fields, captured and parked values, arrays
and [Buffer](architecture/runtime.md#arrays-buffers-and-guards). Keep
scalar data and traceable words disjoint. Derive scalar stride, reference
stride and alignment per owner. Prefer fixed reference offsets with
cleared inactive words so ordinary scanning suffices. Element storage
may pack a tag more tightly than a call. Compare packed and aligned
layouts including padding, page classes, decoding and copy cost.

A vacant Buffer slot and an initialized `None` must remain distinguishable
even for a zero-length scalar span or an element with only inactive roots.
Preserve the existing element-kind rules for initialization and vacant
reads. Where required use owner-side occupancy metadata and charge its
space. Validate bounds, guards, quota and all affected spans before a
bulk edit. Handle self-overlap in both banks, clear vacated edges and
preserve aliasing on repeat. Keep partially initialized owners private,
trace only initialized edges, and release their roots on all exits.
A failed grow leaves the old storage and revision usable.

[Heap accounting](spec/runtime.md#collection-pressure-and-failure) charges
actual backing and remaining allocations. Removing a wrapper can change
collection points and required quota. Do not hide storage in uncharged
scratch space. Bound frame and stack growth. Publish all live edges at
calls, collection, reentry and suspension, including the caller's pending
result. Retain cooperative cancellation even when allocation or a helper
disappears. No new GC algorithm or per-value metadata allocation.

For [compatible updates](spec/module-activation.md#compatible-declaration-changes),
preserve the installed storage contract of every surviving application.
An old object can outlive its creating code. Use installation-owned
immutable layout metadata with leases for still-reachable owners. Do not
pin entire retired images solely for a layout. Compare by canonical
declaration correspondence, type arguments, component encoding and
trace plan, independently of local numbering. Admit new applications of
unchanged definitions. Reject incompatible persistent layouts before
publication. Preserve the prior image and state on failure.

For example, an old `Vec<Option<i64>>` can be read by a newly published
method. The successor must use the installed element stride and encoding
even if it could generate a different private return sequence. Changing
that stride requires a fresh installation. A new `Vec<NewPlayer>` may
receive its first layout without changing the old one.

A retained closure or Future keeps its selected body and type environment.
An ordinary inner call still selects the current implementation. If only
the private call convention differs, use the checked entry with the
declared result shape. Invalidate dependent native code when its proof
changes. Bind target width, layout policy, verified input, entry contract
and dependencies into affected cache and AOT identities. Discard stale
unpublished products. No per-field epoch checks or routine version bump.

## Value transfer consolidation

**Six focused cuts implemented and checked locally.** This refines [selection](#selection-algorithm)
for [steps 24–28](implementation-roadmap.md#value-layout-and-allocation).
It neither changes the language nor reopens the Range migration. The
[paired audit](performance-baseline.md#value-transfer-audit-after-the-range-migration)
separates three costs: representation at rest, transport between operations
and work still performed by the program. Optimize the first two at their
owners. Do not require callers to inline methods or bypass `IndexSet`.

Consider reading `PlayerId { bits: u64 }` from a prefilled Vec, incrementing
its bits and replacing the element. The element already fits inline. A
fixed Array can pass the bits through machine SSA, but a sealed Product
Buffer call currently [declines primitive selection](../crates/kagari-runtime/src/code/compiled.rs)
and [crosses Runtime](../crates/kagari-runtime/src/vm/jit/call.rs) even with
components. The observed 2,048 extra crossings in 1,024 updates cost **no
managed allocations**. Conversely, reading a zero-stride `RangeFull`
allocated per element. Neither widening slots nor packing the heap more
tightly fixes both. The goal is to keep a complete snapshot in an existing
usable representation until a real consumer requires conversion.

### Decision owners

| Question | Authority and lifetime | Remove or avoid |
| --- | --- | --- |
| What value is this? | Exec [Applications](../crates/kagari-exec/src/layout/logical.rs) in dependency order: exact application, inhabited cases, ordered child edges, scalar domains and demand. Use the verified operand and active case to select a path. | No second type index, flattened program-wide leaf table or source-only proof. |
| Where is it stored? | Installed owner layout, including the [Product recipe](../crates/kagari-exec/src/layout/storage/product.rs), offsets, stride and the owner's occupancy rule. Surviving storage keeps its installed encoding. | Do not recover nominal identity from offsets, stride, pointer equality or erased single-child recipes. |
| What can move together? | Derive the bounded root-free scalar projection from existing child rows once for an eligible application. Feed [VM layouts](../crates/kagari-exec/src/layout/frame.rs) and [native carriers](../crates/kagari-exec/src/layout/transport.rs) separately. At an actual storage use pair the ordered components with the recipe for that exact application. | Replace independent direct-field tests as their consumers migrate. No new persistent IR, heap descriptor per value or recursive per-element discovery. |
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

#### Coordinate changes before enabling new shapes

1. **Construction is not storage.** [Nested construction](../crates/kagari-runtime/src/vm/frame.rs)
   and [managed conversion](../crates/kagari-runtime/src/vm/frame/value.rs)
   previously shared `Field.tail`. For `P { empty: Empty, p: Point, bits: u64 }`
   with a two-scalar point, Compact takes two reference arguments and
   one scalar. The component span has three scalars. With both children
   inline the managed struct also has three scalars, but no child edges.
   Keep the verified constructor bank indices (including the empty argument)
   and component ranges distinct. Bind conversion from existing
   [StructStorage and StoredField](../crates/kagari-bytecode/src/verify/layout.rs),
   not a second inferred tail. Charge, pack, validate and unpack the inline
   spans in the owner; recurse and charge a child only for a physical
   managed edge. Keep the ordinary mapping when no field changes carrier.
   Move this binding into the Bytecode preparation that knows both views;
   Exec must not depend on Bytecode. Keep a shape managed until construction,
   projection, VM and machine adapters agree. The example tests correct
   fallback too; erasing an empty subtree cannot renumber fields.
2. **Transport is not storage eligibility.** At step 24, before
   [group binding](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
   retires a reference, intersect the candidate with the operation's actual
   consumers. `Array<TaggedPoint>` with `point: Point, tag: i32` fits three
   words but its recipe is not flat. Unlike `Wrap<Point>`, it fails the
   [current projection](../crates/kagari-bytecode/src/native/jit/managed.rs)
   prerequisite for grouped load/store. Keep the original connected uses
   if any required codec, literal, repeat, projection or recovery cannot
   consume the mapping. Never discover this via a failed `expect` after
   rewriting. The Buffer helper can have different capabilities from direct
   lowering. Step 25 measures storage; it does not supply missing safety
   conditions for step 24.

### Handoffs and observation

Apply [split-value rules](#when-can-a-value-stay-split) to the complete
producer-to-consumer path, including copies, joins, true calls and failures.
Use the following distinctions in existing selectors, **not** a new runtime
discriminant on every local:

- **No payload.** Only erase a proved initialized, inhabited, root-free
  product with no component words when all uses can preserve that fact.
  Retain evaluation, constructors' effects, receiver/index checks, presence,
  call polls and original error sites. A successful empty read is still a
  definition. A zero stride alone says nothing about Unit words, Never,
  vacancy, null, an unwritten destination or a call with no result. Start
  with local producer/consumer chains. Keep the checked representation
  across unsupported calls, joins, watches or suspension. No shared dummy
  object, new marker or `ScalarGroup::Zero`.
- **Existing direct word, span or group.** Keep legal immediate encodings
  first. For small nested scalar products use the same projection for
  construction, member access, snapshots, replacement, argument and return
  placement and element codecs. Apply the coordinate changes above before
  relaxing either selector. Keep the current three-word limits and distinct
  VM and native root budgets.
- **Private definitions.** Wider values can remain in existing native SSA
  while every observer and exceptional edge is covered. Do not expand all
  VM homes or force a new wide ABI to optimize `Particle`. At an unsupported
  real call, escape, parked frame or external adapter, keep the checked
  representation at its original legal materialization point. Do not sink
  a required allocation past another fault or observable effect.

Prepare the whole destination before publication. Keep old and incoming
roots traced across admission, callbacks, collection and reentry. Reacquire
bases after growth or collection. Preserve charge-before-pack, barriers,
Host retention, parking and cleanup on every exit. Commit the complete
result, clear inactive positions and retire inputs once in the order of
[the owning boundary](#frames-calls-and-returns). Execution status, tag,
result marker and initialization are separate. A missing optimization proof
keeps the original checked route **before entry**; bad dynamic input still
fails. Only a pre-commit miss with valid original state can resume the
original operation. Never rerun earlier calls, committed mutations or polls.

The ordinary [VM pack boundary](../crates/kagari-runtime/src/vm/frame/boundary.rs)
preflights the complete charge. Running and parked watches currently call
`pack` after admission (the [GC review](gc-implementation-redteam-review.md) M3).
Preserve each observer's error order. In particular, [parked watches](../crates/kagari-runtime/src/vm/parking.rs)
can lack a watch-only edge filtered by Host policy. Determine the active
case and availability of its required edges **before** heap admission:
return `UNAVAILABLE` for that missing edge even under exhausted quota;
do not demand inactive roots. Keep live-watch access and retention checks.
Before expanding observed shapes, have each watch owner publish its legal
root set, preflight under bounded heap and pending sweep, then obtain
fresh words from the protected source for noncollecting pack. If that owner
cannot safely poll, do not enable the new placement there. Do not insert a
poll inside recursive pack or while borrowing a parked chain. Test a budget
that fits only the child and a recoverable sweep with enough total space.

For `Vec::from_fn` trace closure result creation, return, adaptation,
argument staging and Buffer consumption separately at 0, 128 and 1,024.
Locate the charged allocation and the first incompatible edge before
changing a carrier. If supported, return into protected caller positions,
then let the checked consumer read the completed value. Never lend a
Buffer address to the callback. A callback may trap, reenter or collect.
Retain selected closure body, captures, provider and environment, but
resolve ordinary inner calls against the current installation. Preserve
named-function and erased entries. Convert with the producing lease live
when the actual destination differs. Invalidate dependent native products
and discard stale artifacts under [existing update rules](#storage-lifetime-and-updates).

A [CallClosure](spec/bytecode.md) result destination is not the selected
callee ABI. [Group assignment](../crates/kagari-bytecode/src/verify/groups/assign.rs)
binds eligible Product destinations independently of the selected target.
[Dynamic exports](../crates/kagari-bytecode/src/native/jit/dispatch.rs)
use managed results. Use the existing call action and checked conversion
when the supplier has a different placement. A successful [reference reply](../crates/kagari-runtime/src/vm/jit.rs)
does not write the scalar result area. Require every route to populate the
same complete destination or keep the managed site. Only admit a direct
component return for a proven matching entry and all its ingress paths.
Test a retained zero-capture closure and a named function value at one site
with expansion off: update the named implementation and remove the new
address-taking expression. Check actual returned fields from the retained
body versus the current named target, including a dispatch miss.

Likewise, diagnose the two `Some(PlayerId)` extreme-value expressions
before broadening any enum selection. Where a proven nested projection can
use an existing tag plus payload, preserve the installed ordinal order,
all 64 bits including zero and MAX, inactive clearing and `None` distinct
from a hole. A nominal wrapper supplies no new niche. Leave the shared
`WideEnum::integer` storage predicate unchanged. `GetEnumPayloadRef`
previously assumed two words for a non-root group; `PlayerId` needs one,
not the enclosing tag. Bind the variant's actual slice and the exact
application's managed conversion together. `Some(PlayerId)` has a child
edge where `Some(u64)` has scalar data. A [bare wide codec](../crates/kagari-runtime/src/vm/aggregate/value.rs)
or group marker cannot reconstruct that edge. Keep managed fallback until
both directions work, including Host return and adjacent live words.
If a surviving wide or indirect call needs a new convention, stop and
bring the measured edge
back to this plan rather than adding a second calling convention here.

### Installed element access

Keep two origins: a verified fixed Array operation and a call to a sealed,
actually installed Buffer provider. At linking retain the exact application,
checked owner recipe and allowed operation. Select direct Buffer **read or
write only** for a matching root-free grouped window, valid result and
direct heap access. Extend the existing [installed operation and Product
transfer](../crates/kagari-exec/src/jit.rs) path, referencing the bound recipe
through its owner, not `ArrayKind::Product` alone. Check the origin, effect,
window and component correspondence in the shared graph. Preserve the
original call PC, target dependencies, poll, recovery and retirement. Do
not relabel it as a fixed-array instruction or use Array recovery for a
Native miss. Constructors, shift/insert, bulk movement, root conversions
and unsupported backends retain their respective checked paths.

Specifically keep `Primitive` as the call-window consumer. Use an installed
read/write carrying a reference to the recipe in the existing installation
scope; derive the field transfer from `CallArgs` and `JitSlot` at lowering,
not a duplicate vector of SSA operands. Check `Action::BufferGroup` against
one receiver and scalar index plus either a matching root-free group result
or its staged scalar suffix and Unit result. Recover deferred roots and the
actual remapped scalar base, not just Compact argument offsets. Treat a
certified read as indexed `Local` and write as indexed `Store` only with
terminal faults and no Runtime admission. The [general entry](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
must still issue the original banked call; [the helper](../crates/kagari-runtime/src/vm/jit/call.rs)
requires a live receiver window, not a scalar-only snapshot. Keep poll
ownership on the selected route. If the installed path cannot represent
the required read exit check before publication, keep the helper in that
mode. Do not infer installed authority in offline code from an import name.

Share the field load/store loop in [physical access](../crates/kagari-codegen/src/compact/physical/access.rs),
not the initialization policy. Match the independent [heap implementation](../crates/kagari-runtime/src/heap/storage/arrays.rs):

1. Evaluate once, left to right. Keep the receiver rooted. Check the full
   unsigned index before narrowing, unless the existing bounds proof
   covers it. Out of bounds reports `ArrayIndexOutOfBounds`. A fixed
   published Array is full. For a Buffer, `InRange` saves a comparison,
   **not** the physical capacity needed to find the bitmap. Use the exact
   capacity of this receiver or load it, never Vec length or a lower bound.
2. From the admitted allocation, payload starts at `PRODUCT_DATA`; the
   Buffer bitmap starts after `capacity * stride` bytes. Use checked target
   offsets, `index / 8` and bit `index % 8` even at stride zero. No data
   access for an empty payload. Test presence before decoding; an in-range
   hole is a Script trap at the call, not a stale handle or quota failure.
   Preserve access errors before any required wrapper allocation. A read
   stages the complete result through its required exit poll before publish.
3. For writes prepare every input and all checks before mutation. Preserve
   width, signedness and floating bits. Write the complete payload and set
   presence last, preserving adjacent bits. No failure, call, poll or
   collection between first store and commit, no destructive exit poll or
   miss afterwards. Never carry interior addresses across a transition.

`Vec` remains Script: length, bounds, Guard, revision, growth and failed
edits stay there. Keep calls to user `Index`, `IndexSet` and `RangeBounds`.
Two reads can observe different mutations. The matching `set`/indexed and
base/explicit update controls give no basis for a syntax rewrite. Reassess
residual Std calls only after measuring the same workload on the new path.

### Residual VM work

Use the final [verified flow](../crates/kagari-bytecode/src/verify/frame.rs)
to answer four independent questions. Does a staged source need a layout
exemplar? Does any input, writer, return, watch, root or boundary need
positions? Does any instruction need a component access lookup? Can the
child overlap the ordinary window without overwriting live spans or staging?
Resolve exemplar references to the existing layout before dropping any
home used only for that purpose. Preserve exact offsets, maximum outgoing
capacity over all writers, root clearing, stack admission and both VM and
native coordinates. Omit empty access lookups independently of storage.
Drop a component frame only when **all** its remaining roles disappear.
Do not infer overlap from zero access sites. Keep private counted-loop
bindings, original PCs and cancellation. Do not attribute ordinary same-image
calls to reload conversion: profile projection, argument copies, frame entry
and return separately; use the existing same-image proof where applicable.

Do not introduce per-site overlap for mapped callers. [Call admission](../crates/kagari-runtime/src/vm/call.rs)
and [parking](../crates/kagari-runtime/src/vm/parking.rs) depend on the
same contiguous frame geometry. Preserve it through capture, restore and
unwind. Test an async parent with dead component locals but nonempty outgoing
space whose child suspends again. Only a fully unmapped caller regains the
ordinary overlap policy in this proposal.

Across images the current argument and return paths can recursively compare
layouts. Two N-case enums with the same shared inner application in every
outer case fit three words but naive equality can visit N² cases. Do not
extend that scan to a new fast path. Check the actual binding's compatible
application and encoding at preparation where available, visiting each
reachable application pair once with cancellation and bounded scratch.
Reuse only for that binding's lifetime. Do not precompute all image pairs,
pin retired code or assume equal widths imply compatibility. For dynamic
pairs without that proof retain the checked conversion at selection; do not
force extra boxing merely to avoid comparison. Measure the retained-call
control separately before changing existing dynamic comparisons.

### Implementation cuts and rejection tests

These are buildable cuts within the roadmap, not a bypass of earlier
scale, verifier or execution dependencies. Carry each change through its
consumers together. Delete displaced predicates, copies and temporary
instrumentation with their last use. Unsupported routes remain real controls.

| Step | Replacement and dependency | Gate before proceeding |
| --- | --- | --- |
| 24 · establish ownership | Freeze the paired workloads, actual routes and first materialization sites. Map existing producer, conversion and last observer; use temporary diagnostics outside timings. | Match results, final state, original faults, allocation sites and crossing counts. Separate callback, enum, wide, nested and empty cases. An unknown site is not permission for a speculative fix. |
| 24 · complete small transfers | Bind construction and managed conversion first; gate group consumers before enabling nested shapes. Elide proved empty chains independently of nonempty groups. | Remove per-step wrappers on local `Wrap<Point>` and the empty control below. Check a managed round trip through an ungrouped entry, stripped three-word `TaggedPoint` Array get/set, different nominal types, Unit, repeated empty DAG, non-expanded calls and over-budget `Segment`. |
| 25–26 · verify storage and lifetime | Measure surviving temporary and retained costs with the existing storage. Reuse checked storage facts only for their lifetime. No new heap format or collector. | Compare independent field values and occupied slots, 128/129 growth, retained bytes, quota/trap order, forced GC, aliased replacement and failed growth. Keep charged wide, mixed and escaped controls. |
| 27 · specialize residual VM work | Remove exemplar-only storage and empty dispatch work where proved. Preserve mapped staging, checked return and actual target conversion. | Inspect `manual` and `sweep` independently; count access probes, extents, copies and frames, not just installed homes. Exercise another same-type staged local, mixed writers, debugger, parked roots, depth failure and cancellation. |
| 28 · direct installed access | Migrate eligible Product Buffer calls through installation, graph validation and shared physical lowering, then narrow the old blanket refusal. | Target zero incremental **element** helpers for the eligible persistent `PlayerId` Buffer and Vec loop, not zero Script calls. Check Array and raw controls, capacity ≠ length, 0/7/8/last, holes, release/reuse, huge index, overlap, polls and forced fallback. |
| 28 · close measured handoffs | Recheck callback, optional and wide paths after the shared changes. Remove only demonstrated residual conversions within existing placements. | Compare allocation slopes, private calls and code size with expansion on/off, current and retained providers, callback failure after prior effects, zero/MAX and inactive payloads. Publish remaining misses by edge, not a blanket zero-allocation claim. |

Two controls prevent false acceptance:

- In stripped Compact, read a **published fixed Array of empty products**
  with a dynamic index into a dead, unwatched local. Require no per-read
  wrapper and the original out-of-bounds trap on VM and native. This can
  retain the access without a result carrier. Separately rerun the original
  generic `RangeBounds<i32>` Full Array/Vec reads and Vec fill at 128 and
  after growth. Report the first blocking call or observation, allocation
  slope and general Native calls for each. Local success cannot close a
  remaining 16 B/item regression. The grouped Buffer fast path does not
  transport zero words; use the checked path for those calls.
- Keep the symmetric `PlayerId` timing loop. A different permutation can
  still restore every slot and return 67199. Outside timing, run just the
  first three increments on fresh storage. Read through an independent
  checked path: only slots 0, 37 and 74 changed, to 1, 38 and 75. Also
  verify a successful write followed by a vacant read traps at the second
  call with the first edit intact. Require actual installed execution and
  identify helper sites, not just an aggregate count or a VM fallback.

At every affected cut compare source and independently verified stripped
Compact, including malformed or mismatched origins at the owning boundary.
Exercise both VM and actual native entry, fallback and existing LLVM/AOT
consumers as affected. Keep independent expected values and trap locations;
never derive both oracle and lowering from the projection. Use matched
builds and warmups, count work outside timings, report preparation time,
peak memory, frame/code growth and individual regressions. If diagnostic
and timed builds select different routes, report them separately. Do not
use one route's work counts to explain another's elapsed time. Reuse the
[measurement controls](#measurement-gates) and [baseline](performance-baseline.md#value-transfer-audit-after-the-range-migration).
A missed gate requires diagnosis before further optimization. Sample focused
local tests and run repository implementation checks; reserve exhaustive
backend/platform matrices for CI and integration for step 30.

#### Cut 1: observed materialization sites

At `77ba8b320`, reloaded the [audit inputs](performance-baseline.md#value-transfer-audit-after-the-range-migration)
and VL5 stripped products on the same Windows machine and toolchain.
Instrumented temporary Runtime, Stdlib, driver and Cranelift wrapper builds
(opt-level 0, 64 codegen units, cached compiler dependencies, work features,
serial processes) identified successful constructor reservations, ordinary
charges, fallback effects, machine return roots and Buffer inputs. Match
by operation and original word within the producer, not global SSA IDs.
Compare ordinary charges plus inline bitmap counts with invocation totals;
leaf reservations are already ordinary charges. No timing inference. All 99
observations matched values or expected errors and actual engines, including
JIT with call expansion disabled. None collected, so within-call root identity
was comparable. Seventeen matched rows per engine reproduced the previous
work counts. No stress, offline or reload inference from this diagnostic.

- `Vec::from_fn` at 1,024: the callback's `MakeStruct` produced 1,024
  32-byte Range roots (999 bitmap, 17 successful leaf, 8 effect). Each
  machine `ReturnRef` supplied that same root to the builder's ordinary
  Buffer write. `CallClosure` and its private arms used root results, not
  group destinations. No return adapter allocation. The fixed extra 16 B
  versus push is the closure. With only the final read guarded at zero,
  JIT charged 4/96 B, 132/5,232 B and 1,028/41,184 B at 0/128/1,024;
  VM charged 4/96 B, 4/1,136 B and 4/8,416 B. The original unguarded
  zero case underflows at `n - 1`.
- In `storage`, each zero/MAX `MakeStruct` produced a 16 B ID and
  `MakeEnum` a 16 B wrapper containing that edge. `unwrap` returned the
  same child. Neither `None` nor `unwrap` caused the difference. The VM
  used components. Preserve the original checks at both 128 and 129.
- In `nested` the outer `Wrap` constructor alone charged 32 B initially
  and per iteration on both engines. In `advance`, VM `ArrayGetRef` and
  `MakeStruct` each charged 64 B per iteration; the JIT loop used seven
  private SSA components. Wide Vec stores construct before the Script
  call and reads materialize at Buffer return. Keep those real-call costs
  separate from private SSA and do not widen the general ABI.
- A dynamic dead read from a published empty Array charged 16 B at
  `ArrayGetRef` on success and nothing on bounds failure (128 and MAX).
  A later valid call still returned 42. The [transfer controls](../crates/kagari/tests/fixtures/measurements/value-transfers.kgr)
  keep observable witnesses separate from the temporary trace.

#### Cut 2: small transfers

Bind nonempty, at most three-word scalar Product children in application
order before sharing the table. Require a complete matching inline struct
tail. Keep constructor positions distinct from component offsets and use
separate managed-field and component projections. Non-flat Array recipes,
unsupported repeats and real edges keep their original consumers. Dead
zero-word fixed Array reads use verified after-site liveness only without
debugger locals; retain the original checked access on both engines.

The [transfer test](../crates/kagari/tests/compact_composition/products.rs)
ran on stripped Std, VM and actual eager JIT with the audit work features.
`nested(0/1024)` charged 0 objects/bytes on both, versus 1/1,025 objects
in the earlier control. The 1,024-step case runs under a zero heap budget.
After initialization, `discard` charged zero on both, still one JIT effect
helper. Full generic calls are not covered by this elimination. The
three-word non-flat Array returned the expected fields, not an allocation
win (VM 1/48 B, JIT 11/368 B). The callback still charged 1,028 objects
on JIT at 1,024. No throughput claim.

Review required Watch preflight before enabling these shapes. Running and
parked observers now check active edges and whole-value charge, poll with
their own protected roots and reload before packing. Focused Bytecode and
Runtime checks covered independent group projection, dead versus observed
reads, missing Host edges, bounded sweep and partial-budget failure. Local
SDK product scenarios, structure, formatting and workspace Clippy are the
checkpoint controls; exhaustive platforms and feature coverage remain CI.

#### Cut 3: storage and lifetime controls

The stripped transfer scenario now grows 128 nested snapshots to 129 via
an alias with a saved pre-replacement value. The read-only oracle checks
all 129 coordinate pairs, length and capacity before and after an oversized
reserve fails under 4,096 B. Review separated that oracle from initialization
so a cleared Vec cannot repair itself. The 10-slot Buffer commits a write
before a hole or MAX-index fault, crosses bitmap bits 7/8, releases and
reuses a slot and checks its neighbor. Both routes observed VM and actual
JIT separately and asserted completed stress collections. Three Runtime
heap controls checked exact backing charges, overlapping occupancy and
repeated empty products. Local formatting, structure and workspace Clippy
passed. No storage, collector or ABI change.

At `f41a77020`, using the Windows audit work build and cached stripped
inputs (serial, warmed 17th invocation, no observed collection), generic
Full Array and Vec reads still charged 128/2,048 B, and Vec after growth
129/2,064 B on both engines. Full Vec fill still made 129 general Native
calls. VL5 `storage(128/129)` charged 278/46,072 B and 280/46,200 B on VM,
282/46,136 B and 284/46,264 B on JIT. `advance(1024)` retained the
2,053 versus 4 object gap; the original nested control now charged zero
on both engines. These are invocation costs, not retained bytes. They do
not justify changing heap layout. Keep the generic empty and wide call
edges open; do not extrapolate from the dead read.

#### Cut 4: residual frames

Use the existing post-iteration operand scan. Only when no component input,
remaining writer (including hidden writes) or staged component source exists
can the whole VM mapping disappear. Verified reads require a definition;
watched lifetimes cannot enter the private iteration rewrite. Mixed bodies
keep their layout exemplars and existing geometry. Build access ranks only
through the last actual conversion, including no ranks for a parameter-only
mapping. No new call convention, per-site overlap or persistent liveness map.

Temporary link observation of the stripped fixed SDK controls showed the
installed counted paths now omit `manual` and `sweep` component frames
(ordinary VM extents 4/12 and 10/30 roots/scalars). Both had zero remaining
staged component words. Prior `sweep` had 32 scalar positions. Preparations
without the iteration proof retained the ordinary mappings and two-word
stage. This removes the component rank probe, not the ordinary dispatch
check or the real calls. Review isolated the writer-only case from staging
and the empty rank table from frame elimination in the source-free iteration
controls. Retain the mixed-window, nested await and stripped range tests.

#### Cut 5: installed Product access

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

Windows audit work features and cached test profile, serial warmed calls
on the original stripped dynamic workload: both wrapped Buffer and Vec
at 0/1,024 steps returned 127/67,199 with **zero** JIT helpers, private
calls and managed allocations. In a same-build diagnostic control restoring
only those verified calls with identical SSA operands and homes, helpers
were 2/2,050, and Vec private calls 2/3,074. Rechecked after the receiver
restriction. Raw controls still had no helpers. `updates(1024)` retained
four setup helpers, not a per-element crossing. No interpreter entry in
these JIT samples. The SDK callback still passed a managed result to each
write. These are call counts, not a per-helper speed estimate.

Focused graph, Runtime binding and Cranelift controls covered origin edits,
capacity with proven bounds, zero stride with Unit words, bitmap neighbors,
terminal faults and banked replay. Stripped SDK product, reload, Buffer and
cancellation cases passed locally, as did structural checks, formatting and
workspace Clippy. LLVM compiled; no platform or offline execution claim.

#### Cut 6: callback and enum results

[Group discovery](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
keeps explicit closure arguments in their declared banks. Only a generated
zero-capture body with a directly constructed small Product at every return
can supply components. A grouped caller can receive a managed result via
Runtime; private dispatch and expansion require matching representations.
A root is not a one-word group. The adopted interface leaf directory does
not prove the reply convention. Restrict indirect leaf calls there to Unit
and scalar results; use Runtime for roots and groups until there is a proof.
This can cost an extra dispatch even for matching implementations.

[Transport](../crates/kagari-exec/src/layout/transport.rs) admits one empty
case and a direct single-word i64/u64 Product in either ordinal order.
Use two words, tag and bits, and project just the child. No change to
`WideEnum::integer`, persistent niches or array storage. A managed return
preflights the child and wrapper together and uses the supplier's epoch.
VM and machine decoding share [enum tail checks](../crates/kagari-runtime/src/heap/storage.rs);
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
escaping return keeps the managed path. The [stripped controls](../crates/kagari/tests/compact_composition/products.rs)
now see -1 on JIT and 1/2/3 on VM. VM already carries components to static
publication; its first real charge is later. The quota covers actual
storage, not a synthetic charge for every logical value.

The same tests check a rewritten wrong variant at the original payload PC,
zero/MAX under zero quota, callback panic on the third element without
replay, and a retained generated closure and named value at one call site
across publication and GC. The retained body keeps its old constant, calls
the updated helper, and differs from both the latest named implementation
and a newly created closure. The update removes the named address expression.
Local checks included expansion disabled, cancellation enabled separately,
owner-level layout, conversion, heap, projection and machine-call tests,
fixture formatting, structural checks, Rust formatting and workspace Clippy.
The [work comparison](performance-baseline.md#value-transfer-consolidation-results)
uses actual machine entries, not merely successful projection.

**Design review disposition.** Independent review and cross-checks moved
storage conversion and consumer admission ahead of group rewriting, kept
mapped frame geometry fixed and separated callback selection from result
publication. The asymmetric index and unavailable parked watch are controls,
not reported runtime failures. Generic empty calls, non-flat Array access,
wide VM values and cross-call materialization, dynamic cross-image comparison
and cancellation-enabled direct reads remain outside these wins. No new
portable format, public ABI or wider placement. Full CI and offline execution
remain separate from this local sample.

### Mechanisms borrowed and limits

- [Swift 6.0.3 type layout](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst#L29-L45)
  separates size, alignment and stride. Keep that distinction, not Swift's
  padding rules or a claim that stride defines parameter passing.
- [CoreCLR 9.0.0 return buffers](https://github.com/dotnet/runtime/blob/v9.0.0/docs/design/coreclr/botr/clr-abi.md#L101-L107)
  distinguish result ownership and barrier assumptions. The cited optimization
  is marked disabled. Use Kagari's protected caller positions, not a borrowed
  heap slot or a new platform ABI.
- [OpenJDK 25+36 C2 scalar replacement](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/share/opto/macro.cpp#L871-L894)
  backs out incomplete safepoint reconstruction. Require full observer
  coverage up front; Kagari does not have JVM deoptimization or need to
  build it for this change.

## Delivery sequence

No VL step has passed production acceptance. Follow the [single-machine
execution order](native-execution-architecture-design.md#na05-execution-order).
Retain the earlier surviving-call, binding, VL1, integer iteration and
VL2 controls, including calls with expansion disabled. P0-2 separated
logical derivation, transport and storage. The
[Route B range proof](native-runtime-workloads-plan.md#w2-route-b-integration)
uses the verified direct conversions and pulls before frame placement.
[VL2 map pulls](#layout-consistency-review-2026-12-17) retain a managed
native fallback across surviving direct and erased calls. VL3 with W5
belongs to P2c. Measure remaining VL4 storage costs in P2d.

Keep layout eligibility, executable transport and temporary elimination
separate. A missing binding proof keeps the fallback. A missing analysis
belongs at the [proof owner](native-execution-architecture-design.md#semantic-facts-and-proof-ownership).
VL2 may change checked operand or entry contracts where the value
cannot cross a real call. It does not require a second executable IR
or an SSA section. Record each change at the affected owner.

### Layout consistency review (2026-12-17)

**P0-2 decision.** The verified image now owns an
[applied logical table](../crates/kagari-exec/src/layout/logical.rs).
It indexes exact substituted types. Every component records its type,
position in both banks and demand. Tuples sum demands. Enum alternatives
start at the same logical payload position and take the maximum demand
among inhabited alternatives. A projection selects a case and field,
then descends into the child's table. An impossible case admits no read.
Recursive and depth-limited edges terminate in a typed indirection.
A bounded cardinality is independent of the root and word counts.

For example, both alternatives of `Result<Player, Enemy>` start at root
zero. In `(Player, Enemy)` the second field starts at root one.
`Option<(Player, Enemy)>` activates both for Some and neither for None.
A tag check still precedes reading the selected payload, even after a
join. A successful transport needs a complete encoding and a binding.
The first example lacks a two-reference-alternative recipe. The tuple
needs two independent roots. Neither loses its logical fields.
`(Player, i32, i32)` fits three words but has no current mixed carrier.
Four scalar fields exceed the word budget. No new carriers were added.

The [native choice](../crates/kagari-exec/src/layout/transport.rs) uses
these fields, then [placement](../crates/kagari-bytecode/src/verify/groups.rs)
checks the bound uses and the entire frame. Independently,
[managed tail plans](../crates/kagari-bytecode/src/verify/layout.rs) read
the same cases. [Storage templates](../crates/kagari-exec/src/layout/storage.rs)
retain declaration evidence for DTO types and future applications even
when no constructor for the type occurs in this image. Scalar domains
use checked u128 cardinality. A nested single-payload option over u8
needs 258 states plus vacancy and now fits u16. A nested u32 or u64
exhausts the rank budget, while f32 has no supported codec. A 256-case
full-width enum fits a field with an independent tag word. A byte for
array tags cannot also encode vacancy. Existing 64-bit immediate and
null-niche rules are unchanged. Rebuild linked images and their machine
code. No new Compact hints or persistent identifiers are needed.

**Option A+ supersedes the single-word limit after P0-3.** P0-2A
selects one canonical VM layout per instantiated type and execution
environment. VM frame, heap and native transport choices each use the
same logical components and branch-specific root needs. Keep the initial
three-word limit, VL1 and a managed fallback when a proof is incomplete.
The two timing controls below remain reference measurements.

**P0-2 reference implementation.** Ordinary
VM calls, debugger watches and parked Futures used one canonical slot per
managed value. A synchronous native activation could transport a group.
The [C boundary](../crates/kagari-runtime/src/vm/jit/boundary.rs)
adapted mismatched calls, including old callers entering new code.
The same [heap codecs](../crates/kagari-runtime/src/vm/aggregate/value.rs)
converted shared cells and immutable captures. A+ reads a compatible
tail directly into the checked VM positions. One storage representation
still serves both a native entry and VM fallback.
See the [paired timings and quota changes](native-execution-architecture-design.md#na05-p0-mid-end-ssa-and-specialization-consolidation).
Earlier VL sections describe their measured revisions. In particular
their zero-wrapper claims for multiword VM transfers are historical.

**Findings at `9e7103f85`.** [Exec declarations](../crates/kagari-exec/src/layout.rs)
retain all variant fields and their types. [TailPlan](../crates/kagari-bytecode/src/verify/layout.rs)
can assign many fields to the two banks of a managed owner. However,
[group discovery](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
asks for one of the current [transport shapes](../crates/kagari-exec/src/layout/transport.rs)
before it has a general component description. A failed match loses
the distinction between a known layout that exceeds a budget and one
the implementation cannot describe. The second sweep follows only a
known wide integer enum. The declaration and checked managed fallback
survive this loss.

Direct probes of `GroupLayout::tuple`, `mixed_enum`, `WideEnum::derive`
and `GroupLayout::nested` on the same Exec revision give the following
selections. Use a shared struct for `Player` and positional fields.
These are carrier decisions. MIR can still eliminate a particular use.

| Logical value | Candidate components before policy | Current group |
| --- | --- | --- |
| Three i32 fields | Three scalars | Accepted |
| Four i32 fields | Four scalars | Outside the initial budget |
| `(Player, i32)` | One root and one scalar | Accepted |
| `(Player, i32, i32)` | One root and two scalars | No tuple recipe |
| `(Player, Player)` | Two roots | No multi-root carrier |
| `Result<i64, i32>` | Tag and a scalar with case-specific validity | No common integer recipe |
| `Hit(i32, i32) \| Miss` | Tag and two scalars | No multi-field variant recipe |

For example, adding the second score to a player tuple still fits the
three-word budget. A surviving identity call loses the group at tuple
recognition, before register allocation, inlining or frame budgeting.
**Count simultaneously live references per case.** Two fields in a
tuple can both be live. Two alternatives of an enum are mutually
exclusive. For ordinary managed objects with one reference each, the
following are candidate carriers before entry and storage policy.
The tag is shown explicitly even if a later encoding can omit it.

| Applied type | Candidate lanes | Proof needed |
| --- | --- | --- |
| `Result<Player, Enemy>` | Tag and one root | The active tag determines which payload type may be projected. |
| `(Player, Enemy)` | Two roots | Both references remain valid and independently traced. |
| `Option<(Player, Enemy)>` | Tag and two roots | Both roots are active for Some and clear for None. |
| `Option<(i32, Player)>` | Tag, scalar and one root | Only Some permits a payload read. |

[Current mixed enum selection](../crates/kagari-exec/src/layout/transport.rs)
recognizes one integer alternative and one struct reference alternative.
The first row needs a way to reuse a root across differently typed
variants. It does not require two simultaneous roots. The tuple rows
with two active references require distinct locations even if both
happen to point to the same object. Keep managed fallback until the
entry, return marker, tracing and adapters support the complete shape.

**Route B observation, 2026-12-18.** The
[checked release controls](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
exercise [HashMapIter.next](../library/std/std/collections/hash/map.kgr)
returning `Option<(K, V)>`. Fill 1,000 distinct rows with key i and
Cell(i). Key is either an i32 or a Script object with integer Eq and
Hash. After opening the
same iterator, compare zero pulls with all 1,000 successful pulls and
two observations of None. Verify both members, row count and sum
499,500. Both direct and explicitly erased calls use the same product
for expansion on and off.

- The three VM words cover the tag and both members. Reading the
  whole table adds zero requested bytes or objects for either shape.
  Explicit erasure adds one 16-byte object at setup. The same holds for
  the R4 controls that built. R4 could not emit the erased i32 case.
- The JIT adds 2,000 objects and 48,000 requested bytes with either
  setting for each pair. At the surviving pull the tuple is still
  managed. Compact PC 30 constructs it, PC 33 allocates Some with one
  reference to it, and the advance follows both. The NativeSsa result
  has no group. A fast allocation can avoid a helper while still
  creating a heap object. Returning a tuple with an interior root
  through the current enum carrier needs more than widening its scalar
  payload. This cost also occurs on the direct call. Erasure separately
  triggers 1,002 interface helpers.
- At a 104,000-byte quota on the direct mixed case, the final VM/JIT
  calls collect 2/3 times, visit 48/54 roots and report 77,032/78,872
  live requested bytes after the last collection. At 120,000 bytes on
  the erased two-object case the corresponding values are 2/3, 50/68
  and 93,048/94,888. These observations match R4. Collection points
  can differ across paths. Live bytes here include the table.

Keep the managed fallback. The pair result itself accounts for the
remaining per-row allocation cost. Review it with the general transport
work under the existing root, payload and commit constraints.

The [map cursor handoff](../crates/kagari/tests/fixtures/embedding/map-cursor-handoff.kgr)
retains two closures over `HashMapIter<i32, Cell>` and
`HashMapIter<Cell, Cell>`. After adoption each old closure calls the
current generic pull twice, clears the table and allocates 32 KiB
of scratch array elements under an 8 KiB heap quota before reading the saved
pair. [Both engines](../crates/kagari/tests/compact_composition/enum_storage.rs)
check Some then None, both key and value, the old closure generation
and four current body effects on the direct-to-erased and reverse paths.
This checks concrete and interface calls under one layout policy. The
adjacent wide-transport case separately changes physical transport
across publication.

The [map quota check](../crates/kagari-stdlib/src/tests/execution/library_collections/hash_tables.rs)
distinguishes construction from host publication. `Option<(i32, String)>`
fits the three VM words. Its pull commits before a fallible DTO
materialization. The four-word `Option<(i32, (u64, String))>` needs a
managed result before advancing. With room only for the tuple, removing
a ballast root and retrying that pull returns the same row. Both use
the same Script method and [commit rule](spec/collection-access.md).

**VL2 correction.** Derive ordered fields, case activation, valid
projections, inactive lanes and independent scalar and root requirements
from the exact substituted types in Exec. Reuse verified declarations
and the existing work and recursion limits. Preserve a typed reference
boundary for shared objects, and record a checked indirection for
recursive expansion. Keep component facts available to VL3 and storage
when a call stays managed. Apply the three-word budget and concrete
entry capabilities only when choosing transport. A known layout can
require a managed entry even below budget.

Keep `ScalarGroup` as a small carrier where measured. Its two width
bits and one root flag, [VM reply buffer](../crates/kagari-runtime/src/vm/jit.rs),
[component checks](../crates/kagari-runtime/src/vm/aggregate/value.rs) and
[JitSlot and GroupResult](../crates/kagari-exec/src/jit.rs) make this a
real current ABI constraint. [Cranelift](../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
and [LLVM](../crates/kagari-codegen-llvm/src/function/abi.rs) already
consume shared widths and markers. Keep their independent validation.
Derive existing compact forms, [assignment](../crates/kagari-bytecode/src/verify/groups/assign.rs)
and [managed conversions](../crates/kagari-runtime/src/vm/jit/boundary.rs)
from the same case and field mappings. Retire repeated shape recognition
as each consumer switches. Keep physical range checks, lease selection,
full-result validation and inactive-root clearing at their boundaries.
Do not add a new fixed variant for each row of the table.

**VL4 correction.** A logical domain, an immediate and a stored element
need different bounds. [StorageLayouts](../crates/kagari-exec/src/layout/storage.rs)
combines a restricted leaf set with a `u32` rank limit. On arm64,
applying a generic single-payload enum with one empty case twice selects
a byte for bool and reference storage for u8, u32 and u64. The u8 case
already fails at leaf recognition. Its 258 logical states plus vacancy
fit in a halfword. The u32 case has 2³² + 2 logical states before
vacancy. A wider rank alone would leave the first failure intact.

Derive validity independently of the codec. Use checked wider arithmetic
for integer domains, including the count 2⁶⁴, and a bounded result for
domains too large to rank. Exceeding the rank limit rules out that
encoding only. Distinguish this from an invalid declaration. Narrow only
after proving the chosen width, including vacancy for storage. Preserve
existing compact descriptors, one-word immediates, wide tails and checked
fallback. Never truncate a rank or widen all owners to fit the largest
case. Select struct fields independently of the array tag-byte limit.

[Rust 1.90 layout](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L570-L711)
checks niche availability for physical variants. Its [call convention](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_target/src/callconv/mod.rs#L36-L70)
selects how to pass an argument separately. Kagari also needs vacancy,
independently traceable roots and retained entry conventions. Keep these
decisions on verified and linked records. No new KBC hints or general
runtime layout interpreter are required by this finding.

Before P0-2 the [struct field mapper](../crates/kagari-bytecode/src/verify/layout.rs)
called `StorageLayouts::wide` through the array recipe. A 256-case enum with one full-width payload misses that recipe
because a byte cannot hold every tag plus vacancy. A struct field with
a whole scalar tag word has no such byte limit. Keep that decision with
the field owner even if measurement favors the existing fallback.

[Compact scalar fields in ordinary structs](#vl4-compact-scalar-fields-in-ordinary-structs)
are **deferred out of the active NA05–NA09 plan**. Keep the word-sized
scalar tail for ordinary structs during NA05–NA09; revisit natural-width
alignment grouping only if real large-heap server/business workloads with
many multi-scalar structs show measurable memory-density gains beyond
intermediate `SLOT_SIZES` classes.

### VL1. Direct managed payloads

- Reproduce the allocation table on the integrated revision. Start with
  the existing `Buffer` [storage linker](../crates/kagari-runtime/src/code/native/storage.rs)
  and verified direct-variant classifier. Check constructed, imported,
  generic, DTO and reflected values before admitting a new payload class.
- Extend the single linked decision to the interpreter, Cranelift and
  supported AOT routes. Keep the current one-word ABI and empty encoding.
  NA05-A owns fast dispatch of those decisions. Count wrapper allocations
  independently of dispatch and scalar-bank experiments.
- **Exit.** Zero extra wrappers for `Some(buffer)` and the equivalent
  user enum on admitted 64-bit routes. Verify aliases and identity through
  forced GC, inactive projections, nested `Some(None)`, wrong providers,
  unsupported widths, stale handles and a retained caller after reload.
  Preserve boxed fallback where proof is absent. Recheck the private
  Havlak control without editing the scored workload.

**VL1 linked Buffer checkpoint, 2026-12-17.** In `identity(Some(b))`
the object already exists. Verification used to reject every Native
payload for direct storage. It now identifies a conditional ordinal on
the existing application plan. The [linker](../crates/kagari-runtime/src/code/native.rs)
matches storage once before aggregate relocation and passes the same
provider set to Native call admission. Each installed Buffer comes from
[array creation](../crates/kagari-runtime/src/heap/arrays.rs) or a checked
transfer of that reference. Zero capacity still allocates a fresh object.
Vacancies trap on read. Import and typed Native projection retain owner,
application and active-variant checks. A closed DTO schema cannot supply
generic Buffer storage on its own. The [linked contract](architecture/runtime.md#values-and-roots)
persists with its image and is checked over publication.

This uses the invalid-encoding argument behind
[Rust 1.100.1 Option representation](https://doc.rust-lang.org/std/option/index.html#representation)
for non-null references. Kagari reserves zero for vacancy and uses existing
odd immediates for empty cases. The proof applies equally to a user enum.
It is independent of call expansion, module size and the Buffer's capacity.
No per-object metadata, backend-specific type classifier, new cache,
KBC change or call ABI change is required. The temporary plan carries a
conditional ordinal. Offline projection uses original constructor and read
effects for unresolved applications. With [W2](native-runtime-workloads-plan.md#w2-remove-integer-iteration-overhead-at-the-source)
the [installation boundary](../crates/kagari-bytecode/src/verify.rs)
binds the admitted provider before projecting either engine. The JIT
can use its ordinary constructor and read lowering directly. This removed
the separate relocated-word rewrite and its runtime metadata.
One image's private code cannot authorize a representation for another.

**Reproduction.** Compare `33c6cd88d` and this change on Apple M1 Max
arm64, macOS 26.6.2, rustc 1.100.0, Cranelift 0.137.1, default parallelism,
Release, checked arithmetic, ordinary GC, cancellation off. Use
`kagari-bench` with source, stdlib, jit and `jit-call-controls`, warm file
caches and fresh serial workers. Compile once with `jit-calls compile`.
Use the identity loop above with one setup object per case, `run(n: i32)`
returning the sum of capacities or ids as i32, and a main checking the sum.
Include `Lookup<T> { Missing, Found(T) }`. Measure `jit-calls FILE run 10000 10000`,
four pairs AB BA BA AB with six warmups and eleven samples batched to
at least 20 ms. Off sets both `KAGARI_JIT_NO_SUMMARY=1` and
`KAGARI_JIT_NO_REGIONS=1`. Diagnostic workers use `jit-dump` separately.

| Case | Before and after process medians, ns per iteration | Median paired ratio (range) | Total code bytes |
| --- | --- | --- | --- |
| Some(Buffer) | 3.344 / 3.357 / 3.394 / 3.376 → 0.662 / 0.659 / 0.662 / 0.660 | 0.196 (0.195–0.198) | 3,004 → 2,568 |
| Some(Buffer), off | 3.447 / 3.462 / 3.463 / 3.470 → 1.309 / 1.319 / 1.318 / 1.306 | 0.380 (0.376–0.381) | 3,208 → 2,748 |
| Found(Buffer), off | 3.477 / 3.456 / 3.470 / 3.471 → 1.313 / 1.301 / 1.305 / 1.297 | 0.376 (0.374–0.378) | 2,772 → 2,292 |
| Some(Player), off | 1.297 / 1.304 / 1.300 / 1.302 → 1.312 / 1.303 / 1.317 / 1.301 | 1.005 (0.999–1.013) | 2,148 → 2,148 |

At 1,000 and 10,000 trips in both modes each Buffer case fell from
1,001 and 10,001 objects to one 16-byte allocation. Player stayed at one.
At 10,000 with both substitutions off the identity still takes 10,000
private transfers, zero interpreted entries. The 201 reservations and
40 MakeEnum helper misses disappear. In the diagnostic Option loop,
SSA now forwards the staged root, tests its tag and checks the projection.
The arm64 body shrinks from 824 to 496 bytes with the same 16-byte
stack adjustment and no per-trip wrapper reservation. No GC occurred in
these small runs. Across the four cases median paired verification ratios
were 0.978–1.057, combined link and eager preparation 0.833–1.002.
Median peak RSS stayed within 0.3 MiB. Source compilation was shared.
These data do not isolate cold source preparation, stressed GC or the
later VL2–4 gates. See the independent [Havlak replay](native-runtime-workloads-plan.md#w3-reduce-allocation-and-page-churn).

**Local checks.** The [stripped quota test](../crates/kagari/tests/compact_jit/variants.rs)
admits one 16-byte Buffer and crosses both enum ordinals, a generic
forwarder and a returned alias. Observed VM and JIT each entered three
bodies. Normal and cancellation builds passed, including a subsequent
empty case, mutation through the alias, fresh empty identities and
`Some(None)`. The [publication control](../crates/kagari-runtime/tests/compact_facade/history.rs)
passed with a retained reader from A consuming C's argument after forced
GC, then reading the cleared state. Keep the missing-import and stale
publication negatives. Passed the classifier's 254/255, 32-bit fallback,
absent provider, impostor and second-payload checks, three storage owner
tests, the historical enum quota and reference Buffer and variant JIT
regressions. The three standalone `--native-enums-only` tests checked
typed operations including inactive payload access. The [LLVM producer
test](../benchmarks/examples/llvm_ir/tests/banks.rs) verified original-PC
effects in emitted IR. Native LLVM execution on the supported deployment
target and an actual 32-bit load remain platform checks. Fixture formatting,
structure, workspace format, Clippy and diff checks passed locally.

### VL2. Small groups through real calls

- Start with `Option<i64>` through a surviving ordinary call and through
  `identity<T>`. Implement explicit tags, split spans, branch joins,
  stack admission and result publication. Add both branches of
  `Result<u64, u64>`, `Result<i32, Player>`, a matching user enum,
  `ControlFlow`, a nested option and scalar and mixed tuples.
- Land checked Compact production and independent decoding, frame and
  effect planning, VM execution and native entry adapters together for
  each enabled shape. Keep all consumers on the prior representation
  until a complete route works. Temporary experimental lowering stays in
  probes and ends at this checkpoint. Invalidate affected caches when
  grouped operands or entry contracts change.
- **Exit.** Demonstrate zero wrapper growth on the non-inlined paths
  above, including source-free reload. Exercise interpreter, actual JIT
  and [existing LLVM consumers](native-execution-architecture-design.md#na06-llvm-integration)
  for signatures LLVM already supports. Cover last-use aliasing, partial
  result rejection, GC during conversion, synchronous reentry, failure,
  cancellation, resume and ordinary inner calls from a retained body.
  Until VL4, explicitly count materialization at persistent storage
  boundaries. A boxed bridge cannot count as an allocation-free call.
  Preserve the current persistent representation until VL4 replaces
  each owner and its readers together.

#### VL2 wide integer calls, 2026-12-17

The first slice covers synchronous enums with homogeneous i64 or u64
fields, one on every alternative or one populated alternative. In the
[pairs loop](../benchmarks/tests/fixtures/jit-calls.kgr), a successful
`choose` allocated even when both consumers only forwarded the value.
The type, construction and projections all survived stripping. The
single managed home at the call forced the box and one Runtime transfer
per iteration. No new wire format or optimizing pass was needed.

- After independent verification and W2 binding,
  [group placement](../crates/kagari-bytecode/src/verify/groups.rs)
  uses the applied [layout](../crates/kagari-exec/src/layout/transport.rs)
  and W2's reaching definitions. Moves, branch joins, parameters and
  returns must agree across a component. Parameters currently move as
  one reference bank with contiguous snapshots. A result is independent.
  Exports, named values including inherited slots, async ingress,
  unsupported uses and bank overflow keep managed transport. Scalar
  additions follow the ordinary scalar inputs, then locals including
  W2 temporaries, then the outgoing area. Unused logical reference
  homes can still cost frame space. Neither scalar word is a GC root.
  Watches now read the original VM home directly.
- Like [Go 1.25's internal ABI](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/abi-internal.md#function-call-argument-and-result-passing),
  assign a value as a unit and separate stack results from arguments.
  Go reserves argument spills and targets its own register convention.
  Kagari keeps two banks and a separate execution status. NativeSsa
  owns native placement independently of VM dispatch. Cranelift passes two scalar
  arguments, reuses a caller-owned 16-byte result area per machine
  frame and loads both words after success. The arm64 dump shows both
  stores and reloads at surviving calls. No poll splits publication.
  The checked entry verifies the ordinal and zero inactive payload.
  A payload mismatch recovers the original PC. Rebuild prepared code
  with the new private call contract. KBC and runtime IDs are unchanged.
- A retained caller pins its own signature. An ordinary call still
  selects the current body. [Conversion](../crates/kagari-runtime/src/vm/jit/boundary.rs)
  reserves the destination before allocation, publishes each argument
  root before the next allocation and completes a result before retiring
  its frame. Old slot-only native selection cannot bypass this boundary.
  Same-image closed calls need no conversion. Offline AOT keeps managed
  transport. The LLVM emitter understands the paired result when supplied.

**Measurements.** M1 Max arm64, macOS 26.6.2, Rust 1.100.0, Cranelift
0.137.1, release `kagari-bench --features jit-call-controls`, default
parallelism and checked operations, normal GC, cancellation off, warm
caches. Serial AB BA BA AB against 1927e3530, same stripped product per
pair. Process medians in microseconds and paired ratios below.
Use `jit-calls compile` on the isolated pairs loop renamed to `run`,
then `jit-calls FILE run 10000 49995000` (6 warmups, 11 samples).
Off sets both `KAGARI_JIT_NO_SUMMARY` and `KAGARI_JIT_NO_REGIONS` to
1. For VM use a main returning 1 on the same checksum and
`awfy vm full 3 7 10 false deltablue 0 FILE` as a checksum harness.
Use the [historical cases](../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
with a run wrapper casting the argument to u64 and result to i32.

| Case | Before | After | Ratio (range) |
| --- | --- | --- | --- |
| Pairs JIT | 51.56/51.53/51.49/51.49 | 9.43/9.43/9.43/9.43 | .183 (.183–.183) |
| Pairs off | 63.14/63.16/63.11/63.19 | 28.07/28.08/28.07/28.03 | .445 (.444–.445) |
| Pairs VM | 1299/1296/1296/1310 | 1026/1011/1010/1028 | .782 (.780–.790) |
| Some JIT | 32.98/34.07/34.01/33.01 | 6.55/6.37/6.37/6.56 | .193 (.187–.199) |
| Some VM | 656/657/664/656 | 350/338/349/340 | .522 (.514–.534) |
| Ok VM | 656/654/653/655 | 339/338/343/332 | .517 (.507–.525) |
| None VM | 337/336/335/341 | 324/328/320/320 | .959 (.937–.977) |
| Forwarded Err VM | 454/454/454/449 | 347/348/346/341 | .763 (.759–.765) |
| Nested JIT | 59.33/59.35/61.20/59.83 | 59.53/60.02/59.71/59.70 | 1.001 (.976–1.011) |
| Reward JIT | 5716/5702/5724/5698 | 229.38/229.23/229.03/229.73 | .040 (.040–.040) |
| Reward off | 5731/5753/5744/5762 | 300.34/300.33/301.02/301.03 | .052 (.052–.052) |
| Reward VM | 7220/7226/7362/7101 | 6837/7001/6850/6745 | .948 (.930–.969) |

The initial Rust-only pair handlers regressed VM None to 1.158
(1.136–1.173) by repeatedly leaving the arm64 segment. Four local
operations now stay there. The inactive case reads no staged payload.
A failed projection stops before writing. The JIT does not use this
segment. Across 15 JIT comparisons verification ratios were .976–1.039,
combined link and eager preparation .837–1.011 and median peak RSS
changes within .37 MiB (.25 MiB VM). Pairs code fell from 3236 to 1964
bytes (3620 to 2508 off). Compare `raw_cranelift none --wide-pairs`
with the same three surviving calls, checked sum, status and payload
width. Raw 26.096/25.290/25.295/25.302 versus off
28.564/28.544/28.561/28.574 gives 1.129 (1.095–1.129). The raw
control has no actor, KBC load or Runtime.

Separate `jit-dump` counts including main with expansion off changed
from 10,002 outer entries and 20,000 private calls to 1 and 30,001.
10,000 objects and 160,000 requested bytes disappeared for pairs, Some,
user Lookup, Ok and freshly captured Err. Aliased and forwarded Err
lost one box each. Nested Option still allocates 20,000. The independent
reward variant of the W2 game extracts the energy threshold into
`reward(energy, power, pulse)`, returning Some of power plus pulse as
i64 at 200 or above and None otherwise. Same 50,003 ticks and checksum
572371. Off retained 100,006 private calls and two outer entries,
removed 10,033 wrappers and 40 publications, and left four setup objects.
Code changed from 12864 to 12900 bytes. No formal application changed.

**Limits.** Keep the shared placement and direct result area even with
expansion disabled. The first all-use constraint did not scale to unrelated
callers. Adding an uncalled export that stores `identity(Some(n))` in an
array reinstated all 10,000 boxes on the original loop. The following
slice addresses that failure. Mixed roots,
tuples, nesting, pressure, reentry, suspension, cold costs, tail and
platform gates remain open. The local sample covers stripped bidirectional
reload, wrong-variant PC and recovery, watches, heap quota, named handles,
cancellation builds, JIT variants and calls, and LLVM IR. Native LLVM
execution and the CI matrices remain unverified here.

#### VL2 storage callers and shared declarations, 2026-12-17

The uncalled store above made every caller of the same concrete
`identity` use its managed ABI. A second experiment separated caller
and callee choices but converted every incompatible edge. This fixed
the first loop and broke the reverse case. Passing an array element to
`identity` and storing its return now allocated 40,000 objects instead
of 30,000 over 10,000 iterations. It also replaced all 10,000 private
calls with Runtime transfers. An adapter that unpacks and immediately
repacks an already stored value is unnecessary work.

Keep local lifetime constraints. Propagate a required managed ABI from
the callee to callers, including through cycles, without merging callers.
The earlier experiment created a second executable body for mixed
demand, with a matching redirect in every publication. P0-2 removed
those views. A stable slot now resolves to one selected body. A retained
caller uses its own lease to identify the outgoing contract, then reads
the adopted target's signature. A slot-only native binding remains legal
only while all intervening signatures agree.

**Evidence against 818665527.** Same machine, release settings, stripped
KBC, measurement order, workers and units as the preceding slice. Cold
here means the added export never executes. The game adds an uncalled
export storing `reward(energy, 8, 12)` in an array. Storage reads a
wide value from a two-element array, forwards it through identity, then
stores it in a one-element array. Mixed adds the unrelated pairs loop
to that program. Both scalar and storage loops check 49995000.

| Case | Before | After | Ratio (range) |
| --- | --- | --- | --- |
| Cold store JIT | 51.78/51.82/51.74/51.84 | 9.43/9.44/9.45/9.72 | .182 (.182–.188) |
| Cold store off | 63.40/63.02/62.98/63.09 | 28.12/28.04/28.04/28.05 | .445 (.443–.445) |
| Game JIT | 5774/5772/5788/5780 | 229.35/236.21/229.27/229.92 | .040 (.040–.041) |
| Game off | 5768/5766/5943/5766 | 301.14/301.14/300.87/300.53 | .052 (.051–.052) |
| Storage off | 83.84/81.41/81.17/81.56 | 81.06/80.68/80.87/80.52 | .989 (.967–.996) |
| Mixed off | 82.61/81.70/81.44/81.61 | 80.84/80.59/80.37/80.79 | .987 (.979–.990) |
| Unchanged pairs off | 28.08/28.03/28.09/28.04 | 28.05/28.10/28.29/28.03 | 1.001 (.999–1.007) |
| Cold store VM | 1353/1367/1354/1355 | 1057/1048/1052/1054 | .777 (.766–.781) |
| Game VM | 7226/7177/7158/7217 | 6972/6979/6987/6948 | .969 (.963–.976) |
| Mixed VM | 1559/1555/1556/1542 | 1537/1533/1531/1550 | .986 (.984–1.005) |
| Storage VM | 1555/1556/1545/1541 | 1535/1536/1533/1534 | .990 (.987–.996) |
| Unchanged pairs VM | 1012/1012/1013/996 | 1065/1055/1050/1050 | 1.048 (1.037–1.055) |

The first VM build regressed unchanged pairs to 1.167 (1.149–1.192).
The arm64 interpreter checked return shape before calling a fallible
commit routine which matched the shape again. A single checked
commit now handles exact returns. A mismatch publishes the
return PC before attempting conversion, including collection. The
first recheck gave 1.018 (1.011–1.019). The table includes the final
cross-generation fix and leaves little margin on the 5% median control.
Keep this control for the next shape. The JIT sample predates the VM
return and lease fixes. Final counters agree on all ten JIT comparisons.

Off, the isolated cold-store and game loops again lose 10,000 and
10,033 boxes respectively. The storage paths keep 30,000 objects,
640,000 requested bytes and 10,000 private calls with or without
the other caller. Native code bytes off changed from 4792 to 2976
(cold store), 13668 to 13380 (game), 5224 to 4316 (mixed) and stayed
at 2916 (storage alone) and 2508 (unchanged pairs). Across ten JIT
comparisons, verification ratios were .984–1.005 and combined link
and eager preparation .801–1.014. Peak RSS median deltas stayed within
.53 MiB. These are warmed process comparisons, not a cold-load gate.

[Automated checks](../benchmarks/tools/jit_calls.py) cover both uses
of one application with each combination of expansion controls. Separate
diagnostic runs added 1, 10 and 100 identical storage callers or inserted
as many private forwarders on both routes. At depth 100 the two warmed
loops kept 1,010,000 and 1,030,000 private calls with one outer entry
each. The allocation counts stayed at 30,000 and zero throughout.
With counters, code grew from 4464 bytes to 98864 at depth 100,
and to 154864 for 100 additional callers. There is no clone per caller.

The focused sample covers VM and JIT at a 128-byte heap limit,
three generations including removal of a view and introduction of a
new slot, cancellation, nested guard unwinding, native root publication
and LLVM IR. No new offline or async ABI. Persistent arrays still
materialize, including one-sided transfers. Native LLVM execution,
non-arm64 machines and the CI matrix remain pending.

#### VL2 scalar tuple calls, 2026-12-17

In [tuples](../benchmarks/tests/fixtures/jit-calls.kgr), each iteration
constructs coordinates, forwards them through the concrete identity and
returns a translated pair. The checked fields survived stripping but
the prior pair contract assumed a wide enum ordinal and one integer.
Even a successful identity expansion left both tuple allocations.

[GroupLayout](../crates/kagari-exec/src/layout/transport.rs) now
describes two or three scalar words. The existing three-word budget
limits copying and frame growth. No new view, wire encoding, cache or
function selection policy. The same verified placement determines
staging offsets by prefix sums in reference argument order, after the
ordinary scalar prefix. The VM copies exactly the declared words.
NativeSsa names each field independently, including at joins. Existing
scalar instructions implement construction and projection. A private
caller shares one result area sized to its largest reply, 24 bytes for
this example. As for wide integers, the transfer status precedes use.
Cranelift and LLVM check consecutive homes and types independently.

The checked external entry writes n payload words then n as a completion
marker before the return PC. All IEEE bit patterns can occur as fields.
A zero-initialized four-word Runtime buffer also detects a triple whose
third word coincides with the marker expected for a pair. Check the
return site, every component and the unused tail before changing caller
state. Private calls and callbacks require only the payload. Regenerate
prepared native code with this contract. The offline LLVM default
continues to use managed storage. Debuggers observe the original primary
opcode, including when a field becomes a copy. One byte in the 12-byte
prepared record holds the original seven-bit tag and Wide flag. The
existing opcode table determines the extension length. Review this
in-memory packing before assigning tag 128.

**Measurements against 0d417b933.** Use the preceding VL2 machine,
profiles, order, warmup, samples and GC policy. Isolate tuples as
`run(10000)` with expected 50005000. For the independent 50,003-tick
reward game extract the existing buff update and power calculation
as `powers(base, gear, buff, pulse) -> (i32, i32)`. Keep the reward
call, both interface targets and checksum 572371. Each row gives four
process medians in microseconds per side and paired ratios.

| Case | Before | After | Ratio (range) |
| --- | --- | --- | --- |
| Tuple JIT | 1942/1943/1944/1929 | 6.34/6.34/6.35/6.35 | .003 (.003–.003) |
| Tuple off | 1947/1951/1912/1910 | 27.80/27.28/27.30/27.27 | .014 (.014–.014) |
| Game JIT | 10386/10369/10352/10237 | 233.74/230.50/230.13/232.52 | .022 (.022–.023) |
| Game off | 10353/10383/10381/10172 | 372.87/373.23/367.80/365.72 | .036 (.035–.036) |
| Unchanged pairs off | 28.06/28.06/28.70/28.07 | 28.41/28.07/28.05/28.07 | 1.000 (.977–1.013) |
| Tuple VM | 2041/2035/2041/2040 | 1157/1172/1176/1160 | .572 (.567–.576) |
| Game VM | 11386/11433/11394/11418 | 8866/8896/8846/8879 | .778 (.776–.779) |
| Unchanged pairs VM | 1056/1051/1117/1052 | 1078/1063/1073/1064 | 1.012 (.961–1.021) |

The first VM implementation regressed unchanged pairs to 1.236
(1.231–1.266). arm64 showed a temporary group passed to a validator
and a generic memcpy in return commit. Reading and validating directly
from the bank and assigning fixed-size destinations reduced that to
1.178 (1.109–1.217). The caller frame and reply were still copied to
the Rust stack for each commit. Keeping the checked commit and bank
access inline gave 1.008 (1.004–1.014) before the final debugger change.
The table uses final VM measurements. JIT timings predate those VM and
observation fixes. Final diagnostic counts agree in all eight cases.
Maximum warmed batch means for tuple and game were 1191 and 9018 µs
on the final VM and 27.93 and 380.09 µs with expansion off.

With expansion off, tuple objects fell from 20,000 to zero, requested
bytes from 640,000 to zero and outer entries from 20,002 to one.
Including main, private calls grew from 10,000 to 30,001. The instrumented
arm64 loop has three direct branches with link, checks each status and
reloads 3, 3 and 1 words from one aligned 32-byte stack reservation.
The independent [handwritten control](../benchmarks/examples/raw_cranelift/groups.rs)
uses `raw_cranelift none --wide-tuples`, three surviving calls, checked
coordinate and sum additions, typed arguments and local PC labels.
It has no actor or GC. Raw 27.306/27.322/27.328/27.330 versus final
off 27.774/27.772/28.166/27.795 gives 1.017 (1.016–1.031).

The game removed 50,003 tuple allocations and frame publications,
leaving four setup objects and 150,009 private calls off. Native bytes
changed from 3104 to 1612 (3260 to 2236 off) for tuples and 13332 to
14056 (13612 to 13228 off) for the game. Verification ratios across
the two workloads and both modes were .915–1.004. Combined link and
eager preparation ratios were .753–.773 for tuples and 1.058–1.251 for
the game. Isolate binding and native preparation before judging the
cold-load gate. Median peak RSS deltas were within .51 MiB.

Adding 100 uncalled exports storing the triple through identity kept
the same traffic and 27.32 µs off. A fourth i32 in the coordinates
kept 10,000 managed objects and 10,002 outer entries off, but still
removed all 10,000 output pair boxes. This boundary is expensive.
Revisit dead components and the surviving allocation route in VL3.
No increase in the word limit here.

The [control](../benchmarks/tools/jit_calls.py) checks all four modes
at 50,003 iterations. Stripped VM and JIT checks cover zero heap,
signed zero, NaN bits, mixed-width parameter order, checked debugger
origins and bidirectional reload of retained calls. Independent Runtime
tests reject malformed payloads, widths and PCs before commit.
LLVM 22.1.8 checked the linked x64 Windows object and DLL and ran
the same IR retargeted to local arm64, including untouched results on
overflow. Focused cancellation, framing, Cranelift and LLVM regressions
and all four local checks passed. Native Windows execution, CI, stressed
GC, mixed roots, nesting and remaining lifecycle checks are open.

#### VL2 nested scalar enums, 2026-12-17

In `identity(Some(Some(i)))` Compact already knows both declarations.
The original grouping pass rejected every reference payload, including
a two-word child whose only consumer was another constructor. Each
iteration allocated both wrappers. The linked verifier now composes an
outer tag with a proven two-word child in a second pass over layouts,
independent of declaration order. No recursive type expansion, persistent
hint or new entry convention is needed. It connects the staged payload
and destination lifetimes only for a complete local snapshot, with no
surplus roots to retire. Extraction checks the outer tag before defining
either child lane. Inactive lanes must be zero. The interpreter consumes
the same prepared placements as native projection. Crossing back to
managed storage roots the reconstructed child through outer allocation.

**Cost and work.** Compare 3cb6b0270 with the same measurement harness,
machine, release profile, features and alternating worker protocol as
the preceding checkpoint. Four pairs, warm file caches, serial workers,
one source compilation per process (including export and encoding,
excluding SDK startup and file I/O). Use the historical nested option
with a checked i32 export over 10,000 iterations, sum 49,995,000. In the
independent powers game keep the 50,003 ticks, return Some(Some(points))
at energy >= 200, otherwise None on zero pulse and Some(None) elsewhere.
Both misses award zero, checksum 572,371. No formal workload changed.

| Median per worker | Nested before / after | Game before / after |
| --- | ---: | ---: |
| Source to KBC ms | 250.05 / 251.72 | 203.35 / 206.37 |
| KBC verification for VM ms | 20.27 / 20.21 | 7.11 / 7.10 |
| VM binding ms | 3.57 / 3.58 | 1.57 / 1.57 |
| Binding with eager JIT ms | 65.33 / 64.93 | 11.29 / 10.79 |
| JIT code bytes | 120252 / 118468 | 15584 / 14216 |
| JIT execution µs | 61.01 / 4.80 | 6191.5 / 271.1 |
| Without summaries or regions µs | 68.23 / 12.66 | 6190.6 / 396.0 |
| VM execution µs | 914.8 / 411.8 | 10808 / 9408 |

Off, the nested loop kept 10,001 private calls including its entry
wrapper and lost all 20,000 objects and 320,000 bytes. The projected
identity takes and returns three lanes. Arm64 retains a direct call,
status branch, three loads, both tag tests and checked addition.
The matched [Cranelift loop](../benchmarks/examples/raw_cranelift/groups.rs)
(`none --nested-option`) has a proven step where generated code still
checks the increment. Paired execution ratio 1.011 (1.005–1.011).
The game went from 58,743 objects to four, 939,952 to 128 bytes,
50,005 to two outer entries, 100,006 to 150,009 private calls and
242 to zero publications. Existing VM ratios for pairs, tuples, powers
and scalar control were 1.007, .998, .995 and .958. No RSS claim.

With `KAGARI_CALL_HEAP_BYTES=4096` compare against the pre-group
1927e3530 release, keeping expansion off. Nested JIT and VM ratios
were .183 and .459. A diagnostic run confirmed zero collections.
The historical Some, user enum, Ok, Err capture, alias and forwarding
JIT ratios were .368, .365, .377, .410, .717 and .531. A fourth word
(triple Some) still takes 30,000 boxes and 117 collections. Alternating
both ControlFlow arms through relay and generic identity kept 20,000
private calls and zero objects. Changing relay to propagate with `?`
introduces Try::branch, a heterogeneous nested residual containing
Never, and FromResidual. This still costs 35,000 objects. Revisit the
protocol and residual shape without assuming replaceable Core bodies.

The 36 call controls cover all four expansion modes. Stripped execution
covers absent outer and inner values and nested payloads including zero,
both directions of retained reload under a 128-byte heap, and the zero
heap loop. Focused VM, cancellation, reentry, effect, LLVM and local
checks cover shared machinery. Mixed roots, remaining lifecycle probes,
Windows execution and CI remain open.

#### VL2 rooted fields, 2026-12-17

In the [mixed control](../benchmarks/tests/fixtures/jit-calls.kgr)
a player and score travel through a tuple, a Result and generic identity.
On odd ticks the caller mutates the original player and reads the new
score through Err. The old scalar-only assignment needed a managed
wrapper even when no observer could see it. Reuse the same whole-value
assignment as for wide integers. Keep the original reference home for
one struct handle and append the necessary scalar words. A tuple may
use either field order. A binary enum gets a distinct tag, zero inactive
integer and vacant inactive root. No handles enter scalar storage.
Only contiguous snapshots qualify for constructor forwarding. The
verifier keeps ordinary reference liveness through the outgoing window.

- A private call returns the handle and status plus the existing
  caller-owned scalar reply. At entry boundaries publish the root
  presence bit with the scalar width only after both banks are complete.
  Reject partial replies and check the selected tag before projection.
  Rebuild projected code, entry adapters and prepared images together.
  KBC and persistent storage are unchanged.
- The VM checks the complete reply directly in a bounded carrier. The
  original bank stays live across conversion, including allocation
  during reentry or a retained caller's transfer to a new generation.
  Watches check retention before creating a managed snapshot. The
  optional per-body group descriptor owns local destination information
  separately from the comparable signature. Each mixed result mapping
  costs four bytes. Prepared instructions, call frames and returned
  values stay within 12, 24 and 32 bytes respectively.
- The first grouped game still took 50,003 Runtime interface calls.
  A failed test of Ok did not prove Err, so the last projection retained
  a fault edge and excluded the enclosing tick from the leaf route.
  Verified binary layouts now supply this fact to the existing NativeSsa
  guard proof. Require the same value and proof on every incoming edge.
  The three-way and disagreeing predecessor controls keep the check.
  Both arm orders now use private calls. No change to target selection.

**Measurement.** Same local machine, serial release workers and warm
file caches as the nested checkpoint. Compare 277a193d2 with this
change in four alternating pairs, six warmups and eleven samples per
worker. Use the mixed loop for 10,000 iterations (49,995,000) and the
independent powers game for 50,003 ticks (572,371). Return Ok(power
plus pulse) at energy >= 200, otherwise Err(owner) and update energy
through the returned alias. No formal workload edits.

| Metric | Mixed before / after | Game before / after |
| --- | ---: | ---: |
| Heap objects | 20,001 / 1 | 50,007 / 4 |
| Allocated bytes | 480,016 / 16 | 800,176 / 128 |
| Private calls, expansion off | 10,000 / 30,000 | 100,006 / 150,009 |
| Outer entries including setup, off | 20,002 / 2 | 50,005 / 2 |
| Native bytes, off | 4,788 / 3,388 | 14,384 / 13,416 |
| Warm JIT µs | 998 / 11.00 | 6,320 / 235.45 |
| Warm JIT µs, off | 999 / 34.26 | 6,191 / 360.18 |
| Source to KBC ratio | 1.005 | .966 |
| Verification ratio, off | .995 | 1.008 |
| Binding including JIT ratio, off | .816 | .951 |

The swapped tuple, extra storage caller and 4 KiB heap retained the
.034 mixed JIT ratio off. The reversed game match measured .060.
The [handwritten control](../benchmarks/examples/raw_cranelift/groups.rs)
(`raw_cranelift none --mixed`) uses a stationary stack player, matching
checked operations and three private calls, without heap setup. The
median ratio was 1.225 (1.204–1.226). The diagnostic arm64 loop has
three BLs, three status tests, stack replies and one tag branch. It
also spills and reloads the returned root on Err and reloads the
original player across calls. Exclude counter updates from timing.
Carry the gap to P0's root placement review. No attribution of the
entire difference to spills or claim of equivalent allocator work.

The initial VM regressed integer pairs to 1.262 and tuples to 1.152.
Disassembly exposed a spilled intermediate group, repeated caller
lookups and repeated opcode decoding. Reuse the selected frame and
parked PC on ordinary returns, reacquire the lease on a parked return,
check fixed-width tuple lanes directly and bind the decoded operation
in dispatch. Keep both destination checks and original fault PCs.
Final VM ratios were 1.013 for pairs, 1.012 for tuples, 1.022 for the
scalar control, 1.010 for powers, 1.017 for nested options, .659 for
mixed (.646 at 4 KiB) and .918 for the game. No RSS claim.

All 44 call controls passed. Focused checks covered malformed branch
selection at the original word PC, debugger retention of a live Err,
both reload directions, collection during synchronous Host reentry
with the only surviving player in a tuple, partial native results,
cancellation builds and the existing LLVM entry and reply checks.
Local structure, formatting, workspace Clippy and diff checks passed.
CI and Windows execution are pending. Propagation, larger layouts and
the remaining lifecycle cases stay open.

#### VL2 propagation through real methods, 2026-12-17

The [flow control](../benchmarks/tests/fixtures/jit-calls.kgr) alternates
Continue and Break. Replacing a direct relay with `val v = x?` preserved
the concrete [Core calls](../library/core/core/ops.kgr) in Compact but
allocated 35,000 wrappers in 10,000 iterations. Every method previously
required managed ingress. The branch result also has two different
payload widths, including a residual with an uninhabited alternative.

- At link, [ingress analysis](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  admits synchronous authored trait implementations for direct transfers.
  Build transient indexes over the checked declarations, exact vtable
  targets including ancestors and Native callback applications. Keep
  the latter two on managed ingress, as well as exports, inherited
  named entries, generated and inherent methods and address-taken
  values. One application reaching an interface does not constrain a
  sibling. Old boxes resolve against preserved current tables. Historical
  Native requirements need matching witnesses. A direct caller retains
  its selected physical signature and adapts to the current body.
  No method name, Core identity or profile is part of the proof.
- Keep all declared ordinals. For a single populated alternative with
  impossible siblings, reject every other tag even with zero bits.
  A binary outer enum can carry a two-word child or a scalar of the
  same integer domain. Right-align either payload and zero the padding.
  Thus Break(Break(x)) is [0, 0, x] and Continue(x) is [1, 0, x].
  The [VM](../crates/kagari-runtime/src/vm/aggregate/value.rs) validates the active
  shape. Both native consumers check the exact projection offset. Full
  groups keep their contiguous homes. A failure still reports the
  original operation before committing a result. Rebuild projected and
  prepared images. No new KBC information or persistent representation.

**Serial measurement.** Compare 48fadc80c and this change on the same
M1 Max, Rust 1.100.0, release and alternating protocol as rooted fields.
Use 10,000 iterations of flow as a standalone export (49,995,000).
In the independent 50,003-tick powers game let an energy check return
Break(energy) below 200 and Continue(energy) otherwise. Propagate its
failure with `?` before subtracting 200. Both arms write the resulting
energy. Only Continue awards power plus pulse. Checksum 572,371.

| Metric | Flow before / after | Game before / after |
| --- | ---: | ---: |
| Objects / invocation | 35,000 / 0 | 189,983 / 4 |
| Allocated bytes | 560,000 / 0 | 3,039,792 / 128 |
| Warm private calls, off | 25,000 / 35,000 | 189,979 / 289,985 |
| Warm Runtime calls, off | 10,000 / 0 | 100,006 / 0 |
| Machine code bytes, off | 5,460 / 3,612 | 16,896 / 14,924 |
| Warm JIT µs | 1,397 / 15.64 | 16,331 / 280.58 |
| Warm JIT µs, off | 1,399 / 43.98 | 16,375 / 520.97 |
| Warm VM ratio | .462 | .686 |
| Source to KBC ratio | .987 | .997 |
| Verification ratio, off | 1.001 | 1.025 |
| Binding including JIT ratio, off | .856 | .914 |

With a 4 KiB heap the flow JIT off and VM ratios were .031 and .456.
VM controls for pairs, nested options, mixed, scalar and powers were
.995, 1.008, .998, .992 and 1.002. No peak memory claim. Per-component
storage and the number of body views are unchanged. Ingress indexing
grows with declaration and installed target counts, outside execution.

**Initial P0 gap.** Against [called CLIF](../benchmarks/examples/raw_cranelift/groups.rs)
(`raw_cranelift none --flow`) the paired ratio was 1.336 (1.334–1.337),
above 1.25. The control preserves the checked sum, cast, three calls
per iteration, conditional residual call, stack replies and status tests.
It computes parity directly, forwards the ordinal and proves the step.
The emitted arm64 loop branches to produce zero or one, passes the
same payload down both edges, checks the step and repeats the bound
extension. The branch method also branches just to reproduce the input
tag. [Branch selection and the unsigned step](native-execution-architecture-design.md#unsigned-steps-through-copies)
subsequently brought the ratio below 1.25. Other matched shapes
remain independent gates.

All 48 call controls passed. With expansion off the combined control
keeps 175,010 private calls with no wrappers. VM and actual JIT exercised
a stripped zero-heap propagation, signed extreme values and opposite
directions of retained conversion through an array-backed body. Keep
storage uses concrete across generations so this probe does not add a
new generic Index implementation requirement. A reversed user layout
rejects a phantom Next(!), nonzero padding and an unknown ordinal
without moving the PC or changing caller words. Other focused checks
include cancellation, guarded interfaces across reload, generic siblings,
GC, reentry, Cranelift and six LLVM bank cases including execution of
the original branch and residual methods. Structure, Rust and fixture
formatting, workspace Clippy and diff checks passed. Windows execution,
CI and the broader P0 and lifecycle gates remain open.

#### VL2 resumed callers, 2026-12-17

The existing [retained caller](../crates/kagari/tests/compact_composition/enum_storage.rs)
tested old closures and both transport changes with ordinary calls.
A parked frame also has to keep its original managed slots live through
collection. In the [same stripped fixture](../crates/kagari/tests/fixtures/embedding/wide-transport.kgr)
park waiting with an Err holding the only Owner reference, allocate
more than twice the 4 KiB heap in disposable strings, then publish.
An independent installation trace confirmed resume_report changed
from two additional scalar words to zero and back to two.

On resumption the task keeps its original +100 or +200. The ordinary
inner call picks the new helper, adding 5 in the stored generation
and zero in the grouped generation. The restored Owner supplies 17,
the awaited value 7 and read_report adds one. VM and actual JIT
returned 130 and 225 with the expected Waiting and Idle transitions
and synchronous native entry deltas, also with cancellation enabled.
This exercises an existing conversion boundary. The parked value stays
managed and does not count as wrapper elimination. No execution,
layout or compilation policy changed. Native async bodies belong to
NA08. CI and integrated resource gates remain open.

### VL3. Eliminate temporary aggregates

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
- For [typed iterator chains](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters),
  distinguish the cursor, each adapter, a terminal handoff, captures and
  per-pull Option or tuple results. Count each independently. Verify
  that private state disappears without losing observable progress or
  removing required revision checks. Retain an escaped cursor and a
  shared alias as controls. VL4 handles only surviving storage.
- Preserve component facts in MIR, verified Compact and native SSA.
  Reuse NA05-B/C effects, expansion, escape and scalar replacement.
  Simplify construction followed by a known match, propagate through
  block arguments and remove dead tag tests and copies. Keep enough
  information to reconstruct a value at its first observing edge.
- **Exit.** Inspect checked MIR, stripped Compact, VM work, native SSA
  and final code for a known match, unknown branch and escaping control.
  Show surviving code for the failure conversion, side effects and
  cancellation. A tuple containing an aliased object must return the
  same object. Compare a matched hand-CLIF control. Check LLVM output
  for affected operations within existing coverage.
  Keep the VL2 non-inlined control to prevent inlining from hiding
  an incomplete ABI.

#### VL3. Private components through block arguments, 2026-12-17

A match on a local `Hit(player, checked_amount)` retained one wrapper
and a tag branch per iteration. A tuple selected on two arms retained
four fields even if only a player and an increment were used. Neither
requires a new Compact hint. The original MIR contains each constructor,
exact applied field types, SSA arguments and the full use inventory.

- [Rust 1.90 MIR scalar replacement](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs)
  excludes escaping locals and splits eligible places into component
  locals, repeating for nested results. Here the references are shared
  identities and GC roots. Only replace private wrappers. A read of
  a field containing a mutable player yields the original player, never
  a copy of its current hp. Keep the existing local promotion for private
  mutable structs. No new runtime storage or backend contract.
- [SCCP](../crates/kagari-mir/src/passes/constants.rs) used to stop at
  local loads. With a payload on the impossible arm, that arm's read
  blocked elimination even after promotion. Meet only variant facts at
  ordinary enum locals over all executable stores, including backedges.
  Inputs start varying, cells are excluded. Use the existing worklist and
  defer rewriting until convergence. No reaching-store assumption. Fold
  known tests before promotion and retain the ordinary marker for
  unreachable blocks with required installation evidence.
- Compose empty forwarding edges with [CFG simplification](../crates/kagari-mir/src/passes/cfg.rs)
  before memory analysis. Three price brackets in a nested conditional
  otherwise hid two producers behind an intermediate block argument.
  This moves the existing pass without replaying it. Keep loop and
  entry-origin restrictions. A residual direct tag folded by the memory
  pass also selects the corresponding edge and arguments.
- [Projection](../crates/kagari-mir/src/passes/memory/constructors.rs)
  admits exactly typed struct and array references alongside already
  admitted scalars in nonsuspending bodies. Check even ignored fields.
  Keep unproved storage, narrow conversion, wrong-variant and Host checks.
  No referent read moves. Keep checked initializers at their original
  points even when unselected. At this checkpoint the old range leaf
  counted as an allocation, including for safepoints. [Range values](architecture.md#range-construction-and-iteration)
  now follow the ordinary struct rules.
- At a [join](../crates/kagari-mir/src/passes/memory/constructors/joins.rs)
  require all incoming producers, exact single transfer of each, and
  only covered reads of the aggregate parameter. Each must transfer the
  latest constructor in its region. The consuming reads must precede
  further allocation, calls, writes and other barriers in the same entry
  region. Reuse the first projection destination per live column as a
  parameter. Replace repeated reads with typed moves. Compact aligned
  instruction, parameter and edge vectors before forwarding. The work
  limit covers the edge by demanded-column product. Facts expire with
  these edits and publication still requires independent verification.

The [component fixture](../crates/kagari-compiler/tests/fixtures/private-components.kgr)
checks identity, an ignored but trapping division, a changing loop tag
and an escaping call. For the [tariff calculation](../benchmarks/tests/fixtures/jit-shipping.kgr)
the nested join and repeated divisor lookup exercise the same rule without
objects. Both source and stripped execution use ordinary scalar or rooted
Compact transfers. Existing VL2 physical calls still exercise transport
independently. A materialized parameter, a mixed unknown variant or a
shared use lacking this proof retains its original allocation. W5 needs
a separate placement proof at the first escape.

**Work and image binding.** The first build produced different Core
instructions. Running its stripped game against the previous Core witness
correctly refused W2 and regressed by 1.651× JIT and 1.421× VM. Range
creation, two bound reads and cursor setup returned to the hot route,
raising private entries from 50,003 to 100,011 and objects from four to
seven. Reproduced with both CFG schedules. Refreshed
[the matched Core and Std products](native-registration.md#regenerate-the-bundled-images)
as one batch. Both counts returned to baseline. Keep strict admission
even when the mismatch is only a compiler change.

With native summaries and regions off, compare stripped KBC at 1,000,
10,000 and 50,003 iterations. Each old iteration allocated 48 bytes
in joined and quote, 32 in known. The new slopes are zero. At 50,003
only the initial two players (32 bytes), zero and one player (16 bytes)
respectively remain. Warm GC cycles fell from 9/9/6 to zero, root
visits from 54/9/24 to zero. At 4 KiB the same figures are 595/588/394
cycles and 3,570/588/1,576 root visits to zero. No payloads lost.
In joined the two reference/amount edges reach an indexed root choice
in NativeSsa. ARM64 retains the parity branch and loads the selected
player, checks the i32 update and writes the same object. No loop
constructor or heap call remains. The [hand control](../benchmarks/examples/raw_cranelift/joined.rs)
takes two preinitialized pointers and uses two selects. It omits GC
and materialization. Four pairs against none with latch, fastest in
two reversed three-level screens, give 1.021× (1.020–1.022).

**Serial release measurement.** Parent 6eebbb367 and matched new
compiler, M1 Max arm64 macOS 26.6.2, Rust 1.100.0, Cranelift 0.137.1,
default Cargo parallelism, warm build and file caches. Fresh stripped
checked compilations. Use [jit-calls](../benchmarks/README.md) with
`jit-call-controls` and no counting, dumps or cancellation. Six warm
batches then eleven samples per process. Set `KAGARI_CALL_VM=1` for
the interpreter and `KAGARI_CALL_HEAP_BYTES=4096` for pressure.
AB BA BA AB, medians in µs with paired B/A median and range and
median of each process's slowest batch. Use 50,003, except escaping
(5) and the VL2 scalar baseline (10,000). Game is the VL2 ControlFlow
reward loop.

| Case | Ordinary | Slowest | 4 KiB |
| --- | ---: | ---: | ---: |
| joined JIT | 1944.913→90.814 (0.047, 0.046–0.047) | 1947.531→91.407 | 1955.115→90.807 (0.047, 0.046–0.048) |
| joined VM | 4212.388→697.189 (0.166, 0.162–0.166) | 4402.779→699.649 | 4282.901→697.855 (0.164, 0.162–0.167) |
| known JIT | 231.528→118.124 (0.510, 0.502–0.511) | 238.419→118.836 | 252.916→118.16 (0.468, 0.460–0.469) |
| known VM | 2651.766→1175.433 (0.444, 0.436–0.454) | 2674.294→1203.212 | 2680.367→1190.795 (0.444, 0.438–0.449) |
| quote JIT | 1982.891→144.164 (0.073, 0.072–0.073) | 2003.66→145.508 | 2000.896→144.532 (0.072, 0.072–0.074) |
| quote VM | 6222.354→2168.504 (0.349, 0.346–0.350) | 6275.62→2185.538 | 6274.417→2167.961 (0.346, 0.344–0.346) |
| escaping JIT | 0.13→0.097 (0.744, 0.695–0.756) | 0.132→0.098 | — |
| escaping VM | 0.167→0.221 (1.320, 1.311–1.328) | 0.17→0.224 | — |
| game JIT | 263.245→263.353 (1.000, 0.999–1.005) | 266.009→265.018 | — |
| game VM | 14381.427→14493.729 (1.008, 1.003–1.017) | 14433.042→14795.354 | — |
| scalar JIT | 3.242→3.242 (1.000, 0.998–1.000) | 3.268→3.273 | — |
| scalar VM | 140.496→139.523 (0.993, 0.986–1.001) | 144.002→140.626 | — |

Components, shipping, game and scalar compile in 188→187, 186→187,
207→209 and 249→255 ms. Stripped sizes 2,676→2,516, 1,353→1,269,
12,942→12,867 and 32,060→31,985 bytes. Median verification on the JIT
runs 0.45→0.42, 0.19→0.17, 7.17→7.14 and 20.09→20.03 ms.
VM link 0.15→0.15, 0.09→0.08, 1.64→1.65 and 3.58→3.57 ms.
Link including JIT 3.19→2.84, 0.82→0.56, 11.14→11.19 and
62.86→62.85 ms. Machine bytes 3,824→3,240, 768→408,
15,324 unchanged and 117,868 unchanged. No persistent metadata added.

**Remaining sensitivity.** Escaping takes a single Host invocation
per update. The 167→221 ns interpreter result exceeds 5%. On the
same binary, switching only KBC gave 1.005 (0.999–1.007) with the old
worker and 0.922 (0.825–1.025) with the new worker. Even the old KBC
cost 220 ns there. The projected credit and escaping bodies match
exactly and all 1,160 words in ARM64 dispatch match, at different code
addresses. This isolates an executable effect but does not identify
the cause. In a separate loop summing `escaping(i & 1)` for 50,003
steps (175,010), four pairs gave VM 6.291→6.266 ms (0.994–1.000)
and JIT 373.3→373.8 µs (0.999–1.005). Both off preserved 100,006
private entries and 100,006 objects on both sides. Retain the short
entry discrepancy for NA07. No general VM speedup claim. On joined
the ARM64 body saves two fewer registers with no SP spills in the loop.

**Local contracts.** MIR memory, CFG and SCCP, compiler Release and
cancellation, runtime range checks, stripped fixed-library replacement
including a different step, enum quota, 112 diagnostic work routes,
fixture formatting, structure, Rust formatting, workspace and diagnostic
Clippy and diff checks passed. The structure check initially flagged a
qualified Inputs path, now imported. For LLVM 22.1.8, verify the IR
and emit Windows objects with `opt -passes=verify` and `llc -O2`
on isolated joined and shipping exports. Effect callback sites decrease
4→2 and 3→0 respectively. The combined fixture with `Unsupported::Reject`
still reports `UnsupportedFunction("LLVM operation")` on the existing
reference equality in known. No new LLVM lowering here. Full CI,
platform runs and W5 placement remain open.

### VL4. Persistent storage and compositional niches

- Apply the same decisions to fields, cells, captures, parked values,
  fixed arrays and Buffer. Script Vec and hash collections use those
  paths. Keep HashMap replacement order, failure cleanup and alias behavior.
  Exercise bool, char and spare discriminant niches, nested reuse,
  exhaustion, invalid encodings and oversized or recursive fallback.
- **Exit.** No per-element wrapper slope for eligible stored values after
  capacity setup. Show reduced element bytes for compact witnesses and
  unchanged scalar and reference strides. Test initialized absence versus
  vacancy, zero-sized bounds, overlap, shrinking, grow failure, forgotten
  roots, old objects after reload, incompatible successor rejection and
  metadata reclamation. Include the byte and time gates below.
- NA06 checks existing LLVM paths against shared layout decisions.
  [LA00–LA09](llvm-aot-design.md#implementation-and-evidence) own new
  LLVM coverage and loader evidence. NA08 owns shared continuations and
  JIT suspension. Exercise interpreted parking before that work lands.
  Require the complete VL1–VL4 contract on the interpreter and JIT at
  NA09. Preserve NA05-A dispatch coverage.

#### VL4. Compact scalar fields in ordinary structs

**Deferred out of NA05–NA09 (2026-12-17).** Removed from the active
NA05-C P2 plan. An audit of all 14 AWFY benchmarks under the current 8 B
word-rounded scalar tail and 16 B `SLOT_SIZES` steps
(`[16, 32, 48, 64, 128, 256, 512]`) shows negligible payoff on current
performance workloads: 0 B saved on `Storage`, `CD` (`f64` vectors and
single-scalar `TreeNode`/`CallSign`), `List`, `Towers`, `NBody`, `Json`,
`Sieve`, `Permute`, and `Queens`; 0 B saved on `SomVector` (24 B still
charges 32 B) and `SomEntry` in `Havlak`; and only rare or minor savings
(`Task`, `Ball`, `Variable`, `UnionFindNode`). Meanwhile, sub-word scalar
accesses touch VM shortcuts, macOS ARM64 assembly, Cranelift, LLVM,
`MappedStruct` allocation, DTO, reflection and reload validation.

Keep ordinary structs on word-sized scalar tails for NA05–NA09. Reactivate
this design only when sustained real-world server/game workloads with large
live heaps of multi-scalar structs (`i32`/`f32`/`bool`/`u8`) demonstrate
measurable memory-density or cache-miss benefits beyond intermediate
`SLOT_SIZES` classes. The design notes below are retained for that future
evaluation.

*Design sketch (retained for future reactivation):* Use natural scalar
widths and stable descending alignment together so equivalent field orders
have the same scalar footprint. Both decisions belong to persistent
storage. An ordinary struct keeps its identity, aliases and mutation
semantics. A `Vec<Point>` continues to store references, even when each
point occupies less space. Leave call ABI, frame slots, Host state and
Compact unchanged.

For example, [Point](../benchmarks/examples/runtime_storage/workload.kgr)
has two mutable `i32` fields. Today each occupies a scalar word. With
natural widths, `x` and `y` start at bytes 0 and 4 of one scalar word.
Writing `p.x` stores four bytes. An alias observes the new `x` and the
previous `y`. Both reads still produce the same canonical register values.
This saves one word even if the constructor and getter remain calls.

**One field map per exact application**

1. [Exec](../crates/kagari-exec/src/layout.rs) owns the substituted
   field type, declaration ordinal, visibility and mutability. Derive
   storage requirements from each field's verified domain, including
   private fields. A register carrier alone loses width and signedness.
   Keep the declared field identity for effects and alias analysis even
   when two fields share a word.
2. Generalize the [verified struct map](../crates/kagari-bytecode/src/verify/layout.rs)
   to describe the whole application. Bind target-dependent placement
   once using the allocator's size and charge calculation. Each ordinal
   resolves to a traced slot or a scalar byte offset with its width,
   alignment and encoding. Keep existing composite field recipes as
   aligned spans. Record physical counts separately from logical
   constructor inputs. Share the immutable result across constructors,
   getters, writes, [DTO](../crates/kagari-runtime/src/vm/dto.rs) and
   [reflection](../crates/kagari-runtime/src/code/reflection.rs), including
   types first reached through metadata. Retire independent calls to
   advance a field cursor. A later field can change the selected layout
   for an earlier one. Retain independent access and input checks.
3. Prepare constant addresses and typed operations for the VM and
   NativeSsa. Replace word-index assumptions in
   [field operands](../crates/kagari-runtime/src/code/aggregate.rs) and
   [native descriptors](../crates/kagari-exec/src/jit.rs). Use linked
   records when a byte displacement exceeds the immediate range.
   Check offsets, alignment, disjoint spans, counts and total size
   before installation. Discard an unrepresentable candidate and use a
   checked wider layout. Reject malformed input or an impossible object.
   No truncation, field search or policy choice on a hot access.

**Placement and access**

- Keep the [heap](../crates/kagari-runtime/src/heap/storage.rs) header,
  count encoding and contiguous traced prefix in declaration order.
  Only the scalar tail changes. Align each scalar to its natural width,
  round the tail up to whole scalar words and use the existing extended
  counts when required. Keep wide enum pairs adjacent and word-aligned.
  Retain current placement for other representations, including unit.
  No bit sharing within a byte, reference compression or flattening of
  nested shared objects.
- Use one byte for `bool`, `i8`, `u8`, two for `i16`, `u16`, four for
  `i32`, `u32`, `f32`, `char` and eight for `i64`, `u64`, `f64`.
  Reuse [scalar validity](../crates/kagari-exec/src/abi/representation.rs)
  at checked boundaries before narrowing. Preserve boolean and Unicode
  domains, sign or zero extension and floating-point bits. Initialize
  padding deterministically before publication. Use exact-width stores
  without reading or overwriting neighbors. Keep byte access exclusive
  of overlapping Rust word borrows.
- During placement, total the scalar bytes in four alignment buckets
  (8, 4, 2, 1). Compute checked prefix sums in descending alignment
  order, then visit fields in declaration order and advance the matching
  cursor to assign each offset. The scalar base is word aligned. Each
  admitted span has a size divisible by its alignment, so every earlier
  span is a multiple of the next alignment. Only final word rounding
  remains. Keep composite spans intact. This takes linear work per
  applied layout and constant scratch beyond the field map. No sorted
  field list, inverse map, per-object permutation or per-read lookup
  is needed for reordering.
- Compare the current word layout and this single compact candidate
  with the same [allocator geometry](../crates/kagari-runtime/src/heap/page.rs),
  including headers, rounding and individually allocated large objects.
  Prefer words on equal charge. Keep declaration-order sizing as a
  diagnostic control only. Share the allocator's classification rule
  and keep selection deterministic across tiers, profiles of live
  objects, module order and reload history.
- Preserve source evaluation order, once-only evaluation, fault order,
  completed writes, rooting and cleanup. Constructor staging and direct
  windows still count logical inputs. Audit VM shortcuts and ARM64
  dispatch, mapped constructors, allocation, forwarding, Cranelift and
  existing LLVM loads and stores for width and alignment. A missed
  inline or an unavailable immediate must preserve the selected map.
  All tiers accessing one heap must agree before enabling a candidate.
- The [mapped VM constructor](../crates/kagari-runtime/src/vm/aggregate/wide.rs)
  currently appends to temporary vectors in declaration order, and
  [native allocation](../crates/kagari-runtime/src/code/compiled.rs)
  excludes `MappedStruct`. Neither path establishes cheap compact
  construction. Prepare destination offsets for checked logical inputs
  and initialize the allocation directly when safe. Preserve bulk copies
  only for proven matching spans. Check for extra temporary allocations,
  lost direct allocation, changes in paired stores and locality of fields
  read together. A fixed address removes the need to compute a permutation
  during access but does not guarantee identical machine code or locality.
- Retain the map with its type environment. Compare the full physical
  contract on publication, including offsets, encodings and trace slots.
  Reject an incompatible live replacement even when total sizes match.
  Test old objects through retained and current callers, then reclamation.
  Apply existing quota and collection rules to the actual allocation.

**Static sizing check (2026-12-17)**

On the current 64-bit small-object path, add the 8-byte header, eight
bytes per traced slot and the word-rounded scalar tail. Round the result
to the first fitting page class. Each cell gives object bytes / charged
bytes. These are projections for individual allocations before the
tie rule. They supply no instance frequencies, timings or retained-page
measurements.

| Source and declaration | Words | Natural widths in declaration order |
| --- | ---: | ---: |
| [Runtime storage](../benchmarks/examples/runtime_storage/workload.kgr) Point | 24 / 32 | 16 / 16 |
| FloatPoint | 24 / 32 | 24 / 32 |
| Node | 24 / 32 | 24 / 32 |
| [Bounce](../benchmarks/suites/awfy/micro/bounce.kgr) Ball | 40 / 48 | 24 / 32 |
| [Richards](../benchmarks/suites/awfy/macro/richards.kgr) Packet | 48 / 48 | 40 / 48 |
| Task | 72 / 128 | 48 / 48 |
| IdleData | 24 / 32 | 16 / 16 |
| [Havlak](../benchmarks/suites/awfy/macro/havlak.kgr) BasicBlock | 32 / 32 | 32 / 32 |
| SimpleLoop | 72 / 128 | 56 / 64 |
| UnionFindNode | 40 / 48 | 32 / 32 |
| [DeltaBlue](../benchmarks/suites/awfy/macro/deltablue.kgr) Variable | 56 / 64 | 48 / 48 |
| [NBody](../benchmarks/suites/awfy/micro/nbody.kgr) Body | 64 / 64 | 64 / 64 |

Seven of twelve declarations cross a class. Alignment grouping adds no
class win in the original source orders. Those orders alone miss a
stability problem. Keep the three traced slots of Richards `Task` fixed
and enumerate the ten distinct width orders of its two `i32` and three
`bool` fields. Nine declaration-order layouts charge 48 bytes. The order
`bool, i32, bool, i32, bool` gives scalar offsets 0, 4, 8, 12, 16.
Its 17 bytes round to 24, giving 56 / 64 overall. Alignment grouping
always uses 11 bytes rounded to 16, giving 48 / 48 for all ten. This
static permutation check justifies a single order-independent sizing
rule even though the original benchmark already has favorable order.
It leaves the benchmark and the language's observable ordering intact.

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

**Evidence before enabling**

1. Attribute surviving allocations, peak live counts, post-GC retention,
   padding, class occupancy, field reads and writes to exact applications
   in diagnostic runs **after VL3 temporary elimination**. Estimate net
   savings including map memory. A large per-instance saving on a rare type
   may have little effect. In the static table above, the two largest
   charged-byte drops (Richards `Task` 72 → 48 B and Havlak `SimpleLoop`
   72 → 56 B, both dropping from the 128 B class) are heavily amplified by
   the 64 → 128 B gap in [SLOT_SIZES](../crates/kagari-runtime/src/heap/page.rs#L21)
   (`[16, 32, 48, 64, 128, 256, 512]`). Measure an intermediate size-class
   control (e.g., adding 80 / 96 B classes, which still fit well inside
   the 256-bit `PageHeader` bitmap) alongside compact scalar fields so
   allocator quantization savings are not conflated with sub-word field
   compression before paying the cross-tier VM/ARM64/Cranelift/LLVM/DTO/
   reflection rollout cost.
2. Compare words and aligned compact storage in isolated installations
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
3. Apply the [measurement gates](#measurement-gates) with normal and
   disabled expansion, source and stripped VM, actual JIT and existing
   LLVM coverage under NA06. Inspect executed allocation and field paths
   for added Runtime calls, fallback, checks, spills and code growth.
   Report charged bytes and retained pages separately. Require measured
   net benefit on a real workload and preserved safety and time gates
   before enabling compact storage. Remove experimental switches after the
   decision. Keep the word policy if the evidence fails.

#### VL4. Sealed Buffer elements and placement after binding (2026-12-17)

An initialized `Buffer<Option<bool>>` used an entire reference word per
value. A vacancy, `Some(false)`, `Some(true)` and `None` need four states.
The collector also visited every slot of a retained tail. These are
storage costs even with perfect inlining. Keep the register and root
carrier independent of storage. [Swift 6.0.3](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst#L155-L188)
assigns empty cases to extra inhabitants of a single payload and can pass
remaining inhabitants to enclosing types. [Rust 1.90](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_abi/src/layout.rs#L601-L625)
reserves a niche interval subject to field validity and layout. A Kagari
Buffer also has holes, an independent admission boundary, retained owners
and no usable pointer niche for a movable edge.

[Exec](../crates/kagari-exec/src/layout/storage.rs) assigns zero to vacancy.
Empty cases take one code each in declaration order. A single scalar case
occupies its own interval, including zero as a valid payload. Unicode
surrogates remain invalid. Take the smallest unsigned byte, halfword or
word covering the last code. Only immediate all-empty, bool and char
applications qualify on 64-bit installations. The original Buffer linker examined the verified declaration during
storage admission, even without constructor sites. The shared proof below
now resolves a direct parameter by identity and position per application. A second field or payload variant disqualifies
packing without ending the Host containment check. Recursive fields need
no expansion. The original comparison covered overlapping applications at
publication. Frozen definitions and retained demands protect owners across
intervening versions. No object points into an image table.

Only sealed operations can write these bytes. VM admission checks
immediates before a destructive move. The JIT consumes verified canonical
words. A vacant load faults after bounds and pending-write forwarding.
The collector sees a scalar tail. Release and shrinking clear retired
codes. Prefix conversion originally checked occupancy before allocation and
decoded into rooted fixed arrays. The next step removes this conversion. Char now fits the
existing 33-bit signed payload. LLVM consumes this scalar constructor
directly or retains the window callback where staged roots need retirement.
See the [Runtime contract](architecture/runtime.md) and
[LLVM selection tests](../benchmarks/examples/llvm_ir/tests/banks.rs).

**What the first attempt missed.** The [two scans](../benchmarks/tests/fixtures/jit-flags.kgr)
of 10,000 elements initially regressed 9.5% in JIT and 15.3% in VM.
The VM called out of line for each encoding. Inline the checked codec
and keep two-pass prefix conversion out of that frame. Immediate inputs
cannot carry Host or scoped edges. Keep those graph checks on reference
inputs. The first CLIF path decoded, rebuilt a root, then extracted the
same test and bits. Reuse those values at their exact SSA definition in
each expansion and retain the canonical root for material uses. For a
binary domain whose payload comes first, the tag already identifies the
later case. The encoder can use a scaled ordinal without a comparison.

The remaining ARM64 loads came from two different decisions.

- The pre-link count gave the owner seven potential bank exchanges
  against two reads and one write. The installed accesses were local but
  each iteration still loaded the owner from the root bank. Keep access
  counts and the compressed live map at verification. Estimate
  [synchronization](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs)
  in framed lowering from actual installed effects and proved guards.
  Count general-entry replay. Field replacement uses the same operation
  PCs, with its own stronger escape rules. Sorted transfer points and
  a binary search per run replace transfer flags per decoded instruction
  and the verifier's per-root interval counters. Cost depends on changed
  live bits, runs and sites. Never enumerate all live slots at every
  site. Placement changes no GC, miss or retirement map.
- A successful sealed allocation already has the immutable capacity
  in its evaluated argument. Reuse the fixed-array binding for a unique
  local after installation, including successful replay. The original
  root remains authoritative across collection. Read the physical header
  for other receivers. [Go 1.24 loopbce](https://github.com/golang/go/blob/go1.24.0/src/cmd/compile/internal/ssa/loopbce.go#L103-L221)
  recognizes the induction phi, checks dominance and excludes overflow.
  Kagari uses the existing all-input edge solver on rotated loops. Both
  a counted latch and an explicit positive increment preserve the lower
  bound only when returned to the exact stepped column with the same
  limit. A checked overflow cannot reach the latch. Wrapping requires
  a unit step and strict comparison. Only deferred exact operands can
  share this proof. A staged window, different extent or unknown edge
  retains its check. The reverse scan keeps its checks.

The JIT now emits constants directly at their scalar width. A constant
`1` or `3` no longer appears as a runtime truncation during branch
simplification. No speculation of arithmetic, loads or conditional
effects was needed. Intermediate medians on this machine were 26.76 µs
after local encoding changes, 25.21 after placement, 23.68 after
width and admission changes, 22.12 after capacity binding and 20.54
after using the forward proof. These comparisons identify mechanisms.
Use the matched runs below for acceptance.

**Matched release screen.** Compare 4df91c185 and this change on the
M1 Max, macOS 26.6.2, rustc 1.100.0, Cranelift 0.137.1, default build
parallelism and warm build and file caches. Use release kagari-bench
with jit-call-controls, checked, one worker at a time, AB BA BA AB,
11 warmed samples per process. Compile the fixture once via
`jit-calls compile`, then `jit-calls flags.kbc flags 10000 10000`
or `votes` with the same arguments. Use 49995000 for the `plain`
checksum. Set KAGARI_CALL_VM for stripped interpretation or both
KAGARI_JIT_NO_SUMMARY and KAGARI_JIT_NO_REGIONS for the off control.
Heaps below give KAGARI_CALL_HEAP_BYTES overrides to the default policy.

| Path | Before process medians (µs) | After process medians (µs) | Paired median (range) |
| --- | --- | --- | --- |
| Option JIT | 25.76/25.73/25.74/25.86 | 20.54/20.61/20.54/20.60 | .798 (.797–.801) |
| Option off | 25.78/25.75/25.89/25.75 | 20.51/20.52/20.57/20.50 | .796 (.795–.797) |
| Option 98304 B | 26.10/26.14/26.15/26.22 | 20.50/20.53/20.51/20.52 | .785 (.783–.785) |
| Option VM | 818/814/806/818 | 854/857/855/841 | 1.048 (1.028–1.060) |
| Plain i32 JIT | 12.37/12.38/12.18/12.18 | 10.58/10.57/10.54/10.60 | .861 (.853–.870) |
| Plain i32 VM | 421/418/420/423 | 394/392/393/395 | .936 (.932–.937) |
| Vec of user Vote JIT | 47.08/46.27/46.30/46.10 | 39.35/38.66/38.69/38.63 | .836 (.836–.838) |
| Vec 220000 B | 49.80/49.01/49.15/49.25 | 39.44/39.77/38.87/38.64 | .791 (.785–.811) |
| Vec VM | 2580/2598/2608/2552 | 2601/2590/2592/2554 | .999 (.994–1.008) |

The VM Option margin is narrow. One process pair exceeded 5%. The
median of worst batches went from 825 to 861 µs and JIT from 25.83 to
20.76 µs. Keep the VM control when extending storage. Cold source
compile (seven fresh compiler processes per group) took .994 of
baseline (.993–1.002). For Option, stripped verification took 16.39→16.44
ms, VM link 2.86→2.86 ms, JIT link including preparation 39.57→38.84
ms, JIT itself 36.35→35.67 ms and plan time 104→111 µs. Whole image
code was 74,040→73,192 B and peak process RSS 48.56→48.92 MiB.

[Hand CLIF](../benchmarks/examples/raw_cranelift/packed.rs) uses the
same captured capacity, proven forward store, reverse decrement,
index, vacancy and sum checks, eight-byte header and byte clearing.
It reserves host backing outside timing and excludes allocator, GC and
OOM handling. Two opposite orders across none, speed, speed_and_size
with both loop forms selected speed_and_size without --latch. Four
fresh pairs gave 18.87/18.76/18.75/18.77 vs 20.55/20.51/20.54/20.56
µs, 1.094× (1.089–1.096). This is one array control.

**Separate work counters.** The jit-dump build at 1,000/10,000 elements
charged one owner at 8,008/80,008→1,008/10,008 B. Only allocation
crossed the Native boundary. Wire 111 retained the reverse check at PC
46 and eliminated the forward bounds branch at PC 32. ARM64 uses
`strb` and `ldrb`. The two scans lost 20,000 root-table and 20,000
capacity loads at 10,000 elements, plus the per-write Host check.
Neither loop spills. The independently growing Vec kept 14/18 objects
and 34/46 private calls. Charges fell 16,984/262,776→2,672/33,424 B.
At 10,000, collections fell 1→0 and scanned edge slots 2,050→0. These
are requested allocation totals, not retained-live-byte measurements.

**Checks and limits.** Strengthened the signed loop proof with a split
latch, staged operands, an unrelated step and a wrong count. Stripped
VM and actual JIT checks cover shorter successive owners and old aliases,
simultaneous roots, overlap, failed moves, forwarding before vacancy,
replay, quota precedence and shifted tails. The halfword control checks
code 256. A retained owner crosses a publication with no new reader,
then a later reader observes the original elements. SDK and Native schema
char checks and LLVM 22.1.8 projection and executable checks passed.
The collecting-repeat regression had a stale first-use expectation also
reproduced by earlier binaries. The measured cold path has two Runtime
entries and one private leaf, warm one plus two. Retain three physical
entries, the live argument through collection and all mutation assertions.
The 122 call-control routes including charged tail bytes passed, as did
the structure, formatting, workspace and diagnostic Clippy and diff checks.
The initial diagnostic lint concerned fixed groups of four test codes,
now checked with an exact array slice.

Keep the split between a declaration proof and physical storage. The
binding is available without expansion and for either payload position.
The 10× case scales with capacity and keeps one owner. No KBC or ABI
identifier changed.

#### VL4. Fixed arrays from declaration evidence (2026-12-17)

An array of `Option<bool>` could arrive from a DTO, a repeat or a Buffer
snapshot. The Buffer adapter knew the physical width but a program with
only array parameters could lack both the import and the constructors.
Moving the proof to the [verified catalog](../crates/kagari-bytecode/src/catalog/graph.rs)
lets the VM, DTO, reflection, CLIF and offline LLVM projections use one
[layout](../crates/kagari-exec/src/layout/storage.rs). Keep the Swift and
Rust validity distinction above. Kagari must preserve vacancy on a Buffer
and exclude it on a published fixed array. No source, SSA or machine
preparation is added to interpretation. The independent Host containment
walk and the complete declaration checks at reload remain necessary.
One immutable recipe per eligible declaration replaces the Buffer-only
map by application. The [replacement check](../crates/kagari-runtime/src/code/reload.rs)
compares the parameter position, payload domain and tag order after
relocation, even when an intermediate version has no importer.

A prefix of three flags now fits a 16-byte owner. With a live Buffer and
its parent a 48-byte quota admits the snapshot. At 32 bytes the same
copy fails for capacity, but a hole still traps first. Check occupancy
before allocating, then copy raw chunks. Heaps, adapters and both native
backends retain the original bounds and publication points. A leased
[VM record](../crates/kagari-runtime/src/code/control.rs) uses 16 bytes
per packed local or scalar constructor local. Ordinary edge access
continues to carry zero in the existing extension. The ARM64 segment
reads the same checked layout without reconstructing an enum descriptor
or leaving the register window. Other targets use Rust. See the
[access contract](architecture/runtime.md#arrays-buffers-and-guards).

**Performance diagnosis.** In the first implementation both compressed
operations left the ARM64 segment, costing 1.404× on the fixed control.
Staying in the segment brought this to 1.054×. Matching `Some(v)` still
left it once per payload. The [payload reader](../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
now checks the presence bit, active variant and zero bank offset before
extracting the signed field. The portable loop uses the same checked
field reader as the effect path. Boxed data, invalid tags and Host
checks retain their original path.

The [seat reservation control](../benchmarks/tests/fixtures/jit-seating.kgr)
copies 500 rows, sells adjacent seats without crossing aisles or row
boundaries, then compares the trial against the original. Each row has
16 new bookings. At first the JIT needed 1.157× with expansion and
1.172× without it. Each check of an empty case in the middle-payload
layout rebuilt a 64-bit word from one byte and masked out its tag again.
Stores took a known variant, built a word and rediscovered the variant.
This was lost producer information in CLIF lowering.

* At that checkpoint a Cranelift table forwarded codes and constructor
  parts. P0-5 retired the table. [Shared enum lowering](../crates/kagari-codegen/src/compact/physical/enumeration.rs)
  consumes a verified layout and the working graph's tag proofs. A
  remaining call carries the complete immediate. A packed array or Buffer
  [access](../crates/kagari-codegen/src/compact/physical/access.rs) converts
  between storage codes and the live value at the actual load or store.
* [Installed extents](../crates/kagari-runtime/src/code/compiled/extents.rs)
  attach only to single-writer roots. Success of from_fn or prefix copy
  proves the count. Whole-array copies inherit the source count through
  exact operands, including chained copies in different blocks. Keep
  distinct identities, effects and allocation checks. Unresolved sources
  use the header. The sparse propagation walk runs only for actual copy
  candidates. The [shared guard solver](../crates/kagari-codegen/src/compact/guards.rs)
  now follows the seed copied before the condition and accepts either
  signed or widened indices on the proven nonnegative edge. This removed
  redundant checks but left 1.078× on the unexpanded control.
* The remaining predicate selected true and false after producing a
  canonical comparison result. The historical CLIF choice fold, retired at P0-3,
  forwarded such a result only for equal widths and the exact 1/0 arms.
  An arbitrary nonzero condition still needs a select. All 22,000
  unexpanded calls remain private.

**Matched screen.** Use the machine, release flags, warmed caches,
single worker, checked execution and AB BA BA AB process order in
the Buffer screen above. Baseline af2ea0f1b compiled both fixtures once.
Both builds used the exact stripped bytes. Run `jit-calls` on
[jit-flags](../benchmarks/tests/fixtures/jit-flags.kgr) with
`fixed 10000 10000` or on the seating fixture with `seating 10000 8000`.
The VM and off controls use the switches above. The tight rows set
KAGARI_CALL_HEAP_BYTES to 98304 and 220000 respectively. These caps
fit both layouts but do not force identical collections. Each entry
is a process median of eleven unobserved samples, in microseconds.
Ratios use paired medians. The last time row compares the same fixed
work to hand CLIF, and the compile row gives milliseconds for seven
fresh source compilations per group.

| Workload | Before | After | Ratio (range) |
| --- | --- | --- | --- |
| Fixed JIT | 20.69/20.3/20.29/20.31 | 19.31/18.95/18.97/18.96 | 0.9335 (0.9332–0.935) |
| Fixed off | 20.71/20.27/20.3/20.9 | 19.31/18.95/18.95/18.97 | 0.933 (0.9075–0.9349) |
| Fixed VM | 357.62/359.39/355.48/357.98 | 306.5/305.75/308.42/301.58 | 0.8539 (0.8424–0.8676) |
| Fixed tight | 20.66/20.6/20.27/20.28 | 19.52/19.52/18.95/18.94 | 0.9399 (0.9339–0.9473) |
| Seating JIT | 42.53/41.72/41.07/41.13 | 26.34/25.86/25.85/25.85 | 0.6242 (0.6193–0.6295) |
| Seating off | 47.65/47.61/46.79/46.73 | 49.84/48.51/49.97/48.42 | 1.0412 (1.0189–1.0679) |
| Seating VM | 1139.5/1140.53/1135.85/1140.51 | 1045.66/1041.23/1045.51/1022.66 | 0.9153 (0.8967–0.9205) |
| Seating tight | 37.75/37.78/37.21/37.1 | 26.32/26.3/25.85/26.61 | 0.6968 (0.6947–0.7173) |
| Buffer JIT | 20.58/20.56/20.59/20.55 | 20.5/20.64/20.58/20.52 | 0.999 (0.9963–1.0038) |
| Buffer VM | 855.77/866.78/867.72/856.34 | 717.42/717.7/725.76/713.17 | 0.8346 (0.828–0.8383) |
| Plain JIT | 10.72/10.56/10.57/10.48 | 11.14/10.85/10.84/10.84 | 1.0303 (1.0254–1.0391) |
| Plain VM | 391.66/391.33/394.73/389.58 | 389.6/396.44/390.99/386.01 | 0.9928 (0.9905–1.0131) |
| Vec JIT | 39.38/39.57/39.33/39.43 | 39.36/39.5/39.29/38.62 | 0.9986 (0.9795–0.9994) |
| Vec VM | 2601.92/2582.19/2605.35/2561.35 | 2512.35/2511.97/2520.12/2467.98 | 0.9664 (0.9635–0.9728) |
| Hand CLIF → fixed | 18.11/17.56/17.58/17.57 | 18.96/18.96/18.96/18.96 | 1.0787 (1.0474–1.0797) |
| Cold source (ms) | 233.28/233.49/235.21/233.3 | 231.56/232.07/231.6/232.31 | 0.9933 (0.9847–0.9958) |

The [hand control](../benchmarks/examples/raw_cranelift/packed.rs)
initializes every byte to None, checks the complete postcondition and
uses the same reverse bounds, decrement and sum faults at Compact PCs
40, 37 and 52. Retain the earlier preallocated storage limitation. Of
none, speed and speed_and_size with both loop placements in both orders,
`raw_cranelift none --fixed --latch` gave the fastest median. The JIT
retains the single repeat helper and the verified reverse bound, with
one byte store and one byte load per item. The seat trial also retains
one Native copy. Disabled expansion still costs 4.1% over baseline and
one pair exceeded 5%. Its material calls must reconstruct the complete
word, so keep this as a separate control.

For fixed, verified decode took 16.56→16.68 ms, link 39.71→40.11 ms
including code generation 36.48→36.86 ms, planning 113→122 µs. Text
73624→73632 B covers the entire image. Process peak RSS 48.84→48.98
MiB. Median worst batch 20.61→19.27 µs. For seating, verification took
5.35→5.37 ms and link 3.64→3.40 ms including code generation 2.58→2.34
ms, planning 25.2→27.1 µs. Text 3072→3152 B, peak RSS 45.92→46.15 MiB
and worst batch 41.67→26.60 µs. Off text 3328→3604 B, worst 48.06→50.16
µs. Stripped VM link 2.87→2.91 ms on plain and .984→1.010 ms on seating.
Process RSS does not isolate compiler memory.

**Work and checks.** With jit-dump and KAGARI_JIT_METRICS, fixed charged
8008→1008 B at 1000 and 80008→10008 B at 10000 for one object.
Seating charged 160016→20016 B for two. In the baseline warm call a
collection traced the original 80008-byte array and visited 10000 slots.
After packing that call needed no collection. A 20016 B quota triggered
collection and reclaimed both previous arrays with zero edges. These
are different trigger points. ARM64 KAGARI_JIT_DUMP of the active
seating entry shows three SP-relative single loads/stores before and
after with expansion and zero in each unexpanded entry. The unexpanded
entry retains three direct sites and no Runtime transfers for those
calls. Frame saves and shared fallback copies are excluded.

The [route screen](../benchmarks/tools/jit_calls.py) passed 127 controls,
including both scales, the plain bank and the independent trial with
and without expansion. Verified [array callbacks](../crates/kagari/tests/fixtures/embedding/jit/array-bulk.kgr),
overlap, alias separation, GC, quota and fault precedence, scalar choice
validity, induction through copies, mixed ARM64 layouts, reflected reads
and writes around Host rejection, SDK round trips, a retained snapshot
across an intermediate publication, historical quota and actual JIT.
LLVM 22.1.8 projected a stripped declaration-only signature and executed
Unicode and fault checks. All changed fixtures passed formatting.
Structure, Rust format, workspace and diagnostic Clippy and diff checks
passed. The first Host test inspected the old pointer tail. It now
asserts the rooted array identity, length, actual tag and mutation.
The original test-only NativeTargets initializer and two qualified paths
were repaired. Segment base access moved to the projection owner.

**Decision.** Keep one declaration-derived encoding and the existing
register ABI. It scales by element capacity and declaration count, needs
no hot-path type search, and works without optimization. A differently
ordered payload revealed the cost of materialization. Keep the off
control and the live-byte distinction for the next layouts. Nested
spare codes, persistent wide groups, fields, cells, captures, parked
state, retained-live accounting, non-host coverage and CI remain open.

#### VL4. Nested domain reuse (2026-12-17)

The first fixed-array layout has one interval per
declaration, but a nested scalar enum still entered a persistent object as
a managed payload. For `Some(Some(false))`, a child immediate cannot
serve as a direct object and the outer wrapper had to be allocated.
Use the same [Swift single-payload](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst#L155-L188)
principle above. Kagari must also keep checked payload projections,
vacancy, the managed register bank and a full ordinary outer tag.

Give each legal child state its zero-based ordinal in declaration
order. Remove the child's vacancy and the Unicode surrogate interval.
An outer immediate with a child uses its normal tag, payload-presence
bit and the ordinal. Check the outer tag before rebuilding the child.
Its stored codes reserve zero exactly once. Thus `Option<Option<bool>>`
distinguishes the two booleans, inner absence, outer absence and an
uninitialized slot. The ordinal is a property of the verified child
application. It is never a guessed pointer tag or a spare integer.
An equal parent and child bit pattern is possible and supplies no
object identity for DTO ancestry. Preserve logical semantic depth.

Resolve single-payload declarations by following their one relevant
field, independent of declaration order. Collapse known wrappers to
a count of additional empty cases and at most one type parameter.
Unresolved recursive declarations, inadequate width, additional
payloads and unsupported leaf domains retain their checked carrier.
The verified application supplies the child codec to projection and
construction through leased aggregate sites and NativeSsa. No new
Compact operand, heap header or per-value side table. All-empty
Ordering uses the tag itself as the ordinal in the linked string leaf.
Drop its single-edge reservation and miss path. Other reference
variants and 32-bit execution keep the previous checked carrier.

**First screen.** Compare cb1f58146 and the first Rust handler on the
fixed-array machine and protocol above. Compile
[jit-niche.kgr](../benchmarks/tests/fixtures/jit-niche.kgr) once with
the baseline. Verify each fresh process on those bytes. At n = 10,000,
`niche` sums to 20,000 and `catalog` to 40,000. Use 393,216 and 32,768
byte limits respectively for constrained runs, allowing both versions
to hold their live values. Use the diagnostic build only for counts.

| Work, per invocation | Baseline → new | JIT relative, normal / off / constrained | VM relative, normal / constrained |
| --- | --- | --- | --- |
| Nested flags | 7,501 → 1 object, 200,008 → 10,008 B | .558 / .555 / .553 | .972 / .969 |
| UTF-8 catalog search | 28,752 → 2 objects, 460,256 → 256 B | .683 / .688 / .703 | 1.074 / 1.098 |

Every lookup batch kept 28,750 comparison leaf calls. Default JIT
image text fell from 62,988 to 62,024 B, planning 104→107 µs,
compilation 32.18→29.79 ms, process peak RSS 48.2→48.1 MiB.
Source preparation was 1.001 of baseline, VM verification 13.42→13.29 ms,
link 2.37→2.34 ms. The existing fixed array took 1.015 JIT and .994 VM,
seating took 1.035 off and .981 VM. Two costs remain visible.

* The VM now leaves the ARM64 segment on a nested projection or
  constructor. Compare a direct implementation with the Rust handler,
  preserving the operand validation, original PC and staged-root commit.
* The fastest handwritten control (`speed --niche --latch`, 18.02 µs)
  still beats the JIT (34.6 µs). It includes initialization, the same
  one-byte store and load, decrement, reverse bounds and sum faults
  (PC 50, 53, 100), omits allocation as above and uses one arithmetic
  state selection. The emitted code still constructs a managed word
  across a join. It tests the same outer case three times on some
  paths. Source lowering merges all failures before each next arm,
  losing the branch-specific knowledge before MIR simplification.
  Measure these separately before drawing a backend conclusion.

**ARM64 correction.** Reuse the sorted local storage sites, already
needed for packed array access. A root local has one exact type. An
enum uses the child codec and the two spare bytes of the same 16 B
record for the outer tag. A one-based site ID shares the prepared
extension with existing aggregate IDs under the verified word limit.
No per-instruction growth. The array codec and nested operations now
share ordinal validation. Only the nested boundary closes or reopens
the surrogate gap. Test the tag before writing the destination, retire
the sole outgoing root after publication and stop before the operation
on a pending Host check. Multi-root windows and portable execution keep
the Rust handler. No summary or inline choice enters this decision.

Repeating the comparison on the same stripped bytes resolved the VM
regression. Nested VM took .741 (.731–.759) and .747 constrained,
catalog VM .912 (.907–.918) and .934 constrained. Fixed and seating
VM took .992 and .977. VM verification took 13.18→13.19 ms, link
2.34→2.42 ms and process peak RSS 44.9→45.2 MiB for nested flags.
JIT took .555 and .698 for flags and catalog, seating off 1.021.
The repeated source match checks are still present.

The 131-route diagnostic includes the allocation and comparison
counts with summaries and regions disabled together and enabled.
Focused tests exercise ARM64 and portable commits, wrong variant PC,
GC, Native reconstruction and output, the 32 B full-heap comparison,
SDK source and stripped conversion, deferred and staged CLIF inputs,
and LLVM offline and actual linked paths. The Unicode witnesses cover
both sides of the surrogate gap and trailing empty variants. Use the
existing history checks for the unchanged lease boundary. The 32-bit
fallback, full CI matrix and wide persistent groups remain outside
this evidence.

#### VL4. Shared pattern decisions (2026-12-17)

**First loss.** In `Some(Some(false))`, a false outer test rules
out all remaining Some patterns. A false inner bool test only rules
out this arm. The former lowering routed both to the next arm,
so even optimized Compact read the outer payload three times.
No backend can reliably infer which fact held before that join.

[Rust 1.93 match lowering](https://github.com/rust-lang/rust/blob/1.93.0/compiler/rustc_mir_build/src/builder/matches/mod.rs#L2050-L2265)
partitions candidates by a common test, stopping before a candidate
would need duplication and continuing with a shared remainder.
[Checked lowering](../crates/kagari-compiler/src/source/lower/expr/patterns.rs)
uses this rule for adjacent rows selecting the same variant and
single observed field. An already evaluated enum and its immediate
field are stable. A mutable field behind a reference can change
across a failed guard. Keep those reads, binding publication, guard
effects and arm scopes separate. Preserve checked declaration and
layout registration, including uninhabited fields. Two complementary
bool literals need just one branch when the first is unguarded.
Other decisions keep their ordinary order. No arm is duplicated or
reordered. Scan each group at its own pattern depth and recurse only
when removing a common constructor.

[MIR forwarding](../crates/kagari-mir/src/passes/memory.rs) now
uses already proved branch outcomes when counting predecessors of
a later isolated variant test. In particular eliminating the inner
None mismatch can expose the outer complement in the same traversal.
Keep unknown and back edges. Only substitute a constant this way.
Dominance and memory intersections still include all original edges.
Proofs live only through that pass and edits still wait for CFG use
to finish. No persistent metadata or extra interpreter preparation.

**Evidence.** Same serial protocol and source as the nested screen,
fresh stripped bytes for each compiler against 59aa09aff. The
[compiler oracle](../crates/kagari-compiler/src/tests/passes/enums.rs)
first failed on three reference projections. After grouping it still
failed on three tags. Release Compact now has two tag tests and one
projection per level, and the guard's one mutation remains visible
to the next arm. All six focused compiler tests and fourteen memory
tests passed. Bundled image check found no stale product. All 131
call probes and four selected LLVM routes passed. No old KBC rewrite
or LLVM expansion is required.

| Workload | JIT relative | Summaries and regions off | VM relative | ARM64 text |
| --- | --- | --- | --- | --- |
| Nested flags | .706 | .691 | .791 | 568→496 B |
| Catalog | .978 | .977 | .921 | 1,364→1,332 B |

KBC 15,385→15,310 B, cold preparation .981, verification 13.30→13.41
ms, VM link 2.40→2.37 ms, JIT compile 30.52→29.81 ms, peak RSS
48.39→48.53 MiB. All search calls and heap counts were preserved.
The remaining gap is measurable even with no expansion. Using
`speed --niche --latch` with updated sum PC 72, fresh pairs took
23.90 vs 18.02 µs (1.326×). The store joins three tagged immediates,
then shifts twice and multiplies to recover a byte. The handwritten
control uses the state directly. Investigate representation at the
existing SSA join independently of any branch folding.

#### VL4. Bounds on a reverse scan (2026-12-17)

**First loss.** Fill a length-`n` array while `i < n`, then scan
backwards with `while i > 0 { i -= 1; ... }`. Compact retains both
tests. NativeSsa already relates the widened count to the receiver.
The forward guard knew `0 <= i < n` but discarded the resulting
`i + 1 <= n`. The zero-trip path and the increment meet before the
reverse loop. Neither that join nor the new countdown parameter had
a known interval. Even a plain integer Buffer executed a decrement
overflow branch and a bounds branch per read.

[Go 1.25 loopbce](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/ssa/loopbce.go#L107-L180)
recognizes a phi, direction, dominating loop test and non-wrapping
step. Kagari must also cover the join of two loop exits, explicit
backedge tests and two overflow modes. [Guards](../crates/kagari-codegen/src/compact/guards.rs)
keeps the unit increment proof independently. A nonnegative constant
strictly below a signed count proves the latter positive. Propagate
that evidence after ordinary guards, with the same all-input rule and
remaining per-block capacity. Only a positive operand licenses the
unit decrement here. No unchecked inference from a backedge alone.

The [shared difference domain](../crates/kagari-codegen/src/compact/guards/state.rs)
now replaces the separate countdown walk. At the guard a positive
`x` and a bound `x <= n` give `0 <= x - 1 < n`. The use must still name
the same widened extent. An unrelated column or stale staged receiver
keeps the dynamic check. A decrement from zero can be representable
while the resulting negative index fails.
A loop starting at one can still attempt a read from a zero-length
array. In particular keep that check in the seating trial.

Only the existing per-PC proofs survive into native emission. CLIF
and LLVM consume these with the same validity as the original body
and installed length facts. Keep vacancy, addition overflow, polls
and fault PCs. No new KBC or VM work. The interpreter does not run
this SSA analysis. Sparse maps and worklists die on return from
planning. This avoids a second persisted range representation. Keep
the cost of the additional native planning visible below.

**Evidence.** Same M1 Max, release builds and serial four-process
pairs as the nested screen against c48773aa4. Reuse identical stripped
KBC and the 10,000-element inputs. Times exclude diagnostic counters
and compilation. No other branch or encoding changes in these pairs.

| Case | Median paired ratio | Range |
| --- | ---: | ---: |
| Plain Buffer | .819 | .817–.823 |
| Optional Buffer | .924 | .923–.926 |
| Fixed flags | 1.000 | .970–1.002 |
| Nested flags | 1.000 | .975–1.003 |
| Seating | .987 | .987–.989 |
| Seating without summaries or regions | .969 | .968–.973 |
| Catalog | 1.001 | 1.000–1.007 |

The [signed-loop test](../crates/kagari-codegen/src/compact/guards/tests.rs)
first lacked both proofs. It distinguishes an unrelated length,
a conflicting second input, an overshooting step and testing the old
counter on the latch. In the nested ARM64 dump the reverse loop has
neither guard at PC 50 nor 53. PC 72 still checks the sum. There is
one 10,008 B array, no scanned edges and one allocation helper at PC 4.
Machine text fell 496→436 B. Local planning took 102→110 µs,
verification 13.21→13.10 ms, JIT compile 29.24→29.25 ms, setup
31.87→31.89 ms and peak RSS 48.26→48.56 MiB. Seating planning took
28→34 µs, compile 2.35→2.31 ms and image text 3,148→3,120 B.

[Hand CLIF](../benchmarks/examples/raw_cranelift/packed.rs) now uses
the same proof in all three scans, keeping Buffer vacancy and checked
sums. The earlier 18.02 µs nested denominator included the two checks.
After their removal a two-order screen over CLIF levels and loop forms
gave 13.24 µs (`speed --niche --latch`), 12.60 µs (`speed --fixed`)
and 14.11 µs (`none --packed`). The production loops still take
23.93, 18.97 and 18.97 µs respectively. Continue with code selection
and representation at joins. The next comparison must use these
stronger controls.

Seven focused guard tests, three actual JIT integration cases, two
offline LLVM bank checks, the 131-route diagnostic and local repository
checks passed. The seating control retained 22,000 private transfers
without expansion. The LLVM sample checks existing array and effect
paths, not the full countdown matrix. CI owns the broader suite.

#### VL4. Packed choices across joins (2026-12-17)

**First loss.** For `if ... { Some(v) } else { None }`, both
constructors know their tag and bits. A store after the join asked
for the root word first, so even a store-only value had to assemble
two tagged immediates and decode the chosen one. A second loss was
independent. Only after Cranelift discards dead projections can some
arms be seen to compute pure integers. Looking only before that cleanup
kept branches even with the right representation.

The [expansion analysis](../crates/kagari-codegen/src/compact/graph/inline.rs)
joins the consumer's verified layout to the existing constructor table
only for parameters with immediate constructors on every input. Actual
outgoing snapshots are separate values. [CLIF flow](../crates/kagari-codegen-cranelift/src/jit/compact/lower/flow.rs)
binds one scalar variable per such parameter and instantiation, including
recovery entries. Request the physical code first. Real managed uses
still request the original word. A missing local fact uses the live
root, never a pointer retained across a poll. No new type evidence,
serialized hint, cached machine value or interpreter analysis. The
existing LLVM path retains ordinary managed inputs. A loaded valid code
can test a binary payload by excluding the other tag. Check vacancy
before using this property. Only interior intervals need both bounds.

[LLVM 22 SimplifyCFG](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/Utils/SimplifyCFG.cpp#L3442-L3532)
checks speculation legality and cost separately before replacing a
two-entry phi. [InstCombine](https://github.com/llvm/llvm-project/blob/llvmorg-22.1.0/llvm/lib/Transforms/InstCombine/InstCombineSelect.cpp#L119-L178)
uses the weight of a tested bit to simplify a choice of constants.
Kagari has no reliable branch weights here. Keep the original early
constant fold for graphs without e-graph cleanup. After cleanup,
the pre-P0-3 postorder traversal reused the same single-result transfer rule for exclusive, non-cold
arms. Allow at most the work of a mask, test, widening, adjustment and
selection on the path previously skipped. Bound total movement to two
additional constants per operation plus a constant result. Recount
every moved instruction at a parent. Except for the later [immutable capture proof](#vl4-immutable-captures-and-surviving-calls-2026-12-17), no loads, divisions, checked
arithmetic, stores, arguments to the arm or secondary differing results.
If the local budget runs out, keep this branch and all other proofs.

When both results are `(x & m) + base` with the same input and mask,
a disjoint bit test on `x` can extend the mask if setting the bit
increases the base by exactly its weight. Keep the original arithmetic
width and only use modular CLIF adds. This covers ordinary flags
independently of enum layout. In the nested example the forward store
now computes `(i & 3) + 1` as in the stronger handwritten control.
An unrelated input, an overlapping or multi-bit test, or a different
delta retains selection. The reverse scan keeps its checked sum.

**Selection evidence.** Before the reverse proof, adding packed join
arguments alone saved 32 B but took .994 of baseline. Combining that
change with shallow if-conversion made the nested scan 6.5% slower
than shallow conversion alone. Rechecked after the proof, converting
larger arms while retaining the tagged words still took 20.8 µs.
Passing codes and folding complete choices took about 16.3 µs. Moving
constants to preheaders did not resolve the repeated mask test.
Combining projections did. Discarded the additional constant placement,
a special bool projection and a separate extending-load path. Keeping
only the ordinary full interval check instead of using known endpoints
took 14.83 vs 13.92 µs for fixed flags, missing the tightened gate.

Same single-machine release protocol against 87d43242a. Four pairs,
11 warmed samples per process for stripped scans, seven for each full
AWFY control. Normal GC, stock workloads and independent diagnostic
runs. Time ratios are paired medians. The handwritten columns use the
fastest forms from the preceding screen in separate fresh pairs.

| Scan | Relative to previous | JIT / hand µs | Ratio to hand and spread |
| --- | ---: | ---: | ---: |
| Nested | .619 (.604–.626) | 14.95 / 13.29 | 1.124 (1.116–1.127) |
| Fixed | .732 (.732–.733) | 13.90 / 12.60 | 1.104 (1.103–1.104) |
| Buffer | .795 (.794–.801) | 15.07 / 14.10 | 1.069 (1.068–1.071) |

The ARM64 nested body shrank 436→360 B, with one byte store, one
byte load and no calls inside either loop. The managed allocation
remains outside the loops and outside the handwritten control.
Without summaries or regions the ratio to the previous JIT was .621
(.621–.623). Plain Buffer 1.000, catalog 1.000, seating 1.000 and
1.006 without expansion, full CD .994 (.985–.998), Richards 1.001
(.999–1.004). Nested planning 111→113 µs, verification 13.13→13.09
ms, compile 29.12→29.17 ms, setup 31.74→31.77 ms, peak RSS
48.45→48.27 MiB. Median of slowest samples 24.50→14.95 µs.
These three local comparisons clear the array bound. They do not
establish the NA07 aggregate or carry across other machines.

The 18 focused CLIF tests include a wider nonadjacent mask, unknown
inputs, an overlapping bit, a wrong delta, shared arms, division and
a conditional store. Three actual JIT integrations cover staged
storage, faults and calls. Keep unsupported multi-result choices,
unproved joins and aliasing operations on their existing paths. No
new offline ABI or source analysis dependency. This affects neither
the interpreter nor LLVM emission. Full matrices remain in CI.

#### VL4. Layout on a repeat reservation (2026-12-17)

In 71854ae49, repeating a reference-bank value could install a
pointer-stride tail even though the verified read used a byte stride.
For example, sum 1 for Some(true), 0 for Some(false) and -1 for None
from index zero of 16 fresh same-sized arrays. With one element the
first reservation missed and the next 15 hit, returning -14. With two
elements and a preceding two-i64 allocation the result was -16. Without
that allocation the two-element probe passed on misses alone.

Carry the destination's verified ArrayStorage on the transient repeat
instruction. Both fixed and repeat reservations require physical Ref.
Other layouts execute the original effect at its PC with staged inputs
intact. All three release JIT probes now return 16, with 16 repeat
helpers and 16 arrays (256 charged bytes for the singletons). A packed
repeat still pays a helper even when space is available. Only a
layout-aware reservation can remove it. Nothing changes on disk or in
the interpreter and LLVM. No load, RSS or compile speed claim.

The source-free VM and actual JIT bulk test now read a char variant
from two successive singletons on the same heap. The old JIT returned
the wrong variant on the second call. It also covers plain reference
aliasing, partial construction across GC and a failed count with live
arguments. Projection tests check both scalar and reference recipes.

#### VL4. Full-width integers in arrays (2026-12-17)

A sensor table holds the last u64 timestamp for each sensor. Updating
one occupied slot used to allocate a new leaf and store an edge. No
u64 bit pattern can encode an absent timestamp. A Buffer needs one
more state for an unwritten slot. As in [Swift 6.1 single-payload
layout](https://github.com/swiftlang/swift/blob/swift-6.1-RELEASE/docs/ABI/TypeLayout.rst#single-payload-enums),
add a discriminator when spare encodings run out. Swift distinguishes
size and alignment-rounded stride. Kagari owns the tail, copies whole
elements and exposes no typed address to script. A 16-byte stride
would save only a third of the former 8-byte edge plus 16-byte leaf.

- Use eight native-order bytes followed by ordinal plus one, with
  zero reserved for vacancy. The nine-byte element has alignment one
  and no edges. No second tail or per-element offset table. The same
  [declaration analysis](../crates/kagari-exec/src/layout/storage.rs)
  admits one i64 or u64 payload and up to 255 total alternatives.
  The slot bank remains Ref. Unsupported shapes use existing storage.
  The 12-byte site recipe includes signedness. Installation freezes
  the declaration evidence. Drop old executable projections and
  machine products. No serialized recipe or ABI number change.
- The verifier checks the local group's independent enum layout before
  removing the element root. Receiver, count, index and array result
  survive. Literal inputs must occupy consecutive homes in slot order
  or a complete outgoing sequence of snapshots. A bank crossing,
  incompatible use or exhausted frame budget keeps managed conversion.
  A managed read can allocate and requires a published frame. A grouped
  read takes the ordinal and bits directly. This also applies to
  writes and repeat initializers. An early managed-only literal
  regressed the private storage probe from 30,000 to 40,000 objects
  and introduced 10,000 call helpers. Preserving those inputs through
  construction removes both costs.
- Interpreter dispatch including ARM64 consumes linked homes. NativeSsa
  names both words independently. Cranelift charges both in deferred
  stores, uses unaligned payload accesses and retains the original
  staged operation on reservation failure. LLVM uses byte offsets and
  alignment one. Tail charging, overlap, release, Buffer snapshots,
  reflection and DTO conversion follow the same physical layout.
  Buffer calls with wide operands still use the managed adapter.
- Ordinary interpreter Buffer transfers slowed by 8.9% in the first
  build. A wider Rust ArrayValue moved arguments to the stack, but
  restoring its 16-byte size still left 8.5%. The interpreter handed
  off and reacquired the entire register window for every linked leaf
  operation. [OpenJDK 25 ARM64 array templates](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp#L698-L730)
  do bounded primitive accesses in the interpreter and distinguish
  [reference checks](https://github.com/openjdk/jdk/blob/jdk-25%2B36/src/hotspot/cpu/aarch64/templateTable_aarch64.cpp#L1000-L1088).
  Kagari selects the current provider first. A sealed transfer borrows
  live registers only for capacity, non-allocating reads and scalar
  or immediate writes. The same implementation serves published
  invocations. Preserve cancellation, result publication, outgoing
  retirement and fault PC. Physical reference writes still check
  retention and parkability. No new call cache or candidate limit.

**Local evidence.** M1 Max, macOS 26.6.2, Rust 1.100.0, Cranelift
0.137.1, release `kagari-bench` with `jit-call-controls`, default Cargo
parallelism. Serialized AB BA BA AB against 71854ae49, warm file cache,
fresh processes and images, identical stripped KBC, six warmups and
eleven samples. The intervening repeat fix affects small reservations
outside these large tails. Compile [jit-readings.kgr](../benchmarks/tests/fixtures/jit-readings.kgr)
with `jit-calls compile`, run `jit-calls PATH readings 10000 25000000`
and substitute `intervals` for the sensor application. Use
`KAGARI_CALL_VM=1` for the interpreter and `KAGARI_CALL_HEAP_BYTES`
for 192 KiB and 128 KiB respectively. Otherwise use normal GC.
Ratios are paired process medians with pair range.

| Probe | Normal | Small heap |
| --- | --- | --- |
| Readings JIT | .523 (.521–.524) | .839 (.837–.841) |
| Readings VM | .639 (.623–.641) | .659 (.657–.678) |
| Intervals JIT | .554 (.553–.555) | .207 (.206–.207) |
| Intervals VM | .549 (.545–.552) | .486 (.485–.489) |

Reading process medians in µs were 51.71/51.77/51.78/51.93 to
27.04/27.10/26.99/27.16, median worst sample 53.37→27.40.
Source compile took 196→193 ms, verification 4.77→4.82 ms, native
planning 43→45 µs, JIT 2.37→1.47 ms, inclusive setup 3.30→2.42 ms,
text 2,844→1,956 B and peak RSS 46.06→45.55 MiB. VM setup took
.866→.887 ms. The grouped JIT screen without summaries and regions
gave .525 (.523–.529). Plain integer and packed Buffer, packed fixed
arrays and pair calls gave .776/.925/1.004/1.035 on the final VM.
JIT controls including seating and nested tags were .982–1.000
before the interpreter-only transfer change.

The ARM64 scan has one indirect repeat before the loops, unaligned
word and byte accesses, no loop call and a checked sum at PC 62.
[Hand CLIF](../benchmarks/examples/raw_cranelift/packed.rs) includes
the fill, 7,500 writes and 10,000 reads on pre-reserved storage.
After screening both loop forms and three levels in reverse orders,
`none --wide-array --latch` took 24.31/24.30/24.84/24.34 µs versus
27.16/27.18/27.19/26.97 for Kagari, 1.113× (1.094–1.118).
Address arithmetic and a branch instead of a select remain.

Separate `jit-dump` counters show 5,002→1 objects and 160,024→90,008 B
for readings. The shared repeated sentinel makes this a sparse
comparison. Intervals uses 10,001→1 objects, 200,008→45,008 B allocated
and 120,008→45,008 B rooted after filling, saving 62.5%. At 128 KiB
the first measured diagnostic dropped from seven collections and
35,000 scanned slots to zero of each. The small private storage probe
keeps 10,000 direct calls with expansion off and zero call helpers.
It uses 20,000 objects and still charges 640,000 B due to size classes.
Its JIT ratios .864 and .955 without expansion fall short of the
boxed-path time target. VM gave .734. Review the two surviving arrays
and constant projections before changing allocation policy.

Local checks passed for the layout boundary, 11 Runtime units including
the 56/57-element page boundary, two provider tests, two composition
cases, six JIT integrations, three LLVM 22.1.8 bank cases including
odd offsets, 135 work probes and repository gates. CI owns remaining
platform and feature combinations. Next remove element wrappers at
sealed Buffer operations and measure other persistent owners.

#### VL4. Sealed transfers of whole integer payloads (2026-12-17)

With d1c5b21ef the occupied slot was already nine bytes, but writing
Some(i) staged a managed leaf and a subsequent read constructed another.
The two roots at a write had distinct jobs. The receiver protects the
tail and the element carried two ordinary words through a single
instruction. Retiring either the entire window or none of it kept
both allocations and both Runtime round trips.

- [Group discovery](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  checks a sealed Buffer declaration, installed storage and agreement
  between transport and tail at the concrete element. A complete
  adjacent snapshot preserves the receiver prefix and appends both
  words after scalar arguments in verified order. A grouped read has
  two scalar destinations. Opaque or split uses keep their managed
  representation independently. Use the existing lifetime graph,
  frame budget, staging permutation and current provider selection.
  No new KBC hints, per-target dispatch table or retained analysis.
- The interpreter keeps the receiver rooted and implements read,
  write and overlapping insertion through the linked storage contract.
  A read distinguishes a cleared slot from None before publishing
  either word and observing cancellation. ShiftRight validates its
  entire range before moving any elements. It still crosses Runtime
  from native code. The installer recognizes simple indexed operations
  only on the admitted adapter with the matching physical signature.
  Cancellation builds keep the actual call. A retained general entry
  replays through the same transfer into a disjoint two-word reply.
- Cranelift uses the physical fixed-array accessors with an additional
  vacancy check on reads, charged pair stores and separate SSA result
  IDs. This follows the [array ownership decision](#vl4-full-width-integers-in-arrays-2026-12-17).
  The ARM64 loop contains no calls. The read keeps a byte test at PC 37
  and overflow at 48. Each direction still emits both mul and madd.
  Offline LLVM keeps its current managed import path. These installed
  primitives belong to the JIT projection.

**Measurements.** Same machine, compiler, profiles, process order,
warmup, sample counts and GC modes as the fixed-array comparison
above, against d1c5b21ef. Compile the updated
[readings source](../benchmarks/tests/fixtures/jit-readings.kgr)
once. Run `jit-calls PATH buffered 10000 49995000` and
`jit-calls PATH latency 10000 25000000`. Latency records timestamps for
5,000 requests and ignores duplicate replies after storing None.
Ratios show median and range over four pairs.

| Probe | Normal | Small heap |
| --- | --- | --- |
| Buffered JIT | .0164 (.0163–.0166) | .0165 (.0161–.0165) |
| Buffered VM | .398 (.395–.403) | .394 (.388–.400) |
| Latency JIT | .0256 (.0255–.0257) | .0260 (.0255–.0262) |
| Latency VM | .503 (.496–.504) | .500 (.493–.546) |

Buffered JIT process medians in µs were 906.54/906.33/902.84/906.01
to 15.07/14.88/14.79/14.77. Median worst sample fell 910.34→15.07.
Disabling both summaries and regions gave .0164 (.0161–.0166).
Source compile took 198.02→198.53 ms, verification 5.60→5.68 ms,
planning 55→59 µs and inclusive JIT setup 4.23→4.60 ms. Compiling
both native entries costs more, 3.05→3.39 ms and 4,272→5,092 B of
machine text. Peak RSS was 46.21→46.34 MiB. VM setup took 1.08→1.07 ms.
Packed Buffer, fixed array, direct scalar pairs and integer Buffer VM
gave 1.035, .999, 1.000 and 1.002 respectively with unchanged strides.

Separate diagnostics count 20,001→1 objects and 410,008→90,008 B
for buffered, 10,001→1 and 205,008→45,008 B for latency. The only
remaining callback is creation, down from 20,001 and 25,001. With
192/128 KiB quotas, collections fell from three and one to zero.
Rooted storage was already compact. No further saving per live slot.

The first [raw control](../benchmarks/examples/raw_cranelift/packed.rs)
initialized a zero slot at a time. Disassembly showed a nine-byte loop
with separate word and byte stores in the driver. Clearing the same
pre-reserved bytes together as in the heap lowered the best control
from 17.28 to 14.70 µs. With vacancy, checked sum and both loops intact,
`none --wide-buffer --latch` won the two-order level and latch screen.
Paired 14.69/14.72/14.70/14.71 vs 15.45/14.78/14.79/14.79 µs gives
1.006× (1.004–1.052).

Four Buffer integration cases, the cancellation build of the source-free
variant test, provider snapshots, three backend probes, 139 work routes
and local repository gates passed. Two elements fit the 32-byte owner
with no room for temporary wrappers. Check initialized None, overlapping
insertion, release, vacancy vs bounds at the original read PC and a
subsequent maximum u64. The backend witness replays an odd-position
pair with reversed SSA IDs and cancels a later write. Full feature and
platform matrices remain in CI. Revisit private literals before more
persistent owners.

#### VL4. Private literal arrays at constant indices (2026-12-17)

After splitting stored values we still allocated two arrays per
iteration for `[identity(saved[0])][0]` where saved was a fresh
two-element literal. In 27e44ee66 they occupied two 32-byte slots.
Shrinking the physical element again cannot compete with forwarding
the original value. The checked index and complete use set were
available in MIR. Direct projection used them only for tuples.

Extend the existing [VL3 analysis](#vl3-private-components-through-block-arguments-2026-12-17)
and its Rust MIR comparison. Arrays and tuples share an ordered list
of evaluated SSA values. Require storage admission of every literal
input even when unused. Only scalars qualify across potentially
suspending bodies. In ordinary bodies the existing opaque-reference
rule for stored fields permits forwarding the exact object or enum.
The replacement must have the same semantic type. Check the actual
index in each incoming list before removing any constructor. Preserve
the original evaluation of trapping initializers, statement boundaries,
managed allocation intervals, use counts and effect barriers. An
unproved read, mutation, escaping use or zero-use allocation prevents
elimination. Count each checked element against existing compilation
work. No changes to persistent arrays, quotas or admission of external
KBC. Existing artifacts keep executing their original allocations.

**Release comparison.** Same hardware, toolchain, profiles and paired
method as the preceding Buffer measurements. Recompile matching sources
on each side. Use the [private literal controls](../benchmarks/README.md)
with ordinary GC and a 4 KiB heap. In separate diagnostics, with
summaries and regions off, storage falls from 20,000 objects and
640,000 B to zero. The ARM64 loop has a direct call at offset 0x48,
the pair reply on the stack and a checked sum. Projected PC 12 keeps
the call and PC 23 the sum. No array operation, allocation helper or
Runtime call survives. The dynamic-index control keeps exactly 10,000
arrays, 320,000 B and the same 10,000 transfers. It distinguishes a
removed literal from a lost storage optimization.

| Probe | Paired ratio | Pair range |
| --- | --- | --- |
| Storage JIT | .074 | .070–.075 |
| Storage JIT without expansion | .160 | .157–.161 |
| Storage VM | .443 | .442–.445 |
| Storage JIT, small heap | .073 | .071–.075 |
| Storage JIT without expansion, small heap | .151 | .149–.154 |
| Storage VM, small heap | .439 | .436–.443 |
| Dynamic index JIT / VM | 1.002 / .999 | .985–1.013 / .993–1.005 |
| Array tariff JIT / VM | .062 / .524 | .061–.062 / .514–.536 |

Storage process medians in µs were 70.80/70.65/69.32/68.98 to
4.94/5.17/5.18/5.19. Median worst sample fell 70.82→5.20. Cold source
compile took 210.55→207.47 ms, stripped KBC 16,495→16,416 B, verification
7.10→7.19 ms, VM setup 1.37→1.38 ms, JIT planning 75→81 µs, backend
16.59→16.32 ms and inclusive setup 18.18→18.04 ms. Image text fell
23,668→22,640 B and peak RSS was 46.84→46.81 MiB. Without expansion
the checked [CLIF identity](../benchmarks/examples/raw_cranelift/groups.rs)
uses one private call with a disjoint reply. After a two-order level
screen, `none` gave 12.45/12.42/12.43/12.43 µs vs 12.54 in each
Kagari process, 1.009× (1.008–1.010). Rechecking the earlier fixed
array with the revised raw initializer gave 1.125× (1.123–1.157).

For an independent application, change only the three four-number
tuple delimiters to square brackets in a temporary copy of the
[shipping fixture](../benchmarks/tests/fixtures/jit-shipping.kgr).
Keep all pricing, checks and inputs. At 50,003 parcels the bill stays
36,945,455. Objects fall from 50,003 to zero. JIT text falls 800→396 B.
Against the unchanged tuple source on the same compiler, array syntax
costs 1.000× (.970–1.003) JIT and 1.001× (.999–1.004) VM.

Three compiler scenarios and four MIR projection and alias checks
passed. The joined roster updates the selected original player from
arrays of different lengths. Reading index one traps with the original
span on the shorter route. LLVM 22.1.8 verified the stripped array
tariff and emitted a Windows object. Two bank probes, 143 work routes
and local repository gates passed. Broader CI remains open.

The separate Vec growth and update probes still allocate a wrapper
per method argument. A rooted receiver and a grouped value cannot
currently share an incoming window. Study that boundary before
changing collection code or allocation policy.

#### VL4. Rooted receivers with grouped operands (2026-12-17)

At 0412a57bc, Vec.set(index, Some(value)) still allocated a wrapper
and crossed Runtime to unpack it. The verified Buffer transfer already
accepted a pair. Two restrictions on the enclosing method lost that
fact. Its first reference was a receiver and an independent Host could
enter the same method with managed arguments.

- [Verification](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  keeps a fixed reference prefix and uses the existing snapshot for
  a uniform suffix. Each group in that suffix either keeps a root or
  each drops one. The scalar index stays before the appended words.
  No permutation, new wire facts or per-site clones. An interleaved
  set of roots and groups still uses managed ingress.
- [Body selection](../crates/kagari-runtime/src/code/slots.rs) now keeps
  one executable body per declaration. The checked VM and Host entry
  accepts canonical values even when native code expects components.
  Named closures and callbacks retain their ordinary input signature.
  Interface methods may return a complete group to an eligible caller.
- [Retained calls](../crates/kagari-runtime/src/vm/jit/boundary.rs)
  protect the original receiver across allocation and convert only
  the suffix at a publication boundary. The stripped transport
  scenario binds Tracker.record once with a rooted DTO and receiver,
  then checks mutations across two publications. An old closure uses
  a fresh receiver and calls the current implementation. With 48 B
  the grouped call fits and subsequent boxing traps. With 80 B
  collection during adaptation preserves self. On the return update
  the managed caller selects the new managed view. Private functions
  separately exercise splitting. Both engines passed.

**Measurement.** Use the preceding release protocol on M1 Max, same
toolchain and default parallelism. Compile the
[receiver source](../benchmarks/tests/fixtures/jit-receiver.kgr)
once (22,481 B stripped), run `jit-calls PATH NAME 10000 49995000`.
Off disables summaries and regions. Small heaps use 4 KiB except
256 KiB for growth. Ratios give paired medians and ranges.

| Probe | JIT | Off | VM |
| --- | --- | --- | --- |
| filtered | .273 (.273–.281) | .446 (.445–.455) | .604 (.601–.616) |
| push | .028 (.027–.028) | .079 (.078–.079) | .829 (.826–.832) |
| update | .012 (.012–.012) | .050 (.050–.052) | .808 (.788–.811) |
| filtered small | .269 (.269–.269) | .437 (.433–.438) | .601 (.599–.604) |
| push small | .028 (.028–.028) | — | .827 (.825–.850) |
| update small | .012 (.012–.013) | — | .807 (.806–.810) |

The first VM push ratio was .853. ARM64 stored the pair in the
destination then built another copy in the callback reply area.
Only the JIT bridge now produces that reply. Plain writes use the
indexed store and leave overlap handling to insertion. VM push
medians in µs were 2535/2551/2548/2554 to 2109/2111/2115/2110.
Median worst sample fell 2567→2138. Controls for mixed roots, pairs
and dynamic indexing took 1.000, 1.000 and .994 of baseline JIT.

In separate work runs the three object counts fell 10001→1,
10018→18 and 10004→4. Push and update save 160,000 requested bytes
each, leaving 295,496 and 128 B including capacity. The six automated
routes retain 10,000/50,032/50,002 private calls off, 0/46/1 on
and 0/13/2 helpers in both modes. This removes element allocation
even through actual library calls. Growth and setup still cost work.
The off filter uses an ARM64 bl and a stack reply. Against the
[checked receiver control](../benchmarks/examples/raw_cranelift/groups.rs)
`speed --filtered` (fastest level screen, including overflow checks),
14.98/14.55/14.57/14.53 vs 15.65/15.65/15.65/15.66 µs gave 1.075×
(1.045–1.077).

Source compile took 230→229 ms. For filtered, verification took
16.48→16.55 ms, VM setup 2.93→2.95 ms, JIT planning 128→138 µs,
backend 38.83→40.23 ms, inclusive setup 42.09→43.66 ms and peak RSS
49.15→49.17 MiB. Image text rose 78,680→81,676 B for the additional
entries. Keep that bounded cost visible in larger module trials.

The [retained suffix case](../crates/kagari/tests/fixtures/embedding/growing-suffix.kgr)
covers an external KBC that only forwards Reading and omits its unused
generic layout. A successor can supply it. Prior aggregate layouts must
survive, so two nonempty suffixes can differ by new leading groups.
Rejecting unequal nonempty signatures produced InvalidEntry at PC 9.
After admission, move the shared triple in the reserved bank with
overlap allowed and split just the new pair. The old coefficient 5,
new reading 7 and preserved triple give 46. Both reload scenarios
passed on VM and JIT with and without cancellation. Collection and
map DTOs, alias and quota tests, two LLVM bank checks, 149 work
routes and repository gates passed locally. CI matrices remain open.

#### VL4. Shared mutable captures (2026-12-17)

A callback first reads the previous timestamp, then assigns Some(now).
At 1775a22c5 the cell has identity, yet the timestamp had to acquire
another heap object for each write. A read manufactured a root and a
write required the parkability helper. This kept all 10,000 calls on
the outer path even though the payload holds no references.

Go 1.25.0 [escape analysis](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/escape/escape.go#L237-L261)
selects a copy for unaddressed, unmodified captures up to 128 bytes.
[Closure lowering](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/walk/closure.go#L134-L151)
passes the address otherwise. Keep Kagari's existing distinction
between copied values and shared cells. The type and carrier are
already verified. The new decision concerns the cell's contents and
must survive an old generated body, GC and unrelated publication.
Use the existing word bound and bank budget. No copy threshold.

- [Cell analysis](../crates/kagari-bytecode/src/verify/groups/captures.rs)
  joins payload lifetimes across root copies, reaching stages and
  generated capture inputs. All constructors, reads and writes must
  agree before assigning a scalar group. Keep the Cell root, its
  identity, and one closure edge per capture. Unknown staging,
  unproved uses, mixed payloads and escapes to a managed owner keep
  the connected cell managed. Ports that can acquire an independent
  managed view conservatively keep a shared payload managed too.
  Unrelated cells have separate lifetimes. Analysis runs on the
  installed product and leaves no type cache on the heap.
- The interpreter uses the same leaf and checked whole-tail write for
  one to three words. Validate the entire span before the first store.
  The GC never scans a grouped tail. Debugger rules for opaque cells
  are unchanged. Native SSA names every scalar independently in one
  transfer. This also replaces the array-only pair on indexed access.
  Keep the entire group at one PC, validate consecutive homes and
  charge each physical access in deferred regions. A first attempt
  published three separate inputs and exceeded the callback's two
  disjoint ranges. One complete group uses one range. LLVM now uses
  the same input contract for a repeated element.
- Two closures keep a mutable triple alive after the factory returns.
  The successor forces a dynamic array lookup in one sibling. Old
  and new siblings observe their respective histories across collection
  and a further publication. Both VM and JIT passed with and without
  cancellation. The heap test checks no partial store on overrun.
  LLVM 22.1.8 exercised a linked leaf on initialized None then Some(-19)
  and verified the new pair each time. The wide array test, existing
  scalar alias and tiered closure regressions passed too.

**Evidence.** Same M1 Max, profile, flags and four-pair protocol as
the preceding receiver run. Baseline worker predates only the retained
suffix fix in that revision. Neither workload publishes an update.
Compile [jit-cell.kgr](../benchmarks/tests/fixtures/jit-cell.kgr)
once (7,792 B stripped). Run `jit-calls PATH running 10000 49995000`
and `jit-calls PATH gaps 10000 169983`. The latter returns a callback,
alternates two aliases and differences 64-bit timestamps. Use 4 KiB
for stress and the usual independent substitution switches for off.

| Probe | Normal | Small heap | Normal off |
| --- | --- | --- | --- |
| running JIT | .0078 (.0076–.0079) | .0080 (.0078–.0082) | .0134 (.0133–.0136) |
| running VM | .775 (.771–.778) | .778 (.777–.779) | — |
| gaps JIT | .0174 (.0173–.0174) | .0175 (.0175–.0176) | .0207 (.0203–.0209) |
| gaps VM | .819 (.815–.824) | .815 (.815–.816) | — |

Running JIT medians in µs were 958/982/960/958 to 7.58/7.43/7.58/7.41.
Median worst sample fell 963→7.77. Objects fell 10,002→2 and requested
bytes 160,032→48. Small-heap cycles fell 40→0 and scanned edges 80→0.
The only warmed helper makes the cell. Off retains 10,000 private
calls and one additional factory in gaps. On retains only the factory.
The ARM64 leaf loads two words at +8/+16, writes both, selects on
the old ordinal and returns without spilling. Against
[hand CLIF](../benchmarks/examples/raw_cranelift/cell.rs)
`speed --cell --latch` after a two-order level screen, off took
12.86/12.61/12.83/12.62 vs 11.09/11.10/10.91/10.97 µs, 1.155×
(1.137–1.176). The hand stack owners exclude managed setup. Both
commit the new state before checked accumulation. The scalar
[closure control](../benchmarks/suites/matched/micro_ops/dynamic.kgr)
with a dynamic 10,000 count took 1.001 on and off, 1.017 VM.

Source compile took 190.5→192.6 ms, verification 4.94→4.95 ms,
VM setup .897→.892 ms and RSS 45.86→47.06 MiB. Expanded JIT planning
rose 28.8→37.3 µs and backend 2.65→2.99 ms. Inclusive setup rose
3.64→3.99 ms (gaps 3.58→3.92), image text fell 4,420→3,744 B.
The newly available expansions add native preparation. Off the backend
took 2.61→2.63 ms. Keep cold compilation under review on larger images.
All 153 work routes passed, with the four cell routes repeated after
grouping publication inputs. Local gates passed. CI matrices remain.

#### VL4. Immutable captures and surviving calls (2026-12-17)

In [copied and quotes](../benchmarks/tests/fixtures/jit-capture.kgr)
a fresh application captures one price and a factory returns a function
holding a rate. On 9a1d34d84 both created a closure **and** an enum
object every iteration. The closure definition, unlike an ordinary
slot, is already selected. Its defining lease owns the physical prefix
and the incoming body together.

- [Binding](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  connects every creator's complete argument snapshot to the generated
  synchronous entry. A shared payload cannot vary across managed views.
  Preserve ordinary capture roots and insert the scalar group after the
  original scalar captures, before explicit parameters. Relocate locals,
  operand facts, field reuse and watches at that insertion. Keep public
  arguments, source types, external KBC checks and old leases intact.
  An incomplete snapshot or incompatible use keeps the connected
  value managed. Explicit root parameters also retain the original
  layout pending a proof for relocating incoming roots. No per-call
  conversion or interpreter SSA construction.
- The first version made adding **one cold variable** beneficial.
  With 253 cold i32 values and the two words of a price, a known call
  copied 255 words. At 256 its byte count overflowed, so a signature
  lookup borrowed the closure instead. Both versions read all words at
  entry. One screen with 10,000 calls took 1,223 and 441 µs. Use the
  verified u16 counts throughout target analysis (even 4,096 captures
  of three scalars and one root fit). Apply the existing
  [Go context argument comparison](https://github.com/golang/go/blob/go1.27.3/src/cmd/compile/abi-internal.md#closures)
  to exact calls too. [Resolve exposure](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs)
  before choosing the private ABI. All surviving calls of an unframed
  generated body can borrow its two banks. No cached address, new
  dispatcher or thunk. A framed or cancellable call still publishes
  checked arguments. A replaceable root keeps its own local.
- Demand loads from the immutable scalar prefix brought both to 16 µs,
  still 1.41× hand CLIF. At PC 518 of the 256-word case the selected
  payload read the tag again. ARM64 branched again on absence. Keep
  the type check and use the established variant proof. Only the
  unframed immutable bank permits a movable, readonly, nontrapping
  word throughout this invocation. [Cranelift 0.137.1 flags](https://docs.rs/cranelift-codegen/0.137.1/cranelift_codegen/ir/struct.MemFlagsData.html#method.can_move)
  distinguish that proof from a load safe only under its original
  guard. Allow one such word and its narrowing per exclusive choice
  arm. Recount it against the entire scalar budget except one narrowing
  in a nested fold. The hot path now branches over the cold path,
  loads +2032/+2040 and uses `csel`. No other capture is loaded.

Same machine, build, cache and measurement protocol as shared cells
(Apple M1 Max, macOS 26.6.2, rustc 1.100.0, CLIF 0.137.1, release
`jit-call-controls`, default build parallelism, serial runs, warm
files, fresh images, AB BA BA AB, six warmups and eleven samples).
Use `jit-calls compile` and `jit-calls <kbc> copied 10000 49995000`
or `quotes`. Timed KBC predates whitespace formatting. Source
compilation of the formatted fixture took 191.3→192.1 ms. Ratios are
paired medians with ranges. Small uses 4 KiB and off disables both
summary substitution and regions. VM timings use the same layout
before the native-only change.

| Path | Default | Small | Off |
| --- | --- | --- | --- |
| copied JIT | .792 (.786–.793) | .846 (.845–.849) | .679 (.678–.701) |
| quotes JIT | .724 (.721–.725) | .771 (.769–.772) | .769 (.745–.773) |
| copied VM | .746 (.732–.746) | .743 (.725–.751) | — |
| quotes VM | .825 (.816–.830) | .826 (.824–.827) | — |

Both went from 20,000 objects to 10,000. Copied went from
480,000→320,000 B. Quotes stayed at 320,000 B due to class rounding.
Off retains 10,000 and 20,000 private entries. On retains zero.
Expanded quotes replays only the failed closure reservations (83).
Running and gaps off took 1.000 and 1.001 of baseline. Copied default
medians in µs went 97.92/98.16/99.60/98.26→77.63/77.73/78.32/77.79.
Median worst sample went 99.48→78.24. Verification took 4.83→4.85 ms,
planning 30.0→29.5 µs, backend 3.51→2.71 ms, inclusive setup 4.45→3.66 ms,
image text 4,724→3,444 B and RSS 46.34→46.25 MiB.

Use [capture_source](../benchmarks/tools/jit_calls.py) with 253/254,
`many 10000 100000000`, off. The boxed baseline took 1,242/1,238 µs.
The [hand control](../benchmarks/examples/raw_cranelift/captures.rs)
checks cold summation, absence and overflow PCs, includes checked
initialization and one call per iteration, and excludes allocation
and publication with host-supplied storage. After a two-order level
and latch screen, `speed_and_size --captures --latch` took about
11.34 µs. JIT took 12.81/12.84/13.19/12.80 and 12.81/12.81/12.96/12.82,
1.131× (1.129–1.163) and 1.130× (1.098–1.141). Text fell
41,028→38,940 and 41,172→39,084 B. Setup stayed near 18.3 ms.
Residual work includes allocating one closure, fetching its owner
from the bank and a longer checked caller. The entire cold arm still
costs linear compile time. Tenfold width remains within the record
bound and need not change the private signature.

Retained calls exercise an ordinary owner before a copied price and
a scalar after it across two publications in VM, JIT and cancellation
builds. LLVM 22.1.8 verified and emitted Windows objects and ran both
the copied and mutable leaves retargeted locally. Local structural,
format, Clippy and diff gates passed. Full matrices remain in CI.
The same [work checks](../benchmarks/tools/jit_calls.py) distinguish
actual calls from a dispatch hit and inspect the first branch.
A separate loop allocating 12→13 input words within the same 128 B
class increased MakeClosure callbacks from 332 to 10,000. See the
[constructor diagnosis](#vl4-page-backed-construction-and-target-facts-2026-12-17).

#### VL4. Page-backed construction and target facts (2026-12-17)

Adding a cold i32 to a closure with ten scalar captures and an
`Option<i64>` takes the tail from twelve to thirteen words. On a125c9fe9
both layouts charged 128 B, yet the latter took a full Runtime effect
on every iteration. The same arbitrary limit excluded seven-element
wide literals. In addition, the effect analysis only propagated the
target from a native allocation. A forwarding loop with ten unrelated
targets went from zero to 101 physical private calls for 100 iterations.

- [Projection](../crates/kagari-bytecode/src/native/jit/managed.rs)
  already has the verified generated entry. Separate named values at
  that point. Both allocating and general constructors of a generated
  value now supply the same exact body to dispatch and callback analysis.
  Named calls still select the current body. Body demand and receiver
  identity remain separate from physical storage and region selection.
- Reuse the existing [heap layout](../crates/kagari-runtime/src/heap/storage.rs)
  as the emission bound. An admitted page slot holds at most 63 words
  after its header or 56 wide elements. The primary path initializes
  each field exactly once. Charge each copied tail word and header
  [when duplicating a constructor](../crates/kagari-codegen-cranelift/src/jit/compact/plan.rs).
  Exhaustion keeps the primary path. No new allocation path, class,
  cache or heap policy. Host retention, leases, checked charges, misses
  and publication still belong to the same owners. Interpreter, KBC and
  LLVM allocation policy are unchanged.

Use the preceding protocol with
[capture_source](../benchmarks/tools/jit_calls.py) in snapshots mode
(`n=10000`, checksum 49995000). A temporary equivalent witness named
the entry many. The [weekly probe](../benchmarks/tests/fixtures/jit-readings.kgr)
reads a rotating day from each sensor's week, with two missing readings.
Run it with 10000 and 35730710. Timing used the isolated export before
fixture integration. All entries retained 10,000 objects.

| Work | Before → after µs (process medians) | Paired ratio (range) |
| --- | --- | --- |
| 12 words off | 252.8/252.4/252.6/248.4 → 253.0/252.1/252.9/248.3 | 1.000 (.999–1.001) |
| 13 words off | 632.7/629.7/631.2/624.5 → 257.3/256.9/259.1/251.9 | .407 (.403–.411) |
| 13 words on | 649.6/650.6/639.6/641.4 → 263.8/266.5/266.0/262.7 | .410 (.406–.416) |
| weekly | 565.1/563.6/563.2/565.4 → 98.7/99.6/98.9/99.0 | .175 (.175–.177) |

Both 13 words off and weekly cut Runtime effects from 10,000 to 332.
Off retained 10,000 private calls. The forwarded case again took zero.
Weekly took .176 off and .194 at 4 KiB. For 13 words off, verification
4.84→4.83 ms, planning 24.4→24.4 µs, backend 1.75→1.91 ms, inclusive
setup 2.67→2.85 ms, text 3,292→3,536 B, RSS 45.8→45.6 MiB. Weekly
text grew 1,448→1,920 B and setup 2.10→2.23 ms. Trade local code for
work proportional to the initialized tail. Source compilation is unchanged.

At 63 words, 10,000→1,446 effects took .595 (.583–.617) of baseline.
At 64 the allocator actually switches to individual blocks. Both builds
took about 1,330 µs, vs 1,110→660 for 63. Both collect 20 times. This
leaves a material transition cost in addition to individual allocation
and sweeping. Keep the [shared allocation review](native-execution-architecture-design.md#object-and-array-allocation)
responsible for that residual. Failure of an actual block allocation
must never replay as a reservation miss. The large-object mark bit,
charge, cancellation and fault origin must all survive any replacement.

The 162 work routes plus the separate saturated forwarding probe passed,
as did projection, six heap and lifetime cases, nine JIT cases, three
LLVM bank cases and local gates. CI matrices remain outstanding.

#### VL4. Full-width fields and managed returns (2026-12-17)

In [history](../benchmarks/tests/fixtures/jit-history.kgr), two parameters
can alias one Sample. Assigning `item.previous = alias.next` must snapshot
both words before the following write. The old tail kept references to
immutable boxes. Every new timestamp allocated another object even when
its enclosing Sample lived for the entire loop. A first local-only probe
lost the object in MIR, so the control passes both aliases to a real call.

**Ownership.** Go 1.25.0 [calcStructOffset and CalcStructSize](https://github.com/golang/go/blob/go1.25.0/src/cmd/compile/internal/types/size.go#L151-L180)
derive locations from the aligned size of each declared field and compute
the pointer-bearing extent. Go's ordinary byte offsets and target ABI
cannot describe Kagari's split GC banks. Here the existing verified
single-integer array recipe establishes that a field is a tag and one
i64/u64, even when the consumer has no enum operations of its own.
[StoredField](../crates/kagari-bytecode/src/verify/layout.rs) advances
two scalar words, including the inactive zero, or one ordinary bank slot.
The receiver keeps identity and an epoch. Its compressed root prefix
alone contributes edges. Reflection and DTOs count hidden fields too.
The layout contract compares application and physical positions across
publication. Existing 32-bit fallback, declared access, active-tag and
ownership checks remain. No persisted hints or version changes.

- [Snapshot assignment](../crates/kagari-bytecode/src/verify/groups/windows.rs)
  verifies a complete adjacent permutation, then moves the destinations
  of retained references and ordinary scalar stages around the new
  pairs. Evaluation order is unchanged. Missing evidence, budget
  exhaustion or a managed lifetime keeps the logical inputs. Runtime
  then converts a rooted snapshot into two temporary tails on construction.
  Those costs remain for managed construction. Direct construction uses
  the existing allocation route. A mapped logical window cannot supply
  the physical fast constructor or a forwarded getter.
- CLIF and LLVM transfer complete field groups. The interpreter converts
  at the heap boundary. A failed second expression cannot undo the first store.
  Mixed fields are bounded by the existing 4,096 member admission limit.
  Expanding two absent fields increases a Sample from 48 to 64 bytes.
  Two distinct present values previously needed 80 bytes including
  wrappers. Sharing the same old box can erase that byte advantage.
  No density prediction or per-object representation choice.
- The first field implementation still made 10,003 Runtime reads in
  Core RangeCursor. The `?` failure returned the original value, which
  tied the *successful* field read to a managed result. On a unique
  edge from an exact variant test into a bare return of that same home,
  [group discovery](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  can return the proved empty immediate. The complement requires exactly
  two variants. Other returns and all conversions retain their ABI.
  An initial run failed at Core next PC 84. The result was newly defined
  there, so pre-instruction liveness omitted its destination. As in LLVM,
  CLIF now publishes the [result home](../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots.rs)
  explicitly. Runtime validates both PC and empty tag. Safepoints keep
  the original root protocol. Neither spelling nor Core identity is a
  condition of the proof.

**Evidence.** Compare 7fad009c2 with this change on identical stripped
KBC via `jit-calls compile` and `jit-calls PATH NAME 10000 TOTAL`.
M1 Max, macOS 26.6.2 arm64, rustc 1.100.0, CLIF 0.137.1, release
jit-call-controls, default parallelism, warm files, serial AB BA BA AB,
six warmups and eleven samples per process. Off disables summaries
and regions together. Separate jit-dump workers count actual operations.
The table gives paired process median ratios and their range.

| Work at 10,000 | Objects before → after | JIT | Off | Interpreter |
| --- | --- | --- | --- | --- |
| Aliased history, 49,995,000 | 10,003 → 2 | .135 (.133–.143) | .180 (.176–.189) | .831 (.828–.837) |
| Four-slot archive, 49,995,000 | 30,003 → 10,003 | .616 (.602–.618) | same constructor work | .655 (.652–.659) |
| Core cursor through u64::MAX, 50,005,000 | 20,007 → 10,006 | .971 (.962–.991) | .972 (.970–.985) | .916 (.895–1.027) |

The [hand CLIF](../benchmarks/examples/raw_cranelift/history.rs)
keeps two possible aliases, checked addition, negative fallback,
accumulation and committed writes. Stack storage excludes GC and
Runtime fault reporting. Across three levels and both loop forms,
`speed --history --latch` was fastest. Its four medians were
13.22/13.21/13.21/13.25 µs against 13.13/12.68/13.13/12.78 µs with
10,000 surviving private calls (.979, .960–.994). Normal expansion
removed every transfer and took 9.49–9.67 µs. At 4 KiB the JIT ratios
were .124/.713/.973 and archive/cursor VM .656/.917. Default archive
pays 640,128 bytes instead of 800,112, including every actual Sample.
The same KBC's JIT text fell from 16,416 to 14,780 bytes. History
planning rose from 52 to 61 µs, backend time fell 8.76→8.14 ms,
verification 6.89→6.92 ms, total link 10.44→9.84 ms, RSS 46.44→47.20
MiB, median process maximum 71.58→9.75 µs. VM link 1.56→1.56 ms.
Separate fresh compilation .9966–1.0664, median ratio 1.006.
The independent jit-fields run and mixed unexpanded return controls
took 1.001 each in JIT, .946 and .890 in VM. Timings precede splitting
the immediate from the consuming opcode and reusing verified window
bases. Final counters rechecked both modes.

At 1,000 and 10,000 under 4 KiB the history objects stay at two,
the archive adds 9,000 physical samples and the cursor adds 9,000
external results. Over 10,000 archive writes, collections fell 217→169,
VM roots visited 1,953→1,521, traced slots 3,472→1,352 and post-GC
requested bytes 416→320. **Retained pages grew** from 8 to 12 KiB
(16 KiB peak). The seed, array and larger objects occupy different
page classes. Include this pressure case in the P2 allocation review.
Cursor collections fell 80→40, roots 640→320 and retained 12→8 KiB.

**Validation.** Host DTO round trips, reflection across mutations,
retained managed and grouped callers, cancellation builds, exact
return homes, four LLVM field/capture routes, the wide array and offline
constructor checks passed locally. A synthetic empty result must never
replay a consuming constructor at a Return PC. The linked
[timer](../benchmarks/tests/fixtures/llvm/timer.kgr) checks it with
a nonempty window on the other edge. Projecting the timer without
binding also exposed the existing unsupported boxed tag in LLVM.
Keep it separate from the offline effects fixture, which still uses
strict rejection and passes. The actual-JIT controls passed 168 routes
and the changed projections were resampled after that distinction.
Structure, format, workspace Clippy and diff checks passed. Full matrix
and 32-bit runs remain CI work.

The 2026-12-17 cursor missed the boxed-path time gate. At that point
it crossed Runtime 10,003 times and boxed 10,001 successes.
[Route B](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
repeated the [inclusive test](../benchmarks/tests/fixtures/jit-history.kgr)
from 10,000 below the maximum u64 through that maximum, then None
twice. Check 50,005,000.
Compare the declared cursor and a local annotated `Iterator<Item = u64>`.
Neither form qualifies for the private counted loop. Bypass agrees.

R4 already had no per-item allocation slope or JIT interface helper
with this single known target. With Route B the typed VM path drops
all 10,003 logical interface calls. It uses 6 objects / 128 requested
bytes, against 7 / 144 for explicit erasure and both R4 forms. JIT uses
4 / 96 and 5 / 112 respectively. With expansion disabled the 20,007
private calls remain. With expansion, both forms fall from 10,007 to
four. Improved execution therefore cannot all be credited to removing
erasure. Retain the original storage gate.

Use the same paired release procedure as Route B. The controls at
`f366d158a` matched the final bytes. Typed VM/JIT execution ratios
against R4 were 0.926/0.772, or 0.943/0.771 with a 4 KiB quota.
Explicit erasure gave 0.986/0.763 and 0.989/0.770. These comparisons
do not establish a 15% VM time reduction against the original boxed
path.

At tenfold scale only the true owner count, physical field bytes and
remaining boundary conversions should grow. Keep one declared storage
rule and one complete-window proof, independent of the number of targets.

#### VL4. Values across suspension (2026-12-17)

A loop updating `Some(total + i)` before a single await allocated a
wrapper for every step. Discovery rejected all async locals together
with the async ABI. The scheduler already saves the entire scalar
prefix and a sparse set of eligible roots under the old lease. Only
factory, await and result interfaces require external representation.

- [Group analysis](../crates/kagari-bytecode/src/verify/groups/analysis.rs)
  now admits local components. Join shared cells through both closure
  and Future creation, including factories whose children resume after
  their parent parks. An unsupported alias keeps the component managed.
- [Park masks](../crates/kagari-bytecode/src/verify.rs) and
  [watches](../crates/kagari-runtime/src/vm/parking.rs) now use canonical
  homes. Program roots and watch-only roots stay disjoint. A watch of
  the suspended value does not need a temporary wrapper. In the
  [reload witness](../crates/kagari-runtime/tests/fixtures/compact-kernel-async-reload.kgr)
  the v1 stamp, result and original Ticket must survive dropping the
  debugger handles. All three must die after resume. The frame runs
  its selected code, calls v3 and releases its lease on exit.
- [Rust 1.90 coroutine layout](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/coroutine.rs#L720-L805)
  uses per-suspension liveness and storage conflicts for overlay.
  Kagari already has a contiguous resume ABI, separate program and
  watch roots, and pinned code. Retain this prefix until NA08 can weigh
  copying dead scalars against another map and gather on each resume.
  Work scales with local homes and pending tasks, independently of how
  many calls inline, how often a value changes, or how many modules load.

**Evidence.** Compare the preceding field build (before the immediate
opcode split, unused here) with this change before helper extraction.
M1 Max arm64, macOS 26.6.2, rustc 1.100.0, release, default parallelism,
`jit-call-controls` libraries, checked VM, cancellation off. Compile one
stripped KBC. Bind an async function accepting a pending i32 and n.
Keep an invoice with amount n inside `Err` of `Result<i64, Invoice>`,
accumulate 0..n in a local Option of i64, await and return the sum,
amount and completion index. Submit the entire batch and drive to
Waiting. Complete in reverse order, driving and checking each result.
Control adds n to the awaited value. Serial fresh processes AB BA BA AB,
warm files, six warmups and eleven samples each. Times are µs to park.
Retirement is separate. Default heap 32 MiB.

| Steps × tasks | Before | After | Paired median (range) | Retire |
| --- | --- | --- | --- | --- |
| 1 × 256 | 415/421/429/410 | 390/404/401/405 | .951 (.935–.987) | 187→185 |
| 10,000 × 1 | 550/551/552/557 | 186/183/185/182 | .333 (.328–.338) | .792→.750 |
| Same at 4 KiB | 557/554/555/554 | 182/182/182/183 | .329 (.328–.330) | .792→.750 |
| 1,000 × 32 | 1839/1808/1822/1810 | 627/627/628/629 | .346 (.341–.348) | 24.0→23.3 |
| Control × 256 | 365/355/361/364 | 357/369/366/370 | 1.015 (.978–1.038) | 174→174 |

At 10,000 the median process maximum fell 561→187 µs, verification
5.306→5.293 ms, link .972→.972 ms, peak RSS 43.06→42.75 MiB. No source
compiler or native async code change. In a separate Release-Compact VM
probe with automatic sweep disabled, measure heap live bytes from task
start to Waiting. Disabling local grouping yielded 96/16,080/160,080 at
1/1,000/10,000 steps versus 32 throughout. The short batch paid
361,472→353,280 requested host bytes, the 32-task run 418,632→41,600
(net 35,840→34,688), and the control 297,984 both times. Measure the last
warmed admission separately with the benchmark allocation counter.
These numbers include page turnover and scheduler state. At 4 KiB
requests fell 59→19 and bytes 2,548→1,300 but net grew 1,052→1,084,
consistent with four retained scalar words. Keep this cost in NA08.

The mask verifier, 13 focused VM cases, retained VM and native inner
calls with cancellation off and on, both fixture formats, structure,
Rust formatting, workspace Clippy and diff checks passed locally.
Full matrices and non-host execution remain CI work.

#### VL4. Homogeneous alternatives and rooted storage (2026-12-17)

`Result<u64, u64>` already crossed private calls as two scalar words.
Storing it in a Vec reintroduced a managed wrapper because the
[declaration recipe](../crates/kagari-exec/src/layout/storage.rs)
stopped at a second field-bearing case. The physical nine-byte tail,
[call layout](../crates/kagari-exec/src/layout/transport.rs) and every
reader could already carry every ordinal with all 64 payload bits.

Keep the parameter position or fixed integer for each unary alternative
in the verified image. Only after substitution can all alternatives
agree on the same full-width domain. Reuse the existing stride and
vacancy, with one shared descriptor for all ordinals. Reject mixed
domains, nested full-width cases and over 255 occupied codes. A mixed
payload cannot silently acquire a different GC map. Compare the complete
recipe on reload. One bounded slice per eligible multi-case declaration
also serves fields. No new per-element data structure, wire hints or
backend-specific layout. [Swift 6.0.3](https://github.com/swiftlang/swift/blob/swift-6.0.3-RELEASE/docs/ABI/TypeLayout.rst#L200-L231)
shares payload space and exploits common spare bits. These integers have
none. Kagari also needs a vacant Buffer element distinct from every case.

**Retained bytes.** Repeat the original 1,024-element measurement
(`48d79b2a2`, EL00) on the [same script](../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
with fresh libraries and the current quota. In a separate build keep
`StorageLayouts::array` on plain reference storage for every wide recipe.
Both use the same stripped KBC. Warm each actor with three complete
build/len/collect/drop/collect cycles, then measure four repetitions with
the [allocator](../benchmarks/src/diagnostics/allocations.rs) around
build, len and collection while rooted. A permanent eight-byte sentinel
and an attempted 2 MiB minus eight-byte String in a 2 MiB actor force a
sweep and ResourceLimitExceeded without retaining the pressure input.
After dropping the result and sweeping again every net delta was zero.
Use the maximum admitted string length difference against an empty
actor separately to measure charged live bytes after GC.

| Returned Vec | Warmed host net B at 1,024, VM and JIT | Change |
| --- | ---: | ---: |
| Scalar | 8,240 → 8,240 | unchanged |
| Option, all Some | 20,528 → 9,264 | −54.9% |
| Result, all Ok | 20,528 → 9,264 | −54.9% |
| Result, fresh Err | 20,528 → 9,264 | −54.9% |

The historical size passes all three gates. At 1,000 the same figures
hold. **Slack and page reuse matter.** In VM the Result deltas at
512/8,192/8,193/10,000/16,384 were 8,240/192,560/258,096/274,480/380,976
→ 4,656/73,776/147,504/147,504/147,504. At 10,000 all three families
use 147,528 charged bytes after collection versus 291,144, including
16,384 slots. First-call host net 306,856→173,960 includes cold capacity.
At a doubling, nine bytes times capacity can exceed half of eight
bytes times capacity plus 16 times length, even before page reuse.
At 512 some old boxes already fit warm pages. Keep the sub-50% cases
in the P2 retention review. Do not alter growth, the script workload
or failure ordering to hit a threshold. At tenfold scale the full-width
payload and vacant tags grow with capacity. The wrapper slope stays zero.

**Execution.** Compare `58098e09d` with this change. Same release
machine, features and serial AB BA BA AB protocol as the suspension
measurement. Checked arithmetic, normal GC, fresh worker per side, six
warmups then eleven samples, 10,000 items. Run `jit-calls` on
[receipts](../benchmarks/tests/fixtures/jit-readings.kgr) with expected
25,000,000. Separately time call_struct on the historical stripped KBC
in a 2 MiB actor, checking len after the timed interval. Times in µs.

| Case | Before | After | Median ratio (range) |
| --- | --- | --- | --- |
| Receipts JIT | 53.59/53.83/54.01/53.81 | 22.71/22.79/22.33/22.48 | .421 (.414–.424) |
| Expansion off | 53.76/53.67/53.98/53.80 | 22.76/22.64/22.34/22.43 | .419 (.414–.423) |
| Receipts VM | 1172/1183/1172/1173 | 577/579/578/577 | .492 (.490–.493) |
| Vec Ok JIT | 63.71/63.79/63.71/63.71 | 32.08/33.75/32.42/32.08 | .506 (.504–.529) |
| Vec Ok VM | 1755/1748/1757/1745 | 1299/1295/1302/1296 | .741 (.740–.743) |
| Vec Err JIT | 63.92/63.71/67.17/64.08 | 32.42/32.12/32.21/32.00 | .502 (.480–.507) |
| Vec scalar JIT | 31.42/31.33/32.96/31.33 | 32.12/31.83/32.29/31.33 | 1.008 (.980–1.023) |
| Vec Option JIT | 32.33/32.33/32.46/32.62 | 32.50/32.25/33.00/32.21 | 1.001 (.987–1.017) |

With or without expansion, 1,000 and 10,000 receipts require one
Buffer allocation and no other helper, versus 1,001 and 10,001
objects. The larger case fell 240,008→90,008 B. The [hand CLIF](../benchmarks/examples/raw_cranelift/packed.rs)
checks vacancy at PC 46 and sum overflow at PC 67. It uses complement
for unsigned MAX minus x, whose two redundant overflow exits at 24/59
remain in generated code. Across three levels and two loop forms,
`speed --receipts` took 21.44/21.41/21.39/21.37 vs unexpanded JIT
22.35/22.39/22.34/22.35 (1.045, 1.043–1.046). Code fell 7,952→7,196 B,
median maximum 53.91→22.64 µs, RSS 46.71→46.23 MiB, planning
68.69→72.02 µs, backend 5.73→4.66 ms, verification 6.18→6.14 ms and
link 7.12→6.02 ms. Vec JIT link 64.29→66.56 ms. No source pass change.

Quota, domain and vacancy checks, alias/reload tests, native Buffer
faults, selected actual-JIT counters, two existing LLVM field/array
routes, fixture format and all local structure, format, workspace
Clippy and diff checks passed. CI retains full and 32-bit coverage.

### VL5. Explicit value structs

The [syntax](spec/syntax.md#value-structs), [snapshot and replacement rules](spec/value-semantics.md#value-struct-snapshots),
[Compact contract](spec/bytecode/conformance.md#value-products) and
[architecture](architecture.md#value-struct-layout-and-execution)
own the implemented feature. Run the [Point example](../examples/syntax/value-struct.kgr)
for local, array, Vec and shared-field replacement. The evidence below
uses the [quick policy](implementation-roadmap.md#quick-measurements).
Keep the [VL1–VL4 controls](#layout-acceptance-criteria) and existing
scale inputs unchanged.

The [OpenJDK JEP 401 JVM draft, July 2026](https://cr.openjdk.org/~dlsmith/jep401/jep401-20260717/specs/value-objects-jvms.html)
pairs immutable instance fields with absence of identity so a VM can
vary representation. Adopt that invariant. Kagari retains nominal value
semantics, explicit comparison protocols and its own GC and reload
contracts. As with [Rust 1.90 functional update](https://doc.rust-lang.org/1.90.0/reference/expressions/struct-expr.html#functional-update-syntax),
the base supplies omitted fields. Kagari leaves the base usable.

[Like rustc 1.90](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_ty_utils/src/representability.rs#L63-L115),
follow only arguments actually stored by each declaration. The
cancellable postorder walk in db/signatures/containment.rs summarizes
those parameters once per declaration in signature validation. Scratch
expires after the walk. Kagari arrays, ordinary objects and recursive
enum boundaries stop mandatory containment. Use the declaring scope
for known outputs. The compiler closes deferred outputs at layout application.
A 65-declaration repeated-child chain passed. Adding a back edge failed.
The fixture also checks exact `var` sites, a shrinking wrapper, phantom
and reference breaks, alias growth and an associated output cycle.

For n written fields, two previous linear searches performed n(n+1)
name comparisons and cloned all signatures. Sema indexes the written
names once and borrows the observed signature, preserving first
duplicate location and inference order. The Structure digest includes
the category. For n layouts with two fields of the preceding type,
MIR verification now uses 2(n−1) lookups in the existing uniqueness
index in place of n(n−1) declaration comparisons. Independent input
still checks exact nominal types, category, field order and access.

#### Transport baseline and current calls

The following two tables describe the **pre-change** tuple controls.
The current implementation and corresponding times follow them.

On `c51542bfa`, Windows x64 MSVC, i9-12900K, rustc 1.100.1, workspace
release and default jobs, build `kagari` with `stdlib,jit-entry-counts`,
`kagari-runtime/jit-dump`, `kagari-runtime/jit-call-controls` and
`kagari-codegen-cranelift/jit-unoptimized`. Reuse the Cargo target.
Compile with Core, export release KBC and verify without source. Warm
each entry once on a fresh actor. Measure one more call with
`measure_invocation` and backend observation. These are managed allocation
counts, excluding compilation and setup. No timing comparison.

```text
fn helper(x: (i32, i32)) -> i32 { x[0] + x[1] }
pub fn direct(n: i32) -> i32 { helper((n, 2)) }
fn make(n: i32) -> (i32, i32) { (n, 2) }
pub fn consume(n: i32) -> i32 { val x = make(n); x[0] + x[1] }
```

Call each wrapper with 40. Repeat with an `(i32, bool)` carrying
`(n, n > 0)` and add 2 only for true. Import `core::cmp::PartialOrd`.
Use Cranelift's unoptimized host configuration to keep calls, suppress
one body using the [mixed engine test](../crates/kagari/tests/compact_jit.rs)
to force each crossing, and separately make the helper functions public.
All results were 42. Each row applies independently to argument and
result transfer on both input shapes.

| Route | Entries | Allocations per call |
| --- | --- | --- |
| VM to VM | Two interpreted | 0 |
| JIT to private JIT function | One Runtime JIT and one private | 0 |
| JIT to exported JIT function | One Runtime JIT and one private | 1 × 32 bytes |
| VM to JIT or JIT to VM | One interpreted and one JIT | 1 × 32 bytes |

**Optimized baseline.** Repeated the two input shapes above on
`c51542bfa`, same Windows host, toolchain, release profile and default
jobs (24 logical CPUs). Cold separate build, reused for diagnostics.
Use Core, MIR Release, stripped `ArtifactOptions::release()`, reload
identical bytes per route with `CompactArtifact::from_bytes` and link.
Use default Cranelift with `kagari-codegen-cranelift/jit-call-controls`,
set `KAGARI_JIT_NO_INLINE=1` or unset the variable in a fresh process.
Omit direct/consume or helper/make using mixed_engine for crossings.
Force public machine entries separately with `set_public_jit_entries`.

Warm one typed call per fresh actor. Observe one more via
`measure_invocation` with stdlib, jit-entry-counts and kagari-runtime/jit-dump.
Time separately with stdlib, jit and the call controls only. One sample
of 50,000 calls includes Host overhead and sums to 2,100,000. Both
shapes returned 42 with matching allocation and entry counts for both
directions. Times are ns per call for the i32 pair, argument/result.
Small differences are inconclusive.

| Without expansion | VM / Runtime JIT / private entries | Managed bytes | ns |
| --- | --- | --- | --- |
| VM → VM (either visibility) | 2/0/0 | 0 | 208/185 (private) |
| JIT → private JIT | 0/1/1 | 0 | 150/137 |
| JIT → exported JIT | 0/1/1 | 32 | 196/295 |
| VM → private JIT | 1/1/0 | 32 | 450/416 |
| JIT → private VM | 1/1/0 | 32 | 496/472 |
| Forced public entries, private helper | 0/2/0 | 0 | 372/397 |
| Forced public entries, exported helper | 0/2/0 | 32 | 417/450 |

Each 32 B is one tuple. Exporting either mixed target retained its
entry and allocation counts. Default expansion eliminated the private
entry and wrapper on both JIT → JIT paths (one JIT entry, 138/134 and
130/124 ns). Crossings and forced public entries retained their counts.
Four release filters passed under compact_composition and compact_jit
with diagnostic features before instrumentation. `retained_calls_adapt`
and `retained_tuple_moves` check changed leases, incompatible managed
edges and shifted suffixes. `typed_jit_handle_selects` and
`unsupported_required_jit_entry` check old handles and declined targets.

A separate width trace at Registers::copy_value, Value load, pack and
unpack, alloc_tuple, Native materialize, components and result publication
preserved diagnostic counts. Each step below transfers two u64 words,
excluding root slots. These are logical copies, not instruction counts.
VM → VM copies construction, staging and child admission (3 × 2) for
the argument, construction and local return (2 × 2) for the result,
plus two single-word projections in either case. VM → private JIT
repeats the three argument copies. Five further two-word transfers
follow. Value::load gathers the pair, Value::pack reorders it into a
local tail, alloc_tuple writes the heap tail, Components::read gathers
it and the entry copies the pair into native scratch. Entry markers
themselves count no extra transfers. Results pass from try_run_native
through materialize to VM unpack_into. JIT → VM arguments cross
materialize_arguments and import_inputs. Results pass from
reference_result through commit_managed to scratch and the callback
reply. Forced public JIT → private JIT makes both two-word writes via
finish_components without a heap tail or commit_managed. An exported native helper receives or returns
a managed tuple directly because the earlier ingress rule prevented grouping.

**Current transfers.** The verified group covers one through three
direct scalar fields. Exports alone no longer require a managed
representation. Select the actual body and lease before moving the
compatible spans. Public machine admission, live roots, failure before
publication and retained ABI obligations still apply. The [retained
closure control](../crates/kagari/tests/compact_composition/enum_storage.rs)
uses a managed edge under a 48 B heap. Incompatible conversions keep
the original source live through destination admission.

For wider arrays the existing bounded escape pass replaces a private
read by scalar definitions and forwards constructor operands into the
checked store. Preserve both fault PCs. A surviving root use keeps its
managed operation. Compare [rustc 1.90 SROA](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_mir_transform/src/sroa.rs)
which excludes escaping locals and splits independent places, and
[LLVM 20.1 argument promotion](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.0/llvm/lib/Transforms/IPO/ArgumentPromotion.cpp)
which rewrites eligible internal pointer arguments and limits scalar
expansion. Kagari has an existing three-word carrier, independently
bound images, safepoints and rooted references. Only the proven scalar
accesses lose their heap operations. No user pointer promotion, new
Compact operation or storage width restriction follows.

**Call measurements.** Same machine, settings and procedure, warm Cargo
cache. Match stripped bytes, actual routes, ABI and answer 42 across
340 diagnostic and timed cases. Diagnostic builds used the test/development
profile with entry counts. Times below use release without counters,
one warmed 50k typed batch in ns per argument/result call. First four
routes and public JIT entry use inhibited Script expansion. Code is
release machine bytes across the image, inhibited/allowed. Each ordinary
surviving pair has two VM frames, one Runtime and one private JIT entry,
one VM and one JIT in either crossing, or two public JIT entries respectively.

| Shape | VM | JIT | VM → JIT | JIT → VM | Public entry | JIT allowed | Code |
| --- | --- | --- | --- | --- | --- | --- | --- |
| scalars | 116/120 | 140/135 | 343/286 | 341/341 | 331/335 | 137/142 | 3212/2388 |
| tuple | 210/183 | 149/155 | 443/369 | 426/386 | 367/396 | 148/147 | 3316/2468 |
| tuple (i32, bool) | 214/197 | 151/150 | 383/364 | 439/383 | 382/389 | 161/151 | 3324/2512 |
| AddrRes | 247/193 | 155/149 | 404/365 | 430/389 | 378/387 | 156/148 | 3324/2512 |
| ordinary AddrRes | 180/216 | 152/153 | 346/316 | 340/399 | 401/444 | 186/166 | 4805/2520 |
| Point | 197/181 | 170/146 | 386/356 | 417/393 | 372/440 | 188/148 | 3316/2468 |
| exported Point | 194/183 | 150/147 | 385/352 | 420/381 | 381/387 | 155/154 | 3316/2468 |
| PlayerId | 187/176 | 153/148 | 396/356 | 431/394 | 385/397 | 157/158 | 3258/2410 |
| Wrap of i32 | 178/168 | 154/145 | 432/369 | 453/381 | 368/402 | 154/142 | 3260/2404 |
| ordinary Point | 180/165 | 151/149 | 378/297 | 336/421 | 419/509 | 144/138 | 4731/2437 |
| Particle | 234/230 | 156/159 | 369/363 | 369/502 | 408/466 | 140/136 | 5561/3270 |
| erased Score | 386/359 | 231/320 | 427/573 | 669/473 | 885/755 | 209/317 | 7517/7517 |

All small scalar products including i32/bool, private and exported, and
tuple controls allocated zero across all routes. A retained ordinary
object costs 32 B and Particle 64 B. Expansion eliminated both in JIT
(the Particle floats were constants). Erasing Point for Score costs a
receiver and interface box, 48 B combined with two private entries under
JIT. Release VCode shows Point and tuple passed in RSI/EDX with a direct
sum. The callee writes two u64 words to the caller's return area and
the caller tests status then reads them once. PlayerId writes one word.
Expanded Point entry bodies are 32 B each with a direct add and no
result area. A focused repeat gave Point 151/146 vs tuple 150/145 and
exported PlayerId argument 153 after 229 ns. No small timing win inferred.

Fresh Core session through encoded release Compact, independent decode,
link including native build, and image table bytes from the same controls
(no source file I/O, fresh image each, one observation):

| Variant | Compile ms | Compact B | Load µs | Link / build µs | Bodies | Tables B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Point | 18.766 | 688 | 90 | 1148 / 1023 | 4 | 1000 |
| Particle | 17.823 | 1177 | 118 | 1974 / 1840 | 4 | 1072 |
| Wrap | 17.178 | 636 | 111 | 1016 / 875 | 4 | 1000 |
| Score | 18.210 | 895 | 122 | 2729 / 2585 | 5 | 1452 |

**Captured arguments.** A VM closure factory called by JIT previously
boxed a Point at MakeClosure and immediately extracted its two words. Frame binding now keeps matching
captured suffixes staged. The closure constructor reads their banks
before publishing, checking retention on the final edges, including
mixed roots. Managed prefix and incompatible conversions remain.

With the same diagnostics, inhibited expansion and a warmed call, return
`|extra| p.x + p.y + extra` with (40,1) then call with 1. The identical
705 B KBC went from 2 allocations / 64 B to just the 32 B callable.
Capturing an i32 triple, a one-word wrapper and an ordinary scalar
went from 3 / 96 B to 1 / 48 B. Both returned 42 on all five routes.
VM-only closure storage still uses declared managed captures (2 / 48
and 3 / 80 respectively).

**Nested enum scale.** The initial VM compatibility lookup
triggered a complete wide child classification per parent alternative.
For m integer variants of Inner and n single-Inner variants of Outer this
added m × n visits even to VM-only link. Store the carrier candidate
or its rejection once alongside the immutable logical value, before
inserting the postorder row. The frame consumes that row directly.
The grouping pass and SSA checks use the existing application index.
Deleted the grouping pass's temporary type map. A row lives with the
sealed application table. Binding, root capacity, frame budget and
storage eligibility remain separate.

Same diagnostic configuration after the build settled, fresh stripped
Core image, take B1(A1(40)) in a VM helper returning 42. One matched
sample per size, equal m and n. For 4,000 the identical 80,966 B
artifact decoded in 6.31 → 6.46 ms and linked in 40.94 → 3.69 ms.
For 8,000 the 176,652 B artifact decoded in 12.94 → 13.16 ms and
linked in 178.47 → 8.57 ms. This checks the first changed stage,
without making an overall project capacity claim.

Strict postorder classification can miss a back edge. Inner has an i64 and an impossible
alternative. The latter points through (Outer, !) back to Outer, whose
only payload is Inner. Outer can precede Inner despite having a legal
three-word native carrier. Reproduced 2 allocations / 32 B on the
inhibited private JIT call where the original had none. Direct candidates
are now formed in postorder. Only unresolved enums attempt composition
against the complete direct index in a single cancellable row pass.
Nested carriers cannot be children. The same 598 B KBC again passed
the three-word argument without allocation. The two-size scale probe
retained linear child work.

#### Compact layout and replacement acceptance

**Storage.** The logical postorder now includes nominal
applications and retains each declared edge. The existing layout index
owns enum encodings and shared scalar product recipes. Patch linking
merges the persistent index before preparing sites. A site's product
index belongs to that lineage. The collector needs only the physical
header, never a source or type lookup. For example, two Points share
one child recipe and occupy 16 bytes in an array. A VM frame can keep
one Point in two scalar homes and an object can place those two words
directly in its scalar bank. A wider value can cross a managed
boundary as ordinary struct storage with flat words. Mixed records
use the existing traced representation, including shared edges.
Empty children contribute no copy work. Unary products reuse their
child recipe. Recursion, computed bank overflow and excessive recursive
codec depth keep indirect storage at the affected edge. No source
depth, module or application quota was added.

[CoreCLR 9.0.0 array creation](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/array.cpp)
uses the element type to establish component size in the array method
table. Kagari prepares a recipe per applied layout and keeps the stride
and Buffer flag in one additional heap word. It has no CLR method table,
16-bit component limit or native pointers in these payloads.
[Rust 1.90.0 Layout](https://github.com/rust-lang/rust/blob/1.90.0/library/core/src/alloc/layout.rs)
supplies checked field extension and final padding. Kagari defines the
field order and little-endian scalar encoding. Buffer alone appends a
vacancy bitmap. Allocation, charging, copy, swap, shift and release
share that layout. Raw moves, fixed-width array access and native
allocation shortcuts that cannot maintain it decline. Field bank
offsets now have 32 bits, including the ARM64 load. The verified
logical ordinal still fits 16 bits.

On Windows x64 MSVC, i9-12900K, rustc 1.100.1, default parallelism,
warm workspace, optimized test profile with debug info, the
[heap controls](../crates/kagari-runtime/src/heap/arrays/tests.rs)
assert these live and admission bytes for **one** allocation without
child roots. Each pair is fixed array / Buffer, full capacity.
The 16-byte header is included. Occupancy costs 16 and 32 bytes at
128 and 256 slots respectively. Raw u64 and adjacent i32 pairs take
1032 and 2056 bytes for the corresponding fixed arrays.

| Fields | Payload / alignment / stride | 128 | 256 |
| --- | --- | --- | --- |
| PlayerId | 8 / 8 / 8 | 1040 / 1056 | 2064 / 2096 |
| Point and f32 coordinates | 8 / 4 / 8 | 1040 / 1056 | 2064 / 2096 |
| Two Points | 16 / 4 / 16 | 2064 / 2080 | 4112 / 4144 |
| Particle | 52 / 8 / 56 | 7184 / 7200 | 14352 / 14384 |

The 137-slot hole model crossed bitmap boundaries both ways. Tests
also covered bit extremes, empty and impossible elements, a diverging first callback with its prior effect retained, prefix
vacancies, preflight quota failure, two forced-GC snapshot replacements
with weak marks before and after, physical offsets 65535 and 65536,
65 nested wrappers in both declaration orders and an empty doubling
DAG of 4096 rows with 8190 edges. The isolated DAG test process peaked
at 12,660,736 bytes working set sampled at 1 ms including the harness.
It retained all edges with zero payload words. A separate [heap test](../crates/kagari-runtime/src/heap/arrays/tests.rs)
round-trips integer extremes, signed zero and NaN payloads. Buffer
overlap tests use holes across bitmap words, reject a hole inside
the copied prefix and allow one beyond it. Growth and moves retain
the separate occupancy bits.

The repeated child control with a Unit leaf exposed another resource
case. At level 20 the zero-byte layout requested 1,048,576 managed
words. A non-unary parent now keeps an indirect boundary when its
zero-stride child needs actual VM slots. Unary recipes still alias
their child and empty records without slots still flatten. This keeps
the Unit carrier canonical without allocating by path count.

The allocation review also found the patch delta was re-deriving
installed recipes. Extending the old map after projection preserved
indices but allowed a new parent to retain a private copy of the old
child graph. P3 now borrows the persistent storage roots of the
verified predecessor during assembly. Changed layouts still undergo
independent admission and publication checks. Projection and link see
the same successor. The post-link remap and the two transient logical
definition maps are gone. The logical walk uses the verifier's unique
row lookup and preserves declaration order.

**Live Std Vecs.** Windows x64, i9-12900K, rustc 1.100.1, optimized
dev profile with default jobs, warm Cargo cache. A temporary diagnostic
SDK driver used `stdlib,jit-entry-counts,kagari-runtime/jit-dump,kagari-runtime/gc-stress`.
Only the existing [GC occupancy check](../crates/kagari-runtime/src/heap.rs)
printed extra data in an isolated copy, counting occupied addresses,
individual blocks and attached pages. The mark traversal alone skips
leaves. Compile once with standard providers and release MIR, reload
the stripped bytes on VM and Cranelift, one fresh actor per shape and
capacity. All 65 measured calls per engine entered the selected route.
Each of 36 diagnostic sweeps published one static Vec root.

Set the capacity before first access to a lazy static
`Vec::with_capacity`. Push one prepared sample repeatedly. At full
capacity and again after `v.push(v[127])` on the 128 run, collect before
a separate scratch array allocation with `Schedule::Every(1)`. Disable
forced collections between probes. Read all fields through the index
operator and check lengths, capacity and sums 5376, 5418 and 10752 for
128, 129 and 256 samples worth 42 each. The scratch allocation is
separate from setup, fill, reads and growth. Those phases had no GC.

| Sample | Live Vec bytes 128 / 256 | Growth allocation bytes | Bulk payload copied |
| --- | ---: | ---: | ---: |
| PlayerId, Point, f32 pair | 1120 / 2160 | 2096 | 1024 |
| Two Points | 2144 / 4208 | 4192 | 2048 |
| Particle | 7264 / 14448 | 14448 | 7168 |

Each setup allocated and each sweep retained three objects. Add a
48-byte Vec slot and 16-byte Guard to the Buffer charges above. Two
4096-byte pages back these slots in addition to the individual Buffer,
excluding the shared pool. Growth kept 127 spare slots. The measured
bulk move includes padding. The [bitmap branch](../crates/kagari-runtime/src/heap/storage/arrays.rs)
also copies 16 occupancy bytes outside that counter. Small shapes
allocated nothing during fill or readback. Preparing the nested sample
once cost 1 allocation / 48 B on both engines after direct staging. Particle cost
1 / 64 B on each. A surviving wide Index call still materializes one
48 or 64 B read carrier on both engines, included once in the growth
column alongside the new Buffer. Point readback at 128 used 644 VM
entries or one JIT entry with 128 private calls and 128 helpers.

A separate mixed sample shared one `(Token, u64)` record across all
slots. The traced Buffer used 1032 then 2056 bytes. Five objects
survived, 1144 then 2168 B. Writing 71 through the first token was
visible through the second after growth and GC. After clear and GC
both engines retained three objects and 2120 B. The record and token
released 48 B and the additional 4096-byte page detached.

**Constructor work.** The VM prepared two contiguous Point inputs
but exported them to individual heap objects, then unpacked them into
a new scalar Vec and finally allocated Segment. With a budget for its
four words alone, the [VM control](../crates/kagari-runtime/src/vm/tests/aggregates.rs)
failed at the parent constructor (Heap LimitExceeded, PC 18). The
existing frame analysis already proves ordered, untraced, contiguous
staging. A mapped constructor with one such input per declared field,
zero stored references and matching total width has the final tail.
Pass it directly to the normal allocator, keeping epoch, quota, poll,
root cleanup and the general conversion for other mappings. This also
covers a mixed Point and PlayerId owner with inline fields.

With Std, release MIR and wrapping arithmetic, diagnostic dev profile
with entry counts, compare n=0 and n=1024 on Windows x64 as above.
Constructing a Segment dropped from 3 / 112 B to 1 / 48 B. Array load,
change of the first x and store dropped from 4 / 160 B to 2 / 96 B per
iteration. The narrower owner setup went from 3 / 80 B to 1 / 32 B.

The parent budget also admits a Counter used to supply x, because it
dies before the allocation. The VM publishes the normal input mask
before component storage operations. Debug dispatch keeps all locals.
Both grouped consumers borrow the mapping from the selected body,
removing one Arc increment and decrement per constructor attempt.

The stripped [SDK workload](../crates/kagari/tests/compact_composition/products.rs)
also preserves every element and capacity after a failed reserve with
a 4096 B budget. Its combined updates entry returns 125 + 14n. At the
machine implementation checkpoint, diagnostic probes at 0, 1, 128
and 1024 iterations showed 11 allocations / 336 B on VM and 9 / 288 B
on JIT, including setup. Direct staging subsequently removed two VM
setup objects in the isolated Owner control. The following comparison
separates the eight locations and both inlining settings.

#### Whole-value replacement measurements

Use the Windows x64 host above, cached workspace dependencies, default
Cargo jobs, Std, release MIR, wrapping arithmetic and a fresh stripped
image per engine. Extend the [update workload](../crates/kagari/tests/fixtures/measurements/value-products.kgr)
in a temporary SDK example with separate `fn(n: u64) -> i32` entries
for each operation. Use a fresh actor per entry, warm at 128, observe
0 and 1024 updates with `stdlib,jit-entry-counts,kagari-runtime/jit-dump`
in the optimized dev profile. Time a separate release process with
`stdlib,jit` at 32768 updates, once per entry. Both builds also enable
`kagari-codegen-cranelift/jit-call-controls` and use the same inlining
switch as the call experiment. Each time includes
one invocation, setup, the loop and reading the final and saved values.
Small differences in these single samples are inconclusive.

Use (5,7), add one to x, keep y. Read the operand once into a local.
Compare calling `shifted(1)`, spelling the same update with `..old`
and supplying y explicitly. Keep a saved copy before the loop. Read
back both fields from the actual target and the saved copy, expecting
24 + n. Use a one-element literal, a Vec reserved and filled to one
element or an Owner with writable Point and PlayerId fields. Use
`next()` on PlayerId starting at 13 (26 + n). For Segment use the
same Point paired with (11,13), updating the first x in a fixed array
(72 + n). The local controls use two scalars, a tuple, a freshly
reconstructed shared object via a method, or `Wrap<Point>` replacing
its item. The independent storage and snapshot assertions above
distinguish field order and aliasing beyond these additive checksums.

Times are ns per replacement. Triples give method / base / full.
The last column compares base to full on VM and default JIT.
Use the affected VM rerun after direct constructor staging and the
original machine runs. This is the measurement at the optimization
checkpoint, before the subsequent root publication and borrowing fixes.

| Location | VM | JIT expansion allowed | JIT calls kept | Base/full |
| --- | --- | --- | --- | --- |
| Point local | 116.68 / 48.56 / 47.87 | 0.220 / 0.211 / 0.211 | 0.937 / 0.211 / 0.211 | 1.014 / 1.000 |
| Point field | 149.11 / 93.10 / 93.51 | 0.211 / 0.211 / 0.211 | 1.129 / 0.418 / 0.211 | 0.996 / 1.000 |
| Point array | 184.80 / 115.05 / 119.37 | 0.262 / 0.262 / 0.262 | 0.964 / 0.266 / 0.272 | 0.964 / 1.000 |
| Point Vec | 568.04 / 471.59 / 466.26 | 483.68 / 489.26 / 491.05 | 492.38 / 507.20 / 498.60 | 1.011 / 0.996 |
| Two Points | 394.50 / 256.51 / 248.21 | 184.35 / 189.07 / 184.09 | 177.09 / 181.94 / 178.97 | 1.033 / 1.027 |
| PlayerId local | 96.83 | 0.125 | 0.616 | |
| PlayerId field | 136.30 | 0.214 | 0.754 | |
| PlayerId array | 152.41 | 0.195 | 0.751 | |
| PlayerId Vec | 501.97 | 469.79 | 479.36 | |
| Local scalars | 13.35 | 0.214 | 0.217 | |
| Local tuple | 48.76 | 0.211 | 0.211 | |
| Local ordinary object | 82.59 | 9.268 | 10.110 | |
| Local Wrap | 180.49 | 2.884 | 3.561 | |

Every Point and PlayerId row has zero incremental managed allocations
on all three routes. VM setup totals for local, field, array and Vec
are 0, 32, 32 and 96 B. Default JIT removes the private Owner too.
These tiny inlined local and field loops reduce to counter and x
increments, with no per-iteration object access. The array loop reads
and writes two dwords at 16 and 20. A VM field copies two u64 homes
each way for Point, one for PlayerId. The array and Buffer codecs
transfer 8 payload bytes each way. VM keeps a separate call frame for
the method. At n=1024 the Vec method has 6154 interpreted entries,
or one Runtime JIT entry and 3078 private calls (6153 with expansion
inhibited). There are 2052 JIT helpers in both cases, four for setup
and readback plus two per iteration. The [Index and set methods](../library/std/std/collections/sequence/vec.kgr)
still reach the sealed Buffer operations. The JIT uses group windows
at that boundary and the VM uses its contiguous scalar spans. The
helpers retain the bounds and occupancy checks. No JIT case entered
the interpreter. No diagnostic invocation collected.

The shared object and Wrap each add 32 B per iteration. The nominal
child prevents direct flat group selection for Wrap, even though the
storage recipe is shared. Segment adds two 48 B carriers on each route.
The four-word shape exceeds the transfer budget and the nested recipe
has no flat load/store projection. The array still transfers only
16 payload bytes each way. Its read decodes into four u64 words in the
managed tail, and the store borrows that tail. With calls inhibited,
the two methods add two private entries. Default JIT retains one.
All base/full pairs have identical optimized VCode, including the
Vec pair whose call relocations differ. The isolated 0.418 ns field
sample fell to 0.211 on the targeted repeat with identical machine
bytes for both spellings. A final focused check after the liveness and
borrowing changes preserved allocation and entry counts. Segment
base/full measured 245.72/238.47 ns on VM and 233.58/207.30 ns on JIT.
The original and final JIT pairs varied despite identical emitted
code. Wrap took 171.75 ns on VM and 6.86 ns on JIT in that check.
These observations do not isolate the cost of reference counting.
The remaining helpers, nested carriers and ROM differences belong to
the shared [workload owners](implementation-roadmap.md#value-struct-decision).

**Particle.** Initialize two slots with (1,2,3,4,5,6,−17). Save slot
zero. Alternate slots using i % 2. Increment x by vx, vx by 1 and
decrement code, leaving four fields unchanged. Sum all seven fields
of both readbacks and the saved value. At even n with k = n/2 expect
12 + 4n + k(k−1), or 12 + 4n for x alone. Compare a method containing
`..self` with a method supplying every field in the same evaluation
order. Also spell both operations directly in the loop.

| Operation | VM base / full | JIT allowed | JIT calls kept | Ratios VM / allowed / kept |
| --- | --- | --- | --- | --- |
| Method, three changes | 237.93 / 236.61 | 1.562 / 1.569 | 166.35 / 170.58 | 1.006 / 0.996 / 0.975 |
| Direct, three changes | 206.74 / 213.14 | 1.346 / 1.508 | 1.605 / 1.559 | 0.970 / 0.893 / 1.030 |
| Direct, one change | 216.71 / 210.30 | 1.349 / 1.245 | 1.953 / 1.367 | 1.030 / 1.084 / 1.429 |

Release MIR has one indexed read, seven field projections, one
`MakeStruct` and one indexed write for both direct versions. Even the
largest relative timing difference above compares byte-identical
1472 B machine bodies. A focused repeat after the final runtime
changes measured 1.443/1.346 ns with calls inhibited and 1.443/1.315
ns with expansion allowed. Both three-change direct bodies and expanded
methods are 1504 B. Inspection of the hot blocks shows six qword loads
and stores plus one dword each, at base + 16 + 56i. Unchanged floats
can move between integer and FP registers. The loop reads 52 B, stages
zero whole records and writes 52 B, with no helper, padding copy or
wrapper. Four allocations / 320 B and three helpers include setup
and readback at both counts. Inhibited methods retain a private call,
two helpers and two 64 B carriers per iteration, one for the read,
one for the return. Both VM spellings likewise need two carriers.
Their scalar banks hold seven words each. Neither spelling adds a
wrapper or a staging round trip relative to the other.

In the timing build the 163-body package took 146.765 ms through
encoding and occupied 33763 B. Independent load and link took
2.454 / 1.340 ms on VM. JIT took 1.899 / 106.922 ms, including
103.842 ms building 163 entries (210687 code and 46548 table bytes).
Inhibited JIT took 1.931 / 103.469 ms including 100.717 ms codegen
(223448 and 46172 B). All routes used fingerprint `ee38632e7b9eb155`.

#### Protocol and scale controls

Same Windows x64 host, warm Cargo cache,
default Cargo parallelism and one MIR worker. An SDK example used the
optimized dev profile with `stdlib,jit`, release MIR, wrapping arithmetic
and ordinary JIT expansion. Fresh sessions through stripped bytes,
independent decode from memory and link ran in separate processes per
input and route. One warmed typed batch per side (8192 invocations for
protocols, 512 for scale), no time claims from small differences. Separate
processes added `jit-entry-counts,kagari-runtime/jit-dump` for backend,
allocation and memory observations. Encoded bytes and answers matched
the timed builds. All JIT measurements had machine entries and zero
interpreted entries. All VM runs used only the interpreter.

Two standard sessions used the same `Key(x: i32, y: i32)` and six
exports (four below plus scalar and tuple hash controls). Compare
`#[derive(PartialEq, Eq, Hash, Debug)]` with fieldwise short-circuit
equality, the Eq marker, `(self.x.hash(), self.y.hash()).hash()` and
named-field Debug interpolation. For (40, 2), both returned hash
6567658982163368056 and `Key { x: 40, y: 2 }`. Hashing the raw pair
instead gives −3811183043374568212. Lookup saves the key, inserts it with value
42, increments x by replacement and checks the saved
hit, new miss and length one. Times include the typed entry.

| Work | VM ns derived / hand | JIT ns derived / hand | Managed allocations / B on either spelling |
| --- | ---: | ---: | --- |
| Equal and unequal pair | 576 / 559 | 219 / 274 | 0 |
| Hash | 644 / 619 | 779 / 776 | 1 / 32 |
| Debug and text comparison | 964 / 889 | 1386 / 1370 | 4 / 104 |
| Fresh map and both probes | 6817 / 6766 | 3835 / 3867 | VM 11 / 480, JIT 10 / 448 |

Both graphs have 136 bodies, 28 layouts, one root product and no
vtables. The hash operation has two scalar hashes, one MIR `MakeTuple`
and a structural `HashValue`. The scalar control allocates zero, the
pair one 32 B tuple. [VM hashing](../crates/kagari-runtime/src/vm/hashing.rs)
reads a rooted tuple and [JIT projection](../crates/kagari-bytecode/src/native/jit.rs)
uses an effect for this operand. Both hash methods had one private JIT
entry and two helpers. One insert and two
[lookups](../library/std/std/collections/hash.kgr) account for three
temporary tuples (96 B) within the totals. Neither case erases the key.
The separate Score interface control costs two boxes (48 B).

Core sessions summed `get<T>(v: Wrap<T>) -> T` results via `.x` for
16 or 128 distinct `IdN { x: 40 }` value types. This demanded 16 / 128
instances plus the caller, 32 / 256 closed layout rows and as many
product entries. Unary wrappers share their child recipes. Results
640 / 5120 took VM 3940 / 29499 ns and JIT 231 / 630 ns. The outer
product contains a nominal field. Direct scalar grouping covers
`Wrap<i32>` but stops at this nested edge. With direct staging VM needed one 16 B carrier
per application, down from two. JIT had 0 / 43 surviving private calls and 0 / 43
allocations of 16 B. The latter carrier cost is specific to surviving
nested calls and does not change inline element storage.

The load column uses the JIT process. The VM link and execution times
for the two application counts come from the direct staging rerun.
The original VM links took 365 and 1235 µs respectively.

| Input | Source through encode µs | KBC B | Load µs | VM link µs | JIT link / included build µs | Machine / table B |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Derive | 167282 | 25752 | 2418 | 1477 | 109529 / 106933 | 166582 / 41020 |
| Hand | 165202 | 25790 | 2432 | 1311 | 108189 / 105803 | 166353 / 41020 |
| 16 applications | 30751 | 2584 | 665 | 540 | 6888 / 6164 | 13987 / 4640 |
| 128 applications | 51181 | 19425 | 2363 | 1210 | 58852 / 56198 | 130520 / 36584 |
| 32 fields, generic | 30783 | 1539 | 491 | 236 | 2283 / 1887 | 1852 / 500 |
| 256 fields, generic | 39069 | 9584 | 836 | 340 | 5376 / 4772 | 9099 / 524 |

A diagnostic wrapper around the Rust System allocator counted peak live and retained requested
bytes relative to each stage's entry. These amounts exclude page slack,
executable mappings and non-Rust allocations. Linking consumes the
input graph, so retained bytes can decrease. Source strings and encoded
input buffers were present before their respective stages.

| Input | Session through checking | MIR lowering | Independent load | JIT link |
| --- | ---: | ---: | ---: | ---: |
| Derive | 19647958 / 19280324 | 3584727 / 2675725 | 590599 / 463155 | 2019013 / 177872 |
| Hand | 19689051 / 19321417 | 3587393 / 2678943 | 590295 / 462851 | 2013662 / 178024 |
| 16 applications | 7849839 / 6336387 | 194454 / 152868 | 104724 / 90480 | 1350490 / 49954 |
| 128 applications | 8882033 / 7316883 | 1448868 / 1166064 | 783772 / 679376 | 10579730 / 313522 |
| 32 fields, generic | 7806481 / 6279426 | 148934 / 58965 | 35297 / 28897 | 209913 / 6332 |
| 256 fields, generic | 8342384 / 6812822 | 1047706 / 361197 | 193225 / 152777 | 835295 / −41868 |

The width control passed one `Wrap<i32>` with 32 / 256 fields set to
40 to an explicit sum (1280 / 10240). Repeat with the same concrete
fields on a nongeneric declaration. Both had two bodies, one layout,
identical machine sizes and JIT times of 190 / 607 versus 189 / 608 ns.
At 32 fields expansion eliminated the JIT wrapper. At 256 one call
and one 2056 B carrier survived. Verified MIR showed one 64 B
`AggregateFieldRef` per read including its 56 B nominal owner. A
generic read additionally retains one 8 B `Ty` in the argument vector,
256 / 2048 B of elements. Total lowering retention exceeded the
nongeneric case by 512 / 2304 B. Independent load retained just 32 B
more at either width. This bounded sample gives no reason for a new
MIR interning layer.

#### Emulator controls

With `kagari-demos` 430d09b067e6 (clean adjacent checkout),
use disposable copies of the 29 Retro-NES and 24 Retro-GB modules.
In NES `cpu_addr.kgr` change only `pub struct AddrRes` to `pub value struct AddrRes`
or return `(i32, bool)` from `addr_absx`, `addr_absy` and `addr_indy`
and destructure at the 35 sites in `cpu_ops.kgr`. Keep shared audio
channels and the GB program unchanged. In both roots return the actual
loop counter from `step_frames`, expose CPU/PPU counters and retain the
breakpoint exit. Both clamp to 1–600 at this revision. Boot ROMs 3 and 0
on fresh actors, after warming two frames and media on another actor per
ROM. Time one 60-frame call per case. Separately time one final
`emit_video_and_audio` including span15 callbacks and a copy from the demo
Host sink into reserved vectors.

Windows x64 i9-12900K, rustc 1.100.1 MSVC, workspace release, warm Cargo
cache, default jobs (24 logical CPUs), no default features, `source,std-collections,std-math,std-json,jit`.
Use the SDK at `1d33b7e97` with those Std modules, demo Host modules, checked overflow
and 128 MiB heap. Export a single stripped package per variant and load
the same bytes in fresh processes with JIT off or eager Cranelift.
Run counters separately with `jit-entry-counts,kagari-runtime/jit-dump`.
Check full BLAKE3 digests of final RGBA, little-endian i16 PCM and log,
both diagnostic OK strings and state across engines, builds and NES variants.

| ROM | Steps / PPU | Cycles / instructions | Frame / CPU signature | RGBA / PCM digest prefixes | Samples |
| --- | --- | --- | --- | --- | ---: |
| NES diagnostic | 60 / 60 | 1786932 / 590163 | 001fc2cffa75338b / 0081def8e940fda5 | 09a3c424 / 83574287 | 367 |
| NEON RUNNER | 60 / 60 | 1786950 / 578316 | 002f8d38cc28cdb0 / 0080e100001eff27 | 2dd18836 / e6bdb166 | 368 |
| GB diagnostic | 60 / 58 | 4213444 / 79894 | d1df15cb6b88c3c7 / 28c00056fe9f3c30 | c557f31b / d40a2bdd | 370 |
| NEON BREAKOUT | 60 / 58 | 4213444 / 28426 | 14ad8de70af5c0fa / 0070091198df6412 | baf777d6 / d40a2bdd | 370 |

An untimed VM copy counting the three addressing modes gave
10699/3420/1 and 3896/0/0 calls for the NES ROMs in order. On **each**
engine the 60-step allocation totals fell from 42373/14917376 B and
31610/14314240 B to 28253/14465536 B and 27714/14189568 B for both
tuple and value. Each indexed return accounts for one 32 B object.
Collections (VM/JIT) changed from 40/41 to 39/39 and stayed at 39/38
respectively. GB used 33/576 B and 0/0 B with zero collections.
For each ROM the JIT entered once, with zero interpreter entries and
10383298, 10361250, 6458257 and 6381222 private transfers. JIT helpers
for NES changed from 28296 to 28253 and stayed at 27714 for RUNNER.
VM entries were 17322039, 17263909, 9970731 and 9856157 respectively.

The first unpinned samples overlapped Cargo work. NES object, tuple
and value JIT ran the two ROMs at 1.046/1.162, 1.690/1.724 and
1.511/1.650 ms per step. The value VM spiked to 56.791 on RUNNER.
Even fixed provider setup varied from 17.7 to 41.0 ms. Repeat just
the NES comparison once with identical KBC, reversed order, no active
builds and CPU 10 affinity throughout. GB is the initial control only.
Pairs are diagnostic/game. Media is one final transfer in ms.

| Variant | VM ms/step | JIT ms/step | VM media | JIT media |
| --- | --- | --- | --- | --- |
| Ordinary | 29.571/30.777 | 1.027/1.140 | 10.833/9.406 | 0.582/0.587 |
| Tuple | 32.508/32.395 | 1.323/1.581 | 9.103/10.132 | 0.537/0.542 |
| Value | 28.682/30.619 | 1.307/1.482 | 9.148/9.058 | 0.533/0.574 |
| GB | 25.390/30.228 | 0.578/0.404 | 5.440/6.621 | 0.371/0.205 |

First export and matching load/verification, link excluding codegen,
and Cranelift build (ms). Peak export WS and peak / post-game WS
in MiB are whole process readings. Image tables exclude shared maps.

| Input | Export | KBC B | Load / link / build | JIT entries | Code / tables B | WS |
| --- | ---: | ---: | --- | ---: | --- | --- |
| Ordinary | 490.424 | 194590 | 6.040 / 8.060 / 736.116 | 459 | 1495311 / 271564 | 67.8 / 57.7 / 32.7 |
| Tuple | 384.360 | 194583 | 6.444 / 9.430 / 821.639 | 459 | 1506268 / 271492 | 68.0 / 59.2 / 31.7 |
| Value | 374.739 | 194532 | 6.227 / 9.443 / 793.842 | 459 | 1503508 / 271492 | 67.2 / 58.3 / 32.0 |
| GB | 468.804 | 218194 | 15.225 / 28.861 / 2019.980 | 469 | 1876804 / 303040 | 66.7 / 56.6 / 33.2 |

Value/tuple times were 0.882/0.945 VM and 0.988/0.938 JIT. Relative
to ordinary objects they were 0.970/0.995 VM and 1.273/1.301 JIT.
These single observations establish no speedup. The latter JIT gap
amounts to 16.835/20.554 ms per 60 steps despite **fewer** allocations.
Release Cranelift dumps from the same bytecode showed size changes in
only four bodies. The three helper cores shrank from 1080/1080/2480 to
800/800/2216 bytes with either product. All 16/10/9 static sites retain
framed calls, using a 16-byte two-word result area for i32/bool.
The shared `exec_opcode` caller runs once per CPU instruction. Its core
grew from 170792 to 178880/178840 bytes (tuple/value). The frame grew
from 144 to 176 bytes, with 7423 vs 7837/7846 static RSP references in
VCode. These include spill slots and do not measure dynamic copies.
The shared stack slot grows from 8 to 16 bytes, and the optimized
caller IR has 321 vs 251 static stack-address operations.
The 35 surviving sites pass a result pointer and consume returned words
after the status check. The callees write both words. Final VCode reads
both at 25 sites, the address alone at nine and the page flag alone at
one. No per-return object conversion is visible.

For a zero-index control, feed `assemble_and_boot` a mapper 0 ROM with
reset and both interrupt vectors at `$8000`, containing only `JMP $8000`.
Keep the same three KBC files, CPU affinity and warmup. A VM counter
copy confirmed zero indexed calls. The engines agreed on all outputs,
595620 opcodes and 1786860 cycles over 60 steps. Ordinary/tuple/value
JIT took 1.366/1.239/1.379 ms per step. The value gap shrank to 0.805 ms
over all 60 steps. A uniform per-dispatch surcharge cannot explain both
results. The indexed sites represent 2.39% and 0.67% of instructions on
the original ROMs. Assigning the entire gap to those returns would imply
1.19 and 5.28 µs per site respectively. Neither that attribution nor a
specific spill or alignment cause is established by those single samples.

#### JIT dispatch and code placement

Recheck the preceding single samples against `9351d12ca` using the
same machine, release features, four stripped packages and Host setup.
Pin the process and executing thread to logical CPU 10. Keep Cargo
idle while timing. Randomize (backend, package) order in each round.
Warm a separate actor per ROM as above. Use fresh actors for each
60-step call. Read the monotonic clock and Windows
`QueryThreadCycleTime` around only that call. Check one JIT entry, 60
returned steps, CPU and frame signatures, instruction and cycle counts,
sample count and all three full digests against the original VM/JIT
records. The cycle counter is thread accounting, not a hardware cache
counter. Keep diagnostics and machine dumps out of these timings.

The original 27.3% and 30.1% differences did not repeat as steady
real-ROM costs. In a randomized diagnostic build with four processes
and four calls per ROM per configuration, unchanged value took
1.0435/1.0968 versus ordinary 1.0044/1.0681 ms per step. One ordinary
process alone reached 1.2624/1.2953. The old samples lack the individual
load, placement and scheduling traces needed to apportion their time.
Even with affinity, saturating sibling CPU 11 in alternating pairs of
calls made **both** representations exceed 2.38 ms on the diagnostic.
This sensitivity check cannot establish interference in the old run.

**Separate the return from its caller.** The single-opcode JMP control
above never executes the changed helpers. Three randomized fresh processes
per configuration, four calls each, gave these pooled medians in ms per
step. Change one factor at a time in the same release probe. For placement
alone use Cranelift's 8 MiB arena in the probe, leaving all instructions
and function sizes unchanged apart from relocation. For dispatch alone
fuse the nine switches in the large caller, first keeping the frontend's
range splitting, then filling the gaps with the original default.

| JMP only | Ordinary | Value |
| --- | ---: | ---: |
| Original | 0.889 | 1.188 |
| Placement only | 0.761 | 0.765 |
| Merge only | 0.835 | 1.174 |
| Merge and fill only | 1.161 | 1.153 |
| Placement, merge and fill | 0.731 | 0.740 |

The same value image shape yielded process medians from 0.863 to 1.193
in the original control. Changing placement alone removed a large gap
even with no product transfers. Changing dispatch alone could slow the
ordinary control. This identifies sensitivity to generated code layout
and dispatch. It does not identify a particular cache or predictor event.
In a separate four-process by four-call real-ROM probe, the value baseline,
placement only, merged dense dispatch only and both changes took
1.035/1.085, 0.958/0.972, 0.944/1.000 and 0.884/0.897 respectively.
The corresponding ordinary pairs were 1.008/1.069, 0.930/0.965,
1.001/1.070 and 0.890/0.912.

**Ownership and evidence.** Compact emission keeps a test block when its
literal has other uses. This preserves semantics but divides the same
selector into nine switches over 184 keys in this case. Cranelift
0.137.5 [Switch](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/frontend/src/switch.rs)
splits even a one-key gap. LLVM 20.1.0
[SimplifyCFG](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.0/llvm/lib/Transforms/Utils/SimplifyCFG.cpp)
folds same-value comparisons into predecessors and
[TargetLowering](https://github.com/llvm/llvm-project/blob/llvmorg-20.1.0/llvm/lib/CodeGen/TargetLoweringBase.cpp)
checks table range against case density. Kagari keeps the verified CFG
and uses the [existing predecessor proof](architecture.md#baseline-cranelift-native-execution)
during optimized JIT lowering. It can emit shared constants once and
remove redundant misses without changing the staged root prefix, poll
sites or join arguments. Only fused ranges of at least four cases with
at most one hole per case and a representable CLIF table length get
filled. Sparse keys retain normal switch lowering. No ROM, type name,
wire number, opcode size or profile enters the decision.

The Cranelift 0.137.5
[system provider](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/jit/src/memory/system.rs)
maps page-rounded requests on overflow. Its
[arena](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/jit/src/memory/arena.rs)
requires a fixed reservation committed on Windows. Pack aligned
executable requests in growing 4–64 KiB chunks from the system provider
instead. A larger function uses the provider directly. Failure to
obtain spare capacity retries the exact request. This bounds each chunk
without imposing an image size limit or retaining executable storage
across leases.

Compare the value image's `perf.map` from `KAGARI_JIT_DUMP` and the
private core identified by the projected body. Of 1,006 ranges, starts
on 64 KiB boundaries fell from 237 to 24 and distinct 4 KiB pages
intersecting code from 425 to 375. Total code grew 1,503,508 → 1,503,996 B.
The dispatch core went from 25 to one `br_table`, 178,840 → 179,136 B,
176 → 160 frame bytes and 7,846 → 8,641 static RSP references.
The two-word result ABI survives unchanged. Static stack references
actually increased while elapsed time fell. No dynamic spill count is
inferred.

**Release comparison.** Pool five shuffled rounds of old/new × four
packages, five fresh actors per ROM per process (25 observations per
cell, no outlier filtering). The last two rounds rechecked the optimized
path after moving the diagnostic opt-out into plan preparation. The
first three and last two independently reduced value time on both ROMs.
Load is one `load_bytes` through `into_shared` per process, including
eager codegen and excluding file I/O. Values are medians. The paired ROM
order is unchanged from the table above.

| Package | Old ms/step | New ms/step | Time reduction | Old → new load ms |
| --- | --- | --- | --- | --- |
| Ordinary | 1.0072 / 1.0553 | 0.9021 / 0.9241 | 10.4% / 12.4% | 736.5 → 733.1 |
| Value | 1.0328 / 1.1053 | 0.9097 / 0.9346 | 11.9% / 15.4% | 742.6 → 730.5 |
| Tuple | 1.0307 / 1.0905 | 0.9005 / 0.9209 | 12.6% / 15.6% | 735.5 → 728.0 |
| GB | 0.3578 / 0.3331 | 0.3437 / 0.3254 | 3.9% / 2.3% | 870.4 → 867.8 |

The matched value premium fell from 2.5% / 4.7% to 0.8% / 1.1%.
Value thread counts fell from 3.253 / 3.432 to 2.841 / 2.905 million
per step. All output comparisons passed. With the shipping allocator
the JMP-only medians over six calls were 0.746 ordinary and 0.738 value.
Prepend `LDA $8000,X` to the JMP to force 255270 indexed calls. The
value version took 0.738 versus ordinary 0.751. With `LDA $8000`
instead, both executed the same 510540 instructions and took 0.720
versus 0.725. Each comparison checked the full state and output digests
across old/new and both representations.

**Other paths.** Use checked release KBC, one warm typed call and seven
batches of 100000 calls per process, four shuffled processes per variant.
Check 42 from `consume(40)`, the accumulated sum and one native entry
per call. The [branch loop](../benchmarks/suites/matched/branches.kgr)
with its result offset to 42 took 274.7 → 269.6 ns/call. For a separate
dispatch control, sum 40 calls to `pick((i * 17 % 89) * stride, i)`
for i starting at zero and offset the expected sum to 42. Match on
`j * stride` for 0 ≤ j < 85 except j % 3 = 2. Add `(17 * j + 7) % 59`
to the second argument in each arm and add one by default. Strides 1
and 10007 took 389.3 → 305.2 and 277.9 → 275.1 ns/call respectively.
Scalar, ordinary address, value address and tuple flag return controls
took 144.0 → 142.9, 145.6 → 141.6, 158.5 → 153.6 and 158.9 → 152.2.
Small differences varied in sign on the earlier pass (value address
155.9 → 157.7). These samples give no stable small-call regression or
general speedup guarantee.

Focused Cranelift tests cover distinct join inputs on a shared target,
a repeated key, wide holes, fault PC, page alignment and reuse after
publication. Existing controls sample sparse low bits, standalone columns
including Windows object emission, retained entries and polls. SDK
`compact_jit` tests sample switch exits, root return and caller reload.
Structure, formatting, workspace all-target Clippy and diff checks passed.
VM, AOT and portable record semantics did not change. The full suite and
other platform and feature combinations remain CI scope.

#### Register return experiment for small scalar groups

At `f5ceddbad`, isolate the return convention from the preceding dispatch
and placement changes. Keep this as a measurement, with no production
ABI change. Use the same machine, toolchain, release profile, warm Cargo
cache, default jobs, CPU 10 and ROM checks as above. Randomize on/off
order within each process pair using one executable and identical KBC.
Select the variant before JIT compilation. Time execution separately
from loading, assembly, verification and media.

Cranelift 0.137.5 [x64 return registers](https://github.com/bytecodealliance/wasmtime/blob/94edd127436184ea11bcbb0173830481ef2b9813/cranelift/codegen/src/isa/x64/abi.rs)
let the private Fast convention use RAX for data and RDX for control.
[Rust 1.90 x86-64 ABI classification](https://github.com/rust-lang/rust/blob/1.90.0/compiler/rustc_target/src/callconv/x86_64.rs)
also groups small aggregate fields by register capacity. Kagari must
preserve the failure origin, pending-frame protocol and Runtime's
canonical words. The isolated backend omitted the reply pointer only
for framed private cores returning two root-free components each
fitting a 32-bit lane. It joined the zero-extended low bits and the
second lane shifted left by 32. The private caller unpacked the word
on success. The C adapter and published-frame finish path reconstructed
the two original words, including signed i32 extension. Failure retained
the original trap payload. Exported leaves and fallback calls kept the
existing handoff. The cold path still needs stack space.

**Isolate a surviving call.** Generate a checked release value pair.
For nonnegative `i`, return `((i & 1023) - 512, (i & 1) == 0)`.
For negative inputs call the same helper on `-i` and negate the low
field. For the integer pair use `(i & 1) - 1` and test for -1.
Call with `-(i + 1)` in a loop starting at zero. Subtract the low
field when the flag is true and add it otherwise. The one-field controls
subtract the low field unconditionally or subtract one only on true.
All four sums must equal `-n / 2` for n a multiple of 1024. Check
signed boundary inputs, the overflow at `i32::MIN`, fault location and
successful reuse after the trap against the VM. In separate builds with
`jit-entry-counts`, confirm one outer entry and 4,194,304 private calls
per batch under normal inlining. Positive inputs alone allowed full
inlining and gave just one entry, so exclude those timings.

Median of six process medians, each from seven batches after warmup.
Each of the six paired comparisons improved for each row. Times cover
the loop and caller as well as the callee.

| Fields consumed | Pointer ns/iteration | Register ns/iteration | Reduction |
| --- | ---: | ---: | ---: |
| i32 and bool | 2.3515 | 2.2228 | 5.5% |
| Two i32s | 2.3828 | 2.2052 | 7.5% |
| Low i32 only | 2.4904 | 2.3239 | 6.7% |
| Flag only | 2.3117 | 2.1893 | 5.3% |

**Application check.** Five process pairs with five fresh actors per
ROM per process gave the following pooled medians. The unchanged
ordinary and GB controls used two pairs each. Every state and media
comparison passed. The separate counter build gave 10,383,299 and
10,361,251 total native entries including the outer call for value and
tuple in both modes.

| Input | Pointer ms/step | Register ms/step |
| --- | --- | --- |
| Value | 0.9235 / 0.9471 | 0.9169 / 0.9406 |
| Tuple | 0.9143 / 0.9319 | 0.9126 / 0.9351 |
| Indexed LDA then JMP | 0.7301 | 0.7208 |
| JMP alone | 0.7434 | 0.7447 |
| Ordinary | 0.9131 / 0.9420 | 0.9044 / 0.9317 |
| GB | 0.3424 / 0.3266 | 0.3416 / 0.3239 |

The indexed loop improved in all five pairs. Neither real value ROM
improved consistently. Paired changes ranged from -3.3% to +2.6% and
-2.8% to +3.8%. Even the ordinary control moved by about 1% with
unchanged code sizes. The value image shrank from 1,503,996 to
1,502,877 B, including a 1,096 B reduction in the dispatch core.
The diagnostic VCode for `addr_absx` replaced the two reply stores
with shift and OR. At the measured mixed-loop delta of 0.129 ns, a
hypothetical 14,120 calls would save about 1.8 µs over 60 steps.
This scale estimate cannot predict a different caller's register
pressure or layout. The experiment supports a local benefit for frequent
surviving calls. It leaves the small residual real-ROM gap unexplained.
A production change would need the shared handoff owner to select the
representation and dedicated published-return, reentry and reload
coverage. Keep the current contract pending broader evidence.

#### Integration coverage and limits

The [library unit test](../crates/kagari-cli/tests/libraries.rs) removes the source
of the supplier and intermediate package. Only the consumer knows
`Player`. Private `Claim<Player>::grant` produces the public `Award` with
points 42 and equal derived keys. Warm and reopened caches matched
forced fingerprints and all package bytes across derive, field, equality
body, category and associated output edits, including i32 → i64.

The [publication test](../crates/kagari/tests/compact_composition/products.rs)
rejects a category-only patch before changing the predecessor. A
compatible patch preserves an old closure and parked code but doubles
their inner shifts. The old Vec contains (27,3), and lookup by (10,2)
returns 17 after source replacement. Under an 8 KiB heap with 16 KiB
of disposable strings, the old closure and resumed frame returned 118
and 493. New instances returned 328 and 813. The JIT closure had no
interpreted entries. Resuming added native entries. The [SDK tests](../crates/kagari/tests/sdk_values.rs)
cover private, readonly and stale handle errors, a saved snapshot and
a same-path empty DTO rejected solely by category.

Windows x64 controls with LLVM 22.1.8 and Cranelift exercised VM,
reloadable Cranelift, static LLVM and mixed VM → LLVM. Each returned
42, with 0/2/2/1 actual AOT entries. Index 2^32 trapped at the checked
PC before child entry. The same actor then ran again. AOT retains
managed admission. These observations do not measure AOT allocation.

The Point example checked cleanly, formatted identically twice and
returned 42 on VM and eager JIT. Focused local tests covered language,
independent Compact, roots, cancellation, execution, publication,
analysis, formatting, lint, Web results, editor grammars and examples.
Structure, formatting, workspace Clippy and diff checks passed.
Full workspace tests, exhaustive feature/backend/platform coverage
including ARM64 and 32-bit execution, editor hosts and site build
remain CI scope. The [roadmap](implementation-roadmap.md#value-struct-decision)
owns remaining shared optimization work.

## Acceptance and evidence

[P0-4](native-execution-architecture-design.md#na05-p0-mid-end-ssa-and-specialization-consolidation)
removes private factory results in the shared graph. Scalar and rooted
fields retain their types through aliases, mutable joins and successful
exits. A virtual reference cannot outlive a transfer without a shadow
home. The typed VM retains its own physical frame on each call. At
50,003 iterations, direct, Option and scalar tuple controls used no
heap objects. The mixed case used the one original player (16 B).
Their execution ratios against the pre-P0 multiword VM were
2.700/1.963/2.327/2.587×. The direct handoff now includes the child
frame even for a one-operation callee.

### Layout acceptance criteria

Apply these checks within VL1–VL4. The [consistency review](#layout-consistency-review-2026-12-17)
records the P0-2 consumers. P0-4 supplies the inliner and escape
analysis. For example, the [stripped reload control](../crates/kagari/tests/compact_composition/enum_storage.rs)
keeps a 16-byte closure. Before replacement its fresh Tracker needs
another 32 bytes in the VM. JIT removes that receiver through the
factory and the method, passing with 16 bytes and failing with 15.
A 48-byte actor keeps the same closure after a change to the method.
The retained machine call now needs both the real receiver and a
managed argument. It fails before committing the result. The VM moves
the same argument in its typed frame. A later replacement restores
the original result in both engines. Keep VL3's separate cursor
controls and full platform CI.

| Decision under review | Evidence required |
| --- | --- |
| P0-2A VM frames | Compare the same applied type in VM-only execution and with a declined native entry. Check complete copies and returns, overlapping destinations, inactive root cleanup, debugger and parked values, and failure before commit. Count wrappers at two iteration counts with payloads prepared. Include a managed fallback beyond the budget. |
| Logical derivation | Show field paths, valid projections, scalar and root demands for a multi-field case, a multi-root value and a nested application. Check a recursive boundary and an uninhabited case. Preserve the facts when transport stays managed. |
| VL2 transport | Distinguish mutually exclusive reference alternatives from simultaneous tuple roots. Follow the same applied value through an eligible group, a forced managed call and separate storage. Compare `(Player, i32, i32)` with the [three-to-four-word boundary](#vl2-scalar-tuple-calls-2026-12-17). Identify the exact reason for fallback. Verify both complete and rejected partial replies. |
| VL3 elimination | Show which construction or projection disappears before backend selection. Keep a surviving call with expansion disabled and an escaping or observable use as controls. Verify evaluation count, trap order and alias visibility. |
| VL4 storage | Reuse the [nested controls](#vl4-nested-domain-reuse-2026-12-17). Distinguish unsupported leaf recognition from rank exhaustion and physical width limits. Check vacancy, invalid codes and the 255/256-case field versus array decision independently. |
| VL4 ordinary structs *(deferred)* | Deferred out of NA05–NA09; apply the [ordinary struct evidence gates](#vl4-compact-scalar-fields-in-ordinary-structs) only if reactivated for large multi-scalar live heaps. |
| Integration | Check the affected stripped VM, actual JIT and existing LLVM routes. Exercise GC with inactive edges, a retained caller across publication, and rejection of an incompatible live layout. Record executed work, preparation cost and retained bytes under the [measurement gates](#measurement-gates). |

For each proposed fast path, name the shared fact it consumes, the
physical cost it saves and the existing decision it replaces. If a new
combination requires repeating variant semantics in the verifier, VM
and backends, correct the shared mapping first. Preserve independent
admission and safety checks. Widen the transport policy only after
measuring the next larger carrier against its current checked path.

### Behavioral and allocation evidence

Start with [stripped enum execution](../crates/kagari/tests/compact_composition/enum_storage.rs),
[the original workload](../crates/kagari/tests/fixtures/measurements/enum-layout-baseline.kgr)
and the [Windows controls](native-runtime-workloads-plan.md#evidence-and-decisions).
The existing quota test checks behavior and retention. Add independent
layout and allocation oracles at their owners. A returned checksum cannot
prove the absence of a wrapper or the route actually used.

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
- Run focused owner tests locally, including
  `cargo test -p kagari --features stdlib --test compact_composition historical_enum_workloads_execute_under_the_compact_heap_quota`.
  Follow repository structure, format, workspace Clippy and diff checks.
  Full workspace, target and feature matrices remain CI work. Record
  failures at the owning phase. No phase can close on missing required routes.

### Measurement gates

Use [NA05 stability controls](native-execution-architecture-design.md#na05-optimization-stability).
For daily work and P0-R acceptance follow the [bounded full-input protocol](native-execution-architecture-design.md#p0-r4-bounded-acceptance).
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
