# Modular bytecode packages and application archives

**Active, MB00–MB06.** [Roadmap](implementation-roadmap.md#modular-bytecode-and-applications)
and [current artifact contract](spec/artifacts.md). The design below records
the original scope. This checkpoint takes precedence over proposed details.

## Integration checkpoint

- MB00 captured the [whole-program baseline](performance-baseline.md#modular-bytecode-measurements)
  for Core, selected Std, the full profile, a four-package diamond with shared
  generic demand, a single-module update and a custom provider.
- MB01–MB02 split the existing verified graph. Local module and concrete
  function records use separate definition tables and first-use import slots.
  The root manifest owns exact content references, target placement, exports,
  source anchors and update evidence. Package companions carry the records
  selected by that checked root. A separately compiled root can have different
  demands. This phase does not introduce a binary-only frontend.
- MB03–MB04 switched KBC and the platform images, added application export
  and explicit dependency loading and migrated SDK, CLI, Web and AOT. The raw
  image-data leaf breaks the dependency cycle between the bytecode linker and
  the verified provider products. Rust adapters and callback authority stay at
  installation. The [artifact spec](spec/artifacts.md) owns framing and limits.
- MB05 uses a complete successor and the existing transactional publication
  boundary. Only immutable platform section directories and byte-local
  canonicality checks are shared. The linker reconstructs slots, verifies
  current dependencies and checks the retained demand envelope for each
  candidate. No cache of actor or installation state is introduced.
- MB06 is in local acceptance. CI owns the full workspace, OS, backend and Web
  matrices. Local sampling targets malformed sections, relocation, cross-build
  closure identity, copied applications, exact provider maps, on-host Web
  admission, AOT correspondence and source-free consumers.

### Findings and repairs

The initial modular layout took 4,038,851 bytes over the seven tracked images.
The uncompressed link manifests accounted for 2,591,123 bytes. Independent
64 KiB [LZ4 blocks](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md)
with [bounded decoding](https://docs.rs/lz4_flex/0.14.0/lz4_flex/block/fn.decompress_into.html)
reduced the total to 2,133,538 bytes. Only the manifest needs decompression.
The loader validates canonical logical records directly. An encoder may choose
different matches on 32- and 64-bit targets, so recompressing to compare the
container would reject portable inputs. A literal-only alternative encoding
exercises that boundary.

The bootstrap used unoptimized lowering and emission while the SDK defaulted
to Release. Only 19 of 293 records in the initial full-profile probe matched
platform records. Matching the SDK policy reduced the seven products to
1,911,791 bytes before maps. The offline generator now reads its own earlier
products. Rebuilding first with changed code against the old embedded provider
set exposed two stale candidate tests with a missing Collections-to-Core
record. Regenerate the seven images and maps together before retesting.

Initial cross-target feature checks needed the pinned wasm-bindgen crates.
The isolated Web and CLI source paths also lacked an explicit SDK source
feature. Both now request it. The dependency boundary checks pass, including
source-free Web. In-flight Cargo jobs retained pre-compression dependencies
and failed to resolve lz4_flex. Fresh jobs after the lockfile update own the
affected reruns.

A full selection originally checked only the declaring group for each
concrete body. For example, JSON first demands some Collections functions.
The final packer checks other selected platform products in a stable order
after the declaring group. It requires identical local bytes and a matching
digest. It never expands the selection. Across all seven products the 334
stored records have distinct digests. In the full-profile sample 193 of
293 records now come from the platform. The remaining 100 records include
graph-specific specializations and evidence.

### Local validation

The final joint sample passed 29 cases across Bytecode, the SDK, CLI, AOT
correspondence and Web on the host. It includes portable LZ4 decoding,
relocated closures, a stripped Future, exact provider maps, the four-package
diamond, a copied application, failed publication, retained generic demands
and a signature-only Host type. The offline image comparison passed. All
ten affected source fixtures passed formatter checks. The Core-only consumer
passed all four cases without a compiler, including package-to-application
reload. The independent Math-only and full Std consumers verified the
embedded image and map inventory and ran stripped outputs. Workspace
structure checks, Rust formatting, all-target Clippy with warnings denied,
browser script syntax, local links and whitespace checks passed. Browser
execution and the complete platform and feature matrices remain CI work.

The first joint link encountered a Windows sharing violation on the IDE's
loaded build of the derive DLL. Renaming the ignored build output allowed a
fresh link. Intermediate artifacts from earlier supplier policies failed the
Core consumer's supplier check. New emission and independent consumption
resolved the mismatch. Neither condition required a compatibility reader.

## What a file promises

| File | Producer and use | Entry | Dependencies |
| --- | --- | --- | --- |
| `.kgr` | Authored source for the compiler | Optional | Resolved during source preparation |
| `.kbc` | Linkable bytecode for one package, possibly many logical modules. Use for libraries, embedding and reload. | Optional | Explicit imports from other packages, the platform and installed Host/Native providers |
| `.kapp` | One runnable application for a compatible Kagari Runtime | Required | All application packages included once. Only declared standard platform requirements may remain external. |

A valid `.kapp` can be copied to a clean machine with the matching standard
Kagari runner and launched without a project tree, package lookup, compiler,
additional script files or custom host registrations. The platform supplies
Core/Alloc and the requested standard groups, including their trusted bindings.
The archive lists the exact required contracts and services, including output
when needed. A restricted engine may reject them. Loading never enables a group,
grants IO or registers code. Applications that require a game server's custom
services ship as `.kbc` for that host. Neither suffix denotes an OS executable.

The root entry follows the existing [entry contract](../crates/kagari-exec/src/exports.rs)
for a zero-argument root `main`, including private entries. A library can export
functions without one. A linkable package with an entry can run if all imports
resolve. Its suffix makes no completeness promise. Renaming it cannot turn it
into an application.

### One example through both paths

Suppose `server` calls `combat` and `loot`. Both import `rules`, which uses
Std JSON. JSON requires Collections. Today emitting complete programs for
each root repeats shared bodies. Under this plan the build produces the
following logical inventory.

```text
server.kbc   server modules + imports of combat and loot
combat.kbc   combat modules + import of rules
loot.kbc     loot modules   + import of rules
rules.kbc    rules modules  + platform requirements

server.kapp  entry server::main
             packages [server, combat, loot, rules]
             platform [Core/Alloc, Std Collections, Std JSON]
```

An embedding host supplies the three dependency packages explicitly to load
`server.kbc`. The application builder resolves the same graph and places each
package's modules directly in one directory in `server.kapp`. Both call sites
link to the same declaration in `rules`. Missing `rules` fails application
construction. A runner without JSON fails admission before entry. Replacing
JSON with a custom inventory callback makes this a host deployment.

## Evidence and precedent

The [current product](../crates/kagari-bytecode/src/program.rs) uses one
`CompactProgram` with graph-wide `ModuleRef` and `FunctionRef` indices, exports,
origins and update evidence. The [Std generator](../crates/kagari/src/engine/bundled_image/compact.rs)
builds a verifiable closure per group. Every group includes Core/Alloc.
JSON and Random also include Collections. [Installation](../crates/kagari-stdlib/src/portable.rs)
shares immutable verified products and selects their owners. This avoids
installing duplicate bindings but still stores repeated prerequisite bytes
and processes them on the first verification of each product.

At `4de7dc9ed` the [six group images](performance-baseline.md#rust-sdk-call-and-installation-costs)
total 5,493,988 bytes versus 1,598,765 for the former combined Std image.
Counting the separate 702,643-byte Core/Alloc image once gives 6,196,631
current bytes. These counts exclude maps, adapters and executable overhead.

A storage-only probe on those tracked files split each group into consecutive
256-byte blocks, including the final short block. For each block search Core
first, then Collections for JSON and Random only. Encode a match as a one-byte
supplier tag and a little-endian u32 offset, otherwise a zero tag and literal
bytes. Prefix each file with its original u32 length. All six decoded exactly.
The result was 1,471,127 group bytes, or 2,173,770 including Core. Repeating
with 1,024-byte blocks gave 2,421,903 including Core. This demonstrates repeated
bytes. Reconstructing whole images would still repeat decoding and verification.
The probe supplies neither a proposed codec nor a speed or final size prediction.

The [Java SE 21 class format](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-4.html)
defines one class, interface or module per class file. The JVM uses
[symbolic references and resolution](https://docs.oracle.com/javase/specs/jvms/se21/html/jvms-5.html#jvms-5.4.3).
The [JAR specification](https://docs.oracle.com/en/java/javase/21/docs/specs/jar/jar.html)
allows both an entry via `Main-Class` and external dependencies via `Class-Path`.
Kagari borrows symbolic references, groups modules by package, resolves eagerly
before publication and gives applications a stronger closure guarantee.
This fits compiler-free embedding and transactional reload.

## One representation and one execution path

```text
checked program and concrete demands
    -> package records and module blobs
    -> package writer (.kbc) or closure packer (.kapp)
    -> bounded reader + local checks
    -> resolve imports + verify the complete Compact graph
    -> link sealed providers + prepare Runtime installation
    -> Program
```

### Storage and identity

- Both kinds share one indexed envelope, Compact ISA, module encoding and
  verifier. The header carries an explicit kind and checked section ranges.
  The manifest identifies the root, entry if present, package selections,
  dependency edges and platform/provider requirements. A flat directory locates
  internal `ModuleBlob` sections by owner, offset, length and content digest.
  There is no public blob suffix, nested archive tree or shipped build cache.
- Keep [package identity](spec/packages.md#package-identity), module identity,
  declaration kind, exact application and checked signature. Aliases and paths
  used to locate bytes confer no authority. Each module owns its declarations,
  local tables, bodies and imports. Use local indices and typed import slots for
  every cross-module reference, including calls, layouts, statics, interface
  targets, exports, origins and update records. Never persist installation IDs,
  actor state, process pointers or another program's dense indices.
- Distinguish required contract identity from content identity. Imports constrain
  the exact selection and checked facts consumed, including layout and any
  embedded constant or body assumptions. A compatible body edit can keep an
  import valid. Content digests identify canonical bytes for comparison.
  Check actual contracts and bytes before reuse. Digests do not authenticate
  providers. Bind the executable fingerprint to the resolved executable graph,
  including entry and dependency content. Bind container kind and directory
  to container integrity separately. Preserve [source attachment](spec/artifacts.md#retained-source-packages)
  and stripping semantics.
- Canonicalize ordering for identical selections, inputs and options. Pack a
  diamond dependency once. Reject inconsistent selections or conflicting
  content for the same owner. Reject duplicate directory entries even when
  identical. Preserve permitted module import cycles by collecting definitions
  before resolving edges. Keep existing package graph restrictions.

### Generic instances and generated evidence

A downstream call can require code absent from a dependency's original build.
For example, two clients of a generic library can both demand the same concrete
application. Copying the library into each client defeats sharing. Omitting the
application leaves a compiler-free loader unable to construct a body.

The compiler emits each additional concrete body and its required evidence in
a separate section carried by the requesting package. Keep the original
declaration owner and record the exact supplier revision/content it was built
against. Use the existing concrete identity plus checked type environment,
layout and call assumptions. Reconcile equivalent demands once when packing
or linking. Reject conflicts, stale supplier assumptions and missing realizations
before publication. A demand cannot replace a supplied body, introduce public
access, claim provider ownership or mint a Native binding. Validate generated
interface tables and bridges against their supplier contracts, including the
extra intrinsic tables currently accepted by [Std installation](../crates/kagari-runtime/src/native/bundled/installation/compact.rs).
Treat every supplied realization as untrusted script. A supplier digest cannot
prove who generated a body. Keep privileged implementation facts exclusively
in trusted provider products and reject unprovable extensions.

The first producer splits an already checked graph with known demands.
Compiling new source against arbitrary binary-only generic libraries and
generating previously unseen instances at load time are outside this plan.

### Verification and linking

1. **Bytecode** bounds the header, ranges, counts, identity expansion and
   total work across all inputs. Preserve the current 64 MiB file cap and
   enforce aggregate limits before graph allocation. Reject unknown kinds,
   overlap, truncation, trailing data, invalid local references and invalid
   attachments. Check cancellation throughout. Local success cannot authorize
   execution.
2. **SDK and tools** supply immutable inputs from the provided bytes, explicit
   dependency catalog and sealed platform inventory. Resolve only declared
   edges. An application must close its business graph internally even when
   the engine has matching packages. No implicit filesystem or network search.
   Report the requesting chain, missing or conflicting identity and requirement.
3. **Bytecode** resolves typed imports to dense graph indices once, with checked
   operand widths and preserved branch targets, origin PCs and call windows.
   Initially materialize the existing `CompactProgram` and run full verification
   including all members, private evidence, initialization, update coverage
   and cross-module access. Only a complete verified graph reaches Runtime.
4. **Runtime** checks actual bindings, maps and storage against the selected
   providers before returning a program. Resolution runs no script or static
   initializer. Preserve actor-local state and current call selection. The
   interpreter and JIT gain no string lookup or package resolution per call.
   [AOT](spec/aot.md) still requires a separately trusted platform image and
   exact verified graph correspondence. Reject mismatches before native entry.

### Std and reload

Keep Core/Alloc in one trusted internal product spanning both foundation
packages. The public one-package rule applies to distributed `.kbc` files.
Each Std group emits only its owned modules and additional demands.
The six groups are Collections, Math, JSON, Random, Debug and IO. JSON and
Random import Collections. Preserve independent Cargo features,
`with_std_modules` and the all-in-one `with_stdlib()` selection over the same
products. Build and validate each provider map against its exact owner set,
product and dependencies. Verify the foundation once per immutable product set.
Keep callback state, output bindings and installation authority engine-local.

Binary reload supplies a complete successor graph through a new root and its
explicit dependencies, or one application archive. Pin the base before IO,
verify [retained demands](spec/module-activation.md#retained-demand-coverage-and-bounds)
and [activation compatibility](spec/module-activation.md), then publish
atomically. For example, if an old Future can still call a specialization
absent from the new source graph, require its current body in the successor
or reject the update.

Failed, cancelled or stale replacements preserve
the live program and replay state. Successful binary publication clears
source replay. Existing closures, Futures, admitted frames and queued calls
retain selected bodies and environments. Ordinary inner calls select current
implementations. Typed bindings and actor-local statics retain their guarantees.

Start with full graph verification. For measured repeated work, a live
installation may retain immutable module proofs across candidates. Key reuse
on the exact bytes, verifier configuration, imported assumptions, concrete
demands and applicable provider contracts. Recheck affected dependents and
global invariants. Relocate again if dense slots change. Keep callbacks and
actor identities out of shared proofs. Retire unused records with the last
owning snapshot. An unchanged module digest alone cannot justify skipping
linkage or publication checks.

## Proposed user surface

The project example uses short paths for the reported build outputs.

```text
kg build
kg run server.kbc --dep combat.kbc --dep loot.kbc --dep rules.kbc
kg build --app -o server.kapp
kg inspect server.kapp
kg run server.kapp
```

- Default builds emit linkable packages. For a loose file use
  `kg build --app main.kgr -o main.kapp` to request an application.
  Project builds emit each required non-platform package once and report
  the output paths.
  `--app` packs the selected root's closure after validating the entry and
  platform requirements. A library stays buildable without an entry.
  A multi-root workspace must select one application root per output.
- `kg run` accepts either kind subject to entry and dependency checks. Allow
  repeated explicit `--dep path.kbc` inputs for package graphs in both
  `run` and `inspect`. Reject attempts to supplement an application.
  File commands check the suffix against the header and diagnose mismatches.
  Byte inputs use the header.
- `kg inspect` reports kind, root, entry, contained packages/modules, required
  platform, external imports and size breakdown. Preserve complete verification
  before disassembly, even with a function filter. A missing dependency can
  be diagnosed from the directory without claiming verified code. Inspection
  requires no live Host callbacks.
- Keep `Engine::load_bytes` and propose `Engine::load_file` for both kinds.
  Return the same `Program` without running entry. Supply dependency bytes
  explicitly per load or reload, so one request cannot replace another's
  selections. Keep simple calls free of catalog setup when none is needed.
  Keep `export_bytes` for packages and make application export explicit.
  Use a format-neutral file reload operation in place of `reload_kbc_file`.
  Carry cancellation through file and byte paths. Finalize Rust signatures
  against [SDK usage](spec/embedding-api.md) in MB01.

## Implementation sequence

| Phase | Change and exit evidence |
| --- | --- |
| MB00 | Record current artifact inventories, first and repeated load costs, binary sizes and reload work. Capture the diamond, a provider-dependent root and shared concrete demands using current contracts. |
| MB01 | Fix the wire schema, identity and relocation inventory, dependency input API, aggregate limits and diagnostics. Demonstrate deterministic in-memory partition and reconstruction with equivalent exports, source anchors and update evidence. |
| MB02 | Implement module emission, bounded reading, import resolution and full verification on the internal path. Exercise cyclic module references, conflicting selections, forged owners, malformed sections, stale specializations and changed slot order. |
| MB03 | Switch the public KBC writer and reader, Core/Alloc, all six Std products and maps together. Migrate SDK, CLI, Web, inspection and AOT consumers. Regenerate affected fixtures in one batch and remove superseded paths. Prove independent math-only and full installs without source. |
| MB04 | Add the application packer and kind checks to the same pipeline. Run a copied application after removing source and dependency files. Reject missing entry, external business dependencies, custom services, renamed packages and unavailable standard groups before execution. |
| MB05 | Exercise transactional binary successors through both kinds. Measure unchanged work, then specialize proof reuse only where justified. Check a body edit, changed dependency facts, retained generic demands, cancellation and stale publication with live actors. |
| MB06 | Compare size, cold load, repeated load and reload against MB00. Update specifications, SDK examples, CLI help and deployment guidance. Transfer residual findings to the roadmap and retire this plan when acceptance is complete. |

Keep intermediate production builds on one public reader. MB01–MB02 use
internal transformations for comparison until the coordinated MB03 switch.
Preserve ISA and Runtime ABI identifiers under the unpublished development
policy. Make the new framing unambiguous, reject obsolete artifacts and
invalidate affected build outputs. No compatibility reader, general codec
migration, persistent compiler cache, delta file format, package registry,
native bundler or new execution backend is required.

## Acceptance and measurements

- Strengthen existing [CLI artifact tests](../crates/kagari-cli/src/compact/tests.rs),
  [composition coverage](../crates/kagari/tests/compact_composition.rs) and
  [independent feature consumers](../scripts/check_features.py). Compare source,
  package and application results, traps, visible effects and source locations
  where applicable. Include inspection of malformed unselected bodies and a
  source-free consumer with no compiler dependency.
- Require zero copied prerequisite module bodies in Std groups and application
  packages, one owner per module in the resolved graph and one realization per
  equivalent concrete demand. Report incremental evidence separately. Require
  smaller aggregate Core plus full Std bytes than MB00 and check math-only
  independently. Account for maps, metadata and final host binaries separately.
- Measure Core-only, Math, JSON plus Random, all Std, the diamond and a
  one-module edit. Separate compilation, packing, IO, decoding, verification,
  provider installation, linking, first call, steady calls and reload. Count
  bytes and modules processed per stage, peak memory and retained snapshots.
  Record toolchain, hardware, profiles, features, parallelism, cache state,
  sample counts and spread. Investigate regressions before accepting reuse.
- Use focused local tests plus [repository checks](../AGENTS.md) at implementation
  checkpoints. Reserve full workspace and feature/backend/platform matrices for
  CI, including actual native execution and Web artifact-only loading. Record
  unrun scope and unresolved failures here while active.
