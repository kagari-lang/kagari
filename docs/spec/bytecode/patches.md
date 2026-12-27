# Incremental Compact publication

A patch changes one selected installation under B3, F6 and chapter 14.
It is a dedicated input with its own checked predecessor.
An initial load still requires the complete graph.

## Eligibility

**P1.** For a base, check the framing of [F6](encoding.md#optional-sections)
before interpreting its contents. Invalid framing fails V-FILE. An absent
03, or unusable contents inside a correctly bounded 03, leaves the checked
program executable only. Discard all partial evidence. Report the status
to the host and refuse installation if patch support was required.
Cancellation interrupts admission. A valid 03, including two empty lists
when there are no commitments, qualifies the base subject to B2 and the
installation's execution mode. Missing evidence cannot be supplied by a
later patch, source attachment, debug map or executable fingerprint.

Use the [F6 reload contract](encoding.md#reload-contract) for 03.
Keep all ordinary applications, relationships, imports and static
definitions in their respective directories, including selections whose
final instruction was eliminated. Installation retains those bindings
by identity. Only new obligations need to be supplied with a patch.

## Predecessor identity

**P2.** Use the first 32 output octets of BLAKE3 derive_key, with the
indicated ASCII context and no terminator. Identity matches publication
inputs. It confers no authority. Keep only the current digest for matching.

* At initial admission use context `kagari compact publication base`.
  Use the [canonical executable input](../../../crates/kagari-bytecode/src/wire/archive/emit.rs)
  with **only the checked 03 enabled**. Hash `"KBC2" 02 00`, then the
  uncompressed F4 manifest, then F5 records including their length and
  tag, without block headers, pool digest or envelope. Preserve the
  resolved module and function order. Put the root package first,
  then the remaining owning packages in UTF-8 byte order. Use Local
  supply for all, assigning records to their owning package in one
  common pool, modules before bodies, in directory order. Regenerate
  first-use relocation lists. Intern the root package text, then visit
  module payloads, each function key followed by its body, the checked
  section, module names and package names, in that order. Intern equal
  text and types once, types in child-first order, with named outputs
  in member order. Encode the checked 03 as recipes followed by
  extraLayouts in their supplied order. Each extra layout contributes
  its T index directly, with no tag. Use the same
  logical encoding for in-memory records. Neither physical supplier
  order nor compression, file locations, origins or source text enter
  this input. There is no requirement to materialize a KAPP.
* For each successful publication use context `kagari compact publication step`
  and material `predecessor "KBC2" 02 00 Core`, where Core is the
  expanded byte sequence below. For an in-memory change encode those
  same fields in their supplied order. A producer can compute the next
  identity offline. Different orderings of the changes can identify
  different branches. No previous manifest or body is hashed again.

Check predecessor equality against the pinned publication before
resolving changes. Under the installation's commit lock check the same
live installation and exact captured revision again. Publish the new
identity together with the staged state. Failure, cancellation before
commit and JIT completion leave it unchanged. Never accept an ordinal,
a short executable fingerprint or the identity of another live instance
as a substitute for either check.

## Encoding

**P3.** A dedicated patch input takes exactly the following bytes.
Apply [F1–F2](encoding.md#primitives-and-framing), [record notation](records.md#notation)
and the ISA 2 word grammar. Core and Tools are the expansions of the two
Blocks. Zero expanded tool bytes means no tools. The last block ends
at EOF. A patch cannot be loaded as a package or run in isolation.

```text
Patch    = predecessor:hash "KBC2" isa:u16le core:Blocks tools:Blocks
Core     = strings:[text] modules:[Owner] types:[Type] functions:[Function]
           parts:[Part] grants:[Grant] recipes:[Recipe] extraLayouts:[T]
Owner    = package:S module:S
Function = key:Key edit:?Edit
Edit     = newAccess:?b functions:[F] body:Body
Part     = owner:M constants:[Constant] publicConstants:[S] structs:[T] enums:[T]
           cellRefs:[Key] cells:[Static] rowRefs:[Pair] rows:[Definition]
           importRefs:[Key] imports:[Native] hostFields:[HostField]
           exports:[Export] layouts:[Layout] interfaces:[View]
Pair     = receiver:T view:T
Grant    = cell:Row permitted:[F]
Tools    = strings:[text] sections:[Section] SourceTail
```

All S, M, T and F address the Core lists directly, except the tool
strings and the word operands described below. Apply F4 text, name and
key uniqueness and T1–T3 to the patch dictionaries. Each Owner selects
an existing package and module by F4 identity. No dependency, policy,
root or entry is writable. There is at most one Part per M. An omitted
Part has empty operand lists. Existing bodies keep their original
operands. Collect all keys and definitions before resolving operands.
References can point forward, including mutual calls. The T1 order
within the type table still applies. Repeated uses of one entry
reuse its ordinal. Resolving a reference never writes that key.

* Apply the T1 category rule to the union with installed declarations.
  For installed Struct Wrap<I32>, reject a new ValueStruct Wrap<Bool>
  even if the input mentions no older application. The installed
  category governs identity, layout and retained callers. An otherwise
  authorized new Struct Wrap<Bool> is compatible. Switching the category
  for the same arguments also fails, including for empty layouts.
* A Function without Edit references an installed ordinary application.
  An Edit without newAccess replaces exactly one installed ordinary
  script application, inheriting access and preserving its full signature
  and calling contract. With newAccess it supplies a new definition at
  that access. Require a fresh ordinary key for an addition. An absent
  replacement target or an addition colliding with an installed key
  fails. Roles 1–4 are supplied as new private bodies only. Their keys
  are local to this input. They cannot replace or select old children.
  The low 24 bits of each CallDirect, MakeFuture, MakeClosure and
  CallHelper extension index Edit.functions, a distinct F5 first-use
  map into Core.functions. Preserve the upper byte. Include every
  referenced F exactly once, including named function values. For
  example, map [3, 1] and three extensions bearing 0, 0, 1 select
  Core entries 3, 3, 1. Static initializers, grants, targets, exports
  and debug maps use Core F directly. Keep PCs, banks and widths as
  specified in [chapters 4–6](records.md#4-program-and-module-records).
* Each Part supplies the operand lists for the incoming bodies of that
  owner. Static ordinals index cellRefs followed by cells, table ordinals
  index rowRefs followed by rows, and Native ordinals index importRefs
  followed by imports. This includes every Row, export and metadata
  reference to such an ordinal in this input. Definition is the payload
  of L4 TableRef variant 00 without its tag. A cellRef names a defining
  cell by Key. A rowRef names a unique definition by concrete receiver
  and closed view. Resolve both in the union, including forward references.
  An importRef selects an installed binding by the Part's importer and
  the Native binding Key. Reject ambiguous or missing references.
  The suffixes supply **only** new defining cells, table definitions
  and authorized new imports. No duplicate operand identity within
  those combined lists. Apply M1–M4 and L1–L4 to accesses, aliases,
  fields, exports, layouts and views.
* Constant indices use the named owner's constants followed by
  publicConstants. Instruction operands always use the executing
  body's owner. ExportTarget.Constant explicitly names M. Each
  publicConstants entry is a distinct name resolving to that owner's
  installed, directly exported constant. A new literal requires
  its own defining export in the same Part before a foreign module
  may re-export it. For example, with constants [7] and publicConstants
  [`MAX`], index 1 selects the installed `MAX`. Even if its value is 7,
  index 0 needs its own public exposure. Check the declared supplier
  edge in both cases. No installed physical ordinal crosses the patch.
* A Grant extends a single installed local cell. Its Row addresses a
  cellRef in the defining owner's Part. Each F names a supplied body.
  Apply [P4](#authority) before exposing the grant. A new cell uses
  Static.scope instead. The two final Core lists are required publication
  evidence for additions, even when empty. Apply P1 and the F6 Recipe
  rules against the union, requiring exactly one recipe per new defining
  row and none for existing rows. The initializer and its exact children
  must be supplied. No source syntax is consulted.
* Tools uses its own S dictionary. F6 sections 01 and 02 can describe
  supplied bodies and additions using Core indices. Apply the usual
  framing, bounds and optional-content rules. Section 03 is forbidden
  here. The remaining expanded tool bytes form the optional F6
  SourceTail. Match text against the supplied Debug documents.
  Even valid attached source grants no replay context. A bad watch
  or reflection subject cannot change Core or certify a call.
  Preserve unrelated admitted tool information.

## Authority

**P4.** The host selects the installation and authorizes changes in
the affected script owners. Resolve keys in that installation. Apply
B1, B2 and [activation](../module-activation.md#reload-scope) even
when a key has a single match. A patch cannot replace a fixed body,
register a service, borrow an importer's authority, create a new
module or change installed dependency edges. First use of a fixed
application needs the installation's approved realization and bindings.
Check every such concrete addition, including its children and required
transitive dependencies. An approval that justified one lowering supplies
no authority for a different lowering.

For example, a new fixed `RangeInclusive<U64>.iter` needs approval of
that application, its value and cursor layouts and its resolved Script
dependencies, including `end_bound`. A proved `iter`/`next` slot pair
can be reused only within the same unchanged fixed installation. A new
application cannot inherit another pair's proof. After B2 authorization,
missing optimization evidence means ordinary Script execution, not a
publication failure.

**First use of an installed dependency.** M1 admits an operand edge
from the original executable or from an independent selection for this
importer and supplier in the current transaction. The host must pair
this selection with the exact candidate, in its original module order.
For a source edit the checked scope must be unchanged. Reject a nonempty
selection with a different module count. ABI completion cannot extend
the range of selected ordinals. The selection covers edges from bodies,
types, bindings and metadata alike. It grants no persistent access and
does not prove target access, a relationship, a concrete application or
L3/B2 authorization. Patch bytes and attached source cannot supply it.

For example, `rules` can first use `n.sqrt()` or `n.abs()` after
installation. The original executable may omit the edge or even the
numeric module. A fixed provider already selected by the installation
can supply that module's identity under the same client package as a
fresh build. Require independent selection before first use. Never
infer membership from a package name, another caller or the patch.
Reject absent providers and new source owners. Keep the P3 dependency
list empty and check every new operand against the combined directory.

**Native layouts.** A fresh closed application of an existing service
does not register storage. Permit the sealed unary Future and Task
intrinsics and a new element type of Buffer only with its installed
Buffer family and active storage binding. Each uses the exact public
declaration, prescribed role and arity, and its own module, symbol and
closed arguments as binding key. Keep the owner write check and B2
authorization of each new import, including Buffer element safety.
An installed layout cannot be redeclared. Reject other service layouts.

**Relationships.** A new script struct or enum declaration can implement
an existing interface. Check the defining owner, the entire receiver
and view, associated outputs, parents, diamonds, target keys, access
and signatures under L1–L4. Do not change an installed selection or
add a trait declaration. For freshness compare the outer nominal
declaration (owner and symbol within its kind) independently of its
arguments. A new `Wrapper<Armor>` application alone cannot authorize
an implementation on the installed `Wrapper` declaration.

For any other receiver, admit an additional definition only when the
installation independently authorizes that exact realization of an
existing relationship. For example, an installed provider can supply
the approved concrete row with its defining owner, target identities,
parents and outputs. For a source transaction the installation's
checked source baseline can establish the unchanged implementation
and Sema can instantiate it for the requested arguments. Pass the
resulting concrete authorization to the same linker. An independent
binary receives no such permission from its bytes. Without an
independent match, reject the row even when every slot type-checks.
Using a row that is already installed requires only the ordinary
binding and access checks.

A declaration with no prior closed view is absent from the binary
directory. Its first concrete view requires independent evidence of
the existing declaration through an authorized relationship using
that exact view, including its associated outputs. Apply the same
rule independently to every new parent view. A fresh receiver on
its own supplies no evidence of an existing trait. Reject an unused
first view or a different application without that evidence.

Check the closed arguments and associated outputs of an authorized
row under its supplier's ordinary type dependencies. Reuse those exact
types when checking that view's substituted signatures. For example,
`Iterator<Item = (i32, Cell)>` need not grant the Iterator module a
dependency on a script's Cell. All other types in the view, unrelated
operands and bodies still need their ordinary dependencies. An installed
view retains its checked application. This adds no module edge.

**Local grants.** Preserve all installed ordinary grants. An existing
grant follows its concrete application through body replacement.
A Grant can add a fresh ordinary application only for a proved named
owner of that cell. For a stripped base, take the declaration common
to its checked ordinary grants, requiring at least one and exactly
one distinct declaration. Match package, module, callable kind and
full opaque symbol, including lexical scope, and require the same
argument count and access as that owner's granted applications.
The supplied application must have a unique new closed Key, pass
ordinary admission and belong to an authorized script owner. Source
editing also checks the actual binder, owner and specialization.
With no unique witness, reject a stripped extension. Never infer one
from a printed name, type similarity or the initializer.

A checked source owner can also introduce a new named local function
under an installed declaration. For example, adding a nested `read` to
`next<T>` can grant `read` access to `next`'s `count`. With a unique
installed witness, require a strict descendant declaration and independent
lexical authorization for that exact new grantee. The prefix alone confers
no authority. An unrelated sibling or a change of access or arity on the
witness declaration remains invalid. Multiple granted declarations leave
no unique witness for subsequent stripped extensions.

For a new local Static, require its own initializer and explicit M4
grants. A stripped addition introduces a cell for one named script
owner in the defining module. Every ordinary grantee must be a supplied
addition or authorized replacement of that same declaration. A bare
reference to an installed application cannot give it a new grant.
Without an ordinary owner witness, or for grants spanning different
declarations, require independent installation evidence of the precise
lexical owner and allowed applications. For example, a source transaction
can establish the owner of a cell in a generic declaration before its
first concrete use. The initializer alone proves no lineage.

An additional initializer can read a local cell when the installation
establishes that both belong to the same lexical scope. For example, in
`static val a: i32 = 1; static val b: i32 = a + 1;`, adding `b` supplies
its defining local row and initializer. Grant that initializer access to
`a` only with independent lexical evidence for this exact selection, even
when both cells are new. Require the same defining module and the new
local definition for the additional initializer. Its grant ends with its
exact code. An unattached initializer, a module initializer or source text
attached to a binary cannot establish this relationship.

Generated grants identify individual supplied children. Follow only
MakeClosure to role 1, MakeFuture to role 2 and CallHelper to role 3
to establish owning roots, including cycles. A named function value
and a call through an ordinary slot create no lexical edge. Require a
granted owner for **every** root of a granted child and reject a grant
to an unattached child. For example, a helper shared by two siblings
cannot obtain access via just one. A child shared with a fixed recipe
must stay exact for that recipe. Share its immutable owner or keep
separate copies with the respective families. No replacement can edit
the recipe's copy. Check every access, including relocated children.
Preserve old children's grants only with those exact families. Duplicate
grants, grants to siblings and attempts to edit an installed recipe fail.
No cell state is transported.

## Incremental verification

**P5.** Run [chapter 11](../bytecode.md#verification-requirements)
against one checked base plus the additions and replacements. Each
supplied Body receives the complete checks, even when unreachable.
Report V-FILE for malformed framing, maps or unrepresentable indices,
V-TYPE for invalid closed types or grants, V-LINK for an unauthorized
operand or unsatisfied supplier, and the usual word, edge, flow and
root rules at their owning PC. Use V-UPDATE for a predecessor,
eligibility or installed-contract conflict. An independently legal
body cannot justify breaking an existing call or changing a recipe.

1. Resolve forward references to the whole proposed group. Reject
   duplicate writes, missing targets, incomplete groups, conflicting
   exports, redirects and changes to existing contracts. Check new
   exports against the installed namespace and exact member keys.
   Existing paths and unmentioned applications survive automatically.
   Check indirect exposure and affected dependent lookups.
2. Resolve operands in their actual importer's scope. Retain
   authoritative base facts as long as their inputs hold. Revisit
   affected caller requirements, collecting effects and assumptions
   about the receiver set until stable. Preserve [native eligibility
   checks](../jit.md) separately from portable validity. A conservative
   ordinary call whose contract still holds needs no new analysis.
3. Build instruction, iteration, root and frame plans only where inputs
   changed. Check tool data against the supplied bodies' final PCs and
   proven states. Failure of optional watch analysis discards the
   affected watch information independently. No diagnostic input can
   skip a required proof or trigger a new admission of unrelated code.
4. Apply [F7](encoding.md#limits-and-invalidation) to both byte and
   in-memory inputs. The reader checks lengths, remaining bytes,
   expansion and dictionary copies before allocation. The verifier
   owns traversal, transfer, merge, scratch and type-expansion bounds.
   The linker checks actual operand and destination widths, including
   the resulting installed slot and cell indices. A replacement uses
   its existing slot. A body-local F width constrains that body's
   operand, independent of the number of installed functions.
   Preserve fallible allocation, checked arithmetic, host limits and
   cancellation throughout. No aggregate patch allowance or history
   replay applies. Report resource failures at their owner.

Preparation never executes a new entry. Failure of a required check,
including inability to establish affected dependencies, releases the
draft and leaves the installed state intact. Publish as one
[transaction](../module-activation.md#selected-code-and-adoption).

## Independent vectors

Start from the [162-byte package](conformance.md#a-complete-standalone-package).
It returns 42 but has no 03. To enable patching, at original offset
0x58 replace the zero section count with `01 03 02 00 00`. Set
the delivery size at 0x04 to 154, graph size at 0x19 to 64, expanded
manifest size at 0x23 to 50 and raw block size at 0x27 to 0x80000032,
all little-endian. The pool digest stays the same. Setting the last
byte of the inserted sequence to 01 instead requests a missing
layout and disables patching while preserving execution. Truncating
the outer block is a file error.

To exercise a nonempty 03, start again from the original package.
At original offset 0x3a change the type count to 03. Insert `0f 00`
before 0x3f for T2 = Array(I32). Replace the zero at 0x58 with
`01 03 03 00 01 02`. Set the four sizes above to 157, 67, 53 and
0x80000035 respectively. The result has the same executable fingerprint
but a different P2 base identity. Changing the last T to 03 disables
patching alone because the type index is out of bounds.

For the valid empty section, the first two lines below are the P2
base identity. The complete 96-byte input replaces only `p::main`.
Its signature uses T1 and scalar zero uses T0. There are no outgoing
calls, module operands, grants, commitments or tools.

```text
44 17 58 58 bb 55 9a 44 75 92 66 b6 20 29 a8 7a
0d 14 85 ef d0 2e b9 cf a4 e6 4e 6f 65 85 0d 9b
4b 42 43 32 02 00 2e 00 00 00 2e 00 00 80 02 01
70 04 6d 61 69 6e 01 00 00 02 03 11 00 00 01 00
01 00 01 00 00 01 00 00 01 00 00 00 00 02 01 00
2b 00 1b 00 00 00 00 00 00 00 00 00 00 00 00 00
```

* Expect 43 after adoption and new identity
  `f521b35c2197d36980d8efa113ba65058ca6f946d6097c9a59457a11706402ef`.
  Replay fails P2. From the original base, change byte 50 hex to
  2c for a branch returning 44. A follow-up for the 43 branch must
  fail on the 44 branch at the same revision.
* From the original eligible base, change byte 53 hex to 01 for
  V-WORD at F0 PC 1 (missing register). Change the final letter of
  `main` instead to exercise V-UPDATE on an unknown replacement.
  Each failure leaves 42 callable and the valid patch admissible.
* In a larger base let F0 of the incoming directory name installed
  private `apply` without Edit and let F1 replace `tick` with a call
  to local F0 through map [0]. The call resolves in the same owner.
  An undeclared foreign caller fails M1. Omitting a previously installed
  `apply<I32>` entirely preserves its implementation. An unrelated
  replacement cannot cause that application to be reverified.
* In an eligible base with an installed `Range<I32>` layout, let an
  authorized replacement use that exact type in its Part's structs list
  without resupplying the definition. This succeeds. For a first use of
  `Range<String>` supply the approved owner Layout if absent. Listing
  only the new application in `extraLayouts` cannot satisfy L1. Changing
  a published result from `Range<I32>` to `RangeInclusive<I32>` fails
  B3 even with identical fields.
* Replace a fixed `end_bound` or redirect a new fixed `iter` dependency
  to a same-signature local method. P4/B2 rejects the transaction even
  if the loop could run without optimization. The old closure, fixed
  bindings and predecessor remain usable. In contrast, a compatible
  edit to an ordinary script callee is visible inside a retained closure.
* Grant fresh `next<Bool>` access to the cell of granted `next<I32>`.
  Require successive results 1 and 2 on one actor and 1 on another.
  If the first body of `next<Bool>` ignores that cell, its grant still
  permits a later replacement to read it. Omitting the grant and trying
  to add it on replacement fails P4.
  Changing the grant to an identically spelled sibling in a different
  scope fails P4. A retained child keeps its own grant. A new child
  using the same local body number without a grant fails M4.
