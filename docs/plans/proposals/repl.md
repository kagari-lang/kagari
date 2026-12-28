# Interactive REPL & Embeddable Console Architecture (`R01`–`R02`)

**Proposal only.** Neither `kg repl`, the embedded console nor the shared
`SnippetCompiler` is available. The [roadmap](../../implementation-roadmap.md)
owns activation of R01–R02. The proposed incremental console would share
its snippet compiler with the
[interactive debugger's Tier 2 expression evaluator](debugger.md#43-conditional-breakpoints-logpoints--two-tier-expression-evaluation).

## 1. Goals & Experience Target

Deliver a **JShell / Kotlin REPL / IPython**-grade interactive experience for a
statically typed, GC-backed, hot-reloadable scripting language:

- **True incremental execution (never re-run previous cells):** each submitted
  input compiles and runs *once* against live GC-owned bindings and accumulated
  declarations, preserving side effects, closures, and Host handles.
- **Live mutable bindings shared with closures:** `var n = 0; val inc = || { n += 1; n }`
  followed by `n = 10; inc()` observes `11`, not a stale copy.
- **Hot-reload-backed redefinition & lexical shadowing:** redefining `fn foo()`
  reuses `CodeLease` hot reload; rebinding `val x` (even with a different type)
  shadows cleanly while keeping older closures bound to their original slot.
- **Top-level expressions, automatic result echo & top-level `.await`:**
  bare expressions work without a trailing semicolon, print formatted
  `res0: T = value` (silent for `Unit`), and inputs containing `.await` run on
  the actor's async driver.
- **IDE-grade terminal UX & host embedding:** smart multi-line continuation,
  syntax highlighting and Tab completion powered directly by `kagari-syntax`
  and `kagari-analyzer`, cooperative `Ctrl+C` cancellation and a UI-agnostic
  `ReplSession` that game engines or servers can embed
  as a live developer console with custom Host APIs.
- **No second interpreter or standalone top-level-statement grammar hack:**
  reuses the existing checked compiler, Compact verifier, `CodeLease`, GC roots,
  Host isolation and cancellation contracts.

## 2. Crate Ownership & Shared `SnippetCompiler`

```mermaid
flowchart TD
    CLI["kagari-cli (kg repl)<br/>Line editor, multi-line prompt, highlight, Tab completion, Ctrl+C"]
    Host["Embedded Host Console<br/>In-game / server dev console with custom Host APIs"]
    Analyzer["kagari-analyzer / kagari-syntax<br/>Completeness check, token highlight, completion"]
    SDK["kagari (SDK)<br/>ReplSession + shared SnippetCompiler"]
    Compiler["kagari-compiler / kagari-sema<br/>Lexical-env synthesis -> VerifiedCompactProgram"]
    Runtime["kagari-runtime<br/>Persistent Actor, CodeLease hot reload, GC Roots & Cell slots"]
    Debugger["Debugger Tier 2 Eval (debugger.md)<br/>Reuses SnippetCompiler against paused frame env"]

    CLI --> Analyzer
    CLI --> SDK
    Host --> SDK
    Debugger --> SDK
    SDK --> Compiler
    SDK --> Runtime
```

| Owner | Responsibility | Explicitly forbidden |
| --- | --- | --- |
| `kagari` (SDK) | `SnippetCompiler` (shared by REPL & Debugger Tier 2) and `ReplSession` (accumulated declarations, GC-rooted binding table, cell compilation/publication, meta-command queries) | Terminal raw-mode I/O, ANSI escape codes |
| `kagari-cli` | `kg repl` interactive loop, multi-line completeness check (`kagari-syntax`), syntax highlighting, Tab completion (`kagari-analyzer`), history persistence, `Ctrl+C -> CancellationToken` | Compiler/VM internals, duplicating type/eval logic |
| `kagari-runtime` | Persistent `Actor`, `CodeLease` hot reload, `Root` / `Cell` / `Static` ownership, cancellation and reflection/formatting | Source compilation or REPL session management |

## 3. Core Data Structures & Execution Model

### 3.1 Session State (`ReplSession`)

A REPL session owns:
- One persistent `Engine` + `Actor` (retaining live heap objects, statics,
  installed Host/Native providers, and `CodeLease` lineage).
- `declarations: DeclarationStore` — accumulated `use`, `fn`, `struct`, `enum`,
  `trait`, `impl`, `const`, and `type` items in the session's virtual module,
  keyed by logical identity.
- `bindings: BindingTable` — maps user-visible names (`x`, `n`, `res0`, ...) to
  unique internal backing slots (`__repl_b_0`, `__repl_b_1`, ...):
  - **Immutable `val` binding:** stored as an actor-owned typed scalar (`u64`)
    or explicit GC `Root` (`TypedRoot`), passed read-only into subsequent cells.
  - **Mutable `var` binding:** backed by a managed Kagari **`Cell`** (rooted in
    `BindingTable`) so closures created in earlier cells and statements in later
    cells mutate the exact same live storage!
  - **Shadowing (`val x = 10` then `val x = "hi"`):** allocates a fresh backing
    slot `__repl_b_k` and rebinds logical name `x -> __repl_b_k`. Older closures
    keep referencing their original slot/type cleanly.
- `result_counter: u64` — allocates `res0`, `res1`, ... for non-`Unit`
  expression outputs.

### 3.2 Snippet Classification & Lowering (`SnippetCompiler`)

Each submitted snippet is parsed with `kagari-syntax` and classified:

1. **Meta-command (`:...`):** handled directly without running script code
   (see [Section 4](#4-terminal-ux-multi-line-input--meta-commands)).
2. **Pure item declarations (`fn`, `struct`, `enum`, `trait`, `impl`, `use`, `const`, `type`):**
   - Staged into a candidate virtual module alongside existing declarations.
   - **Compatible function redefinition (`fn foo` with matching signature):**
     would replace the item through a checked [source update](../../spec/embedding-api.md#source-updates)—existing
     closures and admitted frames retain selected bodies; ordinary calls,
     including inner calls, use the adopted implementation.
   - **Incompatible/duplicate type or signature redefinition:** rejected by
     default with a clear diagnostic suggesting `:reset` (or optional explicit
     shadowing in a later slice), never corrupting the live session.
3. **Statements / bindings / bare expression (with optional trailing `;` omitted):**
   - Lowered into a single ephemeral entry function `__repl_eval_N`:
     - Receives active referenced bindings from `BindingTable` as typed
       parameters (scalar/ref value for `val`, `Cell` carrier for `var`).
     - If the snippet contains top-level `.await`, lowers as `async fn
       __repl_eval_N` and drives it to completion on the actor's async scheduler.
     - Returns any newly introduced bindings plus the optional trailing
       expression value (for auto-echo and `resN` binding).
   - Compiled through the normal `kagari-sema → kagari-mir → kagari-compiler`
     pipeline, verified by `kagari-bytecode`, linked onto the persistent actor,
     and executed **once** (respecting optional Cranelift JIT when enabled).

### 3.3 Atomicity, Errors & Cancellation

- **Syntax / Type / Link failure:** rejected before publication or execution.
  `declarations`, `bindings`, and heap state remain **100% unchanged**.
- **Runtime trap or observed cancellation:** `Ctrl+C` would request
  cancellation, not preempt a Host callback. Loop interruption requires
  [opt-in execution cancellation](../../spec/execution.md#opt-in-execution-cancellation).
  - Displays the formatted fault and exact snippet span.
  - Completed mutations on pre-existing objects or `var` bindings remain
    (explicitly non-transactional, matching
    [evaluation and assignment](../../spec/value-semantics.md#evaluation-and-assignment)).
  - Any *new* bindings declared in the failed cell are **not** committed to
    `BindingTable`, so subsequent cells never see uninitialized variables.
- **Host / GC safety:** REPL bindings use the exact same `Root` and Host-storage
  isolation rules as ordinary scripts; non-storable scoped Host borrows cannot
  escape a cell into `BindingTable`.

### 3.4 Reuse by Debugger Tier 2 Expression Evaluator

`SnippetCompiler` accepts an abstract `LexicalEnv` descriptor:
- In **REPL mode:** `LexicalEnv` is populated from `ReplSession.declarations` +
  `ReplSession.bindings`.
- In **Debugger Tier 2 mode:** `LexicalEnv` is populated from the paused frame's
  `CodeLease` imports/module context + active `DebugLocal` bindings, and the
  compiled ephemeral function executes in a Watchdog-guarded nested frame on the
  paused thread.

Sharing synthesis would not grant a console's mutation authority to a
watch. Debug evaluation needs a real stop and retained environment; the
[current observer](../../spec/debugger.md) provides neither a pause loop nor an
entry point for nested evaluation.

## 4. Terminal UX, Multi-Line Input & Meta-Commands

### 4.1 Smart Multi-Line Completeness Detection

Before submitting input to `ReplSession`, `kg repl` runs a fast `kagari-syntax`
parse check:
- Unclosed delimiters (`{`, `(`, `[`), unclosed strings/raw strings, or
  incomplete trailing tokens/operators automatically continue onto the next line
  with secondary prompt `......> `.
- Complete expressions, statements, or item declarations submit immediately on
  Enter.

### 4.2 IDE-Grade Editing (`kagari-syntax` + `kagari-analyzer`)

- **Real-time syntax highlighting:** maps `kagari-syntax` token kinds directly
  to terminal colors.
- **Context-aware Tab completion:** queries `kagari-analyzer` against the live
  virtual REPL document (completing REPL bindings, struct fields, methods,
  imports, traits, and keywords).
- **History & interruption:** persistent command history
  (`~/.kagari/repl_history`), multi-line editing, and a signal handler wiring
  `Ctrl+C` directly to the active cell's `CancellationToken` (interrupting
  infinite loops cleanly back to `kagari> ` without tearing down the session).

### 4.3 Meta-Commands

| Command | Behavior |
| --- | --- |
| `:help` / `:h` | Show REPL usage and meta-commands |
| `:type <expr>` / `:t <expr>` | Type-check `<expr>` in the current session without executing and print its inferred type |
| `:vars` | List all live bindings (`val`/`var`/`resN`) with their types and bounded formatted values |
| `:defs` | List active functions, types, traits, and imports in the session |
| `:load <path.kgr>` | Load and evaluate a `.kgr` file into the current session |
| `:inspect <expr>` | Compile `<expr>` and print its verified Compact disassembly (reusing `kg inspect`) |
| `:reset` | Drop all bindings, declarations, and heap state; start a fresh `Actor` |
| `:quit` / `:q` (`Ctrl+D`) | Exit the REPL cleanly |

## 5. Phased Implementation Plan (`R01`–`R02`) & Testing

### R01 — `ReplSession` & Shared `SnippetCompiler` Core

- Implement `SnippetCompiler` and `ReplSession` in `kagari` (SDK):
  - Incremental declaration store + compatible hot-reload function redefinition.
  - Persistent `val` (`Scalar`/`TypedRoot`) and `var` (managed `Cell`)
    `BindingTable` with shadowing support.
  - Expression auto-echo (`resN`), top-level `.await` execution, atomic
    compile-error rejection, non-corrupting trap/cancel recovery, `:type`,
    `:vars`, `:defs`, `:inspect`, `:reset`.
- **Fast deterministic tests (`cargo test -p kagari`):** drive
  `ReplSession::eval(...)` directly in-process (no PTY, no `sleep`), covering:
  - `val x = 10` → `x + 2` (`res0: i32 = 12`);
  - `var n = 0` captured by a closure in cell 1 and mutated in cell 2;
  - shadowing `val x` with a different type while an old closure still reads
    the old `x`;
  - redefining `fn f()` via hot reload and verifying existing callers observe
    the new body;
  - syntax/type errors leaving session state untouched;
  - runtime trap and `CancellationToken` abort preserving prior bindings while
    not committing failed new bindings;
  - forced GC between cells verifying all rooted values and closures survive;
  - top-level `.await` driving a detached Native completion;
  - embedded host session exposing a custom Host type/function to REPL inputs.

### R02 — `kg repl` Terminal Frontend & Analyzer Integration

- Add `kg repl` subcommand in `kagari-cli` backed by a Rust line editor
  (`reedline` or `rustyline`):
  - `kagari-syntax` multi-line completeness check and live token highlighting;
  - `kagari-analyzer` Tab completion against the virtual REPL document;
  - persistent history, `Ctrl+C` cancellation hook, `:load` file loading, and
    non-interactive piped stdin execution mode for scripting/testing.
- Add an embedded console example demonstrating a Rust host exposing live
  application state to `ReplSession`.

### Validation Gates (Every Phase)

```text
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check
```

Plus focused crate tests (`kagari`, `kagari-cli`, `kagari-analyzer`). After
implementation completes, lasting CLI/SDK contracts move to
[spec/toolchain-tools.md](../../spec/toolchain-tools.md) and
[spec/embedding-api.md](../../spec/embedding-api.md), and this design document is
retired.
