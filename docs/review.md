# Repository review

Open questions only. The [roadmap](implementation-roadmap.md) schedules
work; the [subsystem checks](#checks-by-subsystem) show how to
reproduce a finding. IDs identify findings, not new phases. Where a reproducer targets
an older revision, re-establish the failure before changing production code.
A proposed optimization is not a performance result.

## Checks by subsystem

| Reuse question | Counterexample to check |
| --- | --- |
| [HIR and Sema](review/hir.md) → [field layout](review/compiler.md#aggregate-and-closure-staging) | Reversed initializers have the same coverage but different effect order. |
| [MIR liveness](review/compiler.md#mir-analysis-lifetimes) → [GC roots](review/gc.md) | A call-only argument and a Watch-only local need different retention. |
| [Verification scratch](review/compiler.md#verification-work-and-storage) → [retained memory](performance/scale/verification.md) | A bounded work queue can still produce many distinct dense sets. |
| [Body selection](review/runtime.md#synchronous-entry-and-return) → [reload](performance/scale/runtime-memory.md#revision-lifetimes) | An old frame can make a current call. Stack headroom can change even without a reload. |
| [Host reachability](review/runtime.md#suspension) → suspension | Overlapping object graphs can have different active loans. A check in one capture does not cover the next. |
| [Native batch](review/codegen.md#native-preparation-and-publication) → [JIT publication](review/jit.md) | Recycling a slot can invalidate a candidate even when the batch index still fits. |
| [Resource bounds](review/compiler.md#resource-diagnostics-and-boundary-inputs) → [storage](review/runtime.md#indexed-reads-and-writes) | Source width does not bound physical slots. Buffer capacity does not prove occupancy. |

Use the same input before and after a change. Count the work removed and
check the first effect that could change. A new recipient or an independently
decoded product needs its own admission. The [architecture viewer](../tools/architecture-viewer/README.md)
shows a snapshot, not proof of current behavior.

## Architecture findings

- [Frontend and tools](#remaining-frontend-preparation-costs): C15–19,
  C24, source coordinates, admission and package ownership.
- [Compiler and backends](review/codegen.md#checks-across-compiler-and-backend-boundaries):
  C6–14, B1–2, full versus patch verification and machine boundaries.
- [Runtime](#runtime-architecture-review): C1–5, C20–23, B3, R13 and SA21.
  [Tasks and retention](review/runtime.md#tasks-and-retained-owners) own C25;
  [continuous verification](plans/continuous-verification.md) owns C26
  and the build/platform part of C27.
- [Deferred HIR identity](#sa11-hir-declarations-and-adt-members-carry-container-derived-identities),
  [scalar policy](#sa23-builtin-type-specifications-duplicate-scalar-properties),
  [shared bodies](#shared-body-admission-follow-ups) and
  [library experiments](#core-alloc-and-std-library-boundary).

## Remaining frontend preparation costs

| Question and owner | Reproduction and decision |
| --- | --- |
| C15 · [Completion](../crates/kagari-sema/src/typeck/completion.rs) | Count node visits for nested expressions versus independent statements. `expr_can_complete` and a reusable `CompletionCache` coexist. Reuse only while names and type facts are unchanged; test a diverging arm, a continuing guard and recovery. Do not infer quadratic cost for every body. |
| C16 · [Body reuse](../crates/kagari-sema/src/typeck/check/body_memo.rs) | Compare same-session repeat, whitespace shift, changed impl and fresh-process restore. Count prior-body, memo, disk and checked-supplier hits, rejected candidates, environment rebuilds and bytes retained separately. A supplier is not a per-body memo. Compare diagnostics, bindings, call demands and final artifacts with a clean build; corrupt and stale records must fall back. |
| C17 · [Editor projection](../crates/kagari-analyzer/src/main_loop/contexts.rs) | Edit one physical file in two package selections. Count [lexical parses](../crates/kagari-analyzer/src/lexical_index/summary.rs), semantic parses, scope construction and project projection by file and revision. Compare cold open, overlay, close and retained snapshot. A shared spelling does not imply equal provider scopes, byte origins or completion results. No fixed parse multiplier is assumed. |
| C18 · [Inference](../crates/kagari-sema/src/typeck/body/solving.rs) | Pair a direct monomorphic expression with one needing contextual closure inference. Count direct attempts, retries, cloned facts and final checks. A skipped pass must not leak tentative facts or change diagnostics, expected-type propagation or cancellation. |
| C19 · [Depth](../crates/kagari-sema/src/typeck/body.rs) and admission | Vary flat additions, postfix chains and nested branches around inference depth 32; identify parser, HIR and inference failures separately. Count declaration copies, visited IDs and proof budgets on many independent modules versus one expanding obligation. Do not raise recursion limits by analogy to parser depth. Retain independent-input membership checks and bounded search. |

### C24 · Work before an exact build hit

On a complete [project build](../crates/kagari-cli/src/project.rs), `kg build`
creates the source-provider session and binds requested Host contracts
**before** checking for an exact product. Time `project.providers` and its
nested [provider setup](../crates/kagari/src/engine/source_providers/compact.rs)
without double-counting. Separate verified image lookup from projecting
sources, checking shared contracts and preparing catalog evidence. Count
selected groups and actual cold loads, not a fixed image count.

[Toolchain capture](../crates/kagari-cli/src/toolchain.rs) reads and hashes
the running compiler image in 64 KiB chunks once per request, not per root.
Record `input.toolchain` and `input.executable_bytes` even on a warm hit.
Each root combines the [package and provider fingerprint](../crates/kagari/src/engine/source.rs)
with toolchain, output options and source origins before [restore](../crates/kagari-cli/src/project/store.rs).
`cache.exact` avoids compilation, not these reads or product validation.
For [standalone compilation](../crates/kagari-cli/src/standalone.rs), compare
`kg compile --incremental DIR` with caching off. Session setup and input
capture precede lookup, but [compiler hashing](../crates/kagari-cli/src/standalone/cache.rs)
only runs when opening the cache for a cacheable output.

Compare fresh processes with an empty store, an identical repeat and
`--no-incremental`. Then change one input at a time: a supplier body, a
bound provider contract, compiler bytes at unchanged version, overflow
policy or only the module-to-origin mapping. Check exact misses against
clean outputs and diagnostics. Track incremental supplier reuse separately:
an origin-only change can miss the product without changing the semantic
fingerprint. Reject damaged cached output. Keep capture cancellation and
image-change detection. Compare a resident SDK update and a fresh stripped
load separately; [decoding](review/compiler.md#archive-inspection-and-relocation), verification, link
and first call are not measures of CLI cache lookup.

### Peak attribution at 10M lines

Treat 10M as a workload, not a measured capacity or a simultaneous six-copy
peak. Reuse the [build-only protocol](performance/scale/build-memory.md#peak-attribution) and
[scale inputs](performance/scale/method.md#independent-source-and-library-inputs). Stop one fresh process at published
output; launch a separate source-free consumer of the same bytes. Compare
one-shot and resident builds, single and split suppliers, fixed worker counts
and cache states. Report the first blocker on every incomplete route.

Sample process peak and live/retained bytes **at the same checkpoints** for
source text and line indexes, parse/HIR, checked declarations and bodies,
MIR and point facts, Compact records, and verification/serialization scratch.
Record shared backing once, last use, destruction, concurrent worker peaks
and generated code separately. Compare the actual one-shot handoff before
extending lifetimes or introducing streaming. Adding phase maxima, counting
handles or charging first-call JIT to compilation cannot establish overlap.

## HIR architecture and module organization

**P3.** Catalog consumers still reach into [type tables](../crates/kagari-sema/src/typeck/table.rs)
for `match_implementation`, [checking](../crates/kagari-sema/src/typeck/check.rs)
for `possibly_overlapping_impls` and [associated types](../crates/kagari-sema/src/typeck/associated.rs)
for normalization. If relocating these operations, compare exact matches,
possible overlap, partial inference and failed projections independently.
Preserve recovery and resource errors. This is an ownership question, not
evidence of wrong answers. Separate language completion tests from tests
that actually depend on revision or query identity.

### SA11 HIR declarations and ADT members carry container-derived identities

**Deferred by the user.** Compare stored IDs in [ADT records](../crates/kagari-hir/src/hir/item/adt.rs)
and [functions](../crates/kagari-hir/src/hir/item/function.rs) with yielding
`(ID, &record)` at the container. Native types, structs, enums and functions
have declaration positions; fields and variants need arena, owner and slot.
A member slot alone collides across owners. A local function can finish
before its parent despite the parent's earlier reservation. Preserve method
links, item order, body owners, origin lookup and snapshot remapping. No
field removal or speedup follows from redundant representation alone.

### SA23 Builtin type specifications duplicate scalar properties

Compare [the fixed table](../crates/kagari-types/src/surface.rs) with
[scalar queries](../crates/kagari-types/src/scalar.rs). Migrate numeric and
negation consumers only with equivalent type checks. Make constant policy
explicit: `Never` is neither heap-backed nor const-safe; `String` is
heap-backed and not const-safe. Preserve display and lookup, HIR constant
errors and generic trait obligations. Do not infer memory savings without
measuring layout and padding.

## Syntax and HIR follow-ups

### Ambiguous comma-separated comparison lookahead

`(x < y, x < y, ...)` can keep generic-argument lookahead viable up to the
closing delimiter. Count revisited tokens and compare parse trees with
qualified constructors and independent `val z = x < y;` statements. The
latter no longer measure this ambiguity. Require a meaningful editor cost
before adding parse-local state.

### Source line-index costs

Measure [source storage](../crates/kagari-source/src/source.rs) construction
separately from repeated byte/UTF-16 conversion. Vary short ASCII lines,
a long mixed non-BMP line, LF/CRLF and edits at boundaries. Compare retained
index bytes and round trips including invalid offsets, final empty lines,
inline origins and old revisions. A faster newline scan need not improve
column queries. Do not change synchronization policy on this evidence.

### Copied-source mapping cleanup

`SourceFile::add_copy` accepts exact disjoint fragments; tests populate
mappings, which is not proof of a production producer. Check generated
source, documentation and compiler provenance before removal. If no
supported producer remains, remove the mapping and copy-only consumers
together. Keep `span` and `local_range` file/revision checks, inline views,
shared indexes and authored navigation. Compare retained source excerpts
and UTF-8 positions through an SDK registration and an editor query.

### Admission questions from FA01

These are targeted checks, not claims that the old implementation still
exists. Require a present producer and consumer before changing ownership.

- Decode many children using one long symbol. Measure retained text/hash
  expansion separately from wire bytes, with valid and invalid dictionary
  references and 64/65 path depth. Preserve value equality and wire checks.
- Cancel first resolution of a type parameter and retry on the same linked
  signature. A reusable success may survive; an invocation's cancellation
  must not poison later calls. Do not resurrect an obsolete cache to test it.
- Place a shared call where only a sibling supplies a bound. Compare a
  lexical recipe, the materialized body's allowed providers and a deliberately
  wrong direct type-argument count. Checking named IDs alone does not prove
  a bound. Include an undeclared callable bound in checked input and an
  optimized-away call with no materialized target. Keep MIR, exported
  contracts and independent bytecode rejection distinct.
- Count repeated declaration inventories during provider insertion, sealing,
  adoption and interface lookup. Compare local and imported static slots;
  an imported record must match its supplier. Only the exact unchanged
  product may donate membership facts. Link one declaration into two actors:
  shared `Player` metadata must not authorize a foreign object or provider.
  Compare independent products with equal slot numbers and a compatible
  replacement. Cross-version correspondence is not instance authority.

## Shared-body admission follow-ups

The two small witnesses below describe failures at `71e72b02` and
`8244d7f7`, not verified failures of today's compiler. Rebind them to the
current standard catalog before drawing conclusions. Check source success
first, then MIR, Compact, export and independent load; a renamed trait or
syntax error does not reproduce an admission failure. Preserve negative
proof, access and ABI checks. The scheduler is not the suspected owner.

### Foreign shared helper returning an aggregate

Bind these modules as `pkg::provider` and `pkg::root` with the normal stdlib catalog.

```text
// provider
pub struct Box<T> { pub val value: T }
pub fn wrap<T>(value: T) -> Box<T> { Box { value: value } }
pub fn late<T>(value: T) -> Box<T> { Box { value: value } }

// root
use pkg::provider;
trait Wrap {
    fn wrap<T>(self, value: T) -> provider::Box<T> {
        provider::wrap(value)
    }
}
struct Source {}
impl Wrap for Source {}
fn main() -> i32 {
    val source: Wrap = Source {};
    source.wrap(true);
    0
}
```

MIR lowering succeeded but bytecode admission rejected the operation with
`invalid collection access flow`. The same failure occurred when the original
main ended with `provider::late(7).value` and the replacement ending in `0`
retained the original publication demands. Use [the update-demand test](../crates/kagari-compiler/src/tests/source_programs/update_demands.rs)
for that setup. Constructing `Box<T>` directly in the provider's shared
default does not exercise a foreign helper.

### Direct symbolic tuple interface coercion

```text
// provider
use std::hash::Hash;
pub trait Wrap {
    fn bridge<T: Hash>(self, value: T) -> Hash { (value, true) }
}
struct Source {}
impl Wrap for Source {}
pub fn source() -> Wrap { Source {} }

// root
use pkg::provider;
fn main() {
    val view = provider::source().bridge(7);
}
```

Source checking succeeded, then provider MIR lowering rejected the coercion
with `MirVerificationErrorKind::InvalidPublicAbi`. A caller-private `Key<i32>`
implementing Hash failed identically. The [concrete bridge test](../crates/kagari-compiler/src/source/program/scheduler/tests.rs)
`concrete_tuple_bridges_deduplicate_by_receiver_and_keep_the_provider`
does not establish symbolic coercion.

For each pair, bind the two modules in one standard source snapshot and
check `pkg::root`. Compare clean and retained-demand builds for the aggregate
edit. Record the exact error stage and owner. The inputs discard their
results: add a separate observation of the boxed `true` or dispatch through
the intended tuple implementation on both original and decoded products.

## Package ownership and documentation consistency

- Acquire a Host dependency whose catalog key differs from its canonical
  package ID, then analyze the same exported declaration tree in the editor.
  Compare the selected package and provider aliases with strict capture.
  Determine which side supplies `[declaration_imports]` before moving it.
- Relocate an unchanged local checkout. Compare portable lock contents,
  canonical manifest identity, source/artifact agreement and update eligibility
  independently. A portable lock does not promise an interchangeable live
  installation. See [packages](spec/packages.md).
- Compare an unused conflicting sibling module inside a participating package
  with an unreferenced dependency package. Tie coherence diagnostics to
  participation, not the number of files acquired.

## Runtime architecture review

### Interpreter instruction and operand model follow-up

**C1** covers [entry and return](review/runtime.md#synchronous-entry-and-return). For **C2**,
[the `SetStructFieldScalar` fast path](../crates/kagari-runtime/src/vm/aggregate.rs)
opens fields before calling the setter. Count header reads in optimized
code; compare fallback, wrong variant and alias mutation. For **C3**
[literal loads](../crates/kagari-runtime/src/code/constants.rs),
compare short immediates and table-backed strings, first attachment and warm
lookup, allocation failure and escape after reload. Do not move a fallible
lease ahead of an untaken instruction. Keep checked numerics, live bounds,
PC recovery, polling and storage barriers on both interpreter paths.

**C4.** Compare identical verified programs with portable Rust and the
[macOS ARM64 segment](performance/interpreter.md#arm64-control) on the same machine. Measure entry,
exit, staging moves, conversions, calls, dependent loads and actual allocation
separately. Test an unsupported shape before its first write, cancellation at
a backedge and a fault after a completed update. A bank pointer cannot survive
growth, GC, reentry or parking. A new platform needs its own Rust baseline.

- Towers stresses wrapper construction and outgoing moves; List stresses
  dependent payload and next-node reads even with few collections. Immediate
  Option is not a vacant Buffer slot. DeltaBlue's SOM vector is not Std Vec;
  an aliased callback can change both length and backing. Compare an independent
  collection and a numeric Mandelbrot loop before adopting a new representation.
- Compare verified direct production into a typed outgoing window with merely
  packing existing sources. Require no other use, trap, call or observer of the
  old location. Check mixed-width conversion chains: faster individual keys
  can lose on repeated Rust handoffs. Compare [IE23 and OC10](performance/applications.md#paired-interpreter-effect)
  on their own revisions.
- A shared expression needs both a proof for the admitted body and a legal
  activation now. A known closure origin is not its captured value. Keep
  escaping cells shared, retain writes when forwarding reads and compare old
  arithmetic with new inner calls. Measure preparation and retained generations
  as well as steady execution. Physical heap accounting can change allocation
  thresholds; do not change depth, access, fault order or root visibility.

**C5 / N6.** Separate layout selection, page lookup, root high-water marks,
mark work and sweep backlog. Hold live roots fixed after a burst; compare
sparse and dense pages. **N2:** repeat a large temporary allocation with
no new persistent garbage. Count collections, reclaimed bytes, peak charge
and refunds, including nested calls and quota pressure. Track Rust scratch,
code and retained capacities outside managed accounting separately.

**C23.** Relocation needs an inventory of address keys, literal and Native edges,
parked copies, barriers, pinned payloads and finalization. The existing
collector is not evidence of a moving-GC defect.

### R13 — Type and layout provenance retains retired code

**Open lifetime question, not a confirmed current leak.** The [historical
probe](https://github.com/kagari-lang/kagari/blob/96980a7f8155ecc81cbbeeb06e3ba9658a01376b/crates/kagari-runtime/src/native/tests/native_execution/lifecycle/probes.rs)
replaced a fixed `Record` and two-instruction Unit function with
independently prepared versions. Keep the current version alive, drop all
but one chosen holder per old generation, collect, test readability and
admission, release holders and collect again. At 1, 16 and 128 replacements
the first collection left no retired registry entries for type-only holders
but 1, 16 and 128 retired payloads alive under layout or nominal-type
holders, none without holders, and release after the last holder. This was
an earlier ownership model: `StructLayoutRef` and nominal `TypeArgument`
differed from `InstalledNativeFunction`, which kept N registry entries
and N payloads and still returned Unit. Repeated names were flat after
release; new names and retained snapshots are different costs. Requested bytes included
required metadata, not just code. Do not infer RSS or a global identity leak.

Rebuild the matrix with the [current ownership model](architecture/runtime.md):
retain only a descriptor or associated binding, versus no holder, an idle
actor and a real callable/native product. Track weak expiry of exact units,
metadata readability, registry admission and executable bytes independently.
If the original type-only handle has no equivalent, record that boundary;
do not substitute an executable lease and call it a reproduction. Keep old
object compatibility, exact supplier/installation identity, live dependency
leases and current ordinary calls. Type readability cannot reopen admission.
See [the separate actor controls](review/runtime.md#tasks-and-retained-owners).

### Call-boundary cost follow-up

**SA21 / C20 / B3.** [Typed registration](spec/host-interop.md) is in place.
Do not extrapolate [warm call results](performance/runtime.md#earlier-lifecycle-controls)
to all Host entries. Compare a warm scalar call, borrowed array, owned
String, DTO snapshot with an inline child and reentrant callback. Count
signature rendering and parsing during registration separately from carrier
conversions, boxing, root insertion, release locks and lookup at execution.
A short-lived loan differs from an owned root dropped on another thread.
**C21:** measure the [root slab](../crates/kagari-runtime/src/heap/roots.rs) with and
without pending drops. Preserve exact provider authority, converter effects,
borrow conflicts, rooted result transfer and cleanup on panic or cancellation.
**C22:** compare Program and SharedProgram only at the same publication; common names
do not justify merging error categories or duplicating a driver facade.

Keep interior mutability where it expresses scoped access. No repository-wide
`RefCell` removal: demonstrate a real overlapping borrow, reentry hazard or
measured cost before changing ownership. Never hold a payload or frame loan
across a callback. Where a callback returns a graph, compare repeated
aliases with distinct nodes under an installed Host. Count retention
walks at return and capture, and peak pending edges. Share a result only
across an unchanged handoff, never across user code or a borrow change.

### Artifact reachability follow-up

**N4.** Hold the entry fixed and add 32 then 256 unused private functions.
Separately instantiate one large generic body at increasing distinct types.
Count seeds, signature lookups, elaborations, emitted bodies and actual
instance-dependent layout work. Share only within a matching environment.
Measure artifact size, preparation and live memory with unused declarations
versus reachable indirect calls, public exports, retained generic demands,
statics and reflection. Prune only after proving the required closure for
independent loading, Native bindings and future compatible updates. Preserve
malformed-input rejection and compare full and split packages.

### Native expansion gates

Use the [backend controls](review/codegen.md#checks-across-compiler-and-backend-boundaries)
and [ordinary calls in AOT](review/codegen.md#ni09--ordinary-calls-in-aot). Reject a fast path before entry
when proof is missing. After entry never replay a completed write or callback.
Check overflow, division traps, mixed shift widths, NaNs, signed zero, bounds,
GC visibility, cancellation, exact PCs and post-trap reuse. Count target-body
execution, not only a successful build, emitted symbol or wrapper invocation.

## Temporary scripts referencing existing installations

**Design deferred.** Compile against versioned public requirements, then
bind an ordinary Program to a Host-selected installation on the same actor.
Reject an identical-looking foreign installation, foreign root, incompatible
update or unavailable `find<Monster>` when only `find<Player>` exists. No
heap discovery, duplicate statics, private specialization or privileged REPL.

Pass a rooted Player, mutate through a public method and observe the change
and original static through the game. Trap or cancel after the write; it
must survive. Keep an escaped callback, cold Future and parked task across
publication. The game checks its own history, not the temporary script's
private declarations. On adoption the script resumes selected code and
bindings but ordinary calls reach the new game body. Release the Host handle
before the last reachable computation; check reclamation after final release.

## Core, alloc and std library boundary

[Built-in derive](spec/traits.md#derived-implementations) and `IndexSet` are
not missing features. Compare a derived conditional bound with a rejected
payload and exercise array, Vec, VecDeque and HashMap writes with an effectful
RHS. Check target evaluation once, whether the setter ran and the retained
key/value, not just the expression result. See [collection inventory](standard-library-inventory.md).

### Hash lookup equality receiver clarification

Use [key semantics](spec/value-semantics.md#hash-containers-and-user-obligations)
when comparing implementations. Vary hit, miss, collision, equal-but-distinct
key and failing callback. Retain the original key and latest value on update.
Allow nested reads; reject same-table mutation during a probe. No pending
edit on failure, no rollback of earlier effects. Do not require a particular
receiver, callback count, probe order or rehash on publication.

### Map callback representation

Hold [the cursor](../library/core/core/iter.kgr) fixed; compare `fn(T) -> U`
with `F: Fn(T) -> U` using a named function, capturing closure and callable
object. Measure construction, repeated `next` and whole folds separately
for concrete and interface inputs. Check shared progress, no callback on
None, equal results and effects, actual execution mode, specialization size
and compilation time. A concrete cursor does not prove direct callback calls.

### Collection cost attribution

Use the [paired study](performance/collections.md#script-collections) and
[collection controls](plans/stdlib.md#collection-execution-work)
for frame, storage and collision costs. Test incremental reserve separately:
[Vec](../library/std/std/collections/sequence/vec.kgr) requests exactly the
checked `length + additional` on growth, while push grows geometrically.
From empty `Vec<i32>` call `reserve(0)` versus `reserve(1)` before every
push of successive integers. Check length and endpoints, capacity changes
and prefix copies. Exact growth can copy N(N−1)/2 elements: about 2.048 GB
of four-byte payload for 128 KB at N = 32,000.

The older Native implementation at `0ec9a0e3d` took 1.2114× at that size
(7/7 slower). Windows 11 build 26300, i9-12900K, Rust 1.100.0 MSVC, cached
default dev build, default parallelism, one warmup then seven alternating
pairs of fresh `kg run --no-jit case.kbc` processes. This includes startup
and loading, not compilation; it is not current Script timing. Any shared
Std growth policy must preserve atomic failure, cursor revision and success
when only an exact replacement fits the quota.

### JSON attribution controls

SC06 stringify at 73.5 → 1,189.7 µs (16.146× paired) measured the whole
operation, **not** a builder regression. Use the [JSON attribution protocol](plans/stdlib.md#json-attribution-protocol)
to isolate the identical append stream, DOM traversal, tape construction
and codec before assigning work. The writer already consumes key/value pairs.

**N7.** On successful [`String::from_utf8`](../library/core/alloc/string.kgr),
[`Validate` and `CopyUtf8`](../crates/kagari-runtime/src/native/bundled/string/stateless/utf8.rs)
both call `str::from_utf8`. Count bytes validated and copied separately
from `repeat` and builder snapshots. Compare ASCII, `aé🙂` (seven bytes),
a late invalid byte and an incomplete suffix. A proof for one validated
view cannot authorize arbitrary prefixes or a later mutable alias. Reborrow
after allocation, preserve error offsets and verify every byte after source
mutation, failed growth and retry.

## Embedding and tooling gaps

- Compare a failed SDK compile and reload with identical source coordinates.
  [SDK errors](../crates/kagari/src/error.rs) can say only `source diagnostics
  emitted`; check readable rendering against the detached report including
  missing source, Unicode, omitted diagnostics and rejected candidate revision.
  For a frame-paced Host compare holding the tick mutex throughout compilation
  with preparing off that lock. Measure stalls and stale publication; background
  compilation does not imply lock-free adoption.
- **C27.** Return a `char`: [Web result](../crates/kagari-web/src/session/result.rs)
  emits an opaque kind absent from the [Worker allowlist](../site/src/playground/protocol.js).
  Compare direct WASM, actual Worker and UI. Compare `print` and `println`
  bytes with [display](../site/src/playground/ui.js), which adds a newline per
  message. Verify exact output, truncation, Stop/Reset and the next run.
  [Session load](../crates/kagari-web/src/session.rs) uses default limits;
  distinguish managed pressure from linear memory and transport limits.
  Rebuilding a session bounds history; prove isolation before reusing it.
- Compare one non-default formatting/lint setting in `kg` and an open editor
  including an overlay and project change. Before extending interactive
  debugging, verify running and parked Watch, exact versioned PCs, unavailable
  values, cancellation and native coverage against [debugger semantics](spec/debugger.md).
  A debugger proposal or a worker mock is not a shipped interactive session.
