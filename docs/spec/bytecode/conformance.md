# Compact conformance vectors

Chapter 14 of the [Compact specification](../bytecode.md). Independent
inputs and expected observations for readers, writers, disassemblers
and instrumentation. The [wire tests](../../../crates/kagari-bytecode/src/wire/tests.rs)
and [SDK controls](../../../crates/kagari/tests/artifact_features.rs)
share the standalone input below. Offsets in the dump are hexadecimal
**byte** offsets, excluded from the data. PC values count **words**.

## Value products

Independent record fragments use M0 and consecutive S indices for
PlayerId, Point, View, value, x, y and data. Write the following type
rows in order (hex bytes, excluding the outer count).

```text
08             U64
03             I32
0f 01          Array(T1)
18 00 00 00    ValueStruct PlayerId
18 00 01 00    ValueStruct Point
18 00 02 00    ValueStruct View
```

Give M0 the three Struct layouts in T3, T4, T5 order with accessible
fields (symbol, writable, type) respectively [(3,0,T0)],
[(4,0,T1),(5,0,T1)] and [(6,0,T2)]. Use those types as the local
struct operand list. MakeStruct at index 0 consumes one U64 and at
1 consumes two I32 in declaration order. GetStructFieldScalar at
(1,1) returns the second I32. MakeStruct at 2 consumes one array.
GetStructFieldRef at (2,0) after a copy returns that same array.
Repeat with PlayerId zero and all bits set inside Some. Both are live
and distinct from None. No call or opcode encoding changes.

* Change any writable bit to 1, even without instructions. L1 rejects
  mutable backing. Keep 0 and try either field store. I6 rejects the
  write. Making the data field inaccessible to an importing constructor
  also fails I6, including when all inputs came from another View.
* Substitute T3 for T4 in a Point receiver slot or compare two T4
  identities. I6 rejects wrong layout selection or absent identity.
  Changing all Point uses to tag 13 permits identity with the same
  readonly fields. Mixing tags under one declaration fails T1.
* Separately, make an empty Phantom<T5> the only struct operand.
  Include both definitions and use T5 only as the Phantom argument
  outside its definition. Omit all other operands, exports, optional
  evidence and bodies referring to View. This passes. Remove just
  the View definition. L1 rejects the incomplete application. In a separate input use a single tag 18
  type with no arguments whose one readonly field names that type.
  An empty array of this type is valid under L2 with an indirect edge.
  A self-index in the type arguments fails T1 before layout derivation.

## A complete standalone package

A KPKG named `p` has one local module `p`, private ordinary function
`main`, entry F0 and no exports or extras. Its program policy is checked.
T0 is I32. T1 is Function([], T0). An independent producer can construct
the file from these 162 bytes without a source record, project identity,
compiler evidence, installed service, compressor or filesystem lookups.

```text
0000 4b 42 43 45 96 00 00 00 00 00 00 00 4b 50 4b 47
0010 01 00 00 00 00 00 00 00 70 3c 00 00 00 4b 42 43
0020 32 02 00 2e 00 00 00 2e 00 00 80 00 00 00 00 02
0030 01 70 04 6d 61 69 6e 01 00 00 02 03 11 00 00 01
0040 00 00 00 00 00 00 00 00 00 01 00 01 00 00 00 01
0050 00 00 02 01 00 00 01 00 00 e6 a8 4e 57 c5 6d 28
0060 05 69 5d 79 87 fd e9 6d 1f 34 26 a8 26 c6 47 c0
0070 72 c2 83 d2 7d 12 73 b0 ab 21 00 00 00 21 00 00
0080 80 0b 00 00 00 00 00 00 00 00 00 00 00 14 01 00
0090 00 00 01 00 01 00 00 02 01 00 2a 00 1b 00 00 00
00a0 00 00
```

| Offset | Stream | Expected contents |
| --- | --- | --- |
| 00 | KBCE | Delivery 150, attachment 0 |
| 0c | KPKG | One-byte identifier, graph 60 bytes |
| 1d | KBC2 | ISA 2, raw block of 46 manifest bytes at 2b |
| 2b | Manifest | Root 0, two strings, one package, two types, one module and one function, entry present, zero sections |
| 59 | Pool digest | 32 bytes over 33 expanded pool bytes |
| 79 | Pool block | Expanded 33, raw 33 |
| 81 | Record 0 | Length 11, Module tag and ten empty lists |
| 8d | Record 1 | Length 20, Body tag, type map [1,0] from its Location |
| 98 | Code | LoadImmI scalar 0, 42 at PC 0 then ReturnScalar 0 at PC 1 |
| a0 | Tables | Zero switches, zero calls, exact EOF |

Body signature local T0 relocates to graph T1. The sole scalar is
Value(local T1), hence graph T0. No references, captures or outgoing
capacity. A correct run produces I32 42. Replacing byte 9a with 2b
and bytes 59 through 78 with the following digest produces I32 43.

```text
cbb1b7bf42452de70c2b227795a6eab834c2bee95ee68b341691193fb8c7ccad
```

Each negative change starts again from the original. Recompute the
pool digest for changes at or after byte 81 except the explicit
integrity control. This prevents an unrelated framing error from
satisfying a verifier test.

| Change | Expected decision |
| --- | --- |
| Remove the last byte | F1 truncated file |
| Edit byte 9a without updating digest | F1 inconsistent pool |
| Replace byte 53 with 02 | F5 type relocation outside graph |
| Replace byte 98 with 1c | I2 reserved opcode |
| Replace byte 9d with 01 | V-WORD return register outside locals |
| Replace bytes 98–9b with `05 00 00 00` | V-FLOW read of uninitialized scalar 0 |
| Replace bytes 98–9b with `0f 00 02 00` | V-EDGE target equals word count |
| Change 9a to 2b and update digest | Valid edited program, no comparison to prior source |
| Request publication without a reload contract | B3 refuses publication, fresh execution remains valid |

## Independent word and behavior checks

The following fragments specify word bytes after relocation to the
record's local numbering. Unless stated otherwise use the types implied
by the mnemonic, initialized inputs, adequate windows and a legal return.

| Bytes or setup | Expected observation |
| --- | --- |
| `00 01 00 00 01 00 ff ff` with I32 local 256 | Single instruction at PC 0, next PC 2, write −1 at 256. Target 1 is invalid. |
| `00 00 00 00 01 00 01 00` | I2 redundant prefix |
| `00 00 01 00 01 00 00 00` | I2 high byte in immediate lane |
| `13 00 00 00 01 00 00 00` | V-EDGE jump into extension |
| `10 00 00 00` | Self-loop, cancellation observed at the jump when requested |
| `5a 02 00 01 08 01 08 00` | I8(1) shifted left by U64(9) writes I8(2) |
| `58 01 00 00 00 05 00 00` | I3 unsigned negation rejected |
| `08 02 00 01` with I32 MAX and 1 | Checked overflow leaves slot 2 intact. Wrapping writes MIN. |
| `20 00 01 01 ff ff ff ff` at PC 1, PC 0 executable, index 1 and limit 3 | Commit 2 then poll at PC 2. Cancellation preserves 2. Otherwise branch to PC 0. |
| `18 00 00 00 00 00 00 01` | Call local F0, no inputs, return scalar to 0. Extension is not a primary. |
| `4f 01 00 00 03 00 09 00` | Receiver ref 1, descriptor 2, scalar result 3 |
| Unreachable `25 00 00 01` after a return | V-WORD unsupported even for I64 slots |
| Stage a reference then enter JumpBack or a loop that immediately exits | V-FLOW requires clean windows before the poll or update |
| `5f 00 00 00 00 00 00 00` into Range kind 3 | I9 missing required endpoints |
| Use the RangeBound import via 5e | L3 rejects the invocation even with matching types |
| Array(Never) with count and base zero | 43 accepted, 56 rejected |
| Join a single 1 MiB + 1 byte String with 44 then display with 51 | Join fits, display faults with StringFormatLimit |
| Access a function-local static from an unlisted sibling in the same module | M4 rejects access |
| One input staged on only one arm of a join | V-FLOW rejects consumption after the join |
| Read an earlier argument after a zero-input consume | V-FLOW rejects the stale slot |
| Same ABI and unauthorized Native binding | B2 refuses installation before execution |
| Load payload of an inactive variant with a valid position | Verification succeeds, dynamic tag check faults before writing |
| Change a parent row to another receiver | L4 rejects the inconsistent view |
| Inspect then install a graph with a missing Host provider | Offline inspection succeeds, B2 rejects installation |
| Keep a platform pool and ordinal but remap its call to a same-signature replacement | B2 rejects the changed platform binding |
| Use another importer's adapter or a metadata-only Native member | No executable binding for this importer |
| Invalid watch on a prefixed primary, or source tail with incorrect digest | Ignore unusable metadata, keep the executable |
| Valid source map with no text | Execute identically and report PC and span |
| Invalid inner watch with valid section framing | Reject the watch information, retain ordinary execution |

## Relocation and publication controls

Use the [independent patch vectors](patches.md#independent-vectors)
for predecessor, eligibility, access and omission checks.

- Switch instructions at PCs 0 and 2 share a default displacement +4.
  Inserting one word before old PC 5 leaves the first target at 4 and
  moves the second to 7. Split the table into +4 and +5 versions. Reusing
  either displacement for both sites changes the program.
- Change an uninstantiated private bound, remove an unused private
  constant or add a source-only implementation on an existing type.
  With unchanged concrete contracts and valid source, publication succeeds.
  No declaration section is needed. An additional concrete dispatch row
  may coexist with the old rows. Redirecting an existing slot to another
  same-signature declaration fails publication even if legal on fresh load.
- Remove the last new-source call to a previously published private
  `process<Player>`. A retained Future calls its new body if supplied
  and the installed body if the patch omits the application. Existing
  handles and static state remain usable.
- Change an exported constant, a private published signature or an
  existing layout. Reject publication even with no live instances. Allow
  changes to a generated closure's capture layout in new code while a
  retained closure still uses its own layout and current named callees.
- Keep a static initializer's words fixed. Changing a nested closure or
  moving one direct binding to another cell fails publication. Changing
  only an ordinary named helper's implementation is compatible. Reordering
  local indices with complete relocation preserves the original recipe.
- Look up Box with [I32] and BoxI32 with []. Both designate the same
  concrete type. Reject an argument supplied to the closed alias.

## Required integration witnesses

1. Add an entry counter to a branch containing a collecting call. Update
   the call maps, PCs and digest. Require exactly one increment per entry,
   including faulting calls. Check a retained reference after forced GC.
   Discard diagnostic data and repeat. Decode and rerun the delivered file
   independently. Require the same outcomes on VM and an observed native
   entry for supported bodies.
2. Redirect an accessible call to a different body with the same ABI.
   Separately rewrite a concrete interface implementation consistently.
   Observe the new behavior. A dangling slot, invalid receiver or forged
   privilege must fail. Matching widths cannot confer a binding.
3. Submit a well-formed replacement referencing an unknown target.
   Reject the patch before publication, even if the body would be valid
   in a fresh graph containing that target.
   Confirm the old handle and state survive failure. Then publish a
   compatible update. A retained closure and Future finish their original
   bodies and ordinary inner calls see the new targets.
4. Round-trip a root and companion with a nonidentity function map,
   a KAPP and a platform dependency. Reject a mismatched supplier.
   Check both compressed and raw blocks at 65,535, 65,536 and 65,537 bytes.
   Exercise count overflow, bad tags, malformed UTF-8, oversized expansion,
   one-past-table references and cancellation during admission at their
   owners. A valid representation of one logical graph need not use the
   same compression choices.
