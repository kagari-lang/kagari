# Kagari LSP authoring and reading experience (LSP10–LSP18)

**Final acceptance.** LSP10 through LSP18 have passed checkpoint review.
Repeat the release and host controls before closing. The first milestone is a complete
edit in Zed. Type `fe`, add `t`, accept `fetch_user`, fill the argument and
follow the call to its definition. Preserve accurate diagnostics and the
same final source when repeating this in VS Code.

Build on [LSP01–LSP09](lsp-architecture-design.md) and the
[language server foundation](architecture.md#language-server-foundation).
The [roadmap](implementation-roadmap.md#toolchain-distribution-and-modes)
tracks this work separately from compiler execution milestones.

## Delivery order

| Phase | Priority | Observable outcome |
| --- | --- | --- |
| LSP10 | P0 | Incomplete syntax preserves legal names and excludes unavailable bindings. |
| LSP11 | P0 | Expected types and names rank useful choices first. |
| LSP12 | P0 | Continuous edits preserve responsiveness and suppress redundant diagnostics. |
| LSP13 | P0 | Accepting a call or snippet leaves a valid edit and the right cursor. |
| LSP14 | P1 | Discover missing imports and methods and complete common typed expressions. |
| LSP15 | P1 | Read signatures, inferred types, ownership and diagnostics in context. |
| LSP16 | P1 | Continue typing and format a selection without disturbing surrounding code. |
| LSP17 | P1 | Apply a correct local repair or refactor with minimal edits. |
| LSP18 | P2 | Navigate larger projects, implementations and library definitions. |

Measure the same editing sequence before LSP10 and after each affected change.
Run the import acceptance check from LSP13 immediately. A confirmed lost
edit takes precedence over ranking. Finish the two edit sequences before
expanding snippet templates or postfix support. Keep each change in the
existing owner.

## Reproduced starting points

These observations come from the Windows release analyzer at `aa502537e`,
via stdio in a temporary package with one open file. The caret marker `¦`
is removed before sending the text. Start `kagari-analyzer --stdio` with
the package root URI, open `src/main.kgr`, then send versioned changes and
explicit requests. Counts describe that sample only.

| Edit or request | Observed response | Required change |
| --- | --- | --- |
| `fn f(foo:i32) { val bar = fo¦` at EOF | Neither name was offered. | Keep `foo` visible. |
| Same text ending in `fo¦ }` vs `fo¦; }` | Missing semicolon exposed `bar` in its own initializer. | Exclude the new binding in both, preserve a shadowed outer name. |
| `for x in ¦ {}` | `x` was offered in the iterable. | Introduce it only in the loop body. |
| `loop { val g = \|x:i32\| { ¦ }; }` | `break` and `continue` appeared. Inserting `break;` produced E0312. | Stop jump lookup at the closure. |
| `struct S { ¦ }` and `fn foo(¦) {}` | Unrelated module items appeared. Field modifiers were missing. | Classify the slot before collecting candidates. |
| `call(name: i32, active: bool)` called as `call(0, ¦)` | `abc: bool` and `active: bool` tied on type. | Prefer `active` among equally suitable locals. |
| `user.¦;` → `user.n¦;` → `user.name¦;` | Two E0031 diagnostics on adjacent ranges, then E0101 on the member expression, then neither. | Keep member completion, reduce duplicate and transient feedback. |
| `fn f() -> Option<i32> { ¦ }` → `S¦` | `Some` and `None` gained expected-type rank only after typing. | Use the return destination at an empty tail. |
| `Some(¦)` and `Some(1¦)` | Neither returned a signature. `Some` and a local callback completed as bare names. | Offer tuple constructor signatures and call syntax where appropriate. |
| Search for unimported `fetch_user` with `fe` vs `fu` | Only `fe` found it. | Support useful abbreviations and apply the import safely. |

Keep working behavior as a control. With a known receiver, `user.¦` and
`make().¦` returned members even at EOF and after an unrelated broken
statement. A named function already gained parentheses in call position and
kept its bare name before `(` and in a typed function-value initializer.
These are server replies. A client can filter, reorder or reuse
a list before displaying it.

### Two sequences to capture in full

1. In a package with `struct User { val name: i32 }`, keep a separate
   `fn broken() -> i32 { true }` above `fn demo(user: User) { user.¦; }`.
   Send full changes for `.`, `.n`, `.na`, `.nam` and `.name`, pausing about
   140 ms between changes. After the first results, each member edit produced
   an empty publication followed by a nonempty one. E0229 was present in every
   settled result. Record every version and range. A wait for the next
   nonempty list misses the intermediate clear. At `.name` only E0229
   should remain. Change `true` to `1` and check the settled clean result.
2. Declare `mod other { pub fn fetch_user(id: i32) -> i32 { id } }` and type
   `fn main() { fe¦; }`. With snippets and deferred additional edits enabled,
   the complete list (`isIncomplete = false`) included `fetch_user($1)$0`.
   Resolving it added `use crate::other::fetch_user;`. Insert `t`, then resolve
   an untouched copy of the first item. The server correctly rejected it
   with `-32803`. A fresh request and resolve succeeded. Check whether each
   host actually requests a fresh list before accepting.

Applying the fresh edits in the probe and filling the argument with `1`
produced the following buffer. A definition request on the call selected
the exact `fetch_user` declaration in the same file.

```text
use crate::other::fetch_user;
mod other { pub fn fetch_user(id: i32) -> i32 { id } }
fn main() { fetch_user(1); }
```

In each host, check the single import, argument and semicolon, follow the
call and return. Undo to `fet;` with no import, recording whether argument
entry was a separate step. Redo and verify the accepted text. Keep the
existing cross-file definition probe as a separate control.

### Native host controls

- VS Code 1.151.1 with vscode-languageclient 9.0.1 reused the `f` list
  while typing `e` after 180 ms, then `t` after 360 ms, with automatic
  suggestions set to 50 ms. Resolve correctly rejected the older revision.
  Acceptance inserted the call without the import, producing E0101. The
  failure also occurred when typing immediately after explicit invocation.
- Zed 1.33.0 resolved the item early at ordinary typing speed. At roughly
  20 ms per key it reused the initial list, rejected stale resolve and saved
  a call without its import. With a resolved item it applied the two edits
  in sequence. A signature request before the second change could return empty.
  With the member sequence, captured frames lost and regained the underline
  under the unchanged `true` while `user.n` stayed visible. This confirms a
  visible gap on that run. Sampling does not establish typical duration.
- In a fresh stateless profile Zed sometimes missed first activation during
  extension reindexing. Opening the file after loading, relaunching with
  the index ready or restarting the language server worked. Verify again
  in LSP16. In VS Code a failed executable path left the client in
  `startFailed`. Correcting it once should recover and report the original
  failure accurately.

## Architecture and reference points

The comparison uses rust-analyzer at
[35f0e07](https://github.com/rust-lang/rust-analyzer/tree/35f0e07db01539ecb07d1e486982d025a309521f).
Borrow the editing behavior where Kagari has the corresponding facts.

| Reference mechanism | Kagari decision |
| --- | --- |
| [Completion context][ra-context] inserts a marker into a speculative reparse while retaining the original file. | First use the recovered tree and the actual cursor. Consider local syntax speculation only for a remaining reproduced ambiguity. Keep semantic identities and edits in original coordinates. |
| [Completion relevance][ra-rank] includes type, name and locality. | Extend the current ordering with checked destination facts. Keep unknown types neutral. No parallel inference or tuning of numeric weights. |
| [Completion handler][ra-list] requests fresh lists on further typing. | Issue the edit immediately. Use requery where typing can reveal new matches. Keep exact issued item and revision checks. |
| [Import search][ra-import] distinguishes short prefixes from longer fuzzy queries. | Reuse the lexical index for discovery and check eligible targets in the selected package contexts. |
| [Diagnostic collection][ra-diag] compares results by generation and source. | Trace invalidation separately from outgoing notifications. Keep Kagari's existing per-context publication owner. |
| [Signature help][ra-signature] handles tuple variants. [Parameter hints][ra-hints] hide redundant names. | Reuse the checked target and authored parameter names where known. A payload can have a type without a name. |
| [Typing assists][ra-typing] special-case a small set of characters. | Check client indentation and pairing first. Introduce a server edit only for a demonstrated gap with an unambiguous range. |

[ra-context]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/context.rs#L812-L818
[ra-rank]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/item.rs#L161-L200
[ra-list]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/handlers/request.rs#L1194-L1200
[ra-import]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/completions/flyimport.rs#L433-L452
[ra-diag]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/diagnostics.rs#L201-L235
[ra-signature]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/signature_help.rs#L219-L235
[ra-hints]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/inlay_hints/param_name.rs#L185-L206
[ra-typing]: https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/typing.rs#L37-L92

Keep [the existing boundaries](lsp-architecture-design.md) and
[repository rules](../AGENTS.md). The analyzer stays frontend-only. Syntax
owns recovery, Sema owns checked facts and `ide/` owns queries in byte
coordinates. Handlers negotiate features, agree results across owners,
project UTF-16 edits and validate resolve data. Main Loop owns versions and
publication. Editors own keybindings, presentation and tool launch.

Remove wrong fallback candidates and repeated work at their producers.
Migrate consumers of shared call facts together where needed. Preserve
cancellation without partial results, visibility, overlay precedence,
context agreement and revision checks. Never choose one owner to resolve a
disagreement. No additional analysis database, persistent completion session
or background index is planned.

## P0 — Finish an edit

### LSP10 — Find the missing slot and its scope

Start with [context](../crates/kagari-analyzer/src/ide/completion/context.rs)
and [scope](../crates/kagari-analyzer/src/scope.rs).
A recovered statement can end at the cursor before its initializer is
complete. A missing brace can put that cursor outside a strict containment
test. Distinguish a real delimiter, recovery at EOF including trailing trivia,
and the token being replaced. Cover trailing whitespace inside an inline
module. Keep reference and import conflict checks correct when changing
the shared scope query.

For a missing loop body, [HIR lowering](../crates/kagari-hir/src/lower/expr.rs)
can reserve a block spanning the entire loop. Scope uses the block start
to introduce the pattern. Require evidence of a real body before offering
the binding. Widening all end offsets would leave this failure intact.

- Resolve visibility from the binding's introduction point. Check outer
  shadowing, a following statement, `for` iterable versus body, `if val`,
  `while val`, `val … else` and match patterns, guards and arms.
- Use the [grammar](kagari.ebnf) to narrow [name collection](../crates/kagari-analyzer/src/ide/completion/names.rs).
  Distinguish a new name from a use, field `val` or `var` from module items,
  and a first method receiver (`self` only) from other parameters.
  Respect trait and impl bodies, modifier tails (`pub`, `async`, `native`,
  `value`), `where`, `impl … for`, `in`, `else` and `as`.
- Test incomplete conditions, match heads and nested loops across closures.
  Drop standalone `await` and illegal jumps. Keep comments and string text
  quiet while preserving legal interpolation and attribute arguments.
  Check explicit requests after `.`, `::`, whitespace and deletion.

### LSP11 — Rank the intended value

[Expected types](../crates/kagari-analyzer/src/ide/completion/expected.rs)
already cover typed initializers, calls, returns and populated tails.
Handle an empty tail, assignment RHS, field values and boolean conditions
where the destination is known. Reuse checked substitutions. A partially
written nested call must use its own active argument.

Extend [the five existing buckets](../crates/kagari-analyzer/src/handlers/completion.rs)
with a name tie-break within comparable type matches. Prefer the parameter or
field name, then locality and stable spelling. Keep a same-named wrong type
below a known match. Preserve useful candidates when types are unresolved.
For the `active` and `Some` cases compare server `sortText`, visible first
choice and Tab result, including filtering after one more character.
Verify mid-identifier replacement preserves adjacent punctuation.

### LSP12 — Keep feedback current during continuous edits

[Publication](../crates/kagari-analyzer/src/main_loop/publication.rs)
prunes invalid buckets and can publish an empty merge before replacement
analysis finishes. Check same-turn duplicate sends first. If host traces
show a visible gap across turns, consider coalescing only the outgoing
clear for a superseded open-file edit. Bound any wait with the existing
event loop and a fixed deadline that further edits cannot extend. Specify
the change in the publication contract before implementing it.

Invalidate stale facts immediately. Never restamp old results. Deliver
a confirmed clean result immediately. If owner A reports clean before
owner B reports E0229, A alone cannot establish a clean file. Use existing
[current open results](../crates/kagari-analyzer/src/diagnostics.rs) across
owners and enabled sources. Publish a current error promptly. On failure,
cancellation without a successor or timeout, recompute the live merge
before sending anything. Keep explicit clears on close, changed ownership,
pending discovery, dependency and manifest invalidation or disabled lint.
Exercise shared files, reversed worker completion and a save overlapping a
dirty overlay.

Trace the two E0031 ranges to their producers. Collapse only proven
duplicate causes. Keep distinct mistakes, valid type errors elsewhere
and full settled diagnostics. Verify repair through an actual empty
result. Avoid suppressing a code wholesale or delaying interactive work.

### LSP13 — Accept a completion and continue typing

1. **Import integrity first.** In the `fe` → `fet` sequence, verify the
   actual final buffer contains one import and one call, then undo. Compare
   a new completion request with filtering an existing list. The observed
   VS Code failure moved this slice to LSP10. Return the already computed
   import on the initial list. Delete the duplicate deferred payload and
   capability branch. Keep issuer overlap checks, owner agreement and
   stale or altered item rejection. Only documentation needs resolve.
2. **Calls and signature help.** Use the checked call shape for functions,
   methods without implicit receivers, function-valued locals and tuple
   variants (`Some`, `Ok`, `Err`). Ordinary `call_resolution` and
   [enum constructor facts](../crates/kagari-sema/src/typeck/body/constructors.rs)
   have distinct producers. A known tuple target can provide the declared
   signature even when inference fails. Leave unit and named variants alone.
   Keep `none` and `addParentheses`. For optional `fillArguments`, agree on
   the final edit across owners. One and two parameters both satisfy the
   current nonempty flag. Use anonymous placeholders if only names differ.
   Preserve existing suppression before `(`, in imports and in function-value
   positions. Check tab stops, nested commas, closing a call, returning to
   its parent and plain-text fallback.
3. **Later snippets.** Try `fn`, `async fn`, `val`, `var`, `if`, `if else`,
   `for`, `while`, `loop` and `match` in legal slots. Escape
   placeholders, preserve indentation and line endings. Expand declaration
   templates to structs, enums, traits, impls and other items only where
   they save editing and avoid duplicate host entries.
4. **Later postfix support.** Offer `.await` in an async context using
   [Sema's rules](../crates/kagari-sema/src/typeck/body/asynchronous.rs)
   for installed `Future<T>` and `Task<T>`. Defer receiver rewrites
   (`.if`, `.for`, `.match`, `.val`, `.var`, `.return`) until type, precedence,
   comment retention and once-only evaluation are established. A
   [completion edit](https://microsoft.github.io/language-server-protocol/specifications/lsp/3.17/specification/#completionItem)
   must contain the request position on one line. Skip multiline rewrites.

Negotiate label details for signature and import path. Resolve only agreed,
advertised fields. Cover the full immutable payload including any new label
details and command values in the existing resolve signature. Keep any
VS Code parameter-hint command inside the supporting adapter. Verify
the same edit with snippets, label details and lazy resolution disabled.

## P1 — Broaden everyday editing

### LSP14 — Discover names and complete typed constructs

[Import discovery](../crates/kagari-analyzer/src/ide/imports.rs) currently
uses substring matching and the handler truncates an alphabetical list.
Keep case-insensitive substring results (`ec` → `Vec`). Evaluate longer
ordered subsequences (`fusr`) alongside them. If `fu` misses and `fus`
matches, even an empty `fu` import list needs a fresh query on the next
keystroke. Test this separately from accepting an already offered import. Update the LSP08
matching contract before changing it. Ensure the [lexical shortlist](../crates/kagari-analyzer/src/lexical_index.rs)
admits every supported match. Rank after owner agreement and before the
display cap. Check the client filter can still select the result.

Measure a common short prefix through a longer abbreviation on the scale
workload. Non-exact search visits the postings vocabulary. Import layout
can revisit the same file per match before truncation. Count those visits
and cancellations. Share [layout work](../crates/kagari-analyzer/src/ide/imports/layout.rs)
within a request if repeated. Keep this cost separate from compiler preparation.

For missing [trait methods](../crates/kagari-analyzer/src/methods.rs),
start from the typed receiver and reachable names. Offer an import only
when lookup would select the intended visible method in every owner.
Keep inherent and in-scope methods first. Avoid a scan of all traits per
keystroke. Test aliases, re-exports, duplicate paths, shadowing and
conflicts in both namespaces. Keep `use … as _` participation intact.

Reuse accessible field and variant facts for shorthand field values,
patterns and match arms. Try a closure skeleton only with a known
callable destination. Check variant discovery through an applied type
alias such as `type V = a::E<i32>` when completing `V::Pai¦`. Keep module file discovery within approved roots.
Share insertion rules with the corresponding repair when they coincide.

### LSP15 — Understand a call without leaving the line

- Start with parameter labels for ambiguous arguments such as adjacent
  literals. Skip self, unknown names and obvious `name` → `name` pairs.
  [Signature help](../crates/kagari-analyzer/src/ide/signature/semantic.rs)
  currently walks module expressions to find a call. Repeating that for
  each hint would multiply work. Use the [hint traversal](../crates/kagari-analyzer/src/ide/inlay_hints.rs)
  with checked expression IDs, sharing signature projection with LSP13.
  Compare a narrow viewport with a call-heavy body. Avoid per-call rescans.
- Show enclosing module or impl, authored docs and the applied signature
  on hover. Fall back to the declaration when necessary. Explain `?`,
  `.await` and overloaded operators from checked resolution. Bound aggregate
  previews and display constants only when already evaluated.
- Link accessible type components in compound hints when supported.
  Offer annotation insertion only for valid source spellings with the
  same meaning at the insertion site. Check plain labels and stale edits.
- Negotiate unnecessary tags for `unused_binding` and `unused_parameter`,
  library modifiers for actual library declarations and any mutable
  modifier separately from `modification`, which denotes a write.
  Check the diagnostic range before dimming code with side effects.

### LSP16 — Keep typing and format locally

Exercise newline after braces, nested match arms, comments, multiline
calls, paired quotes and closing delimiters in both editors. Check
[Zed language rules](../editors/zed/languages/kagari/config.toml) and
the VS Code language configuration before adding server behavior.
Avoid unconditional `|` or angle-bracket pairing.

[FMT03](spec/toolchain-tools.md) already accepts a complete top-level
item before an independently damaged sibling. Test that path through
[range formatting](../crates/kagari-analyzer/src/handlers/formatting.rs).
Defer nested selections or earlier damage until the formatter can prove
preservation of surrounding bytes, comments, parse and shifted diagnostics.
Keep unsafe selections edit-free.

### LSP17 — Repair the error at the cursor

Extend [existing actions](../crates/kagari-analyzer/src/ide/code_actions.rs)
from typed evidence. Fix shared OR-pattern binding references before
using rename for unused names. Start with `unnecessary_var`, unused names when a
rename is safe, and `val` → `var` only for a confirmed writable-local
repair. Preserve references, explicit access and evaluation. Recheck the
result against the triggering diagnostic and unrelated controls.

For missing fields and non-exhaustive matches, reuse checked coverage,
payload shapes and comma placement. Prefer type-correct shorthand or
explicit editable scaffolding. Never silently insert a nonterminating
`loop {}` or an invented default as a fix. Leave ambiguous cases alone.
Preserve the existing explicit trait-stub action.

Offer add/remove annotation where inference is preserved. Defer removing
imports until a sound unused-import analysis preserves public re-exports,
trait dispatch and package participation. Defer extract variable/function
until captures, control flow, once-only order, mutation and traps can be
preserved. Advertise only implemented kinds. Retain existing resolve and
version checks for diagnostic and selection actions.

## P2 — LSP18 — Navigate beyond the current file

Start with adjacent import folding, document symbol detail and qualified
workspace search. Check definition, references, rename and return navigation
for shadowed locals, aliases, shared files and installed library sources.
Include concrete-type impl blocks where available. Keep dependency and
library results below workspace matches and read-only definitions protected.
Use the existing lexical index and semantic confirmation.

Check existing call and type hierarchy across packages. Defer linked editing.
Keep manifest schema support client-side. Defer a Run lens until the editor
can identify the selected package and working directory for `kg run` without
guessing an entry point or executing code without user action.

## Checkpoint evidence

**LSP10 and the LSP13 import fix.** Scope now separates the real syntax
anchor from the visible declaration prefix. This preserves shadowing at EOF
without extending closed scopes. Inaccessible outer locals still block
bare completions, imports and renames. Grammar slots use the retained tree.
Only the ordinary first method receiver is valid. Non-overlapping imports
are eager, with qualified fallback where extending the prefix could move a
later import column. The same edit is authenticated on resolve.

The isolated VS Code host passed explicit, rapid and slow acceptance with
one import, argument, jump, return, undo and redo. Zed passed the rapid
sequence and saved the expected text. Zed requested an extra list during
the passing run. Request timing can vary. Signature requests before the
separate import change remain a client ordering limitation. Independent review
added guard, capture, rename and cursor-boundary controls. Focused
completion, references, identity, patterns, statics and protocol tests
passed (49 library and 15 binary). Structure, formatting, workspace Clippy
and diff checks passed. Full platform coverage remains in CI.

**LSP11 and LSP13 signature help.** The selected body supplies local
annotation, assignment, field and call facts. Syntax supplies the next
token, guard, short-circuit and empty-tail positions. An innermost
unresolved call blocks accidental outer ranking. Tuple variants keep
declared parameter types for inference holes. Named fields and explicit
call parameters break ties only after type agreement. A separate prefix
for callable results avoids selecting recursive `f()` ahead of `None` in
VS Code, which reordered the tied list despite server ordering.

In both isolated native hosts, Tab chose `active` before and after typing
`a`, `None` in the empty tail and `Some` after `S`. Replacing `ac¦junk`
preserved `);`. Automatic filtering was also exercised. Bare tuple
constructor text still needs LSP13's call edit. Independent review prompted
controls for a prior block tail, field assignment names and short-circuit
conditions. Focused completion, signature, resolve and protocol actions
passed (29 library and 15 binary tests), including the final assignment
and boolean changes after the host build. Structure, formatting, workspace
Clippy and diff checks passed. The full test matrix remains in CI.

**LSP12.** A single outgoing clear may wait up to 40 ms for the
focused edit. Main Loop owns the timer and recomputes the current merge.
The compiler and editor retain parser recovery and the error type without
reporting an additional missing name on the receiver. The shared-file
test now checks the first notification, both worker orders, repair and
a clean-to-broken transition. Red-team replay exposed that last transition
and a shutdown wakeup loop. Dropping the timer on shutdown reduced the
observed process CPU from a full core to zero over a 400 ms delayed-exit
sample. A 250 ms debounce control with continuous edits cleared at about
42 ms after the first invalidation.

With the isolated dev server, Zed showed the unrelated underline in all
42 captured frames during the automatic member edit. VS Code received
one settled update per member change and an empty list after repair.
The stdio replay kept E0229, supplied one E0031 on the semicolon after
the dot, and retained E0101 until the name was complete. Save can still
clear and republish. A concurrent build also produced one expiry during
the editing probe. The deadline limits stale display, it cannot guarantee
flicker-free operation under load.

The scale drivers now verify projected inputs directly and correlate
admitted open diagnostics with the edited context and version. Retire the
pre-LSP06 trace switch. Keep cache touches distinct from projected size.
The focused Sema cold/warm control, 25 publication, protocol, discovery,
save and lint tests, structure, formatting and workspace Clippy passed.
Broader platform coverage remains in CI.

**LSP13.** Candidates now carry explicit named or positional call
slots. Tuple variants keep their own construction rules. Only agreed
edits get tab stops. Grammar supplies structural templates and Sema
supplies the installed awaitable result. Review exposed duplicate calls
on grouped callees, assignment targets and explicit generic applications,
invalid field, constant and anonymous-static templates, and ignored
documentation preferences. Corrections keep function values bare across
`if` and `match` result slots. For a following call after `.await` the
output must have a known function type. Generic callable bounds alone
do not authorize the suggestion.

Both isolated hosts passed eight acceptance cases including named and
anonymous slots, mid-list Tab, rapid imports and nested indentation.
Zed requested a signature before the separate import change. An explicit
request after insertion returned the checked declaration. VS Code's
adapter now attaches parameter hints before resolve, respects the editor
switch and strips only its local command on the way back. Holding the
actual resolve response past Tab in a local debug transport still showed
the parameter before delivery. All eight inspected resolve requests kept
the exact issued item. That delayed run closed its TCP stream during
editor teardown after saving. Normal startup and shutdown are covered
by the separate development and installed-extension smoke tests.

Independent binary review passed the 27 call and template controls,
24 static contexts, four capability combinations and stale and altered
resolve controls. Focused analyzer tests passed (38 library, 17 binary),
as did the Sema async callable contract, 26 VS Code and 34 Zed tests,
both VS Code native extension modes, structure, formatting, workspace
Clippy and diff checks. The opt-in Zed WASM check belongs to LSP16.
The full platform matrix remains in CI.

**LSP14, import discovery.** One ASCII match rule covers postings and
visible declarations. The client can requery after an empty short prefix.
Both native hosts selected `fetch_user` ahead of `fail_bounds` at `fus`
and kept it at `fusr` by local filtering. Starting at explicit `fu` and
typing automatically from `f` both produced one import and `fetch_user(1);`.
Exact repairs retain their case-sensitive predicate.

For method imports, [rustc 1.85's per-trait grouping](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_middle/src/ty/trait_def.rs#L89-L168)
separates blanket implementations from simplified receiver keys. Kagari
also needs discovery across traits. [Sema](../crates/kagari-sema/src/aggregates/candidates.rs)
stores one additional member reference per implementation in the frozen
index plus one range per distinct head. Merge the head and wildcard
in definition order, then keep the existing visibility and matching checks.
The six-header control visits two for arrays, one for an open receiver
and four for i32. Keep potential matches that need call arguments or a
result type as blockers. An implementation enabled through a new package
could change the proof. Omit that method import even when its defining
package already participates via another dependency. A four-package
control verifies both the omission and activation. Other calls outside
the selection can still acquire ambiguity after a trait import.

Independent review exposed a repeated walk through a public facade for
each trait. Filter by spelling first. For matching imports use existing
[reverse readers](../crates/kagari-hir/src/imports/project.rs) and visit
each facade once per owner and request. Keep only relevant trait or module
bindings. Discard these and the module's import layout after the list.
With 256, 512 and 1,024 traits in a private module, one public alias and
one unique default method per trait on the same receiver, the median
miss (`x.zzzzz`) changed from 16.66 / 58.65 / 226.84 ms to
1.10 / 2.23 / 4.94 ms. A matching prefix (`x.unique_0`) changed from
17.38 / 58.96 / 214.67 ms to 3.03 / 5.10 / 9.62 ms with the same item
counts. These compare the first LSP14 prototype to the revised lookup,
five cached requests per size after two warmups and a settled edit.

The import probes used the machine and toolchain below, optimized dev
with debug info, default features and parallelism, one check thread,
zero debounce, uncontrolled disk cache, stdio round trips excluding build
and open. On the 1,500-file workload expose `fetch_user` in part 124
and 122 public `alpha_NNN_fetch_user` siblings in the probe package.
Request `f`, `fe`, `fet`, `fetch_user`, `fu`, `fus`, `fusr` within longer
identifiers in one warm open buffer. Before LSP14 even the full name
lost to alphabetical truncation. After the change it wins every positive
query. Only `fu` has no matches and now requests refresh.

For the seven prefixes in that order, p95 in ms (two warmups and 20
requests each) was 4.61, 4.84, 4.66, 4.59, 1.64, 1.64, 1.62 before and
5.07, 7.50, 9.86, 8.36, 2.14, 6.96, 6.05 after. The new positive results
cost more than the old misses. Each run also sent 20 immediate cancellations
per prefix. All 140 returned `-32800` with worst per-prefix p95 under
0.23 ms. Separate temporary counters over three requests per prefix
confirmed one traversal of 269 vocabulary keys per request. Layout
visits per request fell from 135, 123, 123, 123, 0, 0, 0 to
1, 1, 1, 1, 0, 1, 1. These fixed-buffer results exclude edit preparation
and client filtering.

Eight focused Sema tests, 40 analyzer library tests and 16 protocol and
handler tests passed. Reran the affected tests after restricting alias
collection. Independent review and a 14-case stdio replay covered ambiguous
generic methods, aliases, shadowing, name conflicts, duplicate paths and
edits. The four-package boundary received a separate replay and review.
Structure, formatting, workspace Clippy and diff checks passed. Full tests
and other platforms remain in CI.

**LSP14 typed constructs.** As in rust-analyzer's
[pattern context](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/completions/pattern.rs),
distinguish a field, argument or match arm before proposing an edit.
`type V = data::E<i32>` now supplies the checked signature for
`V::Pair`. The same payload projection supplies signature help.
A selected named variant can survive a missing field while checked
construction and coverage still require complete slots. No partial
construction is persisted. Literal shorthand, binding-safe pattern
shorthand and closure tab stops use the checked types at the cursor.

In `match x { V::Done => 0, ¦ }` offer missing arms from the scrutinee's
coverage diagnostic. Replacing `V::Done¦` can itself change coverage.
Keep this variant available and preserve guards, arrows and punctuation.
Transfer the checked type through empty binding and named payload slots.
An unimported re-export through a hidden module can require an explicit
qualifier. A dangling `::` that loses its scrutinee during recovery can
yield only names or no variants. Check local names in the selected braced
pattern. Collisions across enclosing sibling patterns remain possible.

Zed and VS Code accepted a closure, a qualified arm and a shorthand
field in native probes. Independent review replayed 95 snippet and 91
plain assertions, 36 shared-owner cases, 20 cancellations and seven
UTF-16 and resolve sequences. Comparisons with the previous checkpoint
preserved 145 diagnostic and 14 signature results. Focused checks passed
for 44 library and seven protocol/handler tests, plus nine Syntax and
seven Sema tests. The explicit annotation control also passed with an
unresolved initializer. Structure, formatting, workspace Clippy and
diff checks passed. Full suites and other platforms remain in CI.

**LSP14 external modules.** rust-analyzer
[uses its source-root inventory](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/completions/mod_.rs).
Kagari's committed graph knows bound files only. For a package
`mod ¦` request, look at just the selected module directory on a
worker, plus immediate child `mod.kgr` metadata and captured open names.
Consume the existing per-root path set to exclude bindings in dependencies
and consumers. Keep the semantic snapshot free of speculative files.
Share the open path list across edits so ordinary completion does not copy
every open name. TextState drops the list on open and close.

Preserve semicolons and the following declaration. Refuse conflicting
owners, Type bindings, flat/nested ambiguity and directory redirects.
On Windows and macOS conservatively omit potential file aliases differing
only by case. Type names remain case-sensitive. File names are advisory.
A listing already in flight can retain the name of a closed, unbound
overlay until the next request. Actual resolution uses package discovery.

A warm single-package stdio replay used 4,096 empty `mNNNNN.kgr` files
and `tiny.kgr` beside the entry. Same Windows dev settings as the import
probe. After two warmups, 20 requests at `mod m00001¦` measured a median
65.60 ms and p95 71.16 ms with all 4,097 results. Reusing match and
display rules produced one exact candidate at 5.00 and 5.53 ms with
cross-package exclusions enabled. The empty prefix returned 64 with
refresh at 5.76 and 6.17 ms. All 20 immediate cancellations returned
`-32800`. These are development comparisons excluding editor filtering.

Independent review caught keyword replacement, case aliases, shared roots
and cross-package collisions in both directions. The final stdio replay
passed 122 plain and snippet assertions. Junctions were exercised on
Windows. Seventeen library and 13 binary tests, structure, formatting,
workspace Clippy and diff checks passed. Other platforms and full suites
remain in CI.

**LSP15 · Call hints and hover.** Follow [parameter hints][ra-hints] and
[hover rendering](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/hover/render.rs#L84)
for name suppression and context. Use the single checked contract in
Kagari for inlays, ranking, signature help and applied hover. Syntax owns
parentheses, missing slots and the written callee (including aliases).
Keep HIR body addresses and select the call by ID. An anonymous slot
keeps its position without displaying recovery text. Operator hovers use
checked dispatch, propagation and await results. Equality proofs and
indexed assignment places without an expression call remain unexpanded.
Constants come only from values already available. Bound the additional
preview to six members and 480 source bytes. Authored documentation remains
verbatim. Omit inaccessible owners and redact hidden inferred types.
Shared files compare the relevant input and result types as well as text.

The Windows development setup above, default features and lint settings,
one check thread and warm stdio gave these medians in ms for a single
function containing repeated `draw(1, 2);` calls. Start a fresh package per
size, open through initial diagnostics, warm each range twice, measure 20
requests and send 20 immediate cancellations. Counts include both labels.
Generation and compilation are excluded.

| Calls | Prior single line / full body, no argument labels | Single line / full body | Full p95 | Labels |
| ---: | ---: | ---: | ---: | ---: |
| 256 | 0.12 / 0.49 | 0.16 / 2.31 | 2.75 | 512 |
| 1,024 | 0.13 / 1.65 | 0.25 / 9.49 | 11.54 | 2,048 |
| 4,096 | 0.27 / 6.34 | 0.60 / 39.65 | 41.45 | 8,192 |

All 60 cancellations returned `-32800`. Independent review identified
a namespace scan in the new visibility check. With 16,384 unrelated
public structures in another module of a loose file, medians for
`id(api::create())` returning a public struct and `i32 + i32` changed from
19.82 and 23.20 ms to 0.42 and 0.40 ms after checking the actual declaration
path first. Two warmups, five measured hovers each. The negative case of
an inaccessible type still took 20.57 ms to rule out public re-exports.
Batch this fallback across name components. Do not infer authority from
a type's spelling.

Independent review replayed 33 focused assertions, 84 shared-owner
checks, alias and malformed cases, toggles, cancellation and retry.
An authored field header can still contain the private type text from
that declaration. Additional aggregate previews and inferred labels omit
inaccessible names. Focused tests passed for 31 analyzer library cases,
four protocol cases and three HIR cases. Both editor suites passed
(26 VS Code and 34 Zed tests, optional WASI build skipped), as did
structure, formatting, workspace Clippy and diff checks.

**LSP15 · Compound hints and local annotations (also LSP17).**
Use [identity-aware labels](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/inlay_hints.rs#L701-L778)
and [binding sites](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/inlay_hints/bind_pat.rs#L37-L94)
as references. Keep the type printer authoritative for punctuation (including
singleton tuples) and attach accessible nominal, generic, Self, projection
and verified native String/Range targets as it writes. Plain clients get the
same text. Visits respect half-open viewports. For source edits,
[annotations](../crates/kagari-analyzer/src/ide/annotations.rs) owns the
rule for simple whole bindings with an independently typed initializer.
Both refactors and hint resolve use the source renderer shared with trait
stubs. Resolving a printed label by text would be unsound. In the regression
for `Item`, changing a concrete local to the in-scope trait of the same name
passes `kg check` but changes dispatch from 7 to 42. Rendering
`crate::m::Item` preserves 7. Skip coercions, ambiguous names, new package
participation, unsafe punctuation/comment edits and uncertain parse capacity.
The conservative ancestor check can omit valid deeply nested edits.

Only negotiate lazy text edits on editable open files. Recheck query identity,
open lifetime, live versions, revision and write authority at resolve. Shared
owners must agree on edits independently of agreement on labels. No hint cache.
Zed 1.33.0 and VS Code 1.151.1 showed `first:`, `second:` and targets for
both components of `: (T, [Sample])`. Both applied Add then Remove type
annotation and restored the original text. Disabling parameter names in
VS Code retained the type. Inlay edit resolution was verified over LSP and
in memory. Neither host exercise established a double-click gesture.

Independent adversarial review repeated after fixes. On 45 valid programs,
87 additions and 31 removals applied separately and in groups passed
`kg check`. Checked dispatch with `kg run`. Also exercised 460 nesting
cases (216 editable), 16 Windows permission cases including case aliases,
11 punctuation cases, 18 altered payloads, shared roots, reopen, stale and
unnegotiated requests. Focused tests passed (14 library, 16 server, 3 Sema,
1 types, then 5 library and 3 server after the Host fix), as did fixture
format/check, structure, fmt, workspace Clippy and diff checks.

Same Windows dev setup as the preceding measurements, default lints, one
check thread and zero debounce. Fresh projects with 256/1,024/4,096
`val _pN = make()` point bindings in one function, two warmups and 20
samples each. One-viewport wire medians were 0.158/0.282/0.554 ms
(previously 0.129/0.210/0.312), p95 0.245/0.418/0.628 ms. All 4,096 hints
cost 99.19/106.93 ms median/p95 including transport, up from 64.42/69.79.
Resolving one edit cost 0.098/0.107 ms. All 60 immediate cancellations
returned RequestCancelled. Full-body responses remain costlier than a
viewport. These timings do not measure editor rendering.

**LSP15 · Diagnostics and semantic highlighting.** Compare the pinned
[unused marker](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/diagnostics.rs#L368),
[mutable and library checks](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/syntax_highlighting/highlight.rs#L650-L670)
and [modifier projection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/lsp/to_proto.rs#L905-L914).
Use the existing binding declaration, lint identity, resolved occurrence,
embedded file catalog and negotiated legend. Kagari separates a `var` slot
from a write and from mutations through that slot. No extra index or theme.
An unused name can have an effectful initializer. Attach the tag only to
the primary name of a qualifying in-process lint. A typed closure exposed a
wider HIR local span. Narrowing it at lowering also restored definition and
rename without a special-case edit.

Zed 1.33.0 with combined highlighting and VS Code 1.151.1 both returned
two unnecessary names, `defaultLibrary` for Option and `modification` for
the write in `var count = 0; count += 1; count`. Only VS Code requested
`mutable`, now registered and advertised by its adapter. Independent
red-team recheck passed 7 capability sets across 4 edits each, 4 shared
root cases, 12 unused names, installed/user lookalikes, full/range/delta
agreement and 16 typed closure navigation/rename sites. All four renamed
programs passed `kg check`. The review also reproduced a pre-existing OR
pattern rename defect on both builds. LSP17 must address that before using
rename for unused names. In `A(value) | B(value) => value`, omitting the
second binding leaves E0307. Check indexed physical-file selection in LSP18.
Editor unit tests passed (26 VS Code and 34 Zed, optional WASM build skipped).
Final focused tests passed (3 library, 5 server and 1 Sema), as did fixture
formatting, structure, workspace fmt and Clippy, and diff checks.

**LSP16 · Editing, formatting and activation.** Follow the host boundary
in rust-analyzer's [editor rules](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/editors/code/src/config.ts#L156-L227)
and the Zed 1.33 [pair and override configuration](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/language_core/src/language_config.rs)
and [syntax indentation](https://github.com/zed-industries/zed/blob/3b41dc26161f439597e42a189131869c46775d8c/crates/language/src/buffer.rs#L3542-L3616).
Use existing editor settings and syntax queries. No keystroke RPC.
Remove the redundant VS Code brace rule. Let the host split empty pairs
and handle simple trailing commas locally. Zed now splits empty pairs,
indents grouping and indexing, pairs quotes before punctuation and
continues doc comments without changing ordinary `////` lines into docs.
A string override disables comment continuation within multiline literals.
Zed moves an adjacent closer to its owning line after a nonempty list's
trailing comma. VS Code's pre-existing line-based doc rule can continue
a prefix inside a multiline string. Neither limitation warrants a second
parser in an extension.

Native controls used isolated Windows profiles with a workspace package
and a loose file, the preceding dev server over stdio, four spaces, full
auto-indent in VS Code, no format-on-save and external checks off.
Compared 22 initial and 17 boundary gestures in each host, including
nested arms, calls, comment-like strings and both quotes. Both editors
applied a selection ahead of a broken function and refused a selection
in the damage. FMT03 and the server's revision guard already own this.
VS Code 1.151.1 now retains only successfully started clients and releases
failed diagnostics. A single path correction after a missing binary restored
both workspace folders, imports, signature help and definitions. Development
and installed VSIX suites passed. With a new Zed 1.33.0 profile and no index,
grammar loading succeeded but both package and loose-file launches could
send no initialize request until a language-server restart. Naming the
server explicitly did not prevent this. Pre-indexing or opening after
activation worked. Correcting a missing binary after a failed restart
also worked. The extension cannot start itself before host registration.

Independent red review caught the four-slash regression. Final checks
covered 106 Zed grammar positions, 23 VS Code indentation cases, 12 client
lifecycle cases and stdio formatting (14 positive and idempotent, 70
refused, 16 lifecycle). Three focused server tests and the local structure,
fmt, Clippy and diff checks passed. Editor suites passed (26 VS Code, 34
Zed). Ran the optional WASM build separately using Windows WASI SDK 34.0.

**LSP17 · Binding identity (also LSP18).** The [rust-analyzer binding
lowerer](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/hir-def/src/expr_store/lower.rs#L2996-L3025)
and [source projection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/hir/src/lib.rs#L3377-L3388)
distinguish a local from its several written pattern sites. Keep Kagari's
separate HIR leaves. The query-local projection links later leaves to the
first branch's resolver identity and drops the temporary links after use.
Reject renames that also alter a shorthand field or introduce a sibling
collision. Before, renaming the first binding in `A(x) | B(x) => x` left
`B(x)` and caused E0307. Both native editors now applied all three edits
from the second branch. VS Code also selected the first declaration and
reported all three references.

Independent review also reproduced a silent change in behavior. After
renaming `use self::Flag::Up as ready`, an untouched `ready` in a pattern
became an unconditional binding. The program still compiled but returned
1 instead of 2 for `Down`. Use Sema's selected variant and HIR name site
even for a shorthand field. Navigation now shares the retained syntax
projection for constructor paths, patterns and assignment roots. The
explicit edit preserved 2. Decline dual-use shorthand and possible capture
of a new pattern name, including through a glob with an upstream shadow.
This conservative rule can withhold a safe rename with an unrelated
glob or a same-named plain `val` binding. A shared private alias uses each consumer's visibility.
Both root orders agreed on the two edits with a shared backend and refused
them with distinct providers.

A consumer was rescanning the module's occurrences for each possible
binding use. Map the declaration once per consumer module and use existing
file membership for the known file or lexical candidates. Same Windows
dev setup as LSP15, default features and lints, one check worker, zero
debounce and one fresh package per size. One function contains 256, 1,024
or 4,096 independent underscore-prefixed locals and the above final match.
After a clean publication and two warmups, 20 warm stdio requests per
method found the same three sites. Median/p95 milliseconds before and
after replacing the rescan in the otherwise OR-aware build were

| Locals | References before | References after | Rename before | Rename after |
| ---: | ---: | ---: | ---: | ---: |
| 256 | 1.15 / 1.31 | 0.83 / 0.94 | 1.58 / 1.73 | 1.28 / 1.40 |
| 1,024 | 7.70 / 7.88 | 2.57 / 2.86 | 9.75 / 11.70 | 4.36 / 4.71 |
| 4,096 | 102.80 / 141.87 | 12.28 / 13.06 | 111.92 / 128.86 | 21.08 / 23.93 |

The projection also avoids rebuilding the syntax sites. A follow-up
4,096-local sample under the same setup returned 9.02 / 10.59 ms for
references and 17.52 / 20.49 ms for rename. These are local observations,
not release latency bounds. Independent review checked nested OR bindings,
shadowing, glob and named re-exports, captures, shared files and writes.
Focused tests passed (25 library and five binary) including definition,
references, rename, alias provenance and protocol round trips. Shared
aliases round-tripped in both root orders. A manually requested rename in
malformed syntax may still reach only resolved sites. Unused-name actions
require lint evidence from valid bodies. Structure, formatting, workspace
Clippy and diff checks passed. Full workspace tests remain in CI.

**LSP17 · Local repairs.** The pinned rust-analyzer
[request handler](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/handlers/request.rs#L1498-L1600)
combines assists with compiler fixes and rechecks the file version on
resolve. Its [diagnostic adapter](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/diagnostics/flycheck_to_proto.rs#L599-L674)
receives underscore suggestions from rustc. Kagari has in-process lint
facts. A verified unused-name fix keeps writes, initializer effects and
every declaration site. It shares local rename admission, including
shorthand and shadowing checks. A single initialized name can change
from `var` to `val` with the lint's proof. For E0217, confirm the local,
every target and operand pair, and absence of capture even by an async
block. Reject a group, field, index, parameter or static. Keep the Allow
action separate. Both native editors applied all three kinds, with the
repair first in Zed. VS Code also updated both OR declarations. Ungrouped
edits preserve comments and line endings.

Resolving one action now carries only its own selector. Check it as part
of the existing stamp and recompute the corresponding plan in all owners.
With 192 unused locals the first implementation repeated the entire
diagnostic list in 193 deferred actions. Group bindings once per requested
module and drop the scratch with the request. A fresh spelling absent
from the document and module cannot collide with a local or import.
Otherwise preserve scope checks. On the Windows dev setup above, one
check worker, zero debounce, default features and lints, a fresh stdio
session after initial publication, request one site then the entire
function. For `val unusedN = 1;` the same 193 actions fell from 3,919,602
to 66,137 compact JSON result bytes. Single local samples before, after
selector reduction and after sharing bindings took 503, 156 and 12 ms
respectively. With 192 separate E0217s the same 192 offers fell from
3,605,075 to 65,723 bytes. For the 4,096-local rename case above, median
and p95 were 18.44 / 21.50 ms before sharing and 12.43 / 13.11 ms after.

Independent review applied 55 distinct edits and checked 27 execution
pairs. Results agreed, including writes and initializer effects. Broad and
single selections agreed on 21 unique edits on a mixed input. Both owner
orders, same-named inline modules, shadowed variants, parser recovery and
tampered or stale selectors were exercised. The test for the last empty
publication now waits by version, since the nonempty diagnostic helper
would skip the expected clear. With 192 functions taking `unused` and
an unrelated parameter called `_unused`, median broad request time over
five calls after one warmup fell from 34.22 to 10.25 ms by using the known
unqualified local sites. The control with `_other` took 9.06 and 9.64 ms.
Final focused tests passed (12 analyzer library, 23 binary including the
eight moved completion tests, 12 lint and one CLI). Formatting, structure,
workspace Clippy and diff checks passed. Broad CI coverage remains pending.

**LSP17 · Missing fields and match arms.** In the same rust-analyzer
revision, [field repairs](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-diagnostics/src/handlers/missing_fields.rs#L110-L176)
use typed locals and can construct defaults. The [match assist](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-assists/src/handlers/add_missing_match_arms.rs#L41-L137)
compares patterns and can emit editable Rust `todo!()` snippets. Kagari's
checker already supplies guarded and partial coverage. Reuse its uncovered
variants, checked constructor slots and the field and pattern facts shared
with completion. Append only. A local static can run its initializer, so
even a type match does not admit shorthand for it. Missing values use
plain, deliberately unresolved `__todo` expressions in versioned edits
with explicit titles. Reject a bound placeholder, unknown or duplicate
fields, unreadable paths and insufficient parser headroom. Filling values
can be required before generic inference or arm type checks succeed.

In real Zed and VS Code, two E0222s on `S {}` offered one action. With
matching arguments it produced `S { a, b }`. Removing `b` changed the
title and produced `S { a, b: __todo }`. A partial match kept its first
arm and appended tuple and named variants in order. VS Code reported a
clean document after the placeholders were filled. A single literal
with 512 missing labels returned one deferred action. Broad selections
over 192 literals or matches returned 192 actions each and resolved a
single target from its own selector.

Independent stdio review exercised 123 inputs, including 116 triggering
cases and 95 applied repairs. The once-only field and partial OR-pattern
execution controls returned 24 and 21. Five shared-owner controls,
capability fallbacks and stale resolve after undo were checked.
Review found that a re-export as `Signal` through a private module worked
in completion but produced no repair. A glob and a closed type alias had
the same problem. Confirm visible spellings in the consuming module and
share completion's check for the exact alias application. All three now
insert `Signal::Done`. Zed applied the same repair through `Event::B`.
The alias review repeated 22 targeted cases and 29 regressions. A
qualified re-export alone, with neither a visible short name nor an
accessible declaration path, may still have no offer in either feature.
The fixture passed format and check. Focused tests passed (18 analyzer
library and 21 binary), as did formatting, structure, workspace Clippy
and diff checks. Full
workspace tests remain with CI.

**LSP18 · File structure.** The pinned rust-analyzer
[outline](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/file_structure.rs#L84-L163)
keeps details separate from declaration names. Its
[grouping](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/folding_ranges.rs#L336-L392)
checks visibility and adjacency. Kagari uses the same syntax boundary,
excluding missing terminators and damaged imports. The lexical index
and code lenses skip details. A method on `Shape<i32>` displayed
`fn<U>(self, value: U) -> U` in VS Code, with selection on the actual
target, even after a supplementary character and comments.

Independent review and a separate VS Code check found that grouping
`use a;` with `use b; fn visible() {}` hid the function. Follow the
[protocol projection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/lsp/to_proto.rs#L957-L982)
for clients requesting only lines. Keep an occupied suffix visible and
drop an empty result. VS Code now leaves the function visible and folds
ordinary imports. Zed's character-based negotiation retains exact ranges.
The review compared 282 import cases and 1,187 outline inputs, including
damaged syntax and UTF-16. Selection text and nesting agreed on 12,008
symbols. In 1,644 dual-capability cases, line projection merged 273
redundant pairs without dropping distinct nested ranges. A match arm and
its block now give one line fold and two precise folds. Focused tests
passed (nine library and five binary), along with
formatting, structure, workspace Clippy and diff checks. The malformed
import fixture intentionally preserves recovery input. CI remains pending.

**LSP18 · Library references and hierarchy identity.** The pinned
[rust-analyzer URL adapter](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/rust-analyzer/src/global_state.rs#L977-L1003)
looks up a VFS path. Kagari already validates and normalizes file URIs
at open. A VS Code round trip changed `c:` to `c%3A`, so raw comparison
lost all callers. Use the same source keys during hierarchy replay and
keep selection, revision and declaration identity checks. The label comes
from existing package owners or the embedded catalog. Only code actions
copy document versions. Preparing a hierarchy needs the graph and the
selected owners.

The physical workspace excludes embedded sources. Starting references
at a library declaration used to return no results, even after jumping
there from a project use. Read that declaration in the retained owner
view. Keep project uses, edits and permissions in the existing workspace
model. VS Code followed `len` into `std::collections::sequence::vec`,
showed both project references and callers and navigated back to the
original cursor. Independent checks covered six library targets, cached
and virtual URIs, alias rename, close and reopen and shared dependencies
in both root orders. All 40 equivalent hierarchy URIs now worked (36
previous misses). All 72 distinct or invalid URIs and eight stale items
were rejected. Eight focused library and 14 distinct binary tests passed
with formatting, structure, workspace Clippy and diff checks. CI remains
pending.

**LSP18 · Qualified workspace search.** The pinned rust-analyzer
[symbol search](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-db/src/symbol_index.rs#L224-L288)
restricts a path to modules and separates library indexes. Kagari also
returns declarations during recovery with semantic builds held. Use
actual package membership, dependency aliases and module bindings from
discovery plus the existing outline. Keep private entries. Do not expand
imports or arbitrary re-export routes in this syntax query. Verify
identity before acting on references or edits. Index only selected
immutable library outlines on demand. The first version matched
`rmenu` to a distant `VecDeque` impl. Require a prefix for unqualified
library names. Keep subsequences in project files.

Review found that `ToolKit` and `toolkit` differed and two unrelated
`impl Item` receivers lost their qualifiers. Match all equivalent alias
bindings and preserve the authored receiver path including relative
prefixes. The independent rerun exercised 308 requests including shared
owners, changed manifests, restricted profiles, UTF-16 and the 200-slot
boundary. VS Code selected the right method by qualified path. Its command
reordered the broad `len` response even though the two project items
arrived first. The receiver fixture passed format and check. The combined
focused set passed (three library and thirteen binary tests), as did
formatting, structure, workspace Clippy and diff checks. CI is pending.

Using the machine and toolchain below, optimized dev, default features,
default build parallelism, one check thread and zero debounce, two warmups
then 20 stdio samples on the 1,500-file workload gave warm p95 1.39 ms
for `p05::part_092::acu` (one result), 1.84 ms for `part_092::` (12),
and 8.75 ms for `len` (21 including libraries). `accumulate` returned 200
before and after, with p95 3.41 and 4.20 ms. Disk caches were uncontrolled.
Excluded generation, compilation, startup and editor display.

**LSP18 · Call and type targets.** Follow the pinned rust-analyzer
[call hierarchy](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/call_hierarchy.rs#L32-L131)
and [type selection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/goto_type_definition.rs#L81-L105).
Kagari uses checked static call targets, full caller ranges, the selected
body's typed sites and the existing nominal identities. A nested argument
in `choose(f, aliased)(42)` used to jump to `Fn::call`. Restricting
callee selection to an authored name preserves the argument's identity
without losing the outer call. A binding or pattern used to inherit the
return type of an enclosing block. Type hierarchy and type definition now
share the checked name, including incomplete nested signatures, field
substitution and a type alias in `Alias::make()`.

VS Code 1.151.1 resolved five type sites to Data, then Data to Parent,
and returned the inner and outer call with their exact ranges. Zed 1.33.0
advertised call hierarchy, with no type hierarchy capability in the trace.
Independent review found and verified the alias, missing-body and unrelated
block cases. Rechecks covered 239 targeted assertions, 110 extra name and
field checks, 943 requests across 16 versions, 60 immediate cancellations
and 900 call sites in both directions after cancellation. Named variant
labels without field declarations return no target. The separate stdio
suite passed 244 requests across reexports, shared roots, inline modules,
library tabs and UTF-16 positions. Focused tests passed (54 library, six
server and five type tests), as did fixture formatting and checking both
packages. Structure, workspace fmt and Clippy and diff checks passed.

**LSP18 · Concrete implementations.** Compare rust-analyzer's
[Go to Implementation](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide/src/goto_implementation.rs#L56-L81)
and [lookup by outer constructor](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/hir/src/lib.rs#L3857-L3905).
Kagari already indexes declared trait receivers. Use that bucket for
implementations and parents. Inherent headers can be empty, have only a
constant or name an alias defined in another package. Neither the method
index nor a name posting covers these. Check the typed headers without
adding a second index. Selecting a declaration previously built every
occurrence in the cursor module. A focused test verifies the module
remains unchecked after implementation lookup on a header.

Zed 1.33.0 and VS Code 1.151.1 both returned five destinations through
the import and through `Id<Light>`, including the derive, empty block
and constant-only block. Independent review found the applied identity
alias and shared local alias initially had no results. Both were corrected.
Across four packages all 26 nonempty results among 437 old positions
were preserved. Additional controls covered 48 shared positions, 20 edits,
stale hierarchy items and an Option source before and after opening it.
After 45 cancellations the stress case returned 601 implementations
and 600 direct parents. The independent stdio controls also passed
15 cursor checks in each of four workspace configurations and 32 edit
checks. Three Sema, ten library and nine server tests passed, as did
fixture formatting and checks of the receiver and shared packages, structure, workspace
fmt and Clippy and diff checks.

**LSP18 · Physical file selection.** Compare rust-analyzer's
[file-to-module selection](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/hir/src/semantics/source_to_def.rs#L196-L231).
Its per-query map covers multiple crates and macro inclusions. Kagari's
retained project already indexes inline modules by physical origin.
Borrow it directly, checking the exact requested module before entering
nested ranges. An independently supplied extent has an origin but can
lack a physical parent. Keep that distinction in both bulk and cursor
queries. Reuse the same index for inlay hints, tokens, highlights and
organizing imports. No new cache.

On the Windows setup below, workspace dev profile, default features and
parallelism, a single-threaded in-process probe created 16/300/3,000
physical files with one extra pair of nested modules in the first file.
Check each selected module, then alternate root, child and nested offsets
500 times per batch. Exclude preparation, warm twice and take 20 mean
nanoseconds per lookup samples with opaque inputs and outputs. Median
140/2,838/55,144 ns became 96/121/159 ns. Repeat medians were
141/2,417/68,448 and 96/127/158 ns. This measures only cursor routing.

Independent review verified the standalone extent, compared 763 requests
on each build across edits and tested 54 cancellations. All recovered
answers agreed, including 271 highlights, 90 import edits and 180 hints.
Five Sema, eleven library and sixteen server tests passed, as did structure,
workspace formatting, Clippy and diff checks.

**LSP18 · Rename through imports.** Final cross-review found two silent
captures in rename and a related auto-import issue. Keep them within
the existing edit admission work. Compare rust-analyzer's
[local conflict annotations](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-db/src/rename.rs#L684-L694).
Kagari rejects unsafe multi-file edits before publication. In the
[reproduction](../crates/kagari-analyzer/tests/fixtures/lsp/refactor/rename-imports.kgr),
add `fn main() -> i32 { consumer::get() }` and run the package.
Renaming `first` to `second` previously changed the exit code from 12
to 11 without an error. Renaming the original `exposed` to `occupied`
instead produced E0106 in a separate file containing only two globs.
Renaming it to `Reserved` changed 12 to 13. The existing type import
`Reserved as second` gained a value under the same alias.

Follow actual edited unaliased leaves and resolved glob targets through
the existing reverse reader index. Check destination bindings and bare
variant patterns at those scopes, including a facade hiding the old name.
Preserve unchanged explicit aliases. Drop the extra body search for the
replacement variant spelling. No resolver replay or persistent index.
Check the visible receiver's variants, methods and constants using the
same Sema buckets as member selection. A tuple variant taking a method's
name changed `Flag::second(0)` from a call to a constructor (exit 42 to
0). The reverse collision of an inherent constant with a variant raised
E0229. Withhold the edit for an unresolved associated owner.

The independent reviewer reproduced the old failures and confirmed
both directions, including qualified and aliased imports and two package
orders. Eight accepted constant/variant edits preserved exact text,
diagnostics and targets. Two Sema, nine library and three protocol
tests passed, as did 244 additional stdio requests, fixture checks,
structure, workspace formatting, Clippy and diff checks.

**LSP18 · Type parameter capture.** Compare rust-analyzer's
[rename visitor](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/hir/src/semantics.rs#L784-L813).
It starts at the owning expression for a local. Kagari also needs
header sites. In `fn wrap<T>(a: User) -> User { a }`, renaming
`User` to `T` silently retargeted both types to the parameter. A
sibling binder or `i32` can produce similar captures. Follow
[type lookup](../crates/kagari-sema/src/typeck/ty.rs) for unqualified
paths and share generic ownership with completion. During the existing
shorthand walk, check the proposed name only inside scopes containing an
edit. Keep explicit paths and named local function boundaries. Index a
parameter list lazily on first lookup within that syntax traversal, then
release it on leaving its owner. Reuse that projection for navigation.
Confirm a candidate head of `P::member` using the selected operation.
This covers associated types normalized by equalities, static trait
calls and constants. In the opposite direction, renaming `Y` to `T`
silently redirected `Y::LIMIT` from 10 to the bound's value of 3. Decline
potential captures, even if an inherent method could still resolve.

The independent review checked 213 cursor positions in 67 scenarios
including same-named modules, projections, closures and shadowing.
Of 142 additional renames, 100 succeeded, 38 unsafe rewrites and four
potentially safe inherent method cases were declined. Structure, workspace
formatting, Clippy and diff checks passed. The focused completion and
reference suite (47 passed, one failure) exposed a separate regression.

**LSP18 · Local static completion follow-up.** Reproduce with
`cargo test --locked -p kagari-analyzer --lib recovered_scopes_keep_the_declaration_visible_before_the_edit`.
In `static val foo:i32 = $0 0;`, LSP18's nested signature isolation at
`b84f11346` classified the `=` anchor as part of a header, so completion
lost `foo`. Keep the header through the explicit type. Within the item,
choose the static initializer after the type even when lowering omits
outer parentheses or has no expression yet. Its existing capture barrier
excludes outer parameters. The following statement still belongs to its
original scope.

The previously failing recovery test now passes, including a missing
expression at EOF. Independent review recovered eleven missing completion
sites. All 294 navigation and hover comparisons agreed, with another
368 boundary checks. Two missing-type inputs retained their existing
E0050 behavior. Four library and four protocol tests passed. Structure,
workspace formatting, Clippy and diff checks passed.

**LSP18 · Auto-import and pattern capture.** The final cross-review
reproduced a silent change in an untouched `match`. With an alias
`pub use self::Flag::Active as _active`, accepting a completion or fix
for `_active` could make `_active if c` stop matching `Idle`. Both edits
resolved the original error. Importing a same-named type also brings
the variant into scope. A child reading its parent through a glob sees
the change even for a private import.

Share [the glob traversal](../crates/kagari-analyzer/src/ide/imports/conflicts.rs)
with rename. Check downstream names in both namespaces and the
affected lowered patterns for variants. Reuse them within one query.
Keep the existing qualified replacement and verify its resolution.
Avoid a second semantic pass or a persistent index.

Before the change the new regression inserted a `use` at byte 219
instead of qualifying the failing reference. After both type and value
edits the file checks clean and definition still selects the local
pattern. The explicit-import control still gets a named import.
Twenty stdio cases used an independent error as a publication witness.
The independent comparison found 36 silent changes and six new E0106
errors in 112 prior edits. All 112 now preserve meaning. Eighteen use
a qualified spelling conservatively, including when a stronger child
binding hides the glob. Another 48 visibility cases passed. A paired
replay of 112 renames preserved the same 76 edits, 28 protected sites
and eight conservative refusals. All 244 navigation and rename probes and the
17 library and 18 protocol tests passed. Structure, workspace formatting,
Clippy and diff checks passed.

**LSP15 · Applied hover visibility.** The final release run of
`crates/kagari-analyzer/benches/lsp_scale/run.py --files 1500` at
`8a30c9a10` stopped on its public-function hover oracle. Replacing the
authored header with a checked label lost `pub` in `scale_target`, even
though the types and the definition were correct. Keep the declaration's
visibility from the same [syntax visit](../crates/kagari-analyzer/src/ide/hover/authored.rs)
and prefix only the applied hover. A signature-help label still begins
with `fn`. Preserve private-type redaction and the checked return type.

The unchanged scale oracle passed on the 36-file control. The two
existing hover fixtures check public free functions and scoped inherent
methods. Independent comparison restored visibility at 21 sites and
kept eight others unchanged, including tuple variants. All 25 signature
controls agreed. Eleven library and three binary tests, fixture format
and check, workspace formatting, structure, Clippy and diff checks passed.
The rebuilt release passed the original 300k-line workload and its
unchanged hover and signature oracles. The 500-file rotation and
three private/shared owner orders passed as well.

**LSP14 · Nested pattern bindings.** Completing `am` in
`val (amount, Fixed { am }) = pair` inserted a second binding and caused
`E0307`. Reuse the selected body's pattern sites for the constructor
and names in the outer pattern. The nearest shared syntax ancestor
distinguishes siblings from separate alternatives. Offer `amount: _`
for a sibling conflict, but keep the matching shorthand on either side
of `|`. A field with an existing colon only needs the label. This extends
the pattern context comparison above without a second resolver or index.

Four library and eight protocol tests, fixture check and format, structure,
workspace formatting, Clippy and diff checks passed. Independent replay
found 211 correct completions in 212 cases (71 before) and 45 correct
definition targets after insertion (17 before). A missing label just
before a colon remains outside the recovered struct pattern in both
builds. Track this separately from binding selection.

**LSP13 · Callable components and argument slots.** In
`val pair: (bool, fn(i32) -> i32) = (true, ide)`, accepting `identity`
used to call it and introduce a type error. Walk up to a checked destination
and project back through direct tuple and array elements, closure results
and async blocks. An explicit return selects its nearest callable, as in
rust-analyzer's [expected-type query](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-completion/src/context/analysis.rs#L823-L846).
Reuse Sema's `Future` identity check for async results. Receivers, repeat
counts, missing contracts and mismatched types cannot inherit the result.
Do not keep the outer parameter name for an inner component.

[Syntax](../crates/kagari-syntax/src/ast/access/expr.rs) looks up slots
in parser-ordered separators, including recovery anchors. Both signature
help and argument completion use this lookup. Remove the analyzer's
token materialization and second argument scan. When a comma is missing
immediately after the edited word, its start still identifies the
argument being replaced. The next insertion position can already belong
to the next argument.

The selected Sema callable suite initially failed at `callable.rs:425`.
Since `f31bf05df`, `stop()` has an applied signature but `consume(stop())`
retains only its selected declaration. Verify the declared parameter and
result, both diverging expressions, the inner application and the missing
outer application. Signature help still exposes the named parameters.
No change to executable calls. Independent review confirmed the distinction.

The focused set passed 12 syntax, eight Sema, 45 analyzer and 15
protocol tests, plus structure, workspace formatting, Clippy and diff
checks. Independent replay checked 172 protocol observations including
async identities, UTF-16, empty receivers and adjacent arguments. A
dangling path segment can still discard the containing expression. Check
its grammar owner separately from destination projection.

**LSP10 · Recovery inside value and pattern paths.** In
`pair(n::, x)`, losing the comma's parent caused completion to call a
function in a slot expecting its value. Follow the pinned rust-analyzer
[path parser](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/parser/src/grammar/paths.rs#L65-L80)
in letting the separator own a missing segment. Kagari preserves `::<`
and `::[` for applications and collections. Type and import grammar keep
their own suffix rules. Retain the original parse and its recovery points
through HIR, with no second parse or synthesized editable name.

In `Shelf::Shelf::` both written names are qualifiers. Resolve their
prefixes in order. A missing member after type arguments also occupies
a lookup slot. In `P { : a, b: x }`, keep the next label paired with its
own field. In `P { b: }`, the colon precludes shorthand. Replace the
synthetic pattern binding with a missing pattern. Preserve body identity
checks, coverage rejection, the compiler error and the checker's validity
diagnostic. At module presentation keep the parser range when the same
missing expression also has a zero-width checker error there.

Independent replay applied the completion and then renamed a local in 60
field and 51 path cases, including comments and CRLF. Same-name modules
and enums (28), import routes (12) and explicit generic qualifiers (24)
matched the corresponding complete paths after a red-team counterexample
caught an edit to the first `Shelf`. All 84 generic-case rename ranges
matched. The 26 syntax controls cover import groups, globs, collections,
type positions and applications. Recovered pattern slots also retain
their own anchors and distinct fingerprints. Malformed fixtures keep
their authored bytes.

The final focused set passed 50 syntax, five HIR, 23 Sema, four
compiler and 80 analyzer and protocol tests. Two selected Sema cases
also passed after strengthening the internal and presented error ranges.
In 39 edit snapshots the merge removed exactly 49 duplicate E0012 reports.
All other diagnostics retained their ranges. The 212 pattern and 26
qualified completion probes passed, alongside structure, formatting,
workspace Clippy and diff checks. Full-workspace tests remain in CI.

**LSP18 · Trait references and scalar range bounds.** Final independent
reviews broke valid programs by renaming `policy` in
`impl policy::Limit for Row`, an imported alias in a bound, and a constant
in `LOW..=START`. A trait path kept only its terminal span. The two range
endpoints had checked values but no navigation sites. Reuse the type
projection for the entire trait reference and the current module's
[range constant lookup](../crates/kagari-sema/src/resolver/resolved.rs)
for both checking and navigation. Preserve the left and right positions
and import routes, including an alias for a local constant. A parameter
called `LOW` still owns ordinary reads. This requires no second parse,
new persistent reference table or change to the scalar rules.

The pinned rust-analyzer [rename implementation](https://github.com/rust-lang/rust-analyzer/blob/35f0e07db01539ecb07d1e486982d025a309521f/crates/ide-db/src/rename.rs#L395-L408)
maps an implementation member to its trait declaration before collecting
usages. Kagari cannot yet coordinate the contract with all implementing
items, equalities and projections. Decline preparation and rename for
associated types and trait constants. Preserve independent inherent
constant edits and the existing method policy.

The two reviewers exchanged and reproduced the counterexamples. On the
patched server 78 valid positions had the expected edits and references,
34 applied edits kept the program clean and eight contract positions
declined both requests. Five damaged range patterns retained their
previous errors. The [fixture](../crates/kagari-analyzer/tests/fixtures/lsp/refactor/rename-paths.kgr)
distinguishes the bound from the parameter and the alias from its target.
The fixture format check, 16 analyzer library, four protocol and three
Sema tests, structure, workspace formatting, Clippy and diff checks passed.
The full test and platform matrices remain with CI.

## Measurement baseline

On Windows 10, i7-10700F (16 logical processors), rustc 1.100.1 MSVC,
release Fat LTO with default features and parallelism, the 1,500-file
[scale workload](frontend-benchmarks.md) opened a fresh server with one
check thread and zero debounce. Disk caches were uncontrolled. After two
warmups per method, 20 samples gave p95 completion 21.68 ms, hover 1.88 ms,
definition 1.54 ms and signature help 1.45 ms. Broken edit to diagnostic
was 21.63 ms. First open to publication was 513 ms after initial discovery.
Compilation and generation are excluded.

The original runner stopped at the first edit because the 302-document
probe context touched only two parse cache entries. The baseline used the
cold context count, checked the edited package and revision and retained
the independent answer oracles. [Sema](../crates/kagari-sema/src/db/edits.rs)
can skip unchanged documents. The LSP12 runner now reports both quantities.

The LSP12 release run on this same setup and workload (build 192 s,
excluded) measured 17.14 ms completion, 1.24 ms hover, 1.33 ms definition,
1.29 ms signature help and 17.10 ms broken-edit publication at p95.
First-open publication took 505 ms, peak process working set was 407 MiB
and repair confirmation p95 was at most 17.32 ms in the runner. All 80
measured navigation edits preserved 302 projected inputs with one cache
miss each, zero disk probes and zero full discoveries. The separate
500-file rotation covered two passes over twelve packages with no misses
for untouched files. Six clean-to-broken transitions of a shared file
published the error first, including when the healthy owner answered first.
These are individual runs, with no attribution of timing changes to caching.

## Acceptance and limits

1. **Cold start.** Open a fresh package and a loose file separately. Record
   editor and analyzer versions, binary path, workspace root, initialization
   options, negotiated capabilities, first request and reply. Check failure
   reporting for a missing executable and recovery after restart. Distinguish
   no activation, no request, an empty response and client filtering.
2. **Warm edit.** Run both sequences above. Record displayed choices,
   caret and diagnostic versions. Try explicit invocation first. Repeat
   with automatic suggestions and signature help enabled, recording host
   settings and delay. [Server triggers](../crates/kagari-analyzer/src/handlers/lifecycle.rs)
   cover `.` and `:` for completion, `(` and `,` for signatures. Letters,
   deletion, snippet acceptance and `)` depend on host behavior. The
   140 ms interval reproduces publications only. Replay rapid edits,
   backspace and save. Compare fresh and warm answers after repair.
   The [Zed probe](../editors/zed/README.md#isolated-native-editor-smoke)
   checks zero-argument acceptance and F12 separately. Use it and the
   [VS Code harness](../editors/tests/vscode-host/README.md) as controls.
   Exercise uncovered gestures in the hosts. Ship settings alongside each
   supported adapter and document unsupported capabilities.
3. **Scale.** Use [existing workloads](frontend-benchmarks.md) and the
   [warm p95 targets](lsp-architecture-design.md#performance-targets-illustrative-budgets-for-a-300k-loc-warm-session).
   Separate ingestion, queue and shared preparation wait, query, publication
   and client display. Compare a private edit and a shared file, recording
   cancellations and stale drops. The [compiler pipeline work](implementation-roadmap.md#compiler-pipeline-audit-and-remediation)
   owns repeated preparation and overlapping checks. Confirm clean completion
   through [current analysis](../crates/kagari-analyzer/benches/lsp_scale/run.py)
   even when an empty publication arrives early. Record environment,
   features, parallelism, workload and cache state.

Use the [test layers](lsp-architecture-design.md#7-testing--verification-architecture-four-layer-pyramid)
and [fixture rules](testing.md). Strengthen existing focused scenarios.
Keep scope, ranking and edit oracles in the library. Use memory transport
for notification order, stale or altered resolve data, negotiated fallbacks,
shared contexts, cancellation and UTF-16 boundaries. Sample real stdio and
host interactions for the risks above. Example focused filters are

```text
cargo test --locked -p kagari-analyzer --lib ide::completion
cargo test --locked -p kagari-analyzer --bin kagari-analyzer handlers::completion
cargo test --locked -p kagari-analyzer --bin kagari-analyzer tests::protocol_checks
```

Follow [local acceptance](../AGENTS.md) at implementation checkpoints.
Full workspace tests and exhaustive platform matrices remain CI-only.
Repeat the release controls after the last recovery change and transfer
the results to the performance baseline and editor guide at closure.
