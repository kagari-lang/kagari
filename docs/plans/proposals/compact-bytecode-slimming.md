# Compact bytecode, verification, identity and startup

## Status and links

Converged Topic 5 design proposal (aligned with
[04 · Bytecode & Verification](architecture/bytecode-and-verification.md) and
[01 · Identity & Types](architecture/identity-and-types.md)).
[Architecture](../../architecture.md), [Compact bytecode](../../spec/bytecode.md),
[artifacts](../../spec/artifacts.md), [traits](../../spec/traits.md) and
[module activation](../../spec/module-activation.md) own shipped contracts.
Coordinate with [compiler optimization](compiler-optimization.md),
[host interop and async](host-interop-and-async.md),
[10M-LOC build scale](ten-million-loc-build-scale.md) and
[startup measurements](../../performance/startup.md).

## Goal and non-goals

Preserve Compact's zero-trust independent verification boundary while making
ownership clean, aggregate identity exact, and fresh-process `.kbc` startup
lean without weakening safety or introducing parallel proof caches:

1. **P0 contract & baseline alignment:** resolve the generic-evidence wording
   conflict in `docs/spec/traits.md` and rebaseline cold startup against the
   actual seven-image modular platform inventory (Core + six Std groups, plus
   optional Log).
2. **P1a immutable seal vs placement draft:** split installation-dependent
   placement and mutable verification-owned fields (`layouts`, `flow`,
   `iterations`, `groups`, `native_inputs`, `frames`, enum storage) out of
   `VerifiedCompactProgram` into `prepare::Draft` inside `kagari-bytecode`,
   with explicit VM vs native coordinate views and one shared
   `PortableDirectory<'_>` ordinary slot walk.
3. **P1b exact aggregate contracts:** replace Runtime's private `LayoutKey`
   projection with `HashTrieMapSync<Ty, LayoutContract>` directly (preserving
   `Mismatch` vs `Missing` distinction before entering full `Ty` lookup),
   updating reflection and patch linking coherently.
4. **P2 sound cold-startup reductions:** eliminate measured redundant work on
   CLI `.kbc` execution (execution-only admission, explicitly fixed
   non-reloadable CLI link without publication digest, Watch-only skipping
   while retaining verified trap `origins`, shared installation-local
   foundation indexes) while keeping full independent verification and keeping
   [BL06](../../implementation-roadmap.md#modular-bytecode-and-applications)
   open until both retention (`+43,616 B` vs `+27,216 B`) and SDK small-input
   regressions clear.

**Non-goals:** Do not add a serialized `FrameMap` wire certificate, delete
`verify/{groups,frame,iteration}` or move `bytecode/src/native/` into
`kagari-codegen`, add a second container layout beside F1-F6, bypass
independent verification via CI/compiler trust tiers or lazy function
admission, introduce a global type interner or persistent proof cache, or add
`MAY_CONTAIN_HOST` to `Ty`.

## Key decisions and invariants

### 1. Keep independent verification, forward flow and backward demand

F1-F6 optional section partitioning (`Debug`, `Reflection`, `Reload`, outer
`SourceTail`), platform record borrowing (75.3% smaller Std images),
in-process `EmbeddedImage::verified` sharing, lazy `executable_fingerprint`
memoization, and `verify_export` equality-based proof reuse are already shipped.

- **Reject serialized `FrameMap` completely:** definite-initialization bitsets
  cannot express staged outgoing windows (two branches with identical init
  bitmaps can stage `i32` vs `i64` in scalar slot 0), forward validity cannot
  prove precise backward GC demand at `Await` (dropping a live root causes UAF;
  keeping all initialized locals can retain dead `HostHandle`s and alter park
  eligibility), and dense masks blow up (64 MiB at 32,768 refs x 16,384 awaits,
  whereas the live sparse-run demand solver already reduced the 16,384-site
  peak from 71 MB to 4.99 MB).
- **Keep `verify_export` exact-graph proof reuse:** never skip encoded-graph
  verification in release builds; `same_graph` equality carries the proof
  without re-verifying identical graphs while rejecting altered graphs.
- **Clarify [`docs/spec/traits.md`](../../spec/traits.md#generic-implementation-interface-instances):**
  scope template/proof-tree retention to compiler and library artifacts;
  Compact executable artifacts verify closed receiver/interface applications,
  concrete tables, ancestry, access and resolved targets without source
  templates or proof trees.

### 2. Separate immutable `VerifiedCompactProgram` from `prepare::Draft` (P1a)

Today `VerifiedCompactProgram` carries initially empty installation fields
(`iterations`, `groups`, `native_inputs`, `frames`, enum storage) alongside
`verify.rs`-populated `layouts` and `flow` that `prepare_for_link` mutates
before lending `&VerifiedCompactProgram` back. VM frame/root planning and
native projection use distinct coordinates (e.g., before PC 0 VM mask `3`
retains `Range` while native mask `1` omits it).

- **Immutable seal:** `VerifiedCompactProgram` holds only portable verified
  facts (inspect, export, closed offline rebuild, unbound AOT projection).
- **Placement draft (kept in `kagari-bytecode`):** `prepare::Draft` consumes
  the seal with borrowed `prepare::Inputs<'_>` (taking installation-private
  ownership of `layouts` and `flow` written by `verify.rs` together with
  `iterations`, `groups`, `native_inputs`, `frames` and enum storage) and
  exposes explicit bundled VM and native placement views (decoded ops + flow +
  iteration together, sparse overrides for unaffected bodies) while allowing
  parallel slot planning and projection (`runtime/code/compiled.rs`) and
  preserving `check_features.py` isolation (VM-only and `aot-load` need no
  `kagari-codegen`).
- **Shared ordinary slot walk:** unify `patch/directory.rs` and
  `runtime/code/slots.rs` onto one checked `PortableDirectory<'_>` traversal
  that also exposes original decoded relocation candidates for canonical
  publication.

### 3. Direct `Ty` keys in `AggregateContracts` (P1b)

Replace Runtime's private `LayoutKey { declaration, arguments: Vec<Ty> }` in
[`code/aggregate.rs`](../../../crates/kagari-runtime/src/code/aggregate.rs)
with `HashTrieMapSync<Ty, LayoutContract>`.

- `Ty` is pointer-sized (`Arc<TyData>` with cached hash and tag), so lookups
  borrow `&Ty`, inserts clone an `Arc` without rebuilding argument `Vec`s, and
  independently decoded equal types compare equal while preserving nominal
  category tags.
- Update struct and enum lookups together (`reflection.rs` already holds full
  `Ty`; preserve field-offset visibility order, keep enum `Mismatch` vs
  `Missing` fault distinction **before** entering full `Ty` lookup, preserve
  descriptor-scoped `EnumStorage`, and keep patch redeclaration rejection plus
  persistent-map sharing).
- Lifecycle controls (`performance/architecture/lifecycle.md`) already show
  descriptors/metadata alone retain `0` retired code units across 128
  replacements; validate retained term memory and argument-vector allocations
  on the candidate directly.

### 4. Sound cold-startup reductions (P2) and conditional experiments (P3)

Live inspection of the seven checked-in standard platform images (205,155 B,
1,133 functions, 248,367 B expanded manifests) shows `Debug` payloads occupy
86,133 B (35%), `Reflection` 393 B, and `Reload` only 14 B (2 B per image).
Meanwhile, each Std image borrows 10-11 of Core's 18 foundation modules and
supplies local specializations for the rest, so skipping `verify_foundation`
wholesale is unsound.

Prioritize measured, authority-preserving startup work:

1. **Execution-only CLI admission:** switch `kagari-cli/src/compact.rs` from
   full `CompactArtifact::from_bytes` + discard-source to existing
   `verify_executable()` once diagnostic parity is verified.
2. **Explicitly fixed non-reloadable CLI installation:** an empty-list section
   `03` is still reload-publishable — **never infer digest or patch-directory
   omission from section length (e.g. 2 B)**. Permit skipping patch-directory
   construction and canonical publication predecessor digests **only** on an
   explicitly fixed, non-reloadable CLI execution path; ordinary SDK links
   retain the full reload contract.
3. **Selective optional Watch skipping while retaining trap `origins`:**
   non-debugging execution **must not** discard verified F6 section `01`
   (`Debug`) `origins` wholesale, or ordinary CLI runtime traps (such as
   division by zero) lose the source byte spans required by
   [`docs/spec/error-reporting.md`](../../spec/error-reporting.md). Retain
   verified `origins` (or equivalent on-demand recovery) on non-debugging runs,
   skip only optional Watch work where legal, and test malformed Watch ranges
   separately from unprovable Watches.
4. **Shared installation-local foundation indexes:** build Core foundation
   layout/view lookup indexes once per installation and reuse across Std
   groups in `dependency_matches()` instead of rebuilding per group.
5. **Measured registrar/supplier reuse:** investigate immutable selector/
   registrar reuse and exact supplier-proof reuse only where dependency and
   relocation scope is independently established (never treating fingerprints
   as provider authorization).

Defer two cross-cutting items to **P3**:
- **Body-owned `Option<Box<ParkTable>>` (`04` §4):** only promote if real
  body/site distributions show lower retained memory without one-site (40 ->
  80 B), dense-query or actual parking regressions.
- **Prechecked Core/Std compiler evidence:** requires generic bodies,
  associated outputs, positive/negative resolution dependencies, prelude
  variants and diagnostics (not declarations only); owned by
  [Frontend, Sema & LSP](frontend-sema-lsp.md) and
  [10M-LOC build scale](ten-million-loc-build-scale.md).

## Remaining steps and acceptance

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **P0 · Spec & baseline** | Clarify generic-vs-Compact evidence wording in `docs/spec/traits.md`; rebaseline cold `.kbc` / `.kgr` startup on the 7-group modular provider inventory separating decode, verify, Debug, foundation, publication digest, link and RSS. | Updated spec passes `check_docs.py`; fresh baseline separates Core-only, six-group Full and Log across stripped, source-bearing, reloadable and fixed paths. |
| **P1a · Seal / Draft split** | Extract installation-private fields (`layouts`, `flow` written by `verify.rs`, plus `iterations`, `groups`, `native_inputs`, `frames`, enum storage) from `VerifiedCompactProgram` into `prepare::Draft` with explicit VM/native placement views and shared `PortableDirectory<'_>`; convert initial, patch, offline and AOT consumers coherently. | Identical accepted programs, V-rules, PCs, VM vs native root masks (including `Range` mask `3` vs `1`), effects, patches and `check_features.py` isolation; parallel projection preserved. |
| **P1b · Direct `Ty` index** | Replace private `LayoutKey` with `HashTrieMapSync<Ty, LayoutContract>` across struct/enum lookup, reflection and patch linking, preserving `Mismatch` vs `Missing` checks before entering full `Ty` lookup. | Parity across reflection, enum `Mismatch`/`Missing` faults, patch redeclaration/reuse and 128-replacement lifetime controls; zero argument-`Vec` reconstruction on lookup without retained-term regression. |
| **P2 · Cold startup** | CLI `verify_executable()`; explicitly fixed non-reloadable CLI link skipping publication digest (never inferred from section `03` length; SDK contract unchanged); selective Watch skipping while retaining verified trap `origins` (or equivalent on-demand recovery); shared installation-local foundation indexes; targeted registrar/supplier experiments. | Measurable fresh-process `.kbc` win preserving runtime trap byte spans per `error-reporting.md`, with negative controls (changed transitive constants, swapped providers under equal bytes, malformed F6, malformed vs unprovable Watch ranges, reload `A -> B -> C` parity); close BL06 **only** when both Full retention (`+43,616 B` vs `+27,216 B`) and SDK small-input regressions clear (not on CLI speedup alone). |
| **P3 · Conditional** | Measured `ParkTable` trial; coordinate prechecked Core/Std compiler evidence with Topics 6/7; evaluate further platform/type sharing only on fresh evidence. | Promoted only on paired release win with zero semantic, retention or dense-workload regression. |
