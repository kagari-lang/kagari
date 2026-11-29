# Source packages and workspaces

Kagari distributes packages as source and compiles a selected package together with
its declared dependencies into one Program. Each package has one unnamed root
module and may expose many host-callable functions. There are no separate library
or executable targets, independently compiled package libraries or binary linker.
Loading a Program does not execute a function or initialize module state.

`kagari-package` owns acquisition and graph resolution. HIR checks an immutable
source environment; executable loading and calls do not read manifests, fetch
packages or update locks. [Module loading](module-loading.md) owns source discovery,
CLI commands and artifact handling; [modules](modules.md) owns names and visibility.
See the [runnable workspace](../../examples/package-workspace/README.md) and
[SDK host](../../crates/kagari/examples/package_workspace.rs).

## Manifests

A package uses `Kagari.toml`. Unknown fields and unsupported source kinds are errors.
The default root is `src/lib.kgr`; `root` can select another `.kgr` file.

```toml
[package]
name = "gameplay"
namespace = "example/gameplay"
version = "1.0.0"
root = "src/lib.kgr"

[dependencies]
rules = { package = "combat-rules", path = "../combat-rules", version = "1" }
service = { package = "service-api", host = "approved/service", version = "2" }
```

Each dependency has exactly one `path` or `host` source, optional `package` and
optional semantic version requirement. `package` defaults to the dependency key.
The key is the importing package's alias, not the dependency's identity. Package
names may contain hyphens; import aliases must be language identifiers. Keyword
aliases and conflicting installed-provider aliases are rejected.

A path is relative to the declaring manifest, within the caller's approved input
root. `..` can reach an approved sibling; it cannot escape that root. Canonical
filesystem containment and duplicate physical-source checks apply, including to
symlinks. Filesystem acquisition assumes host-controlled concurrent mutations; it
is not an OS sandbox or a transactional filesystem snapshot. Virtual trees supply the same normalized relative paths. Requirements
check the supplied package's name/version; they do not initiate a registry search.
Registry strings, Git sources, features, build scripts, macros, target selection
and package-metadata inheritance are outside the supported manifest surface.

A `host` key names an immutable `HostPackage` in the caller's explicit catalog.
It supplies source, a logical family and an exact revision. Its dependencies must
also use host keys; a virtual path/workspace layout instead uses `VirtualSources`.
The content digest covers the manifest and every supplied file. Reusing an exact
selection with different content is rejected, including against retained locks.
Host source packages do not register native Rust code. Native declarations and
runtime implementations remain separate, explicitly installed contracts.

## Editor declaration exports

On initialization with `Kagari.toml`, the language server reads generated `.kgr`
only from the dedicated `target/kagari/declarations` directory by default. Set
`declarations_dir` as a top-level key in that project manifest to override it,
relative to the manifest. At editor startup, an absent default directory means no
exports; an absent explicitly configured directory is an error. The [SDK's
`export_project_declarations`](standard-declarations.md#engine-source-presentation)
uses the same directory resolution without loading project sources or resolving
dependencies. It requires a valid manifest even when using the default directory.
The editor does not build or run the Host. The editor resolves local project edges without reading
or publishing `Kagari.lock`; generated files are not a substitute for locked inputs.

```toml
# Optional top-level override, before any tables:
# declarations_dir = "target/editor-api"

[package]
name = "gameplay"
namespace = "example/gameplay"
version = "1.0.0"

[dependencies]
game = { package = "acme-game", host = "acme-game" }
```

For editor analysis, a `host` dependency binds its declared alias (`game`) only
when the decoded export tree contains the exact `PackageId` from `host`
(`acme-game`). Neither the alias nor the `package` name is a lookup key for the
export. For example, `game::api::number()` can resolve to the declaration in
`acme-game/api.kgr` under the export directory, even if the Host package has no
exported root file. The tree carries no package versions or acquisition metadata;
it does not satisfy ordinary `HostPackage` resolution, provide Rust bindings or
alter the package lock.

Add a `declaration_imports` table to the project manifest only if a generated
importer needs an ordinary package alias. For example, if the generated
`acme-game` declarations refer to `health_api::traits` using a direct
`PackageDependency` named `health_api` targeting `acme-health`, add:

```toml
[declaration_imports."acme-game"]
health_api = "acme-health"
```

The table key is the exact, unencoded ID of the generated importing package,
not `game`. Within the table, the key is the alias written in generated source,
and the value is the exact target package ID. Use the same source name the
importer supplied at [export](standard-declarations.md#engine-source-presentation).
It must be an ordinary identifier, not a keyword or `_`. An entry applies only when both
packages are present in the generated tree; it cannot bind a target found only
in authored project source or add an alias to authored importers. Filenames and
canonical IDs create no hidden aliases; authored files use their own declared
dependencies and both routes retain ordinary bundled-core scopes and access checks.

Clients supporting dynamic `workspace/didChangeWatchedFiles` registration refresh
automatically. If a parent of the export directory is missing, the server watches
only the first missing ancestor by its exact path. As parents appear, it requests
a new registration; once the parents exist, it watches the export root itself and
its descendants. This reaches the first export under an ignored `target` without
watching unrelated build output. The server retires the old registration only
after the client acknowledges its replacement and rescans on acknowledgement to
pick up changes during the handoff. Clients without dynamic registration can send
the parameterless `kagari/refreshDeclarations` request after export.

A rescan replaces the discovered files and their scopes together. Watched scans
treat a temporarily absent directory as empty, even for an explicit path; manual
refresh, like startup, requires an explicitly configured directory to exist. No
completion marker separates batches: a partial tree may produce diagnostics until
a later scan observes the settled files. Reinitialize to pick up manifest edits.

Opening a new or changed export before its notification triggers the same validated
tree scan. The editor opens the normalized physical file read-only only if the
supplied text matches its captured contents; it never creates an editable overlay
for the export. Two different files cannot claim one module in a context. A failed
scan leaves the prior inputs intact. A successful one preserves unsaved authored
overlays; retained analysis snapshots still own their bytes, ranges and scopes.
Go-to-definition uses the real file URI, not a promise that old bytes remain on disk.

## Workspaces

A root may contain `[workspace]` alone (a virtual workspace) or both `[workspace]`
and `[package]`. Standalone packages also work. A virtual workspace cannot declare
ordinary `[dependencies]` because it has no root package.

```toml
# game/Kagari.toml
[workspace]
namespace = "example/game"
members = ["gameplay", "rules"]
default-members = ["gameplay"]

[workspace.dependencies]
rules = { package = "combat-rules", path = "rules", version = "1" }
```

```toml
# game/gameplay/Kagari.toml
[package]
name = "gameplay"
version = "1.0.0"

[dependencies]
rules.workspace = true
```

Workspace membership supports `members` patterns, `exclude` and `default-members`.
In-workspace path dependencies join the member set unless excluded. Discover the
owning workspace through parent manifests or explicit `package.workspace`, relative
to the member manifest. A package has one owner; nested workspaces are not merged.
External members require consistent ownership and approved filesystem access.
Duplicate member names and duplicate physical manifests are errors.

Inheritance is explicit and must be exactly `{ workspace = true }`. It cannot be
combined with member-local source, package or version overrides. An inherited path
uses the workspace root as its base; a member-local path uses that member's directory.
Missing inherited entries are errors. Defining a workspace dependency neither
adds it to every package nor grants import access through workspace membership.

Default selection is the invoking member, or at the workspace root:

1. `default-members`, when declared;
2. the root package, if present;
3. all members of a virtual workspace.

Default members must belong to the resolved member set. Explicit selectors choose
packages by unambiguous member name; selecting the whole workspace builds independent
Programs. A run command requires one root. For example, `gameplay` and `simulator`
can each depend on `rules`; their Programs include their respective source closures,
not each other's functions or trait implementations. Membership creates no runtime
instance, shared heap or cross-Program atomic update boundary.

## Portable identity

A standalone acquisition root declares `package.namespace`; a workspace root
uses `workspace.namespace`. The host may supply the namespace through loading
options. If both are supplied, they must agree. Members inherit their owning
root's namespace; independent acquisition roots supply their own. There is no
fallback to cwd, an absolute checkout path, a display name or a random process ID.

The logical family is `PackageFamily { namespace, directory, name }`. `directory`
is a normalized locator relative to the namespace's acquisition root. External
members can use locators such as `../external`; the locator does not grant IO
permission. A domain-separated BLAKE3 hash of length-delimited fields becomes the
common `PackageId("source-package:<hex>")`. Moving the whole checkout preserves
identity; moving a package within its root changes its family. Same-name packages
from different namespaces/directories remain distinct nominal owners.

`PackageSelection { family, version, revision }` identifies one graph node.
`revision` distinguishes mutable local inputs from host-promised immutable revisions.
Compilation capture and editor scopes use the same opaque selection fingerprint:
BLAKE3 over the canonical package ID, version and tagged source revision. Its
hexadecimal display is not a lookup key. Scopes supplied without a source package
selection carry no fingerprint. Source bytes and dependency aliases are tracked
separately. Local content changes do not change lock identity.
Runtime generations belong to individual installations, not package
versions. Matching logical identities never authorizes mixing exact selections
or bypassing runtime compatibility and ownership checks.

Modules use `ModuleIdentity { package, path }`; the root path is empty. Declaration
identity extends the owning module with its declaration path and kind. Physical
source origins and spans support diagnostics, independently of portable identity.
A source namespace cannot spoof an installed provider: source families occupy their
own identity domain, and handoff rejects provider identity/alias collisions.

## Graph resolution and locking

The shared root `Kagari.lock` covers all workspace members and all their dependencies.
Package selection determines which captured closures are checked/built, not lock
coverage. Invalid member configuration or unavailable dependencies can therefore
block a selected-member build. Unrelated source bodies remain outside its analysis.

The graph records exact selections and importer-local alias edges. Ordinary package
dependency cycles are rejected; legal module-reference cycles are unchanged. A
Program closure admits one selection per logical family and reports conflicts with
dependency chains. Different disjoint closures in the shared graph may select different
revisions. This does not enable simultaneous revisions within one Program or implement
a remote version solver. Diamond dependencies share the same exact node.

The editor keeps exact local selections in one workspace graph and analyzes each
requested file in its owning selection's closure. Modules keep their canonical
family `PackageId` and module path. If `game` selects `rules` v1 and `tools` selects
v2, the two versions can even share one physical `rules.kgr`: its `FileId`, text
revision and unsaved overlay are shared, but `backend::verify` inside it resolves
through each version's own dependency edge. Closing the overlay restores the disk
base in both contexts; snapshots taken before close retain the edit.

For a query on the shared file with no importer hint, go-to-definition returns a
location only if every owning context resolves to the same physical file and range.
Diagnostics for an open editable file combine the owning contexts' results without
repeating identical messages. Joining both selections in **one** member's declared
closure still fails at acquisition, even if its source never mentions `rules`.

| Mode | Behavior |
| --- | --- |
| Ordinary load | Preserve available valid locked selections and resolve required configuration changes |
| `locked` | Require an existing lock and reject any required graph change |
| `offline` | Prohibit remote acquisition; local graph changes are still allowed |
| `frozen` | Combine locked and offline policy |

All currently supported sources are local or explicitly supplied. An unavailable
locked exact revision fails instead of silently selecting a replacement. A source-only
edit to a local package changes its captured fingerprint without changing the graph
lock. Manifest, selection and alias-edge changes may require a lock update. A lock
alone does not freeze mutable checkout contents. Hashes establish content identity,
not trust or native installation authority.

`ProjectInputs::load` is read-only. It returns the workspace, graph, candidate lock
and selected Program captures. `Lockfile::publish` explicitly publishes the candidate
atomically under the requested policy; cancellation/errors do not publish partial
files. CLI project commands perform that publication. Runtime APIs never do so.

`ModuleDiscovery` retains successfully captured files, all parse diagnostics and
acquisition errors. `ProjectDiscovery` resolves once and records each selected
root's capture outcome. Only a complete discovery/capture converts to `ModuleTree`
or `ProgramInputs`; `ProjectInputs::load` retains its strict all-selected-roots
behavior. Missing/ambiguous modules and physical aliases never become valid inputs.
Check/lint may report incomplete roots and continue independent complete roots,
without publishing a lock for a partially acquired request. Manifest/resolution
failure is still request-wide.

The workspace loader's `MemberDiscovery::Declared` policy selects explicit workspace
members/default-members and the root package without importing implicit local path
dependencies. Formatting uses this policy; ordinary resolution uses
`WithLocalDependencies`. This is one manifest/member loader with an explicit policy,
not a separate interpretation of package syntax. See [source-tool selection](toolchain-tools.md#commands-and-selection).

## Checking and host entries

Package acquisition follows declared dependencies. Module discovery follows `mod`
declarations; unrelated directory files are not modules. Checking a participating
module includes its uncalled function bodies.

**Impl participation follows resolved references.** A manifest entry makes a
package available by name; it does not add its impls to method lookup or overlap
checks. `use extension as _;` includes the provider without binding a local name.
A resolved `extension::Tag` in a signature or a call to `extension::marker()` also
includes it; a path resolving to a same-named local module does not. References
through other participating packages count transitively. If two referenced
providers supply overlapping impls, checking reports the overlap. Compiler and
editor use the same HIR graph. Its participating packages contribute all their
modules, not only the one that supplied the referenced name. An acquired but
unreferenced dependency can have file diagnostics without blocking this program.

The impl’s package, not its module path, workspace, dependency alias or registration
origin, is the ownership boundary for the [trait orphan rule](traits.md#coherence-guidance).
A sibling module can implement a package-owned trait; importing or re-exporting
a foreign trait does not make it local.

Dependency aliases name only direct dependencies of the importing package. Public
re-exports can provide accessible paths to dependency items without changing their
canonical declarations. `crate`, `self` and `super` remain within their package;
`pub(crate)` permits package-wide access. [Visibility and precedence](modules.md)
apply to each component; there is no ambient source-package fallback search.

Public non-generic script free functions are callable entries, even without script
callers. Public module paths and re-export aliases are retained as a finite namespace
graph, including cycles. Generic source templates are specialized by checked source
calls; hosts use concrete non-generic script wrappers. Installed-native APIs likewise
need script wrappers for this Program export mechanism. No runtime generic
instantiation is introduced.

For example, one Program can expose `on_login`, `tick` and `damage` without three
build targets. `pub use private_impl::calculate as damage` exposes a public declaration
through a private implementation module; ordinary host lookup cannot access the
private path. Whole-Program VM/SDK entry execution selects paths from the root;
ordinary sync/async function and object-type binding instead starts at the supplied
live Module, without root fallback. See [host paths](embedding-api.md#installed-programs-and-public-paths).
`ProgramEntry::Main` separately selects
the root's non-generic zero-argument `main`; the convention grants no other private
lookup. Libraries need no `main` to check, build or serve public host calls.

Executable reachability retains all these exports. MIR and bytecode carry canonical
target identities, concrete slots and signatures; bounded source-free verification
checks them before loading. Host calls use this verified evidence, not private
bytecode display-name searches or source analysis. Calls still validate argument,
result, runtime ownership and generation contracts.

## Build inputs and updates

`ProgramInputs` captures one complete source/selection/alias closure. SDK
`KagariEngine::compile_package` atomically supplies that capture to its source
session and uses the normal checked-program/artifact pipeline. Unchanged sources
can retain file IDs/revisions and query products under their ordinary validity
contracts. Retained checked results and snapshots keep their original inputs;
separate sessions can retain independent query state for different roots.

The SDK's package input fingerprint combines:

- exact source bytes, module membership, selections and dependency aliases;
- scoped registration contracts, including Host schema and callable requirements;
- parser, constant-evaluation and diagnostic limits;
- the compiler contract identifier.

Provider identities use portable records, not process allocation numbers. Physical
tooling origins and runtime callback captures are excluded. HIR owns cached provider
encoding and invalidates it on environment-setting changes. Checked results retain
the identity of their actual environment. Artifact output identity also includes
emitted bytes; input hashes alone grant no executable validity or compiler-revision
compatibility promise. Current CLI storage always checks and compiles its inputs.

`PackageBuildSet::capture` snapshots selected roots with their complete input keys.
`changes_since` reports newly selected/changed families in `rebuild` and deselected
families in `removed`. Comparing complete closures propagates dependency changes
without a second mutable reverse index. A dependency body, generic implementation,
constant, alias or version change affects its selected dependents even when callable
signatures remain unchanged. Unrelated sibling roots stay unchanged; an engine
provider/settings change conservatively affects every selected root.

The host maps these families to its installations, compiles changed inputs and
uses the existing reload API. Keep the engine environment unchanged while preparing
candidates, or compare the resulting checked key. Advance an installed baseline only
after successful publication. A removed family does not automatically unload an
installation. Multiple instances and cross-Program updates remain host-coordinated.
Reload compares frozen contracts, public paths, retained demands and local static
initializer expressions/bindings; failed candidates leave current code and state usable.
Created closures/Futures and admitted frames/queues retain exact bodies, while
ordinary inner calls and existing named bindings select current implementations.
Publication requires a host-top-level synchronous boundary; parked work may remain.
See [activation](module-activation.md).
