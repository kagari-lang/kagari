# Native Interop Ergonomics Design

> **Status** — NI01 through NI03 passed focused local acceptance. NI04 is active. Examples sketch the target API.
> The [embedding API](spec/embedding-api.md) and [Host interop specification](spec/host-interop.md)
> describe the current workspace interfaces.
> See [async execution](async-execution-design.md), [module activation](spec/module-activation.md)
> and the [joint rollout](implementation-roadmap.md#interop-diagnostics-and-incremental-builds).

## 1. A skill purchase across the host boundary

A game script receives a purchase request, looks up a skill in a large Rust
configuration table and awaits a Rust service. These operations have different
ownership requirements. The request can be copied, one skill should keep its
configuration snapshot alive, and a change to a live player's gold must reach
the original Rust object.

| Operation | Baseline | Proposed API |
| --- | --- | --- |
| Pass a request with repeated items and a map | [DTO codecs](../crates/kagari-runtime/src/vm/dto/types.rs) lack variable-length collections | Derive `KagariValue` and register with `m.value_type::<BuyReq>()` |
| Read one skill on several actors | [NativeData](../crates/kagari-runtime/src/native/payload.rs) requires recursively checked fixed data and cannot hold an `Arc` | Return `Option<Shared<SkillCfg>>` from a projection of the table |
| Update a live player | [Scoped and registered Host access](spec/host-interop.md#external-host-access-and-scope) already check loans and liveness | Use `m.host_type::<GamePlayer>()` and `m.method` for checked synchronous operations |
| Await a structured reply | [Spawned quote and queued payment](../crates/kagari/tests/sdk_values/purchase.rs) | Register `m.async_func` and await `actor.call_async` with a typed result |

Keep the player loan inside a synchronous operation. If the purchase needs a
player update after the RPC, pass an owned ID to the service and acquire fresh
checked access when applying the result. The service owns any reservation or
transaction that must span the wait.

The same SDK also needs to handle a button click after a window closes and
an asynchronous save after script execution stops. The [application scenarios](#application-scenarios)
identify which guarantees belong to the SDK and which belong to the host.

## 2. Three object models

Choose the representation by asking what keeps the object alive and where a
write lands. Synchronous and asynchronous calls use the same three models.

| Model | What Kagari holds | Lifetime and effect of writes |
| --- | --- | --- |
| **Value** | A Kagari value encoded from Rust fields | The actor owns the converted data. Changing a writable field leaves the Rust input unchanged. |
| **Native** | A GC object with a Rust payload or a strong share of one | A method can edit an exclusively held payload under a checked loan. Shared projections only expose reads. GC retirement releases the actor's ownership. |
| **Host** | A checked proxy to external Rust state | The host controls access and lifetime. An authorized write changes the live Rust object. |

**Value.** Encoding and decoding operate directly on typed values without an
intermediate byte stream. An explicit `NativeRoot<T>` field retains the identity
of that object, as in [value interop](../crates/kagari/examples/value_interop.rs).
A plain DTO field carries an independent snapshot. Use `Root<T>` when Rust needs
to keep the same Kagari value alive across calls.

**Native.** The first owned form is a fixed, edge-free payload such as a counter.
`Shared<T>` is the shared ownership form of Native. Each actor owns its own GC
handle and may retain the same immutable Rust allocation. A general owned
payload containing arbitrary Rust containers or user-defined destructors needs
a separate storage and accounting contract and remains outside NI01–NI04.

**Host.** [Runtime::scope_host](../crates/kagari-runtime/src/api/runtime.rs)
lends an external `&mut T` for one synchronous activation. Its proxy cannot
escape through a result, aggregate, closure or parked Future.
[Runtime::register_host](../crates/kagari-runtime/src/api/runtime/host.rs)
moves a payload into the actor's Rust `HostStore`. `root_host` creates a proxy
and `remove_host` revokes it. Keeping a proxy alive cannot prevent revocation.
Both routes validate actor, declaration, generation, access and loan conflicts.
A readonly Host view restricts that alias. Another authorized alias may write.

### 2.1 Type registration

| Rust derive | ModuleBuilder registration | Script representation |
| --- | --- | --- |
| `KagariValue` | `m.value_type::<BuyReq>()?` | Ordinary `BuyReq` |
| `NativeType` | `m.native_type::<Counter>()?` | Opaque `Counter` |
| `SharedType` | `m.shared_type::<SkillCfg>()?` | Readonly Native `SkillCfg`, carried by Rust `Shared<SkillCfg>` |
| `HostType` | `m.host_type::<GamePlayer>()?` | External `Player` with the rename below |

The derive supplies the short Rust name by default. `#[kagari(name = "Player")]`
overrides it. The enclosing [ModuleBuilder](../crates/kagari/src/module.rs)
supplies the provider's module identity. Explicit canonical paths and Native
target descriptors must match the installed declarations. Keep
`EngineBuilder::authorize_dto::<T>()` for an existing script-owned schema.
It grants a separate permission and cannot be inferred from a matching name.

Low-level [ManagedType::TARGET](../crates/kagari-runtime/src/native/managed.rs)
requires a complete identity at derive time. For provider-defined types, resolve
the short name against the module owner when building the installation and
carry that exact binding through callback preparation, root creation and
source-free linking. Reject duplicate names, conflicting explicit targets and
ambiguous bindings before execution. Never use a process-global Rust type map.

`NativeType` combines the ordinary [derive pair](../crates/kagari-derive/src/lib.rs)
`NativeData` and `KagariType` at the SDK boundary. Retain the recursive
`NativeData` safety proof, the `Copy + Debug + Send + 'static` bounds and exact
target checks. The macro cannot grant direct editing to a type containing
references, hidden roots or an `Arc`.

### 2.2 Example registration and call

The following sketch assumes a host-provided `Arc<ConfigTable>`, a spawner and
a service returning `Result<BuyResp, String>`. The host only exposes projected
skills. The table itself needs no script declaration.

```rust
#[derive(KagariValue)]
struct BuyReq {
    skill_id: i32,
    items: Vec<i32>,
    attrs: BTreeMap<String, i32>,
}

#[derive(KagariValue)]
struct BuyResp {
    remaining_gold: i32,
}

#[derive(Clone, Copy, Debug, NativeType)]
struct Counter {
    value: i32,
}

#[derive(SharedType)]
struct SkillCfg {
    price: i32,
    damage: i32,
}

#[derive(HostType)]
#[kagari(name = "Player")]
struct GamePlayer {
    gold: i32,
}

let configs = Shared::from_arc(config_table);
let engine = Engine::builder()
    .with_async_spawner(spawn)
    .module("game", |m| {
        m.value_type::<BuyReq>()?;
        m.value_type::<BuyResp>()?;
        m.native_type::<Counter>()?;
        m.shared_type::<SkillCfg>()?;
        m.host_type::<GamePlayer>()?;

        m.method("Counter", "reset", |c: &mut Counter| c.value = 0)?;
        m.method("SkillCfg", "damage_at", |s: &SkillCfg, level: i32| {
            i64::from(s.damage) * i64::from(level)
        })?;
        m.func("get_skill", move |id: i32| {
            SharedMap::from(configs.project(ConfigTable::shared_skills())).get(&id)
        })?;
        m.async_func("buy", |cancel: CancellationToken, req: BuyReq| {
            rpc::buy(cancel, req)
        })
    })?
    .build()?;
```

The script entry checks the lookup before starting the service.

```text
use game::{BuyReq, BuyResp, buy, get_skill};

pub async fn purchase(req: BuyReq) -> Result<BuyResp, String> {
    match get_skill(req.skill_id) {
        Some(_) => buy(req).await,
        None => Err("unknown skill"),
    }
}
```

The outer `?` handles execution failure. The host can still inspect a business
error returned by the script.

```rust
let program = engine.compile(source)?;
let purchase = program.bind_async::<(BuyReq,), Result<BuyResp, String>>("purchase")?;
let mut actor = program.actor();
let reply: Result<BuyResp, String> = actor.call_async(purchase, (req,)).await?;
```

### 2.3 Names and receiver selection

- `Runtime` is the Rust type. An actor is one isolated execution instance.
  Use `actor` as the example variable returned by `program.actor()`.
- `NativeRef<'call, T>` denotes call-scoped access. `Root<T>`, `NativeRoot<T>`
  and `HostRoot<T>` keep actor-local values or proxies alive. `Shared<T>` owns
  a share of Rust data independently of the actor. The existing `SharedHost`
  and `UniqueHost` markers specify shared and exclusive Host loans.
- `m.method(receiver, name, callback)` uses the installed receiver declaration.
  Owned Native and Host receivers admit `&T` or `&mut T` subject to declared
  access. Shared admits only `&T`. Reject a mutable Shared receiver at
  registration. Host methods use the checked Host loan protocol. Keep
  `m.host_func` and `HostCtx` for explicit policy and synchronous reentry.
- A type may use `#[derive(KagariValue, SharedType)]`. Register the two
  representations independently. `PlayerProto` and `Shared<PlayerProto>` have
  distinct checked identities even when they share a short name. The Shared
  declaration supplies its own field schema and works without a Value binding.
  Resolve the receiver among installed Native and Host declarations. Reject
  ambiguous receiver names. A Rust `TypeId` alone cannot select an access policy.
- Passing `T` selects value conversion for a registered DTO. Passing
  `Shared<T>` retains the snapshot. An explicit `to_owned()` conversion may be
  offered when both schemas are installed and conversion limits apply.

## 3. Architecture and API contracts

### Provider contract

NI01 defines one callback-free description of the script-visible provider.
Build it from the [resolved module declarations](../crates/kagari/src/module.rs#L351)
after resolving owner identities and before attaching Rust callbacks.
Derive compiler inputs, editor declarations and deterministic semantic
fingerprints from the same facts. Keep the existing independent installation
and authorization checks. [IB04](incremental-build-and-target-layout-design.md#host-inputs)
owns the file encoding and validation of imported contracts.

| Include in the semantic contract | Keep outside its semantic fingerprint |
| --- | --- |
| Exact provider, module and declaration identities, generic parameters and constraints | Importer-local aliases, display names unrelated to resolution and source offsets |
| Value, Native and Host representations, field types and access, Shared projections and readonly restrictions | Rust allocation addresses, private Rust storage and current snapshot contents |
| Callable signatures, receiver loans, synchronous or asynchronous behavior and required adapter operations | Callback addresses, captures, spawners and actor-local handles |

Bind aliases in the importing package's environment. Preserve separately
validated parameter names, display signatures and optional declaration origins
for [diagnostics](compiler-diagnostics-ux-design.md#source-locations).
NI02 extends the contract for async calls and NI03 for Shared projections.
An unchanged semantic fingerprint permits checking for reuse. It grants
neither permission to call Rust nor compatibility with a live installation.

### 3.1 Value collections

Use the existing packed Kagari array as the variable-length DTO representation.
The [array contract](../library/core/core/array.kgr) works without loading Std.

| Rust input | Default Kagari representation |
| --- | --- |
| `Vec<T>`, `Box<[T]>`, `VecDeque<T>` | `[T]` in iteration order |
| `Vec<u8>` | Packed `[u8]` with no UTF-8 conversion |
| `HashSet<T>`, `BTreeSet<T>` | `[T]` |
| `HashMap<K, V>`, `BTreeMap<K, V>` | `[(K, V)]` |

Use the generic vector codec for bytes with the packed byte storage path.
Count elements against `ConversionLimits::max_nodes`, check nesting and string
budgets, and observe cancellation in bounded chunks. Check lengths and
allocation limits before reserving space. Preserve the Rust iterator order
during encoding. Hash container order has no stability guarantee.

In the example, `req.attrs` is an array of pairs. A script can iterate over the
pairs. To support `req.attrs.get("atk")`, select a concrete map adapter on
the Value field or read a shared map view. The proposed attribute selects a
registered script collection by its exact path.

```rust
#[derive(KagariValue)]
struct Ranking {
    ids: Vec<i32>,
    #[kagari(as = "std::collections::HashMap")]
    scores: BTreeMap<i32, i64>,
}
```

`CollectionCodec` binds a checked batch constructor and exporter. For example,
a map adapter could expose `from_entries([(K, V)])` and `to_entries(self)`.
On encode, create and root the array, then call the constructor once. On
decode, call the exporter once, root its output and decode the array. Resolve
both operations at link time, including the exact element types, access and
provider identities. Propagate traps and completed effects. Run script calls
outside Native payload loans and without live borrowed string views.

For default array-to-Rust conversion, reject duplicate map keys and set
elements under the destination collection's equality or ordering rules.
Report the offending element index and field path. Discard the partially
constructed Rust value. Preserve effects completed before conversion failed.
An explicit adapter follows its declared collection semantics.

Record each required constructor or exporter, its provider and concrete type
arguments as a demand of the consuming conversion. A script can pass a
`Ranking` without ever naming `from_entries`. The compiler must still retain
the required operation in stripped bytecode. Diagnose an unavailable operation
with the DTO, field, expected signature and collection provider. The collection
owns its layout, hashing and ordering.

### 3.2 Shared Native projections

A `Shared<T>` retains a strong reference to the original Rust allocation.
Create it with `Shared::new(value)` or `Shared::from_arc(owner)`. A borrow
from `as_ref()` lasts at most as long as the handle. The derive supplies a
typed selector for each exposed field. For example,
`config.project(ConfigTable::shared_skills())` keeps the table alive.
For optional selection use a checked collection `get`. An arbitrary Rust
closure is insufficient evidence that the returned address belongs to
the immutable graph.

A child keeps the root alive after the parent handle drops. A single retained
skill can therefore keep the entire table resident. Each actor allocates and
accounts for its own handle. The host owns the budget for the backing table.
The collector releases one strong reference when it retires the payload.
Finalization time is unspecified.

Reuse [Native payload storage and teardown](../crates/kagari-runtime/src/heap/storage/native.rs)
with a dedicated checked payload contract. Shared storage has zero managed
edges, cannot hide actor roots or Host capabilities, and cannot reenter the
heap during destruction. It requires no `HostStore` registration. Validate the
installed payload and projection types before invoking an accessor.

**Safety requirements.** Rust 1.100.0 documents the ownership and thread
safety of [Arc](https://doc.rust-lang.org/std/sync/struct.Arc.html#thread-safety).
Strong ownership protects the allocation's lifetime. `Send + Sync` still
admits locks and atomic mutation. Require audited snapshot storage and
accessors throughout the reachable data, including the root behind projected
children. Reject interior mutation, invalidatable element locations and
unverified custom projectors. A higher-ranked selector ties the borrow to its
input lifetime but cannot prove all these properties.

Keep the representation private. If an implementation caches a projected
pointer, document why the target remains valid at a stable address for the
owner's lifetime and why access and destruction are safe on another worker.
[NonNull](https://doc.rust-lang.org/std/ptr/struct.NonNull.html) supplies
neither `Send` nor `Sync`. Gate cross-thread support on that proof. The
initial sketches use sized targets. Slice and trait-object projections would
also require preserving [pointer metadata](https://doc.rust-lang.org/reference/dynamically-sized-types.html).

#### Readonly collections

Use the names and widths of [List, Map and Set](../library/std/std/collections.kgr).
Every view has `len() -> u64` and `is_empty() -> bool`.

| Rust adapter | Built-in sources | Additional script operations |
| --- | --- | --- |
| `SharedList<T>` | `Vec<T>`, `Box<[T]>`, `[T; N]`, `VecDeque<T>` | `get(index: u64) -> Option<Elem>`, `list[index] -> Elem` |
| `SharedMap<K, V>` | `HashMap<K, V>`, `BTreeMap<K, V>` | `get(key: K) -> Option<Val>`, `contains_key(key: K) -> bool` |
| `SharedSet<T>` | `HashSet<T>`, `BTreeSet<T>` | `contains(value: T) -> bool` |

Check index conversion before using a Rust index. A missing key or out-of-range
`get` returns `None`. Out-of-range indexing traps at the script expression.
Scalar reads copy the value. Reading a string materializes only that string
under the actor's limits. A nested object yields a projected `Shared<Child>`
without copying the child or container. Third-party wrappers must satisfy the
same projection contract. Claim a Std interface implementation only when the
full contract, including iteration, is available.

### 3.3 Asynchronous calls and completion

#### Registration and production

[EngineBuilder](../crates/kagari/src/engine/builder.rs) accepts an optional
`with_async_spawner` callback of type `Fn(BoxFuture) + Send + Sync + 'static`,
where `BoxFuture` denotes `Pin<Box<dyn Future<Output = ()> + Send + 'static>>`.
Resolve this dependency when installing reusable modules into the Engine.

| API | Contract |
| --- | --- |
| `m.async_func(name, callback)` | Accept an optional leading `CancellationToken` and owned inputs. Spawn the returned `Send + 'static` future. Reject installation if the spawner is missing. |
| `m.pending_func(name, callback)` | Pass `Completion<R>`, a producer token and owned inputs to a callback returning `Result<(), NativeFault>`. A host queue can finish the operation without a spawner. |
| `actor.pending::<T>()` | Create an actor-local Future input and a detached `Completion<T>` for a host producer. |
| `NativeCtx::pending::<T>(start)` | Create a cold `PendingNative` result. Start the producer once, on first drive, with its endpoint and cancellation token. |

Both registration paths preserve [cold producer semantics](spec/host-interop.md#registered-cold-producers-and-vm-waits).
Snapshot arguments on the actor before dispatch. Workers receive only eligible
owned Rust data. Keep the async result adapter and its conversion context
internal to Runtime. Users need no extra result trait. Reuse the
registered codecs for scalars, strings, DTOs, arrays, `Option`, `Result` and,
in NI03, `Shared<T>`. Validate nested fields too. A DTO containing an actor-local
root cannot become a detached message merely by implementing `Send`.
Derive the exact script result and its actor-local carrier from the installed
schema. For example, `Completion<String>` sends a Rust string while the existing
low-level Future input uses `StringRoot`.

```mermaid
sequenceDiagram
    participant Script as Kagari script
    participant VM as Actor driver
    participant Worker as Rust service
    Script->>VM: buy(req).await
    VM->>Worker: Start once with owned request and producer token
    VM-->>Script: Park if pending
    Worker->>VM: Publish Rust result and wake driver
    VM->>VM: Check cancellation, encode and root result
    VM-->>Script: Resume with Result<BuyResp, String>
```

`Completion<T>::complete(value)` returns `Result<bool, ExecutionError>`.
`Ok(true)` means the endpoint accepted the value. Actor conversion can still
fail. Late or duplicate completion returns `Ok(false)`. `fail(HostError)`
returns whether failure won the same one-shot race. An unfinished endpoint
dropped normally cancels the pending input. Catch a spawned task panic and
publish a Host failure before releasing the endpoint. Retain the existing
ability to attach independent waiters to one string producer, including after
completion. Keep `pending_string_waiter` typed to `&Completion<String>`.
Sharing an already produced string has a defined replay policy. A general
owned DTO may be consumed on its first conversion.

#### Calling and driving

| Operation | Synchronous | Asynchronous |
| --- | --- | --- |
| Bind script entry | `program.bind` | `program.bind_async` |
| Call | `actor.call` | `actor.call_async(...).await` |
| Call with a token | `actor.call_with_cancel` | `actor.call_async_with_cancel(...).await` |
| Manage scheduling explicitly | — | `actor.submit`, `actor.submit_with_cancel`, `actor.drive_ready` |
| Drive until idle | — | `actor.drive_async().await` |

[Executable::bind_async](../crates/kagari/src/program.rs) and
[Runtime::submit](../crates/kagari-runtime/src/api/runtime.rs) accept
`CallParameters` and `CallResult` through the same
[typed call conversion](../crates/kagari-runtime/src/api/runtime/conversion.rs).
Prepare inputs once before suspension, keep the raw outcome rooted, then
decode an owned result on the actor. Preserve low-level direct and rooted
inputs and detached outcome observation. No borrowed argument or receiver
loan may enter the saved task.

`Runtime::call_async` and `Runtime::call_async_with_cancel` take an
`AsyncFunc<A, R>` and its typed inputs. The latter takes a trailing
`&CancellationToken`. Both return `Result<R, ExecutionError>` when awaited.
`Runtime::drive_async` yields `Result<(), ExecutionError>`. Implement these
on the Runtime owner re-exported by the SDK, using `std::future::poll_fn` and
the existing [driver](../crates/kagari-runtime/src/vm/driver.rs).

- Submit once. After each drive, check the requested outcome independently
  of other waiting tasks. `drive_async` finishes only at `Idle`.
- On `Waiting`, arm the one-shot waker with the existing readiness recheck
  before returning `Pending`. Arrange another poll for `Runnable`. Preserve
  the [FIFO and cancellation policy](spec/execution.md#owned-interpreter-driving).
- `submit_with_cancel` covers factory evaluation and admission. After admission,
  the caller of `submit` uses `Task::cancel`. The convenience call owns its
  task and must propagate token cancellation while parked as well. Dropping
  that call requests cancellation of its task. The actor drains cleanup on
  subsequent driving.
- Retiring an owned pending operation signals its producer token. Closing a
  scope retires the work it owns. Cancelling one waiter of a shared Task
  leaves the independent producer and other waiters intact.

#### Long-running actors and backpressure

`call_async` holds `&mut Runtime` until it returns or is dropped. A server
awaiting player A's purchase this way cannot use that borrow to submit
player B's movement. A long-running host instead gives one event loop
exclusive ownership of the actor.

1. Accept owned network messages, UI events and timer expirations through a
   bounded host queue. The host sets queue and in-flight limits. Reject an
   excess purchase explicitly. Coalesce replaceable updates such as pointer
   movement only when the application permits it. Keep wakes and shutdown
   signals deliverable even when the input queue is full.
2. Admit a bounded batch with `submit`, retaining each task and its owner.
   Drive ready work, collect outcomes, release capacity and drain unobserved
   task failures via `take_task_event`. On `Waiting`, arm `set_task_waker`
   before sleeping. Listen for both driver wakes and new host input, including
   when every currently admitted request is parked. At `Idle`, wait for host
   input. Timers and worker threads only signal or enqueue work.
3. On timeout or disconnect, cancel the request or close its session scope.
   On shutdown, stop admission, detach event sources, cancel owned work and
   drive retirement before releasing actor resources. Late replies cannot
   resume retired tasks. The host reconciles any completed external effects.

The [driver](../crates/kagari-runtime/src/vm/driver.rs#L617) drains ready work
until completion or a real wait. Bounding new input cannot bound the duration
of a drive. Measure frame latency under load. Keep long work off the UI
thread and use the existing cooperative cancellation policy where appropriate.

#### Error boundaries

Use the [shared failure classification](compiler-diagnostics-ux-design.md#failure-classification)
at the SDK boundary. Preserve the failing stage and typed cause.
Use `kagari::Error` for SDK configuration, installation, compilation and binding
errors. Runtime calls report `ExecutionError`, including the conversion stage
when applicable. Preserve completed effects on output conversion failure.
A transport failure or contained worker panic reports
`RuntimeErrorKind::HostCallFailure` at the script await. A business
`Result::Err` is an ordinary script value and can be handled with `?` or
`match`. A Rust callback can return that business result directly.
Use the explicit failure endpoint for transport errors in a pending callback.

### 3.4 Method registration and execution

#### Synchronous Host methods

Extend `func`, `func_with_ctx`, `async_func` and `pending_func` to eight user
arguments and `method` to six. Exclude the receiver, context, completion and
injected token from those counts. The following examples assume the host
provides a message sink and an inventory snapshot on `GamePlayer`.

```rust
m.method("Player", "send_message", |p: &mut GamePlayer, text: &str| {
    p.send_message(text)
})?;
m.method("Player", "inventory", |p: &GamePlayer| {
    p.inventory_snapshot()
})?;
```

The [Host method contract](spec/host-interop.md#function-registration)
extends the [bytecode verifier](../crates/kagari-bytecode/src/catalog/host_calls.rs)
and the [Runtime binding](../crates/kagari-runtime/src/native/binding/callback.rs).
The explicit `HostFn` route retains its own handle, scalar and tuple rules.
Receiver authority comes from the first Host passing style. Both shared and
exclusive callbacks can mutate captured services. Installation checks all
passing styles, effects, the Rust payload and exact signature independently
of verification. Field access is checked separately.

Support scalars, owned strings, DTOs, collections, `Option` and `Result` in
either direction, plus `&str` inputs and installed `Shared<U>` handles. For a call
such as `player.send_message(format_reward(item))`, follow the
[callback staging rules](../crates/kagari-runtime/src/native/binding/callback.rs).

1. Evaluate the receiver and arguments once, left to right. Root live values
   and finish all potentially allocating or reentrant argument conversions.
2. Revalidate the receiver, generation, authority and loan conflicts. Lend
   the strings and acquire the declared shared or exclusive Rust access
   through the [Host accessors](../crates/kagari-runtime/src/vm/native/host.rs).
   The convenience method cannot suspend, collect or reenter during the loan.
3. Release borrowed views and payload loans before encoding owned results.
   An input failure prevents the method from running. An output conversion
   failure preserves a message already sent. Explicit reentry still follows
   the [Host callback rules](spec/host-interop.md#function-registration).

#### Backend compatibility

Preserve [Host storage and parking checks](../crates/kagari-runtime/src/vm/host.rs),
including nested references, across existing execution backends. Exercise
the [registered Host call route](../crates/kagari/tests/compact_jit/reference_calls.rs)
and verify the observed backend when claiming native coverage. Shared
storage alone does not install Host state. The separate JIT project owns
guard changes, inlining, call and allocation optimizations.

### 3.5 Script reload and host data updates

Script reload follows the existing [call selection](spec/module-activation.md#live-installations-and-call-selection)
and [publication rules](spec/module-activation.md#publication-boundary).
Once the host builds an `Engine`, its Rust-provided types, fields, methods,
payload layouts and binding contracts stay fixed for that installation.
This applies to `KagariValue`, `NativeType`, `SharedType` and `HostType`.
Reject a script update that requires an unavailable Rust field or method
before publication. Changing the Rust contract requires a new installation.

For example, a script can change its damage formula from `cfg.damage * 2` to
`cfg.damage * 3` using the same installed field. Independently, the host can
replace the `Arc<ConfigTable>` used for new lookups. A retained
`Shared<SkillCfg>` keeps its original snapshot alive across both changes.
New lookups through the host use the replacement table. Neither operation
migrates existing objects or changes their Rust layout.

### 3.6 Later Host integration

The following contracts guide the current design. The API names are sketches
for later work. NI01–NI04 can use explicit Host arguments, named script
entries and host-owned event queues without these extensions.

#### Actor data and entity lookup

An installed closure can run on several actors. Capturing a single `World`
in it would route every room to the same world. Separate three lifetimes.

| Owner | Examples | Access |
| --- | --- | --- |
| Engine installation | Database pool, configuration service | Thread-safe captures shared by installed callbacks |
| Actor | World, room, UI command sender | Typed data supplied at actor creation |
| Call or task | Request ID, session generation, deadline | Explicit inputs and cancellation token, with owned values across waits |

For example, register one operation that reads the calling actor's world.
Two actors created from the same `Program` can then report different counts.

```rust
// During module registration
m.func_with_ctx("online_count", |cx: &mut NativeCtx| {
    cx.with_data::<GameContext, _>(|game| game.world.online_count())
})?;

// After linking
let room_a = program.actor_with_data(context_a);
let room_b = program.actor_with_data(context_b);
```

The actor owns its Rust data outside the GC heap. Check its declared type
and borrow state before access. No reference can escape the accessor, overlap
reentry or cross suspension. Keep the [Runtime transfer contract](project_goal.md#ownership-and-state).
This follows the per-store lookup in [Wasmtime 53.0.0-dev Caller](https://docs.wasmtime.dev/api/wasmtime/struct.Caller.html#method.data_mut).
Kagari additionally scopes access around its own loan and GC boundaries.

For a host that already owns an entity registry, retain an opaque
`PlayerRef` as fixed Native data carrying a world identity, slot and
generation. Issue it through the host. Resolve it against the current world
and check authorization on every operation. A removed entity, recycled slot
or foreign world yields an explicit stale or invalid target error. Resolve
again after an await. The key cannot extend a loan or keep an entity alive.
Keep [direct Host storage restrictions](../crates/kagari-runtime/src/vm/host.rs#L336)
intact. Start with application-defined keys before considering generic
Runtime support.

#### Script callbacks and subscriptions

Rust can already bind a public script entry by path. A user-created closure
also needs its captured environment. A proposed `Callback<A, R>` would let a
checked registration accept a script callable with an exact signature and
invoke it later through `actor.call_callback(&callback, inputs)`.

- The owning actor validates installation, signature and capture eligibility
  before retaining the callable. Root the captured environment explicitly.
  Reject scoped Host captures and invocation on a foreign actor. Release
  payload loans before invoking script.
- Keep callback roots in an actor-owned subscription table. Other threads
  send only an owned event and a subscription key with a generation. Check
  that generation at dispatch, including after a slot is reused.
- A session, entity, widget or window owns its subscriptions and timers.
  Explicit cancellation and owner teardown detach the event source, invalidate
  the key and release the root exactly once. Discard queued events for a
  cancelled subscription. Already admitted calls retain their own roots and
  follow task cancellation rules. Avoid a cycle in which a widget keeps a
  closure alive and the closure keeps the widget alive. [mlua 0.12.3 RegistryKey](https://docs.rs/mlua/latest/mlua/struct.RegistryKey.html)
  illustrates the lifetime risk of retaining script values in Rust.
- A named handler selects the current implementation at invocation. A saved
  closure keeps its selected body and captures. Its ordinary inner calls
  select current implementations. A queued host event has no selected body
  until admission. An admitted queued invocation already owns its selection.

#### UI threads and owned resources

Keep thread-affine windows and renderers on the UI thread. For an imperative
UI, scripts retain validated widget keys and emit commands. For a declarative
UI, `render(state)` returns a Value tree and Rust owns reconciliation, layout
and painting. Use a thread-safe proxy like [winit 0.30.13 EventLoopProxy](https://docs.rs/winit/0.30.13/winit/event_loop/struct.EventLoopProxy.html#method.send_event)
to deliver commands to the owning loop. Handle a closed loop explicitly.
Route input events back through the actor queue. Direct access to a
thread-bound frame would require a separate execution model review.

Owned Native values such as an image buffer or a text builder need a
contract for indirect allocation accounting, exclusive edits, retained
edges and non-reentrant teardown before admitting non-`Copy` payloads.
For resources requiring prompt release, expose an idempotent `close()`
and reject operations after close. Define how outstanding operations release
their leases. GC provides fallback cleanup, with destruction routed to the
owning thread where required.

#### High-frequency operations

Use individual fields for occasional reads and methods for complete business
operations. For a world update, compare repeated position reads and writes
with a single `query_nearby` snapshot followed by `apply_commands`. Define
ordering, stale targets and partial failure before batching. Preserve each
completed effect. Compare equivalent workloads before adding a new buffer
or borrowed slice API.

## 4. Cross-cutting requirements

- **Installation.** Export exact declarations for all representations and
  callback signatures. Verify identical demands from source and stripped
  `.kbc`. Bind Rust adapters on installation. Serialized declarations cannot
  grant Rust access by themselves.
- **Isolation.** Each actor owns its heap, roots and Host proxies. Completion
  transports eligible Rust values. Shared snapshots can outlive individual
  actors. Apply the same loan and root cleanup on traps, cancellation, stack
  exhaustion and synchronous reentry.
- **Resources.** Apply conversion budgets, actor heap limits and bounded
  cancellation checks to all conversion paths, including asynchronous results.
  Preserve the [execution cancellation policy](spec/execution.md#opt-in-execution-cancellation).
- **Reload.** Keep installed Rust contracts fixed. Preserve the selected
  providers and type environments of admitted work and the snapshot identity
  of retained projections.

## 5. Implementation plan

Replace superseded SDK entrypoints directly
in their owning phase. Migrate call sites, examples, exported declarations,
tests and the embedding guide together. Keep the current usage guide accurate
until the corresponding implementation lands.

### NI01 — Registration, Value collections and synchronous methods

**Implemented and checked locally.** The SDK resolves custom modules in canonical order and
derives a [registration fingerprint](spec/embedding-api.md#registered-module-identity)
from their callback-free declarations. The source capture separately
retains document and environment identity. Keep field, parameter and variant
order semantic. Assign method owners after sorting by receiver and name.
For instance, reversing the registration of `Config` and `Bonus` must still
bind both `multiplier` methods in a previously stripped program.

[Rust 1.89 definition paths](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_hir/src/definitions.rs)
combine a parent and disambiguated component. Kagari controls the order of
its generated provider documents, so it can assign deterministic impl
occurrences before constructing exact paths. Use the existing portable
definition table and checked declaration records for both fingerprints.
Registration also needs the standalone Value schemas absent from executable
evidence. IB04 owns the external representation.

`value_type` replaces `dto`. Explicit and nested registration can occur in
either order. Synchronous functions accept eight arguments and Native
methods six, excluding injected parameters. [Module registration](spec/embedding-api.md#registered-module-identity)
now takes short or exact Native and Host names from their derives.
The installation resolves Native payloads before constructing DTO graphs
and preparing callbacks. The linked image includes the reverse mapping
only for the payloads it admitted. This lets `root_native` and typed calls
resolve module-relative carriers without guessing the owner of a nested
DTO field. An explicit low-level `ManagedType` still has a static target.

[Owned collections](spec/embedding-api.md#registered-module-identity)
use Core arrays. The existing scalar and reference array allocation paths
own the layout. A derived carrier selects a checked codec that resolves
nested records during provider preparation and again against the linked
schemas while converting. For example, an `Option<Item>` inside an inventory
uses the same exact `Item` declaration as a callback receiving `Vec<Item>`.
Low-level static carriers keep their context-free type contract.

Encoding fills rooted private scalar storage directly. A reference array is
initialized only after validating and rooting every child. Decoding retains
a snapshot of the immediate edges or scalar bits, bounded by the conversion
node budget. This preserves the pre-visitor values if another alias mutates
a later element during the first visit. Duplicate detection uses destination
insertion during the same indexed walk. These codecs implement the direct
Value path. The separate Serde visitor still accepts its existing subset.

The first batch operations are [HashMap::from_entries and to_entries](spec/collection-access.md).
Std owns hashing, duplicate handling and iteration. For example, exporting
a map of mutable records needs a fresh pair for each row, even though each
record remains shared. Generic pair repetition cannot prove the restrictions
on [repeat arrays](spec/value-semantics.md#repeat-arrays-and-bulk-replacement).
Std fills a typed Buffer before requesting a [checked prefix copy](spec/builtins.md#backing-storage-and-guards).
[OpenJDK 21 GA ArrayList.toArray](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/java.base/share/classes/java/util/ArrayList.java#L347-L349)
also copies the logical prefix into independent storage. In Kagari, the
collection supplies the count and a vacant managed slot cannot be published
as an ordinary array element. The sealed operation checks vacancies before
allocation, retains the original bank across the allocation poll and copies
to private storage before publication.

[Explicit Value field adapters](spec/embedding-api.md#registered-module-identity)
now bind the installed Std HashMap. A named field supplies the pair array.
Registration records the exact library owner and public spelling. A generated
module receives its Std alias when its package scope is combined with the
installed provider scopes. The same field demand contributes to the provider
fingerprint and source capture. Script-owned authorizations only affect
the latter.

[Rust 1.89's monomorphization collector](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_monomorphize/src/collector.rs#L1319)
starts from roots selected outside ordinary call traversal. Kagari has a
separate source-free loader and mutable publications. On the first activation
of a DTO owner, the compiler resolves the two public script methods and
queues their concrete applications through ordinary demand closure. The
installer independently checks each admitted field against public tables
and the actual named slots. The linked `CollectionCodec` belongs to that code
lease. Its inner calls use ordinary reentry and select current bodies. No
source analysis or host authorization is embedded in the executable.

Synchronous Host methods use the installed schema and the existing Host store
reservations. A separate immutable view of argument strings lets the Runtime
lend them alongside a payload without lending the VM. The same field and
method reservation guards handle scope exit, conversion failures and unwind.
The [SDK method case](../crates/kagari/tests/fixtures/sdk/host-methods.kgr)
checks input rejection before mutation, committed mutation on output failure
and a subsequent successful write. The module sample checks readonly fields,
independent same-name payloads and rejection of an exclusive stripped import
against a shared method. The adapted ranking also passes through a scoped
Host method with a borrowed label, scalar and injected cancellation token.

Local verification sampled authored and stripped provider declarations,
Host policy validation, same-slot reservation conflicts, readonly aliases,
durable handle transfer, parking and reentrant reload and trap cleanup.
The existing scoped reference test observed the expected JIT entries and
rejected an escaping handle. It covers the established backend boundary.
The new SDK method scenarios run through ordinary source and bytecode entry.
Structure, formatting, workspace Clippy and whitespace checks passed. The
full test suite and platform and feature matrices remain CI work.

Local checks covered the module and SDK value cases, including the
previously failing nested-first registration order, mixed argument banks
at the new limits, two stripped installations and a Value-only schema
change. Registration checks cover two independent owners of one short
Native name, ambiguous owners in one installation, exact path mismatch
and a DTO referencing a payload declared later in another module. The
Runtime sample exercises storage linking, receiver policy, traced payloads,
GC, reentry and retained Native calls. Both interop examples, renamed SDK
derive checks without source support, Host and Native compile-fail cases,
structure checks, formatting, workspace Clippy and diff checks passed.
The [inventory fixture](../crates/kagari/tests/fixtures/sdk/values/packed-collections.kgr)
exercises source and stripped execution with a nested enum and optional
record, a record-array callback, non-UTF-8 bytes, both map and set families,
boxed slices and deques. The SDK checks input limits before effects and
indexed duplicate failures after effects. Runtime tests replace a later
edge and collect during a visit, and check staged root release after
mid-encode cancellation. The [HashMap scenario](../crates/kagari-stdlib/tests/fixtures/collections/hash-protocols.kgr)
checks empty maps, duplicate replacement and shallow snapshots in source and
stripped programs with explicit calls. Buffer tests check the physical
prefix, independent mutation, bounds and vacancies. The refreshed Core
and Std images passed the generator's freshness check and the SDK inventory
and Native identity samples. The SDK [adapter scenario](../crates/kagari/tests/fixtures/sdk/values/map-adapter.kgr)
checks installation without Std, input stack exhaustion at the constructor,
a mixed string and adapted record callback, and source and stripped execution
without explicit batch calls. A [separate producer](../crates/kagari/tests/fixtures/sdk/values/map-constructor.kgr)
retains only the constructor. Loading it with a map field proves that a
missing exporter fails at link time. Compiling with the authorization also
exercises script-owned conversion across a source reload. Compiler samples
cover retained native witnesses and the exact provider of a bridge. Runtime
samples cover reentry, rooted callbacks, trap and unwind cleanup. The SDK
regression sample caught an ambiguous `Ok(Score)` after registered records
became eligible for structural `Result`. The callback now identifies its
`NativeFault` explicitly. Broader feature and backend coverage remains with CI.

- Define the [provider contract](#provider-contract). Check equivalent exports
  across independent installations and registration orders. A change to a
  receiver loan or adapter target must change the contract even when names
  match. Changing callback captures alone must leave it unchanged.
- Replace `m.dto::<T>()` with `m.value_type::<T>()`. Remove redundant name
  arguments from `native_type` and `host_type`. Add `NativeType`, shared naming
  rules and installation-local identity resolution. Migrate the existing
  derive pair without weakening its storage or declaration checks.
- Implement packed collection codecs, explicit batch adapters, expanded
  synchronous callback arity and [checked Host methods](#synchronous-host-methods)
  alongside Native methods. Carry the new signatures through declaration
  export and source-free verification.
- **Acceptance.** Exercise default, renamed and explicit identities across
  modules, including mismatched targets. Extend the [SDK module scenario](../crates/kagari/src/module/tests.rs)
  to check owned mutation, scoped Player writes and readonly fields. Keep
  registered Host revocation coverage. Exercise a string parameter and a DTO
  result on Host methods. Check rejection of a conflicting loan and a forged
  writable receiver, then verify that a failed result conversion preserves the
  completed mutation and releases the loan. Round-trip nested structs, an optional
  field, a oneof enum, a vector of records, bytes, a map and a set through
  source and stripped bytecode. Exercise an adapter with no explicit script
  call, a missing operation, duplicate keys and elements on default decode,
  limits and mid-conversion cancellation.

### NI02 — Typed asynchronous RPC and long-running actors

**In progress.** [Completion transport](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)
now uses one typed endpoint for the existing scalar and string paths. Both
entry points use the same sealed mapping. A Rust `String` crosses the thread
boundary while its `StringRoot` belongs to the receiving actor. The existing
single-publication state, retirement and readiness checks remain in
[the task owner](../crates/kagari-runtime/src/task.rs).

Like [Rust 1.100 Sender::send](https://github.com/rust-lang/rust/blob/1.100.0/library/std/src/sync/mpsc.rs#L585-L619),
accepting an owned value does not establish that a consumer received it.
Kagari has one terminal slot and permits independent replay for strings.
A host can cancel the first wait before attaching another. Counting current
waiters alone would then discard a valid result. Exclusive scalar waits
still retire their producer and reject late replies.

Focused Runtime and SDK tests passed (11 Runtime and 5 SDK cases). They
cover duplicate publication, retirement, detached wakeup, late string replay,
join and scope cancellation, and retained selection after reload. The stripped
Native consumer also checks an uncancelled producer token after one waiter
leaves and pins a transport failure to `input.await`. Structure, formatting,
workspace Clippy and whitespace checks passed. Full workspace tests and
platform coverage remain with CI.

[Async binding and driving](spec/embedding-api.md#typed-async-calls-scheduling-and-native-waits)
now resolve registered DTOs against the installed image. A task returning
`Result<Wallet, String>` keeps the raw outcome rooted. A host can release the
task, drive a second purchase and decode the first result on its owning actor.
Reading a cached failure copies its typed cause and location, preserving
other observers' leases. This avoids consuming shared task state to return an
owned error from `call_async`.

[Rust 1.100 Future::poll](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/future/future.rs#L38-L70)
requires the latest waker to receive subsequent readiness notifications.
Kagari has one exclusive actor driver, so `poll_fn` can reuse the scheduler's
one-shot wake slot and readiness recheck. Releasing a previous waker can
complete a producer. Drop it outside the queue lock. A pending call owns its
task and forwards token cancellation while parked. Dropping a full drive
only releases its wake registration.

Six Runtime and seven SDK cases passed, including immediate completion,
completion during wake registration, parked cancellation at the original
await, late replies, independent tasks, cross-actor rejection, debugger
inspection and source and stripped wallet results. The `host_objects` example
with `source,stdlib` also exercised inherent factories across publication.
The wake race now asserts both the new and the replaced waker counts after
Clippy flagged the empty old callback. The focused rerun and all four local
checks passed. The full workspace and feature matrix remain with CI.

The [registration graph](../crates/kagari-runtime/src/vm/dto/derive.rs)
now computes worker eligibility from each complete schema. For instance,
`Result<Vec<Score>, String>` is ineligible when `Score` contains a Native
root, even if the caller intends to send only an error. Propagate invalid
leaves to their parents once, including through recursive components,
variant payloads and the packed entries of collection adapters. Preparation
and the admitted image retain the same per-declaration decision. Each use
then checks the outer type shape, without walking the full graph. Rust
carriers must also be owned and `Send + 'static`.

The [task owner](../crates/kagari-runtime/src/task.rs) uses
[Rust 1.100 Weak](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/sync.rs#L336-L351)
for a structural producer. Keeping a sender after shutdown cannot keep the
payload alive. The actor separately retains the selected code lease. Its
first read takes the message and leaves a terminal slot, so duplicate
publication loses even while conversion is running. This supports replies
without `Clone` or `Sync`. Both a parked await and a scheduled join use
[actor-side conversion](../crates/kagari-runtime/src/vm/futures.rs), with
the actor's limits, allocation epoch from the retained layout, and checked
roots before resumption. A collection adapter can call script during this
step, so observed drives preserve their existing interpreter-only policy.

Local cases cover graph cycles, sender and lease lifetime, duplicate and
late completion, array cancellation and roots, immediate and suspended
results, joined endpoints and output limits at `reply.await`. A stripped
map-adapter case resumes into a script constructor and reads the exported
map on the actor. After making provider index insertion atomic, the focused
SDK registration and reply cases, minimal SDK build and all four local
checks passed. Full workspace tests and other platforms remain with CI.

**Producer ownership.** The [callback adapter](../crates/kagari-runtime/src/native/binding/callback/asynchronous.rs)
snapshots the request before creating a cold Future. For example, in the
[purchase script](../crates/kagari/tests/fixtures/sdk/values/purchase.kgr)
clearing the original amount before the first drive leaves the quote intact.
Both routes install the same typed signature. Only the host receives a
replayable string endpoint. The executor receives a job and retirement
signals its cancellation token even for a string result.

When a queue rejects work, dropping the endpoint can precede the callback's
error. The [producer state](../crates/kagari-runtime/src/task.rs) defers
this implicit cancellation until startup succeeds. Explicit publication
or retirement wins immediately. Rust 1.100
[`catch_unwind`](https://github.com/rust-lang/rust/blob/1.100.0/library/std/src/panic.rs#L320-L359)
protects startup and individual worker polls with separate ownership of
the completion. The VM publishes a stable failure before disposing of a
panic payload whose destructor might itself panic. Hooks still run and
abort profiles cannot recover.

Focused Runtime and SDK tests cover these races, executor requirements,
signature equality, nested Native root rejection and shared string inputs.
The [purchase test](../crates/kagari/tests/sdk_values/purchase.rs) checks
cold creation and successful actor calls from source and stripped bytes.
The stripped path also verifies business failure, panic and transport
failure at distinct awaits, cancellation, scope closure and late rejection.

**Actor admission.** The [two services](../crates/kagari/examples/async_tasks/provider.rs)
capture an engine-local queue. The [host loop](../crates/kagari/examples/async_tasks/admission.rs)
keeps the first purchase parked, accepts a second and rejects excess input
at both queue and in-flight limits. Completing the second releases capacity
for a retry. A separate shutdown signal wakes the actor with a full inbox,
stops admission and retires the first task before a late reply arrives.
The Core-only source emitter and a separate SDK test without default features
ran the stripped artifact locally. The minimal SDK build and all four local
checks passed. Full workspace, backend and platform matrices remain with CI.

- Replace `ScalarCompletion` and `StringCompletion` with `Completion<T>`.
  Replace `pending_scalar` and `pending_string` with `pending::<T>` on both
  Runtime and NativeCtx. Preserve shared string waiter behavior.
- Add the optional spawner, both registration routes, generic input and
  output conversion, `call_async`, `call_async_with_cancel` and `drive_async`.
  Demonstrate [host admission and driving](#long-running-actors-and-backpressure)
  with the existing scheduler and an external queue.
- **Acceptance.** Run the purchase RPC with owned arguments and nested
  business results from source and stripped bytecode. Check success, business
  failure, transport failure with exact await origin, worker panic, cancellation
  while waiting, scope closure, late completion and independent waiters.
  Exercise immediate completion and a wake during waker registration. Admit
  a second request while the first waits. Check overload rejection, capacity
  recovery and shutdown with a late producer. Update
  the [async example](../crates/kagari/examples/async_tasks/provider.rs).

### NI03 — Shared Native snapshots

**Ownership decision.** Look up one skill in a large map and read its
price in a loop. Replaying the lookup for every read would retain each
intermediate selector and key and repeat the map search. Use a single
strong owner and a typed address selected once. Rust 1.100.0
[`Arc`](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/sync.rs#L1913-L1941)
keeps the root address valid while a strong reference exists. Its
[unique mutation check](https://github.com/rust-lang/rust/blob/1.100.0/library/alloc/src/sync.rs#L2761-L2801)
prevents another safe owner from replacing that allocation. Neither
guarantee alone protects an element in a resizable collection.

**Transfer proof.** The private owner is an `Arc<dyn Snapshot>`. Both the
root and each nested field must recursively exclude interior mutation,
references, pointers, actor capabilities and user destruction. Standard
collections use their default allocator and audited keys. A field token
selects an actual member through a shared borrow. A collection view can
retain only an element borrowed from its immutable source. No relocation,
removal or reallocation is possible while the owner is retained. Each
handle keeps that same owner, even after every ancestor is gone.
[`NonNull::as_ref`](https://github.com/rust-lang/rust/blob/1.100.0/library/core/src/ptr/non_null.rs#L425-L456)
reborrows the original typed pointer for the lifetime of the handle.
The address is never serialized, converted to an integer, written through
or exposed for mutation. Sharing this pair across threads is sound because
all reachable storage is immutable, both owner and target are `Send + Sync`
and dropping the final owner on another thread can only drop audited data.
An unsafe manual implementation must uphold the same invariants. Script
publication still requires a separate checked registration.

[Snapshot handles](../crates/kagari-runtime/src/native/shared.rs),
[derive checks](../crates/kagari-derive/src/shared.rs) and the Rust
[collection views](../crates/kagari-runtime/src/native/shared/collections.rs)
are in place. Each view allocates a small type-erased owner once. The
projected element holds the original root directly. Dual derivation and a
nested map-to-deque projection pass locally, including pointer identity,
cross-thread use after parent drop and final weak-reference expiry. Both
negative Rustdoc checks reject a hidden lock and a custom destructor.
Strict-provenance Miri passed the Runtime case locally with nightly
6c709eb428 (2026-11-25) targeting x86_64-unknown-linux-gnu. CI uses its
pinned toolchain.

**Registered snapshots.** Native, Host and Value names share one script
type namespace. Keep `Shared<T>` as the Rust carrier and install a closed
Native declaration in its owning module. For a dual derive with identical
short names, register the Value and snapshot in distinct modules. The
provider fingerprint includes the ownership choice. Exact Rust markers
cannot override another registered carrier with a matching script path.
The VM reuses checked opaque storage, tag checks, allocation and finalization.
A readonly method retains a Rust handle before converting its arguments,
so no heap loan crosses a safepoint. DTO conversion and detached replies
admit only installed snapshots at a Native leaf.

The [SDK scenarios](../crates/kagari/tests/sdk_values/shared.rs) change
the damage multiplier from two to three, reject a missing field and keep
the original skill after the host swaps tables. A stripped actor sees the
new table. Forced collection releases the old table after the retained
skill is cleared. A separate stripped order crosses the worker boundary
inside a DTO and returns the same allocation through a second actor.
Focused Runtime and SDK checks cover the recursive eligibility graph,
traced storage regression, exact marker rejection and async purchases.
The minimal SDK build and all four local gates passed. Full matrices remain
with CI.

**Field reads.** The derive supplies the same field tokens to Rust callers
and [Native getters](../crates/kagari-runtime/src/native/binding/callback/projection.rs).
A public `val damage` has a public shared `get_damage(self)` method.
A private method failed cross-package bytecode visibility checks, so the
method has the field's public read authority. The verifier is unchanged.
[Admission](../crates/kagari-compiler/src/source/admission/source_registration.rs)
checks each getter's executable binding, owner, signature and receiver
access. Lowering emits a normal call with the field's span and one
evaluation of the receiver. No Rust field offset enters the product.

The compiler rejects missing adapters and a same-named script method.
SDK tests exercise direct field reads after reload, nested projection
identity, hidden and readonly fields and the output conversion limit at
`entry.title` in stripped bytecode. Local gates and a source-free SDK
build passed.

**Readonly collections.** The [SDK](../crates/kagari/src/module/views.rs)
assigns closed Native types in sorted record and field order, visiting
outer collections first. It uses Rust carrier identity only to deduplicate
views within one module. Nested results resolve after indexing every view.
The provider fingerprint records the separate Core Index implementation.
Linking two modules that use the same carrier keeps distinct storage tags.
Views cannot become detached DTO leaves.

The [collection scenario](../crates/kagari/tests/fixtures/sdk/values/shared-collections.kgr)
reads one skill from two threads through a stripped program. Both handles
point at the original element after lookup or indexing. The test distinguishes
empty and absent groups, membership, input and output string budgets, and
a missing optional result from an index trap at `skills[index]`. Focused
Runtime and SDK tests, fixture formatting, a source-free SDK build and all
local gates passed. Exhaustive source, platform and backend coverage stays
with CI.

- Add `SharedType`, `m.shared_type::<T>()`, `Shared<T>` and typed projection.
  Reuse `m.method`, Native teardown and the NI02 conversion path. Document the
  projection and thread-transfer safety proof before enabling worker transfer.
- Implement `SharedList`, `SharedMap` and `SharedSet`. Support standalone
  Shared registration and dual `KagariValue, SharedType` derivation.
- **Acceptance.** Access nested map and list data from two actors on separate
  threads without copying the table. Verify projection retention after parent
  drop, strong reference release on GC, readonly enforcement, exact receiver
  selection and out-of-bounds trap origin. Check the new damage formula on
  a retained skill, then replace the table. The retained skill must read the
  old value and a fresh host lookup the new one. Reject an update requiring
  an unavailable field and verify that the last published formula still runs.

### NI04 — Host integration validation and measurements

**Host integration.** The first direct `Buyer.reserve(Shared<Skill>)`
returning `Option<Shared<Skill>>` failed at installation. The signature
walker rejected every Native leaf outside a named DTO. Its caller now
supplies the relevant proof. The catalog checks the opaque declaration
in the provider scope. Installation requires the exact snapshot carrier.
The [stripped order](../crates/kagari/tests/sdk_values/shared.rs) retains
pointer identity across a worker, a second actor and a scoped Host call.
An ordinary rooted payload with the same script name fails installation.

The [mixed call](../crates/kagari/src/module/tests.rs) now checks the
executed backend on success, input and output failure and subsequent
receiver access. [Reentry](../crates/kagari/tests/artifact_features/host_interfaces/reentry.rs)
checks both frames during a loan conflict, recovery after a trap and
revocation through a retained interface. The local interpreter and JIT
runs observed the expected frames without backend changes.

Three SDK scenarios exercise host policy. [Purchases](../crates/kagari/tests/sdk_values/game.rs)
reconcile cancellation before and after a simulated charge. Another player
uses the replacement price during the wait. The old session gets one charge
at its original price, even on retry. [UI delivery](../crates/kagari/tests/sdk_values/ui.rs)
rejects an old view and a queued click independently after window reuse.
[Asset processing](../crates/kagari/tests/sdk_values/automation.rs) preserves
completed saves and releases the unfinished staging slot on cancellation.
The billing service, window and file store are in-memory test doubles.
Focused local checks passed for the executable loan policy, SDK scenarios,
interpreter storage and suspension, actual JIT scope rejection, cancellation
and panic recovery. All four local gates passed. Full matrices stay with CI.
Measurements remain open.

- Compare [individual and batch calls](#high-frequency-operations) with the
  same resulting world state. Record boundary crossings. Measure Value
  conversion and Shared projection on small and large tables, varying the
  fraction of fields read. Report setup, execution, allocations and retained
  memory separately, including cases with no crossover.
- **Acceptance.** Verify mixed Host, Native and Value results, revocation,
  loan conflicts, storage and scope rejection, and cleanup on failure under
  the interpreter and existing JIT where supported. Keep backend optimization
  and performance thresholds outside this phase.

### Application scenarios

Each scenario starts with NI01–NI04 and host-owned facilities. The follow-up
checks apply only when the [later extensions](#36-later-host-integration)
are activated. Prioritize actor data and entity resolution, then callbacks
and subscriptions, followed by UI integration and owned Native resources.

#### Game server

Look up a skill, reserve its quoted price and submit the purchase. Process
another player while waiting. Swap the config, disconnect the buyer and
reuse the slot before the reply. The original quote must stand and no write
may reach the new occupant.

Rust owns order identity, duplicate suppression and reservation settlement.
Test cancellation before and after the service commits. A lost reply cannot
establish whether a charge occurred. Reconcile by order ID and verify that
retrying the same order charges once.

**Follow-up.** Run two worlds with the same local player ID on sibling
actors. Reject a foreign or stale key. Resolve fresh access after suspension.

#### UI

Deliver clicks to a named entry, return a view description or a batch of
widget commands and apply it on the UI thread. Close the window with a click
queued. Reject stale commands and events.

**Follow-up.** Register a capturing button handler and reload the script.
Verify that the named handler uses the new body and the closure retains its
original capture and body. Destroy the widget, reuse its slot and verify that
the old click is discarded and the subscription's callback root is released.

#### Rust automation

List assets asynchronously, pass a batch of resize requests to Rust and
report typed per-file outcomes. Cancel while saving. Verify which files were
committed and that the host releases the unfinished operation's resources.

**Follow-up.** Let the script own an image buffer, edit it and save an owned
snapshot asynchronously. Close the buffer during the save. Verify that no
borrow spans the wait, edits after close fail and storage is released once.

## 6. Non-goals

- Hot replacement of Rust code, payload layouts or installed schemas.
- Unrestricted Rust borrows inside GC objects, mutable cross-actor access
  or implicit locking on field reads. Use explicit service calls for shared
  mutable state.
- Automatic admission of arbitrary Rust payloads with hidden ownership,
  tracing or destructor obligations.
- A mandatory Tokio or Prost dependency, or Runtime knowledge of the internal
  fields of Std and third-party script collections.
- A built-in game world, transaction manager, UI toolkit, timer service or
  preemptive scheduler. Hosts own admission policy, service deadlines and
  thread-affine resources.
