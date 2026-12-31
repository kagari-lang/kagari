# Runtime, Host, Debug and Verification Simplification

## Status and links

- **Status:** Active user-authorized multi-phase plan (**Phases 6–7** ready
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

Remove high-cost over-strict internal rules without weakening Kagari's
memory safety, Host capability authority, hot-reload continuity or zero-trust
external artifact verification:

3. **Split Host-free proofs (Phase 6):** eliminate actor-wide fast-path
   collapse once any Host handle is issued.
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

### 3. Split Host-free proofs (Phase 6)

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

Execute Phases 6–7 in order, one independently reviewable commit per phase,
updating owning specs before behavior changes and running local acceptance
(`check_structure.py`, `check_docs.py`, `cargo fmt --all -- --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, `git diff --check`)
plus targeted regressions at every checkpoint.

| Phase | Scope | Acceptance gate |
| --- | --- | --- |
| **6** | Proof B transitive `DefinitelyHostFree` for `MakeClosure` SROA & `check_parkable` | Pure-script closures scalar-replace with live `HostHandle`s; recursive Host-free types proven; `Cell`/open `Interface`/unknown closure/mutable alias stay dynamic; parked GC roots keep all Host-free edges; hot-reload patch recomputes changed closure proofs without leaking across versions. |
| **7** | `Execution` / `Debuggable` / `Tooling` diagnostic admission (`bytecode/encoding.md`, `bytecode.md`, `artifacts.md`, `error-reporting.md`, `debugger.md`) | Differential eager-vs-lazy trap origin parity (including counted-loop poll PCs, cancellation retry, retained old images); malformed outer F6 rejected; malformed vs unprovable Watch degradation preserved; `Debuggable` inspection tests green; provider-only Core/Std skips Debug materialization. |
| **8–9** | *(Measurement-gated follow-ups, do not implement before re-measuring 1–7)* | **Phase 8:** CDS-style build-time sealed official provider metadata (preserving external pair verification) if Core/Std startup stays material after Phases 3 & 7. **Phase 9:** build-only offline rebuild base (never forging `VerifiedCompactProgram`) if prior-process `target/kagari` admission stays a bottleneck after Phase 2. |
