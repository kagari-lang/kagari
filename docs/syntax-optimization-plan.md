# Syntax Performance and Compact Storage Plan (`SY01`–`SY04`)

> **Status: SY01 and SY02 evaluated locally; SY03 and SY04 queued** — This plan
> defines measurement-gated optimizations for
> [`kagari-syntax`](../crates/kagari-syntax/src/lib.rs) after `FA04`–`FA06`.
> Neither SY01 prototype was retained; both scoped SY02 changes were retained.
> Activation is tracked in the
> [Typed AST performance follow-up](implementation-roadmap.md#typed-ast-performance-follow-up).

## 1. Context, Historical Clues, and Scope Boundaries

### Starting Point and Paired Baseline Discipline

`kagari-syntax` already has a solid core architecture — single
`Arc<ParsedFile>` ownership, 16-byte `Copy` `Ast<'a, T>` views, 8-byte sparse
`SyntaxSite` recovery encoding, and source-backed `Lexical` tables (~3 B/token
under 64 KB) — so **no rewrite is warranted**.

Historical measurements in
[performance-baseline.md](performance-baseline.md#borrow-identifier-spellings-retained-local-optimization)
provide clues about remaining allocation/CPU work (for `large` input in that
earlier image: 81,953 total parse allocation/reallocation requests after
borrowing identifier spellings, and 69,640 live blocks in an earlier allocation
trace — note those are whole-parse request/block counts, not AST `Box` counts).
No speculative speedup percentages or allocation-count targets are assumed
upfront.

**Two-level baseline rule (do not conflate per-phase and campaign baselines):**

1. **Per-phase acceptance baseline:** Each phase (`SY01`, `SY02a`, `SY02b`,
   `SY03`, `SY04`) MUST be paired directly against the **immediately preceding
   accepted revision** on the same harness (`scripts/benchmark_ast.py`) and
   machine, so a gain in an earlier phase can never mask a regression in a
   later phase.
2. **Campaign baseline:** Freeze one initial post-`FA06` executable solely to
   report cumulative end-to-end change across accepted phases. Build the same
   auxiliary read-side driver source against each revision and run both binaries
   with identical input recipes and measurement settings.

Four concrete, localized work sources in `kagari-syntax` are worth targeting:

1. Eager whole-file `HashMap<u32, u32>` trivia-boundary precomputation in
   [`Lexical::new`](../crates/kagari-syntax/src/lexical.rs#L49-L102).
2. Per-node `RecoveryFrame` carrying an inline `Vec<Unexpected>`
   ([core.rs](../crates/kagari-syntax/src/parser/core.rs#L59-L65)), plus
   unnecessary boxing of `PathExpr` in [`ast/expr.rs`](../crates/kagari-syntax/src/ast/expr.rs#L26-L50).
3. Per-`char` nested iterator scanning (`char_indices().take_while().peekable()`)
   in [`lexer.rs`](../crates/kagari-syntax/src/lexer.rs#L61-L112).
4. Remaining fragmented heap allocations (`Box<T>` and child lists), to be
   evaluated only after real-path allocation attribution on the accepted code.

### Explicit Non-Goals (Including Why `bumpalo` Is Rejected)

- **Do NOT adopt `bumpalo`:** Repository measurements in
  [performance-baseline.md](performance-baseline.md#arena-and-typed-storage-investigation)
  already compared `Box`, `bumpalo` references, and typed `Vec<T>` + 4-byte
  `u32` IDs on 8,128 nested `BinaryExpr` nodes (construction + traversal +
  destruction):
  - `Box`: `623.3 µs`, `456 KB`.
  - `bumpalo`: `175.0 µs`, `525 KB` (larger than `Box`; naive full-file replay
    retained `33.55 MB` = 4.5x peak); its `!Sync` allocator and lack of element
    destructors do not fit `Arc<ParsedFile>`'s shared ownership and embedded
    `Drop` requirements.
  - **Typed `Vec<T>` + 4B `u32` IDs** (matching `FA04` HIR `Body`):
    `153.4 µs`, `295 KB`, 100% safe Rust, naturally `Send + Sync`, and bulk
    slab storage (deallocation drops backing buffers directly for `Drop`-free
    element pools, or runs element destructors cleanly without leaking).
- **No grammar, tokenization, or diagnostic-policy changes:** Token kinds/spans,
  lossless round-trip, `full_span()` boundaries, recovery positions,
  `ParseLimits`, and `kg fmt` output remain byte-for-byte identical.
- **No speculative boilerplate rewrites:** Merging `TokenKind`/`SyntaxKind` or
  macro-rewriting `ast/access/` (1,477 LOC) stays out of scope.

## 2. Phase Overview and Execution Rules

| Phase | Goal | Risk / Downstream Surface |
| --- | --- | --- |
| **SY01** | Replace eager `Lexical::boundaries: HashMap<u32, u32>` with on-demand `full_span()`; retain only if parse/memory gains are repeatable and normal read cost does not regress (otherwise revert; evaluate compact per-gap storage only if boundary-table cost is proven worth optimizing while lazy reads fail). | Isolated to `kagari-syntax`; requires dedicated `full_span()` boundary parity & same-driver repeat-read probes. |
| **SY02a** | Share one `Parser` scratch buffer with a `usize` watermark per recovery frame. | Isolated to `parser/core.rs`; published recovery records and public API stay unchanged. |
| **SY02b** | Store `PathExpr` directly in `Expr`. | Changes the raw Rust enum payload from `Box<PathExpr>` to `PathExpr`; preserves `ExprView`, `Ast<PathExpr>`, traversal and HIR lowering. |
| **SY03** *(optional / profile-gated)* | Evaluate lexer share on representative inputs first; if warranted, apply targeted fast paths or switch `lexer.rs` / `lexer/string.rs` to `&[u8]` cursor + 256B ASCII table (skippable if scanning is not a material cost). | Isolated to `kagari-syntax`; verified by independent/differential old-vs-new lexer checks. |
| **SY04** *(attribution-gated)* | Prototype Typed `Vec<T>` + 4B `u32` ID storage on one dominant node family first, only if real-path allocation attribution on the **current accepted implementation** proves remaining AST node/list storage is a material bottleneck. | Updates `.data()` callers (`kagari-format/src/syntax.rs` and `kagari-hir/src/lower/attribute.rs`) only if promoted beyond prototype. |

**Intermediate build & validation policy:** Every phase must leave the
workspace compiling cleanly, pass focused correctness tests + local acceptance
gates (`check_structure.py`, `cargo fmt --check`, workspace Clippy,
`git diff --check`), and record paired before/after
[`scripts/benchmark_ast.py`](../scripts/benchmark_ast.py) measurements against
the **immediately preceding accepted revision** (plus campaign summary against
the initial frozen baseline when reporting overall progress). Any phase whose
measured evidence does not justify its complexity is reverted or skipped.

---

## 3. Phase SY01 — Lazy `full_span()` (Eliminate `Lexical::boundaries` `HashMap`)

### Scope and Files

- [`crates/kagari-syntax/src/lexical.rs`](../crates/kagari-syntax/src/lexical.rs)
- [`crates/kagari-syntax/src/parser.rs`](../crates/kagari-syntax/src/parser.rs) (`ParsedFile::full_span`)

### Concrete Changes

1. Remove `boundaries: HashMap<u32, u32>` from `Lexical` and delete the
   boundary-building pass in `Lexical::new` (lines 49–102). Remove the unused
   `std::collections::HashMap` import.
2. Pass `text: &str` into `Lexical::full_span(&self, site: SyntaxSite, text: &str)`
   from `ParsedFile::full_span` (`self.source.text()`).
3. Compute `Lexical::boundary(&self, index: u32, text: &str) -> u32` on demand
   with exact parity to the previous precomputed algorithm:
   - If `index as usize >= self.len()`, return `self.length`.
   - Scan left from `index` while `first > 0 && self.kind(first - 1).is_trivia()`
     (`first == 0` → no preceding non-trivia token → return `0`).
   - Scan right from `index` while `self.kind(next).is_trivia()`
     (`TokenKind::Eof.is_trivia() == false` guarantees termination).
   - Scan `first..next` for the first trivia token whose slice in `text`
     contains `'\r'` or `'\n'`:
     - If `TokenKind::BlockComment`: return `self.offset(trivia_idx + 1)`.
     - Otherwise: return `trivia_start + newline_end` (treating `\r\n` as one
       line ending).
     - If no trivia token in `first..next` contains `\r` or `\n`: return
       `self.offset(next)`.
4. Preserve empty-site behavior (`if site.first == site.end { return self.body_span(site); }`).

### Verification, Trade-Off Gate, and Acceptance

Because `kagari-format` walks `elements()` and the fuzz oracle only checks
that `full_span()` slices valid UTF-8 (not exact trivia split positions),
`SY01` requires **explicit parity and shifted-cost verification**:

1. **Exact boundary parity:** Add unit assertions (and run a temporary old-vs-new
   differential check across the syntax corpus and fuzz seeds before removing
   the old builder) confirming byte-for-byte identical `full_span()` on leading
   trivia, LF/CRLF whitespace, line comments, single-line and multiline
   `BlockComment`s, empty sites, and EOF.
2. **Repeated-read cost check & explicit retain/revert decision rule:**
   Run the **exact same `full_span()` read-side driver** on both before and
   after revisions across (a) ordinary gaps and (b) a pathological long
   newline-free `BlockComment` shared across adjacent node boundaries,
   separately reporting how repeated-read cost scales with comment length:
   - **Retain lazy `full_span()`** only if: `full_span()` parity is exact,
     paired `benchmark_ast.py` shows repeatable fresh-parse timing or
     retained-memory improvement, and neither representative parse timings nor
     ordinary or practically relevant long-gap reads materially regress.
   - **Revert** if fresh-parse / retained-memory evidence is insufficient (do
     not automatically build a second representation).
   - **Evaluate a compact per-gap boundary table** *only* if removing
     `boundaries` proves a worthwhile parse/memory win while the sole blocker
     is confirmed to be lazy read-side cost.
3. **Regression & paired benchmark:** `cargo test -p kagari-syntax`,
   `cargo test -p kagari-format`, `cargo test --locked -p kagari-syntax-fuzz --lib`,
   and paired `scripts/benchmark_ast.py` comparing parse timing and memory
   against the frozen baseline.

---

## 4. Phase SY02a — Flatten `RecoveryFrame::unexpected`

### Scope and Files

- [`crates/kagari-syntax/src/parser/core.rs`](../crates/kagari-syntax/src/parser/core.rs)

### Concrete Changes

1. Add `unexpected_buf: Vec<Unexpected>` to `Parser` and replace
   `unexpected: Vec<Unexpected>` inside `RecoveryFrame` with
   a `usize` watermark, removing per-node `Vec` drop checks on valid syntax.
2. Maintain strict LIFO invariants across nested frames:
   - `begin_at` saves the buffer length. `unexpected_range` may coalesce only
     within the current frame's tail, never into a parent's records.
   - `end` drains a nonempty tail into the published `Recovery` record;
     `abandon` truncates to the saved length without publishing those reads.
   - `finish` checks that no scratch entries remain.

### Verification & Acceptance

- `cargo test -p kagari-syntax` (covering `recovery`, `limits`, nested
  abandoned scopes) and `cargo test --locked -p kagari-syntax-fuzz --lib`.
- Paired `scripts/benchmark_ast.py` isolated to `SY02a` before evaluating
  `SY02b`.

---

## 5. Phase SY02b — Flatten `PathExpr` Out of `Box<PathExpr>` in `Expr`

### Scope and Chosen Representation

[`Expr`](../crates/kagari-syntax/src/ast/expr.rs) stores `PathExpr` directly.
[Expression parsing](../crates/kagari-syntax/src/parser/grammar/expr.rs) still
finishes the same grammar path and depth accounting before choosing the path
or struct expression. This removes just the outer box and leaves the inner
segmented, applied and qualified payloads unchanged. Splitting paths into four
`Expr` variants was unnecessary: the inline representation preserves the actual
`PathExpr` and `Path` values borrowed by `ExprView`, `NodeRef`, and HIR.

Layout probes on Windows x64 and wasm32 showed no growth in expressions, required
slots, expression list entries or borrowed views. No cross-target size assertion
or compatibility wrapper was added.

### Verification & Acceptance

- `cargo test -p kagari-syntax`, `cargo test -p kagari-format`,
  `cargo test -p kagari-hir --lib lower`, and
  `cargo test --locked -p kagari-syntax-fuzz --lib`.
- Paired `scripts/benchmark_ast.py` comparing parse timing and allocation counts
  independently for `SY02b`.

---

## 6. Phase SY03 (Optional / Profile-Gated) — Lexer Fast Paths or Byte-Cursor Scanner

### Entry Gate

Use `lex_drop` and `parse_drop` on representative inputs as screening evidence;
these separate timings do not measure the exact share of parsing spent in the
lexer. Attribute a material scanner cost before choosing **either** targeted
local fast paths **or** a byte cursor. Skip `SY03` if profiling does not justify
changing the scanner.

### Scope and Files (If Activated)

- [`crates/kagari-syntax/src/lexer.rs`](../crates/kagari-syntax/src/lexer.rs)
- [`crates/kagari-syntax/src/lexer/string.rs`](../crates/kagari-syntax/src/lexer/string.rs)

### Concrete Changes

1. **Replace `Peekable<TakeWhile<CharIndices>>` with a byte cursor:**
   ```rust
   pub(super) struct Lexer<'a> {
       pub(super) input: &'a str,
       pub(super) bytes: &'a [u8],
       pub(super) pos: usize,
       next_cancel: usize,
       cancel: &'a CancellationToken,
   }
   ```
   Poll cancellation whenever `self.pos >= self.next_cancel` (advancing by
   `CANCELLATION_CHECK_BYTES = 4096` and preserving
   `#[cfg(test)] checkpoint(Checkpoint::Lex, self.pos)`), including inside long
   whitespace runs, long line/block comments, and long string/interpolation
   literals.
2. **Preserve exact Kagari lexical rules (NO Unicode identifier expansion):**
   - **ASCII-only identifiers:** Per Kagari's lexical specification, identifiers
     start with ASCII `A–Z | a–z | _` and continue with ASCII
     `A–Z | a–z | 0–9 | _` ONLY. **Do NOT add Unicode `XID_Start`/`XID_Continue`
     fallback:** inputs such as `café` MUST continue lexing as
     `Ident("caf")` followed by `Unknown("é")`.
   - **Line comment terminators:** Line comments (`//...`) MUST stop at **either
     `b'\r'` or `b'\n'`** (not `\n` alone), so `// note\rval x = 1;` preserves
     `val` as a keyword token rather than swallowing it into the comment.
   - **Whitespace:** Fast loop for ASCII whitespace via a 256-byte lookup table;
     when `bytes[pos] >= 0x80`, decode one UTF-8 `char` and check
     `ch.is_whitespace()` to match existing Unicode whitespace handling.
   - **Unknown non-ASCII bytes:** Decode one UTF-8 `char` and emit
     `TokenKind::Unknown` covering its exact UTF-8 byte length (identical to
     existing behavior).
   - **Do NOT tie `input.len() / 4` pre-allocation into this phase:** Long
     comments or whitespace-heavy files would over-allocate; leave `TokenBuffer`
     growth policy independent unless separately justified by measurement.
3. **Update `lexer/string.rs` to scan directly via `&mut Lexer<'a>`:**
   - Replace `chars: &mut Peekable<...>` with `lexer: &mut Lexer<'a>` across
     `scan`, `scan_plain`, `scan_hole`, `skip_escape`, and `push_text`, keeping
     exact `StringDelimiter::opening`, escape/interpolation boundaries, and
     per-chunk `check_cancel()` calls.

### Verification & Acceptance

- **Differential old-vs-new lexer equivalence check:** Because the fuzz oracle
  only validates self-consistency of the active lexer against AST traversal (not
  equivalence with the prior lexer), run an explicit differential check (and
  retain targeted regression tests for `café`, `// note\rval x = 1;`, Unicode
  whitespace, raw/byte/interpolated strings, nested block comments, and 4 KiB
  cancellation checkpoints) confirming 100% identical `(TokenKind, Span)`
  sequences across the entire test corpus and fuzz seeds.
- `cargo test -p kagari-syntax --lib lexer`, `--lib cancellation`, full
  `kagari-syntax` tests, and `cargo test --locked -p kagari-syntax-fuzz --lib`.
- Paired `scripts/benchmark_ast.py` confirming `lex_drop` and `parse_drop`
  improvement without memory regressions.

---

## 7. Phase SY04 (Attribution-Gated) — Typed `Vec` + 4B `u32` ID Storage Prototype

### Entry Gate (Attribution Required — Independent of `SY03`)

Do **not** trigger `SY04` solely from `parse_drop` / `parse_hir_drop` wall
times (which include lexing, `Lexical`, and lowering), and do **not** require
`SY03` to have run first. Activate `SY04` only if a real-path allocation/CPU
attribution profile on the **current accepted implementation** demonstrates
that remaining AST `Box<T>` and child-list allocations are still a material
bottleneck.

### Staged Prototype Before Any Whole-Tree Migration

1. **Single-family prototype first (no upfront whole-tree pool lock-in):**
   Prototype `ParsedFile`-owned typed `Vec` + 4-byte `u32` IDs (safe Rust,
   `Send + Sync`, no `bumpalo`, aligned with `FA04` HIR) on the single highest-
   allocation node family identified by real-path attribution (e.g., `Expr`
   and its expression list entries) and measure paired `benchmark_ast.py`
   (timing + memory) and `benchmark_hir.py` deltas against the immediately
   preceding accepted revision before expanding to `Stmt` / `TypeSyntax` /
   `Pattern` / `Item`.
2. **Rejected-subtree & recovery ownership constraint (`Parser::rejected`):**
   Today `Parser::rejected` drops discarded temporary subtrees and truncates
   their recovery records. With append-only `Vec` pools, dropping a node ID
   does **not** automatically reclaim pooled nodes: the prototype MUST specify
   either exact pool-tail rollback (`truncate` to a saved watermark on
   rejection) or explicit bounding and measurement of retained discarded nodes,
   and MUST guarantee that rejected nodes can never be reached through any
   published `Parse` / `ModuleSyntax` / `Ast` view.
3. **Contiguous nested list building:** For any migrated list pool (`IdRange<T>`),
   stage nested list elements in a small local `SmallVec` or parser scratch
   stack before appending contiguously into the `ParsedFile` pool on list close.
4. **Downstream `.data()` surface:** External `.data()` callers confirmed in
   the workspace are:
   - [`crates/kagari-format/src/syntax.rs`](../crates/kagari-format/src/syntax.rs)
   - [`crates/kagari-hir/src/lower/attribute.rs`](../crates/kagari-hir/src/lower/attribute.rs)
   Any promoted pool migration must update those direct `.data()` reads cleanly
   while preserving `Ast<'a, T>`, `ModuleSyntax::location()`, `ParseLimits`,
   and `Recovery` semantics.

---

## 8. Validation Commands and Deferred Follow-Ups

### Per-Phase Local Validation Checklist

```text
# 1. Focused functional, formatter, lowering & fuzz-seed oracle checks
cargo test -p kagari-syntax --no-fail-fast
cargo test -p kagari-format --no-fail-fast
cargo test -p kagari-hir --lib lower
cargo test --locked -p kagari-syntax-fuzz --lib

# 2. Required workspace quality gates (AGENTS.md)
uv run --locked scripts/check_structure.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
git diff --check

# 3. Paired performance & allocation verification (one run collects both timing and memory)
# First freeze baseline on clean base commit:
uv run python scripts/benchmark_ast.py --runs 7
# Then compare candidate against archived baseline executable:
uv run python scripts/benchmark_ast.py --runs 7 --baseline-executable <archived-before-bin>
# (Direct single-binary memory probe if needed: <bench-exe> --memory)
```

Full-workspace `cargo test --workspace --no-fail-fast` and exhaustive
platform/sanitizer matrices remain CI-only.

### Explicit Deferrals (Outside `SY01`–`SY04`)

1. **`ast/access/` (1,477 LOC) & `TokenKind`/`SyntaxKind` boilerplate reduction:**
   Defer unless grammar additions make multi-file edits a recurring friction
   point.
2. **Wide-tuple `<` lookahead memoization (`failed_generic_at` bitset):**
   Defer unless observed in real-world workloads
   ([review.md](review.md#ambiguous-comma-separated-comparison-lookahead)).

---

## 9. Progress Ledger

| Phase | Status | Summary / Measured Result |
| --- | --- | --- |
| **SY01** | Evaluated; neither prototype retained | [Paired timing, retained bytes and exact span parity](performance-baseline.md#sy01-trivia-boundary-experiments-windows-2026-12-06). Lazy rescanned long gaps; compact ranges regressed ordinary reads in a dense file. The eager map remains. |
| **SY02a** | Retained | Parser-local LIFO scratch; repeated modest `large` parse/drop improvement. |
| **SY02b** | Retained | Inline the existing path payload without changing borrowed views; fewer requests and retained bytes. [Measurements and limits](performance-baseline.md#sy02-recovery-frames-and-path-storage-windows-2026-12-06). |
| **SY03** | Pending *(profile-gated)* | Evaluate lexer share; apply targeted fast paths or `&[u8]` cursor (skippable). |
| **SY04** | Pending *(attribution-gated)* | Single-family Typed `Vec` + 4B `u32` ID prototype (with `rejected` rollback/bound) on current accepted base. |

### SY01 local verification

After both candidates were discarded, `git diff --exit-code -- crates fuzz`
confirmed that production, benchmark and test sources matched `f66cff432`.
Structure, Rust formatting, workspace all-target Clippy and whitespace checks
passed. In the combined Syntax, Format and Syntax Fuzz run, two targets failed
on that unchanged baseline:

- `cargo test --locked -p kagari-syntax --test typed_fields`:
  `continued_lists_keep_recovery_positions_and_authored_token_order` reports
  `open` instead of `members` for `trait T { @@@ }`. The trivia-boundary,
  offset-width and retained-inline-view tests passed.
- `cargo test --locked -p kagari-syntax-fuzz --lib`: `replay_syntax_seeds` reaches
  `recovery.kgr` and reports an expected lexical `LBrace` (`18..19`) where grammar
  traversal emits `Whitespace` (`19..20`). The growth and coordinate replay passed.

These were baseline parser recovery/traversal failures, not span parity
failures. Both were resolved by the narrow member-slot correction below. The
full workspace test suite and sanitizer matrix were not run locally.

### SY02 baseline correction and local verification

Before freezing SY02a's baseline, `parse_members` was corrected to take the
owning declaration's member field: the trait opening brace occupies field 7 and
its members occupy field 8, unlike the impl members at field 7. The original shared
index caused the visitor to emit member recovery before the trait's opening
brace. Both existing failing targets passed with just this correction; neither
assertion nor fixture changed. The AST's `node!` declaration now generates each
named member slot from the same field order used by traversal.

The scratch change adds one core test with adjacent child and parent error
ranges with the same slot coordinates. It checks separate ownership after normal
close and that a discarded frame cannot duplicate the root's unparsed suffix.
The existing limits/fuzz tests continue to exercise rejection and traversal.
The path change reuses the existing HIR plain, applied and qualified path tests.
The selected Syntax, Format and Fuzz suites passed 227 tests including doctests
(50 existing formatter ignores); all 21 selected HIR lowering tests passed.
The Syntax release build for `wasm32-unknown-unknown` passed, as did the
structure check, Rust format check, workspace all-target Clippy and whitespace
check. Complete CI and other target timing were not run locally.
