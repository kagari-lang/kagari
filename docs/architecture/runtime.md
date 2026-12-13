# Runtime architecture

`Engine` owns sealed Host and Native providers. It links a verified, source-free
Compact program to produce an immutable `Program`. `SharedProgram` adds atomic
publication for that program's installation. Each `Runtime` is an independent
actor with its own heap, capabilities, static cells, tasks and execution limits.
Typed handles may be reused across actors of the same linked program. Heap roots
and Host capabilities remain actor-local.

If you are new to the runtime codebase, start with the
[Runtime reading guide](runtime-reading-guide.md) for the 5-box mental model,
3-stage core file path, noise zones to skip, and a step-by-step memory
walkthrough.

## Single Runtime and preparation boundary

Source acquisition and checking belong to `SourceSession`. The compiler lowers
checked facts to verified MIR and emits Compact words with exact layout, type,
access, Native and publication evidence. The Bytecode crate bounds wire input and
verifies the complete executable before Runtime linking. The artifact's optional
source attachment is checked against its executable manifest. Runtime accepts
verified code and an independently authorized provider installation.

Core and Alloc ship as a source-free `.kbc` and `core.map` pair. Std adds its own
matching pair and may take a Host text sink. Built-in image generation checks
selectors against authored declarations, projects callback-free provider evidence,
compiles the image, verifies the encoded bytes and checks the projected evidence
and selector map. Installation validates the exact image and registration
requirements before exposing an engine. These are separate from source linking and
from per-call carrier and capability validation.

## Core data structures

| Owner | Responsibility |
| --- | --- |
| [`code`](../../crates/kagari-runtime/src/code.rs) | Link verified code, retain exact immutable body leases, select current calls and publish compatible updates. |
| [`vm`](../../crates/kagari-runtime/src/vm.rs) | Execute Compact words over typed scalar and reference banks, manage frame suffixes and cancellation, and expose debugger state and execution fault locations. |
| [`heap`](../../crates/kagari-runtime/src/heap.rs) | Allocate and trace actor-local nonmoving storage, roots, and managed payloads. |
| [`host`](../../crates/kagari-runtime/src/host.rs) | Seal Rust schema/field bindings and validate capabilities and dynamically scoped loans to external state. |
| [`native`](../../crates/kagari-runtime/src/native.rs) | Link exact concrete imports and callable witnesses to typed adapters and registered storage. |
| [`task`](../../crates/kagari-runtime/src/task.rs) | Drive actor-owned tasks, parked continuations, scopes, and producer completion. |

The SDK facade composes these owners. It contains no alternate execution loop.

### Program product, installation and publication

The linked program owns application-local nominal identity and dispatch. Public
binding resolves an export to a stable checked identity. Ordinary calls select
current code at entry, including calls from an older frame. Closures, Futures,
admitted frames and already-queued invocations retain the exact selected body,
provider and type environment. Publication admits a complete replacement against
the current generation and retained demands before replacing the current code.
Actor-local state persists under its compatible static/type contracts.
See [module activation](../spec/module-activation.md) and the
[reload walkthrough](runtime/reload.md).

Active-image closure calls can switch frames inside Compact dispatch
after the shared validator and cached scratch admission succeed. The
ordinary call path owns exact leases and handles observed calls, faults,
and capacity growth. Source-free self-tail certificates live on prepared
direct-call records. An eligible restart keeps its frame and bank bases,
preserving feature-controlled call cancellation and current-code selection.
No execution transfer budget, GC pressure query or implicit scheduling yield is
attached to a call or back edge.

The weak [generated callable table](../../crates/kagari-runtime/src/heap/callables.rs)
can remember one successful signature check on each generated receiver.
Reuse requires the same active image, caller body and typed receiver slot.
The table entry already owns the exact target lease. Sweeping the key drops
the proof before address reuse. Capture tails, stack capacity and cancellation
are checked per call. Named receivers always select through active dispatch.

### Constructor diagnostics

[Core `Result`](../../library/core/core/result.kgr) is an ordinary enum.
Both `Ok` and `Err` use `MakeEnum` with a checked variant and payload. Neither
construction nor propagation implicitly captures a stack.

[Standard Core Option and Result `?`](../spec/builtins.md#propagation-protocols)
uses ordinary enum tests, projections and returns in the caller. No `branch`
or `from_residual` call means no corresponding frame, depth use, debugger
step or cancellation poll, and no intermediate `ControlFlow` or residual
allocation. An identical failed carrier returns as-is. A changed success type
requires a new target `None` or `Err` even if the payload is unchanged.
A changed error type requires the selected `From` once on failure before
constructing `Err`. That call uses [current code](../spec/module-activation.md#live-installations-and-call-selection);
a trap belongs to the conversion. Actual calls and constructors retain their
normal execution checks, rooting and allocation behavior.

Returning `Err` completes execution successfully. After `run_entry`,
[`Runtime::entry_failure`](../../crates/kagari-runtime/src/api/runtime/entry.rs)
recognizes only an outer canonical Core `Err`, not `Ok(Err(e))` or a similarly
named user variant. `EntryFailure::payload` holds the original payload as an `EntryValue`;
a heap-backed payload has its own root and can outlive the enclosing result.
Inspection runs no script and does no formatting. The
[CLI](../../crates/kagari-cli/src/compact/entry.rs) renders `Result::Err: <payload>`
and exits with status 1, without a constructor stack.

Native code can explicitly call
[`NativeCtx::capture_backtrace() -> Result<ErrorTrace, NativeFault>`](../../crates/kagari-runtime/src/vm/native.rs).
The [snapshot](../../crates/kagari-runtime/src/vm/backtrace.rs)
records up to 128 active physical script frames, innermost first. A direct
host call without script frames yields an empty trace. Allocation can fail.
Each frame keeps [versioned symbols](../../crates/kagari-runtime/src/code/symbols.rs),
its word PC and a tail-elision flag, distinct from the count of omitted outer
frames. The trace retains neither script roots nor executable images. First
inspection via `frames()` or debug formatting resolves and caches the frames
against their captured versions, even after reload.

Std exposes [`std::debug::Backtrace::capture()`](../../library/std/std/debug.kgr)
to scripts. Its [private Native binding](../../crates/kagari-stdlib/src/debug.rs)
resolves and renders the snapshot during capture, checking cancellation between
frames. It returns at most 64 KiB of UTF-8 text including any truncation marker.
The script object retains only that managed `String`, not the Native trace or
its symbols. `as_str()`, `Display` and `Debug` reuse the [saved text](../spec/error-reporting.md#explicit-script-backtraces).
Core propagation needs no Std provider.

### Owned task driving

`drive_ready()` and `drive_observed(observer)` drain the actor's ready FIFO.
A dispatch runs until completion, failure or an unfinished await; only the latter
captures a `ParkedChain`. A script Future entered by `Await` leaves the parent
at that instruction. Every frame in the captured chain therefore has a verified
[`Await` mask](../spec/bytecode.md#async-execution-contract). A synchronous call
to an async factory only constructs a cold Future.

Future entry takes its inputs from captures. The root starts at zero in both
banks and each child starts immediately after the parent's locals. The chain
owns one scalar prefix and one ordered list of retained references indexed by
absolute slot. Each saved frame keeps its exact code lease for resume and
debugging. The awaited operand has its own root. Program edges are checked
together, then optional watch-only edges are filtered before registration.

Restore reserves the maximum bank ends across all frames, since a caller can
have a wider outgoing window than its child. Only the top frame determines the
initial bank lengths. Outgoing windows carry no saved values.

The scheduler has no paid-but-unexecuted dispatch slot or budget-yield phase.
Completion notifications still coalesce through `Queued/Running/Notified` tickets;
a notification arriving during execution queues the task after its waiting state
is installed. Cancellation, watchdog arbitration, scope/group cleanup and terminal
publication retain their separate responsibilities. After adoption, an unobserved
drive in a JIT installation can enter eligible synchronous native bodies. Async
resumes and resumed mid-body PCs remain interpreted. Observed drives disable
native execution for the whole drive, including branches and synchronous reentry.
AOT scheduling remains interpreted; neither IP14 nor J07 adds native suspension.

### Execution policy and allocation boundaries

[`kagari_exec::abi::native_call::EXECUTION_CANCELLATION`](../../crates/kagari-exec/src/abi/native_call.rs)
is the sole effective Cargo execution policy. The default-off `cancellation`
feature is forwarded through SDK, Runtime, compiler, Std and codegen. Enabled VM
calls, taken back edges and long Native chunks check cancellation cooperatively;
default-off active execution has no interruption guarantee. Tokens themselves,
compilation and explicit provider token checks, Host ingress/lifecycle checks,
queued/waiting and scope retirement, terminal arbitration and sticky nested
failures remain active. Host borrowing, owner/generation checks and resource limits
are unchanged. An armed watchdog is not a hard deadline or forced preemption.
Policy changes checks, not context layouts: fields remain present in both modes.

GC is separate: an allocating owner supplies complete roots before managed
allocation or backing growth and ends conflicting loans before calling
[`poll_heap`](../../crates/kagari-runtime/src/vm.rs). Low-level allocation and
root registration never collect. Unlimited quota retains the zero upcoming-byte
estimate, but the boundary still calls `collection_due_for(0)`. Non-allocating
loops, calls, copies and `Return*` never query heap pressure. Return has no automatic
cancellation check either. Garbage left after the final allocation can persist
until a later allocating boundary collects or the heap is dropped; pure computation
promises no prompt Native finalization.

`Opcode::Poll` is permanently retired and its tag is not reused. Bytecode remains
mode neutral. JIT/AOT write the actual Return PC directly into the fixed-layout
`JitVmCtx::return_pc: usize`, initialized to `usize::MAX`, without a poll/effect
helper. After successful status only, Runtime validates a mandatory Return origin
as a real instruction start and checks the expected opcode before reading a rooted
reference result. A failed status never consumes the PC/result. Later scheduler
terminal arbitration retains this Return location without adding a Return poll.
See [native return admission](../../crates/kagari-runtime/src/vm/jit.rs).

Cargo features are additive; Web explicitly enables cancellation on Runtime/Std
in source and artifact-only modes and on the SDK when present. Independent
consumers must establish default-off behavior and native code without automatic
cancellation helpers; workspace `--all-targets` feature unification cannot do so.
Even an opted-in Worker cannot process a cancellation message while stuck in its
own infinite loop; Playground Stop/Reset terminate and replace it. The
[execution specification](../spec/execution.md) owns semantics and
[IP15](../interpreter-performance-plan.md#ip15--allocation-driven-gc-and-opt-in-cancellation-in-progress)
is the single integration/validation owner; J07 backend selection above is unchanged.

### Values and roots

Machine scalars and checked reference slots are distinct banks. Each actor grows
its VM scratch lazily. The heap uses 4 KiB pages and seven fixed size classes for
small objects, with a separately accounted large-object route. Page reuse is
bounded. Runtime-owned aggregates and Native managed payloads expose only their
verified tracing edges. The reference bank is a bank of managed **slots**, not
an array of dereferenceable addresses. The [storage owner](../../crates/kagari-runtime/src/heap/storage.rs)
keeps zero for null, aligned pointers with their original provenance for objects,
and, on 64-bit targets only, odd words without provenance for inline enums.
Only object slots can yield a `GcPtr`. Marking skips immediates even in Native
lanes, object tails and external roots. Root leases still check heap and generation.

[Linking](../../crates/kagari-runtime/src/code/aggregate.rs) considers every
variant of the verified application. Each must have zero fields or one Unit,
bool or integer field up to 32 bits. `Some(-1)` and `None` then need no wrapper,
allocation poll or GC charge. `Option<String>` boxes both variants and traces
the active edge. Null never means `None`. A presence bit distinguishes no field
from zero, a 16-bit ordinal selects the variant, and a signed 33-bit field
preserves both negative i32 and high u32 values. No pointer is integerized for
transport. Inline values have no object identity, including for Native identity
queries. Typed field reads still check the active ordinal before projection.

Both forms use the same verified Ref locals, calls, returns and parked slots.
Cranelift effects use the same Runtime construction and projection as interpreted
code. Reads accept either form, including a host DTO without executable layout
evidence (boxed) or a `try_join` forwarding an already encoded Err under a new
success type. This is not a scalar-bank ABI or a layout guarantee to hosts.

[Outgoing argument windows](../spec/bytecode.md#outgoing-argument-windows)
hold staged inputs until the receiving operation commits. Constructors publish
the result into a local before clearing the entire outgoing reference suffix.
An unused staged reference would otherwise keep its object alive during GC,
even after a zero-input construction. Calls can transfer part of this window
to a child frame and must retire the remaining roots. Scalar slots contain
initialized Rust words. Their old bits need no clearing because they carry
no GC edges and verification requires fresh writes before reuse. Bank growth
still initializes new storage. Debugger watches and parked snapshots use locals.

Small string joins check allocation pressure with their inputs rooted before
reserving a page slot. Filling the reserved slot does not collect; long copies
can check cancellation under the effective policy without a GC pressure query.
Publication initializes the header and charges the page stride. A bounded actor
keeps individual allocation when that stride would change checked quota admission.
Errors release the reservation.

Explicit roots cover live/parked bank prefixes, host-visible managed roots,
statics, tasks, protected temporary Native values and scoped reentry. Source and
diagnostic metadata supply origins. External Rust payloads live in the Host store
and are reached through validated capabilities. The collector can finalize
Native-owned storage after it detaches the object's traceable state. See the
[Runtime model](../spec/runtime.md#gc-heap).

### Exact Native payload loans

An exact callback borrows an edge-free payload from its live argument
window. After matching the declared access and Rust types, the
[linker](../../crates/kagari-runtime/src/code/native.rs) records storage
tags by source parameter ordinal on that image's prepared call. A
`NativeRef` carries both that ordinal and the reference bank index.
For `score(receiver, delta, other)`, the second object has ordinal two
even though it occupies the second reference slot. Resolve the slot
when borrowing so a previous nested call can move the banks.

[NativeCtx](../../crates/kagari-runtime/src/vm/native.rs) keeps the
context exclusively borrowed for the lifetime of a shared or mutable
payload loan. Collection and reentry cannot overlap the loan. The
[heap](../../crates/kagari-runtime/src/heap/storage/native.rs) checks
quarantine, presence, object kind, tag, Rust type and absence of traced
edges. These payloads cannot retain a Host graph. A value returned or
retained independently still needs its own root and retention checks.
Host-facing rooted access checks owner and generation before using the
same payload projection. Traced fields keep their scoped edit protocol.

### Open-generic Native storage

`HostPackage::bind_generic_storage` authorizes one lane template for an opaque
Native declaration. `HostPackage::bind_native` and bundled module selectors
convert a Rust function, a typed adapter or a `GenericAdapter` to the
same ordinary operation. Host policies and receiver loans have separate
admission paths. Installation checks every open parameter and result against
its authored binder. Exact typed specializations may supply different
concrete signatures for the same template.

Linking independently authenticates each import and its selected callbacks.
Signature types and admitted fields use the same type preparation. A scoped
call gets array and function access from its own carriers, including storage
lanes and admitted payloads. An exact nominal root can lead to requested
layouts only through public fields and enum payloads. An opaque parameter
or an unrelated import grants no nominal layout access. A record with private
fields can travel opaquely. Explicitly requesting its layout fails linking.

A storage tag names a concrete application for the life of its installation
lineage. A prepared value token names an exact type only within the linked
image. Each token indexes an immutable descriptor with its exact scalar
kind or reference kind and optional storage layout. The kind determines
the bank. Generic calls, borrowed projections and nominal fields use
the same prepared kind. For example, admission checks an i32 argument
for sign extension even if the callback ignores it. A u32 request for
that position fails. Unit occupies a zero word on entry and a distinct
carrier inside the callback. Reference identity still requires the exact
token. Linking uses the type map. The current image also indexes builtins
directly.

A scoped value carries its token, scope identity and scalar or root
coordinate. Each [generic scope](../../crates/kagari-runtime/src/vm/native/generic.rs)
borrows a distinct local byte for its lifetime. Values and variant
handles borrow the same byte under an invariant lifetime. Address
equality with the current scope or a live ancestor establishes scope
membership. The byte's contents have no meaning. A child returning a
value to its parent must first protect any reference in the parent's
root suffix and issue a new value with the parent's identity. The
identity cannot escape or require a process-wide sequence number.
A scoped value owns no storage descriptor. A
[`BoundStorage`](../../crates/kagari-runtime/src/vm/native/generic/lanes.rs)
pairs a rooted owner with that image's layout and checks the metadata type
and lane count. Field indices are resolved inside this handle. For example,
two same-type lanes can exchange a value, but neither lane supplies the
authority to access a different owner. A paired read accepts two lane and
index coordinates under one loan. Vec compares two positions in one lane.
HashMap reads a key and value from two lanes at the same position. Both
values are checked before reserving their roots together. The loan ends
before any script callback runs.

A [borrowed operation](../../crates/kagari-runtime/src/native/generic/borrowed.rs)
projects one prefix of a managed receiver with unit metadata. The
receiver can have multiple fields. Linking checks the field shape and
the exact element token at every element position. When only scalars
cross the boundary, it packs the parameter and result kinds once.
The [VM](../../crates/kagari-runtime/src/vm/native/generic/borrowed.rs)
checks the receiver and every scalar, including unused arguments.
The provider sees a short borrow with no script allocation or reentry.
For example, a Vec replacement reads its index from argument one and
writes argument two under a checked heap loan. The provider owns the
bounds error. The heap owns guard, tag, shape and initialized bounds.
Reference or unit element transfer uses the same callback with scoped
access and checks bounds before retention. A length query transfers
no element even for a reference lane. Outputs are invocation-bound.
The VM restores the call window and checks cancellation before publication.

A [prefix search](../../crates/kagari-runtime/src/vm/native/generic/lanes/search.rs)
lets Std choose the candidate rows, their order and the output fields.
For example, Map get prepares a hash once, follows bucket links and
selects rows with matching stored hashes. Runtime evaluates the predicate
with the query first. Only a match permits reading the output field.

For an exact protocol, the [linker](../../crates/kagari-runtime/src/code/protocol.rs)
can prove a closed scalar hash or i32 equality from the entire verified
two-instruction body. The proof belongs to that immutable body. The
unobserved interpreter consults the selected body before preparing
general callback arguments. Checked scalar arguments travel on the Rust
stack. The same logical frame reservation, depth, cancellation, quarantine
and sticky failure rules apply. Named targets, observed execution,
native execution and general callbacks keep the full route.

When both search operations have matching proofs, one non-reentrant
read loan covers preparation, candidate selection, exact comparisons
and projection. The heap checks the receiver tag and access conflict.
The loan excludes mutation, GC and arbitrary callbacks. Only the VM
stack can grow. Each comparison is admitted when its candidate is due.
A prefix view borrows the checked descriptor and still enforces shape,
kind and initialized bounds. The unchanged owner protects copied
references until Runtime publishes their roots together after the loan.

Otherwise Runtime enters a probe guard before the first callback.
Each selected candidate becomes a scoped value before equality runs.
Only the guard spans the call. The first candidate uses the probe scope
and further candidates use child scopes to bound the live root suffix.
No probe caches a selected callback across invocations or reload.

The heap owns exact-width packed scalar or pointer-width traced reference
lanes alongside fixed, recursively edge-free `NativeData` metadata. Only the
live elements are traced, including both runs of a wrapped reference ring.
Scalar lanes add no per-item trace work. Safe providers cannot extract GC edges, borrow arbitrary traced Rust
payloads mutably or hide unaccounted backing storage in metadata. Same-lineage
leased string literals can be stored without copying and outlive a retired
body lease. Growth checks GC pressure with complete roots and admits the combined
peak before allocation, stages all requested lanes without collecting, and
replaces their backing blocks only
after preparation succeeds. Capacity changes do not advance
logical revisions. Row append validates all fields and advances the revision
with the commit. A provider can rebuild selected `u32` index lanes and append a
checked row as one operation. Its staging loan exposes only the owner's checked
scalar lanes; it can check feature-controlled cancellation but cannot collect
or invoke the VM.
Runtime owns admission and commit. Std owns index policy. Staged failure
leaves the prior backing and revision intact. Backing capacity is charged
while live and reclaimed on shrink or sweep.
Actor-local guards reject aliased receiver access during exclusive edits and
reject writes during shared probes. Checked reference ingress enforces exact
types, Host containment (including nested handles) and scoped-loan rules.

`GenericCtx` scopes register temporary edges in the heap's traced root stack.
The scope releases its suffix, including on unwind. Selected callbacks can
allocate and collect only at rooted allocation boundaries after payload loans
end, and reference results are transferred to a
reserved caller root before the nested frame releases its roots. This handoff
is not an external `RootSlab` lease. A checked function value uses the same
scoped handoff: a named function selects the active implementation, while a
closure retains its selected body and capture layout. No payload loan spans
callback execution. Generic providers may reserve exact-layout, non-traced
index or UTF-8 scratch charged to the actor across collection and released on
scope exit. String scratch admits both allocations during growth and remains
charged while the final flat String is allocated; the provider cannot retain
a heap text loan while entering the VM. Checked generic array reads root each
reference before returning it to the caller's scope. Native `Option<(A, B)>`
results use the linked tuple field types and bank positions; Runtime roots the
tuple until the outer Option is ready. The [generic provider witness](../../crates/kagari-runtime/tests/compact_facade/generic_native.rs)
uses the same lane and callback checks from source and stripped `.kbc`.

### Scoped Native values

The [module inventory](../../crates/kagari-stdlib/src/source.rs) supplies both
source image construction and portable installation. Scalar operations infer
a sealed parameter and result adapter once at registration. Generic operations
declare relationships between values, lanes and callbacks. The linked call
stores a bank and offset for every argument and validates the whole window
before dispatch, even for arguments the provider never reads. It owns
the exact carrier tokens, function signatures and
[nominal layouts](../../crates/kagari-runtime/src/native/generic/nominal.rs).
Exact enum and struct carriers come from the authenticated parameters,
callbacks and result. An adapter must request nested types explicitly.
Linking follows only matching payloads and public records, rejecting
unreachable requests. Rust `TypeId` selects a plan within a linked call.
It never supplies script identity or crosses the artifact boundary.
A type parameter alone gives no structural authority. Opaque managed storage
still requires its registered data type.
Runtime validates scope, type, tag and field position on access. Construction
uses the aggregate allocator shared with DTOs, including for `Ok` and `Err`.

Direct and selected invocations share dispatch and result publication.
The direct path hands back its outgoing banks after protecting aliases.
The selected path retains a temporary scratch suffix through publication.
A JIT snapshot reuses the admitted slot and handoff. Callback results
already written to the reserved caller slot are checked and adopted in
place. A String cursor stages progress only at the top-level call and
commits after successful delivery. A deque pop commits the edit before
constructing the optional result, so a later quota fault leaves it applied.

A `GenericCallback` borrows the function and its prepared signature. Only
reference results need a reserved return root. Guards that return plain Rust
data release their entire child scope. Promoting one managed result is an
explicit operation. A direct Native member with no script frame uses the
invocation image for enum and DTO layouts. An admitted script frame retains
its own lease.

### Library-owned collections

[Std](../../crates/kagari-stdlib/src/collections.rs) uses the public Native
boundary available to external providers. It owns the collection declarations,
concrete storage algorithms and cursor policy. Runtime supplies no
collection-specific opcode, heap kind or legacy shape adapter. Ordinary
checked Native methods link directly for both inherent and interface calls;
Both `Vec.sort_by` and `MutableList.sort_by` enter the same provider with
the original comparator. It checks the `Ordering.Less` variant on each
callback result. Default and key-based comparators and interface content
helpers remain in Script. Core's fixed arrays and bounded
integer ranges use authored iterators and do not depend on Std.

Vec stores elements in one typed lane. Stable merge sort uses `O(n log n)`
comparisons and moves, planning each merge in accounted index scratch before
swapping elements. Linear compaction tracks original encounter positions in
index scratch and commits each completed removal.
Elements stay in the traced owner throughout, and callback arguments get
scoped roots. A Vec read returns a protected element or absence in one
visit. Append tries available capacity before requesting growth. Hash tables
keep dense typed rows and scalar bucket heads, links and stored hashes.
A probe releases any payload loan before reentrant comparison. A hit or
vacancy is consumed within the operation before further callbacks or edits.
A paired read roots both fields together. Non-growing insert and removal
prevalidate row fields and ordered index writes, then apply both under one
short loan with a single revision change. Rebuild uses stored
hashes and stages index changes and the incoming row together. Long operations
check feature-controlled cancellation without collecting while they hold staged
backing loans.
Cursors retain the collection, index and logical revision, not a pointer into
a backing allocation. See [collection semantics](../spec/collection-access.md)
for the observable mutation and reload rules.

The [external ordered provider](../../crates/kagari-runtime/tests/compact_facade/generic_publication.rs)
exercises the public staging boundary with a scalar B-tree topology lane and a
separate traced value lane, including node splits and rejection after staging.
It is a source-free integration witness, not an installed Std B-tree or a
performance model for one.

### Error reasons and diagnostic context

A trap carries the exact verified body and instruction origin when available.
Source-free executables retain source anchors and can expose locations and named
frames. A verified source attachment can resolve the corresponding text.
[Task dependency failures](../../crates/kagari-runtime/src/vm/async_failure.rs)
retain the original execution error and bounded spawn/await provenance,
independently of returned values and explicit backtraces. A reentrant
failure unwinds its own frame/scratch suffix before control returns to the Host
callback. Already committed effects remain visible.

## Test ownership

Wire limits, typed operands, and proof rejection belong to Bytecode. Runtime owns
native admission and payload/Host loans, actor roots, GC, publication and task
lifetimes. SDK, CLI and Web cover their actual public routes: default artifact
loading, source-free execution, checked source preparation, and diagnostics and
lifecycle propagation. Strict-provenance Miri exercises focused heap and
reentry/loan witnesses. Full feature, backend and platform matrices belong to CI.
