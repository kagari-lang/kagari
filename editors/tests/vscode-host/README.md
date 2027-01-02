# Isolated VS Code host acceptance

Run from the repository root after installing the editor dependencies, packaging
`kagari-language` into `target/editors/` and building the release analyzer.

```sh
cargo build --locked --release -p kagari-analyzer
npm --prefix editors run package:vscode
node editors/scripts/test-vscode-host.mjs both
```

The default mode is `both`, run sequentially. Windows discovers the existing
`Code.exe` through `where.exe code`; no editor is downloaded. Other installations
can pass `--vscode=/absolute/path/to/the/editor`. `--vsix=/absolute/package.vsix`
selects a local Kagari VSIX and `--analyzer=/absolute/path/to/kagari-analyzer`
selects the development executable only. Host timeouts accept 1000..300000 ms
(default 120000); discovery, CLI operations and harness packaging are also bounded.
From `editors/`, `npm run test:vscode-host -- both` exposes the same runner.

Each mode creates a fresh ignored `target/editors/vscode-host-<mode>-*/` directory
for settings, shared storage, extensions, a two-root workspace, a standalone `.kgr`,
launch arguments, logs and the assertion report. The runner clears inherited VS Code profile/IPC
settings and explicitly sets user-data, extensions, shared-data and portable roots.
In Code 1.142.0, `--user-data-dir` alone does not isolate the new `.vscode-shared`
store: `--shared-data-dir` is required for a normal installed-mode window.
A timeout terminates only its spawned PID tree (Windows) or dedicated process group
(POSIX), never every process with the Code image name. Avoid concurrent runs with
the same installed editor: this Windows build has an application mutex.

## Two execution paths, one suite

- `dev`: the runner builds the client bundle, then `@vscode/test-electron` launches the existing executable with the Kagari
  development path and `index.cjs` as its exported `run()` test entrypoint.
- `installed`: the CLI installs the local Kagari VSIX into the fresh extensions
  directory. Code 1.142.0 does not execute `--extensionTestsPath` by itself, so a
  disposable test-only harness VSIX is also built and CLI-installed there. Its
  startup activation invokes the same `run()` and quits only its isolated editor.
  The normal editor launch has **no** `--extensionDevelopmentPath` or
  `--extensionTestsPath`. The harness asserts its Production `ExtensionContext`;
  the suite separately asserts Kagari's resolved installed path differs from the
  source path. The public `Extension` API has no `extensionMode` property.

The test-only harness has its own package, runtime and license bundle in the
isolated extension directory. In an accidental install
without the expected isolated environment, the harness refuses to run or quit.
A successful process exit alone is insufficient: the orchestrator also requires
successful assertion reports, rejects failure reports and verifies load origin.

## What the assertions establish

The suite opens a standalone file and verifies that VS Code recognizes `.kgr`
and activates the bundled client. In development mode the first launch uses
a missing executable. The test observes no definitions, corrects the path
once and requires working cross-root navigation. Installed mode checks that
the VSIX contains the native executable and starts with no path override. The client launches the real analyzer over
stdio, initializes with both workspace folders, and resolves a qualified call
to the exact URI and name range in each root. It repeats navigation after an
unsaved editor edit and after a disk-only change. The suite then enables CodeLens
through VS Code settings, resolves a reference count, and executes the peek command.

The runnable check verifies registration of the four client commands and the
default-off setting. After opt-in it resolves Run and Debug on the standalone
file, Run and package-wide Run Tests on a package root, and no runnable on a
non-root `main`. It checks each structured target and resets the setting. It
does not execute user programs. The Node tests cover the actual language-client
handshake, opt-out after resolution, process argument lists and debug launch
configuration with the VS Code task and debug APIs substituted.

The completion check accepts a callable suggestion from the actual editor,
types at the argument tab stop, resolves documentation, selects a named
placeholder with `fillArguments` and checks plain insertion after switching
the setting off. Resetting the setting restores the default snippet.

At `ifx.if` the suite checks the suffix range, adjacent receiver deletion and
server ordering, then records which suggestion Code actually accepts. Typing
`x` must commit the real `ifx()` method instead of rewriting the receiver.
The suite toggles postfix completion off and back on, then removes the competing
trait and types `f` at `ifx.i` with callable snippets disabled. Accepting `if`
must preserve the semicolon and place the caret inside the indented block.

The syntax commands join a multiline singleton tuple, undo both joins in one
step and move a documented function down and back up with its name selected.
With `editor.formatOnType` temporarily enabled, the suite types `;` and `}`
and checks the resulting text and caret. The in-memory client test checks the
exact trigger list separately; Enter must not be an LSP formatting trigger.

The formatting check executes **Format Document** on an unsaved draft with tab
indentation, changes and resets the editor's width override, and verifies new
project settings after disk-only changes and deletion. **Format Selection**
formats a complete item before a damaged sibling and leaves the damaged
selection unchanged. The Enter checks cover nested match arms, calls,
arrays, trailing commas, closing indentation and both doc comment prefixes.

In both Default Light Modern and Default Dark Modern, the suite checks line and
block comment toggling, double and single quote pairing in code, suppression of
angle bracket and pipe autoclose, bracket suppression in string and comment text, code
pairing inside an identifier interpolation hole, and a nested bracket jump.

This is automated host acceptance, **not visual acceptance**. Public VS Code APIs
do not expose TextMate token scopes. Actual engine scope/category/theme-inheritance
assertions remain in `editors/tests/vscode/`; do not mistake semantic-token APIs
for a TextMate inspector. A human still needs to inspect representative examples
with **Developer: Inspect Editor Tokens and Scopes** in both light/dark themes and
confirm visual rendering and incomplete-source recovery. Screenshots alone are
not scope-boundary evidence.
