# <picture><source media="(prefers-color-scheme: dark)" srcset="../../assets/brand/mark-dark.svg"><img src="../../assets/brand/mark.svg" width="36" alt=""></picture> Kagari support for Zed

This extension registers Kagari syntax and launches `kagari-analyzer` over stdio.
Zed's built-in commands use the server for diagnostics, navigation, formatting
and code actions. The configuration and queries live in
[languages/kagari](languages/kagari/), and the launcher lives in [src](src/).

To install a distributed ZIP, follow [INSTALL.txt](INSTALL.txt). Both the
extension and the native language server are included. The prerequisites below
are for building from source only.

## Prerequisites

Use the parent npm workspace's pinned Node dependencies and generated **ABI 15**
parser. Native capture tests need Python and a C/C++ toolchain (VS 2022 on Windows).
The reproducible grammar build uses **WASI SDK 34.0** and the Rust launcher builds
for `wasm32-wasip2`. Install the target with `rustup target add wasm32-wasip2`.

For a development extension without a bundled server, build the analyzer with
`cargo build --locked --release -p kagari-analyzer`. Put the resulting
`kagari-analyzer` on the PATH visible to Zed or use its language server settings.
An explicit path takes precedence over the bundled server, then worktree PATH. Zed passes
arguments and environment variables directly to the executable.

If a file opened during extension indexing has syntax colors but no
completion or navigation, run **Editor: Restart Language Server** after
indexing finishes. In a fresh Zed 1.33 profile a file can open before the
server is started. For a launch failure, check the executable path in
Zed's log, correct it and restart the server if needed.

```json
{
  "lsp": {
    "kagari-analyzer": {
      "binary": { "path": "/absolute/path/to/kagari-analyzer" },
      "settings": {
        "checkOnSave": { "mode": "off" },
        "completion": {
          "callableSnippets": "none",
          "postfix": { "enable": false }
        }
      }
    }
  }
}
```

The default `addParentheses` adds parentheses and a single tab stop for a
nonempty argument list. Use `fillArguments` for one tab stop per argument,
with parameter names where available. Use `none` to insert only the name.
Switch modes in a running session. Function values and tuple variants
also support call insertion. An existing `(` suppresses the added call.
If automatic signature help ran before an auto-import was applied, use
**Show Signature Help** inside the completed call.

Postfix snippets are enabled by default. For a Boolean `ready`, accept the
`if` suggestion at `ready.if;` to create an `if ready` block with the cursor
inside. The example above disables postfix snippets independently of call
insertion. Set `completion.postfix.enable` to `true` in the analyzer's
`settings` to restore them even with `callableSnippets` set to `none`.

To layer semantic highlighting over syntax, set `"semantic_tokens": "combined"`
under `languages.Kagari` in Zed. The server marks writes and bundled library
symbols. Zed 1.33 does not request the additional `mutable` modifier.
Unused diagnostics mark just the name. Exact colors depend on your theme.

Zed does not register the Kagari-specific peek, run, debug or package test
commands. The analyzer gates their CodeLens links on client capabilities;
setting `codeLens.runnables` alone does not enable them in Zed.

Enable **Inlay Hints** in Zed to see parameter names and inferred types.
To hide argument labels alone, put `"inlayHints": { "parameterNames": false }`
in the server's `settings` object.

Open **Code Actions** on a `val` or `var` name for **Add type annotation**
or **Remove type annotation** when the initializer determines the type
independently. A readable type hint can remain available when an edit
would change inference.

On an incomplete constructor or match, **Code Actions** can fill missing
fields or add uncovered arms. For example, with a matching local `x`,
`Point {}` can become `Point { x, y: __todo }`. Actions marked **with
TODOs** leave each `__todo` unresolved until you replace it. Unused
local fixes keep the initializer and can rename the binding with a leading
underscore when safe.

Use **Go to Implementation** on a type or its alias to see inherent and
trait implementations, including the source of a derive. The results
include specializations of the same outer type. **Go to Definition**
on a function passed as a value follows that function.

**Format** uses project `[format]` settings from `Kagari.tools.toml` and Zed's
indentation style and tab size. Set `format.maxWidth` in the language server's
`settings` object if you need to override the project width. Tree-sitter indent
queries align bracketed contents and closing delimiters as you edit.
**Format Selections** can format a complete top-level item ahead of a
broken sibling. Selections touching the damage stay unchanged.

Enter inside empty `()`, `[]` or `{}` creates an indented line and a
separate closing line. Between a trailing comma and an existing closer,
Zed 1.33 moves the closer to its own line. Start the multiline list by
pressing Enter inside the empty pair to get the inner line immediately.
Line comments continue with their prefix. Multiline strings disable
comment continuation.

From `editors/`, after `npm ci`:

```sh
npm run check:generated
npm run test:zed
npm run stage:zed
```

Set `KAGARI_TEST_ZED_WASM=1` and `WASI_SDK_PATH` to include the two WASM
products in the staging test. To use a Linux SDK from Windows, additionally set
`KAGARI_TEST_ZED_WSL=Ubuntu`; `WASI_SDK_PATH` remains the host-visible SDK root.
The non-WASM capture/staging/fetch tests require
neither an SDK nor a running editor.

## Prebuilt local installation

From `editors/` after `npm ci`, build a redistributable archive and optionally
install it into your own Zed profile:

```sh
npm run package:zed
npm run install:zed
```

`package:zed` builds both WASM files using the [build options below](#real-wasm-build)
and the native release analyzer for the packaging host. Without explicit SDK options
or `WASI_SDK_PATH`, it can reuse Zed's cached WASI SDK 34. The ZIP (for example,
`target/editors/kagari-zed-0.1.0-win32-x64.zip`) mirrors the Zed extensions layout:
`installed/kagari` contains the manifest, adapter, grammar and resources;
`work/kagari/bin` contains the server. No checkout or local grammar URL is needed.

`install:zed` reads that ZIP without recompiling. Use only a trusted build from
this checkout: file names, CRCs and the manifest are checked, not authenticity.
This is a local deployment into the default [Zed data directory](https://zed.dev/docs/extensions/installing-extensions),
not a gallery publication or an official ZIP import command. It replaces only
`installed/kagari` and the packaged server executable under `work/kagari/bin`.
An old dev link is detached without touching its target. Previous regular files
are kept in the printed backup directory. Close Zed before upgrading, then restart it.
Remove stale `lsp.kagari-analyzer.binary.path` overrides to use the packaged server.
You can now delete the ZIP and stage. Run both commands again to update.

## Reproducible development installation

The maintained manifest references the public monorepo's `main` and grammar
subdirectory. Before these assets are merged there, that remote cannot supply
the working tree. **Install the staged extension, not `editors/zed/` directly.**

`npm run stage:zed` prints `extensionDirectory` and writes an ignored `stage.json`:

```text
target/editors/zed-stage-<unique>/
  grammar-repository/.git/
  grammar-repository/editors/tree-sitter-kagari/
    tree-sitter.json
    src/{parser.c,scanner.c,grammar.json,node-types.json,tree_sitter/*.h}
  extension/
    extension.toml
    Cargo.toml
    Cargo.lock
    src/lib.rs
    languages/kagari/{config.toml,*.scm}
    icon_themes/kagari.json
    icons/{kgr-light,kgr-dark,kbc-light,kbc-dark,kapp}.svg
  stage.json
```

The disposable repository snapshots only current grammar inputs, including
uncommitted generated C and scanner changes. A parentless synthetic commit uses
fixed identity, timestamp and Git configuration, so identical inputs yield the
same SHA. The script never stages, commits or changes refs in the main worktree.
The staged manifest's `repository` becomes an escaped absolute `file://` URL and
`rev` becomes that resolved SHA; `path` stays `editors/tree-sitter-kagari`.
Machine-specific paths are never committed to maintained configuration.

In the intended editor instance, choose **Extensions → Install Dev Extension**
and select the printed directory. Zed fetches the literal grammar revision, then
builds `grammars/kagari.wasm` and the Rust `extension.wasm`. Keep the whole
staging directory while installed because the manifest references its sibling
grammar repository. Restage and reinstall after changing the adapter, grammar,
queries or icons.

For scripting, `stageZed({ directory })` is exported by
[stage-zed.mjs](../scripts/stage-zed.mjs). An explicit output directory must be an
empty descendant of this checkout's `target/editors/`; overwrite and symlink-
escape guards protect source and user directories.

## File icons

The staged extension includes a source flame (`.kgr`), package hexagon
(`.kbc`) and application tile (`.kapp`). To follow the system appearance,
use this [icon theme setting](https://zed.dev/docs/appearance#icon-themes):

```json
{
  "icon_theme": {
    "mode": "system",
    "light": "Kagari Light",
    "dark": "Kagari Dark"
  }
}
```

For a fixed editor background, set `icon_theme` to `"Kagari Light"` or
`"Kagari Dark"` directly. Installing the extension preserves your selection.

## Real WASM build

```sh
npm run build:zed -- --sdk=<WASI-SDK-34-root>
# Or explicitly download the fixed official release into target/editors:
npm run build:zed -- --download-sdk
```

On Windows, an already extracted Linux SDK can be used with
`npm run build:zed -- --sdk=<host-visible-Linux-SDK-root> --wsl=Ubuntu`, or
`buildZed({ sdkPath, wsl: 'Ubuntu' })`. This requires the named WSL distribution,
not Linux Node. Supply the explicit host SDK root via `--sdk` or `WASI_SDK_PATH`;
WSL mode never downloads an SDK. The same VERSION/header checks apply, paths are
converted by bounded `wslpath` calls, and Linux `bin/clang` is invoked directly
with `--exec`. `build.json` records separate host/compiler platforms, distribution
and the actual invocation. The host probe also accepts `--wsl=Ubuntu` for source
builds; `--build-json` continues to reuse a prior build without compiling.

An installed SDK can also be supplied read-only through `WASI_SDK_PATH`. Explicit
downloads use [official WASI SDK release 34](https://github.com/WebAssembly/wasi-sdk/releases/tag/wasi-sdk-34),
without tokens, alternate mirrors or disabled TLS verification. The Windows
archive is about 590 MiB; network transfers, extraction and builds have finite
timeouts. A partial archive is not an SDK. The Windows release asset is
`528366541`, size `619003408`, SHA-256
`cccb5c323a9b34f0349a9b09e8804a0a7632c68c3310f4b5f437ed57d7e71d8f`.
Verify a complete manually acquired archive before extraction.

The script reproduces Zed's literal-SHA shallow Git checkout and exact compiler
arguments for both parser and scanner:

```text
clang -fPIC -shared -Os -Wl,--export=tree_sitter_kagari
  -o <extension>/grammars/kagari.wasm -I <checked-out grammar>/src
  <checked-out grammar>/src/parser.c <checked-out grammar>/src/scanner.c
```

The script checks the grammar's exported entrypoint and `dylink.0` section.
It builds the Rust adapter from its staged manifest with the locked dependencies,
checks the WASM component header and Zed's API-version section, and records the
two artifacts in `build.json`.

## Isolated native editor smoke

```sh
npm run test:zed-host -- --sdk=<WASI-SDK-34-root>
# Reuse an actual build rather than compiling again:
npm run test:zed-host -- --build-json=<absolute-path-to-build.json>
# Check native callable completion with both preference values:
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --completion=addParentheses
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --completion=none
# Check .if, narrowing to the competing method and explicit opt-out:
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --completion=postfix
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --completion=ifx
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --completion=postfix-off
# Check syntax-based indentation in the native editor:
npm run test:zed-host -- --build-json=<absolute-path-to-build.json> --indent
# Metadata-only diagnostic; this intentionally cannot pass full acceptance:
npm run test:zed-host -- --index-only --duration-ms=15000
```

The probe resolves the installed app with `zed --version` or `--cli=<executable>`
and launches it with `ZED_STATELESS=1` and a fresh `--user-data-dir` below
`target/editors/`. It stages both WASM files in that profile's installed-extension
directory and lets Zed rebuild its own index. On macOS, Zed 1.31.0 still routes
non-terminal logs to its normal log directory. The probe attaches a PTY and
captures the terminal logs in the disposable tree.

The default analyzer is `target/release/kagari-analyzer`. Override it with
`--analyzer=<executable>`. A stdio relay records the actual exchange in
`lsp.jsonl`. It is found on the worktree PATH on macOS and Linux. Use
`--binary-setting` to exercise Zed's explicit binary and arguments settings.
Windows uses that mode by default. On macOS the Swift helper sends F12 to the
spawned Zed PID when Accessibility permits. Use `--manual` to press F12 in the
isolated fixture window yourself. The Linux and Windows probes use the same
manual input and protocol assertions.

Success requires the native grammar loader, successful LSP initialization,
configuration forwarding, a definition request at the caller, the exact
cross-file declaration range and Zed opening that file in response. The
profile enables CodeLens settings without advertising any Kagari commands.
Any observed CodeLens replies must be empty. `codeLensReplies: 0` means no
successful reply was observed, not that the server gate was exercised. The
`--index-only` diagnostic exits **2** after metadata indexing. A failed probe
exits **1**. Shutdown targets only the spawned process tree.

For each callable `--completion` run, show completions at the fixture's
initial caret, accept `answer`, and save the scratch file. The probe checks the actual
completion and resolve exchange and compares the saved buffer with the expected
insertion (`answer()` for `addParentheses` and `answer` for `none`). Run the
default probe separately to check cross-file navigation with F12.

For the three postfix probes, show completions at `ifx.if` before the `;`
in the isolated window. Wait for the menu, then follow the selected mode:

- `postfix`: choose `if` even if `ifx` ranks first. Type `// ok` at the
  snippet caret without moving it, then save. Callable snippets are off.
- `ifx`: type `x` with the menu open. Accept the remaining `ifx` method
  and save. The receiver must remain in `ifx.ifx();`.
- `postfix-off`: verify that `if` is absent, accept `ifx` and save.

The relay checks the forwarded settings, the original method and snippet
ordering, bare filter text, suffix edit and receiver deletion when enabled,
and the saved file after an editor change. Client fuzzy order can differ
from server order. These checks need the real editor; Node transcript tests
alone do not establish native filtering or acceptance.

For `--indent`, press Enter at the fixture's initial caret inside the inline
array. Move to the end of the new line and left twice to put the caret before
`]`. Press Enter again and save. The probe verifies the saved array elements
are indented one level relative to the opener and the closing delimiter is
aligned with its owning line.

## Manual editing checks

Inspect selected shared examples in an isolated instance.

1. `.kgr` selects Kagari and syntax highlighting remains available whenever the
   analyzer is absent.
2. Light/dark themes render representative and incomplete inputs correctly.
3. Toggle line/block comments and exercise `()`, `{}`, `[]`, double quotes and
   character quotes in code, strings, nested comments and interpolation holes.
   Neither `<` nor `|` auto-pairs.
4. Delete/restore quotes, interpolation braces and comment delimiters; later lines
   recover without stale string/comment classification. Unclosed multiline strings
   legitimately retain subsequent lines as text until their real delimiter or EOF.
5. Check actual loader logs for query, ABI, scanner or WASM failures. Screenshots
   alone do not prove capture boundaries; native query tests check those separately.

The parent guide records [validation scope](../README.md#validation-scope), and the
[roadmap](../../docs/implementation-roadmap.md#toolchain-distribution-and-modes)
owns pending CI/platform acceptance.

Pairing has two independent gates in the pinned host: the smallest matching editing
scope must allow a pair, and the following character must allow insertion. Kagari
sets `autoclose_before = ")]},;"` explicitly so `"{value|}"` initially permits
code pairing (`|` denotes the caret). Typing an expression makes the hole invalid;
only a name and optional adjacent `:?` are accepted. Strings/comments still
suppress pairing, including before whitespace. An empty interpolation override
restores code pairing; it does not inherit the surrounding string's disabled pairs.

## Pinned implementation references

The Rust adapter uses the [Zed extension API](https://zed.dev/docs/extensions/developing-extensions)
and the [language-server extension registration](https://zed.dev/docs/extensions/languages).
The native smoke follows the [Zed 1.31.0 stateless and PTY startup](https://github.com/zed-industries/zed/blob/v1.31.0/crates/zed/src/main.rs).

These primary sources use Zed commit `fb69067729cb16a7f6135e2c1600c26a28c59659`:

- [Builder, literal revision fetch, grammar subpath and SDK/compiler arguments](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/extension/src/extension_builder.rs)
- [Installed layout, index rebuilding and dev-extension installation](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/extension_host/src/extension_host.rs)
- [Input handling and the independent following-character autoclose gate](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/editor/src/input.rs)
- [Language configuration and default-empty autoclose policy](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/language_core/src/language_config.rs)
- [Smallest matching override range and inclusive/exclusive cursor boundaries](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/language/src/syntax_map.rs)
- [Data/config/extensions/log paths](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/paths/src/paths.rs)
- [Stateless startup and singleton bypass](https://github.com/zed-industries/zed/blob/fb69067729cb16a7f6135e2c1600c26a28c59659/crates/zed/src/main.rs)
