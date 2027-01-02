# Toolchain tools

Run `kg` with an explicit subcommand such as `run`, `build`, `compile`, `test`, `check`,
`fmt`, `lint`, `explain` or `inspect`. `kg --help`, `kg -h` and `kg help` print the command list.
`kg help <COMMAND>` and `kg <COMMAND> --help` (or `-h`) print command-specific
help. Help goes to stdout and exits 0. With no arguments, `kg` prints usage to
stderr and exits 2. Unknown subcommands and bare file paths are usage errors.
Place command-specific options after the subcommand, as in `kg build --frozen`.

`fmt`, `check` and `lint` are source tools. `inspect` validates and disassembles
an artifact without source files; see [KBC disassembly](#kbc-disassembly). None
executes scripts. Full `check` and `lint` use the same sealed native environment
and required language checks as CLI compilation; neither emits MIR, bytecode or
native products. See [CLI loading](module-loading.md#cli-loading) for dependency
resolution, filesystem boundaries, output defaults and execution commands.

## Interactive debugger

Build `kagari-cli` with `--features debug-server` on a non-Wasm host. `kg dap`
accepts a local DAP launch over stdio. Its stdout contains protocol frames
only. Script output uses DAP output events and Script input never consumes
protocol stdin. Launch accepts a regular `.kgr`, `.kbc` or `.kapp` file under
its working directory. `kg debug PATH [--listen IP:PORT]` waits for a single
loopback attach, defaulting to `127.0.0.1:0` and reporting the bound address
on stderr. Both start execution after `configurationDone`. TCP is otherwise
off. Use only trusted local clients.

Both select [debug admission](embedding-api.md#debugger-api) before linking.
Even before attach, Listening disables JIT and the ARM64 fast segment for
that actor. It cannot be enabled on a running stack. A Release artifact can
still be stepped by instruction, but has no local watches. An artifact URI
does not authorize reading a source file from disk.

## Creating a package

Use `kg new PATH` to create a directory and its missing parents. Use
`kg init [PATH]` in an existing directory, defaulting to the current directory.
Both commands accept `--lib`, `--name NAME` and `--standalone`.

```sh
kg new hello
cd hello
kg run
```

The application prints `Hello, Kagari!`. To create a library, run
`kg new game-rules --lib` and use `kg build` inside it. Both commands write
[`Kagari.toml`](packages.md) with version `0.1.0`, using the directory name
unless overridden by `--name`. They create a `.gitignore` containing
`/target/` only when absent. They report the package kind, manifest, source
and suggested next command. Neither command initializes Git, resolves
dependencies or creates a lockfile.

By default the package joins the nearest enclosing [workspace](packages.md).
For example, `kg new apps/demo` appends `"apps/demo"` to its `workspace.members`
unless an existing entry such as `"apps/*"` covers it. An excluded package
stays independent. An existing `default-members` list stays unchanged.
Use `kg new tools --standalone` to give the package its own `[workspace]`
without editing the parent. If a parent member pattern already selects that
path, exclude it first or choose a different location.

An empty package starts with `src/main.kgr` or, with `--lib`, `src/lib.kgr`.
For existing sources, `kg init` selects the first regular file in this order:
`src/main.kgr`, `main.kgr`, `src/lib.kgr`, `lib.kgr`. With `--lib` it only
considers the two library roots. It records the selected path without moving,
editing or checking the source. Use `kg check` to validate it.

`new` rejects an existing destination. `init` rejects an existing manifest,
including a workspace manifest. Both validate the package name before writing.
The destination directory, `src` and inspected files must not be links or
Windows reparse points. The CLI checks proposed members with the workspace
loader before creating files. It creates files exclusively, writes the new
manifest after the source, then replaces the parent manifest only if the
captured file is unchanged and safe to replace. This requires a caller-controlled
directory tree. Failure triggers best-effort cleanup of new files. A crash
or concurrent edit can leave partial results or newly created directories.

## Explicit root compiler

`kg compile` compiles one explicit root without searching for projects, locks or
implicit libraries. It follows declared modules within the parent directory
of the input. `--single-file` reads only the named source. Without an explicit
`--name`, this mode has the same identity and stripped output as `kg build FILE`.
Library roots always have a name. For named and module tree roots the
compiler derives identity from the physical source origin and the logical
name, defaulting to the input stem.

```sh
kg compile main.kgr --kind app --std io --emit kapp,mir,dep-info --out-dir build
kg compile rules.kgr --name combat --kind pkg --strip-debug -o combat.kbc
kg compile standalone.kgr --single-file --profile release --overflow-checks on
```

- `--kind pkg` (default) emits a package. `--kind app` requires a runnable
  application. Use `--emit` to request a comma-separated subset of the
  matching binary (`kbc` or `kapp`), `mir` and `dep-info`. MIR text describes
  the same verified lowering used for bytecode. A dep-info-only request
  checks the sources without generating code.
- Choose `--std all` (default), `--std none`, or a comma-separated list of
  `collections`, `math`, `json`, `random`, `debug` and `io`. Required group
  dependencies, Core and Alloc remain available.
- Module tree builds retain optional source text by default. Use
  `--strip-debug` to omit it. Required anchors and verification evidence
  remain in the product. A single-file build always omits source text.
- `-o` accepts one output with the corresponding extension. Otherwise the
  compiler writes `NAME.kbc`, `NAME.kapp`, `NAME.mir` or `NAME.d` beside the
  root or under `--out-dir`. All requested outputs are prepared before
  replacement. Each file is replaced independently. A write failure can
  leave previously replaced files available.
- The UTF-8 depfile has one GNU Make rule with the output paths and all
  physical source prerequisites. Use ordinary single expansion. The writer
  escapes spaces, `#`, `$` and drive colons, uses forward slashes on Windows
  and rejects ambiguous filenames, including control characters and wildcard
  syntax. Embedded providers, absent candidates and unreferenced files do
  not appear. An external build rule must detect new module candidates.

### Library units

Use a [compiler pair](artifacts.md#compiler-inputs) to build another root
without the upstream source tree. For example, after the first two commands
the server needs only its own sources and the two unit directories.

```sh
kg compile rules/src/lib.kgr --name rules --kind lib --emit unit,dep-info --out-dir build/rules
kg compile combat/src/lib.kgr --name combat --kind lib --extern formula=build/rules --out-dir build/combat
kg compile server.kgr --extern combat=build/combat --dep-unit build/rules --out-dir build/server
```

- `--kind lib` writes `unit.kmeta` and `unit.kimpl` in `--out-dir`, defaulting
  to `NAME.unit` beside the source. Select `unit` (default), `metadata` or
  `dep-info` with `--emit`. A unit already includes metadata. Metadata alone
  defaults to `NAME.kmeta` and supports `-o`. A library has no MIR or
  `--strip-debug` output option.
- Repeat `--extern ALIAS=DIR` for direct imports. Supply the rest of the
  selected closure once per package using `--dep-unit DIR`. Only combat sees
  `formula` above. Supply the same Std selection, effective overflow policy
  and any required [Host aliases and contracts](#host-contract-inputs).
  Missing, duplicate, unrelated or conflicting units fail the request.
- The compiler reads the two fixed members of each explicit directory.
  Paths must be stable during acquisition. Links, reparse points and
  non-regular members are rejected. A depfile includes both member paths,
  contract files and actual root sources. It omits the library's original
  source paths. Even an incremental hit requires the current inputs.
- A package with companions writes each `dep-DIGEST.kbc` beside the root.
  Use `--out-dir` for multi-file output. Companions are replaced before
  their root. Pass each reported dependency to `kg run` with `--dep`.
  An application combines its selected suppliers into one file.

## Script integer overflow

`kg compile`, `kg build` and `kg run` on source files or projects default to
`--profile dev` with checked arithmetic. Use `--profile release` or its
shortcut `--release` for the wrapping script profile.
`--overflow-checks on|off` overrides the profile in either argument order.
These options also apply when building an application or trusted AOT bundle.

```sh
kg run --overflow-checks off main.kgr
kg build --release --overflow-checks on main.kgr
kg inspect main.kbc
kg run main.kbc
```

The last two commands inspect and execute the checked artifact. Running a
`.kbc`, `.kapp` or AOT bundle rejects source build flags. Inspect reports
`integer_overflow`. For the embedding API, use
`Engine::builder().with_overflow_checks(false)` for source builds or
`ArtifactOptions::release().with_overflow_checks(true)` for a checked export.
`Program::overflow_checks()` reports
the installed setting even when the loading engine has another source default.
See [integer semantics](value-semantics.md#explicit-integer-arithmetic).

## Distributing bytecode

For a project where `server` depends on `combat` and `loot`, both of which
depend on `rules`, the default build reports a root file and three dependency
files. The example uses short names for the paths printed by the build.

```sh
kg build -p server -o server.kbc
kg run server.kbc --dep combat.kbc --dep loot.kbc --dep rules.kbc
kg build -p server --app -o server.kapp
kg run server.kapp
```

Pass each reported dependency file once, in any order. Use the files grouped
under the same root in the build report. A separate build of `rules` as a root
can select different exports and generic instances. No command searches a
directory for missing dependencies. A copied `.kapp` needs only a compatible
runner with the required standard platform services. The application accepts
no `--dep` arguments. Renaming a package to `.kapp` fails the header check.

For one standalone file, `kg build --app main.kgr` writes `main.kapp` next
to the source. Use `kg build main.kgr` to emit a package, including a library
without an entry. See [CLI entry and exit status](packages.md#cli-entry-and-exit-status)
for runnable root signatures, returned values and command failures.

## Watching a package

`kg build --watch` is a development producer for one selected project
package. For example, run

```sh
kg build --watch -p rules --host-contract api=game.contract -o live
```

Use a new output directory outside the workspace's managed store. Use
local storage that supports hard links for atomic publication without
overwriting earlier files. Without `-o`, the command selects a fresh
directory under `<target-dir>/kagari/watch/` and reports the root path.
The producer publishes `dep-0.kbc`, `dep-1.kbc` and any further companions
before `root.kbc`. The root signals that the complete base is available.
Pass those companions in numeric order to the embedding host with its
own compatible providers. No entry is called during loading.

Keep the command running to poll the selected closure. Each poll waits
200 ms, then reads the current resolution, module contents and supplied
contracts. Moving a file without changing the portable compiler inputs
does not emit a patch. A compatible change
publishes `1.kpat`, then `2.kpat` and so on. The host processes every file
in order using [binary updates](embedding-api.md#incremental-update-target) and its
own writable module set. Each patch requires its exact predecessor. The
producer cannot grant access or confirm publication by a particular host.
Failed edits leave the previous chain usable. Correct the source to retry.
For an incompatible change, stop the producer and start a new base in a
fresh directory. Keep the directory private and retain files until all
consumers have finished. Stop the command with the terminal interrupt.

This mode builds its initial package from source and retains its own
checked baseline. Standalone inputs, applications, AOT, explicit disk
reuse switches and JSON reports are unavailable. Quiet and short modes
require `-o`. Choose either `-o` or `--target-dir` for the destination.

## Managed build products

Project builds publish under `<target-dir>/kagari/`. The default target
directory is the workspace's `target/`. Use the same `--target-dir DIR`
for building, running and cleaning a shared target. For example, to build a release
application and later reclaim this package's managed release products, use

```sh
kg build -p server --release --app --target-dir out -o server.kapp
kg clean -p server --release --target-dir out
```

Within `dev/` or `release/`, `deps/<digest>.kbc` and `deps/<digest>.kapp` are
immutable products. Each `roots/<scope>/` belongs to one workspace, package
selection, profile and delivery kind. A build replaces `current.build.json`
only after the entire root and companion set is available. Under the same
lock it refreshes a convenience copy such as `server.kapp`, then any explicit
`-o` copy. Keep explicit outputs outside the managed store. Use paths from
one report together and copy them before cleaning if they must outlive the
build. Running an existing artifact never searches these directories.
After complete independent verification, `kg run` installs only the required
[Std groups](standard-declarations.md) and their dependencies. It supplies
output and Log sinks only with their respective groups. A Core-only delivery
installs no Std groups; file names and source imports cannot authorize more.

A failed export returns a nonzero status with `KG_OUTPUT` and the destination.
The committed products remain available under their immutable paths. Retry
the request to restore a missing output from a validated generation. An
earlier failure before commit leaves the previous generation in place and
omits it from this request's report. No build installs code in a live host.

`kg clean` defaults to both profiles and all roots of the current workspace.
It reports removed file count and logical size, including managed receipts
and sessions. An empty cleanup reports `Removed 0 files`.
Use `--release` for release alone or `-p NAME` to restrict package ownership.
Cleanup validates the store and accounts for other roots before deleting
recognized products. It leaves the permanent lock, ownership metadata,
SDK declarations, other workspaces, unrelated files and explicit copies
alone. Managed paths reject symbolic links and Windows reparse points.
The host must control the target tree and prevent outside processes from
replacing directories while commands run.

### Project check workers

`kg build --app -p game -p viewer` produces a separate application for
each selected root with a valid entry. Both `run` and an explicit output
path require a single root. A complete capture can share checked packages
between builds in this request, including when bypassing disk reuse.
Each root keeps its own visible implementations, concrete demands,
diagnostics, exact delivery key and publication result. Reuse ends at
the last selected consumer. A failed dependency still blocks each user.

For a project build, `kg build -j N` or `--jobs N` sets a positive limit on
simultaneous compiler workers, including the caller. The default uses available
parallelism. Each root uses up to 32 workers. Lower the limit to reduce
the number of worker stacks. A limit of one checks serially.
Once declarations, imports and constant prerequisites settle, each
unchecked file can run independently, including a caller and its supplier
or members of a cycle. Already checked files contribute their prepared
facts without another task. Each selected module is checked at most once
in the batch. Cancellation before publication discards staged results.
Diagnostics follow reachable module order. Packaging, publication and
reporting retain selection order.

After instance and update admission the same worker limit applies to
independent MIR function passes across all modules. Complete modules
undergo fresh verification. The first error follows module and function
order even when a later task fails first. The job limit does not affect
the cache key.

If checking fails only in [participating dependencies](packages.md#graph-resolution-and-locking),
`KG_BLOCKED` names the blockers. The build omits the affected product even
when a previous successful generation remains on disk.

## Project checking

Project `kg check` uses the available CPU count by default. Set
`--jobs N` (or `-j N`) to a positive worker limit. One worker retains
serial execution. The selected roots and diagnostic order are unchanged.
Standalone and syntax-only checks reject these project options.

Project checks do not open a product store by default. Use
`--incremental` to read and refresh local checked-body hints, optionally
with `--target-dir DIR`. Use `--no-incremental` to explicitly bypass
the store. Only a successful root can advance its hints. Each request
acquires current sources and checks its own closure. Checking never
accepts an executable hit, emits code or publishes a build manifest.
Lint still consumes the analysis it checked.

### Checking both variants

`kg check --tests` and `kg lint --tests` check each selected project root
in its ordinary variant and its [test variant](syntax.md#test-selection).
For example, if a production function calls a helper under `#[cfg(test)]`,
the ordinary check diagnoses that missing name even when the test variant
accepts it. A bad `#[test]` signature fails the test check. Neither command
links or runs cases. Without the flag both commands check only ordinary code.
Standalone files, `--syntax-only` and `--list-rules` cannot use `--tests`.

Use one resolution and the same Host declarations in both variants.
Dependencies remain ordinary. Only the ordinary check can use
`--incremental` body hints. Apply lint policy separately to each view,
including eligible bodies when other checks fail. `kg test` never applies
optional lint rules. Publish a lock only after complete capture of both
variants for every selected root.

Report each root once. An incomplete variant makes its root incomplete,
otherwise a failure in either variant fails the root. Independent roots
continue after a failure. Text diagnostics identify the package and variant.
In JSON the package remains in `context` and variant-specific diagnostics
add `mode` with value `normal` or `test`. A finding shared by both variants
is reported in each. Request-wide errors have no variant.

## Script testing

A library can put private tests beside the code they exercise. For a
package named `combat` with the standard prelude:

```text
fn damage(attack: i32, defense: i32) -> i32 {
    attack - defense
}

#[cfg(test)]
mod tests {
    #[test]
    fn damage_reduces_defense() {
        assert_eq(super::damage(10, 3), 7);
    }
}
```

`kg test -p combat --list` lists `combat::tests::damage_reduces_defense`.
`kg test damage_reduces_defense` runs the match. The surrounding condition
keeps the module and any helpers test-only; a module-level `#[test]` alone
already selects its function. No `main` is required or invoked by the runner.

`kg test [FILTER]` uses project selection, including `--manifest-path`,
`--input-root`, repeated `-p` or `--workspace`, and the normal resolution
and lock flags. Publish a lock only for a complete capture. Each selected
member is checked separately with [test items](packages.md#test-selection)
enabled only in that root. A production check is still a separate operation.
No source-file mode, host contract, watch, compiled delivery or build cache
is involved. Use [SDK suites](embedding-api.md#script-test-suites) to
provide real host bindings. The CLI installs its standard services.

Process roots in member directory order. Check the entire variant before
matching a nonempty case-sensitive substring against the package-qualified
names. Order cases by module segments then function name. `--list` stops
after checking, before lowering, linking, initialization or invocation.
Listing therefore cannot certify provider availability. Skip executable
preparation for a root without matches. Otherwise compile, verify and link
once for that root. Bind the entire checked inventory before running any
selected case; one missing binding prevents all invocations in that root.

Only the checked declaration can select a case. The [suite adapter](../architecture/script-testing.md#one-inventory-two-consumers)
preserves ordinary source visibility and executable verification.

Use the interpreter and development arithmetic. Run serially with a fresh
actor for each invocation. `-j N` / `--jobs N` requires a positive integer
and bounds compilation only, within a root. See the [serial execution decision](../architecture/script-testing.md#st06-execution-measurements).
Release each suite in turn.
Continue after a failed case or independent root failure. On cancellation
stop scheduling and apply the usual [cancellation contract](execution.md#opt-in-execution-cancellation).

Unit return passes. Use the [standard assertions](failure-semantics.md#explicit-script-failures);
report the original error kind, not a classification inferred from text.
For example, a trap evaluating an assertion's message remains that trap.
Cancellation is not an assertion failure.

Text lists and results go to stdout; diagnostics go to stderr. Reset and
drain the installed sinks around each case, including traps. This does not
redirect arbitrary process output. Quiet preserves names in list mode,
failures and the case summary. Report script output on failures and
cancellation. Retain at most the first 64 KiB of complete UTF-8 characters
per invocation across text and enabled log output. Truncation never fails
a write. Successful output is discarded.

JSON streams one `test` record per selected checked case. Each carries
`context`, `name`, `location` (path and half-open `byte_start`, `byte_end`),
`status`, `error`, `output` and `output_truncated`. Only attempted cases
include `elapsed_ns`. An error includes the actual kind, code, message
and nullable fault location. A final summary includes the ordinary root
counts plus `cases` with `listed`, `passed`, `failed`, `cancelled`,
`not_run` and `filtered_out`. A checked case skipped after failed preparation
or cancellation is `not_run`. Unchecked roots contribute no cases.
Failed checks, preparation and cases fail their root. Incomplete capture
and cancellation count as incomplete. Exit 1 also applies when an explicit
filter matches nothing across a completely checked selection, including
listing. This global failure need not fail any individual root. Zero cases
without a filter succeeds. An empty filter is a usage error (exit 2).

## Exact build reuse

Project `kg build` and `kg run` share the selected root's package and
dependencies. Both dev and release reuse an exact verified generation by
default. A hit prints `Fresh` in human status output. Each run still links
the program and invokes its entry. A run hit uses the verified snapshot
without reading or rewriting convenience exports. Application builds
(`--app`) have their own generation.

After inputs change, dev also reuses eligible compiler work. Release
rebuilds by default. Use `--incremental` for partial reuse in release or
`--no-incremental` to force compilation even on an exact match. Both paths
publish managed outputs.

Running an explicit file bypasses the project store. For standalone
compilation, use `kg compile --incremental DIR` to cache products under
`DIR/kagari/standalone/`. The default `--no-incremental` bypasses that store.
Hits recheck complete library pairs or executable graphs and regenerate
dep-info for the current inputs and destinations. Metadata and dep-info
without another product bypass this cache. Oversized products
can still be written without entering the standalone cache.

`kg build` and `kg compile` accept `--verify-export` to reopen fresh executable
outputs with their actual suppliers before publication. Tests, debug-assertion
builds and image-generation acceptance retain round trips. Only an exact match
to the verified in-memory graph can reuse that verification; a different graph
needs full verification. Optimized CLI builds can instead publish directly
from the checked encoder under continuous ownership. A prior process cannot
transfer this proof through a cache key or a digest.

Every request repeats discovery and matches captured content, provider
identity, effective options, toolchain and requested products. A hit checks
the complete delivery before execution or export. Missing or damaged cache
data triggers recomputation. Unsafe paths or invalid ownership can still
fail the request. Failed builds supply no hits. Check and lint perform their
own analysis. An executable hit supplies no SDK source replay state.

Incremental checks and builds that miss the exact delivery can rebind
[checked functions](../architecture.md#local-compiler-sessions)
from up to two successful generations per scope. The same package history
can serve different application roots, checks and both build output kinds
in the same workspace and profile. The compiler must match the package
selection, dependencies, environment and recorded answers. Each root owns its concrete instances.
Keep the target directory private to trusted local writers. Checksums
detect corruption, which causes a miss. They do not authenticate a writer.
Each package scope can own a `sessions.bin` with two body records
(at most 16 MiB each) and a separate ownership claim. The CLI reads at
most 64 MiB of prior body payload across packages per compilation,
starting with the selected root. A root comparison takes precedence
over these optional hints when the request can use a root projection.
Batches with live shared suppliers keep their package histories.
If projection fails, the compiler can check the complete program
without loading any hints.

**Private root records can contain complete compressed source text,
including dependencies.** This also applies to SDK query generations.
Only distribute the requested artifacts. Use `--no-incremental` to skip
session reads and writes and `kg clean` to remove owned sessions.
Each build output scope can retain one comparison for the committed
delivery. Each root can also retain one successful check, relative to
the most recently published build comparison when available. A check
without a build stores
the complete comparison. For each such record the CLI allows twice the
current captured source and origin bytes, with a 16 MiB minimum and a
32-bit payload length. A missing, oversized or corrupt record is a cache
miss. The limits do not restrict source size or executable validity.

Only a matching environment, root, module graph and exact document
comparison can carry a verdict forward. The compiler can establish these
facts before rebuilding the analysis snapshot. Each invocation still
discovers the current module tree, including missing or ambiguous files,
and reads the current text. A change confined to ordinary function blocks
in one dependency can require checking only that package and its
dependencies. A declaration or participation change requires checking
the original root. No check session supplies an executable.
Builds commit the delivery manifest before session replacement.
An interrupted replacement may lose reuse. A verified delivery remains
available. Cleanup checks the claim even for a damaged session.

The private build record binds the actual application bytes or the root
package and its ordered companions. Only a controlled fresh encoding that
preserves diagnostics and passes any requested comparison can seed this
record, at most once. The next build still
independently verifies the previous output. It may reuse the other
bodies if all edits are confined to ordinary functions whose old and new
bodies cannot alter demand discovery. A missing record, changed
environment or an inconclusive comparison causes normal compilation.

For example, editing the value returned by a helper can leave the caller's
checked body valid. Changing the helper signature can invalidate all bodies
in the capture. The build still acquires current sources, binds the affected
declarations, checks unsupported bodies, establishes the concrete demands
and verifies the result.
Partial reuse reports a built root. Only a complete verified hit is fresh.

## Native execution options

Choose `kg run --jit=off|eager|tiered` for source, bytecode with its
required `--dep` files, or a precompiled application. The default
`off` uses the interpreter. The CLI enables the `jit` Cargo feature by default.
Build with `cargo build -p kagari-cli --no-default-features` to omit Cranelift.
Both compiling modes require that feature.
For example, `kg run --jit=eager main.kgr` requires a compiled
entry before execution. Other bodies may still interpret. With
`kg run --jit=tiered game.kapp` execution can begin before the worker
compiles hot bodies. All modes verify the executable and check providers
before execution. An explicit JIT option conflicts with `--aot`.

On supported Windows hosts, `kg build --aot <FILE.kgr> -o <OUT_DIR>` builds a
trusted native bundle from checked source. Here `-j N` or `--jobs N` defaults
to one. The limit includes source checks, MIR and independent Cranelift
functions. External LLVM tools control their own threads. Other standalone
file builds reject `--jobs`. Use `kg run --aot <BUNDLE_DIR>` to
load it explicitly. Both commands require native code for the normal entry;
other bodies may interpret. The `Some(Native): VALUE` label describes the entry
route, not the backend of every callee. The [JIT](jit.md) and [AOT](aot.md)
contracts describe preparation and deployment limits.

## Host contract inputs

Supply [SDK contracts](embedding-api.md#compile-only-host-contracts) to a
single project root selected by `kg check`, `kg lint` or `kg build`. Use
`kg compile` for a source file. For example, to expose the exported game package
as `api` to the caller, use

```sh
kg check -p rules --host-contract api=game.contract
kg lint -p rules --host-contract api=game.contract
kg build -p rules --host-contract api=game.contract
kg compile rules.kgr --host-contract api=game.contract --emit kbc,dep-info --out-dir out
```

Repeat the option for independent providers. Paths resolve from the current
directory and respect an explicit project input root. The import cannot
shadow a manifest dependency, acquire a Host source package or replace a
lock entry. The alias and the complete provider evidence participate in
build identity. Moving an unchanged contract updates dep-info.

The contract has no Rust callbacks. Use a package and load it in a host
that supplies compatible implementations. The option is unavailable for
applications or `kg run`. A missing runtime binding remains a link error.

## Editor declaration inputs

The editor checks effective project buffers, embedded Core, Alloc and Std
and optional authored Host declarations without executing registrations.
The [editor profile](packages.md#editor-declaration-exports) selects the Std
groups for the root. A missing profile enables every group. Each retained
analysis keeps its own source revisions and import scopes.

The checker reads `host struct Player` from the exported declaration. It
does not infer a Host handle from the URI, an import alias or a hidden schema.
An exported document has an ordinary editor overlay over its disk text.
For SDK-generated declarations, a [conflict](packages.md#editor-declaration-exports)
with published or independently supplied evidence blocks affected semantic
requests, including edits. The language server reports the stale module and
checks again after the document or its scope changes. Other project contexts
can continue using their own declarations.
Navigation uses the real file URI and parsed range, never Rust locations or
synthetic registration spans. None of this publishes files on behalf of CLI
`check`, `lint`, `build` or `run`, or installs a callback.

## Editor requests and commands

`kagari-analyzer` uses UTF-16 positions. Its editor settings below are relative
to `kagari` in VS Code and `lsp.kagari-analyzer.settings` in Zed. A partial
completion update retains the other preferences.

### Completion and code actions

`completion.postfix.enable` defaults to `true`. Rewriting postfix items require
snippet support, independently of `completion.callableSnippets` (even `none`).
For `ready.if;`, the snippet `textEdit` replaces `if`, an `additionalTextEdits`
entry deletes `ready.`, and `;` stays outside both ranges. `filterText` is the
bare keyword. `detail` always previews the rewrite (e.g. `!expr`); clients with
label details also receive that preview in `labelDetails.description`.
The server sorts snippets after real fields and methods without
preselection or commit characters. Clients control final ranking and acceptance.
Ordinary members and the async `.await` keyword are not receiver rewrites.

Rewrites require a complete, checked single-line operand and agreement across
owning projects. Statement rewrites preserve an existing `;`. At a unit tail or
before a separate statement on the next line, `.val`, `.var` and standalone
`.not` supply their own `;`; `.if`, `.for` and `.match` do not. Before another
statement, type a nonempty suffix prefix (e.g. `ready.i`): a bare dot may start
a multiline member access.

`.if` and `.not` operate on booleans. Only `.not` also rewrites a whole condition,
initializer, call argument, return value or boolean function tail without adding
`;`, including immediately after the dot. It does not rewrite part of `!x.not`
or `a && x.not`. `.val` and `.var` introduce a fresh binding; `.return`
requires a matching final value directly in a synchronous named function or
method. `.for` uses the checked iterable as written. `.match` expands a concrete
enum up to 64 variants, otherwise inserting an empty arm list. The explicit
missing-arm fix is not subject to this limit. Field repairs prefer type-matched
shorthand. Placeholder fixes marked **with TODOs** are not preferred: their
verified Core `todo()` calls trap if reached.

Extract and inline variable actions require stable evaluation order, bindings
and types. Inline requires one adjacent, first-evaluated read of an unannotated
`val`. `refactor.rewrite` includes generating a script type's inherent `impl`,
inverting a two-block `if` and converting a single unguarded `if val` with
`else` to `match`. These refactorings require versioned `documentChanges`.

### CodeLens negotiation

Clients advertise supported command names in the string array
`capabilities.experimental.kagari.commands` at initialization. Settings alone
do not enable commands. `codeLens.references` and `codeLens.implementations`
require `kagari.peekReferences`. `codeLens.runnables` enables the individually
advertised commands below. All three settings default to `false`.

| Command | Standalone `.kgr` | Unique workspace package root |
| --- | --- | --- |
| `kagari.run` | `kg run <file>` | `kg run --manifest-path <manifest> -p <package>` |
| `kagari.debug` | Start the editor debugger for the file | Not offered |
| `kagari.runTests` | Not offered | `kg test --manifest-path <manifest> -p <package>` |

Run and Debug need an unambiguous entry `main`. Run Tests selects a whole
package even without `main`. Non-root and ambiguous package targets receive
no runnable lens. The command argument is `{ file }` or `{ file, manifest,
package }` with absolute paths. VS Code checks workspace trust, configuration,
the saved active document and target shape again at invocation. The client
constructs process arguments or a debug launch, never a server shell command.

### Single-document editing

`experimental.kagari.joinLines` and `experimental.kagari.moveItem` in server
capabilities advertise `kagari/joinLines` and `kagari/moveItem`. Both take
`{ textDocument: { uri, version }, range }`; move additionally requires
`direction: "up" | "down"`. The result is `null` or
`{ textDocument: { uri, version }, edits: TextEdit[], selection?: Range }`.
Apply the edits to that open version together. The optional selection is in
**result** coordinates. VS Code also rechecks the editor, selection and server
session before applying a single undoable edit.

Join changes only safe whitespace, preserving tuple commas, block tails, string
contents and line comments. Move swaps adjacent sibling declarations, methods
or enum variants including their attributes and `///` docs, not `//!` docs,
statements or match arms.

`textDocument/onTypeFormatting` registers `;` and `}` only. It returns a
minimal edit for one complete, safe syntax unit without replacing the typed
trigger. Syntax errors, a unit containing comments, strings or character
literals, and inputs outside the interactive budget yield no edit. The file
limit is 32 KiB; both original and formatted units must fit 1,024 UTF-8 bytes
and eight lines. Explicit range and document formatting have no such limits.
Editors own Enter and doc-comment continuation. See [editing and replay](../architecture/lsp.md) for evidence and
publication checks.

## Commands and selection

```sh
kg fmt                         # format selected project members
kg fmt --check --manifest-path app/Kagari.toml
kg fmt --workspace --check     # report differences without writing
kg fmt -p app --max-width 80
kg fmt script.kgr              # standalone file; no project discovery
kg fmt - < script.kgr > formatted.kgr
kg check --workspace --message-format json
kg check --workspace --tests
kg lint --tests -p app -D warnings
kg test -p app --list
kg test --workspace damage --message-format json
kg check script.kgr
kg check --syntax-only script.kgr
kg lint -p app -D warnings
kg lint script.kgr -A unused_binding
kg lint --list-rules
kg explain E0204
kg explain argument-type-mismatch
kg explain unnecessary_var
```

The positional argument to `kg fmt` accepts one source file or `-`. To check
a project directory, pass its manifest as shown above or run `kg fmt --check`
inside the project. Use repeated `-p` options to select several packages.

Without a file, discovery starts at the nearest `Kagari.toml`, or the manifest
selected by `--manifest-path`. `--input-root` narrows the approved read boundary.
`-p NAME` selects packages; `--workspace` selects all members. These selectors
are mutually exclusive. Otherwise the existing invoking/default-member rules
apply. Explicit files cannot be combined with project/resolution selectors.

Project formatting uses the workspace's **declared members** and their declared
inline/external modules. A local path dependency becomes a formatting candidate
only when explicitly declared as a workspace member. Formatting does not resolve
dependency contents, require a lockfile, read generated native declarations, or
scan arbitrary `.kgr` files. `--locked`, `--offline` and `--frozen` do not apply to
fmt. Check/lint retain ordinary package resolution and lock flags, including
implicit local dependency membership. Optional lint findings are restricted to
authored files of selected roots; dependencies still receive mandatory checks.

A malformed module retains all captured syntax diagnostics and prevents discovering
its children. Independent siblings and roots continue where possible. Missing,
unreadable, ambiguous or aliased modules never yield complete compilation inputs.
Check/lint report the affected root as incomplete and analyze other complete roots.
Manifest/resolution failures remain request-wide. Cancellation stops further work.
A lock candidate is published only after every selected root is acquired completely,
before semantic checking. CLI source commands analyze Native registrations directly;
check and lint do not publish generated declaration files or emit executables.

Only fmt supports stdin (`--stdin` or `-`). It writes formatted text to stdout
and diagnostics to stderr. It rejects `--check` with stdin. The `check`, `lint`, `test`,
`build` and `compile` commands support `--message-format human|short|json`.
Run accepts human and short diagnostics during compilation. These commands
accept `--color auto|always|never`,
`--progress auto|always|never` and `--quiet` (also `-q`).
The `new`, `init`, `clean` and `fmt` commands also accept `--color` and `--quiet`.
For human or short diagnostics, `--error-limit N` defaults to 30. Zero shows
every collected error. An explicit limit conflicts with JSON, which always
reports every collected diagnostic. Formatting and inspection keep their
own output options. `check --syntax-only`
requires one `.kgr` file and reports parser diagnostics without resolving imports,
installing providers or checking types. Rule help loads no project or engine.
These tools reject execution/JIT/output options. There is no autofix mode.

Exit codes are 0 for success (including warnings), 1 for language errors, denied
findings, invalid source suppression, formatting differences under `--check`, or
input/write failures, and 2 for CLI/project-tool configuration errors. Invalid
suppression cannot be allowed away. Unknown CLI rule IDs or levels are errors.

## Configuration and precedence

Read `Kagari.tools.toml` only at the owning workspace root, or the standalone
package root outside a workspace. Explicit file/stdin mode uses defaults and flags
without ancestor configuration discovery. Tables and fields are strict:

```toml
[format]
indent_style = "spaces"
indent_width = 4
max_width = 100
newline = "preserve"

[lint]
unused_binding = "warn"
unused_parameter = "warn"
derived_hash_with_manual_eq = "warn"
suspicious_pattern = "warn"
unnecessary_var = "warn"
non_snake_case = "warn"
non_upper_camel_case = "warn"
non_upper_case_globals = "warn"
unfulfilled_lint_expectations = "warn"
```

Indent style accepts `spaces` or `tabs`. Indent width accepts 1–16 and sets the
visual tab-stop width. Maximum width accepts 20–1000. Newline accepts `preserve`,
`lf` or `crlf`. Preserve selects CRLF when every existing newline is CRLF. Mixed,
empty and newline-free input selects LF. CLI `--indent-style`, `--indent-width`,
`--max-width` and `--newline` override project settings. The formatter checks
effective values before parsing. Literal, comment and other indivisible text may
exceed the target width. Style settings do not affect compiler fingerprints.

For editor formatting, the language server starts with the active workspace
root's `[format]` settings. An explicit `kagari.format.maxWidth` overrides
the project width. Omit it on startup to inherit the project width. A sent
empty `format` object or `maxWidth: null` clears a prior override. Each
formatting request's `insertSpaces` and `tabSize` determine indentation style
and width. Rootless documents start from defaults. If the known owning roots
disagree after overrides, or effective settings are invalid, the server rejects
the request without an edit. Adding, changing or deleting the root's options
file updates subsequent requests on clients that supply watched-file events.

Each rule accepts `allow`, `warn` or `deny`. Levels apply in this order:

1. Registry default, then project configuration.
2. Source attributes from outer to inner declaration scope.
3. Explicit `-A RULE`, `-W RULE` or `-D RULE` (last explicit level for a rule wins).
4. `-D warnings` promotes remaining warnings; allowed findings remain suppressed.

```text
#[allow(unused_parameter, unnecessary_var, reason = "Generated bindings")]
mod child;
```

Bare `allow`, `warn` and `deny` select the corresponding level. Write one
or more distinct, unquoted registry names and optionally a final
`reason = "..."`. When a source warning or error is emitted, its reason
appears in the diagnostic. The linter rejects an empty list, unknown rule,
duplicate rule, string rule ID, invalid reason, other named argument or
assigned-value form as `KG_LINT_POLICY`. It discards the entire invalid
directive. Qualified attributes are opaque, including `tool::allow`.

Policies attach to declarations, including aliases, local functions, uses,
associated members, struct fields and enum variants. A policy on one
variant leaves its siblings unchanged. Payload fields, statements and
expressions cannot carry policy. A module policy covers descendants
across files. A declaration inside `child` can override the example with
`#[warn(unused_parameter)]`. Later controls at the same scope win.

`#[expect(unused_parameter)]` suppresses matching findings in its scope.
Each listed rule must produce at least one finding governed by that expectation.
If an eligible check ran without a match, `unfulfilled_lint_expectations`
points to the attribute and includes its reason. Skipped bodies and unopened
modules provide no evidence of a missing finding. An expectation cannot
target `unfulfilled_lint_expectations` itself. Use `allow`, `warn` or `deny`
to control that diagnostic. An explicit CLI level for the expected rule
replaces the expectation on replay, even if the project configured `allow`.

Ordinary check/build and direct SDK checking preserve lint attributes for
tools. The linter owns policy validation. Required parser, resolution, typing,
declaration and boundary diagnostics never enter lint policy.

## Lint rules

All rules default to **warn**. Findings include source locations and explanatory
notes, with no executable edits. The static [registry](../../crates/kagari-lint/src/registry.rs)
is also exposed by `kg lint --list-rules` and `kg explain RULE`.

`kg explain` works outside a project. It accepts a compiler code such as
`E0204` or `e0204`, an exact slug such as `argument-type-mismatch`, or a
lint name. Compiler entries include an example and a correction. An unknown
query is a usage error (exit 2) and may include one nearby spelling.
Human check and lint output can end with one explanation hint for a
reported compiler rule or lint.

| Rule | Scope and rationale | Warn / accepted example | Limits and exemptions |
| --- | --- | --- | --- |
| `unfulfilled_lint_expectations` | An expected lint did not occur | `#[expect(unused_parameter)] fn f() {}` / `#[expect(unused_parameter)] fn f(x: i32) {}` | Checks only eligible scopes. |
| `derived_hash_with_manual_eq` | A derived Hash overlaps handwritten PartialEq in the same package. Equal keys must hash alike. | Manual comparison ignores a field but derived hashing includes it / derive both or implement both consistently | Uses coherence overlap, including sibling modules and generic receivers. Does not prove bound satisfiability or inspect method bodies. |
| `suspicious_pattern` | An irrefutable binding condition, a constructor selected by field shorthand, or a bare match arm hiding a constant | `if val x = n {}` / `val x = n;` | Uses checked patterns, not capitalization. No automatic rewrite. |
| `unused_binding` | Local and pattern bindings with no resolved reads; distinct shadowed identities stay distinct | `val unused = record_event();` / `val _unused = record_event();` | Closure reads count; writes alone do not. An initializer may have effects, so deletion is never suggested. |
| `unused_parameter` | Unread parameters of source function and closure bodies | `fn f(value:i32) {}` / `fn f(_value:i32) {}` | Excludes bodyless signatures, implicit `self`, and underscore names. |
| `unnecessary_var` | Initialized local `var` with no rebinding | `var count=1; consume(count);` / `var count=1; count+=1;` | Direct/compound writes and nested closure writes count. Member mutation is not rebinding. Captured variables and deferred initialization are conservatively excluded. |
| `non_snake_case` | Functions/methods, modules, fields, locals and parameters | `fn BadName() {}` / `fn good_name() {}` | Trait implementation methods follow the declaration and are exempt independently; the trait declaration itself can warn. |
| `non_upper_camel_case` | Named types, traits, generic type parameters, associated types and enum variants | `struct bad_name {}` / `struct GoodName {}` | Acronyms such as `HTTPServer` are accepted; internal underscores are discouraged. |
| `non_upper_case_globals` | Top-level and associated constants | `const limit:i32=1;` / `const LIMIT:i32=1;` | Ordinary `val` bindings are not constants. |

`suspicious_pattern` uses [pattern resolution](syntax.md#blocks-and-statements)
without changing it. An irrefutable `if val` or `while val` matches whenever
its initializer produces a value. A qualified constructor or a braced pattern
without bindings does not trigger the condition warning. For `struct Token;`,
`Box { Token }` matches the constructor instead of binding the field; use
`Box { Token: saved }` to retain the field or `Box { Token: self::Token }`
to match explicitly. This shorthand warning also applies to enum variants.
Ordinary constructor arms and ordinary `val` declarations do not warn.

With `const LIMIT: i32 = 10;`, `match 42 { LIMIT => LIMIT }` returns 42.
The bare arm binds a local, not a constant comparison. This warning requires
a constant in the module's Value scope (including imports) and no competing
lexical declaration of that name in the same function. It skips local
functions, static initializers and nested binding leaves. Use an explicit
comparison when needed. These findings are optional lint evidence only;
`check` and `build` do not apply the rule.

The mixed implementation warning points at the selected `Hash` request.
Related locations identify the handwritten implementations, including
unopened siblings. Suppress it at the request when the two methods agree.
Hash alone remains valid. The rule does not change type checking.

Naming uses Unicode case predicates without normalizing identifiers or proposing
ASCII conversions. The current identifier grammar is ASCII. Leading underscores
are allowed, digits are neutral, snake case rejects uppercase, UpperCamelCase
requires an uppercase first non-underscore character and no internal underscores,
and global constant names reject lowercase.

The two type/constant naming rules use syntax. The other rules require matching
HIR evidence, including trait ownership for method exemptions. Local facts are
available only for bodies that completed under valid shared inputs. A local type
error leaves other healthy bodies eligible; parser/declaration/import or shared
signature errors conservatively disable semantic rules across the snapshot.
Diagnostic truncation cannot turn incomplete facts into valid facts. Syntax rules
can still run on recovered snapshots; required errors always remain errors.

For example, lint reports both the required error in `broken` and the optional
unused binding in `healthy`, while strict compilation still rejects the program:

```text
fn broken() -> i32 { true }
fn healthy() -> i32 { val unused = 10; 42 }
```

## Formatting guarantees and writeback

The formatter covers ordinary declarations, generic/bounded types, use trees,
attributes, statements, places, operators, lists/chains, closures, control flow,
patterns, async/await, propagation, literals and interpolation. Syntax constructs
layout documents, comment attachment is tracked separately, and a dedicated printer
chooses line breaks. See [syntax architecture](../architecture/syntax.md#formatting).

Formatting changes whitespace and optional final commas in supported list roles.
It preserves all other tokens, their order, literal spelling and interpolation
text. The formatter emits an optional final comma when an eligible list uses an
expanded layout and omits it in a flat or hugged list. Eligible lists include
call arguments, value/type/closure parameters, fields, variants and payloads,
array elements, tuple elements, grouped imports, pattern fields and arguments,
and match arms. The formatter preserves interior separators, the required comma
in a singleton tuple, grouping parentheses and the final `..base` of a struct
update without a comma. Commas in generic arguments, attribute arguments, and
`where` clauses retain their spelling. Single-line import groups keep no padding
inside their braces, as in `use pkg::{first, second};`. Comments retain their text/order and
leading/trailing/dangling attachment; prose is not reflowed. In a file or inline
module with items, one blank line follows the last `//!` in the module header,
before the first item's outer docs, attributes or declaration. A doc-only module
gets no extra padding. Within a module, trait,
impl, struct field list or enum variant list, one blank line separates a preceding
sibling (including any trailing comment) from the next sibling's leading `///` block.
In traits and impls, a method is separated from each adjacent member by one blank
line even without documentation. Consecutive undocumented associated types and
constants stay compact. Leading comments and attributes stay with their method;
trailing comments stay with the preceding member. These rules add no padding
before the first member or between undocumented fields or variants. Consecutive
single-line module siblings of the same import, constant, static or type-alias
family stay compact unless there is an authored blank line or a leading item
comment. Block declarations are separated by one blank line before the leading
comments and attributes of the next sibling. In statement blocks, an authored
gap between statements becomes one blank line.

Callable signatures place spaces around `->`. Long argument lists use one
argument per line. When the opening line fits and comments retain their
attachment, a sole block-like argument or a trailing multiline closure can
share the call's opening and closing lines. Long member chains align dot
segments one indentation level beyond the receiver. Broken binary expressions
break after the operator, with continuation indentation determined by precedence.

Complete interpolated strings are preserved verbatim, including physical newlines,
continuation whitespace and delimiter spelling, even when layout requests a
different newline style.
Holes accept only identifiers with optional `:?`, not expressions or comments.
Output has a final newline. Reformatting with the same options is idempotent.

When the printed bytes match the original, the formatter checks cancellation and
returns them without a second parse. For changed bytes, it parses the final
document once. It classifies eligible commas from each actual parse and compares
the retained lexical streams, comment attachment and typed grammar. The typed
comparison keeps the interpretation of
adjacency-sensitive shifts, generic closers and closures. Syntax diagnostics or a
preservation failure prevent writes. Semantic errors alone do not block formatting,
so `fn answer()->i32{true}` is formattable.

Range formatting uses half-open UTF-8 byte spans. A clean selection can expand
to the smallest complete unit or contiguous siblings. With syntax diagnostics,
the formatter can edit one complete top-level item before an independently
malformed sibling. It requires unambiguous comment ownership and stable token
boundaries on both sides. Earlier errors, selections crossing recovery, parser
limits and ranges splitting UTF-8 or CRLF boundaries prevent the edit. The
final parse must retain the item, its grammar and attachment, and the same
later diagnostics at shifted source locations. Text outside the edit stays
byte-identical. Full-document formatting requires a clean parse.

The language server maps ranges on the captured document using UTF-16 and
returns edits only while that document revision and open lifetime match. A
refused range in malformed input returns no edit.

Only changed files are written. Reads retain captured contents, metadata and file
identity; writeback rechecks all three. A sibling temporary file is written,
permissions preserved, contents synced, and the destination revalidated immediately
before replacement. Failed staging/replacement cleans up the temporary file and
preserves the existing source. `--check` stages nothing.

Changed symbolic links (including directory links/junctions/reparse points), files
with multiple hard links and read-only files are rejected without altering their
relationships or permissions. The requested path is retained rather than silently
switching to its referent. Unchanged files need no writeback and succeed even when
linked/read-only. Approved-root read containment still applies. Unix and Windows
have identity-specific implementations; other platforms reject unsupported identity
acquisition. Standalone capture is bounded to 4 MiB per file.

This is per-file replacement, not a project transaction: earlier successful files
can remain written if a later file fails. Concurrent edits observed during capture
or before replacement are errors. A host-controlled filesystem is assumed; there
is an unavoidable interval between final validation and rename, and this is not a
transaction against hostile concurrent mutation. Ownership/ACL metadata beyond
applicable filesystem permissions is not promised.

## Output contracts

Human and short diagnostics go to stderr. Both use one-based line numbers
and UTF-8 byte columns. Short output emits one escaped line per diagnostic,
including its primary label and any distinct root context. A successful
check with no diagnostics is silent in short mode. For example, checking
`fn f() -> i32 { true }` can report the following.

```text
/work/main.kgr:1:17: error[E0229]: return type mismatch in function `f`: expected `i32`, found `bool` (main.kgr)
```

Human output groups labels by physical revision, shows primary ranges with
`^` and related ones with `-`, and previews each suggested alternative as a
group. It reads retained text through the line index. Tabs advance to the
next four-cell stop. Markers follow whole grapheme clusters and escaped
controls, including in cropped excerpts. Narrow terminals can show just
locations and messages. See [diagnostic ownership](error-reporting.md#source-tool-diagnostics).

Color defaults to auto on capable interactive stderr outside CI. A nonempty
`NO_COLOR` disables auto color, including when a nonempty `CLICOLOR_FORCE`
other than `0` requests color on a pipe. Explicit `always` or `never` overrides
these environment defaults for text diagnostics. JSON is always uncolored.

Live progress uses stderr only in human mode with cursor support and at
least 40 columns. Auto disables progress in CI. Explicit `always` overrides
CI suppression but still requires a suitable terminal. The CLI draws at
most once every 50 ms except to restore status after a diagnostic batch.
Color and cursor motion are independent. Quiet suppresses routine status,
product lines and routine summaries. Diagnostics and machine records remain.
Run clears the display before executing and leaves program streams alone.

Persistent human status lines use right-aligned verbs on stderr. A project
run reports the package and version, finished profile and elapsed preparation
time, then the target before script entry. For standalone runs, routine
messages are interactive only. A successful build with both streams attached
to terminals reports artifact and dependency paths on stderr. Redirecting
either stream keeps the text product list on stdout. Short and JSON output
do not contain progress or timing lines.

JSON output is newline-delimited objects on stdout, ending with one summary.
A build emits sorted diagnostics, then one `artifact` per available product
in context and path order. Each has a `context` (package name, explicit root
name or standalone file), `kind` (`kbc`, `kapp`, `unit`, `metadata`,
`mir`, `dep-info` or `aot`), `path` and ordered `dependencies` containing paths.
A `unit` reports its metadata path with the implementation as its dependency. A failed replacement
never advertises the failed destination or its previous contents. Already
published products remain visible even if a later output fails.
Every diagnostic includes `slug`, which is null for lints and operational
errors. Diagnostics also have `type`, `context` (selected root), `code`, `severity`, `message`,
nullable `location` and ordered arrays `labels`, `notes`, `helps` and `suggestions`.
Labels contain nullable `location`, `style` (`primary` or `secondary`) and `message`.
A suggestion has a `message`, an `applicability` of `machine_applicable`,
`maybe_incorrect`, `has_placeholders` or `unspecified` and a nonempty array
of `edits`. Each edit has a validated `location` and a `replacement` string.
If any location fails validation, the entire alternative is omitted with a note.
Locations contain slash-normalized display `path`, `revision`,
`byte_start`, `byte_end`, and `start`/`end` objects with `line` and `column`.
Ranges are end-exclusive; lines and UTF-8 byte columns are zero-based. No
process-local file ID is serialized. A missing/stale revision or invalid range
produces a null location with a note, never an excerpt from unrelated source.

Records sort by display path, byte offset, severity, code, root context and message.
Live human output applies that order within each completed root in selection
order. Static and machine output apply it across the entire request.
Root-dependent diagnostics remain separate. Spanless IO/cancellation errors use the
same envelope. `errors` and `warnings` count diagnostic records after applying the
requested lint policy. One root can have several diagnostics. A denied warning
counts once as an error and an allowed finding contributes to neither total.
Apply the display limit after sorting, once per invocation across all
roots. Denied lints consume the error budget. Warnings, operational errors,
cancellation and [collection truncation](error-reporting.md#diagnostic-recovery-and-collection)
notices remain visible. A final omission notice counts undisplayed collected
errors, even in quiet or short output. Filtering never changes compilation,
eligibility, counts or exit status.

JSON summaries include `errors_by_code` and `warnings_by_code`, objects mapping
each observed code to the number of findings at that final severity. The
boolean `truncated` means a producer exceeded its diagnostic collection
budget. In that case the totals cover the collected records only. A display
limit never sets this flag.

The summary counts selected roots for check, lint, test and build. Both `kg compile`
and `kg build FILE` report `"command":"build"`. One compilation counts once
even with several outputs. Formatting counts captured files. Incomplete
formatting operations and discovery have separate counts. Configuration
failures may have no selected root.
Messages and excerpts are human text; codes and structured positions identify the
machine-readable finding. For a successful standalone check:

```json
{"type":"summary","command":"check","succeeded":1,"failed":0,"incomplete":0,"errors":0,"warnings":0,"errors_by_code":{},"warnings_by_code":{},"truncated":false,"exit_code":0}
```

The summary's `exit_code` matches the process result. Argument parsing errors occur
before a report exists and use the ordinary stderr usage/error path. After
writing a report the command returns its status without printing a second
error. Stream write failures remain errors. A failed compilation never
starts the requested program.

## Static initializer tooling

Formatting preserves module and function-local static declarations. Checking includes every initializer in the checked
closure even when execution never accesses its cell. Eligible initializer bodies
participate in ordinary local/parameter usage lints, including captured reads and
writes. HIR navigation, reference-to-definition facts and lexical/method completion
use `BodyOwner::Static` and resolved static declarations/import aliases; these facts
do not imply that the analyzer implements new semantic LSP handlers.

## KBC disassembly

```sh
kg inspect artifact.kbc
kg inspect artifact.kbc --list-functions
kg inspect artifact.kbc --function 'game::add_one'
kg inspect artifact.kbc --function '@3' > function.txt
kg inspect server.kbc --dep combat.kbc --dep loot.kbc --dep rules.kbc
kg inspect server.kapp --list-functions
```

`inspect` takes one root file and the same explicit `--dep` files as `run`.
All inputs must be regular local files. Inspection resolves bytecode references
using only those inputs and the runner's standard platform records. It does no
project discovery, source lookup, source compilation, provider installation
or execution. It does not accept stdin or fetch URLs.
All modes use the same [complete offline artifact validation](artifacts.md#offline-disassembly-validation)
before emitting normal output. Selecting one function cannot hide invalid code in
another function. Missing dependencies produce a diagnostic without a verified
listing. The summary identifies the delivery kind, root, entry and graph size,
including the contributing dependency and platform records.

- The default prints every script bytecode function in stored program body order,
  including private and generated bodies. Offsets within a body are word PCs.
- `--list-functions` prints the artifact summary and compact function headers:
  numeric selector, qualified identity, retained concrete instance arguments,
  signature, asynchronous body marker, instruction count and encoded word count. It omits
  instruction bodies, descriptors/constants and detailed slot/debug tables.
- `--function` prints one body and its referenced descriptors. The selector is an
  exact underlying qualified name or `@<function-index>`. The numeric index is
  a zero-based slot in the artifact's program-wide body table and can change on
  rebuild or reload. Quote selectors for shell portability.

Static descriptors include declaration identity, semantic and physical type,
visibility, mutability, supplier module and the program-wide initializer selector.
An imported descriptor identifies the initializer by its owning declaration.
Selecting an otherwise-unused initializer still shows
its owning descriptor and referenced layouts. `state=runtime-only` explicitly
means no live cell state/value exists in the artifact; disassembly never initializes
state. Retained initializer source metadata remains diagnostic, not type authority.

Qualified names use package/module/declaration components joined with `::`, with
nonzero declaration occurrences retained as `#N`. Functions without a declaration
identity use their module and stored function name. Matching uses raw text, **not**
the quoted/escaped display spelling, and excludes displayed generic instance
arguments. There is no substring or regex matching. A name must match exactly one
function; ambiguity (including multiple generic instances) reports candidate
headers with numeric selectors and retained type arguments in stored order. Use
`--list-functions` to discover slots and numeric selection for ambiguous or awkward
generated names. Missing names and malformed/out-of-range numeric slots fail.
Native imports expose contracts, not KBC function bodies.

Output is plain UTF-8 text on stdout without terminal styling; diagnostics go to
stderr. Redirect stdout for a file; `-o` is not supported. Repeated selection
switches, combining `--function` with `--list-functions`, extra operands, and
unrelated execution/JIT, project, formatting, lint or message-format flags are
usage errors. No `--offline` flag is needed or accepted: this command is always
offline.

| Status | Meaning |
| --- | --- |
| `0` | Successful output, including final flush |
| `1` | File/read/write/flush failure (including a closed pipe), decoding or validation failure, or function-selection failure |
| `2` | Invalid command arguments |

Validation and selector resolution precede normal output. A later write failure
can leave partial text; rendering stops at the first IO error rather than retrying
discarded buffered output. See [bytecode disassembly output](bytecode.md#disassembly-output)
for instruction indices, references, types and nonauthoritative debug annotations.
The text is deterministic for the same artifact/options, but is **not a stable
machine protocol**. There is no JSON mode, source decompilation, assembler/text
round trip, bytecode editing, MIR/native-code browsing or raw-invalid-artifact mode.
