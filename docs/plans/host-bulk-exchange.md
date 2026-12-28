# Host bulk data exchange

**Decision:** BX01 is implemented. [BX03.1](#bx03-implementation-stages)
measured producer costs, not permission to register records. BX03.2–BX03.5
remain paused. [BX02 and BX04](#deferred-proposals) need independent
evidence; neither an array loan nor a layout match authorizes them.

[BX01](../implementation-roadmap.md#host-bulk-exchange-order) extends the
[Borrow model](../architecture.md#host-data-interaction-models) to fixed
numeric Script arrays. The [embedding API](../spec/embedding-api.md#fixed-numeric-array-loans)
and [Host interop rules](../spec/host-interop.md#fixed-array-loans) define
the shipped interfaces and failure semantics. The [UI baseline](#ui-baseline)
informs [BX03](#bx03-layout-checked-records), [BX02a](#bx02a-single-activation-external-views)
and [BX02b](#bx02b-persistent-exchange).

## BX01 workload and decision

Retro-NES already produces a complete 256 × 240 Script `[i32]`. Reading
15 pixels per call repeated Script indexing, dispatch and synchronization
4,096 times per frame. The sink can now borrow the same array once.
The Script heap owns and accounts for it throughout. RGB expansion, the
final output copy and the emulator step remain real costs. A device or
worker that holds a frame past the callback still needs its own storage.

[Wasmtime 53.0.0-dev, Memory](https://docs.wasmtime.dev/api/wasmtime/struct.Memory.html#method.data_mut)
ties a view to the store borrow. Kagari can use the actor borrow directly
for an [array root](../../crates/kagari-runtime/src/api/runtime.rs). A plain
callback can also receive several aliases of one independently rooted
object. The adapter must enforce Rust's [slice access rules](https://doc.rust-lang.org/src/core/slice/raw.rs.html)
across those arguments together.

- The [heap](../../crates/kagari-runtime/src/heap/storage/arrays.rs) shares one
  numeric tail projection with the [Native byte reader](../../crates/kagari-runtime/src/vm/native/array_access.rs).
  A typed root or linked parameter establishes the exact fixed array.
  The heap checks the physical kind and reuses the allocation's alignment,
  initialized length and checked extent. The [sealed elements](../../crates/kagari-runtime/src/scalar.rs)
  accept all bit patterns and contain no GC edges. No write barrier, extra
  root or address cache is required. Private collection buffers are excluded.
- The [plain adapter](../../crates/kagari-runtime/src/native/binding/callback.rs)
  stages reference indices through potentially collecting owned conversions.
  It resolves live slots inside one exclusive [input window](../../crates/kagari-runtime/src/vm/native.rs).
  [Conflict checks](../../crates/kagari-runtime/src/native/binding/callback/slices.rs)
  compare object identity before projection and report `HostBorrowConflict`.
  Signatures without a writer or with fewer than two slices skip the scan
  at compile time. Other signatures use stack storage bounded by the existing
  16 arguments. Methods and detached producers retain their own input rules.
- Both routes keep existing signatures, authorization and reload selection.
  No new Script type, portable field, execution ABI or JIT specialization
  is required. Owned [collection conversion](../spec/embedding-api.md#value-collections)
  still snapshots and accounts for its elements.

## BX01 implementation and acceptance

BX01.1–BX01.6 passed local acceptance on Windows x64. The [frame benchmark](../../benchmarks/README.md#frame-transfer)
separates batching from staging copies. [Heap tests](../../crates/kagari-runtime/src/heap/arrays/tests.rs)
cover all ten numeric layouts, pointer identity, empty and large arrays,
signed values, negative zero and NaN payloads. The existing string-method
workload exercises UTF-8 byte consumers. Compile-fail examples check actor
exclusivity, view escape and context callbacks. Temporary Rust compile
probes also rejected slice inputs for methods, async and pending functions
and a plain `&[bool]` input.

[Module tests](../../crates/kagari/src/module/tests/array_loans.rs) cover
foreign roots, same-width mismatches, reload, collection during decode,
alias conflicts before entry even for empty arrays, snapshots and disjoint
writes. Stripped VM and actual JIT calls check effects after provider and
output errors, cancellation and successful reuse. The same module suite
checks the [Compact contract](../spec/bytecode/records.md) separately for
installed Host passing styles and a mismatched Native receiver loan.

Three focused heap and projection tests also passed under Miri on
`x86_64-unknown-linux-gnu` with nightly `33686a5743`. That compiler warned
about trait recursion in `kagari-sema`. Miri covered the unsafe access
directly, including two writers alongside a reader. VM and JIT results
come from ordinary tests. The [pinned Miri suite](../../scripts/check_miri.py),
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

## UI baseline

The `kagari-demos` UI on top of `704c01a66` pins the same clean
Kagari `77b2e111e` for both routes. Run `kagari-ui --bulk --bench` with
the Cargo config produced by `demos/ui/kagari-ui/pin.ps1`. Its
`BENCHMARKS.md` records the controls, timing boundaries and allocation
probe. Existing callbacks remain the default.

- **A** uses the existing node calls. The merged `label` queue needs
  20,003 calls at 10,001 nodes versus 35,003 for individual fields.
- **B** reuses Script `[i32]` and `[u8]` arrays and submits both used
  prefixes once. KUIF v1 has three header words, 17 words per preorder
  node, exclusive subtree ends and consecutive UTF-8 ranges. At 1280 × 820
  the opening Gallery frame has 613 nodes and 42,619 bytes. Calls went
  from 918 to four, including three non-payload calls on both paths.
- `src/bridge.rs` admits one output route per frame and checks counts
  before slicing. `src/packet.rs` validates the tree, IDs, bounds, modal
  layer and text while constructing an owned frame. Errors, duplicate
  submissions, mixed output and traps discard staged output, mounts and
  redraw requests. Previous published state survives. This staging
  leaves ordinary Script and Host effects intact.

The replay checks canonical packets outside timing, tree equality,
state, redraw and recovery, with an independent Rust queue. Median of
three warm per-process P50s on Windows x64, i9-12900K, Rust 1.101.0,
release without LTO and default build parallelism. At 10,001 nodes the
JIT took 1.61 ms for B versus 6.63 ms for `label` (5.64 ms with the
original scripts). VM took 22.34 ms versus 4.94 ms (4.66 ms original).
The JIT gain also held in Gallery and Studio. VM time was concentrated
in Script production before submission. A 0.20 ms Rust decode control
alone would miss that cost. GPUI conversion was measured separately.
Layout, drawing and presentation remain unmeasured.

## BX03 Layout-checked records

**Proposed API.** Allow read-only record parameters in
plain synchronous Rust callbacks. Script owns a fixed array. Rust borrows
its contiguous elements until the callback returns. Multiple arguments
use the existing [BX01 rules](../spec/host-interop.md#fixed-array-loans).
This is the [Borrow model](../architecture.md#host-data-interaction-models).

For example, a UI package would import a provider-declared `UiNode` and
construct values with 17 public numeric fields. A proposed registration
looks like this (names are provisional).

```rust
m.record_type::<UiNode>()?;
m.func("submit", |nodes: &[UiNode], count: i32, text: &[u8], used: i32| {
    stage_validated_frame(nodes, count, text, used)
})?;
```

The typed path C uses the same 17 `i32` fields as B, 68 bytes per element
on the target with alignment four. The fixed array carries records only.
KUIF framing belongs to B. The separate text array still uses byte offsets
and lengths. Rust's owned UI `Node` contains a `String` and cannot serve as
the borrowed record. Reserve a parent index at begin and write the whole
value at end when practical. Include any extra state or replacements
needed for late style changes and subtree ends in producer costs.

**Scope.** One provider owns the nominal declaration. Restrict the initial
surface to nongeneric, nonempty, flat records of BX01 numeric primitives.
No Script layout syntax, mutable record loans, record roots, nested products,
private collection buffers, context callbacks, methods, async inputs or
borrowed results. Keep the existing numeric `ArrayElement` sealed. No new
GPU layout class, external allocation, exchange channel or JIT fast path.
Revisit those independently when a consumer needs them. Factory-sim
instance upload and over-aligned matrices remain separate follow-ups.

### Ownership and admission

| Owner | Responsibility | Failure |
| --- | --- | --- |
| Rust derive and SDK registration | Exact Rust type, ordered field names, numeric kinds and offsets, record size and alignment. Register one public Script `value struct` with immutable fields in the owning module. | Reject an unsupported Rust shape or conflicting registration before use. |
| Provider contract | Carry the logical declaration and exact array signature through source export, compile-only import and identity checks. | Reject missing or conflicting logical definitions. |
| Runtime link | Match the installed Rust requirement to the final checked declaration and physical product recipe before admitting the callback. | Reject the affected binding before execution or publishing a reload. |
| Heap and callback | Check the live fixed array, resolve the rooted arguments after conversions and keep the loans disjoint from all writers. | Fail before callback entry. Keep existing cleanup and trap order. |
| UI consumer | Validate lengths and node semantics. Own any data needed after return. | Discard a failed frame without publishing partial state. |

**Rust evidence.** Follow [bytemuck 1.25.2 Pod derive](https://docs.rs/bytemuck/latest/bytemuck/derive.Pod.html)
for field and padding checks. Require `#[repr(C)]`, `Copy` and named public
fields. Generate the evidence from actual field types and Rust's
[`offset_of!`](https://doc.rust-lang.org/std/mem/macro.offset_of.html),
size and alignment. Use the sealed numeric bounds for each field. Exclude
packed or explicitly aligned records, padding including trailing padding,
zero-sized fields, bool, char, enums, references and types with drop glue.
The derive implements an unsafe contract covering the exact type, field
layout and validity of every bit pattern. A safe user trait, field
spelling, type name or fingerprint cannot authorize a cast. Kagari also
requires the installed nominal schema to match.

**Logical identity.** Register the Rust type once in the existing
[provider index](../../crates/kagari-runtime/src/native/provider.rs). Generate
one logical declaration and use it for registration, source and
[fingerprinting](../../crates/kagari/src/module/fingerprint.rs). The
[source writer](../../crates/kagari/src/module/source.rs) can emit a
`value struct` definition but its `Writer::ty` cannot yet name one in a
signature. Extend it alongside [Types::validate](../../crates/kagari/src/module/resolve.rs)
and [contract validation](../../crates/kagari/src/module/contract/validation.rs).
Check category as well as declaration ID. Limit use to direct fixed array
parameters of plain synchronous functions. Keep returns, nested carriers
and [owned DTOs](../spec/embedding-api.md#value-collections) unchanged.

Reuse [type declaration records](../../crates/kagari-exec/src/declarations/wire/declarations.rs),
[WireType](../../crates/kagari-exec/src/type_wire.rs) and the existing
[Compact tag 18 and L1–L2](../spec/bytecode/records.md). Compile-only import
carries no authority to project Rust memory. Keep physical offsets and
pointers out of portable data. No wire, execution ABI or version change
is planned. Specify any newly discovered format need before implementation.

**Link admission.** Carry the requirement on the registered adapter.
For a new [Native import](../../crates/kagari-runtime/src/native/binding/link.rs)
use the final facts already available in [NativeTargets](../../crates/kagari-runtime/src/code/native.rs).

- Check the exact applied `TyKind::ValueStruct` and its ordered public,
  immutable field names and types against the provider declaration.
  [AggregateContracts::struct_fields](../../crates/kagari-runtime/src/code/aggregate.rs)
  supplies fields across base and patch. Its key alone omits the category.
- Compare [Product::scalar_fields](../../crates/kagari-exec/src/layout/storage/product.rs),
  offsets, stride and alignment against the Rust evidence. A unary wrapper
  can reuse a child recipe and a zero-word child can disappear. A physical
  match alone cannot authorize access. Reject a missing or incompatible
  recipe at binding. Other valid programs keep their storage choices.
- [Exact adapter preparation](../../crates/kagari-runtime/src/native/binding.rs)
  must succeed before the invoker becomes callable. A retained
  [P3 import reference](../spec/bytecode/patches.md) reuses its admitted slot
  without preparation under the existing importer, provider, signature
  and layout invariants. An authorized first use can reference an installed
  layout absent from patch bytes. Validate it against the combined indexes.
  Reject incompatible publication atomically and preserve [call selection](../spec/module-activation.md#live-installations-and-call-selection).
  No per-frame field scan, per-array cache or global layout registry.

**Live memory.** Product fields use little-endian bytes. Initially enable
direct borrowing only on little-endian targets with proven alignment.
Use the [heap's product payload](../../crates/kagari-runtime/src/heap/storage/arrays.rs)
after the stride word, exclude the Buffer flag even for a full buffer,
and check the live kind and stride. Reuse checked allocation extents.
Require a non-null aligned payload even for an empty slice. Prove this
for page and large allocations. Reject unsupported targets at binding.
Apply [Rust 1.101 slice requirements](https://doc.rust-lang.org/std/slice/fn.from_raw_parts.html)
to initialized records in one live allocation. No pointer survives a call.
Use [plain argument staging](../../crates/kagari-runtime/src/native/binding/callback/slices.rs)
and finish alias checks before forming any views. No record decoding,
additional root or payload allocation is needed to grant the loan.

### BX03 implementation stages

**BX03.1 measured. Hold BX03.2–BX03.5.** The
[producer comparison](../../benchmarks/README.md#ui-record-production)
reproduces the [UI queue](#ui-baseline) with matched complete-row writes.
Source and stripped layouts match (17 i32 fields, stride 68, alignment 4).
The JIT shows no consistent construction win and no extra managed
allocations. The VM materializes a temporary for each record and two
more per parent update. At 10,001 nodes with 2,501 updates this adds
15,003 objects and 3,840,768 charged bytes per frame, even with byte
copying disabled. This cost precedes any potential Host borrow.

[IP20 VM data production](interpreter-performance.md#ip20-vm-data-production)
confirmed the decision. At 10,001 nodes with updates and UTF-8 the
paired record / word time ratio was 1.1635 on VM and 1.0050 on JIT.
Both direct-store experiments regressed ordinary VM word production.
Per-label Native copying regressed JIT. Keep BX01 and the current UI
default. Resume BX03.2 only for a measured record-specific benefit or
a concrete schema maintenance need with the remaining production cost
explicitly accepted. Savings common to both producers do not count
as evidence for a record API.

Keep each checkpoint buildable. Run focused tests and the
[repository checks](../../AGENTS.md#validation-and-execution). Leave full
workspace and platform matrices to CI. Keep the record adapter private
until both the link and memory checks are in place.

1. **BX03.1 · Measure before adding APIs.** Use a local 17-field Script
   `value struct` in the existing queue workload. Compare with B at the same
   sizes, including initialization, node construction, parent completion
   and any managed temporaries. Consume all rows and check them against
   the reference outside timing. Confirm the source and stripped product
   layout with an independent offset oracle. If construction regresses,
   diagnose it before proceeding. Continue only for a measurable packing
   cost or a concrete schema maintenance problem. Record the decision here.
2. **BX03.2 · Register one record.** After the IP20 decision above,
   specify the embedding, Host and failure contracts, then add the
   derive and declaration. Recompile generated source and round-trip
   the compile-only contract. Verify
   field-sensitive fingerprints. Reject padding, nonnumeric fields,
   wrong categories, conflicting IDs and unsupported signature positions.
   Preserve owned DTO rejection and BX01 registration.
3. **BX03.3 · Admit the binding.** Connect the adapter to logical and
   physical facts. Use valid independent stripped inputs with swapped
   same-kind fields, signedness changes and a nested wrapper to test
   supplier mismatch. Verify rejection before entry. Test missing Rust
   evidence at registration and an unavailable recipe at its layout
   consumer where reachable. Never manufacture a portable proof field.
   Exercise a retained import, an authorized new import using a base
   layout and an incompatible patch with the old installation still usable.
4. **BX03.4 · Project and invoke.** Add the heap projection and a record
   input kind to `PlainArg`. Expose read-only `&[R]` on `func`. Extend
   [heap tests](../../crates/kagari-runtime/src/heap/arrays/tests.rs) for
   empty, small, large and Buffer cases. Check pointer identity, signed
   bits and NaNs under Miri. At the SDK mix two reads of one array, text,
   a collecting conversion and a disjoint numeric writer. Verify escape
   rejection, callback failure, cancellation and reuse through stripped
   VM and observed native JIT entry.
5. **BX03.5 · Decide adoption.** Run B and C with the same SDK, input,
   text, capacity policy, validation, ownership and publication. Verify
   the same replay outputs as A. Compare full-frame time, calls, copies
   and allocations under the [measurement policy](../implementation-roadmap.md#quick-measurements).
   Require no loan-induced allocation or payload copy. Check an unchanged
   numeric callback for overhead. Keep the simpler route if gains are
   inconclusive. Identify any remaining allocation or
   copy that BX02a could remove before scheduling it.

## Deferred proposals

After the [UI baseline](#ui-baseline) and BX03 assessment, consider BX02a
before BX02b. Neither requires the other or BX03. Keep the existing
[roadmap order](../implementation-roadmap.md#host-bulk-exchange-order).

| Candidate | Start when | First decision |
| --- | --- | --- |
| [BX02a](#bx02a-single-activation-external-views) | A synchronous Host-owned buffer still requires a material staging copy. | Prove non-escape and revocation across all execution paths before exposing a view. |
| [BX02b](#bx02b-persistent-exchange) | A consumer must retain a completed buffer while the producer continues. | Compare synchronous handoff first. Select frame or stream semantics for the actual consumer. |
| [BX04 JIT](#bx04-jit-access-to-external-buffers) | A shipped BX02 path spends measurable time repeating access checks. | Prove backing identity and trap order before hoisting. |
| [BX04 C](#bx04-c-projection) | FFI01 and FFI02 exist and a C caller needs a specific BX02 path. | Project the checked Rust contract and validate lifetime and release rules from C. |

### BX02a Single-activation external views

Consider `ScopedSlice<T>` and `ScopedMutSlice<T>` for a synchronous call
writing a voxel mesh directly into Host staging memory. Compare against
BX01 with one bounded copy. Existing [scoped Host entry](../spec/embedding-api.md#scoped-external-host-entry)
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

**Open blocker.** A check in [ordinary storage and parking](../../crates/kagari-runtime/src/vm/host.rs)
alone misses opaque captures and the early return without a Host store.
Trace [opaque references](../../crates/kagari-exec/src/abi/representation.rs),
[VM and ARM64 dispatch](../../crates/kagari-runtime/src/vm/dispatch.rs),
[frame stores](../../crates/kagari-runtime/src/vm/frame.rs),
[JIT context](../../crates/kagari-runtime/src/vm/jit.rs) and
[native fast paths](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/managed.rs).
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

### BX04 JIT access to external buffers

Proceed only after BX02 profiling identifies repeated access checks.
The [field write summary](../../crates/kagari-codegen/src/compact/graph/memory/effects.rs)
uses all 64 bits. Keep conservative call barriers until a separate backing
identity proof is justified. Distinguish payload writes from operations
that can exchange or revoke the backing. A commit through an alias, an
unknown call or reentry invalidates a cached base. A pure cancellation poll
does not exchange buffers and must still run.

Preserve first-access trap order on zero-trip loops and after earlier effects.
Test an aliased commit inside the loop and compare a tight loop against
native Script arrays with actual JIT entry. This work is independent of C.

### BX04 C projection

Follow [FFI01 and FFI02](ffi.md) and the corresponding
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
