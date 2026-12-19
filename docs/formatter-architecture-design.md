# Kagari Formatter Architecture Design (`FMT01`–`FMT04`)

**Status:** Proposed architecture design (queued, unstarted). Current
implemented whitespace-only formatter behavior remains specified in
[spec/toolchain-tools.md](spec/toolchain-tools.md#formatting-guarantees-and-writeback)
and [architecture/syntax.md](architecture/syntax.md#formatting). Activation and
scheduling are governed by the [implementation roadmap](implementation-roadmap.md).

---

## 1. Problem Statement & Why the Current Implementation Is Insufficient

The current formatter in [crates/kagari-format/src/](../crates/kagari-format/src/lib.rs)
was built as a minimal whitespace-only token-pair printer (~450 LOC in `syntax.rs`
and ~220 LOC in `layout.rs`). While it passes roundtrip preservation checks,
real-world formatting of Kagari codebases (including the repository's own
[deltablue.kgr](../benchmarks/suites/awfy/macro/deltablue.kgr) and
[ops.kgr](../library/core/core/ops.kgr)) exposes structural defects inherent to
its architecture:

1. **Token-pair guessing instead of syntax-node formatting ([syntax.rs](../crates/kagari-format/src/syntax.rs#L246-L421)):**
   `syntax.rs` flattens typed AST nodes into generic `Piece` lists via
   `NodeRef::elements()`, retains only 17 coarse `Context` tags, and delegates
   all spacing/breaking to one pair function `separator(left, right, owner)`.
   Because structural roles are discarded:
   - Function/callable return types starting with `(` lose the space after `->`
     (`fn(Constraint) ->()`, observed in `deltablue.kgr:94,140`, and
     `fn f() ->(i32, i32)`), because `Context::Callable` strips whitespace
     before every `LParen`.
   - Every top-level sibling in `Context::Source` is separated by two hard line
     breaks, forcing blank lines between consecutive `use` directives
     (`ops.kgr:10-15`).
   - Leading `//` comments before top-level items lose their preceding blank
     line and glue onto the previous item's closing `}` (`deltablue.kgr:49-51`,
     `108-120`), because `is_comment(b)` returns a single `Doc::hard()` before
     `Context::Source` runs and `mark_declaration_boundary` only promotes `///`
     outside `impl`/`trait` blocks.
   - Single-argument trailing-closure calls break awkwardly into
     `self.consumers(\n    |c| {\n        ...\n    }\n);` (`deltablue.kgr:96-102`).
   - Method chains (`.`), assignments (`=`), arrows (`->` / `=>`), and `where`
     clauses have no break points; binary continuation (`Doc::soft(" ").indent()`)
     indents only the break token rather than the full RHS sub-expression.
2. **All authored whitespace is discarded on entry ([syntax.rs](../crates/kagari-format/src/syntax.rs#L175)):**
   `pieces()` unconditionally skips `SyntaxKind::Whitespace`, so the formatter
   never observes blank lines authored inside function bodies or between logical
   groups of declarations. Every block becomes a dense wall of statements.
3. **Underpowered Format IR ([layout.rs](../crates/kagari-format/src/layout.rs#L6-L15)):**
   The 6-variant `Doc` enum lacks `IfBreak`, `LineSuffix`, `ExpandParent`, and
   `EmptyLine`. It cannot express canonical trailing commas, safe trailing
   comment deferral, parent-group expansion from inner hard breaks, or
   hugging call/closure arguments.
4. **Overly rigid preservation contract ([lib.rs](../crates/kagari-format/src/lib.rs#L183-L201)):**
   `verify_preservation` requires exact lexical token equality
   `tokens(source) == tokens(output)`, which forbids canonicalizing trailing
   commas on multiline vs. single-line lists even when semantics, comments, and
   literals are 100% preserved.
5. **LSP & editor ergonomics gaps:**
   - [handlers/formatting.rs](../crates/kagari-analyzer/src/handlers/formatting.rs#L17-L50)
     ignores `FormattingOptions.insert_spaces`, hardcodes `max_width = 100`,
     and returns empty edits for `rangeFormatting` whenever any syntax error
     exists anywhere outside the selected range.
   - [editors/vscode/language-configuration.json](../editors/vscode/language-configuration.json)
     defines no `indentationRules` or `onEnterRules`, and
     [editors/zed/languages/kagari/](../editors/zed/languages/kagari/config.toml)
     has no `indents.scm`, leaving interactive Enter-key indentation broken.

---

## 2. Reference Architectures & Key Design Decisions

This design aligns with mature Wadler-Lindig lossless-CST formatters while
taking advantage of Kagari's existing typed lossless syntax tree:

| Reference | Adopted Mechanism | Kagari Differing Assumption |
| :--- | :--- | :--- |
| **Biome (`biome_formatter`)** / **Ruff (`ruff_formatter`)** | Two-phase CST → Format IR → Printer; `IfBreak`, `LineSuffix`, `Empty` line mode; per-node formatting; zero-dropped-comments invariant; preserving at most 1 authored blank line; call/closure hugging & method-chain grouping. | `kagari-syntax` is **already** a typed lossless CST backed by a shared `ParsedFile.lexical` table ([architecture/syntax.md](architecture/syntax.md#grammar-fields-and-recovered-roles)). Kagari does **not** introduce a second Rowan or Tree-sitter CST, and avoids Biome's heavy AST-node comment binding hash maps and `GroupId`/`Align`/`Fill` IR variants by using a 7-variant IR + monotonic `comment_cursor` directly over `ParsedFile.lexical`. |
| **Prettier** | `IfBreak` for conditional trailing commas, `LineSuffix` flushing before actual newlines, hugging a single multiline closure/block/struct argument inside call parentheses. | Kagari has no ASI (automatic semicolon insertion) or JSX; standard `+1` indentation suffices everywhere without `Align` or cross-group `GroupId` lookup tables. |
| **`rustfmt`** | Canonical trailing commas (present on multiline lists, omitted on single-line lists); compact consecutive `use`/`const`/`static`/`type` groups when unseparated; blank-line separation for multi-line items and documented items; `where` clause layout. | Kagari keeps strict single-pass IR printing rather than `rustfmt`'s ad-hoc string-measuring heuristics, avoiding width-estimation drift and quadratic re-formatting. |

### Approved Contract Decisions

1. **Canonical trailing commas (updating [spec/toolchain-tools.md](spec/toolchain-tools.md#formatting-guarantees-and-writeback)):**
   Formatting is no longer restricted to "whitespace-only". Multiline comma-separated
   lists (struct fields, enum variants, function parameters, call arguments,
   struct literal fields, tuple/array literals, `match` arms where applicable,
   use groups) receive a canonical trailing comma; single-line lists omit the
   trailing comma (except single-element tuple syntax `(x,)` which is
   grammatically significant and always preserved).
2. **Preservation invariant (zero-cost production cursor check + deep verification where it matters):**
   - **Always-on O(1) invariant (all builds, CLI and LSP):** the monotonic
     `comment_cursor` asserts `cursor == comments.len()` on completion,
     guaranteeing zero silently dropped comments in every code path.
   - **Deep reparse verification (`verify_preservation`):** runs in CLI writeback
     (`kg fmt`), `#[cfg(debug_assertions)]`, unit tests, and fuzzing—reparsing
     output to assert zero diagnostics, canonical comma-normalized typed AST
     equivalence, exact comment sequence, exact literal/interpolated-string
     spelling, and identical interpreted operators (`>>` vs. `> >`), plus
     idempotence (`format(format(x)) == format(x)`). Release-mode LSP
     interactive formatting skips the redundant second full parse, cutting LSP
     formatting CPU cost in half.
3. **Strict whole-file CLI vs. error-tolerant LSP range formatting:**
   - `kg fmt` and LSP whole-document `textDocument/formatting` continue to refuse
     malformed files without modifying bytes (leaving diagnostics untouched).
   - LSP `textDocument/rangeFormatting` (`format_range`) is upgraded to permit
     formatting a **syntactically complete, error-free enclosing item or
     contiguous statement range** even when unrelated regions elsewhere in the
     file contain parse errors (relying on clean unit isolation + O(1)
     `comment_cursor` verification rather than fragile synthetic wrapper
     reparses).
4. **Configurable indentation style & width across CLI, `Kagari.tools.toml`, and LSP:**
   - Add `indent_style = "spaces" | "tabs"` (default `"spaces"`) alongside
     `indent_width`, `max_width`, and `newline` in `Options` and `Kagari.tools.toml`.
   - LSP `handlers/formatting.rs` honors `FormattingOptions.insert_spaces`,
     `FormattingOptions.tab_size`, and workspace/user `kagari.format.maxWidth`
     (plus `Kagari.tools.toml` when present at the owning root).

---

## 3. System Architecture & Module Layout

All code lives inside `crates/kagari-format` (zero HIR, Sema, Runtime, or
filesystem dependencies) plus thin integration in `crates/kagari-analyzer` and
`editors/{vscode,zed}`. Every Rust file follows `AGENTS.md` (`foo.rs` + `foo/`,
no `mod.rs`, `< 1,200` effective LOC, explicit imports).

```text
crates/kagari-format/src/
├── lib.rs              # Public API: Options, IndentStyle, Newline, format(), format_range()
├── ir.rs               # Minimal 7-variant Format IR (Text, Line, Indent, Group, IfBreak, LineSuffix, Verbatim)
├── printer.rs          # Single-pass Wadler-Lindig stack printer (flat/break probe, LineSuffix queue, tabs/spaces)
├── comments.rs         # Monotonic comment_cursor over ParsedFile.lexical + blank-line queries (zero HashMaps)
├── context.rs          # FormatContext<'a> (source, lexical table, comment_cursor, options, cancel)
├── range.rs            # Selection -> smallest enclosing complete, error-free unit (local error isolation)
├── verify.rs           # Reparse AST/comment/literal/operator oracle (CLI writeback, debug builds, tests/fuzz)
└── format/
    ├── mod_body.rs     # ModuleBody, top-level spacing/grouping, UseDecl, UseTree
    ├── items.rs        # FnDef, MethodDef, StructDef, EnumDef, TraitDef, ImplBlock, ConstDef, StaticDef, TypeAlias, Attributes, Generics, WhereClause
    ├── types.rs        # Type (named, generic, tuple, array, fn(...) -> ..., qualified, ref/slice)
    ├── stmt.rs         # BlockExpr (blank-line preservation), val/var bindings, assign, return, for, while, loop
    ├── expr.rs         # CallExpr (argument hugging), method chains, BinaryExpr, IfExpr, MatchExpr, StructInit, ClosureExpr, Array/Tuple, Prefix/Postfix
    ├── pattern.rs      # Patterns (struct, tuple, enum, range, or-patterns, rest `..`)
    └── lists.rs        # Shared comma/delimited list helpers (trailing comma IfBreak, empty-body handling, dangling comments)
```

### 3.1 Minimal 7-Variant Format IR (`ir.rs`) & Printer (`printer.rs`)

Instead of copying Biome/Prettier's full 11+ variant IR (`GroupId` maps,
`Align`, `Fill`, `ExpandParent`, three distinct text variants), Kagari uses the
smallest complete 7-variant Wadler-Lindig IR (~350 LOC combined with `printer.rs`):

```rust
pub(crate) enum LineMode {
    /// Flat: empty string; Broken: newline + current indent.
    Soft,
    /// Flat: single ASCII space; Broken: newline + current indent.
    SoftSpace,
    /// Always breaks (naturally causes enclosing groups to fail `fits()` and expand).
    Hard,
    /// Always emits one blank line (two newlines), collapsing adjacent empty lines.
    Empty,
}

pub(crate) enum FormatElement<'a> {
    /// Zero-copy static punctuation/keywords or source slices (`Cow::Borrowed`),
    /// with `Cow::Owned` available only if needed.
    Text(Cow<'a, str>),
    Line(LineMode),
    Indent(Vec<FormatElement<'a>>),
    Group(Vec<FormatElement<'a>>),
    /// Chooses `broken` or `flat` based on the immediately enclosing Group's mode.
    IfBreak {
        broken: Vec<FormatElement<'a>>,
        flat: Vec<FormatElement<'a>>,
    },
    /// Deferred until immediately before the next actual emitted newline (or EOF).
    LineSuffix(Vec<FormatElement<'a>>),
    /// Verbatim multiline text (interpolated strings, raw strings, block comments).
    Verbatim(&'a str),
}
```

**Why omitted variants are unnecessary:**
- `Cow<'a, str>` unifies static tokens, source slices, and owned text with zero
  heap allocation in the common borrowed case.
- Kagari uses standard `+1` indentation everywhere (`Align` and `Fill` are not
  needed).
- `Hard` and `Empty` return `false` from `fits()`, automatically expanding
  enclosing `Group`s without a separate `ExpandParent` command or `GroupId`
  state table.

**Printer invariants (`printer.rs`):**
1. **Linear-time flat measurement (`fits`):** Probes remaining width on the
   active line stack without allocating strings; short-circuits immediately on
   `Hard`, `Empty`, multiline `Verbatim`, or width overflow.
2. **Deferred `LineSuffix` queue:** Any trailing `// comment` is wrapped in
   `LineSuffix`. Before emitting any newline (or EOF), the printer drains the
   queue in order, appends the newline, and resets `pending_indent`. This ensures
   commas, closing delimiters, and semicolons stay attached to code while line
   comments stay at end-of-line without corrupting indentation.
3. **Blank-line deduplication:** Adjacent `Empty` / `Hard` elements never emit
   more than one blank line (two consecutive newlines), and no trailing spaces
   are ever written on blank lines (`pending_indent` is flushed only when
   non-whitespace text is written).
4. **Indentation:** Honors `IndentStyle::Spaces(width)` or `IndentStyle::Tabs`
   (using `indent_width` as visual tab-stop width when measuring line budget).
   Preserves `fragment_prefix` base indentation in `format_range`.
5. **Cooperative cancellation:** Polls `CancellationToken` on every group entry
   and every 256 emitted elements so huge files cancel promptly in LSP.

### 3.2 Monotonic Comment Cursor & Blank-Line Queries (`comments.rs`)

Instead of building a complex AST-node comment-attachment hash map and a
separate `printed` bitmap, `comments.rs` exploits the fact that `ParsedFile.lexical`
already stores every comment token in strict source byte order:

1. **Blank-line queries directly over source gaps:**
   - `has_empty_line_between(prev_end: usize, next_start: usize) -> bool`:
     inspects `source[prev_end..next_start]` (skipping only whitespace/newlines)
     and returns `true` iff at least two line breaks (`\n`) appear.
   - `is_same_line(prev_end: usize, next_start: usize) -> bool`: returns `true`
     iff no `\n` appears in `source[prev_end..next_start]`.
2. **Monotonic `comment_cursor: usize` (~100 LOC, zero `HashMap`s):**
   `Comments` holds a flat `Vec<CommentToken>` (ordered by byte start) and a
   single advancing `cursor: usize`:
   - `emit_leading(before_offset)`: drains all comments with `end <= before_offset`,
     preserving blank lines between comment blocks (keeping `///` doc comments
     tight against their following item).
   - `emit_trailing(after_offset)`: drains only comments starting on the **same
     line** immediately after `after_offset` (wrapping line comments in
     `LineSuffix` and single-line block comments inline).
   - `emit_dangling(before_close_offset)`: inside empty delimited constructs
     (`struct Empty { /* none */ }`, `fn noop() { // todo\n }`, `[]`), drains
     all comments before the closing delimiter.
3. **O(1) zero-dropped-comments invariant:**
   At the end of formatting, `FormatContext::finish()` checks one condition:
   `comment_cursor == comments.len()` (or end of the formatted range). Any
   unconsumed comment immediately fails with `FormatError::Preservation` (and
   triggers a debug assertion in tests).

### 3.3 Concrete Node-Formatting Rules

The table below codifies the canonical Kagari formatting style owned by
`format/*.rs`:

| Construct | Canonical Rule |
| :--- | :--- |
| **Module top-level items** (`mod_body.rs`) | One blank line after leading `//!` module doc header before the first item. Consecutive short single-line items of the same family (`use` with `use`, `const` with `const`, `static` with `static`, `type` alias with `type` alias) stay compact unless separated by an authored blank line or a leading `///`/`//` comment. Block items (`fn`, `struct`, `enum`, `trait`, `impl`, `mod`) are always separated from adjacent siblings by one blank line; leading `//` comments, `///` docs, and `#[attr]` stay attached to the following item so the blank line goes **before** the comment/attribute block. |
| **Function & callable types** (`items.rs`, `types.rs`) | Always `fn name<T>(a: i32, b: i32) -> ReturnType` and `fn(A, B) -> ()` / `fn(A) -> (B, C)` — single space around `->` unconditionally. Parameter lists break as a single `Group` with indented parameters and canonical trailing comma when multiline. `where` clauses place each predicate on its own indented line when multiline. |
| **Blocks & statements** (`stmt.rs`) | Empty blocks: `{}` (or `{ /* dangling */ }` with dangling comment). Non-empty blocks break across lines (optional compact single-line exception only for tiny expression-only closures `\|x\| x + 1`; braced blocks `{ ... }` break cleanly). Preserve authored blank lines between statements, collapsed to at most 1 blank line; never emit blank lines immediately after `{` or before `}`. |
| **Call arguments & closure hugging** (`expr.rs`, `lists.rs`) | Ordinary calls fit on one line if within `max_width`; otherwise break all arguments with indent and trailing comma. **Hugging rule:** when a call has 1 argument that is a multiline closure, block, or struct literal (e.g. `items.for_each(\|c\| { ... })`), or multiple short prefix arguments followed by a trailing multiline closure whose head fits on the opening line, keep `(\|c\| {` on the call line and `});` on the closing line without adding an extra indent level. |
| **Method & postfix chains** (`expr.rs`) | Flatten contiguous `.field` / `.method(...)` / `?` / `.await` chains into a chain group. If the entire chain fits within `max_width` and contains no internal hard breaks, keep it on one line. Otherwise, keep the receiver on the first line and align each `.segment` at `+1` indent. |
| **Binary & assignment expressions** (`expr.rs`) | Flatten left-associative binary runs of the same precedence level into one group; when breaking, place the operator at the start or end consistently (Kagari style: **operator at end of line** matching existing fixtures and `rustfmt`, or leading operator—keep operator at end of line to match existing `kagari` corpus, with the entire RHS indented cleanly). Assignments `val x = <rhs>;` group the RHS so long expressions break cleanly after `=` with `+1` indent if the RHS itself is not a self-breaking block/match/if/call. |
| **`if / else if / else` & `match`** (`expr.rs`) | `else` hugs `} else {` / `} else if ... {`. `match` arms format `pat => expr,` with trailing comma on multiline arms (blocks `{ ... }` omit redundant comma or follow existing comma presence cleanly without breaking grammar). Long patterns or guards break cleanly with indent. |
| **Struct / Enum / Tuple / Array lists** (`items.rs`, `expr.rs`, `lists.rs`) | Struct definitions, enum variants, and struct literals: single-line struct literal allowed when short and without comments (`Point { x: 1, y: 2 }`); multiline breaks each field onto its own indented line with canonical trailing comma. Single-element tuple `(x,)` always preserves its required comma. |
| **Interpolated, raw & byte literals** (`expr.rs`) | Complete `InterpolatedString`, raw strings, byte strings, and char literals emit `FormatElement::Verbatim(span)` so internal newlines, escapes, and indentation are never altered. |
| **Preservation oracle** (`verify.rs`) | Reparses output, verifies zero diagnostics, verifies identical comment sequence + literal spellings + interpreted operators, and compares normalized typed AST shapes where optional trailing commas on comma-separated lists are canonicalized before comparison. |

### 3.4 Error-Tolerant Range Formatting & Editor Indentation

1. **Error-tolerant `format_range` (`range.rs`):**
   - `parse()` already recovers syntax errors into `ItemView::Error`,
     `ElementRef::Missing`, and `Unexpected` ranges.
   - Instead of rejecting the entire file upfront when `format_range` is called
     from LSP, `range::find` locates the smallest enclosing complete item or
     contiguous sibling statement range covering `byte_range`, and verifies
     that **no syntax diagnostic, `Missing`, `Unexpected`, or `Error` node
     intersects that enclosing unit**.
   - If the selected unit is clean, `format_range` formats only that unit and
     verifies `comment_cursor` consumed every comment in the unit (skipping
     whole-file reparse verification when unrelated regions of the file contain
     diagnostics, avoiding brittle synthetic wrapper reparses). When the entire
     file is parse-clean, debug/test/CLI paths still run full preservation
     verification. If the selected unit itself is malformed, `format_range`
     returns `Err(FormatError::Diagnostics(_))` cleanly.
   - Whole-document `format()` retains strict whole-file diagnostic refusal.
2. **LSP `FormattingOptions` & `Kagari.tools.toml` (`crates/kagari-analyzer/src/handlers/formatting.rs`):**
   - Map `FormattingOptions.insert_spaces` → `IndentStyle::Spaces(tab_size)` vs.
     `IndentStyle::Tabs` (`indent_width = tab_size`).
   - Load workspace-root `Kagari.tools.toml` `[format]` defaults when present,
     allowing explicit LSP request options and `kagari.format.*` settings to
     override cleanly.
3. **Editor auto-indentation rules:**
   - **VS Code ([editors/vscode/language-configuration.json](../editors/vscode/language-configuration.json)):**
     add `indentationRules` (`increaseIndentPattern` for opening `{`, `[`, `(`,
     `decreaseIndentPattern` for closing `}`, `]`, `)`) and `onEnterRules`
     (auto-splitting `{|}` onto three lines with cursor indented inside, and
     continuing `///` / `//!` doc comment prefixes on Enter).
   - **Zed ([editors/zed/languages/kagari/indents.scm](../editors/zed/languages/kagari/)):**
     add Tree-sitter indent queries matching `editors/tree-sitter-kagari` block,
     list, call, match, struct, and enum nodes.

---

## 4. Phased Implementation Plan (`FMT01`–`FMT04`)

### `FMT01` — Minimal Format IR, Printer & Monotonic Comment Cursor Foundation
- **Scope:**
  - Implement `ir.rs` (7 variants), `printer.rs`, `comments.rs` (monotonic
    `comment_cursor` + blank-line queries), `context.rs`, and `verify.rs`
    (with `IndentStyle::{Spaces, Tabs}`, `IfBreak`, `LineSuffix`, blank-line
    collapsing, always-on O(1) cursor check, and deep reparse oracle for CLI
    writeback / debug builds / tests).
  - Update `Options` in `lib.rs` and `Kagari.tools.toml` config parsing in
    `kagari-cli` to support `indent_style`.
- **Acceptance:**
  - Unit tests covering `IfBreak` flat vs. broken, `LineSuffix` flushing before
    newlines, `Hard`/`Empty` group expansion, tabs vs. spaces width calculation,
    blank-line collapsing, monotonic `comment_cursor` leading/trailing/dangling
    handling, and cancellation polling.

### `FMT02` — Complete Per-Node CST Formatters (`format/*.rs`) & Spec Update
- **Scope:**
  - Implement `format/{mod_body,items,types,stmt,expr,pattern,lists}.rs`
    replacing the token-pair `syntax.rs` table entirely (delete `syntax.rs`).
  - Implement canonical trailing commas, closure argument hugging, method-chain
    formatting, proper binary/assignment continuation indentation, compact
    `use`/`const`/`static` grouping, top-level `//` comment blank-line spacing,
    and block blank-line preservation.
  - Update [docs/spec/toolchain-tools.md](spec/toolchain-tools.md#formatting-guarantees-and-writeback)
    and [docs/architecture/syntax.md](architecture/syntax.md#formatting) in the
    same change.
- **Acceptance:**
  - Regression fixtures directly proving every defect in §1 is resolved:
    `fn(Constraint) -> ()`, `fn f() -> (i32, i32)`, consecutive `use` grouping,
    top-level `//` comments after `}`, block blank-line preservation (collapsing
    2+ to 1), closure hugging `items.for_each(|c| { ... })`, multiline method
    chains, binary continuation, and canonical trailing commas (including
    preserving single-element tuple `(x,)`).
  - Idempotence and preservation checks across all `kagari-format` layout
    fixtures plus representative real codebase files (`deltablue.kgr`,
    `ops.kgr`).
  - Batch-reformat tracked `.kgr` fixtures affected by canonical style changes
    while preserving deliberate raw-byte/diagnostic-range fixtures untouched.

### `FMT03` — Error-Tolerant Range Formatting & LSP Formatting Integration
- **Scope:**
  - Upgrade `kagari_format::format_range` (`range.rs`) to format clean enclosing
    items/statements even when unrelated regions of the file have parse errors.
  - Update [crates/kagari-analyzer/src/handlers/formatting.rs](../crates/kagari-analyzer/src/handlers/formatting.rs)
    to respect `insert_spaces`, `tab_size`, and `max_width` / `Kagari.tools.toml`.
- **Acceptance:**
  - Unit tests for `format_range` on files with syntax errors outside the
    selection (succeeds) and inside the selection (refuses cleanly without
    corrupting bytes).
  - LSP protocol tests verifying `insert_spaces: false` (tabs), `tab_size: 2`,
    and range formatting in a partially edited file.

### `FMT04` — Editor Auto-Indentation (VS Code & Zed) & Final Quality Gate
- **Scope:**
  - Add `indentationRules` and `onEnterRules` to
    [editors/vscode/language-configuration.json](../editors/vscode/language-configuration.json)
    and expose `kagari.format.maxWidth` in `editors/vscode/package.json`.
  - Add `editors/zed/languages/kagari/indents.scm` matched to
    `editors/tree-sitter-kagari` node types.
- **Acceptance:**
  - Editor config / Tree-sitter query tests passing (`editors/tests/`).
  - All four local quality gates (`check_structure.py`, `cargo fmt --check`,
    `cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`).
