# Client-side bytecode protection and obfuscation

**Deferred, unstarted.** BP01–BP05 require explicit scheduling. All hook,
error, option and map names below are proposals, not SDK APIs. No change to
the plaintext format, executable verification or public reload contract is
approved by this design.

## Problem and threat model

A Host distributing scripts to an untrusted client may want authenticated
delivery and less readable private metadata. These are distinct objectives.
[Artifact commitments](../../spec/artifacts.md) check consistency, not the sender.
Renaming or stripping cannot authenticate a file. A client that executes code
can observe its plaintext and behavior; neither encryption nor obfuscation
promises secrecy from that client. Keep secrets and authoritative business
logic on trusted systems. Ordinary trusted deployments need no extra layer.

## Current baseline and ownership

- [Framing](../../../crates/kagari-bytecode/src/artifact/framing.rs) separates the
  executable delivery and optional source tail inside `KBCE`. Source text is
  not executable authority. The [SDK](../../../crates/kagari/src/engine/input.rs)
  bounds file acquisition by `MAX_ENVELOPE_BYTES` and addressable size, checks
  the detected kind against the file extension and calls `verify_executable`
  on root and companions. Byte slices also require graph verification.
- [Binary updates](../../../crates/kagari/src/program/reload.rs) use
  `SharedProgram::prepare_patch` with a Host-supplied owner set and current
  base. This is not another `Engine::load`. Publication checks installation
  and predecessor. Only a successful binary publication discards source replay.
- [Executable origins](../../spec/bytecode.md#executable-origins-and-final-pcs)
  identify image, epoch, function and logical PC. Source mapping and watches
  are optional. Stripping a source attachment alone does not remove every
  diagnostic, reflection, export or declaration name.

## BP01: Host-owned envelopes

The build Host would seal **each complete encoded delivery** after compression:
root `.kbc`, each companion `.kbc`, or `.kapp`. The client would authenticate
and open each outer envelope **before** kind detection or decoding. Keep keys,
algorithm choice, authenticated framing, key IDs, nonces, version policy and
signing with the Host. Do not add cryptography to `kagari-bytecode`, Runtime,
compiled-in Core/Alloc/Std images or stock CLI tools. A verified graph still
requires normal provider authorization. No fallback from failed authentication
to an unprotected load.

- Separate a client `ArtifactOpener` from a build-only `ArtifactSealer`.
  A source-free client must not need sealing or signing authority. Proposed
  SDK registration belongs on `EngineBuilder`; carry the installed policy
  through `Engine`, `Program` and `SharedProgram`. Keep hooks `Send + Sync`,
  byte-oriented and cancellable, usable without filesystem access on wasm.
- Bind only context available symmetrically at both ends, at least root versus
  dependency. A package ID inside ciphertext cannot be required before opening.
  Define a distinct patch role and coverage rule before extending to binary
  updates. Do not treat a patch as a full archive or derive the authorized
  owner set from untrusted contents. Never run a Host hook under publication
  locks. A concurrent publication must still invalidate a stale draft.
- Bound reads **before** allocation, accounting for checked expansion overhead
  limited by both SDK and opener. Bound returned plaintext independently and
  preserve all current envelope, graph, decoding and resource checks. Poll
  cancellation between blobs and in long operations. Release temporary buffers
  on every exit. Decide between Host-owned zeroizing storage and a bounded
  SDK destination; dropping an input does not erase decoded code or constants.
- Distinguish authentication/opening failure (proposed `Error::ArtifactCipher`)
  from resource, cancellation, codec, access and stale-update failures. Decide
  how encrypted filenames interact with extension checks after opening, and
  whether a trusted AOT bundle uses the same hook for its bytecode component.
  Native library trust and correspondence are separate. Stock inspection
  receives plaintext only after Host-controlled opening.

## BP02–BP03: symbols and reload

**BP02.** Decide which optional diagnostics to omit or anonymize. Preserve
executable PCs, required identity and caller/await coordinates. An offline
Symbol Map must bind the exact image and function instance plus final PC to
authored location, not just numerically equal slots in another revision.
Version its schema, restrict its distribution and test symbolication across
updates. Never replace a mandatory executable or authorization field with a
synthetic diagnostic label. Recheck relocated watches or drop them.

**BP03.** Determine the keep set before private renaming: public paths and
exports, installed Host and Native declarations, platform identities, DTO and
reflection contracts, plus explicit keeps. Decide manifest/build options versus
source attributes and their HIR/lint policy. Preserve compatible identities
using a stable build salt and canonical declaration with collision checks, or
an input mapping freezing prior assignments. Randomly renaming `DamageState`
and static `COMBO` on each build breaks matching of live layouts and cells.
Include initializer recipes, generated parents, retained generic applications,
closures, frames and parked Futures. Recompute affected references and
commitments together. Neither private visibility nor an unchanged function
signature proves compatibility.

## BP04–BP05: optional experiments

**BP04.** Only consider scoped, opt-in MIR edits for constants or lightweight
predicates. Preserve the [frozen inventory](../../architecture/compiler.md#demand-and-freeze),
checked overflow and trap order, single evaluation, allocation and effects,
polling on loops, roots and safepoints. Verify edited MIR and independently
verify the final ordinary Compact product. Control-flow flattening can add
polls and impede native optimization. Measure compile time, size, startup
and execution instead of assuming zero cost.

**BP05.** Seeded opcode tables would couple every tool and client to a build,
breaking ordinary independent inspection and portability. Evaluation only:
compare trusted [AOT deployment](../../spec/aot.md) and Host-owned code first. No
nonstandard ISA or alternate reader without a separate architecture decision.

## Acceptance criteria when activated

Use a source-free client with only opening authority. Check root plus separate
companions and an application; exercise a compatible update through the actual
patch path. Invalid authentication, truncation, oversize, wrong role, denied
owner, cancellation and stale publication must fail at the intended layer
without changing the live installation. Compare stripped/renamed products
against independent verification, interpreter and actual JIT results, trap
coordinates, offline symbolication, retained calls and cleanup. Include an
unprotected control and verify the frontend-free dependency boundary. These
are entry requirements, not evidence that any stage has passed.
