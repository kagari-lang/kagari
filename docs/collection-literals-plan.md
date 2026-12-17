# Explicitly typed collection literals

**Queued design, 2026-12-17. Implementation has not started.**
The [roadmap](implementation-roadmap.md#other-queued-designs) owns activation.
This proposal owns a source-language feature and its library protocols.
The [current construction rules](spec/collection-access.md#construction)
remain in force until the language and public API decisions are agreed.

The feature can use ordinary checked calls today. It neither gates
NA00–NA09, VL or W nor requires their completion. [Iterator Route B](native-execution-architecture-design.md#na05-c-concrete-iterator-types-through-adapters)
concerns traversal and collection from an existing source. Explicit
items need no synthesized iterator. Use available [resource accounting](native-execution-architecture-design.md#na05-resource-limits-and-large-programs)
for scale studies without waiting for new presets. Keep official
performance workloads unchanged.

## Phase 1. Decide syntax and observable behavior

Proposed examples follow the existing applied type path spelling.

```text
val array = [1, 2, 3];
val numbers: Vec<i64> = Vec::[1, 2, 3];
val empty = HashMap<String, i32>::[];
val teams = HashMap::["red": Vec::[1, 2], "blue": Vec::[3]];
val ids = HashSet::[1, 1, 2];
val queue = VecDeque::[first(), second(),];
val zeros = Vec::[0; count()];
val slots: Vec<Option<Cell>> = Vec::[None; count()];
```

Accept a type path followed by `::[` and an empty body, comma-separated
elements, comma-separated `key: value` entries or one `value; count` pair.
Allow a trailing comma on nonempty lists. Keep ordinary indexing, arrays,
generic calls and struct construction unchanged. Exclude spread, implicit
collection selection, comprehensions and constant pooling of mutable values.

**Proposed Core contracts.** Review names, visibility, protocol ownership
and the choice of associated outputs against inference tests before
adoption. Use a common constructor to make empty literals unambiguous
even if a type accepts both elements and entries.

| Form | Proposed requirements | Operation |
| --- | --- | --- |
| Empty | `CollectionLiteral` | `with_capacity(0u64) -> Self` |
| Elements | `FromElements: CollectionLiteral` with `Item` | Construct with the source count, then `append(self, item: Self::Item)` per element. |
| Entries | `FromEntries: CollectionLiteral` with `Key` and `Value` | Construct with the pair count, then `put(self, key: Self::Key, value: Self::Value)` per entry. |
| Repeat | Independent `FromRepeat` with `Item` | `from_repeat(value: Self::Item, count: u64) -> Self` once. |

Insertion mutates the same receiver and returns unit. Capacity is a
`u64` hint before duplicate handling. Implementations own allocation
and may ignore the hint. Require fresh independent collections on each
evaluation as a library contract. Do not assume custom calls are pure,
return unaliased storage or keep partial state private without proof.

For `Vec::[f(), g()]`, construct first, evaluate and append the first
item, then evaluate and append the second. For entries evaluate the key,
then the value, then insert before the next key. A trap in the first
insertion prevents `g()` or the next key from running. Completed effects
remain visible. Existing array-based constructors receive already
evaluated arguments. Preserve both orders even if Hash or Eq has effects.
For repeat, evaluate the value and count once in that order, even at
zero. Preserve [shared reference identity](spec/value-semantics.md#repeat-arrays-and-bulk-replacement):
**do not** use `Vec::[make_cell(); count()]` expecting distinct mutable
struct instances, because single evaluation aliases the same object across
every slot. Before freezing Phase 1, decide whether `FromRepeat` restricts
elements to non-mutable-shared/copyable domains (matching `[val; N]` array
repeat rules) or permits any `T` with an explicit aliasing contract while
pairing with a separate `Vec::from_fn(count, |i| make_cell())` factory for
distinct per-element construction. Never expand the runtime count into
source-sized code.

## Phase 2. Parse and check

Recognize the bracket suffix before requiring a member name in the
[path parser](../crates/kagari-syntax/src/parser/grammar/expr.rs).
Retain the four forms in AST and HIR with target, item, key, value and
separator spans. Test qualified and nested generic paths, postfix indexing,
empty lists, nested calls and recovery after missing operands or mixed forms.

Resolve the target and protocol using ordinary [trait rules](spec/traits.md).
Combine explicit arguments, expected result and item constraints before
defaulting numeric literals. Propagate expectations into nested values,
arguments and returns. Check that `Vec::[1, 2]` can infer its type using
the selected implementation without assuming projections are injective.
Diagnose an unconstrained `Vec::[]`, missing or ambiguous implementations,
wrong key or value types and unsatisfied Eq/Hash at the relevant span.
Require one coherent custom implementation independent of Std.

## Phase 3. Lower and supply library implementations

Lower selected method identities and substitutions to ordinary MIR
calls. Keep the receiver and evaluated key rooted across subsequent
effects, calls, suspension and allocation. Preserve trap attribution,
Host containment checks, cancellation, cleanup and current-body selection
across reload. No collection-name dispatch, new VM instruction, KBC
section, temporary source array or synthetic entry tuple is required.

Use Script implementations for [Vec](../library/std/std/collections/sequence/vec.kgr),
[VecDeque](../library/std/std/collections/sequence/deque.kgr),
[HashSet](../library/std/std/collections/hash/set.kgr) and
[HashMap](../library/std/std/collections/hash/map.kgr). Start repeat with
Vec. Reuse guarded storage and insertion semantics. Preserve sequence
order, the first equivalent set member and the first equivalent map key
with the last value. Capacity support can stay internal to Std.
Keep existing array constructors and `FromIterator` independently usable.

## Phase 4. Integrate tooling and verify behavior

Cover formatting and round trips, highlighting, hover, inlay hints,
navigation, rename, diagnostics and documentation. Consider duplicate
constant-key warnings only where equality can be established safely.
Use a custom collection recording constructor and insertion order.
Exercise aliasing, zero repeats, observable Hash/Eq, reentry, partial
failure, GC and reload. Verify results and effects through source and
stripped execution, KBC dependencies, KAPP, actual JIT and existing AOT
routes. Update the owning language and library specifications on delivery.

## Phase 5. Measure construction and scale

Compare equivalent pure inputs using literals, explicit insertion,
`Vec::from` and `HashMap::from_entries`. Inspect MIR and Compact before
claiming removed work. Measure copies, calls with inlining off and on,
allocations, bytes, collections and elapsed time separately. Include
small nested inputs and a 10,000-element case. Record compilation,
verification, peak memory, KBC and native size. Keep repeat code size
independent of the count. For large all-constant, effect-free element lists
(e.g. `Vec::[1, 2, ..., 10000]`), evaluate a bulk constant-array copy path
(such as `from_const_slice` on the proven Std `Vec` impl) if per-element
`append`/`put` calls cause KBC, verification or JIT compile-time bloat and
identical ordering, identity and faults are proven.
These results belong to this feature's acceptance.

**Design references.** [Go composite literals](https://go.dev/ref/spec#Composite_literals)
pair explicit types with element lists for built-in shapes. The
[C# 12 collection expression proposal](https://github.com/dotnet/csharplang/blob/main/proposals/csharp-12.0/collection-expressions.md)
discusses capacity and insertion during construction. Kagari selects
declared protocols on an explicit target and fixes the order of user
calls so custom effects and traps remain predictable.
