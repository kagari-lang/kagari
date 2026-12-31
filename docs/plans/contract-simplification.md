# Runtime, Host, Debug and Verification Simplification

## Status and links

- **Status:** Active user-authorized multi-phase plan (**Phases 1–7** ready
  for phased implementation; **Phases 8–9** measurement-gated follow-ups).
- **Related proposals:** [GC, heap and collections](proposals/gc-heap-and-collections.md),
  [Host interop and async](proposals/host-interop-and-async.md),
  [Compact bytecode, verification, identity and startup](proposals/compact-bytecode-slimming.md),
  [10M-LOC build scale](proposals/ten-million-loc-build-scale.md).
- **Authoritative specs to update before behavior changes:**
  [runtime](../spec/runtime.md), [security](../spec/security.md),
  [toolchain tools](../spec/toolchain-tools.md),
  [host interop](../spec/host-interop.md), [bytecode](../spec/bytecode.md),
  [bytecode encoding](../spec/bytecode/encoding.md),
  [artifacts](../spec/artifacts.md),
  [error reporting](../spec/error-reporting.md),
  [debugger](../spec/debugger.md), [JIT](../spec/jit.md),
  [module activation](../spec/module-activation.md),
  [standard declarations](../spec/standard-declarations.md),
  [architecture](../architecture.md),
  [runtime architecture](../architecture/runtime.md).

## Goal and non-goals

Remove four high-cost over-strict internal rules without weakening Kagari's
memory safety, Host capability authority, hot-reload continuity or zero-trust
external artifact verification:

1. **Unified allocator-slot `max_live_bytes` quota & static short literals
   (Phase 1):** make allocation placement quota-independent and allow bounded
   immutable empty/ASCII literal sharing under finite quotas.
2. **Same-process export ownership & CLI demand-driven Std selection
   (Phases 2–3):** stop re-decoding freshly serialized same-process outputs in
   optimized CLI builds and stop installing unused Std groups for CLI `.kbc`
   runs.
3. **Concrete Host diagnostics & two-proof `no_host_handles` cliff removal
   (Phases 4–6):** catch concrete direct/tuple-exposed Host storage in Sema
   and eliminate actor-wide fast-path collapse once any Host handle is issued.
4. **Explicit `Execution` / `Debuggable` / `Tooling` diagnostic admission
   (Phase 7):** defer checked trap origin decoding on non-debugging runs and
   omit provider-only Debug materialization while keeping upfront Watch
   correctness.

### Non-goals

- Do **not** alter the 128-generation hot-reload policy, `Profile::Release`
  wrapping arithmetic, ABI/format identifiers or external `.kbc`/`.kapp`/
  `.kpkg`/patch independent verification.
- Do **not** add an implicit `?Storable` generic trait bound, monomorphization-
  time Host storage errors, or Host-capable `EnumStorage::Direct` carriers
  (and never assume `Option<Host>` uses Direct storage).
- Do **not** expose a safe `bind_unchecked` API for caller-supplied bytes,
  trust raw `&'static [u8]` via open `EmbeddedImage::new`, or construct
  `VerifiedCompactProgram` from a digest alone.
- Do **not** widen `PreparedInstruction` beyond 12 bytes or drop Host-free
  objects from parked GC root sets.

## Key decisions and invariants

### 1. Quota-independent placement and bounded static literals (Phase 1)

- Replace the finite-quota exact-layout guard in
  [`heap/strings.rs`](../../crates/kagari-runtime/src/heap/strings.rs),
  [`heap/page.rs`](../../crates/kagari-runtime/src/heap/page.rs) (`exact`
  parameter on `string_class`), and
  [`heap/storage.rs`](../../crates/kagari-runtime/src/heap/storage.rs) with
  one authoritative placement decision (`Placement::{Page { class },
  Individual { layout }}`) billed by occupied allocator-slot stride or
  aligned individual extent. Quota gates admission only; preserve hard OOM
  determinism, rollback, write barriers, cancellation and Native cleanup.
- Remove the `max_live_bytes == usize::MAX` dependency from
  `shares_literals()` in [`vm/native.rs`](../../crates/kagari-runtime/src/vm/native.rs)
  and [`vm/jit.rs`](../../crates/kagari-runtime/src/vm/jit.rs) so the static
  129-entry empty/ASCII table is shared across bounded and unbounded actors
  (preserving bounds, UTF-8, reentry and cancellation checks; never generalize
  into unbounded dynamic interning).
- Keep the three `usize::MAX` pre-allocation pressure-estimate branches in
  [`heap.rs`](../../crates/kagari-runtime/src/heap.rs) untouched initially
  (separate pacing question). Keep M1's four string-only classes
  (`12/20/24/28 B`) provisionally, and run a paired benchmark against
  general-only and `20/24 B`-only (`12 B` gains only +3.2% slots/page under
  the 256-slot bitmap cap) to decide pruning separately.

### 2. Controlled same-process export and CLI provider selection (Phases 2–3)

- **Phase 2 (`encode_delivery`):** move serialization and existing domain-
  separated BLAKE3 `Record::bind` ([`source/reuse.rs`](../../crates/kagari-compiler/src/source/reuse.rs))
  into one internally owned `PackageProduct::encode_delivery(kind, policy,
  cancel)` path covering both [`delivery.rs`](../../crates/kagari-cli/src/delivery.rs)
  and [`standalone.rs`](../../crates/kagari-cli/src/standalone.rs). Validate
  delivery shape, package ownership, ordered suppliers, representation bounds
  and encoder diagnostic normalization directly. Skip redundant reopening in
  normal optimized CLI builds; retain full round-trip verification in Rust
  `debug_assertions`, tests, image-generation acceptance and an explicit
  `--verify-export` CLI option.
- **Phase 3 (CLI demand-driven Std selection):** in
  [`kagari-cli/src/compact.rs`](../../crates/kagari-cli/src/compact.rs),
  completely verify the external `.kbc`/`.kapp` first, extract required
  installed provider groups from its full verified executable closure
  (preserving eliminated-call and dormant-publication Native/storage
  contracts), intersect with the CLI-authorized provider set, close
  dependencies via [`selection.rs`](../../crates/kagari-stdlib/src/selection.rs),
  and supply matching output/Log options to
  [`portable.rs`](../../crates/kagari-stdlib/src/portable.rs). Leave SDK
  installation and reload authority unchanged.

### 3. Concrete Host diagnostics and split Host-free proofs (Phases 4–6)

- **Phase 4 (Sema layout-independent concrete rule):** define a semantic
  predicate for directly exposed or tuple-nested concrete `Host` types
  (`Host -> prohibit`, `Tuple -> prohibit if any element prohibited`,
  `Parameter / unresolved -> defer`). Reject at ordinary Script storage sites
  in [`typeck/check/fields.rs`](../../crates/kagari-sema/src/typeck/check/fields.rs)
  (distinguishing Script structs from Native/Host field declarations, plus
  enum payloads), [`typeck/check/statics.rs`](../../crates/kagari-sema/src/typeck/check/statics.rs),
  and [`typeck/body.rs`](../../crates/kagari-sema/src/typeck/body.rs) (concrete
  non-empty array literals and `[host; n]` repeats including `n = 0`). Keep
  generic definitions, function signatures, `Option<Host>` / `Result<Host, E>`
  as types (`verify/layout.rs` already boxes them), temporary tuples, and
  empty `[]` valid. Keep runtime `HostStorage` traps and completed operand
  effects for generic instantiations and source-free Compact products.
- **Phase 5 (Proof A — ordinary storage safety):** extend/reuse
  `opaque_storage_reference` and `opaque_inputs` (closures, interfaces,
  arrays and structs are already opaque for ordinary storage; add recursively
  safe tuples where verified layout justifies it). Gate VM reference stores
  (`SetStructFieldRef`, `ArraySetRef`) and `DirectRef`/`NestedEnum`
  construction via `!site.storage_safe && !execution.no_host_handles()`,
  selecting specialized link-time dispatch variants in
  [`code/control.rs`](../../crates/kagari-runtime/src/code/control.rs) to
  preserve 12-byte `PreparedInstruction` ([`word/read.rs`](../../crates/kagari-bytecode/src/word/read.rs))
  and exact PCs, updating AArch64 [`arm64/segment.s`](../../crates/kagari-runtime/src/vm/dispatch/arm64/segment.s)
  in lockstep. Carry the ordinary-storage proof through `ArrayRepeat` to
  [`lower/allocation.rs`](../../crates/kagari-codegen-cranelift/src/jit/compact/lower/allocation.rs)
  so proven-safe JIT `repeat_ref` no longer depends on `no_host_handles()`.
- **Phase 6 (Proof B — transitive `DefinitelyHostFree`):** derive a separate
  conservative transitive proof via iterative backward propagation on
  verified applied layout graphs (supporting recursive Host-free types) plus
  exact verified closure capture prefixes ([`verify/closures.rs`](../../crates/kagari-bytecode/src/verify/closures.rs)).
  Treat `Host`, open `Interface`, `Cell`, `Future`, unknown closures, opaque
  Native payloads and mutable aliases conservatively. Bind proofs to applied
  layouts and exact selected generated bodies across hot reload (recompute on
  patch admission; preserve old facts with retained bodies/frames). Use Proof
  B to clear `MakeClosure`'s unconditional `requires_host_check` in
  [`native/jit/managed.rs`](../../crates/kagari-bytecode/src/native/jit/managed.rs)
  (auditing `escape.rs`, `sink.rs`, `check/origins.rs`, `lower.rs`), and in
  [`vm/parking.rs`](../../crates/kagari-runtime/src/vm/parking.rs) split
  parked GC root retention from Host-retention walks (never removing Host-free
  edges from GC roots; also short-circuit `check_parkable` when
  `no_host_handles()` holds and no residual proxies can exist).

### 4. Three explicit diagnostic admission modes (Phase 7)

- Split admission into three explicit purposes without changing the wire
  format:
  - `Execution`: mandatory executable verification + immutable diagnostic
    attachment (F6 section `01` bytes, string dictionary ownership, original
    function mappings, checked instruction/exceptional origins, bounds and
    expansion budget) materialized lazily on first trap/backtrace (thread-safe,
    retryable on cancellation, caching permanent valid/malformed outcomes);
    zero Watch analysis.
  - `Debuggable`: selected **before** preparation/execution because
    `verify/iteration.rs`, `code/control.rs` and `vm/parking.rs` drop
    watch-only dead values irreversibly; full checked origins, locals and
    Watch liveness.
  - `Tooling / Export / Rebuild`: fully materialized checked optional content.
- Keep outer F6 framing fatal ([`wire/decode/sections.rs`](../../crates/kagari-bytecode/src/wire/decode/sections.rs))
  and preserve exact inner degradation scope (`docs/spec/bytecode/encoding.md`).
  Omit Debug materialization during Core/Std provider-only installation.

## Remaining steps and acceptance

Execute Phases 1–7 in order, one independently reviewable commit per phase,
updating owning specs before behavior changes and running local acceptance
(`check_structure.py`, `check_docs.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`)
plus targeted regressions at every checkpoint.

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **1** | Unified slot quota & bounded static short literals (`runtime.md`, `security.md`, `architecture/runtime.md`) | Identical placement across finite/unlimited quotas; finite empty/ASCII sharing green; rollback/cancellation/Native cleanup/47–48 B handoff tests intact; independent placement oracle replaces exact-layout oracle. |
| **2** | Internal `PackageProduct::encode_delivery` + `--verify-export` (`architecture.md`, `toolchain-tools.md`) | No redundant reopen in normal optimized CLI builds (`delivery.rs` & `standalone.rs`); full round-trip in `debug_assertions`, tests & `--verify-export`; independent reader rejects malformed output; one-shot record & wrong-delivery tests green. |
| **3** | CLI demand-driven Std provider selection | Genuinely Std-free CLI `.kbc` installs zero Std groups; required groups + dependency closure + output/Log options verified; eliminated-call/dormant-publication contracts & SDK installation unchanged. |
| **4** | Layout-independent Sema concrete Host diagnostics (`host-interop.md`) | Direct & tuple-nested concrete Host in Script structs/enums/statics/non-empty arrays/repeats rejected in Sema; generic definitions, `Option<Host>`/`Result<Host, E>` signatures, temporary tuples & empty `[]` valid; runtime `HostStorage` effect-before-trap (`21..24`, failed static init, source-free Compact) preserved via generic/source-free fixtures. |
| **5** | Proof A ordinary-storage reuse across VM stores, enum construction & JIT `ArrayRepeatRef` (`bytecode.md`, `jit.md`) | Host issuance no longer disables proven-safe VM stores, `DirectRef`/`NestedEnum` or JIT `repeat_ref`; `PreparedInstruction` remains 12 B; AArch64 `segment.s` synced; `vm/tests/host.rs:986–1019` updated to use valid potentially Host-bearing carriers while keeping dynamic guard tests. |
| **6** | Proof B transitive `DefinitelyHostFree` for `MakeClosure` SROA & `check_parkable` | Pure-script closures scalar-replace with live `HostHandle`s; recursive Host-free types proven; `Cell`/open `Interface`/unknown closure/mutable alias stay dynamic; parked GC roots keep all Host-free edges; hot-reload patch recomputes changed closure proofs without leaking across versions. |
| **7** | `Execution` / `Debuggable` / `Tooling` diagnostic admission (`bytecode/encoding.md`, `bytecode.md`, `artifacts.md`, `error-reporting.md`, `debugger.md`) | Differential eager-vs-lazy trap origin parity (including counted-loop poll PCs, cancellation retry, retained old images); malformed outer F6 rejected; malformed vs unprovable Watch degradation preserved; `Debuggable` inspection tests green; provider-only Core/Std skips Debug materialization. |
| **8–9** | *(Measurement-gated follow-ups, do not implement before re-measuring 1–7)* | **Phase 8:** CDS-style build-time sealed official provider metadata (preserving external pair verification) if Core/Std startup stays material after Phases 3 & 7. **Phase 9:** build-only offline rebuild base (never forging `VerifiedCompactProgram`) if prior-process `target/kagari` admission stays a bottleneck after Phase 2. |
