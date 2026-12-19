# Client-Side Bytecode Protection and Obfuscation

Status: design recorded on 2026-12-16; deferred and unstarted.
The traits, options, passes, mapping formats and CLI/SDK hooks below are
proposed behavior, not implemented APIs. This document records the agreed
direction, architectural boundaries and decisions required before activation.

## Problem and threat model

Kagari's primary server-side deployments execute trusted scripts inside
host-controlled infrastructure and ordinarily do not need bytecode encryption.
When applications distribute `.kbc` package graphs or `.kapp` archives to
**untrusted client devices** (such as game clients or local desktop/browser
hosts), two distinct risks arise:

1. **Static extraction and tampering at rest or in transit**: plain `KBCE`
   files can be unpacked, read with `kg inspect`, or modified before loading.
2. **Post-decryption reverse engineering in memory**: because the client
   device itself must decrypt and execute the program, a determined local
   attacker can hook loading boundaries or dump verified `CompactProgram`
   structures from memory, reading private names, constants, string literals
   and business formulas.

This design separates those two layers cleanly:

- **Encryption and authentication are host-supplied**: Kagari defines a thin
  SDK hook boundary and ships **no cryptographic primitives, cipher suites,
  key derivation, or key management**. Business hosts choose their own
  AEAD, signature scheme, regional compliance cipher, or white-box key setup.
- **Metadata stripping and obfuscation are Kagari-owned**: transformations
  that alter debug metadata, private symbol identities, or MIR/bytecode
  structure must preserve Kagari's independent whole-graph verification,
  GC/borrow safety, cooperative cancellation, and compatible hot reload.
  External black-box byte mutations cannot preserve those contracts.

### Security boundary and non-goals

Client-side bytecode protection raises the cost of static extraction and
reverse engineering; it cannot establish cryptographic secrecy against an
attacker with full control of the client device.

Non-goals for this work:

- bundling cryptographic crates, default keys, or built-in encryption modes;
- replacing server-side authority for security-critical game or financial rules;
- weakening or bypassing `kagari-bytecode` whole-graph verification;
- encrypting compiled-in platform images (`kagari-image-data` Core/Alloc/Std);
- breaking `v1 -> v2` hot-reload compatibility or native JIT/AOT invariants.

For logic that requires native machine-code hardening rather than bytecode
protection, prefer [AOT deployment](spec/aot.md) or host-owned Rust code.

## Current baseline and ownership

Relevant implemented owners in the current codebase:

- [Artifact framing](../crates/kagari-bytecode/src/artifact/framing.rs) wraps
  an executable payload and optional diagnostic `SourcePackage` in a `KBCE`
  header. Framing and source attachments are already excluded from
  `executable_fingerprint`.
- [Archive directory](../crates/kagari-bytecode/src/wire/archive/directory.rs)
  and [manifest codec](../crates/kagari-bytecode/src/wire/archive/manifest.rs)
  compress local pools in independent 64 KiB LZ4 blocks with BLAKE3
  commitments. Per [artifacts.md](spec/artifacts.md#current-executable-contract),
  these digests verify consistency only and **do not authenticate the sender**.
- [EngineBuilder / Installation](../crates/kagari/src/engine/builder.rs)
  seals provider contracts and runtime/conversion limits into an `Arc<Installation>`.
- [ArtifactInput::verify](../crates/kagari/src/engine/input.rs) performs
  bounded file acquisition (`MAX_FILE_BYTES`), checks `.kbc`/`.kapp` file
  extensions against `ArtifactKind::detect`, and invokes
  `CompactArtifact::from_bytes_with_dependencies`.
- [SharedProgram reload](../crates/kagari/src/program/reload.rs) stages binary
  candidates in `prepare_update_with_cancel` by calling `input.into().verify(cancel)`
  directly, without routing through `Engine`.
- [CompactProgram](../crates/kagari-bytecode/src/program.rs) carries
  `source_manifest`, mandatory `FuncDebugInfo::origins` (checked by the
  verifier and used by trap traces and JIT/AOT return PC admission), optional
  `FuncDebugInfo::locals`, module/function/layout names, and `constants`.
- [CompactOp word grammar](../crates/kagari-bytecode/src/word.rs) uses an
  8-bit opcode lane and enforces explicit forward jumps versus cancellation-polled
  `JumpBack` / `ForLoop` back-edges.

### Proposed ownership split

| Owner | Responsibility |
| --- | --- |
| Business host / build pipeline | Encryption, AEAD authentication / signing, key isolation, ciphertext framing (nonce/key-ID/version), client crash symbolication workflow |
| `kagari` (SDK facade) | Optional `ArtifactOpener` / `ArtifactSealer` traits, propagation across `Engine`, `Program` and `SharedProgram`, bounded pre-decryption IO, cipher error variant |
| `kagari-bytecode` | Plaintext `KBCE`/`KBC2` wire format (zero crypto dependencies), independent verification, debug-local stripping, `source_manifest`/`PcOrigin` anonymization, symbol-map extraction |
| `kagari-compiler` / `kagari-mir` | Deterministic private symbol renaming with keep rules and reload-mapping support; optional verified MIR obfuscation passes |
| `kagari-cli` | Optional build flags for stripping/obfuscation/mapping output; never embeds business encryption keys or algorithms |

## Part 1: Host-supplied artifact encryption (`ArtifactOpener` / `ArtifactSealer`)

### Placement outside the `KBCE` envelope

Host encryption wraps the complete encoded `KBCE` byte stream (each exported
root `.kbc`, companion `.kbc`, or `.kapp`), rather than plugging into internal
`KBC2` record or instruction decoding:

```text
Export (build host):
  VerifiedCompactProgram
    -> archive LZ4 blocks + BLAKE3 commitment -> KBCE bytes
    -> ArtifactSealer::seal(ctx, plaintext, cancel)
    -> host ciphertext bytes (written/distributed)

Load / Reload (client host):
  host ciphertext bytes (borrowed slice or bounded file read)
    -> ArtifactOpener::open(ctx, ciphertext, cancel)
    -> temporary plaintext buffer (KBCE bytes)
    -> ArtifactKind::detect + CompactArtifact::from_bytes_with_dependencies
    -> VerifiedCompactProgram  (plaintext buffer dropped immediately)
```

Why outside `KBCE`:

- **Compress-then-encrypt**: LZ4 compression runs before encryption; encrypting
  inside compressed blocks would destroy compression ratios and risk compression
  oracle leakage.
- **Format and fingerprint stability**: `KBC2` wire codecs, `kagari-bytecode`
  dependency boundaries, and `executable_fingerprint` remain completely
  unchanged and free of cryptographic dependencies.
- **Zero impact on platform images**: compiled-in Core/Alloc/Std bytes from
  `kagari-image-data` never pass through `ArtifactOpener`.

### Separating client opening from build-time sealing

Client binaries typically build with `default-features = false` (source-free)
and must never embed signing private keys or packaging logic. A single trait
requiring both `seal` and `open` forces clients to ship dead stubs or encourages
symmetric-only designs where the client holds signing authority.

Therefore, split the hook into two minimal traits (sketches only; exact names
and error types are finalized on activation):

```text
pub enum ArtifactRole {
    Root,
    Dependency,
}

pub struct CipherContext {
    pub role: ArtifactRole,
}

pub trait ArtifactOpener: Send + Sync + 'static {
    /// Upper bound on ciphertext expansion over MAX_FILE_BYTES (bounded by SDK cap).
    fn max_overhead(&self) -> usize { ... }

    /// Authenticate and decrypt one artifact blob.
    /// Returning a boxed buffer allows the host to zeroize plaintext on Drop.
    fn open(
        &self,
        ctx: CipherContext,
        ciphertext: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Box<dyn AsRef<[u8]> + Send>, CipherError>;
}

#[cfg(feature = "source")]
pub trait ArtifactSealer: Send + Sync + 'static {
    fn seal(
        &self,
        ctx: CipherContext,
        plaintext: &[u8],
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, CipherError>;
}
```

A convenience method `EngineBuilder::with_artifact_cipher(cipher)` can accept
a single object implementing both traits when symmetric encryption is desired
(e.g., in tests or single-process tooling), while production clients register
only `EngineBuilder::with_artifact_opener(opener)`.

### Symmetric context invariant

During `Engine::load(ArtifactInput::bytes(root).with_dependencies(&[dep1, dep2]))`,
Kagari knows whether a blob is the `Root` or a `Dependency`, but **cannot know
a companion's `package_id` before decryption** because `package_id` lives inside
the encrypted `KLIB` header.

- `CipherContext` must therefore pass only information available symmetrically
  at both `seal` and `open` time (`ArtifactRole` at minimum).
- Do not pass `package_id` to `seal` without an equivalent input at `open`;
  doing so invites hosts to bind `package_id` as AEAD AAD during export and
  fail unconditionally at load time.
- Key IDs, cipher version tags, nonces, and detached signature headers belong
  inside the host's own ciphertext envelope.

### Propagation across `Engine`, `Program`, and `SharedProgram`

Current binary hot reload in [reload.rs](../crates/kagari/src/program/reload.rs)
verifies `ArtifactInput` directly inside `SharedProgram::prepare_update_with_cancel`.

When `ArtifactOpener` is installed on `EngineBuilder`:

1. `Installation` stores `opener: Option<Arc<dyn ArtifactOpener>>`.
2. `Program` and `SharedProgram` retain a clone of that `Option<Arc<dyn ArtifactOpener>>`
   alongside `limits: Limits`.
3. Every binary admission path — `Engine::load*`, `SharedProgram::prepare_update*`,
   and `SharedProgram::reload*` — routes through the same decryption-then-verify
   helper, covering both the root and every companion in `dependencies`.
4. `Engine::export_*` (when `source` is enabled and an `ArtifactSealer` is
   configured, or via explicit export options) seals the root with
   `ArtifactRole::Root` and each companion `PackageBytes` with
   `ArtifactRole::Dependency`.

### Bounded IO, file extensions, plaintext lifetime, and errors

Comparing current vs. proposed `ArtifactInput::verify` on a client loading
`combat.dat` with one encrypted companion `rules.dat`:

1. **Pre-decryption size bound**: `read_bounded` bounds ciphertext reads to
   `remaining_plain_budget + min(opener.max_overhead(), SDK_MAX_CIPHER_OVERHEAD)`
   so oversized corrupted or malicious files fail before allocation or decryption.
2. **Whole-graph decryption**: `open` runs on the root and each companion,
   polling `cancel` between inputs.
3. **Post-decryption kind detection and extension policy**:
   - Currently [input.rs](../crates/kagari/src/engine/input.rs) calls
     `ArtifactKind::detect` on raw file bytes and rejects any file whose
     extension is not `.kbc` or `.kapp`.
   - With an `ArtifactOpener`, `ArtifactKind::detect` must run **after**
     decryption on the plaintext bytes.
   - Because clients routinely store encrypted scripts under host asset names
     (`.dat`, `.bin`, `.kbc.enc`), an installed opener should either relax
     strict `.kbc`/`.kapp` extension checks or provide an explicit extension
     policy hook.
4. **Plaintext graph verification and immediate release**:
   - Decrypted plaintext still obeys the exact 64 MiB `MAX_FILE_BYTES` total
     graph cap and full `CompactArtifact::from_bytes_with_dependencies`
     verification.
   - Temporary decrypted buffers live only for the duration of verification and
     are dropped immediately on both success and failure. Returning an owned
     buffer trait object lets hosts back plaintext with a zeroizing container
     that scrubs memory on `Drop`.
5. **Distinct error classification**:
   - Add a dedicated `Error::ArtifactCipher(...)` variant so hosts can
     distinguish authentication/decryption failure (tampered download, revoked
     key, wrong version) from `CompactCodecError::BadMagic` or bytecode
     verification errors.
   - Document strongly that hosts should use authenticated encryption (AEAD) or
     encrypt-then-MAC, because Kagari's internal BLAKE3 commitments are not
     cryptographic authentication.
6. **WASM compatibility**: `ArtifactOpener` requires only `Send + Sync + 'static`
   and byte slices, so `kagari-web` (`wasm32-unknown-unknown`) can use the same
   trait without filesystem dependencies.
7. **Offline inspection**: stock `kg inspect` and `kg run` intentionally do not
   decrypt host-protected files. Hosts that need internal disassembly can wrap
   `kagari_bytecode::disassembly::PreparedDisassembly::from_bytes` after
   running their own opener.

## Part 2: Metadata stripping and bytecode obfuscation

All obfuscation layers must preserve one non-negotiable invariant:
**the emitted product is a standard, independently verifiable
`VerifiedCompactProgram`**. The verifier, VM, GC root tracer, cooperative
cancellation, and JIT/AOT projectors never relax safety checks for obfuscated
inputs.

### Stage O1: Debug stripping, origin anonymization, and offline Symbol Map

Runtime cost: **zero**.

Current `CompactProgram` data that reveals source structure even after
stripping `SourcePackage`:

- `FuncDebugInfo::locals`: local variable names and PC visibility intervals.
- `CompactProgram::source_manifest` and `FuncDebugInfo::origins`: physical
  source names/paths and byte spans. Unlike `locals`, `origins` are a
  **mandatory executable contract** checked by the verifier and required for
  trap diagnostics and JIT/AOT return PC admission
  in the [current reader](spec/bytecode.md#current-implementation).
  The [V1 target](spec/bytecode.md#executable-origins-and-final-pcs)
  keeps exact image and PC coordinates and makes source mapping optional.

Proposed release-stripping controls:

1. Enforce `retain_source = false` and clear `FuncDebugInfo::locals`.
2. Support an **anonymized origin mode** that preserves mandatory PC-to-origin
   coverage for verification while replacing authored file paths/names with
   opaque indices (e.g. `f0`, `f1`) and optionally collapsing spans to
   `Origin::Synthetic` or dense synthetic ordinals.
3. Emit an **offline Symbol Map** during build (kept on build/crash servers,
   never shipped to clients) mapping anonymized `(file_id, function_id, pc)`
   tuples back to authored paths, function names, and line/column coordinates
   for client crash-trace symbolication.

### Stage O2: Deterministic private symbol renaming (hot-reload safe)

Runtime cost: **zero**.

Renaming private module segments, helper function names, private struct/enum
names, and private field/variant names hides business semantics from memory
dumps without affecting execution speed.

#### Mandatory keep anchors (never renamed)

- Public paths in `ProgramExports` (bound by hosts via `program.bind(...)` or
  `program.function(...)`);
- Installed Host and Native declarations (`external_types`, `native_imports`,
  `host_fields`) that must match host-registered `DefinitionId`s;
- Platform identities (`kagari-core`, `kagari-alloc`, `std::*`);
- Explicitly preserved declarations required for host DTO authorization
  (`authorize_dto`) or future reflection schemas (via build-config keep rules
  or an explicit source annotation).

#### Hot-reload continuity constraint

Kagari compatible reload ([module-activation.md](spec/module-activation.md))
matches successor candidates against live installations using canonical
`ModuleIdentity` and `DefinitionId` values to preserve:

- persistent actor-local `static` cells and their initializer recipes;
- nominal `struct`/`enum` layout identities for objects already alive on the
  managed heap;
- retained generic demands from active frames, closures, and parked Futures.

Example failure if renaming is randomized per build:

- Build `v1` renames private `combat::DamageState` to `a::b` and `static COMBO`
  to `a::c`.
- Build `v2` fixes one formula and randomly renames them to `x::y` and `x::z`.
- `SharedProgram::prepare_update` sees changed module/type/static identities
  and either rejects the update or cannot retain live state.

Required design rule:

- Private renaming must be **deterministic across compatible updates**, either
  by deriving mangled names from `(host_build_salt, canonical DefinitionId)`
  with collision verification, or by accepting a prior build's **mapping file**
  (analogous to ProGuard `-applymapping`) that freezes existing private names
  and assigns fresh mangled names only to new declarations.

### Stage O3: Opt-in MIR-level constant and logic obfuscation

Runtime cost: **measurable; must be opt-in and scoped**.

Client reverse engineers typically search for plaintext string constants
(`ConstantOperand::Str`) and recognizable numeric constants (e.g. combat or
economy coefficients) first.

Place logic/constant obfuscation as a **verified MIR transformation**:

```text
VerifiedMirProgram
  -> into_unverified()
  -> scoped obfuscation passes (strings, constants, light CFG)
  -> verify_mir()
  -> Compact lowering -> independent bytecode verification
```

Running on MIR automatically preserves typed slots, definite initialization,
GC root layouts, safepoints, and backend compatibility without modifying the
VM or Cranelift lowering.

Kagari-specific semantic hazards that passes must respect:

1. **Checked integer overflow traps**: under `OverflowPolicy::Checked`
   (Kagari's default), arithmetic overflow traps immediately. Synthetic
   constant-decoding expressions and opaque predicates must be proven
   overflow-free (or use explicit non-trapping/wrapping operations) and
   side-effect-free.
2. **Back-edge cancellation polling and JIT impact**: Kagari distinguishes
   forward jumps from cancellation-polled `JumpBack` / `ForLoop` edges
   ([word.rs](../crates/kagari-bytecode/src/word.rs)). Heavy whole-function
   control-flow flattening introduces dispatcher loops with frequent back-edges,
   inflating cancellation-poll overhead and degrading Cranelift JIT
   optimization and inlining. Prefer string/constant protection and lightweight
   local transforms over aggressive flattening.
3. **Granular scoping**: allow enabling MIR obfuscation per module or per
   annotated function so hot game loops stay fast while sensitive logic is
   protected.

### Stage O4 (Evaluative / high-threat only): Build-seeded opcode permutation

If an attacker dumps verified `CompactFunction::words` directly from client
memory, standard `CompactOp` 8-bit tags allow immediate disassembly with stock
tools.

A compile-time seed (injected identically when building the client binary and
its paired script-compilation tool) could permute the 8-bit opcode mapping table
of `CompactOp`.

Trade-offs to evaluate before ever activating this stage:

- **Pro**: invalidates stock `kg inspect` and generic disassemblers even on
  memory-dumped bytecode; an attacker must reverse-engineer the native client
  binary first to recover the opcode table.
- **Con**: couples the script compiler toolchain tightly to each client build
  seed, breaking "one stock `kg` binary compiles for any compatible runtime"
  and complicating CI/debugging.
- **Alternative**: for logic requiring that level of protection, evaluate
  [AOT deployment](spec/aot.md) with standard native binary hardening before
  introducing build-seeded bytecode ISAs.

## Proposed staged plan (deferred)

All phases are queued and unstarted; activation requires explicit scheduling
after higher-priority runtime/native work.

| Phase | Scope | Key deliverables |
| --- | --- | --- |
| `BP01` | SDK `ArtifactOpener` / `ArtifactSealer` | Traits in `kagari`, `EngineBuilder` registration, `Program`/`SharedProgram` propagation, bounded ciphertext read, post-decrypt kind/extension handling, `Error::ArtifactCipher`, source-free + reload + cancellation tests (zero crypto crates) |
| `BP02` | Stripping & offline Symbol Map | Strip `DebugLocal`, anonymized `source_manifest`/`PcOrigin` mode, offline mapping file output and symbolication helper, verifier + trap-trace tests |
| `BP03` | Deterministic symbol renaming | Keep-rule analyzer (`ProgramExports`, Host/Native, Core/Std, explicit keeps), deterministic salt / prior-mapping input, `v1 -> v2` hot-reload continuity tests |
| `BP04` | Scoped MIR obfuscation | Opt-in MIR pass(es) for string/constant obfuscation and light predicates, checked-overflow preservation, verifier + interpreter/JIT parity tests |
| `BP05` | Seeded opcodes (gated) | Architecture review comparing compile-time seeded `CompactOp` tables vs. AOT hardening; no implementation without separate approval |

## Open decisions before activation

1. **Plaintext buffer representation**: whether `ArtifactOpener::open` returns
   `Box<dyn AsRef<[u8]> + Send>`, a dedicated `PlaintextBuffer` wrapper type,
   or writes into a bounded caller-managed buffer to guarantee zeroization on
   `Drop`.
2. **Encrypted file extension policy**: when an `ArtifactOpener` is active,
   whether `ArtifactInput::file` skips `.kbc`/`.kapp` extension validation
   entirely or asks the opener for an optional extension check.
3. **Symbol Map format**: portable JSON/compact schema and version identifier
   for offline crash-trace symbolication.
4. **Keep-rule spelling**: whether explicit keep rules live only in build
   options/manifest configuration or also support a source attribute (and how
   that interacts with `kagari-lint` / `kagari-hir` attribute policy).
5. **AOT bundle interaction**: whether `link_aot` accepts an encrypted `.kbc`
   inside an AOT bundle through the same `ArtifactOpener` while keeping native
   shared-library loading under the existing trusted-host contract.

## Acceptance criteria (when activated)

- `kagari-bytecode` and `kagari-runtime` gain zero cryptographic dependencies.
- A source-free (`default-features = false`) client binary loads and hot-reloads
  (`v1 -> v2`) multi-package encrypted `.kbc` graphs and `.kapp` archives using
  only `ArtifactOpener`, without embedding `ArtifactSealer` or `source` code.
- Corrupted, truncated, oversized, or unauthenticated ciphertext fails with
  `Error::ArtifactCipher` or bounded-limit errors before decoding, leaving live
  installations unchanged on failed reload.
- Obfuscated and stripped outputs pass full independent bytecode verification,
  preserve checked-arithmetic traps and cooperative cancellation, execute
  identically across interpreter and JIT, and produce symbolizable crash traces
  via the offline Symbol Map.
