# Kagari Bytecode Artifact Specification

Kagari distributes linkable bytecode packages (`.kbc`) and runnable application
archives (`.kapp`). Both use the same [Compact instructions](bytecode.md),
source-free verification, Runtime and managed heap. Trusted [native AOT](aot.md)
deployment remains separate.

The [file encoding](bytecode/encoding.md) defines the single reader and
writer contract. Rebuild disposable products after a layout change.
The unpublished envelope and ISA identifiers remain unchanged.

## What a file promises

| Delivery | Contents | Loading |
| --- | --- | --- |
| Root package | Root records, link manifest, concrete binding requirements and optional sections | Supply its exact dependency outputs explicitly. A library can have no entry. |
| Dependency package | Modules and concrete bodies selected for this package by the checked build | Pass alongside its root. A companion cannot be run or disassembled alone. |
| Application | One root with a verified zero-argument script entry (`main` for Kagari source) and all application packages, each once | Requires a matching standard installation. Reject extra dependencies and custom Host or Native services. |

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
  policy, exact import edges, portable declarations, public names and
  template evidence. Ordinary helper bodies
  can change without changing the interface digest.
- [Implementation records](../../crates/kagari/src/engine/source/units/syntax.rs)
  encode symbolic implementation dependencies, physical module identities and ordered grammar trees, including
  private helpers, literal spellings and significant attribute text.
  Recipients can reconstruct program logic. Treat both files as sensitive.
- The [pair format](../../crates/kagari/src/engine/source/units/wire.rs)
  binds the implementation payload digest into metadata and the complete
  metadata digest into the implementation header. The existing 32-bit frame
  lengths delimit the metadata header, module owners and individual syntax
  trees. Each length must fit the remaining bytes before use. The reader
  checks compiler identity, canonical order, ownership and the entire
  dependency inventory. Each external module declaration requires a
  physical child and each inline declaration requires its inline child.
  Every physical member must descend from the root through those edges.
  Package-wide participation alone cannot establish discovery.
  Recorded origins never authorize file reads.

The caller can supply any number of complete pairs and independent documents
that fit their actual representations and available storage. Within a syntax
frame, each child consumes a record and each spelling is either governed by
its own length or is a fixed grammar spelling. A separating space contributes
at most one byte per token. Decoding checks the total reconstructed length
for that document against source coordinates and keeps the parser's depth
bound. For example, adding a second source document creates a second framed
tree. A claim of additional children in the first frame cannot allocate
nodes or consume bytes from the second.

Portable declaration dictionaries use 32-bit references and preserve the
existing per-identity path bounds. A decoded symbol owns one spelling. Its
definition children share that immutable spelling across different parents
and occurrences, so more references to a long symbol add definition records
without duplicating the symbol bytes.

Digests establish consistency only. For external inputs the consumer rebuilds
read-only syntax under each original owner, checks canonical grammar and
recomputes the semantic projection against current declarations. Any
mismatch rejects the input. The normal program planner closes the current
root's concrete demands, including private templates and Host conversions.
For example, a new root can specialize a public generic for `f64` even if
the first root needed only `i32`. Access to its private helper remains
restricted. Runtime verification and loading are unchanged.

An exact local product replay does not create a compiler context. It
requires current matching files, closure keys, aliases, options, provider
and toolchain identities and verified cached output. Only compilation
needs to materialize the implementation syntax. A different pair changes
the key even when it exposes the same declarations.

### Checked library admission

For an external pair read both members every time.
Local product replay is separate. On a compilation miss, require canonical
grammar, complete declared membership, successful checking and equality
with the reprojected records under the consumer's environment. The
metadata member owns checked declarations, templates and their stable
interface digest. The implementation member owns ordinary symbolic
dependencies and physical grammar. The implementation digest covers
both sections. A compiler can also retain
its own checked result alongside the immutable pair it produced. Only
this process-local form retains the original source locations and text,
including trivia. Source-retaining builds can include those documents.
Their complete origins and text participate in product identity. A wire
import instead uses the reconstructed virtual locations.

After the existing implementation magic and metadata key, the reader
takes an unsigned little-endian 64-bit byte length and that many bytes of
ordinary symbolic dependencies in canonical declaration-module order.
Check conversion and remaining bytes before slicing. The remaining bytes
are owner and grammar frames. Compare both reprojected sections in full.
The length frames an aggregate stream independently of per-document
limits. Rebuild disposable pairs and caches after the split.

A later compilation sharing the same admitted unit can reuse its physical
documents, immutable declarations and typed implementations. Rebuild
the consumer's catalog and bind current definition references before
reading a checked body. Check the full dependency selection, effective
import scopes, analysis settings, target and provider contracts. Any
changed inputs without a proof require independent checking. An imported
digest never selects native bindings. Retained facts carry no publication
authority and are released with the compiler-owned graph.

The consumer closes its own concrete requests. A new type argument reads
the defining implementation and can require further private definitions.
No general visibility or upstream concrete instance follows from a prior
consumer. The producer's original source tree need not exist. The
implementation records contain sensitive program logic.

## Current executable contract

The [Compact verification boundary](../architecture.md#compact-verification-boundary)
separates file framing, executable verification, installed services,
publication and optional features.

The [envelope](../../crates/kagari-bytecode/src/artifact/framing.rs) starts
with `KBCE` and two little-endian u32 lengths for delivery and optional
diagnostic source. Source is absent by default. The delivery tag is `KPKG`
for a package root, `KLIB` for a companion, `KAPP` for an application or
`KSYS` for an internal platform product. File entry points check the matching
suffix. Byte inputs use the tag. Detecting a tag grants no verification authority.

The [directory](../../crates/kagari-bytecode/src/wire/archive/directory.rs)
holds the package identity, length-delimited graph manifest, a BLAKE3
commitment to the expanded local pool and the pool itself. A companion
has no manifest. Every pool item has a minimal unsigned LEB128 byte length followed by
a tag and exactly one module or function body. The graph directory
assigns its owner and relocation maps.

The [diagnostic purpose](bytecode.md#executable-origins-and-final-pcs) is
local admission policy, not a producer flag. Ordinary CLI and SDK artifact
execution need no retained source text. A lazy map owns its inputs after the
caller releases the delivery. Inspection, re-encoding, image generation and
rebuild use full tooling admission. Installing provider evidence alone needs
no Debug map, but still verifies the entire independent pair and its bindings.

The manifest starts with `KBC2` and little-endian u16 ISA 2. The remaining
manifest and the pool each have an expanded u32 length followed by independent
blocks of up to 64 KiB expanded. A u32 stored length with the high bit set
marks verbatim data. Other blocks use [LZ4](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md).
Logical identity excludes compression choices. A reader checks expansion
before indexing the length-delimited items. A supplier ordinal is meaningful
only within the exact committed pool.

The [field codec](../../crates/kagari-bytecode/src/wire/io.rs) follows
the [primitive grammar](bytecode/records.md#notation). Compact words
retain their fixed little-endian representation. The manifest owns the
root, string, package and type tables, module and function directories,
entry and [optional sections](bytecode/encoding.md#optional-sections).
Each record location names a supplier, ordinal and four distinct
first-use maps for strings, modules, types and functions. Local and
companion pools must be consumed completely and exactly once.
The [linker](../../crates/kagari-bytecode/src/wire/archive/link.rs)
resolves these indices, including function operands in the word stream.
A relocated call can refer to graph function 42 using local index zero.
Relocation leaves displacements and word PCs unchanged. An edit that
changes instruction widths instead uses the [rewriter](../../crates/kagari-bytecode/src/edit.rs)
to relocate branches, switch tables, poll locations and watches.

[Evidence verification](../../crates/kagari-bytecode/src/evidence.rs)
reconstructs current targets, captures and instruction edges from the
decoded graph. A rewrite can change those edges. Only additional demands
and static commitments are carried as reload evidence. Only a new cell
can introduce initializer code. An installed recipe stays fixed. The resolved
program in [canonical KBC2 order](../../crates/kagari-bytecode/src/wire.rs)
determines the executable fingerprint, independent of delivery kind. Hash
an empty section list for this identity.
Changing only the reload data cannot detach matching source text. The
installation checks the actual publication inputs on each update. Installation
IDs, live values and process pointers are never transported. Digests and the
fingerprint check consistency and cannot authenticate the sender.

The outer envelope and each compressed region have independent length
fields. The root may name any representable number of matching companions.
Apply the field widths, framing, allocation and expansion checks in
[F7](bytecode/encoding.md#limits-and-invalidation). Reject truncation,
overlap, duplicates, conflicting suppliers, unused inputs and trailing data.
All members undergo independent whole-graph verification including word
grammar, instruction starts, branch targets, banks and types, initialization,
calls, layouts, supplied origins, Native and Host requirements.
The receiving engine checks actual bindings before publication.
ABI identifiers remain `kagari-runtime-abi-v139` and
`kagari-runtime-helper-abi-v6`. Rebuild obsolete whole-program products.

## Patch predecessors

An incremental input is
interpreted only by explicit patch preparation for a chosen installation.
It cannot start a program, substitute for a package or companion, or grant
provider access. [Compact patch encoding](bytecode/patches.md#encoding)
defines the input. Existing file tags, instructions and ABI identifiers
are unchanged.

Use the [predecessor identity](bytecode/patches.md#predecessor-identity)
for a portable comparison. The initial value accounts for the resolved
program and publication evidence. Optional source text, debug data and
compression choices do not establish identity. Check [eligibility](bytecode/patches.md#eligibility)
separately. A well-framed base with missing or unusable publication evidence
is execution-only. A valid explicit empty section suffices when there are
no outstanding commitments. Structural framing errors reject the load.

Suppose two hosts load A and publish different replacements for `hit`.
Both report revision 2. The replacement returning 3 produces a different
predecessor from the one returning 4. Reject a patch built for the other
branch even if it touches only `draw`. A failed preparation, a JIT batch
or a source attachment cannot advance either predecessor. A matching
predecessor still requires the host's chosen installation, its current
authority and the exact live revision at [commit](module-activation.md#selected-code-and-adoption).
Only the current value is needed for future comparisons.

## Persistent static contracts

Statics carry their declaration identity, type, visibility, mutability, supplier
and hidden initializer entry. Verified initializer frames cannot be invoked as
ordinary exports or method table entries. Actor-local cells are lazily initialized.
The artifact does not capture ready values, failures or live heap state.
A fresh load can omit the length-delimited reload section. A patchable
installation needs it, including the explicit empty case. [Section 03](bytecode/encoding.md#reload-contract) carries direct recipe
bytes, ordered binding keys and any additional concrete demands.
Malformed contents disable publication. Invalid outer lengths, ordering
or reserved tags reject the file. Publication requires a commitment per
defining cell, including new cells. Check the direct bytes
and resolved references on introduction. Resolve the initializer and its
lexical children from the delivered bodies. Source edits preserve these
commitments. An independent patch cannot reintroduce an existing cell. No MIR instruction copy is
needed in the file. Ordinary named callees can change implementation. See [static activation](module-activation.md#lazy-static-activation).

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
JSON and Random import Collections. The `stdlib` selection retains the original
six groups. Time and Bytes are opt-in Script groups. The Bytes image supplies
`std::bytes`, `std::binary`, `std::hex` and `std::base64` without changing
their distinct module identities. For a platform record the packer consults
the installed image for the supplying group. Reuse requires matching bytes, policy and resolved
bindings through the dependency graph. A matching pool digest alone
cannot authorize a different operation.

A consumer carries additional bodies and tables when its demands differ.
The loader checks the supplier choice and the runtime verifies provider maps
and actual installation authority.

## Compatibility rules

Verification accepts only the current envelope and ISA. Within it, canonical
identity references, record limits and exact layout, type, Host and Native binding
contracts remain mandatory. Installation validates the linkage against the
receiving providers. [Publication](module-activation.md#compatible-declaration-changes)
preserves published concrete contracts, public bindings, static recipes and
retained demands. Old and new instruction coordinates can differ. Supplying
a package file cannot attach to a live game instance.

## Retained source packages

An optional source package retains exact authored bytes, identities and provenance
matched against the Debug document table. Stripping it leaves executable
identity unchanged. Explicit attachment rejects a package belonging to a different executable.
When reading a framed file, malformed or mismatched text disables that
attachment. Incorrect outer lengths still invalidate the file. Cancellation
still interrupts loading. The source section does not confer code loading, compilation-input,
publication or file-access authority. Debug locations can still use verified
offsets when the source section is absent.

Each physical document has a length representable by the Debug document
record. Document references, attached byte lengths and UTF-8 ranges must
match the admitted table and content. Independent complete documents add to
the package without a separate aggregate text limit.
