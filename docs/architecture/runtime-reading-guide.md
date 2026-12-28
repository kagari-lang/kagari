# Runtime reading guide

Follow an instruction from a verified product to a published result. The
[Runtime overview](runtime.md) maps owners; [one call](runtime/calls.md)
explains frame changes, generated code and Native transitions in detail.

## 1. Start at the executable boundary

Runtime does not depend on source analysis. Both source and artifact paths
supply a verified Compact program. The [linker](../../crates/kagari-runtime/src/code.rs)
checks it against the installed providers and prepares bodies. Verification
establishes types, initialized reads, bank bounds and access. It cannot
establish a future receiver's generation, dynamic index or available space.
A word PC identifies the portable operation. Linked instructions use dense
ordinals and preserve the original location for traps and observation.

## 2. Locate the active frame

Read `Vm`, `Execution` and `CallFrame` in [vm.rs](../../crates/kagari-runtime/src/vm.rs).
The actor owns the adopted image, heap, Host store, statics, tasks and limits.
An execution borrows these for a turn. A 24-byte frame records body, PC,
reference and scalar bases, image and destination. A retained image index
selects the older code lease needed by that frame.

[Scratch](../../crates/kagari-runtime/src/vm/scratch.rs) owns frames, leases,
guard cleanup, `ScalarBank` and `Vec<GcSlot>`. A dedicated actor keeps its
own scratch; shared actors borrow a box from the current thread's bounded
pool. Scalar bits are not roots. A managed slot can be vacant, a pointer or
an immediate enum on 64-bit targets. A [component home](runtime/calls.md#selection-and-frame-entry)
can give one logical value several scalar and root positions. Do not infer
one heap allocation per source aggregate or dereference every reference lane.

## 3. Follow dispatch and allocation

In [`drive_until_boundary`](../../crates/kagari-runtime/src/vm/dispatch.rs)
follow `LoadImmI` and `AddI32` through the current register slices. End
those loans before changing frames or growing banks. A taken backward edge
checks cancellation when enabled; it does not collect or yield. On macOS
ARM64 a [segment](runtime/scalar-execution.md#arm64-instruction-segments-on-macos)
can finish several operations. An overflowing add leaves the destination
untouched and returns to Rust at the original operation.

Trace construction through [`execute_effect`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs).
Publish live roots before polling allocation pressure. Follow a small slot
from [page allocation](../../crates/kagari-runtime/src/heap/page.rs) to the
[kind-specific layout](../../crates/kagari-runtime/src/heap/storage.rs).
An ordinary boxed record stores reference fields before scalar fields.
A surviving young parent stays at the same address. Give it a new child
and follow the [post-store barrier](../gc-implementation-design.md#one-write-barrier)
into the next Minor, even if an old scan has not yet visited the parent.

## 4. Cross a boundary

- **Rust:** [`call_native` and `call_linked_native`](../../crates/kagari-runtime/src/vm/native.rs)
  use checked windows. End incompatible loans before GC or reentry. Nested
  failure unwinds only its suffix; publish results before dropping protection.
- **Machine code:** follow `select_native_entry`, `invoke_machine_entry`
  and `Invocation::helper` in [vm/jit.rs](../../crates/kagari-runtime/src/vm/jit.rs).
  Publish pending frames before a collecting transfer and refresh bank
  projections after it. Never restart a body after a committed effect.
- **Wait or reload:** [parking](runtime.md#owned-task-driving) retains
  initialized demand at unfinished awaits, not a thread or a Scratch loan.
  [Adoption](runtime/reload.md#actor-entry-and-the-published-epoch) changes
  ordinary call selection without rewriting existing frames.

## 5. Walk through a field read and two calls

This example follows a product that materializes a Point at a call. If you instead create a local Point in main and pass its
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

In this stripped `kg build` example the numbers on the left are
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
and compare the wire operations with prepared dispatch. Specialization and
batching can change the execution path. Follow the original operation in
[`vm/dispatch.rs`](../../crates/kagari-runtime/src/vm/dispatch.rs) and
[`vm/dispatch/effects.rs`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs).
