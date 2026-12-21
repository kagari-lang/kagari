# G · What a library unit lets the next compiler skip

[Audit index](README.md)

Static review at `896408c6d`. [Library contract](../spec/artifacts.md#compiler-inputs) and
[roadmap 16–19](../implementation-roadmap.md#library-units-and-reuse). A pair removes the need for the original source tree.
Its implementation supplies reproducible syntax. Concrete code still belongs to the consuming build.
The [diamond experiment](evidence.md) covers stale selection. The costs below are static deductions, with no timing claims.

## 12 · Physical ownership and exact replay

For the standalone CLI all member reads, pair checks, closure validation,
provider and alias checks still precede the exact product lookup. Each
direct key binds its complete transitive selection. An exact hit restores
only validated products and rebuilds current dep-info. A miss reconstructs
the virtual files. [Sema's physical parse key](../../crates/kagari-sema/src/db/source_cache.rs)
uses allocation identity and parse limits. The canonical grammar comparison
and normal preparation share that parse while resident. Eviction or changed
limits can still require parsing again. Production reads the retained
physical parse of the checked input, with a fresh canonical parse for
nondefault limits. No new cache or wire fields were added.

The [reader](../../crates/kagari/src/engine/source/units/wire.rs)
already provides ordered, disjoint, nonempty owner groups with the root
first. Retain those handles through admission and share the consumer's
source index when checking a different root. Previously each supplier
copied the index and searched the entire snapshot. The [package hub](../../crates/kagari-hir/src/imports/builder.rs)
connects even an undeclared extra physical member. A resealed input first
reached the later declaration mismatch, proving the old reachability
test ineffective. Walk the checked `mod` declarations once per owner,
including inline parents, then check physical coverage in order. That
input now fails specifically at the orphan. Repaired metadata alone
still fails independently. Cancellation and supplier order are preserved.

**One diagnostic per route.** Windows x64 i9-12900K, Rust 1.100.1 MSVC,
release CLI, default jobs, features, providers and dev script policy.
Compare `58013acc6` and the 11 + 12 reader with fresh standalone stores
and one immediate replay. OS cache uncontrolled. Use four single-file
`kgc --kind lib` suppliers and a fifth `--kind app` root. Each function
returns 3 or sums direct calls. Pass other reachable pairs by
`--dep-unit`. Count the app process with `KAGARI_OBSERVE`. In the star
the app calls all four. In the diamond two middle suppliers use one leaf,
the fourth calls both, and the app calls the fourth.

| Shape | Supplier metadata bytes including headers | Reached modules across five checks | Ownership probes before → after |
| --- | ---: | ---: | ---: |
| Star | 3,756 | 264 | 224 → 4 |
| Diamond | 5,918 | 269 | 224 → 4 |
| Chain | 5,032 | 270 | 224 → 4 |

Each cold build checked 473 bodies including providers and projected four
supplier interfaces. Four canonical parses plus 56 preparation parses
became 56 total with four exact parse hits. Each replay previously
reconstructed four trees and now reconstructs none. All KAPP bytes
matched. Counts exclude the new declaration walk and illustrate why
closure work remains distinct from body checking. The [source removal
test](../../crates/kagari-cli/tests/libraries.rs) also checks missing
transitive members, alias selection and private generic calls.

## Original control flow

```mermaid
flowchart TD
    pairs["Read both members of every explicit unit"] --> check["Check framing, pair, closure, policy and providers"]
    check --> docs["Reconstruct virtual documents and compare canonical syntax"]
    docs --> hit{"Exact standalone product hit?"}
    hit -->|yes| replay["Replay selected products and rebuild current dep-info"]
    hit -->|no| view["Prepare the semantic project view"]
    view --> suppliers["For each supplier check its root, physical coverage and projected records"]
    suppliers --> root["Check consumer root"]
    root -->|library| unit["Project declarations and encode authored syntax as a new pair"]
    root -->|executable| plan["Close concrete demands, lower MIR and emit delivery"]
```

[CLI control](../../crates/kagari-cli/src/standalone.rs#L235-L285) and [SDK compile paths](../../crates/kagari/src/engine/source/standalone.rs#L228-L303)
place assembly before the cache lookup. [Capture](../../crates/kagari-cli/src/standalone/libraries.rs#L45-L78)
opens two fixed members per directory. Only a direct alias introduces a root binding. A supplied transitive owner must be reachable.

## Data ownership and invalidation

```mermaid
flowchart TD
    inventory["LibraryInputs"] -->|owns once per package| unit["LibraryUnit"]
    inventory -->|direct aliases| dep["Dependency with owner, name, exact key and interface"]
    unit --> meta["Owned kmeta bytes"]
    unit --> body["Owned kimpl bytes"]
    meta --> header["Serialized header with direct dependency records"]
    meta --> projection["Declarations, templates and ordinary reference records"]
    meta --> digest["Digest of implementation payload"]
    body --> key["Exact metadata key in prefix"]
    body --> syntax["Ordered owner and grammar frames"]
    syntax -->|decode| files["SourceSnapshot owns shared virtual files"]
    files -->|prepare| view["ProjectView shared by root checks"]
```

[Encoding](../../crates/kagari/src/engine/source/units/wire.rs#L22-L93) computes two distinct answers.
The exact key covers all metadata, including the implementation payload digest and exact direct dependency keys.
The selected interface combines environment, owner, policy, provider contract and dependency interfaces with
[checked declaration and template bytes](../../crates/kagari-compiler/src/source/unit.rs#L83-L135).
[Template classification](../../crates/kagari-compiler/src/source/provenance/update/library.rs#L16-L49) follows local functions
to their lexical owner. A private generic or default method edit can change the interface. An ordinary helper edit
can leave it unchanged while changing the pair, as [tested](../../crates/kagari-compiler/src/source/unit.rs#L422-L456).
[Exact input fingerprints](../../crates/kagari/src/engine/source/units.rs#L192-L207) follow the direct keys transitively.
An old intermediate unit therefore still requires its original supplier pair, even if the supplier interface matches.

## G1 · High · Every supplier repeats inventory and dependency walks

**Confirmed.** [LibraryInputs::verify](../../crates/kagari/src/engine/source/units.rs#L318-L362) locates each root with
[a linear search](../../crates/kagari-source/src/source_database.rs#L383-L390), checks it, then scans every physical document
to reject unreachable implementation files. For U suppliers and F physical documents the second loop alone makes U × F
owner tests on success. Even 1,000 independent one-file suppliers imply at least one million such tests.
[Root checking](../../crates/kagari-sema/src/program.rs#L276-L308) also builds reachable order and visits each member.
A chain where every module actually imports its predecessor entails U(U+1)/2 supplier module visits before checking the consumer.
[Projection](../../crates/kagari-compiler/src/source/unit.rs#L95-L112) filters the admitted closure again.
Shared semantic facts can survive these traversals. This count does not imply quadratic body type checking.

**12.** Group physical files by owner once per immutable snapshot, retaining the root file and the original file order.
Use the group for the orphan check. This reduces physical visits to one indexing pass and one pass over grouped files.
Preserve supplier order, cancellation and the first error. Keep dependency and export
validation until equivalent coverage exists for each root. Compare a star and a chain with equal file counts.
Count document visits, closure visits, actual body checks and projected bytes separately. Include an unreferenced physical
module inside a valid owner and a missing transitive unit. Both must still fail.

## G2 · High · An exact hit still pays for every supplier tree

[Dependency closure](../../crates/kagari/src/engine/source/units.rs#L232-L258) compares every incoming selection and expands
each owner once. [Assembly](../../crates/kagari/src/engine/source/units.rs#L269-L315) then decodes every supplied tree.
[Decode](../../crates/kagari/src/engine/source/units/syntax.rs#L151-L228) renders source and calls
[emit](../../crates/kagari/src/engine/source/units/syntax.rs#L59-L78) to parse and compare structure. It returns only the file.
An exact hit skips supplier semantic projection, but still reads, hashes and reconstructs the inputs.
A cold [Sema document miss](../../crates/kagari-sema/src/db/source_cache.rs#L76-L104) parses that virtual file again.
The acquired pair buffers coexist with the reconstructed text. Neither the peak nor the dominant cost is established here.

**04, 12 and 17.** First separate pair reads, canonical parsing, semantic preparation and [product replay](../../crates/kagari-cli/src/standalone/cache.rs#L106-L157).
On a miss, hand off the admitted parse only for the same immutable document and parse limits. Avoid keeping all trees alive on hits.
A later trusted store can reuse admitted answers under exact compiler, options, inputs and provider identities.
Keep independent [structural](../../crates/kagari/src/engine/source/units/syntax/tests.rs#L31-L55) and
[semantic rejection](../../crates/kagari/src/engine/source/units/wire.rs#L287-L320) for external pairs even with matching digests.

Use [calculate and private adjust](../../crates/kagari-compiler/tests/fixtures/library-unit.kgr#L7-L18) as the demand control.
[Combat](../../crates/kagari-cli/tests/fixtures/units/combat.kgr#L1-L3) calls it with 35. A [second root](../../crates/kagari-cli/tests/libraries.rs#L178-L217)
can demand f64 without exposing adjust. Index private bodies by owner, retain [per-instance request identity](../../crates/kagari-compiler/src/source/program/update_requests.rs#L115-L135),
and invalidate code on actual helper, template or inline reads. Reuse a checked ordinary call only with its complete observed interface.
[Rust 1.92](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_metadata/src/rmeta/mod.rs#L391-L405)
indexes signatures, optimized MIR and constant-evaluation MIR separately by definition. Kagari must additionally admit external pairs
against current Host contracts and rebind origins. An interface digest alone cannot authorize substituting a different dependency.

## G3 · High · Package projection imposes a whole-graph ceiling after decoding

The [input contract](../spec/artifacts.md#L55-L66) permits independently representable pairs. The combined
[scope validator](../../crates/kagari-source/src/package.rs#L114-L136) enforces [4,096 packages and 16,384 aliases](../../crates/kagari-source/src/package.rs#L13-L14).
[Assembly](../../crates/kagari/src/engine/source/units.rs#L294-L315) copies defaults, foundation and Host aliases into supplier scopes
before that check. The totals include the caller and existing providers. A count of supplied directories cannot predict acceptance.

**11–12 and 19.** Preserve explicit acquisition policy, unique owners, alias conflicts and closed targets. Share common defaults with
per-owner additions only where lookup and collision rules agree. Bound actual construction and check aggregate arithmetic before
retiring the cutoffs in both projection and [incremental defaults](../../crates/kagari-source/src/package.rs#L205-L272).
Extend the [boundary cases](../../crates/kagari-source/src/package.rs#L571-L620) to compare repeated defaults with distinct aliases,
including crossing each old threshold separately. Retain [per-frame length checks](../../crates/kagari/src/engine/source/units/syntax.rs#L41-L56).
