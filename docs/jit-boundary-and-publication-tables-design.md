# JIT execution and publication tables

Evidence for the [execution cost model](native-execution-architecture-design.md#jit-execution-cost-model).
The [workload plan](native-runtime-workloads-plan.md#jit-performance-priorities)
owns priorities and [measurements](native-runtime-workloads-plan.md#jit-measurement-protocol).
JB1 uses the shared bitmap. JB3 has no scheduled migration.

## JB1. Reuse an existing shared closure binding

### Evidence

At review time every [linked closure constructor](../crates/kagari-runtime/src/code/compiled.rs#L646)
had a known target tag but no bitmap.
The [reservation helper](../crates/kagari-runtime/src/heap/storage.rs#L289)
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

### Decision and acceptance

Use the [existing bitmap](../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
after the same actor selection check as a pending closure call. The
[defining unit](../crates/kagari-runtime/src/code/closure_tags.rs) owns
the tag until retirement. Read it from the linked header. No new field,
callback argument or lease is needed on this path. The
[post-GC comparison](native-runtime-workloads-plan.md#post-gc-comparisons)
also measured a lookup-only alternative.

[Lua 5.3.6](https://www.lua.org/source/5.3/lvm.c.html#getcached)
checks upvalue identities before reusing a cached closure. Kagari can
share its selected code independently of captures. Each instance keeps
its own identity and initialized tails. Like
[HotSpot 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/gc/shared/memAllocator.cpp#L231-L248),
use the local allocator until refill. Here the actor owns a bitmap and
an inclusive byte ceiling. Preserve the active entry and Host checks,
the original 24-bit address for registration, and the class owner's
last bit. An absent, swept or conflicting binding takes the existing
callback path. A failed charge goes to the original effect.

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

Before JB2 the linker projected most managed operations as
`NativeLeaf { slot, dst }`. Every hit staged both windows as applicable
and passed the slot and private depth. Runtime selected the same operation
again. The counts below reproduced on W6 after JI1.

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

### Installed operations

[Projection](../crates/kagari-runtime/src/code/compiled.rs#L475) selects a
linked operation only for an exact provider and result adapter.
[Lowering](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs#L376)
keeps the original PC and arguments for recovery. Keep the same effect,
call poll, live installation and active-entry checks. No portable opcode,
persistent plan pointer or address in an offline artifact is needed.

- **Slice.** [V8 12.4](https://github.com/v8/v8/blob/12.4.254.21/src/codegen/code-stub-assembler.cc#L7451-L7463)
  uses its single-character cache for eligible characters. Kagari already
  shares only empty and ASCII strings. Lend the immutable table to an
  active, unlimited execution under [Runtime's sharing rule](../crates/kagari-runtime/src/vm/native.rs#L538).
  Prove ordered, in-range byte offsets before subtraction. At the end
  only the empty range is possible. Inside the string, an empty range
  needs a UTF-8 boundary and a one-byte range needs ASCII.
- **Ordering.** Follow the first unequal element then length rule in
  [OpenJDK 21](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/java.base/share/classes/java/lang/StringLatin1.java#L96-L105)
  on UTF-8 bytes. Encode all three immediate roots with the actual
  linked tags and optional wrapper. Keep adapted or unencodable results
  on the ordinary call. Reuse [memcmp](../crates/kagari-exec/src/jit/context.rs#L69)
  only for a nonempty common extent within one poll batch. A longer
  extent replays before the first read, so even an early mismatch runs
  through Runtime. This avoids comparing the first batch twice and
  leaves every inter-batch poll in [one loop](../crates/kagari-runtime/src/vm/text.rs#L65).
- **Buffer.** [Go 1.23 makeslice](https://github.com/golang/go/blob/go1.23.0/src/runtime/slice.go#L95-L117)
  passes a known element type and dynamic size to the allocator. Pass
  the physical kind and full u64 count directly. A product still needs
  its installed layout. The same [array allocator](../crates/kagari-runtime/src/heap/arrays.rs#L93)
  owns width, pressure, vacancy and initialization. Never share an empty Buffer.
- **Guard and managed moves.** Only these operations retain the slot,
  argument windows and private depth. A successful edit returns a commit
  status without manufacturing a result from the receiver. Protect
  Guard scope and owner, range checks, overlap, mutation order and the
  collector's barriers. Never replay a committed operation.

[Measurements and controls](native-runtime-workloads-plan.md#post-gc-comparisons)
include the separate lookup and staging controls. The [AWFY oracle](../benchmarks/suites/awfy/macro/json.kgr#L274)
checks only shape and count. Keep the official input and oracle intact
and independently verify keys, values, exact number text and error locations.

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

Keep [panic capture and heap pointer renewal](../crates/kagari-runtime/src/vm/jit.rs#L924)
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
