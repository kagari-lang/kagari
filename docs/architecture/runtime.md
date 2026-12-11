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
| [`vm`](../../crates/kagari-runtime/src/vm.rs) | Execute Compact words over typed scalar and reference banks, manage frame suffixes and cancellation, and expose debugger and error origins. |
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
preserving the call and entry cancellation checkpoints. No execution transfer
budget or implicit scheduling yield is attached to a call or back edge.

### Owned task driving

`drive_ready()` and `drive_observed(observer)` drain the actor's ready FIFO.
A dispatch runs until completion, failure or an unfinished await; only the latter
captures a `ParkedChain`. Bytecode supplies continuation masks at call/Await PCs,
not slice-resumption masks at entries and back edges. The awaited operand has its
own root while saved live values and exact code leases belong to the chain.

The scheduler has no paid-but-unexecuted dispatch slot or budget-yield phase.
Completion notifications still coalesce through `Queued/Running/Notified` tickets;
a notification arriving during execution queues the task after its waiting state
is installed. Cancellation, watchdog arbitration, scope/group cleanup and terminal
publication retain their separate responsibilities. After adoption, an unobserved
drive in a JIT installation can enter eligible synchronous native bodies. Async
resumes and resumed mid-body PCs remain interpreted. Observed drives disable
native execution for the whole drive, including branches and synchronous reentry.
AOT scheduling remains interpreted; neither IP14 nor J07 adds native suspension.

### Values and roots

Machine scalars and checked reference slots are distinct banks. Each actor grows
its VM scratch lazily. The heap uses 4 KiB pages and seven fixed size classes for
small objects, with a separately accounted large-object route. Page reuse is
bounded. Runtime-owned aggregates and Native managed payloads expose only their
verified tracing edges. A boxed `Option<T>` uses the ordinary enum layout and
retains its payload when present.

Small string joins can reserve a page slot while copying. The collector
preserves the reserved bit without reading a partial string or charging
it as live. Publication initializes the header and charges the page
stride. A bounded actor keeps individual allocation when that stride
would change checked quota admission. Errors release the reservation.

Explicit roots cover live/parked bank prefixes, host-visible managed roots,
statics, tasks, protected temporary Native values and scoped reentry. Source and
diagnostic metadata supply origins. External Rust payloads live in the Host store
and are reached through validated capabilities. The collector can finalize
Native-owned storage after it detaches the object's traceable state. See the
[Runtime model](../spec/runtime.md#gc-heap).

### Open-generic Native storage

`HostPackage::bind_generic_storage` authorizes one lane template for an opaque
Native declaration. `bind_generic_native` separately installs an exact carrier
schema and one thunk for its concrete applications. Linking authenticates the
installed declarations against verified Native imports and prepares the same
layout and callbacks for source and source-free consumers. A storage tag names
a concrete application for the life of its installation lineage. A prepared
value token names an exact type only within the linked image; a lane accessor
names one lane of one owner. A value may move between two lanes of the same
exact type, but their accessors are not interchangeable.

The heap owns exact-width packed scalar or pointer-width traced reference
lanes alongside fixed, recursively edge-free `NativeData` metadata. Only the
initialized reference prefix is traced; scalar lanes add no per-item trace
work. Safe providers cannot extract GC edges, borrow arbitrary traced Rust
payloads mutably or hide unaccounted backing storage in metadata. Same-lineage
leased string literals can be stored without copying and outlive a retired
body lease. Growth checks the combined peak before allocation, stages all
requested lanes without collecting, and replaces their backing blocks only
after preparation succeeds. Capacity changes do not advance
logical revisions. Row append validates all fields and advances the revision
with the commit. A provider can rebuild selected `u32` index lanes and append a
checked row as one operation. Its staging loan exposes only the owner's checked
scalar lanes; it can poll cancellation but cannot collect or invoke the VM.
Runtime owns admission and the final commit, not the provider's indexing
algorithm. Staged failure leaves the prior backing and revision intact;
backing capacity is charged while live and reclaimed on shrink or sweep.
Actor-local guards reject aliased receiver access during exclusive edits and
reject writes during shared probes. Checked reference ingress enforces exact
types, Host containment (including nested handles) and scoped-loan rules.

`GenericCtx` scopes register temporary edges in the heap's traced root stack.
The scope releases its suffix, including on unwind. Selected callbacks can
collect after payload loans end, and reference results are transferred to a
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

### Library-owned collections

[Std](../../crates/kagari-stdlib/src/collections.rs) uses the public Native
boundary available to external providers. It owns the collection declarations,
concrete storage algorithms and cursor policy. Runtime supplies no
collection-specific opcode, heap kind or legacy shape adapter. Ordinary
checked Native methods link directly for both inherent and interface calls;
Script still owns actual adapters (such as `Ordering` to the Vec sort
predicate) and interface content helpers. Core's fixed arrays and bounded
integer ranges use authored iterators and do not depend on Std.

Vec stores elements in one typed lane. Stable merge sort uses `O(n log n)`
comparisons and moves, planning each merge in accounted index scratch before
swapping elements. Linear compaction tracks original encounter positions in
index scratch and commits each completed removal.
Elements stay in the traced owner throughout, and callback arguments get
scoped roots. Hash tables keep dense typed rows and scalar bucket heads, links
and stored hashes. A probe roots the candidate before invoking the selected
comparison and never holds a payload loan across the call. Rebuild uses stored
hashes and stages index changes and the incoming row together. Long operations
poll cancellation without collecting while they hold staged backing loans.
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
frames. A verified source attachment can resolve the corresponding text. Async
provenance retains the producer failure and bounded await boundaries. A reentrant
failure unwinds its own frame/scratch suffix before control returns to the Host
callback. Already committed effects remain visible.

## Test ownership

Wire limits, typed operands, and proof rejection belong to Bytecode. Runtime owns
native admission and payload/Host loans, actor roots, GC, publication and task
lifetimes. SDK, CLI and Web cover their actual public routes: default artifact
loading, source-free execution, checked source preparation, and diagnostics and
lifecycle propagation. Strict-provenance Miri exercises focused heap and
reentry/loan witnesses. Full feature, backend and platform matrices belong to CI.
