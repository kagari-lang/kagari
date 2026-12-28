# Middle and backend review controls

These checks qualify the [review queue](../review.md). They distinguish
work that may be redundant from a proof required by a later consumer.
They do not authorize a new IR, crate split, unsafe fast path or quota.

## MIR and the executable contract

| Finding | Test at the owner | Decision boundary |
| --- | --- | --- |
| P0-1 / C13 / B1 · Wire and projection | Inventory callers of each `exec_types/wire` record, including nested Serde use, fingerprints, independent reads and editable products. Compare bytes and rejection layer on a malformed nested record. | No direct `.decode()` call is not proof a codec is unused. Keep public contract encoding and executable verification independent of source and the selected backend. |
| P0-2 · Update evidence | Compare ordinary full compilation, editable listings and a static initializer. Count canonical instructions retained by [MIR](../../crates/kagari-mir/src/program/updates.rs) and facts consumed by [admission](../../crates/kagari-exec/src/updates/admission.rs). | A removed call may still constrain replacement. Preserve classifications, demands, initializer behavior, trapping calls, placement and authored access. Selective retention is not dead evidence. |
| P0-5 · Reuse | Compare no change, changed argument position with equal types, changed provider and forced lowering. Check actual lowering counts and final bytes, not just cache hits. | [Incremental ownership](../scale-audit/f-incremental.md) distinguishes rebound facts from regenerating a body. No second scalar recipe lowerer is required. |
| P0-6 / C12 / B1 · Slots | Measure [semantic slots and carriers](../../crates/kagari-mir/src/function.rs) on dense and sparse frames. Test equal physical widths with different semantic types and a captured cell with a different carrier. | Consolidate only with consumers migrated. Keep [point and trace users](a03.md), independent final verification and [physical bank limits](a11.md). |
| C14 · Diagnostics | Exercise named and expanded signatures, private records and wide tuples [independently](a11.md). | Preserve the resource, failing stage and location; malformed ABI is not an acceptable generic substitute for exhausted work. |

For a full build versus a patch, compare the same final program, then
remove a required external operand or change the supplier. Share only
unchanged layout, source mapping and relocation facts. An old slot number
cannot authorize a different provider. Preserve rollback, cancelled drafts
and independent decoded input. Measure linking and retained bytes as well
as emitted size before merging implementations.

## Generated code and recovery

**C6 / B2.** Compare a numeric operation, text comparison and bulk move
across the shared [physical lowering](../../crates/kagari-codegen/src/compact/physical.rs),
Cranelift and LLVM. Record unsupported operations and actual execution.
Move common semantics only where rounding, fault PCs, aliasing, barrier and
callback contracts agree. A backend-specific ABI is not a second semantic
owner. Keep separate compilation, loading and execution evidence.
For [private leaves](../../crates/kagari-exec/src/jit.rs), `JitLeafFn` is
an erased address, not a Rust-callable zero-argument C signature. Check
[generated signatures](../../crates/kagari-codegen-cranelift/src/jit/compact/abi.rs)
including calling convention, receiver order, result area and failure
status against the selected entry. Check stack headroom independently.

**C7 / P0-6, P0-8.** Three different consumers invalidate blanket deletion:

- [Flow analysis](../../crates/kagari-codegen/src/compact/graph/flow.rs)
  reads `live_roots` in `recoverable`. Exercise a live caller reference on
  a cold residual edge, not only a root-free leaf. Measure solving on demand
  against all recovery queries and changed graphs.
- [Origin verification](../../crates/kagari-codegen/src/compact/graph/check/origins.rs)
  checks transformed operations, typed inputs, source sites and recovery.
  Perturb an index, layout, call argument or failure PC while preserving
  shape. A release build must not accept a bad transformation merely
  because the original body verified. Count graph copies separately.
- [Runtime validation](../../crates/kagari-runtime/src/compact/jit.rs)
  consumes installed metadata. Distinguish optional address queries from
  required fault, return, entry and binding evidence. Compare a missing
  origin or a stale entry with a valid sparse image. [A10](a10.md) covers
  local guard reuse and the final poll handoff.

**P0-3 / C8.** [Native entry](../../crates/kagari-runtime/src/vm/jit/boundary.rs)
can preserve matching component homes. Vary a mismatched input, helper
that grows scratch, collecting call and reentry. Count actual packs,
allocations, callback signature imports, context writes and bank refreshes.
An unchanged function signature does not keep bank addresses valid.
Retain panic containment inside the machine boundary, sticky stops, pointer
refresh after movement and atomic cancellation observation. Check the
[`leaf`](../../crates/kagari-runtime/src/vm/jit.rs) path: it catches a panic
and records a stop. Verify whether generated control can invoke another
helper before observing it; the missing local precheck alone proves no bug.

**P0-4 / C9.** Trace [pending frames](../../crates/kagari-runtime/src/vm/jit/direct.rs)
through nested calls, overlapping source and destination ranges, exact
spare capacity and forced growth. Prove alignment, initialized extent,
copy direction and sole ownership for each interval. Force collection at
first exposure, a trap and cancellation before and after materialization.
Check roots, caller PC and depth, single cleanup and no replay. An unsafe
representation alone establishes neither corruption nor safe deletion.

**P0-7.** Trace wire-local IDs, installed slots and recyclable machine
addresses separately. Stage two writers against one predecessor. Race a
stale completion, cancellation and address reuse with [commit](../../crates/kagari-runtime/src/vm/publication.rs).
Audit the acquisition order of tier state and publication, including error
and drop paths. The predecessor and cancellation checks precede the switch;
old-owner release follows unlock. Lock nesting merits a check, not a claim
of deadlock.

**P0-9.** A logical depth check and a native stack estimate protect different
resources. Test absent stack estimates under Wasm/Miri separately from
machine entry. The Watch issue also called GC M3 has one boundary:
[running](../../crates/kagari-runtime/src/vm/debug.rs) and
[parked](../../crates/kagari-runtime/src/vm/driver.rs) inspection both poll
before packing. Regress with frozen sweep bytes, exact fit, a genuinely
undersized heap and a filtered Watch-only edge. Keep active-tag checks,
unavailable versus allocation failure, and reacquisition after the poll.
Check [entry result decoding](../../crates/kagari-runtime/src/api/runtime/entry.rs)
against actual Ok/Err layouts, wrong owners and rooted payloads. See
[A09](a09.md) for the separate saved-index and GC-root roles.

[AOT admission](../../crates/kagari-bytecode/src/native/bundle.rs) consumes
projected local roots. Separate projection cost from digest, DLL load and
symbol resolution as body count grows. Retain independent owner, entry,
ABI, eligibility and root checks. These do not sandbox untrusted machine
code: use only trusted native products.

## P1 · SSA budget diagnostics

[Initial SSA analysis](../../crates/kagari-codegen/src/compact/graph.rs)
reports `native SSA work budget exhausted` through [UnsupportedFunction](../../crates/kagari-codegen/src/diagnostic.rs).
The message identifies exhaustion, but the category conflates a resource
limit with an unsupported operation. `Graph::new` can omit the **whole
function** from an optional JIT batch, not just skip one transformation.
A required offline image must fail `require_all()` before emission.

Replay the [two-body control](../../crates/kagari-codegen/src/compact/graph/tests.rs)
with `analysis_steps = 12` in both orders. The small sibling survives; the
larger body loses its entry. Raise only the step budget, then constrain
only temporary bytes. Compare a genuinely unsupported operation and an
[optional edit refusal](a10.md). Report body, stage, exhausted resource and
actual fallback separately. Keep cancellation and invalid input fatal;
backend budget exhaustion is not a Compact validity rule.

## JIT perturbation controls

**N5.** Compare independent Compact scalar-call loops differing only by
an unused reference slot, then a cold use. Check the declared bank survives
before comparing staging, bank transfers and emitted calls. Source lowering
can discard an unused slot. Do not assume a body-wide staging switch.

Hold the loop, checksum and warmup fixed. Record the inlining budget and
whether `KAGARI_JIT_NO_INLINE` is set. Add an untaken complex branch,
move the callee across modules, reload an unrelated module, then replace
the target. Compare cold and warm VM, general, specialized and retained
execution; count actual target entries, helpers, private calls and fallback.
Measure compilation, duplicate text, retained generations and end-to-end
latency. A helper is suitable only if it can recover exact state. Otherwise
decline before entry. A guarded miss must execute the ordinary current call
once. Keep a taken fault and completed write as negative controls. Do not
trade a measured retained-loop benefit for smaller code without the same
workload and a release check. [NI09](ni01-ni06.md) has separate AOT gates.
