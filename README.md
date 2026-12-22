# Kagari Language

Kagari is an early-stage strongly typed scripting language. It adopts a Rust-inspired syntax style, while deliberately avoiding Rust's native lifetime and borrow-checking model as a language feature that script authors must work with directly.

The current goal of the project is to build a language system suitable for embedding into host applications: one with clear type-system boundaries, stable runtime abstractions, first-class hot reload, and low-friction interoperability with Rust.

## Embed Kagari in Rust

```rust
use kagari::prelude::*;

fn main() -> kagari::Result<()> {
    let engine = Engine::builder().build()?;
    let program = engine.compile("pub fn add(a: i32, b: i32) -> i32 { a + b }")?;
    let add = program.bind::<(i32, i32), i32>("add")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(add, (1, 2))?, 3);
    Ok(())
}
```

Enable `std-math` and call `.with_std_modules([StdModule::Math])` for just math.
Enable `stdlib` and call `.with_stdlib()` for all groups. For a compiler-free
host disable the default features and use `engine.load_bytes(bytes)`. The
[embedding guide](docs/spec/embedding-api.md) covers registration, ownership,
cancellation and reload. See the [Rust examples](crates/kagari/examples).

## Records in scripts

An ordinary `struct` has shared identity. Use a `value struct` for an
immutable record whose fields travel together. A method can return a
replacement using the usual `self` receiver.

```kagari
value struct Point {
    val x: i32,
    val y: i32,
}

impl Point {
    fn shifted(self, dx: i32) -> Point {
        Point { x: self.x + dx, ..self }
    }
}
```

The [runnable example](examples/syntax/value-struct.kgr) replaces a local,
an array element, a Vec element and an ordinary object's writable field.
It keeps an earlier point unchanged. See the
[snapshot rules](docs/spec/value-semantics.md#value-struct-snapshots)
for evaluation order and shared references.

## Project Status

Kagari is still an early language, but the repository now contains an end-to-end implementation slice. The implemented pipeline includes parsing, semantic analysis, IR lowering, bytecode lowering and verification, `.kbc` package and `.kapp` application builds, VM execution, hot-reload validation metadata, host registration boundaries, cooperative cancellation, debugger hooks, and an optional baseline Cranelift JIT backend.

This currently means:

- The specifications in `docs/spec/`, `docs/kagari.ebnf`, and `docs/architecture.md` are authoritative over legacy implementation behavior.
- The source frontend compiles [Kagari's language core](library/core/). Native library methods and host services require explicit installation.
- Script integers are fixed-width `i8`/`i16`/`i32`/`i64` and `u8`/`u16`/`u32`/`u64`, with no machine-width aliases. Standard lengths, counts and indices use `u64`; [memory and resource limits](docs/spec/runtime.md#machine-and-resource-boundaries) remain platform-dependent.
- Interpreter execution is the semantic foundation.
- The optional Cranelift JIT uses source-backed compilation; unsupported functions or debug-policy conflicts fall back to the interpreter before native entry.
- Runtime, host interop, reload, reflection, and debugger APIs expose structural boundaries, while production polish continues beyond the current implementation slice.

## Documentation

- [Agent and engineering guidelines](AGENTS.md)
- [Language guide source and local preview](site/README.md) — 25 guide/tool pages including a browser Playground; live Pages acceptance remains separate
- [Documentation index](docs/README.md)
- [Project goal](docs/project_goal.md)
- [Architecture](docs/architecture.md)
- [Implementation roadmap](docs/implementation-roadmap.md)
- [Performance measurements](docs/performance-baseline.md)
- [Runnable language examples](examples/README.md)
- [Syntax grammar](docs/kagari.ebnf)
- [Embedding API specification](docs/spec/embedding-api.md)
- [Module loading specification](docs/spec/module-loading.md)
- [Native declarations and explicit registration API](docs/spec/standard-declarations.md)
- [Builtins and standard library specification](docs/spec/builtins.md)
- [Bytecode artifact specification](docs/spec/artifacts.md)
- [Debugger specification](docs/spec/debugger.md)
- [Baseline JIT specification](docs/spec/jit.md)

## Design Direction

Kagari is currently being shaped around the following principles:

- A strongly typed scripting language rather than a weakly typed dynamic one
- A syntax style that remains close to Rust in order to reduce context switching for Rust users
- No direct reproduction of Rust's lifetime and borrow system at the script language level
- A GC-backed runtime responsible for script-owned memory
- Hot reload as a first-class concern, with module loading and version evolution treated as core capabilities
- Natural interoperability with Rust hosts through checked Host adapters, retained Opaque payloads, and typed path mutation
- A clean separation between frontend, intermediate representation, bytecode, interpreter execution, and optional machine-code backends

## Runtime and Host Interoperability Principles

One of Kagari's intended roles is to serve as an embeddable scripting layer for Rust applications. To support that goal, the repository currently follows these principles:

- Script-owned objects and host-borrowed objects should remain explicitly distinct
- GC is responsible for script-owned data, not for the borrowed lifetime of host-side references
- Host references and mutable references passed into scripts should be governed through call-frame-scoped handles or equivalent boundary rules
- The language frontend should not depend directly on runtime implementation details
- Interpreter and JIT backends should share the same semantic-analysis, typed IR, bytecode, runtime-helper, and metadata boundaries

The aim is to keep the scripting model ergonomic without giving up the host application's control over data validity and call-time constraints.

## Repository Layout

The repository is organized as a Rust workspace so that major responsibilities are separated:

The [architecture](docs/architecture.md) describes the workspace crates;
the [roadmap](docs/implementation-roadmap.md) records pending work.

- `kagari-base`: portable identities, spans, cancellation and bounded decoding primitives
- `kagari-types`: semantic types, declaration headers and language rules
- `kagari-source`: source documents, revisions, diagnostics, literals and navigation provenance
- `kagari-syntax`: lexer, parser, CST and AST views
- `kagari-hir`: owned ID-linked HIR, recoverable resolution/typing and checked compiler admission
- `kagari-analyzer`: protocol-neutral `.queries()` views and demand-built IDE indexes; separate stdio LSP lifecycle
- `kagari-lint`: optional rules and private usage/attribute-policy projections
- `kagari-exec`: executable declarations, checked calls/layouts, portable verification and the physical ABI
- `kagari-mir`: concrete CFGs, verification, analyses and optimization passes
- `kagari-compiler`: checked source-to-MIR and MIR-to-bytecode lowering, native links
- `kagari-bytecode` owns the interpreter model, verification, package linking and application packing
- `kagari-codegen`: verified MIR compilation interface
- `kagari-codegen-cranelift`: optional scalar native compiler and code-memory ownership
- `kagari-runtime`: canonical Program/Runtime, interpreter/debugger, async tasks, GC, Host/Native APIs and reload
- `kagari`: host SDK with independent `source` and `native` features
- `kagari-cli`: the `kg` executable, arguments, filesystem IO and presentation

This structure prevents syntax, semantics, runtime logic, and execution backends from becoming tightly coupled as the project grows.

## Naming Conventions

The project currently uses the following naming conventions:

- Source file extension: `.kgr`
- Rust SDK package and import: `kagari`
- CLI executable: `kg` (Cargo package `kagari-cli`)
- Linkable bytecode packages use `.kbc`
- Runnable bytecode applications use `.kapp`

These names are intended to serve as the baseline vocabulary for the future toolchain, module system, and build outputs.

## CLI

The `kg` CLI uses the same compilation/execution pipeline as hosts and also provides
offline artifact inspection. Build it with
`cargo build -p kagari-cli --bin kg`, or run it through Cargo:

```sh
cargo run -p kagari-cli -- check --syntax-only path/to/main.kgr
cargo run -p kagari-cli -- fmt path/to/main.kgr --check
cargo run -p kagari-cli -- check path/to/main.kgr
cargo run -p kagari-cli -- lint path/to/main.kgr -D warnings
cargo run -p kagari-cli -- build path/to/main.kgr
cargo run -p kagari-cli -- run path/to/main.kgr
cargo run -p kagari-cli -- run path/to/main.kbc
cargo run -p kagari-cli -- build --app path/to/main.kgr
cargo run -p kagari-cli -- run path/to/main.kapp
```

For source-tool/project commands, omit the file to select project members;
`--workspace` selects the workspace.
`fmt` changes layout, `check` enforces language rules, and `lint` adds six optional
rules. Use `kg check --message-format short` for one line per finding or
`kg check --message-format json` for machine-readable records on stdout.
Run `kg explain E0204` to look up an error without loading a project.
See [source tools](docs/spec/toolchain-tools.md) for configuration, JSON,
suppressions, source acquisition and writeback guarantees.

Start with `kg --help`. For a standalone file, `kg build FILE.kgr` writes
`FILE.kbc` next to the source. Add `--app` to write `FILE.kapp`, or use `-o`
to choose an output path with the corresponding extension.

`kg run` calls a non-generic `fn main()` in the root module. A direct `i32`
return sets the process exit status. Return `()` or `0` for success. An outer
Core `Err` reports the error and exits 1. Other values, including `Ok(42)`,
exit 0. See the [entry contract](docs/spec/packages.md#cli-entry-and-exit-status)
for platform behavior.

Script builds check integer overflow by default. `kg build --release FILE.kgr`
and `kg run --release FILE.kgr` wrap ordinary integer addition, subtraction,
multiplication and signed negation. Use `--overflow-checks on` or `off` to
override either default. The [build setting](docs/spec/toolchain-tools.md#script-integer-overflow)
travels with the executable. Division, remainder, shifts and array bounds
keep their checks.

- **Package** builds support libraries without an entry and scripts for custom
  hosts. For projects, `kg build` reports each root and its dependency paths.
  Supply each dependency file from that build once, as in
  `kg run server.kbc --dep combat.kbc --dep rules.kbc`.
- **Application** builds require a root `main`. Use `kg build --app -o server.kapp`
  to pack a project's script dependencies into one file. Copy it to a compatible
  Kagari installation and run `kg run server.kapp` without source or extra
  packages. The runner supplies the required standard platform services.

See [distributing bytecode](docs/spec/toolchain-tools.md#distributing-bytecode)
for a multi-package example. With the `jit` feature, `kg run --jit=eager` compiles
source or verified bytecode before execution. `--jit=tiered` starts in the
interpreter and compiles hot code in the background. The default is
`--jit=off`. Trusted native bundles have their own
[`kg build --aot` and `kg run --aot` commands](docs/spec/aot.md#cli-and-verification).

Use `kg inspect` to inspect verified bytecode without source, live host callbacks
or execution.

```sh
kg inspect path/to/main.kbc --list-functions
kg inspect path/to/main.kbc --function '@3'
kg inspect path/to/main.kbc > main.disasm.txt
kg inspect server.kbc --dep combat.kbc --dep rules.kbc
kg inspect server.kapp --list-functions
```

Choose a slot from the listing, or pass an exact raw qualified name to `--function`.
All modes validate the entire current-format artifact first. Instruction numbers
are zero-based indices, not byte offsets; the output is human-readable bytecode,
not reconstructed source or a stable machine protocol. See the
[disassembly contract](docs/spec/toolchain-tools.md#kbc-disassembly) for selection,
exit codes and output limits. With Cargo, use `cargo run -p kagari-cli -- inspect`
in place of `kg inspect`.

## Standard Library

Core and Alloc supply the foundation traits, `Option`, `Result`, String methods
such as `trim`, and lazy iterators. `for` requires `Iterable`: a concrete
`Iterator` alone is not enough. Arrays and bounded integer ranges implement the
[iteration protocols](docs/spec/builtins.md#iteration-protocols) in Script.

Optional Std supplies the prelude, six collection interfaces and the Script
[collections](docs/spec/collection-access.md) `Vec`, `VecDeque`, `HashMap` and
`HashSet`. They use typed GC storage through `alloc::buffer::Buffer<T>`.
Source-free execution needs the verified program and its demanded bindings,
not the `.kgr` files. See the [native registration guide](docs/native-registration.md).
Host-sensitive capabilities such as I/O remain explicit embedding interfaces.

## Engineering Priorities

At the implementation level, Kagari currently prioritizes the following:

- Stabilize the frontend, semantic layer, and IR boundary before expanding backend complexity
- Establish a verifiable interpreter pipeline before pursuing more aggressive optimization paths
- Design hot reload into the module system and runtime rather than adding it later as an afterthought
- Define host ABI safety boundaries before adding convenience-oriented syntax
- Keep the runtime independent from AST details

## What the Repository Already Provides

The current codebase includes:

- A runnable workspace structure
- Source, span, and structured diagnostic types with stable diagnostic codes
- Lexer, parser, AST, HIR lowering, name resolution, builtin metadata, and semantic checks
- Bounded lowering from checked source to concrete verified MIR, sealed analyses and bytecode
- Source-defined core protocols, generic iteration and propagation, with optional native library implementations
- Source-free `.kbc` package loading and `.kapp` application validation
- Runtime values, host function/type registration, declared access checks, cancellation, module epochs, and reload validation
- A bytecode VM with debugger hooks, breakpoint resolution, stepping state, watch evaluation, and adapter-boundary request/event types
- An optional verified-MIR Cranelift compiler behind `CodegenBackend`, with runtime-owned invocation
- A CLI and embedding facade that share compile, artifact, load, execute, and reload boundaries

## Expected Areas of Growth

Near-term work continues to focus on:

- Expanding conformance coverage for syntax, semantics, host interop, reload, debugger, security, reflection, and JIT policy
- Filling out the remaining specified language and builtin surface
- Hardening artifact encoding, loader policy, GC behavior, host APIs, and production diagnostics
- Extending the baseline JIT while preserving interpreter semantics

## Note

Kagari is still an early project. The current implementation is useful for validating the architecture and exercising the language pipeline, but the specifications remain the source of truth while later roadmap work fills out production details.
