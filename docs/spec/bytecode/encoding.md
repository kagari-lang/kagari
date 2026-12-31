# Compact file encoding

Chapter 13 of the [Compact specification](../bytecode.md). The
[reader and writer](../artifacts.md#current-executable-contract) use one
encoding with KBCE, delivery tags, KBC2 and ISA 2. Regenerate disposable
artifacts as a unit. Never sniff fields to switch between layouts.
No byte here depends on Rust object layout or serde.

## Primitives and framing

**F1.** Apply [record notation](records.md#notation) everywhere.
Quoted magic values are literal ASCII with no terminator. Products are
concatenated. Counts count elements, byte sizes count bytes. A short
read, trailing data, overflow, unterminated or nonminimal varint, invalid
UTF-8 text, invalid discriminant, overlapping ownership or out-of-range
index is a format error. A u has at most five bytes with only the low
four bits permitted in byte five. Seven payload bits per byte, low
group first, high continuation bit on all but the last. Fixed words
never use varints. There is no implicit padding. F6 scopes errors
within a bounded optional payload to that feature.

```text
File       = "KBCE" deliverySize:w sourceSize:w Delivery SourceTail
Delivery   = kind:magic packageLength:q packageBytes graphSize:w Graph
             poolDigest:hash pool:Blocks
Graph      = empty | "KBC2" isa:u16le manifest:Blocks
Pool       = Record*                     (until expanded pool end)
Record     = length:u tag:b payload
Blocks     = expandedSize:w Block*
Block      = stored:w blockBytes
hash       = 32 octets
```

The delivery and source sizes partition the whole file after byte 12.
The package identifier is exactly packageLength nonempty UTF-8 bytes.
Graph occupies exactly graphSize bytes including its prefix. The ISA
bytes are `02 00`. Pool is the expansion of the final Blocks. Digest the
whole expanded pool including length prefixes with [BLAKE3](https://github.com/BLAKE3-team/BLAKE3-specs/blob/master/blake3.pdf)
derive_key, context ASCII `kagari compact local record` without a NUL,
material equal to the expanded bytes, first 32 output bytes in order.
Verify before dereferencing an ordinal. Digests establish consistency.
They cannot authenticate a publisher, binding or permission.

**F2.** Split expanded bytes into consecutive 65,536-byte chunks and
one shorter last chunk if needed. Zero expanded size consumes no blocks.
Low 31 bits of stored give the positive blockBytes length. High bit
set means raw bytes with exactly the required expanded length. Otherwise
decode **one independent** [LZ4 1.10 block](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md)
without a frame, dictionary or internal size field. Consume the block
exactly, producing exactly the required chunk. No reference can cross
a block. Raw is always allowed. Compression does not change ordinals
or pool identity. An independent writer can use only raw blocks.

**F3.** Delivery kinds and allowed inputs follow the
[package rules](../artifacts.md#what-a-file-promises).

| Kind | Graph | Authority |
| --- | --- | --- |
| KPKG | Required | Root, including a standalone library. Supply exact KLIB dependencies explicitly. |
| KLIB | Empty | Companion pool for another root. No entry or source tail. |
| KAPP | Required | Closed application with an entry. All business records local. No external business inputs or custom Host or Native services. |
| KSYS | Required | Platform image selected by the installation. A tag alone cannot register a platform provider. |

## Manifest and relocation

**F4.** Decode the expanded manifest with graph indices. Definition order
inside a list assigns its zero-based ordinal. Root bit 31 selects
wrapping (1) or checked (0) arithmetic. Low 31 bits are the root M.
All other numeric fields here are u unless their type says otherwise.

```text
Manifest   = root:w strings:[text] packages:[Package] types:[Type]
             modules:[ModuleEntry] functions:[FunctionEntry]
             entry:?F extras:[Section]
Package    = name:S supply:Supply
Supply     = 00 Local | 01 Companion(hash) | 02 Platform(hash)
ModuleEntry   = package:P name:S dependencies:[M] record:Location
FunctionEntry = key:Key access:b record:Location
Location   = supplier:P ordinal:u strings:[S] modules:[M] types:[T] functions:[F]
Section    = kind:b content:bytes
```

Read each Type using the [type table](records.md#type-table), including
entries not used by instructions. An unknown tag such as `12` (hex) at
that discriminant is an F1 format error. A T index with the same byte is
an ordinary reference. Decode Body words separately under [I1–I2](instructions.md#word-grammar).
The same distinctions apply to [patch Core](patches.md#encoding).

The text pool has unique byte strings. Package identifiers are nonempty
and unique. P0 is local and its name equals the header identifier.
Other local packages share that same delivery pool only in KAPP.
Companions and platforms must have exactly the stated package identity
and expanded pool digest. Resolve platform packages solely from installed
images. Relocate their addressed records using this graph's indices.
At B2 independently reconcile them with the installed supplier's
approved bindings. Each module identity is (package identity, nonempty
local module name). Require a unique identity, distinct dependencies
and root in P0. Modules may have forward references. Finish resolving
all rows before checking ownership, type identity or bodies. Function
keys must be unique. The entry, when present, names a root ordinary
zero-argument body. Its return type determines the entry result.
Entry designation is an explicit launch capability independent of
public aliases.

**Installed names.** An installed service needs a binding key even when
there is no business package to ship for that provider. Its closed import
and layout records can occupy local modules of P0. The Kagari producer
uses an injective local spelling for a provider namespace and its module
path. This is a name for the realization, never a second package grant.
A root module cannot rename the root package. A local name cannot join
another package in the directory, even when it looks like that provider's
qualified name. The installer checks the concrete service through B2.
Use ModuleEntry.package for every package access check, including field
access. For example, a module named `@1:q` in P0 of package `p` may
share package-visible members with the root of `p` over a declared
edge. A binding namespace `q` cannot move the module to a different P.
Business dependencies have their own P regardless of naming convention.
For example, a client of the Host service game::Player and the script
package rules ships a root and one rules companion. It must supply the
game binding separately at installation.

Supply describes byte sources in this edition. None selects a running
game instance. A Companion or Platform match cannot share an actor's
objects or static cells. [Future installation references](../bytecode.md#references-to-an-installed-program)
have no assigned tag or implicit resolution rule.

**F5.** Pool record length counts tag and payload, excluding the length
itself. The only tags are 00 [Module](records.md#4-program-and-module-records)
and 01 Body. Ordinals start at zero in each physical pool in byte order.
Require the tag appropriate to the referencing directory and exact
consumption of the payload. Local and companion records are assigned
once, without gaps. A borrowed platform pool can have unused records.
The supplier is the storage source. The directory binds the logical
owner. For local records use the owning module's package as supplier,
including local entries of a KAPP. Companion entries belong to that
companion. Borrowing another platform supplier requires the installation's
independent approval of the owner's exact application. B2 checks all
platform mappings even when supplier and owner coincide. A root cannot
rebind an installed body's F0 by changing its function map. Nor can it
change the same target's implementation, the referenced layout or a
module-local constant while relying on the original provider's approval.
For example, a borrowed LoadConst must still read the approved value
after relocation. Re-emit an edited script and its affected callers
locally when their dependencies no longer match. Ordinary verification
then applies to the edited graph. The writer must not silently substitute
the installed body for the edit.

Inside each record use the four Location lists as local-to-graph maps.
All occurrences of S, M, T and F in that payload (including F in
instruction extensions) are zero-based indices into the corresponding
list. Check local range and mapped graph range before use. Each list
has distinct entries and includes exactly the indices used, in first-use
order walking the record left to right, including the word stream at
its serialized position. Local slot, layout, switch, descriptor, table,
Native and field ordinals are never relocated. A Row relocates only M.
PCs are unchanged. A function operand with F=0 can thus call graph
function 42 using the single-element function map [42]. Declaration keys
in the manifest itself always use graph indices.

When editing an instruction, reconstruct the list of logical instructions,
reassign PCs after choosing widths, rewrite every affected displacement,
switch case and optional PC map, and rebuild the containing record's
maps. Widen jumps until all displacements fit. Preserve original logical
targets independently of their numeric PCs. If users of one Switch
need different new relative offsets, clone and reindex its table for
each distinct result. Check capacities again. Fail an unrepresentable
edit. Relocate a taken loop poll to its new extension, independently of
the logical start. Rebuild lengths, ordinals,
digests and dependent references from the final bytes. A new image
invalidates all derived admission, code and debug caches keyed by the
old contents. Never reuse an old verification result on changed input.
Executable cache identity covers policy, entry, directories, maps,
resolved definitions, operands and bindings, including the installed
environment and code generation options for native products. Exclude
diagnostic attachments, storage compression and unused tool text.
Independently key any debug, reflection and publication results by
their own inputs plus the executable identity.

## Optional sections

**F6.** Each section is length-delimited, unique and ordered by increasing
kind. Zero sections is valid. Omission is the default. Kinds 01–03 have
the content below. Kinds 04–7f and 00 are reserved. Kinds 80–ff are
optional private tool data and can be skipped by length. They have no
effect on execution, identity, authorization or publication. Editors
discard unknown sections when they can no longer establish their validity.
A consumer rejecting an invalid optional payload reports an unavailable
feature. Within these sections only invalid outer framing, including
order, tag, uniqueness and unrepresentable lengths, invalidates
the file. Apply the same distinction to SourceTail. With a valid outer
size, bad inner lengths, UTF-8 or digest disable the attachment.
Dictionary-copy amplification disables only the affected feature. Each of
the defined features checks its own copies against the expanded input.
Preserve the independently valid offset map if only the text is unusable.

All admission purposes check F6 framing immediately. `Execution` may defer
section 01 contents until the first diagnostic request. Retain the immutable
payload, its own dictionary and expansion allowance, original function indices,
checked instruction and exceptional poll coordinates, entry and local bounds.
Validate the whole map, including Watch syntax and intervals, before exposing
any origin. Do not analyze Watch reachability or keep Watch roots in this mode.
`Debuggable` and `Tooling` check the complete optional content up front.
Provider-only installation may discard 01 after framing; never do this for
image-generation acceptance or to bypass executable or supplier checks.

Validate reload evidence independently and discard all partial evidence
when it is invalid.
Cancellation still stops verification or staging.

```text
01 Debug      = documents:[Document] functions:[Map]
Document      = uri:S size:u digest:hash
Map           = function:F locations:[LocationSpan] watches:[Watch]
LocationSpan  = pc:u file:u start:u end:u
Watch         = name:S bank:b slot:u startPC:u endPC:u kind:b mutable:flag depth:u
SourceTail    = empty | [bytes]

02 Reflection = items:[Item]
Item          = subject:Subject name:S attributes:[Attribute]
Subject       = 00 Type(T) | 01 Function(F) | 02 Field(T ordinal:u)
              | 03 Variant(T ordinal:u) | 04 Method(T ordinal:u)
              | 05 Static(M ordinal:u) | 06 Parameter(F ordinal:u)
              | 07 Module(M)
Attribute     = key:S value:text

03 Reload     = recipes:[Recipe] extraLayouts:[T]
Recipe        = owner:M index:u direct:bytes bindings:[Key]
```

Debug maps are unique per function with strictly increasing PCs.
Admit only executable starts (the prefix when present) and the offset
word of a counted loop for its taken poll. No other extension, capture
or prefixed primary is a diagnostic PC. A document index addresses
documents. URI length is at most 4,096 UTF-8 bytes.
Source spans are half-open byte intervals in the indicated document,
within size. Watch banks are 0 reference or 1 scalar. Intervals are
half-open word PC ranges with executable starts and an end at a start
or code length. Require startPC < endPC and an in-range local.
Watch kind is 00 Local, 01 Parameter or 02 Capture. The mutable flag
(00 false, 01 true) describes declaration writeability. Depth counts parent
links from the binding's declaring lexical scope to the root, zero for
parameters and captures. It is not a priority, allocation size or proof of
ownership. For example, `02 01 03 05 09 00 01 02` describes string 2 in
scalar slot 3 at PCs [5,9), a mutable local at depth 2. An unknown kind or
invalid flag invalidates Debug, not execution. No Watch field grants a write.
Expose a watch only on a reachable, definitely initialized pre-step
state, with any debug-only roots retained separately.
A malformed diagnostic map, including an invalid watch interval, discards
the diagnostic payload. If a well-formed watch cannot be proved reachable
and initialized or exceeds watch-analysis resources, discard the watches
for the product and retain valid documents and origins. Program liveness
and the required executable checks are independent of optional watches.
Cancellation interrupts admission, including during diagnostics.
A nonempty source tail requires Debug and one UTF-8
byte string per document in order, matching size and the ordinary
unkeyed BLAKE3 digest. Verify span boundaries before slicing text.
Without text, report offsets only. SourceTail is outside Delivery.
Omitting it requires sourceSize zero.

Reflection subjects are unique. Member indices are zero-based within
the exact indicated type, signature or module. Keys within an item
are unique. Reject invalid references at reflection admission. Names
and text attributes are descriptive only. Installed access, member
types and callable shapes come from executable records. The existing
[reflection contract](../reflection.md) governs supported operations.

### Reload contract

Section 03 opts a checked base into [incremental publication](patches.md#eligibility).
Empty lists suffice when there are no statics or additional layouts.
A fresh load may omit the section. Missing or invalid contents bar
publication. Neither presence nor contents authorize execution.
Patches supply their own Recipe and extraLayouts lists in Core.

Derive the [published contracts](../module-activation.md#compatible-declaration-changes)
from the verified graph and installed bindings. Use package and module
identity, the resolved Key of each named function, nominal type and
static, and the concrete receiver and view of a dispatch definition.
Use the defining module's identity and stable member key for each
dispatch slot. Preserve slot order, target identities and parent rows.
Resolve aliases and check imports in their importer's scope. Match public
paths under the namespace rules. Never compare file ordinals or require a
second table mapping executable identities to source declarations.
There is no entry for a source-only declaration, bound or implementation
header. Keep even optimized-out named applications, dispatch definitions and
importer-specific bindings in their executable directories. The same
checks apply to them as to entries with remaining instructions.

**Recipes.** Require exactly one Recipe per defining static, including
private and function-local cells. The pair (owner, index) selects that
module's defining Static row. The nonempty
direct field is a deterministic byte commitment to this cell's direct
initializer, including a stable producer encoding identifier. For Kagari
source include the nontrivia tokens. Other producers use a stable direct
recipe encoding. Reordering a graph dictionary cannot
change this value. The ordered bindings list
uses owner-qualified keys of direct references, including eliminated
uses. Include the declaration kind and containing scope in the local
symbol where needed for uniqueness.
These commitments preserve information lost during lowering. They do
not attest to unavailable source or grant a right to call a private body.

Admit the initializer and its reachable children under the executable
rules. Keep their exact code and bindings for the life of the installed
cell, including a cold cell. An ordinary named helper still selects its
current implementation. A patch can only add cells. It cannot edit a
recipe by copying an old commitment. The source owner checks changes
to direct tokens and resolved bindings against its retained baseline.

**Extra layouts.** List structural requirements without a layout or
interface definition, such as Array(I32) after elimination of its last
instruction. A nominal application instead requires its own definition
or an installed one in a patch. Producers omit repeated requirements
and those already covered by a definition. Readers resolve each T under
T1–T3, including all nested nominal leaves, against the checked graph
or patch union. A repeated valid reference adds no obligation. Preserve
supplied list order for [P2](patches.md#predecessor-identity). Missing
definitions required only by 03 disable base eligibility. Missing
executable definitions fail L1 independently of 03. Missing required
patch definitions fail admission.

For example, after removing the last construction of `Range<String>`,
retain its tag 18 application and owner Layout for a published contract.
`extraLayouts` cannot replace the definition. A structural requirement
for `Array(Range<String>)` may use `extraLayouts`, but its element still
needs that exact definition. Resolve it through the ordinary supplier
maps or, for a patch, the checked installation and additions.

## Limits and invalidation

**F7.** Use checked arithmetic and check counts against remaining bytes
before allocating. The manifest and each local pool have separate u32
expanded lengths. The outer envelope has independent u32 lengths for the
delivery and source sections. Each encoded vector count and relocation
index has a u32 range. Validate the width of an instruction operand after
relocation, including the 24-bit direct function index where used.

| Quantity | Limit |
| --- | ---: |
| Type dependency depth and individually expanded type nodes | 4,096 each |
| Local plus outgoing capacity per bank | 65,535 |
| Body call descriptors | 16,384 |
| Each module's structs, enums, statics, tables, natives and hostFields | 65,535 entries each |
| Fields per struct, variants per enum, switches per body | 65,535 each |
| Constant operand index when the instruction uses its wide form | 0–16,777,215 |
| Enum payload positions addressed by an instruction | 0–255 |

Use wide constant loads for indices above 65,535. Each compressed block
must consume its framed bytes and emit exactly its specified portion of
the expanded section, at most 64 KiB. Account for all blocks, including
unused local and companion payloads, and reserve memory fallibly.
Count repeated edges when bounding a type's expansion. Check the type
DAG with checked size arithmetic and bounded iteration before materializing
it. Bound cumulative dictionary-reference copies proportionally to the
validated decoded input, including copies in optional sections. A layout
operand identifies a single shared definition by its type and retains its
module-local operand position. Check each definition and resolve each
reference for the requesting module. A definition needed only by a type
argument, signature, export or extra layout does not require an
operand position. Source emission assigns struct and enum positions to
the first instruction in the module that addresses each shape. For
example, a function specialized on `Record` without a field or
constructor instruction can refer to its type through the definition
directory without adding `Record` to the local struct operand table.

Verifier scratch and repeated expansion must be bounded at the consuming
operation. A window consume checks the required inputs and retires every
staged write under C2. Unwritten capacity is not repeated work. For example,
a 256-element array followed by unary calls requires one input check per
later call. Limit repeated transfers and merges separately from ordinary
instruction visits. A compressed descriptor still requires checked range
ends and bounded expansion where a consumer enumerates its inputs.

Under V-EDGE, check distinct relative Switch offsets in first occurrence
order (default first) at **each** use, including unreachable instructions.
Equal offsets share one dataflow edge at that use. Keep key order and
parallel arm identity available for dispatch. For example, two cases at
+1 need one target check at PC 4 and another at PC 9. The latter may be
inside a wide instruction. Charge actual distinct edge expansion and
repeated visits against the body work bound. Shared mixed inputs retain
ordered relative slots and exact Value or Cell types. Every use still
checks its own bases and reaching writes. Neither shared form incurs a
per-use byte debit for the expanded list.

For verification, count amplified state copies, revisits, predecessor
traversals and distinct suspension transitions against the body's work
bound. Do not reject a body merely because a hypothetical dense matrix of
blocks or suspension sites by local slots would exceed a byte threshold.
Failure to allocate required facts or exhaustion of the work bound fails
admission. Apply F6 separately to optional Watch work including interval
sorting, seeks and debugger demand. Cancellation aborts verification.

At link time, derive local GC roots for each required placement under
a fresh body work allowance. Count predecessor propagation, ordering
and emitted transitions. A zero-demand word needs no propagation.
Exhaustion for a required map fails preparation before publication.
A declined optional native placement still requires the complete
interpreter map. This does not change the portable root locations.

Independent records can grow to the represented bounds. Vector storage
uses checked counts and suspends on cancellation. Validation must finish
or report failure before exposing the graph. For example, a root containing
600,000 words and a companion containing 500,000 words can be resolved
together if each body and operand is representable. A small record listing
a larger word count than its remaining bytes is invalid before allocation.
No order of instantiation or producer-specific cache is required.
