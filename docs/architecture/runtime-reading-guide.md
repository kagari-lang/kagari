# Runtime Reading Guide

This guide is a practical onboarding map for reading and understanding
`kagari-runtime` (and its Cranelift JIT boundary) without getting lost in the
rest of the repository. Use it alongside the shorter
[runtime overview](runtime.md) and the
[performance-first architecture review](../runtime-architecture-review.md).

---

## 1. You Can Ignore the Compiler Frontend (`syntax` / `hir` / `sema` / `mir`)

`kagari-runtime` has a strict Cargo dependency boundary: it does **not** depend
on `kagari-syntax`, `kagari-hir`, `kagari-sema`, `kagari-mir`, or
`kagari-compiler`.

When studying the runtime, treat everything upstream as a black box:

```text
.kgr source ──► [ Frontend + MIR + Verifier ] ──► VerifiedCompactProgram
                                                               │
                                                only thing the Runtime sees
                                                               ▼
                                                        kagari-runtime
```

You only need **three handoff invariants** from the compiler to understand the
runtime:

1. **Split register banks per function:** Every function's locals and
   temporaries are already partitioned into two flat arrays:
   - `scalars: [u64]` — integers, booleans, floats (untagged raw bits).
   - `refs: [GcSlot]` — managed words: null, an object pointer or a reference-free
     [inline enum](runtime.md#values-and-roots) on 64-bit targets. The collector
     follows only the object pointers.
2. **Split object layout:** Every heap struct/enum/tuple stores its reference
   fields first (contiguous `[GcSlot]`) and its scalar fields second
   (contiguous `[u64]`).
3. **Static checking is already done:** Types, slot bounds, initialization, and
   monomorphization (expanding `foo<i32>`, `Point`, etc.) happen before the
   runtime executes a single instruction.

---

## 2. The 5-Box Mental Model

Strip away hot reload, async tasks, reflection, debugger hooks, and external
Host FFI, and the entire runtime reduces to **five core pieces**:

```text
  [1. Immutable Code]    ProgramImage / CodeLease
                         └─ PreparedFunc[] (decoded instruction arrays + constants)
                                  │ fetch instruction
                                  ▼
  [2. Execution Loop]    Execution::drive_until_boundary()
                         └─ one loop matching the prepared dispatch byte
                            ├─ scalar math / jumps / direct calls ──► [3. Scratch]
                            ├─ structs / arrays / boxed enums / strings ──► [4. GcHeap]
                            ├─ Rust stdlib / Host calls           ──► [5a. Native]
                            └─ JIT-compiled scalar bodies         ──► [5b. Cranelift JIT]

  [3. Call & Value Stack] Scratch (dedicated or borrowed from a thread-local pool)
                          ├─ scalars: Vec<u64>       ← all active frames' scalar locals
                          ├─ refs:    Vec<GcSlot>    ← all active frames' ref locals (GC roots!)
                          ├─ frames:  Vec<CallFrame> ← active call stack (24 bytes/frame)
                          ├─ images:  retained code leases for older frames
                          └─ guards:  pending cleanup scopes

  [4. Heap & GC]         GcHeap (4 KiB size-classed pages + large `individual` blocks)
                         ├─ [8 B ObjHeader] + storage selected by object kind
                         └─ Nonmoving Minor collections and incremental Major work
```

Hold those five names in your head—`PreparedFunc`, `drive_until_boundary`,
`Scratch`, `GcHeap`, and `Native`/`JIT`—and every file in `kagari-runtime` maps
onto one of them.

---

## 3. Three-Stage Reading Path

Read in **data-flow order**, not alphabetical directory order.

### Stage 1: Stack Layout & Interpreter Loop

1. **[`vm/scratch.rs`](../../crates/kagari-runtime/src/vm/scratch.rs#L8-L23)**
   - Read `Scratch` (`refs`, `scalars`, `frames`, `images`, `guards`) and
     notice how `Loan` ([L325-L372](../../crates/kagari-runtime/src/vm/scratch.rs#L325-L372))
     borrows a `Scratch` from a thread-local pool so idle actors stay small.
2. **[`vm.rs`](../../crates/kagari-runtime/src/vm.rs#L343-L355)**
   - Read three structs only:
     - `Vm` ([L343-L355](../../crates/kagari-runtime/src/vm.rs#L343-L355)):
       the persistent per-actor state (`heap`, `active` image, `statics`, `limits`).
     - `CallFrame` ([L514-L523](../../crates/kagari-runtime/src/vm.rs#L514-L523)):
       24 bytes holding `body`, `pc`, `ref_base`, `scalar_base`, `image`, and
       `destination`.
     - `Execution` ([L632-L647](../../crates/kagari-runtime/src/vm.rs#L632-L647)):
       the short-lived mutable borrow bundle created for one VM run.
3. **[`vm/dispatch.rs`](../../crates/kagari-runtime/src/vm/dispatch.rs)**
   - In `drive_until_boundary`, start with the two loans. The remaining
     instructions come from the selected immutable body. The reference
     and scalar slices in `Registers` come from the active frame of Scratch.
   - Trace `LoadImmI` and `AddI32`. The local lane indexes the scalar slice.
     A floating multiply can instead arrive as `Dispatch::MulF64`, with
     its original `NumericBinary` visible to observers.
   - On macOS ARM64, [advance](../../crates/kagari-runtime/src/vm/dispatch/arm64.rs)
     can finish several of those instructions in one visit. It borrows
     the same registers and instruction array. For example an overflowing
     add leaves its destination untouched. Rust sees the original add,
     publishes the failing PC and handles the fault. See the
     [eligibility and exit rules](runtime/scalar-execution.md#arm64-instruction-segments-on-macos).
   - Follow `ForLoopI32` through the checked update and the cancellation
     check on a taken edge. No automatic GC poll occurs on this edge.
   - Follow `CallDirect` and `ReturnScalar` through the overlapping
     windows below. A register loan never survives a change of frame.
   - `CallNative` enters the selected adapter from this loop. Look in
     [`execute_effect`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs)
     for construction, reference stores and suspension. Compiled effects
     enter through `dispatch_effect`.

### Stage 2: Object Memory Layout & Garbage Collector

4. **[`heap/storage.rs`](../../crates/kagari-runtime/src/heap/storage.rs)**
   - Read `ObjKind`, `ObjHeader` (8 bytes including `gc_color`, `kind`,
     `layout_tag` and `aux`), `FieldCounts`, `TailHeader` (second length
     for wide tails and Futures), and `GcPtr`.
5. **[`heap/page.rs`](../../crates/kagari-runtime/src/heap/page.rs)**
   - Follow a slot through `Classes::allocate`, `PageHeader::mark` and
     `Page::sweep`. The occupied, marked and old bitmaps distinguish
     allocation, discovery and generation. A surviving young object
     becomes old at the same address.
   - Store a new child in that old parent. Follow
     [`Remembered::store`](../../crates/kagari-runtime/src/heap/barrier.rs)
     to see how Minor and Major share one log of changed parents.
     Large reference arrays also record the affected cards.
6. **[`heap/collection.rs`](../../crates/kagari-runtime/src/heap/collection.rs)**
   - Start at [`poll_with`](../../crates/kagari-runtime/src/vm.rs).
     An allocating caller publishes roots before `GcHeap::collect_due`.
     Follow `run_stop` through [discovery](../../crates/kagari-runtime/src/heap/collection/trace.rs)
     and [reclamation](../../crates/kagari-runtime/src/heap/collection/sweep.rs).
   - A Minor traces the young child through the logged parent even if
     Major has yet to scan that parent. Only old marking work can remain
     queued when the actor resumes. Compare the synchronous full trace
     in `GcHeap::collect`.

### Stage 3: Rust Interop & Cranelift JIT Boundary

7. **[`vm/native.rs`](../../crates/kagari-runtime/src/vm/native.rs#L482-L615)**
   - Read `call_native` and `call_linked_native` to see how a script call hands
     argument windows to Rust, checks cancellation/reentry, and writes back the
     result.
8. **[`vm/jit.rs`](../../crates/kagari-runtime/src/vm/jit.rs#L123-L358)** and
   **[`kagari-codegen-cranelift/src/jit/compact/lower.rs`](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)**
   - Read `try_run_native`, `Invocation::helper`, `native_poll`, and
     `native_call`. A compiled frame can reenter the runtime for calls
     and effects. Follow the scalar input stores and the renewal of both banks across
     this transition. The interpreter comparisons exclude compiled frames.

---

## 4. Four "Noise Zones" to Skip on the First Pass

Once you can follow one synchronous call, read these sections for the
additional boundaries each feature introduces.

1. **Contract, wire & reload machinery** (`kagari-exec/`, `kagari-bytecode/`,
   `kagari-runtime/src/code/reload*`, `vm/publication.rs`):
   serialization, verification, and cross-version compatibility proofs.
2. **Async tasks & parking** (`vm/driver.rs`, `vm/parking.rs`, `vm/futures.rs`,
   `task/`): cooperative cancellation, suspended call-chain snapshots, and task
   queues.
3. **Tooling & conversion layers** (`vm/dto/`, `code/reflection*`,
   `vm/debug*`): Serde value bridges, reflection metadata, and debugger hooks.
4. **[Arrays, buffers and guards](runtime.md#arrays-buffers-and-guards)**:
   follow an insertion from [Vec](../../library/std/std/collections/sequence/vec.kgr)
   through [Alloc](../../library/core/alloc/buffer.kgr) to typed GC storage in
   `heap/storage/arrays.rs`. The Script method owns the length and revision;
   `vm/native/guard.rs` restores synchronous access state on exit.

---

## 5. Walk through a field read and two calls

This example passes a Point to a separate function so the compiler must
materialize it. If you instead create a local Point in main and pass its
two fields directly to add, release optimization can remove the object
and both field reads. Inspecting those two programs shows the difference.

```text
struct Point {
    val x: i32,
    val y: i32
}

fn add(a: i32, b: i32) -> i32 {
    a + b
}

fn sum(p: Point) -> i32 {
    add(p.x, p.y)
}

fn main() -> i32 {
    sum(Point { x: 1, y: 2 })
}
```

Here is the stripped product from `kg build`. Numbers on the left are
word PCs within each body. The runtime converts them to instruction
ordinals when linking. Each body has its own lane numbers.

```text
main    0,1  LoadImmI 1 into s0, 2 into s1
        2,3  MoveToOutScalar s0 → s2, s1 → s3
          4  MakeStruct using s2 and s3, result r0
          6  MoveToOutRef r0 → r1
          7  CallDirect sum with r1, result s0
          9  ReturnScalar s0

sum     0,2  GetStructFieldScalar r0 fields 0 and 1 → s0 and s1
        4,5  MoveToOutScalar s0 → s3, s1 → s4
          6  CallDirect add with s3 and s4, result s2
          8  ReturnScalar s2

add       0  AddI32 s0 + s1 → s2
          1  ReturnScalar s2
```

### Construct and publish

`main` needs one reference local, one outgoing reference slot, two
scalar locals and two outgoing scalar slots. Construction goes through
[`execute_effect`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs)
and [`construct_tail`](../../crates/kagari-runtime/src/vm/aggregate.rs).
The VM polls allocation pressure with the existing references rooted.
Point has an 8-byte header and two 8-byte scalar fields. Its packed
counts are `0x0002_0000`, with zero references in the low half. On the ordinary
page path, the 24-byte layout fits a 32-byte slot. Publication puts the
pointer into r0 before retiring the outgoing references. Scalar staging
bits may remain. Verification requires fresh writes before reuse.

If a Minor sees this new Point in the reference bank, it marks the
object and promotes it on commit. There are no child references to
enqueue. During `sum`, both main's local and the argument can keep
that same Point alive. A later Minor skips the old Point. Major
can reclaim it once it is unreachable.

### Borrow the callee's window

`CallDirect` publishes **the call site** and checks cancellation when
enabled. The current installation selects the body of sum. After reserving frame
and bank storage, main's outgoing r1 is sum's r0. No reference is copied
again. The scalar arguments are empty, so sum's scalar base is the end of
main's two locals even though the unused wire operand is zero.

Inside sum, the portable [`Registers::try_field`](../../crates/kagari-runtime/src/vm/aggregate.rs)
loads that reference, checks the live tag and tail bounds, and reads
the linked scalar offsets. The [ARM64 segment](runtime/scalar-execution.md#arm64-instruction-segments-on-macos)
can read the same packed fields directly when eligible. The first and
second fields yield 1 and 2.
Moves stage them for add. At add entry the physical scalar bank looks like

```text
absolute slot     0   1   2   3   4   5   6   7
main locals       1   2
sum locals                1   2   _
sum outgoing                          1   2
add registers                         1   2   _
```

An underscore marks an unwritten logical value. Slots 5 and 6 are shared
by the last two rows. The linker has already counted sum's five scalar
slots (three local and two outgoing). With base 2 this gives an end of 7.
The callee add needs three slots at base 5, so admission checks space
through end 8 before switching frames. Scratch charges the full capacity
of its five vectors, including unused storage, against the current limit.
Each frame switch reborrows the slices after any Vec growth. There is
no Rust recursion on this path.

### Commit the sum and return

Add reads lanes 0 and 1 in its own scalar window, checks i32 addition
and writes 3 to lane 2 (absolute slot 7). An overflow would publish
add's word 0 and leave the destination unwritten. The suspended frames
still identify their calls at sum word 6 and main word 7.

On success the interpreter pops add, restores sum's bank lengths, writes
3 to sum's s2 (absolute slot 4) and selects sum's word 8, ordinal 5.
The next return sends 3 to main's s0. No automatic cancellation or GC
poll occurs on either plain return. A debugger sees each site before
execution. The outer return publishes its site before handing off the
result. See the [execution model](runtime/scalar-execution.md) and
[compiled projection](runtime.md) for the other execution boundaries.

---

## 6. Inspecting Real Bytecode Yourself

You can compile any small `.kgr` snippet to `.kbc` and disassemble its exact
Compact instructions and slot counts with `kg inspect` (see
[KBC disassembly](../spec/toolchain-tools.md#kbc-disassembly)):

```text
cargo run -p kagari-cli -- build path/to/sample.kgr -o target/sample.kbc
cargo run -p kagari-cli -- inspect target/sample.kbc --list-functions
cargo run -p kagari-cli -- inspect target/sample.kbc --function '@240'
```

Replace `@240` with the slot printed for your own main.
Start with a 5-line scalar function, then add a `struct`, then a function call,
and watch how the emitted opcodes map 1-to-1 onto
[`vm/dispatch.rs`](../../crates/kagari-runtime/src/vm/dispatch.rs) and
[`vm/dispatch/effects.rs`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs).
