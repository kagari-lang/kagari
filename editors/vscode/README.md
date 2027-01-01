# Kagari for VS Code

The Kagari extension provides syntax highlighting, editing and language server
features for `.kgr` files. The language ID is `kagari` and the TextMate scope is
`source.kagari`. Install the VSIX matching your **extension host** OS and CPU with
**Extensions: Install from VSIX...**, then open a `.kgr` file in a trusted workspace.
The package includes the native analyzer. No separate Rust, Node, PATH setup or
first-run download is required. For remote development, match the remote host.

## Develop and install locally

Use Node 22.12 or newer and the pinned tools installed from the parent `editors/`
package (`npm ci` there). From `editors/`, run the syntax/configuration tests and
package the extension.

```sh
npm --workspace kagari-language test
npm run package:vscode
```

Packaging builds the native release analyzer with Cargo and bundles it alongside
the client. For example, to install the Windows x64 build:

```sh
code --install-extension ../target/editors/kagari-language-0.1.0-win32-x64.vsix
```

An explicit **Kagari › Server: Path** overrides the bundled executable. A client-only
development build without the binary looks for `kagari-analyzer` on PATH. Analyzer
launch and configured external checks require a trusted workspace.

For an Extension Development Host, run the following from the repository root.

```sh
node editors/scripts/package-vscode.mjs --build-only
code --new-window --extensionDevelopmentPath=editors/vscode examples/syntax/string-interpolation.kgr
```

The minimum engine is VS Code 1.142.0. See the
[host acceptance guide](../tests/vscode-host/README.md) for the isolated installed
VSIX test, including real definitions and quote pairing.

## File icons

Run **Preferences: File Icon Theme** and choose **Kagari** for the source
flame (`.kgr`), package hexagon (`.kbc`) and application tile (`.kapp`).
The flame switches between deep orange and bright gold with the VS Code
color theme. Selecting **Kagari** replaces the active file icon theme.
Other themes can also display the source flame if they use VS Code's
language icons. Installing the extension leaves the current theme selected.

## Type annotations

Use **Refactor...** on a `val` or `var` name to add or remove its type when
inference is independent of that annotation. With editor inlay hints enabled,
hover a type component for its navigation target. A hint may stay readable
even when the analyzer cannot safely insert the type.

## Quick fixes and navigation

Open **Quick Fix** on an incomplete constructor or match to fill missing
fields or add uncovered arms. The analyzer uses a matching local when
possible. Actions marked **with TODOs** insert `__todo` where you need to
supply a value. Replace each placeholder to finish the edit. Fixes for
unused bindings preserve the initializer.

Use **Go to Implementation** on a type or its alias for the written
blocks and derive sites. **Show Type Hierarchy** follows a binding's
inferred type. For workspace symbol search, try `Item::len` or a longer
path such as `my_app::model::Item::len`. The qualifier follows declaration
paths and written implementation receivers. A re-export can have a
different path. Search for the last name alone if needed.

## Semantic highlighting

Themes can style `*.mutable:kagari` for names declared with `var`,
`*.modification:kagari` for writes and `*.defaultLibrary:kagari` for
bundled library symbols. Unused diagnostics mark just the name. Rendering
depends on the theme and the editor's semantic highlighting and unused
code settings.

## Language server settings

| Setting | Behavior |
| --- | --- |
| `kagari.server.path` | Override the executable on the extension host. Empty selects the bundled analyzer. |
| `kagari.server.debugTcpAddress` | Attach to a running loopback analyzer, for example `127.0.0.1:9257`. |
| `kagari.server.trace` | `off`, `stderr` in the **Kagari Language Server** output, or an absolute trace file path. |
| `kagari.lint.enabled` | Toggle open-file lint diagnostics. |
| `kagari.completion.callableSnippets` | `addParentheses` adds parentheses and one tab stop for a nonempty argument list. `fillArguments` inserts a tab stop per argument, using declared names where available. `none` inserts the name alone. |
| `kagari.completion.postfix.enable` | On by default. Accept `.if` on a Boolean statement such as `ready.if;` to wrap `ready` in an `if` block with the cursor inside. Setting `callableSnippets` to `none` does not disable this snippet. |
| `kagari.format.maxWidth` | Override the formatter's target line width from 20 to 1000 columns. Reset the setting to use the project's width. |
| `kagari.inlayHints.*` | Independently toggle call argument names and the types of local bindings, closure parameters and chained expressions. |
| `kagari.codeLens.references`, `kagari.codeLens.implementations` | Enable reference or implementation counts, each off by default. |
| `kagari.codeLens.runnables` | Enable Run, Debug and Run Tests links. Off by default. |
| `kagari.debug.kgPath` | Absolute path to the `kg` executable for these links and the debugger. Empty selects `kg` on PATH. |
| `kagari.checkOnSave.*` | Choose the in-process checker, a configured external command, or disabled checks. |

After a failed launch, check **Kagari Language Server** in Output and
correct `kagari.server.path`. The extension starts a fresh client on that
change. The same window can stay open.

Accepting a call with argument placeholders opens parameter hints when
`editor.parameterHints.enabled` is on. Existing calls, imports and known
function-value positions keep the bare name. This includes a callback in
a typed tuple, array or closure result. If the destination is unknown, the
server can still offer a call.

For TCP debugging, start the analyzer with
`kagari-analyzer --listen 127.0.0.1:9257` and set `kagari.server.debugTcpAddress`
in VS Code. Set transport tracing on the listener process for this mode. Clear
the address to return to stdio launch. All open workspace folders belong to one
server session.

Use **Kagari: Refresh Host Declarations** after externally exporting declarations
or **Kagari: Check Workspace** to start a check. Selecting a CodeLens count opens
the editor's location peek view.

Runnable links require a separately installed `kg`. Save the active `.kgr`
file before clicking. **Run** starts the standalone file or selects the root's
package with `--manifest-path` and `-p`. **Run Tests** runs the entire selected
package, not a substring match on one test. Package links require the manifest
and source in the trusted workspace folder. Both actions use process tasks,
not shell commands. **Debug** is for standalone files only and uses the Kagari
debug adapter (`kg` built with `debug-server`), not the analyzer connection.

With one cursor or selection, use **Kagari: Join Lines**, **Kagari: Move Item Up**
or **Kagari: Move Item Down** from the Command Palette. Item moves exchange
adjacent declarations, not arbitrary lines. Each accepted change is one undo
step. A reply for an older document, selection or analyzer connection is ignored.

With `editor.formatOnType` enabled, the analyzer can format complete fragments
when you type `;` or `}`. Enter stays with VS Code's language configuration.

**Format Document** and **Format Selection** use the analyzer. The project
`[format]` section in `Kagari.tools.toml` supplies formatting defaults. VS Code
passes the active editor's indentation style and tab size with each request.
A selection inside a complete top-level item before a broken sibling
can format the whole item. A selection spanning the damage gets no edit.

Enter inside empty `()`, `[]` or `{}` leaves an indented line between
the delimiters. At the end of a simple call or array, Enter after a
trailing comma can also move the closer to its own line. Enter continues
`///` and `//!` documentation comments. This last rule is line-based and
can also insert a prefix on a matching line inside a multiline string.

## Scope and maintenance

Nested block/doc comments use recursive contexts. Cooked and raw Strings retain
physical LF/CRLF across lines; only the matching quote/hash delimiter ends them.
Raw strings use 0..255 hashes and do not interpret escapes or interpolation.
Cooked holes are exactly `{name}` or `{name:?}`; malformed holes are marked
invalid instead of entering an arbitrary code context. Unicode/ASCII escapes,
continuations and doubled braces stay string text. The compiler validates decoded
Unicode scalars and standalone CR. Byte characters (`b'A'`), byte strings
(`b"..."`) and raw byte strings (`br#"..."#`) have dedicated string scopes.
Direct non-ASCII contents and Unicode escapes in cooked bytes are marked invalid;
byte hexadecimal escapes accept x00..xFF. Byte braces never start holes and raw
byte backslashes stay literal. The old `f` prefix is not accepted.

The grammar uses theme scopes, not fixed colors. Cooked text segments, rather
than their enclosing context, carry string scopes so identifier colors do not
inherit the outer string. Declaration names and simple explicit type positions
are contextual captures; comments/newlines between declaration tokens may prevent
those captures. TextMate scopes `host` and `value` as modifiers only when
`struct` follows on the same line, allowing intervening whitespace and nested
block comments.
Arbitrary capitalized identifiers, constructors, generic arguments,
parameter types and generic/comparison angle brackets are not semantically resolved.
Binding patterns reuse lexical identifier, separator, operator and recursive brace
scopes: `val`/`var` destructuring, grouped/nested alternatives, renamed/shorthand
fields, and `..` in named or positional patterns need no pattern parser. Named
fields allow a final rest; tuples and positional variants also allow a prefix
or middle rest, as in `(first, .., last)`. Slice patterns are not supported.
Pattern names remain variables, not guessed types or constructors. The highlighter
does not enforce rest placement, arity or the declaration's top-level alternative
restriction; those belong to the language parser and checker.

`///` and `/** ... */` receive documentation comment presentation, not additional
language semantics. Unsupported Rust strings/lifetimes/keywords are not added.

Tests live in `../tests/vscode/` and run with native `node --test`, actual
`vscode-textmate` and Oniguruma. They assert scopes, encoded token categories,
string-theme isolation and incremental versus fresh rule stacks, reading selected
repository examples directly. `tokenize.mjs` exports `async tokenize(text)` for
shared adapter contracts: `{start, end, scopes, type}` spans use UTF-16 offsets;
`type` is `code`, `string` or `comment`. LF separators are omitted from spans (CR is
retained for CRLF), and no synthetic TextMate newline token escapes into the result.
The VSIX includes the bundled language client and its license notices. Tests and
build tooling stay in the source tree.

Licensed under MIT OR Apache-2.0; license texts are included in the VSIX.
