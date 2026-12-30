# GC red-team findings

Source audit of `d104d5099..932662f43` at `44d723d6a` / `5b5226e2a`.
The IDs below identify review findings, not reproduced failures or release
verdicts. **H1–H6 and M1–M2, M4–M9 remain open for adjudication.** M3 has
a subsequent code change and regression witness. Neither that change nor
[W6 measurements](../plans/native-workloads.md#w6-generational-and-incremental-gc)
clear any other finding. Use the [collector invariants and independent checks](../architecture/gc.md#independent-checks)
as controls, including rollback and finalizer failure.

## High priority

[Integrated controls at 5400d80c9](../performance/architecture/memory.md#what-the-stress-and-lifetime-probes-actually-exercised)
passed six H1 Rust sequences under both borrow models. Generated-code coverage remains open.
The [H2 witness](../../benchmarks/architecture.md#integrated-witnesses) measured only four
and thirteen stress opportunities per 1,024 optimized calls versus 1,024 on the VM.

### H1. Write provenance after JIT reservation

In [reserve](../../crates/kagari-runtime/src/vm/jit.rs), `leaf` renews the
writable heap projection, then `project_callables` reborrows the heap before
generated code changes `active.free` and `live_bytes`. The audit flags a
potential aliasing violation, not an observed crash. Compare the order in
`refresh_jit_banks`. Exercise reservation, closure-table projection and the
next inline `take_bit` together. Check the raw-write sequence under both
Stacked and Tree Borrows with a Rust witness, separately from actual JIT
execution. Establish that the final writable projection follows any
conflicting borrow, including failure and helper-return paths.

### H2. Stress bypass on a warm page

[reservation_ceiling](../../crates/kagari-runtime/src/heap.rs) excludes
quarantine and missing write records but not an active stress schedule.
After attaching a page, inline [take_bit](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
and `reserve_existing` can avoid a rooted poll. Compare `Every(1)` and seeded
runs against actual publication and collection counts on both routes. A
stress-enabled build alone proves neither path was exercised. Check whether
forcing the ceiling to zero during stress restores the intended coverage
without changing ordinary builds.

### H3. Literal growth uses an absolute threshold

[Literal growth](../../crates/kagari-runtime/src/heap/strings.rs) starts at zero
after a whole-heap sweep. `young_threshold()` includes the managed baseline:
150 MiB retained plus a 2 MiB interval gives 152 MiB, not 2 MiB. With no
new managed allocation, repeatedly adopt a unique literal, retain one old
leaf and release the rest. Measure attached tables, leaves and adoption
stops against an interval-only trigger. Distinguish delayed pruning from a
permanent leak; Minor intentionally preserves these leases.

### H4. Pacing debt can disable inline allocation

[collect_due](../../crates/kagari-runtime/src/heap/collection.rs) uses
`steps = 1 + debt / 768 KiB` with `256 KiB + (steps - 1) * 768 KiB` credit.
Sweep further caps credit at one quarter of bytes examined. If debt exceeds
credit, `next_threshold` can fall below `live_bytes`. Follow a large array
with 16-byte allocations. Compare inline hits, helper misses, consecutive
stops and debt in Mark, Sweep and the poll crossing both. The latter can
spend the step count twice and clamp the whole credit to the sweep result.
2,048 individual 16-byte blocks earn only 8 KiB. Check any separate debt or
minimum-progress proposal against sustained large replacements, not just
small-allocation throughput.

### H5. Hard-pressure recovery cliffs

[recover_space](../../crates/kagari-runtime/src/heap/collection.rs) restricts
the Minor shortcut to Idle without imminent Major pressure. A small deficit
late in Mark can discard nearly complete work. During Sweep, `DrainSweep`
reclaims the entire frozen prefix. Test requests that fit after one young
collection or a few swept pages, plus exact fit and one byte short. Compare
interleaved Minor and incremental retries with the current path. Preserve
fresh full recovery before rejecting a satisfiable request; neither partial
marking nor a conservative young trace proves exhaustion.

### H6. Work concentrated in one pause

A poll can combine Mark, Remark, Drain, Finish and Sweep. At 64 MiB of
committed debt the formula permits 86 steps: 4,227,072 slots or 176,128
owners, potentially individual deallocations. These are work counts, not
measured latencies. Include the unsliced young traversal, large card scans,
forced drain, Native traces and finalizers in whole-pause measurements.
[Retirement::prepare](../../crates/kagari-runtime/src/heap/weak.rs) can reserve
for entire untagged/shared callable and Future tables even with no deaths.
Compare peak scratch and time with exact dead counts. Keep every fallible
reservation before commit and verify rollback under injected failures.

## Medium priority and hardening

### M1. Bounded short strings

[page_string_class](../../crates/kagari-runtime/src/heap/strings.rs) requires an
exact class charge with a finite limit. The audit's 0–504 byte length sweep
found only seven four-byte bands eligible. Repeat across class boundaries
with and without quota; count individual blocks and H4 credit. Page rounding
would change exact-fit behavior and needs a separate admission decision.

### M2. Frozen page starvation

[Reclaim](../../crates/kagari-runtime/src/heap/collection/sweep.rs) spends the
owner budget on individual blocks first. [Classes](../../crates/kagari-runtime/src/heap/page.rs)
then visit low classes first. With at least 2,048 blocks or many 16-byte
pages, record how long larger classes wait for holes and how many fresh
pages attach. Compare a page share or interleaving without allowing reuse
of a frozen slot.

### M3. Watch snapshot admission

**Missing preflight addressed in `f41a77020`; not rerun here.** The original
failure was `LimitExceeded` while packing a value-home local with reclaimable
frozen bytes. [Running Watch](../../crates/kagari-runtime/src/vm/debug.rs)
polls for the complete snapshot with initialized Scratch references live,
then reloads and packs. [Parked preparation](../../crates/kagari-runtime/src/vm/parking.rs)
computes the batch; [watch_parked](../../crates/kagari-runtime/src/vm/driver.rs)
polls with registered continuation roots before materializing it.

Recheck `component_watches_admit_the_whole_value_and_keep_watch_only_edges`
in the [debugger tests](../../crates/kagari-runtime/src/vm/tests/async_execution/debugger.rs):
repeat running inspections past quota, reject a child-only allowance without
a partial charge, then fit the whole parked value after reclaiming pending
sweep garbage. Check watch-only edges after resume and collection. This
supersedes only the missing Watch poll in [middle-backend P0-9](codegen.md#checks-across-compiler-and-backend-boundaries).
Stack guards, parked storage duplication and entry decoding remain separate.

### M4. Barrier-free bulk copy

[copy_range](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/bulk.rs)
emits a plain move. The [binding producer](../../crates/kagari-runtime/src/native/binding/link.rs)
excludes `Ref` and `Product`. Trace all producers and exercise malformed
lowering input before deciding whether the precondition needs enforcing
elsewhere. No reference-copy failure was shown on the admitted route.

### M5. Card base and logical bounds

[Shared lowering](../../crates/kagari-codegen/src/compact/physical/access.rs)
uses `index.limit` to locate cards. Prove every exact and bound-length
producer equals immutable physical `aux`, not merely a smaller valid bound.
Exercise short views and final partial cards. If that proof fails, derive
the base from the physical length; an in-bounds element alone is insufficient.

### M6. Generated recorder boundary

[remember](../../crates/kagari-runtime/src/vm/jit.rs) lacks the unwind wrapper
of other helpers. [remember_generated](../../crates/kagari-runtime/src/heap/barrier.rs)
relies on a live old, not-yet-queued parent and prior card marking. Verify
these preconditions and the no-unwind ABI, including failed log growth.
Any containment must preserve the committed store and required full trace.

### M7. Independent oracle gaps

Check [verify.rs](../../crates/kagari-runtime/src/heap/verify.rs) against
independently injected faults: `DrainSweep` must leave no frozen owner or
Sweep phase; exact synchronous Full outside quarantine must leave no frozen
owner; `REMEMBERED` membership must agree for unreachable old objects too,
not only survivors. A passing reachability comparison cannot prove all three.

### M8. Backend and helper details

- [GcPtr](../../crates/kagari-runtime/src/heap/storage.rs): compare `card_tail`
  with forming a discarded `card_bytes` slice solely to test presence.
  Check `set_ref` on String for `InvalidIndex` versus `InvalidSlot`.
- [LLVM](../../crates/kagari-codegen-llvm/src/function/memory.rs): inspect
  emitted branch weights; `when` ignores the cold hint on the recorder path.

### M9. Avoidable work and maintenance

Check whether quota rejection can precede page attachment and string fill;
whether quarantined Future, origin and object paths reserve side tables
before rejection; and whether sweep threshold updates are overwritten by
`collect_due` on every route, including unwind. Compare unbounded large
object estimates with the array path before changing pacing. Recheck effective
LOC at `heap/tests.rs`, `heap/storage.rs` and `vm/jit.rs` when modifying
those owners; historic counts do not establish current compliance.
