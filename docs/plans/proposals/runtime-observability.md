# Runtime and GC observability proposals

**Deferred, OB1–OB4.** These are proposed APIs and gates, not debugger
features or supported CLI flags. [Backend observation](../../../crates/kagari-runtime/src/api/runtime.rs)
already counts interpreter and machine entries on request. Tier statistics
cover compilation, `gc-stress` exercises the collector and
[`gc-stats`](../../../crates/kagari-runtime/src/heap/metrics.rs) and
[`jit-dump`](../../../crates/kagari-runtime/src/jit_metrics.rs) provide diagnostic
builds. Intrusive census runs cannot establish ordinary pause, memory or
throughput results. None provides the proposed production actor snapshot.

## OB1. Actor snapshot

Propose `Runtime::gc_stats() -> GcStats` for an allocation-free, constant-time
read. Like Go's memory statistics, report structured totals; unlike a
process-wide report, measure one actor. Distinguish occupied charge from
reserved storage as in V8 heap statistics. [Pages](../../architecture/runtime.md#values-and-roots)
belong to one actor and one size class. There is no shared page pool or
separate nursery vector. Neither number represents process RSS.

- Report the heap limit, next threshold, quarantine, attached pages,
  individual blocks and their bytes. Reserved bytes are page capacity plus
  individual storage. `live_bytes` includes frozen garbage until reclaimed.
  Count bytes at block ownership changes, not on every small allocation.
- Separate Minor, Major, explicit Full, emergency recovery and incremental
  stops. Include promotion, last survival, remembered parents, required-full
  escalations, unswept pages and blocks. Distinguish last and cumulative
  reclaimed bytes, before/after charges, mark, sweep, total and maximum
  pause times. A step is not a completed cycle.
- Track active external and static roots, awaitables, Native finalizers,
  shared and untagged callables, overflow origins, retained literal leaves
  and tracked tables. A tracked weak table is not a live code owner.
  To reflect last drop before an actor drain, the proposal subtracts an
  atomic pending count from slab leases. Prove coherent updates across
  off-thread last drop, drain and reuse without locking on a stats read.

Keep cold fields outside JIT-projected offsets. No new counters on inline
`take_bit` or fast page allocations. Test charge ≤ reservation, last drop
without collection, quarantine and a target-safe monotonic clock (zero
when unavailable on Wasm). Check layout bounds and no throughput regression
on Richards, Storage and Havlak. Any SDK exports need the ordinary structural
review. Do not publish placeholder counters before they have an owner.

## OB2. Collection events and CLI

Propose `Runtime::set_gc_observer` with a `Send + 'static` callback. Like
OpenJDK GC logs, identify event sequence, phase and trigger, before/after
charges, reserved bytes, roots scanned, timing and quarantine. Distinguish
threshold, growth, explicit, missing-record, literal and hard-pressure stops.
Record at most a start and end timestamp per incremental step; reuse timing
in diagnostic builds rather than adding independent clocks. Define attribution
for a poll containing multiple stops before exposing totals.

Notify only after the stopped transaction has finished, the heap is coherent
and stats are updated. Never call out during tracing, irreversible cleanup
or heap destruction. Contain an unwinding observer panic and detach that
observer without masking a finalizer failure. Test both failures together.

Cover source, artifact, AOT and project `kg run` paths. Proposed `--gc-trace`
(default compact, optional value with `=`, also `KAGARI_GC_TRACE=1`) writes
one line per event to stderr. Verify `--gc-trace foo.kgr` preserves the file
argument. `--gc-summary` owns its histogram outside the actor and reports
on exit even after a trap, heap limit or allocation failure. Preserve stdout.

## OB3. On-demand heap profile

Propose `Runtime::heap_profile(&mut self)` for an exclusive inventory,
not a new reachability decision. Report count and bytes by size class,
capacity, object kind and top closures. Do not enlarge headers to imitate
nominal type histograms.

1. Commit active allocation words before enumerating occupied slots. A
   [string fill](../../../crates/kagari-runtime/src/heap/strings.rs) does not
   consume its free bit until successful admission. Do not inspect an
   unfinished header. Check failed fills at the final free bit.
2. Within frozen storage inspect only marked survivors. Account for dead
   bytes using allocation metadata, never a retired payload or a detached
   closure index. Require `total_live_bytes + unswept_garbage_bytes` to
   match the snapshot charge, including interleaved Minor and direct JIT
   allocations. Outside frozen storage occupancy is not proof of reachability.
3. Use actual [header and side-table evidence](../../../crates/kagari-runtime/src/heap/storage.rs).
   Group struct and tuple shapes by `u32` counts, including wide tails over
   65,535 fields. A struct epoch is not a nominal type ID. Use Native storage
   tags, public array categories, string, interface, Host proxy, Future and
   Task/scope classifications only when justified. Resolve shared and untagged
   closures across reload. Use ordinary field shapes for ambiguous records;
   `u16::MAX` alone cannot distinguish a callable from an enum variant.

## OB4. Actor transitions

Propose `Runtime::actor_diagnostics()` for adopted image identity, reload
adoptions, machine-to-Runtime helper transfers and closure transfers. A
helper transition is not necessarily a fallback. Keep `jit_entries`,
`aot_entries` and opt-in `BackendCounts` authoritative. Compose these with
the snapshot in `--runtime-summary`. Check actual adoption and forced
closure transfers without adding dispatch instructions or disabling
interpreter batching. None of these proposals supplies interactive pause,
stepping control or an execution budget.
