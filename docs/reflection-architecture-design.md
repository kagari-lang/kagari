# Runtime Reflection Architecture Design

> **Status:** Deferred architectural design. No implementation, dependency
> addition, or schedule activation is authorized by this document.
> Aligns with [spec/reflection.md](spec/reflection.md),
> [Compact Runtime follow-ups](implementation-roadmap.md#compact-runtime-follow-ups),
> [Compiler & MIR Architecture (`MC01`–`MC03`)](compiler-mir-architecture-design.md),
> and [Runtime Execution Architecture](runtime-execution-architecture-design.md).

## 1. Motivation, Anti-Patterns, and Concrete Use Cases

Kagari is a statically typed, GC-backed, hot-reloadable scripting language
targeting high-density game servers (~5–16 KB idle per actor) and embedded
clients/tools, with future LLVM AOT support. Reflection MUST serve real host,
tooling, and serialization workflows without paying the classic dynamic-language
taxes.

### Three Anti-Patterns to Avoid

1. **Unconditional reflection for all private items (Java / C# bloat):**
   Emitting full metadata for every private type and helper bloats `.kbc` size
   by 2×–5× and defeats dead-code elimination (DCE), private-leaf inlining
   (`MC02`), and future LLVM LTO (the compiler can never prune a private function
   if arbitrary string lookup might invoke it at runtime).
2. **Visibility / mutability bypass (`setAccessible` / runtime type mutation):**
   Allowing reflection to write `val` fields, read unregistered host state, or
   mutate type shapes at runtime breaks static typing, host borrow safety, and
   hot-reload compatibility guarantees.
3. **String-based reflection in ordinary game logic:** Routine gameplay should
   stay on static types, traits, `host struct` fields, and `TypedFunc` handles.

### Four Primary Use Cases

| Use Case | Example | Required Capability |
| --- | --- | --- |
| **1. Host Routing & Attribute Discovery** | `#[handler(LoginReq)] pub fn on_login(...)`, `#[rpc]`, `#[gm("give")]`, `#[event("on_death")]` | Scan `Program::reflection()` once on load / hot reload to register routes into ordinary `TypedFunc` dispatch tables (**0 reflection cost on hot paths**). |
| **2. Generic Serialization, Persistence & Editor Inspectors** | `#[reflect]` / `#[persist]` on `struct PlayerState` → generic JSON / MsgPack / savegame / property panel | Structural metadata (fields, variants, exact types, `val`/`var`, attributes, offsets) + `O(1)` indexed field read/write and struct/enum construction from Rust host. |
| **3. Dynamic Interface Downcast** | `entity.is::<Player>()` / `entity.downcast::<Player>()` | Unified `TypeId` check (`VTable::concrete_type_id == target_type_id`, 1 instruction `O(1)`, zero string lookup). |
| **4. Debugger, GM Console & Reload Diffs** | Breakpoint object inspection, explicit `#[gm]` commands, hot-reload `abi_fingerprint` reports | Cold read-only metadata table (`ReflectionCatalog`) with zero runtime overhead when unused. |

---

## 2. Three-Layer Architecture (Opt-In, Zero Per-Actor Overhead)

### Layer 1: Shared Read-Only `ProgramImage::reflection` (0 Bytes per Actor)

- All reflection metadata lives once in cold shared memory on
  `ProgramImage::reflection: Option<Box<ReflectionCatalog>>` — shared zero-copy
  across 50,000+ actors (**0 bytes per actor**).
- **Typed compile-time attribute constant trees:** Compile-time attributes
  (`#[handler("login")]`, `#[range(0, 100)]`, `#[persist(table = "player")]`)
  are parsed and validated at compile time into a compact `AttrValue` tree
  (`Unit | Bool | Int | Float | String | Ident | List | Map`) stored in a cold
  `.kbc` section — zero string parsing at runtime.
- **Opt-In emission by default (DCE- & LLVM-AOT-friendly):**
  - Default release builds emit reflection entries **only** for explicitly
    opted-in items (`#[reflect]`, host-registered metadata attributes such as
    `#[handler]`/`#[persist]`/`#[rpc]`, and `pub` entrypoints), seeding them as
    roots in `MC01`'s `ConcreteProgramPlan` collector.
  - Ordinary internal/private types and leaf functions are omitted from
    `ReflectionCatalog`, keeping them 100% eligible for private-leaf inlining,
    DCE, and LLVM LTO.
  - An optional `--emit-all-reflection` compiler flag supports editor and
    debugger builds that want full read-only inspection without annotating every
    private struct.

```text
pub struct ReflectionCatalog {
    pub types: Box<[ReflectedTypeInfo]>,        // indexed by dense TypeId / LayoutId
    pub functions: Box<[ReflectedFuncInfo]>,    // indexed by dense FuncId (opted-in / pub only)
    pub attr_index: HashMap<Box<str>, Box<[AttrTarget]>>, // fast lookup by attribute name
}

pub struct ReflectedTypeInfo {
    pub type_id: TypeId,
    pub name: Box<str>,
    pub kind: ReflectedTypeKind,                // Struct(fields) | Enum(variants) | Host | ...
    pub attrs: Box<[AttributeEntry]>,
    pub abi_fingerprint: u64,
}

pub struct ReflectedFieldInfo {
    pub field_id: u16,                          // physical slot index (O(1) offset: ptr + 8 + idx*8)
    pub name: Box<str>,
    pub ty: MirTy,
    pub writable: bool,                         // true only for declared `var` fields
    pub visibility: Visibility,
    pub attrs: Box<[AttributeEntry]>,
}
```

### Layer 2: Host-Side Reflection API (Primary Workhorse)

Split cleanly between pure static introspection (no `Runtime` needed) and
value-level structural operations (using `&mut Runtime`):

1. **Static catalog queries (`&Program` / `&SharedProgram`):**
   - `program.reflection().functions_with_attr("handler")` → yields attribute
     arguments, exact signatures, and entry handles ready to bind as `TypedFunc`.
   - `program.reflection().types_with_attr("persist")` → yields full
     `ReflectedTypeInfo` (fields, variants, `abi_fingerprint`, attributes).
   - **Hot-reload integration:** On `SharedProgram::reload()`, hosts re-scan
     the new `ProgramImage::reflection()` once to atomically refresh route
     tables, persistence schemas, and editor inspector panels.
2. **Value-level structural access (`&mut Runtime`):**
   - `rt.reflect_read_field(obj, field_id)` /
     `rt.reflect_write_field(obj, field_id, val)`: indexes directly via
     `StructLayout` (`ptr + 8 + idx*8`) in `O(1)` (string-to-`field_id` lookup
     happens once when building/caching a schema), strictly enforcing
     `field.writable` (`val` rejects writes), exact `MirTy` checks, and GC write
     barriers.
   - `rt.reflect_enum_variant(obj)` / `rt.reflect_construct(type_id, fields)`:
     powers generic Rust-side serializers (`json::stringify(val)`,
     `json::parse::<T>(s)`, MessagePack, savegames) and editor inspectors with
     zero per-type boilerplate.
   - `rt.reflect_call(func_id, args)`: invokes only reflected/exported entries
     through ordinary checked call validation (never bypassing visibility or
     `ParamExpectation`).

### Layer 3: Script-Visible Reflection — Open Tier Decision

Script-visible reflection capability is intentionally **undecided / open** and
structured into three progressive tiers so Kagari can start minimal and expand
only if concrete scripting use cases justify it:

| Tier | Script-Visible Surface | Strengths | Costs / Risks |
| --- | --- | --- | --- |
| **Tier 0 (Minimal — Rust / Bevy style)** | Only `is<T>` / `downcast<T>` (1-op `VTable::concrete_type_id` check) + `type_name::<T>()`. Serialization (`json::stringify` / `parse::<T>`) and framework scanning run in Rust host via Layer 2 and expose clean `native fn`s to scripts. | Zero script-side dynamic reflection complexity; fastest execution; smallest language surface. | Scripts cannot self-implement custom annotation-driven frameworks without a Rust host helper. |
| **Tier 1 (Read-Only Introspection — Go read-only `reflect.Type` style)** | Tier 0 + read-only `TypeInfo` / `FieldInfo` / `AttrValue` inspection in scripts (`type_of::<T>()`, `type_of_val(x)`). **No** script-side dynamic field writes or arbitrary method invocation. | Enables script-side generic printers, validators, and read-only schema checks while keeping mutation and calls 100% static. | Exposes a public read-only metadata API in `core`/`std` that must stay stable across releases. |
| **Tier 2 (Full Dynamic Script Reflection — C# / Java style)** | Tier 1 + script-side `reflect::set_field(obj, field, val)` and `reflect::invoke(func, args)`. | Enables pure-script DI containers, dynamic RPC routers, or generic scripting serializers. | High API/security surface; invites slow string-driven script code; requires careful hot-reload & access enforcement. |

---

## 3. Compatibility with Backend Redesign (`RE00`–`RE04`) and Future LLVM AOT

1. **Zero `ObjHeader` expansion (`RE01`):** `ObjHeader` (8B) already carries
   `layout_id` and `VTable` already carries `concrete_type_id`. Both
   `downcast<T>` and `reflect_read_field` piggyback directly on existing layouts
   with **0 extra bytes per heap object**.
2. **Collector & DCE harmony (`MC01`–`MC02`):** Opt-in `#[reflect]` and
   registered host-attribute targets register as explicit roots in `MC01`'s
   `ConcreteProgramPlan` collector, while unannotated internal code remains free
   for private-leaf inlining and DCE.
3. **LLVM AOT compatibility (`Compiler §6.4`):** Because `ReflectionCatalog` is
   a static read-only metadata table carrying `#[repr(C)]` field byte offsets,
   LLVM AOT needs only thin uniform call trampolines for opted-in/public
   reflected functions — zero runtime JIT, zero DWARF metadata parsing, and full
   ThinLTO on all non-reflected internal code.
4. **Security & semantic boundaries (`AGENTS.md`):** Reflection stays strictly
   within declared metadata and access rules; no runtime type mutation, no
   visibility/publication bypass, and no unrooted GC pointers across reflection
   calls.

---

## 4. Open Questions to Settle Before Activation

1. **Script-side tier selection:** Start at **Tier 0** (host-driven reflection +
   script `is`/`downcast`) or include **Tier 1** (read-only script `TypeInfo`)?
2. **Attribute registration contract:** Should hosts declare recognized
   reflection attributes (`#[handler]`, `#[persist]`) on `HostPackage` so typos
   produce compile-time diagnostics in `kagari-sema`, or allow arbitrary
   structured attributes?
3. **Generic instantiations & `host struct` exposure:** Which concrete generic
   instantiations of a `#[reflect] struct Box<T>` enter `ReflectionCatalog`
   (reachable instantiations only), and how do `host struct` `.field`/`.field_mut`
   descriptors mirror into `ReflectedFieldInfo`?
4. **Alignment with downcast:** Reconcile `is<T>` / `downcast<T>` surface syntax
   with [interface-downcast-plan.md](interface-downcast-plan.md) when activated.
