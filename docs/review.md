# Repository review

Open findings and counterexamples only. The [roadmap](implementation-roadmap.md)
schedules work; the [subsystem checks](#checks-by-subsystem) own detailed
reproducers. IDs name findings, not phases. Re-establish older-revision
witnesses before changing code; an unmeasured proposal is not a speedup.

## Checks by subsystem

| Reuse question | Counterexample to check |
| --- | --- |
| [HIR and Sema](review/hir.md) → [field layout](review/compiler.md#aggregate-and-closure-staging) | Reversed initializers have the same coverage but different effect order. |
| [MIR liveness](review/compiler.md#mir-analysis-lifetimes) → [GC roots](review/gc.md) | A call-only argument and a Watch-only local need different retention. |
| [Verification scratch](review/compiler.md#verification-work-and-storage) → [retained memory](performance/scale/verification.md) | A bounded work queue can still produce many distinct dense sets. |
| [Body selection](review/runtime.md#synchronous-entry-and-return) → [reload](performance/scale/runtime-memory.md#revision-lifetimes) | An old frame can make a current call; stack headroom can change without reload. |
| [Host reachability](review/runtime.md#suspension) → suspension | Overlapping graphs can hold different loans; one capture check does not cover the next. |
| [Native batch](review/codegen.md#native-preparation-and-publication) → [JIT publication](review/jit.md) | Recycling a slot can invalidate a candidate even when the batch index fits. |
| [Resource bounds](review/compiler.md#resource-diagnostics-and-boundary-inputs) → [storage](review/runtime.md#indexed-reads-and-writes) | Source width does not bound physical slots; capacity does not prove occupancy. |

Compare the same input before and after a change, counting removed work and
first observable effects. Independent decoded products need their own admission.
The [architecture viewer](../tools/architecture-viewer/README.md) is a snapshot,
not current proof.

## Architecture findings

- **Frontend and tools:** C15–19, C24, source coordinates, admission and package
  ownership (below).
- **Compiler and backends:** C6–14, B1–2, verification and machine boundaries
  ([codegen review](review/codegen.md#checks-across-compiler-and-backend-boundaries)).
- **Runtime:** C1–5, C20–23, B3, R13 and SA21 (below); C25 in
  [runtime review](review/runtime.md#tasks-and-retained-owners); C26 and
  build/platform C27 in [continuous verification](plans/continuous-verification.md).
- **Deferred / follow-ups:** SA11, SA23, [shared bodies](#shared-body-admission-follow-ups)
  and [library boundary](#core-alloc-and-std-library-boundary).

## Remaining frontend preparation costs

| Finding & owner | Reproduction and decision boundary |
| --- | --- |
| C15 · [Completion](../crates/kagari-sema/src/typeck/completion.rs) | Count visits on nested expressions vs flat statements (`expr_can_complete` vs `CompletionCache`); reuse only while names/types hold across diverging arms, guards and recovery. |
| C16 · [Body reuse](../crates/kagari-sema/src/typeck/check/body_memo.rs) | Compare same-session repeat, whitespace shift, impl edit and fresh-process restore; count prior-body, memo, disk and supplier hits separately; corrupt/stale records must fall back. |
| C17 · [Editor projection](../crates/kagari-analyzer/src/main_loop/contexts.rs) | Edit one physical file in two package selections; count lexical/semantic parses, scope builds and projections across open/overlay/close. |
| C18 · [Inference](../crates/kagari-sema/src/typeck/body/solving.rs) | Pair monomorphic expressions with contextual closure inference; count attempts, retries and cloned facts without leaking tentative state. |
| C19 · [Depth](../crates/kagari-sema/src/typeck/body.rs) & admission | Vary flat chains, postfix chains and nested branches around depth 32; keep parser, HIR and inference limits distinct and preserve independent membership checks. |
| C24 · [Exact hit setup](../crates/kagari-cli/src/project.rs) | `kg build` sets up providers and hashes the compiler binary ([toolchain.rs](../crates/kagari-cli/src/toolchain.rs)) before checking `cache.exact`. Time provider setup, hashing and restore separately on empty store, warm repeat, `--no-incremental` and single-input misses; reject damaged cached output. |

### Peak attribution at 10M lines

Use the [build-only protocol](performance/scale/build-memory.md#peak-attribution)
and [scale inputs](performance/scale/method.md#independent-source-and-library-inputs)
to sample simultaneous live/retained bytes at the same checkpoints (source/line
indexes, parse/HIR, checked bodies, MIR, Compact and verification/encode
scratch). Never sum phase maxima or charge first-call JIT to compilation.

## HIR, syntax and package follow-ups

- **P3 (Catalog organization):** [type tables](../crates/kagari-sema/src/typeck/table.rs),
  [checking](../crates/kagari-sema/src/typeck/check.rs) and
  [associated types](../crates/kagari-sema/src/typeck/associated.rs) still
  supply `match_implementation`, `possibly_overlapping_impls` and normalization;
  relocate only while preserving overlap, partial inference and recovery.
- **SA11 (deferred by user):** compare stored IDs in
  [ADTs](../crates/kagari-hir/src/hir/item/adt.rs) and
  [functions](../crates/kagari-hir/src/hir/item/function.rs) with container-yielded
  `(ID, &record)` while preserving local-function ordering, method links and
  snapshot remapping.
- **SA23 (deferred):** consolidate [builtin table](../crates/kagari-types/src/surface.rs)
  and [scalar queries](../crates/kagari-types/src/scalar.rs) while keeping
  `Never` neither heap-backed nor const-safe and `String` heap-backed only.
- **Syntax / source micro-checks:** `(x < y, ...)` comma-comparison generic
  lookahead (require real editor cost before adding state);
  [source line-index](../crates/kagari-source/src/source.rs) construction vs
  UTF-16 column queries; `SourceFile::add_copy` (remove if no production
  producer remains while keeping `span`/`local_range` checks).
- **Admission checks (from FA01):** long-symbol dictionary expansion at 64/65
  depth; cancelling first type-parameter resolution without poisoning retry;
  sibling-only shared call bounds vs undeclared/optimized-away calls; repeated
  declaration inventories and cross-actor `Player` isolation.
- **Package & doc consistency:** Host dependency where catalog key differs from
  canonical package ID in editor exports (`[declaration_imports]` ownership);
  relocated checkout lock portability vs live update eligibility; coherence
  diagnostics tied to participating packages only.

## Shared-body admission follow-ups

Two historical witnesses (`71e72b02` / `8244d7f7`); rebind against the current
stdlib catalog and verify source → MIR → Compact → independent load (plus actual
value observation, not discarded results):

1. **Foreign shared helper returning an aggregate:** `pkg::provider` defines
   `Box<T>` + `wrap<T>`/`late<T>`; `pkg::root` trait default calls
   `provider::wrap(value)` through interface `Wrap`. Previously passed MIR
   and failed bytecode admission with `invalid collection access flow` (also
   under retained update demands; see [update_demands.rs](../crates/kagari-compiler/src/tests/source_programs/update_demands.rs)).
2. **Direct symbolic tuple interface coercion:** `pkg::provider` trait method
   `fn bridge<T: Hash>(self, value: T) -> Hash { (value, true) }` called from
   `pkg::root` with `7` (or private `Key<i32>: Hash`). Previously failed
   provider MIR lowering with `MirVerificationErrorKind::InvalidPublicAbi`
   (not covered by [concrete tuple bridge tests](../crates/kagari-compiler/src/source/program/scheduler/tests.rs)).

## Runtime architecture review

- **Interpreter & operand model (C1–C5, C23, N2, N6):**
  - **C1:** [synchronous entry/return](review/runtime.md#synchronous-entry-and-return).
  - **C2:** [`SetStructFieldScalar`](../crates/kagari-runtime/src/vm/aggregate.rs)
    header-read counts vs fallback, wrong variant and alias mutation.
  - **C3:** [literal loads](../crates/kagari-runtime/src/code/constants.rs)
    immediates vs table strings, warm lookup and reload escape (no fallible
    lease hoisted ahead of untaken instructions).
  - **C4:** portable Rust vs [macOS ARM64 segment](performance/interpreter.md#arm64-control)
    on identical verified programs (Towers, List, DeltaBlue, Mandelbrot); no
    bank pointer across growth, GC, reentry or parking.
  - **C5 / N6 / N2:** page lookup, root high-water marks, sparse vs dense pages
    and repeated large temporary allocations under quota; track Rust scratch
    outside managed accounting.
  - **C23:** moving GC requires a full inventory of address keys, barriers,
    pinned payloads and finalization; current nonmoving collector is not a bug.
- **Call-boundary costs (SA21 / C20–C22 / B3):** compare warm scalar, borrowed
  array, owned String, nested DTO and reentrant callback separately from
  registration parsing; measure [root slab](../crates/kagari-runtime/src/heap/roots.rs)
  pending drops (C21). For C22, compare [fixed and live actor entry](performance/runtime.md#fixed-and-live-actor-entry-on-windows)
  at the same revision and separate scratch ownership from adoption. Keep
  interior mutability where it models scoped access; never hold payload/frame
  loans across callbacks.
- **Artifact reachability (N4):** add 32/256 unused private functions and
  growing generic instantiations; prune only after proving closure for
  independent loading, Native bindings, statics, reflection and compatible
  updates.
- **Native expansion gates:** see [codegen review](review/codegen.md#checks-across-compiler-and-backend-boundaries)
  and [NI09 AOT calls](review/codegen.md#ni09--ordinary-calls-in-aot); reject
  unproven fast paths before entry and count target-body execution.

### R13 — Type and layout provenance retains retired code

**Open lifetime question, not a confirmed current leak.** Historical probes on
an older ownership model (see Git history) showed retired payloads staying alive
under layout/nominal-type holders until the last holder dropped. Rebuild the
matrix on the [current ownership model](architecture/runtime.md) across 1, 16
and 128 replacements: compare descriptor/binding-only holders against no holder,
idle actors and real callable/native products. Track weak unit expiry, metadata
readability, registry admission and executable bytes independently—type
readability must never reopen admission. See [task/actor retention](review/runtime.md#tasks-and-retained-owners).

## Core, alloc and std library boundary

Derived bounds and `IndexSet` are shipped contracts; verify derived conditional
bounds and once-only RHS/setter behavior on arrays, `Vec`, `VecDeque` and
`HashMap` ([inventory](standard-library-inventory.md)).

- **Hash lookup equality:** follow [key semantics](spec/value-semantics.md#hash-containers-and-user-obligations)
  across hit, miss, collision, equal-but-distinct key and failing callback
  (allow nested reads, reject same-table mutation during probe, retain original
  key on update).
- **Map callback representation:** on fixed [iter cursor](../library/core/core/iter.kgr),
  compare `fn(T) -> U` vs `F: Fn(T) -> U` across named functions, capturing
  closures and callable objects (construction, `next`, folds, code size and
  compile time).
- **Collection reserve cost:** [`Vec::reserve`](../library/std/std/collections/sequence/vec.kgr)
  grows to exact `length + additional` (whereas `push` grows geometrically);
  looping `reserve(1)` before every push can trigger quadratic prefix copies
  (~2 GB copied for 32k `i32`s). Any shared growth policy must preserve atomic
  failure, cursor revisions and exact-fit quota success.

### JSON attribution controls

SC06 stringify (73.5 → 1,189.7 µs) measured the whole pipeline, not just builder
cost; use the [JSON attribution protocol](plans/stdlib.md#json-attribution-protocol)
to isolate DOM walk, tape construction and codec separately.

- **N7 (`String::from_utf8`):** [`Validate` and `CopyUtf8`](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs)
  both call `str::from_utf8`; count validated vs copied bytes on ASCII,
  multibyte (`aé🙂`), late invalid bytes and truncated suffixes while preserving
  reborrows across allocation and mutable aliases.

## Embedding and tooling gaps

- **Host method arity (reproduced):** [generated adapters](../crates/kagari-runtime/src/native/binding/callback.rs)
  and the [SDK](spec/embedding-api.md#synchronous-callbacks-and-typed-calls) allow 16 user arguments.
  `&Report` plus seven `i32`s gives eight parameters, but [host_value_method](../crates/kagari-exec/src/declarations/host.rs)
  permits seven including the receiver when [binding](../crates/kagari-runtime/src/api/engine/registration.rs).
  [Both real receiver forms](performance/architecture/lifecycle.md#4-external-host-methods-reject-supported-arities)
  failed installation at 7–16. Require stripped execution across 0–16 while retaining
  receiver, policy and payload checks and Rust rejection at 17.
- **SDK diagnostics & frame-paced compilation:** verify readable rendering of
  `source diagnostics emitted` ([error.rs](../crates/kagari/src/error.rs)) with
  detached reports, missing source, Unicode and rejected revisions; compare
  preparing edits off the tick mutex vs holding it.
- **C27 (Web Playground):** returning `char` emits an opaque kind missing from
  the [Worker allowlist](../site/src/playground/protocol.js); compare `print`
  vs `println` newline handling in [ui.js](../site/src/playground/ui.js), and
  separate managed pressure from WASM linear memory limits in
  [session.rs](../crates/kagari-web/src/session.rs).
- **Tooling parity:** test non-default fmt/lint config across `kg` and open
  editor overlays; verify Watch/parked inspection against
  [debugger semantics](spec/debugger.md) before any interactive debugger work.
