# Incremental builds, target layout and the kgc compiler

> **Active in the joint rollout.** IB01–IB05 passed focused local acceptance. IB06 is active. The
> [roadmap](implementation-roadmap.md#interop-diagnostics-and-incremental-builds)
> owns scheduling. The [package](spec/packages.md#build-inputs-and-updates),
> [loading](spec/module-loading.md#cli-loading) and
> [artifact](spec/artifacts.md) specifications define current behavior.

## 1. What can a build reuse?

[Project builds](../crates/kagari-cli/src/project.rs) capture complete
source graphs. The compiler closes concrete demands and splits the result
for delivery. The [store](../crates/kagari-cli/src/project/store.rs)
publishes complete generations and can restore a missing explicit export.
Long-lived sessions already support [file, signature and function reuse](architecture/hir.md#query-work-reuse-and-publication).

The first useful cross-process optimization is to reuse a complete successful
build of the same root. Independent compilation needs a further contract for
what a downstream compiler can learn and instantiate from an upstream unit.
Function-level reuse can then reduce work inside a changed package.

### A game server edit

The [CLI integration scenario](../crates/kagari-cli/tests/managed.rs)
builds `server` with `combat` and `loot`, both importing `rules`. Change one
digit in `combat::points` and keep the file length and timestamp unchanged.

```diff
 pub fn points() -> i32 {
-    19 + rules::bonus(1)
+    20 + rules::bonus(1)
 }
```

The original graph prints `score=42`. A clean rebuild prints `score=43`.
Pairing the original root with the changed companion fails because the
[linker](../crates/kagari-bytecode/src/wire/archive/link.rs#L110) checks
the exact supplier pool commitment recorded by the root. The public signature
stayed the same throughout.

| Change | Work that may be reused | Work still required |
| --- | --- | --- |
| Identical captured inputs | Complete verified delivery and diagnostic evidence | Check the requested outputs, replay the current report and supply exact paths |
| Edit the arithmetic above | Unaffected analysis and lowering, including eligible `server` bodies | Compile the change, close demands, refresh affected link records, verify and publish the new root and companions or application |
| Add the first call to `rules::bonus<f64>` | Previously checked template and valid `i32` instance | Instantiate and check the new concrete demand and its dependencies |
| Change a public signature, constant or applicable implementation | Results with independently valid dependencies | Revisit affected consumers, including lookups that previously found no match |
| Insert a comment above a function | Position-independent facts | Rebind locations and rebuild any stale diagnostics, executable origins and source evidence |

For the same captured inputs, toolchain, options and output kind, require the
same delivered bytes and diagnostic report as a clean build. A cache hit
never relaxes cancellation, configured limits, checked admission, runtime
verification or publication checks.

## 2. Responsibilities and inputs

| Owner | Responsibility |
| --- | --- |
| `kg` and the package loader | Resolve manifests and locks, capture source graphs, plan units, choose reuse, schedule work and publish results |
| `kgc` | Translate one explicit compilation request into the shared driver and write requested outputs |
| SDK source session and compiler driver | Bind one capture to its analysis environment, compile from checked facts and coordinate program assembly |
| HIR and Sema | Maintain source mappings, resolve declarations, track semantic reads and rebind reused facts |
| Compiler, MIR and bytecode owners | Lower concrete instances, track code dependencies, assemble and verify deliveries |
| Embedded host | Install providers, select live installations and advance their baselines after successful publication |

`kg` calls the driver in process. Both CLIs share options, diagnostics and
compilation semantics. Keep manifest discovery and cache directory policy
outside compiler queries. Keep executable loading independent of source
analysis and all build caches.

### Effective build options

Resolve the request once for `kg`, `kgc` and SDK source builds. Carry the
effective overflow policy independently of the profile, optimization passes,
source retention, target, platform selection and delivery kind. Preserve
[script integer semantics](spec/toolchain-tools.md#script-integer-overflow)
and the [CLI overrides](../crates/kagari-cli/src/args.rs).

| Source build | Ordinary integer arithmetic |
| --- | --- |
| `dev` by default | Checked |
| `release` by default | Wrapping |
| Either profile with `--overflow-checks on` or `off` | Explicit checked or wrapping policy, independent of argument order |

For example, `kg build --release` and `kg build --release --overflow-checks on`
can produce different results for the same addition. Include the resolved
policy in unit compatibility, build fingerprints and code generation keys.
Reject a conflicting precompiled implementation. A loaded artifact keeps
its encoded policy. A source reload inherits the live program's policy.

### Identity and validity

Use domain-separated BLAKE3 over canonical, unambiguously encoded records.
Use complete identities for equality. Preserve meaningful ordering, including
the order of query reads. Sort unordered collections deterministically.

| Identity | Meaning and inputs |
| --- | --- |
| `UnitKey` | Namespace for candidate reuse. Include the exact [package selection](spec/packages.md#package-identity), role, target, profile, platform selection and relevant compiler configuration. A name or dependency alias alone is ambiguous. |
| `InputFingerprint` | Exact captured inputs for the selected root or unit. The root covers the complete closure, even when an upstream interface stays unchanged. |
| `InterfaceHash` | Consumer-visible semantic results, including layouts, constants, re-exports, trait and implementation candidates, generic templates and the dependencies that affect their use. |
| `ArtifactHash` | Digest of exact emitted bytes for each product. Keep the executable fingerprint and supplier pool commitments defined by the [wire contract](spec/artifacts.md#current-executable-contract) distinct from this storage digest. |

Start with the [SDK capture](spec/packages.md#build-inputs-and-updates). Include
source bytes and logical module membership, selected roots, resolved versions,
revisions, aliases and provider contracts. Include parser, analysis, constant
and semantic diagnostic limits. Partition persisted results by compiler
build and cache schema, ISA/ABI, target, lowering and optimization settings,
platform products and requested emission options. Exclude callback addresses,
terminal settings and machine-local allocation IDs.

For a unit, track its own inputs and imported semantic results separately
from implementation dependencies and final root inputs. A changed upstream
body always changes the consuming root's input fingerprint. A matching
interface can stop propagation through semantic queries. If code generation
read the body, for example through inlining, invalidate those consumers too.
Resolve forwarded exports and indirect template dependencies before computing
the effective interface. When the compiler cannot prove independence, rebuild.

### Capture before deciding freshness

1. Perform normal acquisition and validation, including manifest and lock
   rules, canonical containment, approved roots, aliases and provider selection.
   Follow [module discovery](spec/module-loading.md#source-discovery-and-imports) from the
   selected root. Unreferenced files do not enter the graph.
2. Revalidate discovery choices, including previously absent candidates.
   With `mod combat;`, adding `combat/mod.kgr` beside `combat.kgr` must report
   ambiguity even if every previously recorded file is unchanged. Check this
   again on a hit and represent the discovery dependency in external builds.
3. Hash the exact immutable bytes handed to compilation. File size and mtime
   can prioritize work. They cannot establish equality, as the score example
   shows. Any future filesystem shortcut must establish equivalent change
   coverage and fall back to capture when uncertain.
4. Match the requested delivery and every required output against its record.
   Validate lengths, full digests, graph membership and the relevant checked
   or executable contracts. Identify missing exports that can be restored
   from valid products. A file's presence alone proves nothing.
5. Validate report evidence and apply the current policy before publishing
   or recreating outputs. Rebuild missing evidence at its owning layer.
   Strict build acquisition errors fail the request. Preserve recoverable
   discovery for check and lint. Cancellation stops further admission.
   A previous successful generation remains available to its existing readers.

## 3. Independent compilation

### Products and linking

| Product | Consumers and contents |
| --- | --- |
| `.kmeta` | Compiler-facing selection, dependency edges, declarations, checked templates, semantic dependencies and fingerprints |
| Implementation records | Compiler-facing bodies or relocatable code, symbolic references, instance requirements, origins and validation evidence needed to assemble a selected root |
| `.kbc` | Verified `KPKG` root or exact `KLIB` companion from one closed graph |
| `.kapp` | Verified `KAPP` application with its script dependencies and a valid entry, subject to the standard installation contract |

A library compile produces a **unit** pairing metadata and implementation
records. The [pair format](spec/artifacts.md#compiler-inputs) binds both parts to one
selection, compiler configuration and dependency inventory. The unit must
identify the exact records by digest and support bounded decoding, identity
resolution and validation before use. An interface hash alone cannot validate
an implementation. Keep the interface digest independent of incidental
implementation and source-position changes.

Treat imported units as untrusted input. A digest detects a mismatched pair
but cannot certify who produced it or whether a template is well typed.
Validate ownership, visibility, bounds, type and call obligations before
consuming imported facts. Reject a unit if the compiler cannot establish
the same guarantees as the corresponding checked source path.

The [current companion](spec/artifacts.md#what-a-file-promises) contains
concrete records selected by a root and has no graph manifest. A different
root can require different records from the same package. Neither a lone
companion nor metadata without the necessary implementations can satisfy
an executable build. A consumer that requires a missing unit must name it
in a diagnostic. Runtime loading never instantiates generics.

### Visibility and template dependencies

For example, consider this schematic library.

```text
fn adjust<T>(value: T) -> T {
    value
}

pub fn calculate<T>(value: T) -> T {
    adjust(value)
}
```

Export `calculate` and retain the private template for `adjust` under its
original owner. Calling `calculate<f64>` in a new root requires both instances.
Direct access to `adjust` from the consumer remains a visibility error.

Record the transitive requirements of exported templates, including private
types, constants, trait defaults, selected implementations and referenced
ordinary functions. Include facts needed for specialization in the semantic
dependency closure. Ordinary calls may resolve through symbolic references to
implementation records. A change to a private helper used only through such
a call can leave the interface unchanged while requiring new linked code.
A changed template used during specialization invalidates its consumers.

The [program planner](architecture.md#program-owned-instance-scheduling) owns
concrete demand closure across all supplied units. Resolve exact transitive
selections, reconcile shared diamond dependencies and reject missing,
conflicting or incompatible inputs. Recompute affected layouts, method
targets, static recipes, retained demands and slot assignments. Emit current
source imports, supplier commitments and evidence. Apply the normal whole-graph
verification to both package and application delivery before publication.

### Host inputs

Use the [provider capture](spec/packages.md#authored-native-provider-captures)
and [interop models](spec/embedding-api.md#ownership-models) to distinguish three
inputs.

| Input | Authority |
| --- | --- |
| [Editor declaration tree](spec/packages.md#editor-declaration-exports) | Presentation and editor analysis within the editor's declared scopes |
| Compile-time Host contract | Exact provider identity, modules, types, callable schemas, visibility, access and loan requirements, with validated declaration evidence |
| Runtime installation | Authorized Rust implementations, object ownership, scoped access and binding checks |

Use the [provider contract](spec/embedding-api.md#registered-module-identity)
for in-memory requests. IB04 defines the external encoding, export and
bounded validation of those same facts. A directory of editor `.kgr` files
cannot supply the contract. Preserve the resolved signature and parameter
names for [diagnostics without source](spec/error-reporting.md#source-tool-diagnostics).
Validate optional display origins independently of semantic reuse.

Give `kg check`, `kg lint` and `kg build` one project selection path for
`--host-contract ALIAS=PATH`. Resolve the binding in the importing package's
scope and check alias collisions, provider identity and required declarations
before analysis. Reject ambiguous workspace bindings. An explicit contract neither fetches a manifest `host`
[source package](spec/packages.md#manifests) nor satisfies its lock entry.
`kgc` receives explicit bindings. The SDK can supply the same contracts
in memory. When both editor exports and contract metadata are available,
the analyzer checks their shared declaration identities and signatures.
Report stale declarations and withhold edits based on conflicting evidence.

A change to exposed schemas or access rules invalidates dependent analysis.
Rust implementation changes behind an unchanged contract alone require no
script recompilation. The receiving engine still checks actual bindings.
Custom Host or Native services require a package loaded by a configured host.
Reject them for `.kapp`. If `kg run` lacks the required bindings, identify
the missing provider and direct the user to a configured embedding host.

## 4. CLI and driver contract

The commands below illustrate the proposed end state. `kg` owns project
selection, `Kagari.toml`, `Kagari.lock`, scheduling and workspace storage.
Preserve `kg build FILE.kgr`, `kg run FILE.kgr` and `kg check FILE.kgr`.
`kgc` accepts one explicit root and follows declared modules within its
approved source root. It performs no workspace, lockfile or implicit library
search. `--single-file` keeps the existing isolated source semantics.
Use the shared [diagnostic options](spec/toolchain-tools.md#output-contracts)
for `--color`, `--message-format` and `--error-limit`.

```text
kgc main.kgr --kind app -o main.kapp

kgc rules/src/lib.kgr --name rules --kind lib \
    --emit unit,dep-info --out-dir build/rules

kgc combat/src/lib.kgr --name combat --kind lib \
    --extern rules=build/rules --out-dir build/combat

kgc server/src/lib.kgr --name server --kind pkg \
    --extern combat=build/combat --dep-unit build/rules \
    --host-contract game=contracts/game --out-dir build/server
```

In this smaller graph only `combat` imports `rules`. The server supplies the
transitive unit explicitly without adding a `rules` alias to its own scope.
Repeat dependency and Host options for additional inputs. Each library
directory declares one unit. The driver reads only its recorded members.

| Option | Proposed behavior |
| --- | --- |
| `--name NAME` | Set the logical name. Use the input stem by default. Derive standalone identity from the normalized source origin and name. Preserve the existing unnamed single-file identity for that route. Workspace requests carry their exact package selections. |
| `--kind lib\|pkg\|app` | Produce a reusable library unit, a root and its exact companions (default), or a standard application. |
| `--extern ALIAS=DIR` | Bind a direct alias to a complete library unit. Validate its declared inventory within the supplied directory. |
| `--dep-unit DIR` | Supply a transitive unit by its recorded identity. Grant no new source visibility. |
| `--host-contract ALIAS=PATH` | Bind an explicit compile-time provider contract to an alias. Reject collisions and incomplete evidence. |
| `--std all\|none\|LIST` | Select supported Std groups while retaining the required Core and Alloc products. |
| `--emit LIST` | Select compatible outputs from `unit`, `metadata`, `kbc`, `kapp`, `mir` and `dep-info`. A complete library includes `.kmeta`. Requesting metadata alone produces no linkable unit. |
| `-o PATH`, `--out-dir DIR` | Use one explicit file for a single output or a directory for multiple products. Reject conflicting destinations and incompatible kinds. Report each required companion path. |
| `--profile dev\|release` | Default to `dev`. Accept `kg build --release` as the release shortcut. |
| `--overflow-checks on\|off` | Override the [source profile default](#effective-build-options). Reject build settings when running existing artifacts. |
| `--incremental DIR`, `--no-incremental` | Opt into a managed cache under the supplied directory or bypass incremental reads and writes. Explicit compilation inputs remain required on a cold build. |
| `--strip-debug` | Omit optional diagnostic source payloads. Preserve required executable anchors, validation and update evidence. |

Emit Make-style `.d` dep-info for actual inputs, including external units,
contracts and resolved module files. Escape paths for the supported consumer.
When a depfile cannot express a missing candidate, arrange a discovery check
in the calling build rule. A depfile is insufficient to certify freshness.

Both profiles perform mandatory lowering and verification. Tune optional MIR
passes and existing verbatim/LZ4 block selection separately after measuring
compile time, output size and execution. Default to managed incremental reuse
for `dev` as each layer becomes available. Make reuse opt-in for `release`.
Keep optional optimization choices independent of the resolved arithmetic
policy. Preserve that policy in both cold and incremental builds.

## 5. Storage, publication and cleanup

Keep Kagari outputs under `<target-dir>/kagari/`. The default parent is the
workspace's `target/`. `kg build --target-dir DIR` and `kg clean --target-dir DIR`
select the same parent. The example shows typical short names for one root.

```text
target/
├── debug/                              Cargo
├── release/                            Cargo
└── kagari/
    ├── .lock                           survives cleanup
    ├── declarations/                   SDK and editor managed
    ├── dev/
    │   ├── CACHEDIR.TAG
    │   ├── roots/<scope>/
    │   │   ├── owner.json              immutable scope identity
    │   │   ├── current.build.json      committed generation
    │   │   ├── claims/                 owned immutable files
    │   │   └── server.kbc              convenience export
    │   ├── deps/<artifact-hash>.kbc    immutable root and companions
    │   ├── units/<digest>/             paired library products
    │   ├── .fingerprint/<unit-key>/    validated input and result records
    │   └── incremental/<unit-key>/     completed query generations
    └── release/                        same structure
```

Scope publication by workspace, exact root selection, profile and delivery
kind. Disambiguate names before publishing to a shared target directory.
Use distinct package and application manifests when both are requested.
A short display name or hash prefix must never select an existing object
without comparing its full identity. Keep immutable files separate from
writable convenience exports. A user editing an export must not mutate a
cached file through a hard link.

### One commit per selected root

1. Stage outputs in the destination filesystem. Validate, flush and close them.
   Install immutable products without replacing existing different bytes.
   Compare a concurrently created object against its full expected content.
2. Prepare a generation manifest with the root selection, delivery kind,
   exact input identity, root and companion paths, lengths and digests.
   Include its report evidence references. Paths must stay within the managed
   store. A build manifest coordinates readers and grants no loading authority.
3. Under the publication lock, recheck the expected predecessor and cancellation.
   Discard or replan a stale writer. Atomically replace the single generation
   manifest last. Failure before commit leaves the prior manifest intact.
   Unreferenced staged objects can be reclaimed. Never report a previous result
   as the output of a failed request.
4. A reader takes one committed manifest and acquires the exact named set under
   read protection. Supply those bytes through ordinary checked input paths.
   The CLI continues to report explicit paths for `kg run ROOT.kbc --dep ...`.
   A host that needs a coherent set uses the manifest or the immutable paths
   returned together. Runtime loading performs no filesystem dependency search.

Stable exports, including `server.kapp` for application builds, are individually
replaceable copies. Refresh them under the lock only while their generation
is current. Report an export failure separately and allow retry without
recompilation. Multi-file readers must never combine independently refreshed
names. Follow the [build outcome rules](spec/toolchain-tools.md#output-contracts)
for post-commit errors. Keep the committed set available, return failure for
an unsuccessful requested write and allow retry without publishing stale
paths. A successful build commit and a successful live reload are separate
events.

### Locking and ownership

Use a stable cross-process lock for the managed store. Readers protect opening
and acquiring the whole set. Publication and cleanup require exclusive access.
Protect in-flight staging and live cache sessions from pruning. Keep compiler
work and observer callbacks outside the publication lock. If lock acquisition
or atomic replacement fails, report the failure without exposing a partial
generation. Apply the same ownership rules to standalone cache directories.

`kg clean` removes only recognized build products and caches owned by the
selected workspace. `--release` restricts the profile. `-p NAME` must resolve
unambiguously before removing roots. Trace remaining manifests and active
readers before collecting shared objects. Retain the latest two completed
query generations per unit plus any pinned generations. Reclaim abandoned
sessions only after establishing that their writers are gone.

Validate the managed namespace, ownership records and canonical containment
before deletion. Refuse unknown roots, path escapes and symlink or junction
traversal. Preserve the lock, SDK declarations, Cargo products, unrelated
files and user-directed outputs. Never recursively erase an arbitrary
`--target-dir`, `--incremental` or `-o` destination. Cache tags identify
disposable profile areas and grant no permission to delete files.

## 6. Reuse inside the compiler

### Dependency graphs

Use three views of existing compiler facts. Derive them per selected root
without introducing competing resolvers or three mutable graph stores.

| View | Owner and edges | Effect on the build |
| --- | --- | --- |
| Acquisition | Package loader, declared dependencies, locks and explicit catalog selections | Acquire and validate the complete capture. Preserve request-wide resolution failures. |
| Semantic participation | HIR [resolved references](../crates/kagari-hir/src/imports/participation.rs) and Sema reads | Determine which checks, implementation candidates, failures and diagnostics affect each root. |
| Executable demands | Program planner, exports, calls, layouts, concrete instances, conversions and retained update requirements | Determine required implementations, placement, link evidence and exact companions. |

For example, acquiring `admin` makes it available for lookup. A body error
in an otherwise unreferenced `admin` cannot block `server`. Selecting `admin`
as its own root can still report that error. Adding `use admin as _;` in
`server` can bring overlapping implementations into scope. Recompute the
[participating packages](spec/packages.md#checking-and-host-entries) and
their transitive effects before marking consumers fresh. Check all bodies
required by participation even if execution never calls them. Record the
participation fingerprint and candidate reads in semantic validity checks.

A [collection adapter](spec/embedding-api.md#value-collections)
can add executable edges absent from script call sites. Preserve the exact
constructor and exporter demands through metadata, specialization and
source-free delivery. Invalidate semantic consumers on contract changes
and refresh linked code on implementation changes.

### Package decisions

Start with exact root reuse. On a miss, use the current complete source path
until independent units are available. Schedule work as its required edges
become known. Resolve participation before propagating a dependency failure.
Share only equivalent requests. In the diamond example,
compile `rules` once, then `combat` and `loot` concurrently when independent.
Compute root-specific instance demands even when both branches share one
library. Share final companions across roots only after establishing equality.

For each dirty unit, recompute the affected semantic output and compare its
fingerprint. Stop invalidation along unchanged semantic edges. Track code
generation, link, delivery and diagnostic dependencies independently. An
updated library that introduces a new concrete demand can change another
package's companion without changing that package's source. A root requiring
assembly counts as built even if all its own bodies were reused.

### Selective red-green persistence

Extend the [existing body memo](../crates/kagari-sema/src/typeck/check/body_memo.rs)
and semantic query owners. Rust `5f4effd5795` demonstrates a
[dependency graph](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/dep_graph/graph.rs#L34-L100)
and [selective persistence](https://github.com/rust-lang/rust/blob/5f4effd5795/compiler/rustc_middle/src/queries.rs#L733-L735).
Follow the [ordered validation mechanism](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
at Kagari's existing query boundaries. Persist selected checked bodies first.
Keep expression and individual trait-goal queries transient.

| Layer | Reuse condition |
| --- | --- |
| Source and module discovery | Exact file content and current membership, including alternative paths and imports |
| Declarations and lookup | Current owners, signatures, bindings, visibility, constant results, layouts and relevant candidate sets |
| Checked body | Stable `DefinitionId`, effective body structure, enclosing context, validated query reads and successful rebinding |
| MIR and generated instances | `ConcreteFunctionIdentity` with canonical type arguments and complete parent instances for adapters, valid checked inputs and lowering dependencies |
| Emitted code | Only after proving relocation, origins, code dependencies and executable evidence can all be restored and verified |

Record reads through `SemaQueries`, including failed lookups. A new applicable
implementation can make a previously unique method ambiguous while all
previously selected signatures remain identical. Validate dependencies
recursively in recorded order. Recompute uncertain dependencies and compare
result fingerprints. When a result changes, rerun its consumer to discover
the current reads before following any stale branch. Use conservative scope
invalidation wherever more precise tracking is unavailable.

Persist portable identities and relative anchors. Resolve them against the
current lowering, declaration tables and source maps. Rebuild positional
and navigation facts. Keep process-local `BodyId`, `FileId`, raw slots and
absolute spans out of persisted semantic keys. If a binding or origin cannot
be restored safely, recompute the affected product.

Initially regenerate Compact output from valid compiler products. Before
caching instruction fragments, demonstrate relocation of module, function,
layout, closure, Future and source references, including shifted PC origins
and retained update evidence. Recheck program-wide budgets and verification
on reuse. Retain this extra cache only if measured benefit justifies it.

### Failure, diagnostics and live updates

- **Cache failures.** Bound decoding and validate schema, compiler build,
  dependencies, lengths and digests. Treat missing, incompatible, interrupted
  or corrupt managed records as misses. Rebuild from the captured source and
  publish a complete generation atomically. Never delete or silently replace
  a caller-supplied unit or Host contract. Missing required explicit inputs
  fail even with a warm cache.
- **Reports.** Follow [diagnostic replay](spec/error-reporting.md#diagnostic-recovery-and-collection)
  on full hits and reused bodies. Store evidence before lint filtering,
  including scope inputs, or rerun the relevant lint analysis. Reproject
  `BodyAnchor` through the current `BodySourceMap`. Check every related
  source, label and suggested edit.
  Recompute unsafe evidence and apply the current policy once for commands
  that request lints. A filtered report cannot recover a suppressed finding.
- **Progress.** Follow the [observer contract](spec/embedding-api.md#explicit-source-requests).
  `BuildObserver` reports workspace decisions. `CompileObserver` reports work
  within a unit. Join them by request-local unit key. Give each unit one
  terminal outcome (`Built`, `Fresh`, `Failed`, `Skipped` or `Cancelled`).
  Partial reuse is a decision within a unit. Keep progress and display
  limits outside cache identity. Distinguish the blocked unit from the
  selected root it leaves incomplete. Identify the blocking failure.
  After strict capture, skip only blocked dependents and
  continue independent roots under the [workspace failure rules](spec/packages.md#graph-resolution-and-locking).
- **Hot reload.** Preserve [complete closure comparison](spec/packages.md#build-inputs-and-updates)
  in `PackageBuildSet::changes_since`. An embedded session may share compatible
  cache data while using its own captured inputs, provider environment and
  retained demands. `SharedProgram::reload_package` still prepares and checks
  a candidate against its live installation. Advance the installed baseline
  only after successful publication. On failure keep existing code and state.
  Follow [call selection](spec/module-activation.md#live-installations-and-call-selection)
  for admitted work, closures, Futures and ordinary calls.

### What a cache hit must return

| Caller | Required result |
| --- | --- |
| `kg build` | Exact verified product set, current diagnostics and requested exports |
| [SDK source compilation](../crates/kagari/src/engine/source.rs#L260) | A checked result bound to the requested capture and provider environment. Analysis callers retain the semantic facts promised by their API. |
| [Source reload](../crates/kagari/src/program/reload.rs#L151) | A candidate prepared against the pinned base, including current headers, retained demands, installed overflow policy and a new source replay context |

Ordinary [binary publication](../crates/kagari/src/program/reload.rs#L109)
discards source replay, even with attached source. Never implement a source
cache hit by calling that entrypoint. If cached bytes lack the required
facts or instances, resume the normal source path. Commit the next replay
context with the installation. A stale base, cancellation or rejection
leaves the old context intact. A [failed candidate report](spec/embedding-api.md#source-reports)
retains its own text independently of later successful updates or eviction.

## 7. Proposed implementation and acceptance

Each phase extends the preceding one. Keep the ordinary full build available
as a correctness oracle. Reuse existing fixtures and compare observed work,
diagnostics, delivered bytes and execution for the same captured inputs.

### IB01 — Shared driver and explicit requests

Route standalone `kg` shortcuts and a thin `kgc` through the same driver.
Define source modes, [effective options](#effective-build-options), in-memory
provider selection, emission options and dep-info. Keep project builds on
the complete checked graph. Introduce library, external-unit and contract
file options with IB04. Compare entrypoints for matching options,
output, diagnostics and cancellation. Extend the [existing overflow scenario](../crates/kagari-cli/tests/managed.rs)
to check profile overrides in either order and execution after removing source.

**Local acceptance.** The [explicit root compiler](spec/toolchain-tools.md#explicit-root-compiler)
and `kg build FILE` share one request. Project builds keep their selected
graphs. The [SDK driver](spec/embedding-api.md#explicit-source-requests)
retains checked inputs through a single verified lowering. Profile defaults
and reload policy converge on the same arithmetic setting. Existing
optimization choices and executable formats are unchanged.

Rust 1.100.0 `rustc --help -v` separates naming, `--emit` and destinations.
The [rustc driver](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_interface/src/passes.rs#L623-L641)
lists source prerequisites for its outputs. Kagari uses one rule with
the actual paths from discovery, without placeholder input rules.
[GNU Make](https://github.com/mirror/make/blob/4.4.1/src/read.c#L1022-L1034)
parses colons and drive syntax before resolving prerequisites. The
[writer](../crates/kagari-cli/src/standalone/dep_info.rs) targets single
expansion and refuses lossy paths. Local GNU Make 4.2.1 and focused Rust
checks covered literal special characters, including Windows drive paths.

[Process cases](../crates/kagari-cli/tests/toolchain.rs) check equal single-file
bytes and short reports, syntax failures, explicit app and MIR output, actual
dep-info, restricted Std, conflicting destinations, retention, and arithmetic
overrides in either order after source deletion. Missing files still count
as incomplete input. SDK tests cover cancellation before capture and after
lowering, source replacement, provider selection and replay. CLI project
and lint regressions and all local gates passed. Other platforms and full
workspace validation remain with CI. The [diagnostics handoff](spec/toolchain-tools.md#output-contracts)
now includes build products, separate root and diagnostic counts, collection
truncation and display limits. The [workspace case](../crates/kagari-cli/tests/toolchain.rs)
exercises strict missing inputs and an independent successful build after
an earlier failure. Reuse that scenario for committed generations and hits.

### IB02 — Managed output generations

[Cargo 0.90.0](https://github.com/rust-lang/cargo/blob/0.90.0/src/cargo/util/flock.rs)
ties shared and exclusive access to file handles. Its [output layout](https://doc.rust-lang.org/cargo/reference/build-cache.html)
separates profiles and dependencies. Kagari uses Rust 1.100 file locks on
one stable file, with cancellable acquisition and no unlocked fallback.
A reader acquires a complete set before releasing the shared guard. A writer
encodes and verifies outside the exclusive section, then checks the expected
predecessor and cleanup epoch. Immutable installation, manifest replacement
and export refresh run under the guard. Each scope retains digest claims
until cleaning, including displaced versions. This permits a workspace to
reclaim its own old versions without collecting another workspace's objects.
[Managed products](spec/toolchain-tools.md#managed-build-products) and
[input identity](spec/packages.md#build-inputs-and-updates) define the
contract. The local toolchain and target are host controlled. The compiler
image must remain installed and readable while an invocation runs.

Focused Windows validation covered typed origins, shared readers and
cancellable waiters, junction rejection, identical and stale writers,
pre-commit cancellation, pinned companions, committed export failure and
retry, execution after deletion, package and profile filtering, and shared
targets. Four simultaneous `kg build --locked` processes on one workspace
reported the same immutable product. Cleaning retained all four explicit
outputs. The local gates passed. Unix symlinks, the full workspace and
feature matrix stay with CI. The current build command emits no optional
lint records on success. Check and lint retain their normal analysis.

### IB03 — Exact root reuse

Use complete captured inputs and validated deliveries to skip unchanged
roots across processes. Verify zero compiler invocations on a valid exact
CLI build hit. Exercise the same-size, same-mtime edit, a newly ambiguous
module, changed overflow overrides, aliases or providers, missing or corrupt
outputs and diagnostic replay. Verify that an artifact-only hit cannot
replace an SDK source result. Compare lint reports after a policy-only change
where lint reuse is enabled. Removing managed caches and building from
scratch must reproduce the same products.

**Local acceptance.** [Exact build reuse](spec/toolchain-tools.md#exact-build-reuse)
runs after acquisition. The [store test](../crates/kagari-cli/src/project/store/tests.rs)
supplies a compiler closure that fails if invoked on a valid hit. Independent
processes exercised the score edit with restored mtime, coherent old and new
outputs, a damaged companion, missing root, malformed manifest, clean
recomputation, profile overrides, dep-info relocation and discovery ambiguity.
Successful builds have no lint or warning stream to cache. Check, lint and
failed requests still run analysis. SDK checks covered changed providers,
frozen captures and retained demands. In the [skill scenario](../crates/kagari/tests/sdk_values/shared.rs)
a table swap preserved input identity and yielded 22 and 34 from the two
owners. A formula edit changed the fingerprint and yielded 33 and 51. The
standalone binary lacked a retained method even with source attached. Source
reload carried the demand, and a separate binary install had no replay context.

Windows 11, i9-12900K (24 logical CPUs), Rust 1.100.0 MSVC, default features,
Cargo test build (opt-level 1, default parallelism). Copy the SDK graph with
the CLI diamond entry as `src/lib.kgr`. Prime with `kg build --message-format json`,
then time seven alternating pairs of fresh `--locked` processes with and
without `--no-incremental`. One dev root, four packages, one process at a
time, warm filesystem. Min / median / max were 725 / 782 / 857 ms bypassed
and 345 / 380 / 387 ms reused. All reports matched. Managed files totaled
31,654 bytes. This includes startup, hashing, verification and publication,
excludes execution and gives no per-stage attribution. Section 8 covers the
remaining measurements. Local gates passed. CI owns the full matrix.

### IB04 — Library units and explicit dependencies

Define and validate unit encoding, metadata, implementation inventories and
Host contract export. Compile the explicit chain in section 4 without access
to dependency source. Exercise a second root requesting a new specialization
through a private helper. Verify privacy, reject missing transitive records,
mismatched pairs and bare companions, and load deliveries with the normal
source-free verifier. Compare project check, lint, build, explicit `kgc`
and SDK binding of one provider. Exercise an implicit adapter demand,
source-free mismatch diagnostics and rejection by an incompatible Host.

**Host boundary.** Rust 1.89.0's [crate locator](https://github.com/rust-lang/rust/blob/1.89.0/compiler/rustc_metadata/src/locator.rs)
selects compiler inputs separately from the name visible in source. The
[metadata model](https://rustc-dev-guide.rust-lang.org/backend/libs-and-metadata.html)
separates information needed for checking from linked implementations.
Kagari keeps the explicit alias in the root scope. It accepts no callbacks
from metadata and rechecks external declarations before admitting them,
including for check and lint. The [SDK](spec/embedding-api.md#compile-only-host-contracts)
and [CLI](spec/toolchain-tools.md#host-contract-inputs) share the registration
projection. Source-free runtime binding checks still apply.

**Local Host checks.** The [process scenario](../crates/kagari-cli/tests/contracts.rs)
covers project check, lint and build, explicit compilation, a relocated
depfile prerequisite, signature invalidation in both caches, a source-free
call site and the missing-binding error. SDK checks include malformed and
resealed input, collection conversion in a cancelled batch, a stripped
purchase with asynchronous failure, the widened player method and rejection
by the old installation. Package replay keeps aliases local to the selected
root. Local gates and a no-default-features SDK check passed. CI retains
the full workspace and feature matrix.

**Editor consistency.** The [analyzer](../crates/kagari-analyzer/src/workspace/host_checks.rs)
compares the visible declaration projection without an SDK dependency.
A decision is reusable for one module under unchanged published and supplied
evidence, effective file, revision and importer scope. This avoids repeatedly
lexing the same export while editing callers. A changed header or independent
contract resets the decisions. The [SDK scenario](../crates/kagari/tests/sdk_values/game.rs)
checks an independently supplied contract against the old editor tree,
then refreshes it and compares the code and argument location. For a
separate CLI replay use the same two contract exports with a local package
whose only input is `award.kgr` and `kg build --host-contract game=api.contract`.
Two identical requests preserved the same manifest. Replacing the file with
the wide contract reported E0204 over `amount` (bytes 90–96) without replacing
the generation. Using `award-wide.kgr` published a new product. Focused
analyzer tests covered rescans, stale overlays, cross-package imports,
unrelated roots and scoped edits. A projection now returns a typed error to
distinguish conflicting Host evidence. Local gates passed. CI owns the full
workspace.

**Library acceptance.** Like [rustc monomorphization](https://rustc-dev-guide.rust-lang.org/backend/monomorph.html)
the consumer closes new concrete demands. Unlike a trusted compiler cache,
the [library pair](spec/artifacts.md#compiler-inputs) crosses an untrusted
input boundary. The consumer pays for reconstruction and checking of
structural records before relying on any projected fact. This avoids a
second verifier for open generics. The interface conservatively includes
nonlocal declarations, all templates, provider and dependency interfaces.
The exact key also covers ordinary implementations. Named roots now use
the script package identity namespace so each supplier can be split by
the existing archive writer. Rebuild previous named standalone products.

The [process chain](../crates/kagari-cli/tests/libraries.rs) removes both
upstream source files. A package with two companions prints `score=42`.
A second root requests `f64` through a private generic helper and its
application prints `double=3.5`. Tests reject direct private access, missing
or hidden transitive dependencies, mixed revisions, bare companions and
mismatched options. They cover metadata-only output, cache recovery,
relocation and depfiles. A separate Host library calls a real Rust method
through a stripped package and rejects a changed contract. Focused SDK
and compiler checks cover forged trees, resealed metadata, policy pinning,
ordinary edits, re-exports and template changes. Local gates passed. CI
retains the wider feature, workspace and platform checks.

### IB05 — Package reuse and scheduling

Schedule independent ready units and distinguish semantic reuse from code
generation and linking. For the score edit, verify unchanged consumer analysis
where eligible, a refreshed root, both delivery forms printing `score=43` and
rejection of mixed generations. Check shared diamond dependencies, newly
required instances, failed branches and deterministic diagnostic ordering.
Exercise an acquired but unused dependency, then introduce participation
through `use ... as _;`. Check the [joint reload sequence](implementation-roadmap.md#joint-acceptance)
including retained instances and a subsequent source update.

**Implementation.** Cargo 0.90.0's [job queue](https://github.com/rust-lang/cargo/blob/0.90.0/src/cargo/core/compiler/job_queue/mod.rs)
bounds concurrent ready work and separates scheduling from reporting.
Kagari resolves participation inside a single program before admitting
[body workers](../crates/kagari-sema/src/db/views/schedule.rs). Workers
share declarations and constant prerequisites in a frozen view. A wave
joins before the next wave starts. Package cycles fall back to serial
checking. Root selection, generation decisions, planning and publication
stay with the caller. The job limit includes the caller. A failed thread
start leaves the same queue for the remaining workers. A diagnostic does
not suppress other participating checks. Only a successful checked program
can reach demand planning and linking.

For example, after the score edit the root's full input changes. The
session body memo compares declaration, participation, constant and body
inputs before reusing unchanged results. A source replay now carries
bounded detached results across short-lived databases. It still rebuilds
current source views and plans executable demands. Distinct root selections
retain separate checked closures. No sharing is assumed across incompatible
scope inventories. Cross-process reuse of individual bodies belongs to IB06.

**Local acceptance.** The [scheduler tests](../crates/kagari-sema/src/db/views/schedule/tests.rs)
synchronize two workers behind one shared supplier, exercise cancellation
and compare serial and parallel diagnostics. Three unchanged bodies hit
after editing only combat. In the CLI workspace a single `use admin as _;`
turns a successful app into a blocked one. One and four workers agree on
two successes, one failure, one incomplete root, locations and paths.
Both delivery forms of the [diamond](../crates/kagari-cli/tests/managed.rs)
print `score=43`. The old set still prints 42 and mixed sets are rejected.
Requesting a new specialization changes the unchanged supplier's output
to include one instance each for `i32` and `f64`.

The [replay check](../crates/kagari/src/engine/source/replay.rs) observes
the same checked score allocation under fresh lowerings after a combat
edit and reacquisition from disk. A one-entry pool evicts a failed
candidate while the report retains its source excerpts. A retained closure
observes 12, 13 and 14 across edits and a failed replacement. Recreating
it observes 104. Retained generic calls and a directory switch were also
sampled. Local gates passed. The full workspace, feature and platform
matrices remain with CI.

### IB06 — Checked bodies and MIR

Persist selected checked bodies, then validated MIR and concrete instances.
Compare sampled green hits with recomputation across processes. Exercise a
body-only edit, a changed signature, a newly visible method candidate, a
previously failed lookup, distinct adapter parents and shifted source anchors.
Verify corrupt session fallback and cold-equivalent warnings and runtime
locations. Measure Compact regeneration before deciding on fragment reuse.

**Checked body checkpoint.** Follow the Rust query design cited in
[selective persistence](#selective-red-green-persistence). Compare portable
result fingerprints in first-read order. Promote successful hits into the
next generation so an unchanged body survives successive edits. Kagari has
no complete per-query dependency graph for trait solving and elaboration.
Keep an additional conservative declaration and participation key for
the entire capture, plus body-visible constant prerequisites. An unchanged
header inventory can survive a helper implementation edit. A new candidate
can invalidate more than the body that would actually select it.

The selected cache stores only fully representable, successfully checked
functions with no diagnostics or shared signature mutations. Fresh
acquisition, current name resolution and declaration preparation precede
lookup. Function identity and relative expression positions replace arena
IDs. Reject missing or inconsistent anchors, unfamiliar tables and failed
bindings. A cold computation must round-trip the entire body table before
publication. Unsupported cases, including warning evidence, still run the
ordinary checker. Check and lint retain their own analysis paths.

The project store owns two local generations per root, separate from
executable verification. Load them only after an exact miss. The SDK
binds the running toolchain, selected root, provider evidence and limits.
These records are private to a trusted compiler store, never exchange
artifacts. A writer commits the build manifest first. A crash before
the optional session replacement can forgo reuse without invalidating the
delivery.

The [SDK test](../crates/kagari/src/engine/source/driver/incremental/tests.rs)
checks six functions on the first build. Editing a helper and shifting
unchanged code reuses five, checks one and emits the same application
as a clean build. A signature mismatch reports E0204 and a broken seal
forces checking. Owner tests cover negative lookups, changed buckets,
retargeted calls and cancellation. The CLI samples concurrent publication,
a diamond edit, blocked dependents and Host replacement. The
[benchmark](../benchmarks/examples/incremental/main.rs) compares empty
and prepopulated queries against independent fresh compilations.

**MIR checkpoint.** The [session boundary](architecture.md#local-compiler-sessions)
adds a second bounded layer under the same domain and integrity seal.
Like the selective persistence mechanism above, only queries whose
outputs can be rebound are eligible. For a one-value scalar return, all
admitted inputs fit in a concrete signature and a checked operand. Compare
the recorded instruction with those facts, then reissue current planner
effects. This allows a call to survive a callee body change. Reject all
generated adapters, nested captures, control flow and unfamiliar shapes.
They keep the full current lowering path.

**Local acceptance.** The diamond preserved three MIR instances through
the body edit and added a fourth for a second concrete argument. Equal
parameter types with different ordinals, a zero instruction budget and
distinct generic adapter parents were checked separately. The
[process test](../crates/kagari-cli/tests/managed.rs) compares incremental
and forced builds after a Unicode comment shifts a trap and lint warning.
Cold and reused bytes and reports agree. Structure, formatting, workspace
Clippy and diff checks passed. Full workspace and platform matrices stay
with CI.

## 8. Measurement and scope

Measure fresh CLI processes separately from long-lived editor, UI and
game-server sessions. Report toolchain and machine, profile, graph size,
parallelism, cache state and run distribution. Separate startup, discovery
and hashing, validation, analysis, lowering, linking, publication and execution.
Track peak memory, disk use and counts of checked bodies, generated instances
and relinked roots. For reload, separate candidate preparation from the time
spent publishing into the running host.

Use clean, unchanged, body edit, public contract edit, new specialization
and Host contract change workloads. Establish latency targets from these
measurements. A particular number of recompiled functions is meaningful only
when the example fixes their dependencies. Remote caches, distributed builds,
build scripts, procedural macros and a general per-expression disk cache
remain outside IB01–IB06.

[Measured setup, distributions and targets](../benchmarks/README.md#incremental-builds-and-source-reload)
separate exact hits from edits and candidate preparation from publication.
Partial reuse reduced work counts but did not establish an edit-time win
on the small graph. Compact emission and verification took about 0.4 ms
on the resident body edit. Keep fragment caching outside this implementation.
