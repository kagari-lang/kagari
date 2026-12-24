# JIT execution and publication tables

Evidence for the [execution cost model](native-execution-architecture-design.md#jit-execution-cost-model).
The [workload plan](native-runtime-workloads-plan.md#jit-performance-priorities)
owns priorities and [measurements](native-runtime-workloads-plan.md#jit-measurement-protocol).
JB1 and JB2 are proposals. JB3 has no scheduled migration.

## JB1. Reuse an existing shared closure binding

### Evidence

Every [linked closure constructor](../crates/kagari-runtime/src/code/compiled.rs#L617)
has a known target tag, but [its bitmap is absent](../crates/kagari-runtime/src/heap/storage.rs#L245).
The [reservation helper](../crates/kagari-runtime/src/heap/storage.rs#L278)
resolves the address, clones an `Arc<CodeLease>` and looks up the body to get
the tag **before** checking the actor's selection. A hit drops the clone.

| Havlak, one warm full invocation | Count |
| --- | ---: |
| All `reserve` entries | 1,708,182 |
| Closure requests | 1,642,393 |
| Existing binding with the same image | 1,642,073 |
| Of those, successful slot reservations | 1,639,513 |
| No binding at lookup | 320 |
| Other reservation requests | 65,789 |

The binding hit rate was 99.98%. A hit does not guarantee a free slot.
The 9.5% sample share for `reserve_closure` includes useful allocation work.
CD found a matching binding for only 66 of 1,200 closure requests.
Measure misses too.

### Change and acceptance

1. Derive the tag and address from the same admitted constructor. The
   [request](../crates/kagari-runtime/src/heap/storage.rs#L171) already
   uses eight class bits and 24 one-based address bits. Preserve both
   ranges. Pass the header's tag explicitly to the private helper for
   the lookup experiment. Keep the original address for a miss. No
   caller-supplied tag can authorize a binding on its own.
   The [defining unit](../crates/kagari-runtime/src/code/closure_tags.rs#L1)
   owns its tag until retirement. Check selection dependencies when
   admitting code. Discard stale worker output. Test exhaustion, fallback
   and reuse after retirement.
2. If the remaining boundary cost warrants inline reservation, reuse the
   [closure selection check](../crates/kagari-codegen-cranelift/src/jit/compact/lower/direct.rs#L239)
   and [bitmap allocator](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs#L103).
   Require an admitted active constructor, nonzero tag, in-range occupied
   row and matching image. Preserve capture retention checks. Reload the
   projection after any transfer that can invalidate it.
3. Charge storage once and initialize the entire object before any
   safepoint. Leave empty and last-bit words to the class owner. A missing
   or swept binding needs ordinary registration. Untagged instances and
   conflicting selections keep the existing fallback, including per-instance
   ownership while an older selection lives. Never overwrite a live binding.

Count resolutions, lease clones, same-image hits, refills, registration and
fallback separately. A proven shared hit should require no owner lookup or
temporary lease clone. Keep the real owner alive through the last
instance and release the weak binding on sweep. Exercise first allocation,
repeated allocation, forced collection, last-instance sweep, old and new
closures in one actor, independent actors,
Host retention, bounded heaps and failure before initialization. Compare
Havlak, DeltaBlue and CD with identical inputs. Total `reserve` includes
unrelated allocations and cannot serve as the sole gate.

## JB2. Preserve installed Native operations

Apply the [common call boundary](native-execution-architecture-design.md#general-native-calls).
The two cases lose different facts. A selected scalar callback can lose
its concrete function in an erased closure. A managed operation can lose
its resolved operands in a slot number. Keep the existing scalar and
managed destinations separate. The following counts cover the latter.

### Evidence

[Text queries](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs#L72)
already use machine code or dedicated helpers. For a different set of
operations the linker emits `InstalledOp::NativeLeaf { slot, dst }`.
[Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs#L408)
passes the slot to [one callback](../crates/kagari-runtime/src/vm/jit.rs#L842).
Each attempt indexes [the installed table](../crates/kagari-runtime/src/code/native.rs#L118)
and matches the invoker again.

| Leaf attempts per warm full invocation | JSON | Havlak |
| --- | ---: | ---: |
| String slice | 2,848,100 | 0 |
| String comparison | 449,200 | 0 |
| Buffer construction | 173,700 | 2,009,480 |
| Array and Buffer moves | 87,000 | 180,644 |
| Guard | 0 | 0 |
| **Total** | **3,558,000** | **2,190,124** |

Of the JSON slice attempts, 2,607,300 returned a shared one-byte string,
zero returned the empty string and 240,800 missed. The observed single-byte
opportunity covers **73.3% of all leaf attempts**. The separate ASCII cursor
experiment reduced total leaf entries to 526,800 and time by 28.7%. It also
changed comparisons and script calls. It does not predict a slice-only gain.

### Change and acceptance

For example, [linking](../crates/kagari-runtime/src/code/compiled.rs#L517)
already extracts the [direct Ordering encoding](../crates/kagari-runtime/src/native/binding.rs#L504).
Keep the [exact tags and optional wrapper](../crates/kagari-runtime/src/code/aggregate.rs#L177)
for both comparison forms. Adapted interface results still use
the ordinary call. Count the emitted calls and window stores. The generic
[leaf ABI](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs#L453)
supplies a slot, both argument banks and pending depth even where the
operation uses only two references. A Guard still needs the pending depth.

For a measured managed family, specialize the existing
`InstalledOp::NativeLeaf` payload at projection. Carry an operation and
only the immutable operands needed at the site. A slice needs no layout.
Consume the choice at lowering so no dynamic switch remains on the
specialized hit. Do not point into a persistent vector or copy a whole
prepared call. Keep a slot only for the remaining generic helper users.
Recovery already has the original call word. Where Rust still needs to
borrow execution state, share the same Runtime algorithm and panic
boundary. Use an active-only optional callback in the existing
[invocation context](../crates/kagari-exec/src/jit.rs#L1608) only for a
measured family that survives lowering. No callback field per declaration.

Preserve the [Runtime effect](../crates/kagari-exec/src/jit.rs#L754)
while a miss can replay. A non-collecting hit alone cannot discharge it.
Migrate all consumers of each changed operation together. Keep cold
operations such as Guard on the common route unless evidence justifies
a separate lowering. Retire the generic callback with its last consumer.
Keep the ordinary Runtime route for unsupported layouts,
unproven providers and misses. Avoid a parallel opcode registry or a new
portable bytecode contract.

| Operation | Facts and behavior to preserve |
| --- | --- |
| Slice | Rooted input, full-width offsets, UTF-8 boundaries, heap admission and exact fault PC |
| Compare | Installed ordering encoding and polling for long inputs |
| Buffer construction | Physical layout, checked capacity and non-collecting reservation |
| Guard | [Owner, scope and root capacity](../crates/kagari-runtime/src/vm/native/guard.rs#L85), published plus pending depth, once-only commit |
| Array and Buffer moves | Exact windows, element layout, overlap, mutation ordering and the heap owner's barriers |

For short slices reuse the Runtime's [shared literal policy](../crates/kagari-runtime/src/vm/native.rs#L547)
and [immutable objects](../crates/kagari-runtime/src/heap/storage.rs#L947).
Expose a read-only view only when heap admission permits sharing. Check
`start <= end <= byte_length` before subtracting or loading a byte.
A single ASCII byte in valid UTF-8 determines both boundaries. For an empty
slice, end-of-input is valid. Otherwise the byte at the offset must start a
code point. A bounded actor, multibyte slice, invalid input or unavailable
view takes the checked route before any result or effect commits. Preserve
the current-image guard on retained code and the original replay inputs.

For a comparison, let Runtime derive the three nonzero root words at
projection using `NativeOrderingLayout::immediate` and the existing
[immediate encoder](../crates/kagari-runtime/src/heap/storage.rs#L482).
If any result needs boxing or cannot be represented, keep the ordinary
call. Never pass a Rust struct, `Option` or layout pointer through the C
ABI. Select the matching precomputed word on success and store it as a
root before any transfer. Do not assume tag order.

Before adding a comparison callback, test reuse of the existing
[byte comparison](../crates/kagari-exec/src/jit/context.rs#L53).
It currently promises [equality only](../crates/kagari-exec/src/jit.rs#L1582).
Require and test the sign of unsigned byte ordering from every supplier
before using it. With two rooted strings compare at most the shorter
length and one [poll batch](../crates/kagari-runtime/src/vm/text.rs#L65).
Skip the load on an empty prefix. On equal bytes, compare full lengths
only if the shorter string ended. Otherwise take the checked call with
both original inputs. Discard borrowed pointers first. If that contract
cannot be established, keep the checked helper. Measure the size of the
shared instruction and retained bodies as well as emitted bytes. Reject
a representation that bloats unrelated calls.

First change only metadata access with the same callback ABI, argument
windows and branch structure where possible. Next measure passing fewer
operands, then inline short slices. If a control cannot isolate a change,
report the combined effect. Compare independent builds for layout noise.

Measure lookups per operation, successful inline hits, remaining helper calls,
full Runtime transfers, generated bytes and elapsed time. Renaming a callback
can make its counter zero without saving work. Check equal results and fault
locations for empty, ASCII, multibyte, continuation-byte, reversed and
out-of-range offsets. Compare bounded and unbounded actors. Exercise long
comparisons, Guard cleanup and overlapping moves across affected backends.
The [JSON oracle](../benchmarks/suites/awfy/macro/json.kgr#L274) checks
shape and count. Dropping number text passed that oracle and is excluded.
Outside timing compare keys, string values, exact number text and error
locations against the reference. Keep the official input and oracle intact.

### Safety boundaries

Preserve the [active-entry gate](../crates/kagari-runtime/src/vm/jit.rs#L382)
even after removing a callback. [Retained expansion](../crates/kagari-runtime/src/vm/jit.rs#L410)
can have available credit with zero spare capacity and no active leaf
permission. Neither capacity nor a compiled installed plan suffices.
Expose the short-literal view or typed helper only on authorized active
entries. Keep the original fallback on ineligible general, retained and
rebound paths. Test a pending child's call cancellation on an ASCII hit
and a bounded miss that collects before the continuation. Check a pending
Guard or move under a sticky failure and verify zero replay.

Keep [panic capture and heap pointer renewal](../crates/kagari-runtime/src/vm/jit.rs#L942)
after Rust reborrows, including misses. No isolated timing established a
per-call cost for `catch_unwind`. A helper cannot unwind through generated
frames. Preserve [reservation rules](spec/jit.md#non-collecting-reservation),
Host authority and root publication. Review future barriers and allocation
accounting against the [collector design](gc-implementation-design.md).
Changing the allocation path alone cannot prove collector compatibility.

## JB3. Reconsider individual tables only with new evidence

Keep persistent publication storage. Sampling attributed 23.9% of JSON and
11.4% of Havlak to persistent vector lookup symbols. Optimized generic code
can share symbols across callers. Flattening Native slots alone changed JSON
time by −6.0%. Flattening both Native slots and address rows changed JSON by
−13.9% and Havlak by −8.3%. JSON made zero closure reservations. Independent
build layout can change elapsed time even where the tested path is unused.

After JB1 and JB2, identify any remaining expensive lookup and its reader.
The Native prefix, reusable address rows and free list, already paged active
bindings, statics, interface applications and tier inputs have different
update costs. Compare alternatives only for a demonstrated bottleneck.
A directory of 977 `Arc<[T]>` entries at 16 bytes each on this x64 target
would use 15,632 bytes before allocation overhead, copied pages or retained
versions. This arithmetic supplies no large-project latency evidence.

Require reader timings, patch latency, peak and retained memory on 1M and
10M line inputs, sparse and batched updates, concurrent readers, rejection
and rollback. A repository-wide container replacement has no acceptance
target. Keep the simplest representation that meets the measured need.
