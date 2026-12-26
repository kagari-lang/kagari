# Kagari Module Loading Specification

This document defines how source files, module ids, imports, package roots, and bytecode artifacts are resolved.
Module execution semantics are defined in [modules.md](modules.md).
[Activation](module-activation.md) defines lazy static cells and compatible
publication equally for source-built and source-free programs.

## Design Goals

- make module identity stable across source loading, bytecode artifacts, hot reload, and diagnostics
- keep import resolution deterministic
- support single-file scripts and package-style projects
- load verified package graphs (`.kbc`) and applications (`.kapp`) without parsing source
- make static storage installation-owned and checked, with no implicit initialization on import
- keep host embedding policy in control of file-system access

## Module Identity and Package Roots

`ModuleIdentity` identifies a module by its opaque package ID and ordered path
segments. A package root has no segments; `mod combat` adds `"combat"`.
The segments together may contain at most 65,535 UTF-8 bytes, excluding the
package and display separators. Constructing, extending or decoding a longer
path returns an error. The separate 64-segment limit is enforced by source
validation, declaration-name construction and portable decoding, not by
`ModuleIdentity` construction itself.
The wire record still contains the package string and a sequence of strings;
shared storage, offsets and the process-local hash are not serialized.
Physical source origins and file revisions are separate diagnostic inputs. Runtime
handles and epochs identify an installation/generation, not another source field
inside `ModuleIdentity`. [Package identity](packages.md#package-identity) defines
source-derived families and exact selections. Linking returns a `Program`. Public paths
resolve through its checked namespace, not source acquisition or physical
executable slots. `into_shared()` enables publication. The [embedding specification](embedding-api.md#installed-programs-and-public-paths)
owns that API, and the [activation specification](module-activation.md#live-installations-and-call-selection)
owns its lifecycle and call selection.

An approved filesystem directory or virtual source tree supplies package inputs.
Filesystem packages use their canonical manifest paths as origins; a host supplies
source IDs for its virtual projects and exact host packages. The manifest and caller's
dependency catalog define available source packages. Installed native APIs are explicit
engine inputs. A root cannot grant native registration privileges through its name
or source contents.

Single-file embedding needs no manifest and synthesizes a distinct unnamed root
whose package identity derives from the normalized source name. Hosts requiring
identity across file moves can supply explicit module bindings. Moving a filesystem
package changes its compiled identity, not its workspace-relative lock locator.

## Source Discovery and Imports

Sources use `.kgr`. A package's manifest selects one root, defaulting to
`src/lib.kgr`. Discovery parses `mod` declarations before HIR analysis; it does
not recursively compile every file in a directory.

For `mod foo;`, exactly one of `foo.kgr` and `foo/mod.kgr` must exist relative to
the declaring module's directory. Both is an ambiguity; neither is a missing
module. Children of `foo.kgr` are found beneath `foo/`, as are children of
`foo/mod.kgr`. `mod foo { mod bar; }` searches `foo/bar.kgr` or `foo/bar/mod.kgr`.
Inline modules share their containing physical source and retain their own logical
path. Duplicate module identities or duplicate canonical physical sources are
rejected. Undeclared files are ignored. Virtual inputs follow the same rules.

Manifest, graph, traversal, source-byte and module-count limits bound acquisition.
Filesystem inputs enforce canonical containment in the approved root, including
symlinks. Discovery/capture errors and cancellation discard the candidate; source
handoff publishes the complete immutable closure atomically. HIR does no IO.

Imports use logical paths, not arbitrary string filesystem paths. `crate`, `self`
and `super` select source namespaces; a direct dependency alias selects the exact
root bound by that importing package. Transitive packages are accessible only
through declared direct dependencies or accessible re-exports. Workspace siblings
are not an ambient import search path. Installed provider aliases/preludes remain
explicit analysis inputs. [Module name precedence and visibility](modules.md) own
resolution; there is no separate loader fallback order.

## Builtin Modules

Source frontends use shared library assembly to put the
[packaged core and alloc modules](builtins.md#namespaces-and-prelude) into the
complete source snapshot under stable module identities, without searching a
checkout or installing a runtime. Core and alloc supply no prelude. Optional
`kagari-std` modules come from explicit SDK selection or, for editor analysis only,
from the [declaration export tree](packages.md#editor-declaration-exports). Only
`library/core` supplies modules in `kagari-core` and `kagari-alloc`; other inputs
cannot extend or replace them.

## Bytecode Artifact Loading

A linkable `.kbc` root and its explicit package dependencies form one Program.
A `.kapp` includes the application packages and requires a root entry. Both
forms load without source or package configuration. They still require their
declared platform contracts. Only a package graph can require custom services.
Bounded decoding and executable verification validate its identities, formats,
root/member graph, public exports, layouts and call contracts before publication.
Required Native/Host bindings must match installed contracts, including Runtime's
built-in core/alloc contracts from the [verified core image and map](standard-declarations.md#core-image-and-bindings).
The application artifact cannot supply that bootstrap authority. Runtime ownership,
debug policy and reload compatibility remain independent checks; fingerprints do
not bypass them. [Artifacts](artifacts.md) owns the exact envelope/linking contract.

A host selecting a stored build product must also match its expected inputs.
Source-free execution does not fetch current package versions or compare against
an ambient checkout. Invalid artifacts never execute; choosing to rebuild instead
belongs to host/tool policy.

## Source Analysis and Build Products

Each analysis request parses and lowers current source inputs and checks the stages
it requests, without consulting previous source parses or semantic results. Inline
modules share the physical parse within the request, and retained snapshots remain
queryable without a new request. Validated registration metadata can be retained independently; its HIR is
allocated afresh. Generated documents are ordinary source inputs to an editor
request, not retained parses attached to registrations.

[Package build inputs](packages.md#build-inputs-and-updates) define complete
closure/environment identity and affected-root reporting. Current CLI shared storage
addresses emitted products but does not skip source checking or compilation. Future
persisted compilation caches must also account for actual compiler revisions/options
and continue executable validation.

## CLI Loading

The CLI uses the same loader model as embedded hosts.

The `kagari-cli` package provides one executable, `kg`. It requires a
subcommand. See [CLI help and source tools](toolchain-tools.md) for help,
formatting, linting and offline inspection.

- `kg check [FILE.kgr]` checks a file or the selected package closures;
  `kg check --syntax-only <FILE.kgr>` parses just that file.
- `kg build` emits one linkable root package per selection. Under each root the
  CLI reports the paths of its required dependency files. A shared dependency
  appears once per graph even when several packages import it.
- `kg build --app [-o <OUT.kapp>]` packages each selected root with its own
  application dependencies. Each root requires a valid `main` and supports
  only standard platform requirements. The resulting applications run
  independently with a compatible Kagari installation.
- `kg build [--app] <FILE.kgr>` compiles a standalone source. The default output
  is `<stem>.kbc` next to the source, or `<stem>.kapp` with `--app`. Explicit
  bytecode output paths must have the extension for the selected kind.
- [`kg compile <FILE.kgr>`](toolchain-tools.md#explicit-root-compiler)
  follows declared modules without project discovery. Use `--single-file`
  to read only the named file.
- `kg run` builds or reuses the selected package and invokes its `main` entry.
  `kg run <FILE.kgr>` compiles and runs a standalone source file.
- `kg run <ROOT.kbc> [--dep <PACKAGE.kbc>]...` and `kg run <APP.kapp>` validate
  and execute the root entry without reading manifests or source files. Use the
  same inputs with [`kg inspect`](toolchain-tools.md#kbc-disassembly) for offline
  validation and disassembly without execution.
- `kg build --aot <FILE.kgr> -o <OUT_DIR>` builds a native bundle;
  `kg run --aot <BUNDLE_DIR>` is the only route that loads one. It is an explicit
  [trust decision](aot.md#bundle-and-trust-contract), not directory auto-detection.

Without `--aot`, an explicit `run` target must be a regular `.kgr`, `.kbc` or
`.kapp` file. Unsupported extensions and directory operands are usage errors
(exit 2). Bytecode commands compare each file's suffix against its header.
Mismatches, missing or unreadable files and invalid graphs fail before execution
(exit 1). `--dep` accepts only package files and cannot supplement a `.kapp`.
`--jit` and `--no-jit` apply only to `run` without `--aot`. The CLI `jit`
feature enables native preparation for both source and verified bytecode.
See [native execution options](toolchain-tools.md#native-execution-options).
Project options cannot be combined with an explicit target.

For project commands, find the nearest `Kagari.toml` from the invoking directory,
or use `--manifest-path <Kagari.toml>`. The package loader discovers the owning
workspace and applies member/default-member rules. `-p` / `--package NAME` may be
repeated; `--workspace` selects all members and is mutually exclusive with `-p`.
Project `run` and `build -o PATH` each require exactly one selected
package. Building a library as a package requires no `main`.

The shared root `Kagari.lock` covers all workspace members even when only one is
checked/built. `--locked` prohibits graph changes and requires a lock; `--offline`
prohibits network acquisition; `--frozen` combines both. Current acquisition is
local only. Source-only edits may be rebuilt under an unchanged locked graph.
The CLI supplies no implicit immutable host packages or remote package registry.

The CLI admits declared local inputs under the invoking filesystem anchor (a
Windows drive/share root, or `/`); `--input-root DIRECTORY` narrows that read root.
Embedding hosts supply their own approved providers. Only declared module trees
and dependencies are captured, with the loader's canonical-path and resource limits.
Workspace ownership, dependency names and source visibility remain package/HIR rules.

Project `build` publishes a [complete generation](toolchain-tools.md#managed-build-products)
under `<workspace>/target/kagari/` by default. Use `--target-dir DIR` to
select another parent. An explicit `-o PATH` requests an additional copy
of the selected root. See [build inputs and updates](packages.md#build-inputs-and-updates)
for the identities of the generation and its products.

Project `run` builds or reuses the same [verified package and dependencies](toolchain-tools.md#exact-build-reuse)
as project `build`. It links that in-memory program without reopening exported
paths or printing a `built` path. Running an explicit source file prepares
verified code directly without publishing a product. Both project commands use
the same package acquisition, lockfile policy and structured registrations.
Neither reads or writes generated Native declarations. `run --output` is invalid.

Module reload remains a host-managed embedding operation. CLI convenience behavior
must not define different language semantics from embedding behavior.

## Security

Module loading observes security policy.

The host controls:

- readable source roots
- writable artifact cache roots
- available dependency packages
- whether bytecode artifacts may be loaded
- whether debug metadata may be loaded
- which explicit host load/reload operations are available

Scripts do not receive unrestricted file-system access through import syntax.

## Hot Reload

Reload targets the existing `Program` installation and preserves its checked module
identities. Equal compiled names or diagnostic labels never select another
installation. Publication returns unit success; existing Program/Module handles
observe the latest contents. [Namespace continuity](module-activation.md#public-namespace-continuity)
defines compatibility for retained modules and public paths.

The reload candidate may come from:

- changed source
- a changed `.kbc` root with its matching dependencies, or a changed `.kapp`
- host-supplied virtual source
- generated module content

Reload validation is performed by the runtime before publication.
The loader supplies source and artifact identity data needed for diagnostics and dependency checks.

## Acceptance Criteria

Module loading is complete when:

- logical module identities survive checkout relocation and agree across source and artifacts
- imports resolve deterministically through package roots and host-provided dependencies
- duplicate module paths are rejected
- invalid artifacts and mismatched installed contracts are rejected before execution
- stored product selection respects build-input fingerprints, and loading independently
  checks [artifact compatibility](artifacts.md#compatibility-rules) against runtime and installed contracts
- CLI loading and embedding loading share the same semantics
