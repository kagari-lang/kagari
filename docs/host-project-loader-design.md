# Host package compilation and persistent cache (PL01–PL04)

**PL01–PL03 implemented locally. PL04 queued.** The Rust SDK keeps one
package entry point, `Engine::compile_package`. The engine owns the disk
cache policy. A successful call returns the same source-backed `Program`
with or without reuse. Its actors, bindings, diagnostics, cancellation,
reload and patch eligibility follow the same contracts.

## Public Rust API

**Available today.** With the `source` feature, the
[package compiler](../crates/kagari/src/engine/source/replay.rs) accepts
a directory or a path to `Kagari.toml`. It discovers one selected root and its dependency
closure, checks and links it, and leaves entry invocation to the host.
[Source updates](spec/embedding-api.md#source-updates) already support
`reload_package()`, `reload_package_from(manifest)` and `reload_files(edits)`.
The [opt-in package cache](spec/embedding-api.md#package-compilation-cache)
preserves source authority on exact hits.

**Target API.** These are signatures for the source-enabled SDK. PL01 adds
two builder methods and broadens both existing package input methods.
PL03 adds two methods to `SharedProgram`. The cancellation token is
`kagari_base::cancellation::CancellationToken`, as in existing SDK calls.

```text
impl EngineBuilder {
    pub fn with_compile_cache(self) -> Self
    pub fn with_compile_cache_dir(self, dir: impl AsRef<Path>) -> Self
}

impl Engine {
    pub fn compile_package(&self, path: impl AsRef<Path>) -> Result<Program>
    pub fn compile_package_with_cancel(
        &self, path: impl AsRef<Path>, cancel: &CancellationToken,
    ) -> Result<Program>
}

impl SharedProgram {
    pub fn reload_changed(&self) -> Result<bool>
    pub fn reload_changed_with_cancel(&self, cancel: &CancellationToken) -> Result<bool>
}
```

Choose one engine configuration. The rest of the host code stays the same.

```rust
use kagari::{Engine, Result, SharedProgram};

fn load_scripts(engine: &Engine) -> Result<SharedProgram> {
    Ok(engine.compile_package("scripts")?.into_shared())
}

fn example() -> Result<()> {
    let engine = Engine::builder().with_compile_cache().build()?;
    let program = load_scripts(&engine)?;
    let _actor = program.actor();

    // Call from the host's own event loop or file watcher.
    if program.reload_changed()? {
        println!("Published the updated scripts");
    }
    Ok(())
}
```

| Engine configuration before `build()?` | SDK package cache |
| --- | --- |
| `Engine::builder()` | Disabled. Skip disk cache reads, writes, directory creation and locking. |
| `Engine::builder().with_compile_cache()` | Use the selected workspace's `target/kagari/`, including a single-package project. |
| `Engine::builder().with_compile_cache_dir("target/kagari")` | Enable reuse at the specified store root. Resolve relative paths once at engine construction against the host working directory. Append no extra `kagari/` component. |

The last cache setter wins. Open the store only for a package request.
The policy leaves loose documents, explicit exports and artifact loading
unchanged. Keep [CLI defaults](spec/toolchain-tools.md#exact-build-reuse).
Project builds and runs already use exact reuse by default. Partial reuse
defaults to on for dev and off for release. `--no-incremental` bypasses both.

`compile_package("scripts")` and `compile_package("scripts/Kagari.toml")`
select the same manifest. Resolve a directory at its own level without
searching ancestors or changing the approved source tree. Preserve
[workspace selection](spec/packages.md) and require exactly one selected
root. A workspace with several members and one default member works.
For ambiguous selection, keep the existing diagnostic and explicit
[project input route](../crates/kagari/examples/package_workspace.rs).
Any future member selector belongs to the source request.

## Execution and ownership

1. The SDK normalizes the input and uses the existing
   [package discovery](../crates/kagari/src/engine/source/replay/package.rs)
   and provider environment. Capture current inputs once. A cache hit can
   still require reading and parsing files to discover modules. Reuse the
   captured bytes on a miss. Preserve source diagnostics and cancellation.
2. With caching off, use the current in-memory installation path. With
   caching on, compare the complete request against a committed delivery
   using the [existing reuse rules](architecture.md#local-compiler-sessions).
   Match toolchain, effective compilation options, root and dependency
   identities, aliases, actual document contents, installed providers
   (including Std and Host contracts) and required product capabilities.
   A path, timestamp, file length or Host fingerprint alone is insufficient.
3. For an exact hit, verify the complete root and companion graph and link
   with the current installation. Retain the source baseline described
   below. Support [packages with Host services](spec/embedding-api.md#artifact-api)
   and their suppliers. Requiring a standalone `.kapp` would exclude valid
   embedded programs. Never infer executable authority from a cache key.
4. On a miss, the [compiler driver](../crates/kagari/src/engine/source/driver/incremental.rs)
   may rebind eligible checked bodies from up to two
   prior generations in PL02. Recompute missing or invalid work. Install
   the verified in-memory result directly. A successful build can publish
   a reusable delivery without a write/read round trip to run it.

Share the applicable [CLI store](../crates/kagari-cli/src/project/store.rs)
mechanisms for exact comparisons, ownership, locking, atomic commit and
history rotation below the two callers. Keep CLI argument parsing, status
output, explicit exports and command policy in the CLI. Share entries only
when the complete reuse contract matches. Keep progress request-local via
[CompileObserver](../crates/kagari/src/engine/source/observer.rs). Hosts
need no hit classification to run or reload a program.

[Rust 1.85's dependency graph](https://github.com/rust-lang/rust/blob/1.85.0/compiler/rustc_query_system/src/dep_graph/graph.rs)
and its [query validation model](https://rustc-dev-guide.rust-lang.org/queries/incremental-compilation-in-detail.html)
illustrate why the compiler owns dependency validation. Kagari additionally
links against a live Host installation and updates running actors. The SDK
owns the association between captured source and the installed revision.
Compiler query records alone cannot establish that association.

### First reload after exact reuse

A normal [source installation](../crates/kagari/src/engine/source/replay/patch.rs)
owns the checked program, edit snapshot, inputs, origin and admission
baseline. [Artifact loading](../crates/kagari/src/engine/input.rs) has no
source replay context. Returning its result unchanged would break the
first source update after a cache hit.

In PL01 keep the immutable input capture, origin and compilation environment
for the exact installed version reachable through the existing program
lifetime. Share existing inputs where possible. On the first source edit,
recover the checked replay state for that version and establish its
correspondence with the installed patch base before preparing a change.
Persistent hints can disappear at any time. Recovery must also work from
the retained inputs alone. If the loader cannot guarantee recovery for a
candidate, take the ordinary source path before returning the program.

For example, start from a cached version A, edit a dependency on disk to B,
then call `reload_package()`. Recover A from the startup capture and compare
the new capture B against A. Reconstructing both sides from disk would hide
the edit. A first `reload_files()` must likewise operate on A even if a
different file has changed on disk.

Retain the [existing publication checks](../crates/kagari/src/program/reload.rs).
Prepare outside the publication lock. Only the winning revision can replace
the active inputs, directory and replay state. Failed or cancelled updates
leave the last successful revision usable. A successful binary patch clears
source replay, including any deferred recovery. Artifact-only programs still
return `MissingCompilationContext` for source updates.

### Disk changes and in-memory edits

`reload_changed()` works for source packages even with caching disabled.
The host chooses when to poll. Compare the selected package inputs against
the last successful **disk** capture, including dependency and manifest
changes that affect the selected program. Use content and resolved input
identity. Equal timestamps and lengths do not establish equality.

| Operation | Effect on success |
| --- | --- |
| `reload_changed()` with unchanged disk inputs | Return `Ok(false)`. Keep in-memory edits and the current revision. Skip publication and cache writes. |
| `reload_changed()` with changed disk inputs | Use the captured package as for `reload_package()`. Return `Ok(true)` only after publication. This replaces in-memory overrides. |
| `reload_package()` | Explicitly restore the disk package, even when only in-memory edits differ. |
| `reload_package_from(manifest)` | Switch the active directory and disk comparison point together after checking logical identity. |
| `reload_files(edits)` | Update the live source capture only. Keep the disk comparison point and disk cache unchanged. |

Propagate acquisition, compilation, cancellation and publication errors.
A failed attempt must remain retryable on the next poll. For loose documents
use the existing package-operation error. In PL03 a successful disk update
may refresh the cache only for its captured inputs, after publication.
A live patch alone is insufficient for restart. Reuse requires a complete
verified delivery. Skip refresh if one is unavailable. A late writer must
not overwrite a newer committed generation.

### Storage and failures

Use [managed product ownership](spec/toolchain-tools.md#managed-build-products).
Private comparison and query records can contain full source text. Use a
directory with trusted local writers. Verify disk artifacts on every load.
Keep explicit Host limits, path safety, ownership checks and cancellation
throughout. Missing, stale or damaged entries, lock contention and ordinary
cache I/O failures permit an uncached build. Never bypass unsafe-path or
ownership rejection. A failed optional write cannot undo live publication.
Publish complete generations atomically and leave the last valid generation
available after interrupted writes. Do not persist Rust callbacks, runtime
objects, actor state or execution authority.

## Implementation and acceptance

PL01 uses the shared package store lock and staging primitives with a private
SDK delivery. CLI and SDK toolchain identities differ. The SDK binds its
unpublished workspace compiler sources, manifests, lockfile and target at
build time, independent of the embedding executable. A fresh-process
split-package test distinguishes an actual hit from an ordinary build.
Selected tests exercise cancellation, overflow separation, cache loss,
first edits, provider rebinding and stale writes. Review found premature
Windows path normalization and repeated baseline recovery on failed edits.
Keep route checks at the store and retain recovery only for the winning
capture.

PL02 reads only the relevant part of the committed generation. On a
content miss it seeks past old executable bytes and consults up to two
independently validated checked-body frames. The new delivery binds its
predecessor so a slow writer cannot replace a later A after A → B → A.
The request releases the query session when the checked snapshot becomes
an edit base. The split-package child process compares execution with a
forced build and reads actual compiler work counters for a leaf edit.
The [compiler session contract](architecture.md#local-compiler-sessions)
persists checked bodies and supports separate verified output rewriting.
There is no cross-process unoptimized MIR store. Use the checked-body
path for PL02. The external performance workloads and full CI are pending.

PL03 compares disk provenance before recovering a cached baseline. Tests
cover unchanged polls, unsaved edits, same-size changes with preserved
timestamps, cancellation, failed retries, staged directories and exact
restart. Review identified physical origin changes, redundant re-export
of an existing delivery and live implementation order. Keep the complete
delivery when it already matches. Skip write-back for staged identities
and realigned implementations. For eligible misses, synchronous export
uses the checked successor after publication and can add lowering and
encoding time to a reload. No background service runs in the SDK.

| Phase | Deliverable and distinguishing checks |
| --- | --- |
| **PL01** | Ship the builder policy, directory input, shared store primitives, exact reuse and first-edit recovery together. Compare disabled, cold and fresh-process warm starts. Check a single default member, ambiguous roots, Host dependencies, changed Host signatures, overflow settings, damaged entries and cancellation. Delete the store after a hit and exercise first edits against A, failed B, retry and competing publication. |
| **PL02** | Enable persistent partial reuse. Edit one leaf, observe actual body or MIR reuse and compare output, diagnostics and calls with a forced build. Exercise history rotation, rejected hints and concurrent writers. |
| **PL03** | Add both polling methods and disk refresh. Check no-op revision stability, equal-length edits with preserved timestamps, unsaved overrides, staged roots, failed publication, actor state and restart after refresh. |
| **PL04** | Separately design and implement external `kg build --watch` delivery. Keep [Host contract restrictions](spec/toolchain-tools.md#host-contract-inputs). Demonstrate a host built without `source` loading a verified package and applying a compatible binary update. |

Measure discovery, verification, linking, compilation, retained baseline
memory and first reload separately. Keep the 14-module and 29-module
workloads and the original warm-start goal of under 20 ms with VM or
tiered JIT as measurement targets. Report actual conditions and results
before claiming a speedup. Keep execution policy independent of caching.

A separate project lifetime would need a concrete owner for multiple
programs, background work or coordinated publication. This plan adds no
project wrapper, SDK watcher, public cache report, C ABI or native code
cache. Deployment continues to load explicitly supplied artifacts.
