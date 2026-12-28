# Compiler and MIR: remaining acceptance

**CM06 remains open for compiler scaling, linking and memory.** Faster
interpreter runs did not close those gates. The [compiler architecture](architecture/compiler.md)
owns demand, SSA, pass and verification invariants. The [incremental model](incremental-compilation-model.md)
owns selection and ordered workers. These follow-ups do not start a new
optimization phase or authorize a change to Compact, reload or the native ABI.

## Integrated evaluation

CM06 compared the `a7ab9a22c` baseline with the modernization changes on
Windows 11 build 26300, i9-12900K, 64 GiB, Rust 1.100.0 MSVC, workspace
Release with default jobs, source/JIT/stdlib features, warm build cache and
single-threaded VM execution. The pinned development run took 16% less time;
the separate official 14-case comparison scored **0.7181×** (geometric mean
of PUC Lua 5.4.9 time / VM time, two rounds, two warmups and three samples,
setup excluded). There was no full-size old/new ABBA or isolated timing of
each pass. Do not pool this with the [ARM64 comparisons](performance/applications.md#paired-interpreter-effect).
OC10 reached 1.1098× in its live comparison, missing 1.15×. Only List met its
named challenge. Neither score measures compiler scalability.

### CM06 scale and linking

1. **Separate growth from input size.** Compile `scale(b: bool, x: i32) -> i32`
   starting with `var v = x`, followed by 128 then 512 copies of `v += 1;`
   or `if b { v += 1; } else { v += 2; }`, returning `v`. On the CM06 build
   the post-pass point bitsets grew 22,008 → 309,000 bytes and 323,640 →
   4,907,016 bytes respectively. Nearly quadratic retained storage is not
   a peak measurement. Current [point sets](../crates/kagari-mir/src/analysis.rs)
   inline short lists, then use sparse IDs or dense words based on payload
   size. A sparse win does not remove dense transfer scratch or establish
   dense-case scaling. Compare slot membership and enumeration, including
   coincident local and temporary ordinals, against an independent dense oracle.
2. **Isolate repeated work.** Independently vary chain depth, many callers
   of one leaf (32/256 wrappers), a doubling call tree (16 levels, compile
   without execution), `id<T>` with 12/48 struct types, arrays of 64/128
   objects, 3/6 nested wrappers and module count. Measure cold and warm
   preparation, demand closure, original and final analysis, slot placement,
   emission, verification and linking. Count visits, live points, blocks,
   temporaries, slots and final words. Nested timers overlap. Separate requested
   allocation, process peak, final linked memory and overlapping old/new products.
   Include serial and bounded parallel runs and release scratch after its last use.
3. **Recheck link latency on fixed bytes.** The CM06 `result_chain`/`option_chain`
   setup sample (CPU 4, ABBA, four observations per revision across both cases)
   moved from 10.92 to 12.15 ms for link while prepare stayed near 68 ms.
   This is too small a sample for a cold-start conclusion. Separate source to
   artifact, independent bytecode load, link and first call; do not move costs
   to first use. [BL06](bytecode-size-and-loading-plan.md) uses different inputs.
4. **Reproduce boundary failures at the current owner.** A generated constructor
   setting `f0: 0` through `f256: 256` stopped at preoptimization update evidence
   (`LimitExceeded`), as did a separate 1,000-object literal setup. A rooted
   layout testing field 256 versus zero, or a pre-seeded collection, bypasses
   the producer. Neither proves constructor acceptance. The current scheduler
   does not have the former aggregate update allowance. Check the first actual
   blocker, including local representation limits, on source, emitted and split
   source-free products. Do not infer current failure or remove local safeguards.

**OC10 scale control.** Compare `7e0acd701` → `c313ad10e` on M1 Max, 32 GiB,
macOS 26.6.2, Rust 1.100.0, Release, default build jobs, warm build cache,
SDK source/JIT, one warm Core session per process, two processes per version.
Compile the shapes in the same order through link. Include diagnostic overhead,
exclude generation, destruction, JIT and execution. Count successful allocation
requests, reallocations and peak live requested bytes separately. On branch512
slot allocation fell 7.908 → 0.769 ms and largest phase requested peak fell
26.255 → 21.351 MB. MIR still took 26.459 ms, of which passes accounted for
2.226 ms. Chain and fan-out at 256 both emitted 1,031 words but had different
checking costs. These samples are not a worst-case peak or a cold-build result.

Use the [benchmark guide](../benchmarks/README.md) for matched inputs, fresh
processes, machine, toolchain, profile, features, cache and worker controls.
Report distributions, unsuccessful inputs and unscored rounds. Compare the
same code on each VM and each compiler's output on the same VM where compatible.
Keep debug diagnostics and dynamic counts separate from Release timings.
Check exact output and the [semantic controls](architecture/compiler.md#ssa-edges-and-observable-effects)
through source, independent Compact, observation, GC, async, cancellation,
reload and actual native execution. Full workspace and backend/platform
matrices are CI scope. No new scale ceiling follows from any of these probes.

## Deferred call rewrites

These are three **separate portable transformations**, not descriptions of
JIT optimizations. None is enabled by this plan. For each, independently verify
the final source-free graph **and** establish applicable publication authority
**and** preserve runtime admission. A checked target does not freeze a body;
a stable body does not discharge a call. Keep the ordinary path if any proof
is unavailable. Do not trust names, annotations, compiler history or cached
machine code as authority.

| Candidate | What would justify it | Decisive negative control |
| --- | --- | --- |
| Sealed-foundation leaf inlining | Small synchronous nonrecursive Core/Alloc/Std helpers such as an Option combinator need a verified body and authenticated immutable publication for the full use lifetime. Preserve depth, resources, observer boundaries, stepping and locals, retaining an uninlined route as needed. | Neither `#[inline]`, size nor private visibility freezes a target. A retained v1 closure or parked Future calling a same-module private helper must see v2. Guarded user inlining or static linkage needs its own contract. |
| Local interface devirtualization | A verified `MakeInterface` feeding a known `CallInterface` may identify the precise receiver application, inherited view and method. Eliding lookup still owes method computation, receiver checks, resource admission and current implementation selection after reload. | Keeping the box is not method admission. Knowing the target does not authorize deleting the allocation. Test denied admission and replacement through the same table as well as successful dispatch. |
| Tier-0 primitive substitution | For `Array::len/get/set`, `String::len`, `Cell::get/set` or checked primitive methods, require an authenticated immutable provider and equivalent receiver, arguments, call state, cancellation, checked traps and effects. | A same-named method or mutable provider cannot qualify. Compare invalid indices, alias writes, overflow, cancellation and prior effects at the original call; no repeated operand evaluation or replay of committed writes. |

## OC09 Native projection and eligibility

The [projector](../crates/kagari-bytecode/src/native/jit/calls.rs) keeps the
wire call, physical window and PC. It can attach an exact implementation from
a verified receiver construction. Even an exact method is not permission to
bind it forever. The [working graph](../crates/kagari-codegen/src/compact/graph.rs)
chooses expansion under its binding policy, tracks absorbed targets including
nested assumptions and keeps the original input for a current-only fallback.
Offline object compilation uses rebindable calls. The [SDK adapter](../crates/kagari/src/engine/jit.rs)
receives Runtime's projection in body order, including holes. Neither source
MIR nor a wire number alone authorizes cross-generation execution.

Keep OC09 as a **control**, not the current optimizer's eligibility table:
consecutive scalar staging in one reachable block, no interior entry, at most
eight stages, representable sources and enough committed depth and bank room.
Only an unobserved eligible current caller could skip the stores. A miss,
including arithmetic failure before commit, used the original PC, snapshot
and helper. This is not a recovery strategy after effects. Managed transfers,
roots, exclusions, cancellation and native stack admission need independent
controls. A public getter does not transfer its private field access to the
caller. Compare actual native entry counts with observation on and off and
with a retained closure after addition changes to subtraction. The original
`saved(7, 2)` witness returned 9 then 5, not 9 twice. The warmed invocation
used two native entries, the retained one three, and cancellation-enabled
runs four on both versions. In the scalar generic control, one actual entry
without observation did not replace the 5,001-entry observed oracle. Keep
these historical route checks distinct from [reload timing](performance/applications.md#reload-and-reselection)
and from the current backend's eligibility rules.

## Controls against repeating rejected trials

- **Counted work is not elapsed time.** NBody's old/new bytecode took
  49.326/46.769 ms on the old VM and 52.694/50.066 ms on the new one in the
  CM06 crossover. The compiler helped on both; the VM lost on both. The
  call-window screen also regressed full Sieve despite only 9,001 direct
  calls in 294,204,009 events. Its hot loops had no calls. Keep identical-byte
  and unrelated-loop controls; the precise machine cause was not established.
- **Do not add a second execution stream.** A loop-local mirror could speed
  up isolated scalar calls but needed another lease, cursor and miss recovery;
  the OC screen slowed development AWFY by 2.29% and Queens by 7.30%.
  A fixed-target experiment cannot price current selection. A narrower frame
  slice retained 63 static bounds panic sites and increased slice failure
  sites from 3 to 25; it did not justify unchecked access. Splitting observed
  dispatch grew the executable by 13,312 bytes without a suite win.
- **Preserve entry and lifetime contracts.** Following outgoing copies into
  calls changed timing direction with order and required a separate observer
  route. Legal entries between moves, PC publication, capacity checks and
  initialization remain required. An extra destination class, speculative
  carrier, hand-coded platform handler or shared fast path needs evidence
  beyond one favorable hit. Measure actual hits, emitted size, compile time,
  retained bytes and normal and failing continuations before widening scope.
- **Attribute remaining crossings before changing them.** Separate packet
  construction, root publication, windows, helper dispatch and fault recovery
  on getters, Option producers and callbacks. A consumer cannot assume the
  arm returned by a replaceable function. A callback mutating a Cell or
  iterator exposes commits. Keep managed and scalar measurements separate;
  [native work](native-execution-architecture-design.md) owns changes there.
