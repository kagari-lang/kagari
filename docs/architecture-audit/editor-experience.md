# Editor experience: baseline cases and controls

The original A–H observations describe the audited package, **not** the
current checkout. See the [implementation evidence](../implementation-roadmap.md#implementation-evidence)
for LSP19–LSP25. The [progressive editing follow-up](#progressive-editing-follow-up)
uses a later package and its own comparison controls.

The [roadmap](../implementation-roadmap.md#editor-experience-audit) owns
priorities and acceptance. These are reproducible counterexamples, not a
coverage score or an implementation plan. `¦` marks a cursor, not source.
Remove it before sending the request. Source lines are one-based; LSP ranges
are zero-based, end exclusive. For a completion, apply the selected item's
actual replacement and additional edits to the original document before
checking the result. A clean diagnostic list does not prove target identity.

## Evidence boundary

- Windows x64, Kagari checkout `2e89dc209` with local completion context,
  templates, tests and documentation changes. The installed Zed analyzer,
  Zed ZIP, VSIX and platform release executable matched SHA-256
  `52093b17d117cf101ebdcec5ffcecee1d41cd1c1adffacee26a832b86bf14f63`.
  This is the sampled package, not a clean build of HEAD. It contains the
  sibling `fn` change. The ordinary release artifact (`e4a5e5189b0a`) lacks
  it; debug (`1b8f2176cc0c`) includes an unshipped keyword heuristic.
  All A–G sections have package evidence. B was discovered on the older
  binary and all three cases were replayed on the package.
- Real stdio, UTF-16, default callable settings and snippet support unless
  noted. Single-file examples use independent documents; package examples
  specify their dependencies. Test the initial item without requiring resolve.
  A1, B1–B3, C1–C3, D1, E1–E2, F1 and G1 had a second reviewer replay the
  relevant result. H used host-free adapter checks; H2–H3 also had independent
  native parser/query replays. No editor was started for this review.
- Rust comparisons refer to source and tests under `crates/` at
  [rust-analyzer 7a25ec2](https://github.com/rust-lang/rust-analyzer/tree/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates),
  not an execution of Rust or a guarantee that Rust handles every example.
  Kagari paths below are relative to [the analyzer](../../crates/kagari-analyzer/src/)
  unless otherwise indicated. Each control describes a regression assertion
  for the named owner. Preserve both success and refusal cases.

## Progressive editing follow-up

**Baseline observations below predate the fixes.** See the [checkout results](../implementation-roadmap.md#progressive-editing-before-postfix-expansion).
In a rebuilt debug server, `Ha` and `HashMap::ne` both supplied the import.
`m.` had 13 candidates including `insert`, `get` and `len` before either
argument was known. `insert(1, ¦)` selected slot 1 and retained `value: V`;
adding `true` gave `Option<bool>` for `get`. Deleting the constraint restored
`HashMap<_, _>`. The replay recorded 75 debug states versus 77 baseline states:
the two invalid applied-owner completions no longer had edits to apply.
Counts describe this sample, not an acceptance threshold.

A follow-up [multi-package control](../../crates/kagari-analyzer/src/ide/completion/tests/qualifiers.rs)
starts with a declared dependency outside the caller's active implementation
scope. Apply `Token::ma¦` and its import, then check `t.read()` and the
actual method definition. A conflicting call on another receiver must still
block the edit. In the loose-file stdio replay, `HashMap<f32, _>` followed
by `m.` now produces one E0225 per violated bound rather than four each;
the uninferred value argument and missing member are independent errors.

Three independent reviews
covered import discovery, inference recovery and interactive consumers. On
Windows x64, the lead replayed incremental UTF-16 edits over stdio against
both the [installed server](../implementation-roadmap.md#expression-editing-and-generic-help)
(`b10c1f8b…`) and the existing debug binary (`20880c25…`, local dot fix).
Source review: `9f9559c18` plus local changes, not a clean rebuild. One loose
file per server, default callable snippets, initial items before resolve,
explicit requests plus `:` and `.` triggers. Use the same URI, advance
versions through insertion, replacement and deletion, and inspect the
corresponding diagnostic publication. Apply primary and import edits against
the same original bytes. The 77 sampled states agreed on requested edits,
menus, signatures, hover and actions; three first diagnostic publications
differed. A focused 13-state replay including those inputs found matching
errors after allowing 320 ms for follow-up messages. This is not a timing
guarantee: use the harness's publication controls in tests, not a sleep.
No editor launch, client filtering, performance or workspace-wide claim.

### I1 — From an empty initializer to a constructor

Start without imports in `fn main() { val m = ¦; m.insert(1, 2); }`.
Type through `HashMap::new`, requesting completion at each prefix.

- No `HashMap` at `H`, `Ha`, `Has` or the full name. `Has` already returns
  a complete list. `HashMap::¦` and `HashMap::ne¦` both return zero items
  even on a fresh request. In contrast `val m: Has¦ = HashMap::new();`
  offers `HashMap<$1, $2>$0` with `use std::collections::HashMap;`.
  Applying both edits and filling `i32, bool` gives the expected local
  type and no errors. `Vec` is a weak import control: it is in the prelude.
- Add `mod api { pub fn HashMap() {} }`. At `Hash¦::new()` the server
  offers the function with `use crate::api::HashMap;`. Accepting leaves
  E0101 on `HashMap::new`. A qualifier needs a target that supports the
  suffix; `fetch¦::<i32>()` still needs the callable, not a type.
- If the user already typed the name, the import action exists for
  `fn f(x: HashMap) {}` but not `fn f(x: HashMap<i32, i32>) {}` or
  `HashMap::new()`. Distinguish a missing *head* from an inaccessible or
  absent member of an already resolved type. Do not split diagnostic text.

The baseline restricted expression imports to values, unlike in-scope
lookup. A missing [path owner](../../crates/kagari-analyzer/src/ide/completion/qualifiers.rs)
and a [fix for a missing identifier](../../crates/kagari-analyzer/src/ide/code_actions/import_fixes.rs)
needed separate recovery paths. Compare rust-analyzer's [qualifier and expression filters](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/completions/flyimport.rs#L221-L253).
Kagari checks both bindings of a `use`; simply appending two result lists
can create a non-unique [agreement key](../../crates/kagari-analyzer/src/ide/completion/agreement.rs#L174-L213).

### I2 — Apply the first path item, not only the refreshed item

With the standard import, compare `val m = HashMap::¦` and `::n¦` before
`m.insert(1, 2);` on the next line, without a terminator at the cursor.
Both lists are complete. The first `new` inserts only `new`, the second
`new()$0`. Type `;` after acceptance: the first fails E0205, the second
checks. The local `for_each` fix covers a field, not this path. Preserve
`m::¦n::f()`, existing arguments and comments. A newline is not proof.

`HashMap<i32, bool>::n¦;` offers `new()` but accepting yields E0205.
`HashMap::n¦::<i32, bool>();` inserts `new` and checks. Keep valid
[explicit enum constructors](../spec/syntax.md#L1558-L1562) separate from
[call arguments](../spec/syntax.md#L867-L875). The unapplied `new` item also
shows internal `HashMap<#0, #1>` in `detail`; use declaration binder names.

### I3 — Find the method needed to infer the type

Import `HashMap`, write `val m = HashMap::new();` and edit the next line.

| Current text | Wire observation |
| --- | --- |
| `m.¦` or `m.ins¦` | Zero candidates; hover just `m`; E0224 for `K` and `V`. |
| `m.get(1); m.¦` | Only `V` remains uninferred; still zero methods. |
| `m.get(1); m.insert(¦);` | Signature already knows `key: i32, value: V`. |
| `m.insert(1, true); m.¦` | 15 candidates; `get` returns `Option<bool>`. |
| Replace `true` with `2`, then remove the insertion | `Option<i32>` then zero candidates again. No stale specialization observed. |

`Vec::new()` and `Ok(7)` also have empty dot lists. For a user type,
declare `Cell<T>` with `data: T`, `flag: bool`, `read(self) -> T` and
`ready(self) -> bool`. Let `wrap<T>(x: T) -> Cell<T>` construct both fields.
After `val m = wrap(); m.¦` both fields survive, including `flag: bool`, but
neither method does. Add `1` to `wrap`: both methods return to the list;
delete it and they disappear. Keep the missing-argument error. `missing.¦`
has no known owner and is a negative control.

[Inference recovery](../spec/syntax.md#L840-L860) preserves nominal structure;
[existing assertions](../../crates/kagari-sema/src/analysis/tests/generic_type/recovery.rs#L220-L285)
check `Cell<Error>` and caller-owned binders, not the exact map receiver.
[Methods](../../crates/kagari-analyzer/src/methods.rs) and
[hover](../../crates/kagari-analyzer/src/ide/hover.rs) rejected the
whole partial type. For `pair<A,B>(a:A,b:B) -> (A,B)`, `pair(1, ¦)` shows
`a: i32, b: B` but returns `(A, B)` and the local hover is a bare name.
[Signature substitution](../../crates/kagari-analyzer/src/ide/signature/semantic.rs)
kept or discarded each parameter and the result as whole types.

Running **rust-analyzer 1.101.0 (4fe83d837)** with local Rust sources and
`use std::collections::HashMap; let mut m = HashMap::new(); m.¦` in a function
showed `HashMap<{unknown}, {unknown}>` and included `insert`, `get`, `len`
and `remove`. Compare its [partial receiver test and caveat](https://github.com/rust-lang/rust-analyzer/blob/7a25ec2e3a7927483fe7a61937c6dbc4c47ed87c/crates/ide-completion/src/completions/dot.rs#L1307-L1330).
This demonstrates discoverability, not that all conditional methods apply.

### I4 — Diagnose the missing input, not its consequences

Use `fn visit(z: bool) {}` and change the argument of `Vec::[1].iter().map()`
from absent to `|n| true`, then `|n| n`, then absent again. For each suffix:

- `.¦` has no candidates without the callback, yet manually written
  `.count(¦)` still has `fn count() -> u64`. Both complete callbacks give
  `next` with the corresponding `Option<bool>` or `Option<i32>` result.
- `.next().is_some()` adds E0101 only with the callback missing. Compare
  `.next().typo()` which fails throughout. `.for_each(visit)` adds E0204
  for the missing callback and the `i32` case, not the `bool` case. Only
  the `i32` mismatch is established. `.take(false)` must fail in all states.
- Independently, `Vec::[HashMap::new()]` reports E0225 for `_` against `Eq`
  and `Hash`. `new::<i32, bool>()` clears the errors; `new::<f32, bool>()`
  genuinely violates both bounds. `Ok(7).err().is_some()` gives a known
  `bool` but three E0224 reports across the chain. Check the origin of the
  missing argument before treating downstream errors as independent.

Investigate [deferred projections](../../crates/kagari-sema/src/aggregates/implementations/projections.rs#L186-L193),
[structural conflict checks](../../crates/kagari-sema/src/types.rs#L388-L447)
and [member selection](../../crates/kagari-sema/src/typeck/members.rs#L162-L181).
These are candidate causes, not traces of which branch ran. An unresolved
projection proves neither a match nor a conflict. Preserve independent
[known bound failures](../spec/syntax.md#L1575-L1583) and reject invalid codegen.

## Edits that can change meaning

### F1 — A rename captures a reference that did not contain the old name

```text
// m.kgr
pub trait Limit { const MAX: i32 = 9; }
pub struct H {}
impl Limit for H {}
impl H { pub const BASE: i32 = 1; }

// root.kgr
mod m;
use crate::m::{H, Limit};
pub fn read() -> i32 { H::MAX }
```

Rename `BASE` to `MAX`. Only `m.kgr` changes. The untouched `H::MAX` now
navigates to the inherent constant instead of the trait. Hover changes from
`9` to `1`; both files remain free of diagnostics after reopening. This is
the [specified lookup order](../spec/traits.md#L200-L214), not a compiler
error. Renaming to `ALT` or starting with `<H as Limit>::MAX` preserves `9`.
No runtime execution was needed to observe the change in checked value.

[Rename admission](../../crates/kagari-analyzer/src/ide/references/edit/imports.rs#L36-L52)
uses [associated-name checks](../../crates/kagari-sema/src/aggregates/candidates.rs#L719-L758)
that omit this trait capture. `ide/references/edit.rs:207–234` skips the
consumer without old-name matches. Assert the existing target in a separate
consumer, not just the returned edits: preserve its identity or refuse.
Rust `ide/src/rename.rs:3148–3185` tests coordinated trait constant edits,
not necessarily this reverse collision.

### G1 — Windows disk coordinates used for an unsaved declaration

`app` calls `lib::answer()`. In `lib`, the manifest says `root.kgr`; the
file is `Root.kgr`. Verify both paths denote **the same file** on the test
volume. On disk it contains `pub fn answer() -> i32 { 42 }`. Open using
the actual spelling and keep version 7 unsaved:

```text
pub fn helper() -> i32 { 7 }
pub fn answer() -> bool { true }
```

Hover sees `bool` in `lib` but `i32` in `app`. Rename from `app`: the
returned dependency edit addresses `root.kgr` at `0:7–0:13`, the location of
`helper` in the overlay, instead of `1:7–1:13`. Changing the manifest to
`Root.kgr` restores the latter range and `bool`. Both responses use unversioned
`changes` even with `documentChanges` support, as [documented](../lsp-architecture-design.md#L297-L301).
This removes a possible safeguard but is not the cause. No client application
or disk corruption was observed. A client might reject or redirect the edit.

[Source normalization](../../crates/kagari-source/src/source_database.rs#L716-L744)
folds the drive only. [Overlay lookup](../../crates/kagari-analyzer/src/workspace/local.rs#L94-L115)
misses the other spelling and falls back to disk before `handlers/refactoring.rs:225–245`
builds the edit. Assert overlay identity across hover, definition, check and
rename or decline an ambiguous edit. Do not collapse distinct case-sensitive
files. Rust `vfs/src/vfs_path.rs:273–276` and `rust-analyzer/src/lsp/to_proto.rs:1358–1366`
illustrate separate path and document-version concerns, not proof of alias handling.

### A1 — Empty-prefix completion consumes the word on the right

With `fn inc(x:i32)->i32{x+1}`, explicitly request `return` at
`fn f()->i32{ ¦inc(1) }`. The edit replaces `inc`, producing `return(1)`.
At `¦ inc(1)` it inserts without deleting the call. Likewise `pub` at
`¦fn next() {}` consumes `fn`. This is an insertion-versus-replacement
ambiguity, not evidence that the menu opens on its own. Preserve the call
or declaration on insertion while retaining whole-word replacement for an
actual typed prefix. Assert the range, separator and final text together.
[Word selection](../../crates/kagari-analyzer/src/ide/completion/context.rs#L202-L211)
includes the right token at its start. Rust `ide-completion/src/context.rs:585–596,821–823`
uses a left-biased original token and can return an empty range.

### C1 — Field and method candidates produce the same method call

```text
struct S { val run: fn() }
impl S { fn run(self) {} }
fn test(s:S) { s.ru¦(); }
```

The Field and Method items both insert `run`. Selecting Field produces
`s.run()` with no diagnostic, but definition goes to the method. Without
that impl it goes to the field. A trait method can also win. Even `(s.run)()`
did not disambiguate the sampled collision. Check the identity **after**
acceptance or suppress an unrepresentable choice. `ide/completion.rs:498–538`
enumerates both independently; [call checking](../../crates/kagari-sema/src/typeck/body.rs#L650-L659)
tries methods first. Rust `ide-completion/src/render.rs:162–191` wraps callable
fields; copying that syntax is not a Kagari solution.

### D1 — Import suggestions select a different module than the import

Give the consumer a dependency alias `api` exporting `fetch() -> i32`:

```text
mod api { pub fn fetch() -> bool { true } }
use api::fe¦;
fn run() -> i32 { fetch() }
```

Completion says `bool`; both accepted import and call navigate to the
provider's `i32` function. `use self::api::fe¦` correctly names the local
`bool` function. Rename the local function to `feature`: bare `api` now
offers `feature` (E0101) and omits legal `fetch`. Sharing the consumer
between roots with different providers can mask disagreement behind the
same local candidate. Without the local module the disagreement suppresses it.

`ide/completion/names.rs:330–349` uses ordinary lookup instead of the
[import resolver](../../crates/kagari-hir/src/imports/resolve.rs#L171-L182)'s
[absolute path rules](../../crates/kagari-hir/src/imports/catalog.rs#L1126-L1149).
Check candidate signature, import leaf, call target and owner agreement.
Rust `ide-completion/src/completions/use_.rs:45–81` enumerates the resolved
import scope; package selection remains Kagari-specific.

## Completing a program

**A2–A3: continuation boundaries.** `ide/completion/context/grammar.rs:422–490`
uses the preceding expression end. At `if true { 1 } el¦ /* keep */ else { 2 }`
the plain item produces two `else` keywords. Keep the comment and last branch;
the same plain edit works before `/* keep */ { 2 }`. Separately,
`val Some(x) = next(1 ¦;` offers the outer `else` inside the unfinished call.
`next(1 ¦);` excludes it and `next(1) ¦;` permits it. Assert the position,
not a blanket ban on `else`. Rust `ide-completion/src/context/analysis.rs:1098–1126`
checks the enclosing statement and following `else`; see `tests/expression.rs:1904–1944`
in that crate.

**B1: duplicate construction field.** With `struct S { val beta: bool }` and
`beta: bool` in scope, `S { be¦ beta: true }` offers `beta,`, producing
`S { beta, beta: true }` (E0222). `be¦, beta: true` excludes it; `be¦` alone
allows shorthand. Also seen in a named variant. The [parser](../../crates/kagari-syntax/src/parser/grammar/expr.rs#L1050-L1064)
stops collecting fields without a comma, but `ide/completion/struct_fields.rs:73–77,111–158`
repairs the separator based on the following token. Check the surviving
right field before offering shorthand. Rust `parser/src/grammar/expressions.rs:805–808`
continues after the missing separator.

**B2: projections outside functions.** Declare `trait Read { type Item; }`.
`T::It¦` offers `Item` in `fn f<T: Read>(x: T::It¦) {}` but not in
`struct S<T: Read> { val x: T::It¦ }` or `type A<T: Read> = T::It¦;`.
Even `<T as Read>::It¦` in the field fails. Hand-written `Item` resolves.
`ide/completion/names.rs:470–505,553–570` looks for a function to supply
bounds. Test the enclosing generic declaration and an unbounded control.
Rust `hir/src/semantics.rs:2844–2856` uses the current generic scope.

**B3: empty slots after rest.** Match `enum X { Pair(bool, i32, Option<i32>) }`.
`X::Pair(.., ¦)` omits `Some` and `None`; `X::Pair(.., So¦)` and
`X::Pair(_, _, ¦)` recover them. `ide/completion/patterns.rs:236–246` excludes
rest from empty positional projection. Check the [suffix from the end](../spec/syntax.md#L1664-L1668),
not the number of preceding commas. Rust `ide-completion/src/context/analysis.rs:811–816`
is a positional comparison, not evidence for this rest case.

**C2–C3: opposite errors in callback positions.** With `fn work() {}`:

- `fn take<F: Fn()>(cb:F) { cb(); }`: `take(wo¦)` becomes `take(work())`
  (E0225). `take(work)` checks. Changing `cb` to a direct `fn()` parameter
  restores bare `work`, expected ranking and a closure item. Compare the
  [checked callable bound](../../crates/kagari-sema/src/typeck/body/calls.rs#L740-L750)
  with `ide/signature/semantic.rs:150–153` and `ide/completion.rs:297–303`.
- For direct `cb: fn()` and `impl S { fn make() -> fn() { work } }`,
  `take(S::ma¦)` inserts bare `make` (E0205). Existing `ma¦()` works.
  A trait method returning the callback can disappear from `take(s.ma¦)`.
  `ide/completion.rs:368–374,459–467` suppresses calls for the whole slot.
  Compare the candidate itself and its result against the destination;
  do not globally enable or disable parentheses. Rust `ide-completion/src/render/function.rs:399–418`
  checks candidate signatures and callable bounds separately.

**D2–D3: distinct namespace failures.** In `mod data { pub struct Token {}
fn Token() {} }`, `use crate::data::To¦;` offers `Token` but leads to E0103.
Removing the private function succeeds; ordinary type auto-import can already
qualify instead. `ide/completion/names.rs:349–374` lists categories separately;
check [both spaces](../spec/modules.md#L9-L25) as in `ide/imports.rs:319–354`.
With the function public instead, `val t = To¦ {};` offers an auto-import
and `Token()` yielding `Token() {}` (E0058). Without the function the
struct auto-import is absent. `Token {}` with the import checks, and `To¦()`
correctly calls the function. Check the literal head's Type lookup before
`ide/completion.rs:328–359` and `handlers/completion.rs:249–266` render edits.
Rust `ide-completion/src/tests/flyimport.rs:1784–1806` gives a construction
comparison; Kagari's joint import rule is independent.

## Reading, repair and refresh

**E1: concrete iterator.** Definition on `next` in
`[1, 2].iter().map(|x| x + 1).next()` returns `core/iter.kgr:77` (trait),
not [the specified concrete implementation](../spec/standard-declarations.md#L544-L545)
at [line 822](../../library/core/core/iter.kgr#L822). Hover on `map` knows
`MapIterator`. Keep the trait target on generic `I: Iterator`. `file.rs:565–570`
projects the contract and `snapshot.rs:231–257` specializes derive sites.
Rust `ide/src/goto_definition.rs:2419–2437,2562–2575` tests that distinction.

**E2–E3: one field, inconsistent answers.** For `struct Boxed<T> { val item: T }`
and a `Boxed<Counter>` value, `Boxed { it¦em: x }` in a pattern has references
and highlights but no definition, type definition or type hierarchy entry.
`x` still has type `Counter`. Compare `file.rs:500–510,574–585` with
`ide/highlight/occurrences.rs:445–462`. In a constructor `Boxed { it¦em: v }`
with `v: Counter`, hover adds `Boxed<Counter>` to the declaration instead
of `Counter`. Type Definition and the read `b.item` know the field type.
Compare `ide/hover.rs:230–246` with `ide/type_definition.rs:109–120`.
Check the declaration, applied type and separate binding; both failures
also reproduced with an exported Host type. Rust `ide-db/src/defs.rs:802–809`
and `ide/src/hover/tests.rs:10828–10852` preserve field substitutions.

**F2–F3: implementing a trait.** For `mod api { pub trait Read { fn read(self) -> String; } }`,
a local `struct String {}` and `struct H {}`, apply the E0228 fix to
`impl api::Read for H {}`. The stub binds local `String`, leaving E0228
(`expected String, found String`). Renaming the local type or qualifying
`std::string::String` repairs it. Check the generated type's identity or
refuse. `ide/annotations/source.rs:43–49` checks the `String` path only for
locals, not generated methods. Rust `ide-assists/src/utils.rs:260–265`
translates paths between scopes. Separately, `trait Limit { const MAX: i32; }`
with an empty impl yields E0209 and no quick fix. Add a required method:
the E0228 action can generate both members. `ide/trait_stubs.rs:135–152`
supports the constant; `ide/code_actions.rs:117–123` does not route E0209.
This is a missing action, not a failed edit. Test only a confirmed missing
member, not every invalid constant. Compare Rust `ide-db/src/traits.rs:90–133`.

**G2: repair after failed initial discovery.** Use sibling workspace folders
`app` and `lib`; `app` depends on `../lib`. Start with `[package` in the
library manifest. Open `app`, confirm discovery failure, fix the manifest
and notify `Changed`. `lib` checks clean; `app` still returns the old parse
failure (`-32803`) for definition and root check. Saving the untouched
caller or starting fresh works. Breaking and restoring an initially valid
graph also works. Test recovery without touching the caller. `main_loop/discovery.rs:645–684,751–764`
routes by committed graph and root, missing the failed dependency outside
the caller's root. Rust `rust-analyzer/src/handlers/notification.rs:304–319`
considers manifest changes for rediscovery.

**G3: watcher echo after save.** Open only `lib`, change `answer` from `i32`
to `bool`, save and wait for workspace check completion. Closed `app` expects
`i32` and receives E0229. Notify `Changed` for the identical saved `.kgr`:
`app` receives an empty publication and no replacement in the observation
window even though its fresh root check still reports one error. Reversing
notification order or saving again preserves the error. Check final publication
in both orders. Discovery invalidates contributions, but the manifest/lock
check trigger above excludes source echoes. Compare equivalent-content
handling in Rust `vfs/src/lib.rs:235–263`. Actual editor event order is unknown.

## Editor adapters

**H1: VS Code restart.** With `completion.callableSnippets=none` and
`checkOnSave.mode=off`, run the packaged JS client against an in-memory
connection. The first start sends `didChangeConfiguration` after `initialized`.
Simulate an unexpected close and automatic restart: no settings notification
and no initialization options. A later configuration change resends settings.
[Startup](../../editors/vscode/extension.cjs#L87-L105) sends them outside the
language client's internal restart path. Test both connections and a live
update. Server defaults are the predicted consequence, not an observed GUI
reset. Compare Rust `editors/code/src/ctx.ts:240–255` and `client.ts:278–281`
(relative to its repository root).

**H2–H3: native Tree-sitter plus Zed queries, not WASM host behavior.**
Append `fn next() {}` on the following line in each case:

- [Valid](../spec/syntax.md#L957) `fn consume(f: fn(i32)) { f(42); }` gives
  zero `function_item` nodes, including the neighbor. Explicit `-> ()` on
  the function type restores two. [The grammar](../../editors/tree-sitter-kagari/grammar.js#L152)
  requires the return type. Check both function captures, indentation and
  brackets. Rust `parser/src/grammar/types.rs:233–259` accepts omitted returns.
- Delete only `}` from `{x}` in `fn f(x: i32) { val s = "hello {x} world!"; val n = 1; }`.
  The closing quote remains, but `; val n = 1; ` is captured as string and
  `next` loses its function capture. Restoring `}` repairs both. Compare
  [compiler quote handling](../../crates/kagari-syntax/src/lexer/string.rs#L178-L195)
  with `editors/tree-sitter-kagari/grammar.js:293–306` and `src/scanner.c:158–169`.
  First divergence is syntax recovery; the exact branch is not isolated.
  Fresh and incremental parses agree on the wrong classification. Assert the
  neighbor independently. Rust `ide/src/syntax_highlighting.rs:485–515` is a
  lexical-boundary comparison only. VS Code TextMate preserved both examples'
  neighboring declarations.

## Capability gaps and limits

These are packaged baseline observations. The [source checkpoints](../implementation-roadmap.md#editing-checkpoints)
now cover generic signature help, explicit match arm completion and
versioned local extraction and inlining. [Postfix client replay](../implementation-roadmap.md#postfix-client-gate)
identified a stale replacement hazard even with a short word edit and
separate receiver deletion. A [common action](../lsp-architecture-design.md#why-the-common-action-fails)
would avoid competing with `for_each` but failed review: the server cannot
distinguish a manual VS Code menu from some automatic choices. No new
package or GUI result is implied.

- Existing Zed 1.33.0 and VS Code 1.151.1 evidence for `val`, `for` and
  bare generic names is in the [audit seeds](../implementation-roadmap.md#reproduce-and-challenge-findings).
  Generic **signature help** is independent: explicit requests at `Result<¦>`,
  `Pair<i32, ¦>` with `struct Pair<A,B> { val a:A, val b:B }`, and
  `pair::<i32, ¦>(1,true)` all returned null. For `fn pair<A,B>(a:A,b:B) {}`,
  `pair::<i32,bool>(1,¦true)` correctly selected parameter 1 (zero-based).
  The baseline selected calls and advertised only `(` and `,`. Rust `ide/src/signature_help.rs:100–105,309–396`
  handles generic argument lists and `rust-analyzer/src/lsp/capabilities.rs:65–69`
  also advertises `<`. Adding a trigger alone would not supply the information.
- Both advertise definitions, implementations, references, selection ranges,
  folding, symbols, rename and hints. Rust additionally exposes on-type
  formatting and declaration navigation. Kagari handles pairing and indentation
  in adapters. Rust `ide-completion/src/completions/postfix.rs:189–347` and
  `ide-assists/src/lib.rs:404–410` include expression rewrites and extraction;
  Kagari's checked `.await` is not an equivalent rewrite. These are design
  choices or existing deferrals, not new correctness failures. Rust lifetimes,
  macros and Cargo workflows are not acceptance requirements.
- Positive samples included nested argument selection, async-only `.await`,
  filtered re-export import without resolve, CRLF range formatting, explicit
  cancellation and UTF-16 edits. No claim of exhaustive capability coverage,
  latency, real menu order, Tab, undo, restart UI, CI or other platforms.
  The clean source build and running Rust comparison were not sampled.
