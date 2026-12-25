<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/horizontal-dark.svg">
    <img src="assets/brand/horizontal-light.svg" width="340" alt="Kagari">
  </picture>
</h1>

Kagari is a statically typed, GC-backed scripting language written in Rust. It
uses a Rust-inspired syntax without exposing Rust lifetimes or borrow-checking
annotations to script authors, designed for safe host embedding, deterministic
execution, and first-class hot reload.

- **Static types, no lifetime annotations:** fixed-width integers (`i8`–`i64`, `u8`–`u64`), generics, traits, associated types, `Option`/`Result` with `?`, and closures.
- **Explicit value vs reference semantics:** shared GC-managed `struct`s alongside immutable snapshot `value struct`s.
- **Safe Rust host boundary:** host state stays outside the script heap behind checked adapters, scoped borrows, and typed native modules.
- **First-class hot reload:** live module updates with retained closures/frames and current-implementation call selection.
- **Portable artifacts & multiple backends:** source-free `.kbc` packages and `.kapp` apps running on the bytecode interpreter, Cranelift Eager/Tiered JIT, or native AOT bundles.

---

## Language Tour

```kagari
#[derive(PartialEq)]
value struct Point {
    val x: i32,
    val y: i32,
}

impl Point {
    fn shifted(self, dx: i32, dy: i32) -> Point {
        Point { x: self.x + dx, y: self.y + dy }
    }
}

struct Entity {
    var pos: Point,
    var hp: i32,
}

enum Command {
    Move(i32, i32),
    Damage(i32),
}

trait Score {
    fn score(self) -> i32;
}

impl Score for Entity {
    fn score(self) -> i32 {
        self.pos.x + self.pos.y + self.hp
    }
}

fn evaluate<T: Score>(item: T, bonus: fn(i32) -> i32) -> i32 {
    bonus(item.score())
}

fn apply(entity: Entity, cmd: Command) -> Result<i32, String> {
    match cmd {
        Command::Move(dx, dy) => {
            entity.pos = entity.pos.shifted(dx, dy);
            Ok(entity.hp)
        },
        Command::Damage(dmg) => {
            if dmg < 0 {
                return Err("negative damage");
            }
            entity.hp -= dmg;
            Ok(entity.hp)
        },
    }
}

fn run() -> Result<i32, String> {
    val hero = Entity { pos: Point { x: 2, y: 3 }, hp: 100 };
    apply(hero, Command::Move(4, 1))?;
    apply(hero, Command::Damage(20))?;
    Ok(evaluate(hero, |s: i32| s * 2))
}

fn main() -> i32 {
    match run() {
        Ok(score) => if score == 180 { 0 } else { 1 },
        Err(_) => 1,
    }
}
```

Explore more in the [runnable examples](examples/README.md), the
[language guide & browser Playground](site/README.md), and the
[formal grammar](docs/kagari.ebnf).

---

## Quick Start

### CLI (`kg`)

Build the CLI with `cargo build --release -p kagari-cli --bin kg`. It includes
Cranelift JIT by default. Add `--no-default-features` for a VM-only binary.
Workspace release builds use Fat LTO for cross-crate optimization. Expect
longer links. Set `CARGO_PROFILE_RELEASE_LTO=false` for a build with Cargo's
default local LTO policy.

With `kg` on your PATH, run `kg new hello`, then `cd hello` and `kg run`.
Use `kg new game-rules --lib` for a library or [`kg init`](docs/spec/toolchain-tools.md#creating-a-package)
to add a manifest to an existing directory. Both commands join the nearest
Kagari workspace by default. Use `--standalone` for an independent package.

```sh
# Check, format, and lint source files
cargo run -p kagari-cli -- check examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- fmt examples/syntax/value-struct.kgr --check
cargo run -p kagari-cli -- lint examples/syntax/value-struct.kgr -D warnings

# Run directly (interpreter by default, or with Cranelift JIT)
cargo run -p kagari-cli -- run examples/syntax/value-struct.kgr
cargo run -p kagari-cli -- run --jit=tiered examples/syntax/value-struct.kgr

# Compile a module tree without project discovery
cargo run -p kagari-cli -- compile examples/syntax/value-struct.kgr --emit kbc,dep-info --out-dir out

# Pack into a self-contained source-free .kapp application and run it
cargo run -p kagari-cli -- build --app -o app.kapp path/to/main.kgr
cargo run -p kagari-cli -- run app.kapp
```

Integer overflow checks are enabled by default; `--release` wraps ordinary
`+`/`-`/`*`/unary `-` (division, remainder, shifts, and array bounds remain
checked). See [toolchain tools](docs/spec/toolchain-tools.md) for package
builds (`.kbc`), disassembly (`kg inspect`), and JSON diagnostics, and
[AOT deployment](docs/spec/aot.md) for `kg build --aot`.

### Embed in Rust

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder()
        .with_stdlib()      // optional: select Std modules or full stdlib
        .with_tiered_jit()  // optional (with `jit` feature): eager or tiered JIT
        .build()?;

    let program = engine.compile("pub fn add(a: i32, b: i32) -> i32 { a + b }")?;
    let add = program.bind::<(i32, i32), i32>("add")?;

    let mut actor = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    Ok(())
}
```

- **Compiler-free host:** disable default features and load precompiled
  bytecode via `engine.load_bytes(bytes)`.
- **Host interop, cancellation & hot reload:** see the
  [embedding API spec](docs/spec/embedding-api.md),
  [native registration guide](docs/native-registration.md), and
  [Rust embedding examples](crates/kagari/examples).

---

## Performance

[AWFY](benchmarks/suites/awfy/README.md) execution times after 30 warmups on
Windows 11 x64 (Core i9-12900K), comparing Kagari's eager Cranelift JIT
with OpenJDK 17.0.7 HotSpot.

| Benchmarks | Kagari JIT time / HotSpot time (geometric mean) |
| --- | ---: |
| Micro (9) | 1.65× |
| Macro (5) | 6.55× |
| **All 14** | **2.70×** |

---

## Documentation & Project Status

Kagari is **pre-1.0 and unpublished**, with an end-to-end working pipeline
(frontend, Sema, MIR, verifiable `.kbc`/`.kapp` bytecode, VM, GC, hot reload,
LSP analyzer, formatter/linter, debugger hooks, Cranelift JIT/AOT, and browser
WASM playground). Specifications are authoritative; breaking changes occur
freely while architecture and performance are actively refined.

| Topic | Document |
| --- | --- |
| Full documentation index | [docs/README.md](docs/README.md) |
| Project goals & crate architecture | [docs/project_goal.md](docs/project_goal.md), [docs/architecture.md](docs/architecture.md) |
| Language & runtime specs | [docs/spec/syntax.md](docs/spec/syntax.md), [docs/spec/value-semantics.md](docs/spec/value-semantics.md), [docs/spec/runtime.md](docs/spec/runtime.md) |
| Embedding, hot reload & JIT specs | [docs/spec/embedding-api.md](docs/spec/embedding-api.md), [docs/spec/module-activation.md](docs/spec/module-activation.md), [docs/spec/jit.md](docs/spec/jit.md) |
| Consolidated architecture review | [docs/architecture-review-consolidated.md](docs/architecture-review-consolidated.md) |
| Active roadmap | [docs/implementation-roadmap.md](docs/implementation-roadmap.md) |
| Engineering & contributor rules | [AGENTS.md](AGENTS.md) |

**Conventions** · <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kgr-dark.svg"><img src="assets/icons/kgr-light.svg" width="16" alt=""></picture> source files `.kgr`
· <picture><source media="(prefers-color-scheme: dark)" srcset="assets/icons/kbc-dark.svg"><img src="assets/icons/kbc-light.svg" width="16" alt=""></picture> linkable packages `.kbc`
· <img src="assets/icons/kapp.svg" width="16" alt=""> standalone apps `.kapp`
· CLI `kg` · Rust SDK crate `kagari`.
