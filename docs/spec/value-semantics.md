# Values and Expression Evaluation

This is the authoritative v1 contract for observable value behavior. Physical
allocation, Rust `Clone`/`PartialEq`, and backend choices do not define semantics.

## Values and identity

Scalars, strings, tuples, [value structs](#value-struct-snapshots) and
enums (including Option and Result) have value semantics. Aggregate
copies preserve the semantics of each member. A member referring to a
mutable object continues to refer to that same object. Enum payloads
cannot be reassigned in place.

Ordinary structs and arrays have object identity. This includes the Script structs
`Vec`, `VecDeque`, `HashMap`, `HashSet`, `StringBuilder` and `Rng`. Assignment,
argument passing, and returns share their identity. `val` prevents rebinding a
slot, not mutation of the referenced object. Container copy operations are
shallow. There is no generic deep-copy or deep-freeze operation in v1.
[Module statics](modules.md#persistent-module-statics) use the same value model:
`static val` prevents rebinding its cell, not mutation through writable aliases.

Each evaluation of a [unit constructor](syntax.md#unit-like-script-structs)
has the same semantics as one empty braced construction. For `struct Token;`,
`Token !== Token`, but `static val S: Token = Token;` gives `S === S`.
`value struct Marker;` has no identity. Neither form implies equality, hashing,
const eligibility or a particular allocation strategy.

[Pattern-based declarations](syntax.md#blocks-and-statements) extract members under
this same value model: scalar leaves copy values and object leaves retain shared
identity. Destructuring neither moves members out nor implicitly clones/freezes an
object; rebinding an extracted `var` leaf does not write back to its source field.

[Collection access](collection-access.md) distinguishes read-only `List<T>`, `Map<K, V>` and `Set<T>` from writable `MutableList<T>`,
`MutableMap<K, V>` and `MutableSet<T>`. Std implements these interfaces with
`Vec`, `HashMap` and `HashSet`. `VecDeque` is a separate double-ended sequence.
Array literals infer `[T]`. Access
conversion preserves the underlying object. Copy/factory algorithms are not
part of the current foundational collection interface.
Read-only views do not freeze referenced objects or other writable aliases.

An interface may retain a checked durable host root as its concrete payload;
this does not make host borrow tokens valid heap payloads. See the
[host interface contract](traits.md#host-associated-outputs-and-interfaces).

[Equality and hashing](#equality-and-hashing) defines explicit protocol selection
and conditional builtin/library implementations. User Structs and enums require
explicit implementations; object identity alone supplies no equality or hashing.
Tuple and core enum protocols compose the selected member implementations.
Interface boxing supplies no comparison capabilities.

Core enum comparison uses declaration identity, applied type arguments and
variant identity; adding or reordering private variants in a later execution
version does not change comparison of an existing variant with the same members.
Floating-point equality follows IEEE comparisons (`NaN != NaN`, `-0 == +0`).
HashMap keys and HashSet members require `Eq + Hash`; the Map and Set
interfaces do not. The GC traces retained keys as well as values.
Authors must preserve equality-relevant state while keys are stored.
See [standard protocols](builtins.md#collection-types).

Structural edits through an alias commit and invalidate existing Std collection
cursors. A stale cursor traps on its next source read; retaining a cursor never
blocks writes. Replacing an element or mutating its referenced object remains
allowed. See [iteration protocols](builtins.md#iteration-protocols) for the exact
invalidation, short-circuit and custom iterator rules.

String len, find and slice use UTF-8 byte counts/offsets; slices validate UTF-8
boundaries. Explicit lazy chars yields `char`, char_indices yields `(u64, char)`
with byte offsets, and bytes yields UTF-8 `u8` values. For `"aé🙂"`, len is seven,
chars yields three scalars and char_indices reports offsets 0, 1 and 3. Scalars
are not grapheme clusters; combining marks remain separate items.
`text.chars().count()` counts scalars. There is no implicit String iteration or
integer String indexing.

String cursor copies share progress, not independent traversal state; a new
chars, char_indices or bytes call creates a fresh cursor. The cursor retains and
traces its immutable source through GC and async suspension. The Script `next`
method constructs the result before advancing, so a failure preparing the item
leaves that cursor unadvanced. A later adapter callback failure does not
undo an already completed source pull. See the
[String traversal contract](builtins.md#explicit-string-traversal).

All backends use the [integer overflow policy](#explicit-integer-arithmetic)
of the script build. Floating-point optimization must preserve specified results.

Numeric literals follow the [literal typing rules](syntax.md#literals): suffixes
select a primitive type, while unsuffixed literals use context and otherwise
default to i32 or f64. Integers must fit the selected type; a negative literal
can represent its signed minimum. Runtime negation of that value follows the
selected overflow policy. Required constant evaluation always checks overflow.
Float literal conversion must produce a finite value at the selected precision;
runtime floating-point operations retain their IEEE behavior. Invalid literal
ranges are diagnosed during analysis, including in const initializers and match
patterns. A literal pattern must have the scrutinee's type.

## Accepted comparison design

Comparison eligibility is independent of assignment, sharing, GC ownership and
interface receiver admission. Values may still become dynamically compatible trait
interfaces through checked implementations. No Object type, marker or bound is
introduced.

### Equality requires PartialEq

`==` requires a statically proven applicable PartialEq implementation; `!=`
negates its result. Operators, `.eq()`, generic code and container operations
use the same selected implementation. Builtin and conditional library
implementations count as evidence; users need not handwrite every comparison.
Missing or unsatisfied evidence is a compile-time error, never an automatic
identity comparison or a deferred missing-comparison trap. An author may
explicitly implement PartialEq using `self === other` for an object type.

| Type | Equality contract |
| --- | --- |
| Unit, bool, integers, String | Builtin value comparison. |
| char | Builtin [Unicode scalar comparison](builtins.md#character-scalar), not integer coercion. |
| Float | Builtin IEEE comparison, including NaN unequal to itself; no Eq/Hash. |
| Tuple | Conditional member comparison when every member supports PartialEq. |
| User Struct or enum | Explicit implementation; neither object identity nor enum member comparison is automatically supplied. |
| Core Option / Result / Ordering / Bound / ControlFlow | Standard-library conditional variant/member comparison; all payload types must satisfy the required bounds, not only the active variant. |
| Array / `Vec<T>` / `VecDeque<T>` | Conditional content comparison when `T: PartialEq`; compare length and then corresponding elements in order. |
| `HashSet<T>` | Conditional content comparison under `T: Eq + Hash`. |
| `HashMap<K,V>` | Conditional content comparison under `K: Eq + Hash` and `V: PartialEq`. |
| Opaque native object (`native struct Token;`) | Applicable `PartialEq` impl; no identity fallback. |
| External handle (`host struct Player;`) | Not a `PartialEq` receiver; a handle is not a script equality key. |
| Trait interface value | Requires an implementation for the interface value type itself; hidden receiver implementations are not automatically exposed. |
| Generic T | Requires PartialEq evidence in the checked generic context. |
| Function / closure | No automatic comparison. |

User Structs and enums opt into comparison, following Rust's explicit-implementation
model. The [derive proposal](#derived-comparison-and-hashing) preserves this
opt-in. Standard-library Option/Result retain their conditional
implementations even though they use enum representation. There is no automatic
identity PartialEq, Eq or Hash; having an identity does not make an object a hash
key. Explicit implementations and conditional content protocols retain Eq/Hash
requirements and callback consistency.

Boxing or adapting an interface never adds comparison capabilities. For example,
if Color implements PartialEq and Read, Color values can compare, but values
erased to Read cannot compare unless Read's interface value type itself has an
applicable PartialEq implementation. Adding PartialEq as a parent is not an
erased comparison contract: Kagari's `other: Self` remains subject to dynamic
compatibility checking.

The six collection interfaces have no receiver-comparison forwarding
implementations. They retain their Debug implementations and the explicit
[content helpers](collection-access.md#content-protocols-and-helpers), including
their element/key bounds and cross-implementation behavior. Consequently,
`Vec<i32>` equality remains available, while `List<i32>` equality is rejected under
the library declarations. Interface-level content PartialEq and
source-authored interface impl targets are separate future API decisions.

The reference model is Rust's [PartialEq](https://doc.rust-lang.org/std/cmp/trait.PartialEq.html)
and [conditional Box comparison](https://doc.rust-lang.org/std/boxed/struct.Box.html):
wrapping a value does not supply a missing comparison implementation. Keep
Kagari's current same-type comparison scope; Rust's heterogeneous `PartialEq<Rhs>`,
borrowing and ownership model are not added by this decision. Rust can use
PartialEq with a fixed Rhs in a trait object; that does not make Kagari's
unresolved `other: Self` dynamically compatible.

### Identity requires statically known object operands

`===` and `!==` require both operands to have statically known identity-bearing
object types: ordinary Struct (including Std collections), managed Native object or Array.
Different concrete object types may be compared without a common interface,
boxing or PartialEq selection. The result tests the same underlying object;
distinct objects compare unequal. `!==` negates that result. Neither operator
is overloadable or invokes user comparison code.

For two values of an opaque `native struct Token;`, `a === b` tests whether they
refer to the same native object. For two values of `host struct Player;`,
the same expression is a type error: a registry handle does not expose script
object identity. `!==` has the same operand rule.

Reject either operator at compile time if either operand is a trait interface,
a value type, a function/closure or a bare generic parameter whose object category
is unknown. A PartialEq/Eq bound does not prove object identity. An object shape
such as `Vec<T>` is eligible even when T is generic or an interface: eligibility
concerns the operand itself, not the categories of its members.

Illustrative operand types and checking results:

```text
Item === Item          // Allowed; neither needs PartialEq.
Vec<T> === Vec<T>      // Allowed; the container has identity.
T === T                // Rejected; T's object category is unknown.
Item === Read          // Rejected; one operand is an interface.
Read === Read          // Rejected, even if both hide the same Item.
Color === Color        // Rejected; enum values have no object identity.
```

Interface construction/upcasting preserves sharing and underlying object
identity, but does not permit identity operators through an interface-typed
expression. There is no interface-wrapper identity or hidden-value identity
trap in the operator contract. A checked explicit downcast to an object
type can make identity comparison legal without copying the object; a downcast
to a value type cannot. This is the required semantic interaction, not a claim
that source downcast syntax/APIs are implemented. Downcast failure must be
handled through its own checked contract. Generic interface infrastructure can
use subscription handles, node IDs or explicit keys when the concrete type is
unknown; no universal identity API is introduced.

Both operands still evaluate left to right exactly once. Identity remains stable
through mutation and GC relocation; invalid, foreign or stale handles remain
errors rather than unequal objects. Preserve roots, owner/generation checks,
selected comparison generations, cancellation and cleanup. Source checking and
independent executable validation must agree on both operators' eligibility;
backends consume checked facts rather than rediscovering comparison policy.

## Equality and hashing

Runnable coverage is provided by [standard-traits.kgr](../../examples/syntax/standard-traits.kgr)
and the standard-protocol integration tests.

### One implementation selection rule

For a given concrete type, select its applicable explicit implementation or its
eligible builtin/library implementation. Missing evidence is a static error.
User Structs and enums have no automatic comparison implementation. Operators,
method calls, generic code and containers use the same selected implementation;
imports cannot silently change it. Assignment and copying retain their existing
semantics regardless of custom equality.

### Operators and defaults

`==` calls the type's PartialEq comparison; `!=` negates that result. Eq extends
PartialEq without adding a method: it promises an equivalence relation, including
reflexivity, symmetry and transitivity. Eq does not mean field equality or
immutability. `.eq()` and generic comparisons use the same implementation as `==`.

`===` and `!==` use stable runtime-owned object identity and cannot be overridden.
Their [static operand rule](#identity-requires-statically-known-object-operands)
rejects interface, value and unknown generic operands. Identity is independent of
PartialEq and remains stable through mutation and GC relocation.

| Type | Supplied comparison | Supplied hash | Implementation owner |
| --- | --- | --- | --- |
| User Struct / enum | None | None | Explicit implementation under package orphan rules |
| Tuple | Conditional corresponding members | Conditional member hashes | Builtin |
| Core Option / Result / Ordering / Bound / ControlFlow | Conditional variant/member comparison | Conditional variant/member hashes | Core library |
| Array | Conditional ordered contents, PartialEq only | None | Core Script |
| Vec / HashMap / HashSet | Conditional content PartialEq and Eq | None | Std Script |
| VecDeque | Ordered contents, conditional PartialEq and Eq | None | Std Script |
| Unit / bool / char / integers / String | Value | Value | Builtin |
| Float | IEEE comparison, PartialEq only | None | Builtin |

The six collection interfaces provide [conditional Debug](collection-access.md#conversion-and-dispatch),
without PartialEq/Eq/Hash.
Concrete collection bounds and cross-implementation helpers are specified in
[collection content protocols](collection-access.md#content-protocols-and-helpers).
Other interfaces, Host handles and function values gain no automatic equality
or hashing; this does not open host equality implementations.

### Explicit Struct and enum implementations

Struct and user enum declarations permit the same explicit implementations.
The [package orphan rule](traits.md#coherence-guidance) prevents an unrelated
downstream package from adding equality for a foreign type. Sibling modules of
the type’s package share ownership; overlapping impls still conflict. Generic implementations are selected for each
concrete instantiation under their declared bounds:


| Explicit implementations | `==` / `.eq()` | Eq and Hash eligibility |
| --- | --- | --- |
| None | Not comparable | Not a key |
| Hash only | Not comparable | Can call `.hash()`, not a key |
| PartialEq only | Custom comparison | No implicit Eq or Hash; not a key |
| PartialEq and Hash | Custom comparison | Can call `.hash()`, no Eq, not a key |
| PartialEq and Eq | Custom comparison | Explicit Eq, no implicit Hash; not a key |
| PartialEq, Eq and Hash | Custom comparison | Explicit Eq and custom Hash; key eligible |

Eq requires PartialEq under the same assumptions. Hash is independent of both.
For example, a wrapper may implement Hash for `T: Hash` and Eq for `T: Eq` when
it also implements PartialEq for `T: PartialEq`. Only instantiations satisfying
both Eq and Hash qualify as HashMap keys or HashSet elements. Wherever comparison
and hashing are both available, equal values must hash alike.

A handwritten enum comparison defines the entire comparison, including whether
different variants are equal. Its custom hash must agree; the runtime does not
prepend a variant tag or perform a variant inequality check before calling it.
A handwritten implementation is checked under its declared bounds, without an
automatic requirement that every payload implement the same protocol.

Custom comparison does not change GC ownership, shallow copies or identity
operators. Ordinary Struct `===` remains identity comparison even when `==` is customized;
enum values do not gain `===` by implementing comparison.

### Member composition

Default Tuple comparison applies `==` to corresponding members, left to right,
stopping at the first unequal member. Conditional core enum comparison first checks the
variant, then compares that variant's payload members in declaration order in
the same way. A payload-free variant equals the same variant of the same
concrete enum type. Different concrete types are not made comparable by this
rule. The members' selected implementations may be builtin or user-defined;
there is no separate equality rule for composites containing custom members.

Default hashing combines member hashes in the same member order, and enum
hashing also includes enum and variant identity. A Tuple or eligible core enum
implements PartialEq, Eq or Hash only when all member types support the
corresponding protocol. This checks every enum variant, not only the currently
constructed variant. Core Option, Result, Ordering, Bound and ControlFlow follow these rules.
A handwritten enum override may ignore members. Floats retain PartialEq
without Eq or Hash when nested in a composite.

For example, Option composes explicit member comparison:

```kagari
struct Point { val x: i32, val y: i32 }
impl PartialEq for Point {
    fn eq(self, other: Self) -> bool {
        self.x == other.x && self.y == other.y
    }
}
impl Eq for Point {}

fn compare() -> bool {
    val a = Point { x: 1, y: 2 };
    val b = Point { x: 1, y: 2 };
    // Both composite comparisons use Point's custom comparison.
    (a, 7) == (b, 7) && Some(a) == Some(b)
}
```

`compare()` returns true; `a === b` would be false. Point has no Hash here, so
neither `(Point, i32)` nor `Option<Point>` is eligible as a hash key. Adding a matching
Point Hash implementation makes both eligible through default composition.

An explicit enum override can instead ignore its variants:

```kagari
enum Identifier { Local(i32), Remote(i32) }
fn number(value: Identifier) -> i32 {
    match value {
        Identifier::Local(id) => id,
        Identifier::Remote(id) => id,
    }
}
impl PartialEq for Identifier {
    fn eq(self, other: Self) -> bool { number(self) == number(other) }
}
impl Eq for Identifier {}
impl Hash for Identifier {
    fn hash(self) -> i64 { number(self).hash() }
}
```

Local(42) and Remote(42) now compare equal and hash equally, including inside a
Tuple, Option or a Set. Without these implementations Identifier cannot compare
or hash. The custom hash does not include the variant.

### Derived comparison and hashing

**[Built-in derive](syntax.md#built-in-derive).**
These [explicit implementations](traits.md#derived-implementations) use
member composition. Derived `PartialEq` compares fields in declaration order,
reading the left and right values immediately before each comparison. A
mismatch skips all later reads. For `PlayerKey`, the body acts like
`self.server == other.server && self.id == other.id`. Even a comparison of
an object with itself runs the member comparisons. An empty struct compares
equal. Enum tags must match before comparing the active payload. Two values
of the same unit variant compare equal.

Derived `Hash` reads and hashes each field once in declaration order and
combines the results, using the empty sequence for an empty struct. Enum
hashes include symbolic enum and variant identity and only the active payload.
For either method an earlier callback may mutate a later field through an
alias. A trap stops evaluation and preserves completed effects. Recursive
values follow ordinary call depth and cancellation rules without cycle detection.

The [equal-key law](#hash-containers-and-user-obligations) still applies.
For example, if a handwritten comparison ignores `server` but the generated
hash includes it, equal keys may end up in different buckets. The linter
warns by default when a derived `Hash` overlaps a handwritten `PartialEq`
in the package. Derive both or implement both consistently. Standalone
`Hash` receives no such warning.

### Execution paths

Identity operators and builtin scalar operations retain direct execution paths; String
uses builtin content operations. Composites use their members' selected paths,
calling user implementations only where required. Compilation/linking can select
these paths for concrete instances, including monomorphized generic code. These
are execution choices, not different observable equality contracts. A fast path
for an explicit comparison or hash must respect the selected implementation,
specified member order and failure behavior. `===` never invokes a user callback.

### Hash containers and user obligations

`HashMap` keys and `HashSet` elements require `Eq + Hash`; map values do not.
The `Map` and `Set` interfaces do not impose those bounds on other implementations.
Membership uses the selected `Hash` and `PartialEq` implementations under `Eq`.
A hash collision does not prove equality, and distinct objects may be equal.
Inserting an equal map key replaces the value but keeps the original key.
An equal set element leaves the original member in place.
The [stored protocols](collection-access.md#stored-key-protocols-across-reload)
retain their checked selection relationships. Each call selects the current
implementation. Publication neither reindexes tables nor pins old callbacks.

The number and order of `hash` and `eq` calls during a probe are unspecified.
So are the choice of candidates, which operand receives `eq`, and whether
identical objects skip comparison. Tables may cache hashes or recompute them,
including when rebuilding an index. For example, if unequal keys `a` and `b`
collide, a lookup with a distinct key equal to `b` finds `b` if it completes
normally. It need not compare against `a` first, even if `a` was inserted first.
These choices do not change explicit comparisons or the separate rules for
[interface content helpers](collection-access.md#content-protocols-and-helpers).

Users implementing these protocols must ensure:

- Equal values have equal hashes: `a == b` implies `a.hash() == b.hash()`.
  The converse is not required; hash collisions are valid.
- Eq comparison is an equivalence relation. Comparison and hashing are
  consistent while the state they depend on is unchanged.
- While a key belongs to a container, the state determining its equality and
  hash remains stable, including state reached through aliases or external
  dependencies and hot updates to Hash/Eq bodies or their helpers. Unrelated fields
  may still change.
- Comparison/hash callbacks do not mutate the participating key state or the
  container currently performing the operation.

The language does not prove these semantic properties, freeze keys, deep-copy
keys, observe all mutations or automatically reindex containers. Violations are
user logic errors: lookups/removals may miss entries and logical duplicates may
appear. They must not compromise engine memory safety, GC, host-borrow safety or
runtime integrity. No
guarantee is made that every violation is detected or produces a diagnostic.
Dangerous mutation reentry into the active container must be rejected with a
trap; this is an engine integrity check, not general key-stability enforcement.

To change equality-relevant state, remove the key from every affected container
before changing it, then reinsert it. This also applies to composite keys that
refer to that object. Hash codes are runtime lookup aids, not unique IDs,
cryptographic hashes or persistent fingerprints.

For example, an author may explicitly give `User { var id: i32 }` identity
equality and a consistent hash. Changing `id` then does not affect membership,
and a different User with the same id
is a different key. With custom equality and hashing based on `id`, separately
allocated Users with the same id are equal keys; changing id while stored
violates the container contract. In either case `===` distinguishes the objects.

### Callback failure boundary

The receiver and argument expressions of a table operation still evaluate once,
left to right. Key callbacks run before the pending insertion, update or removal
commits. The effects and traps of callbacks that run remain observable. A trap
propagates without committing the edit, and completed effects elsewhere are not
rolled back.

During key callbacks, nested reads are allowed. An attempted write to the active
table traps, even an overwrite through an alias. The table and participating
values stay rooted across callbacks; no storage borrow may span arbitrary script
execution. Each probe releases its guard and temporary roots on every exit,
including traps, cancellation and stack exhaustion, without releasing an outer
probe's guard.

User callbacks follow ordinary linked calls, cooperative cancellation and GC
safepoints; JIT-ineligible paths use the interpreter.


## Value struct snapshots

A [value struct](syntax.md#value-structs) has no identity. Both `===`
and `!==` are errors, even for a boxed or empty value. An ordinary
all-`val` struct still has identity. Neither form implicitly supplies
PartialEq, Eq or Hash. Both support opaque automatic Debug (`Name { .. }`)
when no applicable handwritten or derived method takes precedence.
Existing implementation selection and
[derive obligations](traits.md#derived-implementations) apply.

Bindings, reads, assignments, arguments, returns, iteration, patterns
and aggregate construction take shallow snapshots without user code.
A later replacement cannot change an earlier snapshot. A copied array
field still refers to the same array, so `view.data[0] = 7` is legal
even though `view.data = other` is forbidden. Array repeats evaluate
once and share those edges. Rebinding a key leaves its inserted value
intact. Referents retain the [key stability obligations](#hash-containers-and-user-obligations).
Closures capture immutable values or shared mutable cells as usual.
Suspension preserves evaluated snapshots and the selection of a pending call.

A writable binding, static, ordinary field, array element or authorized
setter can receive a whole replacement. Even a mutable binding grants
no field write. For nested changes construct each enclosing value.
A receiver evaluates before arguments. Start each example with `p`
at (10, 3), let `f()` replace it with (40, 7) and yield 2, and let
`shifted(dx)` add dx to x and preserve y.

* `p = p.shifted(f())` produces (12, 3) from the earlier receiver.
* `p = Point { x: f(), ..p }` produces (2, 7) from the later base.

A projected assignment through a value slot resolves that slot at
commit. If `swap()` rebinds a value wrapper from Vec A to Vec B,
`s.set(0, swap())` acts on A and `s.items[0] = swap()` on B.
With a matching `IndexSet` implementation, `s[0] = swap()` also acts on B.
An Index getter alone cannot replace an element. A getter used to
obtain an object captures that object during target evaluation.
In `a[index()] = a[index()].shifted(delta())` each written index runs
once. A failing RHS read skips delta. Recheck the destination at commit.
A Vec setter uses its current guard, length and backing after argument
effects. Failure before publication leaves completed effects intact.

## Evaluation and assignment

Operands, receivers, arguments, and dynamic indexes evaluate left to right,
exactly once. Short-circuit operators evaluate only the selected operand.

For `root()[index()].field += rhs()` with a builtin array subscript,
projected-location evaluation is:

1. Evaluate the root and indexes and retain a location description.
2. Evaluate the right-hand side.
3. Validate the location and read its current value.
4. Compute and validate the replacement, including overflow and resource checks.
5. Commit one modification.

Plain assignment follows the same order without reading the old destination
value. Intermediate builtin projections are read from the current location
at commit, not pinned before the RHS. If RHS execution removes that
location, the final write fails and completed RHS effects remain visible.
A direct Host field set does not call its getter; intermediate Host field reads
can return ordinary managed objects or independent Host handles. A mutation of a
returned object does not copy it back into the Host field. No mutable Host loan
for the write spans RHS execution. A direct Host field write requires a writable
handle and installed setter; neither compound assignment nor tuple writeback
through a Host field is supported. See [Host interop](host-interop.md#kagari-side-semantics).

Arithmetic compound forms are `+=`, `-=`, `*=`, `/=` and `%=` with matching
numeric operands. Bitwise forms are `&=`, `|=` and `^=` with matching integer
operands; `<<=` and `>>=` accept an integer count of any width.

The root of a mutable object location retains the identity evaluated before
the RHS; rebinding the root variable does not retarget it. Captured array
positions are applied to the current contents after the RHS, so replacing an
intermediate array element changes which current field is modified. A local
scalar or tuple slot is read after the RHS. Updating a tuple member constructs
a new tuple and requires a writable enclosing slot. Modifying a mutable object
referenced by a tuple does not replace the tuple.

### Protocol subscripts

For `a[key()] = rhs()` or `a[key()] += rhs()`, evaluate the root, key and RHS
once each, in that order. Retain the root and key, not an element address,
storage borrow or lookup result. Resolve the current destination after the RHS.
The [selected methods](builtins.md#indexing-protocols) are ordinary calls:

- **Whole replacement:** `=` calls `index_set` once without calling `index`.
  For example, a `HashMap` can insert a missing key.
- **Compound assignment:** call `index` once, compute with the current numeric
  rules, then call `index_set` once. If the value starts at 1 and the RHS
  stores 10 at that key and returns 2, `+=` stores 12. A missing map key
  traps on the read rather than inserting it.
- **Tuple reconstruction:** `a[k][0] = rhs()` for a tuple element needs the
  enclosing `index` read even for `=`. Read once after the RHS, preserve the
  current siblings and pass the rebuilt tuple to `index_set` once.
- **Shared object:** in `a[k].field = rhs()` an intermediate `Index` getter
  runs once **before** the RHS. Its result becomes the object root, even if
  the RHS replaces the entry. Only the field is written; no container setter
  is required or called.

A failed target evaluation skips the RHS. A failed RHS, required read or
arithmetic operation skips the setter. Each call checks its own access and
current storage; a successful read does not reserve a slot for a later write.
Completed effects survive traps, including effects inside a failing method.

### Static roots

Reading a static is effectful: it may invoke its fixed initializer, allocate,
reenter or fail. An unused read still executes, and a read in an untaken branch
must not be hoisted into execution. See [lazy activation](module-activation.md#lazy-static-activation).

Both `S = rhs()` and `S += rhs()` first access S to ensure initialization.
If initialization fails, skip the RHS. Plain assignment stores the RHS result.
A direct compound assignment reads the current cell after the RHS completes,
just like a local slot. If S starts at 1 and `rhs()` writes 10 to S and returns
2, `S += rhs()` commits 12. If the RHS traps after writing 10, or the final
arithmetic fails, the cell keeps 10.

For a static tuple, initialize the cell before indexes and RHS. Read
its current contents when resolving the place, as for a local tuple.
For a built-in tuple update this happens after the RHS. Reconstruct
the tuple with its current siblings. If `S` starts at `(1, 2)` and
`rhs()` writes `(10, 30)` to S and returns `2`, then `S[0] = rhs()`
commits `(2, 30)` and `S[0] += rhs()` commits `(12, 30)`.

A user `Index` getter returning a shared object starts a new root.
For `S[0][install()][key()].value = rhs()`, suppose `S[0]` holds an
array of bags. Read the current tuple after `install()` selects the
array index, then select the bag, evaluate `key()` and call its getter
once before the RHS. The write still targets the returned object
if the RHS replaces S or the bag's item.

For `S.values[index()] += rhs()`, capture S's object root first, evaluate the index
once, then evaluate the RHS once. Only afterward resolve intermediate projections,
check bounds, read the current destination value and commit. Rebinding S during
index/RHS evaluation does not retarget the captured root. Replacing that root's
`values` field does change the array used at commit: intermediate objects are not
prematurely captured. A bounds failure therefore occurs after RHS effects, which
remain visible. Initializer execution and access retry never repeat index/RHS
computation or hold a storage borrow across callbacks.

## Struct update construction

For `Player { health: record(200), ..make_player() }`, evaluate record first, then
make_player once and in full, then read only omitted members from its result and
construct the new Player. The base expression still executes when no member is
inherited. Reads are not hoisted before explicit/base effects: another alias may
change a member before it is copied. Explicit values remain rooted across base
calls, collection and synchronous host reentry. Traps, cancellation and early
returns retain completed effects and release existing temporary/frame roots.

Only an ordinary struct result has fresh outer identity. Both forms have independent scalar slots. Referenced fields,
such as an items collection, retain shared identity: changing the new player's
health does not alter the base's health, while mutating their shared items is
visible through either alias. The base remains usable. There is no implicit Clone,
deep copy, move or in-place update. All-field access and exact nominal/generic
eligibility are checked by [struct update typing](syntax.md#struct-update-expressions).
This follows Rust 1.90's terminal-base, visibility and operand-order contracts but
not its move/partial-invalidation ownership model.

## Acceptance examples

- Mutating `b` after `val b = a` changes the object observed through `a`.
- Separately allocated objects have unequal identity; `==` requires PartialEq.
- Core enum values compare by variant and selected member implementations; user enums require explicit comparison.
- A shallow copy has new container identity but shares referenced elements.
- Structural mutation through an alias commits; the old cursor traps on its next read.
- A compound assignment evaluates its root, indexes and RHS once, then reads
  the current destination. A failed RHS, invalidated location or checked
  overflow prevents the final write. Completed effects remain visible.

Iterator terminals retain source values without blocking structural writes.
Std cursors check structural revisions before reading again, including a read
that would report exhaustion.
See [the iteration contract](builtins.md#iteration-protocols) for invalidation,
short circuit, replacements and custom iterator policy.

Callbacks run on ordinary script frames with their arguments and accumulator
registered as execution roots. Completed callback side effects survive later
failure. Short-circuit operations consume the decisive item and leave subsequent
items available through the same iterator and its aliases.

`None` from Vec pop/remove or Map remove, and `false` from Set remove,
indicate normal absence. Guard conflicts and execution failures trap instead.
A failure after an edit commits does not undo it. For example, Vec removal
retains the removed value, shifts the suffix and updates length and revision
before constructing `Some(value)`. A result allocation failure at that point
is not a missed removal.

Array element and Struct field-slot replacement return `Result<(), RuntimeError>`.
Invalid payloads, slots, layouts and write permissions fail before assignment.
They preserve execution-rejection categories instead of collapsing failure into
`None`. Reflective writes translate ordinary script errors to reflective-write
errors, but retain engine-fault categories. An internal struct storage/layout
inconsistency quarantines the runtime; it is not an ordinary script error.

Array replacement bounds failures have runtime category `IndexOutOfBounds`
(`KG_RUNTIME_INDEX_OUT_OF_BOUNDS`). The VM maps that category directly to its
index trap; it does not infer a cause by rereading array length after a failed
write. Earlier payload/handle/execution rejections keep their own categories.
Reflective writes continue to expose ordinary bounds failures as reflective-write
errors; embedding classifies them as script failures rather than engine faults.

## Fixed-width bitwise operations

Integer `&`, `|`, `^` and `!` operate on the operand's declared width. Binary
bitwise operands have the same type. `<<` and `>>` accept any integer count
and return the left operand's type. A negative signed count traps before any
narrowing. For a nonnegative count and left operand width W, the effective
count is `count & (W - 1)`. For example, `1u8 << 8` yields `1u8` and
`1u8 << 9u64` yields `2u8`. Left shift discards high bits. Signed right shift
extends the sign and unsigned right shift fills with zero. The same rules
apply to required constants and in both integer overflow modes.

Precedence, from tight to loose, is arithmetic, shifts, `&`, `^`, `|`, comparison,
equality, `&&`, `||`. The shift characters must be adjacent; nested generic
closing brackets continue to parse independently. `%=` and bitwise compound
assignments use the existing evaluate-location, evaluate-RHS, read, check, commit
sequence. Invalid shifts do not commit a target change.

Operator traits `BitAnd`, `BitOr`, `BitXor`, `Shl`, `Shr` and `Not` use ordinary
static dispatch. User implementations may choose an associated Output type.
Compound assignment remains restricted to primitive operations.

## Explicit integer arithmetic

Resolve the [script build setting](toolchain-tools.md#script-integer-overflow)
before optimizing. Development and default SDK builds check overflow.
Release scripts wrap by default. An explicit override wins. The Rust host
profile, optimizer level, backend and choice to fold a runtime expression
cannot change the result. One policy applies to the entire executable graph.

| Runtime operation | Checks on | Checks off |
| --- | --- | --- |
| Integer `+`, `-`, `*`, signed negation and corresponding compound assignments | Trap on overflow before committing the result | Wrap modulo 2^width in the declared signedness |
| Integer division and remainder | Trap on a zero divisor and signed MIN with -1 | Same |
| Shift counts, conversions, array indices, allocation sizes and runtime limits | Keep their specified validation | Same |

For example, if an i32 balance equals 2147483647 and `amount()` returns
one, `balance += amount()` evaluates the call once. A checked trap preserves
the old balance and the call's effects. Wrapping commits -2147483648.
An explicit `checked_add` on the original value returns `None` in both modes.
Literal diagnostics and required constants stay checked, including constants
in unused declarations. A lazy static initializer executes under the script
policy. An index computed by wrapping arithmetic still needs an in-bounds
result at its full width.

Integer `min` and `max` select the smaller and larger operand respectively.
`clamp(min, max)` returns the nearest value in the inclusive interval and
raises `ScriptTrap` for `min > max`. Signed `abs()` negates a negative receiver
under the script policy. The minimum signed value traps in checked mode and
returns itself in wrapping mode. Signed `checked_abs()` returns `None` at
that minimum and `Some(magnitude)` otherwise, under both policies.

Explicit arithmetic policy methods are independent of the profile. The exact signatures and finite
inventory are in [builtins](builtins.md#numeric-scalar-methods).

- `wrapping_add`, `wrapping_sub` and `wrapping_mul` compute modulo 2^width and
  interpret the result at the receiver's signedness.
- `checked_add`, `checked_sub`, `checked_mul`, `checked_div` and `checked_rem`
  return `Some(result)` when representable and `None` on arithmetic failure.
  Division truncates toward zero; a nonzero remainder has the receiver's sign.
  Zero divisors and signed MIN / -1 or MIN % -1 return `None`, even though the
  mathematical remainder in the last case is zero.
- `overflowing_add`, `overflowing_sub` and `overflowing_mul` return the wrapped
  result and an arithmetic overflow flag. For signed receivers this flag is not
  an unsigned carry or borrow flag.
- `saturating_add`, `saturating_sub` and `saturating_mul` clamp the mathematical
  result to the receiver's range; unsigned subtraction bottoms at zero.
- `checked_pow`, `wrapping_pow` and `saturating_pow` take a `u32` exponent and
  return 1 for exponent zero, including `0^0`. Otherwise checked power returns
  `None` on overflow, wrapping power computes modulo 2^width, and saturating
  power clamps the mathematical result (toward MIN for negative overflow).
- Unsigned `wrapping_add_signed` adds a signed offset of the corresponding width
  and returns an unsigned result modulo 2^width. It is not installed on signed
  receivers.
- `rotate_left` and `rotate_right` circularly rotate the fixed-width bit pattern.
  Their `u32` count is reduced modulo the receiver's bit width; zero and multiples
  of the width leave it unchanged. Signed results reinterpret the rotated bits
  at the original signedness. [Ordinary shifts](#fixed-width-bitwise-operations)
  also reduce nonnegative counts modulo the width and discard shifted-out bits.

Receiver and arguments must match the declared types exactly and are evaluated
once, left to right. These policies replace only the selected arithmetic failure
outcome; runtime and allocation errors still propagate. Wrong arity, width or
signedness is rejected by source checking or executable/native contract validation,
not silently converted. Explicit casts retain the rules below.

## Floating-point utilities and math

The [numeric API](builtins.md#numeric-scalar-methods) separates `core::num` float
utilities from optional `std::math::FloatMath` extension methods. Both use exact,
width-matched Native scalar bindings:
`f32` operations do not widen to `f64` and narrow again. Arguments must have the
declared types and are evaluated once, left to right. The
[finite API inventory](builtins.md#numeric-scalar-methods) includes utilities,
classification, bit reinterpretation and bounded extended math, not every Rust
float method. Numeric domain errors, overflow and underflow return ordinary float
results rather than arithmetic traps or host panics, except for invalid `clamp`
bounds as specified below. Other runtime errors still propagate.

### Utilities, bounds and exact bits

- `abs` makes negative zero positive and either infinity positive; NaN stays NaN.
- `sqrt` returns the **correctly rounded** square root at the receiver's width.
  Negative nonzero inputs, including negative infinity, return NaN; positive
  infinity remains positive infinity and negative zero remains negative zero.
- `floor` rounds toward negative infinity, `ceil` toward positive infinity,
  `round` to the nearest integral float with halfway cases away from zero, and
  `trunc` toward zero. Signed zeros and infinities are retained; NaN stays NaN.
  These return floats, not integer conversions.
- `fract` follows the matching Rust primitive's `self - self.trunc()`: negative
  nonintegral inputs have negative fractions, infinities return NaN, and zero
  signs follow the subtraction rather than a separate sign-preservation rule.
- `min` and `max` ignore one NaN and return the other operand; two NaNs return
  NaN. Equal positive and negative zero operands may return either sign.
  Infinities compare normally. These are not total-order operations and do not
  give floats `Ord`.
- `clamp(min, max)` validates both bounds **even when the receiver is NaN**.
  Either NaN bound or `min > max` produces Kagari `ScriptTrap`, never a Rust panic.
  Infinite bounds and equal opposite-signed zero bounds are legal. With valid
  bounds a NaN receiver returns NaN, an out-of-range value returns its bound, and
  an in-range receiver is retained, including its zero sign. Replacing this with
  a `max`/`min` composition changes the contract.
- `is_nan` recognizes quiet and signaling NaN patterns; `is_infinite` recognizes
  either infinity; `is_finite` includes subnormals and both signed zeros.
- `to_bits` and static `from_bits` reinterpret IEEE 754 bits, never perform `as`
  conversion. `f32::from_bits(bits).to_bits()` with `u32` bits and the analogous
  `f64`/`u64` round trip preserve every bit, including zero signs, subnormals,
  infinities and quiet/signaling NaN signs and payloads. Every input bit pattern
  is accepted. There is no signaling-NaN exception mode.

Bit-exact transport is not a promise about subsequent arithmetic, casts,
formatting or math. In particular, arithmetic/math NaN signs and payloads are not
specified, even when an input was constructed with `from_bits`.

### Extended math domains and powers

Angles are radians. `sin` and `tan` preserve signed zero, `cos` of either zero
is 1, and all three return NaN for infinite or NaN inputs. Near an approximate
tangent pole, no exact pole or particular infinity is promised. `asin` and `acos`
accept [-1, 1] and return NaN outside it; `asin` preserves signed zero, while
`acos(1)` is positive zero. `atan` accepts all finite inputs, preserves signed
zero and maps infinities to the corresponding signed pi/2. Nonzero angles remain
subject to the precision boundary below.

`y.atan2(x)` is the four-quadrant angle in [-pi, pi], not `atan(y / x)`.
The receiver is y and the argument is x. Zero y with positive x returns y's zero
sign; with negative x it yields pi with y's sign. This includes signed-zero x:
`atan2(+0, -0)` yields +pi and `atan2(-0, -0)` yields -pi, whereas positive-zero x
returns y's signed zero. Nonzero y with either zero x, or infinite y with finite x,
yields pi/2 with y's sign. Finite y with positive infinite x returns y-signed zero;
with negative infinite x it yields y-signed pi. Both infinite coordinates yield
y-signed pi/4 for positive x or y-signed 3*pi/4 for negative x. Either NaN returns NaN.

`exp` of either zero is 1; positive infinity returns positive infinity and negative
infinity returns positive zero. Finite results may overflow to infinity or underflow
to a positive subnormal or zero. `ln(1)` is positive zero, either signed zero yields
negative infinity, negative inputs yield NaN, and positive infinity remains positive
infinity. NaN inputs to either method return NaN.

`powf(exponent: F)` uses a same-width floating exponent. Explicit library guards
return 1 for either signed zero exponent with **every** base, and for base 1 with
**every** exponent, including quiet and signaling NaNs. These guards run before
NaN handling; otherwise a NaN operand returns a quiet NaN of unspecified sign and
payload. Remaining inputs use the matching Rust `powf` operation:

- A finite negative nonzero base with a finite noninteger exponent returns NaN.
  A finite integer exponent produces a negative result exactly when it is odd.
- For nonzero exponents, zero bases return zero for positive exponents and infinity
  for negative exponents. Negative zero has a negative result only for finite odd
  integer exponents. Infinite bases have the same sign rule, with infinite magnitude
  for positive exponents and zero magnitude for negative exponents; a noninteger
  exponent does not make negative infinity a domain NaN.
- With either infinite exponent, absolute base 1 returns 1, including base -1.
  Positive infinite exponent gives positive zero for absolute base below 1 and
  positive infinity above 1; negative infinite exponent reverses those results.

`powi(exponent: i32)` accepts the entire exact `i32` range without converting it
to float. Exponent zero returns 1 even for quiet/signaling NaNs, zero and infinities;
a NaN base with nonzero exponent returns a quiet NaN. Base 1 always returns exactly
1; base -1 returns exactly -1 for odd exponents and 1 for even exponents. For other
non-NaN bases, the library computes the matching Rust `powi` magnitude on the
absolute base and restores a negative base's sign exactly when the original `i32`
exponent is odd. This preserves parity at `i32` extrema even where a direct host
signed-base operation would lose it; it is not a promise to match direct Rust
`powi` for every input.

Negative finite bases are valid for every integer exponent. For nonzero exponents,
zero bases yield zero for positive exponents and infinity for negative exponents;
infinite bases yield infinity for positive exponents and zero for negative
exponents. A negative base gives a negative result exactly for odd exponents,
including signed zero/infinity results. Finite power results may overflow to
infinity or underflow to subnormals or zero; negative exponents compute reciprocal
powers without trapping. `powi` and `powf` need not round identically even for
integer-valued exponents. Neither is replaced with `exp(exponent * ln(base))`.

### Other extended math

`value.log(base)` returns NaN for a negative value, a nonpositive base or base 1.
Otherwise it computes `value.ln() / base.ln()` at the declared width, including
NaN and positive infinity inputs (an infinite base is not rejected). For either
signed zero value and a finite valid base, the result is negative infinity for
base greater than 1 and positive infinity for base less than 1.

`value.lerp(target, t)` returns `value` exactly if `t` is either signed zero and
`target` exactly if `t` is 1, even if the other endpoint is NaN or infinite.
Otherwise it evaluates `value + (target - value) * t` at the declared width,
without clamping `t` or introducing fused multiply-add. `signum` returns -1 or 1
according to the input sign, including signed zero and infinity, and NaN for NaN.
Other operations follow the matching-width host float functions and the precision
boundary below.

### Precision and implementation references

The correctly rounded `sqrt` guarantee is stronger than the contract for extended
trigonometric, exponential, logarithmic and power methods. Extended-math precision
is unspecified and may vary with platform, Rust version or even between invocations
in one execution. There is no universal ULP bound, cross-platform bit identity or
bit-identical repeated approximate result guarantee. Tests at finite reference
points require justified, width-specific tolerances; matching the same host's Rust
result alone is not an independent accuracy proof. No fast-math, reassociation or
implicit fused multiply-add is introduced.

Primary semantic references consulted on 2026-10-21 are pinned to Rust **1.90.0**;
that version is a reference, not a toolchain requirement:

- Rust core [signed integers](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/core/src/num/int_macros.rs)
  and [unsigned integers](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/core/src/num/uint_macros.rs):
  explicit overflow policies and rotations. Kagari owns its width-aware kernels,
  Option/tuple storage and script build settings.
- Rust core [f32](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/core/src/num/f32.rs)
  and [f64](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/core/src/num/f64.rs):
  classification, bit reinterpretation and NaN-ignoring bounds operations. Kagari
  validates invalid clamp bounds into `ScriptTrap` instead of a Rust panic.
- Rust std [f32](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/std/src/num/f32.rs)
  and [f64](https://raw.githubusercontent.com/rust-lang/rust/1.90.0/library/std/src/num/f64.rs):
  width-specific intrinsic/platform math and the sqrt/extended-precision distinction.
  Kagari's power guards and exact integer-parity restoration adapt host exceptional
  behavior; ordinary magnitude precision remains Rust-dependent.

These native method calls are not added to compile-time evaluation. Existing scalar
const operations and casts are unchanged. The Std math module constants are
ordinary scalar declarations, not native associated constants.

## Explicit numeric conversions

There are no implicit integer-width, signedness, or integer/float conversions.
`as` is an explicit numeric cast, evaluated once. It binds tighter than
multiplication and looser than unary operators. Parenthesize the cast before `<`
or `<<` when the tokens would otherwise begin generic type arguments.

- Integer to integer: widening sign-extends signed sources and zero-extends
  unsigned sources; narrowing preserves the low destination bits; equal-width
  signedness changes reinterpret the same bits.
- Integer to float: round to the nearest representable value, ties to even.
- Float to integer: truncate toward zero, saturate to the destination range,
  and convert NaN to zero. Infinite values saturate too.
- Float to float: f32 widens exactly to f64; f64 narrows to f32 using the host's
  Rust cast behavior. This does not promise cross-platform NaN payload identity.
- Bool to integer: false becomes zero and true becomes one. Other boolean casts,
  object casts and user-defined `as` hooks are unsupported.

The language's `From<S>` contract supports error conversion by `Result ?`,
including identity and lossless primitive cases. The library's [`Into` and `TryInto`
blanket impls](builtins.md#conversion-protocols) forward to `From` and `TryFrom`;
they do not change cast semantics or the destination's associated error.
FromStr and primitive parsing are also foundation contracts; see the
[foundation inventory](builtins.md#foundation-trait-inventory). They do not imply restoring
the whole parsing/helper catalog. Const numeric casts share runtime conversion
semantics; trait calls remain outside scalar const-safe evaluation.

See [numeric conversions](../../examples/syntax/numeric-conversions.kgr).

## Repeat arrays and bulk replacement

`[value; count]` constructs a fresh builtin `[T]` array whose length remains fixed.
Length is not a type argument; rebinding a `var` to another array changes only that
slot. Existing aliases retain the original object and length.
Evaluate `value`, then the `u64` count, exactly once, including at length zero.
Each position receives the same value. References preserve identity, including
inside tuples, enums and generic values. Repetition neither clones objects nor
wraps them in `Option`. Ordinary storage checks still reject Host capabilities.

`core::array::from_fn(count, make)` constructs a fresh `[T]`. Evaluate both
arguments once, then call `make(i)` in ascending `u64` index order, once for
each index below `count`. No call occurs for an empty array. The callback
chooses whether to construct a new object or return an existing one.

```text
use core::array;

struct Cell { var value: u64 }

fn example(n: u64) {
    val shared = [Cell { value: 0 }; n];
    val distinct = array::from_fn(n, |i| Cell { value: i });
}
```

Both forms accept runtime counts subject to checked allocation and
[resource limits](runtime.md#machine-and-resource-boundaries). Failure stops
construction without publishing a partial array. Completed effects persist.

- `a.fill(value)` replaces all positions with one evaluated value.
- `a.copy()` returns a fresh shallow copy, including for an empty array.
- `a.copy_from(source)` replaces all positions and requires equal lengths.
  Self-copy is valid.
- `a.copy_within(source, target, count)` copies consecutive elements starting
  at the two offsets, as if it read the entire source interval before writing.
  Both intervals must fit. An empty interval may start at the end.

Copies preserve element identity. A length mismatch or invalid interval traps
with `IndexOutOfBounds` before any write. Argument effects are retained.

## Ranges and interval copying

A [range expression](syntax.md#range-expressions) constructs an ordinary
[value snapshot](#value-struct-snapshots) of exactly the
[declared fields](builtins.md#range-values-and-bounds).
There is no enumeration, comparison, normalization or user constructor.
Equal and reversed endpoints, floats including NaN, strings and objects
without comparison are valid. Ordinary containment and `!` rules apply:
`Range<!>` has no value, while `RangeFull` has one. Ranges have no identity
and no implicit equality or hash; even `(..) === (..)` is invalid. Automatic
Debug prints the opaque struct form, e.g. `Range { .. }` for `1..3`.

`lo()..=hi()` evaluates `lo()` then `hi()`, once each, like
`core::ops::RangeInclusive { start: lo(), end: hi() }`. A trap or early
exit in `lo()` skips `hi()`. Keep the first value rooted across allocation,
reentry and suspension in `hi()`. Failure of either operand skips construction,
retains completed effects and performs normal cleanup. A missing bound in a
legal form performs no evaluation. An explicit literal evaluates in written
order, even when `end` precedes `start`.

```text
use core::ops::Range;

val a = [1];
var r = a..[2];
val saved = r;
r = Range { start: [3], ..r };
val Range { start, .. } = saved;
a[0] = 7;              // start[0] and saved.start[0] are 7; r.start[0] is 3.
// r.end = [4];        // Invalid: replace the whole value, not a field.
```

A range stores no cursor or exhaustion flag. Two traversals of a bounded
integer range have independent positions; copies of a cursor share its position.
A range does not add slice or interval-copy operations to collections.
