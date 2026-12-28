# JIT cache, dependencies and recovery

## Status and links

Rust design for [hot reload and JIT ownership](../reload-and-jit.md#3-shared-machine-code-and-actor-adoption).
[Native execution](../../native-execution.md) owns performance acceptance.
[The JIT contract](../../../spec/jit.md#optimization-dependencies-across-patches)
and [the current worker](../../../../crates/kagari-runtime/src/compact/jit/tier.rs)
remain authoritative for shipped behavior. The excerpts show proposed
private fields, omitting imports, visibility, diagnostics and unchanged helpers.

## Goal and non-goals

Use one compilation path for the interpreter's selections. The JIT optimization pipeline owns [hotspot detection and scheduling](../reload-and-jit.md#jit-hotspot-detection).
Keep the existing engine queue, publication cursor, projection checks, required entries, interpreter fallback and AOT boundary.

## Key decisions and invariants

### Identity and lookup

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BodyKey {
    group: u64,
    address: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Access {
    Adopted,
    Exact,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct EntryKey {
    body: BodyKey,
    access: Access,
}
```

Use the existing JIT body's defining image ID and native address at link.
An address can be reused in another group. The pair names one definition
inside the installation, including after it leaves ordinary dispatch.
A group can outlive its original publication. The VM still uses `BodyRef`.
A checked link attaches one JIT body to the prepared definition. Do not
derive its key from the current occupant of a slot, tag or address.

`Access` states which frame operations the caller permits. An adopted
frame may use current-image capacity. An exact frame keeps its own
descriptors and cannot publish a pending adopted frame. A v1 closure and
a fresh v2 call can share a body without sharing those permissions.
Parameterize generation, captures and other dynamic inputs. Only specialize
facts invariant for the key and its checked dependencies. Otherwise keep
the checked operation. Avoid a variant per actor or past revision.

```rust
struct JitCache {
    latest: Mutex<Arc<Snapshot>>,
    text_limit: usize,
    table_limit: usize,
}

#[derive(Clone)]
struct Snapshot {
    cutoff: u64,
    inputs: VectorSync<Option<Arc<Body>>>,
    entries: Entries,
    dependents: DependencyIndex,
    exports: Option<Arc<Exports>>,
}

type Page = [Option<Arc<CompiledEntry>>; 64];

#[derive(Clone)]
struct Entries {
    adopted: HashTrieMapSync<u32, Box<Page>, FxBuildHasher>,
    exact: HashTrieMapSync<BodyKey, Arc<CompiledEntry>>,
}

struct NativeView {
    observed_clock: u64,
    snapshot: Arc<Snapshot>,
}
```

`JitCache` is the proposed name for the worker's existing `State`. The JIT backend of
each revision owns one `Arc<JitCache>`. The installation cursor selects
the current destination. Actors cache the snapshot and clock under their
adopted revision. Keep existing allocation counters and retry hints.
The frozen snapshot already certifies its active dependencies. No per-call
scan of assumptions, writer lock or program-wide copy is needed.

1. Admit the exact VM selection first. For adopted calls use the existing
   [paged directory](../../../../crates/kagari-runtime/src/compact/jit/tier/index.rs)
   by address, qualified by the active input's group. Borrow the row.
2. For exact calls try the same row only if the full key's body matches
   and the checked entry permits retained execution. Otherwise probe
   `exact[body]`. Both stores use the same entry, dependency and worker
   logic. An exact hit grants no current-frame authority. A disallowed or unavailable
   adopted row cannot shadow an eligible exact candidate.
3. On a miss or failed optimized admission, try the definition's general
   entry within the frozen cutoff, then the interpreter where permitted.
   A general hit does not suppress demand for a missing optimization.
   Respect stack limits, cancellation, exclusions, reentry failure,
   transport and observation before effects. Reserve and enter the same
   binding. Never replay an executed prefix.

### Entries and lifetime

```rust
struct CompiledBatch {
    image: JitImage,
    origins: Box<[Option<BodyKey>]>,
    generation: u64,
    live: Option<Arc<Live>>,
    text: usize,
    tables: usize,
}

struct CompiledEntry {
    local: usize,
    code: CodeBinding,
    dependencies: Box<[Dependency]>,
}

enum CodeBinding {
    Resident(Arc<CompiledBatch>),
    Scoped {
        source: Weak<Body>,
        batch: Weak<CompiledBatch>,
        generation: u64,
    },
}

struct Installed {
    batch: Arc<CompiledBatch>,
    local: usize,
}
```

- `CompiledBatch` replaces `Batch`. Its [JitImage](../../../../crates/kagari-exec/src/jit.rs)
  owns executable memory and checked entry metadata. Resolve `local` in
  that image. Preserve original PCs, root maps, lexical owners and
  allocation generations across private and expanded frames. Embed raw direct
  addresses only within a batch. Cross-batch leaf calls use checked exports
  pinned by the frozen snapshot. This avoids chains of owning batch references.
- Active rows own resident code. For an escaped specialization, reuse
  the [two-owner lifetime](../../../../crates/kagari-runtime/src/compact/jit/tier/retained.rs)
  through `Scoped`. The source holds a batch pin keyed by worker generation
  and local entry. Each scoped row has one shared entry. Its last drop
  removes only that pin via the weak source. Scoped entries export no raw addresses.
  Source death drops its pins. Reuse the existing weak expiry queue to
  prune affected rows on the next write without scanning the directory.
  A reader upgrades the weak batch before admission and holds it through
  return. No strong edge leads back from code to its source or snapshot.
- The definition's `OnceLock<Installed>` holds a checked general entry,
  with visibility gated by batch generation. Keep one charge per optional allocation through its last reader, including borrowed exports and general
  entries. Removing a directory row does not refund the allocation. Account
  for index storage separately. Reject over-budget optional installation
  before exposing any row.

### Optimization dependencies

```rust
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Dependency {
    Binding(FunctionRef),
    Active(BodyKey),
    Receivers(ViewId),
    Direct(EntryKey),
}

type DependencyIndex = HashTrieMapSync<Dependency, HashTrieSetSync<EntryKey>>;
```

Use linked slots and stable declaring views within one installation.
Derive `Hash` for the existing `ViewId`. Each dependency is a reverse
lookup key. The sealed compilation input supplies the expected values
until installation. The immutable destination then certifies the result.

| Fact consumed by final code | Record | Seed invalidation when |
| --- | --- | --- |
| Implementation folded, inlined, or used to prove effects, GC safety or transport | `Binding(slot)` for each mutable witness | That slot's implementation or relied-on contract changes |
| Native origin, closure guard or short tag assumes an active definition | `Active(body)` | The definition leaves that address, even before reuse |
| Unguarded unique target | `Receivers(view)` plus the selected binding | A receiver changes the candidate set, including ancestor views |
| Private call embeds a published sibling's address or consumes an entry's specialized proof | `Direct(key)` plus any ordinary selection witness | That exact entry is removed or replaced |

A conservative slot call has no implementation edge. A checked receiver
guard with ordinary fallback can avoid the receiver-set edge. An optimized
entry requiring adopted identity also depends on its own active definition.
An exact root does not rely on remaining the current ordinary implementation.

The optimizer reports final surviving facts. Translate batch-local assumptions
through checked origins. Fold witnesses from private copies without directory
rows into their published consumer. Keep direct edges between published rows.
Do not expand every caller's transitive closure. Recompute derived effects
through recursive groups. Do not infer a binding from a bare address.
When the projection cannot express a fact, keep the original operation,
including roots and safepoints.

**Update algorithm.** Work on a private successor of the latest snapshot.
Preserve structural sharing of untouched pages and maps.

1. Seed a worklist with changed facts and explicitly retired or replaced
   entry keys. For each fact collect its reverse users. Visit each affected
   entry once, enqueueing `Direct(key)` for its users. Capture the affected
   set before unlinking rows so cycles and shared pages work in any order.
2. For each affected row remove its export, entry and membership in every
   reverse set listed in `dependencies`. Remove empty sets. Detach retired
   inputs before reusing addresses. Leave unrelated entries intact.
3. For each validated new row register its deduplicated dependencies,
   install the code binding and publish any eligible export together.
   Replacement runs removal first. Expiry notices must match the installed
   generation and local entry before pruning. A late notice cannot delete
   a newer binding.

**Trace.** B folds C. A embeds B's published entry. D calls C conservatively.

```text
Binding(C) → {B}    Direct(B) → {A}    Binding(B) → {A}
replace C → invalidate B → invalidate A → stop    D stays warm
private B with no row → A records Binding(C) itself
next compilation of A → rebuild against new C, even without standalone B or C code
```

### Compilation requests

```rust
struct Body {
    key: BodyKey,
    input: Mutex<Option<Box<Projection>>>,
    general: OnceLock<Installed>,
    pins: OnceLock<Mutex<HashMap<(u64, usize), Pin>>>,
}

struct Pin {
    batch: Arc<CompiledBatch>,
    expired: Weak<Mutex<HashSet<(BodyKey, u64, usize)>>>,
}

struct CompileRequest {
    root: Weak<Body>,
    target: Weak<Cursor>,
    access: Access,
}

struct CompileInput {
    destination: Weak<JitCache>,
    root: EntryKey,
    bodies: Vec<Option<JitBody>>,
    origins: Box<[Option<BodyKey>]>,
    slots: usize,
    bindings: Box<[(FunctionRef, BodyKey)]>,
    imports: Box<[(EntryKey, Weak<CompiledEntry>)]>,
}
```

On body drop, notify each remaining pin's expiry queue with the body key, generation and local index. Removing a pin on final entry drop needs no notification.
The JIT submits weak requests to the existing bounded queue for the current cursor destination. Fixed and older views retain their own visible entries.
Coalesce concurrent requests for the same destination and entry key. Release the claim on every exit so a failed or stale attempt cannot prevent a later request.
At dequeue recheck the current destination for a suitable hit. Skip redundant work from an older frozen view. No queue scan on reload.

The worker upgrades weak owners and captures the destination. For adopted demand require a matching active definition. Exact demand can name a live definition absent from `inputs`.
Resolve lexical targets from its checked family and ordinary targets from that destination. Preserve minimal verified material for later projection. Release bounded graph scratch after compilation.

Pass `bodies` to the existing backend. Index zero holds the root.
Checked ABI, layout and root facts stay in each `JitBody`. Keep origins
aligned with the projected inputs, including holes. Imported proof witnesses
hold weak entry identities. At installation require the same
live destination, ordinary bindings and imported entry identities. Receiver
sets are immutable within that destination. Reject unsupported assumptions.
Start before transformations that depended on old bindings. If v1 B
preserved x and v2 B writes x and collects, rebuild A's reads, effects
and roots. Merely retargeting a previously optimized graph is unsound.

### Installation order

Compile outside publication locks. Serialize final installation with patch staging at the cursor. Validate selected identities, borrowed entries, assumptions, eligibility and budgets against the latest destination.
If the patch won, discard stale work. If the worker won, stage from its updated directory, retaining unrelated neighbors even on a shared page. A worker advance alone cannot reject a semantic draft.

The sole worker checks the next engine generation for overflow, stages the new cutoff, entries and reverse edges, swaps `JitCache.latest` under its mutex, then publishes the generation with Release.
Actors follow the [shared view protocol](../reload-and-jit.md#3-shared-machine-code-and-actor-adoption). Reject a failed batch before exposure. Shutdown cancellation remains separate.

## Remaining steps and acceptance

Extend the [parent acceptance cases](../reload-and-jit.md#remaining-steps-and-acceptance) with a private B, a recursive cycle, late expiry after replacement, concurrent requests sharing one job and a surviving A rebuilt against the new C when requested.
A general hit must allow exact optimization even when an adopted entry exists. Exercise both owner release orders, address reuse, a full queue and a patch winning during compilation. Verify results, actual native entries and last-owner charges independently.
