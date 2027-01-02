# Collection Interfaces and Storage

[std::collections](../../library/std/std/collections.kgr) defines six collection
interfaces and re-exports `Vec<T>`, `VecDeque<T>`, `HashMap<K, V>`, `HashSet<T>`,
`IndexMap<K, V>`, `OrderedSet<T>`, `BTreeMap<K, V>`, `BTreeSet<T>`,
`BinaryHeap<T>`, `BitSet` and their cursors. The containers are shared Script structs with private fields. They use
[Alloc storage and guards](builtins.md#backing-storage-and-guards), not a Rust
layout selected by an interface. Custom Script collections can implement Core's
`Index`, `IndexSet`, `Iterable`, `Iterator` and `FromIterator` without Std. See also
[value semantics](value-semantics.md).

## Types

| Read-only interface | Writable interface | Canonical default implementation |
| --- | --- | --- |
| `List<T>` | `MutableList<T>: List<T> + IndexSet<u64, T>` | `Vec<T>` |
| `Map<K, V>` | `MutableMap<K, V>: Map<K, V> + IndexSet<K, V>` | `HashMap<K, V>` |
| `Set<T>` | `MutableSet<T>: Set<T>` | `HashSet<T>` |

These are ordinary installed trait contracts, usable as generic bounds or
dynamic interface types. Native and script types implement them through ordinary
trait checking. Their methods and declared parents determine available operations;
there is no separate collection marker or Object upper bound.

`[T]` is a builtin fixed-length array. `[1, 2]` and `[value; count]` construct
arrays; their length is established at construction and is absent from the type.
Arrays permit bounded element replacement and share identity through assignment,
arguments and returns. They do not implement List/MutableList or expose growth,
removal, capacity or detached sequence edits. [Core](../../library/core/core/array.kgr) supplies
`len`, `is_empty`, `Index<u64>`, `IndexSet<u64, T>` and `Iterable` independently of Vec.
A fresh array cursor reads the array's current elements without copying it.

`Vec<T>` is a distinct Script type implementing List and MutableList.
Use `Vec::from(array)` or
`HashSet::from(array)` for explicit construction; there is no implicit conversion
between Array and either Vec or List. A new collection has independent storage
and shares referenced element objects. Vec preserves order and duplicates; HashSet applies
its checked Eq/Hash implementations and has unspecified traversal order.

Core defines [construction protocols](#construction). Std supplies the
concrete containers. An interface does not select a default constructor.

Other Script containers can choose their own layout, membership rules and
cursor policy without changing the compiler, VM or Rust provider inventory.

Map and Set interfaces do not impose Eq/Hash or traversal order. `HashMap`
requires `K: Eq + Hash`; `HashSet` requires `T: Eq + Hash`. These concrete types
promise neither insertion order nor sorted traversal. Equal map keys keep the
original key and the last inserted value; sets keep the original member on
duplicate insertion. Stored key equality and hashes must remain stable, including
changes through aliases. The same key obligations apply to insertion-ordered
hash containers.

Probing uses the selected Kagari `Hash` and `PartialEq` implementations under
`Eq`. The [key contract](value-semantics.md#hash-containers-and-user-obligations)
specifies membership, not a callback trace or a hash caching strategy. Collision
comparisons need not follow insertion order. Nested reads are allowed, but
same-table writes during a probe trap. A [callback failure](value-semantics.md#callback-failure-boundary)
leaves the pending edit unapplied and completed effects intact.

Hash cursors are live: value overwrite preserves existing map cursors and is
visible to subsequent reads. A map cursor advances only after its checked
`Option<(K, V)>` result is constructed. A failed allocation during construction
leaves the entry available for retry. When the result fits in the VM frame,
construction can finish without allocation. A later failure materializing the
returned value for the host preserves the completed advance. See
[heap accounting](runtime.md#collection-pressure-and-failure).
Adding a new entry, removing an existing entry or clearing
the table invalidates live cursors; their next read traps. Duplicate set
insertion and missed removal do not invalidate cursors.

## Stored key protocols across reload

HashMap, HashSet, IndexMap and OrderedSet carry the key type and checked Hash/Eq selection
relationships, not construction-time callback bodies. Lookup, insertion
and removal select the current callback implementations through ordinary call
routes, even when the table predates publication. Existing signatures, key types
and trait relationships remain frozen; Hash/Eq bodies and ordinary helpers may change under normal [publication checking](module-activation.md#compatible-declaration-changes).

Publication does not rehash or reindex existing tables and does not execute pinned
old key protocols. Users own [key-stability obligations](value-semantics.md#hash-containers-and-user-obligations),
including across code updates. For example, changing a helper so a stored key hashes
to a different value can make a later lookup miss the entry. A compatible
publication does not prove semantic equivalence or guarantee lookup after a
user breaks the key contract.

Engine memory, GC and host-borrow safety remain enforced. Runtime ownership,
liveness, complete types and execution-phase restrictions still apply. The collection
and participating values remain rooted across callbacks; no storage borrow spans
arbitrary callback execution. Synchronous reentry, cancellation, callback failure
cleanup and mutation-commit rules remain unchanged.

[Content protocols and helpers](#content-protocols-and-helpers) still use their
caller's checked protocols rather than redefining the table's membership relation.
Their ordinary callback calls also select current bodies. Neither membership nor
content operations silently rebuild the other contract.

## Read-only access is shallow and live

Binding mutability, container mutation and element mutation are independent:

- `val` prevents rebinding; `var` permits it.
- `List`, `Map` and `Set` hide container mutators.
- An element's own type still controls its fields and nested containers.

```kgr
struct Cell { var value: i32 }
fn main() -> u64 {
    val storage = Vec::from([Cell { value: 1 }]);
    val writable: MutableList<Cell> = storage;
    val readable: List<Cell> = writable;
    readable[0].value = 42;
    writable.push(Cell { value: 7 });
    readable.len() // 2: both views refer to the same object.
}
```

Replacing `readable[0]` or calling `readable.push(...)` is rejected. Updating its
referenced Cell is permitted and requires no container writeback. Read-only views
provide neither deep freezing nor snapshots. Structural edits through any writable alias
invalidate live Std cursors, which check revisions on subsequent reads.
A structural revision must never wrap back to a value held by an old
cursor. Revision exhaustion traps before the edit commits in either
[integer profile](value-semantics.md#explicit-integer-arithmetic).

## Conversion and dispatch

Concrete implementations convert implicitly to their implemented interface.
Mutable interfaces upcast to the read-only parent; reverse conversion and
implicit downcasts are rejected. Type arguments are invariant: converting an
outer container does not recursively convert elements or grant nested writes.
Conversions use [supplied target contexts](traits.md#accepted-interface-conversion-context):
an annotated variable, assignment destination, parameter, return or field type.
Without that context, `if`/`match` neither search common traits/parents nor coerce
one branch to another branch's interface type. Branches already sharing the same
interface type still merge. Non-interface readonly adaptation remains separate.

Underlying object identity survives interface wrapping and upcasting, but
`===`/`!==` require statically known concrete object operands. Interface operands
are rejected, as described in [value semantics](value-semantics.md#operators-and-defaults).
Boxing grants no comparison capability. The six collection interfaces provide
no `PartialEq`, `Eq`, `Hash` or hidden receiver comparison forwarding. Use the
explicit content helpers below for cross-implementation comparison.

Readonly and mutable views implement [Debug](../../library/std/std/collections/formatting.kgr)
when their elements implement `Debug` (both `K` and `V` for maps). Formatting
uses the public iterator, not the underlying receiver's `debug()` method.
For example, views can render as `[1, 2]`, `Set(1, 2)` or `Map(1: 10, 2: 20)`.
Iteration order is not sorted. Each map entry supplies both fields before the
key is formatted, then the value. Callback effects, iterator invalidation and
traps are observable as in ordinary traversal.

Std implements both generic and dynamic collection calls in Script. Creating
an interface view can allocate a wrapper. It retains the receiver and checked
implementation evidence for the applied interface, not an execution version
or a copy of the collection. After a compatible update, an ordinary call
through an existing view [selects the current method body](module-activation.md#live-installations-and-call-selection).
An already admitted frame keeps its selected body.

## Shared interface surface

| Interface | Members and indexing protocols |
| --- | --- |
| `List<T>` | `len`, `is_empty`, `get`, `dyn_iter` and inherited `Index<u64, Output=T>` |
| `MutableList<T>` | `push`, `pop`, `insert`, `remove`, `clear`, `set`, `sort_by` and inherited `IndexSet<u64, T>` |
| `Map<K,V>` | `len`, `is_empty`, `contains_key`, `get`, `dyn_iter` and inherited `Index<K, Output=V>` |
| `MutableMap<K,V>` | `insert`, `remove`, `clear` and inherited `IndexSet<K, V>` |
| `Set<T>` | `len`, `is_empty`, `contains`, `dyn_iter` |
| `MutableSet<T>` | `insert`, `remove`, `clear` |

Each mutable interface inherits its read-only counterpart. Each base
interface requires `dyn_iter(self)` returning `Iterator<Item = T>` for lists
and sets or `Iterator<Item = (K, V)>` for maps. A provider can obtain its
concrete cursor once and return it through this ordinary interface boundary.

All six applied interface values have explicit `Iterable` implementations.
For example, `for value in list` on a `List<i32>` calls that implementation,
which delegates once to the receiver's `dyn_iter`. Its `Iter` is exactly
`Iterator<Item = i32>`. Upcasts preserve collection identity and revision
checks. There is no `Iterable` parent or blanket traversal for implementers.

A generic `C: List<T>` can call `dyn_iter`. Add `+ Iterable<Item = T>` to
use `for` or `iter` with the selected `C::Iter`. With `C = Vec<T>`, the
conversion and each pull use the concrete `VecIter<T>` methods. A custom
container can provide an independent `Iterable` implementation in the same way.

Standard collection lengths, capacities and positions use `u64`. Array,
list, Vec and VecDeque positions supply that context to unsuffixed integer
literals for reads and permitted writes, including compound assignments.
An unconstrained local initialized with `0` can also infer `u64` from its
subscript use. An `i32` does not implicitly convert to a `u64` position.
Check the domain before converting signed positions. Tuple selectors, map
keys and custom `Index<Key>` implementations retain their own contracts.

`List` and `Map` expose reads, not indexed replacement. Their mutable children
require the matching [Core setter](traits.md#indexed-replacement) in addition
to their named methods. `MutableList.set` remains callable but does not grant
subscript assignment. Vec uses the same guarded replacement for `set` and
`index_set`: check the current length and write the current backing slot
without invalidating cursors. See [assignment order](value-semantics.md#evaluation-and-assignment).

`Map<K, V>` requires `Index<K, Output = V>`. Custom maps must supply a
read consistent with their own lookup policy, trapping on absence. For
`HashMap` (including through `Map` and `MutableMap`), `map[key]` performs
one lookup and reports `ScriptPanic` with `map key not found` on a miss.
Use `get(key)` for `Option<V>`. Through `HashMap` or `MutableMap`, plain
`map[key] = value` skips the getter. `HashMap.index_set` calls `insert` and
discards the previous-value result. An equal key keeps the original key and
preserves cursors; a new key invalidates them. Compound assignment reads after
the RHS, so a key still missing then traps before any setter call. The usual
probe guards apply to each operation.

For `a: [T]`, a `u64` position takes precedence over protocol dispatch for
assignment and, for concrete `T` other than `!`, for reads. Direct accesses
check bounds without a replaceable provider or Native call cancellation point.
Loop polls still apply. Reads with unresolved element types retain normal
resolution; a `[!]` read must evaluate its index before failing. Explicit
`a.index(i)` and `a.index_set(i, value)` and calls through bounds or interfaces
use checked methods. Core's Script setter uses builtin `self[key] = value`,
not a recursive call. Other key types use ordinary protocol selection: a
custom key needs `Index<K>` for reads and the matching `IndexSet<K, V>` for
replacement. It does not change builtin `u64` access.

Storage access checks bounds before conversion to a machine
position; large indices must not wrap to a smaller valid position. Allocation
sizes are subject to [machine and resource boundaries](runtime.md#machine-and-resource-boundaries).
Out-of-bounds `get`/`remove` return None; invalid indexing, `set` and `insert` trap.
List insert permits an index equal to the length. `pop` returns None when empty.
Map remove returns the previous value or None; Set remove returns a boolean.
Concrete and interface operations agree. List push, insert and set,
deque pushes and every clear return unit. Map insert returns the old
value in Some on replacement and None on insertion. Set insert returns
true only for a new member. An equivalent key leaves the first stored key in place.

For example, inserting `("tea", 3)` then `("tea", 5)` into an empty HashMap
returns `None` then `Some(3)`; the next lookup returns `Some(5)`. The
[table](../../library/std/std/collections/hash.kgr) uses the occupied row from
the probe and prepares the old value before committing the replacement. A
discarded result does not require another search. This differs from the
unit-returning operations used in [literal construction](#construction).

## Concrete Std surface

The linked Script declarations define the signatures. Import these types from
`std::collections`, not from their private implementation modules.

| Type | Construction | Cursor from `Iterable::iter` | Inherent operations |
| --- | --- | --- | --- |
| [`Vec<T>`](../../library/std/std/collections/sequence/vec.kgr) | `new`, `from([T])`, `from_fn(length, make)` | `VecIter<T>` | `first`, `last`, `truncate(length)`, `swap(left, right)`, `sort`, `sort_by_key`, `retain`, `dedup`, `to_array`, `extend`, `reverse`, `swap_remove`, `contains`, `binary_search`, `binary_search_by`, `binary_search_by_key`, `partition_point` |
| [`VecDeque<T>`](../../library/std/std/collections/sequence/deque.kgr) | `new` | `DequeIter<T>` | `len`, `is_empty`, `get`, `front`, `back`, `push_front`, `push_back`, `pop_front`, `pop_back`, `clear`, `extend`, `rotate_left`, `rotate_right` |
| [`HashMap<K, V>`](../../library/std/std/collections/hash/map.kgr) | `new`, `from_entries([(K, V)])` | `HashMapIter<K, V>` | `to_entries()`, `keys`, `values`, `get_key_value`, `get_or_insert_with`, `update` |
| [`HashSet<T>`](../../library/std/std/collections/hash/set.kgr) | `new`, `from([T])` | `HashSetIter<T>` | — |

All four implement `FromIterator`, `Iterable`, and conditional `PartialEq`
and `Debug`. Concrete `Debug` renders contents when the element types (both
key and value for a map) implement `Debug`. Each concrete cursor implements
`Iterator` and `Iterable`; starting another traversal of a container creates an
independent cursor, while iterating an existing cursor shares its progress.

`VecIter`, `DequeIter`, `HashMapIter` and `HashSetIter` are fused. Once their
own `next()` successfully produces `None`, all aliases keep returning `None`
without consulting the collection, even after a structural edit. This includes
interface views of that cursor. Returning the last `Some`, failing to construct
a result, leaving a loop with `break` or exhausting a `take(0)` adapter does
not fuse the underlying cursor. Until the first successful `None`, even an
empty cursor must check access and revision. This is not a requirement on
custom iterators or adapters.

[`HashMap::from_entries`](../../library/std/std/collections/hash/map.kgr)
inserts pairs in array order. Repeated equal keys keep the first stored key
and the last value. `map.to_entries()` returns a fresh `[(K, V)]` in
unspecified order. Replacing array entries or clearing the map leaves the
other container unchanged. Keys and values use ordinary shallow copies.
Referenced objects retain their identity.

All four provide `Default` (fresh empty storage), `with_capacity(capacity)`,
`capacity() -> u64` and `reserve(additional)`. Construction requires no
element or value default. Capacity counts elements or entries, in u64 units.
Successful reserve guarantees room for the current length plus the requested
amount without growth or rebuilding. Overflow or allocation failure leaves
the original collection intact. Capacity changes preserve logical order,
cursor progress and revision. The same read and write guards apply as for
length and insertion.

For `Vec` and `VecDeque`, `reserve` grows geometrically. When growth is
needed, choose the larger of `len() + additional` and twice the old capacity,
clamping only the doubled capacity to the `u32` Buffer extent. A request
beyond that extent still fails. Thus `reserve(1)` before each push copies
only a linear number of elements in total. `reserve_exact(additional: u64)`
uses exactly `len() + additional` when growing. Neither operation shrinks
or invalidates a cursor. Both require write access even for a no-op. Under
a tight heap quota the old and new buffers must fit together: `reserve`
can fail where `reserve_exact` succeeds. There is no automatic retry.

Hash capacity discounts deleted buckets that the next probe might miss.
Empty tables can reclaim all buckets on the first write. Rebuilding uses
cached hashes, preserves dense traversal order and calls no user code.
A deque copies only its occupied runs, in logical order.

`Vec::from_fn` calls `make(index)` once for each index from zero up to the
exclusive length, in order. It writes directly into fresh storage. A trap
publishes no vector and preserves earlier callback effects. `first` and
`last` return None on empty input. `truncate(length)` removes the suffix
and invalidates live cursors only when shortening the vector. It retains capacity.

`Vec.to_array()` copies the live prefix into independent fixed storage.
`Vec` and `VecDeque` `extend(source)` consume one iterable in encounter order,
appending at the back. Each push commits independently. Extending from the
same live collection can therefore invalidate the source after one push.
`Vec.swap_remove(index)` removes and returns the item, filling its position
with the former last element; invalid positions trap like indexed access.
It takes constant storage operations. If interrupted between swapping and
releasing the last slot, the swap stands, the length and full multiset are
preserved, and existing live cursors are invalidated.
`Vec.reverse()` and deque `rotate_left(count)` / `rotate_right(count)` reorder
in place. Counts through the length are valid, larger counts trap. A no-op
preserves cursors; completed swaps preserve the multiset on interruption and
the first reorder invalidates live cursors.

`Vec.contains(value)` uses `PartialEq`. On sorted input `binary_search(value)`,
`binary_search_by(compare)` and `binary_search_by_key(key, project)` return
`Result<u64, u64>`: `Ok` at a match or `Err` at its insertion position.
Comparisons order the element against the target. `partition_point(predicate)`
finds the first false in a true-then-false partition, or the length. These
searches take logarithmically many probes. Comparison and predicate callbacks
permit nested reads but not mutations of the searched sequence.

`HashMap.keys()` and `values()` are live cursor projections in entry order.
`get_key_value(key)` returns the stored key and current value as an optional
pair. `get_or_insert_with(key, make)` returns the current value or computes
and inserts a missing value once. `update(key, change: fn(Option<V>) -> V)`
computes and stores a new value once, returning it. Both synchronous callbacks
run under the table probe guard: nested reads are legal, same-table writes
trap, and a failed callback leaves the pending edit unapplied. Equal keys
retain the original representative. Neither method adds a dynamic `Map`
slot or exposes an entry borrow.

There is no `try_reserve`, `shrink_to_fit` or `Vec::distinct`, no generic list
`dedup`, `reverse` or `retain`, and no installed windows/chunks, set algebra,
joining or grouping helpers on these interfaces. See the
[Std follow-up inventory](../standard-library-inventory.md#6-array-vec-hashmap-and-hashset)
for proposed additions, not current capabilities.

### `Vec::swap`

`swap(left: u64, right: u64)` validates both indices before any change, even
if they are equal. An invalid index fails with `HostCallFailure`. Equal valid
indices leave values and cursors unchanged. Different valid indices exchange the
two elements and invalidate live cursors in a single commit. A failure before
the commit changes neither value nor cursor revision.

### `VecDeque<T>`

A deque is a shared double-ended sequence, not a `List` or `MutableList`.
`Index<u64, Output = T>` and `IndexSet<u64, T>` use a zero-based offset from
the front, even across a wrap. Replacement checks logical bounds before
computing the physical slot from the current head and
capacity. It preserves length, order and cursor revision. Reads and writes at
offsets at or beyond `len()` trap with `HostCallFailure`.
`get` uses the same offset; missing entries, including the
front or back of an empty deque, return `None`. Pushes return `()`.
A successful push or pop, or any successful `clear`, invalidates live cursors; an
empty pop returns `None` without invalidating them. `clear` keeps the backing
capacity. A pop roots a removed reference before clearing its slot; once the
removal commits, a later failure to publish the `Option` does not undo it.

Script owns the head, length and circular addressing. Growth copies the live
runs in front-to-back order into a new buffer before replacing the old one.
Both allocations count toward peak quota. Removed managed slots are released
so the backing buffer does not retain their objects.

### Insertion-ordered hash containers

`IndexMap<K, V>` and `OrderedSet<T>` implement `MutableMap` and `MutableSet`
respectively, with the same `Eq + Hash` key, probe guard, reload and insertion
results as HashMap and HashSet. `OrderedSet` is a collection, distinct from
`core::ops::IndexSet`. `new`, `Default`, `with_capacity` and `FromIterator`
build independent storage. New keys append. Overwriting an equal key keeps
its original object and position; duplicate members do nothing. Removing and
reinserting appends at the end.

`get_index`, `first` and `last` return optional stored pairs or members;
`index_of_key` (map) and `index_of` (set) return optional zero-based `u64`
positions. Positions are not stable handles. Subscripts always address keys.
`remove` (including via an interface) and `shift_remove` preserve order by
shifting the suffix. `swap_remove` fills the gap with the last entry instead.
`remove_index` and `swap_remove_index` perform the corresponding edits by
position and return the removed pair or member, or `None` out of range.

Iteration is live in storage order and fused. Insertions of new keys, successful
removals and clear invalidate live cursors. Misses and replacements preserve
progress. Failure preparing the result or probing a key leaves the edit pending
and unapplied. Once a shift commits, cancellation does not undo removal; both
positional and keyed access must observe the same survivors and order.

### Sorted maps and sets

`BTreeMap<K, V>` and `BTreeSet<T>` implement `MutableMap` and `MutableSet`.
Keys require `Ord`, not `Hash`. `cmp` returning `Equal` defines membership
and must agree with `Eq`. Preserve the order through aliases and reload:
ordinary calls select current comparisons; publication does not rebuild a
stored tree. `new`, `Default` and `FromIterator` create independent trees.
Equal insertions keep the original representative, returning the previous
map value or `false` for a set. Missing map subscripts panic with `map key
not found`. `first` and `last` return the least and greatest pair or member;
`pop_first` and `pop_last` remove it. All four return `None` on empty trees.

`lower_bound` returns the first item meeting a lower `Bound`, `upper_bound`
the last meeting an upper `Bound`. `Included` admits equality, `Excluded`
rejects it and `Unbounded` imposes no constraint. `range(bounds)` reads
`RangeBounds.start_bound` then `end_bound` once each. It yields the ascending
intersection, empty for reversed or disjoint limits. Bound callbacks and
comparisons permit nested reads but reject same-tree writes. Callback
failure, quota exhaustion or cancellation before publication leaves the
pending change unapplied, including during splits and merges. Prior callback
effects survive. A completed change is never rolled back.

`iter`, dynamic iteration and ranges use live ascending cursors. Opening
resolves the endpoints; `next` needs no comparisons. Insertion of a new key,
successful removal or `clear` invalidates live cursors. A missed removal,
duplicate member or value replacement does not; unread values stay live.
Build the result and successor before advancing. After the first successful
`None` a cursor stays exhausted. Drop invalidated cursors to release any
old nodes retained through their traversal paths. Lookup and edits take
O(log n), traversal of k results including setup O(log n + k), excluding
callback and GC costs. Structural edits can require O(log n) temporary
managed storage even for removal.

### Priority queues and bit sets

[`BinaryHeap<T>`](../../library/std/std/collections/heap.kgr) requires `Ord`.
`new` and `Default` create an empty max-heap. `from_iter` consumes the input
once and builds in linear time. `peek` reads the maximum; `pop` removes one
maximum. Both return `None` when empty. Ties have no stability guarantee.
`push` and `pop` take logarithmic comparisons on an ordered heap. Keep the
ordering relation stable across aliases and reload while elements are stored.
A comparison cannot access the same heap, including through a live cursor.
`iter` traverses current storage, not priority order. A committed append,
removal, swap or clear invalidates live cursors; exhaustion is fused.

A failed comparison leaves every element present at its start in the heap,
possibly reordered. In particular a new item already appended by `push` stays
in the heap, and `pop` does not remove its result until sifting succeeds.
Cancellation preserves completed edits, including a committed removal.
A failed append or initial swap does not make an ordered heap require repair.
After interruption, `len`, `is_empty`, `iter` and `clear` need no comparisons.
The next `peek`, `push` or `pop` first restores potentially broken heap order
in linear time. If repair fails, the same recovery rule applies again.

[`BitSet`](../../library/std/std/collections/bit_set.kgr) is a growable set of
`u64` bit indices. `new` and `Default` create an empty set. `insert` and
`remove` report whether membership changed. `contains` and `remove` return
false beyond the allocated words; `insert` must fit the backing word extent
and heap quota. Failed growth may leave extra zero words, not new members.
`len` counts members, not bits of storage. `first` and `last` return the
least and greatest members or `None`. `clear` removes all members. Iteration
is ascending and fused. Membership changes and clear invalidate live cursors;
missed removals and duplicate insertions do not.

## Content protocols and helpers

Array and the four Std collections listed below provide `PartialEq` under
the listed bounds. Those four Std collections also implement
`Eq` when the same bounds hold with `Eq` in place of `PartialEq`. None
implements content `Hash`. Hash-table membership still requires `Eq + Hash`.

| Concrete type | `PartialEq` bound |
| --- | --- |
| `[T]` | `T: PartialEq` |
| `Vec<T>` / `VecDeque<T>` | `T: PartialEq` |
| `HashSet<T>` | `T: Eq + Hash` |
| `HashMap<K, V>` | `K: Eq + Hash`, `V: PartialEq` |

Unsatisfied content bounds are a static error; there is no identity fallback.
Vec<f32> has content PartialEq without Eq/Hash. Arrays supply PartialEq only,
comparing length and then corresponding elements in order through selected
callbacks; sharing an object does not bypass those callbacks. Vec and VecDeque
likewise compare corresponding elements in order. Concrete sets and maps probe the
right table under its checked membership relation. As in lookup, the key
comparison order is unspecified. Maps then compare matched values. These paths
do not construct an iterator result per item.

`std::collections::list_content_equal`, `set_content_equal` and
`map_content_equal` accept two List<T>, Set<T> or Map<K,V> interfaces. Their bounds
are respectively T: PartialEq; T: Eq; and K: Eq, V: PartialEq. They work across
native and script implementations without selecting either receiver's object
comparison policy. Unequal reported lengths return `false`. Lists compare in
iteration order and stop at the first mismatch. Set and map helpers consume and
check the right cursor first, then compare each left item against right-hand
candidates in traversal order. They look for a one-to-one matching using the
recorded comparisons, without replaying callbacks or substituting the receiver's
lookup policy. An observed mismatch between `len()` and cursor length traps;
a helper that already short-circuited does not read further to detect one.

These interface helpers preserve left-to-right execution of callbacks and iterator
reads and retain completed effects.
Structural edits to Std collections invalidate live cursors; the next affected read traps.
Custom iterators retain their declared behavior. Working values stay rooted.
Script calls and loops follow [execution cancellation](execution.md#opt-in-execution-cancellation);
finite storage moves need no internal polls. No implicit snapshot, freeze,
rollback or coinductive cycle comparison is introduced; recursive calls need
sufficient execution storage and native stack space.

## Foundation algorithms

Concrete `Vec<T>` provides `sort`, `sort_by`, `sort_by_key`, `retain`, and
`dedup`. `sort` needs `T: Ord`, `sort_by` takes a comparator returning
`Ordering`, `sort_by_key` takes a key selector with `K: Ord`, and `dedup` keeps
the first element of each adjacent run under `T: Eq`.

`MutableList<T>` requires the non-generic `sort_by(self, compare: fn(T, T) ->
Ordering)` method. Each implementation owns its reorder and failure behavior;
there is no default that emulates a swap with two `set` calls. For Vec the
interface method uses the same guarded in-place sort as the concrete method.
`ListExt<T>` adds statically selected `sorted`, `sorted_by`, and `sorted_by_key`
to `List<T>` views. They copy in iteration order into independent storage,
share the element values, sort the copy, and return a read-only `List<T>` view.
`MutableListExt<T>` adds statically selected `sort` and `sort_by_key` to
`MutableList<T>` views via the receiver's `sort_by`. Import the appropriate
extension trait to call these methods on the corresponding view. `sort_by`
is the only dynamic sorting slot; `sort_by_key<K>` is a concrete Vec method or
a statically selected extension, not a dynamic `MutableList` method.

Sorting is stable. Key selectors run during comparisons without an implicit
cached-key prepass. For each comparison, concrete `Vec.sort_by_key` reads
both items (right, then left), evaluates the right key, then the left key,
then calls `cmp` on the right key with the left key. A failure skips the
remaining evaluations. In-place algorithms preserve container identity and do not
promise rollback on callback failure, receiver failure or cancellation.
Vec sorting preserves the original element multiset; its order may change
on failure. Comparator consistency is the caller's obligation; comparison
counts are unspecified.

`retain` and `dedup` process elements in encounter order and preserve survivor
order. Compaction uses no scratch allocation: it advances two indices and
uses `Buffer.swap` to move survivors over rejected items. This does not exempt
callbacks, closures or element transport from ordinary allocation charges.
Only after the scan succeeds does one `Buffer.release` clear the rejected
suffix and commit the shorter length. Rejected objects count against the
live heap quota until that commit, so a later allocating callback can fail
even if the final vector would fit.

On a trap or cancellation before truncation, the original length and full
multiset remain, including all rejected items. The accepted prefix stays in
order, rejects may have moved and unvisited elements remain in their original
slots. Completed swaps and callback effects stand. For example, rejecting 1,
accepting 2 and trapping on 3 in `[1, 2, 3, 4]` leaves `[2, 1, 3, 4]` and
invalidates live cursors. A rejection without a swap or truncation does not.

Vec sorting, `retain` and `dedup` enter an exclusive guard on the shared
sequence. Callbacks cannot access its slots through another alias, but unrelated
values and referenced element objects remain usable. No Rust borrow spans a
callback. Guard cleanup on every exit restores access, not the original contents.

Vec owns its buffer, logical length and structural revision. Work that does not
change length or order, such as `set` or capacity-only `reserve`, leaves existing cursors
valid. The first completed removal or reorder invalidates them, including when
a subsequent callback fails.

Call `iter()` on a collection to use the `Iterator` transformation and terminal API described in
[builtins](builtins.md#iteration-protocols). `MapIterator<I, U>` retains
the source cursor as `I` and the transform as a `fn(I::Item) -> U`.
Construction pulls no items. Each `next` calls the source once. A `None`
skips the transform. A trap in the transform leaves a successful pull
consumed. The retained cursor is an ordinary GC edge and aliases share its
progress. The concrete cursor owns reentry and structural invalidation.
See [standard declarations](standard-declarations.md).

## Construction

A [collection expression](syntax.md) names its target and selects static
members of the canonical [Core protocols](../../library/core/core/ops.kgr).
An inherent method or a same-named trait cannot redirect the operation.
The protocol names themselves require the usual imports when written as bounds.

| Form | Required protocol | Operation | Std targets |
| --- | --- | --- | --- |
| `C::[]` | `CollectionLiteral` | `begin_literal(0u64)` | Vec, VecDeque, HashSet, HashMap |
| `C::[x, y]` | `FromElements: CollectionLiteral` | Begin, then `append` each `Element` | Vec, VecDeque, HashSet |
| `M::[k: v]` | `FromEntries: CollectionLiteral` | Begin, then `put` each `Key` and `Value` | HashMap |
| `C::[x; n]` | `FromRepeat: FromElements` | `from_repeat(x, n)` with inherited `Element` | Vec |

```kgr
val numbers: Vec<i64> = Vec::[1, 2, 3];
val teams = HashMap::["red": Vec::[1, 2], "blue": Vec::[3]];
val empty = HashMap<String, i32>::[];
val ids = HashSet::[1, 1, 2];
```

The written type arguments or a matching expected result supply operand
context before numeric defaulting. A unique implementation header may
relate a parameter directly to an input type. All implementation bounds
must hold on the resulting type. An interface specified by the target or
an associated input declaration can provide a [conversion context](traits.md#accepted-interface-conversion-context).
An interface inferred from a sibling element cannot authorize implicit
boxing. For example, `teams` above has type
`HashMap<String, Vec<i32>>`. The checker does not guess the receiver by
inverting arbitrary associated types. An unconstrained `Vec::[]` needs an
annotation. Generic aliases require explicit arguments. Only reachable,
normally completing inputs contribute to receiver inference. For lists the
constructor runs before the first operand, so its target must be known even
if an operand exits early. A repeat whose operand always exits follows the
ordinary call rule. Explicit bounds still apply, but the skipped factory
does not require inference of missing type arguments.

For an empty or ordinary list, `begin_literal` returns a fresh empty
collection. Its `u64` hint counts written items or pairs before duplicate
handling. Std uses `with_capacity`. A custom implementation may ignore
the hint. Each operand runs once in source order. Thus
`M::[a(): b(), c(): d()]` runs the constructor with hint two, then
`a`, `b`, `put`, `c`, `d`, `put`. Each insertion mutates the same receiver
and returns unit. A trap or early exit skips all later steps and leaves
prior effects observable, including through published aliases. Calls
follow ordinary [reload selection](module-activation.md#live-installations-and-call-selection).
A failed construction never commits the enclosing assignment.

Vec and VecDeque preserve order. HashSet retains the first equal member.
HashMap retains the original key and the last value. Every insertion observes
the ordinary callback, reentry and replacement rules, including duplicate keys.

Repeat evaluates its value first and its `u64` count second, each once
even for zero. It calls only the repeat factory and returns fresh storage
with shared references in repeated positions. Use `Vec::from_fn` to
evaluate a callback separately per index.

Use `Vec::new`, `VecDeque::new`, `HashMap::new` or `HashSet::new` for empty storage. Context or
explicit type arguments supply otherwise unknown element types. Interfaces do not
have constructors that silently choose a concrete implementation.

```kgr
val storage = Vec::from([10, 20]);
val readable: List<i32> = storage;
val map: HashMap<String, i32> = HashMap::new();
val set: HashSet<i32> = HashSet::new();
```

Array literals and `[value; count]` construct builtin fixed-length arrays.
Repetition shares references. `core::array::from_fn` invokes a callback for
each position. See [array construction and bulk replacement](value-semantics.md#repeat-arrays-and-bulk-replacement)
for `fill`, `copy`, `copy_from` and `copy_within`.

`collect::<C>()` delegates to `FromIterator`. Vec and VecDeque collect in
source order. HashSet keeps the first of equal members. HashMap collects
`(K, V)` pairs and keeps the original key and last value for equal keys. Custom destinations
retain their own consumption rules, including short circuit. Construction keeps
source items' shared identity and checks source revisions before subsequent reads.

## Compiler, artifacts and host boundaries

The six authored Std traits own their methods and parents. Navigation resolves
the `Index` and `IndexSet` parents, each `dyn_iter` and the six `Iterable`
implementations to their authored declarations. Runtime implements shared storage operations.
Sema checks coercions and implementation selection.
Completion exposes only
the members of the visible type. Native entries are checked against concrete
signatures; interface contracts and parent tables are verified/linked before
execution. Rust bodies remain trusted implementations, not bytecode whose
behavior is proven by declaration validation.
Bytecode verifies interface access and checked Native calls independently of
source analysis. The KBC/runtime ABI uses ordinary Native imports, exact type
and interface evidence, and checked call targets, not concrete collection
operations; see [artifact versions](artifacts.md).

## Validation

Collection behavior must agree across direct calls, interface dispatch and
source-free loading. For example, overwriting a map value through a writable
alias preserves a cursor held by a reader. Inserting a new key instead makes the
next read trap, even if the cursor was parked across suspension.

## Host storage boundary

Std containers have ordinary Script object identity. Read-only access is
expressed by ordinary interface types, not by a `CollectionAccess` descriptor
or a separate concrete read-only Map/Set family. A read-only interface cannot
recover writable access; another concrete alias can still mutate the receiver.
Fixed arrays and Buffers can store [Host proxies](host-interop.md#external-host-access-and-scope),
including scoped and tuple-wrapped values. Sealed storage adapters move managed
references, not Rust payloads. Copying an expired proxy is not access; extracting
it directly to Rust or using its Host authority fails. This does not grant an
external Native provider permission to accept Host arguments. Ordinary bounds,
vacancy, Guard and [GC barrier rules](../architecture/runtime.md#arrays-buffers-and-guards) apply.

The [single-entry Serde record witness](../../crates/kagari/tests/compact_composition/map_entry_record.rs)
uses an explicit record conversion and ordinary `Map`/`MutableMap` calls. It
is not transparent serialization of a collection or a Serde sequence/map codec.
