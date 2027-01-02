# Native execution boundaries

This describes the running synchronous system. The [backend contract](../spec/codegen-backend.md),
[JIT](../spec/jit.md), [AOT](../spec/aot.md) and [Runtime calls](../architecture/runtime/calls.md)
own the detailed rules. The [Native plan](../plans/native-execution.md)
owns changes, including compiled suspension. A selected native body can
perform a Runtime operation or enter an interpreted callee.

## From verified code to execution

| Boundary | Authoritative fact | What may change |
| --- | --- | --- |
| Source or independent KBC → [verified handoff](../spec/codegen-backend.md#verified-handoff) | The verifier records typed operands, windows, edges, layouts and word PCs. [Projection](../../crates/kagari-bytecode/src/native/jit.rs) builds executable definitions and joins. | Slots are reusable storage, not value identities. No source analysis or mandatory native metadata at load. |
| Installation → [shared graph](../../crates/kagari-codegen/src/compact/graph.rs) | Runtime resolves imports, provider authority, selected code, layouts and adapters. Codegen specializes typed SSA for that selection. | A rewrite changes definitions and may invalidate proofs. A failed rewrite leaves a checked graph and an ordinary call. |
| Graph → [physical calls](../../crates/kagari-codegen/src/compact/physical/call.rs) | Plan surviving edges, exposure, ordered inputs, exact destination and recovery. | Inlining is optional. A missed expansion does not dictate interpreter execution. |
| Target → active invocation | Exec owns the private ABI and image descriptors. The backend owns code, machine frames and relocations. Runtime admits the entry and owns live bindings, banks, leases and cleanup. | A compiled address grants no authority. A stale worker cannot publish. A physical frame can be private until exposure. |

## Shared physical lowering

[Emit](../../crates/kagari-codegen/src/compact/physical.rs) decomposes typed scalar operations into
primitives with target values, guards, overflow policy and precise failures.
A float need not become bits until a storage boundary. [Memory](../../crates/kagari-codegen/src/compact/physical/memory.rs)
adds root access, window consumption, physical areas, conditional effects
and recovery. A deferred local and an already staged argument to the same
slot have different lifetimes. A transfer can invalidate all derived addresses.

* Cranelift implements [scalar](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/emit.rs)
  and [memory](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/payload.rs)
  primitives. Its [placement heuristic](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/roots/placement.rs)
  estimates synchronization traffic from actual exposure points. It chooses
  homes, not which values are live.
* LLVM implements [scalar](../../crates/kagari-codegen-llvm/src/function/emit.rs)
  and [memory](../../crates/kagari-codegen-llvm/src/function/memory.rs)
  primitives for its [admitted subset](../spec/aot.md#supported-deployment).
  A shared primitive does not imply equivalent coverage, private conventions
  or a portable process address. The [builder and pass proposals](../plans/proposals/shared-codegen.md)
    remain under review.

## Wasm scalar lowering

The [scalar producer](../spec/codegen-backend.md#core-webassembly-scalar-producer)
uses the unexpanded graph and shared guards. Target storage belongs to
`StorageLayouts`. Retargeting derives application carriers and placement
from the sealed declarations without repeating wire verification. Symbolic
`LeafHelper` values select native context fields or Wasm imports. Wasm
polls use unexpanded word PCs without native inline-origin packing.

[Structuring](../../crates/kagari-codegen-wasm/src/structure.rs) visits
the dominator tree iteratively. Straight jumps to a sole dominated child
fall through after the edge copies. Other forward targets get blocks at
their immediate dominator. A backedge to a dominating header gets a loop.
A backward edge to a non-dominator triggers component analysis among
sibling subtrees at each level. Only cyclic groups need state dispatch,
so a two-entry cycle inside a natural loop retains the outer loop and can
branch to distinct outer exits. The test baseline dispatches the whole body.

[Edge lowering](../../crates/kagari-codegen-wasm/src/control.rs) reads
all join inputs onto the operand stack before writing any destination.
For a swap, sequential writes would turn `(a, b)` into `(b, b)`. The
taken edge instead installs `(b, a)` and the untaken edge keeps both inputs.
A switch shares one edge block per distinct target. The isolated
[VM oracle](../../crates/kagari-codegen-wasm/tests/oracle/tests/differential.rs)
uses independently decoded stripped products and the same Wasmtime host as
the graph tests.

### Wasm execution

The [fixed-frame bridge](../../crates/kagari-runtime/src/vm/wasm.rs)
borrows an actor during one synchronous entry. The unexpanded projection
keeps original bank homes. Root copies and outgoing arguments are written
directly into the Reference Bank. Scalar locals mirror their original
homes for effects. When VM locals use component storage, entry exports
the arguments into Compact cells before shrinking the banks. A declined
entry restores the VM extents and imports those cells before dispatch.
The existing call and effect handlers publish suspended
or input masks before any collection. A poll retires the mask once and
clears dead slots. Successful transfers reacquire both banks before the
next use, even when reentry moved the vectors. A returned reference stays
in its verified Return slot through the ordinary checked handoff.

[Managed accesses](../../crates/kagari-codegen/src/compact/physical/access.rs)
use target byte offsets. After the eight-byte header, two references and
an i64 start at 8, 12 and 16 on memory32 or 8, 16 and 24 on native64.
The scalar tail always rounds up to eight-byte alignment. A reference
array's card byte follows its physical extent at
`base + 8 + pointer_bytes * extent + (index >> 6)`. A queued parent still
needs the card write. The noncollecting remember callback can request a
full collection after a committed write without replaying it. Memory32
keeps enums boxed and delegates variant checks to Runtime.

The [guest](../../crates/kagari-wasm-runtime/src/lib.rs) and the generated
child share memory in the [Wasmtime test](../../crates/kagari-codegen-wasm/tests/oracle/tests/mixed.rs).
The test provider holds an exclusive loan while reentering Script.

## Admission and publication

* **Host entry.** A bound public handle is not an executable pointer. Validate
  its owner and signature; enter on the adopted installation. Check arguments,
  observation, exclusions, stack and storage before committing the frame.
  Root managed results and apply the [export checks](../spec/host-interop.md#external-host-access-and-scope)
  for the actual public carrier.
* **Ordinary call.** Select the current stable slot even from an old body.
  **Closure call.** Use the instance's selected body, captures, provider and
  type environment. **Interface call.** Check the actual receiver, installed
  application and selected method. Keep exact helper bindings where specified.
  Poll before the call and protect evaluated arguments. Internal reference
  results enter a protected destination, not a new public handle.
* **Private call.** Check permission and machine headroom independently.
  Protect evaluated arguments, staged roots and previous grouped destinations.
  At a [synchronous stop](runtime/calls.md#stopping-a-jit-segment) expose
  the youngest operation in the VM ingress slot. Older machine callers
  contribute their live stack homes through the selected image's exact maps.
  Preserve independent Host roots and apply liveness with the owning lease.
* **Completion.** Private success can transfer directly. For published
  success validate the exit, commit once, renew bases and reload live
  results. Record the actual Return even on success. If terminal arbitration
  discards success for cancellation, report this Return, not entry. Return
  itself is [not a poll](../spec/execution.md#opt-in-execution-cancellation).
  Unwind only the admitted suffix on fault, stack exhaustion, sticky
  cancellation or panic. Never unwind Rust through generated frames.
  Never restart after effects. Synchronous reentry gets its own admission
  and contributes roots without borrowing stale bank pointers.

## Reloadable native images

The [AOT contract](../spec/aot.md#native-successors) separates update
permission from bytecode fallback and required entry coverage.
`SlotPlan` assigns ordinary slots independently of sparse machine entries.
A reloadable installation captures a `Directory` even with a required
entry. It owns the package boundary and records module contracts with
function operands resolved by identity. Sealed implementation evidence
includes word boundaries for private faults. No predecessor DLL is needed
to compare this evidence.

Full replacement verifies the new product independently, resolves its
ordinary wires to installed slots and feeds the same `link_change` path
as patches. Exact generated bodies keep local indices. Native root maps
and entries belong to the candidate wire order. Publication swaps a
complete revision after checking the pinned base. The actor's adopted
revision and each retained selection keep their code alive over Runtime
calls. `MachineCode` pins the batch and `JitImage` owns the library.
The final lease releases the library by ordinary RAII. Static suppliers,
queued work and rooted objects can extend that lifetime.

LLVM's general call graph exposes only sealed private cores. Its guarded
scalar graph can also use current cores. The same exported adapter checks
`JitVmCtx.capacity` before any effects. Runtime grants current permission
only for an adopted frame in the exact mounted batch with no exclusions
or pending reentry failure. Raw patches lose that permission. A private
fault translates its wire through the emitting batch's stable slot to
the adopted address. The general path calls mutable targets at the original
word PC. A self-tail restart still requires the adopted frame.

Keep [reentry controls](../../crates/kagari/tests/support/llvm_reentry.rs)
in both host and DLL tests. Check collection during reentry, bank growth,
alias effects, terminal failures and actor reuse. The [frame controls](../../scripts/check_llvm_frames.py)
exercise linked probe bytes around page boundaries.

## Selection and scheduling

[Publication](../spec/jit.md#code-lifetime-and-reload) installs a complete compatible
successor or leaves the previous installation intact. A retained dependency
keeps its code owner alive, not every address ever published. Preserve
[ordinary versus saved selection](../spec/module-activation.md#live-installations-and-call-selection)
through transitive substitutions, worker completion and retirement.
For example, a v1 closure called under v2 still sees its v1 capture but
its ordinary `price()` sees v2. A guard miss uses the original evaluated
arguments, not an earlier invocation's receiver.

After adoption an unobserved JIT drive can lend native capability to tasks
and structured branches for eligible fresh synchronous entries. An observed
drive withholds it throughout, including nested branches and reentry.
AOT scheduling remains interpreted. Formatting and cold Future creation
can use rooted effects from native code. Creating a Future selects its
lease and roots the captures; it does not execute a resume. `Await` and
resumes remain with the scheduler. No native stack survives a suspension.

## Installed operations

Eligibility comes from the actual linked operation and result adapter.
Keep the ordinary call, original word and evaluated arguments for a miss
before effects. Preserve call polls and cleanup even on an inline hit.
A retained expansion with credit but no active leaf permission cannot use
an actor helper. Reborrowed heap pointers need renewal even on misses.

* A closed [scalar leaf](../../crates/kagari-exec/src/abi/leaf.rs) has a
  process lifetime, exact carrier types and no access to actor state.
  It is not an arbitrary Rust callback or an offline import replacement.
* For an installed direct [String slice](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed/text.rs),
  check ordered `u64` bounds and both UTF-8 boundaries before allocation.
  Invalid ranges replay at the original call PC. Empty and single-byte
  results use immutable leaves even under finite quotas. For example,
  `"aé".slice(1, 3)` instead needs a 12-byte slot. Reacquire the source
  after any [stress stop](gc.md#generated-reservations-and-stress).
  The [copy leaf](../../crates/kagari-runtime/src/vm/jit/text.rs) fills a
  free slot and checks cancellation before committing its header, bit
  and charge. Cold pages, pressure and longer results use a rooted effect
  with the ordinary Native placement and a single admission decision.
* Compare bytes then length using the linked ordering tags and wrapper.
  Use a native compare only for a nonempty common extent within one poll
  batch. Route longer inputs to Runtime before reading.
* Buffer construction passes a physical kind and full count. The allocator
  still checks the installed layout, width, charge, vacancy and initialization.
  Empty Buffers have identity. Guard and managed moves retain the slot,
  argument windows and depth. Protect owner, scope, overlap, bounds,
  barriers and mutation order. Unit success reports commitment, not another
  copy of the receiver. A sticky failure cannot replay a committed move.

See [workload controls](../plans/native-workloads.md#post-gc-comparisons)
for the distinction between lookup, staging, dispatch and allocation.
