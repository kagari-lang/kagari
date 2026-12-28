# Kagari Runtime Metadata and Reflection

This document defines Kagari's runtime metadata and optional reflection model.

The main goal is to provide the metadata needed by the compiler, VM, GC, host integration, tooling, and hot reload without turning ordinary Kagari code into a dynamic reflection-driven language.

Security rules are defined separately in [security.md](security.md).
Host interop rules are defined separately in [host-interop.md](host-interop.md).
Runtime model rules are defined separately in [runtime.md](runtime.md).

## Core Position

Kagari needs runtime metadata.
Kagari does not require general script-visible runtime reflection as part of the core game-logic programming model.

Ordinary Kagari code uses:

- static types
- ordinary field and method access
- traits or interfaces
- generated registration tables
- direct Host field and method access
- explicit host APIs

Ordinary game logic does not depend on:

- string-based field lookup
- reflection-based field writes
- dynamic method invocation through reflection
- reflection as the trait dispatch mechanism

Reflection may exist as an declared API for debugging, editor tools, diagnostics, inspection, migration tools, and privileged host-controlled workflows.

## Design Goals

- provide stable runtime type identity
- support GC tracing and value layout metadata
- support host type and function registration
- support Host field validation and hot reload compatibility checks
- support debugger, editor, and GM tooling inspection
- share type identity with trait/interface dispatch and downcast
- keep ordinary script execution statically typed and predictable
- keep host reflection bound to declared metadata and adapters

## Non-Goals

The core reflection model does not provide:

- unrestricted script-visible runtime reflection
- reflection-based mutation as the ordinary field write model
- automatic reflection for every host type
- unrestricted dynamic method invocation
- full generic-instantiation reflection
- compile-time metaprogramming through runtime reflection
- access to private or non-registered host state

## Metadata Layers

Kagari distinguishes four related but separate layers.

### Internal Runtime Metadata

Internal runtime metadata is required.
It is used by Kagari implementation components rather than ordinary scripts.

Examples:

- `TypeId`
- object layout metadata
- field and variant metadata
- method and trait/interface metadata
- GC trace descriptors
- host type registration metadata
- checked Host field identities and schemas
- ABI fingerprints
- module epoch metadata

This layer is part of the runtime contract even when script-visible reflection is disabled.

### Compile-Time Metadata

Compile-time metadata comes from declarations, attributes, and host binding descriptions.

The frontend retains [structured attributes](syntax.md#module-structure)
on source declarations selected by the active configuration. The
[compile-time reflection SDK](../architecture/compile-time-reflection.md)
lets Rust tools inspect those declarations and request checked signatures.
It keeps repeated attributes and arguments in source order. Frameworks
interpret their own qualified paths and keys. The built-in `meta` form
remains available.

```text
#[meta(schema = "point")]
pub struct Point {
    #[meta(rename = "horizontal")]
    pub val x: i32,
    pub val y: i32,
}
```

Tools can generate handler registration tables, persistence and editor
schemas, validation tables and hot reload ABI fingerprints from these inputs.

Generated sources undergo normal visibility and type checking. Reading
private declarations grants no additional access to generated code.
Source attributes alone publish no runtime metadata or script APIs.

### Host and Tooling Introspection

Host and tooling introspection may inspect registered metadata.

Examples:

- debugger object inspectors
- editor property panels
- schema generation tools
- hot reload compatibility reports
- migration tools
- host-installed GM tools

This layer may expose richer metadata than ordinary scripts can access.
It observes declared metadata and member access rules.

### Script-Visible Reflection

Script-visible reflection uses declared metadata. Mutation requires a writable
member and appropriate adapter; metadata inspection does not create either.
Dynamic invocation is a separate feature, not implied by metadata access.

## Core Metadata Model

The central metadata object is `TypeInfo`.

Conceptually:

```text
TypeInfo {
  id: TypeId,
  name: String,
  kind: TypeKind,
  fields: [FieldInfo],
  variants: [VariantInfo],
  methods: [MethodInfo],
  traits: [TraitInfo],
  abi_fingerprint: AbiFingerprint
}
```

The layout is implementation-defined.
The important capabilities are:

- stable type identity within a module epoch
- structural metadata for registered fields and variants
- method and trait/interface metadata
- layout information for GC and VM use
- comparison data for hot reload validation
- Host registration and field validation support

## Type Identity

Runtime type identity is unified.

The same concrete type identity is used by:

- runtime metadata lookup
- trait/interface dispatch metadata
- `is<T>`
- `downcast<T>`
- host type registration
- Host field receiver and value validation
- hot reload compatibility checks

Type identity rules:

- every runtime object or host-registered value has a concrete `TypeId`
- `TypeId` values are stable within a module epoch
- cross-epoch compatibility is determined through fingerprints or explicit compatibility rules
- downcast succeeds by comparing concrete runtime type identity

This prevents the runtime from growing multiple incompatible type identity systems.

## Type Kinds

The metadata system distinguishes at least:

- primitive
- tuple
- array or list
- map
- ordinary struct or value struct, preserving the exact category
- enum
- function
- trait or interface
- dynamic interface object, if represented separately
- host object

This does not require exposing an exhaustive user-facing enum.
The runtime and tooling layers need a clear internal classification.

## Field Metadata

An authorized read of a value struct returns a shallow snapshot.
Its own fields have no setters. An enclosing writable slot may still
accept a complete value under its existing permissions. Boxing exposes
neither extra metadata nor identity.

Field metadata is useful for validation, tooling, hot reload and direct Host field access.

Conceptually:

```text
FieldInfo {
  id: FieldId,
  name: String,
  ty: TypeId,
  readable: bool,
  writable: bool,
  visibility: Visibility,
    abi_fingerprint: AbiFingerprint
}
```

Field metadata supports:

- static field existence checks
- type checking
- field visibility diagnostics
- GC layout and tracing
- serialization and persistence schemas
- validation of checked Host field identities
- hot reload layout comparison

For host-owned state, field metadata does not imply that scripts receive Rust field references.
Ordinary Host field access requires a matching binding; metadata is not that binding.

## Variant Metadata

Enum metadata exposes enough information for tooling, pattern validation, serialization, and hot reload.

Conceptually:

```text
VariantInfo {
  id: VariantId,
  name: String,
  fields: [FieldInfo],
  tag: VariantTag,
  abi_fingerprint: AbiFingerprint
}
```

The runtime may use variant metadata for:

- active variant inspection in tooling
- serialization helpers
- migration checks
- debugger displays
- pattern-match validation support

## Method Metadata

Method metadata is descriptive.

Conceptually:

```text
MethodInfo {
  id: MethodId,
  name: String,
  params: [ParameterInfo],
  return_type: TypeId,
  origin: MethodOrigin,
  abi_fingerprint: AbiFingerprint
}
```

Method metadata is useful for:

- editor completion
- documentation tooling
- host registration
- ABI validation
- trait/interface dispatch table construction

Metadata about a method does not imply unrestricted dynamic invocation of that method.

## Relationship to Direct Host Access

`player.hp = 12` uses the exact field identity chosen by the compiler and the
installed setter. It does not ask reflection to look up `hp` or grant write access.
The Rust Runtime inspection APIs operate on supported Kagari heap objects,
including ordinary structs declared by Native modules. External Rust state remains
behind the installed [Host field bindings and methods](host-interop.md#kagari-side-semantics).
Field metadata alone does not install a reflective accessor or authorize it to
inspect or mutate external storage.

## Optional Script Reflection

Kagari does not currently provide script reflection. The old special-cased
`type_of`, `get_field`, `set_field`, and `set_index` calls were retired without
replacement. Ordinary field/index syntax remains checked and does not require
reflection. Runtime metadata, Rust Host access and debugger inspection remain
available independently.

Script-visible reflection requires a separate design. Enumerating field names
and instantiated declared types, reading a value as a caller-supplied type, and
reading a value of unknown type are distinct use cases. No API, module name or
first-release scope is committed. Metadata access alone grants neither value
access nor mutation authority.

## Reflective Reads

Reflective reads operate on declared members and adapters.

When provided, reflective reads:

- only access members registered for reflection
- perform runtime type checks
- respect declared visibility and installed adapters
- return result-like errors rather than panicking on normal misuse

Reflective reads are useful for:

- debuggers
- inspectors
- editor previews
- diagnostic logging
- privileged tools

Reflective reads do not replace ordinary typed field access in game logic.

## Reflective Writes

Reflective writes require declared writable members and supported adapters.

Reflective writes require:

- host type opt-in
- field-level write exposure
- runtime type checking
- host validation hooks
- audit or diagnostics support when appropriate

Reflective writes must not bypass declared Host access and readonly capability.
Ordinary script mutation uses direct Host field writes or declared methods.

## Dynamic Invocation

Dynamic method invocation is excluded from the initial reflection scope.

It introduces complexity around:

- overload or candidate selection
- generic method instantiation
- runtime argument conversion
- declared interface checks
- error reporting
- hot reload ABI compatibility

Metadata reflection does not provide dynamic invocation.

## Relationship to Traits and Interfaces

Reflection and traits/interfaces are related but not conflated.

Layer split:

- traits or interfaces define callable capability sets
- dispatch uses static resolution or runtime vtables
- reflection exposes metadata about those capability sets
- downcast uses concrete runtime type identity

Reflection is not the mechanism that resolves normal method calls or trait/interface dispatch.

For dynamic interface values, metadata may expose:

- the interface type
- the concrete underlying type, when policy permits
- the methods available through the interface

## Relationship to Hot Reload

Runtime metadata is especially important for hot reload.

It supports:

- public function ABI comparison
- type layout comparison
- field and variant compatibility checks
- Host schema and field contract validation
- state migration tooling
- debugger and editor updates across epochs

Metadata supports:

- type ids stable within an epoch
- ABI fingerprints across epochs
- field-name and field-id matching for migration tools
- Host field binding compatibility checks

Reflection metadata from old epochs may remain reachable while old module code or values are still reachable.
Normal GC and module epoch lifetime rules determine when old metadata can be reclaimed.

## Host Interoperability

Host objects do not automatically expose reflection.

Host behavior:

- host types are opaque by default
- host type names may be exposed independently from fields
- selected fields may be exposed for metadata inspection
- selected fields may be exposed through installed direct field bindings
- reflective read access is a separate opt-in
- reflective write access is a separate privileged opt-in

This keeps the host application in control of what scripts and tools can observe or modify.

## Access Control

Reflection must not silently bypass visibility or host exposure rules.

Access controls:

- installed declarations and member access rules govern reflection
- host registrations decide which types and members are exposed
- field and method metadata carry read/write/invoke policy

If a member is not registered for reflection, reflective APIs behave as if it is unavailable.

## Runtime Helpers

The runtime may still contain helper operations such as:

- `ReflectTypeOf`
- `ReflectGetField`
- `ReflectSetField`
- `ReflectInvoke`

These helpers are implementation details for declared reflection APIs and tooling integration.
They are not the preferred lowering target for ordinary typed field access, direct Host field writes, or trait/interface dispatch.

## Initial Feature Set

The initial metadata and reflection scope includes:

- runtime `TypeId`
- `TypeInfo` registry
- field, variant, method, and trait/interface metadata
- host type metadata registration
- metadata needed for GC tracing
- metadata needed for Host field validation
- metadata needed for hot reload ABI fingerprints

- optional read-only metadata objects for tooling and diagnostics

## Initial Scope Exclusions

The initial metadata and reflection scope excludes:

- script-visible runtime reflection (separate design)
- reflection-based field mutation in ordinary game logic
- unrestricted reflective writes
- unrestricted dynamic invocation
- automatic reflection for all host types
- generic reflection over every instantiation
- reflection as the mechanism for ordinary trait/interface dispatch
- reflection as the mechanism for ordinary host-backed field mutation

## Implementation Phases

The implementation can be staged in this order:

1. runtime `TypeId`
2. internal `TypeInfo` registry
3. GC layout and trace metadata
4. host type metadata registration
5. field and variant metadata
6. checked Host field metadata
7. ABI fingerprints for hot reload validation

Any script-facing metadata or value-access API requires separate design before
implementation.
