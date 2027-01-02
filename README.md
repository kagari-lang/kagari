<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/horizontal-dark.svg">
    <img src="assets/brand/horizontal-light.svg" width="340" alt="Kagari">
  </picture>
</h1>

<p align="center">
  <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  A statically typed, GC-backed scripting language for Rust-hosted applications —<br>
  built for <strong>shared programs with isolated actors</strong>, <strong>state-preserving hot reload</strong>,<br>
  <strong>safe low-friction Rust interop</strong>, and <strong>Cranelift JIT / native AOT execution</strong>.
</p>

---

## Why Kagari?

Most embedded scripting languages force a trade-off between safety, speed,
tooling, and live updates. Kagari is designed from the ground up for
long-running Rust hosts — game servers, plugin hosts, editors, and simulations:

```text
                       ┌─► Actor 1  (independent GC heap + ActorData<Room>, Thread A)
  Program ─────────────┼─► Actor 2  (independent GC heap + ActorData<Room>, Thread B)
  (Send + Sync:        └─► Actor N  (independent GC heap + ActorData<Room>, Thread N)
   verified bytecode,
   Cranelift JIT code, ◄── program.reload_source / reload_files / reload_inputs
   reload table)           (atomic live update: statics, heap objects & closures preserved)
```

- **Compile once, share everywhere:** one `Send + Sync` `Program` shares
  verified bytecode, Cranelift JIT machine code, and its reload table across
  hundreds or thousands of isolated actors. Each actor owns an independent
  precise tracing GC heap and is `Send` — move actors across host worker
  threads with zero global GC stop-the-world locks.
- **First-class hot reload:** replace implementations live while preserving
  persistent `static`s, heap objects, retained closures, and suspended
  `Future`s. Ordinary calls switch to new code immediately; failed reloads roll
  back atomically without corrupting live state.
- **Zero-boilerplate, memory-safe Rust interop:** keep host state outside the
  script heap behind `#[derive(KagariValue)]`, `#[derive(HostType)]`,
  `#[derive(SharedType)]`, `ActorData`, zero-copy `&mut [T]` numeric slice
  loans, and scoped/durable host handles — no raw Rust references leaking into
  GC, no lifetime annotations in scripts.
- **Fast execution & compiler-free deployment:** run on the bytecode VM,
  Cranelift Eager/Tiered JIT, or native AOT bundles, and ship verified
  source-free `.kbc` packages or `.kapp` apps (`--no-default-features`).
- **Complete toolchain out of the box:** `kg` CLI (`check`, `fmt`, `lint`,
  `test`, `build`, `inspect`), `kagari-analyzer` LSP (progressive inference
  completion, `rust-analyzer`-style postfix `.if`/`.for`/`.val`/`.match`,
  generic signature help, refactors, runnable CodeLens), VS Code & Zed
  extensions, DAP debugger, and browser WASM playground.

---

## Core Capabilities

### 1. Shared `Program`, Isolated Actors & Live Hot Reload

Compile a program once, drive independent actors across threads, and push live
logic fixes without resetting state or dropping existing closures:

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile(r#"
        static var HITS: i32 = 0;

        fn bonus(x: i32) -> i32 { x + 1 }

        pub fn hit(x: i32) -> i32 {
            HITS += 1;
            bonus(x) + HITS
        }
    "#)?;

    let hit = program.bind::<(i32,), i32>("hit")?;

    // One shared Program drives many isolated actors (each with its own GC heap).
    let mut room_a = program.actor();
    let mut room_b = program.actor();
    assert_eq!(room_a.call(hit, (10,))?, 12); // bonus(10)=11, HITS=1
    assert_eq!(room_b.call(hit, (10,))?, 12); // independent state: HITS=1

    // Atomic hot reload: live actors keep their state and adopt new code on the next call.
    // Retained closures/Futures keep their selected body while inner calls select new code.
    program.reload_source(r#"
        static var HITS: i32 = 0;

        fn bonus(x: i32) -> i32 { x * 2 }

        pub fn hit(x: i32) -> i32 {
            HITS += 1;
            bonus(x) + HITS
        }
    "#)?;

    assert_eq!(room_a.call(hit, (10,))?, 22); // HITS preserved (now 2), bonus(10)=20
    assert_eq!(room_b.call(hit, (10,))?, 22);
    Ok(())
}
```

- Use `program.fixed_actor()` when an actor should stay pinned to its loaded
  image rather than adopting live updates.
- Load packages from disk (`compile_package`), in-memory/network virtual trees
  (`HostSourcePackage` / `PackageInput::captured`), or precompiled source-free
  bytes (`load_bytes`) with optional compilation caching.
- See the [reload specification](docs/spec/module-activation.md) and the
  end-to-end [isolated plugin host example](crates/kagari/examples/plugin_host/main.rs).

### 2. Safe, Low-Friction Rust ↔ Script Interop

Expose host types, per-actor state, zero-copy numeric buffers, and scoped or
durable Rust resources directly through typed closures — with compile-time
checks and runtime borrow/lifetime safety:

```rust
use kagari::prelude::*;
use kagari::advanced::CancellationToken;

#[derive(HostType)]
struct World {
    damage_scale: i32,
}

#[derive(KagariValue)]
#[kagari(value_struct)]
struct Hit {
    base: i32,
}

struct Room {
    total_damage: i32,
}

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .module("game", |m| {
            m.host_type::<World>()?;
            m.value_type::<Hit>()?;

            // Inject optional &CancellationToken and ActorData<&mut T>,
            // borrow &mut HostType, &str, by-value records, and zero-copy &mut [i32] slices.
            m.func(
                "apply_aoe",
                |cancel: &CancellationToken,
                 ActorData(room): ActorData<&mut Room>,
                 world: &mut World,
                 hit: Hit,
                 targets: &mut [i32]| {
                    cancel.check()?;
                    let dmg = hit.base * world.damage_scale;
                    for hp in targets.iter_mut() {
                        *hp = (*hp - dmg).max(0);
                        room.total_damage += dmg;
                    }
                    Ok::<_, NativeFault>(room.total_damage)
                },
            )?;
            Ok(())
        })?
        .build()?;

    let program = engine.compile(r#"
        use game::{World, Hit, apply_aoe};

        pub fn cast(world: World, hps: [i32]) -> i32 {
            apply_aoe(world, Hit { base: 15 }, hps)
        }
    "#)?;

    let cast = program.bind_scoped::<World, (Vec<i32>,), i32>("cast")?;
    let mut actor = program.actor_with_data(Room { total_damage: 0 });
    let mut world = World { damage_scale: 2 };

    // Single-call stack borrow: zero registration overhead, revoked automatically on return.
    let total = actor.scope_host(&cast, &mut world, (vec![100, 20],))?;
    assert_eq!(total, 60);
    Ok(())
}
```

Choose the right interop boundary for each workload:

| Mechanism | Best For | Safety & Allocation Model |
| --- | --- | --- |
| `#[derive(KagariValue)]` (`struct` / `value struct` / `enum`) | Small/medium DTOs crossing the boundary by value | Checked field-level conversion; supports `String`, `Option`, `Vec`, nested records |
| `#[derive(SharedType)]` (`Shared<T>`, `SharedList`, `SharedMap`) | Read-only host tables/configs queried heavily by scripts | Direct typed scalar field reads without copying the whole Rust struct |
| `#[derive(HostType)]` (`scope_host` / `register_host` + `HostRoot<T>`) | Stateful Rust services/resources mutated by scripts | Host-owned outside GC; dynamic borrow-conflict checks; durable handles work across `async` and support explicit `remove_host` |
| `&[T]` / `&mut [T]` on `m.func` | High-throughput numeric arrays (physics, grids, audio, batches) | Zero-copy checked slice loan over script numeric arrays with aliasing verification |

You can also bind and drive script `struct` / `value struct` instances directly
from Rust via `program.bind_struct`, `bind_method`, `bind_async_method`, and
`actor.get` / `actor.set`. See [embedding API](docs/spec/embedding-api.md) and
[host interop](docs/spec/host-interop.md).

---

## Performance Snapshot

Measured on Windows 11 x64 (Intel Core i9-12900K, `rustc 1.101.0`, workspace
Release with Fat LTO). Each row links to the full reproducible report, controls,
and open gaps in [docs/performance-baseline.md](docs/performance-baseline.md):

| Workload | Measured Result | Report & Notes |
| --- | --- | --- |
| **Host → Script prebound call** | **72–76 ns** (VM) · **117–120 ns** (Cranelift JIT) | Sync Rust→Kagari `add(n)` roundtrip ([runtime.md](docs/performance/runtime.md)) |
| **Tight loop (1,000 `i32` iters)** | **4.11 µs** (VM) → **374 ns** (Cranelift JIT, **~11×**) | Same prebound call path ([runtime.md](docs/performance/runtime.md)) |
| **Single-function hot reload** | **0.87 ms** (VM) · **1.10 ms** (JIT) | Live body replacement before actor adoption ([runtime.md](docs/performance/runtime.md)) |
| **50 isolated plugins: cached startup** | **2,618 ms → 109 ms** (**12.6 MiB** working set) | Explicit compilation store, interpreter ([plugin-host.md](docs/performance/plugin-host.md)) |
| **50 isolated plugins: live reload** | **~17–18 ms** (all 50, closures retained) | Subsequent live helper edits; warm-cache first edit recovers baseline ([plugin-host.md](docs/performance/plugin-host.md)) |
| **Shared host scalar scan (4,096 rows)** | **80.6 µs / 0 allocs** (−69.7% vs generic callback) | Typed `SharedType` scalar fast path, interpreter ([host-interop.md](docs/performance/host-interop.md)) |
| **AWFY JIT vs warmed HotSpot (Java 17 C2)** | **0.81×** Mandelbrot · **0.78×** Richards · **1.36–1.50×** Sieve/Towers/Permute/Queens/NBody · **1.83×** 14-case geomean | Wrapping arithmetic, full-native Cranelift JIT; GC-heavy macro cases actively being optimized ([native-workloads.md](docs/performance/native-workloads.md)) |

Reproduce benchmarks via the [benchmark guide](benchmarks/README.md).

---

## Language Tour

Rust-inspired static typing with Kotlin-like shared-object ergonomics — **no
lifetime parameters or borrow-checker annotations** in script code:

```kagari
#[derive(PartialEq)]
value struct Point {            // immutable by-value snapshot
    val x: i32,
    val y: i32,
}

struct Entity {                 // shared GC-managed reference object
    var pos: Point,
    var hp: i32,
}

enum Command { Move(i32, i32), Damage(i32) }

trait Score { fn score(self) -> i32; }

impl Score for Entity {
    fn score(self) -> i32 { self.pos.x + self.pos.y + self.hp }
}

fn apply(entity: Entity, cmd: Command) -> Result<i32, String> {
    match cmd {
        Command::Move(dx, dy) => {
            entity.pos = Point { x: entity.pos.x + dx, y: entity.pos.y + dy };
            Ok(entity.hp)
        },
        Command::Damage(dmg) => {
            if dmg < 0 { return Err("negative damage"); }
            entity.hp -= dmg;
            Ok(entity.hp)
        },
    }
}

fn run() -> Result<i32, String> {
    val hero = Entity { pos: Point { x: 2, y: 3 }, hp: 100 };
    apply(hero, Command::Move(4, 1))?;
    apply(hero, Command::Damage(20))?;
    Ok(hero.score())
}
```

- **Explicit semantics:** fixed-width numerics (`i8`–`i64`, `u8`–`u64`, `f32`/`f64`),
  checked overflow by default (`--release` wraps `+`/`-`/`*`/unary `-` while
  keeping division, shifts, and bounds checked), generics, traits, associated
  types, `Option`/`Result` with `?`, closures, and `async` with structured `join`.
- Explore [runnable examples](examples/README.md), the
  [language guide & browser Playground](site/README.md), and the
  [formal grammar](docs/kagari.ebnf).

---

## Toolchain & Editor Support

Kagari ships an integrated developer experience rather than a bare interpreter:

- **CLI (`kg`):** `new` / `init`, `check`, `fmt`, `lint`, `test`, `run`
  (interpreter or `--jit=eager|tiered`), `compile` (`.kbc`), `build --app`
  (self-contained `.kapp`), `build --aot` (native AOT), `inspect`, and `dap`.
- **Language Server (`kagari-analyzer`):** single-writer snapshot architecture
  with multi-package support, progressive inference completion (`HashMap::new(); m.`),
  Split-Edit postfix completion (`.if`, `.not`, `.val`, `.var`, `.for`,
  `.match` with checked arms, `.return`, `.await`), generic signature help,
  workspace rename & module file rename, refactors/assists (`Extract`/`Inline`,
  `Invert if`, `Generate impl`, `if val → match`, `Join Lines`, `Move Item`,
  on-type formatting), inlay hints, semantic tokens, and capability-gated
  runnable CodeLens.
- **Editor Adapters & Debugging:** bundled [VS Code](editors/vscode/README.md)
  (with integrated DAP debugger) and [Zed](editors/zed/README.md) extensions.

---

## Quick Start

For the 0.1 release, the Rust SDK is `kagari` (`cargo add kagari@0.1`) and the
CLI is `kagari-cli` (`cargo install --locked kagari-cli --version 0.1`).
Until those versions are available, build from the checkout as shown below.

### CLI (`kg`)

Build the CLI with `cargo build --release -p kagari-cli --bin kg` (Cranelift JIT
enabled by default; pass `--no-default-features` for a VM-only binary, or set
`CARGO_PROFILE_RELEASE_LTO=false` for faster local links).

```sh
# Create and run a package
kg new hello && cd hello && kg run

# Check, format, lint, and test
cargo run -p kagari-cli -- check examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- fmt examples/syntax/value-struct.kgr --check
cargo run -p kagari-cli -- lint examples/syntax/value-struct.kgr -D warnings
kg test

# Run with interpreter or Cranelift Tiered JIT
cargo run -p kagari-cli -- run examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- run --jit=tiered examples/syntax/value-struct.kgr

# Pack into a self-contained source-free .kapp application and run it
cargo run -p kagari-cli -- build --app -o app.kapp path/to/main.kgr
cargo run -p kagari-cli -- run app.kapp
```

### Rust SDK Examples

```sh
# End-to-end isolated plugin host with live hot reload and compilation cache
cargo run -p kagari --features cancellation --example plugin_host

# Other SDK examples (host interop, scoped/durable hosts, async tasks, AOT)
ls crates/kagari/examples
```

- **Opt-in SDK features:** `stdlib`, `jit`, `cancellation`, `serde`, and
  `aot-load` are feature-gated.
- **Compiler-free runtime:** disable default features (`--no-default-features`)
  and load verified bytecode via `engine.load_bytes(bytes)`.

---

## Documentation & Project Status

Kagari is **pre-1.0 and unpublished**, with an end-to-end working pipeline
(frontend, Sema, MIR, verifiable `.kbc`/`.kapp` bytecode, VM, GC, hot reload,
LSP analyzer, formatter/linter, DAP debugger, Cranelift JIT/AOT, and browser
WASM playground). Specifications are authoritative; breaking changes occur
freely while architecture and performance are refined.

| Topic | Document |
| --- | --- |
| Full documentation index | [docs/README.md](docs/README.md) |
| Project goals & architecture | [docs/project_goal.md](docs/project_goal.md), [docs/architecture.md](docs/architecture.md) |
| Language & runtime specs | [docs/spec/syntax.md](docs/spec/syntax.md), [docs/spec/value-semantics.md](docs/spec/value-semantics.md), [docs/spec/runtime.md](docs/spec/runtime.md) |
| Embedding, interop & reload specs | [docs/spec/embedding-api.md](docs/spec/embedding-api.md), [docs/spec/host-interop.md](docs/spec/host-interop.md), [docs/spec/module-activation.md](docs/spec/module-activation.md) |
| JIT, AOT & tooling specs | [docs/spec/jit.md](docs/spec/jit.md), [docs/spec/aot.md](docs/spec/aot.md), [docs/spec/toolchain-tools.md](docs/spec/toolchain-tools.md), [docs/architecture/lsp.md](docs/architecture/lsp.md) |
| Benchmarks & open findings | [docs/performance-baseline.md](docs/performance-baseline.md), [docs/review.md](docs/review.md) |
| Active roadmap & contributor rules | [docs/implementation-roadmap.md](docs/implementation-roadmap.md), [AGENTS.md](AGENTS.md) |

**Conventions** · <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kgr-dark.svg"><img src="assets/icons/kgr-light.svg" width="16" alt=""></picture> source files `.kgr`
· <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kbc-dark.svg"><img src="assets/icons/kbc-light.svg" width="16" alt=""></picture> linkable packages `.kbc`
· <img src="assets/icons/kapp.svg" width="16" alt=""> standalone apps `.kapp`
· CLI `kg` · Rust SDK crate `kagari`.
