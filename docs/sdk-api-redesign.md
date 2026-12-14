# User-facing Rust SDK API redesign (`kagari`)

**Active migration.** This plan fixes the target signatures and
ownership for UX01–UX07. The [embedding spec](spec/embedding-api.md) and
[registration guide](native-registration.md) describe the current API.
Code blocks below show the target. Run the complete examples as independent
consumers in their owning phases. The add and split examples require `source`.
The Player and Score examples also require `derive`.

## 1. What a host writes

A host depends on `kagari`. The default features support this example. Core
and Alloc are always available through the builder. Std and JIT are opt-in.

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile("pub fn add(a: i32, b: i32) -> i32 { a + b }")?;
    let add = program.bind::<(i32, i32), i32>("add")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    assert_eq!(actor.call(add, (3, 4))?, 7);
    Ok(())
}
```

For a host that discovers the signature at runtime, see
[dynamic calls](#dynamic-calls) for the same `add` example.

Today [typed_native.rs](../crates/kagari/examples/typed_native.rs) constructs
a module identity, declaration, package environment, source snapshot and two
provider registrations for one Rust function. [value_interop.rs](../crates/kagari/examples/value_interop.rs)
also builds nominal schemas by hand. These examples exercise real contracts,
including stripped artifacts and wrong-shape rejection. Move the repetitive
construction into the SDK and keep those checks at their owners.

**Design rule.** Configure providers once per engine, compile or verify once
per program, bind once per public signature and call repeatedly by handle.
The second `add` call needs no name lookup, schema discovery, source access
or DTO conversion. It still checks the binding domain and selects the current
body on a subscribed actor. Never cache a selected body in a named handle.

## 2. Ownership and public surface

The [current facade](../crates/kagari/src/lib.rs) re-exports Runtime types.
[Rust's inherent implementation rule](https://doc.rust-lang.org/reference/items/implementations.html#inherent-implementations)
requires the defining crate to own their inherent methods. The SDK wraps
**only `Engine`, `Program` and `SharedProgram`**. These three types combine
Runtime state with source preparation, host configuration or publication
coordination. Keep the Runtime kernel independent of source, Std policy
and code generators.

| SDK type | Owns | Lifetime and concurrency |
| --- | --- | --- |
| `Engine` | Sealed Runtime engine, limits, provider identities and optional immutable source profile | Cheap shared clone, `Send + Sync`. Each compile gets isolated mutable analysis state. |
| `Program` | Detached linked program, limits and optional replayable inputs | May outlive its engine. `into_shared(self)` consumes it. Actors already created stay detached. |
| `SharedProgram` | Runtime publication, limits and one shared update coordinator | Clones share the same publication and source baseline. Actors own only the Runtime subscription. |

**One actor type.** Re-export `kagari_runtime::compact::Runtime` directly
as `kagari::Runtime`. Both SDK program types return this actor. Its
[defining crate](../crates/kagari-runtime/src/api/runtime.rs) already owns
the VM, watchdog, execution scope and root checks. It also owns the new
default call forms, DTO conversion and `Root<T>`. Keeping those operations
together avoids a parallel set of forwarding methods for calls, tasks,
reflection and Host access. The actor remains `Send` and not `Sync`, with
one exclusive driver. It holds no SDK back-reference, compiler session,
source snapshot or update coordinator.

Keep [SourceSession](../crates/kagari/src/engine/source.rs) and its mutable
databases local to a compile or an explicit advanced tooling session. Share
the frozen provider profile, including its identity, across those sessions.
Retain [checked inputs](../crates/kagari/src/engine/source/inputs.rs) for
source replay, never the whole mutable session. Releasing the last SDK program
handle releases those inputs even if actors still run. Verify thread properties
at compile time without unsafe marker impls.

- `kagari::prelude` provides the three SDK wrappers, `Runtime`, `EngineBuilder`, the sealed
  `Executable` trait, `NativeModule`, `ModuleBuilder`, `NativeBundle`, `RuntimeLimits`,
  `TypedFunc`, `Func`, `Value`, `ValType`, `AsyncFunc`, `ScopedFunc`, `Task`, `DriveStatus`,
  `Root`, `NativeCtx`, `NativeRef`, `NativeFault` and available Std and derive
  names. Keep `kagari::Result<T>` and `kagari::Error` qualified so a glob
  import leaves Rust's two-parameter `Result<T, E>` intact.
- `kagari::advanced` exposes `ConversionLimits` for [owned value conversion](#advanced-conversion-limits),
  `JsonLimits` with `std-json`, explicit source sessions, package build sets,
  artifact options, provider evidence and installation, cancellation tokens,
  watchdogs, reflection, generic member bindings, reentry and trusted AOT
  admission under their respective features. Provide focused operations on
  SDK handles. Never expose a second publication path around the coordinator.
  Avoid blanket `Deref` to the kernel and duplicate SDK entrypoints.
- Both program types implement `Executable`. Put common binding and metadata
  methods on this trait, imported by the prelude. Each operation borrows one
  detached image or pins one committed image in Runtime for the whole lookup.
  Keep signature checks in one Runtime implementation. No public snapshot
  type or second registry. Reuse Runtime's `Copy` typed and async handles and
  schema-owning scoped handles for their existing carriers.
- Record every re-export, including macro support, in the
  [structure whitelist](../scripts/structure-exceptions.toml) with its consumer.
  Remove superseded facade entrypoints when their callers migrate. Keep
  low-level Runtime APIs required by independent consumers.

[Wasmtime 53.0.0-dev Engine](https://docs.wasmtime.dev/api/wasmtime/struct.Engine.html),
[Linker::func_wrap](https://docs.wasmtime.dev/api/wasmtime/struct.Linker.html#method.func_wrap)
and [TypedFunc](https://docs.wasmtime.dev/api/wasmtime/struct.TypedFunc.html)
provide the reference for shared configuration, reusable host callbacks and
typed binding. Kagari adds publication lineage, exact provider contracts and
actor-local roots. A callback can run concurrently in different actors.
Captured services must support that use. Script heap references stay local.

## 3. Configure, compile and run

### 3.1 Engine construction

```rust
let engine = Engine::builder()
    .with_stdlib()
    .with_output(custom_output_sink)
    .with_jit()
    .with_runtime_limits(RuntimeLimits {
        max_heap_bytes: 16 * 1024 * 1024,
        ..RuntimeLimits::default()
    })
    .build()?;
```

Builder options consume and return `Self`. The default already includes Core
and Alloc, so there is no `with_core()` switch. `with_jit()` requests eligible
native execution. Backend initialization errors surface at `build()`. Preserve
the existing pre-entry interpreter fallback and explicit required-native
policy. Configuration closures can fail immediately. `build()` resolves all
modules and either seals the complete installation or returns an error.

Use the same type names in the owning crates and the SDK. Rename the
Runtime types and migrate their callers together in UX01, without aliases.
Keep the existing fields and defaults.

| Type | Scope | Configuration |
| --- | --- | --- |
| `RuntimeLimits` | Live frames, execution stack bytes and managed heap bytes per actor | `EngineBuilder::with_runtime_limits` sets defaults. `actor_with_limits` overrides them for one actor. |
| `ConversionLimits` | Depth, node count and cumulative string bytes per owned encode or decode | `EngineBuilder::with_conversion_limits` sets the limits inherited by each actor. |
| `JsonLimits` | Input and output bytes for the Std JSON adapter | The Std installation owns these limits when JSON is selected. |

### 3.2 Selecting standard library modules

Keep `.with_stdlib()` as the all-in-one choice. A host that only needs
collections and math can build a smaller SDK and give two engines different
libraries in the same process.

```toml
[dependencies]
kagari = { version = "...", default-features = false, features = ["source", "std-collections", "std-math"] }
```

```rust
use kagari::prelude::*;

let combat = Engine::builder()
    .with_std_modules([StdModule::Collections, StdModule::Math])
    .build()?;
let formulas = Engine::builder()
    .with_std_modules([StdModule::Math])
    .build()?;
```

Both engines can compile `std::math::gcd`. Only `combat` can import
`std::collections::Vec`. Neither exposes JSON, random, debug or output.
Removing `source` from this dependency keeps both selections available for
loading verified artifacts.

| Cargo feature | Engine selection | Included dependencies and options |
| --- | --- | --- |
| `std-collections` | `StdModule::Collections` | The collection interfaces, implementations and storage form one group. |
| `std-math` | `StdModule::Math` | Includes `FloatMath`, `f32` and `f64`. |
| `std-json` | `StdModule::Json` | Includes collections for [JSON arrays and objects](../library/std/std/json.kgr). Preserve per-installation `JsonLimits`. |
| `std-random` | `StdModule::Random` | Includes collections for [operations on Vec](../library/std/std/random.kgr). |
| `std-debug` | `StdModule::Debug` | Script backtrace capture. |
| `std-io` | `StdModule::Io` | `print` and `println` use stdout unless the host supplies `.with_output(sink)`. |
| `stdlib` | `.with_stdlib()` | Enables all six features and selects all six groups when called. |

Cargo features determine which adapters, dependencies and embedded products
are available. Expose each enum variant under its feature and the all-in-one
method under `stdlib`. The [Cargo feature union](https://doc.rust-lang.org/cargo/reference/features.html#feature-unification)
can enlarge a build without expanding any engine's selection. As in
[Lua 5.5's library selection API](https://www.lua.org/manual/5.5/manual.html#6.1),
the host chooses all libraries or a subset. Kagari freezes that choice at
engine construction because source analysis and verified linking need the
same provider identities. Scripts cannot load additional providers on demand.

- Start with Core and Alloc. Repeated selections form a union. Resolve the
  declared dependencies once in `EngineBuilder::build()`, independent of order.
  Selecting JSON makes collections visible as well. No group implicitly enables I/O.
  Reject a sink without I/O in `EngineBuilder::build()`, regardless of call order.
- Any Std selection adds the common Core/Alloc re-exports and the `std` alias.
  Compose the [script prelude](../library/std/std/prelude.kgr) from the shared
  base plus only the selected exports and implementation imports. A math-only
  engine gets `FloatMath` without pulling in `Vec` or collection impls.
  Core-only engines keep their existing explicit imports.
- Use the resolved module identities for SDK source sessions, declaration
  export, tooling inputs and reload. Check artifact imports independently
  against installed bindings. An artifact requiring an omitted Native operation
  or storage must fail to link even when another engine installed it.

Today the [Std inventory](../crates/kagari-stdlib/src/source.rs) always
registers five groups together. Only I/O is independently selectable.
`kagari-stdlib` owns group resolution, adapter options and images.
`kagari-std-source` supplies the [documents](../library/std/src/lib.rs)
for the resolved module identities. Keep group policy out of Runtime.

Replace the [single Std image and map](../crates/kagari-stdlib/src/portable.rs)
with independently includable group products. Keep canonical declaration
identities and validate shared dependency evidence against its owner. Install
each owner once, including when JSON and random both require collections.
Avoid prebuilding every subset. Replace the [Runtime's I/O exception](../crates/kagari-runtime/src/native/bundled/installation/compact.rs)
with exact selected owners supplied by the Std installer. Preserve image/map
fingerprints, foundation checks and complete adapter and storage validation
for each selected group. A missing adapter in a selected group is an error.

### 3.3 Programs, handles and actors

| Operation | Contract |
| --- | --- |
| `engine.compile(text)`, `compile_file(path)` | Check one loose source, prepare directly and link. Preserve a stable document identity across edits. |
| `engine.compile_package(manifest)` | Acquire one root and its dependency closure, then check, prepare and link together. Require explicit root selection through advanced package inputs for ambiguous workspaces. |
| `engine.export_bytes(text)` | Compile loose source to stripped verified KBC. Use advanced checked-input export for packages, source attachments and compile-once export plus link. |
| `engine.load_bytes(bytes)` | Bounded decode, independent verification and link. Works with defaults disabled. Source attachments support inspection only. |
| `program.actor()`, `program.actor_with_limits(limits)` | Return `Runtime` directly. Pass the default or explicit `RuntimeLimits` and the inherited `ConversionLimits` into actor construction once. |
| `program.bind::<A, R>(path)` | Return `TypedFunc<A, R>`. Use `()`, `(T,)` and `(T, U)` for zero, one and two arguments. A root argument is passed by shared reference. |
| `program.function(path)` | Return a checked `Func` for [dynamic calls](#dynamic-calls) with `actor.call_dynamic(&func, args)?`. |
| `program.bind_async::<A, R>(path)` | Return `AsyncFunc<A, R>`. `actor.submit(handle, args)?` evaluates the factory and admits work. `drive_ready()?` drives it. Task cancellation and outcomes retain their current semantics. |
| `program.bind_scoped::<T, A, R>(path)` | Return `ScopedFunc<T, A, R>`. The tuple excludes the leading Host parameter. Pass the handle by reference to `scope_host`. |
| `program.bind_method::<A, R>(ty, name)` | Return a checked instance method. `actor.call_method(&receiver, &method, args)?` takes the actor's struct root separately. |
| `program.bind_associated::<A, R>(ty, name)` | Return a typed function for a public associated function. Generic applications take explicit owner and member arguments in `advanced`. |

The same operations apply to a shared program. Bindings work in sibling
actors subject to the existing lineage, introduction and actor checks. Keep
reflection limited to declared metadata and field access. Retain advanced
interfaces, asynchronous members, cold Futures and task scopes.

#### Dynamic calls

A configurable handler with a known signature can already use
`program.bind::<(i32, i32), i32>(path)?`. A console or editor may learn
both the path and the signature only after loading a program. For the same
`add` export from section 1, the host can inspect its signature and pass
a slice assembled at runtime.

```rust
let add = program.function("add")?;
assert_eq!(add.params(), &[ValType::I32, ValType::I32]);
assert_eq!(add.return_type(), &ValType::I32);

let args = [Value::I32(1), Value::I32(2)];
assert!(matches!(actor.call_dynamic(&add, &args)?, Value::I32(3)));
```

**Lookup.** `Executable::function(&self, path: &str) -> kagari::Result<Func>`
resolves a public, closed, synchronous free function. Check the entire
signature, including the result, at lookup. Missing, inaccessible or
unsupported targets fail at binding. Exclude open generics. Use the
existing bindings for async factories, methods and scoped Host entries. Metadata
inspection alone grants no authority to invoke a function.

Runtime owns `Func`. Resolve the [named entry](../crates/kagari-runtime/src/code.rs)
and immutable signature from one verified image, including stripped KBC.
`params() -> &[ValType]` and `return_type() -> &ValType` borrow that signature.
Retain the slot, lineage and introduction epoch alongside the signature.
Sibling actors can reuse the handle. Each invocation selects the current
body through the same [named dispatch](../crates/kagari-runtime/src/vm.rs)
as `call`, without repeating path lookup or retaining a body across reload.

**Values.** Each `ValType` describes one exact Kagari type. Start with
[Runtime scalars](../crates/kagari-runtime/src/scalar.rs) including unit,
owned strings and public script structs. `Value` carries the corresponding
tagged scalar, `Value::String(String)` or `Value::Struct(StructRoot)`.
Use `&[]` for zero arguments and `Value::Unit` for a unit result. Struct
descriptors preserve nominal identity and type arguments. A returned
[struct root](../crates/kagari-runtime/src/api/runtime/reflection.rs)
keeps the object live and can be passed back to its actor. Keep raw VM
values, Rust borrows and Host or Native payloads outside this API.

**Invocation.** Runtime checks each call against the bound signature.

```rust
pub fn call_dynamic(
    &mut self,
    function: &Func,
    args: &[Value],
) -> Result<Value, ExecutionError>
```

1. Apply normal actor admission and handle checks. Check the argument count
   first, then compare exact types left to right. Validate root ownership,
   generation and access before use. Preserve distinct invalid-handle and
   root errors. Never coerce numeric widths or parse strings implicitly.
2. Report mismatches as structured `ExecutionError` kinds before script
   entry. For `add(1)` return `ArgumentCountMismatch { expected: 2, actual: 1 }`.
   For `add(1, true)` return `ArgumentTypeMismatch { index: 1, expected: I32, actual: Bool }`.
   Indices are zero-based. Neither failure runs the body or its callbacks.
3. Reuse the [conversion and rooting rules](#52-owned-data-and-explicit-roots).
   Borrow inputs, prepare them once and execute once. Preserve limits,
   cancellation, cleanup and completed effects if result conversion fails.
   Keep typed calls on their existing carriers without constructing a
   `Value` slice.

[Wasmtime 53.0.0-dev `Func::call`](https://docs.wasmtime.dev/api/wasmtime/struct.Func.html#method.call)
checks a value slice at invocation, while
[`Func::typed`](https://docs.wasmtime.dev/api/wasmtime/struct.Func.html#method.typed)
checks a reusable typed signature up front. Wasmtime ties functions to a
store. Kagari shares named handles across sibling actors and keeps managed
results rooted in the issuing actor.

### 3.4 Errors and cancellation

Use `kagari::Result<T>` for fallible builder and SDK wrapper operations.
Actor operations such as `call`, `scope_host`, `submit` and `read_root`
return `Result<T, ExecutionError>` with their own success type. Re-export
`ExecutionError` at the SDK root. Implement `From<ExecutionError> for Error`
in `kagari` so hosts can use `?` throughout setup and execution. For example,
`let sum = actor.call(add, (1, 2))?;` inside a `kagari::Result<()>` function
converts only the error. A caller handling the result directly can inspect
the original execution kind and provenance.

A non-exhaustive `kagari::Error` preserves its source and stage.
Distinguish configuration,
installation, backend initialization, I/O, source diagnostics, artifact
verification, link, binding, Host access, conversion, execution and update
conflicts. Source-only and backend-specific variants follow their features.
Keep diagnostic codes, revisions, origins, execution kind and bounded async
provenance. Provide `error.is_cancelled()` across stages without erasing the
original error. A script `Err(e)` is a successful SDK return containing data.
A provider fault is a `NativeFault`.

The SDK owns the cancellable methods for build, compile, export, load and
reload. `kagari-runtime` defines both forms of `call`, `call_dynamic`,
`call_method`, `scope_host`, `submit` and explicit root conversions. Append `_with_cancel`
and a final `&CancellationToken` for explicit cancellation. Both forms
enter the same checked operation. Migrate existing actor calls with a token
to the suffixed methods, including in direct Runtime consumers. For
example, `actor.call_with_cancel(add, (1, 2), &cancel)?` uses that token through
conversion and execution. Submission cancellation ends at admission. Cancel
an admitted task via its handle. Preserve the default-off
[execution policy](spec/execution.md#opt-in-execution-cancellation), watchdog
scope, and unconditional admission and lifecycle checks.

[Tokens](../crates/kagari-base/src/cancellation.rs) are clonable and externally
cancellable, including through a Native callback. Give each default operation
independent cancellation state. Never reuse an exposed token across calls.
Measure token creation on repeated scalar calls before choosing any lazy
representation. Do not claim allocation-free calls without measurements.

## 4. Register Rust modules

### 4.1 Ordinary functions

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("application::text", |m| {
            m.func("split_once", |text: &str, sep: &str| {
                text.split_once(sep).map(|(a, b)| (a.to_owned(), b.to_owned()))
            })
        })?
        .build()?;

    let program = engine.compile(r#"
        use alloc::string::String;
        use core::option::Option;
        use application::text::split_once;
        pub fn run() -> Option<(String, String)> { split_once("a=b", "=") }
    "#)?;
    let run = program.bind::<(), Option<(String, String)>>("run")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(run, ())?, Some(("a".into(), "b".into())));
    Ok(())
}
```

Core has [no implicit prelude](spec/builtins.md#namespaces-and-prelude).
The adapter borrows both strings only for the closure. After those views
end, it encodes the owned pair under the active call's roots and limits.
The example requires the owned conversion phase. Keep the existing Unicode,
absent separator and stripped artifact coverage in integration tests.

### 4.2 Composition and declaration authority

```rust
fn combat(multiplier: i32) -> kagari::Result<NativeModule> {
    let mut m = NativeModule::builder("game::combat");
    m.func("bonus", move |attack: i32| {
        attack.checked_mul(multiplier).ok_or(NativeFault::Failed("bonus overflow"))
    })?;
    m.extend(register_status_effects)?;
    m.build()
}

let engine = Engine::builder()
    .add_module(combat(2)?)?
    .add_modules([inventory()?, quests()?])?
    .add_bundle(physics)?
    .build()?;
```

- `module(path, configure)` uses the same `ModuleBuilder` as a standalone
  module. `func`, `func_with_ctx`, `host_type`, `native_type`, `method`, `dto`
  and `extend` return `kagari::Result<()>`. Split a large module with helpers
  taking `&mut ModuleBuilder`. `NativeBundle::modules(self)` returns
  `kagari::Result<Vec<NativeModule>>` for `add_bundle`. Bundles supply modules
  without mutating unrelated engine configuration. Pass captured `Arc`
  services explicitly. No global registration.
- `NativeModule::build()` validates local names and declarations. The first
  path segment identifies the package. `EngineBuilder::build()` indexes all
  owners before resolving any cross-module reference. Reject duplicate paths,
  symbols, alias conflicts, ambiguous or missing types, open declarations and
  attempts to replace bundled owners. Resolve `game::inventory` references to
  `game::combat::Player` identically in either insertion order. Use a qualified
  declaration for ambiguous Rust payloads. Never select the first match.
- The SDK freezes a callback-free `ProviderSpec` per resolved module with
  canonical identities, signatures, access, storage and effects. Derive the
  closed `ExecutableModule` and the separate DTO expectations from it once.
  Keep captured Rust implementations separate. [HostPackage](../crates/kagari-runtime/src/api/engine/registration.rs)
  checks and seals the entire installation, including storage and DTOs,
  independently of any program requesting them.
- With `source`, render valid authored declarations, imports and package
  aliases from that same spec. Use deterministic parameter names and check
  exact contracts through the [provider admission path](spec/embedding-api.md#authored-source-providers).
  `engine.export_declarations(dir)` exports the same documents and package
  mapping for tooling. Verify a consumer with `kg check` and analyzer queries.
  Export grants no callback authority. With source disabled, install the
  identical evidence and adapters without generating or parsing text.

### 4.3 Callback boundaries

| Registration | Allowed operation |
| --- | --- |
| `m.func(name, f)` | Closed scalars, immutable call-local `&str`, supported owned values and derived DTOs. Return a supported value or `Result<R, NativeFault>`. No VM context during the borrow. |
| `m.func_with_ctx(name, f)` | Explicit `NativeCtx` and checked `NativeRef` carriers. Resolve strings with `cx.string(&arg)?`. End the view before allocation, root creation or other mutable context operations. |
| `m.native_type::<Config>("Config")` and `m.method("Config", "multiplier", f)` | Exact opaque storage. A shared or exclusive Native receiver loan exposes the payload and cancellation only. No reentry or VM allocation during the loan. |
| `m.host_type::<Player>("Player")` | Install checked external fields and access policy. For Rust callbacks on external state use the advanced `HostFn` route with scoped `HostCtx::read` or `write`. Reentry needs an explicit checked policy and ended loans. |

Require reusable closures to implement `Fn + Send + Sync + 'static`, with
fresh call lifetimes for borrowed arguments. Use Runtime-owned adapters for
captured state. Keep the existing [Native carrier and receiver checks](../crates/kagari-runtime/src/native/binding.rs).
Do not infer an unrestricted `&mut Player` for an ordinary function.
`NativeData` proves edge-free payloads. A separate `KagariType` derive with
`#[kagari(path = "game::damage::Config")]` supplies the exact managed target.
Check it against the registration site. A Rust `Result<T, E>` used as script
data needs a supported script error codec. Reserve `NativeFault` for the
outer provider result and never encode it as script data.

## 5. Choose the data boundary

| Host intent | API | Cost and ownership |
| --- | --- | --- |
| Pass a scalar | `actor.call(f, (n,))` | Existing checked scalar carrier. |
| Exchange independent data | `actor.call(f, (value,))` | Fallible owned conversion. Changes to the script copy do not mutate the original Rust value. |
| Keep a script object | `Root<T>`, `actor.read_root(&root)?` | Actor-local lease. Pass `&root` repeatedly and copy only on an explicit read. |
| Lend live Rust state | `actor.scope_host(&f, &mut player, args)?` | A checked synchronous Host loan. Completed writes persist even on a later trap. |
| Keep a durable Rust resource | Advanced registered Host handle | Host-owned storage with explicit revocation, owner and generation validation. |

### 5.1 Scoped Host access and hot reload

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

Resolve the leading parameter of the verified `hit` signature in the same
image used to bind the entry. Look up its exact declaration in that
[installation's Host bindings](../crates/kagari-runtime/src/host/binding.rs),
then validate registry, Rust `TypeId`, trailing parameters and result. Retain
the checked schema in `ScopedFunc`. If `game::Player` and `admin::Player`
both use Rust `Player`, the signature chooses the declaration. Never look up
a unique schema by Rust type alone. Check dynamic loans and field access on
each use, reject escape, and revoke the scope on return, trap, cancellation,
depth failure or unwind. A readonly field remains readonly through this view.

### 5.2 Owned data and explicit roots

```rust
use kagari::prelude::*;

#[derive(Debug, PartialEq, KagariValue)]
struct Score {
    points: i32,
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |m| m.dto::<Score>())?
        .build()?;
    let program = engine.compile(r#"
        use game::Score;
        pub fn echo(s: Score) -> Score { s }
    "#)?;
    let copy = program.bind::<(Score,), Score>("echo")?;
    let keep = program.bind::<(Score,), Root<Score>>("echo")?;
    let reuse = program.bind::<(Root<Score>,), Root<Score>>("echo")?;
    let mut actor = program.actor();
    let value = actor.call(copy, (Score { points: 7 },))?;
    let root = actor.call(keep, (value,))?;
    let same = actor.call(reuse, (&root,))?;
    assert_eq!(actor.read_root(&same)?.points, 7);
    Ok(())
}
```

**Declaration ownership.** `m.dto::<Score>()` declares and authorizes
`game::Score` in the provider, using the module and derived name. Emit
`pub struct Score { pub var points: i32 }` for this derived record, matching
the writable fields of the existing derived schema route. For an
existing script declaration use `#[kagari(path = "game::players::Score")]`
and `Engine::builder().authorize_dto::<Score>()?.build()?` instead. That
operation installs the Rust expectation without emitting a duplicate script
type. Paths are canonical package, module and item names, independent of
import aliases. Require a full path for script-owned types. Reject conflicts
with the registered owner or a rename. Register nested schemas together and
reject inconsistent identities, field access, shapes or variants. Preserve
[explicit independent DTO admission](../crates/kagari-runtime/src/vm/dto/schema.rs)
at link. A path or a matching artifact alone grants no conversion authority.

**Conversion ownership.** The current [call path](../crates/kagari-runtime/src/api/runtime.rs)
uses infallible `A::encode` and `R::read`. A derive cannot make those operations
allocate safely or report decode failure. Runtime owns a sealed mapping from
public argument and result types to existing checked carriers. Bind against
the installed schema once. Keep immutable schema facts in the linked image.
Choose owned or rooted conversion through the Rust types of each binding,
so the three bindings of `echo` can share a named entry without overwriting
one another. Keep `TypedFunc` copyable. Derives supply
shape and codec implementations through a checked extension point. They
cannot implement raw VM carriers.

1. Check admission and handle ownership before invoking user conversion.
   Prepare inputs once, left to right. Keep each managed intermediate rooted
   through later allocations and the call. Input failure prevents script entry.
2. Execute once under the same actor, cancellation scope and watchdog.
   Preserve trap order, Host writes and completed effects. Pass scalars and
   existing exact roots directly. Never round-trip them through Serde.
3. Keep the result rooted during fallible decode. Distinguish input and
   output failures, including the affected field where available. A decode
   failure after a script write leaves the write committed. Never retry.
   Enforce the actor's directional conversion limits and managed heap limits.
   Preserve the conversion stage and cause in `ExecutionError` before any
   SDK error conversion.
   Release temporary roots and loans on every exit, including unwind.
4. `Root<T>` requires a supported reference carrier. Validate actor, generation,
   lineage and exact type before reuse or reading. Keep specialized Native,
   Host and reflection roots distinct. Async outcomes retain their existing
   actor-independent result carriers. Use explicit actor reads for rooted
   DTOs instead of decoding behind `Task::outcome()`.

`KagariValue` uses the typed codec. `KagariSchema` uses the Serde bridge
and preserves supported Serde naming and shape rules. Both remove manual
marker types from the SDK. Serde users still depend on Serde for its derives.

#### Advanced conversion limits

Use the [Runtime defaults](../crates/kagari-runtime/src/vm/dto/types.rs)
unless the host needs a different bound. Each owned encode or decode starts
with fresh counters for depth (maximum 64, root at zero), nodes (1,000,000)
and cumulative UTF-8 string bytes (16 MiB). For example, decoding a record
with two 9 MiB strings exceeds the byte limit even though each string fits.
Passing an existing root by reference skips the copy. Reading it into an
owned Rust value applies the limits again.

Import `ConversionLimits` explicitly when overriding the defaults.
The following engine allows up to 32 MiB of strings per conversion while
keeping the default `RuntimeLimits`. Neither setting changes `JsonLimits`.

```rust
use kagari::{Engine, advanced::ConversionLimits};

let engine = Engine::builder()
    .with_conversion_limits(ConversionLimits {
        max_string_bytes: 32 * 1024 * 1024,
        ..ConversionLimits::default()
    })
    .build()?;
```

## 6. Reload one installation

```rust
let shared = engine.compile_package("scripts/Kagari.toml")?.into_shared();
let mut actor = shared.actor();
shared.reload_files([
    ("src/combat.kgr", combat_v2),
    ("src/skills.kgr", skills_v2),
])?;
shared.reload_package_from("releases/v3/Kagari.toml")?;
shared.reload_package()?;
```

| Operation on `SharedProgram` | Candidate and successful baseline |
| --- | --- |
| `reload_source(text)` | Replace the sole loose document, preserving its identity. |
| `reload_files(edits)` | Replace existing physical documents in the last committed source capture. Resolve package paths from the selected manifest directory. Reject duplicate physical targets, unknown files, provider edits and ambiguous aliases before checking the batch. |
| `reload_package()` | Reacquire the full package closure from the committed manifest. Disk contents replace any in-memory edits. Use this route for file set or dependency changes. |
| `reload_package_from(manifest)` | Acquire a staged directory for the same root identity. Success changes the manifest used by the next disk reload. |
| `reload_bytes(bytes)`, `reload_kbc_file(path)` | Verify and stage a complete compatible KBC successor. Success clears the replayable source baseline, even for attached source. Subsequent source edits return `MissingCompilationContext`. |

A loaded artifact starts without a source baseline. Reject a wrong source
mode before acquiring inputs. To resume source editing after a binary switch,
compile a new source program explicitly. That creates a separate installation.
Source convenience methods require `source`. Binary reload always remains
available. A standalone KBC can lack a required retained application and fail
staging even if it links as a fresh program.

**Commit protocol.** All SDK publication routes, including advanced
`prepare_update` and `publish`, use one coordinator per shared installation.

1. Capture a matching baseline revision, immutable replay inputs, provider
   profile and exact Runtime base under a short coordinator lock. Pin the
   base before reading files. Do not hold the lock during I/O, checking,
   lowering, verification or linking.
2. Build a detached candidate. Lower source against that base's retained
   demand envelope and headers, as in [source preparation](../crates/kagari/src/engine/source/exports.rs).
   Extend Runtime's [staging boundary](../crates/kagari-runtime/src/api/program.rs)
   to carry the captured base through preparation. Never take a newer base
   after reading old inputs. Preconstruct the next baseline before commit.
3. At the host's publication boundary, lock the coordinator, recheck revision
   and cancellation, then ask Runtime to publish against the exact base.
   On success perform only an infallible baseline swap before unlocking.
   Drop retired state outside the lock. An already committed change succeeds
   even if cancellation arrives immediately afterward. Failures publish
   nothing and never advance the baseline. Reject stale or foreign updates
   without automatic retry.
4. Actors adopt according to [Runtime publication](architecture/runtime/reload.md).
   No actor takes the SDK coordinator lock. Publication swaps the complete
   candidate for one installation. It runs no initializers or callbacks and
   preserves statics. Created closures, Futures, admitted frames and queued
   invocations retain selected bodies, providers and type environments.
   Their ordinary inner calls select current implementations. Independent
   installations can be staged with `PackageBuildSet` and published separately,
   without a cross-program rollback guarantee.

For example, starting from files `A1/B1`, committing `A2` then editing only
`B` yields `A2/B2`. If `A2` failed, the second edit yields `A1/B2`. Two drafts
prepared from `A1/B1` cannot both commit. The losing caller can inspect the
conflict and prepare a fresh edit. The [retained async regression](../crates/kagari/tests/compact_composition.rs)
also checks that an old task and a fresh task return different correct values.

## 7. Cargo features and derives

Keep the existing default `source` and `native` selection. The table describes
a dependency with `default-features = false` plus the listed features.

| Feature | Available operations |
| --- | --- |
| None | Core and Alloc, builder, custom providers, verified KBC load and reload, interpreter, typed calls. Exclude compiler, sema and codegen dependencies. |
| `source` | Source and package compilation, declaration and bytecode export, source updates. |
| `std-*` or `stdlib` | Selected or full Std. Neither enables `source`. Only include Std documents in source builds. Gate the Std adapter's `serde_json` dependency on `std-json`. Source examples request `source` explicitly. |
| `derive` | `HostType`, `NativeData`, `KagariType` and `KagariValue`. Works without source. |
| `serde` | Serde DTO bridge. `serde` plus `derive` exposes `KagariSchema`. |
| `jit` | Cranelift for eligible verified bodies without a source frontend. |
| `native`, `aot-build`, `aot-load` | Preserve separate code generation, trusted build and unsafe loading boundaries. Keep JIT and AOT loading unavailable on WASM. |
| `cancellation` | Cooperative active execution checks under the existing feature policy. |

[Current expansion](../crates/kagari-derive/src/value.rs) names internal
crates and unqualified `Result`. Follow [Rust macro hygiene](https://doc.rust-lang.org/reference/procedural-macros.html#procedural-macro-hygiene).
Resolve the consumer's Cargo name for `kagari`, including renames, and use
one narrowly scoped, doc-hidden SDK support module for generated paths.
Fully qualify standard types and avoid shadowable identifiers. Keep lower
layer consumers independent of the facade through an explicit derive target
for their own support paths. Never add an SDK dependency to Runtime.
Prove the public path in a separate Cargo manifest with no workspace dev
dependencies. SDK examples alone can mask missing dependencies.

## 8. Implementation order and acceptance

### Migration status

UX01 through UX06 are implemented. UX07 is validating the integrated SDK.
The embedding specification owns the new public surface and the architecture
describes transactional publication. Focused tests exercised the detached
and live paths, staged directory switching, competing updates, actual JIT
entry, DTOs, Host and Native callbacks, independent derive consumers and
feature-selected source-free Std products. Windows drive paths now keep
canonical keys separate from display names. Source staging preserves the
initial manifest-relative package families. A candidate missing retained
modules correctly failed lowering, so the success fixture retains its modules.

Initial scalar measurements found one heap allocation for each default call
and two more for dynamic argument buffers. The SDK uses Rust 1.100.1
[OnceLock](https://doc.rust-lang.org/1.100.1/std/sync/struct.OnceLock.html)
to materialize private shared state only when cloning, cancelling, subscribing
or comparing token identities. Polling before initialization cannot miss a
completed cancellation. Dynamic invocation keeps four arguments inline,
with fallible spill and the same root and validation lifetime. Integration
passed on the targeted SDK, retained generic and async, cancellation and
provider cases. The independent core, renamed derive, math and full Std
consumers passed. The AOT host built without default features. The selected
tests also cover the fallible Windows path and retained-module cases above.
The Std feature split required regenerating Core and per-group images. A Windows package capture
initially returned `UnsupportedUncPath`. Display normalization and a compatible
staged fixture resolved the integration errors. The [repeat measurement](performance-baseline.md#rust-sdk-call-and-installation-costs)
showed that the generic preparation array still invoked scalar adapters and a
mapped iterator. Inline direct conversions and borrow fixed tuple slots
without changing the lifetime of managed temporaries. Reused-token times
moved from 165 / 167 ns to 153 / 154 ns with cancellation off / on. Scoped
tests, workspace Clippy, structure, formatting and diff checks passed.
CI owns the complete matrix.

Migrate affected callers in the phase replacing their entrypoint. Preserve
existing format and ABI identifiers. Keep unrelated backend work out of this
plan. Each phase must build its selected consumers before the next relies on
it. Update this plan with evidence, failures and remaining CI scope.

| Phase | Delivery | Required evidence |
| --- | --- | --- |
| UX01 | Three SDK wrappers, direct Runtime re-export, features, errors and derive paths | Check actor type identity and thread traits at the SDK boundary. Verify feature gates and qualified `Result` in an independent renamed consumer with `derive` and a Host struct. |
| UX02 | Default builder, compile, load, typed and dynamic scalar calls, Runtime call forms, cancellation and JIT setup | Run both `add` forms and the UX02 [dynamic call checks](#dynamic-call-acceptance). Reuse handles on sibling actors and check a foreign program error directly and through `?`. Load stripped KBC. Check cancellation isolation and actual JIT entry on a supported target. |
| UX03 | Selectable Std, matching documents, image generator and registration | Pass the [Std cases](#std-acceptance) for selection, dependency closure, output and source-free builds. |
| UX04 | Module composition, closed provider synthesis, scalar and borrowed callbacks, Host schemas and receiver loans | Exercise cross-module order and exact source versus stripped KBC binding. Reject open or duplicate declarations, wrong registry, escaped loans and conflicting borrows. Check same Rust payload under two declarations. |
| UX05 | Runtime-owned conversion and roots, dynamic strings and struct roots, provider DTOs, script-owned DTOs, Serde and owned callback results | Run `split_once` and `Score` plus migrated value and Serde examples. Check inherited `ConversionLimits` on detached and shared actors, including with explicit `RuntimeLimits`. Verify wrong-shape rejection, GC between arguments, cleanup, committed effects on output failure and foreign actor rejection. |
| UX06 | Coordinated source and binary reload | Run `hit`, the two-edit and stale-base cases, cancellation, staged-directory failure and success, binary baseline invalidation, retained generic and async work, and dedicated actor isolation. |
| UX07 | Public docs, examples, performance evidence and migration cleanup | Run representative consumers locally. Retain advanced package, source-free, Host reentry, scoped Native, async and AOT examples. Move lasting contracts to the spec and guide after acceptance. |

### Dynamic call acceptance

- In UX02 load stripped KBC in a source-free consumer. Check the signature
  and results of two calls with different inputs through one scalar handle.
  Reject an unsupported result at lookup. Use a counter to verify both
  rejected calls leave script state unchanged and the next valid call
  increments it once. Assert both error kinds and their fields from section 3.3.
- In UX05 pass a returned struct root back after GC, check object identity
  and reject a sibling actor's root. Exercise temporary string cleanup
  on cancellation through `call_dynamic_with_cancel`.
- In UX06 reuse the original `Func` after a compatible body edit. Check the
  new result on a subscribed actor and the original result on a detached one.

### Std acceptance

- Extend the [independent consumer checks](../scripts/check_features.py).
  Both math-only and full Std must load matching artifacts without compiler
  or source dependencies. Verify the math-only build excludes the Std JSON
  adapter dependency and embeds no unrelated Std group products.
- In one full build, run the two engines from section 3.2. Assert that
  `gcd(12, 8)` returns 4. Reject both explicit and prelude access to `Vec` in
  the math-only engine. Load a `std::io::println` artifact with and without I/O.
  Check exact sink output and rejection at link for the missing binding.
  In UX06 verify the rejected update leaves the previous code callable.
- Select JSON and random in opposite orders and exercise both against the
  same collection types. Retain mismatched map and missing adapter rejection.
  Compare the full preset with explicit selection of all six groups including
  prelude names and redirected output.

### Efficiency and verification

Both SDK and direct consumers call the same Runtime methods. Compare with
the pre-migration Runtime implementation on the same toolchain,
machine, Cargo profile, features, parallelism and cache state. Separate cold
build, provider installation, compile, artifact load, bind and repeated calls.
Measure repeated typed and dynamic calls to the same scalar export separately.
For a reused scalar handle compare default and explicit cancellation with
both execution policies. Report allocation counts and call time separately.
For a fixed DTO compare owned conversion against reusing a root, including
the cost of the final snapshot. Record embedded product sizes separately
from executable size. Investigate repeated preparation or material regressions
at the owning layer. Example length and assumed speedups are not acceptance
criteria.

Use focused owner tests and [testing guidance](testing.md). Preserve independent
behavioral assertions when simplifying examples. At implementation checkpoints
run `uv run --locked scripts/check_structure.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings` and `git diff --check`.
Full workspace tests and exhaustive feature, platform and backend matrices
remain CI-only.
