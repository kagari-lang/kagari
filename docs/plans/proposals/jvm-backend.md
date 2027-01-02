# Standalone JVM Bytecode Backend (`JV00`–`JV06`)

**Proposal only (Priority Tier 3).** No JVM codegen crate, `.class`/`.jar`
emitter, or Java runtime library is shipped by this document. The
[roadmap](../../implementation-roadmap.md#other-queued-designs) owns activation.
[Architecture](../../architecture.md), [value semantics](../../spec/value-semantics.md),
and [module activation](../../spec/module-activation.md) define the target
language semantics.

## 1. Goals, Non-Goals, and Architectural Premise

Compile independently verified Compact programs (`.kbc` / `.kapp`) directly
into **standard JVM bytecode (`.class` / `.jar`)** that executes purely on a
JVM (Java 21+ LTS baseline) with **zero dependency on the Rust `kagari-runtime`
stack, native libraries, or JNI/FFM**.

### Why a pure-JVM backend is tractable for Kagari

Decoupling completely from the Rust host stack removes the hardest structural
impediments (no JNI marshaling, no shared Rust `GcHeap`, no scoped Rust borrow
tokens) and exploits two existing properties of Kagari's architecture:

1. **Monomorphized Compact input:** Verified Compact has already resolved
   generics, traits, associated outputs, and witnesses. The JVM backend does
   not fight JVM type erasure: `Vec<i32>` and `Vec<Point>` compile to distinct
   concrete classes backed by unboxed `int[]` and `Point[]` arrays.
2. **Pure-Kagari standard collections and thin `native` surface:** High-level
   collections (`Vec`, `HashMap`, `HashSet`, `VecDeque`, `StringBuilder`, `Rng`)
   are authored in Kagari and compile automatically into `.class` files. An
   inventory of `library/core` and `library/std` shows **481 total `native`
   declarations**, of which **371 (77%)** are scalar numeric/math operations
   (`core/num.kgr`: 311, `std/math.kgr`: 60) that lower directly to JVM
   instructions or `java.lang.Math`/`Integer`/`Long` intrinsics. Only **~110
   primitives** across five small areas (`alloc/string`, `core/char`,
   `alloc/buffer` + `core/array`, `core/task` + `fmt` + `panic`, and `std`
   `json`/`io`/`log`/`random`/`debug`) require a thin Java runtime library.

### Explicit semantic trade-offs and non-goals

Because execution moves to the JVM managed heap, this Tier 3 target explicitly
**does not** attempt to replicate Rust-host-specific runtime guarantees:

- **No Rust host embedding or JNI bridge:** Host services are registered in
  Java/Kotlin against a JVM Host API. (For embedding the Rust runtime into a
  Java process via JDK 22+ FFM, see the separate [FFI proposal](ffi.md).)
- **No per-actor hard byte quota or deterministic `Drop`:** Allocation and
  collection are delegated to the JVM GC (G1/ZGC). Soft allocation/work limits
  remain host-level concerns rather than `RuntimeLimits::max_heap_bytes`.
- **No mixed fallback to the Rust VM:** Either the JVM backend covers the
  Compact instruction set completely, or a small Java-side Compact interpreter
  provides fallback for uncompiled/diagnostic paths.
- **No frontend duplication:** Consume Verified Compact only; never depend on
  `kagari-sema` or `kagari-mir`.

## 2. Compilation Pipeline and Ownership

```text
.kgr -> kagari-compiler -> Verified Compact (.kbc / .kapp)
                                   |
                                   v
                      kagari-bytecode verification
                                   |
                    kagari-codegen-jvm (pure Rust)
              (direct JVMS ClassFile / JAR emission, no JDK required)
                                   |
                                   v
        program.jar + kagari-jvm-runtime.jar -> Standard JVM (Java 21+)
             (HotSpot C2 / Graal JIT + G1/ZGC + optional hot reload)
```

| Owner | Responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari-bytecode` | Verify Compact independently and supply resolved type/layout/interface/body tables. | Emitting JVM descriptors or depending on JVM conventions. |
| `kagari-codegen-jvm` | Pure-Rust JVMS ClassFile encoder (Java 21 classfile version 65.0): descriptor/constant-pool emission, CFG-to-bytecode lowering, `StackMapTable` generation, method outlining (>64 KiB), `.jar` packaging. | Requiring a local JDK/ASM toolchain to compile; depending on `kagari-runtime` or frontend crates. |
| `runtime/jvm/` (`kagari-jvm-runtime.jar`) | Thin Java 21 runtime: `KagariString` (UTF-8 `byte[]`), `KagariBuffer<T>`/primitive buffers, actor context (`statics`, `cancelled`, `MutableCallSite` dispatch), `KagariTrapSignal`, cold Future scheduler, and Java/Kotlin Host binding API. | Reimplementing Kagari type checking, generics, or high-level `Vec`/`HashMap` logic already in `library/std`. |

*(Optional runtime-loader mode: a JVM host needing dynamic loading of raw `.kbc`
files at runtime without ahead-of-time `.jar` generation can later embed a
small verifier+translator or invoke `kagari-codegen-jvm` compiled to Wasm/CLI
to emit `.class` bytes into a custom `ClassLoader`.)*

## 3. Core Technical Design

### 3.1 Type, Object, and Value Mapping

| Kagari Compact construct | JVM representation | Semantic preservation notes |
| --- | --- | --- |
| `i8`/`i16`/`i32`, `u8`/`u16`/`u32`, `bool`, `char` | JVM `int` (arrays use `byte[]`/`short[]`/`int[]`/`boolean[]`) | `char` is a 32-bit Unicode scalar (`int`), **never** JVM 16-bit `char`. Mask narrow unsigned values at storage boundaries. |
| `i64`, `u64` | JVM `long` (`long[]` in arrays) | Unsigned comparisons/div/rem lower to `Long.compareUnsigned` / `divideUnsigned` / `remainderUnsigned` intrinsics. |
| `f32`, `f64` | JVM `float`, `double` | Preserve strict IEEE semantics (default in Java 17+); use `Float.floatToRawIntBits` / `Double.doubleToRawLongBits` for bit transfers. |
| `String` | `final class KagariString` wrapping immutable UTF-8 `byte[]` | **Never** use `java.lang.String` internally: [value-semantics.md](../../spec/value-semantics.md) mandates UTF-8 byte lengths/offsets and UTF-8 boundary validation (e.g., `"aé🙂"` has byte length 7 and 3 scalars). Convert at Java Host boundaries only. |
| Ordinary `struct` (shared identity) | Concrete `final class` with mutable fields | Reference equality (`===`) maps directly to JVM `if_acmpeq`. |
| `value struct`, `tuple`, `enum` (`Option`/`Result`) | Immutable concrete `final class` (plus static singleton for payloadless unit variants) | Preserves snapshot semantics without mutation aliasing; HotSpot C2 escape analysis eliminates non-escaping allocations. Ready to adopt Valhalla value classes when standardized. |
| Fixed array `[T]` / `Buffer<T>` | Primitive array wrappers (`int[]`, `long[]`, `double[]`, `byte[]`) for scalar `T`, `Object[]` for ref `T`; separate occupancy bitmap/length for `Buffer<T>` | Avoids boxing overhead for numeric workloads while keeping exact vacancy and bounds checks. |
| Closures | Concrete `final class` holding captured fields + `invoke(...)` method | Retains exact selected body and captured environment across reloads. |
| Interfaces (traits) | Generated JVM `interface` + witness/adapter `final class` per concrete `(receiver, applied_interface)` | Preserves upcasting, nominal witness identity, and distinct method slots without reflective lookup. |

### 3.2 Control Flow, `StackMapTable`, and JVMS Size Limits

- **Direct CFG lowering:** Unlike Wasm, JVM bytecode supports arbitrary `goto`,
  `if_icmp*`, `tableswitch`, and `lookupswitch`. Compact basic blocks lower 1:1
  without CFG structuring.
- **Simultaneous edge arguments:** Apply parallel-copy lowering into JVM local
  variable slots before each branch edge.
- **Verification frames (`StackMapTable`):** Required by JVMS since classfile
  version 50.0. Because Compact provides exact verified types for every live
  local slot at every block entry, `kagari-codegen-jvm` computes canonical
  `StackMapTable` `full_frame` / `same_frame` entries directly from verified
  slot types—avoiding iterative bytecode-level type inference.
- **64 KiB method & 65,535 constant-pool limits:** JVM rejects any method whose
  code exceeds 65,535 bytes or any class exceeding 65,535 constant-pool entries.
  To remain compatible with Kagari's large-function workloads
  ([roadmap](../../implementation-roadmap.md#large-functions-and-declaration-limits)),
  partition modules across multiple generated classes when approaching constant
  pool ceilings and outline cold/large blocks into private helper methods when
  an emitted method approaches the 64 KiB limit.

### 3.3 Arithmetic, Checked Overflow, Traps, and Cancellation

- **Checked vs wrapping overflow:**
  - Wrapping mode emits raw `iadd`/`isub`/`imul`/`ladd`/`lsub`/`lmul`.
  - Checked mode lowers signed `i32`/`i64` ops to `Math.addExact` /
    `Math.subtractExact` / `Math.multiplyExact` (HotSpot intrinsics) or explicit
    overflow checks; unsigned checked ops use explicit unsigned range checks.
  - Division and remainder guard `rhs == 0` and signed `MIN / -1` / `MIN % -1`
    before `idiv`/`ldiv`/`irem`/`lrem` so the trap reports the exact Compact
    error kind and word PC.
  - Shifts guard negative signed counts before JVM's implicit width masking.
- **Precise traps without stack-capture cost:**
  - Define `final class KagariTrapSignal extends Throwable` overriding
    `fillInStackTrace()` to return `this` (zero stack-walk allocation) and
    carrying `(trapKind, moduleId, funcId, wordPc, message)`.
  - Ordinary `Result::Err` and `Option::None` remain ordinary values, never
    thrown.
  - Synchronous reentry and scoped Host adapters wrap boundaries in
    `try / finally` so reservations release and sticky cancellation stays
    latched on failure.
- **Cooperative cancellation:** Pass `KagariActorContext ctx` as an explicit
  hidden parameter (slot 0) to script methods. At every `Poll` site, test
  `ctx.cancelled` (plain field read with periodic safepoint/volatile refresh
  for cross-thread cancel visibility) and throw the cached cancellation signal
  if set.

### 3.4 Hot Reload via `ClassLoader` + `invokedynamic`

JVM's dynamic call-site machinery matches Kagari's hot-reload semantics cleanly:

- **Generation isolation:** Each published revision loads its compiled `.class`
  set into a fresh child `KagariGenerationClassLoader` (holding only that
  generation's classes, with `kagari-jvm-runtime` in the parent loader).
- **Ordinary calls via `invokedynamic`:** Every ordinary call site lowers to an
  `invokedynamic` instruction bootstrapped against `ctx.dispatchTable`:
  - The bootstrap method creates a `MutableCallSite` guarded by the current
    generation's `SwitchPoint` pointing to the currently adopted `MethodHandle`.
  - HotSpot C2 speculatively **inlines across the `SwitchPoint`** in steady
    state (zero indirect-call penalty when not reloading).
- **Concrete reload scenario:** A v1 closure (loaded by `ClassLoader_v1`,
  capturing multiplier `2`) calls ordinary `damage(x)`. When v2 loads into
  `ClassLoader_v2` and the actor adopts v2, Runtime invalidates v1's
  `SwitchPoint` and rebinds `damage`'s `MutableCallSite` to `v2.damage`. The
  retained v1 closure still runs its `ClassLoader_v1` body with capture `2`,
  while its inner `damage(10)` call resolves to v2 (`13`) and returns `26`.
  Once the last v1 closure/Future is collected, `ClassLoader_v1` and all its
  classes become eligible for standard JVM class unloading.
- **Static state:** Persistent module statics live in actor-owned holder arrays
  on `KagariActorContext`, never in JVM `static` fields of generation classes,
  so multiple actors stay isolated and reloads preserve live static state.

### 3.5 Async State Machines and Java/Kotlin Host Interop

- **Async:** Lower each async function/block to a cold `KagariFuture` state
  machine class (`int state`, spilled live locals, and `step(KagariActorContext)`
  using `tableswitch`). An actor drives ready tasks in FIFO order on its owning
  thread, preserving cold creation, explicit admission, and cross-reload inner
  call selection without blocking OS threads or relying on Virtual Threads.
- **Java/Kotlin Host API:**
  - Expose an annotation/interface-based registration layer in
    `kagari-jvm-runtime` (`KagariHostRegistry`) mapping Java methods to
    declared `native` contracts, plus zero-boilerplate `CompletableFuture`
    bridging into Kagari async awaitables.
  - Because `KagariActorContext` is single-driver (`!Sync` by contract, movable
    between threads outside active invocations), a Java game server can attach
    one context per actor/room mailbox just like Rust `Runtime`.

## 4. Phased Implementation Plan and Acceptance Gates

Activation depends on Tier 1 (Wasm) and core Compact stability; no work begins
without explicit roadmap authorization.

| Phase | Scope | Acceptance evidence before advancing |
| --- | --- | --- |
| **JV00** | Pure-Rust ClassFile writer skeleton (`crates/kagari-codegen-jvm`), constant pool, descriptors, and `StackMapTable` generator. | Emitted synthetic `.class` files pass `java -Xverify:all` on JDK 21+ across branches, loops, switches, and parallel-copy swaps. |
| **JV01** | Full scalar lowering (`num.kgr` / `math.kgr`), unsigned ops, checked/wrapping overflow, precise `KagariTrapSignal` word PCs, and `Poll` cancellation. | Differential tests comparing JVM execution against Rust VM on stripped `.kbc`: exact values, exact trap kind + PC, NaN/signed-zero preservation, and cancellation. |
| **JV02** | `kagari-jvm-runtime.jar` core (`KagariString` UTF-8, `char`, `Buffer<T>`, arrays, `fmt`, `panic`, `KagariActorContext` statics) + structs, `value struct`, enums, tuples. | Full `library/core` and `library/std` collection suites (`Vec`, `HashMap`, `HashSet`, `String` UTF-8 slicing/cursors) compile from `.kbc` and pass against VM oracles. |
| **JV03** | Closures, interfaces/witnesses, `std` bindings (`json`, `io`, `log`, `random`), and 64 KiB method outlining / class splitting. | Interface upcasts, closure captures, and synthetic 15k-line functions pass `-Xverify:all` and match VM outputs. |
| **JV04** | Hot reload via `KagariGenerationClassLoader` + `invokedynamic` (`MutableCallSite` + `SwitchPoint`) + actor-owned statics. | v1/v2 closure scenario, multi-actor staggered adoption, preserved statics, and verified JVM class unloading across 100 reload cycles (no Metaspace leak). |
| **JV05** | Async state machines (`KagariFuture`), FIFO actor scheduler, and Java/Kotlin Host + `CompletableFuture` interop API. | Multi-suspension async tests, cross-reload resume, cancellation cleanup, and host callback error propagation match VM semantics. |
| **JV06** | Performance benchmarking and optional dynamic `.kbc` loader evaluation. | Measure cold startup, AWFY warmed throughput vs Kagari VM/JIT and hand-written Java, Metaspace footprint, and reload pause latency. |
