# Kagari Bytecode Artifact Specification

The `.kbc` v2 artifact is the source-independent executable emitted by the
compiler and loaded by the SDK, CLI and Web. It contains verified Compact words
and their executable contracts. The image can carry optional diagnostic source
text. Native AOT deployment pairs the exact executable with a separately trusted
platform image and manifest. See [bytecode](bytecode.md) and [AOT](aot.md).

## Current executable contract

The wire encoder writes a `KBC2` marker, a little-endian `u16` ISA version of 2,
then the root and bounded module and function tables. The public artifact envelope
starts with `KBCE` and holds explicit executable and source section lengths. An
empty source section is the default. Sections use the declared PortableDefinition
identity table and bounded owner records. The executable fingerprint covers the
canonical KBC2 payload. It provides consistency, with no claim of authentication.

The writer and reader enforce finite sizes independently, including nested lists,
portable identity expansion, source and update records. The entire artifact is
limited to 64 MiB. Readers check for malformed or trailing bytes. Verification
independently checks the decoded program's word grammar, instruction starts,
branch targets, exact banks and types, initialized values and call windows,
layouts, origins, publication evidence, and Native/Host requirements. Encoding a
record cannot supply verification authority or bypass this verification.

The header checks reject a previous executable format before linking. ABI
identifiers remain `kagari-runtime-abi-v139` and `kagari-runtime-helper-abi-v6`.
See the [wire contract](../../crates/kagari-bytecode/src/wire.rs) and
[artifact envelope](../../crates/kagari-bytecode/src/artifact/framing.rs).

## Persistent static contracts

Statics carry their declaration identity, type, visibility, mutability, supplier
and hidden initializer entry. Verified initializer frames cannot be invoked as
ordinary exports or method table entries. Actor-local cells are lazily initialized.
The artifact does not capture ready values, failures or live heap state.
Publication checks direct initializer semantics and preserves compatible existing
cells. See [static activation](module-activation.md#lazy-static-activation).

## Public type exports

An exported type resolves to its exact normalized nominal application or
supported alias and public access contract. Same-spelled definitions in another
module have distinct identities. A structural match does not create entry or
field authority. The verifier reconciles public paths and exported members with the
checked executable inventory. Dependency-only private evidence may verify a
layout without exposing a public name or enabling its private methods.

## Offline disassembly validation

`kg inspect` verifies the whole artifact before displaying a selected function or
the whole product. The function selector resolves a checked public or main entry
in that verified image. Output identifies executable word PCs and source origins.
A requested display filter cannot hide invalid members elsewhere in the artifact.

## SDK feature boundary

The bytecode verifier and interpreter have no dependency on source checking or
code generation. The `source` feature adds `SourceSession`, verified preparation
and artifact export. The `native` feature adds optional trusted scalar codegen.
Platform AOT loading is independently gated. The embedded Core/Alloc pair supports
artifact-only execution, with a separate optional Std image and bindings.

## Compatibility rules

Verification accepts only the current envelope and ISA. Within it, canonical
identity references, record limits and exact layout, type, Host and Native binding
contracts remain mandatory. Installation validates the linkage against the
receiving providers. Compatible reload keeps previously published declaration and
retained-demand contracts; old and new instruction coordinates can differ.
See [module activation](module-activation.md).

## Retained source packages

An optional source package retains exact authored bytes, identities and provenance
matched against the executable's anchor inventory. Stripping it leaves executable
identity unchanged. A package transplanted from another verified executable is
rejected. The source section does not confer code loading, compilation-input,
publication or file-access authority. Debug locations can still use verified
anchors when the source section is absent.
