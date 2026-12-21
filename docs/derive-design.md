# Built-in derive for Script types

**Implementation plan · DR00–DR09.** DR00 through DR09 have local evidence.
Valid lists now install ordinary methods and markers. Invalid requests
report `E0063`. Final review precedes retirement. The
[roadmap](implementation-roadmap.md#implementation-order) owns scheduling.

| Work | Starting point | Required result |
| --- | --- | --- |
| DR00 | [Contract and controls](#dr00--freeze-the-contract-and-establish-controls) | Handwritten witnesses pass, including nested Hash-only calls. |
| DR01–DR03 | [Requests and declarations](#dr01--capture-requests-and-diagnostic-sites) | One checked set of implementations with stable identities and sufficient predicates. |
| DR04–DR06 | [Method lowering](#dr04--lower-partialeq-and-admit-eq) | Three executable methods and one marker obey ordinary call and effect rules. |
| DR07 | [Products and activation](#dr07--integrate-products-invalidation-and-publication) | Source, imported templates and live updates agree before public activation. |
| DR08–DR09 | [Tools and acceptance](#dr08--integrate-tools-and-the-mixed-implementation-lint) | Diagnostics, navigation, execution and measured costs are verified. |

## One example from declaration to lookup

A game identifies a player by the pair of server and local IDs. The proposed
declaration supplies four implementations, including diagnostic text.

```kagari
#[derive(Debug, PartialEq, Eq, Hash)]
struct PlayerKey {
    val server: i32,
    val id: i64,
}
```

1. The compiler registers four ordinary implementations for `PlayerKey`.
   Only three have methods. `Eq` promises an equivalence relation.
2. Inserting `PlayerKey { server: 2, id: 7 }` into a map computes a hash from
   both fields in that order. The map uses the hash to narrow the search.
3. A fresh object with the same values finds the entry. The selected `eq`
   compares `server` and then `id`. A different server stops comparison
   before reading either `id`, even if the hashes collide. Object identity
   (`===`) is unchanged.
4. Calling `debug()` on the key produces `PlayerKey { server: 2, id: 7 }`.
   The map never formats a key merely to look it up.

Use `#[derive(Hash)]` alone when only a hash code is needed. It grants neither
`==` nor key eligibility. A function accepting `T: Hash` can call `value.hash()`.
The [map](../library/std/std/collections/hash/map.kgr) and
[set](../library/std/std/collections/hash/set.kgr) independently require
`Eq + Hash`. A hash code can collide and has no persistence guarantee.

## Surface and policy

Accept one nonempty outer `#[derive(...)]` list on a Script struct or enum,
including generic declarations, empty structs and unit, positional or named
variants. Allow a trailing comma. Each argument is one unqualified name from
the table below. List order has no effect. Resolve those names directly to
canonical Core [protocol identities](../crates/kagari-types/src/language.rs).
Import aliases and locally declared traits named `Hash` cannot redirect a
request. Ordinary method calls still follow normal scope and resolution rules.

| Request | Required of each field or payload | Supplied member |
| --- | --- | --- |
| `Debug` | `Debug` | `fn debug(self) -> String` |
| `PartialEq` | `PartialEq` | `fn eq(self, other: Self) -> bool` |
| `Eq` | `Eq` plus the usual `Self: PartialEq` parent proof on the enclosing type | No method |
| `Hash` | `Hash` | `fn hash(self) -> i64` |

Each request is explicit. In particular, `#[derive(Eq)]` works with an
applicable handwritten `PartialEq`. Without one, suggest adding `PartialEq`
to the list. Never add it silently. Floats admit `PartialEq` but lack `Eq`
and `Hash`. All fields participate, including private and mutable fields.
Deriving `Debug` can expose private contents. Use a manual implementation
when any field needs redaction.

Reject duplicate lists or names, empty lists, literals, paths with qualifiers,
named arguments, nested lists and unsupported names at their own spans.
Reject attributes on fields, variants, aliases, traits, impls, functions,
Host and opaque Native types. No field options, custom derives, user code
execution during compilation or changes to the Rust host binding macros.
Keep `Display`, ordering, copying, defaults and serialization outside this
first list. They require separate choices about public representation,
ordering, ownership or construction.

### Mixing handwritten and generated methods

The same protocol cannot have overlapping implementations. Use the existing
package-wide coherence check, including across sibling modules. Show both sites.
Different protocols may have different bounds.

The compiler cannot prove that arbitrary code obeys the
[equal-hash law](spec/value-semantics.md#hash-containers-and-user-obligations).
For example, comparison by `id` alone treats two labels for one player as equal.
A generated hash that also uses `label` can put the two keys in different buckets.
**Policy.** Warn through the linter when generated `Hash`
overlaps handwritten `PartialEq` on the same receiver. Recommend implementing
both manually or deriving both. Keep standalone `Hash` legal and warning-free.
Handwritten hashes still carry the same law. A hash may ignore a field that
comparison uses, at the cost of more collisions.

## Conditional and recursive implementations

```kagari
#[derive(PartialEq, Eq, Hash)]
struct Key<T> {
    val value: T,
}
```

The three headers are equivalent to the following, with ordinary method
bodies omitted here.

```text
impl<T: PartialEq> PartialEq for Key<T>
impl<T: Eq>        Eq        for Key<T>
impl<T: Hash>      Hash      for Key<T>
```

* Keep the type's original constraints. Derive additional predicates per
  implementation from the actual declared member types. A field of type
  `Wrapper<T>` requires `Wrapper<T>: Hash`. An unused parameter needs no
  bound. Preserve projections and [composite predicates](spec/traits.md).
  Never strengthen the type definition or unrelated implementations.
* Check every variant even if unused. Discharge closed obligations while
  checking the declaration, after resolving recursive groups. Point an
  unsupported concrete field such as `score: f64` at its type and relate
  it to the requested `Hash`. Check open
  predicates on application and report the unsatisfied member at the use.
* Register candidate headers before checking bodies. For
  `enum Chain<T> { End, Next(T, Chain<T>) }`, the next link calls the
  same implementation. Only `T` adds a member requirement. Do not put
  `Chain<T>: Hash` on its own header or recursively expand its fields.
  For mutual recursion, propagate external requirements over the participating
  declarations until unchanged. Reuse ordinary candidate selection and
  recursion diagnostics. A cyclic proof by itself cannot discharge a missing
  external requirement. Detect growing substitutions during header inference
  before they can exhaust the solver. Preserve later specialization checks.
* Recursive values follow ordinary call depth, traps and cancellation.
  No implicit cycle detection, identity shortcut or new recursion quota.
  Users needing graph equality or cycle-aware output must define it.

## Ownership and data flow

```text
authored attribute and member sites
  -> HIR attribute facts
  -> Sema registers impl headers and checks member obligations
  -> ordinary method selection and reachable instances
  -> compiler emits a body from the checked member order
  -> MIR -> Compact -> existing VM / JIT / AOT paths
```

| Owner | Responsibility | What crosses the boundary |
| --- | --- | --- |
| Syntax and HIR | Reuse the [outer attribute grammar](spec/syntax.md#module-structure) and [attribute facts](../crates/kagari-hir/src/hir/attribute.rs). Recognize the supported form at attribute validation. Preserve the request and member spans. | Type owner, requested protocol and source sites. No generated source file or reparse. |
| Sema | Create implementation and method declarations beside authored headers, before coherence, [parent checks](../crates/kagari-sema/src/typeck/supertraits.rs) and body checking. Reuse the existing catalog, member types, visibility and trait solver. | Ordinary checked signatures and constraints. A generated body origin refers to the owning declaration and protocol. Keep one authoritative member list. |
| Compiler | Honor ordinary entry and interface roots. Specialize generics on demand. Apply the checked member requirements through existing concrete selection and instance planning. | Normal MIR calls, tests, branches, joins and returns. No `Eq` body. |
| Execution | Verify, link and execute those operations as usual. | No derive opcode, runtime attribute lookup, field reflection, backend allowlist or change to key storage. |

Do not synthesize source strings or clone the whole type into each method.
Match each request by its declaring type and canonical trait, then use
the trait member to identify its method. DR02 maps those logical keys to
ordinary anonymous impl occurrences. A list reorder preserves call targets.
A changed field list may change both the body and its predicates.

### Observable method behavior

**PartialEq.** For structs, emit the equivalent of the following body.

```kagari
fn eq(self, other: Self) -> bool {
    self.server == other.server && self.id == other.id
}
```

Read each pair left to right immediately before its comparison. An earlier
callback can mutate a later field through an alias or trap. Loading every
field before invoking the first callback would change the result. Empty
structs compare equal. For enums, test the tags first and dispatch once on the
shared variant. Compare only its payload, in declaration order. Two occurrences
of the same unit variant compare equal. Avoid a cross-product of variant pairs.

**Hash.** Read and hash each member once in declaration order, including only
the active payload. Include symbolic enum and variant identity as in existing
[member composition](spec/value-semantics.md#member-composition). Use the
empty sequence for an empty struct. Never mix in object addresses or runtime
slots. Reuse the [compiler's composition logic](../crates/kagari-compiler/src/source/lower/expr/equality.rs)
for combining results. A surviving `MakeTuple` reaches the
[VM heap](../crates/kagari-runtime/src/vm/aggregate.rs). Measure how often
it survives lowering and executes. Keep any change to the mixer common
to composite hashing and verify the existing outcomes.

**Debug.** Emit the type name, field labels and member text in declaration
order. Use `Empty {}`, `Event::Idle`, `Event::Move(2, 7)` and
`Event::Hit { id: 7 }` as formatting witnesses. Select each direct member's
`Debug` once, left to right, and assemble the result through the existing
string-parts join. Avoid repeated concatenation of growing prefixes.
The explicit generated method takes ordinary precedence when applicable.
Preserve [automatic Debug](spec/builtins.md) where no explicit method applies.
Automatic formatting of a nested tuple or enum continues to inspect data
without invoking custom methods inside it. No interpolation grammar changes.

## Separate compilation, reload and tools

* Follow [checked library admission](spec/artifacts.md#checked-library-admission).
  Project declarations and generic templates through `.kmeta`. Keep ordinary
  dependencies and physical grammar in `.kimpl`. Reconstruct derived origins
  from the checked declaration when importing the pair. Downstream
  specialization must work without upstream source, including private
  fields. Keep their visibility unchanged. Final KBC needs only normal code
  and references. Specify any necessary product changes before implementation.
* Track dependencies on the owner shape, ordered members, selected protocols
  and generated bodies. Adding a request changes candidate availability.
  A body change with unchanged signatures invalidates body consumers, including
  inlined copies. A whitespace edit moves spans without changing semantic
  identities. Reuse ordinary invalidation and publication checks.
* Preserve [live call selection](spec/module-activation.md#live-installations-and-call-selection).
  Ordinary inner calls select current methods. Admitted frames and created
  closures retain their selected bodies. Reject incompatible edits before
  publication. A compatible reload can still change behavior. Changing
  equality or hashes for resident keys violates the key
  contract. There is no automatic reindexing.
* Show conditional impls and inferred bounds in hover and generated API docs.
  Navigate from method uses to the requested name on the type. Attribute
  errors belong to that request, and member failures also show the field.
  Preserve list order and comments through formatting. Lints should not
  treat generated bodies as editable source.

## Architecture review

The useful boundary is the checked implementation. A caller of `Key<T>.hash`
needs the same candidate, bounds, member identity and code whether a person
wrote the method or requested it. Only the source of the body differs.
A second resolver, generated source file or tool-specific list of impls
would give those callers different answers after edits.

| Finding in the current tree | Decision and owner |
| --- | --- |
| [HIR lowering](../crates/kagari-hir/src/lower/attribute.rs) stores the full attribute span. The [argument](../crates/kagari-hir/src/hir/attribute.rs) has no individual site. [Sema](../crates/kagari-sema/src/language.rs) recognizes `meta` and `lang`. | Keep parsing and recovery. Retain argument locations through lowering and give Sema ownership of the allowlist. |
| [Registration](../crates/kagari-sema/src/aggregates/implementations.rs) maps authored function IDs to definitions. [Cross-module overlap](../crates/kagari-sema/src/aggregates/implementations/overlap.rs) walks HIR impls directly. | Adding a catalog row alone would bypass conflict detection. Keep authored HIR intact. Extend the declaration inventory and expose both origins to semantic consumers. |
| [Impl identity](../crates/kagari-hir/src/imports/declared.rs) uses unnamed occurrences. [Executable validation](../crates/kagari-exec/src/exec_types/verify.rs) constrains their shape. [Reload](../crates/kagari-sema/src/program/update/implementations.rs) aligns written headers. | Reserve ordinary occurrences for generated impls in the same module. Keep request matching separate from physical numbering. No named synthetic wire IDs. |
| [The planner](../crates/kagari-compiler/src/source/lower/instances.rs) routes missing authored functions to defaults. `InstanceBody::Protocol` identifies an intrinsic adapter. [Seeding](../crates/kagari-compiler/src/source/lower/lifecycle.rs) includes non-generic methods and interface tables. | A derived method is a named Script target. Add the checked origin to named dispatch before the default fallback. Reuse planning and emission helpers. Preserve existing roots. |
| [Protocol selection](../crates/kagari-compiler/src/source/lower/instances/selection.rs) probes `PartialEq` in `has_custom_protocol` even for `Hash`. [Composition](../crates/kagari-compiler/src/source/lower/expr/equality.rs) stages tuple and enum operands before callbacks. | Repair shared selection before deriving Hash. For mutable structs, load each member at its actual use. Preserve existing tuple and enum semantics. |
| [Library projection](../crates/kagari-compiler/src/source/unit.rs) uses [authored body evidence](../crates/kagari-compiler/src/source/provenance/update/library.rs). Export, update and [ABI lowering](../crates/kagari-compiler/src/source/lower/abi.rs) enumerate authored items. | Project the checked declaration and dependencies once. Reuse grammar admission and compare regenerated records. Keep generated operations out of authored token inventories. |

**Removal and migration.** Replace authored-only iteration where it claims
to enumerate all implementations. Keep authored iteration for editing and
source tokens. Replace the equality-only probe in shared selection.
Preserve coherence, independent product admission, current provider
selection, GC roots, cancellation and checked resource limits. This change
needs no new cache or runtime switch.

## Implementation and acceptance

**Prerequisite for DR00.** The review used local changes that let Sema
rely on the declared `Eq: PartialEq` parent and accept independent `Hash`
implementations. Verify that those changes are present before running
the controls on a fresh checkout. The
[parent check](../crates/kagari-sema/src/typeck/supertraits.rs) owns the proof.
Existing local controls covered a missing parent, standalone hashing,
`E0225` for either container without `Eq`, and stripped VM standard-trait
execution. Reuse those results for unchanged paths.

**Review control for DR00.** The existing Windows debug `kg` binary,
running `kg run main.kgr` with the default VM, exposed a prerequisite
failure. Give `Leaf` a mutable `calls: i32` initialized to zero. Its only
impl is `Hash`. Increment `calls` and return `7i64` in `hash`. Let
`through<T: Hash>(x: T)` return `x.hash()`. Evaluate each expression in a
fresh program and return `40 + x.calls`. The second run adds only a
handwritten `PartialEq` comparing the counters. Neither run uses derive.

| Expression | Hash alone | With PartialEq |
| --- | --- | --- |
| `x.hash()`, `through(x)` | 41 | 41 |
| `(x, 1).hash()`, `through((x, 1))` | BytecodeLowering, `compact hash operand or result` | 41 |
| `Some(x).hash()` | MirLowering, `InvalidGraph` | 41 |

The [Compact operand contract](../crates/kagari-bytecode/src/word/hashing.rs)
excludes object leaves from primitive tuple hashing. The equality probe
can misclassify that tuple. The enum failure needs its own MIR trace.
Recheck both on a fresh build in DR00. This probe used a prebuilt binary
and establishes neither a single cause nor a passing current build.

**Sequence.** DR01–DR03
supply one checked input to DR04–DR06. DR07 integrates those methods with
independent consumers. DR08 completes tools. DR09 closes acceptance.
Keep DR01–DR06 internal to the implementation branch. Exercise pending
requests at their owners with test inputs. Keep normal public compilation
rejecting the attribute until bodies and products are ready. Switch the
ordinary entry points together in DR07 and remove temporary test entry
paths. If a slice cannot build separately, land it with its direct
consumer. No public feature flag, placeholder body or unchecked stub.

### DR00 · Freeze the contract and establish controls

**Implementation.** Adopt the four names and the mixed implementation warning
in the [target spec](spec/syntax.md#built-in-derive). The starting worktree
already removed the second parent proof and changed Core's Hash docs and
images. Keep the ordinary supertrait check and independent key constraints.

Fresh Windows dev `kg run` reproduced the table above and the same failure
for `through(Some(x))`. The old PartialEq probe selected primitive hashing
for the whole tuple. MIR admits a concrete tuple but Compact rejects its
object leaf. Option already selected enum composition. Its Some arm instead
emitted ValueHash **on Leaf**, rejected by [MIR native validation](../crates/kagari-mir/src/program/native.rs).
Use the existing Compact tuple operand shape for the primitive shortcut.
Dispatch other leaves through the requested method and expand only tuples
and intrinsic Core enums. This deletes both payload prewalks, their visited
set and its node count. The bounded tuple scan, checked instance type limits,
composition depth, cancellation and both independent validators remain.
All six Hash-only runs now return 41. The stripped fixture also compares
an explicit generic enum ignoring a float with an application having PartialEq.

For the handwritten controls, `implementation_method` selects the named
definition. Lifecycle seeding includes PlayerKey's non-generic methods,
while Tagged applications enter through demand. Interface tables reference
ordinary targets. Library projection retains generic template facts and
separates ordinary body references. Update alignment matches written headers
and `changes::retain` reuses installed applications. This is a code trace.
Source deletion and live edits of generated methods are tested in DR07.

**Local acceptance passed.** The standard_traits command below ran the
19 executable fixtures, including PlayerKey's exact text, replacement
and lookup. The same compact_composition binary passed
`formatter_fault_precedes_later_operands` and
`callbacks_preserve_effects_and_leave_the_actor_reusable` for trap sites,
effects and recovery. `cargo test -p kagari-compiler --lib hash_interface`
passed both boxed tuple controls. Three kagari-sema library tests covered
container annotations, explicit trait names and impl header evidence.
`kg check` reported E0225 for missing Eq on each container under T: Hash.
The standard image generator with stdlib,std-log and `--check`, fixture
format and language coverage checks, structure, workspace format, workspace
Clippy and diff checks passed. Exhaustive matrices stay with CI.

**Review of ae470e36b.** Independent architecture/cost and correctness
reviews found no blocking behavior. Confirmed and removed two repeated
searches. A selected intrinsic Option call now uses its selection directly,
while independently requested helpers still select at body entry. A failed
nominal Eq or Hash lookup no longer proves PartialEq just to return false
on a struct. Only a Core enum can lose a nominal default to an explicit
comparison. The standard_traits fixture family, structure, format, workspace
Clippy and diff checks passed again. DR05 must exercise the wire type-node
bound before relying on the larger Compact tuple atom bound.
Independent follow-up review of 7add6352b confirmed both repairs. Keep the
separate helper-body selection because adapter admission has its own search
budget and can fail independently of an ordinary source call.

* Settle the four-name list, single-list syntax, exact target kinds, private
  fields, manual mixing warning and automatic Debug precedence described
  above. Update [syntax](spec/syntax.md#module-structure),
  [traits](spec/traits.md#coherence-guidance), [value semantics](spec/value-semantics.md#member-composition)
  and [formatting](spec/builtins.md#primitive-operations-and-formatting)
  with proposed examples distinguished from currently accepted input.
* Trace a handwritten `PlayerKey` and a generic enum through checking,
  direct and bounded calls, interface construction, library export and
  reload. Keep their observable behavior as the independent oracle.
  Reuse the [recursive fixture](../crates/kagari/tests/fixtures/language/standard_traits/explicit_recursive_enum_protocols_compose_with_member_operations.kgr).
* Reproduce the review control above in the standard trait fixtures.
  Inspect the selected plan and first invalid operation separately for
  tuple and Option. Repair shared dispatch as a prerequisite within
  DR00. Check the requested protocol, stop at an applicable explicit
  method, and descend only through intrinsic composition. Include a user
  enum whose manual hash ignores an `f64` payload. Keep Compact checks,
  equality selection and container eligibility intact. Require exactly
  one callback on each path, regardless of the presence of PartialEq.

**Exit.** Record decisions and discrepancies here. Match each observed
failure to its repair step. Require a baseline with the expected method
calls, exact text, trap location and key lookup results before comparison.

### DR01 · Capture requests and diagnostic sites

**Local acceptance passed.** The HIR source map holds the outer argument
ranges alongside the attribute, including zero-width holes. Sema classifies
attributes once with each new lowering before graph construction. It shares
the result with retained lowerings, without a second cache. Only valid lists
produce requests, sorted by owner and fixed protocol order. The DR07 gate
is in `language/attributes.rs`. No name is resolved against local imports.

The kagari-hir library tests for structured attribute targets and header
fingerprints passed. The two `db::declarations::tests::derive_` cases and
shared header diagnostics passed in kagari-sema. They check exact sites
before and after a comment edit, recovery, shadowing and atomic list
rejection. Structure, workspace format, workspace Clippy and diff checks
passed. Broader tooling and CI suites remain for DR08 and CI.

**Review of f2b18251b.** Reproduced E0002 on a bracketed assigned list
followed by a second attribute. Lookahead consumed only the inner close,
dropping the first attribute. It now pairs brackets using the cancellable
token cursor. The temporary E0059 covers each complete valid list before
sorting and is withdrawn on duplication. Stop at the first invalid argument
of each atomic request to avoid copying one diagnostic per repeated name
through every query. HIR fingerprint timing excludes classification.
Alias preparation uses sorted attribute sites instead of rescanning every
derive list for every alias. An invalid derive target has its own E0063 and
cannot invalidate an otherwise usable alias expansion. Both syntax attribute
tests and four Sema declaration and alias controls passed, along with all
four local checkpoint checks. Remove the E0063 help transition note in DR07.

Follow-up review of a81914771 exposed a missing outer bracket before the
next attribute. Stop assigned-value lookahead at that next `#` and let
the existing parser retain both attributes. The declaration recovery
control and both syntax attribute tests passed. Structure, format and
diff checks passed. Workspace Clippy initially caught a pending DR02
overlap call passing a closure instead of the defining SourceFile. Updating
that call restored a clean Clippy run. The DR02 integration remains separate.

Review of 0c46763f5 reproduced a recovery regression when a function
between the missing close and a later attributed Native struct disappeared.
Lookahead now stops outside the attribute value grammar. The strengthened
recovery test failed on the intervening function before this change and
now retains both declarations. Both syntax attribute tests, structure,
format, workspace Clippy and diff checks passed.

The d538f51d6 review reproduced loss of a following Host modifier if
lookahead guessed a declaration start after an unclosed assignment. On
an uncertain boundary, give control back to normal item recovery. Inside
a list, keep consuming unknown separator tokens as the list parser does.
The focused Host/Native cases and a long valid prefix before a damaged
list now retain their declarations. Four syntax recovery and dispatch
tests and the four local checks passed.

Review of d21f1aa08 caught the opposite hazard of retrying from each
token. In `#[derive = [host]` followed by a function, the list element
became a declaration prefix and consumed the function. The test reproduced
that loss. Lookahead now consumes one assigned path, literal or balanced
list, leaving the next token to dispatch if only the outer close is
missing. A long valid prefix reports one syntax error and retains the
following function. The same four syntax tests and checkpoint checks
passed after correcting an overlapping DR02 signature borrow and import.
Review of 4b4c35505 confirmed those cases. If both list brackets are
missing, `host` is still a legal path element under missing-comma
recovery. Do not reinterpret that token as a modifier only in lookahead.
This is ambiguous malformed input outside the complete-value recovery rule.

* Reuse the outer-attribute grammar and [name validation](../crates/kagari-sema/src/db/declarations.rs).
  Carry argument sites in the matching lowering's source map, including
  missing positions. Reuse parsed tokens for qualified names and recovery.
  Keep offsets out of [semantic fingerprints](../crates/kagari-hir/src/hir/item/fingerprint/attribute.rs).
* Split request recognition from binding. The module graph currently
  precedes name validation and language item collection. Have Sema
  classify the target and spelling once from lowered attributes before
  allocating impl occurrences. Pass the valid request slots to the
  declaration builder without requiring HIR to resolve Core. Retain
  authored order for tools and canonical order for registration.
  Bind to the checked Core role and method only when available in DR02.
  Leave `lang`, `meta` and `tool::` handling intact.

**Exit.** Extend [lowering](../crates/kagari-hir/src/tests/lower.rs) and
[declaration tests](../crates/kagari-sema/src/db/declarations/tests.rs).
Check exact request and related spans after a comment edit, duplicates,
a malformed argument followed by a valid item, a wrong target and a
shadowing local trait. Recovery must preserve the following declaration.
An invalid list must publish no partial candidates.

### DR02 · Register implementations and named methods

**Local acceptance passed.** The import inventory assigns checked dense
slots to authored headers then canonical requests. An installed permutation
alone needs an inverse. Reordering a list and inserting authored and derived
headers before an installed generic type retained both its occurrences
and their binder identities. The old authored-only ID map is gone.

An initial no-import test failed because supplying Core does not by itself
make it reachable. A request now participates via one Core package hub
edge. Adding or losing the last request invalidates participation. This
does not put methods or trait names in lexical scope. The catalog admits
only unique shape-checked language roles, and a failed group contributes
no rows. Signature preparation registers ordinary impl-owned method IDs.
Selection uses the checked Core slot with its normal receiver substitution.
There is no generated FunctionId or second callable signature. Interface
emission consumes these rows in DR04–DR07. A locally declared receiver
establishes orphan ownership. The existing overlap buckets compare the
new rows against earlier headers and sibling modules.

`cargo test -p kagari-sema --lib -- derive_ derived_only_baseline
overlap_derive overlap_buckets_keep_projection implementation_overlap_reports
language::items::tests` passed all 15 selected cases, including Core repair,
marker and parent checks, same-name owners and local and sibling blankets.
Two kagari-hir import solver controls (body edits and negative reads)
passed, as did fixture formatting, structure, workspace formatting,
workspace Clippy and diff checks. During integration Clippy and tests
caught E0502 while consuming pending diagnostics. Borrowing the identity
from the declared input fixed it. The structure check caught a qualified
mem import, now resolved. Full suite and platform coverage remain with CI.

**Review of 492f02a39.** Reproduced a panic at the supertrait source
lookup when an empty inline child collided with a physical child carrying
an impl. A logical module with multiple units cannot contribute a shared
inventory. Keep the duplicate diagnostics and admit neither source.
Also reject a recovered role whose missing parent was filtered from the
semantic list. Core repair tests include an unresolved Hash parent.

The occurrence vector now serves anonymous member lookup, deleting a
single-entry name map per impl. HIR reuse observes Core participation
even for independent request changes on the same lowering. All roots
in one package reach the same provider set via the package hub. After a
clean result the snapshot overlap index checks only local pairs on its
other roots. M modules each providing one distinct Hash head previously
visited M providers per root. The first clean root now visits them once,
with local lookups thereafter. This is a traversal count, not a timing.
Conflicts still use source-relative reports in provider order. DR07
addresses import reuse when an installed order differs from source order.
The focused HIR and Sema rerun passed 2 import and 8 inventory, collision,
role and overlap cases. Structure, formatting, workspace Clippy and both
diff checks passed. No exhaustive workspace run was performed.

**Review of deac5baba.** An unresolved method constraint reproduced
the same contract loss as a missing parent. Role admission now consults
the anchored signature errors for that declaration, replacing the parent
count comparison. The ambiguity control also reproduced a panic when
checking a struct pattern inside the conflicting child. Its local names
can still resolve without shared signatures. Pattern and constructor
recovery now tolerate that absence while the duplicate source remains
an error. Clean packages visit only the protocols requested by the
current file for local checks. Eleven Sema role, ambiguity and overlap
controls passed with workspace Clippy, formatting and diff checks. A
structure finding on a pending unattached DR03 test was resolved with
explicit test imports. CI retains the full suite.

**Review of 5d8bc2fac.** Parser recovery can also yield a valid-looking
method with a missing parenthesis. Use the source-relative parser,
declaration and signature diagnostics together at role admission and
delete the intermediate anchor helper. The expanded retry test covers
this input. Clean packages now query the four supported protocol slots
once per requesting module and allocate no set per list. Ten role and
coherence tests plus all four local checkpoint checks passed.

**Review of e24ef16f4.** Deleting the final brace from the Hash
provider reproduced an EOF error beyond its recovered trait span. Reuse
the physical header validity already computed for signature reuse. A
provider with a broken header cannot supply roles, including when the
parser anchors a previous error on the next item. Body-only errors keep
their existing boundary. Resolution errors still use the trait's own
signature diagnostics. The expanded retry and seven related tests passed
with structure, formatting, workspace Clippy and diff checks on the
integrated tree with pending DR03 work.

* Before signature publication, allocate requests in the defining module.
  Use the existing anonymous impl occurrence space. On a fresh build,
  allocate authored impls first and derived impls in canonical owner and
  protocol order. Extend the inventory and inverse mapping to cover the
  combined count with checked conversions. The inverse lookup distinguishes
  an authored `ImplId` from a request slot. Never index authored headers
  with a generated occurrence. On update align old logical keys before
  assigning fresh occurrences across both origins, even in a module
  containing only derived implementations. DR07 checks admissibility.
* Rebind the type parameters and declared constraints to the impl owner.
  Substitute `Self` in the checked Core member signature. Record the member
  definition under the impl, with a derived origin pointing to the type
  and protocol. `Eq` creates only a header. Use the catalog's normal
  method map and type index. Keep source-only function IDs on authored
  rows. Resolve generated signatures by definition in method lookup,
  bound calls, imports, operator selection and interface construction.
* Feed the same rows and request sites through [local overlap](../crates/kagari-sema/src/typeck/check/trait_surface.rs),
  sibling overlap, orphan, standard override and supertrait checks. Stage
  the complete set before DR03 solves predicates. Publish only finalized
  rows. Use one source of member names, types and declaration order.

**Exit.** Check clashes with a handwritten blanket impl in the same and
a sibling module, both sites, distinct owners of equal short names, an
empty marker, earlier authored insertions during reload and list reorder.
No alias or same-named trait redirects the Core request. Check missing
and malformed Core roles, absence of partial candidates and a successful
retry after restoring Core.

### DR03 · Solve conditional and recursive bounds

**Implemented.** Seal bounds on the unpublished catalog before overlap,
supertrait and body checks. Header patterns and candidate buckets do not
change. Reuse one-step header matching, ordinary substitutions, Core
payload traversal and the existing component partitioner. A temporary
graph tracks only open member obligations. Keep a composite as written
outside a recursive path. Within a component translate external obligations
into each caller's binder, recording the first contributing field or
variant for failed application diagnostics. A second partition of parameter
flow is needed only for constructed arguments. It detects growing cycles
even without any leaf predicates. Stop permutation expansion once the
ordinary assumption budget is already exceeded. The final bound scope
reports that failure. Automatic nominal Debug can satisfy a member even
if the explicit method is unavailable, so check its recursive instance
growth but do not propagate its optional method's prerequisites.

Eleven selected Sema tests passed, covering aliases, projections, manual
parents and conditional wrappers, unused parameters, member evidence,
mutual recursion with renamed binders, closed failures, Hash and Debug
growth, cancellation and retry, and ordinary proof caching and cycles.
The generic control initially assumed an unused parameter had no map
entry. Its existing empty list is now checked separately from the sole
active predicate. All three new fixtures passed individual format checks.
Structure, workspace formatting, workspace Clippy and diff checks passed.
Full suites and platform matrices remain in CI.

**Follow-up from 2e4b9420a.** The role mismatch message in
`language/items.rs` can blame valid shapes when a different provider
header is malformed. The rejection itself is correct. DR08 owns the
diagnostic wording and must preserve the original header error.

**Review of deca7dcfa.** Reproduced a rejected valid Ring through
`i32: Accepts<Ring<T>>`. The applied trait, not just its receiver, can
carry an open input. Track distinct full goals with reverse edges under
one member search budget, including blankets on bare parameters. Shared
branches and manual cycles no longer expand once per path. For an applied
derived wrapper such as `Wrap<Chain<T>>`, inspect the wrapper's actual
open members under the matched substitution. A phantom argument cannot
supply an edge. Plain binder renamings use the original graph. A separate
probe confirmed a false growth diagnostic on `Node<T::Next>` with an
equality fixing the next projection. Normalize the repeated application
before calling it growth and retain the specialized member requirements.

Closed headers skip graph construction. Identical member types share
discovery and final proof within the same implementation scope. Ordinary
proof still checks the original obligations and reports failing sites.
Drop identity propagation and process the remaining edges by component
with cancellation and checked queue growth. The strengthened recursive
fixture and ten related solver cases passed. All checkpoint checks passed
on the integrated tree after formatting pending update tests. The
intermediate commit keeps the pre-activation test gate count aligned.
DR08 also owns carrying failed member evidence through equality operators
and qualified calls, where current selection drops that detail.

**Review of a916f8f01.** Reproduced lost cross-protocol edges and a
false growth diagnostic on a stable two-type projection. Only an
identical implementation and receiver can remove an identity edge.
The recursive control now also goes through a specialized
`Inner<i32, T>` whose matching impl would be invisible with two open
parameters. Normalize wrapper members and repeated projections under
one shared search budget. Include Debug wrapper calls in growth
discovery without requiring their optional formatter. A header with only
direct self calls introduces no external predicate, so avoid enumerating
its permutations through a wrapper. Poll cancellation while collecting
member graphs. The strengthened control passed along with ten other Sema
cases and all four local checks on the integrated tree.

**Review of e34baeee5.** A rotation and a swap on seven formal
parameters can visit 5040 applications for just seven field requirements.
The wrapper with one fixed argument reproduced search exhaustion. Close
direct parameter renamings over member seeds before specializing wrappers.
Keep the same budget for actual applied goals. The recursive fixture now
checks the final substituted parameter fails Hash for f64. All seven
selected owner tests, fixture formatting and the four checkpoint checks
passed on the integration tree.

**Review of 87889a297.** Reproduced two regressions. Rotating raw
fields before decomposing a tuple created 5040 obligations for a single
recursive reference. Dropping a swap also hid a growing Debug cycle and
misattributed a second Hash error to the swap. Preserve the original
parameter flow graph. For a header with direct parameter renaming, apply
the same dependency discovery and propagation in its own scope with
only local self edges before another declaration specializes it. A tuple
that recurs without contributing a predicate now disappears from the
substitution workload. Keep constructed edges in full discovery. The
extra local pass is limited to this recursion shape and its result lives
only until sealing. Both strengthened controls failed before the change
and passed with five related selection, proof and overlap tests. A run
during the DR08 selection API edit failed to compile its old consumers.
After their migration all seven tests, fixture checks and the four local
checkpoint checks passed on the integration tree.

* Build requirements per receiver and protocol from resolved member types.
  Normalize aliases and projections using the existing [solver](../crates/kagari-sema/src/typeck/trait_solver.rs).
  Preserve open composite predicates. Check independent closed
  obligations once and defer recursive checks until headers are sealed.
  Keep the member witness for a use-site diagnostic. Solve the parent
  requirement under the final `Eq` bounds, including handwritten parents.
* Build recursive edges from actual obligations. Decompose built-in tuples
  and Core enums through their protocol rules. An explicit wrapper exposes
  only the prerequisites of its selected implementation. Preserve an open
  composite predicate unless it closes a recursive path. For example,
  `Node<T>` with `next: Option<Node<T>>` and `value: T` needs `T: Hash`.
  Retaining `Option<Node<T>>: Hash` would make ordinary lookup reenter
  the same unsolved obligation. An unconditional manual `Wrapper<T>: Hash`
  instead ends the search, even if the wrapper stores `T`.
* Within a strongly connected component, translate
  external predicates into each impl's binders and propagate only new
  facts until stable. A same-application back edge can stand for a
  recursive method call only after the component's external obligations
  hold. Never treat general solver reentry as success. Preserve independent
  manual requirements and the protocol-specific fallback rules. After
  sealing the headers, prove the original member obligations against the
  completed catalog under each final binder. This checks the inferred
  predicates without relaxing [ordinary cycle rejection](../crates/kagari-sema/src/aggregates/implementations.rs).
* Check substitution growth before enqueuing larger types. Use existing
  type construction and search limits, cancellable worklists and checked
  allocation. Diagnose unrepresentable expansion at the recursive field.
  Release temporary edges after sealing the component. Retain only
  dependencies required for invalidation.

**Exit.** Cover a phantom parameter, `Wrapper<T>`, an associated projection,
a concrete float in an unused variant, `Chain<T>`, and mutual recursion
with a bound introduced only on the far side. Require `Node<i32>: Hash`,
reject `Node<f64>: Hash` and retain a conditional wrapper's additional
requirements. Test a missing external proof, growing substitution,
cancellation and a valid retry. A same-type cycle in data still uses
ordinary runtime depth handling.

**Review of a530c0777.** Confirmed the constructor cycle is checked
before skipping optional Debug requirements. The specialized tuple case
now operates on seven external predicates. Review found no blocking issue.

### DR04 · Lower PartialEq and admit Eq

* Extend [checked input](../crates/kagari-sema/src/compile_input/program.rs),
  [baseline symbols](../crates/kagari-compiler/src/source/admission/baseline.rs)
  and module contracts with the finalized semantic rows. Resolve the
  checked body origin by definition. Keep the ordinary instance key,
  binder substitution, definition references, declaring module's access,
  ancestry checks and diagnostic sites. Register the instance before
  following recursive calls. Use the ordinary method target for calls
  from outside the body. Inside it start at the members to avoid an
  immediate call back to the outer method.
* Lower equality in declaration order with a shared failure block and
  a success join. For an enum, select a variant, confirm the second tag
  and read only matching payloads. Preserve unreachable payload handling.
  Share comparison and branch emission where it preserves read timing.
  Attach synthetic operations to the request and member sites without
  manufacturing editable source. Apply ordinary object safety to `Eq`
  and `PartialEq`. Neither gains an interface value through derivation.
* Share shape handling across DR04–DR06. Check all bounds under the
  [Never rules](spec/syntax.md#never-type) before eliminating impossible
  paths. After substitution, never project or materialize a `!` payload.
  Use divergence for an impossible field read. Cover a zero-variant enum,
  a struct containing `!` and `E<!>` for `enum E<T> { Live, Dead(T) }`.
  Check ordinary diagnostics where a bound fails and valid Compact for
  admitted cases. An unreachable field grants no exemption from typing.

**Exit.** Compare distinct equal objects, a same-object comparison with
a non-reflexive member, empty and unit cases, mismatch before a trapping
member, and a first callback mutating the next field. Check callback log,
result, retained effects and trap site. Verify `Eq` with and without a
valid manual parent. Inspect the module for absence of an `Eq` body.

### DR05 · Lower Hash through shared composition

* Select the requested protocol on each direct member. Reuse the
  [composition and symbolic tag](../crates/kagari-compiler/src/source/lower/expr/equality.rs)
  path. Keep each field load next to its call and pass the resulting
  hashes to the common combiner. Keep primitive and Core aggregate
  behavior intact. Verify empty and wide inputs against the existing
  tuple representation before committing to it. If it cannot express
  a legal shape, resolve composition at the shared owner before enabling
  that shape. Avoid a derive-specific arity limit.
* Repeat the repaired DR00 paths with a derived outer type. Exercise
  bounded generic calls and `Hash` interface calls, including a Hash-only
  field. Keep the container's independent `Eq + Hash` constraints.

**Exit.** Check the exact callback order, active variant, first trap,
equal-key hash agreement, lookup with a fresh equivalent key, replacement
and a controlled collision between unequal keys. Verify Hash-only use
and missing `Eq` in both containers. Avoid testing for distinct hashes
of unequal values or freezing process-specific hash numbers.

### DR06 · Lower Debug and close body coverage

* Resolve each direct member's standard `Debug` through the ordinary
  explicit, generic, dynamic or automatic path. Use the existing
  [string parts join](../crates/kagari-compiler/src/source/lower/expr.rs).
  Keep type names and labels as literal parts. Budget output and check
  cancellation through ordinary operations. Preserve callback order,
  partial effects and nested automatic formatting.
* Preserve [operation-specific limits](spec/bytecode/instructions.md).
  Automatic structural Debug limits depth to 64 and output to 1 MiB.
  Primitive formatting keeps its own limit. The generated method joins
  strings with [checked u32 length and cancellation](../crates/kagari-runtime/src/vm/strings.rs).
  Verify two valid parts whose combined output exceeds 1 MiB and an
  oversized first formatting operation that traps before the second.
* Drive dispatch from the selected method, including bound calls,
  interpolation and a `Debug` interface. For a generic type with a
  conditional generated method, verify both an applicable instance and
  one whose member lacks `Debug`. The latter keeps the outer type's
  ordinary automatic formatting when available. Check that a failing
  callback never retries with the fallback. Preserve explicit manual
  implementations on other types and the behavior of `Display`.

**Exit.** Assert the exact struct and variant witnesses above, escaped
member text, a private field, a custom formatter with effects and a
nested automatic tuple. Exercise a later trap and verify no later call.
Check one wide type for linear output assembly. Every accepted request
must now have either its callable body or a methodless marker.

### DR07 · Integrate products, invalidation and publication

1. **Inventory and products.** Traverse generated signatures, bounds,
   member references and template dependencies in the ordinary symbol,
   ABI and library paths. Use the existing declaration as the recipe
   for the method. Rebuild from the canonical attribute and checked
   owner rather than serializing generated HIR. Verify the grammar
   round trip preserves requests. Classify generated templates from
   checked genericity. The [current split](../crates/kagari-compiler/src/source/provenance/update/library.rs)
   uses an empty body token list to identify ordinary evidence. A generated
   method has no authored body tokens in either partition. Project actual
   references without inventing tokens. Keep ordinary dependencies in
   the implementation section and template evidence in the interface.
   Contrast a non-generic body edit with a template dependency edit in
   the [digest tests](../crates/kagari-compiler/src/source/unit.rs).
   If a record must change, specify producer, consumer, validation
   and omission consequences first. Invalidate affected disposable
   products and keep unpublished identifiers. No new KBC instruction.
2. **Incremental compilation.** Track the owner shape, normalized request
   set, inferred constraints, selected methods and ordinary caller
   dependencies. Rebind spans on trivia edits. Compare changes to a
   request, a field and a member implementation against a forced build.
   Check a warm process and reopened products. Unrelated bodies should
   remain reusable. Include the combined origin-to-occurrence mapping
   in the [semantic cache key](../crates/kagari-sema/src/db/semantic_cache.rs)
   and [supplier evidence](../crates/kagari-sema/src/db/supplier.rs).
   Identical final text can have different installed numbering. Start
   with only a derived `B`, then insert a fresh derived `A` ordered before
   `B`. Compare with a clean build of both. Each history must select the
   correct methods even when the numeric slots differ.

   **Impl order and imports.** An installed order previously forced a
   new import solve on every edit, including a body edit in another file.
   [HIR projection](architecture/hir.md#reusing-import-decisions-after-an-edit)
   now retains eligible imports after checking the new inventory. In the
   [two-module alias case](../crates/kagari-hir/src/imports/tests/solver.rs)
   installing the permutation reduced solver visits from two to zero.
   Restoring source order also takes zero visits. The method's owner
   occurrence changes from 0 to 1 and back to 0. Indexing, declaration
   preparation and update admission still run.

3. **Publication.** Extend matching, provenance and change detection
   for generated targets. Include modules without handwritten impls
   in baseline symbols. Seed [installed applications](../crates/kagari-compiler/src/source/lower/changes.rs)
   by method definition even when there is no authored `FunctionId`.
   Compare checked relationships in [source admission](../crates/kagari-sema/src/program/update/declarations.rs).
   A fresh build can change the set. A live update can reorder requests
   or introduce a fresh outer type with its complete impls. Reject adding
   or removing a relationship on an installed outer type, including a
   previously unused request. Verify an installed generic target after
   adding a new type with a handwritten impl and updating again.
   Keep private dependencies in the defining package.
   Edit a member formatter compatibly. A retained closure keeps its
   selected body, but ordinary inner calls from it and a fresh caller
   must both reach the updated formatter. Revalidate absorbed JIT
   assumptions. Reject incompatible shapes or removed installed
   implementations atomically. Keep resident-key behavior a user
   obligation.
4. **Activation.** Enable the ordinary source path once these checks
   pass for the whole list. Remove temporary scaffolding and make
   the DR00 specification describe implemented behavior.

**Exit.** Extend [library coverage](../crates/kagari-cli/tests/libraries.rs)
with a private member and a new downstream generic application after
deleting supplier sources. Reject a mismatched pair and a changed dependency
with consistent outer digests through independent reprojection. Check
a stripped KBC without source or sidecars, a compatible update, a failed
update and a subsequent valid update. Verify outputs, publication state
and diagnostics. Keep external input checks independent of local reuse.

**DR04–DR07 integrated checkpoint.** All three methods share a
checked body origin and the same demand, ABI, source and publication
paths. A single activation avoids publishing lists with missing methods.
No synthetic function ID, source text, runtime hook, execution opcode
or format bump. A body is scheduled under the selected Script definition
before its own dependencies. A marker supplies no code. Case lowering
walks one variant at a time and emits a projection only when the next
operation consumes it. A callback mutating a later field is observable.
Impossible cases have no payload read.

The first retained-source build failed in BytecodeLowering because a
request name alone did not cover field instructions. Keep the request as
the definition site and extend the method range through the declaration
for instruction mapping. Existing validation remains in force. Symbolic
tags and member hashes share the existing tuple combiner. A tuple root
uses one of 4096 type nodes. After all callbacks, wide inputs fold a
prefix hash into the next group. Initial Hash probes of width 0, 4095 and
4096 checked repeatability. A 512-field Debug string matched an
independently generated literal. A generated and
a handwritten enum extractor both ran with 256 payloads and rejected
position 256 of 257 with the specified [instruction index limit](spec/bytecode/encoding.md).
Debug uses the checked string join. Two separately valid half-MiB members
can exceed 1 MiB together. One oversized member traps before the next call.

Genericity partitions tokenless methods for library evidence. Reuse the
checked signature, member, type and protocol references and the physical
attribute. Supplier reprojection still rejects changed, resealed evidence.
The original live checker admitted a new unused relationship on an
installed receiver. Compare sealed signatures during admission, keep
installed occurrences and admit fresh receiver types. A retained closure
kept its literal and reached the new inner implementation after two updates.
An incompatible edit left the current calls unchanged.

Selected local checks on the integration tree:

* HIR, Sema and compiler library filters passed 1 import projection, 11
  signature and update cases and 3 ABI and provenance controls. Rechecked
  recursive predicates after the DR03 repair.
* The CLI libraries target and two checked-unit SDK tests passed after
  deleting supplier source and demanding a generic method downstream.
  A private access probe failed with E0101 as required. Reopened and warm
  package builds produced byte-identical packages and fingerprints to
  forced builds for shifted trivia, a request addition, a changed field
  and an edited equality method. Warm trivia reused the snapshot without
  writing body records. Compare each reopened edit against the original
  generation so an empty warm generation cannot mask reuse.
* The compact composition and JIT filters exercised fresh and stripped
  routes, Hash-only dispatch, exact formatting, collection collisions,
  late reads, first traps, depth exhaustion and reuse. Independent
  HashMap and HashSet probes both diagnosed missing Eq with E0225.
  Forced JIT entered the caller, generated method and member with zero VM
  or AOT entries. Final rerun with stdlib, jit-entry-counts and cancellation
  passed four composition cases and one actual JIT case. Structure, workspace
  formatting, workspace Clippy and both diff checks passed. Full matrices
  and whole-workspace tests remain in CI.

**Review of cbf475537.** Reproduced InvalidParameterLayout in MIR
verification for `E<!>::Live` with a second arm `Dead((T, i32))`.
Classify a product as impossible when any tuple element is impossible,
including nested tuples. Stop before member reads in derived and Core
enum cases and before tuple decomposition in direct and adapter paths.
A generic argument such as `Option<!>` alone cannot establish this fact.
The strengthened dispatch case passes with the same verifier.

Reuse the module's implicit method placements for request and Core slot
identity. Planning reads the implementation from a borrowed catalog.
Only emission resolves the Core method signature. This removes both
uncancellable scope preparations from every generated name lookup.
Build the ABI header once for named and table contracts, preserving the
separate stored roles and method scopes. Checked demand for a named
application no longer returns through interface slot selection after
excluding Native. Keep ordinary entry checks, defaults, installed lookup
and Native slot validation. Four compiler ABI and evidence cases, three
SDK cases and four composition and JIT cases passed. An intermediate
DR08 cancellation conversion prevented an SDK build. Fixed the conversion
and reran the affected target. Structure, workspace Clippy, formatting
(after formatting the parallel admission fixture) and diff checks passed.

**First addition and review of f4e5cde5a.** Reproduced an update
rejection on the first Hash request on a fresh receiver. A standard
prelude binding already reached Core, but adding a direct hub dependency
changed the installed topology. During existing binding traversal use a
Core origin or an existing direct Core dependency as participation
evidence. Keep the hub edge otherwise. The standard-prelude case passes
and incremental dependencies equal a fresh graph. Adding an explicit
Core array import at the same time still requires reinstallation. Other
indirect paths lacking local evidence remain conservative.

The review also found that testing implicit method placement before
classifying the owner could scan all defaults for every ordinary slot.
Check the indexed request first. A default-filled impl now performs zero
placement comparisons in derive lookup. ABI, argument validation and
nested Never paths were confirmed in review. DR09 compares long names
across unit variants for identity and formatting cost. Six focused
compiler, HIR and Sema regressions and all four local checks passed.

**Review of 6802785e5.** With the prelude disabled, a signature using
`crate::facade::Option<i32>` also exposed the update rejection. The
qualified path and lexical scope both contribute to the existing foreign
source set. Query that set once when no direct Core dependency suffices.
When the first or last request changes, the old set can also establish
that the old imports need no extra edge. Changes to paths and their
providers still invalidate the import facts as usual. The update now
agrees with cold construction in both cases. An actual new import still
fails. The first local build encountered E0501. Finish lexical trait
collection before borrowing import facts for the package test. Four
focused import and update cases plus all local gates passed.

**Review of a89d755f7.** On an unchanged lowering with only an anonymous
Core import, adding the first request still caused one solver visit. A
direct edge before any request has independent provenance. Reuse the
same sorted package lookup as cold construction. Withdrawing the last
request cannot use this shortcut because the old edge could be implicit.
The HIR control went from one visit to zero with the same dependencies
as cold construction. Removal without any independent source still
drops Core. Both HIR reuse tests and the four local gates passed.

### DR08 · Integrate tools and the mixed implementation lint

* Feed completion, hover, definition lookup and public API documentation
  from checked implementation facts. Show inferred bounds, route method
  uses to the requested name, keep virtual supplier locations distinct
  and avoid exposing private definitions or editable generated text.
  Reuse formatter attribute layout. Preserve order, comments and recovery.
* Implement the DR00 policy in `kagari-lint`. Compare generated Hash with
  handwritten PartialEq by overlapping receiver applications within the
  package, including siblings. Read the checked package index from the
  same snapshot even when [linting selected files](../crates/kagari-lint/src/lib.rs).
  Reuse overlap matching. Emit only for the selected Hash site and carry
  the manual declaration's related `FileSpan` through [lint policy](../crates/kagari-lint/src/policy.rs).
  Keep warning levels and suppression independent of Sema validity.

**Exit.** Verify an edited request's new navigation range, inferred generic
bounds, public docs, comment-preserving format idempotence, a cross-file
warning and its suppression. Edit only the unopened sibling and require
the open file's warning to appear or disappear in agreement with the CLI.
Keep standalone Hash, both-generated, both-manual and disjoint receiver
controls quiet.

**DR08 checkpoint.** The failed member now follows the failing
prerequisite through the existing proof and selection results. Equality
and a qualified static call through a manual blanket report the derived
member. An ordinary mismatch and a manual failure keep their existing
errors. E0501 no longer misattributes other provider errors to a method
shape. The original header error remains visible.

Completion uses the canonical protocol list and the selected method.
A method reference resolves through the receiver bucket to its request
and the request links to the virtual Core supplier. A control with
`Key<fn() -> i32, bool>` exposed incorrect Debug navigation. The call
proves Debug but can use automatic formatting. Check applicability only
for conditional Debug using the same selection and assumptions as
completion. Both revisions now resolve this call to Core. Render inferred
conditions for public declarations, hiding inaccessible local predicates.
Keep source documentation and navigation locations separate.

Lint shares the coherence receiver index and uses the current package
snapshot. A selected Hash site gathers related locations from overlapping
manual PartialEq declarations without checking sibling bodies. The CLI
probe warned once at Hash, with the manual impl as a second label.
Allow suppressed it, deny promoted both relevant sites including a source
allow, and removing just the sibling implementation cleared the warning.
Neither checking nor selection depends on lint policy.

Local checks passed for 22 lint tests, two CLI policy and help cases,
eight selected Sema diagnostics and solver cases, eight analyzer library
and two LSP cases, and the formatter's attributed generic golden case.
The latter retains comments, ordering and a trailing comma through a
second pass. Astro checked 40 files with three hints and zero errors.
Structure, formatting, workspace Clippy and diff checks passed.
The documentation site build and exhaustive suites remain in CI.


**Review of 2610508e5.** Reproduced two editor regressions. A mixed
implementation query found only the written method. The generated
placement now uses its implementation location. In a private nested
module a public leaf was incorrectly exposed in another module's hover.
Reuse HIR's accessible namespace traversal for unmatched predicate names
once across the receiver's headers. A public re-export makes the name
visible again. Reference candidate pruning retains its conservative
visibility policy. It cannot grant access.

Find the checked receiver's contiguous group by binary search on the
existing request sequence. Keep physical site lookup separate because
canonical order differs from source order. Cursor documentation follows
the authored supplier while navigation follows the request. Borrowing
the declaration from a temporary body query failed with E0621. Use the
catalog's method index to borrow the supplier for the snapshot lifetime.
Equality diagnostics now name PartialEq and identify the member as a
requirement in the rendered secondary label. Ordinary mismatches retain
their existing text.

Six analyzer tests and the rendered Sema diagnostic case passed. The
three directly affected analyzer cases passed again after consolidating
the fixture and header lookup. Both portable visibility regressions,
fixture checks, structure, formatting, workspace Clippy and diff checks
passed.

**Review of c9dc490ee and 93bc517a1.** The completion resolve response
for `value.hash()` had the right replacement and request range but no
Markdown. Resolve the exact issued range to the sole checked method's
authored Core site on demand. Keep the revision checks and preserve the
navigation destination. Both cursor and documentation queries use the
source-ordered attribute ranges followed by the canonical receiver range.
An ordinary signature reference no longer scans generated impls.

A second reproduction returned a private type from a public function.
Hovering `make().hash()` revealed its name even with the predicates hidden.
Check the inferred receiver in the same visibility traversal. Show only
the method when necessary. A legal re-export restores the full header.
The HIR reuse test also uses its second lowering's own struct ID.

Four LSP resolve and navigation tests and the HIR participation control
passed. Both receiver and supplier hover cases passed after correcting
the private return case. Fixture, structure, formatting, workspace Clippy
and diff checks passed.

**Review of 40306d639.** With PartialEq on the private returned type,
completion still displayed `other: Internal<i32>`. Preserve a bare Self
parameter in method completion labels. Keep the applied function type
for inference and ranking. The test checks both. A qualified source use
also proves that a definition is reachable. Consult the module's retained
foreign sources when simple lexical lookup misses before resorting to
namespace traversal. No per-hover index or new visibility rules. The
fallback still applies to inferred types with no local occurrence.
Five targeted analyzer cases, fixture format, structure, workspace
Clippy, formatting and diff checks passed.

**Review of 35f1ebb63.** A qualified reference previously scanned the
importer's entire foreign source set when the simple name lookup missed.
Use the catalog's source unit and reverse declaration key to test exact
set membership for each candidate, including aliases. Keep the existing
reachable namespace search on a miss. A declaration's existence alone
cannot grant access. Two analyzer visibility and navigation tests, the
catalog unit identity test and all four local checks passed.

### DR09 · Verify execution, cost and remaining risks

* Extend [standard trait scenarios](../crates/kagari/tests/compact_composition/language.rs)
  and [actual JIT coverage](../crates/kagari/tests/compact_jit.rs).
  Compare handwritten and derived cases through source, stripped VM
  and measured native entry. Exercise representative supported AOT.
  Keep backend observation separate from timing. Check cancellation,
  recursive depth exhaustion, GC with live member references and reuse
  of the same actor after a trap. Include the DR07 supplier and reload
  controls when the corresponding code changes.
* Compare the same two-field key and payload enum with equivalent
  handwritten methods. Measure compile time, emitted bodies, code size,
  warm calls, helpers, allocations and map hits. Include equal keys and
  first-field misses. Inspect final `MakeTuple` operations and count
  executed allocations separately. Investigate regressions at the shared
  owner. Record any broader Compact redesign as separate roadmap work
  unless it blocks a required shape or correctness case. Count ordinary
  non-generic roots separately. An unused generic method adds no concrete
  instance. Repeated demand for one specialization shares one body.
  Vary variant count and payload width independently to detect quadratic
  growth. Report machine, toolchain, profile, features, parallelism, cache
  state and sample spread under the [quick measurement policy](implementation-roadmap.md#quick-measurements).
* Review final ownership and remove duplicate member inventories,
  bypasses and temporary probes. Ordinary structs retain identity.
  A future [value struct](implementation-roadmap.md#value-struct-decision)
  can reuse protocol selection while supplying its own storage rules.
  No value layout change belongs to DR00–DR09.

**Exit.** Report measured differences and unresolved limits here. Require
matching outcomes, no unexplained fallback or lost diagnostics, and
passing required checks in their designated environments. Move lasting
contracts to architecture and specs and remaining work to the roadmap
before retiring this plan.

**DR09 local evidence.** The [Windows results](performance-baseline.md#built-in-derive-on-windows)
record the input shapes, environment, routes, min/median/max, roots,
instances, KBC bytes and managed costs. Release timings and counters
used separate builds. For two-field record and two-case payload enum,
manual → generated method words were 46 → 46 and 123 → 109. Both paths
execute one 32-byte hash tuple, zero comparison allocations and four
allocations totaling 104 bytes for Debug. The generated formatter skips
two helpers. Map lookup recorded seven VM entries and two native calls
per record hit on both paths. A slower VM record hit in one series did
not reproduce in the earlier run. No general speedup is claimed.

The long identifier probe confirmed repeated symbolic encoding in the
shared enum lowering. As in Rust 1.92's variant-aware Hash expansion
below, combine an enum tag with only the active payload. Kagari uses a
stable symbolic owner independent of slots and includes type arguments.
Reuse the existing canonical encoding and BLAKE3 dependency once per
body, then append the variant spelling. No cache or wire change. The
4096-byte identifier Hash case fell from 16,105 to 8,583 KBC bytes.
Debug unit literals keep the displayed prefix to avoid adding per-call
joins. The tuple allocation, extremely long Debug names and Compact
payload width belong to shared representation work if further required.
The structure checker caught the initial qualified hash call. Use a
module import.

Local execution passed with `cargo test -p kagari --features
stdlib,jit-entry-counts,cancellation --no-fail-fast --test compact_jit
--test compact_composition -- derive standard_traits` (five selected
cases). In the small heap control 2048 vector allocations precede a
later read of both payload objects. The second callback commits 42,
the third cancels, no later effect runs and the actor remains usable.
The native live-update test records three JIT entries without VM entry.
The separate `aot-build` library test
`independent_image_requires_ordinary_calls_before_entry` executed an
actual Cranelift DLL on Windows x64 MSVC with lld-link 16.0.4 and four
jobs. Bundled and separate Core routes entered three AOT frames on
match and second-field mismatch and two on tag mismatch, with zero
VM or JIT entries. Static LLVM and other platforms were not sampled.

The bundled standard image check, both execution fixture format checks,
structure, workspace Clippy, formatting and diff checks passed. Full
workspace tests, exhaustive backend and feature combinations, the site
build and platform coverage remain in CI.

**Review of 58e94dcbd.** The compiler's canonical writer accepts a digest
directly. Follow the existing symbol generator to avoid the intermediate
byte vector and its allocation panic. The derived owner is already
applied and canonical. Pass it through unchanged. The MIR input test
checks the tag entering each unit-case tuple for two instantiations
before and after reordering. It catches lost tags and slot dependence
without constraining the final hash. All three hash interface tests
passed. The performance samples predate this streaming-only change.

The earlier wide-record probes checked repeatability. Independent
comparisons against explicit tuples now return 42 at widths 4095 and
4096, with values 37 and 41 straddling the split. At width zero,
`()` is Unit, so hashing it is not a valid oracle for the empty sequence.
The 257th projection is the Compact limitation. This does not set a
declaration limit on variant field count.

Backend observation now brackets entry execution before actor reuse.
Sixteen composition cases and one native reload case passed with
`jit-entry-counts`. Keep route checks local to evaluation tests because
the coverage inventory reserves route output for other contracts.
The 13 evaluation cases passed with the coverage feature set
`stdlib,jit,cancellation`. The inventory recognized 296 inputs.
Structure, formatting, workspace Clippy and diff checks passed.

**Final review of 29483d8b9 and ea909d61b.** The editor lookup review
found no remaining blocker. In the compiler, the checked Core slots
take only Self parameters. Apply the implementation type once, keep the
concreteness check and share the encoded receiver between parameters,
projections and the tag prefix. Counting receiver substitutions in these
paths, PartialEq drops from four to one and Debug and Hash from three
to one. Member instantiation remains separate. No timing claim follows
from these call counts. The tag test now includes another generic enum
with the same variant names. Six distinct inputs survive reordering.

Five compiler cases, one reopened incremental case, four composition
cases (including cancellation and trap recovery), one real JIT update
and the separate Cranelift AOT case passed. The fixture format check,
structure, workspace Clippy, formatting and diff checks passed. The
remaining CI matrix and shared representation limits move to the roadmap.

### Checkpoint policy

Use [repository acceptance](../AGENTS.md#validation-and-execution) and
[fixture ownership](testing.md#classify-the-contract-before-choosing-a-format).
Keep fixed programs in the owning crate's fixture tree. Strengthen existing
tests where they already exercise the route. Keep manual oracles independent
of generated code. Select affected owner tests and directly impacted
integration cases locally. Record actual commands, evidence, failing
diagnostics, next owner and unrun CI scope at each checkpoint. Use
`--no-fail-fast` across selected targets. Run structure, formatting,
workspace Clippy and diff checks for implementation checkpoints. Full
workspace tests and exhaustive matrices belong to CI. A documentation
review requires content, link and diff checks only. No automatic commits.

Useful existing controls for DR00 and DR07 are listed below. Confirm
that each filter executes the intended cases. For DR09 select the new
native witness in `compact_jit` with `--features stdlib,jit-entry-counts`
and assert the selected generated method actually enters native code.

```text
cargo test -p kagari --features stdlib --test compact_composition standard_traits
cargo test -p kagari-cli --test toolchain library_units_close_private_templates_after_source_removal
```

## Design references

The [Rust Reference](https://doc.rust-lang.org/reference/attributes/derive.html)
describes generating implementations. Rust 1.92.0's
[derive framework](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_builtin_macros/src/deriving/generic/mod.rs)
expands an impl as syntax. Its
[PartialEq](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_builtin_macros/src/deriving/cmp/partial_eq.rs)
and [Hash](https://github.com/rust-lang/rust/blob/1.92.0/compiler/rustc_builtin_macros/src/deriving/hash.rs)
provide examples of field comparison and variant-aware hashing. Rust's
comparison expansion can group scalar fields first. In Kagari an earlier
method can mutate a later scalar through an alias, so preserve declaration
order and generate from checked members. The
[Rust Hash contract](https://doc.rust-lang.org/std/hash/trait.Hash.html#hash-and-eq)
also separates hashing from the equal-key law. Kagari returns an `i64`
directly, has mutable shared objects, and supports hot replacement of
methods. Those differences determine when to load fields, how to combine
hashes and where to preserve normal call selection. A general procedural
macro system would add a separate compilation and tooling boundary without
improving the generated operations for these four protocols.
