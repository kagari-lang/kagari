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

## Range values

Use independent Script definitions, not a claim to a fixed provider.
M1 imports M0 directly. Let S0–S5 be `Range`, `RangeInclusive`,
`RangeFull`, `RangeTo`, `start`, `end`. These are graph Type rows
without the count. Neither source nor an iteration implementation is
needed. Repeat with M0 in a companion and no optional sections.

```text
03                T0 I32
0d                T1 String
18 00 00 01 00    T2 Range<I32>
18 00 01 01 00    T3 RangeInclusive<I32>
18 00 02 00       T4 RangeFull
18 00 03 01 01    T5 RangeTo<String>
```

M0 has only the following four Layout rows (count omitted). Its F5 type
map is [2,0,3,4,5,1] and string map [4,5]. Each row starts with its
local type, public access and field count. M1's struct operands resolve
to [T2,T3,T4,T5]. The layout index in a word addresses **that list**.

```text
00 02 02  00 02 00 01  01 02 00 01
02 02 02  00 02 00 01  01 02 00 01
03 02 00
04 02 01  01 02 00 05
```

In M1 use an ordinary `(I32, I32) -> I32` body with just the two scalar
parameters, one T2 reference local and two outgoing scalar positions.
For inputs (3,8) this returns 8. The first move stages `end`, not `start`.

```text
07 03 01 00                PC 0   out[3] = s1
07 02 00 00                PC 1   out[2] = s0
2d 00 02 00  00 00 00 00   PC 2   r0 = MakeStruct layout 0, R=0, S=2
2f 00 00 00  00 00 01 00   PC 4   s0 = r0.field[1]
1b 00 00 00                PC 6   return s0
```

Mutate one fact at a time. Keep enclosing counts, maps, signatures and
digests consistent so that each case reaches its intended check.

* Reverse the two moves: still 8. Exchange only their source lanes:
  the fields become (8,3) and the result is 3. Both are valid. Two
  reads of s0 are also valid. No check compares the endpoint values.
* Change PC 0 to `07 02 01 00`: slot 3 is empty. Separately use U32
  for parameter and local s1. C2/V-FLOW rejects the missing or mistyped
  input at PC 2, even though U32 and I32 have equal width.
* Select layout 1 at PC 2 while retaining T2 for r0: I6 rejects the
  different nominal destination. Make just `start` owner-only in T2:
  M1 cannot initialize it even though PC 4 reads only `end`. Replace
  PC 4 with `53 00 00 00 00 00 01 00`: I6 forbids field mutation.
  Comparing r0 with itself by 63 into a Bool local also fails I6.
* In a separate `() -> T4` body with just r0:T4 and no outgoing capacity,
  `2d 00 00 00 02 00 00 00 1a 00 00 00` returns the empty value.
  For `(String) -> T5` with r0:String, r1:T5 and one outgoing reference,
  `06 02 00 00 2d 02 00 01 03 00 00 00 1a 01 00 00` preserves the
  input through collection. Read field 0 with 30, not 2f (I6).

For a separate Script control, iterate `3..8` using local methods with
[Core behavior](../builtins.md#iteration-protocols). Repeat with both
staging orders above and without an optimization witness: each yields
3 through 7. Change only the local `end_bound` to return `Included`
instead of `Excluded`: now expect 3 through 8. In contrast, remap the
same call in a fixed implementation to an unapproved target: B2 must
refuse binding, not fall back. See [patch controls](patches.md#independent-vectors).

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
| Replace byte 3b with 12 | F1/T1 unknown Type tag, no payload grammar (V-FILE) |
| Replace byte 53 with 02 | F5 type relocation outside graph |
| Replace byte 98 with 1c, 5f or 60 | I2 unassigned opcode at F0 PC 0 (V-WORD) |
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
| `19 00 00 00 5f 00 00 00 1d 00 00 00` in a Unit body; repeat with 60 at PC 1 | I2/V-WORD rejects the unreachable primary at PC 1 |
| `69 00 00 00 5f 00 00 00` with s0 = I32(191); repeat with 60 at byte 4 | Valid divisor extension, results 1 and 95 respectively |
| `12 00 02 00` on false Bool s0, followed by two ReturnUnit words | JumpIfFalse to PC 2; a primary is not a Type tag |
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
5. Export a closed range application and pass its opaque snapshot back
   to the same actor after collection. Check the public endpoint and
   reject a foreign actor's root. A [writable record](../embedding-api.md#value-collections)
   fails even for `RangeFull`. Exercise [G1](../bytecode.md#gc-and-safepoint-metadata)
   with a `RangeFrom` start of `(0, (player, 1))`. Construction succeeds
   for both scoped and durable Host proxies. After scope exit or removal,
   collect and reuse the slot for another player. The opaque range and
   both integers remain readable. Extracting the old Host leaf to Rust or
   accessing its field in Script fails with `StaleHandle`, never the new
   player's value.
6. Store the proxy in an array, a variant payload and a writable static.
   Force GC with no external proxy root. A live durable alias still reads
   the original field. After revocation, copying the stored proxy still
   succeeds; using it as a Host receiver fails. Separately retain a durable
   proxy in a cell captured by a closure endpoint in a cold Script Future.
   Park on an incomplete operand, collect, revoke and resume. A path that
   ignores the proxy completes; a path that reads the field faults at the
   read, not capture, Await or restore. Repeat with a scoped proxy in the
   cell whose scope ends before the Future starts. Keep the operand
   rooted independently and preserve program and Watch-only edges,
   including component roots. Stripping watches cannot change the result.
7. Box a scoped receiver and dispatch while its scope is active. A mapped
   exclusive method runs once without conflicting with a second loan.
   Keep the box past scope exit. Even a Script slot returning a constant
   must fail at CallInterface before method entry. A readonly alias still
   cannot write through a live box.
8. Return a scoped proxy to a Script caller inside the scope, then attempt
   a direct return to Rust. Only the latter fails. Repeat the export check
   on synchronous reentry and on a reflected element of a watched array.
   Reject a reserved durable handle at transfer, not at managed storage.
   Publish a live durable Host result, revoke it and read `Outcome::result()`
   again. The cached success still yields its lease; passing that lease
   back as a direct Host argument fails with `StaleHandle`.
9. Link sealed `Buffer<Host>` write/read and fixed `[Host]` Fill/Index.
   Store a young proxy in old storage, collect and read back the same
   managed reference. A revoked proxy still moves; reading a vacant Buffer
   slot still traps. With cancellation enabled and pending at write entry,
   cancellation wins even for `u64::MAX`. Otherwise both `u64::MAX` and
   an index equal to capacity fail without replacement. A same-signature
   external provider without Host authorization still fails B2. Separately
   change the sealed Guard's private mutable `state` field from `u64` to
   `i64`. Equal width cannot satisfy the installed layout.
