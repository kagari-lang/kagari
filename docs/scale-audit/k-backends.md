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
