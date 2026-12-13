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
.kgr source ──► [ Frontend + MIR + Verifier ] ──► VerifiedBytecodeProgram (.kbc)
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
                         └─ one big `loop { match op { ... } }`
                            ├─ scalar math / jumps / direct calls ──► [3. Scratch]
                            ├─ structs / arrays / boxed enums / strings ──► [4. GcHeap]
                            ├─ Rust stdlib / Host calls           ──► [5a. Native]
                            └─ JIT-compiled scalar bodies         ──► [5b. Cranelift JIT]

  [3. Call & Value Stack] Scratch (3 Vecs, loaned per execution via TLS pool)
                          ├─ scalars: Vec<u64>       ← all active frames' scalar locals
                          ├─ refs:    Vec<GcSlot>    ← all active frames' ref locals (GC roots!)
                          └─ frames:  Vec<CallFrame> ← active call stack (24 bytes/frame)

  [4. Heap & GC]         GcHeap (4 KiB size-classed pages + large `individual` blocks)
                         ├─ Every heap object = [8 B ObjHeader] + [refs] + [scalars]
                         └─ Stop-the-world Mark-Sweep starting from `Scratch.refs` & roots
```

Hold those five names in your head—`PreparedFunc`, `drive_until_boundary`,
`Scratch`, `GcHeap`, and `Native`/`JIT`—and every file in `kagari-runtime` maps
onto one of them.

---

## 3. Three-Stage Reading Path (8 Core Files)

Read in **data-flow order**, not alphabetical directory order.

### Stage 1: Stack Layout & Interpreter Loop

1. **[`vm/scratch.rs`](../../crates/kagari-runtime/src/vm/scratch.rs#L8-L23)**
   - Read `Scratch` (`refs`, `scalars`, `frames`, `images`, `admission`) and
     notice how `Loan` ([L291-L342](../../crates/kagari-runtime/src/vm/scratch.rs#L291-L342))
     borrows a `Scratch` from a thread-local pool so idle actors stay small.
2. **[`vm.rs`](../../crates/kagari-runtime/src/vm.rs#L358-L370)**
   - Read three structs only:
     - `Vm` ([L358-L370](../../crates/kagari-runtime/src/vm.rs#L358-L370)):
       the persistent per-actor state (`heap`, `active` image, `statics`, `limits`).
     - `CallFrame` ([L530-L539](../../crates/kagari-runtime/src/vm.rs#L530-L539)):
       24 bytes holding `body`, `pc`, `ref_base`, `scalar_base`, `image`, and
       `destination`.
     - `Execution` ([L641-L656](../../crates/kagari-runtime/src/vm.rs#L641-L656)):
       the short-lived mutable borrow bundle created for one VM run.
3. **[`vm/dispatch.rs`](../../crates/kagari-runtime/src/vm/dispatch.rs#L67-L612)**
   - This is the heart of the VM (`drive_until_boundary`). Do not read every
     match arm on the first pass—trace just four:
     - `LoadImmI` / `AddI32` ([L199-L223](../../crates/kagari-runtime/src/vm/dispatch.rs#L199-L223)):
       how `scalars!(slot)` indexes `self.scratch.scalars[scalar_base + slot]`.
     - `ForLoopI32` ([L315-L345](../../crates/kagari-runtime/src/vm/dispatch.rs#L315-L345)):
       fused loop increment, branch, and cancellation/GC `poll`.
     - `CallDirect` ([L352-L461](../../crates/kagari-runtime/src/vm/dispatch.rs#L352-L461)):
       how the caller's outgoing window becomes the callee's local window
       without copying arguments.
     - `ReturnScalar` ([L484-L563](../../crates/kagari-runtime/src/vm/dispatch.rs#L484-L563)):
       how a return value lands in the caller's destination slot and pops the
       frame.
   - Glance at [`vm/dispatch/effects.rs`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs#L19-L266)
     to see the Tier-3 fallback handler where allocations, `CallNative`, and
     heap operations go.

### Stage 2: Object Memory Layout & Garbage Collector

4. **[`heap/storage.rs`](../../crates/kagari-runtime/src/heap/storage.rs#L72-L146)**
   - Read `ObjKind`, `ObjHeader` (8 bytes: `gc_color`, `kind`, `layout_tag`,
     `aux`), `TailHeader` (4 bytes for mixed ref+scalar objects), and `GcPtr`.
5. **[`heap/page.rs`](../../crates/kagari-runtime/src/heap/page.rs#L12-L87)**
   - Read `SLOT_SIZES` (`[16, 32, 48, 64, 128, 256, 512]`), `PageHeader`
     (`occupied` and `marked` bitmaps), `Page::allocate`
     ([L153-L168](../../crates/kagari-runtime/src/heap/page.rs#L153-L168)), and
     `Page::sweep` ([L192-L209](../../crates/kagari-runtime/src/heap/page.rs#L192-L209)).
   - Notice `slot_bit` ([L65-L74](../../crates/kagari-runtime/src/heap/page.rs#L65-L74))
     — this is where the review flagged integer division in the inner GC mark
     loop.
6. **[`heap.rs`](../../crates/kagari-runtime/src/heap.rs#L727-L887)**
   - Read `GcHeap::collect` ([L727-L768](../../crates/kagari-runtime/src/heap.rs#L727-L768)),
     `GcHeap::sweep` ([L770-L789](../../crates/kagari-runtime/src/heap.rs#L770-L789)),
     and `MarkCycle::mark` ([L843-L887](../../crates/kagari-runtime/src/heap.rs#L843-L887)).
   - Notice how GC never triggers inside `alloc*` directly; instead, the VM
     calls `poll_heap` at explicit safepoints when `&scratch.refs` is
     consistent.

### Stage 3: Rust Interop & Cranelift JIT Boundary

7. **[`vm/native.rs`](../../crates/kagari-runtime/src/vm/native.rs#L587-L668)**
   - Read `call_native` and `call_linked_native` to see how a script call hands
     argument windows to Rust, checks cancellation/reentry, and writes back the
     result.
8. **[`vm/jit.rs`](../../crates/kagari-runtime/src/vm/jit.rs#L123-L336)** and
   **[`kagari-codegen-cranelift/src/jit/compact/lower.rs`](../../crates/kagari-codegen-cranelift/src/jit/compact/lower.rs)**
   - Read `try_run_native`, `Invocation::helper`, `native_poll`, and
     `native_call`. Seeing these ~200 lines immediately explains why the
     current JIT beats the interpreter on pure scalar loops but slows down
     2×–5× on calls and heap accesses.

---

## 4. Four "Noise Zones" to Skip on the First Pass

These areas account for ~70% of the runtime-side codebase, but **none of them
are needed to understand the core execution model**. Skip them until Stages
1–3 feel completely clear:

1. **Contract, wire & reload machinery** (`kagari-exec/`, `kagari-bytecode/`,
   `kagari-runtime/src/code/reload*`, `vm/publication.rs`): ~47k LOC of
   serialization, verification, and cross-version compatibility proofs.
2. **Async tasks & parking** (`vm/driver.rs`, `vm/parking.rs`, `vm/futures.rs`,
   `task/`): cooperative slicing, suspended call-chain snapshots, and task
   queues.
3. **Tooling & conversion layers** (`vm/dto/`, `code/reflection*`,
   `vm/debug*`): Serde value bridges, reflection metadata, and debugger hooks.
4. **[Arrays, buffers and guards](runtime.md#arrays-buffers-and-guards)**:
   follow an insertion from [Vec](../../library/std/std/collections/sequence/vec.kgr)
   through [Alloc](../../library/core/alloc/buffer.kgr) to typed GC storage in
   `heap/storage/arrays.rs`. The Script method owns the length and revision;
   `vm/native/guard.rs` restores synchronous access state on exit.

---

## 5. Concrete Walkthrough: Tracing a 10-Line Program by Hand

To turn the code into an intuitive picture, trace this tiny program through
`Scratch`, `dispatch.rs`, and `GcHeap`:

```text
struct Point { x: i32, y: i32 }

fn add(a: i32, b: i32) -> i32 {
    a + b
}

fn main() -> i32 {
    val p = Point { x: 1, y: 2 }
    add(p.x, p.y)
}
```

### Step 1: Entering `main`

Suppose `main` needs 1 ref local (`r0` for `p`), 4 scalar slots (`s0..s1` for
locals, `s2..s3` as the outgoing argument window), and `add` needs 2 scalar
parameters (`s0` = `a`, `s1` = `b`, plus 1 temp `s2` for the sum).

When `main` begins, `Scratch` holds:

```text
frames:  [ Frame 0 { body: main, pc: 0, ref_base: 0, scalar_base: 0 } ]
refs:    [ NULL ]                      // r0 = p (uninitialized yet)
scalars: [ 0, 0, 0, 0 ]                // s0..s1 locals, s2..s3 outgoing window
```

### Step 2: `LoadImmI` + `MakeStruct` (`val p = Point { x: 1, y: 2 }`)

1. Two `LoadImmI` instructions run inline inside `dispatch.rs`
   ([L199-L201](../../crates/kagari-runtime/src/vm/dispatch.rs#L199-L201)),
   writing `1` and `2` into `main`'s outgoing scalar slots `s2` and `s3`:
   ```text
   scalars: [ 0, 0, 1, 2 ]
   ```
2. `MakeStruct` falls through to `dispatch_effect`
   ([`effects.rs:212-227`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs#L212-L227))
   → `construct_tail`:
   - `Point` has 0 refs and 2 scalars → total size = `8 B (ObjHeader) + 2 × 8 B (u64) = 24 B`.
   - `Classes::class_for(24)` picks the **32-byte size class** (`SLOT_SIZES[1] = 32`).
   - `Page::allocate` finds a free bit in a 4 KiB page's `occupied` bitmap and
     returns a raw pointer `ptr: GcPtr`.
   - The 32-byte slot in the page is initialized as:
     ```text
     offset  0..8 : ObjHeader { gc_color: 0, kind: Scalar, layout_tag: 0, aux: 2 }
     offset  8..16: 1u64   (Point.x)
     offset 16..24: 2u64   (Point.y)
     offset 24..32: unused padding inside 32 B slot
     ```
   - `construct_tail` stores `ptr` into `refs[0]` (`p`) and zeroes the outgoing
     scalar slots `s2..s3`:
     ```text
     refs:    [ ptr(Point) ]
     scalars: [ 0, 0, 0, 0 ]
     ```

> **What if GC ran right now?**
> `MarkCycle::mark` scans `&scratch.refs`, sees `ptr(Point)` at `refs[0]`,
> masks `ptr & !4095` to reach the page's `PageHeader`, sets its bit in
> `PageHeader::marked`, sees `ObjKind::Scalar` (`needs_scan() == false`), and
> moves on without pushing `Point` onto the gray stack.

### Step 3: `GetStructFieldScalar` (`p.x`, `p.y`)

1. Two `GetStructFieldScalar` instructions hit the Tier-2 fast wrapper
   `try_struct_field` ([`dispatch.rs:572-575`](../../crates/kagari-runtime/src/vm/dispatch.rs#L572-L575))
   → `read_aggregate`, reading offset `0` (`1`) and offset `1` (`2`) from
   `ptr(Point)` into `main`'s outgoing scalar slots `s2` and `s3`:
   ```text
   scalars: [ 0, 0, 1, 2 ]
                     ▲  ▲
                     └──┴── outgoing argument window for `add(a, b)`
   ```

### Step 4: `CallDirect` (`add(p.x, p.y)`) — Overlapping Window

`CallDirect` runs inline in `dispatch.rs`
([L352-L461](../../crates/kagari-runtime/src/vm/dispatch.rs#L352-L461)):

1. Saves `main`'s next PC on Frame 0.
2. Resolves `add` via `self.image.body_index(slot)` (current active image).
3. Sets `add`'s `scalar_base = 2` — **overlapping directly onto `main`'s
   outgoing slots `s2..s3`** so `a = 1` and `b = 2` are already in `add`'s `s0`
   and `s1` with **zero copying**! Extends `scalars` by 1 slot for `add`'s `s2`:
   ```text
   frames:  [ Frame 0 { main, ref_base: 0, scalar_base: 0 },
              Frame 1 { add,  ref_base: 1, scalar_base: 2, destination: s0 } ]
   refs:    [ ptr(Point) ]
   scalars: [ 0, 0, | 1, 2, 0 ]
              main  | add (a=1, b=2, tmp=0)
   ```
4. Updates the local loop variables (`body`, `scalar_base`, `ref_base`, `pc = 0`)
   in place and continues the loop—no Rust recursion.

### Step 5: `AddI32` + `ReturnScalar`

1. In `add`, `AddI32` computes `(scalars[2] as i32).checked_add(scalars[3] as i32)`
   → writes `3` into `scalars[4]` (`add`'s `s2`).
2. `ReturnScalar` ([`dispatch.rs:484-563`](../../crates/kagari-runtime/src/vm/dispatch.rs#L484-L563)):
   - Polls cancellation/GC.
   - Pops Frame 1 (`add`), truncates `scalars` back to `main`'s end.
   - Writes `3` into Frame 0's destination slot (`main`'s `s0`), restores
     `main`'s `body`/`pc`/`bases`, and continues.

### Step 6: Comparing What Happens Under Current Cranelift JIT

If `main` and `add` run under the current Cranelift JIT (`6eb7c931d`):
- `MakeStruct` and both `GetStructFieldScalar` ops exit generated code via
  `call_indirect(native_effect)` → `catch_unwind` → `Arc::clone` → `dispatch_effect`.
- `CallDirect` to `add` exits generated code via `call_indirect(native_call)` →
  `catch_unwind` → `Arc::clone` → OS `remaining_stack()` → pushes Frame 1 →
  re-enters `drive_until_boundary` → `try_run_native` (second OS stack probe +
  `Arc::clone`) → calls `add`'s machine code.
- Inside `add`, `AddI32` runs in 2 native instructions (`sadd_overflow`), and
  then `ReturnScalar` calls `native_poll` via C-ABI FFI before returning.

That contrast makes the entire [runtime architecture review](../runtime-architecture-review.md)
concrete in one glance.

---

## 6. Inspecting Real Bytecode Yourself

You can compile any small `.kgr` snippet to `.kbc` and disassemble its exact
Compact instructions and slot counts with `kg inspect` (see
[KBC disassembly](../spec/toolchain-tools.md#kbc-disassembly)):

```text
cargo run -p kagari-cli -- build path/to/sample.kgr -o target/sample.kbc
cargo run -p kagari-cli -- inspect target/sample.kbc --list-functions
cargo run -p kagari-cli -- inspect target/sample.kbc --function 'main'
```

Start with a 5-line scalar function, then add a `struct`, then a function call,
and watch how the emitted opcodes map 1-to-1 onto
[`vm/dispatch.rs`](../../crates/kagari-runtime/src/vm/dispatch.rs) and
[`vm/dispatch/effects.rs`](../../crates/kagari-runtime/src/vm/dispatch/effects.rs).
