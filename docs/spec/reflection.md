# Source reflection and runtime metadata

Kagari supports two distinct Rust operations: inspecting declarations in a
source snapshot and accessing selected values in a live actor. Neither
operation exposes general reflection to scripts. In particular, reading a
private field declaration from source does not authorize reading that field
from a running object.

## Compile-time reflection

With `kagari-reflect`, select an explicit package in one immutable
`ProjectView`. `Declarations::for_package` exposes selected source declarations,
including non-public members, written types, source sites and retained
[attributes](syntax.md#module-structure). Source ranges are half-open UTF-8
byte ranges in that revision. A declaration inventory is not proof of valid
signatures or bodies.

`Declarations::signatures` requests Sema's shared signature facts, not body
checking. Resolve recorded occurrences and applied declarations against the
same snapshot. Distinguish an invalid signature environment, an unavailable
fact and cancellation. An implementation listing is not a general proof of
trait satisfaction. After an edit, rebind handles in the new view. Generated
source has ordinary visibility, typing and publication requirements. See the
[generator guide](../architecture/compile-time-reflection.md) for input
selection, access examples and cleanup.

## Runtime metadata

Executable layouts, type applications, interface mappings, GC descriptors,
Host requirements and reload compatibility serve execution. They are not a
public enumeration API. The [public path](embedding-api.md#installed-programs-and-public-paths)
queries `function_metadata` and `public_type` describe an installed surface.
They do not enumerate uninstantiated templates or synthesize a new application.
Use the exact applied type and installation, not a display name, field offset,
process hash or a source-local declaration handle.

Optional [Compact descriptions](bytecode/encoding.md#optional-sections) do
not supply executable validity or Host authority. For example, duplicate
subjects or duplicate keys on one subject can invalidate the whole optional
reflection section. [Section admission](../../crates/kagari-bytecode/src/program/sections/admit.rs)
and [verification](../../crates/kagari-bytecode/src/verify.rs) distinguish
this from a malformed executable. This does not waive framing or resource
checks. A retained source attribute is not a promise of runtime metadata.

## Access control

The [Runtime accessors](../../crates/kagari-runtime/src/api/runtime/reflection.rs)
operate on supported actor roots. They do not execute script to find a member,
expose storage addresses or coerce a requested type. Keep the actual actor,
lineage, liveness, exact type, allocation generation where applicable, bounds,
access, storage, cancellation and GC checks. Managed results receive their
own roots; retaining a result does not require keeping the receiver alive.
Release roots when finished. A root retains identity, not frozen contents.

| Operation | Contract |
| --- | --- |
| `reflect_type_of` | Check a supported `ReflectedRoot` against the actor and return its canonical `Ty`. |
| `reflect_get_field::<T>` / `reflect_set_field::<T>` | Select a public field of a `StructRoot` by name. Require exact `T`; replacement requires writable `var` access. A rejected replacement commits nothing. |
| `bind_struct_field` / `StructRoot::bind_field` | Bind the public field once to its applied layout and allocation generation. `get`, `set` and their `_with_cancel` forms require mutable actor access and validate the receiver. The SDK preserves `ReflectionAccessError` in `Error::Reflection` and detects cancellation through it. A binding does not keep an instance alive. After publication, use `root.bind_field` for a retained older allocation. Unlike fields, ordinary bound methods select the current compatible implementation. |
| `get_struct_field_dynamic_rooted` | Check the receiver's actor and allocation generation, then read a declared public field by name without calling script. Return unit, an exact scalar, or an independent string or struct lease. Nested structs require an exported application in the receiver layout's binding snapshot; later exports do not widen it. |
| `reflect_indexed_field` | Root a public array or tuple field independently as an `IndexedRoot`. A typed array root can also convert to this handle. |
| `reflect_get_index::<T>` / `reflect_set_index::<T>` | Check the nonnegative index and exact element type. A successful array write returns a lease on the same mutated array. A tuple update returns a new tuple; the original is unchanged. |

For example, replacing a tuple element does not write the returned tuple
back into the parent field. Conversely, a `val` field does not freeze a
shared array reached through another permitted alias. See [indexed controls](../../crates/kagari-runtime/src/api/runtime/reflection/tests/indexed.rs).

Distinguish [access errors](../../crates/kagari-runtime/src/vm/aggregate.rs):
`Missing` includes non-public field names. `Unsupported` denotes a public field
without a dynamic carrier, including a non-exported nested type.
`Type`, `NotIndexed`, `ReadOnly` and `Generation` distinguish invalid operations. `Fault` retains execution
failures such as actor, bounds or cancellation errors. Binding has separate
lookup and signature errors. A matching spelling after [publication](embedding-api.md#hot-reload-api)
is not proof that a field binding from another generation fits. Check the
[retained object](../../crates/kagari-runtime/src/api/runtime/reflection/tests.rs),
not just the latest public metadata.

Host storage stays opaque except through [declared bindings](host-interop.md).
Descriptive metadata cannot install an adapter, make shared access mutable,
extend a scoped borrow or bypass a revoked capability. The same restrictions
apply to [debug watches](debugger.md#variable-inspection). Ordinary typed
method binding and interface dispatch are not dynamic invocation by name.

## Optional Script Reflection

No script reflection API is available. Use ordinary checked field and index
syntax. The [RF proposals](../plans/proposals/reflection.md#1-architectural-position--plane-split)
for metadata propagation, export enumeration, dynamic inspection and a
script type key are not part of this contract. Neither `is` nor `downcast`
is supplied by reflection; [interface recovery](../plans/proposals/interface-downcast.md)
is a separate proposal. No descriptive key can justify an unchecked cast,
runtime type mutation or publication bypass.
