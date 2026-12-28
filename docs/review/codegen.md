# Code generation and recovery

Use the [native execution model](../architecture/native.md) to separate
preparation, publication and entry. These checks inform the [open review](../review.md);
they do not authorize changes to the IR, crate boundaries, safety checks or limits.

## Native preparation and publication

**Batch selection.** Hold the selected batch fixed while growing unrelated
wires. [Tier selection](../../crates/kagari-runtime/src/compact/jit/tier/selection.rs)
uses local inputs. Measure cold image preparation, a rejected root, high
fan-out dependencies and actual compilation separately. Recycle an address
before publication: local membership cannot validate a stale candidate.

**Rejected edits.** Compare a rejected [graph edit](../../crates/kagari-codegen/src/compact/graph.rs)
followed by a valid edit with the valid edit alone. A depth or growth
refusal can precede cloning. A rejection after cloning or reanalysis keeps
the previous body, origins, facts and fallback, **not** the original budget.
`Budget::spend` debits steps before bytes; even a failed byte debit can
leave fewer steps. Dropping a candidate does not refund either charge.

Count clone and analysis attempts, cumulative step and estimated temporary
byte debits, and peak simultaneously live bytes separately. `Graph::edit`
charges positive structural growth only on commit. [Expansion retries](../../crates/kagari-codegen/src/compact/graph/inline.rs)
can also spend work without publishing growth. A later edit may therefore
decline even at unchanged graph size. Distinguish [initial analysis failure](#p1--ssa-budget-diagnostics)
from rejecting an optional edit.

**Poll sites.** Trace final poll sites through [object emission](../../crates/kagari-codegen-cranelift/src/object.rs).
`has_polls` reaches lowering. Check local bounds, division and overflow
facts separately for general JIT and reloadable AOT. A proof for a fixed
callee cannot silently specialize a rebindable edge. Compare actual entries,
code size and compilation time against static output. Preserve independent
object admission, distinct placements and unsupported-operation fallback;
[NI09](#ni09--ordinary-calls-in-aot) owns the retained-call control.

**Stack selection before entry.** Do not remove `general` merely
because the current bindings match. A cold private callee can raise the
current implementation's stack bound. [Call reservation](../../crates/kagari-runtime/src/vm/call.rs)
checks the smaller eligible bound plus room for a nested drive and helpers.
[Actual entry](../../crates/kagari-runtime/src/vm/jit.rs) checks remaining
stack again. Hold the body, bindings and VM bank capacity fixed. With the
current entry otherwise eligible, test two headroom ranges including the
required margins:

1. Only `general` fits. Select it before effects, execute once and check
   the result and entry count against an ample-stack current run.
2. Neither fits. Require `NativeStackOverflow`, not an interpreted retry.
   For a nested call check the caller's call PC, no child entry or result,
   the earlier helper's committed result, released roots and actor reuse.

The [retained-call shim](../../crates/kagari-runtime/src/vm/tests/jit/calls.rs)
varies declared bounds, not actual machine stack consumption. Pair it with
[real recursion](../../crates/kagari/tests/compact_jit/scalar_calls.rs) and
[observable writes](../../crates/kagari/tests/compact_jit/fields.rs). After
entry, inject a later trap or callback failure: the prefix must occur once,
without restarting in `general` or the VM.

## Checks across compiler and backend boundaries

### MIR and the executable contract

| Finding | Test at the owner | Decision boundary |
| --- | --- | --- |
| P0-1 / C13 / B1 · Wire and projection | Inventory callers of each `exec_types/wire` record, including nested Serde use, fingerprints, independent reads and editable products. Compare bytes and rejection layer on a malformed nested record. | No direct `.decode()` call is not proof a codec is unused. Keep public contract encoding and executable verification independent of source and the selected backend. |
| P0-2 · Update evidence | Compare ordinary full compilation, editable listings and a static initializer. Count canonical instructions retained by [MIR](../../crates/kagari-mir/src/program/updates.rs) and facts consumed by [admission](../../crates/kagari-exec/src/updates/admission.rs). | A removed call may still constrain replacement. Preserve classifications, demands, initializer behavior, trapping calls, placement and authored access. Selective retention is not dead evidence. |
| P0-5 · Reuse | Compare no change, changed argument position with equal types, changed provider and forced lowering. Check actual lowering counts and final bytes, not just cache hits. | [Incremental ownership](../performance/scale/incremental-builds.md) distinguishes rebound facts from regenerating a body. No second scalar recipe lowerer is required. |
| P0-6 / C12 / B1 · Slots | Measure [semantic slots and carriers](../../crates/kagari-mir/src/function.rs) on dense and sparse frames. Test equal physical widths with different semantic types and a captured cell with a different carrier. | Consolidate only with consumers migrated. Keep [point and trace users](compiler.md#mir-analysis-lifetimes), independent final verification and [physical bank limits](compiler.md#resource-diagnostics-and-boundary-inputs). |
| C14 · Diagnostics | Exercise named and expanded signatures, private records and wide tuples [independently](compiler.md#resource-diagnostics-and-boundary-inputs). | Preserve the resource, failing stage and location; malformed ABI is not an acceptable generic substitute for exhausted work. |

For a full build versus a patch, compare the same final program, then
remove a required external operand or change the supplier. Share only
unchanged layout, source mapping and relocation facts. An old slot number
cannot authorize a different provider. Preserve rollback, cancelled drafts
and independent decoded input. Measure linking and retained bytes as well
as emitted size before merging implementations.

### Generated code and recovery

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
  origin or a stale entry with a valid sparse image. [Native preparation](#native-preparation-and-publication) covers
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
[task suspension](runtime.md#suspension) for the separate saved-index and GC-root roles.

[AOT admission](../../crates/kagari-bytecode/src/native/bundle.rs) consumes
projected local roots. Separate projection cost from digest, DLL load and
symbol resolution as body count grows. Retain independent owner, entry,
ABI, eligibility and root checks. These do not sandbox untrusted machine
code: use only trusted native products.

### P1 · SSA budget diagnostics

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
[optional edit refusal](#native-preparation-and-publication). Report body, stage, exhausted resource and
actual fallback separately. Keep cancellation and invalid input fatal;
backend budget exhaustion is not a Compact validity rule.

### JIT perturbation controls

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
workload and a release check. [NI09](#ni09--ordinary-calls-in-aot) has separate AOT gates.

## Intrinsic and offline call checks

[Guarded call replay](../performance/native-controls.md#guarded-call-review-replay)
owns the before/after measurements. These controls distinguish lost coverage,
work hidden behind a successful native entry and incorrect results.

### Reproduction and handoff

Use the [intrinsics driver](../../benchmarks/examples/intrinsics/measure.rs)
on Windows x64 MSVC with lld-link. The reference runs used an i9-12900K,
Rust 1.100.1, release, warm dependencies, default build parallelism and one
execution thread. Export once per size; use the same stripped bytes for VM,
JIT and reloadable Cranelift AOT. Exclude compilation, linking and loading.

```text
cargo build --locked --release -p kagari-bench --example intrinsics --features jit-dump
target/release/examples/intrinsics 16 dynamic
target/release/examples/intrinsics 4096 mixed
```

- Repeat `dynamic` at 256 and 4,096. Compare [the same clamp](../../benchmarks/examples/intrinsics/dynamic.kgr)
  with no diagnostic parameter, `msg: i32` from `seed`, and `msg: String`
  from `"23"`, used only in a cold interpolated panic. Use `seed` and
  `seed + 127` as bounds. Record three calls per actor, seeds 21–23. For
  seed 23 check sums 1,350, 24,183 and 396,976. At `a00516a88` the String
  variant took N+1 public entries and N helpers despite no VM fallback.
  Removing the filter alone still took 17 entries at N=16: spare frame
  capacity mattered. Count private entries too; `panic(msg)` can move work
  there. Require no linear transfer growth on the proven safe path.
- With bounds 23 and 150, nest `x > 0` inside `lo > hi`, then reverse them.
  The first-call difference disappeared on warm runs even before repair.
  Compare a dead predecessor with missing facts and a reachable dynamic
  miss. Only a proven poll-only path can omit spare admission. Check low
  capacity, caller denial PC, admitted child panic, earlier mutation,
  captures, cancellation and subsequent collection. Local does not mean
  total: skipped invalid operations must remain silent.
- Repeat `mixed` at 65 and 4,096. In separate disposable variants delete
  the overlap move or replace the eleven-byte mixed append with
  `"abcdefghijk"`. Uniform input and length-only checks once accepted both
  faults on all three engines. Require each mutation to fail independently:
  compare both ends of a nonuniform move and every byte of an untimed
  snapshot across growth. Check 262,144 moved bytes at 4,096 × 64.
  [Transfer counters](../../crates/kagari-runtime/src/compact/jit.rs) now
  record raw moves as bytes, not leaf bridges. At `a00516a88` a 4,096-step
  array copy counted 4,096 leaves, while a character scan showed one helper
  and zero leaves despite decoding. Neither count measures all callbacks.
  Compare reserved append's general Native calls separately from required
  movement. Zero general calls does not establish zero transfers.
- For timing rebuild without `jit-dump`; use `65536 dynamic` in three fresh
  processes, two warm calls then eleven measured calls per variant. Do not
  infer static LLVM, browser or other platform performance.

### NI09 · Ordinary calls in AOT

Alongside step 28, compare static and reloadable output for the same
ordinary Script defaults. The [migration sample](../performance/native-controls.md#same-machine-replay)
saw i32 64.57 → 161.59 and char 64.10 → 160.04 ns/iteration on reloadable
Cranelift AOT. This motivates an edge-level experiment, not an attribution
to every backend or a special `default()` lowering.

1. Prove the exact body cannot be replaced **in this installation** before
   fixed expansion. Substituting an algorithm additionally requires proof
   of its meaning. A private body, same-module call or known wrapper does
   not freeze its ordinary inner calls, including generic callbacks.
2. Compare `zero == seed` and `nul == seed + n`, actual entries and call
   polls across sizes. Change an unrelated module and then the callee.
   Retained closures, Futures and admitted frames keep selected computation
   but ordinary inner calls must see the new target after adoption.
3. Combine the [real DLL route](../../crates/kagari/src/aot/compact/tests/guarded_exports.rs)
   with the [retained closure control](../../crates/kagari-runtime/src/vm/tests/jit/aot.rs):
   put guarded sqrt and a replaceable business call in one retained body.
   Require the old compiled entry and the new business result. Reject a
   bad update without changing either. Check alternate installation,
   missing required entry and optional fallback before entry. Separate
   tests or injected machine callbacks do not prove this combined case.

### Independent preparation and storage measurements

In the next offline build study count [Core adapter resolution](../../crates/kagari-runtime/src/native/bundled.rs)
per eligible site versus distinct used imports. Separate producer work,
object emission, export dependency alignment, load and actual link authority.
Compare no eligible imports with many uses of one import. Share only a
material destination-independent result within one build. Never authorize
an export from its emitted presence alone.

For equal-length moves count repeated header reads through VM and heap.
Keep exact layout, zero-length endpoints, full-width offsets, overlap and
reference barriers. Only root-free moves qualify for raw copying. Preserve
exit polling and do not insert cancellation inside a destructive commit.
For UTF-8, use the [separate validation and snapshot controls](../review.md#json-attribution-controls).
