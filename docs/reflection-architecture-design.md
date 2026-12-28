# Compile-time reflection and runtime metadata

The [Rust SDK guide](architecture/compile-time-reflection.md) describes
the implemented source queries. The [runtime proposal](#1-architectural-position--plane-split)
remains deferred. Its RF1–RF3 phases have separate acceptance criteria.
[Reflection semantics](spec/reflection.md) and the
[downcast plan](interface-downcast-plan.md) retain their existing scope.

## Compile-time reflection

CT1 and CT2 are implemented in [`kagari-reflect`](../crates/kagari-reflect/src/lib.rs).
The package loader selects inputs, HIR retains written declarations and
Sema owns their meaning. The SDK borrows these facts in an immutable
project view. Generators own the output policy and the next build checks
ordinary source. [Tool namespaces](spec/syntax.md#module-structure) are open.
The [lint migration](check-and-lint-architecture-design.md) owns any change
from the existing exact `tool::allow`, `tool::warn` and `tool::deny` paths.
A qualified attribute's last segment alone never selects a lint policy.

### Design references

Rust 1.92.0's rust-analyzer separates a mutable
[`AnalysisHost`](https://github.com/rust-lang/rust/blob/1.92.0/src/tools/rust-analyzer/crates/ide/src/lib.rs#L154-L179)
from a queryable snapshot. Its host cancels outstanding snapshots on edits.
Kagari uses its existing immutable project views and explicit cancellation.
A consumer can keep an older view while rebinding a newer one. There is no
separate reflection cache. The [Rust Reference on tool attributes](https://doc.rust-lang.org/reference/attributes.html#tool-attributes)
assigns interpretation to the first path segment. Kagari accepts open
namespaces so a standalone generator need not install a compiler plugin.

### Delivery and acceptance

Local CT2c acceptance covered the SDK, its Rust example, the
[embedded and generated-source clients](../crates/kagari-cli/tests/reflection.rs)
and targeted syntax, HIR, Sema, lint and completion regressions. The
generator ran in a fresh build after annotation and import edits. Moving
its private read to a sibling produced E0101. A raw snapshot with a missing
or repeated child now fails at the module header. The standalone dependency
graph ends at Sema. The CLI uses the SDK only in tests.

The [local repository checks](../AGENTS.md#validation-and-execution)
passed with no carried failures. Full workspace tests and the exhaustive
feature, platform and backend matrices remain with CI.

### CT3 — Conditional extensions

Add caller-created generic applications or general trait proofs only for a
concrete consumer and a signature-depth Sema query. Preserve binder identity
and distinguish proven, caller-bound, unsatisfied, open and invalid
obligations. Exercise nested substitutions and conditional bounds at that
point. Enumerating declared implementations cannot answer these questions.

#### Optional Serde adapter

Defer schema-based decoding until a consumer needs it. A possible optional
adapter can supply named arguments as [Serde map entries](https://serde.rs/impl-deserializer.html)
using the same checked scalar reads and source sites. Reject duplicate
keys before a map can overwrite them and locate unknown keys at their
arguments. Keep raw reads for paths, mixed forms and nested lists. This
requires no HIR serialization derives, JSON round trip or second metadata
tree.

---

## 1. Architectural Position & Plane Split

The runtime proposal separates reflection along the Host ↔ Script boundary while
preserving the **8-byte `ObjHeader`**, JIT escape analysis, `dead_code` static
analysis, and untrusted `.kbc` verification safety:

| Plane | Capabilities | Constraints |
| --- | --- | --- |
| **Host / Tooling Plane (Rust SDK & `.kbc` Section 2)** | 1. Enumerate all linked exported functions, types (`struct`, `value struct`, `enum`, opted-in `host`), and `#[meta(...)]` annotations;<br>2. Full `TypeInfo` descriptors (public fields, enum variants, portable cycle-safe `abi_fingerprint`, `#[meta]` attributes);<br>3. Pure `&self` zero-rooting `Runtime::inspect_snapshot(...)` (modeled on `vm/strings/aggregate.rs`) PLUS shallow `&mut self` lazy dynamic accessors/mutators (`StructRoot`, `EnumRoot`, existing `IndexedRoot`). | Zero cost on ordinary script execution; `#[meta]` and descriptive labels live in optional `.kbc` Section 2 (`program.reflection`) and can be stripped in release builds (`--strip-meta`) without affecting execution. |
| **Script Plane (`core::reflect` + existing `DC01–DC04` Downcast)** | 1. `core::reflect::{TypeId, type_name}` (`TypeId::of::<T>()` & `type_name::<T>()`);<br>2. Interface concrete type test & recovery (`ev.is::<T>()`, `ev.downcast::<T>()` — **owned by [interface-downcast-plan.md](interface-downcast-plan.md) `DC01–DC04`**, using verified `Ty` + collision-free linker-assigned `ConcreteTypeId(u32)`, NEVER a 64-bit hash!);<br>3. Compile-time `#[derive(Debug, PartialEq, Eq, Hash)]` for zero-overhead printing/comparison/hashing. | **No** script-visible string field lookup/mutation (`get_field("hp")` / `set_field("hp", v)`), **no** dynamic method invocation, and **no** `ObjHeader` expansion. |

### Existing Foundation Reused (Verified Against `main`)

1. **`.kbc` Section 2 (`CompactProgram.reflection: Option<Vec<sections::Item>>`):**
   Wire encode/decode and admission exist ([sections.rs:41-58](../crates/kagari-bytecode/src/program/sections.rs#L41-L58)),
   but currently emit only `Function`/`Parameter` names with empty `attributes`
   ([exports.rs:264-275](../crates/kagari-compiler/src/bytecode/compact_emit/metadata/exports.rs#L264-L275))
   and require 6 concrete plumbing fixes for full `#[meta(...)]` + hot-reload
   support (§2.1).
2. **Host `StructRoot`, `StructField<T>`, `IndexedRoot`, `InterfaceRoot`, `Func`:**
   Already implemented in [api/program.rs:170-210](../crates/kagari-runtime/src/api/program.rs#L170-L210),
   [api/runtime/reflection.rs:169, 318-435](../crates/kagari-runtime/src/api/runtime/reflection.rs#L169),
   and [api/runtime/dynamic.rs](../crates/kagari-runtime/src/api/runtime/dynamic.rs).
3. **Existing 4-way `EnumStorage` & `EnumContract`:**
   [verify/layout.rs:32-42](../crates/kagari-bytecode/src/verify/layout.rs#L32-L42)
   already defines `EnumStorage::{Boxed, Scalar, Direct(u8), Nested { tag: u16, child: PackedEnum }}`,
   and [vm/native/enumeration.rs:163-196](../crates/kagari-runtime/src/vm/native/enumeration.rs#L163-L196)
   + [vm/strings/aggregate.rs:65-97](../crates/kagari-runtime/src/vm/strings/aggregate.rs#L65-L97)
   already decode all 4 variants cleanly.

---

## 2. Pillar 1 — `#[meta(...)]` Pipeline, Section 2 Fixes & Host Export Enumeration

### 2.1 Six Concrete Prerequisites to Make `.kbc` Section 2 + `#[meta(...)]` Sound

Auditing `kagari-hir`, `kagari-sema`, `kagari-mir`, `kagari-bytecode`, and
`kagari-runtime` uncovered 6 real pipeline gaps that **RF1** must resolve
explicitly:

1. **Plumb `#[meta(...)]` through Sema → MIR → `.unit` → `compact_emit`:**
   Today HIR `AttributeFact`s are dropped before `VerifiedMirModule`,
   `PublicItem`, and library `.unit` metadata (`crates/kagari-compiler/src/source/unit.rs`).
   Carry validated `#[meta(...)]` entries for exported declarations/members into
   `PublicItem` / `.unit` metadata so `compact_emit/metadata/exports.rs` can
   emit them into Section 2.
2. **Validate `#[meta(...)]` in Sema (prevent silent Section 2 wipeout!):**
   [admit.rs:70-79](../crates/kagari-bytecode/src/program/sections/admit.rs#L70-L79)
   rejects duplicate `Subject`s and duplicate attribute keys — and
   [verify.rs:538-540](../crates/kagari-bytecode/src/verify.rs#L538-L540)
   **silently sets `program.reflection = None` for the entire program** on any
   single violation! Sema (`language/attributes.rs:37`) must validate
   `#[meta(...)]` syntax and duplicate keys (or deterministically merge repeated
   `#[meta(...)]` blocks into canonical unique keys / structured values) before
   emission. Also intern attribute value strings in
   [wire/encode/sections.rs:146-148](../crates/kagari-bytecode/src/wire/encode/sections.rs#L146-L148)
   instead of writing raw inline blobs.
3. **Inherent methods use `Subject::Function(FunctionRef)` (NOT `Subject::Method`):**
   [admit.rs:58-63](../crates/kagari-bytecode/src/program/sections/admit.rs#L58-L63)
   restricts `Subject::Method(ty, ordinal)` strictly to `TyKind::Trait(view)`
   interface methods (emitting `Subject::Method` on a struct/enum inherent
   method silently wipes out all of Section 2!). Emit inherent `pub` methods via
   their concrete `Subject::Function(FunctionRef)` (matching `ExportTarget::Member`).
4. **Fix all 4 hot-reload Section 2 gaps:**
   - **Detect `#[meta]`-only edits in Sema:** Teach
     [sema/program/update.rs](../crates/kagari-sema/src/program/update.rs#L413-L478)
     / `declarations.rs` to record exported declarations whose `#[meta(...)]`
     changed into the patch's Section 2 delta (otherwise editing `#[meta(...)]`
     produces an empty patch and is silently ignored!).
   - **Remap ALL subjects in [patch/resolve.rs:202-209](../crates/kagari-bytecode/src/patch/resolve.rs#L202-L209):**
     Remap `Subject::Static(row)` (accounting for `part.cell_refs.len()`
     prepended by [patch/scope.rs:172-202](../crates/kagari-bytecode/src/patch/scope.rs#L172-L202)),
     `Subject::Module`, and skip/exclude stripped `Function::Reference` entries
     (which otherwise have `id.index() >= program.functions.len()` and nuke
     Section 2!).
   - **Allow installed types in patch Section 2:** Seed `patch/scope.rs::types`
     and `wire/encode/patch.rs` type tables with installed `Ty`s referenced by
     `patch.reflection`, and let `verify_patch` admit `Subject::{Type, Field,
     Variant}` against the base lineage's installed layouts.
   - **Runtime storage & partial-patch merge:** Extend
     [code/reload/descriptions.rs](../crates/kagari-runtime/src/code/reload/descriptions.rs)
     beyond function `Labels` to store and incrementally merge
     `Type`/`Field`/`Variant`/`Static`/`Module` metadata and `MetaMap`s across
     patches.
5. **Real `--strip-meta` support on BOTH `kg compile` and `kg build`:**
   Today `kg compile --strip-debug` ([standalone.rs:90-93](../crates/kagari-cli/src/standalone.rs#L90-L93))
   only omits external `SourcePackage` text, leaving Section 2 intact, and
   `kg build` has no strip flag. Add `--strip-meta` (included in
   `standalone/cache.rs` cache keys) that sets `program.reflection = None` prior
   to encoding.
6. **Private items never emitted:** Private declarations, private fields, and
   private methods are never written to Section 2.

### 2.2 Host Export Enumeration & `TypeInfo` APIs (`Program` / `SharedProgram`)

```rust
impl Program { // and SharedProgram (on committed snapshot)
    /// Enumerate all linked exported concrete function applications & #[meta].
    pub fn exported_functions(&self) -> Vec<ExportedFunctionInfo>;

    /// Enumerate all linked exported concrete types (struct, value struct, enum,
    /// and Host types permitted by HostReflectionPolicy) & #[meta].
    pub fn exported_types(&self) -> Vec<TypeInfo>;

    /// Inspect any linked exported type by exact path (handles struct, value struct, enum, host).
    pub fn type_info(&self, path: &str, arguments: &[Ty]) -> Result<TypeInfo, TypeMetadataError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TypeInfoKind {
    Struct(StructInfo),
    ValueStruct(StructInfo),
    Enum(EnumInfo),
    /// Exposed per HostReflectionPolicy:
    /// - Hidden       -> omitted from exported_types() / type_info()
    /// - TypeNameOnly -> Host(HostTypeInfo { fields: [] })
    /// - Metadata     -> Host(HostTypeInfo { fields: declared host fields })
    Host(HostTypeInfo),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeInfo {
    /// Canonical primary export path (plus any public alias paths, deduplicated with cycle detection).
    pub path: String,
    pub aliases: Vec<String>,
    pub ty: Ty,
    pub kind: TypeInfoKind,
    /// Portable, cycle-safe layout/ABI fingerprint (see rules below).
    pub abi_fingerprint: [u8; 32],
    pub meta: MetaMap,
}
```

- **Concrete linked applications only (honest Compact boundary):**
  Uninstantiated generic templates (`pub struct Box<T>`) have no Compact layout
  rows and are not returned. Instantiated generics emit one `TypeInfo` per
  linked concrete `Ty` (distinguished by `ty` arguments). Walking
  `Exports::names` (`kagari-bytecode/src/patch/exports.rs:20-35`) uses explicit
  visited-set **cycle detection** for cyclic/diamond `pub use` re-exports and
  deduplicates by canonical `Ty`.
- **`HostReflectionPolicy` (all 3 variants honored):** Queries
  `self.linked.image.host.bindings()` (`Hidden`, `TypeNameOnly`, `Metadata` in
  [declarations/host.rs:55-59](../crates/kagari-exec/src/declarations/host.rs#L55-L59)),
  never encoding Host policy into `.kbc`.
- **Portable, cycle-safe `abi_fingerprint: [u8; 32]`:** Computed via fixed-seed
  domain-separated hash over the **logical** layout graph (breaking nominal
  recursion cycles via canonical `DefinitionId` + concrete type arguments):
  - For structs: `is_value` (`struct` vs `value struct`), exact total field
    count, and for each field in declaration order: type + `mutable` +
    `visibility` + (field name **only** if `Visibility::Public`, so private
    field layout changes invalidate the fingerprint without leaking private
    field names!).
  - For enums: variant order/ordinals, variant names, `VariantShape`
    (`Positional` vs `Named(labels)`), and payload field types.
  - Independent of target pointer width (`32`/`64`) and `has_buffer` so
    fingerprints remain portable across host platforms.

---

## 3. Pillar 2 — Host Inspection (`InspectSnapshot` + `EnumRoot` + `IndexedRoot`)

To eliminate `&self` borrow conflicts, `RootSlab` pinning/OOM, and unboxed
`StoredField::Inline` GC allocations, split host inspection cleanly into **two
complementary APIs**:

### 3.1 Pure `&self`, Zero-Rooting `Runtime::inspect_snapshot` (For Panels, Debuggers & Snapshots)

Modeled directly on [vm/strings/aggregate.rs:28-144](../crates/kagari-runtime/src/vm/strings/aggregate.rs#L28-L144):

```rust
impl Runtime {
    /// Produce a bounded, cycle-safe owned inspection tree using `&self` ONLY.
    /// Mints ZERO `RootSlab` handles and triggers ZERO GC allocations
    /// (reads `StoredField::Inline` directly from `heap.scalars(receiver)`).
    pub fn inspect_snapshot(
        &self,
        target: &impl ReflectedRoot,
        cancel: &CancellationToken,
    ) -> Result<InspectSnapshot, ReflectionAccessError>;
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum InspectSnapshot {
    Unit,
    Bool(bool), Char(char),
    I8(i8), I16(i16), I32(i32), I64(i64),
    U8(u8), U16(u16), U32(u32), U64(u64),
    F32(f32), F64(f64),
    String(String),
    Struct { ty: Ty, is_value: bool, fields: Vec<SnapshotField> },
    Enum { ty: Ty, variant_index: u32, variant_name: String, payload: Vec<SnapshotField> },
    Array { ty: Ty, len: usize, elements: Vec<InspectSnapshot> },
    Tuple { ty: Ty, elements: Vec<InspectSnapshot> },
    Cycle { ty: Ty },       // back-edge detected cleanly without stack overflow
    DepthLimited { ty: Ty },
    Opaque { ty: Ty },      // closures, futures, interfaces, Host handles, private types
}
```

- **Enforces `ConversionLimits` + `CancellationToken`:** Protects Host UIs from
  cyclic graphs and unbounded trees; cycle detection tracks visited heap
  `GcSlot`s in a `HashSet<GcSlot>`, explicitly skipping `slot.is_inline()`
  immediate values and `EnumStorage::Direct(tag)` payload-aliasing wrappers
  (matching [vm/dto/types.rs:236-254](../crates/kagari-runtime/src/vm/dto/types.rs#L236-L254)).
- **Exact 4-way `EnumStorage` decoding:** Reuses `AggregateContracts::enumeration`
  and decodes all 4 real variants from [verify/layout.rs:32-42](../crates/kagari-bytecode/src/verify/layout.rs#L32-L42):
  `Boxed` (heap `ObjKind::Fields`/`WithTailHeader`, with empty variants as
  inline immediates on 64-bit), `Scalar` (odd-tagged immediate), `Direct(u8)`
  (unboxed `Struct`/`Array`/`Buffer` pointer aliasing payload), and
  `Nested { tag: u16, child: PackedEnum }` (`GcSlot::nested_enum` /
  `nested_payload`).

### 3.2 Shallow `&mut self` Dynamic Handles & Checked Mutators (`EnumRoot` + Existing `IndexedRoot`)

For interactive Inspector UIs that expand one node at a time or mutate a
`pub var` field without re-snapshotting the whole object:

- **`EnumRoot` (no `generation` field!):** Unlike `StructRoot` (which reads
  `ObjHeader` `struct_epoch`), enums have **no per-object epoch header**
  (`Boxed` uses `layout_tag` for variant ordinal; `Scalar`/`Nested`/empty
  variants are immediate words; `Direct(u8)` shares the payload header).
  `EnumRoot` therefore validates **lineage + actor `RootSlab` ownership + exact
  `Ty`** (matching existing `InterfaceRoot` in
  [api/runtime/reflection.rs:150-153](../crates/kagari-runtime/src/api/runtime/reflection.rs#L150-L153)),
  and wraps `TypedRoot` (since `GcHeap::root` already accepts both heap and
  inline non-null `GcSlot`s).
- **Reuse existing untyped `IndexedRoot` (`api/runtime/reflection.rs:169`):**
  Extend `ValType` and `Value` in [api/runtime/dynamic.rs:78-94](../crates/kagari-runtime/src/api/runtime/dynamic.rs#L78-L94)
  with:
  - `ValType::Enum(Ty)` / `Value::Enum(EnumRoot)`
  - `ValType::Indexed(Ty)` / `Value::Indexed(IndexedRoot)` (covers both
    `Array` and `Tuple`, avoiding invalid non-generic `ArrayRoot`!)
  - `Value::Opaque(Ty)` (so shallow dynamic field reads can represent closures,
    futures, Host handles, interfaces, or non-exported types cleanly without
    failing the whole object read).
- **Shallow `&mut self` dynamic APIs (all taking `cancel: &CancellationToken`):**
  - `Runtime::reflect_field_dynamic(&mut self, root: &StructRoot, name: &str, cancel) -> Result<Value, ReflectionAccessError>`
  - `Runtime::reflect_set_field_dynamic(&mut self, root: &StructRoot, name: &str, value: &Value, cancel) -> Result<(), ReflectionAccessError>`
    (checks `Visibility::Public`, `mutable == true`, `!is_value`, exact `Ty`,
    actor/generation, GC write barrier, and Host-storage rejection)
  - `Runtime::reflect_enum_variant(&self, root: &EnumRoot) -> Result<(u32, &str), ReflectionAccessError>`
  - `Runtime::reflect_enum_payload_dynamic(&mut self, root: &EnumRoot, index: usize, cancel) -> Result<Value, ReflectionAccessError>`

---

## 4. Pillar 3 — Script-Side Restrained Reflection & Verified Downcast Security

### 4.1 `core::reflect::{TypeId, type_name}` (Valid Kagari Syntax & Verified Bytecode)

Using actual Kagari surface syntax (bare trait names — **no** `dyn`, `val`
field modifiers, `#[derive(PartialEq, Eq, Hash, Debug)]` — **no** `Copy`/`Clone`,
and `::<T>()` turbofish):

```kagari
// In library/core/core/reflect.kgr:
#[derive(PartialEq, Eq, Hash, Debug)]
pub value struct TypeId {
    val raw: u64, // private: user code CANNOT forge `TypeId { raw: ... }`!
}

// Script usage:
use core::reflect::{TypeId, type_name};

val id: TypeId = TypeId::of::<Player>();
val name: String = type_name::<Player>();
```

**Bytecode & Dual-Bank ABI soundness (solving `SlotBank::Ref` + private-field visibility):**
- Because `TyKind::ValueStruct` lives in `SlotBank::Ref`
  ([representation.rs:148-153](../crates/kagari-exec/src/abi/representation.rs#L148-L153))
  and `MakeStruct` forbids external callers from constructing a struct with
  private fields ([aggregates.rs:46-55](../crates/kagari-bytecode/src/verify/structure/aggregates.rs#L46-L55)),
  `TypeId::of::<T>()` CANNOT lower to `LoadConst` + `MakeStruct` at external
  call sites.
- **Clean solution (two valid options — pick Option A as default):**
  - **Option A (Recommended):** Emit a dedicated verified opcode
    `LoadTypeId(dst: TypeId, type_idx)` where `kagari-bytecode` verifies
    `dst` has exact type `core::reflect::TypeId` and `type_idx` names a valid
    closed `Ty` (excluding `!` if disallowed, or admitting all closed `Ty`s
    uniformly). At link time the runtime binds the deterministic canonical
    128-bit or 64-bit value (and `Frame` component-home lowering places `TypeId`
    directly into its single `u64` scalar register via `GroupLayout::Product`!).
  - **Option B:** Represent `TypeId` as a tiny sealed builtin/opaque scalar
    value type (`BuiltinType::TypeId` in `SlotBank::Scalar`), allowing direct
    `LoadConst` without `ValueStruct` boxing. *(Evaluate during RF3 against
    `BuiltinType` churn; Option A keeps `BuiltinType` untouched!)*
- **Deterministic cross-reload canonical hash (NOT `RandomState`!):**
  Because `TyData.hash` and `DefinitionNode.hash` use process-randomized
  `RandomState`, compute `TypeId`'s canonical hash with a fixed-seed
  domain-separated cryptographic/64-bit hash (e.g. BLAKE3 truncated or
  `u128` `[u64; 2]`) over the **complete** canonical `Ty` grammar:
  `PackageId`, `ModuleIdentity`, `DefinitionId` (including `occurrence`),
  `CompactModule::realization_of`, `Struct` vs `ValueStruct`, `NativeObject` vs
  `Host`, `NominalTy.arguments`, `NominalTy.associated_types`, `RangeKind`,
  `Function`, `BuiltinType`, and `Trait` — after resolving all type aliases!
  **Crucial invariant:** `TypeId` is a **script-facing identity key only**
  (e.g., for `HashMap<TypeId, Component>`); it is **NEVER trusted by the VM or
  JIT to guard any unsafe memory cast or unboxing!**
- **`type_name::<T>()` contract:** Explicitly documented as **best-effort
  diagnostic display text** (non-stable across refactoring; omits private module
  internals if stripped or uses canonical declaration path when present; emits a
  leased string constant only at sites where `type_name` is actually invoked).

### 4.2 Interface `is::<T>()` & `downcast::<T>()` — Delegated to `DC01–DC04` (No Parallel Queue!)

Per `AGENTS.md` (*"do not create parallel queues"*), interface type tests and
recovery (`ev.is::<T>() -> bool`, `ev.downcast::<T>() -> Option<T>`) remain
**owned by [interface-downcast-plan.md](interface-downcast-plan.md) (`DC01–DC04`)**.
This section records the **Compact/Runtime security and architecture contract**
established by Red-Team #2 so `DC01–DC04` shares zero-overhead infrastructure
with reflection cleanly:

1. **Zero sandbox escape & zero hash-collision UB (verified `Ty` + linker `ConcreteTypeId(u32)`):**
   - **Never** pass a raw `u64` `TypeId` hash into a downcast opcode.
   - Split into two verified instructions mirroring `TestEnumVariant` +
     `GetEnumPayloadScalar/Ref` ([word.rs:94-96, 314-318](../crates/kagari-bytecode/src/word.rs#L94-L96)):
     - **`InterfaceIs(dst: Bool, r_iface: Trait, type_idx)`**: Verifier proves
       `r_iface` is `TyKind::Trait(_)`, `dst` is `Bool`, and `type_idx` names a
       valid closed `Ty` (unrelated concrete types are permitted and evaluate to
       `false`!).
     - **`InterfaceUnboxScalar` / `InterfaceUnboxRef` (`dst: T, r_iface: Trait`)**:
       Verifier derives `T` directly from `dst`'s verified `SlotType::Value(T)`
       and proves `SlotBank::for_value(T)`. Runtime **dynamically rechecks**
       `applications[app_id].receiver_type == expected_concrete_id` (trapping
       with `Fault::InvalidInterface` on mismatch so forged `.kbc` calling
       `InterfaceUnbox` directly is 100% memory-safe!), then unboxes
       `InterfaceReceiver::{Scalar(u64), Ref(GcSlot)}` (with `Frame::complete_effect`
       automatically unpacking `ValueStruct`/`Tuple`/`Wide` component homes!).
   - Lower `ev.downcast::<T>()` in MIR to
     `if InterfaceIs(ev, T) { Option::Some(InterfaceUnbox(ev)) } else { Option::None }`,
     reusing 100% of `MakeEnum`, all 4 `EnumStorage` encodings, GC rooting, and
     Cranelift codegen.
2. **Zero `ObjHeader` growth & zero `Application` growth:**
   - Add an append-only, lineage-local interner
     `concrete_types: HashTrieMapSync<Ty, ConcreteTypeId(u32)>` directly to
     `InterfaceSlots` ([code/interfaces.rs:186-190](../crates/kagari-runtime/src/code/interfaces.rs#L186-L190),
     already shared across hot-reload patches!).
   - Store `receiver_type: ConcreteTypeId(u32)` on **every**
     `interfaces::Application` row (both child and supertrait `ancestors` rows,
     since `UpcastInterface` allocates a new box with the parent's
     `application_id`!). Packs beside `view: ViewId(u32)` with **0 extra bytes**.
3. **Mandatory edge cases resolved in `DC01` before implementation:**
   - **Host types (`Option<HostType>` vs `Fault::HostStorage`):** Today
     `MakeEnum` unconditionally rejects Host handles with `Fault::HostStorage`
     ([vm/host.rs:329-382](../crates/kagari-runtime/src/vm/host.rs#L329-L382))
     because `opaque_storage_reference` treats `TyKind::Enum` as opaque.
     `DC01` must either exclude `Host` targets from `downcast::<T>()` (keeping
     `is::<HostType>()` + revoked-handle liveness checks) OR explicitly extend
     `opaque_storage_reference` and `Option<HostType>` admission before
     allowing `downcast::<HostType>()`.
   - **Reboxed interfaces (`impl TraitB for TraitA`):** Explicitly specify in
     `DC01` whether `is`/`downcast` inspects only the outermost boxed receiver
     or peels nested `ObjKind::Interface` boxes, plus method-vs-intrinsic name
     collision rules and `!` (`Never`) handling.

---

## 5. Phased Rollout Plan (`RF1`–`RF3` + Linked `DC01–DC04`)

| Phase | Scope | Primary Owners | Acceptance Gate |
| --- | --- | --- | --- |
| **RF1 (`#[meta]` Section 2 Plumbing, Hot-Reload Patching, Host Export Discovery & `--strip-meta`)** | Plumb `#[meta(...)]` from HIR through Sema validation, MIR, `PublicItem`, `.unit`, and `compact_emit` into `.kbc` Section 2 (interning values, using `Subject::Function` for inherent `pub` methods); fix `sema/program/update.rs`, `patch/resolve.rs` (`Subject::Static`/`Module`/`Function::Reference`), `patch/scope.rs`, and `wire/encode/patch.rs` for installed-type & `#[meta]`-only patches; extend `code/reload/descriptions.rs`; expose `Program::exported_functions()`, `exported_types()` (cycle-safe `Exports` walk + all 3 `HostReflectionPolicy` variants + portable cycle-safe `abi_fingerprint`), `type_info()`, `MetaMap`; add `--strip-meta` to `kg compile` (incl. `standalone/cache.rs`) and `kg build`. | `kagari-sema`, `kagari-mir`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime/src/code/`, `api/program.rs`, `kagari-cli` | • Wire round-trip & hot-reload tests verify `#[meta(...)]`-only edits on functions, structs, fields, enums, variants, and inherent methods propagate cleanly without dropping Section 2;<br>• Duplicate `#[meta]` keys are caught or merged deterministically (never silently wiping Section 2);<br>• `--strip-meta` drops Section 2 with zero execution regression; private items never appear in Section 2 or `exported_*()`. |
| **RF2 (Host `EnumRoot`, `IndexedRoot` in `Value`, `&self` `InspectSnapshot` & Dynamic Mutators)** | Add `ReflectedEnum` (4 real `EnumStorage` encodings: `Boxed`, `Scalar`, `Direct(u8)`, `Nested`), `EnumRoot` (validated by lineage + `RootSlab` + `Ty`, no `generation`), `Value::{Enum, Indexed(IndexedRoot), Opaque}`, pure `&self` zero-rooting `Runtime::inspect_snapshot(&self, target, cancel)` with `ConversionLimits` + cycle detection, and `&mut self` `reflect_field_dynamic` / `reflect_set_field_dynamic` / `reflect_enum_payload_dynamic`. | `kagari-runtime/src/code/reflection.rs`, `api/runtime/reflection.rs`, `api/runtime/dynamic.rs` | • Tests cover all 4 real `EnumStorage` variants (`Boxed`, `Scalar`, `Direct`, `Nested`), `StoredField::Inline` reads under `&self` with **0** `RootSlab` growth, cyclic-graph & `Direct`-wrapper cycle tests, `value struct` read-only enforcement, private-field hiding, and `CancellationToken` checks. |
| **RF3 (Script `core::reflect::{TypeId, type_name}`)** | Add `library/core/core/reflect.kgr` (`pub value struct TypeId { val raw: u64 }`, `TypeId::of::<T>()`, `type_name::<T>()`); add verified `LoadTypeId` opcode (preventing external `TypeId` forgery while preserving `SlotBank::Ref` + `GroupLayout::Product` scalar transport); implement fixed-seed deterministic canonical `Ty` hash. | `library/core`, `kagari-sema`, `kagari-mir`, `kagari-bytecode`, `kagari-compiler`, `kagari-runtime` | • `TypeId::of::<T>()` produces identical IDs across type aliases and compatible hot-reload patches (independent process runs!), distinct IDs for `Vec<i32>` vs `Vec<f64>`, and `MakeStruct(TypeId)` from external bytecode is rejected by the verifier;<br>• `type_name::<T>()` works on `--strip-meta` artifacts without bloating unqueried types. |
| **Linked: `DC01–DC04`** | Owned by [interface-downcast-plan.md](interface-downcast-plan.md): `InterfaceIs` + dynamically rechecked `InterfaceUnboxScalar/Ref` using lineage-local `ConcreteTypeId(u32)` on `InterfaceSlots` / `Application`, resolving `Host` `Option<HostType>`, `impl TraitB for TraitA` reboxing, and method-name collisions. | See [interface-downcast-plan.md](interface-downcast-plan.md) | Forged `.kbc` calling `InterfaceUnbox` on wrong type traps with `Fault::InvalidInterface` (zero UB); works across ref, scalar, `value struct`, inline enum, supertrait upcast, and retained v1 interface boxes across hot reload. |
