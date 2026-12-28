# Focused checks at `688ad383c`

These results belong to `688ad383c`, not current limits. The direct and
wire outcomes also repeated at `2a9b5244a` (JIT disabled for projection).
Use [the updated solver measurements](../scale-audit/i-verifier.md) for
subsequent behavior. Keep Watch initialization and interval layout fixed
when comparing strides; the later replay uses different inputs.

Windows x86-64, rustc 1.100.1, workspace test profile and default features.
A temporary Rust driver linked the built libraries and called the public
bytecode APIs. No compiler or runtime instrumentation was used. These are
admission results. Payload calculations exclude headers and allocator
overhead. No timings, process peaks or speedups are inferred.

## Four observed thresholds

| Case | Control | Paired input | Observed effect |
| --- | --- | --- | --- |
| Watch | 2,560 intervals, stride 2 | Same intervals, stride 64 | All 2,560 retained versus zero. Both keep the return origin. |
| Forward flow | 8,191 blocks, 32,768 reference slots | 8,192 blocks, same slots | First admitted. Second fails with `flow state memory per function`. |
| Switch | 2,046 uses of one table | 2,047 uses, same table | First admitted. Second fails with `expanded window and switch bytes per function`. |
| Await | 16,200 sites in one block | 16,384 sites, same bank | First retains 16,200 records. Second fails with `park liveness bytes per function`. |

Direct [verification](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L383)
and bytecode round trips agree on these outcomes. The first three use
[standalone encoding and decoding](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire.rs#L53-L68).
The last uses [explicit companions](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L68-L86).

## Reproduction

Use the [test fixture](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests.rs#L44-L114)
with unit result, one private function, one module and no entry. Emit
a final `ReturnUnit` for each program. Generate fresh inputs per case.

1. **Watch.** Use 32,768 i32 locals. Initialize slots `j × stride`
   for j from 0 through 511 and slot 1 with `LoadImmI 7`. Set `base`
   to the next word PC. Emit 4,096 single-word moves from slot 0 to 1.
   Give each spaced slot a watch from `base` through the return.
   Watch slot 1 for one word at every odd offset relative to `base`.
   Attach one 20-byte document and a source span `1..3` on the return.
   At stride 64, shortening the sequence to 4,000 moves and 2,000
   short intervals preserves all 2,512 watches. The direct case used
   parameters as initial values, a zero base and a synthetic return
   origin. The wire case uses the explicit initializers and source
   origin above.
   [The sweep](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L216-L287)
   would store `4097 × 512 × 16 = 33,562,624` bytes of word entries at
   stride 64 before headers, counts and events. Stride 2 uses 16 words.
2. **Flow.** Use uninitialized String reference locals, no reads and
   no outgoing window. Emit `B − 1` single-word forward jumps, offset
   +1. At 8,192 blocks reducing the bank to 32,704 also succeeds. Call
   [local_roots](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/roots.rs#L177-L196)
   on function zero after each success. Both return a map. There is no
   Await. At `688ad383c` the forward bitmap charge covered the same
   block count and at least the backward row width. With equal byte
   ceilings the separate backward scratch check could not fail first.
   This is a deduction, not an isolated backward measurement.
3. **Switch.** Use one i32 parameter, 40,000 unused i32 locals and a
   table with distinct i32 keys 0 through 1,023. All arms and the default
   jump +1. Each one-word Switch selects parameter 0 and table 0. The
   wide bank keeps [work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify.rs#L773-L791)
   sufficient to isolate storage. Targets occupy `2046 × 1025 × 8`
   bytes, 16 bytes below 16 MiB. One more use crosses the threshold
   even with one distinct successor per instruction.
4. **Await.** Use the [resume fixture and Future provider](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/tests/async_cases.rs#L44-L107)
   with i32 payload. Resize the reference bank to 32,768 with String
   slots. Repeatedly await reference 0 into scalar 0, the only scalar.
   The continuation needs the operand again until the final Await.
   At 16,384 sites each bitmap needs 4,096 bytes. The bits alone fill
   64 MiB. Obtain the unchanged Future dependency from the admitted
   smaller product with [to_packages](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/artifact.rs#L215).
   Encode each root with `encode_unverified` and pass the non-root
   package to `verify_executable`. The larger root reaches the intended
   verification limit inside the artifact error.

**Setup controls.** An initial 32,768-parameter Watch signature stopped
at encoder [type work](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/wire/types.rs#L95-L116)
before Watch analysis. The local initializer form avoids that confounder.
An absent manifest dropped the diagnostic payload and a synthetic return
alone supplied no decoded source origin. The final wire pair uses explicit
source evidence. The Future fixture requires multiple deliveries so
standalone encoding failed before verification. Using the companion
route kept the service declaration intact.

## Package and URI boundaries

**Package environment.** Call [PackageEnvironment::new](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-source/src/package.rs#L101-L134)
on a sorted map of independent packages named `pkg0`, `pkg1` and so on
with default scopes. Construction succeeds for 4,096 entries and returns
`PackageLimitExceeded` for 4,097. For two packages, insert distinct
`alias{i}` names from the first to the second. 16,384 aliases succeed
and 16,385 return `EdgeLimitExceeded`. These are two independent checks
during environment construction. [Acquisition defaults](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/graph.rs#L24-L36)
and [snapshot construction](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-package/src/snapshot.rs#L116)
are separate. Neither a complete build nor an end-to-end capacity limit
was measured.

**URI.** Use the private unit function above with only a return, a
20-byte document and a source origin at `0..1`. Compare ASCII URIs and
URIs with a final U+754C after a run of ASCII letters. In both cases
[admission](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-bytecode/src/verify/origins.rs#L28-L41)
retains the manifest at 4,096 UTF-8 bytes and drops it at 4,097. Direct
verification and the encode/decode route both admit the program.
The [handoff](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code.rs#L688-L699) and
[second clipping operation](https://github.com/kagari-lang/kagari/blob/688ad383ce63997ed4efab3668478806666a37e2/crates/kagari-runtime/src/code/symbols.rs#L28-L41)
were traced in code. This probe stopped before linking.

## Separating downstream costs

At `2a9b5244a` the successful wide cases also produced local root maps
through `ProjectionFacts::prepare` without a mounted image. The rejected
8,192-block case stopped **before** projection. At 32,704 rather than
32,768 references it passed. The old layout implied 8,192 × 512 × 16 =
64 MiB of root lanes, not an observed allocation on rejection. Forward
admission masked the 32 MiB backward limit; the [later isolated solver
control](../scale-audit/i-verifier.md) measures it independently. Repeat
full link and patch separately from direct and wire admission. Projection
and controlled compiler callbacks do not establish machine execution.
