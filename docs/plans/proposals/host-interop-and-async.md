# First-principles Host interop, capability safety and async boundaries

## Status and links

Design proposal only, based on `main @ 16f48867e`.
[Architecture](../../architecture.md), [host interop](../../spec/host-interop.md),
[embedding API](../../spec/embedding-api.md) and
[execution](../../spec/execution.md) own shipped contracts.
Coordinate with [native call ABI](native-call-abi.md),
[GC, heap and collections](gc-heap-and-collections.md),
[compiler optimization](compiler-optimization.md),
[host bulk exchange](../host-bulk-exchange.md) and
[native execution](../native-execution.md).

## Goal and non-goals

Make Rust <-> Kagari embedding both **ergonomic** (one obvious registration and
conversion model) and **fast** (nanosecond-scale hot Host calls without disabling
JIT optimizations), by applying first-principles subtraction to five accumulated
detours (~22k+ prod LOC across `native/`, `vm/dto/`, `vm/host.rs`, `vm/parking.rs`
and `kagari/src/module/`):

1. **Fast Host Leaf ABI:** let non-reentrant Rust Host functions, methods and
   fields execute directly from VM and JIT without `direct::publish`, `RootSlab`
   locking or per-call `catch_unwind` frame churn.
2. **One unified Rust <-> Script carrier tower:** replace six parallel trait
   stacks and eleven callback marker enums with one three-category model.
3. **Direct typed declaration injection:** feed `ExecutableModule` declarations
   into Sema directly, deleting the synthetic `.kgr` text round-trip.
4. **Static `may_contain_host(ty)` capability isolation:** stop Host handles from
   disabling JIT closure escape analysis and actor-wide allocation fast paths.
5. **Lock-free sync roots and direct-traced `ParkedChain`:** remove `RootSlab`
   mutex traffic from synchronous calls and `await` parking, unblocking moving GC.

**Non-goals:** Do not expose unrestricted Rust references to Script, weaken scoped
borrow or actor/generation checks, drop `Host` capability revocation, or add
script-side threading.

## Key decisions and invariants

### 1. Fast Host Leaf ABI (Tier F vs Tier G)

Today only hardcoded Core/Std operations (`ScalarPrimitive::Leaf` in
[`vm/native/transfer.rs`](../../../crates/kagari-runtime/src/vm/native/transfer.rs))
bypass full Native framing. Every user-registered Rust function, Host method or
Host field enters `Invocation::helper`, triggering `direct::publish` (materializing
the entire pending JIT chain), heap-allocating `HostLoans`'s `Vec`
([`host/store/loans.rs`](../../../crates/kagari-runtime/src/host/store/loans.rs)),
virtual `BoundThunk` dispatch, `Box<dyn Any>` `downcast_ref`/`downcast_mut`
([`host/store.rs`](../../../crates/kagari-runtime/src/host/store.rs)) and
`refresh_jit_banks` (~150-300 ns plus cascading `direct::finish` returns).

Classify every registered Host/Native operation automatically from its Rust
signature (zero unsafe user opt-ins), backed by a flat `#[repr(C)]`
`HostSlotMeta { generation: u32, borrow_and_flags: u32, type_tag: u32, payload_ptr: *mut c_void }`
table in `HostStore` (replacing Rust `enum SlotState` + `dyn Any` fat-pointer
downcasts on the hot path):

| Tier | Automatically eligible Rust signatures | VM / JIT execution contract |
| --- | --- | --- |
| **Tier F (Fast Leaf)** | Inputs limited to Scalars, `&str`, `&[T]`/`&mut [T]` fixed numeric arrays, `&T`/`&mut T` (`Host`, `NativeData`, `Shared<T>`, `ActorData`); output is Scalar, `()`, or `Result<Scalar/(), E>`; no `&mut NativeCtx` parameter. | **Non-reentrant, non-collecting, non-suspending.** VM invokes inline inside `Registers::try_native`. JIT inlines the `HostSlotMeta` check (`generation == handle.gen && borrow == Free && type_tag == expected`) and calls a thin C-ABI leaf directly with `(payload_ptr, scalar_args...)` — **zero `direct::publish`**, **zero `HostLoans` heap `Vec`**, **zero `dyn Any` downcast**, **zero `RootSlab`**, and **zero `refresh_jit_banks`**. Generated `#[derive(HostType)]` scalar field accessors are infallible; user Rust closures keep a zero-cost `catch_unwind` guard at the leaf wrapper so panics never unwind across FFI. |
| **Tier G (General)** | Callbacks taking `&mut NativeCtx` (allocating GC objects, constructing DTOs or reentering Script) or returning managed/DTO values. | Uses Block 1's [Runtime transition](native-call-abi.md#3-runtime-transitions-and-root-ownership) with precise shadow slots and physical capture across callbacks, stack-backed `HostLoans` (`SmallVec<[(HostHandle, HostBorrow); 4]>`), and actor-local `GcHeap::scoped` temporary roots. |

*Causality:* For `player.take_damage(10)` inside a hot combat loop, the old JIT
publishes all ancestor frames, allocates `HostLoans`, downcasts `dyn Any`, and
unwinds through `direct::finish` on every hit. Under Tier F, JIT checks
`HostSlotMeta` (2 loads + compare), passes `(payload_ptr, 10)` in registers to
the leaf wrapper, and stays in native code (~5-15 ns). Revocation, borrow
conflict, actor mismatch and panics still fail cleanly before any invalid
mutation.

### 2. Collapse six carrier towers into one three-category model

[`native/binding.rs`](../../../crates/kagari-runtime/src/native/binding.rs)
(1,483 LOC), [`callback.rs`](../../../crates/kagari-runtime/src/native/binding/callback.rs)
(eleven marker enums: `Value`, `Owned`, `Record`, `Text`, `Payload`, `Shared`,
`Unique`, `SharedWithCancel`, `UniqueWithCancel`, `HostMethod`, `SnapshotMethod`)
and [`vm/dto/types.rs`](../../../crates/kagari-runtime/src/vm/dto/types.rs)
maintain six overlapping trait stacks (`Parameters`/`Output`, `NativeFn`/
`NativeLoanFn`/`HostFn`, `Codec`/`Encode`/`Decode`, `Resolve`/`Read`/`Write`).

Reduce the Rust <-> Script boundary to **three physical carrier kinds** behind one
trait family (`ScriptType`, `FromScript<'call>`, `ToScript`):

1. **Scalar immediate:** `bool`, `char`, `()`, fixed-width ints/floats — direct
   64-bit register word, zero allocation.
2. **Scoped zero-copy borrow:** `&str`, `&[T]`/`&mut [T]` numeric array loans,
   `&T`/`&mut T` for `Host`, `NativeData`, `Shared<T>` and `ActorData` — verified
   before entry, released on return, strictly non-reentrant and non-collecting.
3. **Owned / managed value:** `String`, `Vec<T>`, `HashMap<K,V>`, `Option<T>`,
   `Result<T,E>`, `#[derive(ScriptDto)]`, `NativeRoot<T>` — converted through one
   unified `Resolve`/`Read`/`Write` codec with shared `ConversionLimits`.

Use the same trait family across `m.func`, `m.method`, `Program::bind`,
`Program::bind_async` and `#[derive(HostType)]`, eliminating fractured DTO
support between registration and call APIs.

### 3. Delete the synthetic `.kgr` provider round-trip

Today [`HostContract::project`](../../../crates/kagari/src/module/contract.rs)
takes already-typed `ExecutableModule` / `ProviderSpec` records, renders them into
fake `"provider://...kgr"` source strings in
[`module/source.rs`](../../../crates/kagari/src/module/source.rs), feeds that text
back through `kagari-syntax` -> `kagari-hir` -> `kagari-sema`, and then re-checks
the parsed result against the original `ExecutableModule`.

- **Direct typed injection:** add a single Sema input boundary that ingests
  `ExecutableModule` declarations directly into `ModuleDeclarations` / `NamespaceCatalog`
  without creating virtual source files.
- **Delete:** `crates/kagari/src/module/source.rs` (353 LOC), duplicate 3x
  registration validation, and the `KHST\x01` source-projection dance. Keep a
  compact typed binary export of `ExecutableModule` solely for offline CLI/LSP
  inspection (no text rendering needed).

### 4. Static `may_contain_host(ty)` replacing global runtime cliffs

Today [`managed.rs`](../../../crates/kagari-bytecode/src/native/jit/managed.rs)
marks **every `MakeClosure`** with `requires_host_check = true`, which causes
[`escape.rs`](../../../crates/kagari-codegen/src/compact/graph/escape.rs) to ban
closure scalar replacement. Worse, [`vm/host.rs`](../../../crates/kagari-runtime/src/vm/host.rs)
permanently flips `no_host_handles = false` the moment an actor issues **even one**
`HostHandle`, disabling JIT `repeat_ref` and checked inline allocations in
[`lower/allocation.rs`](../../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
for the actor's entire lifetime — penalizing real embedded apps that actually use
Host objects.

Compute a closed static predicate **`may_contain_host(ty)`** in Sema and Compact:
- `false` for all primitives, `String`, and any concrete `struct`, `value struct`,
  `enum`, `tuple`, `array` or `NativeObject` whose transitive field/element closure
  contains no `Host` type and no dynamically erased `Interface` (or `Function`
  value whose captures are opaque).
- `true` for `Host` types, `Interface` values, `Function` values and aggregates
  transitively containing them.
- **Static storage check:** reject writing a statically `Host`-typed value into
  ordinary script fields, arrays or statics at **compile time** (preserving the
  runtime check only where `may_contain_host(ty) == true`, such as an erased
  `Interface` or generic-erased boundary).
- **Consequences:**
  - Pure script closures and arrays have `requires_host_check = false` **statically**,
    unlocking JIT closure SROA and keeping inline allocation fast paths active even
    when an actor holds thousands of live `HostHandle`s.
  - Delete the actor-wide `no_host_handles` cliff switch.
  - At `make_future` ([`vm/futures.rs`](../../../crates/kagari-runtime/src/vm/futures.rs))
    and `await`, `check_parkable` inspects **only** live captures/slots whose
    static type has `may_contain_host(ty) == true` (zero slots -> zero DFS,
    zero `Vec`/`HashSet` allocation on pure-script async calls and awaits).

### 5. Lock-free sync roots and direct-traced `ParkedChain`

Today [`RootSlab::insert`](../../../crates/kagari-runtime/src/heap/roots.rs)
locks a `Mutex` twice (drain + reserve), allocates `Arc<Lease>`, and locks a third
time on drop — running on every `scope_host`, every `dto_snapshot` child (which
also boxes inline `value struct`s just to root them) and twice per `await` in
[`vm/parking.rs`](../../../crates/kagari-runtime/src/vm/parking.rs) (which copies
live `ParkedRef`s into a synthetic GC heap bag).

- **Synchronous call-local roots -> `GcHeap::scoped`:** route `scope_host`, DTO
  conversion and `NativeCtx` temporary roots through the actor's existing
  stack-disciplined `GcHeap::scoped: Vec<GcSlot>` (zero `Mutex`, zero `Arc`, `O(1)`
  truncate on scope exit, no inline-struct boxing).
- **Direct-traced `TaskRuntime` (`ParkedChain` + `ColdFuture`):** trace
  `&mut ParkedChain.{refs, awaited}` and queued `ColdFuture.slot`
  ([`vm/driver.rs`](../../../crates/kagari-runtime/src/vm/driver.rs)) directly
  from the actor's task map during GC. This deletes the synthetic GC bag
  allocation, removes `RootSlab` leases from both `spawn` and `await`, cuts
  async Rust allocations drastically, and makes parked/queued async tasks 100%
  compatible with a moving nursery GC.
- **External `RootSlab`:** retain strictly for cross-thread droppable Rust handles
  (`HostRoot`, `NativeRoot`, `TypedRoot`), merging `drain_releases` and `try_reserve`
  under a single lock acquisition.

## Remaining steps and acceptance

| Phase | Scope | Deletions / simplifications | Acceptance gate |
| --- | --- | --- | --- |
| **H1 · Root & async hygiene** | Move sync temporary roots (`scope_host`, DTO, `NativeCtx`) onto `GcHeap::scoped`; direct-trace `&mut ParkedChain.{refs,awaited}`; merge `RootSlab` lock. | Delete synthetic `ParkedChain` heap bag & per-`await` `RootSlab` leases; remove inline-struct boxing on `dto_snapshot`. | `await` allocs drop sharply; GC stress + `ParkedChain` reload/cancel/reentry tests pass; zero `Mutex` locks on sync Host calls. |
| **H2 · Static `may_contain_host(ty)`** | Derive `may_contain_host(ty)` in Sema + Compact; diagnose static `Host` storage errors at compile time; propagate to `MakeClosure`, array stores and `check_parkable`. | Delete global `no_host_handles` actor cliff; remove unconditional `MakeClosure.requires_host_check = true`. | Pure closures scalar-replace in JIT even with active `HostHandle`s; pure-script `await` runs 0 DFS; Host retention/revocation/reentry tests stay 100% green. |
| **H3 · Fast Host Leaf ABI (Tier F)** | Add `#[repr(C)] HostSlotMeta` in `HostStore`, auto-classify non-reentrant Host functions, methods and fields into Tier F, switch Tier G `HostLoans` to stack storage, and add VM inline dispatch + JIT direct leaf call. | Eliminate `direct::publish`, per-call `HostLoans` heap `Vec`, and `dyn Any` downcasts on hot Tier F Host calls. | Microbenchmark Host field R/W and `m.method` calls drop from ~150-300 ns to <=25 ns in JIT; stale handle, wrong actor, borrow conflict and panic tests match Tier G semantics. |
| **H4 · Unified carrier & no fake `.kgr`** | Collapse the 6 carrier/DTO trait towers and 11 callback markers into `ScriptType` / `FromScript` / `ToScript`; inject `ExecutableModule` directly into Sema. | Delete `kagari/src/module/source.rs` (353 LOC), 11 marker enums, duplicate `Codec`/`Encode`/`Decode` vs `Resolve`/`Read`/`Write` stacks. | All SDK examples, derive macros, LSP provider export and source-free `.kbc` tests pass with zero synthetic `.kgr` parsing; cold Host-heavy startup drops measurably. |
