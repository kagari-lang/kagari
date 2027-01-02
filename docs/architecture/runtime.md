# Runtime architecture

The Runtime `Engine` owns sealed Host and Native providers. At the Compact
layer it links a verified, source-free executable into `compact::Program`.
`compact::SharedProgram` coordinates atomic publication. The [SDK](../spec/embedding-api.md#installed-programs-and-public-paths)
exposes one `Program` for that installation. Each `Runtime` is an independent
actor with its own heap, capabilities, static cells, tasks and execution limits.
Typed handles may be reused across actors of the same linked program. Heap roots
and Host capabilities remain actor-local.

An SDK `actor()` follows compatible updates. A `fixed_actor()` captures
a single committed image and creates independent state with no publication
subscription. Binding and creation have separate observation points.
Shared handles resolve only where their declaration exists. [Entry and
memory measurements](../performance/runtime.md#fixed-and-live-actor-entry-on-windows)
cover dedicated synchronous scratch on fixed actors, thread-local loans
on live actors and the lifetime of the publication indexes.

[Wasmtime 36 Module](https://docs.rs/wasmtime/36.0.0/wasmtime/struct.Module.html)
and [Store](https://docs.rs/wasmtime/36.0.0/wasmtime/struct.Store.html)
also separate shareable code from instance state. Kagari supports live
publication through the same public program type. [Erlang/OTP 25](https://www.erlang.org/docs/25/reference_manual/code_loading.html)
distinguishes current and old code. Kagari retains the generations still
needed by admitted frames and values under its own
[selection rules](../spec/module-activation.md#live-installations-and-call-selection).

Start with the [field and call walkthrough](runtime-reading-guide.md#5-walk-through-a-field-read-and-two-calls)
or follow [one call](runtime/calls.md) through the backends.

## Actor-owned Rust data

Each [VM](../../crates/kagari-runtime/src/vm.rs) owns one optional
`Box<dyn Any + Send>` outside the GC and independent of the Host store.
A data-free actor allocates nothing for this slot. Ordinary calls, scoped
Host entry and task drives lend the slot to the same execution context.
Native dispatch borrows the value by exact type on demand. The context
borrow enforces exclusivity across reentry without a lock. A parked frame
retains no such borrow. Publication replaces code and leaves data in place.
Drop order retires tasks before releasing Rust state.

Like Wasmtime 36's [Store](https://docs.rs/wasmtime/36.0.0/wasmtime/struct.Store.html)
and [Caller](https://docs.rs/wasmtime/36.0.0/wasmtime/struct.Caller.html),
the current invocation lends access to instance state. Kagari keeps
the [actor data](../spec/embedding-api.md#actor-data) type out of the
Runtime signature, installation and JIT ABI. Actors sharing one installation
can supply different types.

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
| [`task`](../../crates/kagari-runtime/src/task.rs) | Hold readiness, cancellation and completion state. The [VM driver](../../crates/kagari-runtime/src/vm/driver.rs) owns scheduling, parking and retirement. |

The SDK composes these owners. An [actor](../../crates/kagari-runtime/src/vm.rs)
can move between workers outside synchronous loans. Execution borrows its
mutable parts for one turn; a callback cannot retain that borrow. A shared
program does not own actor roots. Neither its immutable code nor a worker's
[Scratch pool](runtime/calls.md#selection-and-frame-entry) is a second VM.

### Execution design choices

- [Lua 5.4](https://www.lua.org/source/5.4/lvm.c.html) passes arguments in
  overlapping register windows. Kagari overlaps verified windows where the
  layout allows it, but separates scalar bits from managed slots and preserves
  checked overflow, component homes and the caller's fault PC.
- [HotSpot 21 frame scanning](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/runtime/frame.cpp)
  illustrates why a VM transition needs a walkable frame chain. Here only
  one actor stops. Make suspended callers walkable before collection,
  reentry or inspection. A noncollecting leaf cannot turn a committed effect
  into a miss. Loop cancellation and allocation pressure are separate checks.
- [V8 handles](https://v8.dev/docs/embed#handles-and-garbage-collection)
  distinguish scoped access from persistent retention. Kagari traces active
  banks directly and registers escaping values, without a moving heap or
  reference counts on internal edges. [mlua 0.11.6](https://docs.rs/mlua/0.11.6/mlua/trait.UserDataMethods.html)
  illustrates typed receiver injection; here exact nominal signatures and
  applied interface witnesses come from checked installation, not dynamic
  member lookup. Live receiver, bounds, loan and generation checks remain.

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
after the shared validator and stack capacity checks succeed. The
ordinary call path owns exact leases and handles observed calls, faults,
and capacity growth. Source-free self-tail certificates live on prepared
direct-call records. An eligible restart keeps its frame and bank bases,
preserving feature-controlled call cancellation and current-code selection.
No execution transfer budget, GC pressure query or implicit scheduling yield is
attached to a call or back edge.

After [admission](../../crates/kagari-bytecode/src/verify.rs) the
interpreter executes the original calls, including getters and setters.
[CallHandoff](../../crates/kagari-runtime/src/vm/call.rs) uses evaluated
arguments after ordinary target selection and polling. A frame owns
one checked [layout](../plans/value-layout.md#canonical-vm-frame-layout).
Admission protects the input window and previous result until the child
can enter. Success transfers the whole result before retiring its roots.
Dynamic selection, debugger entry and observation all use this contract.

The [layout pass](../../crates/kagari-bytecode/src/verify/layout.rs) assigns
each verified nominal field its offset in the reference or scalar bank.
Native projection borrows the tables, then the linker takes them for
relocation. Their lifetime ends at link. Exact nominal access is checked
before either consumer uses these offsets. A live compact receiver still
needs the checked [header and tail layout](../../crates/kagari-exec/src/heap.rs).
For example, in a struct with two scalar fields surrounding one reference,
the second scalar is at byte 24 on the supported 64-bit targets. The
eight-byte header precedes the one reference and both scalars. Runtime
owns allocation and tracing. [Direct code](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs)
borrows addresses only between callbacks and shares the rooted Scratch
windows.
[Shared lowering](../../crates/kagari-codegen/src/compact/physical/access.rs)
emits the same post-store barrier for JIT and offline bodies. ARM64
dispatch can commit a checked managed write when no barrier metadata
needs changing. For a queued large array this requires the destination
card to be dirty. Otherwise dispatch stops before the write and the Rust
interpreter performs the checked operation once.

For example, in an old array of 129 references, a write at index 128
selects a one-element final card. The [barrier](gc.md#one-write-barrier)
must finish before any transfer. A fresh constructor needs no log until
it can collect; `Array::from_fn` uses the checked setter after each callback.
Moving a root or clearing a capture adds no edge to an old object. See
[Minor and Major closure](gc.md#tracing-and-commit)
and [weak retirement](gc.md#weak-state-leases-and-destruction)
for when those edges and their backing leases can be released.

A [value struct](../architecture.md#value-struct-layout-and-execution)
can occupy several scalar words behind one logical field. Prepared field
offsets use 32 bits independently of the field ordinal. Array addressing
uses the installed payload start and aligned stride. For scalar products
in Buffer, occupancy lives in a separate bitmap so all-zero payloads
remain usable. The backing allocation includes the bitmap. Moves and
release must update it even when the payload has zero width. The GC
follows the physical reference bank and traced elements.

The [JIT projection](../../crates/kagari-bytecode/src/native/jit.rs)
can defer a complete adjacent run of distinct argument stores, including
root copies, to a cold fallback. The [shared inliner](../../crates/kagari-codegen/src/compact/graph/inline.rs)
maps user arguments after any capture or interface prefix. Layouts
still come from the declaring body. A field store commits once at its
original position. [Dominating facts](../../crates/kagari-codegen/src/compact/graph/memory.rs)
can reuse a scalar across intervening instructions only while no alias
or operation can invalidate it.

[Linking](../../crates/kagari-runtime/src/code/compiled.rs) finishes the
projection with exact adapters for eligible reads, writes and square
roots. The active invocation authorizes these primitives independently of
spare frames. The heap computes the class and header for eligible fixed
allocations. A [successful reservation](../spec/jit.md#non-collecting-reservation)
must be initialized and rooted before control can transfer. Retained
code selects ordinary calls through the actor's current installation.

Only a current entry without exclusions or sticky failure can use
its installation's call proofs. An expanded call carries the original
poll even inside a nested loop. A surviving framed machine call checks
one publication slot, thread stack headroom and both bank ends. A
shortfall selects the ordinary call at that site. Entry counters do
not change that choice. Each invocation pins its exact code owner.
AOT uses canonical calls. See [calls](runtime/calls.md#selection-and-frame-entry)
and [adoption](runtime/reload.md#actor-entry-and-the-published-epoch).

[Unique receiver origins](../../crates/kagari-bytecode/src/verify/receiver.rs)
can bind an interface implementation in that same image. A closure
constructor reached through SSA copies can supply its exact body.
Repeated construction in a loop can produce different captures on
each iteration. Read the actual rooted receiver and its current prefix
on every call. Multiple reaching writes and parameters do not identify
a unique constructor. A shared VM interface contract must match the
original call site and boxed application before using its selected
Script target.

The verified interface local names a live box with one immutable word
after its header. A scalar receiver can have any valid bits, including zero.
An admitted getter of its reference receiver can use the concrete Struct
layout verified for parameter zero. Each call reloads the actual receiver
and reads the current field. The box does not make the field immutable.
A retained caller must repeat selection through current dispatch.

The weak [generated callable table](../../crates/kagari-runtime/src/heap/callables.rs)
holds one exact code lease per actor and [live dispatch tag](runtime/calls.md#same-image-machine-calls).
Untagged receivers use individual weak addresses. Each entry can remember
one successful signature check. Reuse requires the same target, active
image, caller body and typed receiver slot. Read the actual receiver's
captures and check stack capacity and cancellation on each call. Sweeping
the last key drops its proof. Named functions use active dispatch.

### Integer range execution

[Concrete integer loops](../architecture.md#range-construction-and-iteration)
reach the VM and native backends as field reads, scalar operations and branches.
The [frame layout](../../crates/kagari-bytecode/src/verify/frame.rs) can keep
a stored range in components. For `var span = 1..3; for i in span { span = 1..5; }`
the loop still visits 1 and 2. A later loop reads the replacement value.
[Cancellation](../spec/execution.md#opt-in-execution-cancellation) follows
the calls and taken backward transfers in the executable. A fused loop
retains separate origins for its checked step and taken back edge.

Explicit iteration executes the supplied cursor methods. Opening a cursor
can allocate, and aliases share progress. [Linking](../spec/bytecode.md#linking)
and [publication](../spec/bytecode/patches.md#authority) check fixed owners,
applications and dependencies, including methods first used after an edit.
A retained closure keeps its selected body and resolves ordinary calls
against current code.

[Grouping](../../crates/kagari-bytecode/src/verify/groups/windows.rs) can
insert scalar parameters or locals. Relocate absolute outgoing windows
at the [call boundary](../../crates/kagari-runtime/src/code/boundary.rs)
while preserving relative field slots. Compute VM and native roots in the
coordinates of each placement.

### Constructor diagnostics

[Core `Result`](../../library/core/core/result.kgr) is an ordinary enum.
Both `Ok` and `Err` use `MakeEnum` with a checked variant and payload. Neither
construction nor propagation implicitly captures a stack.

[Standard Core Option and Result `?`](../spec/builtins.md#propagation-protocols)
uses ordinary enum tests, projections and returns in the caller. No `branch`
or `from_residual` call means no corresponding frame, debugger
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

[Script admission](../../crates/kagari-runtime/src/vm/driver/script.rs)
checks scope authority and the cold input, budgets the Task and `Ok` together
and roots both before committing. A ticket reserved during preparation cannot
run yet. Retire it if cancellation or closure wins. A queued Script Future
keeps a root until its captures enter Scratch; an external wait transfers
its endpoint. A [queued pair](../../crates/kagari-runtime/src/vm/driver/join/owned.rs)
reserves both immediate branches with the parent. The dependency walk follows
both shared waits and owned branches, including a running waiter temporarily
absent from the task map. Active task capacity and [pair nesting](../../crates/kagari-runtime/src/vm/driver/join.rs)
bound scheduler bookkeeping, not the amount of provider IO or the duration
of a drive. See [admission tests](../../crates/kagari-runtime/src/native/bundled/task_tests.rs).

[Parking](../../crates/kagari-runtime/src/vm/parking.rs) starts the root frame
at zero in both banks. A nested Future uses captures, not caller arguments.
It starts after the parent's locals, or after its complete window when the
parent has component homes. Save one scalar prefix and sparse references in
absolute slot order, including live component edges. Each frame retains its
exact code lease. The awaited operand has its own root even when its local
is dead. A rooted heap aggregate protects all saved program and watch-only
edges, including aliases and Host proxies. The sparse list preserves each
slot for restore. Running and parked [watches](../../crates/kagari-runtime/src/vm/tests/async_execution/debugger.rs)
admit a whole value snapshot before packing any component.

Restore reserves the maximum bank ends across all frames, since a caller can
have a wider outgoing window than its child. Only the top frame determines the
initial bank lengths. Outgoing windows carry no saved values.

The [ready queue](../../crates/kagari-runtime/src/task/ready.rs) coalesces
notifications. A wake during dispatch changes `Running` to `Notified`;
parking queues the ticket only after installing its wait. Host wake
registration and the queue recheck share a lock. Drop or invoke a displaced
or ready waker outside that lock: even destruction can notify the queue.

After adoption, an unobserved drive in a JIT installation can enter
eligible synchronous machine code. Async resumes and resumed mid-body PCs
remain interpreted. Observed drives disable generated code for the whole
drive, including branches and synchronous reentry.
AOT scheduling remains interpreted. No machine frame is suspended.

### Execution policy and allocation boundaries

The [execution policy](../spec/execution.md#opt-in-execution-cancellation)
controls automatic checks at Script calls and taken back edges. Cargo
features change the checks, not the context layout. Default-off execution
still preserves explicit token checks, Host ingress, queued and waiting
retirement, terminal arbitration and sticky reentry failures. A finite
copy or scan need not poll at a fixed interval. Never split a commit to
service a cancellation request.

GC is separate: an allocating owner supplies complete roots before managed
allocation or backing growth and ends conflicting loans before calling
[`poll_heap`](../../crates/kagari-runtime/src/vm.rs). Low-level allocation and
root registration never collect. With unlimited quota, small allocations can
use a zero upcoming-byte estimate. The boundary still calls
`collection_due_for(0)`. Arrays larger than the last page class supply their
actual size, including cards and padding, even without a quota. Non-allocating
loops, calls, copies and `Return*` never query heap pressure. Return has no automatic
cancellation check either. Garbage left after the final allocation can persist
until a later allocating boundary collects or the heap is dropped; pure computation
promises no prompt Native finalization.

After a successful collection the actor adds the
[adaptive young interval](gc.md#pacing-and-resource-limits) to committed charge.
The next collecting poll tests the current charge plus its
estimate for reaching or crossing this threshold. A zero estimate
can defer collection until the next poll after the allocation.
Before a known allocation the
[hard limit](../spec/runtime.md#collection-pressure-and-failure)
allows exact fit. Under [hard pressure](gc.md#pacing-and-resource-limits),
stop Sweep at the first fit. Mark can try one Minor between old steps.
In Idle, if the request fits alongside all old storage and a Major
cannot be due even at complete young survival, try one Minor. Check
the resulting charge. If more space is needed, run a fresh full trace
before rejecting a request that could fit after reclamation. Missing
write records always require that fresh trace.
The live charge includes direct JIT allocations. Only successful stops
advance the baseline. No allocator maintains a separate generation counter.

The [collector](../plans/native-workloads.md#g6-pacing-integration-and-activation)
starts a Major after a committed Minor when either old growth reaches
half the previous retained charge or total allocation reaches four
times that charge. Each trigger has a 16 MiB minimum. Volume pressure
also collects a dropped old graph when no young object survives.
Trigger arithmetic saturates. Admission stays checked. Adoption tests
literal growth separately against a fixed allowance above the baseline.

During Mark and Sweep the next wakeup is the earlier of young pressure
and a step allowance. Each 256 KiB of normal allocation schedules up to
49,152 old slots or 2,048 storage owners. Each examined page or individual
block uses one unit of sweep work regardless of survival.
Use [remaining steps](gc.md#pacing-and-resource-limits) on the first sweep
slice when marking finishes. Sweep work earns at most
one byte of allocation per four bytes examined. For example, examining
2,048 individual 16-byte blocks earns 8 KiB. Using the full 256 KiB
would let a stream of tiny objects outgrow the sweep.

A large request can cross several wakeups. Repay only committed excess
at one old slot per 16 bytes in whole steps. For example, after a Mark
step grants 256 KiB, a 1 MiB allocation leaves 768 KiB of excess. The
next poll runs two steps together. Carry any unpaid balance in the
next wakeup, shared by the VM, inline reservations and native helpers.
Mutable roots, finalizers and each Native trace are indivisible. A second
closing pass with fresh discoveries or a first one with less than
256 KiB of headroom drains all remaining marking work synchronously.

[Reclamation](../../crates/kagari-runtime/src/heap/collection/sweep.rs)
subtracts the same released charge from usage, the last young baseline
and the frozen Major charge. For example, freeze 100 KiB and then promote
8 KiB. Reclaiming 24 KiB leaves an 84 KiB baseline and a 76 KiB Major
charge. The next growth check still sees all 8 KiB of promotion.

`Opcode::Poll` is permanently retired and its tag is not reused. Bytecode remains
mode neutral. JIT/AOT write the actual Return PC directly into the fixed-layout
`JitVmCtx::return_pc: usize`, initialized to `usize::MAX`, without a poll/effect
helper. After successful status only, Runtime validates a mandatory Return origin
as a real instruction start and checks the expected opcode before reading a rooted
reference result. A failed status never consumes the PC/result. Later scheduler
terminal arbitration retains this Return location without adding a Return poll.
See [native return admission](../../crates/kagari-runtime/src/vm/jit.rs).

### Values and roots

Machine scalars and checked reference slots are distinct banks. Scratch
grows on demand. The heap uses 4 KiB pages and a separate individual-block
route. The seven general classes keep their 16-byte alignment and JIT bitmap
indices. Four string-only classes (12, 20, 24 and 28 bytes) need only four-byte
alignment. All classes share one page directory and spare budget. Each page
reserves 128 bytes for its header, including four 64-bit words per bitmap.
The 12-byte class stops at 256 slots even though more bytes fit. The 20-byte
class fits 198 slots. Unusable bits stay zero. Runtime-owned aggregates and Native managed payloads expose only their
verified tracing edges. The reference bank is a bank of managed **slots**, not
an array of dereferenceable addresses. The [storage owner](../../crates/kagari-runtime/src/heap/storage.rs)
keeps zero for null, aligned pointers with their original provenance for objects,
and, on 64-bit targets only, odd words without provenance for inline enums.
Only object slots can yield a `GcPtr`. Marking skips immediates in managed
array slots, object tails and external roots. Root leases still check heap and generation.

The [root slab](../../crates/kagari-runtime/src/heap/roots.rs) stores the
managed slot. `Root` shares an `Arc<Lease>` containing an index, generation
and release queue, never a payload pointer. Queue identity distinguishes
actors even after heap destruction. Last drop can run off-thread: it appends
the ID under the queue mutex without touching the slab. Extending the slab
reserves queue space for all live and reusable entries. Draining keeps that
capacity, so reuse and simultaneous last drops need no growth. On insertion
or a collecting drain the actor frees matching entries, advancing generations
without wrapping and retiring exhausted slots. A live lease never changes
target. This makes the [recent insertion interval](gc.md#root-coverage)
sufficient for young tracing.

Keep ordinary object edges in traced storage, not owning public handles.
A Native payload and a closure capturing it can then die together. A root
hidden in a Rust callback remains an external owner until released; GC does
not scan the Rust stack or infer edges in Host services. Moving or concurrent
collection would require new address, loan and synchronization proofs;
`Send` supplies none of them.

Only the last available page of a class accepts new slots. Its current
free word records all holes, including those left by the preceding sweep.
Each allocation clears one bit. Publish the complementary occupied bits
within the valid slots when advancing to the next word, before a trace
and before a sweep step can change the active page. A string copy that
fails at the last slot leaves the bit set and the same page active.

At [sweep](../../crates/kagari-runtime/src/heap/page.rs), each class
partitions its pages into vacant, partially occupied and full pages.
During incremental sweep the
[frozen prefix](gc.md#page-and-block-ownership)
is excluded even if it has holes. Freeze clears direct allocation masks.
Each slice removes owners from the end of the frozen prefix. Rebuild
the active word after rotating the available and touched boundaries.
Discard empty frozen pages. Individual blocks use the same frozen cut
inside the old prefix. Removing a dead block moves the last old owner
into its position before closing the gap with the last young owner.

Allocate from the end of the available range. Minor classifies the
holes it can already use ahead of its new empty spares. Holes made
available later by a sweep step join the other end of this range.
Only the active page can contain young objects and still have space.
It and the adjacent run of newly full pages form the Minor scan range.
Only a previously full page can become an empty spare.
During Minor, reuse at most one young interval's charged bytes up to
2 MiB across all classes. Count every untouched available page
against that allowance, including partial pages, from the existing
partition boundaries. Add no spares ahead of untouched holes. Excess
old spares can stay until the next full sweep, when they compete for
space again. A synchronous full sweep requires at least 4 KiB of surviving slots
in the class and charges each new spare against a separate 4 KiB of
surviving small slots across the actor. Count each stride once.
A spare that did not fill and has no remaining objects returns to the
allocator when next swept. A retained page stays in its original class.
No page changes actors or passes through an Engine lock.
Dead storage stays charged until reclaimed. Sweep needs
only allocation metadata and never reads a detached payload. Initialization,
root publication and the first allocation failure keep their usual order.

An ordinary aggregate with at most 65,535 entries in each bank has
one 8-byte header. `FieldCounts` packs the reference count low and
the scalar count high in `aux`. References precede the aligned scalar
tail. For example, one child and two integers occupy 32 bytes on a
64-bit host. The marker follows just the child. The interpreter borrows
both slices after checking the live kind and field shape. It bounds each access
in its own bank. Scalar writes use the checked heap setter and reference
writes use the managed store barrier. Wider objects and Futures
use two full u32 lengths and the general projection. A Future can clear
its captures without changing its allocation. Heap limits count the
resulting page stride or individual allocation size.

The struct flag distinguishes a struct from a boxed enum, a tuple and
an internal tail. The 16-bit tag on a struct records the allocating body's
epoch. The [heap](../../crates/kagari-runtime/src/heap/structure_origins.rs)
reserves 65,535 for an exact u64 entry in a weak table pruned before
storage reuse. A reader from another epoch checks the marker and layout
without equating the allocation epoch to its own. A bound reflection
field still requires the object's actual generation. A boxed variant
retains its exact ordinal, including zero.

On 64-bit targets [linking](../../crates/kagari-runtime/src/code/aggregate.rs)
always permits an immediate for a verified empty variant. A scalar payload
also fits when every variant is empty or carries one Unit, bool, char or integer
field up to 32 bits. For example, neither `Some(-1_i32)` nor `None` needs a
wrapper, allocation poll or GC charge. In `Option<String>` only `Some` needs
a box with a traced edge. If the only nonempty variant contains one
[compact enum](../../crates/kagari-exec/src/layout/storage.rs), it can
store that child's zero-based ordinal in the existing payload bits.
The ordinal counts only legal child values, skipping vacancies and
Unicode surrogates. A projection checks the outer tag and recovers
the child's own immediate. In `Option<Option<bool>>` the three present
payloads have ordinals 0, 1 and 2, including `Some(None)` at 2.
An unsupported child such as `Option<String>` still needs the outer
box even for `Some(None)`. Null never means `None`.

If exactly one variant has a payload and its ordinal is below 255,
the same 64-bit slot can carry a single script struct, array or
installed array-backed Buffer directly. For example, `Missing | Found(Node) | Expired`
uses two distinct immediates and the original Node pointer. The
[linked layout](../../crates/kagari-runtime/src/code/aggregate.rs)
selects this per concrete application and checks it across publication.
A linked tag test's C byte holds the direct ordinal plus one or zero
for ordinary tags. A payload read uses C to select ordinary, direct
or nested projection. The extension identifies a field offset and tag
or an installed storage site for the exact nested application.
Neither an array nor a struct header needs to identify
a variant. A wrong empty case fails before publishing a payload.
Unwrapping preserves the same object and all its aliases. GC reaches
the child directly. Other one-edge variants use a traced allocation,
including the outer Some in `Some(Some(node))`. On smaller targets
variants remain boxed.

For `Option<Buffer<T>>`, verification recognizes only the exact applied
declaration. The [storage linker](../../crates/kagari-runtime/src/code/native/storage.rs)
must also match the sealed provider, even if the current image never
calls a Buffer method. Buffer construction produces a fresh array object
even at capacity zero. A vacant element cannot be read as a value.
The linked constructor and read marker authorize the same operation in
the interpreter and JIT. Offline code issues the original effects with
their word PCs so the executing image supplies this decision. A missing
proof keeps the payload boxed. Native import checks still apply.

In an immediate, a presence bit distinguishes no field
from zero, a 16-bit ordinal selects the variant, and a signed 33-bit field
preserves both negative i32 and high u32 values. No pointer is integerized for
transport. Inline values have no object identity, including for Native identity
queries. Typed field reads still check the active ordinal before projection.

All forms use the same verified Ref locals, calls, returns and parked
slots. Cranelift effects use the same leased Runtime operations. A
closed record schema without a linked layout uses the same classifier.
A transparent enum counts toward record limits and forwards the ancestor
chain to its child without inserting a duplicate physical node. Equal
immediate words have no object identity and cannot establish a cycle.
A Core Result has two payload variants, so `try_join` can still forward
an Err across success types using ordinary boxed or immediate reads.
See [heap accounting](../spec/runtime.md#collection-pressure-and-failure).

[Outgoing argument windows](../spec/bytecode.md#outgoing-argument-windows)
hold staged inputs until the receiving operation commits. Constructors publish
the result into a local before clearing the entire outgoing reference suffix.
An unused staged reference would otherwise keep its object alive during GC,
even after a zero-input construction. Reference arrays and the array
step of string concatenation can instead read an already ordered range
of rooted locals when the staging area is clean. A large literal then
need not increase the outgoing area restored on every small return.

For script calls [CallHandoff](../../crates/kagari-runtime/src/vm/call.rs)
places each nonempty argument bank at the verified staging base. Empty banks
start after caller locals, not at the unused operand. The arguments already
occupy the child's parameter slots in an ordinary call. For example, if slots
0–1 are locals and only 3 of staged slots 2–4 is passed, [Scratch](../../crates/kagari-runtime/src/vm/scratch.rs)
clears 2, preserves 3 and rebuilds the suffix starting at 4 with nulls. Hidden
receivers or captures shift the preserved arguments before binding the prefix.
Return restores a null outgoing suffix starting at 2, even after a narrower
child. Capacity admission precedes mutation; there is no collection during the
handoff. The [interpreter](../../crates/kagari-runtime/src/vm/dispatch.rs)
can reuse the selected active body for this transfer only. The next ordinary
call selects the current implementation again.

The PC published at a call identifies that call until execution resumes.
The publication hands the caller snapshot directly to admission. A plain
return to an active-image caller with no pending cleanup can pop, restore
the banks and select the next record without another PC store. The next
observer, fault or external operation sees the published ordinal before it
runs. A return through the general path or the execution boundary publishes
its own site before any fallible cleanup or result transfer.

Scalar slots contain initialized Rust words. Their old bits need no clearing because they carry
no GC edges and verification requires fresh writes before reuse. Bank growth
still initializes new storage. Debugger watches and parked snapshots use locals.

[String construction](../../crates/kagari-runtime/src/vm/strings.rs)
uses one placement decision for Rust text, formatter results and joins.
Check pressure with the inputs rooted before selecting a small page
slot. The writer can read the heap but cannot allocate or collect.
A Host or pending-result snapshot checks
cancellation before publication. Already prepared Native and formatter
text can be copied in one operation. Publication initializes the header,
consumes the free bit and charges the page stride. An error or unwind
during the fill leaves the slot free.
Nonempty strings through 24 UTF-8 bytes use exact slots, including the
shared 16- and 32-byte classes. For example, nine bytes plus the eight-byte
header occupy 20 bytes after alignment. A 20-byte limit admits that leaf
and a 19-byte limit rejects it before filling. Placement selects the class
(including rounded general slots) or individual aligned layout once before
admission, independently of quota. A newly built empty string takes a 16-byte
slot. An individual Native result beyond inline capacity retains its aligned
block rather than copying into a page.

Execution-only artifact symbols share an immutable, image-local diagnostic
attachment. Keep the original function index through slot relocation and body
retention. Resolve exact PCs against verified boundaries, not reconstructed
instructions or a newer publication. Debuggable preparation consumes the full
Watch maps before frame preparation and parked-frame projection.

A Host proxy is an immutable, actor-local GC leaf. Its `HostHandle` records
registry, actor, slot, generation, kind and readonly status, never a Rust
pointer. Aggregates, arrays, Buffers, statics, cells, closures, interfaces,
Futures and parked frames can hold it like any other managed reference.
Neither storage nor parking walks the graph for capabilities. Keeping the
proxy alive does not keep the registration or a Rust loan alive.
[`ScopeSlot::drop`](../../crates/kagari-runtime/src/host/store.rs) revokes
the scoped slot on return, trap or unwind. Reusing the slot cannot revive
an old proxy.

Host ingress and access validate the current registry, actor, slot,
generation, kind, exact schema and, for scoped handles, active scope.
Access enforces declared
permissions, readonly restrictions and dynamic borrowing. Interface boxing
only roots and stores the receiver. Dispatch must reject a stale Host
receiver even if the method never reads a field; a mapped Host method
acquires its receiver loan once. No Rust loan crosses suspension.

`validate_host_export` uses `validate_transfer` in constant time per direct
Host value. It requires a live, exact-schema handle. Even live handles
cannot be exported while scoped or borrowed. Apply it before publication in
`Execution::finish`, synchronous returns to Rust on reentry, directly
selected Native returns and `root_host`. Apply the same check when extracting
a Host value through struct, array, tuple or interface reflection, Native
enum access, conversion leaves or Watch reflection. Internal Script returns
can pass a scoped proxy within its scope.

An opaque `ArrayRoot`, `FutureRoot`, `NativeRoot` or `ValueRoot` can keep a
graph containing expired proxies alive without granting payload access.
`Vm::root_export` registers an already rooted edge without borrowing execution
scratch. Reflection checks authority before its exit poll. Detached declared
Host results are checked at publication; `Outcome::result()` clones the lease.
SDK and dynamic Host results stay actor-owned and are checked on each read.
Detached async transfers still reject Host proxies, and `Snapshot` excludes
both VM edges and Host capabilities.

Explicit roots cover active banks, registered parked edges, external leases,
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
edges. An independently retained managed value needs its own root;
a direct Host export also needs transfer validation.
Host-facing rooted access checks owner and generation before using the
same payload projection. Traced fields keep their scoped edit protocol.

### Closed Native bindings

The unit of authorization is a **closed declaration**, not a particular call
of a generic declaration. [Source checking](../../crates/kagari-sema/src/language/native.rs)
and [executable validation](../../crates/kagari-exec/src/declarations/native.rs)
check the declaration and its enclosing context independently. The linker
matches the authorized identity, signature, storage, access policy, concrete
result and ordered callable requirements. It does not select an adapter by
runtime argument type. A closed use of a generic Script type retains the full
application; it does not grant access to the fields of that type.

The [registration boundary](../../crates/kagari-runtime/src/api/engine/registration.rs)
separates ordinary scalar and typed operations, receiver loans, external Host
calls and opaque payloads. A payload tag identifies an installed Rust storage
type, not an element parameter. No provider can register a storage template or
override one instantiation. Language-owned storage and operations have separate
[canonical contracts](../spec/standard-declarations.md#language-owned-contracts).

### Scoped Native values

The [typed decoder](../../crates/kagari-runtime/src/native/binding.rs) gives a
`NativeFn` exact scalars and call-scoped `NativeRef` coordinates. The live
argument window protects managed inputs. A coordinate is neither an independent
root nor a Rust borrow of the bank. For example, `NativeCtx::string` lends UTF-8
text; [split_once](../../crates/kagari/examples/typed_native.rs) copies the two
fields before encoding their owned pair. A managed result needs a checked root
through allocation and return. `return_reference` forwards an existing admitted
reference; it does not authorize reconstruction from a private layout.
`NativeCtx::bytes` lends the packed slice of an exact `[u8]` under a shared
context borrow. The [digest adapter](../../crates/kagari-stdlib/src/digest.rs)
ends this loan before `NativeCtx::alloc_bytes` copies its fixed-size output
into a fresh rooted `[u8]`. This is a managed allocation subject to the heap
quota, not a structural Rust `Vec<u8>` conversion. The Script
stream retains the library's fixed-size state in a private managed array;
updates publish a new state only after its allocation succeeds. No actor
handle table, retained input or raw Rust layout crosses the call.

Two bundled outputs can cross argument cleanup without a managed reference.
For example, `"aé".slice(1, 3)` validates the byte range, polls allocation
with the input rooted, then borrows it again to copy the two UTF-8 bytes.
The [Native adapter](../../crates/kagari-runtime/src/vm/native.rs) stages
up to 24 bytes privately inline. Only after cancellation, reentry and exit
checks does the heap select and fill a slot of the admitted class, with no
second preflight.
Longer results keep their private block across cleanup. Failure discards
the draft without a charge. The caller publishes the completed leaf before
another safepoint. For `get_slice`, a scoped root
protects the new string across the allocating `Some` wrapper.

For `"aé".slice(0, 1)` the result is an immutable one-byte String. With or
without a finite limit, [text copying](../../crates/kagari-runtime/src/native/bundled/string/text.rs)
can select a [static leaf](../../crates/kagari-runtime/src/heap/storage.rs)
from the validated UTF-8 range. There is one per valid single byte plus
a distinct empty leaf. Each has the ordinary String header, remains
read-only through marking and outlives every image. Cancellation is still
checked before return. This table cannot grow or retain dynamic inputs.

[String equality](../../crates/kagari-runtime/src/vm/strings.rs) validates
both inputs before using pointer equality or unequal lengths. A literal
and a slice can have the same text at different addresses. With exactly
one byte in each, compare the bytes directly. The empty string is distinct
from a string containing a zero byte. Longer inputs retain chunk polling.

String `cmp` and `partial_cmp` return the comparison outcome to the VM.
The [aggregate linker](../../crates/kagari-runtime/src/code/aggregate.rs)
resolves the three named, fieldless Core Ordering variants and any outer
Option layout for the selected provider. Each comparison still reads the
live text. On 64-bit targets each Ordering tag is also its dense ordinal,
so both comparison results are immediate. On narrower targets the VM
roots the inner value across wrapper allocation. No provider-owned handle
or string loan escapes. An interface conversion roots its receiver before
allocating the box.

Loans end before collection or synchronous reentry. The actor owns temporary
roots and scratch. Nested execution releases only its own suffix and cannot
clear an observed terminal failure. Named calls select current implementations;
created closures and admitted work retain their selected bodies and providers.
See [Host interop](../spec/host-interop.md#function-registration).

### Arrays, buffers and guards

[Sorted collections](../spec/collection-access.md#sorted-maps-and-sets) use
Script B+ trees, not Runtime comparators. As in [Rust's ordered map](https://doc.rust-lang.org/std/collections/struct.BTreeMap.html),
a cursor keeps its starting descent path. Read-only searches do not build
paths: an upper bound remembers the nearest skipped left subtree for a
predecessor across pages. An unbounded range end needs neither a search nor
a comparison. Instead of mutating borrowed nodes across
fallible calls, edits copy the path and at most one neighbor per level.
Each Buffer holds contiguous children in ascending order, indexed by their
maximum keys. With [B = 24](../performance/collections.md#tree-fanout),
non-root pages have 24 to 48 children, all records at equal depth.
Overflow splits, underflow coalesces or redistributes, and a lone
internal root child becomes the root. Only completed paths replace the root,
length and revision together, without calls or back edges. Existing-key
updates change the shared record, not the path. An independent Guard spans
comparison and bound callbacks. Ordinary managed edges charge and retain
all drafts, paths and values; even an invalid cursor may retain its old
root until unreachable. Exhaustion drops the path and endpoint.

The [heap array operations](../../crates/kagari-runtime/src/heap/arrays.rs) share
one [physical layout](../../crates/kagari-runtime/src/heap/storage/arrays.rs)
between fixed arrays and `alloc::buffer::Buffer<T>`. The header records element
kind and physical extent, not logical length or membership. The verified type
and operation distinguish an initialized `[T]` from writable backing storage.
The [storage linker](../../crates/kagari-runtime/src/code/native/storage.rs)
recognizes the canonical Buffer declaration, not an arbitrary opaque payload
with the same name. Sealed VM adapters for `Buffer<Host>` and fixed-array
`Index`/`Fill` on `[Host]` move managed `GcSlot`s of the exact element type.
A Host element read returns a managed reference, not the external Rust
provider's `PreparedNativeResult::Host`. This does not authorize arbitrary
providers to accept or return Host values. Initial links and patches reuse
[verified closed applications](../spec/bytecode/records.md) for element
layouts. The installed adapter still checks the sealed Buffer identity,
arity and substituted signature. The first new Guard adapter requires a
public `Guard` struct with exactly one private mutable `state: u64` field,
addressed as scalar zero.

Physical reference tails of at least 64 slots carry one zeroed byte
per 64 slots after the final element. On 64-bit hosts 63 slots fit a
512-byte page class, and 64 cost 528 bytes including card and padding.
Moves log the destination, even if it aliases the source. A swap marks
both cards. For example, writing slot 0 then slot 128 registers the
parent once and dirties cards 0 and 2. A failed append leaves the write
committed and sets `full_required`. Full collection clears even unlogged
cards in surviving arrays. Shorter arrays and scalar tails have no cards.

On 64-bit targets fixed arrays and Buffers whose enum elements have
empty cases and at most one bool, char or recursively compact enum
payload can store a
[compact code](../../crates/kagari-exec/src/layout/storage.rs).
Its argument and result remain ordinary managed immediates. Choose
the smallest unsigned 1, 2 or 4 byte stride that holds the complete
domain and a vacancy. Zero is vacant. In declaration order each empty
case takes one code starting at 1. The payload case takes the interval
for its scalar bits, preserving invalid Unicode values as holes for
a direct char and using consecutive ordinals for a nested enum.
For example, with `Some(bool)` before `None`, codes 1, 2 and 3 mean
`Some(false)`, `Some(true)` and `None`. These tails have no GC edges.
[Verification](../../crates/kagari-bytecode/src/verify.rs) derives one
recipe per eligible public or private declaration. An application
resolves its relevant parameter and any nested wrappers in the
verified type environment. No
constructor, provider import or source file is required. Publication
compares recipes under declaration correspondence, including intervening
images with no array operations. A leased body keeps its own linked
layouts. Objects carry their stride in the header and hold no pointers
into the image. record conversion uses its leased type environment and
reflection checks the exact declared type before inspecting storage.

The [Core adapter](../../crates/kagari-runtime/src/vm/native/array_access.rs)
allocates one private, traceable array for `from_fn`. The Native argument window
roots the closure and a separate root retains the array across each synchronous
reentry. Each returned edge stays rooted through the checked store.
Only the complete array is returned. Failure releases the private root and
keeps completed callback effects. An uninhabited element type admits only
an empty tail, so a positive count must execute the first diverging callback.

A [Cranelift repeat](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
may hand a rooted reference and count to an actor-local leaf. The heap
chooses the class using its existing array layout and
charges an attached slot only below the collection threshold. A miss leaves
the instruction uncommitted. The ordinary effect publishes live operands,
including staged arguments, and owns any collection or diagnostic.

Both routes use the [heap initializer](../../crates/kagari-runtime/src/heap/storage/arrays.rs#L156).
Individual reference arrays retain the standard slice fill. For a new
page-backed array, equal full-word stores may overlap while it is private.
For example, a five-slot repeat writes slots 0–3 and 1–4. It never writes
padding or card bytes. Filling from a callback still requires the private
root and the barrier on each later mutation.

For a direct length result, [Native linking](../../crates/kagari-runtime/src/native/binding.rs)
selects the scalar adapter after checking the array receiver and u64
result. An adapted result keeps its declared conversion. Both read the
live [array length](../../crates/kagari-runtime/src/vm/native/array_access.rs).
The interpreter enters the same Native call boundary directly from dispatch.
The executing body supplies the staging window, and the current image
supplies the provider. Entry and exit checks, root retirement and result
publication still belong to [Native execution](../../crates/kagari-runtime/src/vm/native.rs).

For a fixed array the verifier establishes exact operand types, including
parameters. The [interpreter](../../crates/kagari-runtime/src/vm/dispatch.rs)
and projected effects share [non-collecting access](../../crates/kagari-runtime/src/vm/arrays.rs).
A negative or oversized index cannot wrap to a live slot. An ordinary
reference access carries zero in the prepared extension. A packed access
selects a [linked record](../../crates/kagari-runtime/src/code/control.rs)
in the same body. The ARM64 segment checks extent, physical kind, tag
and scalar domain before committing. A failed guard leaves the original
instruction and operands for Rust. Rust and ARM64 use the same bounds and
barrier rules. Dispatch for reference writes and enum construction depends
on the linked representation, not the actor's Host state. Fixed arrays
admit only initialized slots at publication, so a verified machine-code
read needs no vacancy branch.

Scalar slots use their physical width and start at zero in a fresh buffer.
Managed slots start vacant. A vacant slot is not a valid element, including
an inline enum: reading it fails. GC follows object edges, skipping vacancies
and immediates. Releasing a range or retiring a shifted tail clears managed edges
and compact enum codes. Ordinary scalar storage keeps its bytes.
Converting a compact Buffer prefix to an array checks for vacancies
before allocation. The fresh array uses the identical stride and receives
the initialized bytes in cancellation-aware chunks. No element needs
an intermediate root. The caller publishes the independent snapshot
before any collecting operation.
Copy checks both ranges and physical kinds before an overlap-safe move that
also preserves vacancies. Only a buffer may receive vacancies or release slots.
Fixed arrays accept copies from complete arrays of the same type after both
intervals pass validation. No pointer or slice survives the short heap operation.
Growth allocates a new object with the old one still rooted and charged.
The Script owner publishes
the replacement after preparing it. Physical capacity determines the managed
scan range, even for a nearly empty buffer. See the [sparse scan control](../performance/collections.md#script-collections).

For a physical `Buffer<Ref>` write, `PreparedBuffer::is_transfer()` selects
the [register transfer](../../crates/kagari-runtime/src/vm/native/transfer.rs).
`try_native` polls on entry when cancellation is enabled. Then
[`transfer`](../../crates/kagari-runtime/src/vm/native/buffer.rs) checks
the `u64` to `u32` index conversion with `tail_index`. `array_set_value`
uses a zero-distance insertion: check capacity, validate the non-null
reference, write once and run the barrier. The Unit result needs no
`finish_native` exit poll. The [installed JIT store](../spec/jit.md#managed-operations)
preserves this fault order and barrier.

`Buffer.fill` stays on the checked Native route, including for grouped Wide
and Product arguments. It is neither a slot move nor a Unit leaf. Check the
range without reserving an insertion slot. For a nonempty range encode once
using the linked physical layout. Product occupancy changes only in the
specified interval, even for zero-byte elements. Reference fills record one
range barrier. No poll splits the edit from the caller's metadata stores.
`Vec::from_repeat` initializes its entire fresh backing store this way.
`BitSet` tracks a logical word count separately from buffer capacity. It
fills every newly exposed interval with zero before setting the target bit,
including when reusing scalar slots after `clear`.

For example, inserting into a Vec with spare capacity validates the value and
both ranges before `shift_right`. The move and fill are one bounded operation.
Only ordinary non-failing stores may follow it before length and revision agree.
No poll separates these stores. Calls and taken back edges remain possible
interruption points. No rollback runs.

A separate `Guard` stays with the logical owner, not the replaceable buffer.
A read probe permits nested reads but excludes writes. An exclusive edit
excludes alias access to the protected slots. Script methods check access;
the [VM guard operations](../../crates/kagari-runtime/src/vm/native/guard.rs)
root the guard and save its previous state and Script frame depth before
entering a scope. No payload loan spans a callback. Explicit leave restores
the matching scope in that frame. On return, trap, cancellation, stack exhaustion
or unwind, cleanup restores the exiting suffix before retiring its roots or
reusing frames. A failed inner call must not release an outer probe.

### Library-owned collections

[std::collections](../../library/std/std/collections.kgr) declares the six
collection interfaces and explicitly re-exports the public names of private
submodules. For example, callers import `std::collections::Vec`, but the
canonical definition belongs to `kagari-std::collections::sequence::vec`.
`MutableList` and `MutableMap` inherit [Core's `IndexSet`](../../library/core/core/ops.kgr)
for their key and value types. Their `List` and `Map` views expose only
`Index` for subscripts. Neither protocol requires a Runtime collection kind.

Keep each container, its cursor and its implementations together. Put shared
policies in the closest common parent: [sequence](../../library/std/std/collections/sequence.kgr)
owns growth, formatting and list extensions; [hash](../../library/std/std/collections/hash.kgr)
owns the private table. [Content comparison](../../library/std/std/collections/comparison.kgr)
works across implementations through the public interfaces.
[Interface formatting](../../library/std/std/collections/formatting.kgr) uses
public cursors, while concrete formatters read their own storage directly.

The containers are shared Script structs with private fields. Inherent, generic
and interface calls use ordinary checked methods. Runtime has no Vec, deque,
table or cursor storage codec. During [indexed replacement](../spec/value-semantics.md#evaluation-and-assignment),
evaluated roots and keys stay live across calls and GC. No storage borrow,
probe or physical address spans the RHS. Each getter and setter selects the
[current implementation](../spec/module-activation.md#live-installations-and-call-selection)
through ordinary dispatch. A prior read does not authorize a later write.

The [Std cursors](../spec/collection-access.md#concrete-std-surface) with an
index reserve `u64::MAX` for a completed `None`. Even a BitSet position is
bounded by 64 times the `u32` backing extent. Heap traversal drops its guarded
cursor on exhaustion. Only a fused cursor bypasses collection read checks.

- [Vec](../../library/std/std/collections/sequence/vec.kgr) owns length and
  revision. `set` and `index_set` share `replace_at`, which checks the write
  guard and current bounds without changing the revision. Natural and keyed
  sorts call `Ord::cmp` in separate merge loops, leaving the comparator loop
  to concrete and dynamic `sort_by`. This avoids an extra closure and keeps
  its targets out of [comparator dispatch](../performance/collections.md#vec-sort-selection).
  Each stable merge stages a run in a second buffer before copying a complete
  permutation back. A later comparison failure
  can leave earlier merges in place, never a lost or duplicated element.
  `retain` and `dedup` use two indices and no scratch storage. Slots before
  `kept` are survivors in encounter order, `[kept, current)` contains rejects,
  and the unread suffix is untouched. An accepted item swaps with the first
  reject if there is a gap. All original edges remain traced through the last
  callback. A single `Buffer.release` then clears the rejected suffix before
  publishing the shorter length. Precheck the next revision at the first
  rejection; publish it immediately after a swap or truncation, with no call
  or back edge between mutation and publication. Rejection alone does not
  invalidate a cursor. See [failure and quota semantics](../spec/collection-access.md#foundation-algorithms).
- [VecDeque](../../library/std/std/collections/sequence/deque.kgr) owns the
  head and circular addressing. `index_set` checks the write guard and logical
  bounds before translating the offset from the current head. Replacement
  preserves length, order and revision. Growth copies the live runs in
  logical order; removal releases the vacated edge.
- [HashMap](../../library/std/std/collections/hash/map.kgr) and
  [HashSet](../../library/std/std/collections/hash/set.kgr) share a Script
  hash table (unit values for Set). `HashMap.index_set` delegates to `insert`
  and discards its result, preserving probe guards and structural invalidation
  on new keys. The table probes a power-of-two row buffer with triangular
  offsets, tracks occupied buckets with dense indices and rebuilds privately
  from stored hashes using the same probe sequence. These
  are implementation choices, not a [callback trace](../spec/value-semantics.md#hash-containers-and-user-obligations).
  An equal-key update writes one replacement row through the same checked
  Buffer store as insertion. The original key and revision survive. A callback
  trap prevents the pending edit, not completed effects elsewhere.
- [Ordered tables](../../library/std/std/collections/hash/ordered.kgr) share
  probe arithmetic with HashMap but own dense optional rows and a separate
  bucket-to-position index. Rows remember their bucket. A single overlap-safe
  array move, tail clear and scalar stores commit a shift removal before any
  loop or call. `indexed` bounds the prefix with current bucket positions.
  Finish pending suffix repairs before probing or deleting by position;
  positional reads need only the dense rows. A cancellation during repair
  cannot expose a stale bucket to a lookup. Swap removal updates one position.
- [BinaryHeap](../../library/std/std/collections/heap.kgr) owns a private Vec
  and an exclusive comparison guard. Mark order dirty before editing and
  clear the flag only after sifting completes. Floyd heapification repairs
  dirty storage and builds fresh heaps. Sifting swaps whole slots, never
  leaving a hole. Pop parks the maximum at the end until the prefix is ready.
- [BitSet](../../library/std/std/collections/bit_set.kgr) packs 64 indices per
  private `Vec<u64>` word. Derive cardinality and search positions from the
  words using bit counts rather than maintaining a second membership index.

Cursors retain the object and logical position, not a backing pointer. They
check the revision even before reporting exhaustion. Map iteration builds the
optional pair before advancing. A parked cursor holds no edit lease. See
[collection access](../spec/collection-access.md) for aliasing and reload.

[JSON](../../library/std/std/json.kgr) constructs and traverses the DOM through
these public collections. The [codec](../../crates/kagari-stdlib/src/json.rs)
exchanges a private preorder tape as managed text, not Rust collection views.
[Random streams](../../library/std/std/random.kgr), numeric reductions and
[String cursors and builders](../../library/core/alloc/string.kgr) likewise
keep state in Script. Their closed Native helpers do not need access to a
generic collection layout.

### Error reasons and diagnostic context

A trap carries the exact verified body and instruction origin when available.
Source-free executables retain source anchors and can expose locations and named
frames. A verified source attachment can resolve the corresponding text.
[Task dependency failures](../../crates/kagari-runtime/src/vm/async_failure.rs)
retain the original execution error and bounded spawn/await provenance,
independently of returned values and explicit backtraces. A reentrant
failure unwinds its own frame/scratch suffix before control returns to the Host
callback. Already committed effects remain visible.

### Background compilation and activation snapshots

The [tiered policy](../spec/jit.md#optional-background-compilation)
shares one [worker](../../crates/kagari-runtime/src/compact/jit/tier.rs)
across an engine's publications. The installation cursor orders worker
results with patch commits. Jobs hold weak destinations and selections
identify exact definitions. Compilation happens outside both the actor
snapshot lock and the semantic publication lock. A late result can merge only into
the same revision. A conflicting change invalidates
dependent entries through their final assumptions. Surviving eligible
callers can sample again. Already admitted turns retain their selected
view. Retained general entries keep their exact ABI and use ordinary
slots for updated callees.

Each published snapshot carries the [entry index](../../crates/kagari-runtime/src/compact/jit/tier/index.rs),
[leaf bindings](../../crates/kagari-runtime/src/compact/jit/bindings.rs)
and worker generation together. Modified pages detach on write. A new
semantic publication refreshes the actor's view. Otherwise an unchanged
worker generation reuses the cached view without locking or cloning a
directory. The same selection covers scoped Host calls, scheduled drives
and synchronous reentry. Missing optional machine entries retain the VM
route. See [native publication](runtime/reload.md#native-publication).

The worker ranks already queued jobs by additional entry samples, keeping
arrival order for ties. It drains this group before considering new jobs.
Every unstarted job counts toward the same eight-request limit. A full
queue retries on later samples without blocking the actor.

The worker charges emitted text and installed tables separately. When
live allocations occupy the budget, the requested root can sample again
after retirement frees space. If the compiled batch itself cannot fit,
discard that result. Smaller independent jobs and earlier entries remain
usable. A shared allocation releases its charge with its last owner.

## Test ownership

The [storage probe](../../benchmarks/README.md#storage-baseline) uses
`jit-dump` invocation counters separately from timing builds. In the
[frozen baseline](../performance/collections.md#storage-foundation-controls),
`retention_visits` counted distinct non-null objects per Host graph walk,
summed across walks. Neither GC tracing nor direct capability checks are
retention visits.
`call_replays` counts original calls handed from machine code to
`call_from_jit`, including ordinary bridges and misses, not interpreter
Native calls. Other effect callbacks account for the remaining helper sites.

Wire limits, typed operands, and proof rejection belong to Bytecode. Runtime owns
native admission and payload/Host loans, actor roots, GC, publication and task
lifetimes. SDK, CLI and Web cover their actual public routes: default artifact
loading, source-free execution, checked source preparation, and diagnostics and
lifecycle propagation. Strict-provenance Miri exercises focused heap and
reentry/loan witnesses. Full feature, backend and platform matrices belong to CI.

Use these boundary cases when changing more than one owner. They are
review criteria, not claims of passing coverage:

- Park v1, change the local bank sizes of a helper in v2, then resume.
  Pass both a string and a scalar, grow Scratch during synchronous Host
  reentry and force GC. Check the old resume PC, new callee, exact values,
  live literal, released dead local and once-only effects after the wait.
  An inner call on another actor on the same thread needs a distinct loan.
- Across three publications, keep an old closure live for one collection,
  then release it while its spawned job remains active. A later failure
  must identify the original spawn site without the diagnostic itself
  pinning code. Distinguish other live leases from diagnostics and check
  sibling actors collecting independently.
- Store a scoped Host proxy in a static, unwind and restore outer
  reservations. After slot reuse the static still roots the old proxy;
  access and direct export must fail without touching the new occupant.
  When replacing a traced payload's sole child,
  protect the displaced edge before the loan ends and force collection at
  the next legal boundary. Neither a raw loan nor a pending write may park.
- For a proposed fast path, count warmed Rust and managed allocations
  separately, inspect actual machine entry, spills and helper transitions,
  and compare matched calls with binding and compilation excluded. Keep a
  trapping or collecting fallback as an independent control.
