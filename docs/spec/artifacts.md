# Kagari Bytecode Artifact Specification

Kagari distributes linkable bytecode packages (`.kbc`) and runnable application
archives (`.kapp`). Both use the same [Compact instructions](bytecode.md),
source-free verification, Runtime and managed heap. Trusted [native AOT](aot.md)
deployment remains separate.

## What a file promises

| Delivery | Contents | Loading |
| --- | --- | --- |
| Root package | Root modules, link manifest, any Host declaration evidence and additional concrete demands | Supply its exact dependency outputs explicitly. A library can have no entry. |
| Dependency package | Modules and concrete bodies selected for this package by the checked build | Pass alongside its root. A companion cannot be run or disassembled alone. |
| Application | One root with a verified zero-argument script `main` and all application packages, each once | Requires a matching standard installation. Reject extra dependencies and custom Host or Native services. |

For example, when `server` uses `combat` and `loot` and both use `rules`,
a package build emits four files. Both branches resolve the same `rules`
records. An application build emits one file containing all four packages.
Either form can import Core/Alloc and selected Std groups. A clean standard
runner supplies these platform products and services. An embedding engine
can restrict its selection. No artifact installs callbacks, enables IO, loads
native libraries or causes a dependency search.

A compiler splits an already checked graph. Use the companions from that
build, in any order. Compiling the dependency as a separate root can produce
different exports or concrete demands. The loader does not compile missing
generic applications. A deployment that requires a custom game-server service
uses a root package linked in the configured host. See
[loading](module-loading.md) and [embedding](embedding-api.md).

## Compiler inputs

A [library unit](toolchain-tools.md#library-units) has two compiler inputs.
Neither can be installed. An executable companion cannot substitute for them.

- [Metadata](../../crates/kagari-compiler/src/source/unit.rs) records the
  producer selection, compiler contract, analysis and provider environment,
  policy, exact import edges, portable declarations, public names, template
  evidence and symbolic implementation dependencies. Ordinary helper bodies
  can change without changing the interface digest.
- [Implementation records](../../crates/kagari/src/engine/source/units/syntax.rs)
  encode physical module identities and ordered grammar trees, including
  private helpers, literal spellings and significant attribute text.
  Recipients can reconstruct program logic. Treat both files as sensitive.
- The [pair format](../../crates/kagari/src/engine/source/units/wire.rs)
  binds the implementation payload digest into metadata and the complete
  metadata digest into the implementation header. A reader bounds frames
  and checks compiler identity, canonical order, ownership and the entire
  dependency inventory. It never opens recorded origins. The explicit
  closure allows at most 256 units, 128 MiB of paired files and 64 MiB of
  reconstructed documents including their virtual names.

Digests establish consistency only. For compilation the consumer rebuilds
read-only syntax under each original owner, checks canonical grammar and
recomputes the semantic projection against current declarations. Any
mismatch rejects the input. The normal program planner closes the current
root's concrete demands, including private templates and Host conversions.
For example, a new root can specialize a public generic for `f64` even if
the first root needed only `i32`. Access to its private helper remains
restricted. Runtime verification and loading are unchanged.

## Current executable contract

The [envelope](../../crates/kagari-bytecode/src/artifact/framing.rs) starts
with `KBCE` and two little-endian u32 lengths for delivery and optional
diagnostic source. Source is absent by default. The delivery tag is `KPKG`
for a package root, `KLIB` for a companion, `KAPP` for an application or
`KSYS` for an internal platform product. File entry points check the matching
suffix. Byte inputs use the tag. Detecting a tag grants no verification authority.

The [directory](../../crates/kagari-bytecode/src/wire/archive/directory.rs)
holds the package identity, length-delimited graph manifest, a BLAKE3
commitment to the expanded local pool and the pool itself. A companion
has no manifest. Every pool item has a shortest-form unsigned LEB128 byte
length, a kind and a local definition table. The three kinds are an owner's
declaration contract, a build's realization of that module and a concrete
function. Changing a requested layout can leave the contract reusable.

The manifest starts with `KBC2` and little-endian u16 ISA 2. The remaining
manifest and the pool each have an expanded u32 length followed by independent
blocks of up to 64 KiB expanded. A u32 stored length with the high bit set
marks verbatim data. Other blocks use [LZ4](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md).
Logical identity excludes compression choices. A reader checks expansion
before indexing the length-delimited items. A supplier ordinal is meaningful
only within the exact committed pool.

The [field codec](../../crates/kagari-bytecode/src/wire/io.rs) uses minimal
unsigned LEB128 for counts, indices, tags and wider integers, zigzag for
wider signed integers and raw bytes for octets. Floating-point bits and
Compact words retain their fixed little-endian representation. Consecutive
identical builtin slots form one nonempty run. Origins use PC increments
and signed start deltas from the previous source location, including across
file changes. Synthetic locations leave the previous start unchanged.

The manifest owns root selection, exports, source anchors, retained update
evidence and placement. Each module names its contract then its realization.
Functions follow in slot order. Supplier zero consumes the next local item.
Positive supplier indices introduce each package ID and pool commitment
once, in first-use order. Companions are consumed sequentially and platform
references carry an ordinal. Each realization and function has separate
module, function and source import vectors of unique graph slots in
first-use order. Forward and cyclic references use the declared table sizes.
The [linker](../../crates/kagari-bytecode/src/wire/archive/link.rs)
restores dependency indices, static initializers, method targets,
call/closure/Future operands and source documents before admission.
Branch offsets and word PCs stay unchanged.

[Evidence verification](../../crates/kagari-bytecode/src/evidence.rs)
restores the single source manifest, current targets, parameter and capture
types and actual instructions. It checks the complete projection against
the producer's independent commitment and reconciles surviving edges with
the retained call, selection and initializer obligations. The resolved
program in [canonical KBC2 order](../../crates/kagari-bytecode/src/wire.rs)
determines the executable fingerprint, independent of delivery kind. Installation
IDs, live values and process pointers are never transported. Digests and the
fingerprint check consistency and cannot authenticate the sender.

Explicit inputs together are limited to 64 MiB and 1,024 dependency files.
Expanded manifests, record data, canonical executable, nested counts and
portable identity expansion are independently bounded. Reject truncation,
overlap, duplicates, conflicting suppliers, unused inputs and trailing data.
All members undergo independent whole-graph verification including word
grammar, instruction starts, branch targets, banks and types, initialization,
calls, layouts, origins, publication evidence, Native and Host requirements.
The receiving engine checks actual bindings before publication.
ABI identifiers remain `kagari-runtime-abi-v139` and
`kagari-runtime-helper-abi-v6`. Rebuild obsolete whole-program products.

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
the whole product. The function selector resolves a qualified declaration name or a global
function index in that verified image. Output identifies executable word PCs and source origins.
A requested display filter cannot hide invalid members elsewhere in the artifact.

## SDK feature boundary

The bytecode verifier and interpreter have no dependency on source checking or
code generation. The `source` feature adds `SourceSession`, verified preparation
and artifact export. The `native` feature adds optional trusted scalar codegen.
Platform AOT loading is independently gated. The embedded Core/Alloc pair supports
artifact-only execution. Each optional Std group has a product and binding map.
JSON and Random import Collections. The all-in-one selection uses those same
six groups. For each platform record the packer checks the declaring group
first, then other groups in the graph in name order. For example, JSON can
supply a Collections specialization first requested by JSON. Reuse requires
both a matching digest and identical local bytes. The logical declaration
owner stays Collections. A Math-only graph never borrows JSON records.
A consumer carries additional bodies and tables when its demands differ.
The loader checks the supplier choice and the runtime verifies provider maps
and actual installation authority.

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
