# Host bulk data exchange

[BX01](implementation-roadmap.md#bx01-host-array-borrowing) extends the
[Borrow model](architecture.md#host-data-interaction-models) to fixed
numeric Script arrays. The [embedding API](spec/embedding-api.md#fixed-numeric-array-loans)
and [Host interop rules](spec/host-interop.md#fixed-array-loans) define
the shipped interfaces and failure semantics. External memory, persistent
exchange and structured elements remain [separate proposals](#deferred-proposals).

## BX01 workload and decision

Retro-NES already produces a complete 256 × 240 Script `[i32]`. Reading
15 pixels per call repeated Script indexing, dispatch and synchronization
4,096 times per frame. The sink can now borrow the same array once.
The Script heap owns and accounts for it throughout. RGB expansion, the
final output copy and the emulator step remain real costs. A device or
worker that holds a frame past the callback still needs its own storage.

[Wasmtime 53.0.0-dev, Memory](https://docs.wasmtime.dev/api/wasmtime/struct.Memory.html#method.data_mut)
ties a view to the store borrow. Kagari can use the actor borrow directly
for an [array root](../crates/kagari-runtime/src/api/runtime.rs). A plain
callback can also receive several aliases of one independently rooted
object. The adapter must enforce Rust's [slice access rules](https://doc.rust-lang.org/src/core/slice/raw.rs.html)
across those arguments together.

- The [heap](../crates/kagari-runtime/src/heap/storage/arrays.rs) shares one
  numeric tail projection with the [Native byte reader](../crates/kagari-runtime/src/vm/native/array_access.rs).
  A typed root or linked parameter establishes the exact fixed array.
  The heap checks the physical kind and reuses the allocation's alignment,
  initialized length and checked extent. The [sealed elements](../crates/kagari-runtime/src/scalar.rs)
  accept all bit patterns and contain no GC edges. No write barrier, extra
  root or address cache is required. Private collection buffers are excluded.
- The [plain adapter](../crates/kagari-runtime/src/native/binding/callback.rs)
  stages reference indices through potentially collecting owned conversions.
  It resolves live slots inside one exclusive [input window](../crates/kagari-runtime/src/vm/native.rs).
  [Conflict checks](../crates/kagari-runtime/src/native/binding/callback/slices.rs)
  compare object identity before projection and report `HostBorrowConflict`.
  Signatures without a writer or with fewer than two slices skip the scan
  at compile time. Other signatures use stack storage bounded by the existing
  16 arguments. Methods and detached producers retain their own input rules.
- Both routes keep existing signatures, authorization and reload selection.
  No new Script type, portable field, execution ABI or JIT specialization
  is required. Owned [collection conversion](spec/embedding-api.md#value-collections)
  still snapshots and accounts for its elements.

## BX01 implementation and acceptance

BX01.1–BX01.6 passed local acceptance on Windows x64. The [frame benchmark](../benchmarks/README.md#frame-transfer)
separates batching from staging copies. [Heap tests](../crates/kagari-runtime/src/heap/arrays/tests.rs)
cover all ten numeric layouts, pointer identity, empty and large arrays,
signed values, negative zero and NaN payloads. The existing string-method
workload exercises UTF-8 byte consumers. Compile-fail examples check actor
exclusivity, view escape and context callbacks. Temporary Rust compile
probes also rejected slice inputs for methods, async and pending functions
and a plain `&[bool]` input.

[Module tests](../crates/kagari/src/module/tests/array_loans.rs) cover
foreign roots, same-width mismatches, reload, collection during decode,
alias conflicts before entry even for empty arrays, snapshots and disjoint
writes. Stripped VM and actual JIT calls check effects after provider and
output errors, cancellation and successful reuse.

Three focused heap and projection tests also passed under Miri on
`x86_64-unknown-linux-gnu` with nightly `33686a5743`. That compiler warned
about trait recursion in `kagari-sema`. Miri covered the unsafe access
directly, including two writers alongside a reader. VM and JIT results
come from ordinary tests. The [pinned Miri suite](../scripts/check_miri.py),
full workspace and platform, feature and backend matrices remain for CI.

### Retro-NES integration

The separate `kagari-demos` checkout uses `demos/emulators/retro-nes`.
The reference is `2896e9e0a` (the same relevant files at `a1aa4d6ea`).
The local update changes the Script and Host together. It requires a BX01
SDK. Check the resolved path with `cargo tree -p retro-nes --depth 1`.
Run `cargo run --release -p retro-nes -- --orbit-bench` for the gameplay,
replay, backend switch and reload controls.

The instrumented comparison used separate release binaries with the same
BX01 SDK on Kagari `44d723d6a`, Windows x64, Core i9-12900K, 24 logical
processors, rustc 1.101.0 MSVC, ThinLTO and default Cargo parallelism.
The SDK enabled source, collections, math, JSON and JIT. Reset both
controllers, warm each backend for 12 Orbit Break frames and emit once,
then hold A for 48 frames. Compare every RGBA and PCM byte outside timing.
The table uses the 25th sorted sample of each run. It excludes startup
and compilation. Emission includes Script rendering, conversion and the
final output copy.

| Median frame cost (ms) | Groups of 15 | Array loans |
| --- | ---: | ---: |
| JIT emission | 0.8303 | 0.2324 |
| JIT step and emission | 2.0100 | 1.9487 |
| VM emission | 12.9149 | 10.4914 |
| VM step and emission | 56.4650 | 46.6325 |

All four streams matched byte for byte, each with 11,832,160 bytes and
17,648 audio samples. The observed JIT emission had one native entry and
zero interpreted entries. The separate 30-module compile took 1,035.0 and
1,231.8 ms for JIT, 489.8 and 524.5 ms for VM. These are single sequential
runs under variable background load. The small JIT whole-frame difference
is inconclusive. Do not extrapolate compile or end-to-end speedups.

Both backends also passed a 512, 0, 511 sample sequence with clipping and
clearing checks. The original 15-sample loop could read beyond the end of
the 512-element array at counts 511 and 512.

Each frame has one video and one audio callback. An empty audio submission
clears the previous block. At 367–368 samples this replaces 4,096 video
calls and 25 audio calls, taking the sink lock three times including output
copy instead of 4,122. A 24,592-byte synthetic iNES image (16-byte header,
16 KiB PRG, 8 KiB CHR, incrementing payload modulo 256) matched byte for
byte. One length query and one checked `copy_from_slice` replace 24,593
calls per backend. Length failure precedes any destination write.
Loading both engines together took 8.158 ms before and 1.659 ms after
(median of five loads after one warmup).

Retro-GB's 1,536 video calls per frame are a follow-up. The 2,560 calls for
a 240 × 160 full frame in Ray-Craft
(`demos/graphics/ray-craft/scripts/src/framebuffer.kgr`)
read a Script `Vec<i32>`. Account for explicit staging or migrate its producer
to fixed arrays before comparing tiles. Neither demo gates BX01.

## Deferred proposals

Choose follow-ups from the observed costs and ownership needs. BX02a and BX02b are
independent. BX03 can extend BX01 directly. Each BX04 track depends only
on the relevant external memory contract and its own prerequisites.

| Candidate | Start when | First decision |
| --- | --- | --- |
| [BX02a](#bx02a-single-activation-external-views) | A synchronous Host-owned buffer still requires a material staging copy. | Prove non-escape and revocation across all execution paths before exposing a view. |
| [BX02b](#bx02b-persistent-exchange) | A consumer must retain a completed buffer while the producer continues. | Compare synchronous handoff first. Select frame or stream semantics for the actual consumer. |
| [BX03](#bx03-layout-checked-records) | Packing structured records into scalar arrays remains costly. | Verify a flat record layout at both ends before allowing direct access. |
| [BX04 JIT](#bx04-jit-access-to-external-buffers) | A shipped BX02 path spends measurable time repeating access checks. | Prove backing identity and trap order before hoisting. |
| [BX04 C](#bx04-c-projection) | FFI01 and FFI02 exist and a C caller needs a specific BX02 path. | Project the checked Rust contract and validate lifetime and release rules from C. |

### BX02a Single-activation external views

Consider `ScopedSlice<T>` and `ScopedMutSlice<T>` for a synchronous call
writing a voxel mesh directly into Host staging memory. Compare against
BX01 with one bounded copy. Existing [scoped Host entry](spec/embedding-api.md#scoped-external-host-entry)
handles a leading Host argument. Establish the need for multiple views at
arbitrary positions before adding a binding API or a dedicated table.
A candidate is a Core native type with checked `get`, `set` and bounded
bulk operations. Bracket assignment and new indexing protocols are separate.

A view belongs to one actor and activation. The backing owner must keep
the region live and initialized, with no competing writes or access to a
writable region. Check byte extents and reject overlapping nonempty regions
when either writes. Validate generation, access mode and bounds on use.
Revoke on every exit, including trap, cancellation and nested unwinding.
Keep outer loans valid on inner return. No retained pointer may outlive the
activation. Define how leased bytes interact with Host limits before entry.

**Open blocker.** A check in [ordinary storage and parking](../crates/kagari-runtime/src/vm/host.rs)
alone misses opaque captures and the early return without a Host store.
Trace [opaque references](../crates/kagari-exec/src/abi/representation.rs),
[VM and ARM64 dispatch](../crates/kagari-runtime/src/vm/dispatch.rs),
[frame stores](../crates/kagari-runtime/src/vm/frame.rs),
[JIT context](../crates/kagari-runtime/src/vm/jit.rs) and
[native fast paths](../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs).
All must agree when checks may be skipped. Prove rejection at capture,
boxing, ordinary storage, cold Future creation, suspension and escape to
Rust, even through aliases and composites. Exercise a fresh actor with no
Host handles and restore its fast path after the last view. An active scope
must never invalidate a cached assumption on reentry.

### BX02b Persistent exchange

Compare synchronous ownership transfer between actor calls first. For a
measured producer/consumer mismatch, distinguish latest-frame video
(`ExchangeBuffer<T>` with triple buffering) from ordered PCM (an SPSC
ring). Specify frame dropping, full-ring behavior and consumer disconnect
before choosing synchronization. Never block Script waiting for a reader.

- Validate `commit(n)` against capacity before publication. Oversize traps
  with `IndexOutOfBounds`. A disconnected consumer returns `false`. A trap
  before publication leaves the prior front intact. Publish only initialized
  data and define which bytes a producer must overwrite on reuse.
- Define exclusive writer ownership, publication ordering and reader release.
  Slow readers must never observe a recycled buffer. Keep storage alive
  through outstanding leases even after unregister or actor teardown.
  Check allocation arithmetic and charge all owned backing storage once
  against an explicit external memory limit, including every frame slot.
  Define the accounting owner through final release.
- Preserve compatible registrations across reload and reject changed element
  or layout contracts before adoption. Stress delayed readers, wraparound,
  teardown and reload under appropriate race and memory checks before making
  progress guarantees.

### BX03 Layout-checked records

For factory-sim, compare packed scalar staging against direct
`[GpuInstance]` upload. Consider opt-in `#[repr(C)]` value structs and a Rust
derive only if packing remains material. Start with flat numeric fields.
Reuse [Product](../crates/kagari-exec/src/layout/storage/product.rs)
`scalar_fields()`, stride and alignment for exact comparison at binding.
Require trusted Rust layout evidence and verify the installed Script layout
independently, including source-free loading and reload. A digest alone
cannot establish memory safety.

Reject padding, references, invalid bit patterns, zero-sized fields,
occupancy maps, incompatible endianness and boxed fallback. Demonstrate
alignment on small and large allocations before admitting any target layout,
including a proposed 16-byte-aligned matrix. The current codec uses low
bytes of a little-endian word. Taking the first four native bytes of a
64-bit word containing 1 yields zero on big-endian targets. Use width-specific
encoding if needed, or restrict borrowing to proven compatible layouts.
Keep ordinary products unchanged. Specify any portable changes before
implementation.

### BX04 JIT access to external buffers

Proceed only after BX02 profiling identifies repeated access checks.
The [field write summary](../crates/kagari-codegen/src/compact/graph/memory/effects.rs)
uses all 64 bits. Keep conservative call barriers until a separate backing
identity proof is justified. Distinguish payload writes from operations
that can exchange or revoke the backing. A commit through an alias, an
unknown call or reentry invalidates a cached base. A pure cancellation poll
does not exchange buffers and must still run.

Preserve first-access trap order on zero-trip loops and after earlier effects.
Test an aliased commit inside the loop and compare a tight loop against
native Script arrays with actual JIT entry. This work is independent of C.

### BX04 C projection

Follow [FFI01 and FFI02](c-abi-and-ffi-design.md) and the corresponding
BX02 ownership contract. Define `KagariTypedView` as a proposed tagged
argument with fixed-width kind and flags, address, element count and any
required verified layout. Resolve the impact on `KagariVal` size and the
public SDK before choosing an encoding. Preserve cancellation and exact
argument positions.

C callers guarantee pointer provenance, a live single allocation, initialized
elements and exclusive writable access for the loan. Check tags, flags,
alignment, nullability, arithmetic and overlap before forming references.
Permit null only at zero length and use an aligned non-null empty slice.
Reject failed multiplication first, then byte lengths over `isize::MAX`
and address addition overflow. Use overlap-safe moves where overlap is
allowed. For front-buffer acquisition, define repeated acquire, stale release
and destruction with a live reader. Test each boundary from C before exposing
the API. No JIT optimization is required.
