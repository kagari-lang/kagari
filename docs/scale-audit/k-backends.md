# K · What cold bodies cost in VM, JIT and offline AOT

[Audit index](README.md)

Static review at `896408c6d`. [Roadmap 04–06](../implementation-roadmap.md#0406-measure-before-changing-ownership) measures build and execution separately.
[10](../implementation-roadmap.md#deployment-and-runtime-memory) owns preparation, [15](../implementation-roadmap.md#1315-bound-parallel-work) owns offline workers.
The [older 285 of 28,599 trace](../implementation-roadmap.md#where-the-current-measurements-stop) is a coverage warning. This review makes no speedup or RSS claim.

## Actual preparation and dispatch

```mermaid
flowchart TD
    seal["Verified Compact program"] --> bind["Bind slots and prepare execution facts"]
    seal --> offline["Offline Cranelift projects image and emits object"]
    offline --> bundle["Publish bundle with Compact artifact"]
    bundle --> load["Host verifies deployment, projects listed bodies and loads trusted DLL"]
    load --> bind
    bind -->|JIT enabled| image["Project all candidate bodies"]
    bind -->|VM or mounted AOT| maps["Reuse matching root maps or derive missing maps"]
    image --> maps
    maps --> prepare["Link PreparedFunc and instruction records for every body"]
    prepare -->|eager JIT| eager["Compile whole projection batch"]
    prepare -->|tiered JIT| tier["Install inputs for later sampling"]
    prepare -->|VM or AOT| route["Select entry on fresh frame"]
    eager --> route
    tier --> route
    route -->|entry available and allowed| native["Enter native after stack admission"]
    route -->|no selection| vm["Interpret from prepared records"]
```

[Install](../../crates/kagari-runtime/src/code.rs#L497-L625) shares the route. [Binding](../../crates/kagari-runtime/src/code/compiled.rs#L163-L212)
may run slot planning alongside tiered projection and joins both before consuming the seal.
[Preparation](../../crates/kagari-runtime/src/code/compiled.rs#L220-L280) attaches mounted entries, selects VM only,
submits the complete eager input or starts tiered work. Required JIT entry [disables tiering](../../crates/kagari-runtime/src/compact/jit.rs#L127-L141).

## Where the representations coexist

```mermaid
flowchart TD
    seal["Compact verifier seal"] -->|borrow| facts["ProjectionFacts"]
    facts --> roots["Original-bank local roots"]
    facts --> jit["Optional JitBody per supplied body"]
    roots -->|move| prepared["PreparedFunc"]
    prepared --> projection["Projection owns instruction records, switches and park facts"]
    prepared -->|machine handle| machine["Runtime Body"]
    machine -->|tiered input while pending| input["Boxed projection with JitBody"]
    jit -->|tiered transfer| input
    input -->|worker clone and relocation| batch["Selected JIT batch"]
    batch -->|borrow| workGraph["Codegen Graph"]
    offline["Offline projected vector"] -->|borrow| workGraph
    workGraph --> work["Owned working bodies, analysis and budgets"]
```

## K1 · High · Tiering defers machine code after whole-image projection

**Confirmed.** [project_image](../../crates/kagari-bytecode/src/native/jit.rs#L125-L153) indexes closure targets, attempts each body
and can specialize dispatch. [Projection](../../crates/kagari-bytecode/src/native/jit.rs#L171-L234) skips resumes and oversized or
unsupported candidates and builds reachable blocks and SSA for eligible bodies. [Root selection](../../crates/kagari-bytecode/src/native/jit.rs#L67-L111)
already shares an Arc when placements agree. Grouped placement can require a different VM map.
[Changes](../../crates/kagari-runtime/src/compact/jit/tier.rs#L431-L469) moves eligible inputs into [per-body storage](../../crates/kagari-runtime/src/compact/jit/tier.rs#L253-L305)
before [sampling](../../crates/kagari-runtime/src/compact/jit/tier.rs#L639-L682). A never-sampled body can still retain its entire projection.
For N bodies and P bytes of eligible projections, there are N projection attempts and potentially P retained bytes before any call.
The [bounded worker batch](../../crates/kagari-runtime/src/compact/jit/tier/selection.rs#L66-L136) limits later compilation and clones selected bodies.

**10 decision.** Measure retained projection bytes separately from machine code. Test delayed SSA construction only for tiered JIT.
Keep verified operand and control inputs needed by the worker under the exact body owner. Reject the change if retaining those inputs
costs more than it saves. Preserve closure-set completeness, original-bank roots, polls and grouped placement. Missing optional code
can stay interpreted before entry. Compare [declined batches](../../crates/kagari-runtime/src/compact/jit/tier/tests.rs#L195-L258) and full coverage.
[OpenJDK 21+35](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/compiler/compileBroker.cpp#L1189-L1203)
queues a method and hotness information. [C2](https://github.com/openjdk/jdk/blob/jdk-21%2B35/src/hotspot/share/opto/c2compiler.cpp#L99-L112)
builds a compilation for that target. Kagari currently releases verifier flow after linking, so queuing only an ID would lose inputs.

## K2 · High · Offline compilation holds two body tables through object generation

[Cranelift preparation](../../crates/kagari/src/program/aot.rs#L75-L114) keeps the projected vector until object emission returns.
[Graph::new](../../crates/kagari-codegen/src/compact/graph.rs#L292-L350) borrows that input and clones each accepted body into working storage.
[Slots, references and blocks](../../crates/kagari-exec/src/jit.rs#L68-L97) and [SSA arrays](../../crates/kagari-exec/src/jit.rs#L176-L195)
are owned, while shared layouts remain shared. [Object generation](../../crates/kagari-codegen-cranelift/src/object.rs#L41-L75)
optimizes with rebindable calls, requires every present candidate, then borrows the entire working table while defining each export.
This overlaps input, transformed bodies, [analysis](../../crates/kagari-codegen/src/compact/graph.rs#L186-L192) and accumulating object data.
It does not establish a twofold process peak.

**05 before 15.** After whole-graph transformations and required coverage checks, let the offline consumer take working bodies,
drop optimizer facts and consume bodies in wire order. Retain a compact presence vector for export comparison.
Releasing the original input earlier also requires changing the borrowed object API. Keep [JIT fallback originals](../../crates/kagari-codegen/src/compact/graph.rs#L382-L401)
for current-only assumptions. Compare bytes at graph completion, midpoint and object serialization. Check
[sparse exports and stack bounds](../../crates/kagari-codegen-cranelift/src/object/tests.rs#L109-L145) and [cancelled publication](../../crates/kagari/src/program/aot/tests.rs#L59-L92).

### Step 15 · Offline handoff

[Graph::object_bodies](../../crates/kagari-codegen/src/compact/graph.rs)
keeps original bodies while inlining and rederiving facts. It transfers
the working vector and one cancellation flag per slot after required
coverage, dropping the projections, analyses and budgets. The [SDK](../../crates/kagari/src/program/aot.rs)
retains presence bits and guarded export indices. It still checks exact
sparse coverage. The CLI releases the checked source session after export.
Current-only JIT proofs retain their original fallback bodies.

[Object emission](../../crates/kagari-codegen-cranelift/src/object.rs)
consumes each slot once. A worker reuses a private module for target
configuration. Every external call uses the invocation context, so no
worker needs another function's symbol. External relocations still fail.
The publisher alone declares exports and resolves local labels with their
final IDs. It follows [cranelift-object 0.137.5](https://docs.rs/cranelift-object/0.137.5/src/cranelift_object/backend.rs.html#442-492)
through `define_function_bytes`, with the compiled alignment and the same
stack evidence. Baseline Win64 needs no optional DWARF emission. The
[ordered queue](e-parallel.md#step-15--ordered-work-after-instance-admission)
bounds pending code by the worker count, excluding accumulated output.

**Quick control.** Same isolated Windows host, build and observation
method as [MIR](e-parallel.md#step-15--ordered-work-after-instance-admission).
Use `kg build --aot <input>.kgr -o <fresh> -j N` with LLD 16.0.4. Generate
512 public functions `stepI(x: i32) -> i32` for I from 0 through 511. Start
`var value = x`, assign `value = (value + K) % 997` for literal K from I+1
through I+16 and return value. The normal entry returns `step1(1) % 91`.
Both job counts optimized 513 MIR functions, verified 1,026 and compiled
513 native bodies. Serial and four-worker KBC, DLL and manifest matched
byte for byte after fixing the linker's wall-clock timestamp. The original
and new DLL sections were identical. `kg run --aot` entered native code and
returned 62. The sparse COFF test independently compares bytes and bounds.

| Jobs | MIR optimization | First through last body compile | Process wall | Peak working set |
| --- | ---: | ---: | ---: | ---: |
| 1 | 39.3 ms | 277.3 ms | 3.49 s | 85.31 MiB |
| 4 | 7.7 ms | 31.7 ms | 7.01 s | 85.46 MiB |

Four workers occupied 117 of 127 worker-ms with body compilation. Process
wall includes startup, linking and shutdown. The observed in-process
`cli.total` intervals were 3.47 and 3.93 s. The host was shared, and neither
the phase timings nor the process comparison establish stable throughput.

**Rust heap lifetime.** Use the [step 05 allocator](d-pipeline.md#step-05--windows-build-only-sample)
in a separate serial run. Read total requested live bytes after
`require_all`, after returning the working vector, after publishing slot
255 and immediately after object serialization. The candidate here
predates releasing temporary Core bindings and folding the presence scan
into specialization.

| Live MiB | Graph complete | Working vector only | Halfway | Serialized | Process allocation peak |
| --- | ---: | ---: | ---: | ---: | ---: |
| Original CLI and borrowed graph | 50.80 | — | 51.25 | 47.95 | 62.30 |
| Early source release and consuming graph | 15.69 | 11.75 | 11.11 | 9.59 | 62.30 |

The graph handoff alone freed 3.94 MiB immediately. The larger difference
already present at graph completion includes the CLI source lifetime.
Earlier preparation still determined the peak. These figures exclude
native allocations outside the Rust allocator and linker processes.
The release CV04 `verify cliff 1 1 13` control passed 54 pairs and 734 JIT
runs including first and warm calls. The JIT shares lowering and stack
bounds. Its dispatch and fallback policies are unchanged.

### Final poll sites

The [batch 5 control](../implementation-roadmap.md#review-follow-up-before-20)
used the sparse COFF fixture with cancellation enabled. Repeat its
call, hole and empty body 256 times. Track requested Rust heap from
immediately before `Graph::object_bodies` through return. Initial live
bytes were 315,547 in each run. Compare the original three-slot object
separately with one and three workers.

| Handoff | Extra live bytes on return | Peak live bytes |
| --- | ---: | ---: |
| Recollect in each worker | 0 | 1,036,955 |
| Move both poll maps through an in-place collection | 243,712 | 1,036,955 |
| Pass the flag and read sites from the body | 768 | 934,555 |

Moving maps kept the original 224-byte analysis slots and the call
tree nodes. The final graph validates each enabled site in its working
frame, retaining only whether the prologue needs a cancellation flag.
The iterator pairs flags with bodies in wire order. Cranelift and LLVM
consume the call PC and the exact taken terminator through the shared
[Poll rules](../../crates/kagari-codegen/src/compact/graph.rs). Root
liveness and edit checks still use structural sites with cancellation
disabled. An unchanged escape candidate borrows the original analysis.
Every committed splice and successful replacement needs fresh analysis.
The three-slot COFF bytes matched across designs and job counts.
These figures exclude worker compilation, linking and native execution.

## K3 · High · Installed AOT still needs shared execution records

[Admission](../../crates/kagari-bytecode/src/native/bundle.rs#L243-L292) independently projects listed bodies one at a time,
retains their roots and checks owner and entry. The [loader](../../crates/kagari/src/aot/compact.rs#L40-L102) requires a trusted DLL.
Keep these checks. Runtime skips a second full JIT projection but [links every body](../../crates/kagari-runtime/src/code/preparation.rs#L78-L137)
and [resolves each decoded instruction](../../crates/kagari-runtime/src/code/control.rs#L274-L310), including never-entered bodies.
Native [returns](../../crates/kagari-runtime/src/vm/jit.rs#L537-L565) and [traps](../../crates/kagari-runtime/src/vm/jit.rs#L597-L641)
read those records. A machine entry alone cannot justify deleting them.

**10 decision.** Identify shared return, trap, call, GC and frame facts before testing deferral of interpreter-only records.
Keep full cold-body verification. [Fresh frames](../../crates/kagari-runtime/src/vm/dispatch.rs#L86-L116) can interpret a missing entry.
[Private stack pressure](../../crates/kagari-runtime/src/vm/jit.rs#L289-L328) can select general native code before effects.
Insufficient general headroom faults. Never restart an entered body. [Required AOT](../../crates/kagari-runtime/src/code/aot.rs#L54-L92)
checks the designated entry and [rejects scheduled entry](../../crates/kagari-runtime/src/vm/driver.rs#L479-L489).
A [shim-based fallback control](../../crates/kagari-runtime/src/vm/tests/jit/aot.rs#L218-L273) returns 37 with one interpreted and one
AOT frame synchronously, then two interpreted frames via the scheduler. Use the [VM root control](../../crates/kagari/src/aot/compact/tests.rs#L242-L260)
and [opt-in Windows LLVM handoff](../../crates/kagari/src/aot/compact/tests.rs#L354-L404) as independent GC checks.
Compare VM, tiered, full eager and reloadable Cranelift AOT on identical KBC at low and high coverage. Record offline peak,
mount time, first-call latency, distinct entered bodies, real backend transfers, GC and suspension separately.

## 10 · Native preparation and fallback

Replay the [06 control](j-residency.md#06--source-free-control), including
the same machine, allocator, release features and shared build load. Use
the 09 tree based on that control before the verifier layout changes in 08.
One separate run of `project_image` on the verified KBC produced 7,431
bodies. Subtracting the live heap after releasing all projections from
the live heap before cloning gave 51.74 MiB. Summing
`(capacity - len) * size_of::<T>()` found 1,702,224 bytes in spare
block slots and 14,395,888 in their instruction vectors. Reserving each
decoded span still left 11,646,752 instruction bytes unused. Staging
moves can disappear and grouped operations can add instructions.

Reserve for the reachable block count and trim instruction vectors once
at the end of each source block. Extra switch blocks can still grow the
vector. [Rust Vec](https://doc.rust-lang.org/1.92.0/std/vec/struct.Vec.html#method.shrink_to_fit)
allows the allocator to retain space. Here both spare counts fell to zero
and total projection heap to 36.38 MiB. The image still owns closure-set
specialization, SSA, grouped placement, cancellation sites and exact roots.

| Single replay, requested heap MiB | Link peak | Installed | Hot worker peak | Link ms | Cold / second µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Tiered 09 | 146.88 | 84.71 | 194.57 | 1,074 | 2,000 / 4,148 |
| Tiered 09 + 10 | 131.59 | 69.48 | 179.34 | 164 | 824 / 492 |
| Eager 06 | 384.15 | 107.65 | — | 34,119 | 527 / 245 |
| Eager 09 + 10 | 361.51 | 85.32 | — | 34,154 | 1,248 / 512 |

The eager comparison combines both steps. Shared machine load and worker
scheduling preclude timing conclusions. In each tiered run the first two
calls each interpreted 2,566 frames. After the 64-call warmup and worker
publication the narrow call took 535 JIT and 1,090 VM entries. The broad
call took 7,197 JIT and 16,303 VM entries. The worker produced 51 entries
and 590,834 code bytes. Eager produced 42,640,812 code bytes in each run,
183 and 157 JIT transfers on the first two calls (1,503 each including
private entries), 595 on the broad call and 697 after publication, with
no interpreted frames. All narrow checksums were 976577927, broad results
59873961903 and patched results 59873961907. CV04 release
`verify cliff 1 1 13` passed 54 pairs, 734 JIT runs, 12 taken checks and
two inline witnesses.

One integrated 08–10 replay of the same input measured VM / tiered link
peaks of 71.13 / 119.96 MiB and installed heap of 29.74 / 69.22 MiB.
This includes the provider baseline difference in [08](i-verifier.md).
The checksums and tiered transfer counts above matched again.

**Deferral decision on this baseline.** Retaining the existing checked inputs for later projection
would pin 48.73 MiB in decoded storage and flow alone. Even removing all
spare decoded slots gives (391,410 × 56 + 16,632,880) bytes, 36.76 MiB,
before the rest of the program and closure facts. Keep the compacted
projection with the exact body lease. This comparison rules out retaining
the old verifier product. It does not price a redesigned product or a
fresh projection from different inputs. The number of projection attempts
is unchanged.

K3 still needs shared records for returns, faults, calls, polls and root
locations. Debug bindings and parked frames can outlive a publication.
The [09 reload control](j-residency.md#09--installed-metadata) needs
interpreted entry even after installing the AOT image. Keep fallback
available before effects and leave execution, suspension, GC and owner
selection unchanged. No new laziness, worker invalidation protocol or
persistent cache was introduced. The remaining costs include all cold
projections and worker copies. Offline working tables belong to K2.
