# Kagari native codegen backend

## Ownership

`kagari-bytecode` verifies Compact products and projects eligible bodies to
source-independent executable facts. `kagari-codegen` owns the backend interfaces and
failure types; `kagari-codegen-cranelift` owns CLIF generation, machine code and
executable memory. `kagari-exec::jit` owns the in-process projection, image and
entry ABI used by both JIT and AOT; `kagari-exec::native_bundle` owns the
address-free AOT manifest. Runtime owns live admission, bindings and execution.

## Verified handoff

The SDK `jit` feature projects reachable blocks with typed scalar operations,
branch destinations, root-bank operations, checked field and array layouts
and Runtime helper sites from verified bodies in function index order.
The [verification seal](../../crates/kagari-bytecode/src/verify/flow.rs)
owns reachable ranges, ordered edges, ingress counts and staged root
extents. Its [operand records](../../crates/kagari-bytecode/src/verify/operands.rs)
index decoded instructions before fusion or substitution. They identify
local reads, temporary and final definitions, and outgoing moves and
consumers. Call arguments follow declaration order. Projection uses the
verified bases and bank counts for constructor and user arguments,
excluding capture and receiver prefixes. For mixed outgoing moves, a
[bank consumer](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/operands.rs)
materializes evaluated scalar words on the consuming edge. Roots can
require earlier publication for collection or a local overwrite. Replaying
a removed constructor needs all its fields even if a getter reads one.
A constructor carries its destination, kind and storage obligation
before relocation. A closure target indexes the same verified product.
The installation supplies physical allocation metadata, including the
tag of a generated closure. A named function value retains ordinary
selection. An unlinked static root read uses Runtime at its original
PC until the supplier assigns the actor slot. The original effect also
handles cold, initializing and failed cells.

A [field access](../../crates/kagari-bytecode/src/native/jit/managed.rs)
carries the declaring module's verified mutability for that field.
An exact interface call uses its selected implementation and declaring
layout. A shared byte offset across suppliers cannot establish the
implementation, stability or permission to write.
An initialized tuple element or stored `val` stays fixed for the life
of its receiver. A reference in the slot can point to mutable storage.
Preserve identity, guard ordering and root lifetimes. A collector can
reuse the address within a single invocation. Field stability alone
cannot justify a function-wide readonly load or an earlier fault.
For example, moving a load across a branch also requires that its
receiver is already valid there. A successful enum projection can
share a word with the input without sharing its validity as a pointer.
An array's physical extent stays fixed independently of element writes.

A dominating reference field read can supply a `CopyRoot` only if every
incoming path preserves the physical field and source home, with no
potential collection even for an immutable field. Scalar loop motion needs
an invariant receiver available at entry, no conflicting loop write and a
nontrapping read on the mandatory prefix. A matching first-iteration guard
can establish that prefix only on the entered edge; respect earlier exits.

A local identifies the exact value or cell payload through
its function's typed bank. Runtime effect adapters publish scalar reads
and recover scalar writes from these same roles.
After folding, the [definition graph](../../crates/kagari-bytecode/src/native/ssa.rs)
uses the projected successors and the last definition written by each
block to a local or outgoing position. A synthetic control block has
no original writes. The selected value is defined only on the lookup's
hit edge. A miss preserves both incoming locals, even if both arms
immediately join. The working graph assigns each indexed use a dynamic extent, an exact
length for comparison or a proof that the full index is in range.
[Range analysis](../../crates/kagari-codegen/src/compact/guards.rs)
follows the same local and block parameter definitions as lowering.
The successful repeat length comes from its evaluated count. Bind that
count to the array definition, not its reusable home. Copies and inlined
arguments preserve the binding. A join needs the same evaluated count on
all contributing inputs.
Concatenation defines an intermediate array with one element per
part before defining its result. A late loop input may weaken a
bound. Never use a partially solved interval as a proof. SSA edits
recompute dominance, liveness and per-use guard facts. A depleted
budget preserves the original operation and check. A wrapping result
can cross both ends of its domain. Checked arithmetic restricts only
the successful continuation. Neither case removes an independent
zero-divisor or invalid shift guard.

An installed length intrinsic can use the same captured count.
A [guarded access](../../crates/kagari-codegen/src/compact/guards.rs)
can omit its comparison when every incoming edge establishes the
full unsigned bound after parameter binding. For `i < a.len()` both
the receiver and the index must match. For `i < 4` the array must
have a proven extent of at least four. The same guard can independently
prove that a constant step fits, for example `i + 1u64`. This says
nothing about the next iteration until its guard succeeds.
The proofs belong to the defining body under that installation.
General entries retain their original call and checks. Always obtain
the current base and preserve store and retention requirements.

The same incoming-edge rule permits local enum extraction. For
`Some(x)` the true branch must select the exact scalar ordinal or
the sole nonempty direct variant of the receiver used at extraction.
All predecessors must agree after binding block parameters. Keep
the wrong-variant fault when the proof is missing. A proven header tag
can exclude an ordinal mismatch. A single-scalar payload might still be
an immediate returned through a residual conversion. Inspect the word
before reading a tail in that case.

Capture declarations initialize entry values once. A backedge
to the first executable word does not reload captures. Block numbers
are local to each graph. Fault and poll origins retain the original
Compact word offsets across renumbering.
A single [JitBody](../../crates/kagari-exec/src/jit.rs) carries these facts.
It has no serialization format. Local scalar and reference operands
and destinations name body-local SSA definitions. The first
`param_count` IDs denote scalar ingress. The next `ref_count` IDs
denote reference ingress. Each bank places captures before parameters.
A definition's home supplies its declared carrier and, for local effects,
the physical adapter offset. Reference declarations distinguish a
[value from a cell](../../crates/kagari-exec/src/abi/representation.rs).
Each local write defines a new ID, including a temporary array written
before the final string. An effect preserves the position of each input.
[Range construction](../architecture.md#range-construction-and-iteration)
uses the declared fields only. Integer loops present ordinary scalar
comparisons, additions and edges. Derive any step proof from the checked
graph. Preserve verified staging sources and poll origins independently
of physical outgoing indices.

A local reference parameter joins definitions of the same home.
A staged root instead records its evaluated source and its absolute
outgoing destination. An elided staging operation must keep that
source available for replay. Publish delayed writes before a possible
collection. Reacquire physical addresses and reload mirrored roots
afterwards, including when a logical definition spans the call.
A window parameter takes its type from a representative declaration.
Incoming roots can have different local homes. A `RootWindow` parameter
has no local storage. Use the consumer's actual window offset for
publication. Never index the physical bank with a definition ID.

Each call or constructor names an ordered
[operand range](../../crates/kagari-bytecode/src/native/ssa/definitions.rs)
shared by expansion, private calls, installed primitives and recovery.
Starting at `scalars.first`, store the scalar IDs followed by the root
IDs, in declaration order within each bank. This also covers root-only
calls, local array inputs and direct enum payloads. A move into either
window aliases its evaluated input. A later local write creates a new
definition and leaves the earlier operand intact. Only a complete set
of adjacent copies to distinct destinations can be delayed by the
current bank adapter. A staged argument uses the published root even
when its SSA input still names a local definition.
Each incoming edge supplies all typed parameters of its destination
simultaneously in declaration order. Store the sorted, unique predecessor
IDs once at the destination, with the ABI predecessor last if present.
Each parameter has one input per predecessor in that order.
The ABI and a self-tail restart
supply block zero's entry arguments. Ordinary backedges supply their
own values. A successful fused step defines a new index on both exits.
Use the actual projected predecessor after branch folding, including
an introduced residual switch. Multiple keys can share that edge.
These records belong to their body until compilation
or disposal of a queued input. The tiered worker counts declarations,
definitions, arguments and transfers against its existing work budget.

The immutable projection preserves synchronous calls with their
original word PCs, evaluated inputs, result and complete window
demands. A known closure can carry the receiver and capture prefix
when all user inputs can be replayed. Certified scalar restarts keep
their own call operand. Candidate identity is independent of the
build host, expansion credit, packed capacity and physical staging.

A [compilation-local graph](../../crates/kagari-codegen/src/compact/graph.rs)
clones definitions, joins and argument snapshots. Exact calls under
current binding can become nested SSA scopes. A rebindable batch
keeps those calls. Recompute proofs after object elimination and
before exposing the resulting body to either translator. Unpublished
working roots cannot survive a collecting operation. An absent target,
an unlinked object or an admission miss uses the original Runtime
operation. Reconstruct deferred inputs in verified order.

Each [inline scope](../../crates/kagari-exec/src/jit/working.rs)
keeps its original body, definition and root offsets, and the
caller’s scalar argument snapshot. Explicit scalar formals can
share a definition. Local component declarations remain in the
original body and map to distinct fresh definitions in each copy.
Check the map before publishing the edited graph.

After graph edits the [shared physical layer](../../crates/kagari-codegen/src/compact/physical.rs)
decomposes the surviving enum, indexed and checked numeric operations.
Emitters translate the primitives at the recorded word, including any
recovery edge. The [schedule](../../crates/kagari-codegen/src/compact/physical/call.rs)
selects frame exposure, argument order and reply encoding before
machine location assignment. The external C entry and one internal
handoff cover machine calls. Each target owns its physical convention.
Only compatible bindings within that producer may exchange code pointers.

Managed access candidates describe the 64-bit little-endian heap
encoding. Verification classifies enum payloads from admitted types
independently of the machine doing the verification. The executing
Runtime selects storage for its root width. A backend uses the actual
target layout for physical access. On incompatible heaps, replay the
original operation at its word PC using the checked inputs, including
any scalar payload. Publish pending copies before transferring control.
A literal belongs to its executing lease on either path.

Custom implementations of
[`JitPreparation`](../../crates/kagari-runtime/src/compact/jit.rs)
now accept `&[Option<JitBody>]` after linking. Consume the supplied
slots directly and preserve empty entries and wire indices. This
replaces the earlier preparation interface without changing the KBC
identifier. Rebuild native products against the current context layout.
`CompactJitCompiler` compiles them into one immutable `JitImage`, leaving
unsupported indices empty. Each public entry has a general implementation. An optional
current implementation may rely on the same adopted binding throughout
the invocation. Pair each implementation with its own pre-entry stack
bound. Include both in the image text charge. PCs are Compact word offsets. The trusted
compiler reports a machine-stack bound for each entry. Runtime checks that the
image has the expected body count. Its native snapshot owns optional code
independently of the exact verified definition. Only the backend can
authorize the final current entry for a retained generation. It must work
with no private permission, no active binding tables and no private descendants.
An unframed leaf alone cannot certify its caller. If an inlined allocator
would use the caller's epoch for an adopted child, keep the general path
for that retained invocation.

Report final evidence with [JIT assumptions](../../crates/kagari-exec/src/jit.rs).
`Binding` names a compilation input consumed by the emitted operations or
their proofs. `Private` additionally follows the implementation within
this artifact. Its destination must have a private core with an exact
machine range, stack bound and its own assumptions. A public adapter
or a separately installed implementation is not evidence of that core.
The adapter and any leaf export share the core's evidence. `Receivers` names the verified interface
input and word PC supporting a receiver-set proof. Report the selected
binding as well. Include evidence from exported leaves, eliminated loads,
inlining, frame admission and omitted root or effect checks. General
execution remains independent of mutable assumptions.

For a switch with an I32 carrier, projection can record a
[selection](../../crates/kagari-exec/src/jit.rs) over a consecutive
range of keys. Each hit writes a constant to the same slot or pair
of slots and reaches the same continuation. Only a default with
these same writes and continuation can fill gaps. Read the selector
before either write. A miss preserves both slots and the selector
for the remaining cases or the original default. Other predecessors
still execute the original code. Tier admission charges every row
and remaining case even when expanded calls share the lookup data.

On Windows x64, AOT feeds the same projections and CLIF translator to Cranelift
`ObjectModule`. One object exports each eligible body at its deterministic
program-wide symbol; an ordered sparse manifest binds exact functions, owners,
entry word PCs and reported stack/text sizes to the bytecode and linked DLL.
Unsupported bodies remain bytecode-only. The loader checks the manifest against
an independent verifier seal before opening the DLL.

## Managed reference stores

After admitting the exact receiver, carrier and index, commit the write
and its metadata before any possible exit. The [physical access](../../crates/kagari-codegen/src/compact/physical/access.rs)
owns this sequence across direct field, array and Buffer writes. Fresh
initialization without an intervening safepoint, physical scalar stores
and a [proven reference-free immediate](../../crates/kagari-codegen/src/compact/physical/memory.rs)
cannot introduce a heap or literal edge into an old object. Such a
field store can omit the post-write barrier. This fact belongs to the
stored SSA value. It never exempts the destination or clears a previous
record. A join with a possible object still needs the barrier.

Use the [shared header](../../crates/kagari-exec/src/heap.rs). For each
old, individually allocated reference array write, set the card at
`header + 8 + 8 * extent + (index >> 6)` on the supported 64-bit
targets. The same exact extent used for bounds checking remains valid.
Record the first mutation of each old parent in the actor log through
the context's C leaf, with the Runtime pointer and parent address.
A later store still updates its own card. Treat both the card and
callback as effects. The leaf returns no status. It cannot transfer
control to the ordinary effect or replay a completed store.

## Compilation interface and trust

A successful backend is trusted to implement the verified operations, check
cancellation at the projected sites, preserve exact failures and never unwind
through the native ABI. The JIT image owns its code pages independently of the
backend and binds entries to their verified code lease. Deployed AOT machine
code is trusted input. Once the loader resolves the admitted exports, Runtime
mounts the whole table onto its exact verified code lease. It uses the same
frame admission and helper ABI as JIT.

## Preparation, installation and execution

`engine::with_jit(engine, JitMode::Eager)` selects eager preparation for
ordinary links and both update APIs. Only this mode accepts `require_jit_entry`;
reject incompatible configurations before worker startup, never by promoting
them to Eager. AOT admission uses its own entry policy. CLI JIT uses the same
Runtime modes and requires the entry only for `--jit=eager`. The optional
[tiered mode](jit.md#optional-background-compilation) submits immutable
subsets of the linked projection on a worker. The JIT request preserves
local indices, including holes. The request identifies the Eager target prefix or a
single worker root, distinguishing exact recovery from ordinary sampling.
Only this prefix can be required, published or exported. Apply the
[structural proof budget](jit.md#optimization-dependencies-across-patches)
to final private edges, not all projected calls. Eager patches append unchanged imports
after this prefix. Imports have no public entries, adapters or leaf exports.
All inputs can inform optimization. Emit private callees
reachable from targets through the final call schedule, preserving their
stack and ABI evidence. A private assumption requires a destination core
in the same image. Binding and receiver proofs and source positions can
name populated inputs without entries. Missing targets keep
their original call edges. An entered body never
restarts through another backend. AOT deployment pairs the exact artifact,
manifest and trusted dynamic library. See [JIT](jit.md) and [AOT](aot.md).

## Core WebAssembly scalar producer

[`project_for_target`](../../crates/kagari-bytecode/src/native/jit.rs) consumes
an unlinked verification seal. For `TargetLayout::WASM32`, the
[producer](../../crates/kagari-codegen-wasm/src/lib.rs) accepts root-free
scalar bodies and their complete acyclic direct calls in a static installation.
The caller must keep these bindings fixed. A missing export requests VM
execution before entry. Managed operations, recursive calls, Runtime transfers
and bodies exceeding the emitter's limits stay on that route. Compilation
cancellation aborts the image. Only the banked variant below can enter a Runtime actor.

Each module imports unshared wasm32 `memory` (at least one page), an actor
`dispatch` table (zero or more `funcref` entries), and three noncollecting
binary leaves from `kagari`. The operands and result of `kagari_hash_scalar`,
`kagari_f32_rem` and `kagari_f64_rem` use `i64`, `f32` and `f64` respectively.
The module has no start function or active segments. It uses Core Wasm with
sign extension, saturating conversions, multi-value and bulk memory.

An exported `entry_<wire>` accepts three `i32` offsets into that memory
and returns an `i32` status. The caller supplies valid disjoint regions for
the [context](../../crates/kagari-codegen-wasm/src/abi.rs), argument words
and output words. Each bank word occupies eight little-endian bytes.
Signed I32 values extend their sign, while `u8`, `u16` and `u32` use
zero-extended I64 carriers. Float transfers preserve the exact IEEE bits.
[Arithmetic and conversions](value-semantics.md#explicit-integer-arithmetic)
obey the verified product's overflow policy.

| Context byte offset | Meaning |
| --- | --- |
| 0, 4 | Current logical depth and limit, both unsigned i32 |
| 8 | i32 address of the cancellation byte when polling is enabled |
| 12 | Actual terminal Return word PC on success, i32 |
| 16 | i64 encoded `JitTrapOrigin` on failure, zero for a local failure |

Private cores return a payload and control word as two i64 results using
the [shared call protocol](../../crates/kagari-codegen/src/compact/physical/call.rs).
Public status zero publishes the return PC and the result, including the
trailing `GroupResult::marker()` for a group. Failure leaves the output
and return PC untouched. Negative statuses carry the trap and 24-bit word
PC. Positive status 8 rejects entry at the logical depth limit before
incrementing. An admitted core restores depth once on every exit.
Enabled polls read the pointed-to byte before calls and on taken loop
edges. A script fault exits through generated control flow. Engine faults
invalidate the instance.

### Core Wasm fixed frames

The default-off Runtime feature `wasm-backend` accepts trusted
`emit_banked` output on wasm32. The actor selects a wrapper by the
defining image and original body address at fresh synchronous admission.
A missing wrapper leaves the admitted frame to the VM. All calls, including
ordinary calls to compiled functions, use the adopted Runtime bindings.
The producer performs no cross-body expansion. The Runtime uses its own
memory32 instance for both banks and all managed objects.

The [context](../../crates/kagari-exec/src/abi/wasm.rs) additionally
contains the Reference Bank and Scalar Bank bases at offsets 24 and 28,
and an eight-byte scalar reply at 32. A synchronous import
`kagari_transfer(ctx, arg, kind) -> i32` uses four i32 carriers. Effect
and call requests name the original instruction word. The barrier
request names an already modified parent. A call checks cancellation once
in Runtime. An enabled loop poll reads the borrowed signal byte.
Logical depth counts admitted frames including interpreted children and
Host reentry. An explicit embedder depth limit applies across both tiers.
Deep ordinary calls continue in the iterative VM before entering another
compiled wrapper. The browser and Static hosts rely on Runtime's stack
byte budget for Script depth. Each activation owns its fault, output and
guard floor. No engine trap permits instance reuse.

Verified fields and fixed arrays use the target heap layout. An index
must pass its unsigned full-width bounds check or have a proven in-range
guard before narrowing to a linear address. Earlier stores survive a trap.

A certified scalar self-tail edge requests restart at its original word.
Runtime checks the adopted target and frame. An eligible restart polls
once before copying the outgoing snapshot to the parameter prefix. Status
7 branches to an ordinary Core loop with the same logical depth. A refused
restart uses ordinary call dispatch and its single poll. No Wasm tail-call
extension is required.

### Browser Wasm-JIT

The optional `kagari-web/wasm-backend` feature accepts source and
artifact-only builds. Generated children import the owning wasm-bindgen
memory and a private actor table. Compilation requires appropriate CSP
permission (typically `'wasm-unsafe-eval'`). Children have no start,
data or element sections. JavaScript borrows fresh buffer views for each
transfer. Compilation, validation or table allocation failure leaves VM
execution available before entry. A fatal engine trap requires a fresh Worker.

Every table slot accepts three memory32 pointers (context, argument window,
output) and returns i32 status. The interpreter trampoline returns 9 before
execution. The host never retries a failed body. `BrowserSession.patch`
accepts binary patches against the exact predecessor with write authority
limited to the application root. A rejected patch leaves the publication
unchanged. `fork_actor(false)` subscribes an isolated actor to that publication.
A fixed fork keeps its initial bindings. Both share the browser output sink.
[Call selection](module-activation.md#live-installations-and-call-selection)
applies even inside retained compiled closures.

## Current Cranelift subset

JIT and AOT handle eligible synchronous bodies with Compact control flow,
including multiple returns, back edges and switch tables. Both preserve
the executable's width-exact arithmetic policy, shifts and conversions.
The [physical emitter](../../crates/kagari-codegen/src/compact/physical.rs)
distinguishes ordinary SSA operands from raw bit transfers. CLIF keeps
float values in their typed registers across arithmetic. Packing,
unpacking and memory transfers preserve their IEEE bits. Floating
remainder uses an ABI leaf helper. The JIT can substitute [admitted calls](jit.md#runtime-abi-and-safepoints).
Eligible direct calls and checked generated callbacks can also link to a body in the same immutable
JIT image, subject to [frame and root publication](../architecture/runtime/calls.md#same-image-machine-calls).
Runtime specializes sealed primitives only after authenticating and
relocating the installed adapter. Fixed allocation and dynamic scalar array
repeats may use the [non-collecting reservation](jit.md#non-collecting-reservation).
For a scalar repeat the active JIT passes the physical scalar kind, not the
wider register carrier, and preserves the seed and count as independent
scalar inputs. Without the leaf, retain the original collecting effect.
The in-process compiler receives the
completed projection in wire body order, with gaps for unsupported bodies.
Other Script, closure, interface and Native calls enter Runtime for
selection and admission. Certified scalar self-tail calls may reuse their frame. An admitted generated closure receives the verified
scalar capture prefix followed by scalar user arguments. Generated code can directly
access verified banks and object tails under the [heap contract](../../crates/kagari-exec/src/heap.rs).
Managed addresses originate in the current Runtime invocation. Only
non-collecting operations can borrow them. Immutable scalar lookup data
belongs to the same JIT image as its code, including in a retained
body. Standalone AOT uses immediate values or local control flow without
an external data reference. Generated code must commit each operation once,
renew bases after callbacks and delegate unproved stores, allocations, Host
fields and static access to Runtime by verified word PC. The interpreter
remains the semantic reference.
