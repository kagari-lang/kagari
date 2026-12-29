# Native calls, precise shadow roots and Runtime transitions

## Status and links

Selected design for synchronous private calls. Implementation is deferred. [Execution](../../spec/execution.md#optimized-synchronous-calls)
and [JIT publication](../../spec/jit.md#runtime-abi-and-safepoints) still govern
every pending frame. This is the recovery design for the
[non-leaf gate](../native-execution.md#design-required-before-general-non-leaf-expansion).

[Optimization](compiler-optimization.md), [shared lowering](shared-codegen.md#shared-calls-and-safepoints),
[GC](gc-heap-and-collections.md) and [Host transitions](host-interop-and-async.md)
consume this contract. Physical stack maps, register roots, native stack
walking and LLVM statepoints are independent, deferred optimization options.

## Goal and non-goals

Use ordinary typed machine calls within a pinned execution view. Make roots
visible through **precise shadow slots** at collecting transfers. Recover
observable physical callers separately from logical fault sites. Preserve
pre-entry safety and once-only execution through recursion and reentry.

The [scheduler](../../../crates/kagari-codegen/src/compact/physical/call.rs)
can require banks and pending PCs even for noncollecting recursion because
the static stack peak is unbounded. [Cranelift cores](../../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
already use `Fast`. Remove this coupling without changing Compact, public
ingress, observed debugging, VM frame semantics or task suspension. No
machine storage survives await. No general deoptimizer or moving GC is required.

## Key decisions and invariants

Follow [HotSpot C2 on the same workloads](../../performance/native-workloads.md#hotspot-call-sites-and-roots)
for direct calls, selective inlining and cold allocation exits. Separate root lifetimes from machine unwind as in
[OCaml local roots](https://github.com/ocaml/ocaml/blob/5.3.0/runtime/caml/memory.h#L250-L396)
and [CoreCLR GCFrame](https://github.com/dotnet/runtime/blob/v9.0.0/src/coreclr/vm/frames.h#L2207-L2255).
For Kagari's synchronous stops use [contiguous slots](../../performance/native-workloads.md#private-call-root-storage)
with explicit ends. Linking a record on each call was costly in both models.

### 1. Decisions at each transfer

A segment spans one Runtime entry into generated code. Its physical Script
frames may each contain multiple inlined logical activations.

- Runtime supplies the adopted view, exact selection, environment, provider,
  authority, exclusions and eligibility. Retain dynamic receiver checks.
- Shared codegen derives **may collect**, **may inspect physical callers**,
  reentry, mutation, failure and cleanup separately. Compute a conservative
  fixed point over affected recursive groups including callbacks, allocation
  misses, fallback arms and cleanup. Unknown calls allow all effects. Reentry
  includes collection and inspection. A checked divide can fail without either.
- After specialization and inlining, recompute affected dependencies and
  derive live values from final SSA on each edge. Include exceptional uses,
  partial windows, active components, aliases and bases of derived addresses.
  Use path-specific initialization at joins. Missing type precision cannot
  prove a staged slot dead. Keep checked facts in codegen, outside Compact.
- A site in a leased definition identifies the physical body and call word,
  logical inline chain and operation word, input and output layouts, taken-edge
  origins, effects and required homes. Distinguish copies of one operation.
  Use direct site operands for exits. Preserve the selected generation
  and environment per inline scope. Retain the call or decline the route
  before entry if a required [site encoding](../../spec/jit.md#runtime-abi-and-safepoints) cannot fit.

| Selected path | Root action | Other action |
| --- | --- | --- |
| Noncollecting search, even recursive | None | Stack admission, polls, terminal status and exact fault |
| Collecting child | Expose caller continuation before entry | Protect arguments through handoff |
| Proven local allocation | No new publication on success | Publish at the cold miss, preserving prior effects |
| Inspectable descendant, even without roots | Expose only roots required by collection | Record the suspended physical caller |
| Runtime operation or VM bridge | Protect operation inputs, intermediates and live continuation as needed | Supply the exact site, loans and completion storage |

### 2. Private calls and physical stack admission

Use one typed signature per private target. Pass `vmctx`, the required root
and capture cursors in that order, any caller-owned group result address,
then verified inputs including receiver, environment and opaque references.
Use target registers and overflow slots. Cranelift uses `Fast`, LLVM its
internal convention. C ingress and callbacks retain the platform ABI.
Bind the cursor mask, convention and complete argument and result layouts
to the leased address and bound. Exact calls specialize on that contract.
Replaceable indirect slots always accept both cursors through a matching
adapter. Validate the whole contract before dispatch. A mask change
invalidates dependent direct callers even with identical Script types.

Return control status separately from a scalar or reference payload.
Unit needs status only. Groups use their checked layout in caller storage.
Success initializes a complete active result. Failure leaves the destination
unchanged. Keep managed results rooted across public ingress, validate the
verified Return word and group, and never let a private return overwrite the
outer completion. No payload bit denotes failure.

Keep receiver validation, selection and enabled call polls in order even
on bypass and inline paths. Poll before the first required effect. Poll only
taken back edges, distinguishing step overflow from cancellation. A GC miss
adds no cancellation point. A pre-entry miss can route evaluated inputs to
a fitting eligible target. A started activation completes or fails without replay.

**Machine stack.** Define a bound for each entry from the caller's pre-call
SP to the deepest access before the next checked edge. Include linkage,
alignment, probe reach, saves, spills, outgoing areas, adapters, exit stubs,
unchecked descendants and space for safe failure handling. Count caller-owned
areas once. A leaf can still have a large frame.

- Require the final unchecked machine call graph to be acyclic. Compute its
  peaks bottom-up using the largest reachable unchecked path. A recursive
  back edge can be checked even when the whole cycle has zero GC roots.
- Finalize checked targets' bounds after layout. Pair each selected entry
  address with its bound in the immutable image or binding. This breaks the
  dependency between emitting a recursive call and knowing its final size.
  Every surviving edge requires a bounded target, an audited helper reserve
  or a dominating check of the same address and bound, without reselection.
  Preserve [LLVM Win64 rejection](../../../crates/kagari-codegen-llvm/src/win64.rs)
  of unproved cycles or indirect edges until final evidence covers them.
- At segment entry, probe actual thread headroom and reserve the embedding
  margin. Before an unreserved call, require the remaining usable bytes at
  the caller's SP to cover the selected bound, using checked arithmetic.
  Account for stack adjustments between the check and call. Recompute on
  reentry. Unknown bounds or headroom prohibit that entry. Use an eligible
  fitting route before effects or propagate native exhaustion at the call.
- [Cranelift's prologue](https://github.com/bytecodealliance/wasmtime/blob/f2806c6e85233af950703a0b7df4a804458563ed/cranelift/codegen/src/machinst/abi.rs#L2416-L2509)
  runs before an IR entry-block SP comparison. A 256 KiB callee can exhaust
  64 KiB of headroom before that comparison. Inline probes do not provide
  recoverable admission. Retain required platform probes.

**Scratch.** Independently charge actual committed [execution storage](../../spec/security.md#execution-control)
including bridge windows, retained leases and Guard records shared by reentry.
Preserve storage exhaustion, native exhaustion and allocation failure reasons.
Removing machine credit cannot remove private eligibility, exclusion or
sticky-failure checks currently encoded alongside it.

### 3. Runtime transitions and root ownership

**Storage.** Use a contiguous shadow root bank in [Scratch](../../../crates/kagari-runtime/src/vm/scratch.rs),
disjoint from VM windows. A separate dense trace area holds physical caller
sites only on inspectable paths. Charge both committed capacities including
slack under the shared execution limit. No per-call heap node, link or VM
frame. Each segment records the previous suspended segment, VM boundary,
pinned view and entry marks in both areas. Reentry starts at the suspended
ends. Pass indices, never persistent pointers into growable storage.

```text
roots   [suspended segments | ancestors | this continuation | unused]
                            ^start      ^base               ^child_base
capture [suspended segments | inspectable callers           | unused]
```

Each site defines active widths and ordering. Check addition, representation
and capacity independently for each required range. Before any write beyond
capacity, a bounded noncollecting, nonreentrant reserve helper receives the
initialized ends, preserves those prefixes on growth and refreshes bases.
Reserve failure propagates without partial publication. It cannot run Script,
poll or inspect callers. Only grow areas with known ends. Charge helper
headroom. Never read spare bytes. Scratch owns the authoritative headers.
After any possible growth, including nested or partial failure, reload bases
and capacities before accessing either area. Restore only logical ends.

Capture entries carry the leased site and otherwise unrecoverable selection,
tail elision and route. Roots are dense, writable [GcSlot](../../../crates/kagari-runtime/src/heap.rs)
carriers with the Runtime representation and provenance. Exclude scalar,
derived, uninitialized and inactive words. Coalesce equal SSA references
only if all continuing uses read the same updated home. Split paths or
initialize absent slots to canonical null. A verified zero width consumes
no space. Missing required evidence rejects the route.

**Protocol.** Only synchronous stops on the owning thread observe these areas.

1. Evaluate once in order. Retain receivers, last-use arguments and partial
   windows through fallible selection and admission. If a slow branch can
   collect during admission, publish inputs plus continuation. Reload the
   arguments after that stop. In a no-stop interval transfer the arguments
   and switch to the continuation-only site, including cleanup uses. The
   callee protects consumed inputs before its first collecting action.
   Place continuing values first. Null dead interior inputs after last use.
   Trim only dead suffixes. Reinitialize any range reused by descendants.
2. Pass the initialized end of each required area to the child. Callers
   write only live roots on collecting paths and one physical site on
   inspectable paths. Inline values share that physical owner's window.
   A zero-width continuation forwards the incoming cursor unchanged.
   Omit a cursor only if no descendant or intervening helper can need it.
   Reuse unchanged homes while their values and ownership are valid.
3. Publish the relevant ends at the actual Runtime exit, after initialization.
   Pass context, site and a bounded operation view. Use
   typed scalar words and indices into live reference homes for receivers,
   local runs and staged inputs. Borrow only declared fields. Runtime roots
   new intermediates before the next allocation. Keep outputs private until
   complete. No borrowed bank or payload pointer crosses growth or reentry.
4. On return, protect the complete result before releasing its source. Use
   a scoped root if another stop can intervene. Reload all continuing
   references from updated homes on every resumable path, reconstruct
   derived addresses and restore prior ends before reuse. Commit once.
   On failure preserve the destination, clean up with roots protected
   and retire each suffix once.

In `retain(make(17), make(3), spare, divisor)`, the first result survives
the second constructor's slow path. Once [retain](../../../crates/kagari/tests/fixtures/embedding/jit/reference-mixed.kgr)
takes it, collection inside `consume` sees it in the suspended caller.
For `parent[i] = build(next_length())`, an inlined allocation miss keeps
the parent and the advanced seed. Resume with the refreshed parent and
the evaluated length. Never run the generator twice.

### 4. Runtime consumers and backend obligations

| Consumer | Replacement for implicit pending frames |
| --- | --- |
| [Heap entry](../../../crates/kagari-runtime/src/vm/roots.rs) | Include every active segment with VM and scoped roots, including VM-initiated polls and paths borrowing scalar slices. Preserve the heap's slot semantics. |
| [Effects](../../../crates/kagari-runtime/src/vm/jit/effect.rs) | Resolve the leased logical operation from the site. Share checked implementations with the VM. A true interpreter transfer uses a disjoint charged Scratch suffix and explicit return destination. No fabricated ancestor banks. |
| [Entry and return](../../../crates/kagari-runtime/src/vm/jit/direct.rs) | Keep ingress as the VM boundary. Transfer inputs without a stop. Clear only relinquished mirrors with no other owner, never mask a fixed bank range. Write active references to the exact verified Return slots before releasing protection. |
| [Explicit capture](../../../crates/kagari-runtime/src/vm/backtrace.rs) | Merge capture ranges and real VM frames at saved boundaries. Count the native ingress once. Report one entry per physical Script frame, innermost first, with its selected version, outermost physical call word and dynamic tail flag. Preserve the [128-frame limit and omission count](../../spec/error-reporting.md#bounds-versions-and-source-positions), route metrics and symbol ownership. |

Prepare VM dead slots once per poll. Give the [collector](../../../crates/kagari-runtime/src/heap/collection.rs)
a replayable, allocation-free segmented view. Each requested pass enumerates
every owned slot once, even for Minor followed by Start, Remark or a pressure
retry in one poll. No one-shot iterator or copied snapshot of root values.

Suspend the segment before callbacks. Reentry adds a segment above intervening
VM frames. Nested collection includes outer roots. Propagating inspection
transitively keeps all physical callers visible.
A fault needs the innermost logical origin even when no capture is possible.
Restore segment and VM boundaries in reverse order before releasing leases.

**Backend proof.** `kagari-exec` owns the private layout and site contract.
Cranelift and LLVM lower the same obligations through the existing physical
handoff. Expose the growable banks through the invocation
to every relevant call. Permit reads and writes through that alias. Forbid
attributes, tail calls or optimizations that hide publication, reuse a live
area, skip reloads or end its lifetime early. Validate transformed paths,
site ownership, cursor restoration, typed initialization, bounds and stack
evidence before publishing JIT or [AOT](../../spec/aot.md) code. Freeze identity-sensitive
boundaries after shared inlining (e.g. LLVM `noinline` and `notail`) or
recompute physical sites, effects, dependencies and stack proofs after any
merge. Unsupported routes remain ineligible. Require no compiler in an AOT host.

Prove prefix initialization and ownership on every generated edge before
admission. Before collection validate segment order, disjoint ranges,
checked ends within initialized storage and leased exit layouts. Stop on
failure before mutating the heap. Trust only admitted code. Range checks
cannot establish liveness. Restore saved marks even on terminal failure.

### 5. Scope exit, failure and reload

- Associate Guard cleanup with a dynamic logical activation. A physical FP
  alone conflates inlined callers and children. Use the segment, live frame
  and inline scope identity or an equivalent scoped ownership proof. Restore
  outstanding Guards on normal return, inline exit, tail replacement, trap,
  cancellation and terminated reentry before reuse. A child cannot release a
  caller's Guard. Reserve and root cleanup before acquiring a Guard.
  Restore independent owners in order without polling or running Script.
- Carry the innermost checked operation and capture required caller origins
  while their frames are live. Record the original site before returning
  status or retiring an exit. Preserve caller words, taken-edge origins,
  truncation and completed writes without constructing an implicit trace.
- Contain Rust unwinding at callbacks. Restore loans, roots, segments and
  leases on every exit, restoring only the nested suffix before resuming
  the caller. Host may handle an ordinary nested trap. At the prescribed
  exit check, sticky termination and applicable cancellation take priority
  over provider results. Resume panic only after generated frames return.
- Publish code, sites, bounds and [dependencies](../../spec/jit.md#optimization-dependencies-across-patches)
  together. Pin them through the last reader. The adopted view spans reentry.
  Proven direct calls need no per-call version check within that view.
  An old closure retains its definition and environment while its
  ordinary calls select the adopted implementations. Invalidate all affected
  consumers of no-collection and no-inspection proofs, including transitive,
  recursive and inlined callers. A new capture in C invalidates rootless A
  in A → B → C. Recheck stack peaks, provider and selection assumptions.

## Remaining steps and acceptance

1. **Contract cutover.** Amend the execution, JIT and
   applicable AOT rules together with the consumers above. Replace full
   pending publication on migrated private edges with the transfer protocol.
   Preserve public entry, VM bridges and dynamic checks.
   Remove obsolete pending PCs, clears, finish loops and packed credit when
   their last consumer moves. No dual publication or transitional public ABI.
2. **Correctness.** Use one lowering for trapping noncollecting recursion
   and a collecting tree with an inline miss. Check real native routing,
   live sets against an independent VM oracle, simulated writeback, values,
   seed, fault word and zero unnecessary publications. Vary argument width,
   actual stack headroom and Scratch independently. Test pre-prologue refusal,
   missing sites, cold wide roots in deep recursion, multi-pass collection,
   wrong layouts, rootless capture and writeback after bank relocation.
3. **Boundary tests.** Extend [pending coverage](../../../crates/kagari/tests/compact_jit/pending.rs)
   for partial windows, dead roots, aliases, double allocation, group
   returns and `early_child`. Exercise JIT → Host → VM → JIT, explicit
   capture across versions, panic, cancellation, retained closures and
   reload changing cursor masks or capture. Mix targets with identical Script
   types. Grow roots at nonzero reentry marks, fail capture growth and
   verify outer cleanup with renewed bases, preserved writes and a fresh
   successful invocation. Validate each supported target
   independently. Require the [moving-root gate](jit-and-nursery.md#moving-root-gate) for motion.
4. **Measure.** Hold graph, checks, collector and inlining fixed to isolate
   publication, then vary inlining alone with a code growth budget. Count
   actual transfers, root traffic, frame sizes and scanning work. Include
   compile/load, first call, warm execution, metadata, peak memory, pause
   tails and the [scorecard](../native-execution.md#scorecard) with embedding
   controls. Reject regressions hidden by simpler kernels.
5. **Optional maps.** Reopen only for measured residual shadow cost. Require
   complete target-specific, leased location and relocation proofs, exact
   empty versus missing stops, writable saved registers if used, nested
   transitions, corruption rejection and an end-to-end gain including
   walking. No baseline feature depends on that experiment.
