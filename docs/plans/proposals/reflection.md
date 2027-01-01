# Reflection: conditional source queries and runtime proposals

[CT1–CT2](../../architecture/compile-time-reflection.md) read selected declarations
and recorded signatures. [Runtime reflection](../../spec/reflection.md) already
provides restricted typed access in Rust. The extensions below are **not
implemented contracts**. The [roadmap](../../implementation-roadmap.md) owns
activation. Specify any portable change in the [bytecode chapters](../../spec/bytecode.md)
before implementing it.

## CT3 — Conditional extensions

Require a concrete consumer before offering caller-constructed generic
applications or general trait proofs. Sema would need a signature-depth
query preserving binder identity through nested substitution, conditional
bounds and shadowing. Distinguish proven, caller-bound, unsatisfied, open
and invalid obligations. Listing implementations cannot answer that query.

An optional [Serde adapter](https://serde.rs/impl-deserializer.html) could
present named arguments as map entries. Reuse checked literal decoding and
sites. Reject duplicates **before** map insertion and report unknown keys at
their arguments. Paths, mixed forms and nested lists still need raw views.
Do not serialize HIR, round-trip through JSON or build a second metadata tree.

## 1. Architectural Position & Plane Split

A source tool may know every written field. A shipping image may lack source,
private names and unused generic applications. An actor may deny access even
when a member has metadata. Keep three decisions separate:

- **RF1:** which public descriptions survive compilation, stripping and
  publication, and which concrete exports a Host may enumerate.
- **RF2:** how to inspect one live object graph or change an authorized slot
  without exposing raw storage or silently retaining the graph.
- **RF3:** whether scripts need a type key and diagnostic name. This would
  not grant field lookup, writes, dynamic invocation or downcast authority.

## RF1 — Export descriptions and publication

A `#[editor::label("Score")]` edit that changes no executable body is the distinguishing
case. An old function name still resolving does not prove that a field's
new annotation reached the actor. Address every stage:

1. Define the accepted metadata shape, visibility, duplicate and ordering
   rules in Sema. Reject duplicate keys or merge deterministically before
   emission. [Admission](../../../crates/kagari-bytecode/src/program/sections/admit.rs)
   can discard the **whole** optional section on one invalid subject or
   duplicate. Do not rely on that as the source diagnostic.
2. Carry selected descriptions through checked declarations, compiler
   handoff, separately produced library inputs and final Compact emission.
   Specify interning and bounds for values. Never emit private declarations,
   fields or methods as public descriptions. An inherent public method needs
   its concrete function subject, **not** `Subject::Method`, which names a
   trait-view ordinal. Cover parameters and re-exports too.
3. Detect metadata-only additions, changes and removals independently of
   executable invalidation. Specify what omission means in a partial patch.
   [Patch resolution](../../../crates/kagari-bytecode/src/patch/resolve.rs) remaps
   function and parameter references; also account for module relocation,
   static row offsets after prepended cell references and removed reference-only
   functions. Do not leave discarded rows addressable.
4. Carry installed types referenced only by descriptions through patch scope
   and encoding. Verify type, field and variant subjects against the exact
   predecessor layouts. Extend [description storage](../../../crates/kagari-runtime/src/code/reload/descriptions.rs)
   beyond function labels. Merge deltas with untouched descriptions in the
   same publication as code. Rejected, stale or cancelled updates must not
   expose a partial metadata change. Keep older selections readable for
   retained bodies; never mutate installed type layouts through metadata.
5. A proposed `--strip-meta` would need both `kg compile` and `kg build`,
   cache-key separation and actual omission of Section 2. Removing attached
   source or watches is not the same operation. Compare stripped and retained
   execution, access, fault and reload behavior with independent bytecode.

For proposed SDK `Program` queries, enumerate concrete linked
applications in **one committed snapshot**, not generic templates. Walk
cyclic and diamond re-exports with a visited set, deduplicate by canonical
applied identity and distinguish `Box<i32>` from `Box<bool>`. Select by
path plus exact arguments. Respect the installation's `Hidden`, `TypeNameOnly`
and `Metadata` Host policies, never an image-supplied permission. Exercise
structs, value structs, enums and opted-in Host types.

A proposed portable layout fingerprint needs a canonical recursion break
by definition and applied arguments. Include struct kind, field order, count,
types, mutability and visibility; omit private names from presentation and
fingerprint inputs but detect private shape changes. Include enum variant
order, names, shapes, labels and payload types. Exclude pointer width and
physical buffer choices. A fingerprint is not a cast or permission check.

## RF2 — Owned inspection versus live access

A panel needs a bounded, owned snapshot. An interactive tree needs a live
child only when expanded. Do not implement the former by repeatedly rooting
every child of a `&self` traversal.

- **Snapshot proposal:** borrow the actor immutably; read inline scalar
  storage directly, without managed allocations or root-table growth. Apply
  conversion limits and cancellation to traversal and owned output. Preserve
  scalar types, strings, public struct fields, active variants and payloads,
  array lengths and tuple positions. Represent depth limits, cycles and opaque
  values distinctly. Closures, Futures, interfaces, Host handles and private
  data do not become traversable because an inspector exists.
- **Representation controls:** distinguish true ancestor cycles from shared
  siblings, immediates and direct wrappers aliasing their payload. Cover
  `Boxed` including empty variants, `Scalar`, `Direct` and `Nested` enum
  storage with independent fixtures. Use verified layouts, not a guessed
  object header. Measure root counts on success, failure and cancellation.
- **Shallow proposal:** extend dynamic values with an enum root, existing
  `IndexedRoot` and opaque results. For enums require exact `Ty`, lineage
  and actor root ownership; an immediate or payload alias has no independent
  struct-generation header. Read the active variant before payload access.
  Retain children only on demand and release them on collapse or invalidation.
- **Mutation:** require the same [access checks](../../spec/reflection.md#access-control)
  as typed access, including exact carrier, public writable field, generation,
  storage checks and GC barriers. Refuse value-struct mutation, stale roots,
  private fields and borrowed or non-storable Host values. Verify that rejection
  leaves all aliases unchanged. No call into arbitrary script during traversal.

## RF3 — Script type keys, not conversion authority

`core::reflect`, `TypeId::of::<T>()` and `type_name::<T>()` are candidate
spellings. Decide whether a sealed value struct with a verified construction
operation or a dedicated scalar best fits transport. A private field alone
cannot prevent independent bytecode constructing a forged key. Account for
logical reference-bank versus physical scalar-product storage and test
unauthorized construction. No opcode, raw key width or encoding is approved.

Define deterministic canonicalization across processes, aliases and compatible
reloads, including package, module, definition occurrence and realization,
nominal kind, parameters, associated types, ranges, callable signatures,
traits and builtins. Test different applications and same-spelled distinct
owners. Do not expose a randomized in-process hash as stable identity. Decide
collision semantics before promising equality. A name is diagnostic text,
not a stable key; avoid private-name leakage and unqueried string retention.
Check behavior even with descriptions stripped.

[DC01–DC04](interface-downcast.md) own interface tests and recovery.
Any proposed unbox must independently check a verified closed destination,
representation and actual concrete receiver even when a preceding test is
absent. A script hash cannot authorize it. Evaluate lineage-local identities
across supertrait upcasts and retained old boxes without assuming spare header
space. Cover scalar, reference, value-struct and inline enum receivers, and
reject a forged mismatch safely. Resolve reboxing depth, intrinsic-name
collisions, `Never`, revoked Host handles and whether `Option<HostType>` can
be stored **before** admitting such targets. No parallel downcast plan here.
