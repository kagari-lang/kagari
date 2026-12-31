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
4. **P2 sound cold-startup & export reductions:** eliminate measured redundant
   work on CLI `.kbc` execution and fresh exports — demand-driven CLI provider
   group selection from verified executable contracts (avoiding all six Std
   groups on Std-free `.kbc`s), three explicit diagnostic admission modes
   (`Execution` with deferred checked origins & no Watch / `Debuggable`
   selected before preparation / `Tooling`), explicitly fixed non-reloadable
   CLI link without publication digest, shared installation-local foundation
   indexes, and internally owned same-process `encode_delivery` binding —
   while keeping 100% independent verification on all external inputs and
   keeping [BL06](../../implementation-roadmap.md#modular-bytecode-and-applications)
   open until both retention (`+43,616 B` vs `+27,216 B`) and SDK small-input
   regressions clear.

**Non-goals:** Do not add a serialized `FrameMap` wire certificate, delete
`verify/{groups,frame,iteration}` or move `bytecode/src/native/` into
`kagari-codegen`, add a second container layout beside F1-F6, bypass external
independent verification via CI/compiler trust tiers or `&'static [u8]`
unchecked admission, manufacture incomplete `VerifiedCompactProgram` seals,
expose safe `bind_unchecked` for arbitrary caller bytes, introduce a global
type interner or persistent proof cache, or add `MAY_CONTAIN_HOST` to `Ty`.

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
- **Internal same-process `encode_delivery` (replacing redundant release reopen):**
  for freshly produced same-process exports, move serialization and existing
  BLAKE3 `Record::bind` into one trusted internal operation owned by
  `PackageProduct` (`encode_delivery`), validating delivery shape, supplier
  order, representation bounds and encoder diagnostic normalization directly.
  Skip redundant reopening/graph comparison in normal optimized CLI builds,
  while retaining full round-trip verification in Rust `debug_assertions`
  builds, tests, image-generation acceptance and an explicit `--verify-export`
  flag. Never expose unchecked binding of arbitrary caller-supplied bytes;
  external readers always run full independent verification (sync
  `docs/architecture.md` and `docs/spec/toolchain-tools.md`).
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
86,133 B (35%, 11,944 source locations, **0 Watches**), `Reflection` 393 B,
and `Reload` only 14 B (2 B per image). Meanwhile, `kagari-cli/src/compact.rs`
currently installs all six default Std groups unconditionally even for
Std-free `.kbc` executables, and each Std image borrows 10-11 of Core's 18
foundation modules while supplying local specializations for the rest, so
skipping `verify_foundation` wholesale is unsound.

Prioritize measured, authority-preserving startup work:

1. **CLI demand-driven Std provider selection (immediate):** verify the
   external `.kbc`/`.kapp` completely first, extract required installed
   provider groups from its complete verified executable closure (preserving
   eliminated-call and dormant-publication Native/storage requirements),
   intersect with the CLI-authorized provider set, close dependencies via
   `Selection`, and pass matching output/Log options. Genuinely Std-free CLI
   executables install zero Std groups; SDK installation and reload authority
   remain unchanged.
2. **Execution-only CLI admission & explicitly fixed non-reloadable link:**
   switch `kagari-cli/src/compact.rs` from full `CompactArtifact::from_bytes`
   + discard-source to `verify_executable()` once diagnostic parity is
   verified. Never infer digest or patch-directory omission from section `03`
   length (2 B empty-list section `03` is still reload-publishable); permit
   skipping patch-directory construction and canonical publication predecessor
   digests **only** on an explicitly fixed, non-reloadable CLI execution path.
3. **Three explicit diagnostic admission modes (lazy `Debug`, upfront `Watch`):**
   split admission into `Execution` (mandatory executable verification +
   deferred checked trap origins, zero Watch work), `Debuggable` (selected
   **before** preparation/execution because `verify/iteration.rs`,
   `code/control.rs` and `vm/parking.rs` drop watch-only dead values
   irreversibly once non-debuggable execution starts), and
   `Tooling / Export / Rebuild` (fully materialized). Keep outer F6 framing
   fatal and inner degradation scope intact (`docs/spec/bytecode/encoding.md`).
   Store an immutable diagnostic attachment (section `01` bytes, string
   dictionary ownership, original function mappings, checked instruction/
   exceptional origins, document bounds and dictionary expansion budget) for
   thread-safe retryable-on-cancellation first-use lookup on traps/backtraces.
   Provider-only Core/Std installation omits Debug materialization. Note:
   without a wire change, F6 section `01` stays inside the compressed manifest,
   so lazy `Debug` saves parsing, validation and memory rather than manifest
   decompression.
4. **Shared installation-local foundation indexes:** build Core foundation
   layout/view lookup indexes once per installation and reuse across Std
   groups in `dependency_matches()` instead of rebuilding per group.
5. **Measurement-gated generated official provider metadata (CDS-style):**
   never trust raw `&'static [u8]` through open `EmbeddedImage::new` or
   manufacture an incomplete `VerifiedCompactProgram`. If Core/Std startup
   remains material after items 1-4, generate sealed build-time installation
   metadata from verified official pairs (provider identities, cohorts,
   checked descriptors, selector maps, canonical foundation indexes, and
   narrow official evidence for `code/fixed/ranges.rs`) while keeping
   installation-time Rust binding/adapter checks and full independent
   verification for all external provider pairs and apps.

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
| **P2 · Cold startup & export** | Internally owned `PackageProduct::encode_delivery` (skipping redundant reopen in normal optimized CLI builds; full round-trip in `debug_assertions`, tests and `--verify-export`); CLI demand-driven Std provider selection; `verify_executable()` & explicitly fixed non-reloadable CLI link; `Execution` / `Debuggable` / `Tooling` diagnostic admission (deferred checked trap origins, upfront Watch selection, provider-only Debug omission); shared installation-local foundation indexes. | Measurable fresh-process `.kbc` & export wins: zero Std groups installed for genuinely Std-free `.kbc`s; eager-vs-lazy trap origin parity (including counted-loop poll PCs, cancellation retry and retained old images) per `error-reporting.md`; negative controls pass (malformed outer F6, malformed vs unprovable Watch, swapped providers, reload `A -> B -> C`, independent reader rejecting malformed exports); close BL06 **only** when both Full retention (`+43,616 B` vs `+27,216 B`) and SDK small-input regressions clear. |
| **P3 · Conditional** | Measurement-gated build-time sealed official provider metadata (CDS-style, preserving external pair verification); measured `ParkTable` trial; coordinate prechecked Core/Std compiler evidence with Topics 6/7. | Promoted only on paired release win after P2 with zero semantic, authority, retention or dense-workload regression. |
