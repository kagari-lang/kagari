# Source packages and workspaces

Source compilation selects a package and its declared dependency graph.
Each package has one unnamed root module and may expose many host-callable
functions. There are no separate library or executable targets in a source
manifest. [Binary distribution](toolchain-tools.md#distributing-bytecode)
can still use a root and matching package companions. Loading a program
does not execute a function or initialize module state.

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
version = "1.0.0"
root = "src/lib.kgr"

[dependencies]
rules = { package = "combat-rules", path = "../combat-rules", version = "1" }
service = { package = "service-api", host = "approved/service", version = "2" }
```

Package names contain 1 to 256 ASCII characters. Start with a letter or
underscore and continue with letters, digits, underscores or hyphens. A lone
`_` is invalid. See [creating a package](toolchain-tools.md#creating-a-package)
for directory-based defaults.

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

A `host` key names an immutable `HostSourcePackage` in the caller's explicit catalog.
It supplies source, a logical family and an exact revision. Its dependencies must
also use host keys; a virtual path/workspace layout instead uses `VirtualSources`.
The content digest covers the manifest and every supplied file. Reusing an exact
selection with different content is rejected, including against retained locks.
`VirtualSources::with_display_prefix("net://app/")` labels `src/lib.kgr`
as `net://app/src/lib.kgr` in diagnostics and retained source. The prefix
must contain non-whitespace text and no control characters. A trailing slash
is supplied if absent. Host source packages default to
`host://packages/<package-id>/` unless given an explicit prefix. Labels affect
origin-sensitive reuse but leave canonical keys, family IDs and portable
content digests unchanged.

Host source packages do not register native Rust code. Native declarations and
runtime implementations remain separate, explicitly installed contracts.

## Reloadable domain packages

The [domain libraries](../../library/packages/) are ordinary source packages,
not standard modules. Use a local path under the approved root and an import
alias such as `graph` for `kagari-graph`. Each package is version `0.1.0`.
Build the consumer and dependency together and ship its matching `.kbc`
companion. No custom Native registration, implicit downloads or package-name
dispatch are involved. Compatible edits follow [ordinary publication](module-activation.md#reload-scope).

- `kagari-linalg` (Core/Alloc): `Vec2`, `Vec3`, `Vec4`, `Quat`, `Mat3` and
  `Mat4` are value snapshots with `f32` components and ordinary floating-point
  evaluation. `Quat` uses `(x,y,z,w)` with scalar `w` and Hamilton multiplication,
  without implicit normalization. Matrices store rows and act on column vectors:
  `a.mul(b)` applies `b` first. `IVec2` uses `i32` with checked addition.
  `Rect` uses half-open bounds; `Aabb2` uses closed bounds, so touching boxes
  intersect. Coordinates must be finite and minima no greater than maxima.
- `kagari-visual` (Core/Alloc): `Color` packs unpremultiplied RGBA8 as
  `0xRRGGBBAA` independent of byte order. Interpolate encoded channels with
  nearest rounding (ties upward). `Easing` uses normalized `f32` time;
  clamp inputs to `[0, 1]` and reject NaN before interpolation or easing.
- `kagari-graph` (Collections): vertices are zero-based dense indices.
  `UnionFind` joins components by size. Dijkstra and A* search directed edges
  with nonnegative `u64` costs. Return `None` for unreachable goals and reject
  cost or priority overflow rather than wrapping. A* requires a stable
  admissible heuristic, zero at the goal. Kahn returns `None` on a cycle.
  Invalid indices trap. Check both endpoints before adding an edge or searching.
  A* then checks the heuristic length and goal estimate, even for a zero-cost
  path from a vertex to itself. Searches use private working state, not scratch
  stored on the graph.
- `kagari-spatial` (Collections): `SlotMap` keys identify an insertion by
  slot and non-repeating actor-local generation. Removed or foreign keys
  miss, including after slot reuse; exhaustion traps rather than wrapping.
  `CellGrid::from_cells([(i32, i32)])` snapshots one integer cell per point.
  `nearby(x, y)` returns a fresh `Vec<u64>` of original point indices in
  the center and its eight neighboring cells. Clip at the `i32` limits;
  never wrap. Visit cells by increasing y, then x, preserving input order
  within each cell including duplicates. Rebuild after movement. This is
  a neighborhood query, not an exact Euclidean distance test.
  `Noise` is a seeded deterministic 2D lattice sampler, not a random stream.
  Adjacent cells agree exactly at their shared edge for the same offset along it.

## Authored Native provider captures

Host source packages receive no ambient Native or Std convenience aliases.
Explicit [provider imports](embedding-api.md#package-inputs) select an exact
family and enter its package environment and the provider fingerprint. For
example, two host packages named `kui` with different source IDs can have
different imports. Visibility alone grants no callback authority.

For a manifest-based application, acquire [ProgramInputs](../../crates/kagari-package/src/snapshot.rs)
and use `SourceSession::compile_package`. The selected graph supplies the
physical documents, package identities and direct dependency aliases. A name in
an importer is not the provider's declaration identity.

For separately supplied providers, extend the session with
[`SourceSession::with_providers`](../../crates/kagari/src/engine/source/exports.rs).
Pass a `SourceSnapshot` with package scopes and the matching trusted
`ExecutableModule` records. The checked capture pins that source profile.
A caller snapshot must resolve the provider through its own package environment;
installing a Rust callback cannot add an import to the caller.

Independently authorize and bind the closed declarations through `HostPackage`
and link the verified program with the resulting engine. Neither an editor export
nor a matching source signature grants execution authority. See the
[embedding API](embedding-api.md#authored-source-providers) and the
[provider and caller snapshots](../../crates/kagari/examples/typed_native.rs).

## Editor declaration exports

With `Kagari.toml`, the language server always inspects the project's declaration
export directory. It defaults to `target/kagari/declarations`; set the top-level
`declarations_dir` key to override it relative to the manifest. The [SDK's
`export_project_declarations`](standard-declarations.md#engine-source-presentation)
accepts authored `&[ModuleDecl]` and uses the same directory resolution without
loading project sources or resolving dependencies. It requires a valid manifest even
when using the default directory. The editor does not build or run the Host. It
resolves local project edges without reading or publishing `Kagari.lock`; exports
are not a substitute for locked inputs.

```toml
# Optional top-level key, before any tables:
# declarations_dir = "target/editor-api"

[package]
name = "gameplay"
version = "1.0.0"

[dependencies]
game = { package = "acme-game", host = "acme-game" }
```

For an SDK package projection, `Engine::export_package_declarations` selects one
ordinary root by its workspace-relative member key. It publishes the selected
host trees under their `source-package:<hex>` IDs alongside Native declarations.
The generated profile maps host keys to those IDs and records importer-specific
package aliases, including explicit provider edges. Local source dependencies
still come from current manifests. A missing projected key cannot bind a
same-named Native export. For example, `kui = { host = "ui" }` binds `kui` to
the selected family of `ui`. That package can resolve `api::points()` through
a provider import for `kui_native` without giving `api` to a sibling.

Without a package projection, a `host` dependency binds its declared alias (`game`) only
when the decoded export tree contains the exact `PackageId` from `host`
(`acme-game`). Neither the alias nor the `package` name is a lookup key for the
export. For example, `game::api::number()` can resolve to the declaration in
`acme-game/api.kgr` under the export directory, even if the Host package has no
exported root file. The tree carries no package versions or acquisition metadata;
it does not satisfy ordinary `HostSourcePackage` resolution, provide Rust bindings or
alter the package lock.

The analyzer embeds Core, Alloc and Std. By default, new projects, loose files and
untitled buffers can use all authored modules without a Rust build. An
explicit local `std` alias takes precedence over the default alias. Provider
packages receive no implicit Std imports. The editor rejects declarations
owned by `kagari-core`, `kagari-alloc` or `kagari-std`. Regenerate older
exports that included standard source.

To match an installation, call `Engine::export_declarations`. It writes only
custom Host sources into the tree and places `std-profile.toml` beside
`declarations/`. A directory named `editor-api/` uses the sibling
`editor-api.std-profile.toml`. A project can instead maintain its own profile
beside a raw export or without any export. For example, in
`target/kagari/std-profile.toml` use

```toml
modules = ["json"]
```

This includes Collections and `Vec` because JSON depends on Collections.
Math and `FloatMath` are absent. The names are `collections`, `math`, `json`,
`random`, `debug`, `io`, `log`, `time`, `bytes` and `digest`. Random also
requires Collections. Bytes includes `std::binary`, `std::hex` and `std::base64`.
`modules = []` leaves only Core and Alloc. Outside standalone SDK directories,
an absent profile enables all available groups in the editor. The SDK's `stdlib`
selection includes six groups and leaves Log, Time, Bytes and Digest opt-in.
A profile only changes tooling visibility. It cannot install services, authorize
calls or change executable package resolution.

The SDK marks generated profiles and records a digest over the selected
names, package projection when present, canonical paths and exact document bytes. Re-export them as a unit.
An invalid profile, unknown group or mismatched generation fails discovery
for that root. This consistency check precedes analysis of editor overlays
and is independent of the semantic evidence described below.

SDK-generated Host documents can carry a first-line `// kagari-host-v1`
comment with the [declaration digest](../../crates/kagari-hir/src/host_declarations.rs).
For a marked module the editor checks its effective text against the published
base's digest. An embedding can also [supply independent evidence](embedding-api.md#compile-only-host-contracts)
for the same module identities. The comparison includes the owner, non-trivia
tokens of the generated declarations and targets of qualified package names.
A renamed parameter or a changed imported type owner invalidates the evidence.
Ordinary formatting and documentation changes leave it intact. Reordering
declarations can also require a fresh export. The digest cannot authenticate
an editor tree or check a newer contract that the editor has never received.

Add a `declaration_imports` table to the project manifest only if an exported
importer needs an ordinary package alias. For example, if the `acme-game` document
uses `health_api::traits` to refer to `acme-health`, add:

```toml
[declaration_imports."acme-game"]
health_api = "acme-health"
```

The table key is the exact, unencoded ID of the exported importing package,
not `game`. Within the table, the key is the alias written in the document,
and the value is the exact target package ID. The alias must be an ordinary
identifier, not a keyword or `_`. The importer must be exported. The target
must be another available export or the selected `kagari-std` package. The table cannot bind
a target found only in project source or add an alias to project importers.
Filenames and canonical IDs create no hidden aliases. Project files use their own declared dependencies. Shared library
assembly supplies the `core` and `alloc` aliases, and ordinary access checks
apply to both project and exported modules.

Clients supporting dynamic `workspace/didChangeWatchedFiles` registration refresh
automatically. If a parent of the export directory is missing, the server watches
only the first missing ancestor by its exact path. As parents appear, it requests
a new registration; once the parents exist, it watches the export root itself and
its descendants plus the exact sibling profile. This reaches the first export
under an ignored `target` without watching unrelated build output. The server retires the old registration only
after the client acknowledges its replacement and rescans on acknowledgement to
pick up changes during the handoff. Clients without dynamic registration can send
the parameterless `kagari/refreshDeclarations` request after export.

A successful rescan replaces the discovered files and their scopes together.
A missing optional directory supplies no exports. A generated profile
requires its matching tree, including an empty directory for zero custom
modules. An invalid publication cannot silently enable other groups.
The watcher also observes repairs when the first scan found a malformed
profile. Removing the profile in a manifest project restores the
full editor inventory.

For manifest exports the editor can open overlays as on other source documents.
A rescan replaces the disk bases without overwriting open buffers. Closing an
overlay reveals the latest base or removes the document if its base was retired.
Two different files cannot claim one module in a
context. A rejected scan leaves prior inputs intact; retained analysis snapshots
still own their bytes, ranges and scopes. Go-to-definition uses the real file URI,
not a promise that old bytes remain on disk.

### Standalone editor publications

For a loose local `.kgr` plugin, publish with
`engine.export_declarations(dir.join(".kagari-host/declarations"))`. No
manifest or Host process is required in the editor. Search starts at the
physical parent and includes the containing workspace folder, or continues
to the filesystem root without a folder. Check at most 64 directories;
exhaustion is an error. A `Kagari.toml` entry stops the search before an
export at that level, even when invalid. Manifest projects keep their own
resolution. Virtual buffers do not search disk. Links and Windows reparse
points cannot redirect the search or the publication.

The nearest `.kagari-host` must contain both `declarations/` (possibly
empty) and its generated, digest-matched `std-profile.toml`. Profile reads
are limited to 1 MiB. Missing, stale, malformed or unknown settings block
that selection, not syntax editing or independent publications. Never skip
a broken nearer publication for an outer one or default Std. Removing the
whole directory reselects the next eligible publication or editor defaults.
`EditorWorkspace::file_diagnostics` reports unavailable declarations (`E0407`)
only on requested files in the affected selection. Independent selections
still return their own diagnostics; cancellation stops the entire batch.

Loose consumers receive the exported Native package names as aliases, even
with `modules = []`. Native-only import metadata records the providers'
actual edges without replacing manifest Host-key lookup. Providers get no
implicit consumer imports. Generated standalone declarations are read-only
navigation targets. The server watches candidate directories and manifest
boundaries, including absent nearer candidates, and accepts
`kagari/refreshDeclarations` with no workspace folders. A refresh preserves
unsaved consumer text. These inputs grant no execution authority.

## Workspaces

A root may contain `[workspace]` alone (a virtual workspace) or both `[workspace]`
and `[package]`. Standalone packages also work. A virtual workspace cannot declare
ordinary `[dependencies]` because it has no root package.

```toml
# game/Kagari.toml
[workspace]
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

## Package identity

[`library/core`](../../library/core/) alone supplies source for `kagari-core` and
`kagari-alloc`. Neither project inputs, provider captures nor editor exports may
add or replace modules in them, even at an unused module identity.
[`library/std`](../../library/std/) supplies only `kagari-std` modules; its checked
re-exports do not change the target's identity or ownership. Other providers
extend the library through their own packages, not by joining these package IDs.

Like [Cargo package IDs](https://doc.rust-lang.org/cargo/reference/pkgid-spec.html),
package selection includes the package name, version and acquisition source.
Neither `[package]` nor `[workspace]` has a `namespace` field. The loader determines
where each package came from:

- **Filesystem:** the canonical path to the package's `Kagari.toml`. Reaching it
  from a different approved input root or workspace member does not change its
  identity. Two separate checkouts of a package are distinct sources.
- **Virtual project:** the source ID supplied by `VirtualSources::with_source_id`
  and the canonical manifest key within that tree. Reuse the ID across snapshots of
  the same virtual project, not across unrelated projects. Reading raw source files
  through `VirtualSources` needs no source ID.
- **Exact host package:** the source ID and package name supplied by
  `PackageFamily::host`. A catalog key selects an available package; it is not the
  package's source ID or immutable revision.

`PackageFamily` is the package's name and origin. A domain-separated BLAKE3 hash
of those fields becomes the common package ID `source-package:<hex>`. Editing a
local package at the same path retains its family. Moving the checkout changes
filesystem families: rebuild and load fresh artifacts rather than assuming the new
artifacts can replace or link against the old local identities.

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

Modules use `ModuleIdentity`; `ModuleIdentity::root(package)` has no path segments. Declaration
identity extends the owning module with its declaration path and kind. Physical
source origins and spans support diagnostics, independently of portable identity.
Source families use a separate identity domain from installed provider spellings;
handoff also rejects provider identity and alias collisions.

## Graph resolution and locking

The shared root `Kagari.lock` covers all workspace members and all their dependencies.
Lock validity depends on the recorded selections and edges. The reader and writer
do not impose separate package, edge or encoded byte totals on this graph.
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
repeating identical messages. Joining both owners of that physical file in **one**
member's declared closure still fails at acquisition, even if its source never
mentions `rules`.

| Mode | Behavior |
| --- | --- |
| Ordinary load | Preserve available valid locked selections and resolve required configuration changes |
| `locked` | Require an existing lock and reject any required graph change |
| `offline` | Prohibit remote acquisition; local graph changes are still allowed |
| `frozen` | Combine locked and offline policy |

All currently supported sources are local or explicitly supplied. An unavailable
locked exact revision fails instead of silently selecting a replacement. A source-only
edit to a local package changes its captured fingerprint without changing the graph
lock. Local lock entries record workspace-relative directories, not absolute paths
or virtual source IDs. Moving the checkout with its relative layout intact does
not require a lock change. Manifest, selection and alias-edge changes may require
one. A lock alone does not freeze mutable checkout contents. Hashes establish content identity,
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

Within one acquisition a provider can promise a stable view for the
request, including absences, errors, physical keys and display origins.
Under this promise, the same exact selection in the resolved graph can
share its discovery across selected roots. Physical conflicts, closure
membership and Program fingerprints remain per root. The default for a
custom provider is fresh discovery per root. Virtual sources and
host-controlled filesystem captures provide the promise. A later
acquisition must observe its own inputs, including new child conflicts.

Project build and run require complete capture for every selected root
before publishing the lock or compiling anything. If a required source is
missing, all selected roots count as incomplete for build. After acquisition
a local compilation or publication failure affects only its root. For example,
if `admin` fails type checking and `app` succeeds, a workspace build reports
one failed and one successful root, lists the new `app` product and exits
with status 1. No earlier `admin` product appears in that report.

Declaring `admin` as a dependency still permits that result if `app` makes
no reference to it. Adding `use admin as _;` to `app` can bring the failing
package into its participating closure. A build whose only checking errors
belong to dependencies keeps their diagnostics in the root context,
identifies the blocking packages with `KG_BLOCKED` and counts the root as
incomplete. A root with its own errors counts once as failed. Independent
roots can still publish. Cancellation
stops admission of remaining roots. The [output contract](toolchain-tools.md#output-contracts)
defines product and diagnostic ordering.

The workspace loader's `MemberDiscovery::Declared` policy selects explicit workspace
members/default-members and the root package without importing implicit local path
dependencies. Formatting uses this policy; ordinary resolution uses
`WithLocalDependencies`. This is one manifest/member loader with an explicit policy,
not a separate interpretation of package syntax. See [source-tool selection](toolchain-tools.md#commands-and-selection).

## Test selection

[Test attributes](syntax.md#test-selection) select items, not packages.
Resolve the ordinary graph and lock once. Choose the mode per package in
**each** selected program. If `app` depends on `lib`, testing both gives
`Test(app) + Normal(lib)` and separately `Test(lib)` in either member order.
Even a public test helper in `lib` is invisible to `app`. There is no
implicit `tests/` scan or separate dependency class.

Apply the same structural selection before scheduling external reads,
expanding inline modules and registering names. Check syntax and control
placement throughout opened files, but never probe an excluded external
child, even for ambiguity. Selected children retain the ordinary containment
and input checks. Project formatting follows all authored member modules:
a missing test child can fail formatting even if a Normal build succeeds.

Share discovery only for the same package selection **and effective mode**.
Keep the mode through capture, outline comparison and semantic reuse;
unchanged bytes can share parsing but not a different mode's declarations.
[Checking both variants](toolchain-tools.md#checking-both-variants) is
separate from [running tests](toolchain-tools.md#script-testing). Test
analysis uses fresh state, not persisted hints or executable deliveries.
Test inputs cannot feed ordinary build, export, watch or reload. Ordinary
programs contain no executable tests; attached source and private caches
may still include the original text. Selection is not source redaction.

## Checking and host entries

Package acquisition follows declared dependencies. Module discovery follows `mod`
declarations; unrelated directory files are not modules. Checking a participating
module includes its uncalled function bodies.

Ordinary workspace resolution has no aggregate package, dependency-edge,
manifest or directory-count ceiling. An embedding host can set explicit
acquisition limits. Discovery still checks path containment, traversal depth,
input framing, conflicting selections and dependency cycles.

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
A [range expression](syntax.md#range-expressions) implicitly references its
Core type owner, even in a package without Std or a written import. This
neither selects a same-named local declaration nor imports `RangeBounds`.
Package participation does not put trait names in lexical scope; unqualified
ordinary trait calls also follow the [receiver lookup rules](traits.md#receiver-model).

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
private path. `Program::bind` and `bind_async` resolve
[public paths](embedding-api.md#installed-programs-and-public-paths) relative to
the program root. `Runtime::run_entry` and `start_entry` select the separately
verified zero-argument `main`. A source entry must be a non-generic free
Script function defined in the root module. It may be private. That convention
grants no other private lookup. Libraries need no `main` to check, build or
serve public host calls.

Executable reachability retains all these exports. MIR and bytecode carry canonical
target identities, concrete slots and signatures; bounded source-free verification
checks them before loading. Host calls use this verified evidence, not private
bytecode display-name searches or source analysis. Calls still validate argument,
result, runtime ownership and generation contracts.

### CLI entry and exit status

`kg run` requires an entry. Diagnose a missing or unsuitable source declaration
before lowering. For a verified package or application without an entry, report
that absence directly. A source-free artifact need not retain unused functions
or explain why its producer omitted the entry.

The CLI applies one policy to source files, projects, KBC, KAPP and trusted AOT
bundles, independent of the selected execution backend. SDK callers keep the
original typed value.

| Outermost return | Process status |
| --- | --- |
| `i32` | Pass the returned value to the operating system. |
| Core `Result::Err(e)` | Write the error payload to stderr and exit 1. |
| All other values, including `()`, other integer types, `Option` and `Result::Ok(42)` | Exit 0 without unwrapping or converting the value. |

A trap or failed entry selection exits 1 with a diagnostic. Invalid command
usage exits 2. A script can return either number without triggering a CLI
diagnostic. Ordinary runs do not print successful return values. The explicit
AOT runner retains its native value report. Use 0 through 255 for portable
statuses. Windows preserves all 32 bits, while common Unix shells observe only
the low eight bits.

## Build inputs and updates

`ProgramInputs` captures one complete authored source/selection/alias closure.
The frontend receives its documents and one `PackageEnvironment`, not a Runtime
registration catalog or per-module import overrides. SDK
`SourceSession::compile_package` checks that capture through the normal source
pipeline. Unchanged sources
can retain file IDs/revisions and query products under their ordinary validity
contracts. Retained checked results and snapshots keep their original inputs;
separate sessions can retain independent query state for different roots.

Package edits resolve normalized input-relative paths through the captured
module tree and the current physical module identity. Display names are
diagnostic labels. If the application and two immutable host dependencies
each supply `src/lib.kgr`, replacing that path updates only the application.
A staged disk root keeps its initial logical families and acquisition policy.
A [captured update](embedding-api.md#source-updates) also rejects different
catalog contents for an unchanged immutable host selection, including changes
outside the discovered module tree.

Source capture validates each physical document against the selected per-file
read limit and the parser's coordinate representation. Module depth and path
width apply to each logical identity, including inline modules. The capture has
no project-wide source-byte or module-count limit. For example, splitting a
package into additional sibling modules adds independent documents and
identities without changing the maximum size of any one document.

The SDK's package input fingerprint combines:

- exact source bytes, module membership, selections and dependency aliases;
- callback-free authored provider contracts, when present, including Host schemas
  and callable requirements;
- parser, constant-evaluation and diagnostic limits;
- the compiler contract identifier.

Provider identities use portable records, not process allocation numbers. Physical
tooling origins and Runtime callback captures are excluded. HIR fingerprints bundled
core and query settings separately; the package map belongs to the request. Checked results retain
the identity of their actual environment. Artifact output identity also includes
emitted bytes; input hashes alone grant no executable validity or compiler-revision
compatibility promise.

[Managed builds](toolchain-tools.md#managed-build-products) bind the SDK
key to the compiler executable digest, target architecture and OS, resolved
profile and arithmetic, delivery kind, source retention and the mapping
from modules to physical origins. Executable anchors can change when an
origin changes even if source bytes stay identical. The executable digest
also covers the CLI's fixed lowering defaults. Keep the local compiler
installation stable throughout the command.

The storage digest is BLAKE3 over the exact emitted bytes of each product.
An ordered generation record binds a selected input and delivery to the
immutable root and each of its companions. Identical products can share
storage across roots in a profile. A stable export is a separate copy.
The root determines which generic instances and records are needed. Equal package
names or family IDs alone do not authorize substitution. Supply the dependency
files reported for the selected root when loading its package. A packed application
already includes its script dependencies.

On an exact miss, [local compiler records](../architecture.md#local-compiler-sessions)
may avoid selected body checks and concrete lowering work. Changes to
callee implementations still require a new delivery for the current root.
Rebuild source locations from the new capture. Compiled libraries, Host
contracts and live source replay each keep their own admission checks.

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
