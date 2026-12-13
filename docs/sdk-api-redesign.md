# User-Facing Rust SDK API Redesign (`kagari`)

**Status:** Proposed design (not implemented). Current embedding and provider
registration contracts remain governed by
[spec/embedding-api.md](spec/embedding-api.md) and
[native-registration.md](native-registration.md). This document specifies an
ergonomic, single-crate Tier-1 facade layered cleanly over Kagari's existing
checked runtime and source-free core, grounded in an audit of the repository at
`fd84fac13`.

---

## 1. Problem Diagnosis: Why Embedding Kagari Is Currently Hard

Kagari's core runtime abstractions (`Engine` → `Program`/`SharedProgram` →
`Runtime`, `Copy` `TypedFunc<A, R>` handles, and actor-isolated heaps) are
structurally sound. However, the public surface forces every embedder to work
through internal compiler and executable-contract types.

### Measured Ceremony in Existing Official Examples (`fd84fac13`)

| Example | Current LOC | Crates Imported | Core Task |
| :--- | ---: | ---: | :--- |
| [`typed_native.rs`](../crates/kagari/examples/typed_native.rs) | 149 | 6 | Register **one** `split_once(str, str) -> Option<(String, String)>` Rust function and call it |
| [`value_interop.rs`](../crates/kagari/examples/value_interop.rs) (+ `support/compact_dto.rs`) | 188 (+helper) | 7 | Pass one struct/enum DTO + opaque `Config` between Rust and Script |
| [`host_objects.rs`](../crates/kagari/examples/host_objects.rs) | 259 | 6 | Call script methods on a struct, inspect a field, and hot-reload |

### Six Root UX Pain Points

1. **Crate explosion (no single-crate facade):**
   [`crates/kagari/src/lib.rs`](../crates/kagari/src/lib.rs#L21-L23) re-exports
   only 7 types. Any realistic host must add 6–9 internal workspace crates
   (`kagari-base`, `kagari-bytecode`, `kagari-exec`, `kagari-runtime`,
   `kagari-source`, `kagari-stdlib`, `kagari-types`, `kagari-derive`) just to
   import `CancellationToken`, `Limits`, `SourceFile`, `NativeFn`,
   `DefinitionId`, `CompactArtifact`, and `OutputBindings`.
2. **Manual compiler-IR construction to register a Rust function or type:**
   Registering one host function requires manually building `ModuleIdentity`,
   `binding_id`, `Ty::builtin`, `FnSignatureCore`, `Param`, `FnDecl`,
   `NativeDeclaration`, `ExecutableModule`, `PackageEnvironment`,
   `SourceSnapshot`, `SourceSession::with_providers`, and
   `HostPackage::install_with_providers`
   ([`typed_native.rs:45-127`](../crates/kagari/examples/typed_native.rs#L45-L127)).
3. **Mandatory `&CancellationToken` and `Limits` ceremony everywhere:**
   Every compile, link, bind-adjacent, DTO encode, and `actor.call(...)` step
   requires passing `&cancel`, even though execution cancellation is now an
   opt-in `cfg` feature and most callers want default limits.
4. **Manual `DefinitionId` plumbing and deeply nested DTO wrapper types:**
   Even with `#[derive(KagariValue)]` / `#[derive(KagariSchema)]`, users must
   define dummy marker structs (`PlayerSchema`, `RequestSchema`), hand-assemble
   `DefinitionId::root(...).child(DefinitionKind::Struct, "Player", 0)`, and
   spell types like `DtoRoot<NamedDto<RequestSchema, Request>>` and
   `NativeRef<'call, Managed<Dto<Input>>>`
   ([`value_interop.rs:31-86`](../crates/kagari/examples/value_interop.rs#L31-L86)).
5. **Fragmented and duplicated entrypoints:**
   - `with_jit(engine)` is a detached free function
     ([`crates/kagari/src/engine.rs:42`](../crates/kagari/src/engine.rs#L42))
     instead of an `EngineBuilder` method.
   - Getting Stdlib requires passing `OutputBindings` to
     `kagari::engine::source::standard(...)`, returning a tuple
     `(SourceSession, Engine)`.
   - `Program` and `SharedProgram` duplicate ~17 `bind_*` and metadata methods.
   - `bind_scoped` forces the caller to manually retain and pass an
     `&Arc<HostSchema>` even though the Rust type `T` already identifies the
     installed schema.
6. **Multiple unrelated error types:**
   A simple "configure → compile → link → bind → call" flow produces 5 distinct
   error types (`InstallError`, `EmbeddingError`, `LinkError`, `BindError`,
   `ExecutionError`), preventing clean `?` propagation in host code.

---

## 2. Design Principles & Mature-SDK Benchmarks

This redesign adopts a **Two-Tier Facade** modeled on mature Rust embedding
SDKs while preserving 100% of Kagari's safety, actor-isolation, and
source-free guarantees:

| Reference SDK | Pattern Adopted | Kagari Adaptation |
| :--- | :--- | :--- |
| **Wasmtime** (`Engine`/`Config`, `Linker::func_wrap`, `Module`, `Store`, `TypedFunc`) | Single builder (`EngineBuilder`), closure-based typed host function registration, `Copy` `TypedFunc<A, R>`, explicit `unsafe` boundary for precompiled/AOT artifacts. | `Engine::builder()` + `module(...)` synthesizes both the `ExecutableModule` contract and (when `source` is enabled) the authored `.kgr` declaration stub from one Rust definition. |
| **mlua** (`prelude`, `UserData` derive) | Single `kagari` crate + `kagari::prelude::*` covering 90% of use cases; derive macros work directly without manual schema ID boilerplate. | Keep static typing and actor-local explicit rooting (no dynamic Lua table lookups or implicit cross-thread handles). |
| **Rhai** (1-line `register_fn` + `eval`/`compile`) | Zero-ceremony defaults for single-file compile, call, and host function registration. | Keep separate `Program` (immutable code) and `Runtime` (actor state) so multi-actor servers stay fast and clear. |

### Non-Negotiable Invariants (Preserved Unchanged)

- **Closed Native declarations only** (no open-generic Rust providers; generic
  collections live in Kagari Std).
- **Zero relaxation of Host safety** (generational `HostStore`, dynamic borrow
  checks, non-escaping scoped borrows, explicit GC roots).
- **Source-free runtime isolation** (`kagari-runtime` stays free of
  `kagari-compiler`/`kagari-sema`/`kagari-codegen*`; `kagari` with
  `default-features = false` remains source-free and artifact-only).
- **No compatibility alias sprawl** (per early-development policy, replace
  redundant legacy entrypoints directly rather than maintaining duplicate
  parallel SDKs; keep low-level controls explicitly under `kagari::advanced`).

---

## 3. Redesigned Public API Surface

### 3.1 Single Crate & `kagari::prelude`

Users depend **only** on `kagari`:

```toml
[dependencies]
kagari = { version = "...", features = ["stdlib", "jit", "derive"] }
```

- **`kagari::prelude::*`** re-exports the Tier-1 everyday vocabulary:
  `Engine`, `EngineBuilder`, `NativeModule`, `ModuleBuilder`, `NativeBundle`,
  `Program`, `SharedProgram`, `Runtime`, `TypedFunc`, `AsyncFunc`, `ScopedFunc`,
  `Task`, `DriveStatus`, `Root`, `NativeCtx`, `NativeFault`, `Limits`, `Error`,
  `Result`, plus derive macros (`HostType`, `KagariValue`, `NativeData`) when
  `derive` is enabled.
- **`kagari::advanced`** exposes explicit power-user controls: `SourceSession`,
  `ProjectInputs`, `CompactArtifact`, `ArtifactOptions`, `HostPackage`,
  `ExecutableModule`, `CancellationToken`, `Watchdog`, `AotBundle`, and
  reflection APIs (`StructField`, `TypeMetadata`).
- **Structure rule:** Every `pub use` in `kagari/src/lib.rs` and
  `kagari/src/prelude.rs` is recorded explicitly in `reexport-whitelist` in
  `scripts/structure-exceptions.toml`; internal crates are never glob-re-exported.

### 3.2 Unified `EngineBuilder` & Single-Source Provider Registration

One builder configures stdlib, JIT, default actor limits, and custom Rust
modules:

```rust
let engine = Engine::builder()
    .with_stdlib()                        // installs Core + Alloc + Std (host stdout default)
    .with_output(custom_output_sink)      // optional: override stdout/stderr sink
    .with_jit()?                          // enables Cranelift JIT (requires `jit` feature)
    .with_default_limits(Limits {
        max_heap_bytes: 16 * 1024 * 1024,
        ..Limits::default()
    })
    .module("game", |m| {
        // 1. Simple Rust closure (scalars, &str/String, Option, Result, derived values)
        m.func("damage_bonus", |atk: i32| atk * 2)?;

        // 2. Context-aware function when borrowing script strings / returning faults / roots
        m.func_with_ctx("split_once", |cx, text: &str, sep: &str| {
            Ok(text.split_once(sep).map(|(a, b)| (a.to_owned(), b.to_owned())))
        })?;

        // 3. Host object type (fields auto-derived from `#[derive(HostType)]`)
        m.host_type::<Player>("Player")?;

        // 4. Opaque native payload (Copy + Send via `#[derive(NativeData)]`)
        m.native_type::<Config>("Config")?;
        m.method("Config", "multiplier", |cfg: &Config| cfg.multiplier)?;

        Ok(())
    })?
    .build()?;
```

#### Splitting Native Modules Across Files and Crates

Inline `.module("game", |m| ...)` is only a shorthand for small hosts. Larger
projects split native APIs across separate Rust files—or separate Cargo
crates—using standalone `NativeModule` values and `NativeBundle`s, with no
global static/linker-magic registration:

```rust
// src/script_api/combat.rs — one Rust file per Kagari module
use kagari::prelude::*;

pub fn module(config: Arc<CombatConfig>) -> kagari::Result<NativeModule> {
    let mut m = NativeModule::builder("game::combat");
    m.host_type::<Player>("Player")?;
    m.func("damage_bonus", move |atk: i32| atk * config.multiplier)?;
    m.extend(register_status_effects)?; // split one large module across helper files
    m.build()
}

// src/script_api/inventory.rs — references `Player` declared in `game::combat`
use kagari::prelude::*;
use super::combat::Player;

pub fn module(db: Arc<ItemDb>) -> kagari::Result<NativeModule> {
    let mut m = NativeModule::builder("game::inventory");
    m.func("grant_item", move |player: &mut Player, item_id: i32| {
        db.grant(player, item_id)
    })?;
    m.build()
}

// src/main.rs — compose modules or whole crate bundles cleanly
let engine = Engine::builder()
    .with_stdlib()
    .add_module(script_api::combat::module(combat_cfg)?)?
    .add_module(script_api::inventory::module(item_db)?)?
    // Or register a batch / multi-module crate bundle:
    .add_modules([net_api::module()?, quest_api::module()?])?
    .add_bundle(my_game_physics::PhysicsBundle::new(world))?
    .build()?;
```

Key composition rules:
- **Order-independent cross-module types:** `game::inventory` can reference
  `Player` declared in `game::combat` regardless of registration order.
  `NativeModule::build()` validates local items only; cross-module type
  resolution and duplicate-path/symbol rejection happen once in
  `EngineBuilder::build()`.
- **Split one large Kagari module across Rust files:** pass `&mut ModuleBuilder`
  to ordinary helper functions (`m.extend(register_status_effects)?`) without
  forcing artificial Kagari sub-modules.
- **Explicit dependency injection & multi-crate reuse:** pass `Arc<Service>`
  directly into each file's `module(...)` constructor, or implement
  `trait NativeBundle { fn register(self, engine: &mut EngineBuilder) -> Result<()>; }`
  for reusable plugin crates. Everything stays explicit, unit-testable, and
  portable across native and WASM targets.

#### How `NativeModule` / `module(...)` Eliminates 90 Lines of Boilerplate Without Breaking Source-Free Loading

Each registered `NativeModule` (whether built standalone or via inline
`.module(...)`) produces an immutable **`ProviderSpec`** once:

1. From the Rust type signatures of `func`, `func_with_ctx`, `host_type::<T>`,
   `native_type::<T>`, and `method`, the builder synthesizes the exact closed
   `ExecutableModule` contract (validating closedness immediately at build
   time).
2. When `feature = "source"` is enabled, the same `ProviderSpec` automatically
   generates the matching authored `.kgr` declaration document (e.g.,
   `pub native fn damage_bonus(arg0: i32) -> i32;`, `pub host struct Player { ... }`)
   and registers `"game"` in the engine's internal `SourceSession` package
   environment—so scripts simply write `use game::{damage_bonus, Player};` with
   zero manual `PackageEnvironment` or `SourceDatabase` setup!
3. For **source-free deployment** (`default-features = false`), the exact same
   `Engine::builder().module("game", ...).build()?` installs the exact same
   `ExecutableModule` contracts and Rust adapters, and `engine.load_bytes(kbc)`
   links against them directly with zero compiler dependency.
4. For **IDE / CLI tooling (`kg check`, LSP)**, `engine.export_declarations(dir)`
   writes the synthesized `.kgr` declaration stubs to disk from the same
   `ProviderSpec`, ensuring IDE completion and runtime bindings stay 100%
   synchronized.

### 3.3 Zero-Ceremony `Engine`, `Program`, `SharedProgram` & `Runtime`

#### Compiling & Loading

```rust
// Single-file source (requires `source` feature)
let program: Program = engine.compile(source_str)?;
let program: Program = engine.compile_file("scripts/combat.kgr")?;

// Multi-file package workspace (requires `source` feature)
let program: Program = engine.compile_package("scripts/Kagari.toml")?;

// Source-free verified .kbc bytes (works with `default-features = false`)
let program: Program = engine.load_bytes(&kbc_bytes)?;
let kbc_bytes: Vec<u8> = engine.export_bytes(source_str)?;
```

Every method above has a `*_with_cancel(..., &cancel)` counterpart for
cancellable compilation/loading, so callers who do not cancel never create a
`CancellationToken`.

#### Eliminating Duplication Between `Program` and `SharedProgram`

Currently `Program` and `SharedProgram` duplicate 17 `bind_*` and metadata
methods. Consolidate them behind one shared **`Executable`** trait (re-exported
in `prelude`, or a shared `ProgramView` handle):

```rust
let calc: TypedFunc<(i32,), i32> = program.bind("calc")?;
let run_async: AsyncFunc<(i32,), i32> = program.bind_async("run_async")?;
let tick: ScopedFunc<Player, (i32,), i32> = program.bind_scoped("tick")?;
let damage = program.bind_method::<(i32,), i32>("Player", "damage")?;
```

Notice two ergonomic upgrades:
- `bind_scoped::<Player, (i32,), i32>("tick")` looks up `Player`'s installed
  `HostSchema` automatically by `TypeId::of::<Player>()`—no manual
  `&Arc<HostSchema>` plumbing!
- `bind_method` / `bind_associated` take simple path strings for non-generic
  types (`"Player"` instead of `("Player", &[], "damage", &[])`), with
  `bind_generic_method` for explicit type arguments.

#### Creating Actors & Calling Functions

```rust
// Uses Engine's configured default Limits
let mut actor: Runtime = program.actor();
// Or explicit per-actor Limits
let mut actor: Runtime = program.actor_with_limits(Limits {
    max_heap_bytes: 4 * 1024 * 1024,
    ..Limits::default()
});

// Zero-ceremony synchronous call (no `&cancel`)
let out: i32 = actor.call(calc, (42,))?;

// Scoped Host borrow (safe, zero-copy loan to Rust struct for one call)
let hp: i32 = actor.scope_host(&tick, &mut player, (10,))?;

// Cancellable call when needed
let out: i32 = actor.call_with_cancel(calc, (42,), &cancel)?;
```

#### One-Call Hot Reload (Single-File, Multi-File Package & Source-Free)

All `.kgr` files belonging to one root package (`scripts/Kagari.toml` +
`src/combat.kgr`, `src/skills.kgr`, `src/items.kgr`, plus any workspace
dependency packages) compile into **one `SharedProgram`**. Updating multiple
files therefore publishes **atomically in one shot**—actors never observe
`combat.kgr` at v2 calling `skills.kgr` at v1:

```rust
// 1. Multi-file package on disk (recommended for real projects)
let shared: SharedProgram = engine
    .compile_package("scripts/Kagari.toml")?
    .into_shared();
let mut actor = shared.actor();

// After editing 1 or 20 .kgr files across the package tree:
// Re-reads changed files, checks the entire closure together, and publishes atomically
// (or returns Err and leaves v1 completely untouched).
shared.reload_package()?;
// Or reload from a newly staged release directory:
shared.reload_package_from("releases/v2/Kagari.toml")?;

// 2. Multi-file in-memory / virtual batch update (e.g. from DB, network, or editor)
// Unmentioned files keep their previous contents; all edits apply as one atomic candidate.
shared.reload_files([
    ("src/combat.kgr", new_combat_src),
    ("src/skills.kgr", new_skills_src),
])?;

// 3. Single-file convenience (for loose scripts)
shared.reload_source(new_source_str)?;

// 4. Source-free production bundle (CI compiles all .kgr files into one .kbc)
shared.reload_bytes(&new_kbc_bytes)?;
shared.reload_kbc_file("releases/game-v2.kbc")?;
```

**Atomicity boundary across multiple `SharedProgram`s:**
- **Within one `SharedProgram`** (any number of `.kgr` files, modules, and
  workspace dependencies under one root): reload is **100% atomic**. Put
  tightly coupled gameplay modules under one root package so a single
  `reload_package()` / `reload_bytes()` swaps all of them together.
- **Across separate independent `SharedProgram`s** (if a host intentionally runs
  unrelated programs): use `kagari::advanced::PackageBuildSet` to detect which
  roots changed, stage all candidates first with `prepare_update`, and publish
  each program explicitly; Kagari does not claim distributed multi-program
  rollback.

### 3.4 Ergonomic Struct / DTO & Host Object Interop

Eliminate manual `XxxSchema` marker structs and manual `DefinitionId`
construction:

```rust
// 1. Owned value conversion (by-value across Rust <-> Script boundary)
#[derive(Debug, PartialEq, KagariValue)]
#[kagari(path = "players::Player")] // or omit for root-module `Player`
struct PlayerData {
    hp: i32,
    name: String,
}

// Works directly in `bind` and `call` — no `DtoRoot<NamedDto<PlayerSchema, PlayerData>>`!
let roundtrip = program.bind::<(PlayerData,), PlayerData>("roundtrip")?;
let updated: PlayerData = actor.call(roundtrip, (PlayerData { hp: 100, name: "Ari".into() },))?;

// 2. Keep a script object rooted on the GC heap without copying back to Rust:
let make = program.bind::<(), Root<PlayerData>>("players::Player::new")?;
let handle: Root<PlayerData> = actor.call(make, ())?;
let snapshot: PlayerData = actor.read_root(&handle)?;
```

- **By-value `T: KagariValue`** automatically encodes on ingress and decodes on
  egress inside `Runtime::call` (using `actor`'s default `DtoLimits`, no manual
  `actor.encode_dto(...)` step).
- **`Root<T>`** replaces the mouthful `DtoRoot<NamedDto<S, T>>` when the host
  intentionally wants a GC-rooted handle to pass back into subsequent script
  methods without copying.
- **`#[derive(HostType)]`** remains zero-copy Rust-owned state lent to script
  via `actor.scope_host(...)` or owned handles.
- **`#[derive(KagariSchema)]`** (Serde bridge) accepts `#[kagari(path = "...")]`
  directly on the struct instead of requiring a second `EntrySchema` marker
  struct.

### 3.5 Unified Top-Level `kagari::Error`

```rust
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Install(#[from] InstallError),
    #[cfg(feature = "source")]
    #[error(transparent)]
    Compile(#[from] EmbeddingError),
    #[error(transparent)]
    Link(#[from] LinkError),
    #[error(transparent)]
    Bind(#[from] BindError),
    #[error(transparent)]
    Execution(#[from] ExecutionError),
    #[error(transparent)]
    Host(#[from] HostError),
    #[error("operation cancelled")]
    Cancelled,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
```

Host functions return `kagari::Result<()>` and use `?` uniformly across setup,
compilation, linking, binding, reloading, and execution, while callers that
want structured diagnostics can still match on `Error::Execution(e)` or
`Error::Compile(e)`.

---

## 4. Concrete Before / After Comparisons

### Scenario A: Hello World (`add(1, 2)`)

**Before (current API — ~25 lines, 5 crates):**
```rust
use kagari::engine::{core_engine, source::{SourceSession, prepare}};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::Limits;
use kagari_source::source::SourceFile;

fn main() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory://hello.kgr", "pub fn add(a: i32, b: i32) -> i32 { a + b }"))
        .unwrap();
    let verified = prepare(&checked, Default::default(), &cancel).unwrap();
    let engine = core_engine(&cancel).unwrap();
    let program = engine.link(verified, &cancel).unwrap();
    let add = program.bind::<(i32, i32), i32>("add").unwrap();
    let mut actor = program.runtime(Limits::default());
    assert_eq!(actor.call(add, (1, 2), &cancel).unwrap(), 3);
}
```

**After (redesigned Tier-1 API — 8 lines, 1 crate):**
```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().with_core().build()?;
    let program = engine.compile("pub fn add(a: i32, b: i32) -> i32 { a + b }")?;
    let add = program.bind::<(i32, i32), i32>("add")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    Ok(())
}
```

### Scenario B: Registering a Rust Function (`typed_native.rs`)

**Before:** **149 lines**, 6 workspace crates, manual `ExecutableModule` /
`NativeDeclaration` / `FnSignatureCore` / `PackageEnvironment` / `SourceSnapshot`
+ separate `text.kgr` stub file + `NativeFn` struct.

**After (~18 lines, 1 crate):**
```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .with_core()
        .module("application::text", |m| {
            m.func_with_ctx("split_once", |_cx, text: &str, sep: &str| {
                Ok(text.split_once(sep).map(|(a, b)| (a.to_owned(), b.to_owned())))
            })
        })?
        .build()?;

    let program = engine.compile(r#"
        use application::text::split_once;
        pub fn run() -> Option<(String, String)> { split_once("a=b", "=") }
    "#)?;
    let run = program.bind::<(), Option<(String, String)>>("run")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(run, ())?, Some(("a".into(), "b".into())));
    Ok(())
}
```

### Scenario C: Host Struct + Value DTO + Hot Reload

**Before (`host_objects.rs` / `value_interop.rs`):** 188–259 lines, 6–7 crates,
manual `PlayerSchema` + `DefinitionId::root(...).child(...)`, `DtoRoot<NamedDto<...>>`,
manual `Arc<HostSchema>` tracking, manual `prepare_update` + `publish`.

**After (~35 lines, 1 crate):**
```rust
use kagari::prelude::*;

#[derive(HostType)]
struct Player {
    hp: i32,
    #[kagari(readonly)]
    level: i32,
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .with_stdlib()
        .with_jit()?
        .module("game", |m| m.host_type::<Player>("Player"))?
        .build()?;

    let shared = engine.compile(r#"
        use game::Player;
        pub fn hit(p: Player, dmg: i32) -> i32 {
            p.hp = p.hp - dmg;
            p.hp
        }
    "#)?.into_shared();

    let hit = shared.bind_scoped::<Player, (i32,), i32>("hit")?;
    let mut actor = shared.actor();
    let mut player = Player { hp: 100, level: 5 };

    assert_eq!(actor.scope_host(&hit, &mut player, (20,))?, 80);

    // Hot reload with armor formula — existing handle & actor pick up v2
    shared.reload_source(r#"
        use game::Player;
        pub fn hit(p: Player, dmg: i32) -> i32 {
            p.hp = p.hp - (dmg - p.level);
            p.hp
        }
    "#)?;
    assert_eq!(actor.scope_host(&hit, &mut player, (20,))?, 65);
    Ok(())
}
```

---

## 5. Crate Ownership & Dependency Boundaries

No existing dependency boundary is relaxed:

| Crate | Responsibility in Redesign |
| :--- | :--- |
| `kagari-runtime` | Owns `Engine`, `Program`, `SharedProgram`, `Runtime`, `TypedFunc`, `AsyncFunc`, `ScopedFunc`, `HostPackage`, and the deduplicated `Executable` binding trait. Adds zero compiler, source, or codegen dependencies. |
| `kagari-derive` | Extends `#[derive(KagariValue)]` and `#[derive(KagariSchema)]` with `#[kagari(path = "...")]` so marker `DtoSchema` impls are generated automatically. |
| `kagari` (SDK facade) | Owns `prelude`, `advanced`, `Error`, `EngineBuilder`, `NativeModule`, `ModuleBuilder`, `NativeBundle`, `ProviderSpec` (contract + optional source-stub synthesis), `compile*` / `load_bytes` / `reload_source` conveniences, and re-exports `kagari-derive` under `feature = "derive"`. |

Feature matrix remains clean:
- `default-features = false`: artifact-only `EngineBuilder` + `load_bytes` +
  `reload_bytes` / `reload_kbc_file` + `add_module` / `module(...)` (zero
  compiler/sema/codegen crates).
- `features = ["stdlib"]`: adds `.with_stdlib()` (still source-free!).
- `features = ["jit"]`: adds `.with_jit()` (still source-free!).
- `features = ["source"]`: adds `.compile()`, `.compile_file()`,
  `.compile_package()`, `.export_bytes()`, `.reload_source()`,
  `.reload_files()`, `.reload_package()`, `.reload_package_from()`, and
  `.export_declarations()`.
- `features = ["derive"]`: re-exports `HostType`, `KagariValue`, `NativeData`,
  `KagariSchema` directly from `kagari`.

---

## 6. Phased Implementation Plan (`UX01`–`UX04`)

| Phase | Scope | Acceptance Gate |
| :--- | :--- | :--- |
| **UX01 — Single-crate facade & zero-ceremony defaults** | Add `kagari::Error`, `kagari::prelude`, `kagari::advanced`; add `EngineBuilder` (`with_core`, `with_stdlib`, `with_output`, `with_jit`, `with_default_limits`); add `compile`/`compile_package`/`load_bytes`/`actor`/`call` and single/multi-file reload conveniences (`reload_source`, `reload_files`, `reload_package`, `reload_bytes`) without mandatory `&cancel`; deduplicate `Program`/`SharedProgram` via a shared trait; update `reexport-whitelist`. | 8-line `hello.rs` example and a multi-file `reload_package()` / `reload_files()` test compile using **only** `kagari` in `Cargo.toml`; source-free `default-features = false` build verified with `scripts/check_features.py`. |
| **UX02 — `NativeModule` / `ModuleBuilder` & automatic provider synthesis** | Implement standalone `NativeModule::builder(path)`, `ModuleBuilder` (`func`, `func_with_ctx`, `host_type::<T>()`, `native_type::<T>()`, `method`, `extend`), `NativeBundle`, and `EngineBuilder::{add_module, add_modules, add_bundle, module}` with order-independent cross-module type resolution at `.build()?`, synthesizing `ExecutableModule` and (under `source`) `.kgr` declaration stubs; add `bind_scoped::<T, A, R>(path)` auto-resolving `HostSchema` by `TypeId`; add `export_declarations`. | Rewritten `typed_native.rs` (~20 lines) and a multi-file cross-module registration test pass both source and source-free `.kbc` routes with identical link checks; invalid/open declarations and duplicate module paths still reject cleanly. |
| **UX03 — Ergonomic `KagariValue` & `Root<T>` interop** | Extend `kagari-derive` (`#[kagari(path = "...")]`) to generate internal schema identity; support direct by-value `T: KagariValue` and `Root<T>` in `TypedFunc` without manual `DtoSchema` / `DefinitionId` / `DtoRoot<NamedDto<...>>`. | Rewritten `value_interop.rs` and `serde_interop.rs` pass round-trip, OOM/limit, and wrong-shape rejection tests with zero `DefinitionId` imports. |
| **UX04 — Examples, docs & cleanup** | Add runnable `hello.rs` and `hot_reload.rs` examples, modernize `host_objects.rs` and `scoped_host.rs`, retain focused Tier-2 (`kagari::advanced`) source-free/AOT/package examples, and update [spec/embedding-api.md](spec/embedding-api.md) and [native-registration.md](native-registration.md). | All examples compile and pass under their required feature sets; local quality gates (`check_structure.py`, `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`) pass. |
